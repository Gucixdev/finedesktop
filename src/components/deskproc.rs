//! Desktop icons as their own program, `finedesktop desktop`: one layer-shell panel on the background layer that lists
//! the folder `~/Desktop` (or `XDG_DESKTOP_DIR`) as icons, top left, column after column. Double-click opens one
//! (a `.desktop` file runs, anything else goes to `xdg-open`). Off by default: `desktop_icons = on` starts it,
//! off stops it, and it is started again when it dies. Icons sit on small translucent plates, so the wallpaper
//! stays the compositor's.

use std::{
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

use lazyui::{
    input::{Event, MouseKind},
    wl::{
        self,
        panel::{self, Panel},
        seat::Seat,
        wire,
    },
};

use super::{
    apps, barproc,
    font::{Canvas, Font},
    icons,
    menu::Act,
};
use crate::{
    Desktop,
    flows::lifecycle::Component,
};

const NAMESPACE: &str = "finedesktop-desktop";
const ICON: i32 = 48;
const CELL_W: i32 = 104;
const CELL_H: i32 = 88;
const MARGIN: i32 = 12;
/// two clicks on the same icon within this many milliseconds open it
const DOUBLE_MS: u128 = 450;
/// a program that ends this soon, this many times in a row, is left alone
const QUICK: Duration = Duration::from_secs(5);
const GIVE_UP: u32 = 3;

// ---- the compositor's side ---------------------------------------------------------------------------------------

pub struct Supervisor {
    child: Option<Child>,
    started: Instant,
    quick: u32,
    /// the path we were started from: `./install` renames a new build over it
    exe: PathBuf,
}

impl Default for Supervisor {
    fn default() -> Self {
        Supervisor { child: None, started: Instant::now(), quick: 0, exe: std::env::current_exe().unwrap_or_default() }
    }
}

pub struct Icons;

impl Component for Icons {
    fn name(&self) -> &'static str {
        "desktop-icons"
    }
    fn start(&mut self, d: &mut Desktop) {
        d.desk_supervise();
    }
    fn tick(&mut self, d: &mut Desktop) {
        d.desk_supervise();
    }
    fn restart(&mut self, d: &mut Desktop) {
        d.desk_kill();
        d.desksup.quick = 0;
        d.desk_supervise();
    }
    fn disabled(&mut self, d: &mut Desktop) {
        d.desk_kill();
    }
    fn enabled(&mut self, d: &mut Desktop) {
        d.desksup.quick = 0;
        d.desk_supervise();
    }
    fn destroy(&mut self, d: &mut Desktop) {
        d.desk_kill();
    }
}

impl Desktop {
    /// Once a second: run the program when `desktop_icons = on` and it is not running, stop it when it is off.
    pub fn desk_supervise(&mut self) {
        if !self.config.desktop_icons {
            return self.desk_kill();
        }
        if let Some(child) = &mut self.desksup.child {
            match child.try_wait() {
                Ok(None) => return,
                end => {
                    tracing::warn!("desktop icons program ended: {end:?}");
                    self.desksup.child = None;
                    self.desksup.quick = if self.desksup.started.elapsed() < QUICK { self.desksup.quick + 1 } else { 0 };
                }
            }
        }
        if self.desksup.quick >= GIVE_UP {
            return;
        }
        self.desksup.started = Instant::now();
        match Command::new(&self.desksup.exe).arg("desktop").stdin(Stdio::null()).spawn() {
            Ok(child) => self.desksup.child = Some(child),
            Err(e) => {
                tracing::warn!("desktop icons program {}: {e}", self.desksup.exe.display());
                self.desksup.quick += 1;
            }
        }
    }

    fn desk_kill(&mut self) {
        if let Some(mut child) = self.desksup.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// ---- what is on the desktop ----------------------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Kind {
    Folder,
    File,
    App,
}

#[derive(Debug, Clone)]
struct Item {
    label: String,
    path: PathBuf,
    kind: Kind,
    /// the `Icon=` of a `.desktop` file
    icon: String,
    /// what a double click runs for a `.desktop` file
    act: Option<Act>,
}

/// The folder of the desktop: `XDG_DESKTOP_DIR`, the line of `user-dirs.dirs`, or `~/Desktop`.
fn desktop_dir() -> Option<PathBuf> {
    let home = std::env::var("HOME").ok().filter(|h| !h.is_empty())?;
    if let Some(d) = std::env::var("XDG_DESKTOP_DIR").ok().filter(|d| !d.is_empty()) {
        return Some(d.into());
    }
    let conf = std::env::var("XDG_CONFIG_HOME").ok().filter(|c| !c.is_empty()).unwrap_or(format!("{home}/.config"));
    if let Ok(text) = std::fs::read_to_string(format!("{conf}/user-dirs.dirs"))
        && let Some(dir) = user_dir(&text, &home)
    {
        return Some(dir);
    }
    Some(format!("{home}/Desktop").into())
}

/// The `XDG_DESKTOP_DIR="$HOME/Desktop"` line of a `user-dirs.dirs` file.
fn user_dir(text: &str, home: &str) -> Option<PathBuf> {
    let line = text.lines().find(|l| l.trim_start().starts_with("XDG_DESKTOP_DIR="))?;
    let v = line.split_once('=')?.1.trim().trim_matches('"');
    (!v.is_empty()).then(|| PathBuf::from(v.replace("$HOME", home)))
}

/// Folders first, then by name without regard to case; hidden files stay hidden.
fn read_items(dir: &Path) -> Vec<Item> {
    let mut v: Vec<Item> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let path = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            if path.is_dir() {
                return Some(Item { label: name, path, kind: Kind::Folder, icon: String::new(), act: None });
            }
            if name.ends_with(".desktop")
                && let Ok(text) = std::fs::read_to_string(&path)
                && let Some(a) = apps::parse(&text, false, &name)
            {
                return Some(Item { label: a.name, path, kind: Kind::App, icon: a.icon, act: Some(Act::Run { cmd: a.exec, terminal: a.terminal }) });
            }
            Some(Item { label: name, path, kind: Kind::File, icon: String::new(), act: None })
        })
        .collect();
    v.sort_by_key(|i| (i.kind != Kind::Folder, i.label.to_lowercase()));
    v
}

fn stamp(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).and_then(|m| m.modified()).ok()
}

// ---- layout ----------------------------------------------------------------------------------------------------------

/// The top left corner of cell `n` for a surface `h` high whose first row starts at `top`: down the column, then the next.
fn cell_at(n: usize, h: i32, top: i32) -> (i32, i32) {
    let rows = ((h - top - MARGIN) / CELL_H).max(1) as usize;
    (MARGIN + (n / rows) as i32 * CELL_W, top + (n % rows) as i32 * CELL_H)
}

/// The icon under the point, if there is one.
fn item_at(count: usize, h: i32, top: i32, x: i32, y: i32) -> Option<usize> {
    (0..count).find(|&n| {
        let (cx, cy) = cell_at(n, h, top);
        x >= cx && x < cx + CELL_W && y >= cy && y < cy + CELL_H
    })
}

/// The label cut to `width` pixels, `..` marking the cut.
fn fit(label: &str, scale: i32, width: i32) -> String {
    if Canvas::text_width(label, scale) <= width {
        return label.to_string();
    }
    let mut s: String = label.to_string();
    while !s.is_empty() && Canvas::text_width(&format!("{s}.."), scale) > width {
        s.pop();
    }
    format!("{s}..")
}

// ---- drawing -----------------------------------------------------------------------------------------------------------

/// The desktop as ARGB, premultiplied: clear except for one plate under each icon.
fn paint(items: &[Item], sel: Option<usize>, c: &super::super::config::Config, w: i32, h: i32, top: i32) -> Vec<u32> {
    let t = &c.theme;
    let scale = c.font_scale;
    let mut out = vec![0u32; (w * h).max(0) as usize];
    for (n, it) in items.iter().enumerate() {
        let (cx, cy) = cell_at(n, h, top);
        if cx + CELL_W > w {
            break;
        }
        let on = sel == Some(n);
        let (bg, fg, alpha) = if on { (t.sel_bg, t.sel_fg, 255u32) } else { (t.bg, t.fg, 190u32) };
        let mut px = Canvas::new(CELL_W - 8, CELL_H - 8, bg);
        let ix = (px.w - ICON) / 2;
        match (it.kind == Kind::App).then(|| icons::load(&it.icon, ICON as usize)).flatten() {
            Some(img) => px.blit(ix, 6, &img),
            None => glyph(&mut px, &it.kind, ix, 6, if on { t.sel_fg } else { t.accent }, &it.label),
        }
        let label = fit(&it.label, scale, px.w - 4);
        let lx = ((px.w - Canvas::text_width(&label, scale)) / 2).max(2);
        px.text(lx, ICON + 12, &label, fg, scale, px.w);
        // plate -> premultiplied ARGB; the canvas is B, G, R, A bytes
        for y in 0..px.h {
            for x in 0..px.w {
                let (dx, dy) = (cx + 4 + x, cy + 4 + y);
                if dx >= w || dy >= h {
                    continue;
                }
                let o = ((y * px.w + x) * 4) as usize;
                let (b, g, r) = (px.px[o] as u32, px.px[o + 1] as u32, px.px[o + 2] as u32);
                out[(dy * w + dx) as usize] = alpha << 24 | (r * alpha / 255) << 16 | (g * alpha / 255) << 8 | b * alpha / 255;
            }
        }
    }
    out
}

/// A folder, a page or a box with the first letter: what an item without an icon of its own shows.
fn glyph(px: &mut Canvas, kind: &Kind, x: i32, y: i32, col: super::theme::Rgb, label: &str) {
    match kind {
        Kind::Folder => {
            px.rect(x + 2, y + 8, 22, 6, col);
            px.rect(x + 2, y + 12, ICON - 4, ICON - 20, col);
        }
        Kind::File => {
            px.rect(x + 10, y + 2, ICON - 20, ICON - 4, col);
        }
        Kind::App => {
            px.rect(x + 4, y + 4, ICON - 8, ICON - 8, col);
            if let Some(c) = label.chars().next() {
                px.text(x + ICON / 2 - 4, y + ICON / 2 - 6, &c.to_string(), super::theme::Rgb::default(), 1, x + ICON);
            }
        }
    }
}

// ---- the program -------------------------------------------------------------------------------------------------------

/// `finedesktop desktop`. Returns the process exit code.
pub fn run() -> i32 {
    match serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("finedesktop desktop: {e}");
            1
        }
    }
}

fn serve() -> std::io::Result<()> {
    let sock = crate::ipc::socket().ok_or_else(|| std::io::Error::other("no running finedesktop (set FD_SOCK)"))?;
    let (config, _) = barproc::decode(&crate::ipc::request(&sock, "state bar")?);
    if let Err(e) = Font::select(&config.font) {
        eprintln!("finedesktop desktop: {e}");
        let _ = Font::select("");
    }
    let dir = desktop_dir().ok_or_else(|| std::io::Error::other("no HOME"))?;
    // the bar sits on the top edge: the first row starts below it
    let top = config.bar_height() + MARGIN;
    let (mut items, mut seen) = (read_items(&dir), stamp(&dir));
    let mut sel: Option<usize> = None;
    let mut last: Option<(usize, Instant)> = None;

    let mut conn = wire::connect()?;
    let (registry, globals) = wl::registry(&mut conn)?;
    let spec = panel::Spec {
        namespace: NAMESPACE.into(),
        layer: panel::LAYER_BACKGROUND,
        anchor: panel::ANCHOR_TOP | panel::ANCHOR_BOTTOM | panel::ANCHOR_LEFT | panel::ANCHOR_RIGHT,
        size: (0, 0),
        exclusive: -1,
        keyboard: panel::KEYBOARD_NONE,
    };
    let mut shown = Panel::open(&mut conn, registry, &globals, &spec)?;
    let mut seat = Seat::bind(&mut conn, registry, &globals, 1, 1)?;
    let mut dirty = true;
    loop {
        if dirty {
            let (w, h) = shown.size();
            shown.draw(&mut conn, &paint(&items, sel, &config, w as i32, h as i32, top))?;
            dirty = false;
        }
        let mut fd = libc::pollfd { fd: conn.raw_fd(), events: libc::POLLIN, revents: 0 };
        // wake up once a second to look at the folder
        if unsafe { libc::poll(&mut fd, 1, 1000) } < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        let mut events = Vec::new();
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
        let now = stamp(&dir);
        if now != seen {
            seen = now;
            items = read_items(&dir);
            sel = None;
            dirty = true;
        }
        let h = shown.size().1 as i32;
        for ev in events {
            if let Event::Mouse(MouseKind::Down(0), x, y, _) = ev {
                let hit = item_at(items.len(), h, top, x, y);
                if hit != sel {
                    sel = hit;
                    dirty = true;
                }
                match (hit, last) {
                    (Some(n), Some((p, at))) if n == p && at.elapsed().as_millis() < DOUBLE_MS => {
                        open(&items[n], &config.terminal);
                        last = None;
                    }
                    (Some(n), _) => last = Some((n, Instant::now())),
                    (None, _) => last = None,
                }
            }
        }
    }
}

/// What a double click does: a `.desktop` file runs its command, anything else goes to `xdg-open`.
fn open(it: &Item, terminal: &str) {
    let _ = match &it.act {
        Some(Act::Run { cmd, terminal: false }) => Command::new("sh").arg("-c").arg(cmd).stdin(Stdio::null()).spawn(),
        Some(Act::Run { cmd, terminal: true }) => {
            let mut parts = terminal.split_whitespace();
            match parts.next() {
                Some(bin) => Command::new(bin).args(parts).args(["-e", "sh", "-c", cmd]).stdin(Stdio::null()).spawn(),
                None => return,
            }
        }
        _ => Command::new("xdg-open").arg(&it.path).stdin(Stdio::null()).stderr(Stdio::null()).spawn(),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn icons_fill_a_column_then_start_the_next() {
        // 600 high, first row at 40: (600 - 40 - 12) / 88 = 6 rows
        assert_eq!(cell_at(0, 600, 40), (MARGIN, 40));
        assert_eq!(cell_at(5, 600, 40), (MARGIN, 40 + 5 * CELL_H));
        assert_eq!(cell_at(6, 600, 40), (MARGIN + CELL_W, 40));
        assert_eq!(cell_at(1, 10, 40), (MARGIN + CELL_W, 40), "a tiny screen still gets one row");
    }

    #[test]
    fn a_point_finds_the_icon_under_it() {
        assert_eq!(item_at(3, 600, 40, MARGIN + 5, 45), Some(0));
        assert_eq!(item_at(3, 600, 40, MARGIN + 5, 40 + CELL_H + 1), Some(1));
        assert_eq!(item_at(3, 600, 40, MARGIN + 5, 40 + 3 * CELL_H + 1), None, "below the last icon");
        assert_eq!(item_at(3, 600, 40, 0, 0), None);
    }

    #[test]
    fn the_desktop_folder_comes_from_user_dirs() {
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"$HOME/Pobrane\"\nXDG_DESKTOP_DIR=\"$HOME/Pulpit\"\n", "/home/a"), Some("/home/a/Pulpit".into()));
        assert_eq!(user_dir("XDG_DOWNLOAD_DIR=\"$HOME/x\"\n", "/home/a"), None);
    }

    #[test]
    fn folders_come_first_hidden_files_do_not_show_and_desktop_files_are_apps() {
        let d = std::env::temp_dir().join(format!("fd-desk-{}", std::process::id()));
        std::fs::create_dir_all(d.join("Zeta")).unwrap();
        std::fs::write(d.join("b.txt"), "x").unwrap();
        std::fs::write(d.join(".hidden"), "x").unwrap();
        std::fs::write(d.join("a.desktop"), "[Desktop Entry]\nType=Application\nName=Alpha\nExec=alpha %U\n").unwrap();
        let v = read_items(&d);
        let seen: Vec<_> = v.iter().map(|i| (i.label.as_str(), i.kind.clone())).collect();
        assert_eq!(seen, vec![("Zeta", Kind::Folder), ("Alpha", Kind::App), ("b.txt", Kind::File)]);
        assert!(matches!(&v[1].act, Some(Act::Run { cmd, terminal: false }) if cmd == "alpha"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// With `FD_ORACLE=file`, writes the grid the Lean model answers too (`lean4/run` compares the two); otherwise a no-op.
    #[test]
    fn oracle_grid() {
        use std::fmt::Write;
        let Ok(path) = std::env::var("FD_ORACLE") else { return };
        let mut out = String::new();
        for h in [-5, 0, 10, 50, 100, 101, 111, 112, 199, 200, 600, 1080] {
            for top in [0, 24, 40, 100] {
                for n in 0..41 {
                    let (x, y) = cell_at(n, h, top);
                    writeln!(out, "cell {h} {top} {n} -> {x} {y}").unwrap();
                }
                for count in [0, 1, 5, 13] {
                    for xi in 0..25 {
                        for yi in 0..23 {
                            let (x, y) = (xi * 13, yi * 31);
                            let r = item_at(count, h, top, x, y).map_or("-".to_string(), |n| n.to_string());
                            writeln!(out, "hit {h} {top} {count} {x} {y} -> {r}").unwrap();
                        }
                    }
                }
            }
        }
        std::fs::write(path, out).unwrap();
    }
}
