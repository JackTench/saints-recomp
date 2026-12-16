// xenos_hlsli.cpp - the text of xenos.hlsli, the header translated shaders
// include. It is the whole contract between them and the renderer.
#include "hlsl.hpp"

namespace hlsl {

const char* header() {
    return R"HLSL(// xenos.hlsli - included by every shader shader-recomp translates from Xenos
// microcode. It is the whole contract between those shaders and the renderer:
// change bindings and conventions here, not in the generated files.
//
// Each translated shader defines XE_VERTEX_SHADER or XE_PIXEL_SHADER first.
//
// Descriptor set 0, uniform buffers:
//   binding 0  vertex shader float constants, 256 float4, as D3D set them
//   binding 1  pixel shader float constants, 256 float4
//   binding 2  XeSystemConstants (below), set by the renderer per draw
// Descriptor set 1, by fetch constant slot N (0-31):
//   binding N       the texture (Texture2D or TextureCube, as the shader uses it)
//   binding 32 + N  its sampler, from the fetch constant
//   binding 64 + N  the same sampler with point filtering, for fetches that
//                   override the filter to point
//
// Vertex inputs and interpolators are matched by semantic, at the fixed
// locations the translator assigns (see hlsl.cpp: kInputLocations and
// interpolator_location). Vertex data arrives through ordinary vertex input
// attributes, already in host byte order, in whatever format the guest's
// vertex declaration gives.
#ifndef XENOS_HLSLI
#define XENOS_HLSLI

#define XE_FLT_MAX 3.402823466e+38

#if defined(XE_VERTEX_SHADER)
[[vk::binding(0, 0)]] cbuffer XeVertexConstants { float4 xe_constants[256]; };
#elif defined(XE_PIXEL_SHADER)
[[vk::binding(1, 0)]] cbuffer XePixelConstants { float4 xe_constants[256]; };
#else
#error define XE_VERTEX_SHADER or XE_PIXEL_SHADER
#endif

// Byte offsets are given for the renderer, which fills it (std140 rules).
[[vk::binding(2, 0)]] cbuffer XeSystemConstants {
    // Bytes 0-31: the GPU's 256 bool constants, one bit each: vertex shaders
    // use 0-127, pixel shaders 128-255.
    uint4 xe_bools[2];
    // Bytes 32-63: the position fix-up (xy; zw unused), which takes the
    // position a vertex shader exports to Vulkan's clip space:
    //   xy = xy * xe_position_scale + xe_position_offset * w
    // It depends on the viewport mode (PA_CL_VTE_CNTL):
    // - Viewport transform on, as for most draws: the position is in D3D's
    //   clip space, y up. Scale (1, -1), offset (0, 0); the renderer maps
    //   the guest's viewport to the Vulkan viewport.
    // - Viewport transform off (D3DRS_VIEWPORTENABLE false, as the intro
    //   movie draws): the position is in pixels of the render target, y
    //   down. Scale (2 / width, 2 / height), offset (-1, -1), plus any
    //   pixel-centre shift; the Vulkan viewport covers the target.
    // The Vulkan viewport always has positive height. Either way the picture
    // comes out upright, so D3D's front-face winding carries over unchanged.
    float4 xe_position_scale;
    float4 xe_position_offset;
    // Bytes 64-71: alpha test, from D3D's render state: D3DCMPFUNC (1 never,
    // 2 less, 3 equal, 4 less-equal, 5 greater, 6 not-equal, 7 greater-equal,
    // 8 always; 0 also means off) and the reference, 0-1.
    uint xe_alpha_func;
    float xe_alpha_ref;
};

#define XE_C(i) xe_constants[i]
#define XE_BOOL(i) (((xe_bools[(i) >> 7][((i) >> 5) & 3] >> ((i) & 31)) & 1) != 0)

#define XE_TEXTURE_2D(n) [[vk::binding(n, 1)]] Texture2D<float4> xe_texture##n;
#define XE_TEXTURE_CUBE(n) [[vk::binding(n, 1)]] TextureCube<float4> xe_texture##n;
#define XE_SAMPLER(n) [[vk::binding(32 + n, 1)]] SamplerState xe_sampler##n;
#define XE_POINT_SAMPLER(n) [[vk::binding(64 + n, 1)]] SamplerState xe_point_sampler##n;

// Applied to the position a vertex shader exports, before it leaves the
// shader: the position fix-up (see XeSystemConstants). z and w pass
// through: D3D's clip-space depth, 0 to w, is Vulkan's.
float4 xe_position_fixup(float4 p) {
    return float4(p.xy * xe_position_scale.xy + xe_position_offset.xy * p.w, p.z, p.w);
}
#define XE_POSITION_FIXUP(p) xe_position_fixup(p)

// The relative constant read c[i + a0]: 0 outside the register file.
float4 xe_c_relative(int i) { return (i >= 0 && i < 256) ? XE_C(i) : float4(0, 0, 0, 0); }

// ---------------------------------------------------------------------------
// Texture fetches. Offsets are in texels.

float2 xe_size_2d(Texture2D<float4> t) {
    float2 size;
    t.GetDimensions(size.x, size.y);
    return size;
}

float4 xe_tfetch_2d(Texture2D<float4> t, SamplerState s, float2 uv, float2 offset) {
    uv += offset / xe_size_2d(t);
#ifdef XE_VERTEX_SHADER
    return t.SampleLevel(s, uv, 0);
#else
    return t.Sample(s, uv);
#endif
}

// getWeights: the bilinear blend factors at uv, as the GPU's filter would use.
float4 xe_get_weights_2d(Texture2D<float4> t, float2 uv, float2 offset) {
    return float4(frac(uv * xe_size_2d(t) + offset - 0.5), 0, 0);
}

// The cube instruction: src0 = v.zzxy, src1 = v.yxzz for the direction v.
// Returns (t, s, 2 * major axis, face), faces +X -X +Y -Y +Z -Z = 0-5. The
// shader then scales s and t by 1 / |2 * major axis| and adds 1.5.
float4 xe_cube(float4 src0, float4 src1) {
    float3 v = float3(src0.z, src0.w, src0.x);
    float3 m = abs(v);
    float ma, sc, tc, face;
    if (m.z >= m.x && m.z >= m.y) {
        ma = v.z; face = v.z < 0 ? 5 : 4; sc = v.z < 0 ? -v.x : v.x; tc = -v.y;
    } else if (m.y >= m.x) {
        ma = v.y; face = v.y < 0 ? 3 : 2; sc = v.x; tc = v.y < 0 ? -v.z : v.z;
    } else {
        ma = v.x; face = v.x < 0 ? 1 : 0; sc = v.x < 0 ? v.z : -v.z; tc = -v.y;
    }
    return float4(tc, sc, 2 * ma, face);
}

// tfetchCube takes (s + 1.5, t + 1.5, face) from the cube instruction above;
// turn it back into a direction to sample the cube texture with.
float4 xe_tfetch_cube(TextureCube<float4> t, SamplerState s, float3 coord) {
    float sc = (coord.x - 1.5) * 2, tc = (coord.y - 1.5) * 2;
    uint face = (uint)clamp(round(coord.z), 0, 5);
    float3 v;
    switch (face) {
        case 0: v = float3(1, -tc, -sc); break;
        case 1: v = float3(-1, -tc, sc); break;
        case 2: v = float3(sc, 1, tc); break;
        case 3: v = float3(sc, -1, -tc); break;
        case 4: v = float3(sc, -tc, 1); break;
        default: v = float3(-sc, -tc, -1); break;
    }
#ifdef XE_VERTEX_SHADER
    return t.SampleLevel(s, v, 0);
#else
    return t.Sample(s, v);
#endif
}

// ---------------------------------------------------------------------------
// Scalar operations with special cases.

float xe_rcp_clamped(float a) { return clamp(rcp(a), -XE_FLT_MAX, XE_FLT_MAX); }
float xe_rcp_flushed(float a) { float r = rcp(a); return isinf(r) ? 0.0 * sign(r) : r; }
float xe_rsq_clamped(float a) { return clamp(rsqrt(a), -XE_FLT_MAX, XE_FLT_MAX); }
float xe_rsq_flushed(float a) { float r = rsqrt(a); return isinf(r) ? 0.0 : r; }
float xe_log_clamped(float a) { float r = log2(a); return isinf(r) && r < 0 ? -XE_FLT_MAX : r; }
float xe_muls_prev2(float a, float b, float prev) {
    return (prev == -XE_FLT_MAX || !isfinite(prev) || !isfinite(b) || b <= 0) ? -XE_FLT_MAX : a * prev;
}

// ---------------------------------------------------------------------------
// Alpha test, run on colour 0 after the shader.

bool xe_alpha_passes(float alpha) {
    switch (xe_alpha_func) {
        case 1: return false;
        case 2: return alpha < xe_alpha_ref;
        case 3: return alpha == xe_alpha_ref;
        case 4: return alpha <= xe_alpha_ref;
        case 5: return alpha > xe_alpha_ref;
        case 6: return alpha != xe_alpha_ref;
        case 7: return alpha >= xe_alpha_ref;
        default: return true;
    }
}

#endif  // XENOS_HLSLI
)HLSL";
}

}  // namespace hlsl
