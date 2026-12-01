"use strict";

function exp2Q16(x) {
  const k = Math.floor(x / 65536);
  const f = x - k * 65536;
  const t4 = 630;
  const t3 = 3638 + Math.floor((t4 * f) / 65536);
  const t2 = 15743 + Math.floor((t3 * f) / 65536);
  const t1 = 45426 + Math.floor((t2 * f) / 65536);
  const res = 65536 + Math.floor((t1 * f) / 65536);
  return res * (1 << k);
}

function sinQ16(angle) {
  let a = angle % 411775;
  if (a < 0) a += 411775;
  let neg = false;
  if (a >= 205887) {
    a -= 205887;
    neg = true;
  }
  if (a > 102944) {
    a = 205887 - a;
  }
  const a2 = Math.floor((a * a) / 65536);
  const a3 = Math.floor((a2 * a) / 65536);
  const a5 = Math.floor((a3 * a2) / 65536);
  const val = a - Math.floor(a3 / 6) + Math.floor(a5 / 120);
  return neg ? -val : val;
}

function atanUnitQ16(r) {
  const r2 = Math.floor((r * r) / 65536);
  const r4 = Math.floor((r2 * r2) / 65536);
  const r6 = Math.floor((r4 * r2) / 65536);
  const poly = 65527 - Math.floor((21646 * r2) / 65536) + Math.floor((11806 * r4) / 65536) - Math.floor((5579 * r6) / 65536);
  return Math.floor((r * poly) / 65536);
}

function atan2Q16(y, x) {
  if (x === 0 && y === 0) return 0;
  const ax = x < 0 ? -x : x;
  const ay = y < 0 ? -y : y;
  let base;
  if (ax >= ay) {
    const r = Math.floor((ay * 65536) / ax);
    base = atanUnitQ16(r);
  } else {
    const r = Math.floor((ax * 65536) / ay);
    base = 102944 - atanUnitQ16(r);
  }
  const ang = x < 0 ? 205887 - base : base;
  return y < 0 ? -ang : ang;
}

function rsqrtQ16(x) {
  const target = x * 65536;
  let g = 65536;
  if (x > 262144) g = 131072;
  else if (x < 16384) g = 32768;
  for (let k = 0; k < 6; k++) {
    g = Math.floor((g + Math.floor(target / g)) / 2);
  }
  if (g <= 0) return 65536;
  return Math.floor(4294967296 / g);
}

function main() {
  let seed = 987654321;
  const modMask = 2147483647;
  let accExp = 0, accSin = 0, accAt2 = 0, accRsq = 0;
  for (let i = 0; i < 500000; i++) {
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const xExp = seed & 262143;
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const xAng = seed % 411775;
    const ax = ((seed >> 8) & 65535) - 32768;
    const ay = ((seed >> 16) & 65535) - 32768;
    const xRsq = (seed & 524287) + 4096;

    accExp = (accExp + exp2Q16(xExp)) & modMask;
    accSin = (accSin + sinQ16(xAng)) & modMask;
    accAt2 = (accAt2 + atan2Q16(ay, ax)) & modMask;
    accRsq = (accRsq + rsqrtQ16(xRsq)) & modMask;
  }
  console.log(`${accExp} ${accSin} ${accAt2} ${accRsq}`);
}

main();
