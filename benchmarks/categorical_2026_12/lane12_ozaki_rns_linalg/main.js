"use strict";
function modPos(x, m) { const r = x % m; return r < 0 ? r + m : r; }
function crt3Signed(r0, r1, r2) {
  const x0 = r0;
  const x1 = modPos((r1 - x0) * 43, 257);
  const t2 = modPos((r2 - x0) * 22, 263);
  const x2 = modPos((t2 - x1) * 44, 263);
  const u = x0 + 251 * (x1 + 257 * x2);
  return u >= 8482670 ? u - 16965341 : u;
}

const n = 48, rounds = 12;
const a = new Int32Array(n * n), b = new Int32Array(n * n);
for (let i = 0; i < n * n; i++) {
  a[i] = ((i * 37 + 13) % 101) - 50;
  b[i] = ((i * 53 + 7) % 101) - 50;
}
const modMask = 2147483647;
let hash = 2166136261, trace = 0;
for (let r = 0; r < rounds; r++) {
  for (let row = 0; row < n; row++) {
    for (let col = 0; col < n; col++) {
      let s0 = 0, s1 = 0, s2 = 0;
      for (let k = 0; k < n; k++) {
        const av = a[row * n + k] + (r & 3);
        const bv = b[k * n + col];
        s0 = (s0 + modPos(av, 251) * modPos(bv, 251)) % 251;
        s1 = (s1 + modPos(av, 257) * modPos(bv, 257)) % 257;
        s2 = (s2 + modPos(av, 263) * modPos(bv, 263)) % 263;
      }
      const val = crt3Signed(s0, s1, s2);
      if (row === col) trace += val;
      hash = Math.imul(hash ^ (val & 65535), 16777619) & modMask;
    }
  }
}
console.log(`${trace} ${hash}`);
