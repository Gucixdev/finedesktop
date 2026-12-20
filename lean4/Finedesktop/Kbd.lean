/-!
Model of `pick` in `src/components/kbd.rs`, for the arguments that do not look at names: `ctl kbd next`, `prev` and a 1-based
number, with `n` layouts and `cur` the active one (`cur < n`). Theorems: every answer is a real layout, `next` and `prev` undo
each other, `n` steps of `next` come back to the start (so the layouts form one circle, none is skipped), a number picks the
layout it counts and is refused outside `1..n`.
-/
namespace Finedesktop

def kbdNext (cur n : Nat) : Nat := (cur + 1) % n

def kbdPrev (cur n : Nat) : Nat := (cur + n - 1) % n

/-- `kbd N`: 1-based. -/
def kbdNum (i n : Nat) : Option Nat := if 1 ≤ i ∧ i ≤ n then some (i - 1) else none

theorem kbd_next_lt (cur n : Nat) (h : 0 < n) : kbdNext cur n < n := Nat.mod_lt _ h

theorem kbd_prev_lt (cur n : Nat) (h : 0 < n) : kbdPrev cur n < n := Nat.mod_lt _ h

theorem kbd_prev_next (cur n : Nat) (hc : cur < n) : kbdPrev (kbdNext cur n) n = cur := by
  unfold kbdPrev kbdNext
  by_cases h : cur + 1 < n
  · rw [Nat.mod_eq_of_lt h]
    have : cur + 1 + n - 1 = cur + n := by omega
    rw [this, Nat.add_mod_right, Nat.mod_eq_of_lt hc]
  · have e : cur + 1 = n := by omega
    rw [e, Nat.mod_self]
    have : 0 + n - 1 = cur := by omega
    rw [this, Nat.mod_eq_of_lt hc]

theorem kbd_next_prev (cur n : Nat) (hc : cur < n) : kbdNext (kbdPrev cur n) n = cur := by
  unfold kbdNext kbdPrev
  by_cases h : cur = 0
  · subst h
    have e : 0 + n - 1 = n - 1 := by omega
    rw [e, Nat.mod_eq_of_lt (by omega : n - 1 < n)]
    have : n - 1 + 1 = n := by omega
    rw [this, Nat.mod_self]
  · have e : cur + n - 1 = (cur - 1) + n := by omega
    rw [e, Nat.add_mod_right, Nat.mod_eq_of_lt (by omega : cur - 1 < n)]
    have : cur - 1 + 1 = cur := by omega
    rw [this, Nat.mod_eq_of_lt hc]

/-- `k` presses of `next` from `cur`. -/
def kbdSteps (cur n : Nat) : Nat → Nat
  | 0 => cur
  | k + 1 => kbdNext (kbdSteps cur n k) n

theorem kbd_steps (cur n k : Nat) (hc : cur < n) : kbdSteps cur n k = (cur + k) % n := by
  induction k with
  | zero => simp [kbdSteps, Nat.mod_eq_of_lt hc]
  | succ k ih =>
    simp only [kbdSteps, kbdNext, ih]
    rw [Nat.mod_add_mod, Nat.add_assoc]

/-- `n` presses of `next` come back to where they started: the layouts form one circle. -/
theorem kbd_circle (cur n : Nat) (hc : cur < n) : kbdSteps cur n n = cur := by
  rw [kbd_steps cur n n hc, Nat.add_mod_right, Nat.mod_eq_of_lt hc]

/-- Two numbers under `n` that leave the same remainder after adding `cur` are the same. -/
theorem kbd_cancel (cur n a b : Nat) (hab : a ≤ b) (hb : b < n) (h : (cur + a) % n = (cur + b) % n) : a = b := by
  have h0 : ((cur + b) - (cur + a)) % n = 0 := Nat.sub_mod_eq_zero_of_mod_eq h.symm
  have e : (cur + b) - (cur + a) = b - a := by omega
  rw [e, Nat.mod_eq_of_lt (by omega : b - a < n)] at h0
  omega

/-- One circle of `n` presses visits every layout once: after `a` and after `b < n` presses the layouts differ unless `a = b`. -/
theorem kbd_steps_inj (cur n a b : Nat) (hc : cur < n) (ha : a < n) (hb : b < n)
    (h : kbdSteps cur n a = kbdSteps cur n b) : a = b := by
  rw [kbd_steps cur n a hc, kbd_steps cur n b hc] at h
  by_cases hab : a ≤ b
  · exact kbd_cancel cur n a b hab hb h
  · exact (kbd_cancel cur n b a (by omega) ha h.symm).symm

theorem kbd_num_some (i n j : Nat) (h : kbdNum i n = some j) : j < n ∧ j + 1 = i := by
  unfold kbdNum at h
  split at h
  · cases h; omega
  · cases h

theorem kbd_num_none (i n : Nat) (h : i = 0 ∨ n < i) : kbdNum i n = none := by
  unfold kbdNum
  split
  · omega
  · rfl

end Finedesktop
