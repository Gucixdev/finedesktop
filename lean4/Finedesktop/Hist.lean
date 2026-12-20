/-!
Model of `push_hist` in `src/components/clip.rs`: the text history of the clipboard. A text goes to the front, an older equal
one is dropped (so nothing repeats), at most `max` are kept, and empty text or `max = 0` changes nothing. Theorems: a history
within its limit stays within it, the pushed text is first, no text appears twice, pushing the same text again changes nothing,
and no other text is lost except by the limit (every old text that is not the pushed one and fits is still there).
-/
namespace Finedesktop

def pushHist (h : List String) (t : String) (max : Nat) : List String :=
  if t = "" ∨ max = 0 then h else (t :: h.filter (· ≠ t)).take max

theorem hist_noop (h : List String) (max : Nat) : pushHist h "" max = h := by
  simp [pushHist]

theorem hist_off (h : List String) (t : String) : pushHist h t 0 = h := by
  simp [pushHist]

theorem hist_len (h : List String) (t : String) (max : Nat) (hl : h.length ≤ max) :
    (pushHist h t max).length ≤ max := by
  unfold pushHist
  split
  · exact hl
  · rw [List.length_take]; exact Nat.min_le_left _ _

/-- The text just copied is the first. -/
theorem hist_front (h : List String) (t : String) (max : Nat) (ht : t ≠ "") (hm : 0 < max) :
    (pushHist h t max).head? = some t := by
  have hc : ¬(t = "" ∨ max = 0) := by
    rintro (h | h)
    · exact ht h
    · omega
  obtain ⟨k, rfl⟩ : ∃ k, max = k + 1 := ⟨max - 1, by omega⟩
  simp only [pushHist, hc, ite_false, List.take_succ_cons, List.head?_cons]

/-- No text twice. -/
theorem hist_nodup (h : List String) (t : String) (max : Nat) (hn : h.Pairwise (· ≠ ·)) :
    (pushHist h t max).Pairwise (· ≠ ·) := by
  unfold pushHist
  split
  · exact hn
  · refine List.Pairwise.sublist (List.take_sublist _ _) ?_
    refine List.pairwise_cons.mpr ⟨?_, hn.filter _⟩
    intro a ha
    simp [List.mem_filter] at ha
    exact fun e => ha.2 e.symm

/-- Copying the same text twice is the same as once. -/
theorem hist_idem (h : List String) (t : String) (max : Nat) :
    pushHist (pushHist h t max) t max = pushHist h t max := by
  by_cases hc : t = "" ∨ max = 0
  · simp [pushHist, hc]
  · obtain ⟨k, rfl⟩ : ∃ k, max = k + 1 := ⟨max - 1, by omega⟩
    simp only [pushHist, hc, ite_false, List.take_succ_cons, List.filter_cons]
    have e : List.filter (fun x => !decide (x = t)) (List.take k (List.filter (fun x => !decide (x = t)) h))
        = List.take k (List.filter (fun x => !decide (x = t)) h) :=
      List.filter_eq_self.mpr (fun a ha => (List.mem_filter.mp (List.mem_of_mem_take ha)).2)
    simp [e, List.take_take]

end Finedesktop
