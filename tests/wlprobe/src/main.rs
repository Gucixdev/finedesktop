//! wlprobe MODE [SECONDS] [APP_ID] - a Wayland client for the desktop's tests. It prints what it saw, one line a fact, on stdout.
//!   globals   print every global the compositor offers, then quit
//!   window    one toplevel (the default size is 300x200)
//!   dialog    a toplevel and a second toplevel with `set_parent` (a dialog)
//!   popup     a toplevel and, once the keyboard is in, a popup with a grab at its right edge (ANCHOR_X moves the anchor
//!             rectangle to the right, to push the popup over the edge of the screen)
//!   lock      a toplevel that asks for a pointer lock once it has the pointer and the keyboard
//!   cursor    a toplevel that asks for the "pointer" cursor shape when the pointer enters it
//!   inhibit   a toplevel that asks to inhibit the compositor's keyboard shortcuts once it has the keyboard
//!   idle      asks ext-idle-notify for a notification after 2 s without input, prints idled / resumed
//!   toplevels binds ext-foreign-toplevel-list and prints what it hears: "list toplevel TITLE (APP)" and "list closed"
//!   textinput a toplevel that enables text-input-v3 once it has the keyboard; prints "commit TEXT" for a committed string
//!   ime       an input method (input-method-v2): when a text field activates it commits the string "zazolc"
//!   vkbd      a toplevel that, once it has the keyboard, types the key 30 (a) through a virtual keyboard
//!   scale     binds wp-fractional-scale for its toplevel; prints "preferred scale N" (N = 120 times the scale)
//!   present   asks wp-presentation for the feedback of its first frame; prints "presented clk=1 t=NS now=NS refresh=NS seq=N flags=0xN" (t and now: CLOCK_MONOTONIC in ns) or "discarded"
//!   locker    locks the session (ext-session-lock) with a dark red surface on every monitor, unlocks after SECONDS
//!   gamma     asks every screen for a gamma control (wlr-gamma-control) and sets a red-only ramp; prints "gamma NAME size N" or "gamma failed"
//!   foreign-export  a toplevel that exports itself (xdg-foreign v2) and prints "foreign handle H"
//!   foreign-import  a toplevel that makes the window with the handle in $PROBE_HANDLE its parent (as a portal's file chooser does)
//!   wlrcopy   wlr-screencopy of every screen into a shm buffer; prints "wlrcopy N buffer FMT WxH stride S", then "wlrcopy N ready WxH nonblack=P" (percent) or "wlrcopy N failed"; env PROBE_REGION=x,y,w,h (screen 0 only), PROBE_DAMAGE=1 (copy_with_damage), PROBE_TWICE=1 (copy the frame twice: a protocol error), PROBE_BADSIZE=1 (a buffer one pixel too narrow: a protocol error)
//!   wlrtop    binds wlr-foreign-toplevel-management and prints, once a window is complete (`done`), "wlrtop win TITLE (APP) active=0|1 outputs=N"; "wlrtop closed TITLE (APP)" when it goes; env PROBE_ACT=activate:APP or close:APP sends that request for the window with this app id
//!   sandbox   makes a security context (what Flatpak does), connects to its socket and lists the globals that sandboxed client sees as "sandbox global NAME"; then closes the context and prints "sandbox socket closed" or "sandbox socket still open"
//!   gamma-short  the same, but writes a table that is too short: the desktop must answer with a protocol error
//! It stays SECONDS (default 8) so a test can drive the desktop meanwhile.

use std::{os::fd::AsFd, time::{Duration, Instant}};
use wayland_client::{
    Connection, Dispatch, QueueHandle, WEnum, delegate_noop,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{
        wl_buffer, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat, wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols_wlr::gamma_control::v1::client::{zwlr_gamma_control_manager_v1, zwlr_gamma_control_v1};
use wayland_protocols::wp::security_context::v1::client::{wp_security_context_manager_v1, wp_security_context_v1};
use wayland_protocols_wlr::screencopy::v1::client::{zwlr_screencopy_frame_v1, zwlr_screencopy_manager_v1};
use wayland_protocols_wlr::foreign_toplevel::v1::client::{zwlr_foreign_toplevel_handle_v1, zwlr_foreign_toplevel_manager_v1};
use wayland_protocols::xdg::foreign::zv2::client::{zxdg_exported_v2, zxdg_exporter_v2, zxdg_imported_v2, zxdg_importer_v2};
use wayland_protocols::{
    wp::{
        cursor_shape::v1::client::{wp_cursor_shape_device_v1, wp_cursor_shape_manager_v1},
        pointer_constraints::zv1::client::{zwp_locked_pointer_v1, zwp_pointer_constraints_v1},
        relative_pointer::zv1::client::{zwp_relative_pointer_manager_v1, zwp_relative_pointer_v1},
    },
    xdg::shell::client::{xdg_popup, xdg_positioner, xdg_surface, xdg_toplevel, xdg_wm_base},
    wp::keyboard_shortcuts_inhibit::zv1::client::{zwp_keyboard_shortcuts_inhibit_manager_v1, zwp_keyboard_shortcuts_inhibitor_v1},
    ext::foreign_toplevel_list::v1::client::{ext_foreign_toplevel_handle_v1, ext_foreign_toplevel_list_v1},
    wp::fractional_scale::v1::client::{wp_fractional_scale_manager_v1, wp_fractional_scale_v1},
    wp::presentation_time::client::{wp_presentation, wp_presentation_feedback},
    wp::text_input::zv3::client::{zwp_text_input_manager_v3, zwp_text_input_v3},
    ext::idle_notify::v1::client::{ext_idle_notification_v1, ext_idle_notifier_v1},
    ext::session_lock::v1::client::{ext_session_lock_manager_v1, ext_session_lock_surface_v1, ext_session_lock_v1},
};
use wayland_client::protocol::wl_output;
use wayland_protocols_misc::{
    zwp_input_method_v2::client::{zwp_input_method_manager_v2, zwp_input_method_v2},
    zwp_virtual_keyboard_v1::client::{zwp_virtual_keyboard_manager_v1, zwp_virtual_keyboard_v1},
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
    inhibit_mgr: Option<zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1>,
    idle_mgr: Option<ext_idle_notifier_v1::ExtIdleNotifierV1>,
    asked: bool,
    frac_mgr: Option<wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1>,
    pres: Option<wp_presentation::WpPresentation>,
    text_mgr: Option<zwp_text_input_manager_v3::ZwpTextInputManagerV3>,
    ime_mgr: Option<zwp_input_method_manager_v2::ZwpInputMethodManagerV2>,
    vk_mgr: Option<zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1>,
    /// what the compositor's wl_keyboard told us: the keymap (format, fd, size), handed on to the virtual keyboard
    keymap: Option<(u32, std::os::fd::OwnedFd, u32)>,
    ime: Option<zwp_input_method_v2::ZwpInputMethodV2>,
    ime_active: bool,
    ime_serial: u32,
    list: Option<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1>,
    /// locker mode: the lock, to unlock it at the end
    lock: Option<ext_session_lock_v1::ExtSessionLockV1>,
    exporter: Option<zxdg_exporter_v2::ZxdgExporterV2>,
    importer: Option<zxdg_importer_v2::ZxdgImporterV2>,
}

delegate_noop!(App: zxdg_exporter_v2::ZxdgExporterV2);
delegate_noop!(App: zxdg_importer_v2::ZxdgImporterV2);
delegate_noop!(App: ignore zxdg_imported_v2::ZxdgImportedV2);
impl Dispatch<zxdg_exported_v2::ZxdgExportedV2, ()> for App {
    fn event(_: &mut Self, _: &zxdg_exported_v2::ZxdgExportedV2, e: zxdg_exported_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zxdg_exported_v2::Event::Handle { handle } = e {
            say(&format!("foreign handle {handle}"));
        }
    }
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
            // the feedback belongs to the commit that follows it: this one, which carries the buffer
            if app.mode == "present" && *id == TOP {
                match &app.pres {
                    Some(p) => {
                        let fb = p.feedback(&s, qh, ());
                        app.keep.push(Box::new(fb));
                    }
                    None => say("error: no wp_presentation"),
                }
            }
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
            xdg_toplevel::Event::Close => {
                say(&format!("toplevel {id} close"));
                // PROBE_CLOSE_EXIT=1: obey the close request, as a real program does
                if std::env::var_os("PROBE_CLOSE_EXIT").is_some() {
                    std::process::exit(0);
                }
            }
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
            wl_keyboard::Event::Keymap { format: WEnum::Value(f), fd, size } => {
                app.keymap = Some((f as u32, fd, size));
            }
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
impl Dispatch<ext_session_lock_v1::ExtSessionLockV1, ()> for App {
    fn event(_: &mut Self, _: &ext_session_lock_v1::ExtSessionLockV1, e: ext_session_lock_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_session_lock_v1::Event::Locked => say("locked"),
            ext_session_lock_v1::Event::Finished => say("lock finished (refused or gone)"),
            _ => {}
        }
    }
}
impl Dispatch<ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, wl_surface::WlSurface> for App {
    fn event(app: &mut Self, ls: &ext_session_lock_surface_v1::ExtSessionLockSurfaceV1, e: ext_session_lock_surface_v1::Event, surface: &wl_surface::WlSurface, _: &Connection, qh: &QueueHandle<Self>) {
        if let ext_session_lock_surface_v1::Event::Configure { serial, width, height } = e {
            ls.ack_configure(serial);
            // dark red, 0x40 0x00 0x00: a colour nothing else on the screen has
            let buf = buffer(app, qh, width as i32, height as i32, 0xff40_0000);
            surface.attach(Some(&buf), 0, 0);
            surface.commit();
            say(&format!("lock surface {width}x{height}"));
        }
    }
}
impl Dispatch<zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, ()> for App {
    fn event(_: &mut Self, _: &zwp_keyboard_shortcuts_inhibitor_v1::ZwpKeyboardShortcutsInhibitorV1, e: zwp_keyboard_shortcuts_inhibitor_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Active => say("inhibit active"),
            zwp_keyboard_shortcuts_inhibitor_v1::Event::Inactive => say("inhibit inactive"),
            _ => {}
        }
    }
}
impl Dispatch<ext_idle_notification_v1::ExtIdleNotificationV1, ()> for App {
    fn event(_: &mut Self, _: &ext_idle_notification_v1::ExtIdleNotificationV1, e: ext_idle_notification_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_idle_notification_v1::Event::Idled => say("idled"),
            ext_idle_notification_v1::Event::Resumed => say("resumed"),
            _ => {}
        }
    }
}
impl Dispatch<ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, ()> for App {
    fn event(_: &mut Self, _: &ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, _: ext_foreign_toplevel_list_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    wayland_client::event_created_child!(App, ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1, [
        ext_foreign_toplevel_list_v1::EVT_TOPLEVEL_OPCODE => (ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ())
    ]);
}
impl Dispatch<ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, ()> for App {
    fn event(_: &mut Self, _: &ext_foreign_toplevel_handle_v1::ExtForeignToplevelHandleV1, e: ext_foreign_toplevel_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            ext_foreign_toplevel_handle_v1::Event::Title { title } => say(&format!("list title {title}")),
            ext_foreign_toplevel_handle_v1::Event::AppId { app_id } => say(&format!("list app {app_id}")),
            ext_foreign_toplevel_handle_v1::Event::Done => say("list done"),
            ext_foreign_toplevel_handle_v1::Event::Closed => say("list closed"),
            _ => {}
        }
    }
}
impl Dispatch<zwp_text_input_v3::ZwpTextInputV3, ()> for App {
    fn event(_: &mut Self, ti: &zwp_text_input_v3::ZwpTextInputV3, e: zwp_text_input_v3::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwp_text_input_v3::Event::Enter { .. } => say("text field entered"),
            zwp_text_input_v3::Event::CommitString { text: Some(t) } => say(&format!("commit {t}")),
            zwp_text_input_v3::Event::Done { .. } => {
                let _ = ti;
            }
            _ => {}
        }
    }
}
impl Dispatch<zwp_input_method_v2::ZwpInputMethodV2, ()> for App {
    fn event(app: &mut Self, im: &zwp_input_method_v2::ZwpInputMethodV2, e: zwp_input_method_v2::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwp_input_method_v2::Event::Activate => {
                app.ime_active = true;
                say("ime activate");
            }
            zwp_input_method_v2::Event::Deactivate => app.ime_active = false,
            zwp_input_method_v2::Event::Done => {
                app.ime_serial += 1;
                if app.ime_active {
                    im.commit_string("zazolc".into());
                    im.commit(app.ime_serial);
                    say("ime committed");
                }
            }
            zwp_input_method_v2::Event::Unavailable => say("ime unavailable"),
            _ => {}
        }
    }
}
impl Dispatch<wp_fractional_scale_v1::WpFractionalScaleV1, ()> for App {
    fn event(_: &mut Self, _: &wp_fractional_scale_v1::WpFractionalScaleV1, e: wp_fractional_scale_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_fractional_scale_v1::Event::PreferredScale { scale } = e {
            say(&format!("preferred scale {scale}"));
        }
    }
}
impl Dispatch<wp_presentation::WpPresentation, ()> for App {
    fn event(_: &mut Self, _: &wp_presentation::WpPresentation, e: wp_presentation::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wp_presentation::Event::ClockId { clk_id } = e {
            say(&format!("presentation clock {clk_id}"));
        }
    }
}
impl Dispatch<wp_presentation_feedback::WpPresentationFeedback, ()> for App {
    fn event(_: &mut Self, _: &wp_presentation_feedback::WpPresentationFeedback, e: wp_presentation_feedback::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        match e {
            wp_presentation_feedback::Event::Presented { tv_sec_hi, tv_sec_lo, tv_nsec, refresh, seq_hi, seq_lo, flags } => {
                let t = ((tv_sec_hi as u64) << 32 | tv_sec_lo as u64) * 1_000_000_000 + tv_nsec as u64;
                let seq = (seq_hi as u64) << 32 | seq_lo as u64;
                let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
                // SAFETY: clock_gettime fills the timespec we pass.
                unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut ts) };
                let now = ts.tv_sec as u64 * 1_000_000_000 + ts.tv_nsec as u64;
                say(&format!("presented clk=1 t={t} now={now} refresh={refresh} seq={seq} flags={:#x}", u32::from(flags)));
            }
            wp_presentation_feedback::Event::Discarded => say("discarded"),
            _ => {}
        }
    }
}
delegate_noop!(App: wp_fractional_scale_manager_v1::WpFractionalScaleManagerV1);
delegate_noop!(App: zwp_text_input_manager_v3::ZwpTextInputManagerV3);
delegate_noop!(App: zwp_input_method_manager_v2::ZwpInputMethodManagerV2);
delegate_noop!(App: zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1);
delegate_noop!(App: zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1);
delegate_noop!(App: zwp_keyboard_shortcuts_inhibit_manager_v1::ZwpKeyboardShortcutsInhibitManagerV1);
delegate_noop!(App: ext_idle_notifier_v1::ExtIdleNotifierV1);
delegate_noop!(App: ext_session_lock_manager_v1::ExtSessionLockManagerV1);
delegate_noop!(App: ignore wl_output::WlOutput);
delegate_noop!(App: wl_compositor::WlCompositor);
delegate_noop!(App: wl_shm_pool::WlShmPool);
delegate_noop!(App: ignore wl_buffer::WlBuffer);
delegate_noop!(App: xdg_positioner::XdgPositioner);
delegate_noop!(App: zwp_pointer_constraints_v1::ZwpPointerConstraintsV1);
delegate_noop!(App: zwp_relative_pointer_manager_v1::ZwpRelativePointerManagerV1);
delegate_noop!(App: wp_cursor_shape_manager_v1::WpCursorShapeManagerV1);
delegate_noop!(App: wp_cursor_shape_device_v1::WpCursorShapeDeviceV1);

/// The wlr-gamma-control probe: its own small state, apart from the window modes.
struct G {
    sizes: Vec<(u32, bool)>,
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for G {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_output::WlOutput, ()> for G {
    fn event(_: &mut Self, _: &wl_output::WlOutput, _: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, ()> for G {
    fn event(_: &mut Self, _: &zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, _: zwlr_gamma_control_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_gamma_control_v1::ZwlrGammaControlV1, usize> for G {
    fn event(g: &mut Self, _: &zwlr_gamma_control_v1::ZwlrGammaControlV1, e: zwlr_gamma_control_v1::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwlr_gamma_control_v1::Event::GammaSize { size } => g.sizes[*i] = (size, true),
            zwlr_gamma_control_v1::Event::Failed => g.sizes[*i] = (0, true),
            _ => {}
        }
    }
}

fn gamma_probe(conn: &Connection, short: bool, secs: u64) {
    use std::os::fd::FromRawFd;
    let (globals, mut queue) = registry_queue_init::<G>(conn).unwrap();
    let qh = queue.handle();
    let Ok(mgr) = globals.bind::<zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, _, _>(&qh, 1..=1, ()) else {
        say("error: no zwlr_gamma_control_manager_v1");
        std::process::exit(2);
    };
    let outs: Vec<wl_output::WlOutput> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| globals.registry().bind(g.name, g.version.min(4), &qh, ()))
        .collect();
    let mut g = G { sizes: vec![(0, false); outs.len()] };
    let ctls: Vec<_> = outs.iter().enumerate().map(|(i, o)| mgr.get_gamma_control(o, &qh, i)).collect();
    queue.roundtrip(&mut g).unwrap();
    for (i, (size, answered)) in g.sizes.iter().enumerate() {
        if !answered {
            say(&format!("gamma {i} no answer"));
        } else if *size == 0 {
            say(&format!("gamma {i} failed"));
        } else {
            say(&format!("gamma {i} size {size}"));
        }
    }
    // a red-only ramp: red rises, green and blue stay at 0
    for (ctl, (size, _)) in ctls.iter().zip(&g.sizes) {
        if *size == 0 {
            continue;
        }
        let n = *size as usize;
        let mut table = vec![0u16; if short { n } else { 3 * n }];
        for (i, v) in table.iter_mut().take(n).enumerate() {
            *v = (i * 65535 / (n - 1)) as u16;
        }
        let name = std::ffi::CString::new("wlprobe-gamma").unwrap();
        // SAFETY: memfd_create returns a fresh fd that this File then owns.
        let file = unsafe {
            let fd = libc::memfd_create(name.as_ptr(), 0);
            assert!(fd >= 0, "memfd_create");
            std::fs::File::from_raw_fd(fd)
        };
        use std::io::Write;
        (&file).write_all(&table.iter().flat_map(|v| v.to_ne_bytes()).collect::<Vec<u8>>()).unwrap();
        ctl.set_gamma(file.as_fd());
    }
    match queue.roundtrip(&mut g) {
        Ok(_) => say("gamma set"),
        Err(e) => {
            say(&format!("gamma error: {e}"));
            return;
        }
    }
    std::thread::sleep(Duration::from_secs(secs));
    for ctl in ctls {
        ctl.destroy();
    }
    let _ = queue.roundtrip(&mut g);
    say("gamma done");
}

/// The wlr-screencopy probe.
struct W {
    info: Vec<Option<(u32, u32, u32, u32)>>,
    ready: Vec<Option<bool>>,
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for W {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
delegate_noop!(W: ignore wl_output::WlOutput);
delegate_noop!(W: ignore wl_shm::WlShm);
delegate_noop!(W: wl_shm_pool::WlShmPool);
delegate_noop!(W: ignore wl_buffer::WlBuffer);
delegate_noop!(W: zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1);
impl Dispatch<zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, usize> for W {
    fn event(w: &mut Self, _: &zwlr_screencopy_frame_v1::ZwlrScreencopyFrameV1, e: zwlr_screencopy_frame_v1::Event, i: &usize, _: &Connection, _: &QueueHandle<Self>) {
        match e {
            zwlr_screencopy_frame_v1::Event::Buffer { format, width, height, stride } => {
                let f = match format {
                    WEnum::Value(f) => f as u32,
                    WEnum::Unknown(u) => u,
                };
                w.info[*i] = Some((f, width, height, stride));
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => w.ready[*i] = Some(true),
            zwlr_screencopy_frame_v1::Event::Failed => w.ready[*i] = Some(false),
            _ => {}
        }
    }
}

fn wlrcopy_probe(conn: &Connection) {
    use std::os::fd::FromRawFd;
    use std::os::unix::fs::FileExt;
    let (globals, mut queue) = registry_queue_init::<W>(conn).unwrap();
    let qh = queue.handle();
    let (Ok(mgr), Ok(shm)) = (
        globals.bind::<zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, _, _>(&qh, 1..=3, ()),
        globals.bind::<wl_shm::WlShm, _, _>(&qh, 1..=1, ()),
    ) else {
        say("error: no zwlr_screencopy_manager_v1");
        std::process::exit(2);
    };
    let outs: Vec<wl_output::WlOutput> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| globals.registry().bind(g.name, g.version.min(4), &qh, ()))
        .collect();
    let region: Option<Vec<i32>> = std::env::var("PROBE_REGION").ok().map(|r| r.split(',').filter_map(|v| v.parse().ok()).collect());
    let (damage, twice, bad) = (std::env::var("PROBE_DAMAGE").is_ok(), std::env::var("PROBE_TWICE").is_ok(), std::env::var("PROBE_BADSIZE").is_ok());
    // PROBE_CROP=x,y,w,h: one more frame of screen 0, a region, compared with the same pixels of the whole frame
    let crop: Option<Vec<i32>> = std::env::var("PROBE_CROP").ok().map(|r| r.split(',').filter_map(|v| v.parse().ok()).collect());
    let mut reqs: Vec<(usize, Option<Vec<i32>>)> = (0..outs.len()).map(|i| (i, if i == 0 { region.clone() } else { None })).collect();
    if crop.is_some() {
        reqs.push((0, crop.clone()));
    }
    let mut w = W { info: vec![None; reqs.len()], ready: vec![None; reqs.len()] };
    let frames: Vec<_> = reqs
        .iter()
        .enumerate()
        .map(|(j, (i, r))| match r {
            Some(r) if r.len() == 4 => mgr.capture_output_region(0, &outs[*i], r[0], r[1], r[2], r[3], &qh, j),
            _ => mgr.capture_output(0, &outs[*i], &qh, j),
        })
        .collect();
    queue.roundtrip(&mut w).unwrap();
    let mut files = Vec::new();
    let mut keep = Vec::new();
    for (i, f) in frames.iter().enumerate() {
        let Some((fmt, width, height, stride)) = w.info[i] else {
            say(&format!("wlrcopy {i} failed"));
            files.push(None);
            continue;
        };
        say(&format!("wlrcopy {i} buffer {fmt} {width}x{height} stride {stride}"));
        let name = std::ffi::CString::new("wlprobe-copy").unwrap();
        // SAFETY: memfd_create returns a fresh fd that this File then owns.
        let file = unsafe {
            let fd = libc::memfd_create(name.as_ptr(), 0);
            assert!(fd >= 0, "memfd_create");
            std::fs::File::from_raw_fd(fd)
        };
        let size = (stride * height) as u64;
        file.set_len(size).unwrap();
        let pool = shm.create_pool(file.as_fd(), size as i32, &qh, ());
        let wfmt = if fmt == 0 { wl_shm::Format::Argb8888 } else if fmt == 1 { wl_shm::Format::Xrgb8888 } else { wl_shm::Format::Xrgb8888 };
        let buf = pool.create_buffer(0, (width - u32::from(bad)) as i32, height as i32, stride as i32, wfmt, &qh, ());
        if damage { f.copy_with_damage(&buf) } else { f.copy(&buf) }
        if twice {
            f.copy(&buf);
        }
        files.push(Some((file, width, height, stride)));
        keep.push((pool, buf));
    }
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) && files.iter().enumerate().any(|(i, f)| f.is_some() && w.ready[i].is_none()) {
        if let Err(e) = queue.roundtrip(&mut w) {
            say(&format!("wlrcopy error: {e}"));
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    for (i, f) in files.iter().enumerate() {
        let Some((file, width, height, stride)) = f else { continue };
        match w.ready[i] {
            Some(true) => {
                let mut bytes = vec![0u8; (stride * height) as usize];
                file.read_exact_at(&mut bytes, 0).unwrap();
                let mut lit = 0usize;
                for row in bytes.chunks(*stride as usize) {
                    lit += row[..*width as usize * 4].chunks_exact(4).filter(|p| p[0] != 0 || p[1] != 0 || p[2] != 0).count();
                }
                say(&format!("wlrcopy {i} ready {width}x{height} nonblack={}", lit * 100 / (*width as usize * *height as usize)));
            }
            Some(false) => say(&format!("wlrcopy {i} failed")),
            None => say(&format!("wlrcopy {i} no answer")),
        }
    }
    if let (Some(c), Some(Some((full, fw, fh, fs))), Some(Some((part, pw, ph, ps)))) = (&crop, files.first(), files.last()) {
        let (mut a, mut b) = (vec![0u8; (*fs * *fh) as usize], vec![0u8; (*ps * *ph) as usize]);
        full.read_exact_at(&mut a, 0).unwrap();
        part.read_exact_at(&mut b, 0).unwrap();
        let same = (0..*ph as usize).all(|y| {
            let from = (c[1] as usize + y) * *fs as usize + c[0] as usize * 4;
            a[from..from + *pw as usize * 4] == b[y * *ps as usize..][..*pw as usize * 4]
        });
        say(&format!("wlrcopy crop {}", if same && c[0] + c[2] <= *fw as i32 { "match" } else { "differs" }));
    }
    drop(keep);
}

/// The security-context probe: what a sandboxed program sees.
delegate_noop!(G: wp_security_context_manager_v1::WpSecurityContextManagerV1);
delegate_noop!(G: wp_security_context_v1::WpSecurityContextV1);

fn sandbox_probe(conn: &Connection) {
    use std::os::fd::FromRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};
    let (globals, mut queue) = registry_queue_init::<G>(conn).unwrap();
    let qh = queue.handle();
    let Ok(mgr) = globals.bind::<wp_security_context_manager_v1::WpSecurityContextManagerV1, _, _>(&qh, 1..=1, ()) else {
        say("sandbox error: no wp_security_context_manager_v1");
        std::process::exit(2);
    };
    let dir = std::env::var("XDG_RUNTIME_DIR").unwrap_or_else(|_| "/tmp".into());
    let path = format!("{dir}/probe-sandbox-{}.sock", std::process::id());
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path).unwrap();
    // the sandbox keeps the write end; the desktop gets the read end and stops listening when the write end closes
    let mut fds = [0i32; 2];
    // SAFETY: pipe fills two fresh fds that the Files below own.
    let (rd, wr) = unsafe {
        assert_eq!(libc::pipe(fds.as_mut_ptr()), 0);
        (std::fs::File::from_raw_fd(fds[0]), std::fs::File::from_raw_fd(fds[1]))
    };
    let ctx = mgr.create_listener(listener.as_fd(), rd.as_fd(), &qh, ());
    ctx.set_sandbox_engine("wlprobe".into());
    ctx.set_app_id("org.example.Sandboxed".into());
    ctx.commit();
    queue.roundtrip(&mut G { sizes: Vec::new() }).unwrap();
    drop(listener);
    drop(rd);
    // a client of the sandbox socket
    let stream = UnixStream::connect(&path).expect("connect to the sandbox socket");
    let inner = Connection::from_socket(stream).unwrap();
    let (iglobals, _q) = registry_queue_init::<G>(&inner).unwrap();
    for g in iglobals.contents().clone_list() {
        say(&format!("sandbox global {} {}", g.interface, g.version));
    }
    drop(wr);
    drop(ctx);
    let _ = queue.roundtrip(&mut G { sizes: Vec::new() });
    std::thread::sleep(Duration::from_millis(600));
    say(if UnixStream::connect(&path).is_ok() { "sandbox socket still open" } else { "sandbox socket closed" });
    let _ = std::fs::remove_file(&path);
}

/// One window as wlr-foreign-toplevel-management tells it.
struct Top {
    h: zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1,
    title: String,
    app: String,
    active: bool,
    outputs: i32,
}
struct Wt {
    wins: Vec<Top>,
}
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Wt {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()> for Wt {
    fn event(s: &mut Self, _: &zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, e: zwlr_foreign_toplevel_manager_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = e {
            s.wins.push(Top { h: toplevel, title: String::new(), app: String::new(), active: false, outputs: 0 });
        }
    }
    wayland_client::event_created_child!(Wt, zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, [
        zwlr_foreign_toplevel_manager_v1::EVT_TOPLEVEL_OPCODE => (zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ())
    ]);
}
impl Dispatch<zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, ()> for Wt {
    fn event(s: &mut Self, h: &zwlr_foreign_toplevel_handle_v1::ZwlrForeignToplevelHandleV1, e: zwlr_foreign_toplevel_handle_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_foreign_toplevel_handle_v1::Event;
        let Some(i) = s.wins.iter().position(|t| t.h == *h) else { return };
        match e {
            Event::Title { title } => s.wins[i].title = title,
            Event::AppId { app_id } => s.wins[i].app = app_id,
            Event::OutputEnter { .. } => s.wins[i].outputs += 1,
            Event::OutputLeave { .. } => s.wins[i].outputs -= 1,
            // the array holds u32 values; 2 is "activated"
            Event::State { state } => s.wins[i].active = state.chunks_exact(4).any(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]) == 2),
            Event::Done => {
                let t = &s.wins[i];
                say(&format!("wlrtop win {} ({}) active={} outputs={}", t.title, t.app, t.active as u8, t.outputs));
            }
            Event::Closed => {
                let t = s.wins.remove(i);
                say(&format!("wlrtop closed {} ({})", t.title, t.app));
            }
            _ => {}
        }
    }
}

fn wlrtop_probe(conn: &Connection, secs: u64) {
    let (globals, mut queue) = registry_queue_init::<Wt>(conn).unwrap();
    let qh = queue.handle();
    // a window can only enter an output that this client has bound, as a taskbar does
    let _outs: Vec<wl_output::WlOutput> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| globals.registry().bind(g.name, g.version.min(4), &qh, ()))
        .collect();
    let Ok(_mgr) = globals.bind::<zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, _, _>(&qh, 1..=3, ()) else {
        say("error: no zwlr_foreign_toplevel_manager_v1");
        std::process::exit(2);
    };
    let mut w = Wt { wins: Vec::new() };
    queue.roundtrip(&mut w).unwrap();
    queue.roundtrip(&mut w).unwrap();
    if let Some((verb, app)) = std::env::var("PROBE_ACT").ok().and_then(|a| a.split_once(':').map(|(v, a)| (v.to_string(), a.to_string()))) {
        match w.wins.iter().find(|t| t.app == app) {
            Some(t) => {
                match verb.as_str() {
                    "activate" => {
                        // the request wants a seat; the first one is enough
                        let seat = globals.contents().clone_list().into_iter().find(|g| g.interface == "wl_seat").map(|g| globals.registry().bind::<wl_seat::WlSeat, _, _>(g.name, 1, &qh, ()));
                        if let Some(seat) = seat {
                            t.h.activate(&seat);
                        }
                    }
                    _ => t.h.close(),
                }
                say(&format!("wlrtop requested {verb} {app}"));
            }
            None => say(&format!("wlrtop no window {app}")),
        }
    }
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        if queue.roundtrip(&mut w).is_err() {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
impl Dispatch<wl_output::WlOutput, ()> for Wt {
    fn event(_: &mut Self, _: &wl_output::WlOutput, _: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_seat::WlSeat, ()> for Wt {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

fn main() {
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap_or_else(|| "window".into());
    let secs: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(8);
    let app_id = args.next().unwrap_or_else(|| "probe.main".into());
    let conn = Connection::connect_to_env().expect("no Wayland display");
    if mode == "sandbox" {
        sandbox_probe(&conn);
        return;
    }
    if mode == "wlrtop" {
        wlrtop_probe(&conn, secs);
        return;
    }
    if mode == "wlrcopy" {
        wlrcopy_probe(&conn);
        return;
    }
    if mode == "gamma" || mode == "gamma-short" {
        gamma_probe(&conn, mode == "gamma-short", secs);
        return;
    }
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
        inhibit_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        idle_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        asked: false,
        frac_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        pres: globals.bind(&qh, 1..=1, ()).ok(),
        text_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        ime_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        vk_mgr: globals.bind(&qh, 1..=1, ()).ok(),
        keymap: None,
        ime: None,
        ime_active: false,
        ime_serial: 0,
        list: if mode == "toplevels" { globals.bind(&qh, 1..=1, ()).ok() } else { None },
        lock: None,
        exporter: globals.bind(&qh, 1..=1, ()).ok(),
        importer: globals.bind(&qh, 1..=1, ()).ok(),
    };
    if app.shm.is_none() || app.wm_base.is_none() || app.compositor.is_none() || app.seat.is_none() {
        say("error: the compositor lacks shm, xdg_wm_base, wl_compositor or wl_seat");
        std::process::exit(2);
    }
    // the seat tells its devices once the first round trip is done
    queue.roundtrip(&mut app).unwrap();
    if mode == "locker" {
        locker(&globals, &mut queue, &mut app, &conn, secs);
        return;
    }
    let (surface, xs, top) = new_toplevel(&mut app, &qh, if mode == "foreign-import" { CHILD } else { TOP }, &app_id, None);
    if mode == "foreign-export" {
        match &app.exporter {
            Some(e) => {
                let x = e.export_toplevel(&surface, &qh, ());
                app.keep.push(Box::new(x));
            }
            None => say("error: no zxdg_exporter_v2"),
        }
    }
    if mode == "foreign-import" {
        // the child-sized buffer of this window is found by its id in `keep`
        app.keep.push(Box::new((CHILD, surface.clone())));
        match (&app.importer, std::env::var("PROBE_HANDLE")) {
            (Some(i), Ok(h)) => {
                let x = i.import_toplevel(h, &qh, ());
                x.set_parent_of(&surface);
                app.keep.push(Box::new(x));
            }
            _ => say("error: no zxdg_importer_v2 or no PROBE_HANDLE"),
        }
    }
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

/// Lock the session with a dark red surface on every monitor, stay locked for `secs`, then unlock.
fn locker(globals: &wayland_client::globals::GlobalList, queue: &mut wayland_client::EventQueue<App>, app: &mut App, conn: &Connection, secs: u64) {
    let qh = queue.handle();
    let Ok(mgr) = globals.bind::<ext_session_lock_manager_v1::ExtSessionLockManagerV1, _, _>(&qh, 1..=1, ()) else {
        say("error: no ext_session_lock_manager_v1");
        std::process::exit(2);
    };
    let outputs: Vec<wl_output::WlOutput> = globals
        .contents()
        .clone_list()
        .into_iter()
        .filter(|g| g.interface == "wl_output")
        .map(|g| globals.registry().bind(g.name, g.version.min(4), &qh, ()))
        .collect();
    let lock = mgr.lock(&qh, ());
    for o in &outputs {
        let surface = app.compositor.as_ref().unwrap().create_surface(&qh, ());
        // no commit here: the first one comes after the first ack_configure
        let ls = lock.get_lock_surface(&surface, o, &qh, surface.clone());
        app.keep.push(Box::new((surface, ls)));
    }
    app.lock = Some(lock);
    let end = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < end {
        queue.dispatch_pending(app).unwrap();
        conn.flush().unwrap();
        if let Some(guard) = conn.prepare_read() {
            use std::os::fd::AsRawFd;
            let raw = guard.connection_fd().as_raw_fd();
            let mut p = libc::pollfd { fd: raw, events: libc::POLLIN, revents: 0 };
            // SAFETY: one valid pollfd
            if unsafe { libc::poll(&mut p, 1, 50) } > 0 {
                let _ = guard.read();
            }
        }
    }
    if let Some(l) = app.lock.take() {
        l.unlock_and_destroy();
    }
    conn.flush().unwrap();
    queue.roundtrip(app).unwrap();
    say("unlocked");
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
        "inhibit" if !app.asked && app.key_serial.is_some() => {
            app.asked = true;
            match (&app.inhibit_mgr, &app.top_surface, &app.seat) {
                (Some(m), Some(s), Some(seat)) => {
                    let i = m.inhibit_shortcuts(s, seat, qh, ());
                    app.keep.push(Box::new(i));
                    say("inhibit requested");
                }
                _ => say("error: no keyboard shortcuts inhibit global"),
            }
        }
        "textinput" if !app.asked && app.key_serial.is_some() => {
            app.asked = true;
            if let (Some(m), Some(seat)) = (&app.text_mgr, &app.seat) {
                let ti = m.get_text_input(seat, qh, ());
                ti.enable();
                ti.set_content_type(zwp_text_input_v3::ContentHint::None, zwp_text_input_v3::ContentPurpose::Normal);
                ti.commit();
                app.keep.push(Box::new(ti));
                say("text input enabled");
            } else {
                say("error: no text input global");
            }
        }
        "ime" if !app.asked && app.seat.is_some() => {
            app.asked = true;
            if let (Some(m), Some(seat)) = (&app.ime_mgr, &app.seat) {
                app.ime = Some(m.get_input_method(seat, qh, ()));
                say("ime bound");
            } else {
                say("error: no input method global");
            }
        }
        "vkbd" if !app.asked && app.key_serial.is_some() && app.keymap.is_some() => {
            app.asked = true;
            if let (Some(m), Some(seat), Some((f, fd, size))) = (&app.vk_mgr, &app.seat, &app.keymap) {
                let vk = m.create_virtual_keyboard(seat, qh, ());
                vk.keymap(*f, fd.as_fd(), *size);
                vk.key(1, 30, 1);
                vk.key(2, 30, 0);
                app.keep.push(Box::new(vk));
                say("vkbd typed");
            } else {
                say("error: no virtual keyboard global");
            }
        }
        "scale" if !app.asked && app.top_surface.is_some() => {
            app.asked = true;
            match (&app.frac_mgr, &app.top_surface) {
                (Some(m), Some(s)) => {
                    let f = m.get_fractional_scale(s, qh, ());
                    app.keep.push(Box::new(f));
                }
                _ => say("error: no wp_fractional_scale_manager_v1"),
            }
        }
        "idle" if !app.asked && app.seat.is_some() => {
            app.asked = true;
            match (&app.idle_mgr, &app.seat) {
                (Some(m), Some(seat)) => {
                    let n = m.get_idle_notification(2000, seat, qh, ());
                    app.keep.push(Box::new(n));
                    say("idle requested");
                }
                _ => say("error: no ext_idle_notifier_v1"),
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
