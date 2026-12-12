//! qlogin: the login panel. It looks like the C greeter in caveutils: one colour, a `log` and a `pwd` frame, red
//! only for a failure, and nothing of the password is drawn. Only the panel: sessions stay with the system's logind
//! or elogind (the C `qlogin` and `qlogind` are the programs meant to replace those). It has two faces:
//! the desktop draws it over everything for `ctl session lock` (PAM checks the password on a thread of its own), and
//! `finedesktop qlogin` is the same form on a text console, in place of a display manager such as SDDM: it checks
//! the password, opens a PAM session (which registers it with logind or elogind) and runs the chosen session.

use std::{
    ffi::{CStr, CString, OsString},
    hash::{Hash, Hasher},
    io::Write,
    os::raw::{c_char, c_int, c_void},
    path::{Path, PathBuf},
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
        let word = crate::i18n::tr(if form.status == Status::Wrong { "wrong!" } else { "error!" });
        let wide = Canvas::text_width(&word, scale);
        cv.text(ox + cw + (PANEL.0 - 2) * cw / 2 - wide / 2, oy + 7 * ch, &word, th.err, scale, right);
    }
    if form.caps {
        let word = crate::i18n::tr("caps lock");
        let wide = Canvas::text_width(&word, scale);
        cv.text(ox + PANEL.0 * cw / 2 - wide / 2, oy + (PANEL.1 + 1) * ch, &word, th.warn, scale, right);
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
    /// the shape of every call below that takes a handle and flags
    pub type Step = unsafe extern "C" fn(*mut Handle, c_int) -> c_int;

    #[link(name = "pam")]
    unsafe extern "C" {
        pub fn pam_start(service: *const c_char, user: *const c_char, conv: *const Conv, h: *mut *mut Handle) -> c_int;
        pub fn pam_start_confdir(service: *const c_char, user: *const c_char, conv: *const Conv, dir: *const c_char, h: *mut *mut Handle) -> c_int;
        pub fn pam_authenticate(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_acct_mgmt(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_setcred(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_open_session(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_close_session(h: *mut Handle, flags: c_int) -> c_int;
        pub fn pam_set_item(h: *mut Handle, item: c_int, value: *const c_void) -> c_int;
        pub fn pam_putenv(h: *mut Handle, name_value: *const c_char) -> c_int;
        pub fn pam_getenvlist(h: *mut Handle) -> *mut *mut c_char;
        pub fn pam_end(h: *mut Handle, status: c_int) -> c_int;
    }

    pub const SUCCESS: c_int = 0;
    pub const IGNORE: c_int = 25;
    pub const ESTABLISH_CRED: c_int = 0x0002;
    pub const DELETE_CRED: c_int = 0x0004;
    pub const ITEM_TTY: c_int = 3;
    pub const BUF_ERR: c_int = 5;
    pub const AUTH_ERR: c_int = 7;
    pub const USER_UNKNOWN: c_int = 10;
    pub const MAXTRIES: c_int = 11;
    pub const CONV_ERR: c_int = 19;
    pub const PROMPT_ECHO_OFF: c_int = 1;
    pub const PROMPT_ECHO_ON: c_int = 2;
}

/// What the conversation answers with. The password is there only while PAM authenticates.
struct Answers {
    user: CString,
    pwd: *const u8,
    len: usize,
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
                ffi::PROMPT_ECHO_OFF => libc::strndup(answers.pwd as *const c_char, answers.len),
                ffi::PROMPT_ECHO_ON => libc::strdup(answers.user.as_ptr()),
                _ => std::ptr::null_mut(),
            };
        }
        *out = replies;
    }
    ffi::SUCCESS
}

/// One PAM transaction, ended when it goes.
struct Pam {
    h: *mut ffi::Handle,
    /// owned by this, read by `converse`
    answers: *mut Answers,
    last: c_int,
}

impl Pam {
    /// `confdir` is for tests: the service file is looked for there and nowhere else.
    fn start(service: &str, confdir: Option<&Path>, user: &str) -> Result<Pam, c_int> {
        use std::os::unix::ffi::OsStrExt;
        let (Ok(service), Ok(user)) = (CString::new(service), CString::new(user)) else { return Err(-1) };
        let Ok(confdir) = confdir.map(|d| CString::new(d.as_os_str().as_bytes())).transpose() else { return Err(-1) };
        let answers = Box::into_raw(Box::new(Answers { user, pwd: std::ptr::NonNull::dangling().as_ptr(), len: 0 }));
        let conv = ffi::Conv { conv: converse, data: answers.cast() };
        let mut h: *mut ffi::Handle = std::ptr::null_mut();
        // SAFETY: PAM copies `conv`; what `conv.data` points to lives until this transaction is dropped
        let code = unsafe {
            let user = (*answers).user.as_ptr();
            match &confdir {
                Some(dir) => ffi::pam_start_confdir(service.as_ptr(), user, &conv, dir.as_ptr(), &mut h),
                None => ffi::pam_start(service.as_ptr(), user, &conv, &mut h),
            }
        };
        if code != ffi::SUCCESS {
            // SAFETY: from `Box::into_raw` above, and PAM kept no transaction
            drop(unsafe { Box::from_raw(answers) });
            return Err(code);
        }
        Ok(Pam { h, answers, last: code })
    }

    fn step(&mut self, call: ffi::Step, flags: c_int) -> c_int {
        // SAFETY: the handle is a started transaction
        self.last = unsafe { call(self.h, flags) };
        self.last
    }

    fn authenticate(&mut self, pwd: &Secret) -> Verdict {
        // SAFETY: `answers` is ours; the pointer to the password is taken back before `pwd` can go
        unsafe {
            (*self.answers).pwd = pwd.0.as_ptr();
            (*self.answers).len = pwd.0.len();
        }
        let code = self.step(ffi::pam_authenticate, 0);
        // SAFETY: as above
        unsafe { (*self.answers).len = 0 };
        match code {
            ffi::SUCCESS => Verdict::Pass,
            ffi::AUTH_ERR | ffi::USER_UNKNOWN | ffi::MAXTRIES => Verdict::Wrong,
            other => Verdict::Error(other),
        }
    }

    fn set_tty(&mut self, tty: &str) {
        if let Ok(tty) = CString::new(tty) {
            // SAFETY: PAM copies the string
            unsafe { ffi::pam_set_item(self.h, ffi::ITEM_TTY, tty.as_ptr().cast()) };
        }
    }

    fn put_env(&mut self, name: &str, value: &str) {
        if let Ok(pair) = CString::new(format!("{name}={value}")) {
            // SAFETY: PAM copies the string
            unsafe { ffi::pam_putenv(self.h, pair.as_ptr()) };
        }
    }

    /// The environment the modules want the session to have.
    fn env(&self) -> Vec<(OsString, OsString)> {
        use std::os::unix::ffi::OsStringExt;
        let mut out = Vec::new();
        // SAFETY: a NULL-ended list of C strings that the caller has to free, strings and list
        unsafe {
            let list = ffi::pam_getenvlist(self.h);
            if list.is_null() {
                return out;
            }
            let mut at = list;
            while !(*at).is_null() {
                let mut name = CStr::from_ptr(*at).to_bytes().to_vec();
                if let Some(eq) = name.iter().position(|b| *b == b'=') {
                    let value = name.split_off(eq + 1);
                    name.pop();
                    out.push((OsString::from_vec(name), OsString::from_vec(value)));
                }
                libc::free((*at).cast());
                at = at.add(1);
            }
            libc::free(list.cast());
        }
        out
    }
}

impl Drop for Pam {
    fn drop(&mut self) {
        // SAFETY: ended once; `answers` came from `Box::into_raw` and PAM no longer reads it after the end
        unsafe {
            ffi::pam_end(self.h, self.last);
            drop(Box::from_raw(self.answers));
        }
    }
}

/// Ask PAM whether `pwd` is `user`'s password. Blocks (a failure takes PAM about two seconds).
pub fn check(service: &str, confdir: Option<&Path>, user: &str, pwd: &Secret) -> Verdict {
    match Pam::start(service, confdir, user) {
        Ok(mut pam) => pam.authenticate(pwd),
        Err(code) => Verdict::Error(code),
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

// ---- the login on a text console, in place of SDDM ---------------------------------------------------------------

/// The longest user name taken, as in the C greeter.
const MAX_USER: usize = 63;

/// One key as a raw terminal sends it.
#[derive(Debug, PartialEq)]
enum Key {
    Char(char),
    Ctrl(char),
    Enter,
    Backspace,
    Tab,
    Up,
    Down,
    Esc,
    Other,
}

/// The first key in `buf` and the number of bytes it takes. `None`: the bytes so far are only a part of one.
fn next_key(buf: &[u8]) -> Option<(Key, usize)> {
    let &first = buf.first()?;
    Some(match first {
        b'\r' | b'\n' => (Key::Enter, 1),
        0x7f | 8 => (Key::Backspace, 1),
        b'\t' => (Key::Tab, 1),
        0x1b => match buf.get(1) {
            Some(b'[' | b'O') => {
                // parameters, then one final byte
                let end = buf.iter().skip(2).position(|b| (0x40..=0x7e).contains(b))? + 2;
                let key = match &buf[1..=end] {
                    b"[A" => Key::Up,
                    b"[B" => Key::Down,
                    b"[Z" => Key::Tab,
                    _ => Key::Other,
                };
                (key, end + 1)
            }
            _ => (Key::Esc, 1),
        },
        1..=26 => (Key::Ctrl((first - 1 + b'a') as char), 1),
        0 | 28..=31 => (Key::Other, 1),
        _ => {
            let len = match first {
                0x20..=0x7e => 1,
                0xc2..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf4 => 4,
                _ => return Some((Key::Other, 1)),
            };
            match std::str::from_utf8(buf.get(..len)?).ok().and_then(|s| s.chars().next()) {
                Some(c) => (Key::Char(c), len),
                None => (Key::Other, 1),
            }
        }
    })
}

enum Step {
    Redraw,
    Login(Secret),
    Quit,
}

/// The text form: the same `Form` as the panel, with a user name that can be typed.
struct Greeter {
    form: Form,
    on_user: bool,
    /// Ctrl+S: ask for the session after the login
    ask_session: bool,
}

impl Greeter {
    fn new(user: String) -> Greeter {
        let on_user = user.is_empty();
        Greeter { form: Form::new(user), on_user, ask_session: false }
    }

    fn key(&mut self, key: Key) -> Step {
        self.form.status = Status::Typing;
        match key {
            Key::Tab | Key::Up | Key::Down => self.on_user = !self.on_user,
            Key::Ctrl('c') => {
                self.form.user.clear();
                wipe(&mut self.form.typed);
                self.on_user = true;
            }
            Key::Ctrl('d') if self.form.user.is_empty() && self.form.typed.is_empty() => return Step::Quit,
            Key::Ctrl('d') => {}
            Key::Ctrl('s') => self.ask_session = true,
            Key::Enter if self.on_user => self.on_user = self.form.user.is_empty(),
            Key::Enter if self.form.user.is_empty() => self.on_user = true,
            key if self.on_user => match key {
                Key::Backspace => {
                    self.form.user.pop();
                }
                Key::Ctrl('u') => self.form.user.clear(),
                Key::Char(c) if !c.is_control() && self.form.user.len() + c.len_utf8() <= MAX_USER => self.form.user.push(c),
                _ => {}
            },
            key => {
                let (sym, ch, ctrl) = match key {
                    Key::Enter => (0xff0d, None, false),
                    Key::Backspace => (0xff08, None, false),
                    Key::Char(c) => (0, Some(c), false),
                    Key::Ctrl(c) => (0, Some(c), true),
                    _ => return Step::Redraw,
                };
                if let Some(pwd) = self.form.key(sym, ch, ctrl) {
                    return Step::Login(pwd);
                }
            }
        }
        Step::Redraw
    }
}

const GREEN: &str = "\x1b[0;32;40m";
const RED: &str = "\x1b[0;31;40m";
const SELECTED: &str = "\x1b[0;30;42m";
/// the characters of a name that fit in a field, the last cell being the cursor's
const SHOWN: usize = 23;

/// The terminal row and column (from 1) of a `w` by `h` box in the middle.
fn centre(rows: u16, cols: u16, w: i32, h: i32) -> (i32, i32) {
    (((rows as i32 - h) / 2 + 1).max(1), ((cols as i32 - w) / 2 + 1).max(1))
}

/// A frame with its inside blanked; the label sits in the top edge.
fn text_box(out: &mut String, y: i32, x: i32, w: i32, h: i32, label: &str) {
    let across = |n: i32| "─".repeat(n.max(0) as usize);
    let top = if label.is_empty() { across(w - 2) } else { format!("─ {label} {}", across(w - 5 - label.len() as i32)) };
    out.push_str(&format!("\x1b[{y};{x}H┌{top}┐"));
    for row in 1..h - 1 {
        out.push_str(&format!("\x1b[{};{x}H│{}│", y + row, " ".repeat((w - 2) as usize)));
    }
    out.push_str(&format!("\x1b[{};{x}H└{}┘", y + h - 1, across(w - 2)));
}

/// One frame of the text form. It is not given anything that was typed as a password.
fn screen(user: &str, on_user: bool, status: Status, rows: u16, cols: u16, clear: bool) -> String {
    let (y, x) = centre(rows, cols, PANEL.0, PANEL.1);
    let mut s = format!("{GREEN}\x1b[?25l{}", if clear { "\x1b[2J" } else { "" });
    let skip = user.chars().count().saturating_sub(SHOWN);
    let name: String = user.chars().skip(skip).collect();
    text_box(&mut s, y, x, PANEL.0, PANEL.1, "");
    text_box(&mut s, y + 1, x + 2, FIELD, 3, "log");
    s.push_str(&format!("\x1b[{};{}H{name}", y + 2, x + 4));
    let word = match status {
        Status::Wrong => "wrong!",
        Status::Failed => "error!",
        Status::Typing | Status::Checking => "",
    };
    if !word.is_empty() {
        s.push_str(RED);
    }
    text_box(&mut s, y + 4, x + 2, FIELD, 3, "pwd");
    if !word.is_empty() {
        s.push_str(&format!("\x1b[{};{}H{word}{GREEN}", y + 7, x + 1 + (PANEL.0 - 2 - word.len() as i32) / 2));
    }
    // the cursor never moves in pwd: no stars, no length, no sign of typing
    let (row, col) = if on_user { (y + 2, x + 4 + name.chars().count() as i32) } else { (y + 5, x + 4) };
    s.push_str(&format!("\x1b[{row};{col}H\x1b[?25h"));
    s
}

/// The session picker of Ctrl+S.
fn picker(names: &[&str], selected: usize, rows: u16, cols: u16) -> String {
    let visible = names.len().min(12).min((rows as usize).saturating_sub(4)).max(1);
    let top = (selected + 1).saturating_sub(visible);
    let (y, x) = centre(rows, cols, PANEL.0, visible as i32 + 2);
    let mut s = format!("{GREEN}\x1b[?25l\x1b[2J");
    text_box(&mut s, y, x, PANEL.0, visible as i32 + 2, "ses");
    let width = (PANEL.0 - 4) as usize;
    for (i, name) in names.iter().enumerate().skip(top).take(visible) {
        let mark = if i == selected { SELECTED } else { "" };
        s.push_str(&format!("\x1b[{};{}H{mark} {name:<width$.width$} {GREEN}", y + 1 + (i - top) as i32, x + 1));
    }
    s
}

#[derive(Clone, Debug, PartialEq)]
struct Session {
    name: String,
    /// empty: the user's own shell
    exec: String,
    kind: &'static str,
}

/// `Name=` and `Exec=` of a desktop entry that is meant to be shown.
fn desktop_entry(text: &str) -> Option<(String, String)> {
    let (mut name, mut exec, mut inside) = (String::new(), String::new(), false);
    for line in text.lines().map(str::trim_end) {
        if line.starts_with('[') {
            inside = line == "[Desktop Entry]";
        } else if !inside {
        } else if let Some(v) = line.strip_prefix("Name=") {
            name = v.into();
        } else if let Some(v) = line.strip_prefix("Exec=") {
            // without the %f, %u ... places of the desktop entry rules
            exec = v.split(' ').filter(|w| !(w.len() == 2 && w.starts_with('%'))).collect::<Vec<_>>().join(" ");
        } else if line == "Hidden=true" || line == "NoDisplay=true" {
            return None;
        }
    }
    (!exec.is_empty()).then_some((name, exec))
}

/// The sessions of the .desktop files in `dirs`, by file name, and the shell last.
fn sessions(dirs: &[PathBuf]) -> Vec<Session> {
    let mut out = Vec::new();
    for dir in dirs {
        let mut files: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
        files.retain(|f| f.extension().is_some_and(|x| x == "desktop"));
        files.sort();
        for file in files {
            let Some((name, exec)) = std::fs::read_to_string(&file).ok().and_then(|t| desktop_entry(&t)) else { continue };
            let name = if name.is_empty() { file.file_stem().unwrap_or_default().to_string_lossy().into_owned() } else { name };
            out.push(Session { name, exec, kind: "wayland" });
        }
    }
    out.push(Session { name: "shell".into(), exec: String::new(), kind: "tty" });
    out
}

/// Nobody is asked: the one used last, else finedesktop, else the first graphical one, else the shell.
fn choose(list: &[Session], last: &str) -> usize {
    let find = |name: &str| list.iter().position(|s| s.name == name);
    find(last).or_else(|| find("finedesktop")).or_else(|| list.iter().position(|s| s.kind != "tty")).unwrap_or(list.len().saturating_sub(1))
}

/// Where one run of the console login reads and writes. The other places than the system's are for tests.
struct Places {
    /// `--pam-dir`: test mode
    pam_dir: Option<PathBuf>,
    sessions: Vec<PathBuf>,
    /// the last user and session: the first two lines
    state: PathBuf,
    home: Option<PathBuf>,
}

/// The terminal in raw mode, as it was found when this goes.
struct Tty {
    was: libc::termios,
}

impl Tty {
    fn raw() -> Option<Tty> {
        // SAFETY: `was` is filled by tcgetattr before it is read
        let was = unsafe {
            let mut was: libc::termios = std::mem::zeroed();
            (libc::tcgetattr(0, &mut was) == 0).then_some(was)?
        };
        let tty = Tty { was };
        tty.enter();
        Some(tty)
    }

    fn enter(&self) {
        let mut t = self.was;
        t.c_lflag &= !(libc::ECHO | libc::ICANON | libc::ISIG | libc::IEXTEN);
        t.c_iflag &= !(libc::ICRNL | libc::IXON);
        t.c_cc[libc::VMIN] = 1;
        t.c_cc[libc::VTIME] = 0;
        // SAFETY: a settings struct made from the terminal's own; TCSAFLUSH also drops what was typed ahead
        unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &t) };
    }

    fn leave(&self) {
        say("\x1b[0m\x1b[2J\x1b[H\x1b[?25h");
        // SAFETY: the settings read from this terminal
        unsafe { libc::tcsetattr(0, libc::TCSAFLUSH, &self.was) };
    }

    fn size(&self) -> (u16, u16) {
        // SAFETY: the call fills the struct
        let size = unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            (libc::ioctl(1, libc::TIOCGWINSZ, &mut size) == 0).then_some((size.ws_row, size.ws_col))
        };
        size.filter(|(r, c)| *r > 0 && *c > 0).unwrap_or((24, 80))
    }
}

impl Drop for Tty {
    fn drop(&mut self) {
        self.leave();
    }
}

/// One write per frame.
fn say(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes()).and_then(|()| out.flush());
}

/// Keys from the terminal, one at a time. What has been read is overwritten as soon as it is taken.
struct Keys {
    buf: [u8; 256],
    len: usize,
}

impl Keys {
    fn clear(&mut self) {
        // SAFETY: the pointer and length describe the array
        unsafe { libc::explicit_bzero(self.buf.as_mut_ptr().cast(), self.buf.len()) };
        self.len = 0;
    }

    /// `None`: the terminal is gone.
    fn next(&mut self) -> Option<Key> {
        loop {
            if let Some((key, used)) = next_key(&self.buf[..self.len]) {
                self.buf.copy_within(used..self.len, 0);
                self.buf[self.len - used..self.len].fill(0);
                self.len -= used;
                return Some(key);
            }
            if self.len == self.buf.len() {
                self.clear();
            }
            // SAFETY: reads into the free part of the array
            let n = unsafe { libc::read(0, self.buf[self.len..].as_mut_ptr().cast(), self.buf.len() - self.len) };
            match n {
                1.. => self.len += n as usize,
                _ if n < 0 && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted => {}
                _ => return None,
            }
        }
    }
}

struct Account {
    name: CString,
    uid: libc::uid_t,
    gid: libc::gid_t,
    home: PathBuf,
    shell: PathBuf,
}

fn account(name: &str) -> Option<Account> {
    use std::os::unix::ffi::OsStringExt;
    let name = CString::new(name).ok()?;
    // SAFETY: this process has one thread here, and the entry is copied before another lookup
    unsafe {
        let e = libc::getpwnam(name.as_ptr());
        if e.is_null() {
            return None;
        }
        let path = |p: *const c_char| PathBuf::from(OsString::from_vec(CStr::from_ptr(p).to_bytes().to_vec()));
        let shell = path((*e).pw_shell);
        let shell = if shell.as_os_str().is_empty() { PathBuf::from("/bin/sh") } else { shell };
        Some(Account { name, uid: (*e).pw_uid, gid: (*e).pw_gid, home: path((*e).pw_dir), shell })
    }
}

/// Start the session as `who` and make the terminal theirs. `real`: false in test mode, which changes no identity.
fn start(who: &Account, session: &Session, pam_env: Vec<(OsString, OsString)>, real: bool) -> std::io::Result<std::process::Child> {
    use std::os::unix::{ffi::OsStrExt, process::CommandExt};
    let mut cmd = if session.exec.is_empty() {
        // a leading dash makes it a login shell
        let mut shell = std::process::Command::new(&who.shell);
        let mut dashed = OsString::from("-");
        dashed.push(who.shell.file_name().unwrap_or_default());
        shell.arg0(dashed);
        shell
    } else {
        let mut sh = std::process::Command::new("/bin/sh");
        sh.arg("-lc").arg(format!("exec {}", session.exec));
        sh
    };
    let name = std::ffi::OsStr::from_bytes(who.name.as_bytes());
    cmd.env_clear()
        .env("HOME", &who.home)
        .env("USER", name)
        .env("LOGNAME", name)
        .env("SHELL", &who.shell)
        .env("PATH", "/usr/local/bin:/usr/bin:/bin")
        .env("TERM", std::env::var_os("TERM").unwrap_or_else(|| "linux".into()));
    let runtime = pam_env.iter().find(|(k, _)| k == "XDG_RUNTIME_DIR").map(|(_, v)| PathBuf::from(v).join("bus"));
    if let Some(bus) = runtime.filter(|bus| bus.exists()) {
        cmd.env("DBUS_SESSION_BUS_ADDRESS", format!("unix:path={}", bus.display()));
    }
    cmd.envs(pam_env);
    // SAFETY: looked up here, because the child may only make system calls
    let tty_group = unsafe {
        let g = libc::getgrnam(c"tty".as_ptr());
        (!g.is_null()).then(|| (*g).gr_gid)
    };
    let (uid, gid) = (who.uid, who.gid);
    let home = CString::new(who.home.as_os_str().as_bytes()).unwrap_or_default();
    // SAFETY: only system calls between fork and exec; the groups were set before the fork
    unsafe {
        cmd.pre_exec(move || {
            let done = |ok: bool| if ok { Ok(()) } else { Err(std::io::Error::last_os_error()) };
            libc::setsid();
            // job control, Ctrl+C and the hangup at logout need the terminal as this session's own
            libc::ioctl(0, libc::TIOCSCTTY, c_int::from(real));
            // stderr here is the login's log, and a shell prompts on stderr: it goes where the panel was drawn
            done(libc::dup2(1, 2) >= 0)?;
            if real {
                // while root can still give it away: group tty and 0620 as login(1) does, else the user alone
                if libc::fchown(0, uid, tty_group.unwrap_or(gid)) == 0 {
                    libc::fchmod(0, if tty_group.is_some() { 0o620 } else { 0o600 });
                }
                done(libc::setgid(gid) == 0)?;
                done(libc::setuid(uid) == 0)?;
                if uid != 0 && libc::setuid(0) == 0 {
                    return Err(std::io::Error::from_raw_os_error(libc::EPERM));
                }
            }
            if libc::chdir(home.as_ptr()) != 0 {
                done(libc::chdir(c"/".as_ptr()) == 0)?;
            }
            Ok(())
        });
    }
    cmd.spawn()
}

fn terminal() -> String {
    // SAFETY: the returned string is copied at once
    unsafe {
        let name = libc::ttyname(0);
        if name.is_null() { "/dev/tty".into() } else { CStr::from_ptr(name).to_string_lossy().into_owned() }
    }
}

/// Check the password, open a session and run it to its end. `Err`: what the form shows next.
fn login(at: &Places, form: &mut Greeter, keys: &mut Keys, tty: &Tty, service: &str, pwd: Secret) -> Result<(), Status> {
    let user = form.form.user.clone();
    let failed = |what: &str, code: c_int| {
        eprintln!("qlogin: {what}: PAM returned {code}");
        Status::Failed
    };
    let mut pam = Pam::start(service, at.pam_dir.as_deref(), &user).map_err(|c| failed("start", c))?;
    let line = terminal();
    pam.set_tty(&line);
    match pam.authenticate(&pwd) {
        Verdict::Pass => {}
        Verdict::Wrong => return Err(Status::Wrong),
        Verdict::Error(c) => return Err(failed("authentication", c)),
    }
    drop(pwd);
    let code = pam.step(ffi::pam_acct_mgmt, 0);
    if code != ffi::SUCCESS {
        return Err(failed("account", code));
    }
    let mut who = account(&user).ok_or(Status::Failed)?;
    if let Some(home) = &at.home {
        who.home = home.clone();
    }
    let real = at.pam_dir.is_none();

    let list = sessions(&at.sessions);
    let last = std::fs::read_to_string(&at.state).unwrap_or_default();
    let mut selected = choose(&list, last.lines().nth(1).unwrap_or(""));
    if std::mem::take(&mut form.ask_session) {
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        loop {
            let (rows, cols) = tty.size();
            say(&picker(&names, selected, rows, cols));
            match keys.next() {
                Some(Key::Enter) => break,
                Some(Key::Up) => selected = selected.saturating_sub(1),
                Some(Key::Down | Key::Tab) => selected = (selected + 1).min(list.len() - 1),
                Some(Key::Char(c @ '1'..='9')) if (c as usize - '1' as usize) < list.len() => selected = c as usize - '1' as usize,
                None | Some(Key::Ctrl('c' | 'd')) => return Err(Status::Typing),
                _ => {}
            }
        }
    }
    let session = &list[selected];

    // pam_systemd or pam_elogind reads these to register the session with the right seat and console
    pam.put_env("XDG_SESSION_TYPE", session.kind);
    pam.put_env("XDG_SESSION_CLASS", "user");
    if session.kind != "tty" {
        pam.put_env("XDG_SESSION_DESKTOP", &session.name);
    }
    if let Some(vt) = line.strip_prefix("/dev/tty").filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
        pam.put_env("XDG_SEAT", "seat0");
        pam.put_env("XDG_VTNR", vt);
    }
    // the groups come before the credentials, so that the ones PAM adds stay (as in login(1))
    // SAFETY: plain system call with a name that outlives it
    if real && unsafe { libc::initgroups(who.name.as_ptr(), who.gid) } != 0 {
        return Err(Status::Failed);
    }
    let code = pam.step(ffi::pam_setcred, ffi::ESTABLISH_CRED);
    if code != ffi::SUCCESS && code != ffi::IGNORE {
        return Err(failed("credentials", code));
    }
    let code = pam.step(ffi::pam_open_session, 0);
    if code != ffi::SUCCESS {
        pam.step(ffi::pam_setcred, ffi::DELETE_CRED);
        return Err(failed("session", code));
    }
    // in a directory only root writes to, never in the user's home
    if let Some(dir) = at.state.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Err(e) = std::fs::write(&at.state, format!("{user}\n{}\n", session.name)) {
        eprintln!("qlogin: {}: {e}", at.state.display());
    }
    tty.leave();
    let env = pam.env();
    if !env.iter().any(|(k, _)| k == "XDG_SESSION_ID") {
        eprintln!("qlogin: no logind session (no pam_systemd or pam_elogind in the login stack?)");
    }
    let ran = start(&who, session, env, real).and_then(|mut child| child.wait());
    if real {
        // the terminal is root's again before the next login
        // SAFETY: plain system calls on standard input
        unsafe {
            if libc::fchown(0, 0, 0) == 0 {
                libc::fchmod(0, 0o600);
            }
        }
    }
    pam.step(ffi::pam_close_session, 0);
    pam.step(ffi::pam_setcred, ffi::DELETE_CRED);
    ran.map(|_| ()).map_err(|e| {
        eprintln!("qlogin: {}: {e}", session.name);
        Status::Failed
    })
}

const USAGE: &str = "finedesktop qlogin: the login on a text console, in place of a display manager (./install qlogin)
  It has to run as root on a terminal. Tab moves between log and pwd, Ctrl+C clears, Ctrl+S asks for the session.
  --pam-dir DIR   test mode, for a normal user: PAM reads DIR/login and no identity changes. With it:
                  --sessions DIR, --state FILE, --home DIR";

fn places(args: &[String]) -> Result<Places, String> {
    let mut at = Places {
        pam_dir: None,
        sessions: vec!["/usr/share/wayland-sessions".into()],
        state: "/var/lib/finedesktop-qlogin/last".into(),
        home: None,
    };
    let mut test_only = None;
    let mut it = args.iter();
    while let Some(word) = it.next() {
        let mut value = || it.next().map(PathBuf::from).ok_or_else(|| format!("{word} takes a value"));
        match word.as_str() {
            "--pam-dir" => at.pam_dir = Some(value()?),
            "--sessions" => at.sessions = vec![value()?],
            "--state" => at.state = value()?,
            "--home" => at.home = Some(value()?),
            _ => return Err(format!("unknown word '{word}'")),
        }
        if word != "--pam-dir" {
            test_only = Some(word.clone());
        }
    }
    if let (None, Some(word)) = (&at.pam_dir, test_only) {
        return Err(format!("{word} is for test mode (--pam-dir)"));
    }
    Ok(at)
}

/// The console login. One run takes one login and ends with its session; the service starts the next one.
pub fn console(args: &[String]) -> i32 {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return 0;
    }
    let refuse = |why: &str| {
        eprintln!("qlogin: {why}");
        1
    };
    let at = match places(args) {
        Ok(at) => at,
        Err(e) => return refuse(&e),
    };
    // SAFETY: plain system calls
    let (root, on_terminal) = unsafe { (libc::geteuid() == 0, libc::isatty(0) == 1) };
    match (&at.pam_dir, root) {
        // a made-up PAM stack must never open a session with root's rights
        (Some(_), true) => return refuse("test mode (--pam-dir) is not for root"),
        (None, false) => return refuse("must run as root (it is a login program); see --help"),
        _ => {}
    }
    // without its file PAM would use `other`, which refuses everyone
    let dirs = [Path::new("/etc/pam.d"), Path::new("/usr/lib/pam.d")];
    if at.pam_dir.is_none() && !dirs.iter().any(|d| d.join("login").is_file()) {
        return refuse("no PAM file for the service 'login'");
    }
    if !on_terminal {
        return refuse("standard input is not a terminal");
    }
    // no core dump and no tracing of a process that holds passwords
    // SAFETY: plain system call
    unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) };
    let Some(tty) = Tty::raw() else { return refuse("cannot set up the terminal") };
    let last = std::fs::read_to_string(&at.state).unwrap_or_default();
    let mut form = Greeter::new(last.lines().next().unwrap_or("").into());
    let mut keys = Keys { buf: [0; 256], len: 0 };
    let mut clear = true;
    loop {
        let (rows, cols) = tty.size();
        say(&screen(&form.form.user, form.on_user, form.form.status, rows, cols, clear));
        clear = false;
        let Some(key) = keys.next() else { return 0 };
        match form.key(key) {
            Step::Redraw => {}
            Step::Quit => return 0,
            Step::Login(pwd) => {
                keys.clear();
                match login(&at, &mut form, &mut keys, &tty, "login", pwd) {
                    Ok(()) => return 0,
                    Err(status) => form.form.status = status,
                }
                // drops whatever was typed while PAM was making up its mind
                tty.enter();
                keys.clear();
                clear = true;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all_keys(mut b: &[u8]) -> Vec<Key> {
        let mut out = Vec::new();
        while let Some((k, n)) = next_key(b) {
            out.push(k);
            b = &b[n..];
        }
        out
    }

    #[test]
    fn terminal_bytes_become_keys() {
        use Key::*;
        assert_eq!(all_keys("aż€".as_bytes()), [Char('a'), Char('ż'), Char('€')]);
        assert_eq!(all_keys(b"\r\n\x7f\x08\t"), [Enter, Enter, Backspace, Backspace, Tab]);
        assert_eq!(all_keys(b"\x1b[A\x1b[B\x1b[Z"), [Up, Down, Tab]);
        assert_eq!(all_keys(b"\x1b[3~x\x1bOPy"), [Other, Char('x'), Other, Char('y')], "a function key types nothing");
        assert_eq!(all_keys(b"\x1b"), [Esc]);
        assert_eq!(all_keys(b"\x03\x04\x13\x15"), [Ctrl('c'), Ctrl('d'), Ctrl('s'), Ctrl('u')]);
        assert_eq!(next_key(&"ż".as_bytes()[..1]), None, "half a character waits for the rest");
        assert_eq!(all_keys(b"\xffa"), [Other, Char('a')]);
    }

    fn feed(g: &mut Greeter, s: &str) -> Option<(String, Vec<u8>)> {
        let mut got = None;
        for k in all_keys(s.as_bytes()) {
            if let Step::Login(p) = g.key(k) {
                got = Some((g.form.user.clone(), p.0.clone()));
            }
        }
        got
    }

    #[test]
    fn the_text_form_takes_a_name_then_a_password() {
        let mut g = Greeter::new(String::new());
        assert!(g.on_user);
        assert_eq!(feed(&mut g, "\rdemo\x7fo\r"), None);
        assert!(!g.on_user, "Enter in log moves to pwd, only with a name");
        assert_eq!(feed(&mut g, "sekret\r"), Some(("demo".into(), b"sekret".to_vec())));
    }

    #[test]
    fn the_text_form_moves_clears_and_leaves() {
        let mut g = Greeter::new("demo".into());
        assert!(!g.on_user, "a known name starts in pwd");
        feed(&mut g, "\t\x15root\t");
        assert!(!g.on_user && g.form.user == "root");
        feed(&mut g, "ab\x03");
        assert!(g.on_user && g.form.user.is_empty(), "Ctrl+C clears both");
        assert_eq!(feed(&mut g, "\t\r"), None, "Enter in pwd without a name goes back to log");
        assert!(g.on_user);
        assert!(matches!(g.key(Key::Ctrl('d')), Step::Quit));
        feed(&mut g, "x");
        assert!(matches!(g.key(Key::Ctrl('d')), Step::Redraw), "not while something is typed");
        assert!(!g.ask_session);
        feed(&mut g, "\x13");
        assert!(g.ask_session);
        g.form.status = Status::Wrong;
        feed(&mut g, "\t");
        assert_eq!(g.form.status, Status::Typing, "any key takes the red word away");
        feed(&mut g, &"u".repeat(100));
        feed(&mut g, "\t\t");
        assert!(g.form.user.len() <= MAX_USER);
    }

    #[test]
    fn the_text_screen_looks_like_the_c_greeter() {
        let s = screen("demo", false, Status::Typing, 24, 80, true);
        assert!(s.starts_with("\x1b[0;32;40m") && s.contains("\x1b[2J"));
        assert!(s.contains("─ log ") && s.contains("─ pwd ") && s.contains("demo"));
        assert!(!s.contains("0;31;40m") && !s.contains("wrong!"));
        assert!(s.ends_with("\x1b[13;29H\x1b[?25h"), "the cursor rests at the start of pwd: {s:?}");
        assert!(screen("demo", true, Status::Typing, 24, 80, false).ends_with("\x1b[10;33H\x1b[?25h"), "and after the name in log");
        let w = screen("demo", false, Status::Wrong, 24, 80, false);
        assert!(w.contains("\x1b[0;31;40m") && w.contains("wrong!") && !w.contains("\x1b[2J"));
        assert!(screen("demo", false, Status::Failed, 24, 80, false).contains("error!"));
        screen(&"n".repeat(63), true, Status::Typing, 5, 10, true); // a tiny terminal must not panic
    }

    #[test]
    fn sessions_come_from_desktop_files() {
        let e = "[Desktop Entry]\nName=fine\nExec=/bin/fine --x %U\n[Desktop Action a]\nExec=other\n";
        assert_eq!(desktop_entry(e), Some(("fine".into(), "/bin/fine --x".into())));
        assert_eq!(desktop_entry("[Desktop Entry]\nName=h\nExec=h\nHidden=true\n"), None);
        assert_eq!(desktop_entry("[Desktop Entry]\nName=n\n"), None);
        let dir = pam_dir().join("sessions");
        std::fs::create_dir_all(&dir).unwrap();
        for (f, n) in [("b.desktop", "finedesktop"), ("a.desktop", "dwl"), ("c.txt", "no")] {
            std::fs::write(dir.join(f), format!("[Desktop Entry]\nName={n}\nExec={n}-run\n")).unwrap();
        }
        let list = sessions(&[PathBuf::from("/nonexistent"), dir]);
        let names: Vec<&str> = list.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["dwl", "finedesktop", "shell"]);
        assert_eq!(list[2], Session { name: "shell".into(), exec: String::new(), kind: "tty" });
        assert_eq!(choose(&list, ""), 1, "finedesktop unless another was used");
        assert_eq!(choose(&list, "dwl"), 0);
        assert_eq!(choose(&list, "gone"), 1);
        assert_eq!(choose(&list[2..], ""), 0);
    }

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
