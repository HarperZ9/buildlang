# BuildLang Superoptimizer Certificate Specification (`buildlang.superopt-cert/v1`)

This document specifies the public wire format, MIR expression grammar, rewrite rule semantics, monotonic cost model, and fail-closed verification rules for `buildlang.superopt-cert/v1` certificates emitted by `buildc -O 3 --superopt --emit-cert <path>` and checked by `buildc verify-cert <path>`, `proofs/check_superopt_cert_standalone.bld`, and the machine-checked Lean 4.36.0 proof `proofs/lean4/BuildLang/SuperoptSoundness.lean`.

## 1. Threat Model and Trust Boundary

The equality-saturation search (`e-graph` congruence closure and cost extraction) is treated as an untrusted proposer. The certificate verifier trusts only:

1. Exact operational semantics of BuildLang MIR expressions (`eval env e` in `SuperoptSoundness.lean`).
2. Soundness of each primitive algebraic rewrite step (`applyStep_sound`, machine-checked with `lean --trust=0`, zero `sorry`, zero custom `axiom`).
3. Strict non-increasing (or strictly decreasing) MIR cost across the certificate trace (`after_cost <= before_cost`).
4. Cryptographic binding (`source_sha256` and `mir_digest`) between the input `.bld` module and the rewritten MIR nodes.

Any malformed JSON field, unknown schema string, mismatched source digest, invalid rule application, or cost regression causes immediate non-zero exit (`exit 2`).

## 2. Canonical JSON Envelope

Every `buildlang.superopt-cert/v1` file is UTF-8 JSON carrying these required top-level fields:

```json
{
  "schema": "buildlang.superopt-cert/v1",
  "compiler_version": "2.1.0",
  "source_path": "reproduce/detmath_0ulp/main.bld",
  "source_sha256": "<64-hex FIPS 180-4 SHA-256 of input .bld>",
  "functions": [
    {
      "name": "kernel_fn",
      "before_cost": 42,
      "after_cost": 28,
      "before_mir_hash": "<hex>",
      "after_mir_hash": "<hex>",
      "steps": [
        { "rule": "fuseMulAdd", "path": "here", "delta_cost": -2 }
      ]
    }
  ],
  "total_before_cost": 42,
  "total_after_cost": 28
}
```

## 3. Verified Rewrite Rule Table

Each step names one rule from the verified basis proved sound in `proofs/lean4/BuildLang/SuperoptSoundness.lean`:

| Rule ID | Pattern (`before`) | Replacement (`after`) | Cost Delta (`mirCost`) | Guard Condition |
|---|---|---|---:|---|
| `addZeroRight` | `add(a, const(0))` | `a` | `-3` | Exact integer or DETMATH `+0` |
| `addZeroLeft` | `add(const(0), a)` | `a` | `-3` | Exact integer or DETMATH `+0` |
| `subZeroRight` | `sub(a, const(0))` | `a` | `-3` | Exact integer `0` |
| `subSelf` | `sub(a, b)` | `const(0)` | `-(1 + 2*cost(a))` | Pure expression `a == b` |
| `mulOneRight` | `mul(a, const(1))` | `a` | `-5` | Exact integer or float `1` |
| `mulOneLeft` | `mul(const(1), a)` | `a` | `-5` | Exact integer or float `1` |
| `mulZeroRight` | `mul(a, const(0))` | `const(0)` | `-(4 + cost(a))` | Pure integer `a` (disabled on IEEE-754 `NaN`/`Inf` lanes) |
| `mulZeroLeft` | `mul(const(0), a)` | `const(0)` | `-(4 + cost(a))` | Pure integer `a` |
| `mulTwoToAdd` | `mul(a, const(2))` | `add(a, a)` | `cost(a) - 3` | Applied when `cost(a) <= 2` (`var` or `const`) |
| `negNeg` | `neg(neg(a))` | `a` | `-2` | Wrapping or float negation |
| `fuseMulAdd` | `add(mul(a, b), c)` | `fma(a, b, c)` | `-2` | Enabled under `--superopt`; disabled in strict non-FMA `DETMATH` mode |
| `selTrue` | `sel(true, t, f)` | `t` | `-(2 + cost(f))` | Pure branches |
| `selFalse` | `sel(false, t, f)` | `f` | `-(2 + cost(t))` | Pure branches |
| `selSame` | `sel(p, t, f)` | `t` | `-(2 + cost(t))` | Pure `t == f` |
| `commAdd` | `add(a, b)` | `add(b, a)` | `0` | Canonical operand ordering |

## 4. Independent Verification Commands

1. **Machine-check the Lean 4 soundness, cost-reduction, and stack-machine translation validation proofs (`0` `sorry`, `0` `axiom`):**
   ```bash
   lean --trust=0 proofs/lean4/BuildLang/SuperoptSoundness.lean
   ```
2. **Run the standalone zero-trust BuildLang verifier (self-tests valid traces and 5 planted tampered certificates):**
   ```bash
   buildc run proofs/check_superopt_cert_standalone.bld
   ```
3. **Verify any emitted `.superopt.cert.json` or `.gpu.cert.json` artifact via `buildc`:**
   ```bash
   buildc verify-cert path/to/program.superopt.cert.json
   ```
