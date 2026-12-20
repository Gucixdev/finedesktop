//! wlr-gamma-control-unstable-v1: gammastep, wlsunset and the like set the colour ramp of a screen. One control per screen;
//! its ramp wins over the built-in night light for as long as the control lives, and the screen goes back when it is destroyed
//! or its client leaves. The ramps are written by `compositor_drm::gamma_sync`.

use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
};

use smithay::{
    output::Output,
    reexports::{
        wayland_protocols_wlr::gamma_control::v1::server::{
            zwlr_gamma_control_manager_v1::{self, ZwlrGammaControlManagerV1},
            zwlr_gamma_control_v1::{self, ZwlrGammaControlV1},
        },
        wayland_server::{backend::ClientId, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource},
    },
};

use crate::{components::compositor_drm, Desktop};

/// Per control: which screen it is for, how many steps its table has, and whether it is the one that counts (a second
/// control for a screen that is taken, or a screen without a table, is told `failed` and stays inert).
pub struct GammaData {
    name: String,
    size: u32,
    live: bool,
}

impl GlobalDispatch<ZwlrGammaControlManagerV1, ()> for Desktop {
    fn can_view(client: Client, _: &()) -> bool {
        !crate::state::sandboxed(&client)
    }

    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<ZwlrGammaControlManagerV1>, _: &(), init: &mut DataInit<'_, Self>) {
        init.init(resource, ());
    }
}

impl Dispatch<ZwlrGammaControlManagerV1, ()> for Desktop {
    fn request(state: &mut Self, _: &Client, _: &ZwlrGammaControlManagerV1, request: zwlr_gamma_control_manager_v1::Request, _: &(), _: &DisplayHandle, init: &mut DataInit<'_, Self>) {
        let zwlr_gamma_control_manager_v1::Request::GetGammaControl { id, output } = request else { return };
        let out = Output::from_resource(&output);
        let name = out.as_ref().map(Output::name).unwrap_or_default();
        let size = out.as_ref().map_or(0, |o| compositor_drm::gamma_size(state, o));
        let taken = state.gamma_claim.get(&name).is_some_and(|c| c.is_alive());
        let live = size > 0 && !taken;
        let ctl = init.init(id, GammaData { name: name.clone(), size, live });
        if live {
            ctl.gamma_size(size);
            state.gamma_claim.insert(name, ctl);
        } else {
            ctl.failed();
        }
    }
}

impl Dispatch<ZwlrGammaControlV1, GammaData> for Desktop {
    fn request(state: &mut Self, _: &Client, ctl: &ZwlrGammaControlV1, request: zwlr_gamma_control_v1::Request, data: &GammaData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let zwlr_gamma_control_v1::Request::SetGamma { fd } = request else { return };
        if !data.live {
            return;
        }
        // three ramps of `size` native-endian u16, read from the start of the file
        let mut bytes = vec![0u8; data.size as usize * 3 * 2];
        let mut f = File::from(fd);
        let _ = f.seek(SeekFrom::Start(0));
        if f.read_exact(&mut bytes).is_err() {
            ctl.post_error(zwlr_gamma_control_v1::Error::InvalidGamma, "the table is shorter than 3 * gamma_size * 2 bytes");
            return;
        }
        let ramp: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_ne_bytes([c[0], c[1]])).collect();
        state.gamma_client.insert(data.name.clone(), ramp);
        compositor_drm::gamma_sync(state);
    }

    fn destroyed(state: &mut Self, _: ClientId, ctl: &ZwlrGammaControlV1, data: &GammaData) {
        // only the live control owns the screen; an inert one going away changes nothing
        if data.live && state.gamma_claim.get(&data.name).is_some_and(|c| c == ctl) {
            state.gamma_claim.remove(&data.name);
            state.gamma_client.remove(&data.name);
            compositor_drm::gamma_sync(state);
        }
    }
}
