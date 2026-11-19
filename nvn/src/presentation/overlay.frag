#version 450
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;
layout(push_constant) uniform Shape { uvec2 extent; uint srgb; } shape;
layout(std430, set = 0, binding = 0) readonly buffer Pixels { uint rgba[]; } pixels;
void main() {
    uvec2 p = min(uvec2(uv * vec2(shape.extent)), shape.extent - 1);
    color = unpackUnorm4x8(pixels.rgba[p.y * shape.extent.x + p.x]);
    if (shape.srgb != 0u) {
        vec3 c = color.rgb;
        color.rgb = mix(pow((c + 0.055) / 1.055, vec3(2.4)), c / 12.92,
                        lessThanEqual(c, vec3(0.04045)));
    }
}
