"use strict";
const n = 128, inf = 1000000000;
const dist = new Int32Array(n * n);
let seed = 777777;
const modMask = 2147483647;
for (let i = 0; i < n; i++) {
  for (let j = 0; j < n; j++) {
    if (i !== j) {
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      dist[i * n + j] = (seed & 3) === 0 ? inf : (((seed >> 16) & 1023) + 1);
    }
  }
}
for (let k = 0; k < n; k++) {
  const kOff = k * n;
  for (let i = 0; i < n; i++) {
    const iOff = i * n;
    const dik = dist[iOff + k];
    for (let j = 0; j < n; j++) {
      const cand = dik + dist[kOff + j];
      if (cand < dist[iOff + j]) dist[iOff + j] = cand;
    }
  }
}
let total = 0, hash = 2166136261;
for (let i = 0; i < n * n; i++) {
  const d = dist[i];
  total += d;
  hash = Math.imul(hash ^ (d & 65535), 16777619) & modMask;
}
console.log(`${total} ${hash}`);
