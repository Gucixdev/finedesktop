//! The window manager half of XWayland: X11 windows become `Window`s of the workspaces like any other, except for the
//! override-redirect ones (menus, tooltips, drag icons), which place themselves and belong to no workspace.

use smithay::{
    desktop::Window,
    utils::{Logical, Rectangle},
    wayland::xwayland_shell::{XWaylandShellHandler, XWaylandShellState},
    xwayland::{
        X11Surface, X11Wm, XwmHandler,
        xwm::{Reorder, ResizeEdge, XwmId},
    },
};

use crate::Desktop;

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

    fn resize_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32, _edge: ResizeEdge) {}

    fn move_request(&mut self, _xwm: XwmId, _window: X11Surface, _button: u32) {}

    fn fullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(true);
    }

    fn unfullscreen_request(&mut self, _xwm: XwmId, window: X11Surface) {
        let _ = window.set_fullscreen(false);
    }
}
