//! Keyboard layouts at run time: `ctl kbd [next|prev|N|NAME]` and, with `kb_per_window = on`, a layout that follows the window
//! (type Polish in one window, English in the next, and each keeps its own while you move between them).

use crate::state::Desktop;
use smithay::input::keyboard::Layout;

/// The layout a `kbd` argument asks for, given the current one, how many there are and their names.
/// `next`/`prev` wrap; a number is 1-based; a name matches the start of a layout name or any word of it, ignoring case.
pub fn pick(arg: &str, cur: usize, names: &[String]) -> Result<usize, String> {
    let n = names.len();
    if n == 0 {
        return Err("no keyboard layouts".into());
    }
    match arg {
        "next" => Ok((cur + 1) % n),
        "prev" => Ok((cur + n - 1) % n),
        _ => {
            if let Ok(i) = arg.parse::<usize>() {
                return if (1..=n).contains(&i) { Ok(i - 1) } else { Err(format!("kbd: layout {i} of {n}")) };
            }
            let a = arg.to_lowercase();
            names
                .iter()
                .position(|l| l.to_lowercase().split(|c: char| !c.is_alphanumeric()).any(|w| !a.is_empty() && w.starts_with(&a)))
                .ok_or_else(|| format!("kbd: no layout named {arg:?} (have: {})", names.join(", ")))
        }
    }
}

impl Desktop {
    /// (index, names) of the layouts of the keyboard
    fn kbd_layouts(&mut self) -> Option<(usize, Vec<String>)> {
        let kb = self.seat.get_keyboard()?;
        Some(kb.with_xkb_state(self, |c| {
            let x = c.xkb().lock().unwrap();
            (x.active_layout().0 as usize, x.layouts().map(|l| x.layout_name(l).to_string()).collect())
        }))
    }

    fn kbd_set(&mut self, i: usize) {
        if let Some(kb) = self.seat.get_keyboard() {
            kb.with_xkb_state(self, |mut c| c.set_layout(Layout(i as u32)));
        }
    }

    /// `ctl kbd`: the layout in use, or switch it.
    pub fn kbd_cmd(&mut self, arg: &str) -> String {
        let Some((cur, names)) = self.kbd_layouts() else { return "error: no keyboard".into() };
        let arg = arg.trim();
        if !arg.is_empty() {
            match pick(arg, cur, &names) {
                Ok(i) => {
                    self.kbd_set(i);
                    if let Some(id) = self.last_focus {
                        self.kb_layouts.insert(id, i);
                    }
                    return format!("{} ({}/{})", names[i], i + 1, names.len());
                }
                Err(e) => return format!("error: {e}"),
            }
        }
        format!("{} ({}/{})", names[cur], cur + 1, names.len())
    }

    /// The focus moved from window `from` to window `to`: keep the layout of the first, bring back the layout of the second.
    pub fn kbd_follow(&mut self, from: Option<u32>, to: Option<u32>) {
        if !self.config.kb_per_window {
            return;
        }
        let Some((cur, names)) = self.kbd_layouts() else { return };
        if let Some(f) = from {
            self.kb_layouts.insert(f, cur);
        }
        // a window never seen starts on the first layout, so a new window is never typed in the last one's
        let want = to.and_then(|t| self.kb_layouts.get(&t).copied()).unwrap_or(0).min(names.len() - 1);
        if want != cur {
            self.kbd_set(want);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `FD_ORACLE_KBD=file` (lean4/run): the lines `oracle kbd` of the Lean model prints.
    #[test]
    fn oracle_kbd() {
        let Some(path) = std::env::var_os("FD_ORACLE_KBD") else { return };
        let mut out = String::new();
        for n in 1..=6usize {
            let names: Vec<String> = (0..n).map(|i| format!("l{i}")).collect();
            for cur in 0..n {
                out += &format!("kbd {n} {cur} {} {}\n", pick("next", cur, &names).unwrap(), pick("prev", cur, &names).unwrap());
            }
            for i in 0..n + 3 {
                let r = pick(&i.to_string(), 0, &names).map_or("-".to_string(), |v| v.to_string());
                out += &format!("num {n} {i} {r}\n");
            }
        }
        std::fs::write(path, out).unwrap();
    }


    fn names() -> Vec<String> {
        vec!["Polish".into(), "English (US)".into(), "German".into()]
    }

    #[test]
    fn next_and_prev_wrap() {
        assert_eq!(pick("next", 2, &names()), Ok(0));
        assert_eq!(pick("prev", 0, &names()), Ok(2));
        assert_eq!(pick("next", 0, &names()), Ok(1));
    }

    #[test]
    fn numbers_are_one_based_and_checked() {
        assert_eq!(pick("1", 2, &names()), Ok(0));
        assert_eq!(pick("3", 0, &names()), Ok(2));
        assert!(pick("0", 0, &names()).is_err() && pick("4", 0, &names()).is_err());
    }

    #[test]
    fn names_match_by_word_prefix() {
        assert_eq!(pick("pol", 1, &names()), Ok(0));
        assert_eq!(pick("US", 0, &names()), Ok(1));
        assert_eq!(pick("english", 0, &names()), Ok(1));
        assert!(pick("fr", 0, &names()).is_err() && pick("", 0, &names()).is_err());
        assert!(pick("next", 0, &[]).is_err());
    }
}
