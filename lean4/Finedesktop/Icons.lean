/-!
Model of the icon grid in `src/components/deskproc.rs` (`cell_at`, `item_at`) and the theorems it exists for: the
cells tile the surface without overlap, a click on a cell finds that icon, a miss finds none, and every cell sits
inside the surface when at least one row fits. No Mathlib: core Lean only. Constants are the Rust ones.
-/
namespace Finedesktop

def cellW : Int := 104
def cellH : Int := 88
def margin : Int := 12

/-- Rows per column: `((h - top - MARGIN) / CELL_H).max(1)`. Rust `/` on i32 truncates toward zero, so a negative
numerator gives 0 or less and the `max(1)` makes it 1: the same as the `else` branch. -/
def rows (h top : Int) : Nat :=
  if h - top - margin ≥ 0 then max 1 ((h - top - margin).toNat / 88) else 1

/-- Top left corner of cell `n`: down the column, then the next column. -/
def cellAt (n : Nat) (h top : Int) : Int × Int :=
  (margin + ((n / rows h top : Nat) : Int) * cellW, top + ((n % rows h top : Nat) : Int) * cellH)

def inCell (n : Nat) (h top x y : Int) : Bool :=
  let c := cellAt n h top
  decide (c.1 ≤ x ∧ x < c.1 + cellW ∧ c.2 ≤ y ∧ y < c.2 + cellH)

/-- The first icon under the point, as `item_at` (`(0..count).find`). -/
def itemAt (count : Nat) (h top x y : Int) : Option Nat :=
  (List.range count).find? (fun n => inCell n h top x y)

theorem rows_pos (h top : Int) : 0 < rows h top := by
  unfold rows; split <;> omega

/-- The arithmetic core of `cells_disjoint`, with the row count `r` abstract: cell `n` is column `n / r`, row `n % r`. -/
theorem disjoint_core (r : Nat) (hr : 0 < r) (n m : Nat) (x y mg tp : Int) (hne : n ≠ m)
    (a1 : mg + ((n / r : Nat) : Int) * 104 ≤ x) (a2 : x < mg + ((n / r : Nat) : Int) * 104 + 104)
    (a3 : tp + ((n % r : Nat) : Int) * 88 ≤ y) (a4 : y < tp + ((n % r : Nat) : Int) * 88 + 88)
    (b1 : mg + ((m / r : Nat) : Int) * 104 ≤ x) (b2 : x < mg + ((m / r : Nat) : Int) * 104 + 104)
    (b3 : tp + ((m % r : Nat) : Int) * 88 ≤ y) (b4 : y < tp + ((m % r : Nat) : Int) * 88 + 88) : False := by
  have h1 := Nat.div_add_mod n r
  have h2 := Nat.div_add_mod m r
  have h3 := Nat.mod_lt n hr
  have h4 := Nat.mod_lt m hr
  generalize n / r = c at *
  generalize m / r = c' at *
  generalize n % r = k at *
  generalize m % r = k' at *
  by_cases hc : c = c'
  · subst hc
    have : k ≠ k' := by
      intro e; subst e; apply hne; omega
    omega
  · omega

/-- Two different cells never share a pixel. -/
theorem cells_disjoint (n m : Nat) (h top x y : Int) (hne : n ≠ m)
    (hn : inCell n h top x y = true) (hm : inCell m h top x y = true) : False := by
  have hr := rows_pos h top
  simp only [inCell, cellAt, cellW, cellH] at hn hm
  have hn := of_decide_eq_true hn
  have hm := of_decide_eq_true hm
  obtain ⟨a1, a2, a3, a4⟩ := hn
  obtain ⟨b1, b2, b3, b4⟩ := hm
  exact disjoint_core (rows h top) hr n m x y margin top hne a1 a2 a3 a4 b1 b2 b3 b4

/-- A click on a cell's own top left corner finds that icon (cells are disjoint, so no earlier one can claim it). -/
theorem find_own (count n : Nat) (h top : Int) (hn : n < count) :
    itemAt count h top (cellAt n h top).1 (cellAt n h top).2 = some n := by
  have own : inCell n h top (cellAt n h top).1 (cellAt n h top).2 = true := by
    simp only [inCell, cellAt, cellW, cellH]
    exact decide_eq_true (by omega)
  have none_before : ∀ m, m ≠ n → inCell m h top (cellAt n h top).1 (cellAt n h top).2 = false := by
    intro m hm
    cases hb : inCell m h top (cellAt n h top).1 (cellAt n h top).2
    · rfl
    · exact (cells_disjoint m n h top _ _ hm hb own).elim
  unfold itemAt
  induction count with
  | zero => omega
  | succ c ih =>
    rw [List.range_succ, List.find?_append]
    by_cases hlt : n < c
    · rw [ih hlt]; rfl
    · have hnc : n = c := by omega
      subst hnc
      have : (List.range n).find? (fun m => inCell m h top (cellAt n h top).1 (cellAt n h top).2) = none := by
        rw [List.find?_eq_none]
        intro m hm
        have := none_before m (by have := List.mem_range.mp hm; omega)
        simp [this]
      rw [this]; simp [own]

/-- Whatever `itemAt` returns really contains the point. -/
theorem find_inside (count : Nat) (h top x y : Int) (n : Nat) (e : itemAt count h top x y = some n) :
    inCell n h top x y = true := by
  unfold itemAt at e
  have := List.find?_some e
  simpa using this

/-- No icon means no cell of the first `count` holds the point. -/
theorem find_none (count : Nat) (h top x y : Int) (e : itemAt count h top x y = none) :
    ∀ n, n < count → inCell n h top x y = false := by
  unfold itemAt at e
  rw [List.find?_eq_none] at e
  intro n hn
  have := e n (List.mem_range.mpr hn)
  simpa using this

/-- Every cell lies inside the surface (margin kept on the right-hand side and below) once one row fits. -/
theorem cell_inside_rows (n : Nat) (h top : Int) (hfit : h - top - margin ≥ cellH) :
    top ≤ (cellAt n h top).2 ∧ (cellAt n h top).2 + cellH ≤ h - margin := by
  have hr : rows h top = (h - top - margin).toNat / 88 := by
    unfold rows margin cellH at *
    have c : h - top - 12 ≥ 0 := by omega
    simp only [c, ↓reduceIte]
    have : 1 ≤ (h - top - 12).toNat / 88 := by omega
    exact Nat.max_eq_right this
  have hk := Nat.mod_lt n (rows_pos h top)
  simp only [cellAt]
  generalize rows h top = r at hr hk
  generalize n % r = k at hk
  unfold margin cellH at *
  omega

end Finedesktop
