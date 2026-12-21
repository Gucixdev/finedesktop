use std::{ffi::OsString, sync::Arc};

use crate::components::engine::layout_engine::{Bar, Layout, Params, Rect};
use crate::config::{Action, Config, Dir, LayoutSel, WsSel};
use smithay::output::Output;

use smithay::{
    desktop::{PopupManager, Space, Window, WindowSurfaceType},
    input::{Seat, SeatState},
    reexports::{
        calloop::{EventLoop, Interest, LoopSignal, Mode, PostAction, generic::Generic},
        wayland_server::{
            Display, DisplayHandle,
            backend::{ClientData, ClientId, DisconnectReason},
            protocol::wl_surface::WlSurface,
        },
    },
    utils::{Logical, Point},
    wayland::{
        compositor::{CompositorClientState, CompositorState},
        output::OutputManagerState,
        selection::{
            data_device::DataDeviceState, ext_data_control, primary_selection::PrimarySelectionState,
            wlr_data_control,
        },
        shell::xdg::XdgShellState,
        shm::ShmState,
        socket::ListeningSocketSource,
    },
};

pub struct Workspace {
    pub clients: Vec<Window>,
    pub focus: usize,
    pub layout: Layout,
    /// a layout from a file (`layouts/NAME.layout`) in place of `layout`
    pub custom: Option<String>,
    pub params: Params,
}

impl Workspace {
    pub fn layout_name(&self) -> String {
        self.custom.clone().unwrap_or_else(|| self.layout.name().to_string())
    }
}

pub struct Mon {
    pub output: Output,
    pub ws: Vec<Workspace>,
    pub cur: usize,
    /// Tab / stack bar of the last plan for the current workspace.
    pub bar: Option<Bar>,
}

/// A window that was brought to another screen when its own was unplugged, and where it landed: when a screen of that name
/// returns, the window goes back, unless the user has moved it since.
pub struct Orphan {
    pub id: u32,
    /// the screen it came from, and its workspace there
    pub from: String,
    pub ws: usize,
    /// where the unplug put it
    pub to: String,
    pub to_ws: usize,
}

pub struct Desktop {
    pub start_time: std::time::Instant,
    pub socket_name: OsString,
    pub display_handle: DisplayHandle,

    pub space: Space<Window>,
    pub loop_signal: LoopSignal,
    pub loop_handle: smithay::reexports::calloop::LoopHandle<'static, Desktop>,
    pub drm: Option<crate::components::compositor_drm::Drm>,
    /// libinput devices that are plugged in (to apply `pointer_speed`, `natural_scroll`, `tap_to_click` when the config changes)
    /// the theme being made in the theme editor (components/panels.rs)
    pub theme_draft: Option<crate::components::panels::Draft>,
    pub input_devices: Vec<smithay::reexports::input::Device>,
    pub dmabuf_state: smithay::wayland::dmabuf::DmabufState,
    /// imports waiting for a renderer that is not in the state (the nested winit backend answers them on its next frame)
    pub dmabuf_pending: Vec<(smithay::backend::allocator::dmabuf::Dmabuf, smithay::wayland::dmabuf::ImportNotifier)>,
    pub dmabuf_global: Option<smithay::wayland::dmabuf::DmabufGlobal>,

    // Smithay State
    pub compositor_state: CompositorState,
    pub xdg_shell_state: XdgShellState,
    pub xdg_decoration_state: smithay::wayland::shell::xdg::decoration::XdgDecorationState,
    pub layer_shell_state: smithay::wayland::shell::wlr_layer::WlrLayerShellState,
    /// layer surface (launcher) that holds the keyboard until it goes away
    pub layer_focus: Option<WlSurface>,
    pub shm_state: ShmState,
    pub output_manager_state: OutputManagerState,
    pub seat_state: SeatState<Desktop>,
    pub data_device_state: DataDeviceState,
    /// middle-click paste of whatever is selected
    pub primary_selection_state: PrimarySelectionState,
    /// wl-copy / wl-paste / cliphist talk to the clipboard through these
    pub wlr_data_control_state: wlr_data_control::DataControlState,
    pub ext_data_control_state: ext_data_control::DataControlState,
    pub popups: PopupManager,

    pub seat: Seat<Self>,

    pub config: Config,
    pub mons: Vec<Mon>,
    pub focus_mon: usize,
    pub pointer_loc: Point<f64, Logical>,
    /// set while the pointer itself moves focus (focus_follows_mouse), so `mouse_follows_focus` does not fight it
    pub hovering: bool,

    /// `finedesktop ctl subscribe` clients: every event is written to them as one line
    pub bus: crate::flows::bus::Bus,
    pub life: crate::flows::lifecycle::Lifecycle,
    pub tags: crate::flows::tags::Tags,
    /// active mode and the config it replaced (restored on `mode off`)
    pub mode: Option<(String, Box<Config>, String)>,
    pub widgets: crate::components::widgets::Widgets,
    pub engine: crate::engine_host::EngineHost,
    /// the layouts that are files, watched
    pub layouts: crate::components::layoutfile::Layouts,
    /// the last complaint about a layout file, so a formula that fails at every retile is told once
    pub layout_err: String,
    pub menu: Option<crate::components::menu::Menu>,
    /// the navigation key held in the menu (repeated by `menu_hold_step`)
    pub menu_hold: Option<crate::components::menu::Hold>,
    /// something a bar shows changed; the `bar` event goes out on the next frame
    pub bar_dirty: bool,
    /// the DRM backend drew in this turn of the loop (so the turn needs no draw of its own, components/compositor_drm.rs)
    pub drawn: bool,
    /// a spring is still moving: draw again even when the last frame looked the same
    pub animating: bool,
    /// the last keyboard or pointer input, and which idle actions have fired since (components/sessions.rs)
    pub last_input: std::time::Instant,
    pub idle_done: u8,
    /// surfaces that asked not to be idled out (a video player, a browser playing video): zwp_idle_inhibit_v1
    pub idle_inhibitors: Vec<smithay::reexports::wayland_server::protocol::wl_surface::WlSurface>,
    pub idle_inhibit_state: smithay::wayland::idle_inhibit::IdleInhibitManagerState,
    // protocols that games, Godot and Firefox look for; each one only needs its global alive
    pub viewporter_state: smithay::wayland::viewporter::ViewporterState,
    pub single_pixel_state: smithay::wayland::single_pixel_buffer::SinglePixelBufferState,
    pub relative_pointer_state: smithay::wayland::relative_pointer::RelativePointerManagerState,
    pub pointer_constraints_state: smithay::wayland::pointer_constraints::PointerConstraintsState,
    pub xdg_activation_state: smithay::wayland::xdg_activation::XdgActivationState,
    pub cursor_shape_state: smithay::wayland::cursor_shape::CursorShapeManagerState,
    /// what the client under the pointer asked the cursor to look like (cursor-shape, wl_pointer.set_cursor)
    pub cursor_status: smithay::input::pointer::CursorImageStatus,
    /// keys were typed since the pointer last moved (`hide_cursor_typing`)
    pub cursor_typing: bool,
    /// X11 programs (components/xwayland.rs): its window manager once the server is ready, the `DISPLAY` it listens on
    pub xwayland_shell_state: smithay::wayland::xwayland_shell::XWaylandShellState,
    pub xwm: Option<smithay::xwayland::X11Wm>,
    /// the event source of the running X server (removed when it is replaced) and when it was started, for the restart limit
    pub xwayland_source: Option<smithay::reexports::calloop::RegistrationToken>,
    pub xwayland_starts: Vec<std::time::Instant>,
    /// X11 windows that no workspace owns (menus, tooltips: override-redirect), drawn where they put themselves
    pub x11_free: Vec<smithay::desktop::Window>,
    /// screen capture by other programs (handlers/capture.rs): the globals, the open sessions, the frames waiting for the next draw
    pub image_capture_source: smithay::wayland::image_capture_source::ImageCaptureSourceState,
    pub output_capture_source: smithay::wayland::image_capture_source::OutputCaptureSourceState,
    pub image_copy_capture: smithay::wayland::image_copy_capture::ImageCopyCaptureState,
    /// ext-session-lock: a locker program (swaylock-style) owns the screen; `None` while the session is open
    pub session_lock_state: smithay::wayland::session_lock::SessionLockManagerState,
    /// ext-idle-notify: programs that want to hear "the user has been away for N seconds" (a screen dimmer, a status daemon)
    pub idle_notifier_state: smithay::wayland::idle_notify::IdleNotifierState<Desktop>,
    /// keyboard-shortcuts-inhibit: a game or a remote desktop asks for keys the desktop would keep for itself
    pub shortcuts_inhibit_state: smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState,
    /// ext-foreign-toplevel-list: every window of the desktop, for panels, task switchers and agents (kept in step by `diff_events`)
    pub foreign_list_state: smithay::wayland::foreign_toplevel_list::ForeignToplevelListState,
    pub foreign: std::collections::HashMap<u32, smithay::wayland::foreign_toplevel_list::ForeignToplevelHandle>,
    /// text-input-v3, input-method-v2 and virtual-keyboard: the three globals an IME or an on-screen keyboard needs
    pub text_input_state: smithay::wayland::text_input::TextInputManagerState,
    pub input_method_state: smithay::wayland::input_method::InputMethodManagerState,
    pub virtual_keyboard_state: smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState,
    /// wp-fractional-scale-v1: each window is told the scale of the screen it is on
    pub fractional_scale_state: smithay::wayland::fractional_scale::FractionalScaleManagerState,
    /// xdg-foreign: a window of one client names another client's window as its parent (portal dialogs of Firefox, Godot)
    pub xdg_foreign_state: smithay::wayland::xdg_foreign::XdgForeignState,
    /// wlr-gamma-control: the ramp (red, green, blue one after the other) a client set for each screen, by output name
    pub gamma_client: std::collections::HashMap<String, Vec<u16>>,
    /// the live control of each screen (one at a time)
    pub gamma_claim: std::collections::HashMap<String, smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_v1::ZwlrGammaControlV1>,
    pub sess_lock: Option<crate::handlers::session_lock::SessLock>,
    pub copy_sessions: Vec<smithay::wayland::image_copy_capture::Session>,
    /// wlr-screencopy frames that have a buffer and wait for the next draw of their screen
    pub wlr_frames: Vec<crate::handlers::screencopy::Pending>,
    /// the pointer buttons that are down now (a program that asks to be moved is believed only while one is)
    pub buttons_down: Vec<u32>,
    /// windows that wait for their screen to come back
    pub orphans: Vec<Orphan>,
    /// wlr-foreign-toplevel-management: the programs that listen
    pub toplevel_mgrs: Vec<crate::handlers::toplevel_mgmt::Mgr>,
    pub security_context: smithay::wayland::security_context::SecurityContextState,
    pub copy_frames: Vec<(smithay::output::Output, smithay::wayland::image_copy_capture::Frame)>,
    /// the bar program: running, and painting in our place (components/barproc.rs)
    pub barsup: crate::components::barproc::Supervisor,
    pub launchsup: crate::components::launchproc::Supervisor,
    pub desksup: crate::components::deskproc::Supervisor,
    pub setsup: crate::components::setproc::Supervisor,
    /// the login panel, while it covers the desktop
    pub login: Option<crate::components::qlogin::Login>,
    /// `ctl set KEY VALUE` without `-s`: values in force that the config files do not hold (gone at the next reload)
    pub runtime_set: Vec<(String, String)>,
    /// windows already announced: id -> (app_id, title)
    pub known: std::collections::HashMap<u32, (String, String)>,
    pub last_focus: Option<u32>,
    /// the keyboard layout each window last had (`kb_per_window`)
    pub kb_layouts: std::collections::HashMap<u32, usize>,
    pub clip: crate::components::clip::Clip,
    pub presentation_state: Option<smithay::wayland::presentation::PresentationState>,
    /// the window focused now and the one before it (`focus last`)
    pub last_win: Option<Window>,
    pub prev_win: Option<Window>,
    pub welcome: crate::components::welcome::Welcome,
    pub capture: crate::components::capture::Capture,
    pub notes: crate::components::notification::notts::Notes,
    /// the wallpaper `swaybg` was last started for (None: not yet applied)
    pub wallpaper_shown: Option<String>,
    pub fx: crate::components::fx::Fx,
    /// windows the rules have been applied to
    pub ruled: std::collections::HashSet<u32>,
    /// `ctl open` requests waiting for their window (components/window.rs)
    pub opens: Vec<crate::components::window::Open>,
    /// dialogs already centred over their parent (components/window.rs)
    pub placed: std::collections::HashSet<u32>,
    /// windows a rule or `ctl win ID float` took out of the layout, and the size a rule gave some of them
    pub floating: std::collections::HashSet<u32>,
    pub sizes: std::collections::HashMap<u32, (i32, i32)>,
    /// where a rule's `area=` put a window, from the top left of its monitor (used once, when the window is first mapped)
    pub corners: std::collections::HashMap<u32, (i32, i32)>,
    /// places saved for apps that were started again after a restart (components/restore.rs)
    pub pending: Vec<crate::components::restore::Row>,
    pub low_warned: bool,
    /// custom tab labels by window id (`ctl name`)
    pub names: std::collections::HashMap<u32, String>,
    /// None: the panels show on empty workspaces; Some: forced on or off with `welcome`
    pub panel_show: Option<bool>,
    pub bar_cache: std::collections::HashMap<String, (u64, smithay::backend::renderer::element::memory::MemoryRenderBuffer)>,
    pub solid_ids: std::collections::HashMap<(String, usize), smithay::backend::renderer::element::Id>,
}

impl Desktop {
    pub fn new(event_loop: &mut EventLoop<'static, Self>, display: Display<Self>) -> Self {
        let start_time = std::time::Instant::now();

        let dh = display.handle();

        // Here we initialize implementations of some wayland protocols
        // Some of them require us to implement traits on the Desktop state,
        // you can find those implementations in the `crate::handlers` module

        // Initialize protocols needed for displaying windows
        let compositor_state = CompositorState::new::<Self>(&dh);
        let xdg_shell_state = XdgShellState::new::<Self>(&dh);
        let xdg_decoration_state = smithay::wayland::shell::xdg::decoration::XdgDecorationState::new::<Self>(&dh);
        let idle_inhibit_state = smithay::wayland::idle_inhibit::IdleInhibitManagerState::new::<Self>(&dh);
        let viewporter_state = smithay::wayland::viewporter::ViewporterState::new::<Self>(&dh);
        let single_pixel_state = smithay::wayland::single_pixel_buffer::SinglePixelBufferState::new::<Self>(&dh);
        let relative_pointer_state = smithay::wayland::relative_pointer::RelativePointerManagerState::new::<Self>(&dh);
        let pointer_constraints_state = smithay::wayland::pointer_constraints::PointerConstraintsState::new::<Self>(&dh);
        let xdg_activation_state = smithay::wayland::xdg_activation::XdgActivationState::new::<Self>(&dh);
        let xwayland_shell_state = smithay::wayland::xwayland_shell::XWaylandShellState::new::<Self>(&dh);
        let cursor_shape_state = smithay::wayland::cursor_shape::CursorShapeManagerState::new::<Self>(&dh);
        let layer_shell_state = smithay::wayland::shell::wlr_layer::WlrLayerShellState::new_with_filter::<Self, _>(&dh, |c| !sandboxed(c));
        let shm_state = ShmState::new::<Self>(&dh, vec![]);
        let popups = PopupManager::default();

        let output_manager_state = OutputManagerState::new_with_xdg_output::<Self>(&dh);

        // Data device is responsible for clipboard and drag-and-drop
        let data_device_state = DataDeviceState::new::<Self>(&dh);
        let primary_selection_state = PrimarySelectionState::new::<Self>(&dh);
        let wlr_data_control_state =
            wlr_data_control::DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |c| !sandboxed(c));
        let ext_data_control_state =
            ext_data_control::DataControlState::new::<Self, _>(&dh, Some(&primary_selection_state), |c| !sandboxed(c));

        // A seat is a group of keyboards, pointer and touch devices.
        // A seat typically has a pointer and maintains a keyboard focus and a pointer focus.
        let mut seat_state = SeatState::new();
        let mut seat: Seat<Self> = seat_state.new_wl_seat(&dh, "winit");

        // Notify clients that we have a keyboard, for the sake of the example we assume that keyboard is always present.
        // You may want to track keyboard hot-plug in real compositor.
        let config = Config::load();
        // hidden from every client when `screencopy = off` (the globals exist, the filter shows them to nobody)
        let screencopy = config.screencopy;
        let idle_notifier_state = smithay::wayland::idle_notify::IdleNotifierState::new(&dh, event_loop.handle());
        let shortcuts_inhibit_state = smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitState::new::<Self>(&dh);
        let foreign_list_state = smithay::wayland::foreign_toplevel_list::ForeignToplevelListState::new_with_filter::<Self>(&dh, |c| !sandboxed(c));
        let im = config.input_methods;
        let text_input_state = smithay::wayland::text_input::TextInputManagerState::new::<Self>(&dh);
        let input_method_state = smithay::wayland::input_method::InputMethodManagerState::new::<Self, _>(&dh, move |c| im && !sandboxed(c));
        let virtual_keyboard_state = smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState::new::<Self, _>(&dh, move |c| im && !sandboxed(c));
        let fractional_scale_state = smithay::wayland::fractional_scale::FractionalScaleManagerState::new::<Self>(&dh);
        let xdg_foreign_state = smithay::wayland::xdg_foreign::XdgForeignState::new::<Self>(&dh);
        let _ = dh.create_global::<Self, smithay::reexports::wayland_protocols_wlr::gamma_control::v1::server::zwlr_gamma_control_manager_v1::ZwlrGammaControlManagerV1, ()>(1, ());
        let session_lock_state = smithay::wayland::session_lock::SessionLockManagerState::new::<Self, _>(&dh, |c| !sandboxed(c));
        let security_context = smithay::wayland::security_context::SecurityContextState::new::<Self, _>(&dh, |c| !sandboxed(c));
        let _ = dh.create_global::<Self, smithay::reexports::wayland_protocols_wlr::foreign_toplevel::v1::server::zwlr_foreign_toplevel_manager_v1::ZwlrForeignToplevelManagerV1, ()>(3, ());
        let image_capture_source = smithay::wayland::image_capture_source::ImageCaptureSourceState::new();
        let output_capture_source =
            smithay::wayland::image_capture_source::OutputCaptureSourceState::new_with_filter::<Self, _>(&dh, move |c| screencopy && !sandboxed(c));
        let _ = dh.create_global::<Self, smithay::reexports::wayland_protocols_wlr::screencopy::v1::server::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1, bool>(3, screencopy);
        let image_copy_capture = smithay::wayland::image_copy_capture::ImageCopyCaptureState::new_with_filter::<Self, _>(&dh, move |c| screencopy && !sandboxed(c));
        seat.add_keyboard(Self::xkb(&config), config.kb_repeat_delay, config.kb_repeat_rate).unwrap();

        // Notify clients that we have a pointer (mouse)
        // Here we assume that there is always pointer plugged in
        seat.add_pointer();

        // A space represents a two-dimensional plane. Windows and Outputs can be mapped onto it.
        //
        // Windows get a position and stacking order through mapping.
        // Outputs become views of a part of the Space and can be rendered via Space::render_output.
        let space = Space::default();

        // Setup a wayland socket that will be used to accept clients
        let socket_name = Self::init_wayland_listener(display, event_loop);

        // Get the loop signal, used to stop the event loop
        let loop_signal = event_loop.get_signal();

        Self {
            start_time,
            display_handle: dh,

            space,
            loop_signal,
            loop_handle: event_loop.handle(),
            drm: None,
            dmabuf_state: smithay::wayland::dmabuf::DmabufState::new(),
            dmabuf_global: None,
            dmabuf_pending: Vec::new(),
            socket_name,

            compositor_state,
            xdg_shell_state,
            xdg_decoration_state,
            layer_shell_state,
            layer_focus: None,
            shm_state,
            output_manager_state,
            seat_state,
            data_device_state,
            primary_selection_state,
            wlr_data_control_state,
            ext_data_control_state,
            popups,
            seat,
            config,
            mons: Vec::new(),
            focus_mon: 0,
            pointer_loc: (0.0, 0.0).into(),
            hovering: false,
            bus: Default::default(),
            life: Default::default(),
            tags: Default::default(),
            mode: None,
            widgets: crate::components::widgets::Widgets::start(),
            engine: Default::default(),
            layouts: {
                let mut l = crate::components::layoutfile::Layouts::new(crate::config::config_dir().map(|d| d.join("layouts")));
                for (n, e) in l.scan().errors {
                    tracing::warn!("layout {n}: {e}");
                }
                l
            },
            layout_err: String::new(),
            menu: None,
            menu_hold: None,
            theme_draft: None,
            input_devices: Vec::new(),
            bar_dirty: true,
            drawn: false,
            animating: false,
            last_input: std::time::Instant::now(),
            idle_done: 0,
            idle_inhibitors: Vec::new(),
            idle_inhibit_state,
            viewporter_state,
            single_pixel_state,
            relative_pointer_state,
            pointer_constraints_state,
            xdg_activation_state,
            cursor_shape_state,
            cursor_status: smithay::input::pointer::CursorImageStatus::default_named(),
            cursor_typing: false,
            xwayland_shell_state,
            xwm: None,
            xwayland_source: None,
            xwayland_starts: Vec::new(),
            x11_free: Vec::new(),
            image_capture_source,
            output_capture_source,
            image_copy_capture,
            session_lock_state,
            idle_notifier_state,
            shortcuts_inhibit_state,
            foreign_list_state,
            foreign: Default::default(),
            text_input_state,
            input_method_state,
            virtual_keyboard_state,
            fractional_scale_state,
            xdg_foreign_state,
            gamma_client: Default::default(),
            gamma_claim: Default::default(),
            sess_lock: None,
            copy_sessions: Vec::new(),
            buttons_down: Vec::new(),
            orphans: Vec::new(),
            toplevel_mgrs: Vec::new(),
            security_context,
            copy_frames: Vec::new(),
            wlr_frames: Vec::new(),
            barsup: Default::default(),
            launchsup: Default::default(),
            desksup: Default::default(),
            setsup: Default::default(),
            login: None,
            runtime_set: Vec::new(),
            known: Default::default(),
            last_focus: None,
            kb_layouts: Default::default(),
            clip: Default::default(),
            presentation_state: None,
            last_win: None,
            prev_win: None,
            welcome: Default::default(),
            capture: Default::default(),
            notes: crate::components::notification::notts::Notes::load(crate::components::notification::notts::state_dir()),
            wallpaper_shown: None,
            fx: Default::default(),
            ruled: Default::default(),
            opens: Vec::new(),
            placed: Default::default(),
            floating: Default::default(),
            sizes: Default::default(),
            corners: Default::default(),
            pending: Vec::new(),
            low_warned: false,
            names: Default::default(),
            panel_show: None,
            bar_cache: Default::default(),
            solid_ids: Default::default(),
        }
    }

    fn init_wayland_listener(display: Display<Desktop>, event_loop: &mut EventLoop<Self>) -> OsString {
        // Creates a new listening socket, automatically choosing the next available `wayland` socket name.
        let listening_socket = ListeningSocketSource::new_auto().unwrap();

        // Get the name of the listening socket.
        // Clients will connect to this socket.
        let socket_name = listening_socket.socket_name().to_os_string();

        let loop_handle = event_loop.handle();

        loop_handle
            .insert_source(listening_socket, move |client_stream, _, state| {
                // Inside the callback, you should insert the client into the display.
                //
                // You may also associate some data with the client when inserting the client.
                state
                    .display_handle
                    .insert_client(client_stream, Arc::new(ClientState::default()))
                    .unwrap();
            })
            .expect("Failed to init the wayland event source.");

        // You also need to add the display itself to the event loop, so that client events will be processed by wayland-server.
        loop_handle
            .insert_source(
                Generic::new(display, Interest::READ, Mode::Level),
                |_, display, state| {
                    // Safety: we don't drop the display
                    unsafe {
                        display.get_mut().dispatch_clients(state).unwrap();
                    }
                    Ok(PostAction::Continue)
                },
            )
            .unwrap();

        socket_name
    }

    pub fn surface_under(&self, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        use smithay::wayland::shell::wlr_layer::Layer;
        // a locked session shows the locker's surface and nothing else
        if let Some(l) = &self.sess_lock {
            return l.surface_at(self, pos).map(|(s, loc)| (s, loc.to_f64()));
        }
        if let Some(h) = self.layer_surface_under(pos, [Layer::Overlay, Layer::Top]) {
            return Some(h);
        }
        let win = self.space.element_under(pos).and_then(|(window, location)| {
            window
                .surface_under(pos - location.to_f64(), WindowSurfaceType::ALL)
                .map(|(s, p)| (s, (p + location).to_f64()))
        });
        win.or_else(|| self.layer_surface_under(pos, [Layer::Bottom, Layer::Background]))
    }
}

/// The preferred scale of a surface and of its sub-surfaces.
pub fn set_surface_scale(surface: &WlSurface, scale: f64) {
    use smithay::wayland::compositor::{TraversalAction, send_surface_state, with_surface_tree_downward};
    with_surface_tree_downward(
        surface,
        (),
        |_, _, _| TraversalAction::DoChildren(()),
        |s, states, _| {
            send_surface_state(s, states, scale.ceil() as i32, smithay::utils::Transform::Normal);
            smithay::wayland::fractional_scale::with_fractional_scale(states, |f| f.set_preferred_scale(scale));
        },
        |_, _, _| true,
    );
}

/// Data associated with a wayland client that connects to Desktop.
/// One instance of this type per client.
#[derive(Default)]
pub struct ClientState {
    pub compositor_state: CompositorClientState,
    /// set for a client that came in through a `wp_security_context` socket (a Flatpak app): it sees fewer globals
    pub sandbox: Option<smithay::wayland::security_context::SecurityContext>,
}

/// Is this client in a sandbox (connected through a security context)? Sandboxed clients do not see the globals that
/// read other programs or drive the machine: screen capture, gamma, virtual keyboards, input methods, the session
/// lock, clipboard managers, the window list, layer surfaces, and the security-context manager itself.
pub fn sandboxed(client: &smithay::reexports::wayland_server::Client) -> bool {
    client.get_data::<ClientState>().is_some_and(|s| s.sandbox.is_some())
}

impl ClientData for ClientState {
    fn initialized(&self, _client_id: ClientId) {}
    fn disconnected(&self, _client_id: ClientId, _reason: DisconnectReason) {}
}


/// Where a window lives: (monitor, workspace, index in the workspace's client list).
pub type Loc = (usize, usize, usize);

impl Desktop {
    pub fn new_workspace(&self) -> Workspace {
        let c = &self.config;
        Workspace {
            clients: Vec::new(),
            focus: 0,
            layout: c.layout,
            custom: c.layout_file.clone(),
            params: Params { nmaster: c.nmaster, mfact: c.mfact, gap: c.gap, bar_h: c.tab_bar_height() },
        }
    }

    /// Every layout there is: the built-in ones, then the files that load.
    pub fn layout_names(&self) -> Vec<String> {
        Layout::ALL.iter().map(|l| l.name().to_string()).chain(self.layouts.names()).collect()
    }

    /// The layout after (or before) `now` in `layout_names`.
    pub fn layout_step(&self, now: &str, forward: bool) -> String {
        let all = self.layout_names();
        let i = all.iter().position(|n| n == now).unwrap_or(0);
        all[if forward { (i + 1) % all.len() } else { (i + all.len() - 1) % all.len() }].clone()
    }

    /// Put layout `name` (built-in or a file) on workspace `cur` of monitor `mi`.
    pub fn set_layout(&mut self, mi: usize, cur: usize, name: &str) -> Result<(), String> {
        let ws = &mut self.mons[mi].ws[cur];
        if let Some(l) = Layout::from_name(name) {
            ws.layout = l;
            ws.custom = None;
        } else if self.layouts.get(name).is_some() {
            ws.custom = Some(name.to_string());
        } else {
            return Err(match self.layouts.error(name) {
                Some(e) => format!("error: layout {name}: {e}"),
                None => format!("error: unknown layout {name:?} (ctl layouts; a file goes in the layouts folder of the config)"),
            });
        }
        let out = self.mons[mi].output.name();
        self.refocus();
        self.emit(crate::components::hooks::Event::layout(&out, name));
        Ok(())
    }

    /// Once a second, and `ctl layout reload`: read the layouts folder again. What changed is returned, errors as text
    /// (they are also shown as a notification). A layout that is in use and changed is applied at once.
    pub fn layouts_tick(&mut self) -> Vec<String> {
        let rep = self.layouts.scan();
        if rep.changed.is_empty() {
            return Vec::new();
        }
        let mut said: Vec<String> = Vec::new();
        for (n, e) in &rep.errors {
            tracing::warn!("layout {n}: {e}");
            self.notify_cmd(&format!("layout {n}: {e}"));
            said.push(format!("error: layout {n}: {e}"));
        }
        let used = self.mons.iter().flat_map(|m| m.ws.iter()).any(|w| w.custom.as_ref().is_some_and(|c| rep.changed.contains(c)));
        if used {
            self.layout_err.clear();
            self.retile();
        }
        if said.is_empty() {
            said.push(format!("ok: changed {}", rep.changed.join(" ")));
        }
        said
    }

    /// Register an output: map it right of the existing ones and give it its workspaces.
    pub fn add_output(&mut self, output: Output) {
        let x: i32 = self.mons.iter().filter_map(|m| self.space.output_geometry(&m.output)).map(|g| g.size.w).sum();
        let at = self.config.outputs.iter().find(|o| o.name == output.name()).and_then(|o| o.pos).unwrap_or((x, 0));
        self.space.map_output(&output, at);
        // the space keeps its own idea of the place: what the clients (grim, popups, xdg-output) are told is the output's state
        output.change_current_state(None, None, None, Some(at.into()));
        let ws = (0..self.config.workspaces).map(|_| self.new_workspace()).collect();
        let name = output.name();
        self.mons.push(Mon { output, ws, cur: 0, bar: None });
        self.return_orphans(&name);
    }

    /// A screen came back: the windows that left it when it was unplugged go home (to the same workspace number), unless the
    /// user has moved them since (then they are not where the unplug left them, and stay where they are).
    fn return_orphans(&mut self, name: &str) {
        let (back, rest): (Vec<Orphan>, Vec<Orphan>) = std::mem::take(&mut self.orphans).into_iter().partition(|o| o.from == name);
        self.orphans = rest;
        let Some(new) = self.mons.iter().position(|m| m.output.name() == name) else { return };
        let mut moved = false;
        for o in back {
            let Some(src) = self.mons.iter().position(|m| m.output.name() == o.to) else { continue };
            let Some(ws) = self.mons[src].ws.get_mut(o.to_ws) else { continue };
            let Some(pos) = ws.clients.iter().position(|c| Desktop::win_info(c).0 == o.id) else { continue };
            let w = ws.clients.remove(pos);
            ws.focus = ws.focus.min(ws.clients.len().saturating_sub(1));
            // a floating window keeps its place on the screen it was brought to: put it on this one
            if self.floating.contains(&o.id)
                && let Some(a) = self.usable_area(new)
            {
                self.space.map_element(w.clone(), (a.x + 40, a.y + 40), false);
            }
            let k = o.ws.min(self.mons[new].ws.len() - 1);
            self.mons[new].ws[k].clients.push(w);
            moved = true;
        }
        if moved {
            self.bar_dirty = true;
            self.refocus();
        }
    }

    /// An output went away (a screen unplugged): its windows go to the same workspace number of a neighbouring screen, its
    /// layer surfaces are told to close. The last output is never removed. Returns whether it was removed.
    pub fn remove_output(&mut self, output: &Output) -> bool {
        let Some(mi) = self.mon_by_output(output) else { return false };
        if self.mons.len() < 2 {
            return false;
        }
        for l in smithay::desktop::layer_map_for_output(output).layers() {
            l.layer_surface().send_close();
        }
        let gone = self.mons.remove(mi);
        let gone_name = gone.output.name();
        self.space.unmap_output(output);
        let to = mi.saturating_sub(1).min(self.mons.len() - 1);
        if self.focus_mon == mi {
            self.focus_mon = to;
        } else if self.focus_mon > mi {
            self.focus_mon -= 1;
        }
        let area = self.usable_area(to);
        let mut moved = Vec::new();
        for (wi, ws) in gone.ws.into_iter().enumerate() {
            moved.extend(ws.clients.into_iter().map(|w| (wi, w)));
        }
        for (wi, w) in moved {
            // a window that stood on the screen that left has no place now: bring it in
            let lost = self.space.element_geometry(&w).is_some_and(|g| !self.mons.iter().any(|m| self.space.output_geometry(&m.output).is_some_and(|o| o.overlaps(g))));
            if lost && let Some(a) = &area {
                self.space.map_element(w.clone(), (a.x + 40, a.y + 40), false);
            }
            let k = wi.min(self.mons[to].ws.len() - 1);
            let id = Desktop::win_info(&w).0;
            self.orphans.retain(|o| o.id != id);
            if self.orphans.len() >= 256 {
                self.orphans.remove(0);
            }
            self.orphans.push(Orphan { id, from: gone_name.clone(), ws: wi, to: self.mons[to].output.name(), to_ws: k });
            self.mons[to].ws[k].clients.push(w);
        }
        if !self.mons.iter().any(|m| self.space.output_geometry(&m.output).is_some_and(|g| g.to_f64().contains(self.pointer_loc))) {
            if let Some(g) = self.space.output_geometry(&self.mons[to].output) {
                self.pointer_loc = ((g.loc.x + g.size.w / 2) as f64, (g.loc.y + g.size.h / 2) as f64).into();
            }
        }
        self.retile();
        self.refocus();
        self.bar_dirty = true;
        true
    }

    pub fn mon_by_output(&self, o: &Output) -> Option<usize> {
        self.mons.iter().position(|m| m.output == *o)
    }

    pub fn find_window(&self, surface: &WlSurface) -> Option<Loc> {
        for (mi, m) in self.mons.iter().enumerate() {
            for (wi, w) in m.ws.iter().enumerate() {
                if let Some(ci) = w.clients.iter().position(|c| crate::components::window::surface_of(c).as_ref() == Some(surface)) {
                    return Some((mi, wi, ci));
                }
            }
        }
        None
    }

    pub fn window_at(&self, loc: Loc) -> Option<&Window> {
        self.mons.get(loc.0)?.ws.get(loc.1)?.clients.get(loc.2)
    }

    /// Focused window of the focused monitor's current workspace.
    pub fn focused(&self) -> Option<(Loc, &Window)> {
        let m = self.mons.get(self.focus_mon)?;
        let ws = &m.ws[m.cur];
        let w = ws.clients.get(ws.focus)?;
        Some(((self.focus_mon, m.cur, ws.focus), w))
    }

    /// Output area minus layer-shell exclusive zones (bars), in global coordinates.
    pub fn usable_area(&self, mi: usize) -> Option<Rect> {
        let output = &self.mons.get(mi)?.output;
        let geo = self.space.output_geometry(output)?;
        // the zone is cached from the last arrange(): redo it so a resized output is not tiled at its old size
        let mut map = smithay::desktop::layer_map_for_output(output);
        map.arrange();
        let zone = map.non_exclusive_zone();
        drop(map);
        let mut r = Rect { x: geo.loc.x + zone.loc.x, y: geo.loc.y + zone.loc.y, w: zone.size.w, h: zone.size.h };
        // the status bar is ours, not a layer surface: take its row off the top or bottom
        let bh = self.config.bar_height();
        match self.config.bar {
            crate::config::BarPos::Top => {
                r.y += bh;
                r.h -= bh;
            }
            crate::config::BarPos::Bottom => r.h -= bh,
            crate::config::BarPos::Off => {}
        }
        Some(r)
    }

    /// Tell the widget worker what the config wants (segments, interval, on/off) and redraw the bar.
    pub fn apply_widget_state(&mut self) {
        self.reload_panels();
        self.widgets.configure(&self.config);
        self.bar_dirty = true;
        self.retile();
    }

    /// Drop dead windows, run the layout engine on every monitor and apply the plans.
    pub fn retile(&mut self) {
        use smithay::utils::IsAlive;
        for mi in 0..self.mons.len() {
            for ws in &mut self.mons[mi].ws {
                let focused = ws.clients.get(ws.focus).cloned();
                ws.clients.retain(|w| w.alive());
                ws.focus = focused
                    .and_then(|f| ws.clients.iter().position(|c| *c == f))
                    .unwrap_or(ws.focus.min(ws.clients.len().saturating_sub(1)));
            }
            let Some(area) = self.usable_area(mi) else { continue };
            let cur = self.mons[mi].cur;
            // hide the other workspaces
            let hidden: Vec<Window> = self.mons[mi]
                .ws
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != cur)
                .flat_map(|(_, w)| w.clients.clone())
                .collect();
            for w in hidden {
                self.space.unmap_elem(&w);
            }
            let ws = &self.mons[mi].ws[cur];
            let clients = ws.clients.clone();
            let focus = ws.focus;
            // dialogs (a window with a parent, or one that cannot be resized) float over their parent and take no tile
            let dialog: Vec<bool> = clients.iter().map(|w| self.is_floating(w)).collect();
            let tiled: Vec<Window> = clients.iter().zip(&dialog).filter(|(_, d)| !**d).map(|(w, _)| w.clone()).collect();
            // while a dialog has the focus, the layout keeps showing its parent
            let anchor = clients.get(focus).map(|f| if dialog[focus] { crate::components::window::parent_of(f, &clients).unwrap_or_else(|| f.clone()) } else { f.clone() });
            let tfocus = anchor.and_then(|a| tiled.iter().position(|w| *w == a)).unwrap_or(0);
            let (lay, custom, prm) = (ws.layout, ws.custom.clone(), ws.params);
            let plan = match custom.as_deref() {
                // a layout from a file; a formula that fails, or a file that is gone, shows `tile` for this call
                Some(name) => match self.layouts.get(name).map(|p| p.arrange(area, tiled.len(), tfocus, &prm, mi, cur)) {
                    Some(Ok(p)) => p,
                    other => {
                        let msg = match other {
                            Some(Err(e)) => format!("layout {name}: {e}"),
                            _ => format!("layout {name}: no such file (ctl layouts)"),
                        };
                        if self.layout_err != msg {
                            tracing::warn!("{msg}; showing tile");
                            self.layout_err = msg;
                        }
                        self.engine.arrange(Layout::Tile, area, tiled.len(), tfocus, &prm)
                    }
                },
                None => self.engine.arrange(lay, area, tiled.len(), tfocus, &prm),
            };
            self.mons[mi].bar = plan.bar;
            let mut slots = plan.slots.into_iter();
            for (ci, win) in clients.into_iter().enumerate() {
                let active = mi == self.focus_mon && ci == focus;
                win.set_activated(active);
                if dialog[ci] {
                    // a rule's size is asked for here; the place stays where the window is (or where it was first put)
                    let id = Desktop::win_info(&win).0;
                    let want = self.sizes.get(&id).copied();
                    // `area=` puts the window where it says, counted from the top left of the monitor, the first time only
                    let home = match self.corners.get(&id) {
                        Some((x, y)) => {
                            let o = self.space.output_geometry(&self.mons[mi].output).map(|g| g.loc).unwrap_or_default();
                            (o.x + x, o.y + y)
                        }
                        None => (area.x + area.w / 4, area.y + area.h / 4),
                    };
                    let at = self.space.element_location(&win).unwrap_or(home.into());
                    crate::components::window::arrange(&win, want.map(|(w, h)| smithay::utils::Rectangle::new(at, (w, h).into())), false);
                    if self.space.element_location(&win).is_none() {
                        self.place_x11(&win, home);
                        self.space.map_element(win, home, false);
                    }
                    continue;
                }
                let slot = slots.next().unwrap_or(None);
                let Some(slot) = slot else {
                    // float: client picks its size, stays where it is
                    crate::components::window::arrange(&win, None, false);
                    if self.space.element_location(&win).is_none() {
                        let (ax, ay) = (area.x + 40 + 24 * ci as i32, area.y + 40 + 24 * ci as i32);
                        self.place_x11(&win, (ax, ay));
                        self.space.map_element(win, (ax, ay), false);
                    }
                    continue;
                };
                if !slot.visible {
                    self.space.unmap_elem(&win);
                    continue;
                }
                crate::components::window::arrange(
                    &win,
                    Some(smithay::utils::Rectangle::new((slot.rect.x, slot.rect.y).into(), (slot.rect.w, slot.rect.h).into())),
                    true,
                );
                if self.space.element_location(&win) != Some((slot.rect.x, slot.rect.y).into()) {
                    self.space.map_element(win, (slot.rect.x, slot.rect.y), false);
                }
            }
        }
    }

    /// Tell every window the scale of the screen it is on (the integer one for wl_surface, the exact one for
    /// wp_fractional_scale); both only go out when they change.
    fn sync_scales(&mut self) {
        let mut todo = Vec::new();
        for m in &self.mons {
            let s = m.output.current_scale().fractional_scale();
            for w in m.ws.iter().flat_map(|ws| ws.clients.iter()) {
                if let Some(surf) = crate::components::window::surface_of(w) {
                    todo.push((surf, s));
                }
            }
        }
        for (surf, s) in todo {
            set_surface_scale(&surf, s);
        }
    }

    /// Emit close / focus / title events by comparing against what we last announced.
    fn diff_events(&mut self) {
        use crate::components::hooks::Event;
        let mut alive = std::collections::HashMap::new();
        for m in &self.mons {
            for w in m.ws.iter().flat_map(|ws| ws.clients.iter()) {
                let (id, app, title) = Desktop::win_info(w);
                alive.insert(id, (app, title));
            }
        }
        let gone: Vec<u32> = self.known.keys().filter(|id| !alive.contains_key(id)).copied().collect();
        for id in gone {
            if let Some(h) = self.foreign.remove(&id) {
                h.send_closed();
            }
            let (app, title) = self.known.remove(&id).unwrap_or_default();
            self.names.remove(&id);
            self.ruled.remove(&id);
            self.placed.remove(&id);
            self.floating.remove(&id);
            self.kb_layouts.remove(&id);
            self.sizes.remove(&id);
            self.corners.remove(&id);
            self.tags.forget(id);
            self.emit(Event::close(id, &app, &title));
        }
        for (id, (app, title)) in alive {
            if self.known.get(&id).is_some_and(|(_, t)| *t != title) {
                self.emit(Event::title(id, &app, &title));
            }
            // the same list for programs on the Wayland socket
            match self.foreign.get(&id) {
                None => {
                    let h = self.foreign_list_state.new_toplevel::<Self>(title.clone(), app.clone());
                    self.foreign.insert(id, h);
                }
                Some(h) => {
                    let (mut changed, ) = (false,);
                    if h.title() != title {
                        h.send_title(&title);
                        changed = true;
                    }
                    if h.app_id() != app {
                        h.send_app_id(&app);
                        changed = true;
                    }
                    if changed {
                        h.send_done();
                    }
                }
            }
            self.known.insert(id, (app, title));
        }
        self.apply_rules();
        self.sync_scales();
        let now = self.focused().map(|(_, w)| Desktop::win_info(w));
        let id = now.as_ref().map(|n| n.0);
        if id != self.last_focus {
            let from = std::mem::replace(&mut self.last_focus, id);
            self.kbd_follow(from, id);
            self.prev_win = self.last_win.take();
            self.last_win = self.focused().map(|(_, w)| w.clone());
            if let Some((id, app, title)) = now {
                self.emit(Event::focus(id, &app, &title));
            }
        }
        crate::handlers::toplevel_mgmt::sync(self);
    }

    /// Give keyboard focus to the focused window (or nobody) and re-run the layouts.
    pub fn refocus(&mut self) {
        self.retile();
        self.diff_events();
        if self.layer_focus.as_ref().is_some_and(|s| !smithay::reexports::wayland_server::Resource::is_alive(s)) {
            self.layer_focus = None;
        }
        let surf = self.layer_focus.clone().or_else(|| self.focused().and_then(|(_, w)| crate::components::window::surface_of(w)));
        // a window that appears behind the login panel gets nothing typed
        let locked = self.login.is_some();
        let surf = surf.filter(|_| !locked);
        // a locked session: the keyboard belongs to the locker's surface on the focused monitor (or the first it made)
        let surf = match &self.sess_lock {
            Some(l) => l.keyboard_surface(self),
            None => surf,
        };
        let locked = locked || self.sess_lock.is_some();
        let focused = self.focused().map(|(_, w)| w.clone());
        if let Some(w) = &focused {
            self.space.raise_element(w, false);
        }
        // X11 programs are told who is active (_NET_ACTIVE_WINDOW); the keyboard itself goes through the surface below
        for c in self.mons.iter().flat_map(|m| m.ws.iter().flat_map(|w| w.clients.iter())) {
            if let Some(x) = c.x11_surface() {
                let _ = x.set_activated(!locked && self.layer_focus.is_none() && focused.as_ref() == Some(c));
            }
        }
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        if let Some(kb) = self.seat.get_keyboard() {
            kb.set_focus(self, surf, serial);
        }
        if !locked && self.config.mouse_follows_focus && !self.hovering && self.layer_focus.is_none() {
            self.warp_to_focused();
        }
    }

    /// Put the pointer in the middle of the focused window, unless it is inside that window already.
    fn warp_to_focused(&mut self) {
        let Some(g) = self.focused().and_then(|(_, w)| self.space.element_geometry(w)) else { return };
        let p = self.pointer_loc;
        if p.x >= g.loc.x as f64 && p.x < (g.loc.x + g.size.w) as f64 && p.y >= g.loc.y as f64 && p.y < (g.loc.y + g.size.h) as f64 {
            return;
        }
        let to = (g.loc.x as f64 + g.size.w as f64 / 2.0, g.loc.y as f64 + g.size.h as f64 / 2.0).into();
        self.pointer_loc = to;
        let serial = smithay::utils::SERIAL_COUNTER.next_serial();
        let Some(pointer) = self.seat.get_pointer() else { return };
        let under = self.surface_under(to);
        let time = smithay::backend::input::InputTime::now();
        pointer.motion(self, under, &smithay::input::pointer::MotionEvent { location: to, serial, time });
        pointer.frame(self);
        self.bar_dirty = true;
    }

    /// Rectangles of the current workspace's windows on monitor `mi`, `None` for the ones not shown.
    fn ws_rects(&self, mi: usize) -> Vec<Option<crate::components::engine::layout_engine::Rect>> {
        use crate::components::engine::layout_engine::Rect;
        let m = &self.mons[mi];
        m.ws[m.cur]
            .clients
            .iter()
            .map(|w| {
                let g = self.space.element_geometry(w)?;
                Some(Rect { x: g.loc.x, y: g.loc.y, w: g.size.w, h: g.size.h })
            })
            .collect()
    }

    fn mon_rects(&self) -> Vec<crate::components::engine::layout_engine::Rect> {
        use crate::components::engine::layout_engine::Rect;
        self.mons
            .iter()
            .map(|m| {
                let g = self.space.output_geometry(&m.output).unwrap_or_default();
                Rect { x: g.loc.x, y: g.loc.y, w: g.size.w, h: g.size.h }
            })
            .collect()
    }

    /// One window at a time (monocle, tabbed, list): left/up is previous, right/down is next.
    fn one_at_a_time(rects: &[Option<crate::components::engine::layout_engine::Rect>]) -> bool {
        rects.len() > 1 && rects.iter().filter(|r| r.is_some()).count() <= 1
    }

    pub fn focus_dir(&mut self, d: crate::components::engine::focus_engine::Cardinal) {
        use crate::components::engine::focus_engine::Cardinal;
        let mi = self.focus_mon.min(self.mons.len().saturating_sub(1));
        if self.mons.is_empty() {
            return;
        }
        let (cur, f) = (self.mons[mi].cur, self.mons[mi].ws[self.mons[mi].cur].focus);
        let rects = self.ws_rects(mi);
        if Self::one_at_a_time(&rects) {
            let n = rects.len();
            let dir = if matches!(d, Cardinal::Left | Cardinal::Up) { Dir::Prev } else { Dir::Next };
            self.mons[mi].ws[cur].focus = Self::step(f, n, dir);
            self.refocus();
            return;
        }
        if let Some(i) = self.engine.neighbor(&rects, f, d) {
            self.focus_loc((mi, cur, i));
            return;
        }
        // nothing that way on this monitor: go to the monitor beyond, onto its focused window
        if let Some(to) = self.engine.monitor_towards(&self.mon_rects(), mi, d) {
            self.focus_mon = to;
            self.refocus();
        }
    }

    /// Load (or reload) the engine library and lay the windows out again with it.
    pub fn reload_engine(&mut self) -> Result<String, String> {
        let path = crate::config::engine_path(&self.config).ok_or("no engine path")?;
        let msg = self.engine.reload(&path)?;
        tracing::info!("{msg}");
        self.retile();
        self.bar_dirty = true;
        Ok(msg)
    }

    pub fn move_dir(&mut self, d: crate::components::engine::focus_engine::Cardinal) {
        use crate::components::engine::focus_engine::Cardinal;
        if self.mons.is_empty() {
            return;
        }
        let mi = self.focus_mon.min(self.mons.len() - 1);
        let cur = self.mons[mi].cur;
        let f = self.mons[mi].ws[cur].focus;
        if f >= self.mons[mi].ws[cur].clients.len() {
            return;
        }
        if self.mons[mi].ws[cur].layout == crate::components::engine::layout_engine::Layout::Float && self.mons[mi].ws[cur].custom.is_none() {
            let w = self.mons[mi].ws[cur].clients[f].clone();
            if let Some(loc) = self.space.element_location(&w) {
                let (dx, dy) = match d {
                    Cardinal::Left => (-60, 0),
                    Cardinal::Right => (60, 0),
                    Cardinal::Up => (0, -60),
                    Cardinal::Down => (0, 60),
                };
                self.space.map_element(w, (loc.x + dx, loc.y + dy), true);
            }
            return;
        }
        let rects = self.ws_rects(mi);
        if Self::one_at_a_time(&rects) {
            let n = rects.len();
            let to = Self::step(f, n, if matches!(d, Cardinal::Left | Cardinal::Up) { Dir::Prev } else { Dir::Next });
            self.mons[mi].ws[cur].clients.swap(f, to);
            self.mons[mi].ws[cur].focus = to;
            self.refocus();
            return;
        }
        if let Some(i) = self.engine.neighbor(&rects, f, d) {
            let ws = &mut self.mons[mi].ws[cur];
            ws.clients.swap(f, i);
            ws.focus = i;
            self.refocus();
        } else if let Some(to) = self.engine.monitor_towards(&self.mon_rects(), mi, d) {
            let w = self.mons[mi].ws[cur].clients.remove(f);
            let ws = &mut self.mons[mi].ws[cur];
            ws.focus = f.min(ws.clients.len().saturating_sub(1));
            let tc = self.mons[to].cur;
            self.mons[to].ws[tc].clients.insert(0, w);
            self.mons[to].ws[tc].focus = 0;
            self.focus_mon = to;
            self.refocus();
        }
    }

    /// Back to the window that had focus before this one (Alt-Tab style), across workspaces and monitors.
    pub fn focus_last(&mut self) {
        let Some(prev) = self.prev_win.clone() else { return };
        for (mi, m) in self.mons.iter().enumerate() {
            for (wi, ws) in m.ws.iter().enumerate() {
                if let Some(ci) = ws.clients.iter().position(|c| *c == prev) {
                    self.focus_loc((mi, wi, ci));
                    return;
                }
            }
        }
    }

    /// Focus follows the pointer: the window under it gets keyboard focus when it is not the focused one.
    pub fn hover_focus(&mut self) {
        if !self.config.focus_follows_mouse {
            return;
        }
        self.hovering = true;
        self.hover_focus_inner();
        self.hovering = false;
    }

    fn hover_focus_inner(&mut self) {
        if self.sess_lock.is_some() {
            return;
        }
        let pos = self.pointer_loc;
        let hit = self
            .space
            .element_under(pos)
            .and_then(|(w, _)| crate::components::window::surface_of(&w))
            .and_then(|s| self.find_window(&s));
        match hit {
            Some(loc) => {
                if self.focused().map(|(l, _)| l) != Some(loc) {
                    self.focus_loc(loc);
                }
            }
            None => {
                // empty desktop under the pointer: at least the monitor under it becomes the focused one
                let under = self.mon_rects().iter().position(|r| {
                    pos.x >= r.x as f64 && pos.x < (r.x + r.w) as f64 && pos.y >= r.y as f64 && pos.y < (r.y + r.h) as f64
                });
                if let Some(mi) = under.filter(|mi| *mi != self.focus_mon) {
                    self.focus_mon = mi;
                    self.refocus();
                }
            }
        }
    }

    pub fn focus_loc(&mut self, loc: Loc) {
        let (mi, wi, ci) = loc;
        if self.window_at(loc).is_none() {
            return;
        }
        self.focus_mon = mi;
        self.mons[mi].cur = wi;
        self.mons[mi].ws[wi].focus = ci;
        self.refocus();
    }

    /// `ctl name [WINDOW] TEXT`: set the label shown in the tab / stack bar. `-` goes back to the window title.
    pub fn name_cmd(&mut self, text: &str) -> String {
        let (first, rest) = text.split_once(' ').map_or((text, ""), |(a, b)| (a, b.trim()));
        let (id, label) = match first.parse::<u32>() {
            Ok(id) if !rest.is_empty() => (id, rest),
            _ => match self.focused() {
                Some((_, w)) => (Desktop::win_info(w).0, text.trim()),
                None => return "error: no focused window".into(),
            },
        };
        if label == "-" {
            self.names.remove(&id);
        } else {
            self.names.insert(id, label.to_string());
        }
        self.bar_dirty = true;
        "ok".into()
    }

    /// (id, app_id, title) of a toplevel, for events and the bar.
    pub fn win_info(w: &Window) -> (u32, String, String) {
        // an X11 window has its own id from the first moment (its surface comes later); its class is what an app id is
        if let Some(x) = w.x11_surface() {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            ("x11", x.window_id()).hash(&mut h);
            return ((h.finish() % 1_000_000) as u32 + 1, x.class(), x.title());
        }
        let Some(t) = w.toplevel() else { return (0, String::new(), String::new()) };
        // protocol ids repeat between clients (each has its own numbering): hash the full object id
        let id = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            smithay::reexports::wayland_server::Resource::id(t.wl_surface()).hash(&mut h);
            (h.finish() % 1_000_000) as u32 + 1
        };
        let (app, title) = smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
            s.data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .and_then(|d| d.lock().ok().map(|d| (d.app_id.clone().unwrap_or_default(), d.title.clone().unwrap_or_default())))
                .unwrap_or_default()
        });
        (id, app, title)
    }

    /// An X11 window is told its place before it is mapped there; an xdg window needs nothing (it learns its size).
    pub fn place_x11(&self, win: &Window, loc: (i32, i32)) {
        if let Some(x) = win.x11_surface() {
            let _ = x.configure(smithay::utils::Rectangle::new(loc.into(), x.geometry().size));
        }
    }

    pub fn add_window(&mut self, win: Window) {
        let mi = self.focus_mon.min(self.mons.len().saturating_sub(1));
        let Some(m) = self.mons.get_mut(mi) else { return };
        let cur = m.cur;
        let out = m.output.name();
        let (id, app, title) = Desktop::win_info(&win);
        m.ws[cur].clients.insert(0, win);
        m.ws[cur].focus = 0;
        self.known.insert(id, (app.clone(), title.clone()));
        self.emit(crate::components::hooks::Event::open(id, &out, cur + 1, &app, &title));
        self.refocus();
    }

    pub fn remove_dead(&mut self) {
        self.refocus();
    }

    fn step(i: usize, n: usize, d: Dir) -> usize {
        match d {
            Dir::Next => (i + 1) % n,
            Dir::Prev => (i + n - 1) % n,
        }
    }

    fn ws_target(&self, mi: usize, sel: WsSel) -> usize {
        let m = &self.mons[mi];
        match sel {
            WsSel::N(n) => (n - 1).min(m.ws.len() - 1),
            WsSel::Dir(d) => Self::step(m.cur, m.ws.len(), d),
        }
    }

    fn xkb(c: &Config) -> smithay::input::keyboard::XkbConfig<'_> {
        smithay::input::keyboard::XkbConfig {
            layout: &c.kb_layout,
            options: (!c.kb_options.is_empty()).then(|| c.kb_options.clone()),
            ..Default::default()
        }
    }

    /// Put the pointer and touchpad settings of the config on every plugged-in libinput device (what a device lacks is skipped).
    pub fn apply_input(&mut self) {
        let c = &self.config;
        for d in &mut self.input_devices {
            if d.config_accel_is_available() {
                let _ = d.config_accel_set_speed(c.pointer_speed as f64);
            }
            if d.config_scroll_has_natural_scroll() {
                let _ = d.config_scroll_set_natural_scroll_enabled(c.natural_scroll);
            }
            if d.config_tap_finger_count() > 0 {
                let _ = d.config_tap_set_enabled(c.tap_to_click);
            }
            if d.config_accel_is_available() {
                let _ = d.config_accel_set_profile(if c.accel_flat { smithay::reexports::input::AccelProfile::Flat } else { smithay::reexports::input::AccelProfile::Adaptive });
            }
            if d.config_left_handed_is_available() {
                let _ = d.config_left_handed_set(c.left_handed);
            }
            if d.config_middle_emulation_is_available() {
                let _ = d.config_middle_emulation_set_enabled(c.middle_emulation);
            }
            if d.config_dwt_is_available() {
                let _ = d.config_dwt_set_enabled(c.disable_while_typing);
            }
        }
    }

    pub fn load_config(&mut self) {
        self.config = Config::load();
        self.runtime_set.clear();
        self.config_applied();
        self.emit(crate::components::hooks::Event::reload());
    }

    /// Everything that follows a changed `self.config`: keyboard, input devices, wallpaper, widgets, panels, workspaces.
    pub fn config_applied(&mut self) {
        if let Some(kb) = self.seat.get_keyboard() {
            let cfg = self.config.clone();
            if let Err(e) = kb.set_xkb_config(self, Self::xkb(&cfg)) {
                tracing::warn!("xkb config: {e:?}");
            }
            kb.change_repeat_info(cfg.kb_repeat_rate, cfg.kb_repeat_delay);
        }
        self.apply_input();
        if let Some(d) = self.drm.as_mut() {
            d.set_cursor_size(self.config.cursor_size);
        }
        self.wallpaper_apply();
        self.mode = None;
        self.widgets.configure(&self.config);
        self.reload_panels();
        self.bar_dirty = true;
        let c = self.config.clone();
        for m in &mut self.mons {
            while m.ws.len() < c.workspaces {
                m.ws.push(Workspace {
                    clients: Vec::new(),
                    focus: 0,
                    layout: c.layout,
                    custom: c.layout_file.clone(),
                    params: Params { nmaster: c.nmaster, mfact: c.mfact, gap: c.gap, bar_h: c.tab_bar_height() },
                });
            }
            for ws in &mut m.ws {
                ws.params.gap = c.gap;
                ws.params.bar_h = c.tab_bar_height();
            }
        }
        self.refocus();
    }

    pub fn run_action(&mut self, a: Action) -> String {
        if !matches!(a, Action::Log(_) | Action::State(_) | Action::StateBar | Action::Get(_)) {
            tracing::info!("action: {a:?}");
        }
        let n_mon = self.mons.len();
        if n_mon == 0 {
            return "error: no output".into();
        }
        let mi = self.focus_mon.min(n_mon - 1);
        let cur = self.mons[mi].cur;
        match a {
            Action::Spawn(cmd) => crate::keys::spawn(&cmd),
            Action::Open(spec) => return self.open_window(&spec),
            Action::Win(arg) => return self.win_cmd(&arg),
            Action::Kbd(arg) => return self.kbd_cmd(&arg),
            Action::Night(arg) => return self.night_cmd(&arg),
            Action::Clip(arg) => return self.clip_cmd(&arg),
            Action::OutputRescan => return crate::components::compositor_drm::rescan(self),
            Action::Close => {
                if let Some(w) = self.focused().map(|(_, w)| w.clone()) {
                    self.tmux_kill_for(&w);
                    crate::components::window::close(&w);
                }
            }
            Action::Quit => self.loop_signal.stop(),
            Action::Vt(n) => {
                if let Some(d) = self.drm.as_mut() {
                    d.change_vt(n as i32);
                }
            }
            Action::Reload => {
                self.load_config();
                // an engine library that is there (and newer, or not loaded yet) is picked up too
                if crate::config::engine_path(&self.config).is_some_and(|p| p.is_file())
                    && let Err(e) = self.reload_engine() {
                        tracing::warn!("engine: {e}");
                    }
            }
            Action::Menu(c) => return self.menu_cmd(&c),
            Action::Prefer(a) => return self.prefer(&a),
            Action::Wallpaper(a) => return self.wallpaper_cmd(&a),
            Action::Layouts => return self.layout_names().join(" "),
            Action::ReloadEngine => {
                return match self.reload_engine() {
                    Ok(m) => m,
                    Err(e) => format!("error: {e}"),
                };
            }
            Action::State(true) => return self.report_json(),
            Action::State(false) => return self.report(),
            Action::StateBar => return self.bar_state(),
            Action::Name(text) => return self.name_cmd(&text),
            Action::Session(what) => return self.session_cmd(&what),
            Action::Autostart(arg) => return self.autostart_cmd(&arg),
            Action::Tags(arg) => return self.tags_cmd(&arg),
            Action::Group(arg) => return self.group_cmd(&arg),
            Action::Panels(arg) => return self.panels_cmd(&arg),
            Action::Layers => return self.layers_cmd(),
            Action::Components => return self.components_cmd(),
            Action::Enable(n) => return self.set_component(&n, true),
            Action::Disable(n) => return self.set_component(&n, false),
            Action::Restart => return self.life_restart(),
            Action::Observe(arg) => return self.observe_cmd(&arg),
            Action::Power(arg) => return self.power_cmd(&arg),
            Action::Crash(arg) => return self.crash_cmd(&arg),
            Action::Trash(arg) => return self.trash_cmd(&arg),
            Action::Notify(arg) => return self.notify_cmd(&arg),
            Action::Log(n) => return crate::components::log::tail(&n),
            Action::Theme(name) => return self.set_theme(&name),
            Action::Set(arg) => return self.set_cmd(&arg),
            Action::Get(key) => return self.get_cmd(&key),
            Action::Mode(name) => return self.set_mode(&name),
            Action::Emit(text) => {
                let (name, rest) = text.split_once(' ').unwrap_or((text.as_str(), ""));
                self.emit(crate::components::hooks::Event::user(name, rest));
            }
            Action::Panel(how) => return self.welcome_cmd(&how),
            Action::Screenshot(path) => return self.screenshot_cmd(&path),
            Action::Screenrecord(how) => return self.screenrecord_cmd(&how),
            Action::Bar(how) => {
                use crate::config::BarPos;
                if how == "restart" {
                    // a program started while its component is off would never be started again
                    if !self.config.bar_process || !self.life.slots.iter().any(|s| s.c.name() == "bar" && s.on) {
                        return "error: the bar program is off (bar_process = on, ctl enable bar)".into();
                    }
                    self.bar_restart();
                    return "ok".into();
                }
                let c = &mut self.config;
                c.bar = match how.as_str() {
                    "top" => BarPos::Top,
                    "bottom" => BarPos::Bottom,
                    "off" | "hide" => BarPos::Off,
                    "toggle" => if c.bar == BarPos::Off { BarPos::Top } else { BarPos::Off },
                    _ => return "error: bar top|bottom|off|toggle|restart".into(),
                };
                self.bar_dirty = true;
                self.retile();
            }
            Action::Focus(d) => {
                let n = self.mons[mi].ws[cur].clients.len();
                if n > 0 {
                    let f = self.mons[mi].ws[cur].focus;
                    self.mons[mi].ws[cur].focus = Self::step(f, n, d);
                    self.refocus();
                }
            }
            Action::FocusDir(d) => self.focus_dir(d),
            Action::MoveDir(d) => self.move_dir(d),
            Action::FocusLast => self.focus_last(),
            Action::Zoom => {
                let ws = &mut self.mons[mi].ws[cur];
                if ws.focus > 0 && ws.focus < ws.clients.len() {
                    let w = ws.clients.remove(ws.focus);
                    ws.clients.insert(0, w);
                    ws.focus = 0;
                    self.refocus();
                }
            }
            Action::Layout(sel) => {
                let now = self.mons[mi].ws[cur].layout_name();
                let name = match sel {
                    LayoutSel::Set(l) => l.name().to_string(),
                    LayoutSel::Dir(d) => self.layout_step(&now, d == Dir::Next),
                };
                if let Err(e) = self.set_layout(mi, cur, &name) {
                    return e;
                }
            }
            Action::LayoutFile(name) => {
                if name == "reload" {
                    let rep = self.layouts_tick();
                    return match rep.len() {
                        0 => format!("ok: {} layout files, nothing changed", self.layouts.names().len()),
                        _ => rep.join("; "),
                    };
                }
                if let Err(e) = self.set_layout(mi, cur, &name) {
                    return e;
                }
            }
            Action::Mfact(d) => {
                let p = &mut self.mons[mi].ws[cur].params;
                p.mfact = (p.mfact + d).clamp(0.1, 0.9);
                self.retile();
            }
            Action::Nmaster(d) => {
                let p = &mut self.mons[mi].ws[cur].params;
                p.nmaster = (p.nmaster as i32 + d).max(0) as usize;
                self.retile();
            }
            Action::View(sel) => {
                let t = self.ws_target(mi, sel);
                self.mons[mi].cur = t;
                let out = self.mons[mi].output.name();
                self.refocus();
                self.emit(crate::components::hooks::Event::tag(&out, t + 1, 0));
            }
            Action::Tag(sel) => {
                let t = self.ws_target(mi, sel);
                let ws = &mut self.mons[mi].ws;
                if t != cur && ws[cur].focus < ws[cur].clients.len() {
                    let f = ws[cur].focus;
                    let w = ws[cur].clients.remove(f);
                    ws[cur].focus = f.min(ws[cur].clients.len().saturating_sub(1));
                    ws[t].clients.insert(0, w);
                    ws[t].focus = 0;
                    self.refocus();
                }
            }
            Action::FocusMon(d) => {
                self.focus_mon = Self::step(mi, n_mon, d);
                self.refocus();
            }
            Action::SendMon(d) => {
                let to = Self::step(mi, n_mon, d);
                let ws = &mut self.mons[mi].ws[cur];
                if to != mi && ws.focus < ws.clients.len() {
                    let f = ws.focus;
                    let w = ws.clients.remove(f);
                    ws.focus = f.min(ws.clients.len().saturating_sub(1));
                    let tc = self.mons[to].cur;
                    self.mons[to].ws[tc].clients.insert(0, w);
                    self.mons[to].ws[tc].focus = 0;
                    self.focus_mon = to;
                    self.refocus();
                }
            }
        }
        "ok".into()
    }

    /// Human and machine readable snapshot, used by `finedesktop ctl state` and the tests.
    fn title_of(&self, c: &Window) -> String {
        c.x11_surface().map(|x| x.title()).or_else(|| c.toplevel()
            .map(|t| {
                smithay::wayland::compositor::with_states(t.wl_surface(), |s| {
                    s.data_map
                        .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                        .and_then(|d| d.lock().ok().and_then(|d| d.title.clone()))
                        .unwrap_or_default()
                })
            }))
            .unwrap_or_default()
    }

    /// `ctl state json`: the same facts as `state`, for programs and agents, plus theme, mode, menu and widget.
    pub fn report_json(&self) -> String {
        let mut mons = Vec::new();
        for (mi, m) in self.mons.iter().enumerate() {
            let g = self.space.output_geometry(&m.output).unwrap_or_default();
            let ws = &m.ws[m.cur];
            let mut wins = Vec::new();
            for (wi, w) in m.ws.iter().enumerate() {
                for (ci, c) in w.clients.iter().enumerate() {
                    let geo = match self.space.element_geometry(c) {
                        Some(g) => format!("[{},{},{},{}]", g.loc.x, g.loc.y, g.size.w, g.size.h),
                        None => "null".into(),
                    };
                    wins.push(format!(
                        "{{\"id\":{},\"app\":{},\"ws\":{},\"index\":{ci},\"title\":{},\"geometry\":{geo},\"focused\":{}}}",
                        Desktop::win_info(c).0,
                        json_str(&Desktop::win_info(c).1),
                        wi + 1,
                        json_str(&self.title_of(c)),
                        wi == m.cur && ci == w.focus && mi == self.focus_mon,
                    ));
                }
            }
            mons.push(format!(
                "{{\"index\":{mi},\"name\":{},\"focused\":{},\"geometry\":[{},{},{},{}],\"workspace\":{},\"workspaces\":{},\"layout\":{},\"mfact\":{:.2},\"nmaster\":{},\"windows\":[{}]}}",
                json_str(&m.output.name()), mi == self.focus_mon, g.loc.x, g.loc.y, g.size.w, g.size.h,
                m.cur + 1, m.ws.len(), json_str(&ws.layout_name()), ws.params.mfact, ws.params.nmaster, wins.join(","),
            ));
        }
        let page = self.welcome.page().map(|p| p.title.clone()).unwrap_or_default();
        format!(
            "{{\"theme\":{},\"menu\":{},\"welcome\":{},\"pointer\":[{},{}],\"monitors\":[{}]}}",
            json_str(&self.config.theme.name),
            self.menu.is_some(),
            json_str(&page),
            self.pointer_loc.x.round(), self.pointer_loc.y.round(),
            mons.join(","),
        )
    }

    pub fn report(&self) -> String {
        let mut out = String::new();
        for (mi, m) in self.mons.iter().enumerate() {
            let g = self.space.output_geometry(&m.output).unwrap_or_default();
            let ws = &m.ws[m.cur];
            out += &format!(
                "monitor {mi}{} {} {}x{}@{},{} ws {}/{} layout {} mfact {:.2} nmaster {}\n",
                if mi == self.focus_mon { "*" } else { "" },
                m.output.name(), g.size.w, g.size.h, g.loc.x, g.loc.y,
                m.cur + 1, m.ws.len(), ws.layout_name(), ws.params.mfact, ws.params.nmaster,
            );
            for (wi, w) in m.ws.iter().enumerate() {
                for (ci, c) in w.clients.iter().enumerate() {
                    let title = Some(self.title_of(c));
                    let geo = self.space.element_geometry(c);
                    out += &format!(
                        "  ws{} #{ci}{} {:?} {}\n",
                        wi + 1,
                        if wi == m.cur && ci == w.focus && mi == self.focus_mon { "*" } else { "" },
                        title.unwrap_or_default(),
                        match geo { Some(g) => format!("{}x{}@{},{}", g.size.w, g.size.h, g.loc.x, g.loc.y), None => "hidden".into() },
                    );
                }
            }
        }
        out
    }
}

/// Tiled windows get the Tiled* states so clients stop snapping to their own size increments
/// (foot's cell grid) and drop shadows/rounded corners.
pub fn set_tiled(st: &mut smithay::wayland::shell::xdg::ToplevelState, on: bool) {
    use smithay::reexports::wayland_protocols::xdg::shell::server::xdg_toplevel::State::*;
    for s in [TiledLeft, TiledRight, TiledTop, TiledBottom] {
        if on {
            st.states.set(s);
        } else {
            st.states.unset(s);
        }
    }
}

/// A JSON string literal: quotes, backslashes and control characters escaped.
pub fn json_str(s: &str) -> String {
    let mut o = String::with_capacity(s.len() + 2);
    o.push('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

#[cfg(test)]
mod json_tests {
    use super::json_str;

    #[test]
    fn strings_are_escaped() {
        assert_eq!(json_str("a\"b\\c\n"), "\"a\\\"b\\\\c\\n\"");
        assert_eq!(json_str("\u{1}"), "\"\\u0001\"");
        assert_eq!(json_str("zażółć"), "\"zażółć\"");
    }
}
