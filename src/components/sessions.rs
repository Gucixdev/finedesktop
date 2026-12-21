//! Session actions through the same surface as everything else: `ctl session lock|logout|suspend|hibernate|reboot|poweroff`.
//! The machine-level ones go to `systemctl` under systemd and to `loginctl` otherwise (elogind): systemd's loginctl has
//! no power verbs. `lock` shows the desktop's own login panel (components/qlogin.rs), or runs the config's
//! `lock = ...` command when one is set. Each one also fires `on-user` with the name `session`.

use crate::{components::hooks::Event, config::Action, Desktop};

/// Present exactly when systemd is the running init (the check `sd_booted(3)` documents).
const SYSTEMD_RUNNING: &str = "/run/systemd/system";

/// The command behind a machine-level session action.
fn power_command(what: &str, systemd: bool) -> String {
    let tool = if systemd { "systemctl" } else { "loginctl" };
    format!("{tool} {what}")
}

#[cfg(test)]
mod tests {
    use super::{idle_due, power_command};

    #[test]
    fn idle_time_locks_then_suspends_once_each() {
        assert_eq!(idle_due(599, 10, 30, 0), None);
        assert_eq!(idle_due(600, 10, 30, 0), Some(("lock", 1)));
        assert_eq!(idle_due(601, 10, 30, 1), None, "locked once, not again every second");
        assert_eq!(idle_due(1800, 10, 30, 1), Some(("suspend", 3)));
        assert_eq!(idle_due(5000, 10, 30, 3), None);
        assert_eq!(idle_due(5000, 0, 0, 0), None, "0 is never");
        assert_eq!(idle_due(1800, 10, 30, 0), Some(("suspend", 3)), "a long idle suspends, it does not lock first");
        assert_eq!(idle_due(700, 0, 10, 0), Some(("suspend", 3)));
    }

    #[test]
    fn power_actions_use_the_tool_that_has_them() {
        for what in ["suspend", "hibernate", "reboot", "poweroff"] {
            // systemd's loginctl has none of these verbs; elogind's loginctl has them
            assert_eq!(power_command(what, true), format!("systemctl {what}"));
            assert_eq!(power_command(what, false), format!("loginctl {what}"));
        }
    }
}

/// What idle time asks for: (action, the bit that marks it done) when `idle` seconds without input pass a limit in
/// minutes (0 = off) not yet acted on. Suspend wins over lock when both are due, so a long idle does not lock first and
/// then suspend with the lock screen just drawn.
pub fn idle_due(idle: u64, lock_min: i32, suspend_min: i32, done: u8) -> Option<(&'static str, u8)> {
    let over = |m: i32| m > 0 && idle >= m as u64 * 60;
    if over(suspend_min) && done & 2 == 0 {
        Some(("suspend", 3)) // a suspended machine is locked too: both are done
    } else if over(lock_min) && done & 1 == 0 {
        Some(("lock", 1))
    } else {
        None
    }
}

impl Desktop {
    /// Once a second: lock and suspend after the idle times of the config.
    pub fn idle_tick(&mut self) {
        self.idle_inhibitors.retain(|s| smithay::reexports::wayland_server::Resource::is_alive(s));
        // ext-idle-notify listeners hear nothing while a video plays
        self.idle_notifier_state.set_is_inhibited(!self.idle_inhibitors.is_empty());
        // the night light follows the clock; a changed config or a plugged screen is picked up here too
        crate::components::compositor_drm::gamma_sync(self);
        // layout files: a new or edited one is used within a second
        self.layouts_tick();
        if self.login.is_some() {
            return; // already locked
        }
        if !self.idle_inhibitors.is_empty() {
            self.last_input = std::time::Instant::now(); // a video is playing: the clock starts again
            self.idle_done = 0;
            return;
        }
        let idle = self.last_input.elapsed().as_secs();
        if let Some((what, bit)) = idle_due(idle, self.config.idle_lock, self.config.idle_suspend, self.idle_done) {
            let locked = self.idle_done & 1 != 0;
            self.idle_done |= bit;
            if what == "suspend" && self.config.idle_lock > 0 && !locked {
                self.session_cmd("lock"); // wake up to the lock screen
            }
            self.session_cmd(what);
        }
    }

    pub fn session_cmd(&mut self, what: &str) -> String {
        let what = what.trim();
        let reply = match what {
            "lock" if self.config.lock.is_empty() => {
                let reply = self.lock_screen();
                if reply != "ok" {
                    return reply;
                }
                reply
            }
            "lock" => {
                crate::keys::spawn(&self.config.lock.clone());
                "ok".to_string()
            }
            "logout" => return self.run_action(Action::Quit),
            "suspend" | "hibernate" | "reboot" | "poweroff" => {
                crate::keys::spawn(&power_command(what, std::path::Path::new(SYSTEMD_RUNNING).is_dir()));
                "ok".to_string()
            }
            "" | "list" => return "lock logout suspend hibernate reboot poweroff save restore saved restart".into(),
            w if w.split_whitespace().next().is_some_and(|v| matches!(v, "save" | "restore" | "saved" | "restart")) => {
                return self.restore_cmd(w).unwrap_or_default();
            }
            _ => return format!("error: unknown session action {what:?} (ctl session list)"),
        };
        self.emit(Event::user("session", what));
        reply
    }
}
