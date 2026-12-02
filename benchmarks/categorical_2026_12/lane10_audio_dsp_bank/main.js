"use strict";
function q16Trunc(a, b) { return Math.trunc((a * b) / 65536); }
function clampQ16(x) { return x > 131072 ? 131072 : (x < -131072 ? -131072 : x); }

const samples = 48000;
const z1 = new Int32Array(8), z2 = new Int32Array(8), m1 = new Int32Array(8), m2 = new Int32Array(8);
const b0 = 16384, b1 = 32768, b2 = 16384, a1 = -45875, a2 = 19660;
const modMask = 2147483647;
let seed = 424242, energy = 0, hash = 2166136261;

for (let n = 0; n < samples; n++) {
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  const xIn = ((seed >> 16) & 32767) - 16384;
  let mix = 0;
  for (let c = 0; c < 8; c++) {
    const y = q16Trunc(b0, xIn) + z1[c];
    const nz1 = q16Trunc(b1, xIn) - q16Trunc(a1, y) + z2[c];
    const nz2 = q16Trunc(b2, xIn) - q16Trunc(a2, y);
    z1[c] = clampQ16(nz1);
    z2[c] = clampQ16(nz2);
    const yc = clampQ16(y);

    const c1 = 110000 - c * 4096;
    const c2 = 62000;
    const my = clampQ16(q16Trunc(c1, m1[c]) - q16Trunc(c2, m2[c]) + Math.trunc(yc / 4));
    m2[c] = m1[c];
    m1[c] = my;
    mix += my;
  }
  energy = (energy + (mix < 0 ? -mix : mix)) & modMask;
  hash = Math.imul(hash ^ (mix & 65535), 16777619) & modMask;
}
console.log(`${energy} ${hash}`);
