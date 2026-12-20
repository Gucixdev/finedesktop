/-!
Model of `night_fraction` in `src/components/gamma.rs`: how far into the night it is, as a fraction `num / den`. Times are
minutes of a day (1440). The night runs from `start` to `end` (across midnight when `end` is smaller), fades in over the
first `fade` minutes and out over the last `fade` (the fade is at most half the night). Theorems: the fraction is between 0 and
1, it is 0 outside the night, it is 1 in the middle of the night (when the fade has passed on both sides), and it is the same
at equal distances from the two ends.
-/
namespace Finedesktop

def DAY : Nat := 1440

/-- Minutes since the night began (`start`), for a clock of `now`. -/
def nightSince (now start : Nat) : Nat := (now % DAY + DAY - start % DAY) % DAY

/-- Length of the night. -/
def nightLen (start fin : Nat) : Nat := (fin % DAY + DAY - start % DAY) % DAY

/-- The fraction for a clock `s` minutes into a night of `l` minutes: `(num, den)` is `num / den`. -/
def nightF (s l fade : Nat) : Nat × Nat :=
  if l = 0 ∨ l ≤ s then (0, 1)
  else
    let f := min fade (l / 2)
    if f = 0 then (1, 1) else (min (min s (l - s)) f, f)

/-- `(num, den)`, the fraction is `num / den`. -/
def night (now start fin fade : Nat) : Nat × Nat := nightF (nightSince now start) (nightLen start fin) fade

theorem nightF_den_pos (s l fade : Nat) : 0 < (nightF s l fade).2 := by
  unfold nightF
  split
  · decide
  · simp only
    split
    · decide
    · omega

theorem nightF_le_one (s l fade : Nat) : (nightF s l fade).1 ≤ (nightF s l fade).2 := by
  unfold nightF
  split
  · simp
  · simp only
    split
    · simp
    · simp only; omega

theorem night_den_pos (now start fin fade : Nat) : 0 < (night now start fin fade).2 := nightF_den_pos _ _ _

/-- A fraction between 0 and 1. -/
theorem night_le_one (now start fin fade : Nat) : (night now start fin fade).1 ≤ (night now start fin fade).2 :=
  nightF_le_one _ _ _

/-- Outside the night it is 0. -/
theorem night_outside (s l fade : Nat) (h : l ≤ s) : nightF s l fade = (0, 1) := by
  simp [nightF, h]

/-- No night (start = end) is never night. -/
theorem night_none (now start fade : Nat) : night now start start fade = (0, 1) := by
  have : nightLen start start = 0 := by
    unfold nightLen
    have : start % DAY + DAY - start % DAY = DAY := by omega
    rw [this]; simp [DAY]
  simp [night, nightF, this]

/-- In the middle of the night, past the fade on both sides, it is full night. -/
theorem nightF_full (s l fade : Nat) (h1 : fade ≤ s) (h2 : s + fade ≤ l) (hf : 0 < fade) :
    (nightF s l fade).1 = (nightF s l fade).2 := by
  have hc : ¬(l = 0 ∨ l ≤ s) := by omega
  have hm : min fade (l / 2) = fade := by omega
  simp [nightF, hc, hm, Nat.pos_iff_ne_zero.mp hf]
  omega

/-- The same distance from the start and from the end gives the same fraction. -/
theorem nightF_symm (s l fade : Nat) (h0 : 0 < s) (h : s < l) : nightF s l fade = nightF (l - s) l fade := by
  have h1 : ¬(l = 0 ∨ l ≤ s) := by omega
  have h2 : ¬(l = 0 ∨ l ≤ l - s) := by omega
  have e : l - (l - s) = s := by omega
  simp only [nightF, h1, h2, ite_false, e, Nat.min_comm s (l - s)]

end Finedesktop
