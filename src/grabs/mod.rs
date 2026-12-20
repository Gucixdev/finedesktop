pub mod move_grab;
pub use move_grab::MoveSurfaceGrab;

pub mod resize_grab;
pub use resize_grab::ResizeSurfaceGrab;

use crate::Desktop;
use resize_grab::ResizeEdge;
use smithay::{
    desktop::Window,
    input::pointer::{Focus, GrabStartData},
    utils::{Rectangle, SERIAL_COUNTER},
};

impl Desktop {
    /// The window becomes floating (once), or the layout would put it back at the next retile.
    pub fn float_now(&mut self, win: &Window) {
        let id = Desktop::win_info(win).0;
        if self.floating.insert(id) {
            // it keeps the size it has now: the layout asks floating windows for their remembered size at every retile
            let s = win.geometry().size;
            if s.w > 0 && s.h > 0 {
                self.sizes.entry(id).or_insert((s.w, s.h));
            }
            self.retile();
        }
    }

    /// Take the pointer for a move (`edges` None) or a resize of `win`, as long as a button is down. A tiled window is floated first.
    /// For the user's own Super+drag and for the programs that ask (X11 `_NET_WM_MOVERESIZE`).
    pub fn begin_drag(&mut self, win: Window, button: u32, edges: Option<ResizeEdge>) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        self.float_now(&win);
        let Some(loc) = self.space.element_location(&win) else { return };
        let size = win.geometry().size;
        let start_data = GrabStartData { focus: None, button, location: pointer.current_location() };
        let serial = SERIAL_COUNTER.next_serial();
        if let (Some(e), Some(top)) = (edges, win.toplevel()) {
            top.with_pending_state(|st| {
                st.states.set(smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::Resizing);
            });
            top.send_pending_configure();
            let grab = ResizeSurfaceGrab::start(start_data, win, e, Rectangle::new(loc, size));
            pointer.set_grab(self, grab, serial, Focus::Clear);
            return;
        }
        let grab = MoveSurfaceGrab {
            start_data,
            window: win,
            initial_window_location: loc,
            resize: edges.map(|e| (e, Rectangle::new(loc, size))),
        };
        pointer.set_grab(self, grab, serial, Focus::Clear);
    }
}
