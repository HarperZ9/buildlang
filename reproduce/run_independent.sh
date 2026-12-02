#!/usr/bin/env bash
# SPDX-FileCopyrightText: 2026 Zain Dana Harper
# SPDX-License-Identifier: MIT
#
# Zero-Trust Independent Reproduction Entrypoint (Pure BuildLang 2.1.0, Zero Python).
# Compiles reproduce/verify_independent_claims.bld with buildc and runs the full
# PolyBench/C 4.2.1, CLBG, Costas, WAND vs SQLite3, 0-ULP DETMATH, TPC-H SQL
# (BuildDB/qdb vs SQLite3), Stage0->Stage1->Stage2->Stage3 5-target zero-C self-host,
# 5-backend GPU Shader IR + verify-cert, and planted tamper control suite.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

OS_TAG="linux"
EXE=""
HOST_ROOT="$ROOT"
case "$(uname -s 2>/dev/null || echo Linux)" in
  MINGW*|MSYS*|CYGWIN*|Windows_NT)
    OS_TAG="windows"
    EXE=".exe"
    HOST_ROOT="$(pwd -W)"
    ;;
  Darwin)
    OS_TAG="macos"
    ;;
esac

ROUNDS="${REPRO_ROUNDS:-${ROUNDS:-5}}"
WORK="${REPRO_WORK:-reproduce/out}"
export BUILDLANG_STDLIB="$HOST_ROOT/stdlib"

BUILDC_OVERRIDE="${BUILDC_BIN:-${BUILDC:-}}"
if [ -n "$BUILDC_OVERRIDE" ]; then
  BUILDC="$BUILDC_OVERRIDE"
elif [ -x "$ROOT/compiler/target/release/buildc${EXE}" ]; then
  BUILDC="compiler/target/release/buildc${EXE}"
elif command -v buildc >/dev/null 2>&1; then
  BUILDC="$(command -v buildc)"
else
  echo "[reproduce] Building buildc from source (cargo build --release --locked)..."
  (cd "$ROOT/compiler" && cargo build --release --locked)
  BUILDC="compiler/target/release/buildc${EXE}"
fi

mkdir -p "$WORK"

echo "=== Toolchain Provenance ==="
"$BUILDC" --version
gcc --version | head -n 1
rustc --version
if command -v spirv-val >/dev/null 2>&1; then
  spirv-val --version | head -n 1
fi

HARNESS_BIN="$WORK/verify_independent_claims.exe"
echo "[reproduce] Checking and compiling pure BuildLang harness (reproduce/verify_independent_claims.bld)..."
"$BUILDC" check --strict-ownership reproduce/verify_independent_claims.bld
"$BUILDC" lint reproduce/verify_independent_claims.bld
"$BUILDC" reproduce/verify_independent_claims.bld -O 2 -o "$HARNESS_BIN"
if [ "$OS_TAG" != "windows" ]; then
  chmod +x "$HARNESS_BIN"
fi

echo "[reproduce] Running independent verification suite (os=$OS_TAG, rounds=$ROUNDS)..."
"$HARNESS_BIN" "$BUILDC" "$WORK" "$ROUNDS" "$OS_TAG"

if command -v spirv-val >/dev/null 2>&1 && [ -f "$WORK/n106_kernel.spv" ]; then
  echo "[reproduce] Running Khronos spirv-val on $WORK/n106_kernel.spv..."
  spirv-val "$WORK/n106_kernel.spv"
  echo "[reproduce] spirv-val PASSED"
fi

echo ""
cat "$WORK/reproduce_summary.md"

if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  {
    cat "$WORK/reproduce_summary.md"
    echo ""
    echo "### Runner Toolchain & Hardware Provenance"
    echo '```text'
    "$BUILDC" --version
    gcc --version | head -n 1
    rustc --version
    if [ "$OS_TAG" = "linux" ] && command -v lscpu >/dev/null 2>&1; then
      lscpu | grep -E "Model name|CPU\(s\):|Architecture" || true
    elif [ "$OS_TAG" = "windows" ]; then
      uname -a
    fi
    echo '```'
  } >> "$GITHUB_STEP_SUMMARY"
fi
