//! Screen capture by other programs: `ext-image-copy-capture-v1` on output sources (grim, OBS, the screen sharing of
//! browsers through a portal). A client asks for a frame, the next draw of that output renders it into the client's shm
//! buffer (`components/capture.rs`, the same offscreen render as `ctl screenshot`: bar, windows, panels, no cursor).
//! Toplevel sources and dmabuf buffers are not offered. `screencopy = off` hides the protocol from every client.

use smithay::{
    output::{Output, WeakOutput},
    reexports::wayland_server::protocol::wl_shm,
    wayland::{
        image_capture_source::{ImageCaptureSource, ImageCaptureSourceHandler, OutputCaptureSourceHandler, OutputCaptureSourceState},
        image_copy_capture::{BufferConstraints, Frame, ImageCopyCaptureHandler, ImageCopyCaptureState, Session, SessionRef},
    },
};

use crate::Desktop;

impl ImageCaptureSourceHandler for Desktop {}

impl OutputCaptureSourceHandler for Desktop {
    fn output_capture_source_state(&mut self) -> &mut OutputCaptureSourceState {
        &mut self.output_capture_source
    }

    fn output_source_created(&mut self, source: ImageCaptureSource, output: &Output) {
        source.user_data().insert_if_missing(|| output.downgrade());
    }
}

/// The output a capture source was made from, while it still exists.
pub fn output_of(source: &ImageCaptureSource) -> Option<Output> {
    source.user_data().get::<WeakOutput>()?.upgrade()
}

impl ImageCopyCaptureHandler for Desktop {
    fn image_copy_capture_state(&mut self) -> &mut ImageCopyCaptureState {
        &mut self.image_copy_capture
    }

    fn capture_constraints(&mut self, source: &ImageCaptureSource) -> Option<BufferConstraints> {
        let mode = output_of(source)?.current_mode()?;
        Some(BufferConstraints {
            size: (mode.size.w, mode.size.h).into(),
            shm: vec![wl_shm::Format::Xrgb8888, wl_shm::Format::Argb8888],
            dma: None,
        })
    }

    fn new_session(&mut self, session: Session) {
        self.copy_sessions.push(session);
    }

    fn frame(&mut self, session: &SessionRef, frame: Frame) {
        match output_of(&session.source()) {
            Some(output) => {
                self.copy_frames.push((output, frame));
                // an idle desktop draws nothing: ask for the draw that serves the frame
                crate::components::compositor_drm::kick(self);
            }
            None => frame.fail(smithay::reexports::wayland_protocols::ext::image_copy_capture::v1::server::ext_image_copy_capture_frame_v1::FailureReason::Stopped),
        }
    }

    fn session_destroyed(&mut self, session: SessionRef) {
        // the library has failed the frames of that session already
        self.copy_sessions.retain(|s| *s != session);
        self.copy_frames.retain(|(_, f)| !f.has_failed());
    }
}
