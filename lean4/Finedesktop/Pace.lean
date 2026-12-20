/-!
Model of `pace_wait` and `idle_poll` in `src/components/compositor_drm.rs`, in whole microseconds. `max_fps = cap`: a draw
that comes `since` µs after the last one is held back until a whole period `1000000 / cap` has passed; an idle output looks
again after 16 ms, or after the period when that is longer. Theorems: the hold-back ends exactly at the period (never earlier,
so at most `cap` draws a second; never later), a later draw waits less, a higher cap never waits longer, the cap off waits
nothing, and the idle poll never drops under 16 ms (no busy loop) nor under the period, and is exactly 16 ms from 63 fps up.

`idleWait` models `idle_wait`: after `quietPolls` empty draws in a row the idle poll slows to `slowPoll`. Theorems: it never
drops under 16 ms nor under the period, is the plain idle poll while the screen is fresh, is at least `slowPoll` once quiet,
never speeds up as the quiet grows, and never exceeds the larger of the idle poll and `slowPoll` (the longest a change with
no signal waits to be drawn).
-/
namespace Finedesktop

/-- The frame period in µs; only meaningful for `cap > 0`. -/
def period (cap : Int) : Nat := 1000000 / cap.toNat

def paceWait (cap : Int) (since : Nat) : Nat := if cap ≤ 0 then 0 else period cap - since

def idlePoll (cap : Int) : Nat := max 16000 (paceWait cap 0)

theorem pace_pos (cap : Int) (s : Nat) (hc : 0 < cap) : paceWait cap s = period cap - s := by
  simp [paceWait, Int.not_le.mpr hc]

theorem pace_off (cap : Int) (s : Nat) (h : cap ≤ 0) : paceWait cap s = 0 := by
  simp [paceWait, h]

theorem pace_late (cap : Int) (s : Nat) (hc : 0 < cap) (h : period cap ≤ s) : paceWait cap s = 0 := by
  rw [pace_pos cap s hc]
  omega

/-- Held back exactly until the period is full: a draw is never earlier than one period after the last. -/
theorem pace_exact (cap : Int) (s : Nat) (hc : 0 < cap) (h : s < period cap) : s + paceWait cap s = period cap := by
  rw [pace_pos cap s hc]
  omega

theorem pace_le_period (cap : Int) (s : Nat) : paceWait cap s ≤ period cap := by
  unfold paceWait
  split <;> omega

/-- The later the draw comes, the less it waits. -/
theorem pace_anti (cap : Int) (s s' : Nat) (h : s ≤ s') : paceWait cap s' ≤ paceWait cap s := by
  unfold paceWait
  split <;> omega

theorem period_mono (a b : Int) (ha : 0 < a) (h : a ≤ b) : period b ≤ period a := by
  unfold period
  exact Nat.div_le_div_left (by omega) (by omega)

/-- Draws at least one period apart: `cap` of them last at least a second, so at most `cap` a second. -/
theorem rate (cap : Int) : cap.toNat * period cap ≤ 1000000 :=
  Nat.mul_div_le 1000000 cap.toNat

theorem idle_floor (cap : Int) : 16000 ≤ idlePoll cap := by
  unfold idlePoll
  exact Nat.le_max_left _ _

theorem idle_pos (cap : Int) : 0 < idlePoll cap := by
  have := idle_floor cap
  omega

theorem idle_period (cap : Int) (hc : 0 < cap) : period cap ≤ idlePoll cap := by
  unfold idlePoll
  rw [pace_pos cap 0 hc, Nat.sub_zero]
  exact Nat.le_max_right _ _

theorem idle_off (cap : Int) (h : cap ≤ 0) : idlePoll cap = 16000 := by
  simp [idlePoll, paceWait, h]

/-- From 63 fps up the period is under 16 ms, so an idle output polls every 16 ms. -/
theorem idle_fast (cap : Int) (h : 63 ≤ cap) : idlePoll cap = 16000 := by
  have hp : period cap < 16000 := by
    unfold period
    rw [Nat.div_lt_iff_lt_mul (by omega)]
    omega
  unfold idlePoll
  rw [pace_pos cap 0 (by omega), Nat.sub_zero]
  exact Nat.max_eq_left (by omega)

/-- Empty draws in a row before the idle poll slows down, and the slow poll in µs (`QUIET_POLLS`, `SLOW_POLL`). -/
def quietPolls : Nat := 30
def slowPoll : Nat := 100000

def idleWait (cap : Int) (quiet : Nat) : Nat := if quietPolls ≤ quiet then max (idlePoll cap) slowPoll else idlePoll cap

theorem idleWait_fresh (cap : Int) (q : Nat) (h : q < quietPolls) : idleWait cap q = idlePoll cap := by
  simp [idleWait, Nat.not_le.mpr h]

theorem idleWait_slow (cap : Int) (q : Nat) (h : quietPolls ≤ q) : slowPoll ≤ idleWait cap q := by
  simp only [idleWait, h, ite_true]
  omega

theorem idleWait_floor (cap : Int) (q : Nat) : 16000 ≤ idleWait cap q := by
  have := idle_floor cap
  unfold idleWait
  split <;> omega

theorem idleWait_period (cap : Int) (q : Nat) (hc : 0 < cap) : period cap ≤ idleWait cap q := by
  have := idle_period cap hc
  unfold idleWait
  split <;> omega

/-- The longer the screen stays still, the later it is looked at again: never faster. -/
theorem idleWait_mono (cap : Int) (q q' : Nat) (h : q ≤ q') : idleWait cap q ≤ idleWait cap q' := by
  unfold idleWait quietPolls slowPoll
  split <;> split <;> omega

/-- A change with no signal waits at most this long for the next look. -/
theorem idleWait_bound (cap : Int) (q : Nat) : idleWait cap q ≤ max (idlePoll cap) slowPoll := by
  unfold idleWait
  split <;> omega

/-- With the cap off a long-still screen is looked at every 100 ms exactly. -/
theorem idleWait_off (cap : Int) (q : Nat) (hc : cap ≤ 0) (h : quietPolls ≤ q) : idleWait cap q = slowPoll := by
  have := idle_off cap hc
  simp [idleWait, h, this, slowPoll]

end Finedesktop
