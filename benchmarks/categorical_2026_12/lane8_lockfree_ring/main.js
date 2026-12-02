"use strict";
const n = 1000000;
const cap = 4096;
const mask = 4095;
const ring = new Int32Array(cap);
let head = 0, tail = 0;
let seed = 987654321;
const modMask = 2147483647;
let pushed = 0, popped = 0;
let hash = 2166136261;

for (let i = 0; i < n; i++) {
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  const burst = (seed & 7) + 1;
  for (let b = 0; b < burst; b++) {
    const nextHead = (head + 1) & mask;
    if (nextHead !== tail) {
      ring[head] = (seed + b * 131 + i) & modMask;
      head = nextHead;
      pushed++;
    }
  }
  const drain = ((seed >> 4) & 7) + 1;
  for (let b = 0; b < drain; b++) {
    if (head !== tail) {
      const v = ring[tail];
      tail = (tail + 1) & mask;
      popped++;
      hash = Math.imul(hash ^ (v & 65535), 16777619) & modMask;
    }
  }
}
while (head !== tail) {
  const v = ring[tail];
  tail = (tail + 1) & mask;
  popped++;
  hash = Math.imul(hash ^ (v & 65535), 16777619) & modMask;
}
console.log(`${pushed} ${popped} ${hash}`);
