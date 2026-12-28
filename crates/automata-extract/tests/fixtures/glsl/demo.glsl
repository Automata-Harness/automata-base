#version 450
// Fixture: a small GLSL shader for the extractor's golden outline.
#include "common.glsl"

#define MAX_LIGHTS 4

struct Light {
    vec3 position;
    vec3 colour;
};

uniform vec3 camera;

// Computes the light contribution.
float attenuate(float distance, float falloff) {
    return 1.0 / (distance * distance * falloff);
}

void main() {
    float total = attenuate(camera.x, 2.0);
    gl_FragColor = vec4(total);
}
