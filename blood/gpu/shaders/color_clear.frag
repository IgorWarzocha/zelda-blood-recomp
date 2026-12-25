#version 450
// CLASS 0 float, 1 unsigned, 2 signed. The attachment format selects the class.
layout(push_constant) uniform ClearColor {
#if CLASS == 1
    uvec4 value;
#elif CLASS == 2
    ivec4 value;
#else
    vec4 value;
#endif
} clear;
layout(location = 0) out
#if CLASS == 1
    uvec4
#elif CLASS == 2
    ivec4
#else
    vec4
#endif
    color;
void main() { color = clear.value; }
