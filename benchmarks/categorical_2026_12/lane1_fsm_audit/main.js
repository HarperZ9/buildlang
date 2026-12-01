"use strict";

function runFsm(n) {
  let state = 0;
  let seq = 0;
  let credits = 1000;
  let validCount = 0;
  let faultCount = 0;
  let hash = 2166136261;
  let seed = 123456789;
  const modMask = 2147483647;
  for (let i = 0; i < n; i++) {
    seed = (Math.imul(seed, 1103515245) + 12345) & modMask;
    const ev = (seed >> 16) & 7;
    const delta = ((seed >> 8) & 31) - 10;
    let nextState = state;
    let ok = true;

    if (state === 0) {
      if (ev === 0 || ev === 1) nextState = 1; else ok = false;
    } else if (state === 1) {
      if (ev === 2 || ev === 3) nextState = 2;
      else if (ev === 7) nextState = 0;
      else ok = false;
    } else if (state === 2) {
      if (ev === 4 || ev === 5) nextState = 3;
      else if (ev === 0) nextState = 1;
      else ok = false;
    } else if (state === 3) {
      if (ev === 1 || ev === 2 || ev === 3) {
        const nextCredits = credits + delta;
        if (nextCredits >= 0 && nextCredits <= 10000) {
          credits = nextCredits;
          nextState = 4;
        } else {
          ok = false;
        }
      } else if (ev === 6) {
        nextState = 5;
      } else {
        ok = false;
      }
    } else if (state === 4) {
      if (ev === 5 || ev === 6) nextState = 5;
      else if (ev === 0) nextState = 3;
      else ok = false;
    } else if (state === 5) {
      if (ev === 7) nextState = 6;
      else if (ev === 1) nextState = 2;
      else ok = false;
    } else if (state === 6) {
      if (ev === 0) nextState = 0;
      else nextState = 6;
    } else {
      nextState = 0;
    }

    if (ok) {
      state = nextState;
      seq += 1;
      validCount += 1;
    } else {
      faultCount += 1;
      if (state === 7) {
        state = 0;
      } else {
        state = (state + 1) & 7;
      }
    }

    const mix = (state * 131 + credits * 17 + (seq & 255)) & modMask;
    hash = Math.imul(hash ^ mix, 16777619) & modMask;
  }
  console.log(`${validCount} ${faultCount} ${state} ${credits} ${hash}`);
}

runFsm(4000000);
