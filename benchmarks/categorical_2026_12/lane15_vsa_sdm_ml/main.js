"use strict";
function popcnt31(xIn) {
  let x = xIn & 2147483647;
  x = x - ((x >> 1) & 1431655765);
  x = (x & 858993459) + ((x >> 2) & 858993459);
  x = (x + (x >> 4)) & 252645135;
  x = x + (x >> 8);
  x = x + (x >> 16);
  return x & 63;
}

const nQ = 256, nRows = 256, words = 16, radius = 248, modMask = 2147483647;
const addrs = new Int32Array(nRows * words), queries = new Int32Array(nQ * words);
let seed = 31415926;
for (let i = 0; i < nRows * words; i++) {
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  addrs[i] = seed;
}
for (let i = 0; i < nQ * words; i++) {
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  queries[i] = seed;
}
let totalActive = 0, totalDist = 0, hash = 2166136261;
for (let q = 0; q < nQ; q++) {
  const qOff = q * words;
  for (let r = 0; r < nRows; r++) {
    const rOff = r * words;
    let d = 0;
    for (let w = 0; w < words; w++) {
      d += popcnt31(queries[qOff + w] ^ addrs[rOff + w]);
    }
    totalDist += d;
    if (d <= radius) {
      totalActive++;
      hash = Math.imul(hash ^ d, 16777619) & modMask;
    }
  }
}
console.log(`${totalActive} ${totalDist} ${hash}`);
