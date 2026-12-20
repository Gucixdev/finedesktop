//! wlr-screencopy-unstable-v1: `wf-recorder`, older OBS, `grim` before it learned ext-image-copy-capture, and most screenshot
//! tools of wlroots desktops. smithay has no server side for it, so this is hand-written, next to `handlers/capture.rs`
//! (the newer protocol) and served by the same render (`components/capture.rs`): shm buffers only, no cursor, no dmabuf.
//! A frame asked with `copy_with_damage` waits for the next draw of its screen (the whole frame counts as damaged), so a
//! recorder of an idle screen costs nothing; the first frame of a client is served at once. `screencopy = off` hides it.

use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use smithay::{
    output::{Output, WeakOutput},
    reexports::{
        wayland_protocols_wlr::screencopy::v1::server::{
            zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
            zwlr_screencopy_manager_v1::{self, ZwlrScreencopyManagerV1},
        },
        wayland_server::{
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
            protocol::{wl_buffer::WlBuffer, wl_shm},
        },
    },
    utils::{Physical, Rectangle},
    wayland::shm::{BufferData, with_buffer_contents},
};

use crate::{Desktop, components::compositor_drm};

/// A frame whose buffer arrived: served by the next draw of `output`.
pub struct Pending {
    pub output: Output,
    pub frame: ZwlrScreencopyFrameV1,
    pub buffer: WlBuffer,
    /// the part of the screen, in pixels of the screen's mode
    pub region: Rectangle<i32, Physical>,
    pub damage: bool,
}

pub struct FrameData {
    output: Option<WeakOutput>,
    region: Rectangle<i32, Physical>,
    used: AtomicBool,
    /// shared by all frames of one manager: has this client got a frame yet
    served: Arc<AtomicBool>,
}

impl GlobalDispatch<ZwlrScreencopyManagerV1, bool> for Desktop {
    fn bind(_: &mut Self, _: &DisplayHandle, _: &Client, resource: New<ZwlrScreencopyManagerV1>, _: &bool, init: &mut DataInit<'_, Self>) {
        init.init(resource, Arc::new(AtomicBool::new(false)));
    }

    fn can_view(client: Client, on: &bool) -> bool {
        *on && !crate::state::sandboxed(&client)
    }
}

impl Dispatch<ZwlrScreencopyManagerV1, Arc<AtomicBool>> for Desktop {
    fn request(_: &mut Self, _: &Client, _: &ZwlrScreencopyManagerV1, request: zwlr_screencopy_manager_v1::Request, served: &Arc<AtomicBool>, _: &DisplayHandle, init: &mut DataInit<'_, Self>) {
        let (frame, output, area) = match request {
            zwlr_screencopy_manager_v1::Request::CaptureOutput { frame, output, .. } => (frame, output, None),
            zwlr_screencopy_manager_v1::Request::CaptureOutputRegion { frame, output, x, y, width, height, .. } => (frame, output, Some((x, y, width, height))),
            _ => return,
        };
        let out = Output::from_resource(&output);
        let mode = out.as_ref().and_then(|o| o.current_mode());
        let full = mode.map(|m| Rectangle::from_size(m.size));
        // a region is in logical units of the screen; the buffer is in its pixels
        let region = match (full, area, out.as_ref()) {
            (Some(full), Some((x, y, w, h)), Some(o)) => {
                let s = o.current_scale().fractional_scale();
                let px = |v: i32| (f64::from(v) * s).round() as i32;
                Rectangle::<i32, Physical>::new((px(x), px(y)).into(), (px(w), px(h)).into()).intersection(full)
            }
            (full, None, _) => full,
            _ => None,
        };
        let data = FrameData {
            output: out.as_ref().map(Output::downgrade),
            region: region.unwrap_or_default(),
            used: AtomicBool::new(false),
            served: served.clone(),
        };
        let f = init.init(frame, data);
        match region {
            Some(r) if r.size.w > 0 && r.size.h > 0 => {
                f.buffer(wl_shm::Format::Xrgb8888, r.size.w as u32, r.size.h as u32, r.size.w as u32 * 4);
                if f.version() >= 3 {
                    f.buffer_done();
                }
            }
            // no such screen, or a region outside it
            _ => f.failed(),
        }
    }
}

impl Dispatch<ZwlrScreencopyFrameV1, FrameData> for Desktop {
    fn request(state: &mut Self, _: &Client, frame: &ZwlrScreencopyFrameV1, request: zwlr_screencopy_frame_v1::Request, data: &FrameData, _: &DisplayHandle, _: &mut DataInit<'_, Self>) {
        let (buffer, damage) = match request {
            zwlr_screencopy_frame_v1::Request::Copy { buffer } => (buffer, false),
            zwlr_screencopy_frame_v1::Request::CopyWithDamage { buffer } => (buffer, true),
            _ => return,
        };
        if data.used.swap(true, Ordering::Relaxed) {
            frame.post_error(zwlr_screencopy_frame_v1::Error::AlreadyUsed, "the frame was copied already");
            return;
        }
        let Some(output) = data.output.as_ref().and_then(WeakOutput::upgrade) else {
            frame.failed();
            return;
        };
        let (w, h) = (data.region.size.w, data.region.size.h);
        let fits = with_buffer_contents(&buffer, |_, len, d: BufferData| {
            matches!(d.format, wl_shm::Format::Xrgb8888 | wl_shm::Format::Argb8888)
                && d.width == w
                && d.height == h
                && d.stride >= w * 4
                && d.offset >= 0
                && (d.offset as usize) + d.stride as usize * h as usize <= len
        })
        .unwrap_or(false);
        if !fits {
            frame.post_error(zwlr_screencopy_frame_v1::Error::InvalidBuffer, "the buffer does not match the size, format and stride that were announced");
            return;
        }
        let first = !data.served.swap(true, Ordering::Relaxed);
        state.wlr_frames.push(Pending { output, frame: frame.clone(), buffer, region: data.region, damage });
        // an idle desktop draws nothing: ask for the draw that serves a plain copy and the first frame of a client
        if !damage || first {
            compositor_drm::kick(state);
        }
    }

    fn destroyed(state: &mut Self, _: smithay::reexports::wayland_server::backend::ClientId, frame: &ZwlrScreencopyFrameV1, _: &FrameData) {
        state.wlr_frames.retain(|p| p.frame != *frame);
    }
}
