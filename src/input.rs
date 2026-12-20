use smithay::{
    backend::input::{
        AbsolutePositionEvent, Axis, KeyState, AxisSource, ButtonState, Event, InputBackend, InputEvent,
        KeyboardKeyEvent, PointerAxisEvent, PointerButtonEvent,
    },
    input::{
        keyboard::FilterResult,
        pointer::{AxisFrame, ButtonEvent, MotionEvent},
    },
    reexports::wayland_server::protocol::wl_surface::WlSurface,
    utils::SERIAL_COUNTER,
};

use crate::state::Desktop;

/// What a key does in the menu, as a `ctl menu` command.
fn menu_key(sym: smithay::input::keyboard::Keysym, ctrl: bool) -> String {
    let c = sym.key_char();
    if ctrl {
        return match c {
            Some('n') | Some('j') => "key down",
            Some('p') | Some('k') => "key up",
            Some('g') | Some('c') => "key esc",
            Some('h') => "key backspace",
            Some('m') => "key enter",
            _ => "noop",
        }
        .into();
    }
    match sym.raw() {
        0xff1b => "key esc".into(),
        0xff0d | 0xff8d => "key enter".into(),
        0xff08 => "key backspace".into(),
        0xff51 => "key left".into(),
        0xff53 => "key right".into(),
        0xff52 => "key up".into(),
        0xff54 | 0xff09 => "key down".into(),
        0xff55 => "key pageup".into(),
        0xff56 => "key pagedown".into(),
        0x20 => "key space".into(),
        _ => match c {
            Some(ch) if !ch.is_control() => format!("type {ch}"),
            _ => "noop".into(),
        },
    }
}

/// Shift, Control, Caps, Alt, Super, Hyper, Meta and the level / group shifts: keys that only change the modifier state.
fn is_modifier(raw: u32) -> bool {
    (0xffe1..=0xffee).contains(&raw) || matches!(raw, 0xfe01..=0xfe13 | 0xff7f)
}

/// The arrows and Page Up / Down.
fn is_nav(raw: u32) -> bool {
    (0xff51..=0xff54).contains(&raw) || matches!(raw, 0xff55 | 0xff56)
}

impl Desktop {
    pub fn process_input_event<I: InputBackend>(&mut self, event: InputEvent<I>) {
        crate::components::compositor_drm::kick(self);
        self.last_input = std::time::Instant::now();
        self.idle_done = 0;
        self.idle_notifier_state.notify_activity(&self.seat);
        // with the login panel up nothing reaches a window or a binding: keys go to the panel, the rest is dropped
        if self.login.is_some() {
            if let InputEvent::Keyboard { event, .. } = event {
                self.login_key_event::<I>(event);
            }
            return;
        }
        match event {
            // a locked session: every key goes to the locker, no binding works, whatever the keys are
            InputEvent::Keyboard { event, .. } if self.sess_lock.is_some() => {
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time(&event);
                self.refocus_lock_keyboard();
                self.seat.get_keyboard().unwrap().input::<(), _>(self, event.key_code(), event.state(), serial, time, |_, _, _| FilterResult::Forward);
            }
            InputEvent::Keyboard { event, .. } => {
                if event.state() == KeyState::Pressed {
                    self.cursor_typing = true;
                }
                let serial = SERIAL_COUNTER.next_serial();
                let time = Event::time(&event);

                let action = self.seat.get_keyboard().unwrap().input::<crate::config::Action, _>(
                    self,
                    event.key_code(),
                    event.state(),
                    serial,
                    time,
                    |state, mods, handle| {
                        // while the menu is open it takes every key (Super+binds still work, so Super+W closes it)
                        // Super is usually still down right after Super+W, so a plain Super+arrow moves in the menu, not the window focus
                        let nav_with_super = mods.logo && !mods.shift && !mods.ctrl && !mods.alt && is_nav(handle.modified_sym().raw());
                        if state.menu.as_ref().is_some_and(|m| !m.remote) && (!mods.logo || nav_with_super) {
                            // Releases and modifiers still reach the client: swallowing the release of Super (let go after
                            // the launcher opened) left the app thinking Super was held, and typing stopped working.
                            if event.state() != KeyState::Pressed {
                                state.menu_hold = None;
                                return FilterResult::Forward;
                            }
                            if is_modifier(handle.modified_sym().raw()) {
                                return FilterResult::Forward;
                            }
                            return FilterResult::Intercept(crate::config::Action::Menu(menu_key(handle.modified_sym(), mods.ctrl)));
                        }
                        if event.state() != KeyState::Pressed {
                            return FilterResult::Forward;
                        }
                        let sym = handle.raw_latin_sym_or_raw_current_sym().map_or(0, |s| s.raw());
                        // a program that asked for the keys (and has the keyboard) gets all of them; only Super+Alt+Escape is ours
                        if state.shortcuts_inhibited() {
                            if mods.logo && mods.alt && sym == 0xff1b {
                                state.shortcuts_escape();
                            } else {
                                return FilterResult::Forward;
                            }
                        }
                        // the welcome widget reads plain keys when it is showing and no window has focus
                        if !mods.logo && !mods.ctrl && !mods.alt && state.welcome_active()
                            && let Some(c) = crate::components::welcome::key_cmd(handle.modified_sym().raw(), mods.shift) {
                                return FilterResult::Intercept(crate::config::Action::Panel(c.into()));
                            }
                        // XF86Switch_VT_1..12 (ctrl+alt+Fn)
                        if (0x1008FE01..=0x1008FE0C).contains(&sym) {
                            return FilterResult::Intercept(crate::config::Action::Vt((sym - 0x1008FE00) as u8));
                        }
                        match state.config.find(crate::keys::mods_of(mods), sym) {
                            Some(a) => FilterResult::Intercept(a.clone()),
                            None => FilterResult::Forward,
                        }
                    },
                );
                if let Some(a) = action {
                    if let crate::config::Action::Menu(c) = &a {
                        self.menu_hold_press(c);
                    }
                    self.run_action(a);
                }
            }
            InputEvent::PointerMotion { event, .. } => {
                use smithay::backend::input::PointerMotionEvent;
                // clients that read raw motion (games, Godot mouse capture) get it whether or not the pointer moves
                let pointer = self.seat.get_pointer().unwrap();
                let under = self.surface_under(self.pointer_loc);
                pointer.relative_motion(
                    self,
                    under,
                    &smithay::input::pointer::RelativeMotionEvent {
                        delta: event.delta(),
                        delta_unaccel: event.delta_unaccel(),
                        time: event.time(),
                    },
                );
                if self.locked_surface().is_some() {
                    pointer.frame(self);
                    return;
                }
                let pos = self.clamp_to_outputs(self.pointer_loc + event.delta());
                self.move_pointer(pos, event.time());
                self.hover_focus();
            }
            InputEvent::PointerMotionAbsolute { event, .. } => {
                let Some(output) = self.mons.get(self.focus_mon).map(|m| m.output.clone()) else { return };
                let Some(geo) = self.space.output_geometry(&output) else { return };
                let pos = event.position_transformed(geo.size) + geo.loc.to_f64();
                self.move_pointer(pos, event.time());
                self.hover_focus();
            }
            InputEvent::PointerButton { event, .. } => {
                let pointer = self.seat.get_pointer().unwrap();
                let keyboard = self.seat.get_keyboard().unwrap();

                let serial = SERIAL_COUNTER.next_serial();

                let button = event.button_code();

                let button_state = event.state();
                self.buttons_down.retain(|b| *b != button);
                if ButtonState::Pressed == button_state {
                    self.buttons_down.push(button);
                }

                // Super + left button moves the window under the pointer, Super + right button resizes it by the corner it is nearest to
                if ButtonState::Pressed == button_state
                    && self.sess_lock.is_none()
                    && self.login.is_none()
                    && !pointer.is_grabbed()
                    && matches!(button, 0x110 | 0x111)
                    && {
                        let m = keyboard.modifier_state();
                        m.logo && !m.shift && !m.ctrl && !m.alt
                    }
                    && self.super_drag(button)
                {
                    return;
                }

                if ButtonState::Pressed == button_state && self.sess_lock.is_some() {
                    // the locker has the keyboard on the monitor that was clicked
                    self.refocus_lock_keyboard();
                } else if ButtonState::Pressed == button_state && !pointer.is_grabbed() {
                    let hit = self
                        .space
                        .element_under(pointer.current_location())
                        .and_then(|(w, _)| crate::components::window::surface_of(&w))
                        .and_then(|s| self.find_window(&s));
                    match hit {
                        Some(loc) => self.focus_loc(loc),
                        None => {
                            // a left click on the welcome widget (page links, back, forward) is its own
                            if button == 0x110 && self.welcome_click(pointer.current_location()) {
                                return;
                            }
                            keyboard.set_focus(self, Option::<WlSurface>::None, serial)
                        }
                    }
                };

                pointer.button(
                    self,
                    &ButtonEvent {
                        button,
                        state: button_state,
                        serial,
                        time: event.time(),
                    },
                );
                pointer.frame(self);
            }
            InputEvent::PointerAxis { event, .. } => {
                let source = event.source();

                let horizontal_amount = event
                    .amount(Axis::Horizontal)
                    .unwrap_or_else(|| event.amount_v120(Axis::Horizontal).unwrap_or(0.0) * 15.0 / 120.);
                let vertical_amount = event
                    .amount(Axis::Vertical)
                    .unwrap_or_else(|| event.amount_v120(Axis::Vertical).unwrap_or(0.0) * 15.0 / 120.);
                let horizontal_amount_discrete = event.amount_v120(Axis::Horizontal);
                let vertical_amount_discrete = event.amount_v120(Axis::Vertical);

                let mut frame = AxisFrame::new(event.time()).source(source);
                if horizontal_amount != 0.0 {
                    frame = frame.value(Axis::Horizontal, horizontal_amount);
                    if let Some(discrete) = horizontal_amount_discrete {
                        frame = frame.v120(Axis::Horizontal, discrete as i32);
                    }
                }
                if vertical_amount != 0.0 {
                    frame = frame.value(Axis::Vertical, vertical_amount);
                    if let Some(discrete) = vertical_amount_discrete {
                        frame = frame.v120(Axis::Vertical, discrete as i32);
                    }
                }

                if source == AxisSource::Finger {
                    if event.amount(Axis::Horizontal) == Some(0.0) {
                        frame = frame.stop(Axis::Horizontal);
                    }
                    if event.amount(Axis::Vertical) == Some(0.0) {
                        frame = frame.stop(Axis::Vertical);
                    }
                }

                let pointer = self.seat.get_pointer().unwrap();
                pointer.axis(self, frame);
                pointer.frame(self);
            }
            _ => {}
        }
    }
}

impl Desktop {
    /// Does the surface with the keyboard hold an active keyboard-shortcuts-inhibitor?
    pub fn shortcuts_inhibited(&self) -> bool {
        use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;
        let Some(focus) = self.seat.get_keyboard().and_then(|k| k.current_focus()) else { return false };
        self.seat.keyboard_shortcuts_inhibitor_for_surface(&focus).is_some_and(|i| i.is_active())
    }

    /// Super+Alt+Escape: the focused program's inhibitor goes inactive, the desktop's keys work again.
    pub fn shortcuts_escape(&mut self) {
        use smithay::wayland::keyboard_shortcuts_inhibit::KeyboardShortcutsInhibitorSeat;
        let Some(focus) = self.seat.get_keyboard().and_then(|k| k.current_focus()) else { return };
        if let Some(i) = self.seat.keyboard_shortcuts_inhibitor_for_surface(&focus) {
            i.inactivate();
        }
    }

    pub fn clamp_to_outputs(&self, p: smithay::utils::Point<f64, smithay::utils::Logical>) -> smithay::utils::Point<f64, smithay::utils::Logical> {
        let (mut w, mut h) = (0.0f64, 0.0f64);
        for m in &self.mons {
            if let Some(g) = self.space.output_geometry(&m.output) {
                w = w.max((g.loc.x + g.size.w) as f64);
                h = h.max((g.loc.y + g.size.h) as f64);
            }
        }
        (p.x.clamp(0.0, (w - 1.0).max(0.0)), p.y.clamp(0.0, (h - 1.0).max(0.0))).into()
    }

    pub fn move_pointer(&mut self, pos: smithay::utils::Point<f64, smithay::utils::Logical>, time: smithay::backend::input::InputTime) {
        self.cursor_typing = false;
        self.pointer_loc = pos;
        let serial = SERIAL_COUNTER.next_serial();
        let pointer = self.seat.get_pointer().unwrap();
        let under = self.surface_under(pos);
        pointer.motion(self, under, &MotionEvent { location: pos, serial, time });
        pointer.frame(self);
        if let Some(s) = pointer.current_focus() {
            self.activate_lock(&s, &pointer);
        }
    }

    /// A window that appears, closes or changes size under a pointer that does not move changes what is under it. Tell the
    /// clients (enter/leave) the way a move would, or they only learn of it at the next movement.
    pub fn refresh_pointer_focus(&mut self) {
        let Some(pointer) = self.seat.get_pointer() else { return };
        if pointer.is_grabbed() || self.login.is_some() {
            return;
        }
        let pos = self.pointer_loc;
        let under = self.surface_under(pos);
        if under.as_ref().map(|u| &u.0) == pointer.current_focus().as_ref() {
            return;
        }
        let time = smithay::backend::input::InputTime::now();
        pointer.motion(self, under, &MotionEvent { location: pos, serial: SERIAL_COUNTER.next_serial(), time });
        pointer.frame(self);
        if let Some(s) = pointer.current_focus() {
            self.activate_lock(&s, &pointer);
        }
    }

    /// Lock the pointer to `surface` when it asked for it and has both pointer and keyboard focus.
    pub fn activate_lock(&mut self, surface: &WlSurface, pointer: &smithay::input::pointer::PointerHandle<Self>) {
        use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
        let keyboard_has_it = self.seat.get_keyboard().and_then(|k| k.current_focus()).as_ref() == Some(surface);
        let focused = pointer.current_focus().as_ref() == Some(surface);
        if !(keyboard_has_it && focused) {
            return;
        }
        with_pointer_constraint::<Self, _, _>(surface, pointer, |c| {
            if let Some(c) = c
                && matches!(&*c, PointerConstraint::Locked(_))
            {
                c.activate();
            }
        });
    }

    /// The surface the pointer is locked to right now. A lock whose window lost the keyboard
    /// (alt-tab while a game holds the mouse) is let go here, so the pointer is never stuck.
    pub fn locked_surface(&mut self) -> Option<WlSurface> {
        use smithay::wayland::pointer_constraints::{PointerConstraint, with_pointer_constraint};
        let pointer = self.seat.get_pointer()?;
        let s = pointer.current_focus()?;
        let keyboard_has_it = self.seat.get_keyboard()?.current_focus().as_ref() == Some(&s);
        with_pointer_constraint::<Self, _, _>(&s, &pointer, |c| {
            let c = c?;
            if !(matches!(&*c, PointerConstraint::Locked(_)) && c.is_active()) {
                return None;
            }
            if keyboard_has_it {
                return Some(());
            }
            c.deactivate();
            None
        })
        .map(|()| s)
    }
}

#[cfg(test)]
mod tests {
    use super::{is_modifier, is_nav, menu_key};
    use smithay::input::keyboard::Keysym;

    #[test]
    fn arrows_and_pages_are_navigation_and_letters_are_not() {
        assert!([0xff51, 0xff52, 0xff53, 0xff54, 0xff55, 0xff56].into_iter().all(is_nav));
        assert!(![0x77, 0xff0d, 0xff1b, 0xffe3].into_iter().any(is_nav));
    }

    #[test]
    fn modifier_keys_are_forwarded_not_swallowed() {
        assert!(is_modifier(0xffeb) && is_modifier(0xffe1) && is_modifier(0xffe9)); // Super_L, Shift_L, Alt_L
        assert!(!is_modifier(0xff52) && !is_modifier(0x61)); // Up, a
    }

    #[test]
    fn menu_keys_map_to_ctl_commands() {
        let k = |raw, ctrl| menu_key(Keysym::new(raw), ctrl);
        assert_eq!(k(0xff0d, false), "key enter");
        assert_eq!(k(0xff1b, false), "key esc");
        assert_eq!(k(0xff08, false), "key backspace");
        assert_eq!(k(0x20, false), "key space");
        assert_eq!(k(0x61, false), "type a");
        assert_eq!(k(0x41, false), "type A");
        assert_eq!(k(0x6e, true), "key down");
        assert_eq!(k(0x70, true), "key up");
        assert_eq!(k(0xffe1, false), "noop"); // shift alone types nothing
    }
}

impl Desktop {
    /// Super + drag: the window under the pointer is focused and dragged. False when no window is there (the click goes on as usual).
    fn super_drag(&mut self, button: u32) -> bool {
        use crate::grabs::resize_grab::ResizeEdge as E;
        let Some(pointer) = self.seat.get_pointer() else { return false };
        let at = pointer.current_location();
        let Some((win, _)) = self.space.element_under(at).map(|(w, p)| (w.clone(), p)) else { return false };
        if win.x11_surface().is_some_and(|x| x.is_override_redirect()) {
            return false;
        }
        if let Some(loc) = crate::components::window::surface_of(&win).and_then(|s| self.find_window(&s)) {
            self.focus_loc(loc);
        }
        let Some(rect) = self.space.element_location(&win).map(|l| smithay::utils::Rectangle::new(l, win.geometry().size)) else { return false };
        let edges = (button == 0x111).then(|| {
            let h = if at.x < (rect.loc.x + rect.size.w / 2) as f64 { E::LEFT } else { E::RIGHT };
            let v = if at.y < (rect.loc.y + rect.size.h / 2) as f64 { E::TOP } else { E::BOTTOM };
            h | v
        });
        self.begin_drag(win, button, edges);
        true
    }
}
