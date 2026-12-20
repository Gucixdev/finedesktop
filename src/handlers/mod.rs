mod compositor;
mod dmabuf;
pub use dmabuf::hook_surface;
mod layer_shell;
mod xdg_shell;
mod xwayland;
mod capture;
pub mod gamma;
pub mod screencopy;
pub mod toplevel_mgmt;
pub mod session_lock;

use crate::Desktop;

//
// Wl Seat
//

use smithay::input::dnd::{DnDGrab, DndGrabHandler, GrabType, Source};
use smithay::input::pointer::Focus;
use smithay::input::{Seat, SeatHandler, SeatState};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::Serial;
use smithay::wayland::output::OutputHandler;
use smithay::wayland::pointer_constraints::PointerConstraintsHandler;
use smithay::wayland::selection::SelectionHandler;
use smithay::wayland::selection::primary_selection::{PrimarySelectionHandler, PrimarySelectionState, set_primary_focus};
use smithay::wayland::selection::{ext_data_control, wlr_data_control};
use smithay::wayland::selection::data_device::{
    DataDeviceHandler, DataDeviceState, WaylandDndGrabHandler, set_data_device_focus,
};

impl SeatHandler for Desktop {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;

    fn seat_state(&mut self) -> &mut SeatState<Desktop> {
        &mut self.seat_state
    }

    fn cursor_image(&mut self, _seat: &Seat<Self>, image: smithay::input::pointer::CursorImageStatus) {
        self.cursor_status = image;
    }

    fn focus_changed(&mut self, seat: &Seat<Self>, focused: Option<&WlSurface>) {
        let dh = &self.display_handle;
        let client = focused.and_then(|s| dh.get_client(s.id()).ok());
        set_data_device_focus(dh, seat, client.clone());
        set_primary_focus(dh, seat, client);
    }
}

impl smithay::input::tablet::TabletSeatHandler for Desktop {
    type ToolFocus = WlSurface;
}

impl PointerConstraintsHandler for Desktop {
    /// A client that already has the pointer and the keyboard may lock it at once (Godot, games).
    fn new_constraint(&mut self, surface: &WlSurface, pointer: &smithay::input::pointer::PointerHandle<Self>) {
        self.activate_lock(surface, pointer);
    }
}

impl smithay::wayland::xdg_activation::XdgActivationHandler for Desktop {
    fn activation_state(&mut self) -> &mut smithay::wayland::xdg_activation::XdgActivationState {
        &mut self.xdg_activation_state
    }

    /// A window asks for focus (Firefox opening a link, a launcher). Only a token born from a real
    /// input serial counts, so a background program cannot take focus by asking.
    fn request_activation(
        &mut self,
        _token: smithay::wayland::xdg_activation::XdgActivationToken,
        data: smithay::wayland::xdg_activation::XdgActivationTokenData,
        surface: WlSurface,
    ) {
        if data.serial.is_some()
            && let Some(loc) = self.find_window(&surface)
        {
            self.focus_loc(loc);
        }
    }
}

//
// Wl Data Device
//

impl SelectionHandler for Desktop {
    /// what a clipboard that the desktop owns serves (see `components/clip.rs`)
    type SelectionUserData = crate::components::clip::Held;

    fn new_selection(&mut self, ty: smithay::wayland::selection::SelectionTarget, source: Option<smithay::wayland::selection::SelectionSource>, _seat: Seat<Self>) {
        // X11 programs learn of what a Wayland client copied (a selection that asks for secrecy is not shown to them)
        let mimes = source.as_ref().map(|s| s.mime_types());
        self.x11_selection(ty, mimes.filter(|m| !crate::components::clip::secret(m)));
        if ty == smithay::wayland::selection::SelectionTarget::Clipboard {
            self.clip_new(source);
        }
    }

    fn send_selection(&mut self, ty: smithay::wayland::selection::SelectionTarget, mime: String, fd: std::os::fd::OwnedFd, _seat: Seat<Self>, held: &Self::SelectionUserData) {
        if held.is_empty() {
            // a selection that an X11 program owns (it is set with nothing held): ask it
            self.x11_read(ty, mime, fd);
        } else if ty == smithay::wayland::selection::SelectionTarget::Clipboard {
            self.clip_send(&mime, fd, held);
        }
    }
}

impl PrimarySelectionHandler for Desktop {
    fn primary_selection_state(&mut self) -> &mut PrimarySelectionState {
        &mut self.primary_selection_state
    }
}

impl wlr_data_control::DataControlHandler for Desktop {
    fn data_control_state(&mut self) -> &mut wlr_data_control::DataControlState {
        &mut self.wlr_data_control_state
    }
}

impl ext_data_control::DataControlHandler for Desktop {
    fn data_control_state(&mut self) -> &mut ext_data_control::DataControlState {
        &mut self.ext_data_control_state
    }
}

impl DataDeviceHandler for Desktop {
    fn data_device_state(&mut self) -> &mut DataDeviceState {
        &mut self.data_device_state
    }
}

impl DndGrabHandler for Desktop {}
impl WaylandDndGrabHandler for Desktop {
    fn dnd_requested<S: Source>(
        &mut self,
        source: S,
        _icon: Option<WlSurface>,
        seat: Seat<Self>,
        serial: Serial,
        type_: GrabType,
    ) {
        match type_ {
            GrabType::Pointer => {
                let ptr = seat.get_pointer().unwrap();
                let start_data = ptr.grab_start_data().unwrap();

                // create a dnd grab to start the operation
                let grab = DnDGrab::new_pointer(&self.display_handle, start_data, source, seat);
                ptr.set_grab(self, grab, serial, Focus::Keep);
            }
            GrabType::Touch => {
                // finedesktop lacks touch handling
                source.cancel();
            }
        }
    }
}

//
// Wl Output & Xdg Output
//

impl OutputHandler for Desktop {}

impl smithay::wayland::idle_inhibit::IdleInhibitHandler for Desktop {
    fn inhibit(&mut self, surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) {
        self.idle_inhibitors.push(surface);
    }

    fn uninhibit(&mut self, surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) {
        self.idle_inhibitors.retain(|s| *s != surface);
    }
}

impl smithay::wayland::foreign_toplevel_list::ForeignToplevelListHandler for Desktop {
    fn foreign_toplevel_list_state(&mut self) -> &mut smithay::wayland::foreign_toplevel_list::ForeignToplevelListState {
        &mut self.foreign_list_state
    }
}

impl smithay::wayland::fractional_scale::FractionalScaleHandler for Desktop {
    /// A new surface starts with the scale of the screen that has the focus; `sync_scales` follows it from there.
    fn new_fractional_scale(&mut self, surface: smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) {
        let s = self.mons.get(self.focus_mon).map_or(1.0, |m| m.output.current_scale().fractional_scale());
        crate::state::set_surface_scale(&surface, s);
    }
}

impl smithay::wayland::text_input::TextInputActivation for Desktop {}

impl smithay::wayland::input_method::InputMethodHandler for Desktop {
    fn new_popup(&mut self, surface: smithay::wayland::input_method::PopupSurface) {
        let _ = self.popups.track_popup(smithay::desktop::PopupKind::from(surface));
    }

    fn dismiss_popup(&mut self, surface: smithay::wayland::input_method::PopupSurface) {
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = smithay::desktop::PopupManager::dismiss_popup(&parent, &smithay::desktop::PopupKind::from(surface));
        }
    }

    fn popup_repositioned(&mut self, _: smithay::wayland::input_method::PopupSurface) {}

    fn parent_geometry(&self, parent: &smithay::reexports::wayland_server::protocol::wl_surface::WlSurface) -> smithay::utils::Rectangle<i32, smithay::utils::Logical> {
        self.space
            .elements()
            .find(|w| crate::components::window::surface_of(w).as_ref() == Some(parent))
            .map(|w| w.geometry())
            .unwrap_or_default()
    }
}

impl smithay::wayland::virtual_keyboard::VirtualKeyboardHandler for Desktop {
    fn process_virtual_keyboard_event(&mut self, event: smithay::backend::input::InputEvent<smithay::wayland::virtual_keyboard::VirtualKeyboardBackend>) {
        self.process_input_event(event);
    }
}

impl smithay::wayland::idle_notify::IdleNotifierHandler for Desktop {
    fn idle_notifier_state(&mut self) -> &mut smithay::wayland::idle_notify::IdleNotifierState<Self> {
        &mut self.idle_notifier_state
    }
}

impl smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitHandler for Desktop {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState {
        &mut self.shortcuts_inhibit_state
    }

    /// Granted at once, but only while the asking surface has the keyboard (the input filter checks that), and
    /// Super+Alt+Escape always takes the keys back (`Desktop::shortcuts_escape`), so a program can never lock the user in.
    fn new_inhibitor(&mut self, inhibitor: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitor) {
        inhibitor.activate();
    }
}

impl smithay::wayland::xdg_foreign::XdgForeignHandler for Desktop {
    fn xdg_foreign_state(&mut self) -> &mut smithay::wayland::xdg_foreign::XdgForeignState {
        &mut self.xdg_foreign_state
    }
}

/// A sandbox (Flatpak, bwrap) made a socket for its programs: whatever connects there is a sandboxed client, which sees
/// fewer globals (`state::sandboxed`). The listener ends when the sandbox closes its end.
impl smithay::wayland::security_context::SecurityContextHandler for Desktop {
    fn context_created(
        &mut self,
        source: smithay::wayland::security_context::SecurityContextListenerSource,
        context: smithay::wayland::security_context::SecurityContext,
    ) {
        tracing::info!(engine = ?context.sandbox_engine, app = ?context.app_id, "a sandbox listens for its programs");
        let inserted = self.loop_handle.insert_source(source, move |stream, _, state| {
            let data = crate::state::ClientState { sandbox: Some(context.clone()), ..Default::default() };
            if let Err(e) = state.display_handle.insert_client(stream, std::sync::Arc::new(data)) {
                tracing::warn!("a sandboxed program could not connect: {e}");
            }
        });
        if let Err(e) = inserted {
            tracing::warn!("security context: {e}");
        }
    }
}

smithay::delegate_dispatch2!(Desktop);
