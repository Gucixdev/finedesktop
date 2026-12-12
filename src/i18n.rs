//! Interface language of the launcher, the settings and the other menus. The menus are written in Polish (and some
//! English): that text is the key. A catalog per language (`i18n/en.tsv`, `es.tsv`, `ja.tsv`: `KEY<TAB>TEXT`, one line each)
//! maps it to the language chosen by `language = auto|pl|en|es|ja`; a text the catalog does not know is shown as it is.
//! A `{}` in a key stands for a part that changes (a screen name, a number): `{}: polozenie` matches `HDMI-A-1: polozenie`
//! and the same `{}`s of the text, in order, are filled in. Polish is the source, so it needs no catalog.

use std::{
    collections::HashMap,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering},
    },
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Lang {
    Pl,
    En,
    Es,
    Ja,
}

/// The values of `language =` and what the menu shows for each (the name in its own language).
pub const LANGS: [(&str, &str); 4] = [("pl", "Polski"), ("en", "English"), ("es", "Español"), ("ja", "日本語")];

static CUR: AtomicU8 = AtomicU8::new(0);

fn code_of(l: Lang) -> u8 {
    match l {
        Lang::Pl => 0,
        Lang::En => 1,
        Lang::Es => 2,
        Lang::Ja => 3,
    }
}

pub fn lang() -> Lang {
    match CUR.load(Ordering::Relaxed) {
        1 => Lang::En,
        2 => Lang::Es,
        3 => Lang::Ja,
        _ => Lang::Pl,
    }
}

/// `pl`, `en`, `es` or `ja` (the first two letters of a locale such as `es_ES.UTF-8` count); None for anything else.
pub fn parse(code: &str) -> Option<Lang> {
    match code.trim().get(..2)?.to_ascii_lowercase().as_str() {
        "pl" => Some(Lang::Pl),
        "en" => Some(Lang::En),
        "es" => Some(Lang::Es),
        "ja" => Some(Lang::Ja),
        _ => None,
    }
}

/// The language the locale asks for (`LC_ALL`, `LC_MESSAGES`, `LANG`); English when it is none of ours.
pub fn from_env() -> Lang {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.is_empty() && v != "C" && v != "POSIX")
        .and_then(|v| parse(&v))
        .unwrap_or(Lang::En)
}

/// Apply `language =`: `auto` follows the locale.
pub fn set(code: &str) {
    if cfg!(test) {
        return; // the tests of the menus read Polish text and load configs in parallel; they must not flip the language
    }
    let l = if code.trim() == "auto" { from_env() } else { parse(code).unwrap_or(Lang::Pl) };
    CUR.store(code_of(l), Ordering::Relaxed);
}

struct Catalog {
    exact: HashMap<&'static str, &'static str>,
    /// keys with `{}`: the pieces between the placeholders and the text; the most specific (longest) first
    pats: Vec<(Vec<&'static str>, &'static str)>,
}

fn load(text: &'static str) -> Catalog {
    let mut exact = HashMap::new();
    let mut pats = Vec::new();
    for l in text.lines() {
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some((k, v)) = l.split_once('\t') else { continue };
        if k.contains("{}") {
            pats.push((k.split("{}").collect::<Vec<_>>(), v));
        } else {
            exact.insert(k, v);
        }
    }
    pats.sort_by_key(|(p, _)| std::cmp::Reverse(p.iter().map(|s| s.len()).sum::<usize>()));
    Catalog { exact, pats }
}

fn catalog(l: Lang) -> Option<&'static Catalog> {
    static EN: OnceLock<Catalog> = OnceLock::new();
    static ES: OnceLock<Catalog> = OnceLock::new();
    static JA: OnceLock<Catalog> = OnceLock::new();
    match l {
        Lang::Pl => None,
        Lang::En => Some(EN.get_or_init(|| load(include_str!("i18n/en.tsv")))),
        Lang::Es => Some(ES.get_or_init(|| load(include_str!("i18n/es.tsv")))),
        Lang::Ja => Some(JA.get_or_init(|| load(include_str!("i18n/ja.tsv")))),
    }
}

/// What the `{}`s of a key matched in `s`, or None when it does not match.
fn captures<'a>(segs: &[&str], s: &'a str) -> Option<Vec<&'a str>> {
    let (first, rest_segs) = segs.split_first()?;
    let mut rest = s.strip_prefix(first)?;
    let mut caps = Vec::new();
    for (i, seg) in rest_segs.iter().enumerate() {
        if i + 1 == rest_segs.len() {
            let cut = rest.len().checked_sub(seg.len()).filter(|c| rest.is_char_boundary(*c) && rest.ends_with(seg))?;
            caps.push(&rest[..cut]);
            rest = "";
        } else {
            let at = rest.find(seg)?;
            caps.push(&rest[..at]);
            rest = &rest[at + seg.len()..];
        }
    }
    rest.is_empty().then_some(caps)
}

/// `s` in the current language.
pub fn tr(s: &str) -> String {
    tr_in(lang(), s)
}

pub fn tr_in(l: Lang, s: &str) -> String {
    let Some(c) = catalog(l) else { return s.to_string() };
    if let Some(t) = c.exact.get(s) {
        return (*t).to_string();
    }
    for (segs, text) in &c.pats {
        if let Some(caps) = captures(segs, s) {
            let mut parts = text.split("{}");
            let mut out = parts.next().unwrap_or("").to_string();
            for (cap, part) in caps.iter().zip(parts) {
                out += &tr_in(l, cap);
                out += part;
            }
            return out;
        }
    }
    // a choice is drawn as "* text" (current) or "  text": the mark stays, the text is translated
    for mark in ["* ", "  "] {
        if let Some(rest) = s.strip_prefix(mark) {
            let t = tr_in(l, rest);
            if t != rest {
                return format!("{mark}{t}");
            }
        }
    }
    s.to_string()
}

/// What a search should match: the text as written and, in another language, its translation too.
pub fn searchable(s: &str) -> String {
    let t = tr(s);
    if t == s { s.to_lowercase() } else { format!("{} {}", s.to_lowercase(), t.to_lowercase()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_language_is_found_by_its_first_two_letters() {
        assert_eq!(parse("es_ES.UTF-8"), Some(Lang::Es));
        assert_eq!(parse("ja"), Some(Lang::Ja));
        assert_eq!(parse("EN"), Some(Lang::En));
        assert_eq!(parse("de_DE"), None);
        assert_eq!(parse(""), None);
    }

    #[test]
    fn exact_texts_and_patterns_translate_and_unknown_ones_stay() {
        assert_eq!(tr_in(Lang::En, "Ekrany"), "Screens");
        assert_eq!(tr_in(Lang::Es, "Ekrany"), "Pantallas");
        assert_eq!(tr_in(Lang::En, "HDMI-A-1: polozenie"), "HDMI-A-1: position");
        assert_eq!(tr_in(Lang::En, "Wylacz DP-2"), "Turn off DP-2");
        assert_eq!(tr_in(Lang::En, "Firefox"), "Firefox");
        assert_eq!(tr_in(Lang::Pl, "Ekrany"), "Ekrany");
    }

    #[test]
    fn marks_stay_and_captures_are_translated() {
        assert_eq!(tr_in(Lang::En, "* wlaczone"), "* on");
        assert_eq!(tr_in(Lang::En, "  wylaczone"), "  off");
        assert_eq!(tr_in(Lang::En, "otworz: Ekrany"), "open: Screens");
        assert_eq!(tr_in(Lang::Es, "na prawo od DP-1"), "a la derecha de DP-1");
    }

    #[test]
    fn a_pattern_with_several_parts_fills_them_in_order() {
        let t = tr_in(Lang::En, "DP-1: 2560x1440@144  pozycja 1920,0");
        assert_eq!(t, "DP-1: 2560x1440@144  position 1920,0");
    }

    #[test]
    fn every_catalog_line_has_the_same_placeholders_as_its_key() {
        for (name, text) in [("en", include_str!("i18n/en.tsv")), ("es", include_str!("i18n/es.tsv")), ("ja", include_str!("i18n/ja.tsv"))] {
            let mut seen = std::collections::HashSet::new();
            for (n, l) in text.lines().enumerate() {
                if l.is_empty() || l.starts_with('#') {
                    continue;
                }
                let (k, v) = l.split_once('\t').unwrap_or_else(|| panic!("{name}:{}: no tab", n + 1));
                assert_eq!(k.matches("{}").count(), v.matches("{}").count(), "{name}:{}: placeholders of {k:?}", n + 1);
                assert!(!v.trim().is_empty(), "{name}:{}: empty translation", n + 1);
                assert!(seen.insert(k), "{name}:{}: {k:?} twice", n + 1);
            }
        }
    }

    #[test]
    fn the_three_catalogs_cover_the_same_keys() {
        let keys = |t: &'static str| -> std::collections::BTreeSet<&'static str> {
            t.lines().filter(|l| !l.is_empty() && !l.starts_with('#')).filter_map(|l| l.split_once('\t').map(|x| x.0)).collect()
        };
        let (en, es, ja) = (keys(include_str!("i18n/en.tsv")), keys(include_str!("i18n/es.tsv")), keys(include_str!("i18n/ja.tsv")));
        // English-source texts need no English line; everything else must be in all three
        let miss: Vec<_> = es.symmetric_difference(&ja).collect();
        assert!(miss.is_empty(), "es and ja differ: {miss:?}");
        let extra: Vec<_> = en.difference(&es).collect();
        assert!(extra.is_empty(), "in en but not in es: {extra:?}");
    }
}
