//! `x11probe CLASS [dialog] [SECONDS]`: map a 300x200 window of class CLASS (title "x11 CLASS"), with `dialog` also a
//! 160x100 window transient for it, then keep them for SECONDS (default 20) and exit. Prints `mapped NAME` per window.

use x11rb::{
    connection::Connection,
    protocol::xproto::{AtomEnum, ConnectionExt, CreateWindowAux, PropMode, WindowClass},
    wrapper::ConnectionExt as _,
};

fn window(c: &impl Connection, root: u32, depth: u8, class: &str, title: &str, w: u16, h: u16, parent: Option<u32>) -> u32 {
    let id = c.generate_id().unwrap();
    c.create_window(depth, id, root, 0, 0, w, h, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new().background_pixel(0x336699)).unwrap();
    c.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, title.as_bytes()).unwrap();
    let cls = format!("{class}\0{class}\0");
    c.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, cls.as_bytes()).unwrap();
    if let Some(p) = parent {
        c.change_property32(PropMode::REPLACE, id, AtomEnum::WM_TRANSIENT_FOR, AtomEnum::WINDOW, &[p]).unwrap();
    }
    c.map_window(id).unwrap();
    c.flush().unwrap();
    println!("mapped {title}");
    id
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let class = args.first().cloned().unwrap_or_else(|| "x11probe".into());
    let dialog = args.iter().any(|a| a == "dialog");
    let secs: u64 = args.iter().find_map(|a| a.parse().ok()).unwrap_or(20);
    let (c, n) = x11rb::connect(None).expect("no X server: is DISPLAY set?");
    let (root, depth) = (c.setup().roots[n].root, c.setup().roots[n].root_depth);
    let main = window(&c, root, depth, &class, &format!("x11 {class}"), 300, 200, None);
    if dialog {
        std::thread::sleep(std::time::Duration::from_millis(500));
        window(&c, root, depth, &format!("{class}.dlg"), "x11 dialog", 160, 100, Some(main));
    }
    std::thread::sleep(std::time::Duration::from_secs(secs));
}
