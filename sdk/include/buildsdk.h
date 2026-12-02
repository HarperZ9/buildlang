/*
 * SPDX-FileCopyrightText: 2026 Zain Dana Harper
 * SPDX-License-Identifier: MIT
 *
 * BuildSDK 2.0.0 - Unified Sovereign SDK & Stable Cross-Language C ABI Header (N109)
 * Binary-compatible with `sdk/buildsdk.bld` (`buildc build --release --emit staticlib`).
 * Embeddable directly from C, C++, Rust, Python (ctypes/cffi), Node.js (N-API/FFI),
 * Go (cgo), Zig, C#, Swift, and WebAssembly host environments.
 */

#ifndef BUILDSDK_H
#define BUILDSDK_H

#include <stdint.h>
#include <stdbool.h>
#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Semantic ABI version: 2.0.0 -> 20000 */
#define BUILDSDK_ABI_VERSION          20000U
#define BUILDSDK_ARENA_MAGIC          UINT64_C(4777278666642584112)

/* Uniform Fail-Closed Status Codes */
#define BUILDSDK_OK                              0
#define BUILDSDK_ERR_ARENA_OR_ARG            (-1090)
#define BUILDSDK_ERR_RHP_UNSTABLE_POLE       (-1091)
#define BUILDSDK_ERR_NYQUIST_VIOLATION       (-1092)
#define BUILDSDK_ERR_PARITY_DRIFT            (-1093)
#define BUILDSDK_ERR_EFFECT_ESCALATION       (-1094)
#define BUILDSDK_ERR_UNBOUNDED_RTL_LOOP      (-1095)
#define BUILDSDK_ERR_DETERMINISM_MISMATCH    (-1096)

/* Universal Substrate Auto-Detection Identifiers */
#define BUILDSDK_SUBSTRATE_AUTO                  0
#define BUILDSDK_SUBSTRATE_DIGITAL_SOURCE        1
#define BUILDSDK_SUBSTRATE_MACHINE_BINARY        2
#define BUILDSDK_SUBSTRATE_DIGITAL_RTL           3
#define BUILDSDK_SUBSTRATE_ANALOG_CIRCUIT        4

/* Explicit Effect & Capability Bitmasks */
#define BUILDSDK_EFF_PURE                        0U
#define BUILDSDK_EFF_CONSOLE                     (1U << 0)
#define BUILDSDK_EFF_FILESYSTEM                  (1U << 1)
#define BUILDSDK_EFF_CLOCK                       (1U << 2)
#define BUILDSDK_EFF_ENVIRONMENT                 (1U << 3)
#define BUILDSDK_EFF_NETWORK                     (1U << 4)
#define BUILDSDK_EFF_PROCESS                     (1U << 5)

/* Edge-Case Nuance Advisory Bitmasks */
#define BUILDSDK_ADV_POINTER_ALIASING            (1U << 0)
#define BUILDSDK_ADV_IEEE_NAN_PAYLOAD            (1U << 1)
#define BUILDSDK_ADV_NYQUIST_CRAMPING            (1U << 2)
#define BUILDSDK_ADV_BOUNDED_RTL_UNROLL          (1U << 3)

/* Automated Safe Shim Bitmasks */
#define BUILDSDK_SHIM_DISJOINT_SLICE_GUARD       (1U << 0)
#define BUILDSDK_SHIM_DETMATH_NAN_CANON          (1U << 1)
#define BUILDSDK_SHIM_ANALOG_OVERSAMPLE_8X       (1U << 2)
#define BUILDSDK_SHIM_PIPELINE_TREE_UNROLL       (1U << 3)

/* Hardware Transpilation Targets */
#define BUILDSDK_HW_VERILOG_2001_RTL             1
#define BUILDSDK_HW_DELTA_SIGMA_1BIT_PDM         2
#define BUILDSDK_HW_SYNCHRONOUS_PWM_CARRIER      3

typedef struct BuildSdkArena {
    uint64_t magic;
    uint32_t version;
    uint32_t generation;
    uint64_t capacity_bytes;
    uint64_t used_bytes;
    uint64_t watermark_bytes;
    uint32_t alloc_count;
    bool sealed;
} BuildSdkArena;

typedef struct BuildSdkAdoptRequest {
    int32_t substrate_hint;
    uint32_t capability_budget_mask;
    uint32_t inferred_source_effects;
    bool allow_oscillator;
    double sample_rate_hz;
    double cutoff_hz;
    double b2;
    double b1;
    double b0;
    double a2;
    double a1;
    double a0;
    int64_t nonlinear_drive_q16;
} BuildSdkAdoptRequest;

typedef struct BuildSdkAdoptResult {
    int32_t status_code;
    int32_t detected_substrate;
    uint32_t inferred_effects_mask;
    uint32_t advisory_flags;
    int32_t advisory_count;
    uint32_t shim_applied_mask;
    int64_t ulp_max_drift;
    int64_t passband_err_udb;
    int64_t phase_err_urad;
    int32_t ir_node_count;
    int32_t superopt_rewrites;
    uint64_t module_fnv1a;
} BuildSdkAdoptResult;

typedef struct BuildSdkVerifyReport {
    int32_t status_code;
    bool parity_ok;
    bool cert_valid;
    bool determinism_locked;
    uint64_t wcet_cycles;
    uint64_t build_hash_fnv1a;
} BuildSdkVerifyReport;

typedef struct BuildSdkReceipt {
    int32_t status_code;
    uint32_t schema_version;
    int32_t substrate_id;
    bool verified;
    uint64_t source_fnv1a;
    uint64_t ported_fnv1a;
    uint64_t receipt_fnv1a;
} BuildSdkReceipt;

typedef struct BuildSdkHardwareOut {
    int32_t status_code;
    int32_t target_kind;
    int32_t pipeline_stages;
    int32_t lut_estimate;
    int32_t register_bits;
    int32_t max_clock_mhz;
    int64_t bitstream_density_q16;
    uint64_t netlist_fnv1a;
} BuildSdkHardwareOut;

int32_t buildsdk_init(uint64_t capacity_bytes, BuildSdkArena* out_arena);

int32_t buildsdk_arena_alloc(
    BuildSdkArena* arena,
    uint64_t size_bytes,
    uint64_t align_bytes,
    uint64_t* out_offset
);

int32_t buildsdk_arena_reset(BuildSdkArena* arena);

int32_t buildsdk_adopt(
    BuildSdkArena* arena,
    const uint8_t* src_bytes,
    uintptr_t src_len,
    BuildSdkAdoptRequest req,
    BuildSdkAdoptResult* out_res
);

int32_t buildsdk_compile_and_verify(
    BuildSdkArena* arena,
    BuildSdkAdoptResult adopt_res,
    uint64_t expected_fnv1a,
    int64_t planted_drift,
    BuildSdkVerifyReport* out_verify
);

int32_t buildsdk_emit_receipt(
    BuildSdkArena* arena,
    BuildSdkAdoptResult adopt_res,
    BuildSdkVerifyReport verify_rep,
    uint64_t source_fnv1a,
    BuildSdkReceipt* out_receipt
);

int32_t buildsdk_transpile_hardware(
    BuildSdkArena* arena,
    BuildSdkAdoptResult adopt_res,
    int32_t target_kind,
    int64_t loop_bound_cycles,
    BuildSdkHardwareOut* out_hw
);

#ifdef __cplusplus
}
#endif

#endif /* BUILDSDK_H */
