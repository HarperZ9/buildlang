fn bad_wgsl(p: vec3<f32>) -> f32 {
    let t: f32 = textureSample(tex, samp, p);
    storageBarrier();
    return t;
}
