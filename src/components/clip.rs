//! The clipboard that outlives its owner, and a short history of what was copied (text only, in memory only, never on disk).
//!
//! When a client sets the clipboard we ask it for every format it offers (a few seconds at most, a few MiB at most),
//! and once all of them arrived we become the owner ourselves: the client gets `cancelled`, and what was copied stays pasteable
//! after that client has closed (the classic loss: copy in a program, close it, paste nothing). If any format is too big or
//! too slow the client stays the owner, as before, and only the text goes to the history.
//! A selection that offers `x-kde-passwordManagerHint` (a password manager) is never read, kept or taken over.
//!
//! Config: `clip_history = 20` (how many texts; 0 = all of this off), `clip_persist = on` (take over). `ctl clip [list|N|clear]`.

use crate::state::Desktop;
use smithay::reexports::calloop::{
    Interest, Mode, PostAction,
    generic::Generic,
    timer::{TimeoutAction, Timer},
};
use smithay::wayland::selection::{
    SelectionSource, SelectionTarget,
    data_device::{clear_data_device_selection, request_data_device_client_selection, set_data_device_selection},
};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::Arc;
use std::time::Duration;

/// what one format may weigh, what all together may weigh, how many formats, how long we wait for them
const ITEM_MAX: usize = 4 << 20;
const JOB_MAX: usize = 16 << 20;
const FORMATS_MAX: usize = 8;
const WAIT: Duration = Duration::from_secs(3);
/// text formats, best first
const TEXT: [&str; 5] = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain", "STRING", "TEXT"];

/// what a server-side selection serves: every format with its bytes
pub type Held = Arc<Vec<(String, Vec<u8>)>>;

#[derive(Default)]
pub struct Clip {
    /// counts every selection a client sets; work for an older one is dropped
    seq: u64,
    pub hist: VecDeque<String>,
    job: Option<Job>,
}

struct Job {
    seq: u64,
    items: Vec<Item>,
}

struct Item {
    mime: String,
    buf: Vec<u8>,
    done: bool,
    ok: bool,
}

/// Put `text` at the front of the history: no empty text, no repeat (an older equal one moves up), at most `max` kept.
pub fn push_hist(hist: &mut VecDeque<String>, text: &str, max: usize) {
    if text.is_empty() || max == 0 {
        return;
    }
    hist.retain(|t| t != text);
    hist.push_front(text.to_string());
    hist.truncate(max);
}

/// The text of a selection: the first of the text formats that it holds.
pub fn text_of(items: &[(String, Vec<u8>)]) -> Option<String> {
    TEXT.iter().find_map(|m| items.iter().find(|(k, _)| k == m)).map(|(_, b)| String::from_utf8_lossy(b).into_owned())
}

/// A format that is asked for: not the protocol's bookkeeping targets.
fn wanted(mime: &str) -> bool {
    !matches!(mime, "TARGETS" | "SAVE_TARGETS" | "MULTIPLE" | "TIMESTAMP" | "DELETE") && !mime.is_empty()
}

pub fn secret(mimes: &[String]) -> bool {
    mimes.iter().any(|m| m.to_lowercase().contains("passwordmanagerhint"))
}

/// One line for `ctl clip list`.
pub fn preview(text: &str) -> String {
    let one: String = text.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    let one = one.trim();
    if one.chars().count() > 60 { format!("{}...", one.chars().take(60).collect::<String>()) } else { one.to_string() }
}

fn pipe() -> Option<(std::fs::File, OwnedFd)> {
    let mut fds = [0i32; 2];
    // Safety: pipe2 fills two new descriptors that nothing else owns.
    unsafe {
        if libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) != 0 {
            return None;
        }
        let fl = libc::fcntl(fds[0], libc::F_GETFL);
        libc::fcntl(fds[0], libc::F_SETFL, fl | libc::O_NONBLOCK);
        Some((std::fs::File::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])))
    }
}

impl Desktop {
    /// A client set the clipboard (`None`: it cleared it).
    pub fn clip_new(&mut self, source: Option<SelectionSource>) {
        self.clip.seq += 1;
        self.clip.job = None;
        let Some(src) = source else { return };
        let mimes: Vec<String> = src.mime_types().into_iter().filter(|m| wanted(m)).collect();
        if self.config.clip_history == 0 || mimes.is_empty() || secret(&mimes) {
            return;
        }
        let seq = self.clip.seq;
        // the selection is set after this call returns, so ask for the data a moment later
        self.loop_handle.insert_idle(move |st| st.clip_capture(seq, mimes));
    }

    fn clip_capture(&mut self, seq: u64, mimes: Vec<String>) {
        if seq != self.clip.seq {
            return;
        }
        let mut items = Vec::new();
        let seat = self.seat.clone();
        for mime in mimes.into_iter().take(FORMATS_MAX) {
            let Some((rd, wr)) = pipe() else { continue };
            if request_data_device_client_selection::<Desktop>(&seat, mime.clone(), wr).is_err() {
                continue;
            }
            let idx = items.len();
            items.push(Item { mime, buf: Vec::new(), done: false, ok: false });
            let src = Generic::new(rd, Interest::READ, Mode::Level);
            let _ = self.loop_handle.insert_source(src, move |_, file, st| {
                // Safety: the file is not dropped while the source is alive.
                let file = unsafe { file.get_mut() };
                Ok(st.clip_read(seq, idx, file))
            });
        }
        if items.is_empty() {
            return;
        }
        self.clip.job = Some(Job { seq, items });
        let _ = self.loop_handle.insert_source(Timer::from_duration(WAIT), move |_, _, st| {
            st.clip_finish(seq);
            TimeoutAction::Drop
        });
    }

    fn clip_read(&mut self, seq: u64, idx: usize, file: &mut std::fs::File) -> PostAction {
        let Some(job) = self.clip.job.as_mut().filter(|j| j.seq == seq) else { return PostAction::Remove };
        let total: usize = job.items.iter().map(|i| i.buf.len()).sum();
        let it = &mut job.items[idx];
        let mut chunk = [0u8; 65536];
        let end = loop {
            match file.read(&mut chunk) {
                Ok(0) => break Some(true),
                Ok(n) => {
                    it.buf.extend_from_slice(&chunk[..n]);
                    if it.buf.len() > ITEM_MAX || total + it.buf.len() > JOB_MAX {
                        break Some(false);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break None,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break Some(false),
            }
        };
        let Some(ok) = end else { return PostAction::Continue };
        it.done = true;
        it.ok = ok;
        if !ok {
            it.buf = Vec::new();
        }
        if job.items.iter().all(|i| i.done) {
            self.clip_finish(seq);
        }
        PostAction::Remove
    }

    /// Every format arrived (or the wait ended): remember the text, and take the clipboard over if nothing is missing.
    fn clip_finish(&mut self, seq: u64) {
        let Some(job) = self.clip.job.take_if(|j| j.seq == seq) else { return };
        let all = job.items.iter().all(|i| i.done && i.ok);
        let held: Vec<(String, Vec<u8>)> = job.items.into_iter().filter(|i| i.done && i.ok && !i.buf.is_empty()).map(|i| (i.mime, i.buf)).collect();
        if let Some(t) = text_of(&held) {
            push_hist(&mut self.clip.hist, &t, self.config.clip_history);
        }
        if all && !held.is_empty() && self.config.clip_persist && seq == self.clip.seq {
            self.clip_serve(held);
        }
    }

    /// Become the owner of the clipboard, serving `held`.
    fn clip_serve(&mut self, held: Vec<(String, Vec<u8>)>) {
        let mimes: Vec<String> = held.iter().map(|(m, _)| m.clone()).collect();
        let dh = self.display_handle.clone();
        set_data_device_selection(&dh, &self.seat.clone(), mimes.clone(), Arc::new(held));
        self.x11_selection(SelectionTarget::Clipboard, Some(mimes));
    }

    /// A client reads the clipboard we own: write the bytes without ever blocking the desktop.
    pub fn clip_send(&mut self, mime: &str, fd: OwnedFd, held: &Held) {
        let Some((_, bytes)) = held.iter().find(|(m, _)| m == mime) else { return };
        let bytes = bytes.clone();
        // Safety: fcntl on a descriptor we own.
        unsafe {
            let fl = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
            libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, fl | libc::O_NONBLOCK);
        }
        let mut done = 0usize;
        let file = std::fs::File::from(fd);
        let _ = self.loop_handle.insert_source(Generic::new(file, Interest::WRITE, Mode::Level), move |_, file, _| {
            // Safety: the file is not dropped while the source is alive.
            let file = unsafe { file.get_mut() };
            while done < bytes.len() {
                match file.write(&bytes[done..]) {
                    Ok(0) => return Ok(PostAction::Remove),
                    Ok(n) => done += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return Ok(PostAction::Continue),
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => return Ok(PostAction::Remove),
                }
            }
            Ok(PostAction::Remove)
        });
    }

    /// `ctl clip [list|N|clear]`
    pub fn clip_cmd(&mut self, arg: &str) -> String {
        let arg = arg.trim();
        match arg {
            "" | "list" => {
                if self.clip.hist.is_empty() {
                    return "(empty)".into();
                }
                self.clip.hist.iter().enumerate().map(|(i, t)| format!("{}: {}", i + 1, preview(t))).collect::<Vec<_>>().join("\n")
            }
            "clear" => {
                self.clip.hist.clear();
                self.clip.seq += 1;
                self.clip.job = None;
                let dh = self.display_handle.clone();
                clear_data_device_selection(&dh, &self.seat.clone());
                self.x11_selection(SelectionTarget::Clipboard, None);
                "ok".into()
            }
            n => match n.parse::<usize>().ok().filter(|i| *i >= 1).and_then(|i| self.clip.hist.get(i - 1).cloned()) {
                Some(t) => {
                    self.clip.seq += 1;
                    let held = TEXT.iter().filter(|m| **m != "TEXT").map(|m| (m.to_string(), t.clone().into_bytes())).collect();
                    self.clip_serve(held);
                    "ok".into()
                }
                None => format!("error: clip: no entry {n:?} (clip list | N | clear)"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `FD_ORACLE_HIST=file` (lean4/run): the lines `oracle hist` of the Lean model prints.
    #[test]
    fn oracle_hist() {
        let Some(path) = std::env::var_os("FD_ORACLE_HIST") else { return };
        let mut out = String::new();
        for max in 0..=4usize {
            let mut h = VecDeque::new();
            for t in ["a", "b", "a", "c", "", "b", "d", "a", "e", "e", "b"] {
                push_hist(&mut h, t, max);
                out += &format!("hist {max} [{t}] -> {}\n", h.iter().cloned().collect::<Vec<_>>().join(","));
            }
        }
        std::fs::write(path, out).unwrap();
    }


    #[test]
    fn history_is_newest_first_without_repeats_and_capped() {
        let mut h = VecDeque::new();
        for t in ["a", "b", "c", "a", "", "d"] {
            push_hist(&mut h, t, 3);
        }
        assert_eq!(h, ["d", "a", "c"]);
        push_hist(&mut h, "x", 0);
        assert_eq!(h.len(), 3, "a limit of 0 keeps nothing new");
    }

    #[test]
    fn text_prefers_utf8_and_ignores_other_formats() {
        let it = vec![("image/png".to_string(), vec![1, 2]), ("STRING".to_string(), b"old".to_vec()), ("text/plain;charset=utf-8".to_string(), "zażółć".as_bytes().to_vec())];
        assert_eq!(text_of(&it).as_deref(), Some("zażółć"));
        assert_eq!(text_of(&it[..1]), None);
    }

    #[test]
    fn bookkeeping_targets_and_password_managers_are_skipped() {
        assert!(!wanted("TARGETS") && !wanted("") && wanted("text/plain"));
        assert!(secret(&["text/plain".into(), "x-kde-passwordManagerHint".into()]) && !secret(&["text/plain".into()]));
    }

    #[test]
    fn preview_is_one_short_line() {
        assert_eq!(preview("a\nb\tc"), "a b c");
        assert!(preview(&"x".repeat(100)).ends_with("...") && preview(&"x".repeat(100)).chars().count() == 63);
    }
}
