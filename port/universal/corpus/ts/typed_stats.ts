interface Pair {
    lo: number;
    hi: number;
}

function rangeSum(p: Pair): number {
    let acc: number = 0;
    for (let i: number = p.lo; i <= p.hi; i++) {
        if (i % 2 == 0) {
            acc += i * 2;
        } else {
            acc += i;
        }
    }
    return acc;
}

function main(): void {
    const span: Pair = { lo: 1, hi: 5 };
    console.log(rangeSum(span));
    const span2: Pair = { lo: 2, hi: 4 };
    console.log(rangeSum(span2));
}
main();
