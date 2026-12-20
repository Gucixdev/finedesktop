//! `ext-session-lock-v1`: a locker program (swaylock and the like) takes the whole screen. While it holds the session
//! nothing else is drawn but its surfaces (and the cursor), every key goes to it, no binding works. The lock is confirmed
//! once every monitor has drawn the cleared frame. If the locker dies without unlocking the screen stays locked, as the
//! protocol says; `finedesktop ctl quit` from another VT is the way out.

use std::collections::HashSet;

use smithay::{
    output::Output,
    reexports::wayland_server::protocol::{wl_output::WlOutput, wl_surface::WlSurface},
    utils::{Logical, Point},
    wayland::session_lock::{LockSurface, SessionLockHandler, SessionLockManagerState, SessionLocker},
};

use crate::Desktop;

pub struct SessLock {
    surfaces: Vec<(Output, LockSurface)>,
    /// held until every monitor has drawn the cleared frame
    pending: Option<SessionLocker>,
    drawn: HashSet<String>,
}

impl SessLock {
    pub fn surfaces_of<'a>(&'a self, output: &'a Output) -> impl Iterator<Item = &'a WlSurface> {
        self.surfaces.iter().filter(move |(o, s)| o == output && s.alive()).map(|(_, s)| s.wl_surface())
    }

    /// The locker's surface under `pos` and where it starts (the monitor's corner).
    pub fn surface_at(&self, state: &Desktop, pos: Point<f64, Logical>) -> Option<(WlSurface, Point<i32, Logical>)> {
        let (o, s) = self.surfaces.iter().find(|(o, s)| s.alive() && state.space.output_geometry(o).is_some_and(|g| g.to_f64().contains(pos)))?;
        Some((s.wl_surface().clone(), state.space.output_geometry(o)?.loc))
    }

    /// The surface that gets the keyboard: the one on the monitor under the pointer, else the first.
    pub fn keyboard_surface(&self, state: &Desktop) -> Option<WlSurface> {
        self.surface_at(state, state.pointer_loc)
            .map(|(s, _)| s)
            .or_else(|| self.surfaces.iter().find(|(_, s)| s.alive()).map(|(_, s)| s.wl_surface().clone()))
    }
}

impl Desktop {
    /// Give the keyboard to the locker's surface under the pointer (a click on another monitor moves it there).
    pub fn refocus_lock_keyboard(&mut self) {
        let surf = self.sess_lock.as_ref().and_then(|l| l.keyboard_surface(self));
        if let Some(kb) = self.seat.get_keyboard()
            && kb.current_focus() != surf
        {
            kb.set_focus(self, surf, smithay::utils::SERIAL_COUNTER.next_serial());
        }
    }

    /// Called after `output` drew a frame: once all monitors have drawn the locked one, tell the locker it is locked.
    pub fn session_lock_drawn(&mut self, output: &Output) {
        let all: Vec<String> = self.mons.iter().map(|m| m.output.name()).collect();
        let Some(l) = self.sess_lock.as_mut() else { return };
        l.drawn.insert(output.name());
        if l.pending.is_some() && all.iter().all(|n| l.drawn.contains(n)) {
            if let Some(p) = l.pending.take() {
                p.lock();
            }
            tracing::info!("session locked");
        }
    }
}

impl SessionLockHandler for Desktop {
    fn lock_state(&mut self) -> &mut SessionLockManagerState {
        &mut self.session_lock_state
    }

    fn lock(&mut self, confirmation: SessionLocker) {
        // a second locker while one holds the session: dropping the confirmation tells it no
        if self.sess_lock.is_some() {
            return;
        }
        self.sess_lock = Some(SessLock { surfaces: Vec::new(), pending: Some(confirmation), drawn: HashSet::new() });
        // whatever the pointer or keyboard held belongs to a window: let go of it
        if let Some(kb) = self.seat.get_keyboard() {
            kb.set_focus(self, Option::<WlSurface>::None, smithay::utils::SERIAL_COUNTER.next_serial());
        }
        crate::components::compositor_drm::kick(self);
    }

    fn unlock(&mut self) {
        self.sess_lock = None;
        tracing::info!("session unlocked");
        self.refocus();
        crate::components::compositor_drm::kick(self);
    }

    fn new_surface(&mut self, surface: LockSurface, output: WlOutput) {
        let Some(output) = Output::from_resource(&output) else { return };
        // the logical size: a client that knows the output's scale draws it in device pixels
        let Some(size) = self.space.output_geometry(&output).map(|g| g.size) else { return };
        surface.with_pending_state(|s| s.size = Some((size.w as u32, size.h as u32).into()));
        surface.send_configure();
        if let Some(l) = self.sess_lock.as_mut() {
            l.surfaces.push((output, surface));
        }
        self.refocus();
        crate::components::compositor_drm::kick(self);
    }
}
