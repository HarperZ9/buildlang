#version 450
float phong_spec(vec3 n, vec3 h, float gain) {
    float ndh = clamp(dot(n, h), 0.0, 1.0);
    float sq = ndh * ndh;
    return fma(sq, gain, 0.05);
}
// @run phong_spec(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.5, 0.0), 0.8)
