//! Vector fonts for what the bitmap font has no glyph for: Japanese, Chinese, Korean, Thai and the rest of the scripts a
//! pixel font cannot cover. The font is found the way any Linux program finds one, through fontconfig (`fc-match`, so
//! `noto-fonts-cjk`, `noto-fonts` ... are what to install), shaped with rustybuzz (marks, ligatures) and drawn from
//! fontdue's coverage bitmaps. Latin and everything the bitmap font has stays bitmap. Right-to-left and bidirectional
//! text (Arabic, Hebrew) is not laid out: it would be drawn left to right.

use std::{
    collections::{HashMap, HashSet},
    process::Command,
    sync::{Arc, Mutex},
};

pub struct Vf {
    fd: fontdue::Font,
    face: rustybuzz::Face<'static>,
    /// chosen for Japanese: the same Han characters look different in a Chinese or a Korean font
    ja: bool,
}

/// One glyph placed in a run: `x` is its pen position from the start of the run, `base` the baseline below the top of the cell.
pub struct Placed {
    pub font: &'static Vf,
    pub gid: u16,
    pub x: f32,
    pub y: f32,
    pub base: f32,
}

pub struct Run {
    pub items: Vec<Placed>,
    pub width: f32,
}

static LOADED: Mutex<Vec<&'static Vf>> = Mutex::new(Vec::new());
static MISSING: Mutex<Option<HashSet<(char, bool)>>> = Mutex::new(None);
type Raster = Arc<(fontdue::Metrics, Vec<u8>)>;
static RASTER: Mutex<Option<HashMap<(usize, u16, u32), Raster>>> = Mutex::new(None);

fn load(path: &str, index: u32, ja: bool) -> Option<&'static Vf> {
    let data: &'static [u8] = Box::leak(std::fs::read(path).ok()?.into_boxed_slice());
    let fd = fontdue::Font::from_bytes(data, fontdue::FontSettings { collection_index: index, ..Default::default() }).ok()?;
    let face = rustybuzz::Face::from_slice(data, index)?;
    Some(Box::leak(Box::new(Vf { fd, face, ja })))
}

/// The scalable fonts fontconfig lists for `c`, best first, as (file, face).
fn fc_match(c: char, ja: bool) -> Vec<(String, u32)> {
    let pattern = format!("{}:outline=true:charset={:x}", if ja { ":lang=ja" } else { "" }, c as u32);
    let Ok(out) = Command::new("fc-match").args(["-s", "-f", "%{file}\n%{index}\n", &pattern]).output() else { return Vec::new() };
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let lines: Vec<&str> = text.lines().collect();
    lines.chunks_exact(2).take(16).filter(|p| [".ttf", ".otf", ".ttc", ".otc"].iter().any(|e| p[0].to_lowercase().ends_with(e))).map(|p| (p[0].to_string(), p[1].trim().parse().unwrap_or(0))).collect()
}

/// A vector font with a glyph for `c`: one loaded before if it has it, else the first fontconfig lists that has it (asked once per character).
pub fn font_for(c: char) -> Option<&'static Vf> {
    let ja = crate::i18n::lang() == crate::i18n::Lang::Ja;
    if let Some(f) = LOADED.lock().ok()?.iter().copied().find(|f| f.ja == ja && f.fd.lookup_glyph_index(c) != 0) {
        return Some(f);
    }
    if MISSING.lock().ok()?.get_or_insert_with(HashSet::new).contains(&(c, ja)) {
        return None;
    }
    let found = fc_match(c, ja).into_iter().find_map(|(file, index)| load(&file, index, ja).filter(|f| f.fd.lookup_glyph_index(c) != 0));
    match found {
        Some(f) => {
            LOADED.lock().ok()?.push(f);
            Some(f)
        }
        None => {
            tracing::warn!("no vector font has U+{:04X}; install one (noto-fonts-cjk for Japanese, noto-fonts for Thai)", c as u32);
            MISSING.lock().ok()?.get_or_insert_with(HashSet::new).insert((c, ja));
            None
        }
    }
}

/// Shape `s` (characters `font_for` gives a font) at `px` pixels, for a cell `cell_h` pixels tall.
pub fn shape(s: &str, cell_h: f32, px: f32) -> Run {
    let (mut items, mut pen) = (Vec::new(), 0.0f32);
    let mut chars = s.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        let Some(font) = font_for(c) else { continue };
        let mut end = start + c.len_utf8();
        while let Some(&(i, n)) = chars.peek() {
            if font_for(n).is_some_and(|f| std::ptr::eq(f, font)) {
                end = i + n.len_utf8();
                chars.next();
            } else {
                break;
            }
        }
        let mut buf = rustybuzz::UnicodeBuffer::new();
        buf.push_str(&s[start..end]);
        buf.guess_segment_properties();
        let out = rustybuzz::shape(&font.face, &[], buf);
        let k = px / font.face.units_per_em() as f32;
        let lm = font.fd.horizontal_line_metrics(px);
        let (asc, desc) = lm.map_or((px * 0.8, -px * 0.2), |m| (m.ascent, m.descent));
        let base = (cell_h - (asc - desc)) / 2.0 + asc;
        for (info, pos) in out.glyph_infos().iter().zip(out.glyph_positions()) {
            items.push(Placed { font, gid: info.glyph_id as u16, x: pen + pos.x_offset as f32 * k, y: -(pos.y_offset as f32) * k, base });
            pen += pos.x_advance as f32 * k;
        }
    }
    Run { items, width: pen }
}

/// The coverage bitmap of a glyph (cached): metrics place it, one byte per pixel is how much of it is ink.
pub fn raster(font: &'static Vf, gid: u16, px: f32) -> Raster {
    let key = (font as *const Vf as usize, gid, px.to_bits());
    let mut guard = RASTER.lock().unwrap_or_else(|e| e.into_inner());
    guard.get_or_insert_with(HashMap::new).entry(key).or_insert_with(|| Arc::new(font.fd.rasterize_indexed(gid, px))).clone()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// These need a CJK and a Thai font on the machine; a machine without them has nothing to check.
    #[test]
    fn japanese_and_thai_are_shaped_and_drawn_when_a_font_is_installed() {
        let Some(f) = font_for('日') else { return };
        assert!(f.fd.lookup_glyph_index('日') != 0);
        let run = shape("日本語", 16.0, 14.0);
        assert_eq!(run.items.len(), 3);
        assert!(run.width > 30.0 && run.width < 60.0, "three wide glyphs, got {}", run.width);
        let r = raster(run.items[0].font, run.items[0].gid, 14.0);
        assert!(r.1.iter().any(|&a| a > 128), "the glyph has ink");
        if font_for('ก').is_some() {
            // a consonant with a vowel mark above: the mark is a glyph of its own that does not advance the pen
            let t = shape("กิ", 16.0, 14.0);
            assert_eq!(t.items.len(), 2);
            assert!(t.items[1].x < t.items[0].x + 14.0, "the mark sits on the consonant");
        }
    }
}
