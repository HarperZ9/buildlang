-- Auto-synthesized by `buildc prove --emit-lean` (Zero-Axiom Lean 4 Kernel Proof)
-- Machine-checkable via `lean --trust=0` with zero external tactics or SMT trust.

namespace BuildLang.AutoProof

theorem interval_add_sound (a b lo1 hi1 lo2 hi2 : Int)
    (ha : lo1 ≤ a ∧ a ≤ hi1) (hb : lo2 ≤ b ∧ b ≤ hi2) :
    lo1 + lo2 ≤ a + b ∧ a + b ≤ hi1 + hi2 := by
  omega

end BuildLang.AutoProof
