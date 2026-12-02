"use strict";
const rounds = 32;
const blen = 16384;
const buf = new Int32Array(blen);
const ht = new Int32Array(4096);
const modMask = 2147483647;
let totalMatched = 0;
let totalHash = 2166136261;
let magicHits = 0;

for (let r = 0; r < rounds; r++) {
  let seed = 13579 + r * 97;
  for (let i = 0; i < blen; i++) {
    if ((i & 63) < 48) {
      buf[i] = ((i & 15) + r) & 255;
    } else {
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      buf[i] = (seed >> 16) & 255;
    }
  }
  if ((r & 1) === 0) { buf[0] = 123; buf[1] = 34; }
  else { buf[0] = 77; buf[1] = 90; }
  if ((buf[0] === 77 && buf[1] === 90) || buf[0] === 123) magicHits++;

  ht.fill(-1);
  let pos = 0;
  while (pos + 4 <= blen) {
    const seq = buf[pos] + (buf[pos + 1] << 8) + (buf[pos + 2] << 16) + ((buf[pos + 3] & 127) << 24);
    const h = ((Math.imul(seq, 22468225) & modMask) >> 19) & 4095;
    const prev = ht[h];
    ht[h] = pos;
    if (prev >= 0 && (pos - prev) < 65535 &&
        buf[prev] === buf[pos] && buf[prev + 1] === buf[pos + 1] &&
        buf[prev + 2] === buf[pos + 2] && buf[prev + 3] === buf[pos + 3]) {
      let mlen = 4;
      while (pos + mlen < blen && buf[prev + mlen] === buf[pos + mlen] && mlen < 64) {
        mlen++;
      }
      totalMatched += mlen;
      pos += mlen;
    } else {
      pos++;
    }
  }
  let hsum = 2166136261;
  for (let i = 0; i < blen; i++) {
    hsum = Math.imul(hsum ^ buf[i], 16777619) & modMask;
  }
  totalHash = Math.imul(totalHash ^ hsum, 16777619) & modMask;
}
console.log(`${totalMatched} ${magicHits} ${totalHash}`);
