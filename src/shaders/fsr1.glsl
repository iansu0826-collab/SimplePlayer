// Copyright (c) 2021-2024 Advanced Micro Devices, Inc. All rights reserved.
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.  IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN
// THE SOFTWARE.

// FidelityFX FSR v1.1 by AMD (FidelityFX-SDK-1.1.4), ported to mpv by agyild
// https://gist.github.com/agyild/82219c545228d70c5604f865ce0b0ce5 (version of 2026-12-02)
//
// Modified for SimplePlayer: only the two LUMA passes are kept, and its tunable parameters (which only
// vo=gpu-next understands) are fixed as #defines, because libmpv's render API uses the classic GPU renderer.
// The EASU result is passed on as EASUTEX instead of through a marker texture.
// The Sharpness placeholder is replaced at run time by the strength in stops (0.0 = sharpest, 2.0 = softest).

//!HOOK LUMA
//!BIND HOOKED
//!SAVE EASUTEX
//!DESC FidelityFX Super Resolution v1.1 (EASU)
//!WIDTH OUTPUT.w OUTPUT.w LUMA.w 2.0 * < * LUMA.w 2.0 * OUTPUT.w LUMA.w 2.0 * < ! * +
//!HEIGHT OUTPUT.h OUTPUT.h LUMA.h 2.0 * < * LUMA.h 2.0 * OUTPUT.h LUMA.h 2.0 * < ! * +
//!COMPONENTS 1
//!WHEN OUTPUT.w LUMA.w < ! OUTPUT.h LUMA.h < ! * OUTPUT.w LUMA.w > OUTPUT.h LUMA.h > + *

#define FastMath 1
#define easuFastFlat 0

// =============================================================================
// Pass 1: EASU (LUMA Edge-Adaptive Spatial Upsampling)
// =============================================================================
// Fragment pass outputting single-channel luma (leverages ROP framebuffer
// compression and high occupancy). Active only on YCbCr video when scaling up
// (>=1x in both axes and strictly >1x in at least one axis).

#if FastMath
// AMD FidelityFX SDK fast 1-cycle reciprocal and inverse square root approximations.
float approxRcp(float a) {
    return uintBitsToFloat(0x7ef07ebbu - floatBitsToUint(a));
}

float approxRsq(float a) {
    return uintBitsToFloat(0x5f347d74u - (floatBitsToUint(a) >> 1u));
}
#endif

// Evaluates one tap of AMD's fast Lanczos2 polynomial approximation and accumulates
// weighted luma (aC) and total weight (aW).
//   v   : rotated/stretched offset from output sample to source texel
//   lob : negative-lobe sharpness in [0.21, 0.5] (stronger near high-anisotropy edges)
//   clp : squared distance cutoff (1 / lob), zeroing taps beyond the negative lobe
void fsrEasuTap(
    inout float aC,
    inout float aW,
    vec2 v,
    float lob,
    float clp,
    float c
) {
    float d2 = min(dot(v, v), clp);

    // Rational-free Lanczos2 fit:
    //   wB = 25/16 * (2/5 * d^2 - 1)^2 - 9/16  (windowed base curve)
    //   wA = (lob * d^2 - 1)^2                 (controls negative-lobe zero crossing)
    float wB = (2.0 / 5.0) * d2 - 1.0;
    float wA = lob * d2 - 1.0;
    wB *= wB;
    wA *= wA;
    wB = (25.0 / 16.0) * wB - (25.0 / 16.0 - 1.0);
    float w = wB * wA;

    aC += c * w;
    aW += w;
}

// Computes local edge gradient vector (dir) and linearity/feature strength (len)
// across a 5-tap '+' cross and accumulates them with bilinear weight w:
//     A
//   B C D
//     E
void fsrEasuSet(
    inout vec2 dir,
    inout float len,
    float w,
    float lA,
    float lB,
    float lC,
    float lD,
    float lE
) {
    // Horizontal central difference and local monotonicity ratio |D-B| / max(|D-C|, |C-B|).
    float dc = lD - lC;
    float cb = lC - lB;
    float lenX = max(abs(dc), abs(cb));
    float dirX = dc + cb;
    dir.x += dirX * w;
#if FastMath
    lenX = clamp(abs(dirX) * approxRcp(lenX), 0.0, 1.0);
#else
    lenX = clamp(abs(dirX) / max(lenX, 1e-7), 0.0, 1.0);
#endif

    // Vertical central difference and monotonicity ratio.
    float ec = lE - lC;
    float ca = lC - lA;
    float lenY = max(abs(ec), abs(ca));
    float dirY = ec + ca;
    dir.y += dirY * w;
#if FastMath
    lenY = clamp(abs(dirY) * approxRcp(lenY), 0.0, 1.0);
#else
    lenY = clamp(abs(dirY) / max(lenY, 1e-7), 0.0, 1.0);
#endif
    len += (lenX * lenX + lenY * lenY) * w;
}

// Fetches the 12-tap rounded-plus EASU neighborhood around source texel `fp`
// using 4 hardware 2x2 textureGather calls on channel 0 (or 12 texel fetches
// as a fallback when HOOKED_gather is unavailable):
//     b c
//   e f g h    (where [f, g; j, k] is the nearest 2x2 quad around the sample point)
//   i j k l
//     n o
void fsrEasuFetch12(
    vec2 fp,
    vec2 texPt,
    vec2 offP1,
    vec2 offP2,
    vec2 offP3,
    out vec2 bc,
    out vec4 ijfe,
    out vec4 klhg,
    out vec2 on
) {
#ifdef HOOKED_gather
    // Gather quads: p0=(b,c,_,_), p1=(i,j,f,e), p2=(k,l,h,g), p3=(_,_,o,n).
    vec2 p0 = (fp + vec2(1.0, -1.0)) * texPt;
    vec2 p1 = p0 + offP1;
    vec2 p2 = p0 + offP2;
    vec2 p3 = p0 + offP3;

    bc   = HOOKED_gather(p0, 0).xy;
    ijfe = HOOKED_gather(p1, 0);
    klhg = HOOKED_gather(p2, 0);
    on   = HOOKED_gather(p3, 0).zw;
#else
    vec2 base = fp + vec2(0.5);
    float tapB = HOOKED_tex((base + vec2( 0.0, -1.0)) * texPt).r;
    float tapC = HOOKED_tex((base + vec2( 1.0, -1.0)) * texPt).r;
    float tapE = HOOKED_tex((base + vec2(-1.0,  0.0)) * texPt).r;
    float tapF = HOOKED_tex((base + vec2( 0.0,  0.0)) * texPt).r;
    float tapG = HOOKED_tex((base + vec2( 1.0,  0.0)) * texPt).r;
    float tapH = HOOKED_tex((base + vec2( 2.0,  0.0)) * texPt).r;
    float tapI = HOOKED_tex((base + vec2(-1.0,  1.0)) * texPt).r;
    float tapJ = HOOKED_tex((base + vec2( 0.0,  1.0)) * texPt).r;
    float tapK = HOOKED_tex((base + vec2( 1.0,  1.0)) * texPt).r;
    float tapL = HOOKED_tex((base + vec2( 2.0,  1.0)) * texPt).r;
    float tapN = HOOKED_tex((base + vec2( 0.0,  2.0)) * texPt).r;
    float tapO = HOOKED_tex((base + vec2( 1.0,  2.0)) * texPt).r;

    bc   = vec2(tapB, tapC);
    ijfe = vec4(tapI, tapJ, tapF, tapE);
    klhg = vec4(tapK, tapL, tapH, tapG);
    on   = vec2(tapO, tapN);
#endif

    // Clamp negative values (e.g. from prior ringing or filtering).
    bc   = max(bc, vec2(0.0));
    ijfe = max(ijfe, vec4(0.0));
    klhg = max(klhg, vec4(0.0));
    on   = max(on, vec2(0.0));
}

// Shapes the elliptical Lanczos2 kernel from normalized gradient `dir` and edge
// strength `len`, convolves the 12 luma taps, and clamps to nearest 2x2 quad bounds.
float fsrEasuFilter(
    vec2 pp,
    vec2 dir,
    float len,
    vec2 bc,
    vec4 ijfe,
    vec4 klhg,
    vec2 on
) {
    float f = ijfe.z;
    float g = klhg.w;
    float j = ijfe.y;
    float k = klhg.x;

    // Map accumulated len in [0, 2] -> [0, 1] and square for smooth edge ramp-in.
    len *= 0.5;
    len *= len;

    // Stretch along the edge normal (major axis) while narrowing across the edge;
    // tighten negative-lobe sharpness `lob` as edge confidence increases.
#if FastMath
    float stretch = dot(dir, dir) * approxRcp(max(abs(dir.x), abs(dir.y)));
#else
    float stretch = 1.0 / max(abs(dir.x), abs(dir.y));
#endif
    vec2 len2 = vec2(1.0 + (stretch - 1.0) * len, 1.0 - 0.5 * len);
    float lob = 0.5 + ((1.0 / 4.0 - 0.04) - 0.5) * len;
#if FastMath
    float clp = approxRcp(lob);
#else
    float clp = 1.0 / lob;
#endif

    // Incremental rotated/scaled offset stepping from tap `f` saves per-tap transforms.
    vec2 dirX = dir * len2.x;
    vec2 dirY = vec2(-dir.y, dir.x) * len2.y;
    vec2 vF = vec2(-dot(pp, dirX), -dot(pp, dirY));
    vec2 stepX = vec2(dirX.x, dirY.x);
    vec2 stepY = vec2(dirX.y, dirY.y);
    vec2 step2X = stepX + stepX;
    vec2 vRowM1 = vF - stepY;
    vec2 vRow1  = vF + stepY;
    vec2 vRow2  = vRow1 + stepY;

    // Nearest 2x2 quad bounds suppress Lanczos ringing halos.
    float min4 = min(min(f, g), min(j, k));
    float max4 = max(max(f, g), max(j, k));

    float aC = 0.0;
    float aW = 0.0;
    fsrEasuTap(aC, aW, vRowM1,          lob, clp, bc.x);   // b
    fsrEasuTap(aC, aW, vRowM1 + stepX,  lob, clp, bc.y);   // c
    fsrEasuTap(aC, aW, vRow1  - stepX,  lob, clp, ijfe.x); // i
    fsrEasuTap(aC, aW, vRow1,           lob, clp, j);      // j
    fsrEasuTap(aC, aW, vF,              lob, clp, f);      // f
    fsrEasuTap(aC, aW, vF     - stepX,  lob, clp, ijfe.w); // e
    fsrEasuTap(aC, aW, vRow1  + stepX,  lob, clp, k);      // k
    fsrEasuTap(aC, aW, vRow1  + step2X, lob, clp, klhg.y); // l
    fsrEasuTap(aC, aW, vF     + step2X, lob, clp, klhg.z); // h
    fsrEasuTap(aC, aW, vF     + stepX,  lob, clp, g);      // g
    fsrEasuTap(aC, aW, vRow2  + stepX,  lob, clp, on.x);   // o
    fsrEasuTap(aC, aW, vRow2,           lob, clp, on.y);   // n

    return clamp(aC / aW, min4, max4);
}

vec4 hook() {
    vec2 pp = HOOKED_pos * HOOKED_size - vec2(0.5);
    vec2 fp = floor(pp);
    pp -= fp;

    vec2 texPt = HOOKED_pt;
#ifdef HOOKED_gather
    vec2 offP1 = vec2(-1.0, 2.0) * texPt;
    vec2 offP2 = vec2( 1.0, 2.0) * texPt;
    vec2 offP3 = vec2( 0.0, 4.0) * texPt;
#else
    vec2 offP1 = vec2(0.0);
    vec2 offP2 = vec2(0.0);
    vec2 offP3 = vec2(0.0);
#endif

    vec2 bc, on;
    vec4 ijfe, klhg;
    fsrEasuFetch12(fp, texPt, offP1, offP2, offP3, bc, ijfe, klhg, on);

    vec2 invPP = 1.0 - pp;
    float pix;
#if easuFastFlat
    // Fast-flat LUMA path: uses the 4 upfront gathers (avoiding 5+4=9 texture ops),
    // evaluates 1-call fsrEasuSet on bilinearly-blended lumas, and returns bilinear lC
    // on flat areas to skip all 12 Lanczos taps.
    const float EASU_FLAT_DIR_THRESH = 1.0 / 256.0;
    vec4 bw = vec4(invPP.x * invPP.y, pp.x * invPP.y, invPP.x * pp.y, pp.x * pp.y);
    float lA = dot(bw, vec4(bc.x,   bc.y,   ijfe.z, klhg.w));
    float lB = dot(bw, vec4(ijfe.w, ijfe.z, ijfe.x, ijfe.y));
    float lC = dot(bw, vec4(ijfe.z, klhg.w, ijfe.y, klhg.x));
    float lD = dot(bw, vec4(klhg.w, klhg.z, klhg.x, klhg.y));
    float lE = dot(bw, vec4(ijfe.y, klhg.x, on.y,   on.x));

    vec2 dir = vec2(0.0);
    float len = 0.0;
    fsrEasuSet(dir, len, 1.0, lA, lB, lC, lD, lE);

    float dirR = dot(dir, dir);
    if (dirR < EASU_FLAT_DIR_THRESH) {
        return vec4(lC, 0.0, 0.0, 1.0);
    }
#if FastMath
    dir *= approxRsq(dirR);
#else
    dir *= inversesqrt(dirR);
#endif
    pix = fsrEasuFilter(pp, dir, len, bc, ijfe, klhg, on);
#else
    // Standard AMD EASU path: bilinearly blend 4 gradient analyses centered at
    // f, g, j, k. 1/131072 scales the degenerate-gradient guard for 1x [0, 1] luma.
    const float EASU_ZERO_THRESH = 1.0 / 131072.0;
    vec2 dir = vec2(0.0);
    float len = 0.0;
    fsrEasuSet(dir, len, invPP.x * invPP.y, bc.x,   ijfe.w, ijfe.z, klhg.w, ijfe.y);
    fsrEasuSet(dir, len,    pp.x * invPP.y, bc.y,   ijfe.z, klhg.w, klhg.z, klhg.x);
    fsrEasuSet(dir, len, invPP.x *    pp.y, ijfe.z, ijfe.x, ijfe.y, klhg.x, on.y);
    fsrEasuSet(dir, len,    pp.x *    pp.y, klhg.w, ijfe.y, klhg.x, klhg.y, on.x);

    float dirR = dot(dir, dir);
    bool zro = dirR < EASU_ZERO_THRESH;
#if FastMath
    dir = zro ? vec2(1.0, 0.0) : dir * approxRsq(dirR);
#else
    dir = zro ? vec2(1.0, 0.0) : dir * inversesqrt(dirR);
#endif

    pix = fsrEasuFilter(pp, dir, len, bc, ijfe, klhg, on);
#endif

    return vec4(pix, 0.0, 0.0, 1.0);
}

//!HOOK LUMA
//!BIND EASUTEX
//!WIDTH EASUTEX.w
//!HEIGHT EASUTEX.h
//!DESC FidelityFX Super Resolution v1.1 (RCAS)
//!COMPONENTS 1

#define FastMath 1
#define rcasDenoise 1
#define rcasAntiRinging 1
#define Sharpness @STOPS@

// =============================================================================
// Pass 2: RCAS (LUMA Robust Contrast-Adaptive Sharpening)
// =============================================================================
// Fragment pass using 2 hardware textureGather calls (zero barriers/LDS, ROP
// compressed writes). Skipped by mpv when EASUTEX does not exist, i.e. when the
// EASU pass did not run.

// Maximum negative filter lobe weight (-3/16) guarantees filter stability.
#define FSR_RCAS_LIMIT (0.25 - (1.0 / 16.0))

#if FastMath
// AMD FidelityFX SDK medium-precision reciprocal approximation (1 Newton-Raphson step).
float approxRcpMed(float a) {
    float b = uintBitsToFloat(0x7ef19fffu - floatBitsToUint(a));
    return b * (-b * a + 2.0);
}
#endif

vec4 hook() {
    // Fetch 5-tap '+' cross:
    //     b
    //   d e f
    //     h
#ifdef EASUTEX_gather
    vec3 bde = clamp(EASUTEX_gather(EASUTEX_pos + EASUTEX_pt * vec2(-0.5), 0).xyz, vec3(0.0), vec3(1.0));
    float b = bde.z;
    float d = bde.x;
    float e = bde.y;

    vec2 fh = clamp(EASUTEX_gather(EASUTEX_pos + EASUTEX_pt * vec2(0.5), 0).zx, vec2(0.0), vec2(1.0));
    float f = fh.x;
    float h = fh.y;
#else
    float b = clamp(EASUTEX_texOff(vec2( 0.0, -1.0)).r, 0.0, 1.0);
    float d = clamp(EASUTEX_texOff(vec2(-1.0,  0.0)).r, 0.0, 1.0);
    float e = clamp(EASUTEX_tex(EASUTEX_pos).r,          0.0, 1.0);
    float f = clamp(EASUTEX_texOff(vec2( 1.0,  0.0)).r, 0.0, 1.0);
    float h = clamp(EASUTEX_texOff(vec2( 0.0,  1.0)).r, 0.0, 1.0);
#endif

    float mn4 = min(min(b, d), min(f, h));
    float mx4 = max(max(b, d), max(f, h));
    float mn5 = min(mn4, e);
    float mx5 = max(mx4, e);
    float sum4 = b + d + f + h;

#if rcasDenoise
    // Estimate local noise/impulse ratio around center e, attenuating lobe up to 50%.
    float nz = 0.25 * sum4 - e;
#if FastMath
    nz = clamp(abs(nz) * approxRcpMed(mx5 - mn5), 0.0, 1.0);
#else
    nz = clamp(abs(nz) / max(mx5 - mn5, 1e-7), 0.0, 1.0);
#endif
    nz = -0.5 * nz + 1.0;
#endif

    // Exact AMD RCAS clipping-free lobe limit (mn5 / mx4 and (1 - mx5) / (1 - mn4)).
    float limit = min(mn5 / max(mx4, 1e-7), (1.0 - mx5) / max(1.0 - mn4, 1e-7));
    float lobe = -min(FSR_RCAS_LIMIT, 0.25 * limit) * exp2(-Sharpness);

#if rcasDenoise
    lobe *= nz;
#endif

#if FastMath
    float rcpL = approxRcpMed(4.0 * lobe + 1.0);
#else
    // Exact division avoids unity-gain rounding loss near peak brightness.
    float rcpL = 1.0 / (4.0 * lobe + 1.0);
#endif
#if rcasAntiRinging
    float pix = clamp((lobe * sum4 + e) * rcpL, mn5, mx5);
#else
    float pix = clamp((lobe * sum4 + e) * rcpL, 0.0, 1.0);
#endif

    return vec4(pix, 0.0, 0.0, 1.0);
}
