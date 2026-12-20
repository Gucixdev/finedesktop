//! XWayland: X11 programs (Steam, Wine, old toolkits, most games) as ordinary windows. smithay starts the X server
//! (rootless: no root window, every X window is one of ours) and the window manager half lives in `handlers/xwayland.rs`.
//! `xwayland = off` in the config skips all of it. `DISPLAY` is set for the programs we start once the server is ready.

use smithay::{
    reexports::calloop::LoopHandle,
    xwayland::{X11Wm, XWayland, XWaylandEvent},
};

use crate::Desktop;

pub fn start(state: &mut Desktop, handle: &LoopHandle<'static, Desktop>) {
    if !state.config.xwayland {
        return;
    }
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
    if let Err(e) = inserted {
        tracing::warn!("xwayland: {e}");
    }
}
