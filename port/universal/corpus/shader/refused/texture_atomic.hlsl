Texture2D albedoMap;
float bad_shader(float3 p) {
    float s = tex2D(albedoMap, p);
    InterlockedAdd(counter, 1);
    return s;
}
