//! XWayland: X11 programs (Steam, Wine, old toolkits, most games) as ordinary windows. smithay starts the X server
//! (rootless: no root window, every X window is one of ours) and the window manager half lives in `handlers/xwayland.rs`.
//! `xwayland = off` in the config skips all of it. `DISPLAY` is set for the programs we start once the server is ready.

use smithay::{
    reexports::calloop::LoopHandle,
    xwayland::{X11Wm, XWayland, XWaylandEvent},
};

use crate::Desktop;

/// More than this many starts in `WINDOW` and the desktop stops trying: an X server that dies at once would otherwise loop.
const MAX_STARTS: usize = 4;
const WINDOW: std::time::Duration = std::time::Duration::from_secs(60);
const DELAY: std::time::Duration = std::time::Duration::from_millis(500);

/// The X server died (the window manager lost its connection): its windows are gone, start a new server after a short
/// pause. Programs that were using the old one have lost their windows, as with any X server that crashes; new ones find
/// the new `DISPLAY`.
pub fn restart(state: &mut Desktop) {
    state.xwm = None;
    if let Some(token) = state.xwayland_source.take() {
        state.loop_handle.remove(token);
    }
    let now = std::time::Instant::now();
    state.xwayland_starts.retain(|t| now.duration_since(*t) < WINDOW);
    if state.xwayland_starts.len() >= MAX_STARTS {
        tracing::warn!("xwayland: it died {MAX_STARTS} times in a minute, X11 programs will not run until the desktop restarts");
        return;
    }
    let handle = state.loop_handle.clone();
    let timer = smithay::reexports::calloop::timer::Timer::from_duration(DELAY);
    let again = handle.clone();
    let _ = handle.insert_source(timer, move |_, _, state| {
        start(state, &again);
        smithay::reexports::calloop::timer::TimeoutAction::Drop
    });
}

pub fn start(state: &mut Desktop, handle: &LoopHandle<'static, Desktop>) {
    if !state.config.xwayland {
        return;
    }
    state.xwayland_starts.push(std::time::Instant::now());
    // the sockets live in /tmp/.X11-unix, which a fresh system (or a read-only root with a tmpfs /tmp) may not have yet
    {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::path::Path::new("/tmp/.X11-unix");
        if !dir.exists() && std::fs::create_dir_all(dir).is_ok() {
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o1777));
        }
    }
    let spawned = XWayland::spawn(
        &state.display_handle,
        None,
        std::iter::empty::<(String, String)>(),
        std::iter::empty::<String>(),
        true,
        std::process::Stdio::null(),
        std::process::Stdio::null(),
        |_| {},
    );
    let (xwayland, client) = match spawned {
        Ok(v) => v,
        Err(e) => {
            tracing::warn!("xwayland: {e} (X11 programs will not run)");
            return;
        }
    };
    let wm_handle = handle.clone();
    let inserted = handle.insert_source(xwayland, move |event, _, state| match event {
        XWaylandEvent::Ready { x11_socket, display_number } => {
            match X11Wm::start_wm(wm_handle.clone(), &state.display_handle, x11_socket, client.clone()) {
                Ok(wm) => {
                    state.xwm = Some(wm);
                    // children started from now on find the X server
                    unsafe { std::env::set_var("DISPLAY", format!(":{display_number}")) };
                    tracing::info!(display = display_number, "xwayland ready");
                }
                Err(e) => tracing::warn!("xwayland: window manager: {e}"),
            }
        }
        XWaylandEvent::Error => tracing::warn!("xwayland: the X server exited while starting"),
    });
    match inserted {
        Ok(token) => state.xwayland_source = Some(token),
        Err(e) => tracing::warn!("xwayland: {e}"),
    }
}
