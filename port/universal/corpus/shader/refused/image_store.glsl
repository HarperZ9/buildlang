#version 450
float bad_glsl(vec3 p) {
    float t = texture(tex0, p);
    imageStore(outImg, p, t);
    return t;
}
