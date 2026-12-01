// Pure HLSL compute math kernel
float lambert_shade(float3 n, float3 l, float bias) {
    float ndl = dot(n, l);
    float lit = clamp(ndl, 0.0, 1.0);
    return mad(lit, 0.8, bias);
}
// @run lambert_shade(float3(0.0, 1.0, 0.0), float3(0.0, 0.5, 0.0), 0.25)
// @run lambert_shade(float3(1.0, 0.0, 0.0), float3(-1.0, 0.0, 0.0), 0.1)
