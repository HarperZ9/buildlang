"use strict";

function bitReversePermute(a) {
  let j = 0;
  for (let i = 1; i < 256; i++) {
    let bit = 128;
    while ((j & bit) !== 0) {
      j ^= bit;
      bit >>= 1;
    }
    j ^= bit;
    if (i < j) {
      const tmp = a[i];
      a[i] = a[j];
      a[j] = tmp;
    }
  }
}

function ntt256(a, roots) {
  const q = 3329;
  bitReversePermute(a);
  for (let len = 2; len <= 256; len <<= 1) {
    const half = len >> 1;
    const step = 256 / len;
    for (let start = 0; start < 256; start += len) {
      for (let k = 0; k < half; k++) {
        const u = a[start + k];
        const w = roots[k * step];
        const v = (a[start + k + half] * w) % q;
        let t0 = u + v;
        if (t0 >= q) t0 -= q;
        let t1 = u - v;
        if (t1 < 0) t1 += q;
        a[start + k] = t0;
        a[start + k + half] = t1;
      }
    }
  }
}

function intt256(a, invRoots) {
  const q = 3329;
  const nInv = 3316;
  bitReversePermute(a);
  for (let len = 2; len <= 256; len <<= 1) {
    const half = len >> 1;
    const step = 256 / len;
    for (let start = 0; start < 256; start += len) {
      for (let k = 0; k < half; k++) {
        const u = a[start + k];
        const w = invRoots[k * step];
        const v = (a[start + k + half] * w) % q;
        let t0 = u + v;
        if (t0 >= q) t0 -= q;
        let t1 = u - v;
        if (t1 < 0) t1 += q;
        a[start + k] = t0;
        a[start + k + half] = t1;
      }
    }
  }
  for (let i = 0; i < 256; i++) {
    a[i] = (a[i] * nInv) % q;
  }
}

function main() {
  const q = 3329;
  const omega = 17;
  const omegaInv = 1175;
  const modMask = 2147483647;

  const roots = new Int32Array(256);
  const invRoots = new Int32Array(256);
  let pw = 1, piw = 1;
  for (let i = 0; i < 256; i++) {
    roots[i] = pw;
    invRoots[i] = piw;
    pw = (pw * omega) % q;
    piw = (piw * omegaInv) % q;
  }

  const orig = new Int32Array(256);
  const poly = new Int32Array(256);
  let seed = 135792468;
  let verified = 0;
  let checksum = 0;
  for (let iter = 0; iter < 2000; iter++) {
    for (let i = 0; i < 256; i++) {
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      const c = (seed >> 8) % q;
      orig[i] = c;
      poly[i] = c;
    }
    ntt256(poly, roots);
    checksum = (Math.imul(checksum, 31) + poly[0] + poly[127] * 7 + poly[255] * 13) & modMask;
    intt256(poly, invRoots);

    let ok = true;
    for (let i = 0; i < 256; i++) {
      if (poly[i] !== orig[i]) ok = false;
    }
    if (ok) verified++;
  }
  console.log(`${verified} ${checksum}`);
}

main();
