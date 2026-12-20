//! Window rules: `rule = APP_ID key=value ...` in the config. A window whose app id matches (exact, case-insensitive;
//! a trailing `*` matches a prefix) gets the keys once, when its app id first becomes known:
//!   ws=N      start on workspace N (of the monitor it opened on)
//!   name=TEXT the tab/stack label (no spaces; see `ctl name`)
//!   tag=a,b   labels (flows/tags.rs; `ctl group a focus` works on them)
//! Example: `rule = firefox ws=2 name=web`.

use crate::Desktop;
use smithay::{
    desktop::Window,
    wayland::{compositor::with_states, shell::xdg::SurfaceCachedState},
};

/// The surface of a window, whether it is an xdg toplevel or an X11 window (that has none until XWayland associates one).
pub fn surface_of(win: &Window) -> Option<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface> {
    use smithay::wayland::seat::WaylandFocus;
    win.wl_surface().map(|s| s.into_owned())
}

/// Ask a window to close, the polite way (xdg `close`, or `WM_DELETE_WINDOW` for X11).
pub fn close(win: &Window) {
    if let Some(t) = win.toplevel() {
        t.send_close();
    } else if let Some(x) = win.x11_surface() {
        let _ = x.close();
    }
}

/// Tell a window where it goes and how big it is (`rect` None: its own size, `tiled` says whether a layout holds it).
pub fn arrange(win: &Window, rect: Option<smithay::utils::Rectangle<i32, smithay::utils::Logical>>, tiled: bool) {
    if let Some(top) = win.toplevel() {
        top.with_pending_state(|st| {
            st.size = rect.map(|r| r.size);
            crate::state::set_tiled(st, tiled);
        });
        top.send_pending_configure();
    } else if let Some(x) = win.x11_surface() {
        // an X11 window learns its place as well as its size
        let geo = x.geometry();
        let _ = x.configure(rect.unwrap_or(geo));
    }
}

/// A dialog or a menu window: it has a parent, or it cannot be resized. It floats over its parent instead of taking a tile.
pub fn is_dialog(win: &Window) -> bool {
    if let Some(x) = win.x11_surface() {
        use smithay::xwayland::xwm::WmWindowType;
        return !x.is_override_redirect()
            && (x.is_transient_for().is_some()
                || x.is_modal()
                || matches!(x.window_type(), Some(WmWindowType::Dialog | WmWindowType::Utility | WmWindowType::Splash)));
    }
    let Some(top) = win.toplevel() else { return false };
    top.parent().is_some()
        || with_states(top.wl_surface(), |s| {
            let mut g = s.cached_state.get::<SurfaceCachedState>();
            let c = g.current();
            c.min_size.w > 0 && c.min_size.h > 0 && c.min_size == c.max_size
        })
}

/// The window a dialog belongs to, if it is among `all`.
pub fn parent_of(win: &Window, all: &[Window]) -> Option<Window> {
    if let Some(x) = win.x11_surface() {
        let id = x.is_transient_for()?;
        return all.iter().find(|w| w.x11_surface().is_some_and(|p| p.window_id() == id)).cloned();
    }
    let p = win.toplevel()?.parent()?;
    all.iter().find(|w| w.toplevel().is_some_and(|t| *t.wl_surface() == p)).cloned()
}

impl Desktop {
    /// A dialog is born on the focused monitor, but its parent may be on another one (`set_parent` comes after the
    /// toplevel is created): move it to the monitor and workspace of its parent.
    fn adopt_by_parent(&mut self, win: &Window) {
        let Some(top) = win.toplevel() else { return };
        let Some(parent) = top.parent() else { return };
        let (Some(from), Some(to)) = (self.find_window(top.wl_surface()), self.find_window(&parent)) else { return };
        if (from.0, from.1) == (to.0, to.1) {
            return;
        }
        let w = self.mons[from.0].ws[from.1].clients.remove(from.2);
        let src = &mut self.mons[from.0].ws[from.1];
        src.focus = src.focus.min(src.clients.len().saturating_sub(1));
        let dst = &mut self.mons[to.0].ws[to.1];
        dst.clients.insert(0, w);
        dst.focus = 0;
        self.focus_mon = to.0;
        self.refocus();
    }

    /// The first commit that gives a dialog its size: put it in the middle of its parent (or of the screen).
    pub fn dialog_commit(&mut self, win: &Window) {
        if !is_dialog(win) {
            return;
        }
        let size = win.geometry().size;
        if size.w <= 0 || size.h <= 0 || !self.placed.insert(Desktop::win_info(win).0) {
            return;
        }
        self.adopt_by_parent(win);
        let all: Vec<Window> = self.mons.iter().flat_map(|m| m.ws.iter().flat_map(|w| w.clients.iter().cloned())).collect();
        let parent_geo = parent_of(win, &all).and_then(|w| self.space.element_geometry(&w));
        let (cx, cy) = match parent_geo {
            Some(g) => (g.loc.x + g.size.w / 2, g.loc.y + g.size.h / 2),
            None => match self.usable_area(self.focus_mon) {
                Some(a) => (a.x + a.w / 2, a.y + a.h / 2),
                None => return,
            },
        };
        self.space.map_element(win.clone(), (cx - size.w / 2, cy - size.h / 2), true);
    }
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Rule {
    pub app: String,
    pub ws: Option<usize>,
    /// a monitor: its number (1-based, in the order of `ctl state`) or the name of its output
    pub mon: Option<String>,
    pub name: Option<String>,
    pub tags: Vec<String>,
}

/// An app id against a lowercase pattern; a trailing `*` means a prefix.
fn app_match(pat: &str, app: &str) -> bool {
    let app = app.to_lowercase();
    match pat.strip_suffix('*') {
        Some(prefix) => app.starts_with(prefix),
        None => pat == app,
    }
}

/// The monitor farthest to a side among `pos` (their top-left corners); the first one wins a tie.
fn side_index(side: &str, pos: &[(i32, i32)]) -> Option<usize> {
    let key = |p: &(i32, i32)| match side {
        "left" => Some(p.0),
        "right" => Some(-p.0),
        "up" | "top" => Some(p.1),
        "down" | "bottom" => Some(-p.1),
        _ => None,
    };
    let best = pos.iter().filter_map(|p| key(p)).min()?;
    pos.iter().position(|p| key(p) == Some(best))
}

impl Rule {
    pub fn parse(val: &str) -> Option<Rule> {
        let mut it = val.split_whitespace();
        let mut r = Rule { app: it.next()?.to_lowercase(), ..Rule::default() };
        for kv in it {
            let (k, v) = kv.split_once('=')?;
            r.set(k, v)?;
        }
        Some(r)
    }

    /// One `key=value` of a rule or of `ctl open`; `None` for a key that is not one or a bad value.
    fn set(&mut self, k: &str, v: &str) -> Option<()> {
        match k {
            "ws" => self.ws = Some(v.parse::<usize>().ok().filter(|n| *n >= 1)?),
            "mon" => self.mon = Some(v.to_string()).filter(|m| !m.is_empty()),
            "name" => self.name = Some(v.to_string()),
            "tag" => self.tags.extend(v.split(',').filter(|t| crate::flows::tags::valid(t)).map(String::from)),
            _ => return None,
        }
        Some(())
    }

    pub fn matches(&self, app: &str) -> bool {
        app_match(&self.app, app)
    }
}

/// `ctl open [mon=N|OUTPUT] [ws=N] [name=T] [tag=a,b] [app=ID] COMMAND`: the first new window (of app `ID`, if given)
/// that appears within `OPEN_WAIT` after the command started is placed like a rule would place it.
pub struct Open {
    pub rule: Rule,
    pub app: Option<String>,
    /// windows that existed when the command started: not the one it opens
    pub before: std::collections::HashSet<u32>,
    pub deadline: std::time::Instant,
}

pub const OPEN_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

/// Split `ctl open ...` into the placement (as a `Rule` with an empty app, plus the optional app id) and the command.
pub fn parse_open(spec: &str) -> Result<(Rule, Option<String>, String), String> {
    let mut rule = Rule::default();
    let mut app = None;
    let mut rest = spec.trim();
    while let Some((tok, tail)) = rest.split_once(char::is_whitespace).map(|(a, b)| (a, b.trim_start())).or(Some((rest, ""))) {
        let Some((k, v)) = tok.split_once('=') else { break };
        if k == "app" {
            app = Some(v.to_lowercase()).filter(|a| !a.is_empty());
        } else if rule.set(k, v).is_none() {
            break;
        }
        rest = tail;
    }
    if rest.is_empty() {
        return Err("open [mon=N|OUTPUT] [ws=N] [name=T] [tag=a,b] [app=ID] COMMAND".into());
    }
    Ok((rule, app, rest.to_string()))
}

impl Desktop {
    /// `ctl open`: remember what to place, then start the command.
    pub fn open_window(&mut self, spec: &str) -> String {
        let (rule, app, cmd) = match parse_open(spec) {
            Ok(x) => x,
            Err(e) => return format!("error: {e}"),
        };
        if let Some(m) = &rule.mon
            && self.mon_index(m).is_none()
        {
            return format!("error: no monitor {m:?}");
        }
        let before = self.mons.iter().flat_map(|m| m.ws.iter().flat_map(|w| w.clients.iter())).map(|w| Desktop::win_info(w).0).collect();
        self.opens.push(Open { rule, app, before, deadline: std::time::Instant::now() + OPEN_WAIT });
        crate::keys::spawn(&cmd);
        "ok".into()
    }

    /// A monitor by number (1-based), by side (`left` `right` `up` `down`: the outermost one that way) or by output name.
    pub fn mon_index(&self, s: &str) -> Option<usize> {
        if let Ok(n) = s.parse::<usize>() {
            return (1..=self.mons.len()).contains(&n).then(|| n - 1);
        }
        let pos: Vec<(i32, i32)> = self
            .mons
            .iter()
            .map(|m| self.space.output_geometry(&m.output).map_or((0, 0), |g| (g.loc.x, g.loc.y)))
            .collect();
        side_index(s, &pos).or_else(|| self.mons.iter().position(|m| m.output.name() == s))
    }

    /// Send window `id`, now at `(monitor, workspace)`, to a monitor and/or a workspace (1-based). A monitor alone means that
    /// monitor's current workspace; a workspace alone stays on the monitor the window is on. Shown right now on the monitor
    /// it was sent to (`mon` given): that is where the user should look, so the focus goes there.
    pub fn place_window(&mut self, id: u32, at: (usize, usize), mon: Option<&str>, ws: Option<usize>) {
        let (mi, from) = at;
        let tm = mon.and_then(|s| self.mon_index(s)).unwrap_or(mi);
        let to = ws.map(|n| (n - 1).min(self.mons[tm].ws.len() - 1)).unwrap_or(if tm == mi { from } else { self.mons[tm].cur });
        if (tm, to) == (mi, from) {
            return;
        }
        let Some(pos) = self.mons[mi].ws[from].clients.iter().position(|w| Desktop::win_info(w).0 == id) else { return };
        let src = &mut self.mons[mi].ws[from];
        let w = src.clients.remove(pos);
        src.focus = src.focus.min(src.clients.len().saturating_sub(1));
        let dst = &mut self.mons[tm].ws[to];
        dst.clients.insert(0, w);
        dst.focus = 0;
        if mon.is_some() && to == self.mons[tm].cur {
            self.focus_mon = tm;
        }
    }

    /// `ctl win ID close|focus|move [mon=..] [ws=..]`: one window, by the id of `ctl state json` and of the events.
    pub fn win_cmd(&mut self, arg: &str) -> String {
        let mut w = arg.split_whitespace();
        let Some(id) = w.next().and_then(|s| s.parse::<u32>().ok()) else { return "error: win ID close|focus|move [mon=..] [ws=..]".into() };
        let Some(verb) = w.next() else { return "error: win ID close|focus|move [mon=..] [ws=..]".into() };
        let found = self.mons.iter().enumerate().find_map(|(mi, m)| {
            m.ws.iter().enumerate().find_map(|(wi, ws)| ws.clients.iter().position(|c| Desktop::win_info(c).0 == id).map(|ci| (mi, wi, ci)))
        });
        let Some(loc) = found else { return format!("error: no window {id}") };
        match verb {
            "close" => {
                if let Some(win) = self.window_at(loc).cloned() {
                    self.tmux_kill_for(&win);
                    close(&win);
                }
            }
            "focus" => self.focus_loc(loc),
            "move" => {
                let mut rule = Rule::default();
                for kv in w {
                    if kv.split_once('=').and_then(|(k, v)| matches!(k, "mon" | "ws").then(|| rule.set(k, v)).flatten()).is_none() {
                        return format!("error: not mon=.. or ws=..: {kv:?}");
                    }
                }
                if rule.mon.is_none() && rule.ws.is_none() {
                    return "error: move needs mon=.. or ws=..".into();
                }
                if let Some(m) = &rule.mon
                    && self.mon_index(m).is_none()
                {
                    return format!("error: no monitor {m:?}");
                }
                self.place_window(id, (loc.0, loc.1), rule.mon.as_deref(), rule.ws);
                self.bar_dirty = true;
                self.refocus();
            }
            other => return format!("error: win {id}: unknown {other:?} (close focus move)"),
        }
        "ok".into()
    }

    /// Apply the rules (and the pending `ctl open`s) to windows that have an app id now and were not handled yet.
    pub fn apply_rules(&mut self) {
        let now = std::time::Instant::now();
        self.opens.retain(|o| o.deadline > now);
        if self.config.rules.is_empty() && self.pending.is_empty() && self.opens.is_empty() {
            return;
        }
        let mut todo = Vec::new();
        for (mi, m) in self.mons.iter().enumerate() {
            for (wi, ws) in m.ws.iter().enumerate() {
                for w in &ws.clients {
                    let (id, app, _) = Desktop::win_info(w);
                    if !app.is_empty() && !self.ruled.contains(&id) {
                        todo.push((id, app, mi, wi));
                    }
                }
            }
        }
        for (id, app, mi, from) in todo {
            self.ruled.insert(id);
            // what `ctl open` asked for wins, then a place saved before a restart (where this very app sat), then the rules
            let opened = self.opens.iter().position(|o| !o.before.contains(&id) && o.app.as_deref().is_none_or(|a| app_match(a, &app)));
            let rule = match opened {
                Some(i) => Rule { app: app.clone(), ..self.opens.remove(i).rule },
                None => match crate::components::restore::take(&mut self.pending, &app) {
                    Some(row) => Rule { app: app.clone(), ws: Some(row.ws + 1), name: Some(row.name).filter(|n| !n.is_empty()), tags: row.tags, ..Rule::default() },
                    None => match self.config.rules.iter().find(|r| r.matches(&app)).cloned() {
                        Some(r) => r,
                        None => continue,
                    },
                },
            };
            if let Some(n) = &rule.name {
                self.names.insert(id, n.clone());
            }
            for t in &rule.tags {
                self.tag_window(id, t, true);
            }
            self.place_window(id, (mi, from), rule.mon.as_deref(), rule.ws);
            self.bar_dirty = true;
            self.refocus();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_matches() {
        let r = Rule::parse("Firefox ws=2 name=web tag=a,b").unwrap();
        assert_eq!((r.ws, r.name.as_deref()), (Some(2), Some("web")));
        assert_eq!(r.tags, vec!["a".to_string(), "b".to_string()]);
        assert!(r.matches("firefox") && r.matches("FIREFOX") && !r.matches("firefox-esr"));
        assert!(Rule::parse("org.gnome.*").unwrap().matches("org.gnome.Nautilus"));
        assert!(Rule::parse("x ws=0").is_none() && Rule::parse("x color=red").is_none());
    }

    #[test]
    fn sides_pick_the_outermost_monitor() {
        let two = [(0, 0), (1920, 0)];
        assert_eq!((side_index("left", &two), side_index("right", &two)), (Some(0), Some(1)));
        // stacked: up is the one with the smaller y, and left/right are a tie that the first wins
        let stacked = [(0, 1080), (0, 0)];
        assert_eq!((side_index("up", &stacked), side_index("down", &stacked), side_index("left", &stacked)), (Some(1), Some(0), Some(0)));
        assert_eq!(side_index("middle", &two), None);
        assert_eq!(side_index("left", &[]), None);
    }

    #[test]
    fn rule_keys_and_win_move_keys_share_one_parser() {
        let mut r = Rule::default();
        assert!(r.set("mon", "left").is_some() && r.set("ws", "2").is_some() && r.set("ws", "0").is_none() && r.set("color", "x").is_none());
        assert_eq!((r.mon.as_deref(), r.ws), (Some("left"), Some(2)));
    }

    #[test]
    fn rules_take_a_monitor() {
        let r = Rule::parse("firefox mon=2 ws=3").unwrap();
        assert_eq!((r.mon.as_deref(), r.ws), (Some("2"), Some(3)));
        assert_eq!(Rule::parse("x mon=HDMI-A-1").unwrap().mon.as_deref(), Some("HDMI-A-1"));
    }

    #[test]
    fn open_splits_the_placement_from_the_command() {
        let (r, app, cmd) = parse_open("mon=2 ws=3 name=web app=Firefox firefox --private-window").unwrap();
        assert_eq!((r.mon.as_deref(), r.ws, r.name.as_deref()), (Some("2"), Some(3), Some("web")));
        assert_eq!((app.as_deref(), cmd.as_str()), (Some("firefox"), "firefox --private-window"));
        // the command starts at the first word that is not a placement key, even if it has an `=` in it later
        assert_eq!(parse_open("foot -e sh -c A=1").unwrap().2, "foot -e sh -c A=1");
        assert_eq!(parse_open("FOO=1 env").unwrap().2, "FOO=1 env");
        assert!(parse_open("").is_err() && parse_open("mon=2").is_err() && parse_open("ws=0 foot").unwrap().2 == "ws=0 foot");
    }
}
