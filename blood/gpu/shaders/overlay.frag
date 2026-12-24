#version 450
#extension GL_EXT_samplerless_texture_functions : require
layout(set = 0, binding = 0) uniform texture2D player;
layout(location = 0) in vec2 uv;
layout(location = 0) out vec4 color;
void main() {
    ivec2 size = textureSize(player, 0);
    color = texelFetch(player, min(ivec2(uv * vec2(size)), size - 1), 0);
}
