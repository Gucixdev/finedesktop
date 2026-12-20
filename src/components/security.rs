//! What `ctl` may do. The socket is private to the user (0600), and `ctl_deny = spawn quit session ...` in the config
//! refuses those actions when they arrive over `ctl` (agents, scripts, hooks); keys and the menu are not affected.
//! It is a guard rail against a script going too far, not a sandbox: whoever can edit the config can edit the list.

use std::{os::unix::fs::PermissionsExt, path::Path};

pub fn lock_socket(path: &Path) {
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

/// Config keys that start a program or load code: with `spawn` denied, `set` and `prefer` must not write them either.
const COMMAND_KEYS: [&str; 8] = ["bind", "exec", "segment", "terminal", "lock", "enter", "leave", "engine"];

/// Is a ctl line refused by the deny list? The first word is matched, and so are the ways round it: `open` and
/// `prefer ROLE COMMAND` start programs like `spawn`, `win ID close` closes like `close`, `set` rewrites the config
/// (so `ctl_deny` itself, and with `spawn` denied the keys that hold commands, are off limits).
/// `reload` and `subscribe` can never be denied (a bad list must stay fixable).
pub fn denied(deny: &[String], line: &str) -> bool {
    let mut w = line.split_whitespace();
    let word = w.next().unwrap_or("");
    if deny.is_empty() || matches!(word, "reload" | "subscribe") {
        return false;
    }
    let has = |n: &str| deny.iter().any(|d| d == n);
    if has(word) {
        return true;
    }
    match word {
        "open" => has("spawn"),
        "prefer" => has("spawn") && w.nth(1).is_some(),
        // the menu runs what is selected: with `spawn` denied only the verbs that look or open and close are left
        "menu" => has("spawn") && !matches!(w.next().unwrap_or(""), "" | "noop" | "toggle" | "open" | "close" | "view" | "list" | "launch" | "run"),
        "win" => has("close") && w.any(|a| a == "close"),
        "set" => w.find(|a| *a != "-s").is_some_and(|k| k == "ctl_deny" || (has("spawn") && COMMAND_KEYS.contains(&k))),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_by_first_word_but_never_reload() {
        let deny = vec!["spawn".to_string(), "reload".to_string()];
        assert!(denied(&deny, "spawn foot"));
        assert!(!denied(&deny, "layout tile"));
        assert!(denied(&deny, "open mon=2 foot") && !denied(&["quit".to_string()], "open foot"));
        assert!(!denied(&deny, "reload"));
        assert!(!denied(&deny, ""));
    }

    #[test]
    fn config_writes_cannot_undo_the_list() {
        let spawn = vec!["spawn".to_string()];
        for line in ["set ctl_deny", "set -s ctl_deny ", "set bind Mod+x spawn foot", "set -s exec foot", "set engine /tmp/x.so", "prefer terminal foot"] {
            assert!(denied(&spawn, line), "{line}");
        }
        // harmless keys, a read and a bare `prefer ROLE` still pass; so does everything when nothing is denied
        for line in ["set gap 4", "set -s theme dracula", "get ctl_deny", "prefer terminal", "set ctl_deny"] {
            assert_eq!(denied(&spawn, line), line == "set ctl_deny", "{line}");
        }
        assert!(!denied(&[], "set ctl_deny spawn"));
        // a list without spawn does not block the command keys, only its own
        let quit = vec!["quit".to_string()];
        assert!(!denied(&quit, "set bind Mod+x spawn foot") && denied(&quit, "set ctl_deny"));
        // the menu starts programs too: with spawn denied it can be looked at, opened and closed, not driven
        for line in ["menu pick 2", "menu key enter", "menu type foot", "menu tab 1"] {
            assert!(denied(&spawn, line), "{line}");
            assert!(!denied(&["quit".to_string()], line), "{line}");
        }
        for line in ["menu", "menu toggle", "menu open apps", "menu close", "menu view", "menu list", "menu launch"] {
            assert!(!denied(&spawn, line), "{line}");
        }
        assert!(denied(&["close".to_string()], "win 12 close") && !denied(&["close".to_string()], "win 12 focus"));
    }
}
