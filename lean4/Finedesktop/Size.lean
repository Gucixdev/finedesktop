/-!
Models of two small rules.

`pickSize` is `pick_size` in `src/components/cursor.rs`: the cursor size is the configured one when it is above 0 (clamped
to 8..256), else a valid `XCURSOR_SIZE` (8..256), else 24. Theorems: the answer is always in 8..256, a configured value
wins over the environment, and a size already in range is kept as it is.

`armKeep` is the test in `arm` (compositor_drm.rs): a new draw timer is only set when none is waiting, or when the waiting
one is due later than the new one. Theorems: after `arm` the timer that waits is due no later than the new request (a draw is
never delayed by an earlier call), and a request for a later time never replaces a due one (the change that stopped the
calloop "non-existent source" warnings).
-/
namespace Finedesktop

def clampSize (n : Int) : Int := max 8 (min 256 n)

/-- `env` is `none` for an unset or unparsable `XCURSOR_SIZE`. -/
def pickSize (configured : Int) (env : Option Int) : Int :=
  if 0 < configured then clampSize configured
  else match env with
    | some n => if 8 ≤ n ∧ n ≤ 256 then n else 24
    | none => 24

theorem pick_range (c : Int) (e : Option Int) : 8 ≤ pickSize c e ∧ pickSize c e ≤ 256 := by
  unfold pickSize clampSize
  split
  · omega
  · cases e with
    | none => simp
    | some n => simp only; split <;> omega

theorem pick_config_wins (c : Int) (e : Option Int) (h : 0 < c) : pickSize c e = clampSize c := by
  simp [pickSize, h]

theorem pick_keeps (c : Int) (e : Option Int) (h1 : 8 ≤ c) (h2 : c ≤ 256) : pickSize c e = c := by
  unfold pickSize clampSize
  rw [if_pos (by omega)]
  omega

theorem pick_env (n : Int) (h1 : 8 ≤ n) (h2 : n ≤ 256) (c : Int) (hc : c ≤ 0) : pickSize c (some n) = n := by
  unfold pickSize
  rw [if_neg (by omega)]
  simp [h1, h2]

/-- The time the timer that waits is due at (`none`: no timer), after a request for `due`; `now` is not needed. -/
def armDue (waiting : Option Nat) (due : Nat) : Nat :=
  match waiting with
  | some w => if w ≤ due then w else due
  | none => due

theorem arm_not_later (w : Option Nat) (d : Nat) : armDue w d ≤ d := by
  unfold armDue
  split
  · split <;> omega
  · exact Nat.le_refl _

/-- A waiting timer that is due earlier is kept: nothing is replaced. -/
theorem arm_keeps (w d : Nat) (h : w ≤ d) : armDue (some w) d = w := by
  simp [armDue, h]

theorem arm_replaces (w d : Nat) (h : d < w) : armDue (some w) d = d := by
  simp [armDue, Nat.not_le.mpr h]

end Finedesktop
