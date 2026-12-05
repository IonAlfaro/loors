import Mathlib

open Finset

theorem sum_odd (n : ℕ) : ∑ i ∈ Finset.range n, (2 * i + 1) = n ^ 2 := by
  sorry

theorem six_dvd (n : ℤ) : (6 : ℤ) ∣ n ^ 3 - n := by
  sorry

theorem am_gm (a b : ℝ) (ha : 0 ≤ a) (hb : 0 ≤ b) : Real.sqrt (a * b) ≤ (a + b) / 2 := by
  sorry

theorem primes_three_mod_four : ∀ n : ℕ, ∃ p : ℕ, n < p ∧ p.Prime ∧ p % 4 = 3 := by
  sorry
