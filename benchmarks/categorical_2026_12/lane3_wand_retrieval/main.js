"use strict";

function lowerBound(docs, lo, hi, target) {
  while (lo < hi) {
    const mid = lo + ((hi - lo) >> 1);
    if (docs[mid] < target) lo = mid + 1;
    else hi = mid;
  }
  return lo;
}

function runWand() {
  const numTerms = 128;
  const numDocs = 20000;
  const modMask = 2147483647;

  const termStart = new Int32Array(numTerms);
  const termEnd = new Int32Array(numTerms);
  const termMax = new Int32Array(numTerms);
  const postDocArr = [];
  const postWArr = [];

  let seed = 314159265;
  for (let t = 0; t < numTerms; t++) {
    termStart[t] = postDocArr.length;
    const baseStep = 4 + (t % 32) * 2;
    let doc = t % 7;
    let maxW = 0;
    while (doc < numDocs) {
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      const w = 1 + ((seed >> 8) % 64);
      postDocArr.push(doc);
      postWArr.push(w);
      if (w > maxW) maxW = w;
      seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
      const step = 1 + (seed % baseStep);
      doc += step;
    }
    termEnd[t] = postDocArr.length;
    termMax[t] = maxW;
  }

  const postDoc = Int32Array.from(postDocArr);
  const postW = Int32Array.from(postWArr);
  const topDoc = new Int32Array(10);
  const topSc = new Int32Array(10);

  let qSeed = 271828182;
  let checksum = 0;
  const inf = 999999;

  for (let q = 0; q < 400; q++) {
    qSeed = (Math.imul(qSeed, 1103515245) + 12345) & modMask;
    const t0 = (qSeed >> 8) % numTerms;
    qSeed = (Math.imul(qSeed, 1103515245) + 12345) & modMask;
    let t1 = (qSeed >> 8) % numTerms;
    if (t1 === t0) t1 = (t1 + 1) % numTerms;
    qSeed = (Math.imul(qSeed, 1103515245) + 12345) & modMask;
    let t2 = (qSeed >> 8) % numTerms;
    while (t2 === t0 || t2 === t1) t2 = (t2 + 1) % numTerms;

    let p0 = termStart[t0], e0 = termEnd[t0], m0 = termMax[t0];
    let p1 = termStart[t1], e1 = termEnd[t1], m1 = termMax[t1];
    let p2 = termStart[t2], e2 = termEnd[t2], m2 = termMax[t2];

    for (let j = 0; j < 10; j++) { topDoc[j] = inf; topSc[j] = 0; }
    let threshold = 0;

    while (true) {
      const d0 = p0 < e0 ? postDoc[p0] : inf;
      const d1 = p1 < e1 ? postDoc[p1] : inf;
      const d2 = p2 < e2 ? postDoc[p2] : inf;
      if (d0 === inf && d1 === inf && d2 === inf) break;

      let sd0 = d0, sm0 = d0 < inf ? m0 : 0;
      let sd1 = d1, sm1 = d1 < inf ? m1 : 0;
      let sd2 = d2, sm2 = d2 < inf ? m2 : 0;
      if (sd0 > sd1) { let td = sd0; sd0 = sd1; sd1 = td; let tm = sm0; sm0 = sm1; sm1 = tm; }
      if (sd1 > sd2) { let td = sd1; sd1 = sd2; sd2 = td; let tm = sm1; sm1 = sm2; sm2 = tm; }
      if (sd0 > sd1) { let td = sd0; sd0 = sd1; sd1 = td; let tm = sm0; sm0 = sm1; sm1 = tm; }

      let pivot = inf;
      if (sd0 < inf && sm0 >= threshold) pivot = sd0;
      else if (sd1 < inf && sm0 + sm1 >= threshold) pivot = sd1;
      else if (sd2 < inf && sm0 + sm1 + sm2 >= threshold) pivot = sd2;

      if (pivot === inf) break;
      if (sd0 === pivot) {
        let score = 0;
        if (p0 < e0 && postDoc[p0] === pivot) { score += postW[p0]; p0++; }
        if (p1 < e1 && postDoc[p1] === pivot) { score += postW[p1]; p1++; }
        if (p2 < e2 && postDoc[p2] === pivot) { score += postW[p2]; p2++; }

        if (score > topSc[9] || (score === topSc[9] && pivot < topDoc[9])) {
          let pos = 9;
          while (pos > 0 && (score > topSc[pos - 1] || (score === topSc[pos - 1] && pivot < topDoc[pos - 1]))) {
            topSc[pos] = topSc[pos - 1];
            topDoc[pos] = topDoc[pos - 1];
            pos--;
          }
          topSc[pos] = score;
          topDoc[pos] = pivot;
          threshold = topSc[9];
        }
      } else {
        if (p0 < e0 && postDoc[p0] < pivot) p0 = lowerBound(postDoc, p0, e0, pivot);
        if (p1 < e1 && postDoc[p1] < pivot) p1 = lowerBound(postDoc, p1, e1, pivot);
        if (p2 < e2 && postDoc[p2] < pivot) p2 = lowerBound(postDoc, p2, e2, pivot);
      }
    }

    for (let r = 0; r < 10; r++) {
      if (topSc[r] > 0) {
        checksum = (Math.imul(checksum, 31) + topDoc[r] * 131 + topSc[r]) & modMask;
      }
    }
  }
  console.log(`${postDoc.length} ${checksum}`);
}

runWand();
