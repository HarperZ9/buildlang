"use strict";
function rayAabb(ox, oy, oz, idx, idy, idz, bx0, by0, bz0, bx1, by1, bz1) {
  const tx1 = Math.trunc(((bx0 - ox) * idx) / 65536), tx2 = Math.trunc(((bx1 - ox) * idx) / 65536);
  const ty1 = Math.trunc(((by0 - oy) * idy) / 65536), ty2 = Math.trunc(((by1 - oy) * idy) / 65536);
  const tz1 = Math.trunc(((bz0 - oz) * idz) / 65536), tz2 = Math.trunc(((bz1 - oz) * idz) / 65536);
  const tEnter = Math.max(Math.min(tx1, tx2), Math.max(Math.min(ty1, ty2), Math.min(tz1, tz2)));
  const tExit = Math.min(Math.max(tx1, tx2), Math.min(Math.max(ty1, ty2), Math.max(tz1, tz2)));
  if (tExit >= Math.max(tEnter, 0)) return tEnter < 0 ? 0 : tEnter;
  return -1;
}

function octa8Strip(nx, ny, nz) {
  const l1 = Math.abs(nx) + Math.abs(ny) + Math.abs(nz);
  if (l1 === 0) return 0;
  let ox = Math.trunc((nx * 65536) / l1), oy = Math.trunc((ny * 65536) / l1);
  if (nz < 0) {
    const sx = ox >= 0 ? 65536 - Math.abs(oy) : -(65536 - Math.abs(oy));
    const sy = oy >= 0 ? 65536 - Math.abs(ox) : -(65536 - Math.abs(ox));
    ox = sx; oy = sy;
  }
  let u = Math.trunc(((ox + 65536) * 8) / 131073);
  let v = Math.trunc(((oy + 65536) * 8) / 131073);
  if (u < 0) u = 0; else if (u > 7) u = 7;
  if (v < 0) v = 0; else if (v > 7) v = 7;
  return v * 8 + u;
}

const rays = 200000;
let seed = 24681357, hits = 0, hash = 2166136261;
const modMask = 2147483647;
for (let i = 0; i < rays; i++) {
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  const ox = ((seed >> 16) & 65535) - 32768;
  seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
  const oy = ((seed >> 16) & 65535) - 32768;
  const oz = -131072;
  const idx = (Math.trunc(ox / 8) + 4096) | 1;
  const idy = (Math.trunc(oy / 8) + 4096) | 1;
  const idz = 65536;
  const tVox = rayAabb(ox, oy, oz, idx, idy, idz, -32768, -32768, 0, 32768, 32768, 65536);
  const tPoly = rayAabb(ox, oy, oz, idx, idy, idz, -16384, -16384, 16384, 49152, 49152, 81920);
  const best = tVox < 0 ? tPoly : (tPoly < 0 ? tVox : Math.min(tVox, tPoly));
  const oct = octa8Strip(ox, oy, oz);
  if (best >= 0) {
    hits++;
    hash = Math.imul(hash ^ ((best + oct) & 65535), 16777619) & modMask;
  } else {
    hash = Math.imul(hash ^ oct, 16777619) & modMask;
  }
}
console.log(`${hits} ${hash}`);
