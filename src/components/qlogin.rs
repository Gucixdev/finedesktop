//! qlogin: the login panel. It looks like the C greeter in caveutils: one colour, a `log` and a `pwd` frame, red
//! only for a failure, and nothing of the password is drawn. Only the panel: sessions stay with the system's logind
//! or elogind (the C `qlogin` and `qlogind` are the programs meant to replace those). The desktop draws it over
//! everything for `ctl session lock`. PAM checks the password, on a thread of its own.

use std::{
    ffi::{CStr, CString},
    hash::{Hash, Hasher},
    os::raw::{c_char, c_int, c_void},
    path::Path,
};

use smithay::{
    backend::{
        input::{Event, InputBackend, KeyState, KeyboardKeyEvent},
        renderer::{
            element::{memory::MemoryRenderBufferRenderElement, Kind},
            gles::GlesRenderer,
        },
    },
    input::keyboard::FilterResult,
    output::Output,
    reexports::{
        calloop::{channel, RegistrationToken},
        wayland_server::protocol::wl_surface::WlSurface,
    },
    utils::SERIAL_COUNTER,
};

use super::{
    bar::Ov,
    font::{self, Canvas},
    theme::Theme,
};
use crate::{components::hooks::Event as Hook, config::Action, Desktop};

/// The longest password taken; the buffer is allocated once, so no copy of it is left behind by growing.
const MAX: usize = 512;

/// A password. Its memory is overwritten when it goes.
pub struct Secret(Vec<u8>);

fn wipe(v: &mut Vec<u8>) {
    // SAFETY: the pointer and the capacity describe the vector's own allocation
    unsafe { libc::explicit_bzero(v.as_mut_ptr().cast(), v.capacity()) };
    v.clear();
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.0);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Typing,
    /// PAM has the password; keys are ignored until it answers
    Checking,
    Wrong,
    Failed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Wrong,
    /// PAM could not decide; its return code
    Error(c_int),
}

/// What is on the screen and what has been typed. No part of it touches the system.
pub struct Form {
    pub user: String,
    pub status: Status,
    pub caps: bool,
    typed: Vec<u8>,
}

impl Form {
    pub fn new(user: String) -> Form {
        Form { user, status: Status::Typing, caps: false, typed: Vec::with_capacity(MAX) }
    }

    /// One pressed key. `Some` is a password to check.
    pub fn key(&mut self, sym: u32, ch: Option<char>, ctrl: bool) -> Option<Secret> {
        if self.status == Status::Checking {
            return None;
        }
        self.status = Status::Typing;
        match (sym, ch) {
            (0xff0d | 0xff8d, _) => return self.submit(),
            (0xff08, _) => self.backspace(),
            (0xff1b, _) => wipe(&mut self.typed),
            (_, c) if ctrl => match c {
                Some('u' | 'c') => wipe(&mut self.typed),
                Some('h') => self.backspace(),
                _ => {}
            },
            (_, Some(c)) if !c.is_control() && self.typed.len() + c.len_utf8() <= MAX => {
                self.typed.extend_from_slice(c.encode_utf8(&mut [0; 4]).as_bytes());
            }
            _ => {}
        }
        None
    }

    fn submit(&mut self) -> Option<Secret> {
        if self.typed.is_empty() {
            return None;
        }
        self.status = Status::Checking;
        let pwd = Secret(self.typed.clone());
        wipe(&mut self.typed);
        Some(pwd)
    }

    fn backspace(&mut self) {
        let mut n = self.typed.len();
        while n > 0 {
            n -= 1;
            if self.typed[n] & 0xc0 != 0x80 {
                break;
            }
        }
        self.typed[n..].fill(0);
        self.typed.truncate(n);
    }
}

// the panel of the C greeter, in character cells
const PANEL: (i32, i32) = (32, 9);
const FIELD: i32 = 28;

/// The whole screen: the panel in the middle. It reads nothing about what was typed.
fn draw(cv: &mut Canvas, form: &Form, th: &Theme, scale: i32) {
    let (cw, ch) = {
        let f = font::Font::current();
        (f.w * scale, f.h * scale)
    };
    cv.rect(0, 0, cv.w, cv.h, th.bg);
    let (ox, oy) = ((cv.w - PANEL.0 * cw) / 2, (cv.h - PANEL.1 * ch) / 2);
    let right = ox + PANEL.0 * cw;
    // a frame of `w` by `h` cells with its lines through the middle of the outer cells, like box drawing characters
    let frame = |cv: &mut Canvas, col: i32, row: i32, w: i32, h: i32, c, label: &str| {
        let (x0, x1) = (ox + col * cw + cw / 2, ox + (col + w) * cw - cw / 2);
        let (y0, y1) = (oy + row * ch + ch / 2, oy + (row + h) * ch - ch / 2);
        cv.rect(x0, y0, x1 - x0, scale, c);
        cv.rect(x0, y1, x1 - x0 + scale, scale, c);
        cv.rect(x0, y0, scale, y1 - y0, c);
        cv.rect(x1, y0, scale, y1 - y0, c);
        if !label.is_empty() {
            let x = ox + (col + 2) * cw;
            cv.rect(x, oy + row * ch, (label.len() as i32 + 2) * cw, ch, th.bg);
            cv.text(x + cw, oy + row * ch, label, c, scale, right);
        }
    };
    let failed = matches!(form.status, Status::Wrong | Status::Failed);
    let pwd = match form.status {
        Status::Wrong | Status::Failed => th.err,
        Status::Checking => th.dim,
        Status::Typing => th.fg,
    };
    frame(cv, 0, 0, PANEL.0, PANEL.1, th.fg, "");
    frame(cv, 2, 1, FIELD, 3, th.fg, "log");
    cv.text(ox + 4 * cw, oy + 2 * ch, &form.user, th.fg, scale, ox + (FIELD + 1) * cw);
    frame(cv, 2, 4, FIELD, 3, pwd, "pwd");
    // the cursor never moves: no stars, no length, no sign of typing
    cv.rect(ox + 4 * cw, oy + 5 * ch, cw, ch, th.fg);
    if failed {
        let word = if form.status == Status::Wrong { "wrong!" } else { "error!" };
        cv.text(ox + (1 + (PANEL.0 - 2 - word.len() as i32) / 2) * cw, oy + 7 * ch, word, th.err, scale, right);
    }
    if form.caps {
        let word = "caps lock";
        cv.text(ox + (PANEL.0 - word.len() as i32) / 2 * cw, oy + (PANEL.1 + 1) * ch, word, th.warn, scale, right);
    }
}

/// The few parts of Linux-PAM's C interface that checking a password takes.
mod ffi {
    use std::os::raw::{c_char, c_int, c_void};

    #[repr(C)]
    pub struct Message {
        pub style: c_int,
        pub msg: *const c_char,
    }
    #[repr(C)]
    pub struct Response {
        pub resp: *mut c_char,
        pub retcode: c_int,
    }
    #[repr(C)]
    pub struct Conv {
        pub conv: unsafe extern "C" fn(c_int, *mut *const Message, *mut *mut Response, *mut c_void) -> c_int,
        pub data: *mut c_void,
    }
    pub enum Handle {}

    #[link(name = "pam")]
    unsafe extern "C" {
        pub fn pam_start(service: *const c_char, user: *const c_char, conv: *const Conv, h: *mut *mut Handle) -> c_int;
        pub fn pam_start_confdir(service: *const c_char, user: *const c_char, conv: *const Conv, dir: *const c_char, h: *mut *mut Handle) -> c_int;
        pub fn pam_authenticate(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_end(h: *mut Handle, status: c_int) -> c_int;
    }

    pub const SUCCESS: c_int = 0;
    pub const BUF_ERR: c_int = 5;
    pub const AUTH_ERR: c_int = 7;
    pub const USER_UNKNOWN: c_int = 10;
    pub const MAXTRIES: c_int = 11;
    pub const CONV_ERR: c_int = 19;
    pub const PROMPT_ECHO_OFF: c_int = 1;
    pub const PROMPT_ECHO_ON: c_int = 2;
}

struct Answers<'a> {
    user: &'a CStr,
    pwd: &'a [u8],
}

/// PAM asks, this answers: the password to a hidden prompt, the name to a visible one, nothing to a message.
unsafe extern "C" fn converse(n: c_int, msg: *mut *const ffi::Message, out: *mut *mut ffi::Response, data: *mut c_void) -> c_int {
    if !(1..=32).contains(&n) || msg.is_null() || out.is_null() || data.is_null() {
        return ffi::CONV_ERR;
    }
    // SAFETY: `data` is the `Answers` that `check` keeps alive around the PAM calls; `msg` holds `n` pointers
    // (Linux-PAM's layout); PAM takes over the replies and their strings, so both come from the C allocator
    unsafe {
        let answers = &*(data as *const Answers);
        let replies = libc::calloc(n as usize, size_of::<ffi::Response>()) as *mut ffi::Response;
        if replies.is_null() {
            return ffi::BUF_ERR;
        }
        for i in 0..n as usize {
            (*replies.add(i)).resp = match (**msg.add(i)).style {
                ffi::PROMPT_ECHO_OFF => libc::strndup(answers.pwd.as_ptr() as *const c_char, answers.pwd.len()),
                ffi::PROMPT_ECHO_ON => libc::strdup(answers.user.as_ptr()),
                _ => std::ptr::null_mut(),
            };
        }
        *out = replies;
    }
    ffi::SUCCESS
}

/// Ask PAM whether `pwd` is `user`'s password. Blocks (a failure takes PAM about two seconds). `confdir` is for
/// tests: the service file is looked for there and nowhere else.
pub fn check(service: &str, confdir: Option<&Path>, user: &str, pwd: &Secret) -> Verdict {
    use std::os::unix::ffi::OsStrExt;
    let (Ok(service), Ok(user)) = (CString::new(service), CString::new(user)) else { return Verdict::Error(-1) };
    let Ok(confdir) = confdir.map(|d| CString::new(d.as_os_str().as_bytes())).transpose() else { return Verdict::Error(-1) };
    let answers = Answers { user: &user, pwd: &pwd.0 };
    let conv = ffi::Conv { conv: converse, data: &answers as *const Answers as *mut c_void };
    let mut h: *mut ffi::Handle = std::ptr::null_mut();
    // SAFETY: every pointer handed over lives until `pam_end`, and the handle is used only after a successful start
    let code = unsafe {
        let started = match &confdir {
            Some(dir) => ffi::pam_start_confdir(service.as_ptr(), user.as_ptr(), &conv, dir.as_ptr(), &mut h),
            None => ffi::pam_start(service.as_ptr(), user.as_ptr(), &conv, &mut h),
        };
        if started != ffi::SUCCESS {
            return Verdict::Error(started);
        }
        let code = ffi::pam_authenticate(h, 0);
        ffi::pam_end(h, code);
        code
    };
    match code {
        ffi::SUCCESS => Verdict::Pass,
        ffi::AUTH_ERR | ffi::USER_UNKNOWN | ffi::MAXTRIES => Verdict::Wrong,
        other => Verdict::Error(other),
    }
}

/// The PAM service to ask, if one of them has a file. Without a file PAM falls back to `other`, which refuses
/// everything, and the screen could never be unlocked.
fn service_in(dirs: &[&Path]) -> Option<&'static str> {
    ["login", "system-auth"].into_iter().find(|s| dirs.iter().any(|d| d.join(s).is_file()))
}

/// Whether a password typed later could be checked, and for whom. Asked before the screen is covered: a panel
/// that cannot be answered would lock the user out.
fn ready() -> Result<(String, &'static str), String> {
    // SAFETY: plain system calls; the passwd entry is copied before anything else can overwrite it
    unsafe {
        // PAM's password helper is setuid, which a process that may not gain rights cannot use
        if libc::getuid() != 0 && libc::prctl(libc::PR_GET_NO_NEW_PRIVS, 0, 0, 0, 0) == 1 {
            return Err("this session cannot check passwords (no_new_privs is set)".into());
        }
        let service = service_in(&[Path::new("/etc/pam.d"), Path::new("/usr/lib/pam.d")]).ok_or("no PAM service file (login, system-auth)")?;
        let entry = libc::getpwuid(libc::getuid());
        if entry.is_null() {
            return Err("this user has no account entry".into());
        }
        Ok((CStr::from_ptr((*entry).pw_name).to_string_lossy().into_owned(), service))
    }
}

// ---- the panel over the desktop ---------------------------------------------------------------------------------

/// The panel while it covers the desktop.
pub struct Login {
    pub form: Form,
    service: &'static str,
    answer: channel::Sender<Verdict>,
    source: RegistrationToken,
}

struct Pressed {
    sym: u32,
    ch: Option<char>,
    ctrl: bool,
    vt: Option<i32>,
}

impl Desktop {
    /// Cover every output with the panel until the password is given.
    pub fn lock_screen(&mut self) -> String {
        if self.login.is_some() {
            return "ok".into();
        }
        let set_up = ready().and_then(|who| {
            let (answer, answers) = channel::channel();
            self.loop_handle
                .insert_source(answers, |event, _, state| {
                    if let channel::Event::Msg(verdict) = event {
                        state.login_answer(verdict);
                    }
                })
                .map(|source| (who, answer, source))
                .map_err(|e| e.to_string())
        });
        let ((user, service), answer, source) = match set_up {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!("not locking: {e}");
                self.notify_cmd(&format!("not locking: {e}"));
                return format!("error: not locking: {e}");
            }
        };
        self.login = Some(Login { form: Form::new(user), service, answer, source });
        self.menu = None;
        self.menu_hold = None;
        if let Some(kb) = self.seat.get_keyboard() {
            kb.unset_grab(self);
            kb.set_focus(self, None::<WlSurface>, SERIAL_COUNTER.next_serial());
        }
        self.bar_dirty = true;
        "ok".into()
    }

    /// A key while the panel is up. Switching the text console stays possible: that one asks for a login itself.
    pub fn login_key_event<I: InputBackend>(&mut self, event: I::KeyboardKeyEvent) {
        let Some(kb) = self.seat.get_keyboard() else { return };
        let serial = SERIAL_COUNTER.next_serial();
        // nobody holds the keyboard while the panel is up, so a release that is passed on reaches no program
        if kb.current_focus().is_some() {
            kb.set_focus(self, None::<WlSurface>, serial);
        }
        let down = event.state() == KeyState::Pressed;
        let pressed = kb.input::<Pressed, _>(self, event.key_code(), event.state(), serial, Event::time(&event), |state, mods, handle| {
            if let Some(login) = state.login.as_mut() {
                login.form.caps = mods.caps_lock;
            }
            if !down {
                return FilterResult::Forward;
            }
            let base = handle.raw_latin_sym_or_raw_current_sym().map_or(0, |s| s.raw());
            let sym = handle.modified_sym();
            FilterResult::Intercept(Pressed {
                sym: sym.raw(),
                ch: sym.key_char(),
                ctrl: mods.ctrl,
                // XF86Switch_VT_1..12 (ctrl+alt+Fn)
                vt: (0x1008FE01..=0x1008FE0C).contains(&base).then(|| (base - 0x1008FE00) as i32),
            })
        });
        let Some(p) = pressed else { return };
        if let Some(vt) = p.vt {
            self.run_action(Action::Vt(vt as _));
            return;
        }
        let Some(login) = self.login.as_mut() else { return };
        let Some(pwd) = login.form.key(p.sym, p.ch, p.ctrl) else { return };
        let (service, user, answer) = (login.service, login.form.user.clone(), login.answer.clone());
        let asked = std::thread::Builder::new().name("qlogin-pam".into()).spawn(move || {
            let _ = answer.send(check(service, None, &user, &pwd));
        });
        if let Err(e) = asked {
            tracing::warn!("password check: {e}");
            login.form.status = Status::Failed;
        }
    }

    fn login_answer(&mut self, verdict: Verdict) {
        let Some(login) = self.login.as_mut() else { return };
        match verdict {
            Verdict::Pass => {
                if let Some(login) = self.login.take() {
                    self.loop_handle.remove(login.source);
                }
                self.bar_dirty = true;
                self.refocus();
                self.emit(Hook::user("session", "unlock"));
            }
            Verdict::Wrong => login.form.status = Status::Wrong,
            Verdict::Error(code) => {
                tracing::warn!("password check: PAM returned {code}");
                login.form.status = Status::Failed;
            }
        }
    }
}

/// What a backend draws instead of everything else while the panel is up.
pub fn overlay(state: &mut Desktop, renderer: &mut GlesRenderer, output: &Output) -> Vec<Ov> {
    let Some(geo) = state.space.output_geometry(output) else { return Vec::new() };
    let Some(login) = state.login.take() else { return Vec::new() };
    let (th, scale) = (state.config.theme.clone(), state.config.font_scale.max(1) * 2);
    let (w, h) = (geo.size.w, geo.size.h);
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (&login.form.user, login.form.status, login.form.caps, w, h, &th.name, scale).hash(&mut hasher);
    let buffer = state.cached(format!("{}:qlogin", output.name()), w, h, hasher.finish(), |cv| draw(cv, &login.form, &th, scale));
    state.login = Some(login);
    match MemoryRenderBufferRenderElement::from_buffer(renderer, (0.0, 0.0), &buffer, None, None, None, Kind::Unspecified) {
        Ok(e) => vec![e.into()],
        Err(e) => {
            tracing::warn!("login panel: {e}");
            Vec::new()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ENTER: u32 = 0xff0d;
    const BACKSPACE: u32 = 0xff08;
    const ESC: u32 = 0xff1b;

    fn type_in(f: &mut Form, s: &str) {
        for c in s.chars() {
            assert!(f.key(c as u32, Some(c), false).is_none());
        }
    }

    fn entered(f: &mut Form) -> Option<Vec<u8>> {
        f.key(ENTER, Some('\r'), false).map(|s| s.0.clone())
    }

    #[test]
    fn enter_hands_over_what_was_typed_and_then_ignores_keys() {
        let mut f = Form::new("demo".into());
        type_in(&mut f, "zażółć x");
        assert_eq!(entered(&mut f), Some("zażółć x".as_bytes().to_vec()));
        assert_eq!(f.status, Status::Checking);
        type_in(&mut f, "abc");
        assert_eq!(entered(&mut f), None);
    }

    #[test]
    fn an_empty_enter_is_not_sent_to_pam() {
        // every attempt counts for pam_faillock, so Enter to wake the screen must not be one
        let mut f = Form::new("demo".into());
        assert_eq!(entered(&mut f), None);
        assert_eq!(f.status, Status::Typing);
    }

    #[test]
    fn editing_takes_whole_characters_and_clears() {
        let mut f = Form::new("demo".into());
        type_in(&mut f, "abż");
        f.key(BACKSPACE, None, false);
        assert_eq!(entered(&mut f), Some(b"ab".to_vec()));
        for clear in [(ESC, None, false), (0x75, Some('u'), true), (0x63, Some('c'), true)] {
            f.status = Status::Typing;
            type_in(&mut f, "junk");
            f.key(clear.0, clear.1, clear.2);
            type_in(&mut f, "ok");
            assert_eq!(entered(&mut f), Some(b"ok".to_vec()));
        }
        f.status = Status::Wrong;
        type_in(&mut f, "a");
        assert_eq!(f.status, Status::Typing, "a key takes the red word away");
    }

    #[test]
    fn control_characters_and_too_long_input_are_dropped() {
        let mut f = Form::new("demo".into());
        f.key(0xff09, Some('\t'), false);
        f.key(0, Some('\0'), false);
        type_in(&mut f, &"a".repeat(MAX + 40));
        let got = entered(&mut f).unwrap();
        assert!(got.len() == MAX && got.iter().all(|b| *b == b'a'));
    }

    fn picture(f: &Form) -> Vec<u8> {
        let mut cv = Canvas::new(640, 360, [0, 0, 0]);
        draw(&mut cv, f, &Theme::default(), 1);
        cv.px
    }

    #[test]
    fn nothing_of_the_password_is_drawn() {
        let mut f = Form::new("demo".into());
        let empty = picture(&f);
        assert!(empty.chunks(4).any(|p| p[..3] != [0, 0, 0]), "the window itself is drawn");
        type_in(&mut f, "secret123");
        assert!(picture(&f) == empty, "typing must not change a single pixel");
        f.status = Status::Wrong;
        assert!(picture(&f) != empty, "a failure shows");
    }

    /// A PAM stack of our own: pam_exec hands the password to a script that accepts `secret`.
    fn pam_dir() -> std::path::PathBuf {
        use std::os::unix::fs::PermissionsExt;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("fd-pam-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("is-secret");
        std::fs::write(&script, "#!/bin/sh\n[ \"$(/usr/bin/tr -d '\\000')\" = secret ]\n").unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        // pam_exec calls a refusing script a system error, so pam_deny gives the answer a wrong password gets
        let stack = format!("auth [success=done default=ignore] pam_exec.so expose_authtok quiet {}\nauth required pam_deny.so\n", script.display());
        std::fs::write(dir.join("fdtest"), stack).unwrap();
        dir
    }

    #[test]
    fn pam_accepts_the_right_password_only() {
        let dir = pam_dir();
        let ask = |p: &str| check("fdtest", Some(&dir), "demo", &Secret(p.as_bytes().to_vec()));
        assert_eq!(ask("secret"), Verdict::Pass);
        assert_eq!(ask("secrets"), Verdict::Wrong);
        assert_eq!(ask(""), Verdict::Wrong);
    }

    #[test]
    fn a_service_without_a_file_is_not_used() {
        let dir = pam_dir();
        assert_eq!(service_in(&[&dir]), None);
        std::fs::write(dir.join("system-auth"), "").unwrap();
        assert_eq!(service_in(&[&dir]), Some("system-auth"));
        std::fs::write(dir.join("login"), "").unwrap();
        assert_eq!(service_in(&[Path::new("/nonexistent"), &dir]), Some("login"));
    }

    /// The real stack through `unix_chkpwd`, as a user without rights. Only for a throw-away machine with a test
    /// account: `FD_PAM_USER=demo FD_PAM_PASS=secret cargo test -- --ignored real_pam`, run as that user.
    #[test]
    #[ignore]
    fn real_pam_checks_a_test_account() {
        let (Ok(user), Ok(pass)) = (std::env::var("FD_PAM_USER"), std::env::var("FD_PAM_PASS")) else { panic!("set FD_PAM_USER and FD_PAM_PASS") };
        let service = service_in(&[Path::new("/etc/pam.d"), Path::new("/usr/lib/pam.d")]).expect("a PAM service");
        assert_eq!(check(service, None, &user, &Secret(pass.clone().into_bytes())), Verdict::Pass);
        assert_eq!(check(service, None, &user, &Secret(format!("{pass}x").into_bytes())), Verdict::Wrong);
    }
}
