//! The status bar as its own program, `finedesktop bar`: one layer-shell panel per monitor, fed by `ctl state bar`
//! and redrawn on the `bar` event. The compositor starts it and starts it again when it dies, so a new build of the
//! bar needs only `ctl bar restart`. Windows are not involved: the compositor goes on reserving the row, the panel
//! only paints it. The built-in bar is drawn instead with `bar_process = off`, after `ctl disable bar`, or when the
//! program keeps dying.

use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    io::{Read, Write},
    os::{fd::AsRawFd, unix::net::UnixStream},
    path::PathBuf,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

use lazyui::wl::{
    self,
    panel::{self, Panel},
    wire,
};

use super::{
    bar::{self, Facts},
    font::{Canvas, Font},
    theme::{COLOR_KEYS, hex, parse_rgb},
    widgets::Widgets,
};
use crate::{
    Desktop,
    config::{BarPos, Config},
    flows::lifecycle::Component,
};

/// Layer-shell namespace of a bar panel: the rest is the monitor it belongs on (see `handlers/layer_shell.rs`).
pub const NAMESPACE: &str = "finedesktop-bar@";

/// A run shorter than this counts as a failed start.
const QUICK: Duration = Duration::from_secs(10);
const GIVE_UP: u32 = 3;

// ---- what goes over the control socket ------------------------------------------------------------------------

/// Everything the bar program cannot know by itself.
#[derive(Debug, Default, PartialEq)]
pub(super) struct View {
    height: i32,
    vol: Option<(u32, bool)>,
    mic: Option<(u32, bool)>,
    monitors: Vec<(String, Facts)>,
}

/// The reply to `ctl state bar`. The settings go along because themes, modes and `ctl bar` change them in the running
/// compositor only; `cfg` lines are config file lines.
fn encode(c: &Config, v: &View) -> String {
    let one = |s: &str| s.replace(['\n', '\t', '\r'], " ");
    let pos = match c.bar {
        BarPos::Top => "top",
        BarPos::Bottom => "bottom",
        BarPos::Off => "off",
    };
    let mut cfg = vec![
        format!("bar = {pos}"),
        format!("font = {}", c.font),
        format!("font_scale = {}", c.font_scale),
        format!("language = {}", c.language),
        // the launcher program starts terminal applications with it
        format!("terminal = {}", c.terminal),
        format!("bar_left = {}", c.bar_left.join(" ")),
        format!("bar_center = {}", c.bar_center.join(" ")),
        format!("bar_right = {}", c.bar_right.join(" ")),
        format!("date_format = {}", c.date_format),
        format!("clock_format = {}", c.clock_format),
        format!("bar_interval = {}", c.bar_interval),
        format!("widgets = {}", if c.widgets { "on" } else { "off" }),
    ];
    if !c.disk.is_empty() {
        cfg.push(format!("disk = {}", c.disk));
    }
    cfg.extend(c.segments.iter().map(|s| format!("segment = {} {} {}", s.name, s.every, s.cmd)));
    let mut out: Vec<String> = cfg.iter().map(|l| format!("cfg {}", one(l))).collect();
    out.push(format!("theme {}", c.theme.name));
    out.extend(COLOR_KEYS.iter().filter_map(|(k, _)| c.theme.color(k).map(|rgb| format!("color {k} {}", hex(rgb)))));
    out.push(format!("height {}", v.height));
    for (key, level) in [("vol", v.vol), ("mic", v.mic)] {
        if let Some((percent, muted)) = level {
            out.push(format!("{key} {percent} {}", muted as u8));
        }
    }
    // the notification is the same on every monitor
    if let Some((_, f)) = v.monitors.first() {
        if let Some((app, text)) = &f.note {
            out.push(format!("note {}\t{}", one(app), one(text)));
        }
        if let Some(missed) = f.dnd {
            out.push(format!("dnd {missed}"));
        }
    }
    out.extend(v.monitors.iter().map(|(name, f)| format!("mon {name} {} {} {} {}", f.cur, f.workspaces, f.occupied, f.layout)));
    out.join("\n")
}

/// The other end of `encode`. Lines it does not know are skipped, so an older bar can talk to a newer compositor.
pub(super) fn decode(text: &str) -> (Config, View) {
    let mut c = Config::default();
    let mut v = View::default();
    let (mut note, mut dnd) = (None, None);
    let level = |s: &str| s.split_once(' ').and_then(|(p, m)| Some((p.parse().ok()?, m == "1")));
    for line in text.lines() {
        let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
        match word {
            "cfg" => {
                for e in c.apply(rest) {
                    eprintln!("finedesktop bar: {rest}: {e}");
                }
            }
            "theme" => c.theme.name = rest.to_string(),
            "color" => {
                if let Some((key, Ok(rgb))) = rest.split_once(' ').map(|(k, h)| (k, parse_rgb(h))) {
                    c.theme.set_color(key, rgb);
                }
            }
            "height" => v.height = rest.parse().unwrap_or(0),
            "vol" => v.vol = level(rest),
            "mic" => v.mic = level(rest),
            "note" => note = rest.split_once('\t').map(|(a, t)| (a.to_string(), t.to_string())),
            "dnd" => dnd = rest.parse().ok(),
            "mon" => {
                let p: Vec<&str> = rest.splitn(5, ' ').collect();
                if let [name, cur, n, occupied, layout] = p[..]
                    && let (Ok(cur), Ok(workspaces), Ok(occupied)) = (cur.parse(), n.parse(), occupied.parse()) {
                        v.monitors.push((name.to_string(), Facts { cur, workspaces, occupied, layout: layout.to_string(), ..Facts::default() }));
                    }
            }
            _ => {}
        }
    }
    for (_, f) in &mut v.monitors {
        f.note = note.clone();
        f.dnd = dnd;
    }
    (c, v)
}

// ---- the compositor's side --------------------------------------------------------------------------------------

/// The bar program as the compositor sees it.
pub struct Supervisor {
    child: Option<Child>,
    started: Instant,
    quick: u32,
    /// the program paints the bar; the compositor does not
    pub external: bool,
    /// the path we were started from: `./install` renames a new build over it
    exe: PathBuf,
}

impl Default for Supervisor {
    fn default() -> Self {
        Supervisor { child: None, started: Instant::now(), quick: 0, external: false, exe: std::env::current_exe().unwrap_or_default() }
    }
}

pub struct Bar;

impl Component for Bar {
    fn name(&self) -> &'static str {
        "bar"
    }
    fn start(&mut self, d: &mut Desktop) {
        d.bar_supervise();
    }
    fn tick(&mut self, d: &mut Desktop) {
        d.bar_supervise();
    }
    fn restart(&mut self, d: &mut Desktop) {
        d.bar_restart();
    }
    fn enabled(&mut self, d: &mut Desktop) {
        d.bar_restart();
    }
    fn disabled(&mut self, d: &mut Desktop) {
        d.bar_stop();
    }
    fn destroy(&mut self, d: &mut Desktop) {
        d.bar_stop();
    }
}

impl Desktop {
    /// `ctl state bar`.
    pub fn bar_state(&self) -> String {
        let (vol, mic) = {
            let sh = self.widgets.shared.lock().unwrap();
            (sh.vol, sh.mic)
        };
        let monitors = (0..self.mons.len()).map(|mi| (self.mons[mi].output.name(), self.bar_facts(mi))).collect();
        encode(&self.config, &View { height: self.config.bar_height(), vol, mic, monitors })
    }

    /// Once a second: start the program if it should run and does not; give up on one that keeps dying.
    pub fn bar_supervise(&mut self) {
        if !self.config.bar_process {
            return self.bar_stop();
        }
        if let Some(child) = &mut self.barsup.child {
            match child.try_wait() {
                Ok(None) => return,
                end => {
                    tracing::warn!("bar program ended: {end:?}");
                    self.barsup.child = None;
                    self.barsup.quick = if self.barsup.started.elapsed() < QUICK { self.barsup.quick + 1 } else { 0 };
                }
            }
        }
        if self.barsup.quick >= GIVE_UP {
            if self.barsup.external {
                self.bar_painted_by_program(false);
                self.notify_cmd("the bar program keeps dying: drawing the built-in bar (ctl bar restart tries again)");
            }
            return;
        }
        self.barsup.started = Instant::now();
        match Command::new(&self.barsup.exe).arg("bar").stdin(Stdio::null()).spawn() {
            Ok(child) => {
                self.barsup.child = Some(child);
                self.bar_painted_by_program(true);
            }
            Err(e) => {
                tracing::warn!("bar program {}: {e}", self.barsup.exe.display());
                self.barsup.quick += 1;
                self.bar_painted_by_program(false);
            }
        }
    }

    fn bar_kill(&mut self) {
        if let Some(mut child) = self.barsup.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    /// No program: the built-in bar is back.
    pub fn bar_stop(&mut self) {
        self.bar_kill();
        self.bar_painted_by_program(false);
    }

    /// `ctl bar restart`: a fresh program, from the binary that is on disk now.
    pub fn bar_restart(&mut self) {
        self.bar_kill();
        self.barsup.quick = 0;
        self.bar_supervise();
    }

    fn bar_painted_by_program(&mut self, yes: bool) {
        if self.barsup.external == yes {
            return;
        }
        self.barsup.external = yes;
        // the user's segment commands run where the bar is painted, not twice
        self.widgets.painted_elsewhere(yes);
        self.bar_dirty = true;
    }
}

// ---- the program --------------------------------------------------------------------------------------------------

struct Shown {
    conn: wire::Conn,
    panel: Panel,
    /// hash of what is on screen, 0: nothing yet
    drawn: u64,
}

fn open(monitor: &str, pos: BarPos, height: u32) -> std::io::Result<Shown> {
    let mut conn = wire::connect()?;
    let (registry, globals) = wl::registry(&mut conn)?;
    let edge = if pos == BarPos::Bottom { panel::ANCHOR_BOTTOM } else { panel::ANCHOR_TOP };
    let spec = panel::Spec {
        namespace: format!("{NAMESPACE}{monitor}"),
        layer: panel::LAYER_TOP,
        anchor: edge | panel::ANCHOR_LEFT | panel::ANCHOR_RIGHT,
        size: (0, height),
        // the compositor keeps the row free itself, so windows do not move while this program restarts
        exclusive: -1,
        keyboard: panel::KEYBOARD_NONE,
    };
    let panel = Panel::open(&mut conn, registry, &globals, &spec)?;
    Ok(Shown { conn, panel, drawn: 0 })
}

/// `finedesktop bar`: runs until the compositor goes away. Returns the process exit code.
pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("finedesktop bar: {e}");
            1
        }
    }
}

fn serve() -> std::io::Result<()> {
    let sock = crate::ipc::socket().ok_or_else(|| std::io::Error::other("no running finedesktop (set FD_SOCK)"))?;
    let mut events = UnixStream::connect(&sock)?;
    writeln!(events, "subscribe bar")?;
    let widgets = Widgets::start();
    let mut panels: HashMap<String, Shown> = HashMap::new();
    let (mut settings, mut font, mut shape) = (String::new(), None, (BarPos::Off, 0));
    let mut state = crate::ipc::request(&sock, "state bar")?;
    loop {
        if state.starts_with("error:") {
            return Err(std::io::Error::other(state.trim().to_string()));
        }
        let (c, view) = decode(&state);
        let wanted: String = state.lines().filter(|l| l.starts_with("cfg ")).collect();
        if wanted != settings {
            settings = wanted;
            widgets.configure(&c);
        }
        if font.as_ref() != Some(&c.font) {
            // like the compositor: a font that cannot be read leaves the built-in one
            if let Err(e) = Font::select(&c.font) {
                eprintln!("finedesktop bar: {e}");
                let _ = Font::select("");
            }
            font = Some(c.font.clone());
            panels.values_mut().for_each(|p| p.drawn = 0);
        }
        // another edge or height needs new surfaces
        if shape != (c.bar, view.height) {
            shape = (c.bar, view.height);
            panels.clear();
        }
        let visible = c.bar != BarPos::Off && view.height > 0;
        panels.retain(|name, _| view.monitors.iter().any(|(m, _)| m == name));
        let looks: String = state.lines().filter(|l| l.starts_with("cfg ") || l.starts_with("theme ") || l.starts_with("color ")).collect();
        for (name, facts) in view.monitors.iter().filter(|_| visible) {
            if !panels.contains_key(name) {
                match open(name, c.bar, view.height as u32) {
                    Ok(p) => {
                        panels.insert(name.clone(), p);
                    }
                    Err(e) => eprintln!("finedesktop bar: {name}: {e}"),
                }
            }
            let Some(shown) = panels.get_mut(name) else { continue };
            let zones = {
                let mut sh = widgets.shared.lock().unwrap();
                // the compositor knows a volume key at once, our own sample comes later
                (sh.vol, sh.mic) = (view.vol, view.mic);
                bar::items(&c, facts, &sh)
            };
            let (w, h) = shown.panel.size();
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (&zones, w, h, &looks).hash(&mut hasher);
            let hash = hasher.finish().max(1);
            if hash != shown.drawn {
                let mut canvas = Canvas::new(w as i32, h as i32, c.theme.bar_bg);
                bar::paint(&mut canvas, &zones, w as i32, h as i32, c.font_scale, &c.theme, c.bar);
                let argb: Vec<u32> = canvas.px.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect();
                shown.panel.draw(&mut shown.conn, &argb)?;
                shown.drawn = hash;
            }
        }

        // sleep until the compositor says something, a second at most
        let names: Vec<String> = panels.keys().cloned().collect();
        let mut fds: Vec<libc::pollfd> = std::iter::once(events.as_raw_fd())
            .chain(names.iter().map(|n| panels[n].conn.raw_fd()))
            .map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 })
            .collect();
        let ready = unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as libc::nfds_t, 1000) };
        if ready < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() != std::io::ErrorKind::Interrupted {
                return Err(e);
            }
            continue;
        }
        for (name, fd) in names.iter().zip(&fds[1..]) {
            if fd.revents != 0 && !pump(panels.get_mut(name).unwrap()) {
                panels.remove(name);
            }
        }
        if fds[0].revents != 0 {
            let mut lines = [0u8; 4096];
            if events.read(&mut lines)? == 0 {
                return Ok(());
            }
        }
        if ready == 0 || fds[0].revents != 0 {
            state = crate::ipc::request(&sock, "state bar")?;
        }
    }
}

/// Read what the compositor sent about one panel. False: the panel is gone.
fn pump(s: &mut Shown) -> bool {
    if s.conn.fill().is_err() {
        return false;
    }
    loop {
        match s.conn.take() {
            Ok(None) => return true,
            Ok(Some(m)) => match s.panel.handle(&mut s.conn, &m) {
                Ok(panel::State::Open) => {}
                Ok(panel::State::Resized) => s.drawn = 0,
                Ok(panel::State::Closed) => return false,
                Err(e) => {
                    eprintln!("finedesktop bar: {e}");
                    return false;
                }
            },
            Err(e) => {
                eprintln!("finedesktop bar: {e}");
                return false;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bar_program_reads_back_what_the_compositor_wrote() {
        let mut c = Config::default();
        assert!(c.apply("bar = bottom\nbar_left =\nbar_center = tags layout\nbar_right = vol mine time\nfont_scale = 2\nsegment = mine 7 echo #ff0000 hi").is_empty());
        c.theme.name = "mine".into();
        assert!(c.theme.set_color("accent", [1, 2, 3]));
        let facts = Facts { cur: 2, workspaces: 9, occupied: 0b1_0000_0101, layout: "tile".into(), note: Some(("mail".into(), "two\nlines".into())), dnd: Some(3) };
        let second = Facts { cur: 0, layout: "monocle".into(), ..facts.clone() };
        let view = View { height: 38, vol: Some((55, true)), mic: None, monitors: vec![("DP-1".into(), facts), ("DVI-D-1".into(), second)] };
        let (got, mut seen) = decode(&format!("{}\nsomething new 1", encode(&c, &view)));
        assert_eq!((got.bar, got.font_scale, got.theme.name.as_str(), got.theme.accent), (BarPos::Bottom, 2, "mine", [1, 2, 3]));
        assert_eq!((&got.bar_left, &got.bar_center, &got.bar_right), (&c.bar_left, &c.bar_center, &c.bar_right));
        assert_eq!((got.segments.len(), got.segments[0].every, got.segments[0].cmd.as_str()), (1, 7, "echo #ff0000 hi"));
        assert_eq!(seen.monitors[0].1.note, Some(("mail".into(), "two lines".into())), "a newline cannot start a new line of the reply");
        seen.monitors.iter_mut().for_each(|(_, f)| f.note = view.monitors[0].1.note.clone());
        assert_eq!(seen, view);
    }
}
