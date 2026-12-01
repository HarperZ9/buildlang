function dynamicBad(x: any): number {
    const y: number = x as any;
    return eval("y + 1");
}
