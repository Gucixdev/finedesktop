//! DRM/KMS + libinput backend: runs on a bare tty (or a QEMU virtio-gpu window) without a host compositor.
//! One GPU, every connected connector becomes an output laid out left to right, GLES rendering,
//! software cursor. Sessions come from libseat (seatd/logind), so VT switching works.

use std::{collections::HashMap, sync::Mutex, time::Duration};

use smithay::{
    backend::{
        allocator::{
            Fourcc,
            gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        },
        drm::{
            DrmDevice, DrmDeviceFd, DrmEvent, DrmNode,
            compositor::{DrmCompositor, FrameFlags},
            exporter::gbm::GbmFramebufferExporter,
        },
        egl::{EGLContext, EGLDisplay},
        input::InputEvent,
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        renderer::{
            element::{
                memory::{MemoryRenderBuffer, MemoryRenderBufferRenderElement},
                surface::{WaylandSurfaceRenderElement, render_elements_from_surface_tree},
                Kind,
            },
            gles::GlesRenderer,
        },
        session::{Event as SessionEvent, Session, libseat::LibSeatSession},
        udev::{UdevBackend, UdevEvent, primary_gpu},
    },
    desktop::space::{SpaceRenderElements, space_render_elements},
    output::{Mode, Output, PhysicalProperties},
    reexports::{
        calloop::{EventLoop, RegistrationToken, timer::{TimeoutAction, Timer}},
        drm::control::{Device as ControlDevice, ModeTypeFlags, connector, crtc},
        input::Libinput,
        rustix::fs::OFlags,
    },
    input::pointer::{CursorImageAttributes, CursorImageStatus},
    utils::{DeviceFd, IsAlive, Transform},
    wayland::compositor::with_states,
};

use crate::{components::outputs, Desktop};
use smithay::desktop::utils::OutputPresentationFeedback;
use smithay::reexports::wayland_protocols::wp::presentation_time::server::wp_presentation_feedback::Kind as Pres;
use smithay::wayland::presentation::Refresh;

type Compositor = DrmCompositor<
    GbmAllocator<DrmDeviceFd>,
    GbmFramebufferExporter<DrmDeviceFd>,
    // what the clients that drew this frame asked to be told when it is on the screen (`wp_presentation`)
    Option<OutputPresentationFeedback>,
    DrmDeviceFd,
>;

smithay::backend::renderer::element::render_elements! {
    pub Elem<=GlesRenderer>;
    Cursor = MemoryRenderBufferRenderElement<GlesRenderer>,
    ClientCursor = WaylandSurfaceRenderElement<GlesRenderer>,
    Overlay = super::bar::Ov,
    Space = SpaceRenderElements<GlesRenderer, WaylandSurfaceRenderElement<GlesRenderer>>,
}

/// What a screen's colour ramp is made from.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Want {
    Neutral,
    /// the built-in night light, in kelvin
    Night(i64),
    /// a client's table, by hash
    Client(u64),
}

struct Head {
    output: Output,
    /// the wl_output global of this screen, taken away when it is unplugged
    global: smithay::reexports::wayland_server::backend::GlobalId,
    /// the connector it is on: how a rescan knows which screens are still there
    conn: connector::Handle,
    /// steps of the gamma table of its crtc (0 = none: no night light here)
    gamma_len: u32,
    /// the ramp last written (None = unknown, write again)
    gamma_applied: Option<Want>,
    compositor: Compositor,
    /// when this output was last drawn (for `max_fps`)
    last: std::time::Instant,
    /// a delayed draw is already waiting (`max_fps`): do not stack another
    waiting: bool,
    /// a frame is on its way to the screen: its vblank draws the next one, so nobody else needs to
    queued: bool,
    /// the draw that is scheduled (`kick`, or the retry after an error), so a second kick replaces it, never stacks
    wake: Option<RegistrationToken>,
    /// when that scheduled draw is due
    wake_at: std::time::Instant,
}

/// Everything the DRM backend owns; lives in `Desktop::drm`.
pub struct Drm {
    pub session: LibSeatSession,
    libinput: Libinput,
    renderer: GlesRenderer,
    drm: DrmDevice,
    gbm: GbmDevice<DrmDeviceFd>,
    node: Option<DrmNode>,
    formats: smithay::backend::allocator::format::FormatSet,
    heads: HashMap<crtc::Handle, Head>,
    cursor: MemoryRenderBuffer,
    cursors: super::cursor::Cursors,
    active: bool,
    _drm_token: RegistrationToken,
}

/// 12x19 arrow, '#' black outline, 'o' white fill.
const ARROW: [&str; 19] = [
    "#...........", "##..........", "#o#.........", "#oo#........", "#ooo#.......", "#oooo#......",
    "#ooooo#.....", "#oooooo#....", "#ooooooo#...", "#oooooooo#..", "#ooooo#####.", "#oo#oo#.....",
    "#o#.#oo#....", "##..#oo#....", "#....#oo#...", ".....#oo#...", "......#oo#..", "......#oo#..",
    ".......##...",
];

fn cursor_buffer() -> MemoryRenderBuffer {
    let mut px = Vec::with_capacity(12 * 19 * 4);
    for row in ARROW {
        for c in row.chars() {
            // Argb8888 little endian: B G R A
            px.extend_from_slice(match c {
                '#' => &[0, 0, 0, 255],
                'o' => &[255, 255, 255, 255],
                _ => &[0, 0, 0, 0],
            });
        }
    }
    MemoryRenderBuffer::from_slice(&px, Fourcc::Argb8888, (12, 19), 1, Transform::Normal, None)
}

pub fn init(event_loop: &mut EventLoop<Desktop>, state: &mut Desktop) -> Result<(), Box<dyn std::error::Error>> {
    let (session, notifier) = LibSeatSession::new().map_err(|e| format!("no session (seatd/logind running?): {e}"))?;
    let seat = session.seat();

    let path = primary_gpu(&seat)?.ok_or("no GPU found for this seat")?;
    tracing::info!(?path, "using gpu");
    let fd = session.clone().open(&path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)?;
    let fd = DrmDeviceFd::new(DeviceFd::from(fd));
    let (drm, drm_notifier) = DrmDevice::new(fd.clone(), true)?;
    let gbm = GbmDevice::new(fd)?;

    let egl = unsafe { EGLDisplay::new(gbm.clone())? };
    let context = EGLContext::new(&egl)?;
    let renderer = unsafe { GlesRenderer::new(context)? };
    let render_formats = renderer.egl_context().dmabuf_render_formats().clone();
    let node = DrmNode::from_path(&path).ok();

    // zwp_linux_dmabuf_v1 with feedback: the main device is the render node of this gpu
    let main_dev = node.as_ref().map(|n| n.node_with_type(smithay::backend::drm::NodeType::Render).and_then(|r| r.ok()).unwrap_or(*n).dev_id());
    match main_dev {
        Some(dev) => match smithay::wayland::dmabuf::DmabufFeedbackBuilder::new(dev, render_formats.iter().copied()).build() {
            Ok(fb) => {
                let g = state.dmabuf_state.create_global_with_default_feedback::<Desktop>(&state.display_handle, &fb);
                state.dmabuf_global = Some(g);
                tracing::info!(dev, "linux-dmabuf offered");
            }
            Err(e) => tracing::warn!("linux-dmabuf feedback: {e}; the global is not offered"),
        },
        None => tracing::warn!("linux-dmabuf: no drm node for the gpu; the global is not offered"),
    }

    // input
    let mut libinput = Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(session.clone().into());
    libinput.udev_assign_seat(&seat).map_err(|_| "libinput: cannot assign seat")?;
    let mut li = libinput.clone();
    event_loop.handle().insert_source(LibinputInputBackend::new(libinput.clone()), |event, _, state| {
        match event {
            InputEvent::DeviceAdded { device } => {
                state.input_devices.push(device);
                state.apply_input();
            }
            InputEvent::DeviceRemoved { device } => state.input_devices.retain(|d| d != &device),
            event => state.process_input_event(event),
        }
    })?;

    // vblank: the frame went out, draw the next one
    let token = event_loop.handle().insert_source(drm_notifier, |event, meta, state| match event {
        DrmEvent::VBlank(crtc) => {
            if let Some(d) = state.drm.as_mut()
                && let Some(h) = d.heads.get_mut(&crtc) {
                    if let Ok(Some(Some(fb))) = h.compositor.frame_submitted() {
                        presented(fb, *meta);
                    }
                    h.queued = false;
                }
            render_paced(state, crtc);
        }
        DrmEvent::Error(e) => tracing::error!("drm: {e}"),
    })?;

    // session pause/resume (VT switch)
    let handle = event_loop.handle();
    event_loop.handle().insert_source(notifier, move |event, _, state| match event {
        SessionEvent::PauseSession => {
            li.suspend();
            if let Some(d) = state.drm.as_mut() {
                d.active = false;
                d.drm.pause();
                d.heads.values_mut().for_each(|h| h.queued = false); // no vblank comes for a frame sent before the pause
            }
        }
        SessionEvent::ActivateSession => {
            if li.resume().is_err() {
                tracing::error!("libinput resume failed");
            }
            let crtcs: Vec<_> = state.drm.as_mut().map(|d| {
                d.active = true;
                let _ = d.drm.activate(true);
                for h in d.heads.values_mut() {
                    h.compositor.reset_buffers();
                    h.queued = false;
                    h.gamma_applied = None; // the table may be gone after the VT switch
                }
                d.heads.keys().copied().collect()
            }).unwrap_or_default();
            // a screen may have been plugged in or out while the VT was elsewhere
            rescan(state);
            gamma_sync(state);
            for c in crtcs {
                handle.insert_source(Timer::from_duration(Duration::from_millis(5)), move |_, _, s| {
                    render(s, c);
                    TimeoutAction::Drop
                }).ok();
            }
        }
    })?;

    // a screen plugged in or out: the kernel says "change" on the card, udev passes it on
    let udev = UdevBackend::new(&seat)?;
    let card = node.map(|n| n.dev_id());
    event_loop.handle().insert_source(udev, move |event, _, state| {
        if let UdevEvent::Changed { device_id } = event
            && Some(device_id) == card
        {
            // one plug can bring several events; a scan that finds nothing new is cheap
            rescan(state);
        }
    }).map_err(|e| format!("udev: {e}"))?;

    let mut d = Drm { session, libinput, renderer, drm, gbm, node, formats: render_formats, heads: HashMap::new(), cursor: cursor_buffer(), cursors: super::cursor::Cursors::new(state.config.cursor_size), active: true, _drm_token: token };
    scan(state, &mut d);
    if d.heads.is_empty() {
        return Err("no connected output".into());
    }
    let crtcs: Vec<_> = d.heads.keys().copied().collect();
    state.drm = Some(d);
    // `wp_presentation` only here: the nested desktop has no page flips to report, and a client that waits for one would wait for ever
    if state.presentation_state.is_none() {
        state.presentation_state = Some(smithay::wayland::presentation::PresentationState::new::<Desktop>(&state.display_handle, libc::CLOCK_MONOTONIC as u32));
    }
    for c in crtcs {
        render(state, c);
    }
    Ok(())
}

/// Bring the outputs in line with the connectors: a screen that was plugged in gets an output, a screen that is gone (or
/// `off` in the config) loses its output and its windows go to a neighbour. The last output is never taken away: a
/// compositor with no screen has nothing to show an unplugged cable to. True when something changed.
fn scan(state: &mut Desktop, d: &mut Drm) -> bool {
    let Ok(res) = d.drm.resource_handles() else { return false };
    let mut want: Vec<(connector::Handle, connector::Info, String)> = Vec::new();
    for conn in res.connectors() {
        let Ok(info) = d.drm.get_connector(*conn, true) else { continue };
        if info.state() != connector::State::Connected || info.modes().is_empty() {
            continue;
        }
        let name = format!("{}-{}", info.interface().as_str(), info.interface_id());
        if state.config.outputs.iter().any(|o| o.name == name && o.off) {
            if !d.heads.values().any(|h| h.conn == *conn) {
                tracing::info!("output {name} is off (config)");
            }
            continue;
        }
        want.push((*conn, info, name));
    }
    let mut gone: Vec<crtc::Handle> = d.heads.iter().filter(|(_, h)| !want.iter().any(|(c, ..)| *c == h.conn)).map(|(c, _)| *c).collect();
    let mut changed = drop_heads(state, d, &mut gone);
    let fresh: Vec<_> = want.iter().filter(|(c, ..)| !d.heads.values().any(|h| h.conn == *c)).collect();
    for (conn, info, name) in fresh {
        match bring_up(state, d, *conn, info, name) {
            Ok(()) => changed = true,
            Err(e) => tracing::warn!("output {name}: {e}"),
        }
    }
    // a screen swapped for another: the old one could only go once the new one was there
    changed |= drop_heads(state, d, &mut gone);
    if !gone.is_empty() {
        tracing::warn!("the last output is gone from its connector; keeping it");
    }
    changed
}

/// Remove the heads in `gone` while at least one other output stays; what could not go is left in the list.
fn drop_heads(state: &mut Desktop, d: &mut Drm, gone: &mut Vec<crtc::Handle>) -> bool {
    let mut any = false;
    gone.retain(|crtc| {
        let Some(h) = d.heads.get(crtc) else { return false };
        if state.mons.len() < 2 || !state.remove_output(&h.output) {
            return true;
        }
        let h = d.heads.remove(crtc).expect("checked above");
        if let Some(t) = h.wake {
            state.loop_handle.remove(t);
        }
        state.display_handle.remove_global::<Desktop>(h.global);
        let name = h.output.name();
        tracing::info!("output {name} unplugged");
        state.emit(crate::components::hooks::Event::output(&name));
        any = true;
        false
    });
    any
}

/// One connected connector becomes an output on a free crtc, with the mode, position, scale and vrr of its `output =` line.
fn bring_up(state: &mut Desktop, d: &mut Drm, conn: connector::Handle, info: &connector::Info, name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let res = d.drm.resource_handles()?;
    let used: Vec<crtc::Handle> = d.heads.keys().copied().collect();
    let crtc = info
        .encoders()
        .iter()
        .filter_map(|e| d.drm.get_encoder(*e).ok())
        .flat_map(|e| res.filter_crtcs(e.possible_crtcs()))
        .find(|c| !used.contains(c))
        .ok_or("no free crtc")?;
    let want = state.config.outputs.iter().find(|o| o.name == name).cloned();
    let infos: Vec<outputs::ModeInfo> = info.modes().iter().map(|m| { let w = Mode::from(*m); (w.size.w, w.size.h, w.refresh) }).collect();
    let chosen = want.as_ref().and_then(|o| o.mode).and_then(|m| outputs::pick_mode(&infos, m));
    if want.as_ref().is_some_and(|o| o.mode.is_some()) && chosen.is_none() {
        tracing::warn!("output {name}: the configured mode is not offered, using the preferred one");
    }
    let mode = chosen
        .map(|i| &info.modes()[i])
        .or_else(|| info.modes().iter().find(|m| m.mode_type().contains(ModeTypeFlags::PREFERRED)))
        .unwrap_or(&info.modes()[0]);
    let wl_mode = Mode::from(*mode);
    let (w, h) = info.size().unwrap_or((0, 0));
    let output = Output::new(
        name.to_string(),
        PhysicalProperties { size: (w as i32, h as i32).into(), subpixel: info.subpixel().into(), make: "Unknown".into(), model: "Unknown".into(), serial_number: "Unknown".into() },
    );
    let global = output.create_global::<Desktop>(&state.display_handle);
    for m in info.modes() {
        output.add_mode(Mode::from(*m));
    }
    output.set_preferred(wl_mode);
    let scale = want.as_ref().and_then(|o| o.scale).unwrap_or(1.0);
    // the place comes from `add_output`: the config's `pos=`, or right of the screens that are there
    output.change_current_state(Some(wl_mode), None, Some(smithay::output::Scale::Fractional(scale)), None);

    let surface = d.drm.create_surface(crtc, *mode, &[info.handle()])?;
    let allocator = GbmAllocator::new(d.gbm.clone(), GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT);
    let exporter = GbmFramebufferExporter::new(d.gbm.clone(), d.node.into());
    let mut compositor = DrmCompositor::new(
        &output,
        surface,
        None,
        allocator,
        exporter,
        [Fourcc::Argb8888, Fourcc::Abgr8888],
        d.formats.iter().copied(),
        d.drm.cursor_size(),
        Some(d.gbm.clone()),
    )?;
    tracing::info!("output {name} {}x{}@{} scale {scale}", wl_mode.size.w, wl_mode.size.h, wl_mode.refresh / 1000);
    state.add_output(output.clone());
    if let Some(v) = want.as_ref().and_then(|o| o.vrr) {
        use smithay::backend::drm::VrrSupport;
        match compositor.vrr_supported(info.handle()) {
            Ok(VrrSupport::NotSupported) | Err(_) if v => tracing::warn!("output {name}: vrr = on, but the screen or the driver has no adaptive sync"),
            _ => match compositor.use_vrr(v) {
                Ok(()) => tracing::info!("output {name}: vrr {}", if v { "on" } else { "off" }),
                Err(e) => tracing::warn!("output {name}: vrr: {e}"),
            },
        }
    }
    let gamma_len = if state.config.gamma_dry_run { 256 } else { d.drm.get_crtc(crtc).map(|c| c.gamma_length()).unwrap_or(0) };
    tracing::info!("output {name}: gamma table of {gamma_len} steps{}", if gamma_len == 0 { " (none: no night light here)" } else { "" });
    d.heads.insert(crtc, Head { output, global, conn, gamma_len, gamma_applied: Some(Want::Neutral), compositor, last: std::time::Instant::now(), waiting: false, queued: false, wake: None, wake_at: std::time::Instant::now() });
    state.emit(crate::components::hooks::Event::output(name));
    Ok(())
}

/// Steps in the gamma table of the screen `output` is on (0 = it has none).
pub fn gamma_size(state: &Desktop, output: &Output) -> u32 {
    state.drm.as_ref().and_then(|d| d.heads.values().find(|h| h.output == *output)).map_or(0, |h| h.gamma_len)
}

/// Write the colour ramp every screen should have now: a client's (gammastep, wlsunset) first, else the built-in night
/// light, else neutral. Only a change is written. Called once a second, when a client sets or drops a table, and after a VT switch.
pub fn gamma_sync(state: &mut Desktop) {
    use super::gamma;
    use std::hash::{DefaultHasher, Hash, Hasher};
    let c = &state.config;
    let minutes = gamma::parse_hhmm(&super::widgets::now("%H:%M")).unwrap_or(0);
    let k = gamma::kelvin_at(&c.night_light, minutes, c.night_start as u32, c.night_end as u32, c.night_fade as u32, c.night_temp as f64);
    let dry = c.gamma_dry_run;
    let Some(d) = state.drm.as_mut() else { return };
    if !d.active {
        return;
    }
    for (crtc, h) in d.heads.iter_mut().filter(|(_, h)| h.gamma_len > 0) {
        let name = h.output.name();
        let size = h.gamma_len as usize;
        let client = state.gamma_client.get(&name).filter(|r| r.len() == size * 3);
        let want = match client {
            Some(r) => Want::Client({ let mut s = DefaultHasher::new(); r.hash(&mut s); s.finish() }),
            None if k < gamma::DAY_K - 0.5 => Want::Night(k.round() as i64),
            None => Want::Neutral,
        };
        if h.gamma_applied == Some(want) {
            continue;
        }
        let [r, g, b] = match (want, client) {
            (Want::Client(_), Some(t)) => [t[..size].to_vec(), t[size..2 * size].to_vec(), t[2 * size..].to_vec()],
            (Want::Night(kk), _) => gamma::ramp(size, gamma::white_point(kk as f64)),
            _ => gamma::ramp(size, [1.0; 3]),
        };
        let what = match want { Want::Client(_) => "client ramp".to_string(), Want::Night(kk) => format!("night {kk} K"), Want::Neutral => "neutral".into() };
        match if dry { Ok(()) } else { d.drm.set_gamma(*crtc, &r, &g, &b) } {
            Ok(()) => tracing::info!("gamma {name}: {what}{}", if dry { " (dry run)" } else { "" }),
            Err(e) => {
                tracing::warn!("gamma {name}: {what}: {e}; no night light on this screen");
                h.gamma_len = 0;
            }
        }
        h.gamma_applied = Some(want);
    }
}

/// Look at the connectors again (`ctl output rescan`, a udev change, a return to the VT) and redraw what changed.
pub fn rescan(state: &mut Desktop) -> String {
    let Some(mut d) = state.drm.take() else { return "error: no DRM backend (a nested window has one fixed screen)".into() };
    let changed = scan(state, &mut d);
    state.drm = Some(d);
    if changed {
        state.retile();
        state.bar_dirty = true;
        kick(state);
    }
    format!("ok {} output(s){}", state.mons.len(), if changed { ", changed" } else { "" })
}

/// Draw after a vblank, but not sooner than `max_fps` allows (0 = at once). The frame lands on a later vblank, so the real rate
/// is the refresh divided by a whole number; adaptive sync follows the draw time exactly.
fn render_paced(state: &mut Desktop, crtc: crtc::Handle) {
    let cap = state.config.max_fps;
    let Some(h) = state.drm.as_mut().and_then(|d| d.heads.get_mut(&crtc)) else { return };
    let wait = pace_wait(cap, h.last.elapsed());
    if wait.is_zero() {
        return render(state, crtc);
    }
    if h.waiting {
        return;
    }
    h.waiting = true;
    state.loop_handle.insert_source(Timer::from_duration(wait), move |_, _, s| {
        if let Some(h) = s.drm.as_mut().and_then(|d| d.heads.get_mut(&crtc)) {
            h.waiting = false;
        }
        render(s, crtc);
        TimeoutAction::Drop
    }).ok();
}

/// How long to hold the next draw back so that at most `cap` frames a second are drawn, given the time since the last draw.
fn pace_wait(cap: i32, since: Duration) -> Duration {
    if cap <= 0 {
        return Duration::ZERO;
    }
    Duration::from_micros(1_000_000 / cap as u64).saturating_sub(since)
}

/// How long an output waits before it tries again after an error or while a spring moves: 16 ms, or the frame period when `max_fps` is lower.
fn idle_poll(cap: i32) -> Duration {
    Duration::from_millis(16).max(pace_wait(cap, Duration::ZERO))
}

/// Something changed that has to be drawn: draw on the next turn of the loop. An output with a frame already on its way
/// (or a delayed draw waiting for `max_fps`) is left alone: its vblank draws the change.
pub fn kick(state: &mut Desktop) {
    let handle = state.loop_handle.clone();
    let Some(d) = state.drm.as_mut() else { return };
    for (crtc, h) in d.heads.iter_mut().filter(|(_, h)| !h.queued && !h.waiting) {
        arm(&handle, h, *crtc, Duration::ZERO);
    }
}

/// After every turn of the loop: whatever woke it (a protocol request, a timer, a pipe, a socket) may have changed what is
/// on screen, so look once, unless this turn was our own draw. That is what makes the idle event driven: no poll, a draw
/// per wake-up at most, and none when nothing happened. A change that lands in the same turn as a draw but is dispatched
/// after it waits for the next wake-up (the clock ticks every second).
pub fn turn(state: &mut Desktop) {
    state.refresh_pointer_focus();
    if !std::mem::take(&mut state.drawn) {
        kick(state);
    }
    state.life_poke();
}

/// Schedule the next draw of `head` after `delay`, replacing the one that is scheduled.
fn arm(handle: &smithay::reexports::calloop::LoopHandle<'static, Desktop>, head: &mut Head, crtc: crtc::Handle, delay: Duration) {
    // a draw already due as soon as this one stays: replacing a timer that is about to fire is what made calloop warn about
    // "an event for a non-existent source" once a second
    let due = std::time::Instant::now() + delay;
    if head.wake.is_some() && head.wake_at <= due {
        return;
    }
    head.wake_at = due;
    if let Some(t) = head.wake.take() {
        handle.remove(t);
    }
    head.wake = handle.insert_source(Timer::from_duration(delay), move |_, _, s| {
        if let Some(h) = s.drm.as_mut().and_then(|d| d.heads.get_mut(&crtc)) {
            h.wake = None;
        }
        render(s, crtc);
        TimeoutAction::Drop
    }).ok();
}

/// Draw one output and queue the frame. When nothing changed no vblank comes and nothing is scheduled: the next wake-up
/// (`turn`) looks again.
fn render(state: &mut Desktop, crtc: crtc::Handle) {
    state.drawn = true;
    // the overlay needs `&mut Desktop` and the renderer at once: lift the backend out of the state meanwhile
    let Some(mut d) = state.drm.take() else { return };
    render_with(state, &mut d, crtc);
    state.drm = Some(d);
}

fn render_with(state: &mut Desktop, d: &mut Drm, crtc: crtc::Handle) {
    let pointer = state.pointer_loc;
    if !d.active {
        return;
    }
    let Some(head) = d.heads.get_mut(&crtc) else { return };
    head.last = std::time::Instant::now();
    tracing::trace!(target: "fd_draw", "{}", head.output.name());
    let output = head.output.clone();
    let Some(geo) = state.space.output_geometry(&output) else { return };

    super::capture::service(state, &mut d.renderer, &output);

    // with the login panel up: no cursor, no windows, no layer surfaces; a locked session shows the locker's surface and the cursor
    let login = state.login.is_some();
    let locked = login || state.sess_lock.is_some();
    let mut elements: Vec<Elem> = Vec::new();
    // logical pixels of this output times `scale` are its device pixels
    let scale = output.current_scale().fractional_scale();
    if !login && geo.to_f64().contains(pointer) {
        let at = (pointer - geo.loc.to_f64()).to_physical(scale);
        match &state.cursor_status {
            // a client that hides the cursor (a game, a video, a lock)
            CursorImageStatus::Hidden => {}
            // a client that draws its own cursor: its surface, moved by the hotspot
            CursorImageStatus::Surface(surface) if surface.alive() => {
                let hot = with_states(surface, |s| {
                    s.data_map.get::<Mutex<CursorImageAttributes>>().map(|a| a.lock().unwrap().hotspot).unwrap_or_default()
                });
                let at = at - hot.to_f64().to_physical(scale);
                elements.extend(
                    render_elements_from_surface_tree::<_, Elem>(&mut d.renderer, surface, at.to_i32_round(), scale, 1.0, Kind::Cursor),
                );
            }
            // hidden while typing (`hide_cursor_typing`), back with the next movement
            _ if state.cursor_typing && state.config.hide_cursor_typing => {}
            // a shape by name (cursor-shape): from the XCursor theme, moved by the hotspot of the image
            CursorImageStatus::Named(icon) if d.cursors.get(*icon).is_some() => {
                let shape = d.cursors.get(*icon).expect("checked above");
                let at = at - smithay::utils::Point::<f64, smithay::utils::Physical>::from((shape.hot.0 as f64, shape.hot.1 as f64));
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    &mut d.renderer, at, &shape.buffer, None, None, None, Kind::Cursor,
                ) {
                    elements.push(e.into());
                }
            }
            // no such shape in the theme, or the default: the built-in arrow
            _ => {
                if let Ok(e) = MemoryRenderBufferRenderElement::from_buffer(
                    &mut d.renderer, at, &d.cursor, None, None, None, Kind::Cursor,
                ) {
                    elements.push(e.into());
                }
            }
        }
    }
    if let Some(l) = &state.sess_lock {
        for s in l.surfaces_of(&output) {
            elements.extend(render_elements_from_surface_tree::<_, Elem>(&mut d.renderer, s, (0, 0), scale, 1.0, Kind::Unspecified));
        }
    } else {
        let ov = super::bar::overlay(state, &mut d.renderer, &output);
        elements.extend(ov.into_iter().map(Elem::from));
    }
    if !locked {
        // this also collects the layer surfaces, whatever spaces it is given
        match space_render_elements(&mut d.renderer, [&state.space], &output, 1.0) {
            Ok(v) => elements.extend(v.into_iter().map(Elem::from)),
            Err(e) => tracing::warn!("render elements: {e}"),
        }
    }

    let clear = if locked { [0.0, 0.0, 0.0, 1.0] } else { state.config.background };
    let mut failed = false;
    match head.compositor.render_frame(&mut d.renderer, &elements, clear, FrameFlags::DEFAULT) {
        Ok(r) => {
            if !r.is_empty {
                tracing::trace!(target: "fd_flip", "{}", head.output.name());
                // the clients whose surfaces are on this screen and got a new frame are told when it is shown
                let mut fb = OutputPresentationFeedback::new(&output);
                for w in state.space.elements().filter(|w| state.space.outputs_for_element(w).contains(&output)) {
                    w.take_presentation_feedback(&mut fb, |_, _| Some(output.clone()), |_, _| Pres::Vsync);
                }
                match head.compositor.queue_frame(Some(fb)) {
                    Ok(()) => {
                        head.queued = true;
                        // one line, once: how long the desktop took from its own start to a first frame on a screen
                        static FIRST: std::sync::Once = std::sync::Once::new();
                        FIRST.call_once(|| tracing::info!("first frame queued {} ms after start", state.start_time.elapsed().as_millis()));
                    }
                    Err(e) => {
                        tracing::warn!("queue_frame: {e}");
                        failed = true;
                    }
                }
            }
        }
        Err(e) => {
            tracing::warn!("render_frame: {e}");
            failed = true;
        }
    }

    if !failed {
        state.session_lock_drawn(&output);
    }
    let t = state.start_time.elapsed();
    state.space.elements().for_each(|w| w.send_frame(&output, t, Some(Duration::ZERO), |_, _| Some(output.clone())));
    state.layer_frames(&output, t);
    state.space.refresh();
    state.popups.cleanup();
    let _ = state.display_handle.flush_clients();

    // an error leaves no vblank to wait for, and a spring still moving may draw the same pixels twice: look again shortly.
    // Otherwise an idle screen schedules nothing at all.
    let retry = failed || state.animating;
    if let Some(h) = d.heads.get_mut(&crtc).filter(|h| retry && !h.queued) {
        arm(&state.loop_handle, h, crtc, idle_poll(state.config.max_fps));
    }
}

/// The frame is on the screen: tell every `wp_presentation_feedback` that asked, with the time of the flip.
fn presented(mut fb: OutputPresentationFeedback, meta: Option<smithay::backend::drm::DrmEventMetadata>) {
    use smithay::backend::drm::{DrmEventMetadata, DrmEventTime};
    let refresh = fb
        .output()
        .and_then(|o| o.current_mode())
        .filter(|m| m.refresh > 0)
        .map(|m| Refresh::fixed(Duration::from_nanos(1_000_000_000_000 / m.refresh as u64)))
        .unwrap_or(Refresh::Unknown);
    match meta {
        // the kernel stamped the flip itself, on the clock we told the clients about
        Some(DrmEventMetadata { time: DrmEventTime::Monotonic(t), sequence }) => {
            fb.presented::<_, smithay::utils::Monotonic>(t, refresh, sequence as u64, Pres::Vsync | Pres::HwClock | Pres::HwCompletion);
        }
        // no stamp, or one on another clock: the time we saw the event, which is a little late
        m => {
            let now = smithay::utils::Clock::<smithay::utils::Monotonic>::new().now();
            fb.presented::<_, smithay::utils::Monotonic>(now, refresh, m.map_or(0, |m| m.sequence as u64), Pres::Vsync);
        }
    }
}

impl Drm {
    /// `cursor_size` changed in the config.
    pub fn set_cursor_size(&mut self, configured: i32) {
        self.cursors.resize(configured);
    }

    /// Can the renderer import this client buffer? (answers `zwp_linux_dmabuf_v1` create requests)
    pub fn import_dmabuf(&mut self, d: &smithay::backend::allocator::dmabuf::Dmabuf) -> bool {
        use smithay::backend::renderer::ImportDma;
        self.renderer.import_dmabuf(d, None).is_ok()
    }

    pub fn change_vt(&mut self, vt: i32) {
        if let Err(e) = self.session.change_vt(vt) {
            tracing::warn!("vt switch to {vt}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cap_holds_a_draw_back_only_when_it_came_too_soon() {
        assert_eq!(pace_wait(0, Duration::ZERO), Duration::ZERO);
        assert_eq!(pace_wait(60, Duration::from_millis(30)), Duration::ZERO);
        assert_eq!(pace_wait(30, Duration::from_millis(10)), Duration::from_micros(33_333 - 10_000));
    }

    #[test]
    fn an_idle_screen_polls_at_the_cap_not_faster() {
        assert_eq!(idle_poll(0), Duration::from_millis(16));
        assert_eq!(idle_poll(144), Duration::from_millis(16));
        assert_eq!(idle_poll(30), Duration::from_micros(33_333));
    }

    /// With `FD_ORACLE_PACE=file` (lean4/run): `cap since -> wait idle` in µs, the lines `oracle pace` of the Lean model prints.
    #[test]
    fn oracle_pace() {
        let Some(path) = std::env::var_os("FD_ORACLE_PACE") else { return };
        let mut out = String::new();
        for cap in [-5, 0, 1, 2, 24, 30, 59, 60, 62, 63, 75, 120, 144, 240, 999, 1_000_000, 1_000_001, 5_000_000] {
            for since in [0u64, 1, 999, 4166, 8333, 10_000, 16_000, 16_666, 16_667, 33_333, 33_334, 500_000, 999_999, 1_000_000, 2_000_000] {
                let wait = pace_wait(cap, Duration::from_micros(since)).as_micros();
                out += &format!("{cap} {since} -> {wait} {}\n", idle_poll(cap).as_micros());
            }
        }
        std::fs::write(path, out).unwrap();
    }
}
