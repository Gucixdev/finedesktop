//! wlr-foreign-toplevel-management-unstable-v1: the window list for taskbars and switchers of wlroots desktops (waybar's
//! `wlr/taskbar`, `rofi -show window`, `wlrctl`). smithay has no server side, so it is hand-written here. It reads what the
//! desktop already tracks (`diff_events` calls `sync` after every change): title, app id, the monitor a window is on, and which
//! one has the focus. A program may ask to activate (= `ctl win ID focus`) or close a window; maximize, minimize and
//! fullscreen requests are ignored because the desktop has no such states (the layout decides). Hidden from sandboxed clients.

use std::collections::HashMap;

use smithay::reexports::{
    wayland_protocols_wlr::foreign_toplevel::v1::server::{
        zwlr_foreign_toplevel_handle_v1::{self, ZwlrForeignToplevelHandleV1},
        zwlr_foreign_toplevel_manager_v1::{self, ZwlrForeignToplevelManagerV1},
    },
    wayland_server::{backend::ClientId, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource},
};

use crate::Desktop;

/// What one client was told about one window.
struct Sent {
    handle: ZwlrForeignToplevelHandleV1,
    title: String,
    app: String,
    output: Option<String>,
    active: bool,
}

/// One bound manager and the windows it has announced, by window id.
pub struct Mgr {
    res: ZwlrForeignToplevelManagerV1,
    wins: HashMap<u32, Sent>,
}

impl GlobalDispatch<ZwlrForeignToplevelManagerV1, ()> for Desktop {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::state::sandboxed(&client)
    }

    fn bind(state: &mut Self, _: &DisplayHandle, _: &Client, resource: New<ZwlrForeignToplevelManagerV1>, _: &(), init: &mut DataInit<'_, Self>) {
        let res = init.init(resource, ());
        state.toplevel_mgrs.push(Mgr { res, wins: HashMap::new() });
        // the new client hears about the windows that exist already
        sync(state);
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for Desktop {
    fn request(state: &mut Self, _: &Client, res: &ZwlrForeignToplevelManagerV1, request: zwlr_foreign_toplevel_manager_v1::Request, _: &(), _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        if let zwlr_foreign_toplevel_manager_v1::Request::Stop = request {
            res.finished();
            state.toplevel_mgrs.retain(|m| m.res != *res);
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, res: &ZwlrForeignToplevelManagerV1, _: &()) {
        state.toplevel_mgrs.retain(|m| m.res != *res);
    }
}

impl Dispatch<ZwlrForeignToplevelHandleV1, u32> for Desktop {
    fn request(state: &mut Self, _: &Client, _: &ZwlrForeignToplevelHandleV1, request: zwlr_foreign_toplevel_handle_v1::Request, id: &u32, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        match request {
            zwlr_foreign_toplevel_handle_v1::Request::Activate { .. } => {
                state.win_cmd(&format!("{id} focus"));
            }
            zwlr_foreign_toplevel_handle_v1::Request::Close => {
                state.win_cmd(&format!("{id} close"));
            }
            // no maximized, minimized or fullscreen state here: the layout places every window
            _ => {}
        }
    }

    fn destroyed(state: &mut Self, _: ClientId, handle: &ZwlrForeignToplevelHandleV1, id: &u32) {
        for m in &mut state.toplevel_mgrs {
            if m.wins.get(id).is_some_and(|s| s.handle == *handle) {
                m.wins.remove(id);
            }
        }
    }
}

fn state_bytes(active: bool) -> Vec<u8> {
    // the `state` enum: maximized 0, minimized 1, activated 2, fullscreen 3; an array of u32
    if active { 2u32.to_ne_bytes().to_vec() } else { Vec::new() }
}

/// Bring every client's list in line with the windows now.
pub fn sync(state: &mut Desktop) {
    state.toplevel_mgrs.retain(|m| m.res.is_alive());
    if state.toplevel_mgrs.is_empty() {
        return;
    }
    let focus = state.focused().map(|(_, w)| Desktop::win_info(w).0);
    // id, app, title, monitor
    let mut now: Vec<(u32, String, String, String)> = Vec::new();
    for m in &state.mons {
        for w in m.ws.iter().flat_map(|ws| ws.clients.iter()) {
            let (id, app, title) = Desktop::win_info(w);
            if id != 0 {
                now.push((id, app, title, m.output.name()));
            }
        }
    }
    let dh = state.display_handle.clone();
    let outputs: Vec<smithay::output::Output> = state.mons.iter().map(|m| m.output.clone()).collect();
    for mgr in &mut state.toplevel_mgrs {
        let Some(client) = mgr.res.client() else { continue };
        let wl_outputs = |name: &str| -> Vec<smithay::reexports::wayland_server::protocol::wl_output::WlOutput> {
            outputs.iter().filter(|o| o.name() == name).flat_map(|o| o.client_outputs(&client)).collect()
        };
        // windows that are gone
        let gone: Vec<u32> = mgr.wins.keys().filter(|id| !now.iter().any(|n| n.0 == **id)).copied().collect();
        for id in gone {
            if let Some(s) = mgr.wins.remove(&id) {
                s.handle.closed();
            }
        }
        for (id, app, title, mon) in &now {
            let active = focus == Some(*id);
            match mgr.wins.get_mut(id) {
                None => {
                    let Ok(handle) = client.create_resource::<ZwlrForeignToplevelHandleV1, u32, Desktop>(&dh, mgr.res.version(), *id) else { continue };
                    mgr.res.toplevel(&handle);
                    handle.title(title.clone());
                    handle.app_id(app.clone());
                    for o in wl_outputs(mon) {
                        handle.output_enter(&o);
                    }
                    handle.state(state_bytes(active));
                    handle.done();
                    mgr.wins.insert(*id, Sent { handle, title: title.clone(), app: app.clone(), output: Some(mon.clone()), active });
                }
                Some(s) => {
                    let mut changed = false;
                    if s.title != *title {
                        s.handle.title(title.clone());
                        s.title = title.clone();
                        changed = true;
                    }
                    if s.app != *app {
                        s.handle.app_id(app.clone());
                        s.app = app.clone();
                        changed = true;
                    }
                    if s.output.as_deref() != Some(mon.as_str()) {
                        if let Some(old) = &s.output {
                            for o in wl_outputs(old) {
                                s.handle.output_leave(&o);
                            }
                        }
                        for o in wl_outputs(mon) {
                            s.handle.output_enter(&o);
                        }
                        s.output = Some(mon.clone());
                        changed = true;
                    }
                    if s.active != active {
                        s.handle.state(state_bytes(active));
                        s.active = active;
                        changed = true;
                    }
                    if changed {
                        s.handle.done();
                    }
                }
            }
        }
    }
}
