#version 450
// Player UI composition only. This shader never supplies guest game geometry.
layout(location = 0) out vec2 uv;
void main() {
    uv = vec2(gl_VertexIndex & 1, gl_VertexIndex >> 1);
    gl_Position = vec4(uv * 2.0 - 1.0, 0.0, 1.0);
}
