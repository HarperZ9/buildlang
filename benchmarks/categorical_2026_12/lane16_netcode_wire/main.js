"use strict";
function run() {
  const ticks = 64n;
  const pktsPerTick = 8192n;
  const entities = 4096;
  const modMask = 2147483647n;
  const winMask = (1n << 62n) - 1n;

  const prevState = new BigInt64Array(entities);
  const currState = new BigInt64Array(entities);
  const recvState = new BigInt64Array(entities);
  const deltaStream = new BigInt64Array(entities * 2 + 16);

  let highestSeq = 0n;
  let replayWindow = 0n;
  let srttQ16 = 16n * 65536n;
  let rttvarQ16 = 4n * 65536n;
  let minRttQ16 = 999999n * 65536n;

  let acceptedPkts = 0n;
  let rejectedReplays = 0n;
  let totalWireBytes = 0n;
  let totalDeltaWords = 0n;
  let stateWitness = 1469598103n;
  let seed = 13374242n;

  for (let t = 0n; t < ticks; t++) {
    const baseSeq = t * pktsPerTick;
    for (let p = 0n; p < pktsPerTick; p++) {
      seed = (seed * 1103515245n + 12345n) & modMask;
      let seq = baseSeq + p + 1n;
      if ((p & 31n) === 15n && seq > 12n) {
        seq = seq - 12n;
      } else if ((p & 63n) === 31n && p + 2n < pktsPerTick) {
        seq = seq + 1n;
      }

      let accept = false;
      if (seq > highestSeq) {
        const shift = seq - highestSeq;
        if (shift >= 62n) {
          replayWindow = 1n;
        } else {
          replayWindow = ((replayWindow << shift) | 1n) & winMask;
        }
        highestSeq = seq;
        accept = true;
      } else {
        const diff = highestSeq - seq;
        if (diff < 62n) {
          const bit = 1n << diff;
          if ((replayWindow & bit) === 0n) {
            replayWindow = replayWindow | bit;
            accept = true;
          }
        }
      }

      if (!accept) {
        rejectedReplays += 1n;
        continue;
      }
      acceptedPkts += 1n;

      const rawDelta = (seed & 65535n) - 32768n;
      const zz = rawDelta >= 0n ? rawDelta * 2n : (-rawDelta) * 2n - 1n;
      const seqVlen = seq < 64n ? 1n : (seq < 16384n ? 2n : (seq < 1073741824n ? 4n : 8n));
      const payVlen = zz < 64n ? 1n : (zz < 16384n ? 2n : 4n);
      const tag = (((2166136261n ^ seq) * 16777619n) ^ zz) & modMask;
      totalWireBytes += 2n + seqVlen + payVlen + 4n + (tag & 1n);

      if ((acceptedPkts & 63n) === 0n) {
        const sampleQ16 = (10n + (seed & 15n)) * 65536n;
        if (sampleQ16 < minRttQ16) minRttQ16 = sampleQ16;
        const err = sampleQ16 - srttQ16;
        const absErr = err < 0n ? -err : err;
        srttQ16 = srttQ16 + err / 8n;
        rttvarQ16 = rttvarQ16 + (absErr - rttvarQ16) / 4n;
      }
    }

    for (let e = 0; e < entities; e++) {
      if (((BigInt(e) + t) & 7n) === 0n) {
        seed = (seed * 1103515245n + 12345n) & modMask;
        currState[e] = (prevState[e] + (seed & 1023n) + 1n) & modMask;
      } else {
        currState[e] = prevState[e];
      }
    }

    let dlen = 0;
    let zrun = 0n;
    for (let e = 0; e < entities; e++) {
      const xdiff = currState[e] ^ prevState[e];
      if (xdiff === 0n) {
        zrun += 1n;
      } else {
        if (zrun > 0n) {
          deltaStream[dlen++] = -zrun;
          zrun = 0n;
        }
        deltaStream[dlen++] = xdiff;
      }
    }
    if (zrun > 0n) {
      deltaStream[dlen++] = -zrun;
    }
    totalDeltaWords += BigInt(dlen);

    let cursor = 0;
    for (let di = 0; di < dlen; di++) {
      const tok = deltaStream[di];
      if (tok < 0n) {
        cursor += Number(-tok);
      } else {
        recvState[cursor] = recvState[cursor] ^ tok;
        cursor += 1;
      }
    }

    for (let e = 0; e < entities; e++) {
      if (recvState[e] !== currState[e]) throw new Error("DESYNC");
      prevState[e] = currState[e];
      stateWitness = ((stateWitness ^ currState[e]) * 16777619n) & modMask;
    }
  }

  const cwndKb = ((minRttQ16 + rttvarQ16) * 125n) / 65536n;
  console.log(`${acceptedPkts} ${rejectedReplays} ${totalWireBytes} ${totalDeltaWords} ${cwndKb} ${stateWitness}`);
}
run();
