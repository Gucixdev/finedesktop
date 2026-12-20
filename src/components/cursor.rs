//! The pointer image. A client asks for a shape by name (`wp_cursor_shape`: hand, text bar, resize arrows ...); the image comes
//! from the XCursor theme (`XCURSOR_THEME`, `XCURSOR_SIZE`, else the "default" theme at 24 px) and is cached per shape. When the
//! theme has no such shape the built-in arrow is drawn, so the pointer is never missing.

use std::collections::HashMap;

use smithay::{
    backend::allocator::Fourcc,
    backend::renderer::element::memory::MemoryRenderBuffer,
    input::pointer::CursorIcon,
    utils::Transform,
};

/// An image and where its tip is (the hotspot, in pixels from the top left).
pub struct Shape {
    pub buffer: MemoryRenderBuffer,
    pub hot: (i32, i32),
}

pub struct Cursors {
    theme: xcursor::CursorTheme,
    size: u32,
    cache: HashMap<&'static str, Option<Shape>>,
}

impl Cursors {
    /// `configured` is the `cursor_size` of the config (0 = ask the environment).
    pub fn new(configured: i32) -> Self {
        let name = std::env::var("XCURSOR_THEME").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "default".into());
        let size = pick_size(configured, std::env::var("XCURSOR_SIZE").ok().as_deref());
        Cursors { theme: xcursor::CursorTheme::load(&name), size, cache: HashMap::new() }
    }

    /// `ctl set cursor_size`: the next frame draws the pointer at the new size.
    pub fn resize(&mut self, configured: i32) {
        let size = pick_size(configured, std::env::var("XCURSOR_SIZE").ok().as_deref());
        if size != self.size {
            self.size = size;
            self.cache.clear();
        }
    }

    /// The image for a shape, or `None` when the theme has none (draw the built-in arrow then).
    pub fn get(&mut self, icon: CursorIcon) -> Option<&Shape> {
        let (theme, size) = (&self.theme, self.size);
        self.cache.entry(icon.name()).or_insert_with(|| load(theme, size, icon)).as_ref()
    }
}

/// The size in pixels: the config if it is set, else a valid `XCURSOR_SIZE`, else 24.
fn pick_size(configured: i32, env: Option<&str>) -> u32 {
    if configured > 0 {
        return configured.clamp(8, 256) as u32;
    }
    env.and_then(|s| s.parse().ok()).filter(|n| (8..=256).contains(n)).unwrap_or(24)
}

fn load(theme: &xcursor::CursorTheme, size: u32, icon: CursorIcon) -> Option<Shape> {
    let path = std::iter::once(icon.name()).chain(icon.alt_names().iter().copied()).find_map(|n| theme.load_icon(n))?;
    let images = xcursor::parser::parse_xcursor(&std::fs::read(path).ok()?)?;
    // the size that is nearest to the wanted one (a theme has a few); the first frame of an animated cursor
    let nearest = images.iter().min_by_key(|i| (i.size as i64 - size as i64).abs())?.size;
    let img = images.iter().find(|i| i.size == nearest)?;
    // the file holds premultiplied ARGB; the buffer wants Argb8888 as bytes B G R A
    let mut px = Vec::with_capacity(img.pixels_rgba.len());
    for p in img.pixels_rgba.chunks_exact(4) {
        px.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
    }
    let buffer = MemoryRenderBuffer::from_slice(&px, Fourcc::Argb8888, (img.width as i32, img.height as i32), 1, Transform::Normal, None);
    Some(Shape { buffer, hot: (img.xhot as i32, img.yhot as i32) })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With `FD_ORACLE_SIZE=file` (lean4/run): the lines `oracle size` of the Lean model prints.
    #[test]
    fn oracle_size() {
        let Some(path) = std::env::var_os("FD_ORACLE_SIZE") else { return };
        let mut out = String::new();
        for c in [-5, 0, 1, 7, 8, 24, 100, 256, 257, 1000] {
            for e in [None, Some("abc"), Some("7"), Some("8"), Some("24"), Some("256"), Some("257"), Some("-3")] {
                out += &format!("size {c} {} -> {}\n", e.unwrap_or("unset"), pick_size(c, e));
            }
        }
        std::fs::write(path, out).unwrap();
    }


    /// A one-image XCursor file: 2x1 pixels, hotspot (1,0), the first pixel opaque red and the second clear.
    fn xcursor_file() -> Vec<u8> {
        let mut f = Vec::new();
        let w = |f: &mut Vec<u8>, v: u32| f.extend_from_slice(&v.to_le_bytes());
        f.extend_from_slice(b"Xcur");
        for v in [16, 0x10000, 1] { w(&mut f, v) } // header size, version, one table entry
        for v in [0xfffd0002, 24, 28] { w(&mut f, v) } // image chunk, nominal size 24, at byte 28
        for v in [36, 0xfffd0002, 24, 1, 2, 1, 1, 0, 0] { w(&mut f, v) } // chunk header, width, height, xhot, yhot, delay
        for v in [0xffff0000u32, 0] { w(&mut f, v) }
        f
    }

    #[test]
    fn the_size_comes_from_the_config_then_the_environment() {
        assert_eq!(pick_size(48, Some("32")), 48);
        assert_eq!(pick_size(0, Some("32")), 32);
        assert_eq!(pick_size(0, Some("1000")), 24);
        assert_eq!(pick_size(0, Some("x")), 24);
        assert_eq!(pick_size(0, None), 24);
        assert_eq!(pick_size(5000, None), 256);
    }

    #[test]
    fn a_theme_shape_is_found_by_name_and_converted() {
        let dir = std::env::temp_dir().join(format!("fd-cursor-test-{}", std::process::id()));
        let cursors = dir.join("probe/cursors");
        std::fs::create_dir_all(&cursors).unwrap();
        std::fs::write(cursors.join("pointer"), xcursor_file()).unwrap();
        // SAFETY: no other test reads or writes this variable, and the theme is loaded before any thread is started here
        unsafe { std::env::set_var("XCURSOR_PATH", &dir) };
        unsafe { std::env::set_var("XCURSOR_THEME", "probe") };
        let mut c = Cursors::new(0);
        let shape = c.get(CursorIcon::Pointer).expect("the shape is in the theme");
        assert_eq!(shape.hot, (1, 0));
        assert!(c.get(CursorIcon::Wait).is_none(), "a shape the theme lacks falls back to the arrow");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
