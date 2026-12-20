//! `x11probe CLASS [dialog] [SECONDS]`: map a 300x200 window of class CLASS (title "x11 CLASS"), with `dialog` also a
//! 160x100 window transient for it, then keep them for SECONDS (default 20) and exit. Prints `mapped NAME` per window.
//! `mr=move|br|tl` asks the window manager (`_NET_WM_MOVERESIZE`) to move the window, or to resize it by its bottom right or
//! top left corner, when a button goes down on it; prints `moveresize sent`. Every `ConfigureNotify` of the window prints
//! `configure X Y W H`.
//! `copy=TEXT` owns the clipboard and serves TEXT as UTF8_STRING; `paste` asks for it and prints `pasted TEXT` (or
//! `paste failed`); `primary` makes both use PRIMARY instead of CLIPBOARD. Prints `owned` once it owns the selection.

use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xproto::{AtomEnum, ClientMessageEvent, ConnectionExt, CreateWindowAux, EventMask, PropMode, SelectionNotifyEvent, WindowClass, SELECTION_NOTIFY_EVENT},
    },
    CURRENT_TIME,
    wrapper::ConnectionExt as _,
};

fn window(c: &impl Connection, root: u32, depth: u8, class: &str, title: &str, w: u16, h: u16, parent: Option<u32>) -> u32 {
    let id = c.generate_id().unwrap();
    c.create_window(depth, id, root, 0, 0, w, h, 0, WindowClass::INPUT_OUTPUT, 0, &CreateWindowAux::new().background_pixel(0x336699).event_mask(EventMask::BUTTON_PRESS | EventMask::STRUCTURE_NOTIFY)).unwrap();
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
    let atom = |name: &str| c.intern_atom(false, name.as_bytes()).unwrap().reply().unwrap().atom;
    let sel = atom(if args.iter().any(|a| a == "primary") { "PRIMARY" } else { "CLIPBOARD" });
    let (utf8, targets, prop) = (atom("UTF8_STRING"), atom("TARGETS"), atom("X11PROBE_PASTE"));
    let text = args.iter().find_map(|a| a.strip_prefix("copy=")).map(|t| t.to_string());
    if text.is_some() {
        c.set_selection_owner(main, sel, CURRENT_TIME).unwrap();
        c.flush().unwrap();
        println!("owned");
    }
    if args.iter().any(|a| a == "paste") {
        c.convert_selection(main, sel, utf8, prop, CURRENT_TIME).unwrap();
        c.flush().unwrap();
    }
    let end = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < end {
        match c.poll_for_event().unwrap() {
            Some(Event::SelectionRequest(r)) => {
                let mut reply_prop = 0;
                if let Some(t) = &text {
                    if r.target == targets {
                        c.change_property32(PropMode::REPLACE, r.requestor, r.property, AtomEnum::ATOM, &[targets, utf8]).unwrap();
                        reply_prop = r.property;
                    } else if r.target == utf8 {
                        c.change_property8(PropMode::REPLACE, r.requestor, r.property, utf8, t.as_bytes()).unwrap();
                        reply_prop = r.property;
                    }
                }
                let ev = SelectionNotifyEvent { response_type: SELECTION_NOTIFY_EVENT, sequence: 0, time: r.time, requestor: r.requestor, selection: r.selection, target: r.target, property: reply_prop };
                c.send_event(false, r.requestor, EventMask::NO_EVENT, ev).unwrap();
                c.flush().unwrap();
            }
            Some(Event::ButtonPress(b)) => {
                if let Some(mr) = args.iter().find_map(|a| a.strip_prefix("mr=")) {
                    // _NET_WM_MOVERESIZE directions: 0 size top left, 4 size bottom right, 8 move
                    let dir = match mr { "br" => 4, "tl" => 0, _ => 8 };
                    let ev = ClientMessageEvent::new(32, b.event, atom("_NET_WM_MOVERESIZE"), [b.root_x as u32, b.root_y as u32, dir, 1, 1]);
                    c.send_event(false, root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, ev).unwrap();
                    c.flush().unwrap();
                    println!("moveresize sent {mr}");
                }
            }
            Some(Event::ConfigureNotify(n)) if n.window == main => println!("configure {} {} {} {}", n.x, n.y, n.width, n.height),
            Some(Event::SelectionNotify(n)) => {
                if n.property == 0 {
                    println!("paste failed");
                } else {
                    let r = c.get_property(true, main, prop, AtomEnum::ANY, 0, 1 << 16).unwrap().reply().unwrap();
                    println!("pasted {}", String::from_utf8_lossy(&r.value));
                }
            }
            _ => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}
