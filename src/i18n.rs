//! Interface language of the launcher, the settings and the other menus, the classic gettext way: the text in the code is
//! English (the msgid) and `po/LANG.po` holds the translation of each one, edited with Poedit, Lokalize or a text editor
//! and checked with `msgfmt --check`. `po/finedesktop.pot` is the template for a new language. The language is
//! `language = auto|pl|en|es|ja`; `auto` follows LC_ALL, LC_MESSAGES, LANG. English needs no catalog; a text a catalog
//! does not know is shown as it is.
//! A `{}` in a msgid stands for a part that changes (a screen name, a number): `Turn off {}` matches `Turn off DP-2`
//! and the same `{}`s of the msgstr, in order, are filled in. The text is translated where it is drawn, so a menu
//! can build its labels with format!() and still be translated.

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

static CUR: AtomicU8 = AtomicU8::new(0);

fn code_of(l: Lang) -> u8 {
    match l {
        Lang::En => 0,
        Lang::Pl => 1,
        Lang::Es => 2,
        Lang::Ja => 3,
    }
}

pub fn lang() -> Lang {
    match CUR.load(Ordering::Relaxed) {
        1 => Lang::Pl,
        2 => Lang::Es,
        3 => Lang::Ja,
        _ => Lang::En,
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
    let l = if code.trim() == "auto" { from_env() } else { parse(code).unwrap_or(Lang::En) };
    CUR.store(code_of(l), Ordering::Relaxed);
}

struct Catalog {
    exact: HashMap<&'static str, &'static str>,
    /// keys with `{}`: the pieces between the placeholders and the text; the most specific (longest) first
    pats: Vec<(Vec<&'static str>, &'static str)>,
}

/// The entries of a .po file as (msgid, msgstr): the header (empty msgid), untranslated (empty msgstr) and `#, fuzzy` ones are left out.
pub fn parse_po(text: &str) -> Vec<(String, String)> {
    #[derive(PartialEq)]
    enum In {
        None,
        Id,
        Str,
    }
    fn unquote(s: &str) -> String {
        let s = s.trim();
        let s = s.strip_prefix('"').unwrap_or(s);
        let s = s.strip_suffix('"').unwrap_or(s);
        let mut out = String::new();
        let mut it = s.chars();
        while let Some(c) = it.next() {
            if c != '\\' {
                out.push(c);
                continue;
            }
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some(o) => out.push(o),
                None => {}
            }
        }
        out
    }
    let (mut v, mut id, mut st, mut fuzzy, mut at) = (Vec::new(), String::new(), String::new(), false, In::None);
    let mut done = |id: &mut String, st: &mut String, fuzzy: &mut bool| {
        if !id.is_empty() && !st.is_empty() && !*fuzzy {
            v.push((std::mem::take(id), std::mem::take(st)));
        }
        id.clear();
        st.clear();
        *fuzzy = false;
    };
    for l in text.lines() {
        let l = l.trim();
        if let Some(r) = l.strip_prefix("msgid ") {
            if at == In::Str {
                done(&mut id, &mut st, &mut fuzzy);
            }
            id = unquote(r);
            at = In::Id;
        } else if let Some(r) = l.strip_prefix("msgstr ") {
            st = unquote(r);
            at = In::Str;
        } else if l.starts_with('"') {
            match at {
                In::Id => id += &unquote(l),
                In::Str => st += &unquote(l),
                In::None => {}
            }
        } else if l.starts_with("#,") && l.contains("fuzzy") {
            if at == In::Str {
                done(&mut id, &mut st, &mut fuzzy);
                at = In::None;
            }
            fuzzy = true;
        } else if l.is_empty() && at == In::Str {
            done(&mut id, &mut st, &mut fuzzy);
            at = In::None;
        }
    }
    done(&mut id, &mut st, &mut fuzzy);
    v
}

fn load(text: &'static str) -> Catalog {
    let mut exact = HashMap::new();
    let mut pats = Vec::new();
    // the strings live as long as the process: a catalog is loaded once
    for (k, v) in parse_po(text) {
        let (k, v): (&'static str, &'static str) = (Box::leak(k.into_boxed_str()), Box::leak(v.into_boxed_str()));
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
    static PL: OnceLock<Catalog> = OnceLock::new();
    static ES: OnceLock<Catalog> = OnceLock::new();
    static JA: OnceLock<Catalog> = OnceLock::new();
    match l {
        Lang::En => None,
        Lang::Pl => Some(PL.get_or_init(|| load(include_str!("../po/pl.po")))),
        Lang::Es => Some(ES.get_or_init(|| load(include_str!("../po/es.po")))),
        Lang::Ja => Some(JA.get_or_init(|| load(include_str!("../po/ja.po")))),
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

    const POS: [(&str, &str); 3] = [("pl", include_str!("../po/pl.po")), ("es", include_str!("../po/es.po")), ("ja", include_str!("../po/ja.po"))];
    const POT: &str = include_str!("../po/finedesktop.pot");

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
        assert_eq!(tr_in(Lang::Pl, "Screens"), "Ekrany");
        assert_eq!(tr_in(Lang::Es, "Screens"), "Pantallas");
        assert_eq!(tr_in(Lang::Pl, "HDMI-A-1: position"), "HDMI-A-1: położenie");
        assert_eq!(tr_in(Lang::Es, "Turn off DP-2"), "Apagar DP-2");
        assert_eq!(tr_in(Lang::Ja, "Turn off DP-2"), "DP-2をオフにする");
        assert_eq!(tr_in(Lang::Pl, "Firefox"), "Firefox");
        assert_eq!(tr_in(Lang::En, "Screens"), "Screens");
    }

    #[test]
    fn marks_stay_and_captures_are_translated() {
        assert_eq!(tr_in(Lang::Pl, "* on"), "* włączone");
        assert_eq!(tr_in(Lang::Pl, "  off"), "  wyłączone");
        assert_eq!(tr_in(Lang::Pl, "open: Screens"), "otwórz: Ekrany");
        assert_eq!(tr_in(Lang::Es, "right of DP-1"), "a la derecha de DP-1");
    }

    #[test]
    fn a_pattern_with_several_parts_fills_them_in_order() {
        assert_eq!(tr_in(Lang::Pl, "{}: 1920x1080@60  position 0,0".replace("{}", "DP-1").as_str()), "DP-1: 1920x1080@60  pozycja 0,0");
    }

    #[test]
    fn po_syntax_comments_continuations_escapes_and_fuzzy() {
        let t = "# c\nmsgid \"\"\nmsgstr \"Language: x\\n\"\n\n#, fuzzy\nmsgid \"old\"\nmsgstr \"nope\"\n\nmsgid \"a\"\n\"b\"\nmsgstr \"x\\\"\"\n\"y\\n\"\n\nmsgid \"empty\"\nmsgstr \"\"\n";
        assert_eq!(parse_po(t), vec![("ab".to_string(), "x\"y\n".to_string())]);
    }

    #[test]
    fn every_catalog_has_the_msgids_of_the_template_with_the_same_placeholders() {
        let pot: Vec<String> = POT.lines().filter_map(|l| l.strip_prefix("msgid \"")).map(|s| s.trim_end_matches('"').replace("\\\"", "\"")).filter(|s| !s.is_empty()).collect();
        assert!(pot.len() > 150, "the template lists the msgids");
        for (name, text) in POS {
            let got = parse_po(text);
            for id in &pot {
                let Some((_, st)) = got.iter().find(|(k, _)| k == id) else { panic!("{name}.po lacks {id:?}") };
                assert_eq!(id.matches("{}").count(), st.matches("{}").count(), "{name}.po: placeholders of {id:?}");
            }
            assert_eq!(got.len(), pot.len(), "{name}.po has msgids the template has not");
        }
    }

    /// The text in the code is the msgid: one that no source file has any more is a translation of nothing.
    #[test]
    fn every_msgid_is_in_the_source() {
        fn walk(dir: &std::path::Path, out: &mut String) {
            for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if p.extension().is_some_and(|x| x == "rs") && !p.ends_with("i18n.rs") {
                    out.push_str(&std::fs::read_to_string(&p).unwrap_or_default());
                }
            }
        }
        let mut src = String::new();
        walk(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &mut src);
        for (id, _) in parse_po(include_str!("../po/es.po")) {
            for part in id.split("{}").map(str::trim).filter(|p| !p.is_empty()) {
                assert!(src.contains(part), "msgid {id:?}: {part:?} is in no source file");
            }
        }
    }
}
