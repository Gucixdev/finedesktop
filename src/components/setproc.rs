//! Settings as their own program, `finedesktop settings`: the tabbed panel (Look, Input, Hardware, System and every page
//! under them) drawn by a layer-shell client with the keyboard to itself. The pages and what their rows do stay in
//! the compositor, which is where the config lives: the program asks for `ctl menu view`, draws it, and sends keys
//! and clicks back as `ctl menu ...` lines, exactly what a script would type. So a change to the drawing is the binary on
//! disk at the next open, and a crash of the program only drops back to the panel of the desktop.
//! Switched on with `settings_process`; off, the compositor draws the panel as before (the same `draw_menu`).

use std::{
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use lazyui::{
    input::{Event, Key, Mods, MouseKind},
    wl::{
        self,
        panel::{self, Panel},
        seat::Seat,
        wire,
    },
};

use super::{
    barproc,
    font::{Canvas, Font},
    icons,
    menu::{Id, Menu, Row, Tabs},
    theme::{self, Theme},
};
use crate::Desktop;

pub const NAMESPACE: &str = "finedesktop-settings";

// ---- the drawing, shared by the compositor and the program --------------------------------------------------------

/// Everything `draw_menu` needs: the rows that fit, where the cursor is in them, and the sizes.
pub struct Draw<'a> {
    pub shown: &'a [Row],
    pub tabs: Option<&'a Tabs>,
    pub sel: usize,
    pub head: &'a str,
    pub count: &'a str,
    pub w: i32,
    pub h: i32,
    pub pad: i32,
    pub ms: i32,
    pub lh: i32,
    pub tabw: i32,
    pub nrows: usize,
}

/// The list panel: border, crumbs and count on top, tabs on the left, one line per row.
pub fn draw_menu(cv: &mut Canvas, th: &Theme, p: &Draw) {
    let Draw { shown, tabs, sel, head, count, w, h, pad, ms, lh, tabw, nrows } = *p;
    cv.rect(0, 0, w, h, th.border_focus);
    cv.rect(2, 2, w - 4, h - 4, th.bg);
    cv.text(pad, pad, &head, th.accent, ms, w - pad);
    let cw = Canvas::text_width(count, ms);
    cv.text(w - cw - pad, pad, &count, th.dim, ms, w);
    if let Some(tb) = &tabs {
        cv.rect(tabw, 2 * lh + pad, 1, h - 2 * lh - pad - 2, th.border_normal);
        for (n, l) in tb.labels.iter().enumerate().take(nrows) {
            let y = pad + (n as i32 + 2) * lh;
            let on = n == tb.active;
            if on {
                cv.rect(2, y, tabw - 2, lh, if tb.focused { th.sel_bg } else { th.bar_bg });
            }
            let fg = match (on, tb.focused) {
                (true, true) => th.sel_fg,
                (true, false) => th.accent,
                _ => th.dim,
            };
            cv.text(pad, y, l, fg, ms, tabw - 2);
        }
    }
    let x0 = if tabs.is_some() { tabw + pad } else { pad };
    for (n, r) in shown.iter().enumerate() {
        let y = pad + (n as i32 + 2) * lh;
        match r {
            Row::Head(t) => {
                cv.text(x0, y, &format!("-- {t} --"), th.dim, ms, w - pad);
            }
            Row::Check(label, on) => {
                if n == sel {
                    cv.rect(x0 - pad + 2, y, w - x0 + pad - 4, lh, th.sel_bg);
                }
                let fg = if n == sel { th.sel_fg } else { th.fg };
                let bx = x0 + if tabs.is_some() { 0 } else { pad };
                let sz = lh * 2 / 3;
                let by = y + (lh - sz) / 2;
                cv.rect(bx, by, sz, sz, fg);
                cv.rect(bx + 2, by + 2, sz - 4, sz - 4, if n == sel { th.sel_bg } else { th.bg });
                if *on {
                    cv.rect(bx + 4, by + 4, sz - 8, sz - 8, if n == sel { th.sel_fg } else { th.accent });
                }
                cv.text(bx + sz + pad, y, label, fg, ms, w - pad);
            }
            Row::Slider(label, frac, text) => {
                if n == sel {
                    cv.rect(x0 - pad + 2, y, w - x0 + pad - 4, lh, th.sel_bg);
                }
                let fg = if n == sel { th.sel_fg } else { th.fg };
                let bx = x0 + if tabs.is_some() { 0 } else { pad };
                let span = w - bx - pad;
                let (track_x, track_w) = (bx + span * 11 / 20, span * 3 / 10);
                let th_h = (lh / 4).max(2);
                let ty = y + (lh - th_h) / 2;
                cv.text(bx, y, label, fg, ms, track_x - bx - pad);
                cv.rect(track_x, ty, track_w, th_h, th.border_normal);
                let fill = (track_w as f32 * frac) as i32;
                cv.rect(track_x, ty, fill, th_h, if n == sel { th.sel_fg } else { th.accent });
                let knob = (lh / 2).max(4);
                cv.rect(track_x + fill - knob / 2, y + (lh - knob) / 2, knob, knob, fg);
                cv.text(track_x + track_w + pad * 2, y, text, fg, ms, w - pad);
            }
            Row::Color(label, c) => {
                if n == sel {
                    cv.rect(x0 - pad + 2, y, w - x0 + pad - 4, lh, th.sel_bg);
                }
                let fg = if n == sel { th.sel_fg } else { th.fg };
                let bx = x0 + if tabs.is_some() { 0 } else { pad };
                let (sw, sh) = (lh * 2, lh * 2 / 3);
                cv.text(bx, y, label, fg, ms, w - pad - sw - pad * 8 * ms);
                let sx = w - pad - sw - Canvas::text_width("#rrggbb", ms) - pad;
                cv.rect(sx - 1, y + (lh - sh) / 2 - 1, sw + 2, sh + 2, fg);
                cv.rect(sx, y + (lh - sh) / 2, sw, sh, *c);
                cv.text(sx + sw + pad, y, &theme::hex(*c), fg, ms, w);
            }
            Row::Choice(label, value) => {
                if n == sel {
                    cv.rect(x0 - pad + 2, y, w - x0 + pad - 4, lh, th.sel_bg);
                }
                let fg = if n == sel { th.sel_fg } else { th.fg };
                let bx = x0 + if tabs.is_some() { 0 } else { pad };
                // the closed dropdown: a box with the current value and an arrow, on the right half
                let bw = (w - bx - pad) * 9 / 20;
                let box_x = w - pad - bw;
                cv.text(bx, y, label, fg, ms, box_x - bx - pad);
                cv.rect(box_x, y + 1, bw, lh - 2, fg);
                cv.rect(box_x + 1, y + 2, bw - 2, lh - 4, if n == sel { th.sel_bg } else { th.bg });
                cv.text(box_x + pad, y, value, fg, ms, box_x + bw - lh);
                cv.text(box_x + bw - lh + pad, y, "v", if n == sel { th.sel_fg } else { th.accent }, ms, box_x + bw);
            }
            Row::Item(s) | Row::Icon(s, _) => {
                if n == sel {
                    cv.rect(x0 - pad + 2, y, w - x0 + pad - 4, lh, th.sel_bg);
                }
                let fg = if n == sel {
                    th.sel_fg
                } else if tabs.as_ref().is_some_and(|t| t.focused) {
                    th.dim
                } else {
                    th.fg
                };
                let mut tx = x0 + if tabs.is_some() { 0 } else { pad };
                if let Row::Icon(_, name) = r {
                    // the picture sits in the row's height; an icon without a PNG leaves its space empty so labels line up
                    let side = (lh - 2).max(8) as usize;
                    if let Some(img) = icons::load(name, side) {
                        cv.blit(tx, y + 1, &img);
                    }
                    tx += side as i32 + pad;
                }
                cv.text(tx, y, s, fg, ms, w - pad);
            }
        }
    }
}

// ---- the compositor's side ---------------------------------------------------------------------------------------

/// The settings program as the compositor sees it: at most one, started with the panel, gone when the panel closes.
pub struct Supervisor {
    child: Option<Child>,
    /// the path we were started from: `./install` renames a new build over it
    exe: PathBuf,
}

impl Default for Supervisor {
    fn default() -> Self {
        Supervisor { child: None, exe: std::env::current_exe().unwrap_or_default() }
    }
}

/// The part of the desktop that watches the program: when it dies with the panel still open, the panel is the desktop's again.
pub struct Watch;

impl crate::flows::lifecycle::Component for Watch {
    fn name(&self) -> &'static str {
        "settings-program"
    }
    fn tick(&mut self, d: &mut Desktop) {
        d.settings_watch();
    }
    fn destroy(&mut self, d: &mut Desktop) {
        d.settings_stop();
    }
}

impl Desktop {
    /// Does opening `id` belong to the program: the settings panel and everything under it.
    pub fn settings_wants(&self, id: Id) -> bool {
        self.config.settings_process && crate::flows::hfsm::path_of(id, Id::parent).contains(&Id::Settings)
    }

    /// Start the program (once); false when it cannot be started, so the desktop draws the panel itself.
    pub fn settings_spawn(&mut self) -> bool {
        if let Some(child) = &mut self.setsup.child
            && matches!(child.try_wait(), Ok(None))
        {
            return true;
        }
        match Command::new(&self.setsup.exe).arg("settings").stdin(Stdio::null()).spawn() {
            Ok(child) => {
                self.setsup.child = Some(child);
                true
            }
            Err(e) => {
                tracing::warn!("settings program {}: {e}", self.setsup.exe.display());
                false
            }
        }
    }

    fn settings_stop(&mut self) {
        if let Some(mut child) = self.setsup.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// Once a second: a panel that belongs to the program but has none gets drawn by the desktop; a program without a panel stops.
    pub fn settings_watch(&mut self) {
        let remote = self.menu.as_ref().is_some_and(|m| m.remote);
        let up = self.setsup.child.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None)));
        if remote && !up {
            tracing::warn!("settings program is gone: the panel is the desktop's again");
            if let Some(m) = self.menu.as_mut() {
                m.remote = false;
            }
            self.bar_dirty = true;
        }
        if !remote && up {
            self.settings_stop();
        }
        if !up {
            self.setsup.child = None;
        }
    }

    /// `ctl menu view`: what the program draws. Lines: `open 0|1`, `size W H BAR`, `head`, `count`, `sel N` (-1: the cursor is
    /// on the tabs), `tabs ACTIVE FOCUSED`, `tab LABEL`, then one line per row: `h`, `i`, `I` (icon), `c` (checkbox),
    /// `s` (slider), `k` (colour), `d` (dropdown), fields separated by tabs.
    pub fn menu_view(&self) -> String {
        let Some(menu) = self.menu.as_ref() else { return "open 0".into() };
        let one = |s: &str| s.replace(['\n', '\t', '\r'], " ");
        let (w, h) = self
            .mons
            .get(self.focus_mon)
            .and_then(|m| self.space.output_geometry(&m.output))
            .map_or((1280, 720), |g| (g.size.w, g.size.h));
        let tabs = menu.tabs();
        let (rows, sel) = match &tabs {
            Some(t) if t.focused => {
                let rows = t.id.map(|id| self.menu_level(id).items.into_iter().filter(|e| !matches!(e.act, super::menu::Act::Head)).map(|e| e.row()).collect()).unwrap_or_default();
                (rows, -1)
            }
            _ => {
                let (rows, sel) = menu.rows();
                (rows, sel as i64)
            }
        };
        let mut out = vec![
            "open 1".to_string(),
            format!("size {w} {h} {}", self.config.bar_height()),
            format!("head {}", one(&format!("{} > {}_", menu.crumbs(), menu.query))),
            format!("count {}/{}", menu.visible().len(), menu.selectable()),
            format!("sel {sel}"),
        ];
        if let Some(t) = &tabs {
            out.push(format!("tabs {} {}", t.active, t.focused as u8));
            out.extend(t.labels.iter().map(|l| format!("tab {}", one(l))));
        }
        out.extend(rows.iter().map(|r| match r {
            Row::Head(l) => format!("h\t{}", one(l)),
            Row::Item(l) => format!("i\t{}", one(l)),
            Row::Icon(l, i) => format!("I\t{}\t{}", one(l), one(i)),
            Row::Check(l, on) => format!("c\t{}\t{}", one(l), *on as u8),
            Row::Slider(l, f, v) => format!("s\t{}\t{f}\t{}", one(l), one(v)),
            Row::Color(l, c) => format!("k\t{}\t{}", one(l), theme::hex(*c)),
            Row::Choice(l, v) => format!("d\t{}\t{}", one(l), one(v)),
        }));
        out.join("\n")
    }
}

impl Menu {
    /// For each drawn row, the index into `visible()` it stands for; `None` for a section title. The click of the program
    /// names a drawn row, this says which entry it is.
    pub fn row_map(&self) -> Vec<Option<usize>> {
        let items = &self.level().items;
        let mut head_of: Vec<Option<&str>> = Vec::with_capacity(items.len());
        let mut cur = None;
        for it in items {
            if matches!(it.act, super::menu::Act::Head) {
                cur = Some(it.label.as_str());
            }
            head_of.push(cur);
        }
        let (mut map, mut last) = (Vec::new(), None);
        for (n, &i) in self.visible().iter().enumerate() {
            if head_of[i] != last {
                last = head_of[i];
                if last.is_some() {
                    map.push(None);
                }
            }
            map.push(Some(n));
        }
        map
    }
}

// ---- the other end of `menu view` --------------------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
struct View {
    open: bool,
    /// the output: width, height, bar height
    size: (i32, i32, i32),
    head: String,
    count: String,
    /// `None`: the cursor is on the tabs
    sel: Option<usize>,
    tabs: Option<Tabs>,
    rows: Vec<Row>,
}

fn decode(text: &str) -> View {
    let mut v = View::default();
    let mut labels = Vec::new();
    let mut tab_at = None;
    for line in text.lines() {
        let f: Vec<&str> = line.split('\t').collect();
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match (f[0], f.get(1), f.get(2), f.get(3)) {
            ("h", Some(l), ..) => v.rows.push(Row::Head(l.to_string())),
            ("i", Some(l), ..) => v.rows.push(Row::Item(l.to_string())),
            ("I", Some(l), Some(i), _) => v.rows.push(Row::Icon(l.to_string(), i.to_string())),
            ("c", Some(l), Some(on), _) => v.rows.push(Row::Check(l.to_string(), *on == "1")),
            ("s", Some(l), Some(fr), Some(t)) => v.rows.push(Row::Slider(l.to_string(), fr.parse().unwrap_or(0.0), t.to_string())),
            ("k", Some(l), Some(c), _) => v.rows.push(Row::Color(l.to_string(), theme::parse_rgb(c).unwrap_or_default())),
            ("d", Some(l), Some(x), _) => v.rows.push(Row::Choice(l.to_string(), x.to_string())),
            _ => match word {
                "open" => v.open = rest == "1",
                "size" => {
                    let n: Vec<i32> = rest.split(' ').filter_map(|x| x.parse().ok()).collect();
                    if let [w, h, bar] = n[..] {
                        v.size = (w, h, bar);
                    }
                }
                "head" => v.head = rest.to_string(),
                "count" => v.count = rest.to_string(),
                "sel" => v.sel = rest.parse::<i64>().ok().and_then(|n| usize::try_from(n).ok()),
                "tabs" => tab_at = rest.split_once(' ').and_then(|(a, f)| Some((a.parse().ok()?, f == "1"))),
                "tab" => labels.push(rest.to_string()),
                _ => {}
            },
        }
    }
    if let Some((active, focused)) = tab_at {
        v.tabs = Some(Tabs { labels, active, focused, id: None });
    }
    v
}

// ---- the program -------------------------------------------------------------------------------------------------------

/// The sizes of the panel for an output: the compositor's own rules, so the program looks like the panel it replaces.
struct Geo {
    ms: i32,
    lh: i32,
    tabw: i32,
    w: i32,
    h: i32,
    pad: i32,
}

fn geo(v: &View, scale: i32) -> Geo {
    let f = Font::current();
    let (sw, sh, bh) = v.size;
    let ms = if sh >= 900 { scale * 2 } else { scale };
    let lh = f.h * ms;
    let tabw = v.tabs.as_ref().map_or(0, |t| (t.labels.iter().map(|l| l.chars().count()).max().unwrap_or(0) as i32 + 3) * f.w * ms);
    let wide = if v.tabs.is_some() { 4 } else { 3 };
    let w = (sw * wide / 5).clamp(320.min(sw), 110 * f.w * ms + tabw).min(sw - 16);
    Geo { ms, lh, tabw, w, h: ((sh - bh) * 4 / 5).max(120), pad: 6 }
}

/// How many rows fit under the header.
fn capacity(g: &Geo) -> usize {
    (((g.h - 2 * g.pad) / g.lh - 2).max(1)) as usize
}

/// The first drawn row, so that the cursor row is the last one shown at the latest.
fn first_row(v: &View, g: &Geo) -> usize {
    v.sel.map_or(0, |s| (s + 1).saturating_sub(capacity(g)))
}

fn paint(v: &View, c: &super::super::config::Config, g: &Geo) -> Vec<u32> {
    let th = &c.theme;
    let nrows = capacity(g);
    let first = first_row(v, g);
    let shown: Vec<Row> = v.rows.iter().skip(first).take(nrows).cloned().collect();
    let sel = v.sel.map_or(usize::MAX, |s| s - first);
    let mut cv = Canvas::new(g.w, g.h, th.bg);
    draw_menu(&mut cv, th, &Draw { shown: &shown, tabs: v.tabs.as_ref(), sel, head: &v.head, count: &v.count, w: g.w, h: g.h, pad: g.pad, ms: g.ms, lh: g.lh, tabw: g.tabw, nrows });
    cv.px.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect()
}

/// What a key says to the panel, as a `ctl menu` line (the same words the compositor's own panel uses).
fn key_line(k: Key, m: &Mods) -> Option<String> {
    if m.ctrl {
        return match k {
            Key::Char('n' | 'j') => Some("key down".into()),
            Key::Char('p' | 'k') => Some("key up".into()),
            Key::Char('g' | 'c') => Some("key esc".into()),
            Key::Char('h') => Some("key backspace".into()),
            Key::Char('m') => Some("key enter".into()),
            _ => None,
        };
    }
    Some(match k {
        Key::Esc => "key esc".into(),
        Key::Enter => "key enter".into(),
        Key::Backspace => "key backspace".into(),
        Key::Left => "key left".into(),
        Key::Right => "key right".into(),
        Key::Up | Key::BackTab => "key up".into(),
        Key::Down | Key::Tab => "key down".into(),
        Key::PageUp => "key pageup".into(),
        Key::PageDown => "key pagedown".into(),
        Key::Char(' ') => "key space".into(),
        Key::Char(c) if !c.is_control() && !m.alt => format!("type {c}"),
        _ => return None,
    })
}

/// What a click at (x, y) says: a tab (`tab N`) or a row (`pick N`, counted from the first row of the list).
fn click_line(v: &View, g: &Geo, x: i32, y: i32) -> Option<String> {
    let line = (y - g.pad) / g.lh - 2;
    if y < g.pad || line < 0 {
        return None;
    }
    let line = line as usize;
    if v.tabs.is_some() && x < g.tabw {
        let n = v.tabs.as_ref()?.labels.len();
        return (line < n).then(|| format!("tab {line}"));
    }
    let at = first_row(v, g) + line;
    (at < v.rows.len()).then(|| format!("pick {at}"))
}

/// `finedesktop settings`. Returns the process exit code.
pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("finedesktop settings: {e}");
            1
        }
    }
}

fn serve() -> std::io::Result<()> {
    let sock = crate::ipc::socket().ok_or_else(|| std::io::Error::other("no running finedesktop (set FD_SOCK)"))?;
    let (config, _) = barproc::decode(&crate::ipc::request(&sock, "state bar")?);
    if let Err(e) = Font::select(&config.font) {
        eprintln!("finedesktop settings: {e}");
        let _ = Font::select("");
    }
    let mut view = decode(&crate::ipc::request(&sock, "menu view")?);
    if !view.open {
        return Ok(());
    }
    let mut g = geo(&view, config.font_scale);
    let mut conn = wire::connect()?;
    let (registry, globals) = wl::registry(&mut conn)?;
    let spec = panel::Spec { namespace: NAMESPACE.into(), layer: panel::LAYER_OVERLAY, anchor: 0, size: (g.w as u32, g.h as u32), exclusive: -1, keyboard: panel::KEYBOARD_EXCLUSIVE };
    let mut shown = Panel::open(&mut conn, registry, &globals, &spec)?;
    let mut seat = Seat::bind(&mut conn, registry, &globals, 1, 1)?;
    let mut dirty = true;
    loop {
        if dirty {
            let (w, h) = shown.size();
            // the panel may have been given another size than asked for: draw what it is
            g.w = w as i32;
            g.h = h as i32;
            shown.draw(&mut conn, &paint(&view, &config, &g))?;
            dirty = false;
        }
        // a quarter of a second: the panel also changes under `ctl` lines typed elsewhere
        let wait = seat.next_repeat(Instant::now()).unwrap_or(Duration::from_millis(250)).min(Duration::from_millis(250)).as_millis() as i32;
        let mut fd = libc::pollfd { fd: conn.raw_fd(), events: libc::POLLIN, revents: 0 };
        if unsafe { libc::poll(&mut fd, 1, wait.max(1)) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        let mut events = seat.repeat(Instant::now());
        if fd.revents != 0 {
            conn.fill()?;
            while let Some(m) = conn.take()? {
                match shown.handle(&mut conn, &m)? {
                    panel::State::Closed => {
                        let _ = crate::ipc::request(&sock, "menu close");
                        return Ok(());
                    }
                    panel::State::Resized => dirty = true,
                    panel::State::Open => {}
                }
                events.extend(seat.handle(&mut conn, &m)?);
            }
        }
        for ev in events {
            let line = match ev {
                Event::Key(k, m) => key_line(k, &m),
                Event::Mouse(MouseKind::Down(0), x, y, _) => click_line(&view, &g, x, y),
                Event::Mouse(MouseKind::WheelUp, ..) => Some("key up".into()),
                Event::Mouse(MouseKind::WheelDown, ..) => Some("key down".into()),
                _ => None,
            };
            if let Some(line) = line {
                crate::ipc::request(&sock, &format!("menu {line}"))?;
            }
        }
        let now = decode(&crate::ipc::request(&sock, "menu view")?);
        if !now.open {
            return Ok(());
        }
        if now != view {
            view = now;
            dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_view_survives_the_trip() {
        let text = "open 1\nsize 1920 1080 22\nhead Menu > Settings > Look_\ncount 3/4\nsel 2\ntabs 1 0\ntab Look\ntab Input\nh\tTheme\ni\tNames\nc\tMouse follows focus\t1\ns\tScale\t0.5\t1.50\nk\tBackground\t#102030\nd\tLanguage\tpl\nI\tFirefox\tfirefox";
        let v = decode(text);
        assert!(v.open);
        assert_eq!(v.size, (1920, 1080, 22));
        assert_eq!(v.sel, Some(2));
        assert_eq!(v.tabs.as_ref().map(|t| (t.labels.clone(), t.active, t.focused)), Some((vec!["Look".to_string(), "Input".to_string()], 1, false)));
        assert_eq!(
            v.rows,
            vec![
                Row::Head("Theme".into()),
                Row::Item("Names".into()),
                Row::Check("Mouse follows focus".into(), true),
                Row::Slider("Scale".into(), 0.5, "1.50".into()),
                Row::Color("Background".into(), [0x10, 0x20, 0x30]),
                Row::Choice("Language".into(), "pl".into()),
                Row::Icon("Firefox".into(), "firefox".into()),
            ]
        );
        assert!(!decode("open 0").open);
        assert_eq!(decode("sel -1").sel, None, "the cursor is on the tabs");
    }

    #[test]
    fn keys_become_the_words_of_the_desktops_own_panel() {
        assert_eq!(key_line(Key::Down, &Mods::NONE).as_deref(), Some("key down"));
        assert_eq!(key_line(Key::Char(' '), &Mods::NONE).as_deref(), Some("key space"));
        assert_eq!(key_line(Key::Char('x'), &Mods::NONE).as_deref(), Some("type x"));
        assert_eq!(key_line(Key::Char('n'), &Mods::CTRL).as_deref(), Some("key down"));
        assert_eq!(key_line(Key::Char('x'), &Mods::CTRL), None);
        assert_eq!(key_line(Key::F(1), &Mods::NONE), None);
    }

    #[test]
    fn a_click_names_a_tab_or_a_drawn_row() {
        let v = decode("open 1\nsize 1920 1080 22\nsel 0\ntabs 0 0\ntab Look\ntab Input\ni\ta\ni\tb\ni\tc");
        let g = geo(&v, 1);
        let y = |line: i32| g.pad + (line + 2) * g.lh + 1;
        assert_eq!(click_line(&v, &g, 3, y(1)).as_deref(), Some("tab 1"));
        assert_eq!(click_line(&v, &g, 3, y(2)), None, "below the last tab");
        assert_eq!(click_line(&v, &g, g.tabw + 20, y(2)).as_deref(), Some("pick 2"));
        assert_eq!(click_line(&v, &g, g.tabw + 20, y(3)), None, "below the last row");
        assert_eq!(click_line(&v, &g, g.tabw + 20, 1), None, "on the header");
    }

    #[test]
    fn the_cursor_row_stays_in_view() {
        let rows: String = (0..200).map(|n| format!("i\trow {n}\n")).collect();
        let v = decode(&format!("open 1\nsize 1280 720 22\nsel 150\n{rows}"));
        let g = geo(&v, 1);
        let first = first_row(&v, &g);
        assert!(first <= 150 && 150 < first + capacity(&g));
        assert_eq!(first_row(&decode("open 1\nsel -1\ni\tx"), &g), 0);
    }
}
