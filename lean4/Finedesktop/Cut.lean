/-!
Model of `cut` in `engine/src/layout_engine.rs`: edge `i` of `c` equal parts of `t` pixels is `(2 t i + c) / (2 c)`, the
exact `t i / c` rounded to the nearest pixel. Theorems: the edges run from 0 to `t` and never go backwards, so the parts
add up to `t`; and no whole pixel is nearer to the exact edge (that is the optimum `julia/run` finds with HiGHS, here proved
for every `t`, `c`, `i`). Cross-multiplied, so everything stays in `Nat`.
-/
namespace Finedesktop

def cut (t c i : Nat) : Nat := (2 * t * i + c) / (2 * c)

/-- Twice `c` times the distance of whole pixel `e` from the exact edge `t i / c`. -/
def dist (t c i e : Nat) : Nat :=
  if 2 * c * e ≤ 2 * t * i then 2 * t * i - 2 * c * e else 2 * c * e - 2 * t * i

theorem cut_zero (t c : Nat) (hc : 0 < c) : cut t c 0 = 0 := by
  unfold cut
  simp only [Nat.mul_zero, Nat.zero_add]
  exact Nat.div_eq_of_lt (by omega)

theorem cut_full (t c : Nat) (hc : 0 < c) : cut t c c = t := by
  unfold cut
  have : 2 * t * c + c = 2 * c * t + c := by
    rw [Nat.mul_assoc 2 c t, Nat.mul_comm c t, Nat.mul_assoc 2 t c]
  rw [this, Nat.mul_add_div (by omega)]
  have : c / (2 * c) = 0 := Nat.div_eq_of_lt (by omega)
  omega

theorem cut_mono (t c i j : Nat) (h : i ≤ j) : cut t c i ≤ cut t c j := by
  unfold cut
  apply Nat.div_le_div_right
  have := Nat.mul_le_mul_left (2 * t) h
  omega

/-- The parts are whole pixels that differ by at most one: the edge never moves by more than `t / c` rounded up. -/
theorem cut_near (t c i : Nat) (hc : 0 < c) :
    2 * c * cut t c i ≤ 2 * t * i + c ∧ 2 * t * i + c < 2 * c * cut t c i + 2 * c := by
  unfold cut
  have h1 := Nat.div_add_mod (2 * t * i + c) (2 * c)
  have h2 := Nat.mod_lt (2 * t * i + c) (show 0 < 2 * c by omega)
  generalize (2 * t * i + c) / (2 * c) = q at *
  generalize (2 * t * i + c) % (2 * c) = r at *
  constructor <;> omega

/-- No whole pixel is nearer to the exact edge than `cut`: it is the optimum for this edge, so all edges at once. -/
theorem cut_optimal (t c i e : Nat) (hc : 0 < c) : dist t c i (cut t c i) ≤ dist t c i e := by
  obtain ⟨n1, n2⟩ := cut_near t c i hc
  generalize cut t c i = q at *
  unfold dist
  rcases Nat.lt_or_ge q e with hlt | hge
  · have : c * (q + 1) ≤ c * e := Nat.mul_le_mul_left c hlt
    have : c * (q + 1) = c * q + c := by rw [Nat.mul_add, Nat.mul_one]
    have : 2 * c * q = 2 * (c * q) := by rw [Nat.mul_assoc]
    have : 2 * c * e = 2 * (c * e) := by rw [Nat.mul_assoc]
    split <;> split <;> omega
  · have : c * e ≤ c * q := Nat.mul_le_mul_left c hge
    have : c * (e + 1) ≤ c * q ∨ e = q := by
      rcases Nat.lt_or_ge e q with h | h
      · exact Or.inl (Nat.mul_le_mul_left c h)
      · exact Or.inr (by omega)
    have : c * (e + 1) = c * e + c := by rw [Nat.mul_add, Nat.mul_one]
    have : 2 * c * q = 2 * (c * q) := by rw [Nat.mul_assoc]
    have : 2 * c * e = 2 * (c * e) := by rw [Nat.mul_assoc]
    rcases ‹c * (e + 1) ≤ c * q ∨ e = q› with h | h
    · split <;> split <;> omega
    · subst h; omega

end Finedesktop
