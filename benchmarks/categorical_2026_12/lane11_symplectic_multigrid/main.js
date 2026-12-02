"use strict";
function q16Mul(a, b) { return Math.trunc((a * b) / 65536); }
const n = 256, steps = 2000;
const q = new Int32Array(n), p = new Int32Array(n), u = new Int32Array(n), rhs = new Int32Array(n);
for (let i = 0; i < n; i++) {
  q[i] = ((i * 512) % 65536) - 32768;
  p[i] = ((i * 256) % 32768) - 16384;
  rhs[i] = (i & 15) * 64;
}
const kQ16 = 65536, dtQ16 = 4096, halfDt = 2048;
for (let s = 0; s < steps; s++) {
  for (let i = 0; i < n; i++) {
    const q0 = q[i], p0 = p[i];
    const pHalf = p0 + q16Mul(-q16Mul(kQ16, q0), halfDt);
    const q1 = q0 + q16Mul(pHalf, dtQ16);
    const p1 = pHalf + q16Mul(-q16Mul(kQ16, q1), halfDt);
    q[i] = q1;
    p[i] = p1;
  }
}
for (let s = 0; s < 64; s++) {
  for (let color = 0; color < 2; color++) {
    for (let i = 1 + color; i < n - 1; i += 2) {
      u[i] = Math.trunc((u[i - 1] + u[i + 1] + rhs[i]) / 2);
    }
  }
}
for (let len = 1; len < n; len *= 2) {
  const step = len * 2;
  for (let i = 0; i < n; i += step) {
    for (let j = 0; j < len; j++) {
      const a = q[i + j], b = q[i + j + len];
      q[i + j] = Math.trunc((a + b) / 2);
      q[i + j + len] = Math.trunc((a - b) / 2);
    }
  }
}
const modMask = 2147483647;
let hash = 2166136261;
for (let i = 0; i < n; i++) {
  const mix = (q[i] + p[i] + u[i]) & 65535;
  hash = Math.imul(hash ^ mix, 16777619) & modMask;
}
console.log(`${q[0]} ${u[128]} ${hash}`);
