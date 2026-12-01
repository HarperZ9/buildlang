"use strict";

function main() {
  const rows = 256;
  const colsPacked = 64;
  const modMask = 2147483647;

  const weights = new Int32Array(rows * colsPacked);
  let seed = 777888999;
  for (let b = 0; b < rows * colsPacked; b++) {
    let packed = 0;
    for (let k = 0; k < 4; k++) {
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      const code = (seed >> 8) % 3;
      packed |= (code << (k * 2));
    }
    weights[b] = packed;
  }

  const x = new Int32Array(rows);
  const state = new Int32Array(rows);
  for (let i = 0; i < rows; i++) {
    x[i] = ((i * 37 + 13) & 511) - 256;
  }

  for (let step = 0; step < 400; step++) {
    for (let r = 0; r < rows; r++) {
      const rowOff = r * colsPacked;
      let acc = 0;
      for (let cb = 0; cb < colsPacked; cb++) {
        const p = weights[rowOff + cb];
        const c0 = cb << 2;

        const w0 = p & 3;
        if (w0 === 1) acc += x[c0];
        else if (w0 === 2) acc -= x[c0];

        const w1 = (p >> 2) & 3;
        if (w1 === 1) acc += x[c0 + 1];
        else if (w1 === 2) acc -= x[c0 + 1];

        const w2 = (p >> 4) & 3;
        if (w2 === 1) acc += x[c0 + 2];
        else if (w2 === 2) acc -= x[c0 + 2];

        const w3 = (p >> 6) & 3;
        if (w3 === 1) acc += x[c0 + 3];
        else if (w3 === 2) acc -= x[c0 + 3];
      }
      const sPrev = state[r];
      state[r] = sPrev - (sPrev >> 3) + (acc >> 4);
    }
    for (let r = 0; r < rows; r++) {
      x[r] = ((state[r] ^ (step * 17 + r)) & 511) - 256;
    }
  }

  let checksum = 0;
  for (let i = 0; i < rows; i++) {
    const v = state[i] < 0 ? -state[i] : state[i];
    checksum = (Math.imul(checksum, 31) + v) & modMask;
  }
  console.log(`${checksum}`);
}

main();
