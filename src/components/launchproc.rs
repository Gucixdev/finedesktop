//! The launcher as its own program, `finedesktop launcher`: one layer-shell panel in the middle of the screen with
//! the keyboard to itself, your apps, power, backup jobs, files and every command on PATH, type to filter, Enter runs
//! the row. Super+W (`ctl menu launch`) starts it and, while it is up, stops it. It lives for one use, so every start
//! is the binary that is on disk now: after `./install` there is nothing to restart. Switched on with
//! `launcher_process` (the default); off, Super+W opens the menu panel of the desktop as before.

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
    menu::{self, Act, Entry},
};
use crate::Desktop;

/// Layer-shell namespace of the panel.
pub const NAMESPACE: &str = "finedesktop-launcher";
const WIDTH: u32 = 640;
const HEIGHT: u32 = 440;

// ---- the compositor's side ---------------------------------------------------------------------------------------

/// The launcher program as the compositor sees it: at most one, started by the key and stopped by the same key.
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

impl Desktop {
    /// `ctl menu launch` with `launcher_process = on`: stop the program when it is up, start it when it is not.
    /// Without a program the menu panel of the desktop is the launcher, so the key never does nothing.
    pub fn launcher_toggle(&mut self) -> String {
        if let Some(mut child) = self.launchsup.child.take()
            && matches!(child.try_wait(), Ok(None))
        {
            let _ = child.kill();
            let _ = child.wait();
            return "ok".into();
        }
        match Command::new(&self.launchsup.exe).arg("launcher").stdin(Stdio::null()).spawn() {
            Ok(child) => {
                self.launchsup.child = Some(child);
                "ok".into()
            }
            Err(e) => {
                tracing::warn!("launcher program {}: {e}", self.launchsup.exe.display());
                self.menu_launch();
                "ok".into()
            }
        }
    }
}

// ---- what is listed and how it is searched ------------------------------------------------------------------------

/// What Enter does with the selected row.
#[derive(Debug)]
enum Do {
    Nothing,
    Close,
    Run(Act),
    /// nothing matched: the text is a command as typed
    Typed(String),
}

enum Row {
    Head(String),
    Item(usize),
}

struct Model {
    items: Vec<Entry>,
    files: Vec<Entry>,
    query: String,
    /// position among the rows that can be run
    sel: usize,
    /// the first row that is drawn
    top: usize,
    /// the answer to the text when it is a sum (Calculator, always shown whatever the text): Enter copies it
    front: Vec<Entry>,
    /// the clipboard history (cliphist), read once at the start; a few of the entries that match the text are listed
    clips: Vec<Entry>,
    /// `wpctl` with these arguments, its output when it worked; a field so that tests do not touch the sound of the machine
    wp: fn(&[&str]) -> Option<String>,
    /// what the text finds on disk; a field so that tests do not depend on the files of the machine
    find: fn(&str) -> Vec<Entry>,
}

/// The same list as the root of the menu panel's launcher, minus the parts that need the desktop itself.
fn entries() -> Vec<Entry> {
    let mut v = Vec::new();
    let apps = super::apps::scan();
    if !apps.is_empty() {
        v.push(menu::head("Apps"));
        v.extend(apps.iter().map(|a| Entry { icon: Some(a.icon.clone()).filter(|i| !i.is_empty()), label: a.name.clone(), act: Act::Run { cmd: a.exec.clone(), terminal: a.terminal } }));
    }
    v.push(menu::head("Power"));
    v.extend(menu::POWER.iter().map(|s| menu::e(&format!("power: {s}"), Act::Ctl(format!("session {s}")))));
    // the panels of the desktop itself: the launcher closes and the menu panel opens on the page
    v.push(menu::head("Settings"));
    v.extend([("Settings", "settings"), ("Screens", "screens"), ("Sound", "audio"), ("Theme", "themes"), ("Layout", "layouts")].map(|(l, id)| menu::e(l, Act::Ctl(format!("menu open {id}")))));
    v.push(menu::head("Backup"));
    v.extend(menu::backup_entries());
    v.push(menu::head("Commands"));
    v.extend(super::launcher::commands().into_iter().map(|c| Entry { icon: None, label: c.clone(), act: Act::Run { cmd: c, terminal: false } }));
    v
}

impl Model {
    fn new(items: Vec<Entry>) -> Model {
        Model { items, front: Vec::new(), clips: Vec::new(), files: Vec::new(), query: String::new(), sel: 0, top: 0, wp: |_| None, find: menu::file_hits }
    }

    /// Everything the list can hold: the fixed part, then the files that the text found.
    fn all(&self) -> impl Iterator<Item = &Entry> {
        self.front.iter().chain(self.items.iter()).chain(self.files.iter())
    }

    /// The rows to draw and, in order, the entries that can be run. Every word of the text must be in the label;
    /// inside a section the ones that start with the first word come first. A section with nothing left has no title.
    fn rows(&self) -> (Vec<Row>, Vec<usize>) {
        let q = self.query.to_lowercase();
        let words: Vec<&str> = q.split_whitespace().collect();
        let (mut group, mut found) = (0usize, Vec::new());
        let mut heads: Vec<String> = vec![String::new()];
        for (i, it) in self.all().enumerate() {
            if matches!(it.act, Act::Head) {
                group += 1;
                heads.push(crate::i18n::tr(&it.label));
                continue;
            }
            let l = crate::i18n::searchable(&it.label);
            if i < self.front.len() || words.iter().all(|w| l.contains(w)) {
                found.push((group, i >= self.front.len() && !words.first().is_some_and(|f| l.starts_with(f)), i));
            }
        }
        found.sort_by_key(|&(g, p, _)| (g, p));
        let (mut rows, mut last) = (Vec::new(), usize::MAX);
        for &(g, _, i) in &found {
            if g != last {
                last = g;
                if g > 0 {
                    rows.push(Row::Head(heads[g].clone()));
                }
            }
            rows.push(Row::Item(i));
        }
        (rows, found.into_iter().map(|x| x.2).collect())
    }

    fn typed(&mut self) {
        self.top = 0;
        self.files.clear();
        self.front_build();
        // with no text the cursor starts on the first app, not on a slider; a typed sum is picked at once
        self.sel = if self.query.trim().is_empty() { self.front.iter().filter(|e| !matches!(e.act, Act::Head)).count() } else { 0 };
        let hits = (self.find)(self.query.trim());
        if !hits.is_empty() {
            self.files.push(menu::head("Files"));
            self.files.extend(hits);
        }
        // only for a text of two letters or more, and only the newest few: the history is long and mostly noise
        let words: Vec<String> = self.query.to_lowercase().split_whitespace().map(String::from).collect();
        if self.query.trim().chars().count() >= 2 {
            let found: Vec<Entry> = self.clips.iter().filter(|c| { let l = c.label.to_lowercase(); words.iter().all(|w| l.contains(w.as_str())) }).take(5).cloned().collect();
            if !found.is_empty() {
                self.files.push(menu::head("Clipboard"));
                self.files.extend(found);
            }
        }
    }

    /// A click on the row under `y` (rows start at `head`, `line` high, the first shown is `top`) runs it; a title or the gap does nothing.
    fn click(&mut self, y: i32, head: i32, line: i32) -> Do {
        if y <= head {
            return Do::Nothing;
        }
        let (rows, picks) = self.rows();
        match rows.get(self.top + ((y - head - 1) / line) as usize) {
            Some(Row::Item(i)) => match picks.iter().position(|p| p == i) {
                Some(n) => {
                    self.sel = n;
                    self.key(Key::Enter, Mods::NONE)
                }
                None => Do::Nothing,
            },
            _ => Do::Nothing,
        }
    }

    /// The wheel moves the selection by three rows and stops at the ends.
    fn wheel(&mut self, down: bool) {
        let n = self.rows().1.len();
        self.sel = if down { (self.sel + 3).min(n.saturating_sub(1)) } else { self.sel.saturating_sub(3) };
    }

    /// What sits above the list: with no text the two sound sliders, with a sum the answer.
    fn front_build(&mut self) {
        self.front.clear();
        let text = self.query.trim();
        if text.is_empty() {
            let rows: Vec<Entry> = [false, true].into_iter().filter_map(|mic| audio_row(mic, (self.wp)(&["get-volume", audio_target(mic)])?)).collect();
            if !rows.is_empty() {
                self.front.push(menu::head("sound: left/right volume, Enter mutes"));
                self.front.extend(rows);
            }
        } else if let Some(v) = super::calc::eval(text).filter(|_| text.parse::<f64>().is_err()) {
            // a bare number is not a sum
            let r = super::calc::show(v);
            self.front = vec![menu::head("Calculator"), Entry { icon: None, label: format!("= {r}"), act: Act::Copy(r) }];
        }
    }

    /// Left / Right on a sound slider: five percent, at most 100.
    fn volume(&mut self, dir: i32) {
        let Some(&i) = self.rows().1.get(self.sel) else { return };
        let Some(Act::Slide { key, .. }) = self.all().nth(i).map(|e| e.act.clone()) else { return };
        let Some((mic, _)) = super::audio::parse_key(key) else { return };
        let step = if dir > 0 { "5%+" } else { "5%-" };
        (self.wp)(&["set-volume", "-l", "1.0", audio_target(mic), step]);
        self.front_build();
    }

    fn key(&mut self, k: Key, m: Mods) -> Do {
        let n = self.rows().1.len();
        match (k, m.ctrl) {
            (Key::Left, _) | (Key::Right, _) => self.volume(if k == Key::Right { 1 } else { -1 }),
            (Key::Esc, _) | (Key::Char('c'), true) => return Do::Close,
            (Key::Enter, _) => {
                if let Some(Act::Slide { key, .. }) = self.rows().1.get(self.sel).and_then(|&i| self.all().nth(i)).map(|e| e.act.clone())
                    && let Some((mic, _)) = super::audio::parse_key(key)
                {
                    (self.wp)(&["set-mute", audio_target(mic), "toggle"]);
                    self.front_build();
                    return Do::Nothing;
                }
                return match self.rows().1.get(self.sel).and_then(|&i| self.all().nth(i)) {
                    Some(e) => Do::Run(e.act.clone()),
                    None if self.query.trim().is_empty() => Do::Close,
                    None => Do::Typed(self.query.trim().to_string()),
                };
            }
            (Key::Down, _) | (Key::Char('n'), true) | (Key::Tab, _) => self.sel = if n == 0 { 0 } else { (self.sel + 1) % n },
            (Key::Up, _) | (Key::Char('p'), true) | (Key::BackTab, _) => self.sel = if n == 0 { 0 } else { (self.sel + n - 1) % n },
            (Key::PageDown, _) => self.sel = (self.sel + 8).min(n.saturating_sub(1)),
            (Key::PageUp, _) => self.sel = self.sel.saturating_sub(8),
            (Key::Home, _) => self.sel = 0,
            (Key::End, _) => self.sel = n.saturating_sub(1),
            (Key::Backspace, _) => {
                self.query.pop();
                self.typed();
            }
            (Key::Char('u'), true) => {
                self.query.clear();
                self.typed();
            }
            (Key::Char(c), false) if !m.alt && !c.is_control() => {
                self.query.push(c);
                self.typed();
            }
            _ => {}
        }
        Do::Nothing
    }
}

// ---- sound ---------------------------------------------------------------------------------------------------------

fn audio_target(mic: bool) -> &'static str {
    if mic { "@DEFAULT_AUDIO_SOURCE@" } else { "@DEFAULT_AUDIO_SINK@" }
}

fn wpctl(args: &[&str]) -> Option<String> {
    let o = Command::new("timeout").arg("1").arg("wpctl").args(args).stderr(Stdio::null()).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).into_owned())
}

/// The slider row of `wpctl get-volume` output (`Volume: 0.50 [MUTED]`); `None` when it says nothing usable.
fn audio_row(mic: bool, out: String) -> Option<Entry> {
    let v: f32 = out.split_whitespace().nth(1)?.parse().ok()?;
    let pct = (v * 100.0).round().clamp(0.0, 100.0) as u32;
    let fill = (pct / 10) as usize;
    let name = if mic { "Microphone" } else { "Speakers" };
    let bar = format!("[{}{}]", "#".repeat(fill), ".".repeat(10 - fill));
    let label = format!("{name:<11}{bar} {pct}%{}", if out.contains("[MUTED]") { "  muted" } else { "" });
    Some(Entry { icon: None, label, act: Act::Slide { key: if mic { "audio_mic" } else { "audio_spk" }, min: 0.0, max: 100.0, step: 5.0, val: pct as f32 } })
}

// ---- drawing -------------------------------------------------------------------------------------------------------

/// Row height and the y of the first row: the click and the drawing must agree on both.
fn geometry(c: &super::super::config::Config) -> (i32, i32) {
    let line = Font::current().h * c.font_scale + 8;
    (line, line + 8)
}

/// Where in `label` the first word of the text sits (byte range), when it can be shown without a doubt.
fn found_at(label: &str, query: &str) -> Option<(usize, usize)> {
    let word = query.split_whitespace().next()?.to_lowercase();
    let low = label.to_lowercase();
    if low.len() != label.len() {
        return None;
    }
    let at = low.find(&word)?;
    (label.is_char_boundary(at) && label.is_char_boundary(at + word.len())).then_some((at, at + word.len()))
}

fn paint(model: &mut Model, c: &super::super::config::Config, w: i32, h: i32) -> Vec<u32> {
    let t = &c.theme;
    let scale = c.font_scale;
    let (line, head) = geometry(c);
    let mut px = Canvas::new(w, h, t.bg);
    px.rect(0, 0, w, 1, t.accent);
    px.rect(0, h - 1, w, 1, t.accent);
    px.rect(0, 0, 1, h, t.accent);
    px.rect(w - 1, 0, 1, h, t.accent);
    px.rect(1, head - 1, w - 2, 1, t.accent);
    let after = px.text(10, 5, "> ", t.accent, scale, w - 10);
    let after = px.text(after, 5, &model.query, t.fg, scale, w - 10);
    px.rect(after, 5, scale.max(1), Font::current().h * scale, t.fg);

    let (rows, picks) = model.rows();
    let fit = (((h - head - 2) / line) as usize).max(1);
    // keep the selected row on the screen
    if let Some(at) = picks.get(model.sel).and_then(|&i| rows.iter().position(|r| matches!(r, Row::Item(x) if *x == i))) {
        if at < model.top {
            model.top = at.saturating_sub(usize::from(at > 0 && matches!(rows[at - 1], Row::Head(_))));
        } else if at >= model.top + fit {
            model.top = at + 1 - fit;
        }
    }
    let all: Vec<&Entry> = model.all().collect();
    // an app without an icon keeps the column of the others, so the names line up
    let icons_on = all.iter().any(|e| e.icon.is_some());
    for (n, row) in rows.iter().skip(model.top).take(fit).enumerate() {
        let y = head + 1 + n as i32 * line;
        match row {
            Row::Head(title) => {
                px.text(10, y + 4, title, t.dim, scale, w - 10);
            }
            Row::Item(i) => {
                let on = picks.get(model.sel) == Some(i);
                let (bg, fg) = if on { (t.sel_bg, t.sel_fg) } else { (t.bg, t.fg) };
                px.rect(1, y, w - 2, line, bg);
                let mut x = 10;
                if let Some(img) = all[*i].icon.as_deref().and_then(|name| icons::load(name, (line - 4) as usize)) {
                    px.blit(x, y + 2, &img);
                }
                if icons_on {
                    x += line;
                }
                let label = crate::i18n::tr(&all[*i].label);
                match found_at(&label, &model.query) {
                    Some((a, b)) => {
                        let x = px.text(x, y + 4, &label[..a], fg, scale, w - 10);
                        let x = px.text(x, y + 4, &label[a..b], if on { fg } else { t.accent }, scale, w - 10);
                        px.text(x, y + 4, &label[b..], fg, scale, w - 10);
                    }
                    None => {
                        px.text(x, y + 4, &label, fg, scale, w - 10);
                    }
                }
            }
        }
    }
    if rows.len() > fit {
        let track = h - head - 3;
        let bar = (track * fit as i32 / rows.len() as i32).max(8);
        let at = (track - bar) * model.top as i32 / (rows.len() - fit) as i32;
        px.rect(w - 4, head + 1 + at, 2, bar, t.dim);
    }
    px.px.as_chunks::<4>().0.iter().map(|p| u32::from_le_bytes([p[0], p[1], p[2], p[3]])).collect()
}

// ---- the program ---------------------------------------------------------------------------------------------------

/// `finedesktop launcher`. Returns the process exit code.
pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("finedesktop launcher: {e}");
            1
        }
    }
}

fn serve() -> std::io::Result<()> {
    let sock = crate::ipc::socket().ok_or_else(|| std::io::Error::other("no running finedesktop (set FD_SOCK)"))?;
    // the theme, the font and the terminal are the desktop's: the same reply as the bar's
    let (config, _) = barproc::decode(&crate::ipc::request(&sock, "state bar")?);
    if let Err(e) = Font::select(&config.font) {
        eprintln!("finedesktop launcher: {e}");
        let _ = Font::select("");
    }
    let mut model = Model::new(entries());
    model.wp = wpctl;
    model.front_build();
    model.sel = model.front.iter().filter(|e| !matches!(e.act, Act::Head)).count();
    model.clips = menu::clip_entries().into_iter().filter(|e| matches!(e.act, Act::Clip(_))).collect();

    let mut conn = wire::connect()?;
    let (registry, globals) = wl::registry(&mut conn)?;
    let spec = panel::Spec { namespace: NAMESPACE.into(), layer: panel::LAYER_OVERLAY, anchor: 0, size: (WIDTH, HEIGHT), exclusive: -1, keyboard: panel::KEYBOARD_EXCLUSIVE };
    let mut shown = Panel::open(&mut conn, registry, &globals, &spec)?;
    let mut seat = Seat::bind(&mut conn, registry, &globals, 1, 1)?;
    let mut dirty = true;
    loop {
        if dirty {
            let (w, h) = shown.size();
            shown.draw(&mut conn, &paint(&mut model, &config, w as i32, h as i32))?;
            dirty = false;
        }
        let wait = seat.next_repeat(Instant::now()).unwrap_or(Duration::from_secs(60)).as_millis() as i32;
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
                    panel::State::Closed => return Ok(()),
                    panel::State::Resized => dirty = true,
                    panel::State::Open => {}
                }
                events.extend(seat.handle(&mut conn, &m)?);
            }
        }
        for ev in events {
            let done = match ev {
                Event::Key(k, m) => model.key(k, m),
                Event::Mouse(MouseKind::Down(0), _, y, _) => model.click(y, geometry(&config).1, geometry(&config).0),
                Event::Mouse(kind @ (MouseKind::WheelUp | MouseKind::WheelDown), ..) => {
                    model.wheel(kind == MouseKind::WheelDown);
                    Do::Nothing
                }
                _ => continue,
            };
            match done {
                Do::Nothing => dirty = true,
                Do::Close => return Ok(()),
                Do::Run(act) => return run_act(&sock, &config.terminal, act),
                Do::Typed(cmd) => return run_act(&sock, &config.terminal, Act::Run { cmd, terminal: false }),
            }
        }
    }
}

/// Start what the row says, the way the menu panel does, and let go of it: the program ends right after.
fn run_act(sock: &std::path::Path, terminal: &str, act: Act) -> std::io::Result<()> {
    match act {
        Act::Run { cmd, terminal: false } => {
            Command::new("sh").arg("-c").arg(&cmd).stdin(Stdio::null()).spawn()?;
        }
        Act::Run { cmd, terminal: true } => {
            let mut parts = terminal.split_whitespace();
            if let Some(bin) = parts.next() {
                Command::new(bin).args(parts).args(["-e", "sh", "-c", &cmd]).stdin(Stdio::null()).spawn()?;
            }
        }
        Act::Ctl(line) => {
            crate::ipc::request(sock, &line)?;
        }
        Act::Clip(id) if id.bytes().all(|b| b.is_ascii_digit()) => {
            Command::new("sh").arg("-c").arg(format!("printf '%s\\t' {id} | cliphist decode | wl-copy")).stdin(Stdio::null()).spawn()?;
        }
        // `--`: a negative result must not read as an option
        Act::Copy(text) => {
            Command::new("wl-copy").args(["--", &text]).stdin(Stdio::null()).spawn()?;
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(cmd: &str) -> Entry {
        Entry { icon: None, label: cmd.into(), act: Act::Run { cmd: cmd.into(), terminal: false } }
    }

    fn model() -> Model {
        let mut m = Model::new(vec![menu::head("Apps"), run("Firefox"), run("Files"), run("Kitty"), menu::head("Commands"), run("fish"), run("zfs")]);
        m.find = |_| Vec::new();
        m
    }

    fn dbg(d: Do) -> String {
        format!("{d:?}")
    }

    fn run_of(cmd: &str) -> String {
        dbg(Do::Run(Act::Run { cmd: cmd.into(), terminal: false }))
    }

    fn typing(m: &mut Model, s: &str) {
        s.chars().for_each(|c| {
            m.key(Key::Char(c), Mods::NONE);
        });
    }

    fn labels(m: &Model) -> Vec<String> {
        let all: Vec<&Entry> = m.all().collect();
        m.rows().0.iter().map(|r| match r { Row::Head(t) => format!("[{t}]"), Row::Item(i) => all[*i].label.clone() }).collect()
    }

    #[test]
    fn nothing_typed_lists_every_section() {
        assert_eq!(labels(&model()), ["[Apps]", "Firefox", "Files", "Kitty", "[Commands]", "fish", "zfs"]);
    }

    #[test]
    fn the_text_filters_and_a_section_with_nothing_left_loses_its_title() {
        let mut m = model();
        typing(&mut m, "fi");
        assert_eq!(labels(&m), ["[Apps]", "Firefox", "Files", "[Commands]", "fish"]);
        typing(&mut m, "re");
        assert_eq!(labels(&m), ["[Apps]", "Firefox"]);
    }

    #[test]
    fn a_name_that_starts_with_the_word_comes_before_one_that_only_has_it() {
        let mut m = model();
        typing(&mut m, "fs");
        assert_eq!(labels(&m), ["[Commands]", "zfs"]);
        let mut m = Model::new(vec![menu::head("A"), run("xfi"), run("fia")]);
        m.find = |_| Vec::new();
        typing(&mut m, "fi");
        assert_eq!(labels(&m), ["[A]", "fia", "xfi"]);
    }

    #[test]
    fn enter_runs_the_selected_row_and_the_arrows_wrap() {
        let mut m = model();
        m.key(Key::Down, Mods::NONE);
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), run_of("Files"));
        m.key(Key::Up, Mods::NONE);
        m.key(Key::Up, Mods::NONE);
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), run_of("zfs"));
    }

    #[test]
    fn text_that_matches_nothing_runs_as_typed_and_an_empty_line_closes() {
        let mut m = model();
        assert_eq!(dbg(m.key(Key::Esc, Mods::NONE)), "Close");
        typing(&mut m, "qqq --x");
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), r#"Typed("qqq --x")"#);
        m.key(Key::Char('u'), Mods::CTRL);
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), run_of("Firefox"));
        let mut empty = Model::new(Vec::new());
        empty.find = |_| Vec::new();
        assert_eq!(dbg(empty.key(Key::Enter, Mods::NONE)), "Close");
    }

    #[test]
    fn typing_goes_back_to_the_first_row_and_control_keys_are_not_text() {
        let mut m = model();
        m.key(Key::Down, Mods::NONE);
        typing(&mut m, "f");
        assert_eq!(m.sel, 0);
        m.key(Key::Char('x'), Mods::CTRL);
        m.key(Key::Char('x'), Mods::ALT);
        assert_eq!(m.query, "f");
        m.key(Key::Backspace, Mods::NONE);
        assert_eq!(m.query, "");
    }

    #[test]
    fn the_list_has_the_power_section_and_the_apps_of_this_machine() {
        let v = entries();
        assert!(v.iter().any(|e| e.label == "power: lock" && matches!(&e.act, Act::Ctl(l) if l == "session lock")));
        assert!(v.iter().any(|e| e.label == "sh"), "PATH commands are listed");
        assert!(v.iter().any(|e| e.label == "Screens" && matches!(&e.act, Act::Ctl(l) if l == "menu open screens")), "the desktop panels are listed");
    }

    #[test]
    fn a_click_runs_the_row_under_it_and_a_title_does_nothing() {
        let mut m = model();
        // rows: Apps, Firefox, Files, Kitty, Commands, fish, zfs; head = 10, line = 20
        assert_eq!(dbg(m.click(11 + 2 * 20 + 5, 10, 20)), run_of("Files"));
        assert_eq!(dbg(m.click(11 + 4, 10, 20)), dbg(Do::Nothing), "the title Apps");
        assert_eq!(dbg(m.click(5, 10, 20)), dbg(Do::Nothing), "the text line");
        assert_eq!(dbg(m.click(11 + 40 * 20, 10, 20)), dbg(Do::Nothing), "below the list");
        m.top = 4;
        assert_eq!(dbg(m.click(11 + 20 + 5, 10, 20)), run_of("fish"), "a scrolled list counts from its first shown row");
    }

    #[test]
    fn the_wheel_moves_three_rows_and_stops_at_the_ends() {
        let mut m = model();
        m.wheel(true);
        assert_eq!(m.sel, 3);
        m.wheel(true);
        assert_eq!(m.sel, 4, "five runnable rows: the last is 4");
        m.wheel(false);
        m.wheel(false);
        assert_eq!(m.sel, 0);
    }

    #[test]
    fn the_first_word_is_found_in_the_label_without_splitting_a_character() {
        assert_eq!(found_at("Firefox", "FIRE x"), Some((0, 4)));
        assert_eq!(found_at("Hardware Locality", "loc"), Some((9, 12)));
        assert_eq!(found_at("Firefox", "zzz"), None);
        assert_eq!(found_at("Firefox", "  "), None);
        assert_eq!(found_at("\u{130}stanbul", "st"), None, "a lowercase form of another length is not trusted");
    }

    #[test]
    fn a_sum_gets_a_calculator_row_on_top_that_copies_the_result() {
        let mut m = model();
        typing(&mut m, "2+3*4");
        assert_eq!(labels(&m)[..2], ["[Calculator]", "= 14"]);
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), dbg(Do::Run(Act::Copy("14".into()))));
        let mut m = model();
        typing(&mut m, "42");
        assert!(m.front.is_empty(), "a bare number is not a sum");
        m.key(Key::Backspace, Mods::NONE);
        m.key(Key::Backspace, Mods::NONE);
        typing(&mut m, "fi");
        assert!(m.front.is_empty());
    }

    #[test]
    fn the_clipboard_history_shows_up_for_a_text_that_matches_it() {
        let mut m = model();
        m.clips = vec![
            Entry { icon: None, label: "git push origin".into(), act: Act::Clip("7".into()) },
            Entry { icon: None, label: "shopping list".into(), act: Act::Clip("8".into()) },
        ];
        typing(&mut m, "g");
        assert!(!labels(&m).contains(&"[Clipboard]".to_string()), "one letter is too little");
        typing(&mut m, "it");
        assert_eq!(labels(&m)[labels(&m).len() - 2..], ["[Clipboard]", "git push origin"]);
        m.sel = m.rows().1.len() - 1;
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), dbg(Do::Run(Act::Clip("7".into()))));
    }

    #[test]
    fn sound_sliders_sit_on_top_with_the_cursor_on_the_first_row_below() {
        let mut m = model();
        m.wp = |a| (a[0] == "get-volume").then(|| if a[1].contains("SOURCE") { "Volume: 1.00 [MUTED]\n".into() } else { "Volume: 0.35\n".into() });
        m.typed();
        let l = labels(&m);
        assert_eq!(l[0], "[sound: left/right volume, Enter mutes]");
        assert_eq!(l[1], "Speakers   [###.......] 35%");
        assert_eq!(l[2], "Microphone [##########] 100%  muted");
        assert_eq!(m.sel, 2, "the two sliders are rows 0 and 1; the first app is 2");
        typing(&mut m, "k");
        assert!(!labels(&m).iter().any(|x| x.starts_with("Speakers")), "the sliders go while there is text");
    }

    #[test]
    fn left_and_right_change_the_volume_of_the_slider_under_the_cursor_and_enter_mutes_it() {
        use std::sync::Mutex;
        static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let mut m = model();
        m.wp = |a| {
            LOG.lock().unwrap().push(a.join(" "));
            (a[0] == "get-volume").then(|| "Volume: 0.50\n".to_string())
        };
        m.typed();
        m.key(Key::Right, Mods::NONE);
        assert!(LOG.lock().unwrap().iter().all(|c| !c.starts_with("set-")), "the cursor is on an app: nothing to change");
        m.sel = 0;
        m.key(Key::Right, Mods::NONE);
        m.key(Key::Left, Mods::NONE);
        assert_eq!(dbg(m.key(Key::Enter, Mods::NONE)), dbg(Do::Nothing));
        let log = LOG.lock().unwrap().join("|");
        assert!(log.contains("set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%+"), "{log}");
        assert!(log.contains("set-volume -l 1.0 @DEFAULT_AUDIO_SINK@ 5%-"), "{log}");
        assert!(log.contains("set-mute @DEFAULT_AUDIO_SINK@ toggle"), "{log}");
    }
}
