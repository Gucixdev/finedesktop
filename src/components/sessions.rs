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
    use super::power_command;

    #[test]
    fn power_actions_use_the_tool_that_has_them() {
        for what in ["suspend", "hibernate", "reboot", "poweroff"] {
            // systemd's loginctl has none of these verbs; elogind's loginctl has them
            assert_eq!(power_command(what, true), format!("systemctl {what}"));
            assert_eq!(power_command(what, false), format!("loginctl {what}"));
        }
    }
}

impl Desktop {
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
