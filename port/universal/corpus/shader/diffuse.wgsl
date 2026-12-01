// Pure WGSL compute math kernel
fn diffuse_energy(n: vec3<f32>, l: vec3<f32>, ambient: f32) -> f32 {
    let ndl: f32 = dot(n, l);
    let c: f32 = clamp(ndl, 0.0, 1.0);
    return fma(c, 0.75, ambient);
}
// @run diffuse_energy(vec3<f32>(0.0, 0.0, 1.0), vec3<f32>(0.0, 0.0, 0.8), 0.2)
