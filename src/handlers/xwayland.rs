//! The window manager half of XWayland: X11 windows become `Window`s of the workspaces like any other, except for the
//! override-redirect ones (menus, tooltips, drag icons), which place themselves and belong to no workspace.

use smithay::{
    desktop::Window,
    utils::{Logical, Rectangle},
    wayland::selection::{
        SelectionTarget,
        data_device::{clear_data_device_selection, current_data_device_selection_userdata, request_data_device_client_selection, set_data_device_selection},
        primary_selection::{clear_primary_selection, current_primary_selection_userdata, request_primary_client_selection, set_primary_selection},
    },
    wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    xwayland::{
        X11Surface, X11Wm, XwmHandler,
        xwm::{Reorder, ResizeEdge, XwmId},
    },
};

use crate::Desktop;

impl Desktop {
    /// Start moving (`edges` None) or resizing an X11 window with the pointer. Only while a button is held: a request without
    /// one (or a late one) is ignored. A tiled window becomes floating first, or the layout would put it back.
    fn x11_grab(&mut self, window: &X11Surface, edges: Option<crate::grabs::resize_grab::ResizeEdge>) {
        use smithay::{input::pointer::{Focus, GrabStartData}, utils::SERIAL_COUNTER};
        let Some(pointer) = self.seat.get_pointer() else { return };
        let Some(button) = self.buttons_down.first().copied() else { return };
        let Some(win) = self.space.elements().find(|w| w.x11_surface() == Some(window)).cloned() else { return };
        if window.is_override_redirect() {
            return;
        }
        let id = Desktop::win_info(&win).0;
        if self.floating.insert(id) {
            self.retile();
        }
        let Some(loc) = self.space.element_location(&win) else { return };
        let size = win.geometry().size;
        let grab = crate::grabs::MoveSurfaceGrab {
            start_data: GrabStartData { focus: None, button, location: pointer.current_location() },
            window: win,
            initial_window_location: loc,
            resize: edges.map(|e| (e, Rectangle::new(loc, size))),
        };
        pointer.set_grab(self, grab, SERIAL_COUNTER.next_serial(), Focus::Clear);
    }
}

impl XWaylandShellHandler for Desktop {
    fn xwayland_shell_state(&mut self) -> &mut XWaylandShellState {
        &mut self.xwayland_shell_state
    }

    /// The window now has its surface: until here it could not be given the keyboard, and its dialogs had no parent to find.
    fn surface_associated(&mut self, _xwm: XwmId, _wl_surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface, _surface: X11Surface) {
        self.refocus();
    }
}

impl Desktop {
    /// Tell the X11 side what a Wayland client copied (`None`: nothing is selected now). The X11 programs then read it through
    /// `XwmHandler::send_selection`.
    pub fn x11_selection(&mut self, ty: SelectionTarget, mimes: Option<Vec<String>>) {
        if let Some(xwm) = self.xwm.as_mut() {
            if let Err(e) = xwm.new_selection(ty, mimes) {
                tracing::debug!("x11 selection: {e}");
            }
        }
    }

    /// A Wayland program reads what an X11 program copied.
    pub fn x11_read(&mut self, ty: SelectionTarget, mime: String, fd: std::os::fd::OwnedFd) {
        if let Some(xwm) = self.xwm.as_mut() {
            if let Err(e) = xwm.send_selection(ty, mime, fd) {
                tracing::debug!("x11 selection read: {e}");
            }
        }
    }

    /// Drop an X11 window from whatever holds it: its workspace, or the free list.
    fn forget_x11(&mut self, window: &X11Surface) {
        self.x11_free.retain(|w| w.x11_surface() != Some(window));
        for m in &mut self.mons {
            for ws in &mut m.ws {
                ws.clients.retain(|c| c.x11_surface() != Some(window));
                ws.focus = ws.focus.min(ws.clients.len().saturating_sub(1));
            }
        }
        let gone: Vec<Window> = self.space.elements().filter(|w| w.x11_surface() == Some(window)).cloned().collect();
        for w in gone {
            self.space.unmap_elem(&w);
        }
        self.refocus();
    }
}

impl XwmHandler for Desktop {
    fn xwm_state(&mut self, _xwm: XwmId) -> &mut X11Wm {
        self.xwm.as_mut().expect("the window manager is running while it sends requests")
    }

    fn new_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn new_override_redirect_window(&mut self, _xwm: XwmId, _window: X11Surface) {}

    fn map_window_request(&mut self, _xwm: XwmId, window: X11Surface) {
        if window.set_mapped(true).is_err() {
            return;
        }
        self.add_window(Window::new_x11_window(window));
    }

    fn mapped_override_redirect_window(&mut self, _xwm: XwmId, window: X11Surface) {
        let loc = window.geometry().loc;
        let win = Window::new_x11_window(window);
        self.space.map_element(win.clone(), loc, true);
        self.x11_free.push(win);
    }

    fn unmapped_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.forget_x11(&window);
    }

    fn destroyed_window(&mut self, _xwm: XwmId, window: X11Surface) {
        self.forget_x11(&window);
    }

    /// A managed window is placed by the layout, so the request is answered with what it already has; a free one
    /// (a menu) is put where it asks.
    fn configure_request(
        &mut self,
        _xwm: XwmId,
        window: X11Surface,
        x: Option<i32>,
        y: Option<i32>,
        w: Option<u32>,
        h: Option<u32>,
        _reorder: Option<Reorder>,
    ) {
        let mut geo = window.geometry();
        if window.is_override_redirect() {
            geo.loc.x = x.unwrap_or(geo.loc.x);
            geo.loc.y = y.unwrap_or(geo.loc.y);
            geo.size.w = w.map_or(geo.size.w, |w| w as i32);
            geo.size.h = h.map_or(geo.size.h, |h| h as i32);
        }
        let _ = window.configure(geo);
    }

    /// A free window moved or grew by itself: follow it.
    fn configure_notify(&mut self, _xwm: XwmId, window: X11Surface, geometry: Rectangle<i32, Logical>, _above: Option<u32>) {
        if !window.is_override_redirect() {
            return;
        }
        if let Some(w) = self.x11_free.iter().find(|w| w.x11_surface() == Some(&window)).cloned() {
            self.space.map_element(w, geometry.loc, false);
        }
    }

    /// X11 programs may read and set the selections: the X11 server has no notion of focus to hold them back with.
    fn allow_selection_access(&mut self, _xwm: XwmId, _selection: SelectionTarget) -> bool {
        true
    }

    /// An X11 program reads what a Wayland client (or the desktop itself, see `clip.rs`) holds.
    fn send_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_type: String, fd: std::os::fd::OwnedFd) {
        let seat = self.seat.clone();
        let held = match selection {
            SelectionTarget::Clipboard => current_data_device_selection_userdata(&seat).map(|h| h.clone()),
            SelectionTarget::Primary => current_primary_selection_userdata(&seat).map(|h| h.clone()),
        };
        match held {
            // the desktop holds the bytes itself
            Some(h) if !h.is_empty() => self.clip_send(&mime_type, fd, &h),
            // a Wayland client holds them (a selection that X11 owns is never asked from here)
            _ => {
                let r = match selection {
                    SelectionTarget::Clipboard => request_data_device_client_selection::<Desktop>(&seat, mime_type, fd).map_err(|e| e.to_string()),
                    SelectionTarget::Primary => request_primary_client_selection::<Desktop>(&seat, mime_type, fd).map_err(|e| e.to_string()),
                };
                if let Err(e) = r {
                    tracing::debug!("x11 read of a wayland selection: {e}");
                }
            }
        }
    }

    /// An X11 program copied: Wayland programs see a selection that the desktop serves by asking that program (held: nothing).
    fn new_selection(&mut self, _xwm: XwmId, selection: SelectionTarget, mime_types: Vec<String>) {
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        let nothing = std::sync::Arc::new(Vec::new());
        match selection {
            SelectionTarget::Clipboard => set_data_device_selection(&dh, &seat, mime_types, nothing),
            SelectionTarget::Primary => set_primary_selection(&dh, &seat, mime_types, nothing),
        }
    }

    /// An X11 program gave up its selection: clear it only if it is the one that holds it.
    fn cleared_selection(&mut self, _xwm: XwmId, selection: SelectionTarget) {
        let dh = self.display_handle.clone();
        let seat = self.seat.clone();
        match selection {
            SelectionTarget::Clipboard => {
                if current_data_device_selection_userdata(&seat).is_some_and(|h| h.is_empty()) {
                    clear_data_device_selection(&dh, &seat);
                }
            }
            SelectionTarget::Primary => {
                if current_primary_selection_userdata(&seat).is_some_and(|h| h.is_empty()) {
                    clear_primary_selection(&dh, &seat);
                }
            }
        }
    }

    /// The X server died or closed its connection. Every X11 window is gone with it: take them out of the layout, then
    /// start a new server (`components/xwayland.rs`, at most a few times a minute).
    fn disconnected(&mut self, _xwm: XwmId) {
        let mut windows: Vec<X11Surface> = self.x11_free.iter().filter_map(|w| w.x11_surface().cloned()).collect();
        for m in &self.mons {
            for ws in &m.ws {
                windows.extend(ws.clients.iter().filter_map(|c| c.x11_surface().cloned()));
            }
        }
        tracing::warn!(windows = windows.len(), "xwayland: the X server went away; its windows are closed and a new one starts");
        for w in &windows {
            self.forget_x11(w);
        }
        crate::components::xwayland::restart(self);
    }

    /// A program asks to be resized or moved by the pointer (`_NET_WM_MOVERESIZE`: GTK and Qt windows that draw their own title
    /// bar do it): the desktop takes the pointer for as long as the button is down.
    fn resize_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32, edge: ResizeEdge) {
        use crate::grabs::resize_grab::ResizeEdge as E;
        let edges = match edge {
            ResizeEdge::Top => E::TOP,
            ResizeEdge::Bottom => E::BOTTOM,
            ResizeEdge::Left => E::LEFT,
            ResizeEdge::TopLeft => E::TOP_LEFT,
            ResizeEdge::BottomLeft => E::BOTTOM_LEFT,
            ResizeEdge::Right => E::RIGHT,
            ResizeEdge::TopRight => E::TOP_RIGHT,
            ResizeEdge::BottomRight => E::BOTTOM_RIGHT,
        };
        self.x11_grab(&window, Some(edges));
    }

    fn move_request(&mut self, _xwm: XwmId, window: X11Surface, _button: u32) {
        self.x11_grab(&window, None);
    }

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(false);
    }
}
