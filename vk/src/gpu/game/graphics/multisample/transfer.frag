#version 450
#extension GL_EXT_samplerless_texture_functions : require
#if MODE == 4
#extension GL_ARB_shader_stencil_export : require
#endif

#if MODE == 1
#define VECTOR ivec4
#define ARRAY_IMAGE itexture2DArray
#define MS_IMAGE itexture2DMS
#elif MODE == 2 || MODE == 4
#define VECTOR uvec4
#define ARRAY_IMAGE utexture2DArray
#define MS_IMAGE utexture2DMS
#else
#define VECTOR vec4
#define ARRAY_IMAGE texture2DArray
#define MS_IMAGE texture2DMS
#endif

#if UPLOAD
layout(set=0,binding=0) uniform ARRAY_IMAGE sourceImage;
#else
layout(set=0,binding=0) uniform MS_IMAGE sourceImage;
layout(push_constant) uniform Transfer { int sampleIndex; } transfer;
#endif

#if MODE < 3
layout(location=0) out VECTOR resultColor;
#endif

void main() {
    ivec2 pixel=ivec2(gl_FragCoord.xy);
#if UPLOAD
    VECTOR value=texelFetch(sourceImage,ivec3(pixel,gl_SampleID),0);
#else
    VECTOR value=texelFetch(sourceImage,pixel,transfer.sampleIndex);
#endif
#if MODE == 3
    gl_FragDepth=value.x;
#elif MODE == 4
    gl_FragStencilRefARB=int(value.x);
#else
    resultColor=value;
#endif
}
