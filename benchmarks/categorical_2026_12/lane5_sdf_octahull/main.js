"use strict";

function iabs(x) { return x < 0 ? -x : x; }
function imax(a, b) { return a > b ? a : b; }
function imin(a, b) { return a < b ? a : b; }

function isqrtI64(n) {
  if (n <= 0) return 0;
  let g = 65536;
  if (n > 4294967296) g = 131072;
  else if (n < 1048576) g = 1024;
  for (let k = 0; k < 8; k++) {
    g = Math.floor((g + Math.floor(n / g)) / 2);
  }
  return g;
}

function vec3LenQ16(x, y, z) {
  const sx = Math.trunc(x / 256);
  const sy = Math.trunc(y / 256);
  const sz = Math.trunc(z / 256);
  const sq = sx * sx + sy * sy + sz * sz;
  return isqrtI64(sq * 65536);
}

function sdfCsgQ16(x, y, z) {
  const dSphere = vec3LenQ16(x, y, z) - 81920;
  const qx = iabs(x) - 58982;
  const qy = iabs(y) - 58982;
  const qz = iabs(z) - 58982;
  const ox = imax(qx, 0);
  const oy = imax(qy, 0);
  const oz = imax(qz, 0);
  const outD = vec3LenQ16(ox, oy, oz);
  const inD = imin(imax(qx, imax(qy, qz)), 0);
  const dBox = outD + inD;

  const k = 16384;
  const diff = iabs(dSphere - dBox);
  const h = imax(k - diff, 0);
  const smin = imin(dSphere, dBox) - Math.floor((h * h) / (4 * k));

  const dCyl = vec3LenQ16(x, 0, z) - 29491;
  return imax(smin, -dCyl);
}

function main() {
  let seed = 555123456;
  const modMask = 2147483647;
  const hullLimit = 147456;
  const slabLimit = 114688;
  let culled = 0, hits = 0, checksum = 0;

  for (let i = 0; i < 500000; i++) {
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const x = ((seed >> 8) % 327680) - 163840;
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const y = ((seed >> 8) % 327680) - 163840;
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const z = ((seed >> 8) % 327680) - 163840;

    const ax = iabs(x), ay = iabs(y), az = iabs(z);
    if ((ax + ay + az) > hullLimit || ax > slabLimit || ay > slabLimit || az > slabLimit) {
      culled++;
    } else {
      const d = sdfCsgQ16(x, y, z);
      if (d <= 0) hits++;
      checksum = (checksum + iabs(d)) & modMask;
    }
  }
  console.log(`${culled} ${hits} ${checksum}`);
}

main();
