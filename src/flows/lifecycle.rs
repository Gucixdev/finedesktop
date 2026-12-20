//! Components and their life. A component is anything with a name that wants to be told when things happen:
//!   awake    once, when it is registered            start     once, when the desktop is up (config and engine loaded)
//!   restart  `ctl restart`: config and engine reload, windows stay
//!   update   every frame, with the real frame time  fixed_update  every 20 ms, however slow the frames are
//!   tick     once a second                          enabled / disabled   `ctl enable|disable NAME`
//! The clock is event driven: it sleeps until the next second is due and runs every 16 ms only while something wants
//! frames (`Component::wants_frames`, a held menu key, an `update` / `fixupdate` / `bar` listener); `life_poke` wakes it.
//!   destroy  when the desktop exits
//! A disabled component gets nothing but `enabled`. Every phase is also published on the bus (`awake power`, `tick` ...);
//! scripts hear `start`, `restart`, `destroy` and `tick` once for the desktop and `enabled`/`disabled` per component
//! (`FD_NAME`); `update` and `fixupdate` only reach in-process or `ctl subscribe update` listeners (a script per frame is madness).

use std::time::{Duration, Instant};

use smithay::reexports::calloop::{RegistrationToken, timer::{TimeoutAction, Timer}};

use crate::{components::hooks::Event, state::Desktop};

pub trait Component {
    fn name(&self) -> &'static str;
    fn awake(&mut self, _d: &mut Desktop) {}
    fn start(&mut self, _d: &mut Desktop) {}
    fn restart(&mut self, _d: &mut Desktop) {}
    fn update(&mut self, _d: &mut Desktop, _dt: f32) {}
    fn fixed_update(&mut self, _d: &mut Desktop, _dt: f32) {}
    fn tick(&mut self, _d: &mut Desktop) {}
    /// True while `update` / `fixed_update` must run every frame; otherwise the clock sleeps until the next second.
    fn wants_frames(&self) -> bool {
        false
    }
    fn enabled(&mut self, _d: &mut Desktop) {}
    fn disabled(&mut self, _d: &mut Desktop) {}
    fn destroy(&mut self, _d: &mut Desktop) {}
}

pub struct Slot {
    pub c: Box<dyn Component>,
    pub on: bool,
    pub started: bool,
}

pub const FIXED: f32 = 0.02;

#[derive(Default)]
pub struct Lifecycle {
    pub slots: Vec<Slot>,
    pub up: bool,
    fixed_acc: f32,
    tick_acc: f32,
    /// the clock: when it last ran, whether it runs every frame, and its timer
    last: Option<Instant>,
    fast: bool,
    timer: Option<RegistrationToken>,
    /// seconds since start, and the minute last seen (`each_second`)
    secs: u64,
    minute: String,
}

/// How long until the clock must run again: one frame while something wants frames, else until the next second is due
/// (`tick_acc` seconds of it have passed), plus a little so that it never wakes just short of it.
pub fn life_wait(fast: bool, tick_acc: f32) -> Duration {
    if fast {
        return Duration::from_millis(16);
    }
    Duration::from_secs_f32((1.0 - tick_acc).clamp(0.0, 1.0)) + Duration::from_millis(2)
}

impl Desktop {
    /// Register a component: it is awake at once, and started at once if the desktop is already up.
    pub fn add_component(&mut self, c: Box<dyn Component>) {
        let name = c.name();
        self.life.slots.push(Slot { c, on: true, started: false });
        let i = self.life.slots.len() - 1;
        self.with_slot(i, |c, d| c.awake(d));
        self.emit(Event::life("awake", name));
        if self.life.up {
            self.start_slot(i);
        }
    }

    /// Run `f` on slot `i` with the slot taken out, so the component can use the whole desktop.
    fn with_slot(&mut self, i: usize, f: impl FnOnce(&mut dyn Component, &mut Desktop)) {
        let Some(slot) = self.life.slots.get_mut(i) else { return };
        let mut c = std::mem::replace(&mut slot.c, Box::new(Gone));
        f(c.as_mut(), self);
        if let Some(slot) = self.life.slots.get_mut(i) {
            slot.c = c;
        }
    }

    fn start_slot(&mut self, i: usize) {
        if self.life.slots[i].started {
            return;
        }
        self.life.slots[i].started = true;
        let name = self.life.slots[i].c.name();
        self.with_slot(i, |c, d| c.start(d));
        self.emit(Event::life("start", name));
    }

    /// Phase `f` for every enabled component, in registration order.
    fn each(&mut self, f: impl Fn(&mut dyn Component, &mut Desktop)) {
        for i in 0..self.life.slots.len() {
            if self.life.slots[i].on {
                self.with_slot(i, &f);
            }
        }
    }

    pub fn life_start(&mut self) {
        self.life.up = true;
        self.emit(Event::start());
        for i in 0..self.life.slots.len() {
            if self.life.slots[i].on {
                self.start_slot(i);
            }
        }
    }

    pub fn life_restart(&mut self) -> String {
        self.load_config();
        let engine = match self.reload_engine() {
            Ok(m) => m,
            Err(e) => format!("engine: {e}"),
        };
        for i in 0..self.life.slots.len() {
            if self.life.slots[i].on {
                let name = self.life.slots[i].c.name();
                self.with_slot(i, |c, d| c.restart(d));
                self.emit(Event::life("restart", name));
            }
        }
        self.emit(Event::restart());
        format!("ok ({engine})")
    }

    pub fn life_destroy(&mut self) {
        for i in (0..self.life.slots.len()).rev() {
            if self.life.slots[i].on {
                let name = self.life.slots[i].c.name();
                self.with_slot(i, |c, d| c.destroy(d));
                self.emit(Event::life("destroy", name));
            }
        }
        self.emit(Event::destroy());
    }

    /// Called by a timer every frame or so with the time since the last call.
    pub fn life_step(&mut self, dt: f32) {
        if !self.life.up {
            return;
        }
        let real = dt.min(1.0); // the clock may sleep for a second: the tick counts all of it
        let dt = dt.min(0.25);
        self.menu_hold_step(dt);
        self.draft_gc();
        self.each(|c, d| c.update(d, dt));
        if self.bus.listening("update") {
            self.emit(Event::hot("update", dt));
        }
        self.life.fixed_acc += dt;
        let mut steps = 0;
        while self.life.fixed_acc >= FIXED && steps < 5 {
            self.life.fixed_acc -= FIXED;
            steps += 1;
            self.each(|c, d| c.fixed_update(d, FIXED));
            if self.bus.listening("fixupdate") {
                self.emit(Event::hot("fixupdate", FIXED));
            }
        }
        // a long stall must not owe 50 steps per second afterwards
        self.life.fixed_acc = self.life.fixed_acc.min(FIXED);
        self.life.tick_acc += real;
        if self.life.tick_acc >= 1.0 {
            self.life.tick_acc -= 1.0;
            self.each(|c, d| c.tick(d));
            self.emit(Event::tick());
            self.each_second();
        }
        if self.bar_dirty && self.bus.listening("bar") {
            self.bar_dirty = false;
            self.emit(Event::bar());
        }
    }

    /// What the desktop does once a second: reload the panels every third, lock or suspend when idle, mark the bar for its
    /// interval, tell the `minute` hook when the minute changes.
    fn each_second(&mut self) {
        self.life.secs += 1;
        if self.life.secs % 3 == 0 {
            self.reload_panels();
        }
        self.idle_tick();
        if self.life.secs % self.config.bar_interval.max(1) == 0 {
            self.bar_dirty = true;
        }
        let hm = crate::components::widgets::now("%H:%M");
        if hm != self.life.minute {
            if !self.life.minute.is_empty() {
                self.emit(Event::minute(&hm));
            }
            self.life.minute = hm;
        }
    }

    /// Does anything need `update` every frame right now?
    fn wants_frames(&self) -> bool {
        self.menu_hold.is_some()
            || self.theme_draft.is_some()
            || (self.bar_dirty && self.bus.listening("bar"))
            || self.bus.listening("update")
            || self.bus.listening("fixupdate")
            || self.life.slots.iter().any(|s| s.on && s.c.wants_frames())
    }

    /// The clock's timer: run a step, then sleep as long as `life_wait` says.
    fn life_run(&mut self) -> Duration {
        let now = Instant::now();
        let dt = self.life.last.replace(now).map_or(0.0, |t| (now - t).as_secs_f32());
        self.life_step(dt);
        self.life.fast = self.wants_frames();
        life_wait(self.life.fast, self.life.tick_acc)
    }

    /// Start the clock (once, at startup).
    pub fn life_clock(&mut self) {
        self.life.last = Some(Instant::now()); // the first run counts the time since now, or the first second is lost
        self.life.timer = self.loop_handle.insert_source(Timer::from_duration(life_wait(false, 0.0)), |_, _, st| TimeoutAction::ToDuration(st.life_run())).ok();
    }

    /// After every turn of the loop: when something now wants frames and the clock sleeps, wake it at once.
    pub fn life_poke(&mut self) {
        if self.life.fast || !self.life.up || !self.wants_frames() {
            return;
        }
        self.life.fast = true;
        if let Some(t) = self.life.timer.take() {
            self.loop_handle.remove(t);
        }
        self.life.timer = self.loop_handle.insert_source(Timer::immediate(), |_, _, st| TimeoutAction::ToDuration(st.life_run())).ok();
    }

    pub fn set_component(&mut self, name: &str, on: bool) -> String {
        let Some(i) = self.life.slots.iter().position(|s| s.c.name() == name) else {
            return format!("error: no component {name:?} (ctl components)");
        };
        if self.life.slots[i].on == on {
            return format!("ok ({name} was already {})", if on { "on" } else { "off" });
        }
        if on {
            self.life.slots[i].on = true;
            self.with_slot(i, |c, d| c.enabled(d));
            if self.life.up {
                self.start_slot(i);
            }
            self.emit(Event::toggled(true, name));
        } else {
            self.with_slot(i, |c, d| c.disabled(d));
            self.life.slots[i].on = false;
            self.emit(Event::toggled(false, name));
        }
        "ok".into()
    }

    pub fn components_cmd(&mut self) -> String {
        self.life.slots.iter().map(|s| format!("{} {}", s.c.name(), if s.on { "on" } else { "off" })).collect::<Vec<_>>().join("\n")
    }
}

/// Stands in for a component while it is being called.
struct Gone;
impl Component for Gone {
    fn name(&self) -> &'static str {
        "(running)"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_clock_runs_every_frame_only_while_wanted() {
        assert_eq!(life_wait(true, 0.4), Duration::from_millis(16));
        // asleep: until the second is due, never zero and never more than a second and a bit
        assert_eq!(life_wait(false, 0.0), Duration::from_millis(1002));
        assert_eq!(life_wait(false, 0.75), Duration::from_millis(252));
        assert_eq!(life_wait(false, 1.0), Duration::from_millis(2));
        assert_eq!(life_wait(false, 5.0), Duration::from_millis(2));
        assert_eq!(life_wait(false, -1.0), Duration::from_millis(1002));
    }

    /// How often an idle desktop wakes the loop, and that a listener for `update` wakes the clock at once. Needs a wayland
    /// socket, so it only runs on request, with a throwaway home:
    /// `HOME=$(mktemp -d) XDG_RUNTIME_DIR=$HOME XDG_CONFIG_HOME=$HOME cargo test wakeups -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn wakeups() {
        use smithay::reexports::{calloop::EventLoop, wayland_server::Display};
        let mut event_loop: EventLoop<'static, Desktop> = EventLoop::try_new().unwrap();
        let mut st = Desktop::new(&mut event_loop, Display::new().unwrap());
        st.life.up = true;
        st.life_clock();
        let run = |ev: &mut EventLoop<'static, Desktop>, st: &mut Desktop, ms: u64| {
            let end = Instant::now() + Duration::from_millis(ms);
            while Instant::now() < end {
                ev.dispatch(Some(Duration::from_millis(50)), st).unwrap();
                crate::components::compositor_drm::turn(st);
            }
        };
        // dispatch with a 50 ms timeout also returns when nothing happened, so count what the clock did instead
        let secs0 = st.life.secs;
        run(&mut event_loop, &mut st, 3300);
        let slept = st.life.secs - secs0;
        println!("idle: {slept} seconds ticked in 3.3 s");
        assert!((3..=4).contains(&slept), "the clock ticks once a second while idle, got {slept}");
        let (tx, rx) = std::os::unix::net::UnixStream::pair().unwrap();
        st.bus.subscribe(vec!["update".into()], crate::flows::bus::Sink::Stream(tx));
        run(&mut event_loop, &mut st, 500);
        let ran = st.life.last.map_or(u128::MAX, |t| t.elapsed().as_millis());
        println!("with an update listener: clock last ran {ran} ms before the end");
        assert!(ran < 60, "a listener makes the clock run every frame, last run {ran} ms ago");
        drop(rx);
    }
}
