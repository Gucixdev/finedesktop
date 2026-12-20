//! wlprobe MODE [SECONDS] [APP_ID] - a Wayland client for the desktop's tests. It prints what it saw, one line a fact, on stdout.
//!   globals   print every global the compositor offers, then quit
//!   window    one toplevel (the default size is 300x200)
//!   dialog    a toplevel and a second toplevel with `set_parent` (a dialog)
//!   popup     a toplevel and, once the keyboard is in, a popup with a grab at its right edge (ANCHOR_X moves the anchor
//!             rectangle to the right, to push the popup over the edge of the screen)
//!   lock      a toplevel that asks for a pointer lock once it has the pointer and the keyboard
//!   cursor    a toplevel that asks for the "pointer" cursor shape when the pointer enters it
//! It stays SECONDS (default 8) so a test can drive the desktop meanwhile.

use std::{os::fd::AsFd, time::{Duration, Instant}};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::{
    wp::{
        cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1},
        pointer_constraints::zv1::client::{zwp_locked_pointer_v1, zwp_pointer_constraints_v1},
        relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1},
    },
    xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base},
};

// ids that tell the surfaces apart in the events
const TOP: u32 = 0;
const POPUP: u32 = 1;
const CHILD: u32 = 2;

struct App {
    mode: String,
    app_id: String,
    shm: Option<wl_shm::WlShm>,
    wm_base: Option<xdg_wm_base::XdgWmBase>,
    compositor: Option<wl_compositor::WlCompositor>,
    constraints: Option<zwp_pointer_constraints_v1::ZwpPointerConstraintsV1>,
    relative: Option<zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1>,
    shape_mgr: Option<wp_cursor_shape_manager_v1::WpCursorShapeManagerV1>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    top_surface: Option<wl_surface::WlSurface>,
    top_xdg: Option<xdg_surface::XdgSurface>,
    key_serial: Option<u32>,
    pointer_serial: Option<u32>,
    child_made: bool,
    popup_made: bool,
    lock_made: bool,
    shape_set: bool,
    keep: Vec<Box<dyn std::any::Any>>,
}

fn say(s: &str) {
    println!("{s}");
    use std::io::Write;
    let _ = std::io::stdout().flush();
}

/// An opaque w x h buffer of one colour, in shared memory.
fn buffer(app: &App, qh: &QueueHandle<App>, w: i32, h: i32, argb: u32) -> wl_buffer::WlBuffer {
    let size = (w * h * 4) as usize;
    let name = std::ffi::CString::new("wlprobe").unwrap();
    // SAFETY: memfd_create and ftruncate on an fd we own; the mapping is written once and unmapped before return.
    let fd = unsafe { libc::memfd_create(name.as_ptr(), 0) };
    assert!(fd >= 0, "memfd_create");
    use std::os::fd::FromRawFd;
    let file = unsafe { std::fs::File::from_raw_fd(fd) };
    file.set_len(size as u64).unwrap();
    unsafe {
        let p = libc::mmap(std::ptr::null_mut(), size, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd, 0);
        assert_ne!(p, libc::MAP_FAILED, "mmap");
        std::slice::from_raw_parts_mut(p as *mut u32, size / 4).fill(argb);
        libc::munmap(p, size);
    }
    let pool = app.shm.as_ref().unwrap().create_pool(file.as_fd(), size as i32, qh, ());
    let buf = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, qh, ());
    pool.destroy();
    buf
}

fn new_toplevel(app: &mut App, qh: &QueueHandle<App>, id: u32, app_id: &str, parent: Option<&xdg_toplevel::XdgToplevel>) -> (wl_surface::WlSurface, xdg_surface::XdgSurface, xdg_toplevel::XdgToplevel) {
    let surface = app.compositor.as_ref().unwrap().create_surface(qh, ());
    let xs = app.wm_base.as_ref().unwrap().get_xdg_surface(&surface, qh, id);
    let top = xs.get_toplevel(qh, id);
    top.set_app_id(app_id.into());
    top.set_title(format!("probe {id}"));
    if let Some(p) = parent {
        top.set_parent(Some(p));
    }
    surface.commit();
    (surface, xs, top)
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for App {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<xdg_wm_base::XdgWmBase, ()> for App {
    fn event(_: &mut Self, base: &xdg_wm_base::XdgWmBase, e: xdg_wm_base::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            base.pong(serial);
        }
    }
}
impl Dispatch<xdg_surface::XdgSurface, u32> for App {
    fn event(app: &mut Self, xs: &xdg_surface::XdgSurface, e: xdg_surface::Event, id: &u32, _: &Connection, qh: &QueueHandle<Self>) {
        let xdg_surface::Event::Configure { serial } = e else { return };
        xs.ack_configure(serial);
        let (w, h, col) = match *id {
            POPUP => (120, 80, 0xff_cc_66_00),
            CHILD => (160, 100, 0xff_00_66_cc),
            _ => (300, 200, 0xff_22_88_22),
        };
        // the surface of this xdg_surface gets its buffer on the first configure
        let surf = match *id {
            TOP => app.top_surface.clone(),
            _ => app.keep.iter().find_map(|k| k.downcast_ref::<(u32, wl_surface::WlSurface)>().filter(|(i, _)| i == id).map(|(_, s)| s.clone())),
        };
        if let Some(s) = surf {
            let b = buffer(app, qh, w, h, col);
            s.attach(Some(&b), 0, 0);
            s.commit();
            say(&format!("mapped {}", ["top", "popup", "child"][*id as usize]));
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel, u32> for App {
    fn event(_: &mut Self, _: &xdg_toplevel::XdgToplevel, e: xdg_toplevel::Event, id: &u32, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_toplevel::Event::Configure { width, height, .. } => say(&format!("toplevel {id} configure {width}x{height}")),
            xdg_toplevel::Event::Close => say(&format!("toplevel {id} close")),
            _ => {}
        }
    }
}
impl Dispatch<xdg_popup::XdgPopup, u32> for App {
    fn event(_: &mut Self, _: &xdg_popup::XdgPopup, e: xdg_popup::Event, _: &u32, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            xdg_popup::Event::Configure { x, y, width, height } => say(&format!("popup geometry {x} {y} {width} {height}")),
            xdg_popup::Event::PopupDone => say("popup_done"),
            _ => {}
        }
    }
}
impl Dispatch<wl_seat::WlSeat, ()> for App {
    fn event(app: &mut Self, seat: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
        if let wl_seat::Event::Capabilities { capabilities: WEnum::Value(c) } = e {
            if c.contains(wl_seat::Capability::Pointer) && app.pointer.is_none() {
                app.pointer = Some(seat.get_pointer(qh, ()));
            }
            if c.contains(wl_seat::Capability::Keyboard) && app.keyboard.is_none() {
                app.keyboard = Some(seat.get_keyboard(qh, ()));
            }
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard, ()> for App {
    fn event(app: &mut Self, _: &wl_keyboard::WlKeyboard, e: wl_keyboard::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_keyboard::Event::Enter { serial, .. } => {
                app.key_serial = Some(serial);
                say("keyboard enter");
            }
            wl_keyboard::Event::Leave { .. } => say("keyboard leave"),
            wl_keyboard::Event::Key { key, state: WEnum::Value(s), .. } => say(&format!("key {key} {s:?}")),
            _ => {}
        }
    }
}
impl Dispatch<wl_pointer::WlPointer, ()> for App {
    fn event(app: &mut Self, _: &wl_pointer::WlPointer, e: wl_pointer::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wl_pointer::Event::Enter { serial, surface_x, surface_y, .. } => {
                app.pointer_serial = Some(serial);
                say(&format!("pointer enter {surface_x:.0} {surface_y:.0}"));
            }
            wl_pointer::Event::Leave { .. } => say("pointer leave"),
            wl_pointer::Event::Motion { surface_x, surface_y, .. } => say(&format!("pointer motion {surface_x:.0} {surface_y:.0}")),
            wl_pointer::Event::Button { button, state: WEnum::Value(s), .. } => say(&format!("button {button} {s:?}")),
            _ => {}
        }
    }
}
impl Dispatch<zwp_locked_pointer_v1::ZwpLockedPointerV1, ()> for App {
    fn event(_: &mut Self, _: &zwp_locked_pointer_v1::ZwpLockedPointerV1, e: zwp_locked_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwp_locked_pointer_v1::Event::Locked => say("locked"),
            zwp_locked_pointer_v1::Event::Unlocked => say("unlocked"),
            _ => {}
        }
    }
}
impl Dispatch<zwp_relative_pointer_v1::ZwpRelativePointerV1, ()> for App {
    fn event(_: &mut Self, _: &zwp_relative_pointer_v1::ZwpRelativePointerV1, e: zwp_relative_pointer_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwp_relative_pointer_v1::Event::RelativeMotion { dx, dy, .. } = e {
            say(&format!("relative {dx:.0} {dy:.0}"));
        }
    }
}
impl Dispatch<wl_shm::WlShm, ()> for App {
    fn event(_: &mut Self, _: &wl_shm::WlShm, _: wl_shm::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_surface::WlSurface, ()> for App {
    fn event(_: &mut Self, _: &wl_surface::WlSurface, e: wl_surface::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_surface::Event::Enter { .. } = e {
            say("surface enter");
        }
    }
}
delegate_noop!(App: wl_compositor::WlCompositor);
delegate_noop!(App: wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
delegate_noop!(App: xdg_positioner::XdgPositioner);
delegate_noop!(App: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(App: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);
delegate_noop!(App: wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(App: wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "window".into());
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(8);
    let app_id = args.next().unwrap_or_else(|| "probe.main".into());
    let conn = Connection::connect_to_env().expect("no Wayland display");
    let (globals, mut queue) = registry_queue_init::<App>(&conn).unwrap();
    let qh = queue.handle();
    if mode == "globals" {
        for g in globals.contents().clone_list() {
            say(&format!("global {} {}", g.interface, g.version));
        }
        return;
    }
    let mut app = App {
        mode: mode.clone(),
        app_id: app_id.clone(),
        shm: globals.bind(&qh, 1..=1, ()).ok(),
        wm_base: globals.bind(&qh, 1..=3, ()).ok(),
        compositor: globals.bind(&qh, 1..=4, ()).ok(),
        constraints: globals.bind(&qh, 1..=1, ()).ok(),
        relative: globals.bind(&qh, 1..=1, ()).ok(),
        shape_mgr: globals.bind(&qh, 1..=2, ()).ok(),
        seat: globals.bind(&qh, 1..=5, ()).ok(),
        pointer: None,
        keyboard: None,
        top_surface: None,
        top_xdg: None,
        key_serial: None,
        pointer_serial: None,
        child_made: false,
        popup_made: false,
        lock_made: false,
        shape_set: false,
        keep: Vec::new(),
    };
    if app.shm.is_none() || app.wm_base.is_none() || app.compositor.is_none() || app.seat.is_none() {
        say("error: the compositor lacks shm, xdg_wm_base, wl_compositor or wl_seat");
        std::process::exit(2);
    }
    // the seat tells its devices once the first round trip is done
    queue.roundtrip(&mut app).unwrap();
    let (surface, xs, top) = new_toplevel(&mut app, &qh, TOP, &app_id, None);
    app.top_surface = Some(surface);
    app.top_xdg = Some(xs);
    let top_obj = top;
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        queue.dispatch_pending(&mut app).unwrap();
        step(&mut app, &qh, &top_obj);
        conn.flush().unwrap();
        if let Some(guard) = conn.prepare_read() {
            use std::os::fd::AsRawFd;
            let raw = guard.connection_fd().as_raw_fd();
            let mut p = libc::pollfd { fd: raw, events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd
            let n = unsafe { libc::poll(&mut p, 1, 50) };
            if n > 0 {
                let _ = guard.read();
            }
        }
    }
    say("done");
}

/// What each mode does once the pieces it waits for are there.
fn step(app: &mut App, qh: &QueueHandle<App>, top: &xdg_toplevel::XdgToplevel) {
    let mapped = app.top_surface.is_some();
    match app.mode.as_str() {
        "dialog" if mapped && !app.child_made && app.key_serial.is_some() => {
            app.child_made = true;
            let (s, xs, t) = new_toplevel(app, qh, CHILD, "probe.child", Some(top));
            app.keep.push(Box::new((CHILD, s)));
            app.keep.push(Box::new(xs));
            app.keep.push(Box::new(t));
        }
        "popup" if !app.popup_made && app.key_serial.is_some() => {
            app.popup_made = true;
            let surface = app.compositor.as_ref().unwrap().create_surface(qh, ());
            let xs = app.wm_base.as_ref().unwrap().get_xdg_surface(&surface, qh, POPUP);
            let pos = app.wm_base.as_ref().unwrap().create_positioner(qh, ());
            pos.set_size(120, 80);
            // the right edge of the window; the sides it may flip to are the point of the test
            let ax: i32 = std::env::var("ANCHOR_X").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
            pos.set_anchor_rect(ax, 0, 300, 200);
            pos.set_anchor(xdg_positioner::Anchor::TopRight);
            pos.set_gravity(xdg_positioner::Gravity::BottomRight);
            pos.set_constraint_adjustment(
                xdg_positioner::ConstraintAdjustment::FlipX
                    | xdg_positioner::ConstraintAdjustment::FlipY
                    | xdg_positioner::ConstraintAdjustment::SlideX
                    | xdg_positioner::ConstraintAdjustment::SlideY,
            );
            let popup = xs.get_popup(app.top_xdg.as_ref(), &pos, qh, POPUP);
            popup.grab(app.seat.as_ref().unwrap(), app.key_serial.unwrap());
            surface.commit();
            app.keep.push(Box::new((POPUP, surface)));
            app.keep.push(Box::new(xs));
            app.keep.push(Box::new(popup));
        }
        "lock" if !app.lock_made && app.key_serial.is_some() && app.pointer_serial.is_some() => {
            app.lock_made = true;
            if let (Some(c), Some(r), Some(s), Some(p)) = (&app.constraints, &app.relative, &app.top_surface, &app.pointer) {
                let l = c.lock_pointer(s, p, None, zwp_pointer_constraints_v1::Lifetime::Persistent, qh, ());
                let rp = r.get_relative_pointer(p, qh, ());
                app.keep.push(Box::new(l));
                app.keep.push(Box::new(rp));
                say("lock requested");
            } else {
                say("error: no pointer constraints or relative pointer global");
            }
        }
        "cursor" if !app.shape_set && app.pointer_serial.is_some() => {
            app.shape_set = true;
            if let (Some(m), Some(p)) = (&app.shape_mgr, &app.pointer) {
                let d = m.get_pointer(p, qh, ());
                d.set_shape(app.pointer_serial.unwrap(), wp_cursor_shape_device_v1::Shape::Pointer);
                app.keep.push(Box::new(d));
                say("cursor shape requested");
            } else {
                say("error: no cursor shape global");
            }
        }
        _ => {}
    }
    let _ = &app.app_id;
}
