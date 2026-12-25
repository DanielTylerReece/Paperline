// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Opaque capsules: ballpoint, fineliner, marker, calligraphy, the mechanical pencil (`mode` 1 adds its grain)
// and the fill vertices of templates (spec §8.4). Output is premultiplied.
layout(location = 0) in vec2 vLocal;
layout(location = 1) flat in vec4 vSeg;
layout(location = 2) flat in vec2 vRadii;
layout(location = 3) flat in vec4 vColor;
layout(location = 4) flat in float vGrain;
layout(location = 5) flat in float vFill;
layout(location = 0) out vec4 fragColor;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float pxPerUnit; // device pixels per page unit (InkShader computes it from the matrix and viewport)
    float mode;      // 0 opaque capsule, 1 pencil grain, 2 brush grain, 3 eraser (offscreen layer)
    float pass;      // 0 every fragment; 1 only fully covered ones (the first draw of a stroke, CA27)
};

float cro(vec2 a, vec2 b) { return a.x * b.y - a.y * b.x; }

// Signed distance to a 2D uneven capsule: discs of radius ra at pa and rb at pb joined by their
// outer tangents (Inigo Quilez, "2D distance functions", sdUnevenCapsule, generalised end points).
float sdUnevenCapsule(vec2 p, vec2 pa, vec2 pb, float ra, float rb)
{
    p -= pa;
    pb -= pa;
    float h = dot(pb, pb);
    if (h < 1e-10)
        return length(p) - max(ra, rb);
    float b = ra - rb;
    if (b * b >= h) // one disc contains the other
        return ra > rb ? length(p) - ra : length(p - pb) - rb;
    vec2 q = vec2(dot(p, vec2(pb.y, -pb.x)), dot(p, pb)) / h;
    q.x = abs(q.x);
    vec2 c = vec2(sqrt(h - b * b), b);
    float k = cro(c, q);
    float m = dot(c, q);
    float n = dot(q, q);
    if (k < 0.0)
        return sqrt(h * n) - ra;
    if (k > c.x)
        return sqrt(h * (n + 1.0 - 2.0 * q.y)) - rb;
    return m - ra;
}

// The procedural grain of pl-render's vector/grain.rs (C10a, CA41): 1 - strength * noise(x / 2, y / 2),
// bilinear value noise over the lattice
// h(i, j) = (fmix32((i * 73856093) ^ (j * 19349663) ^ 0x9E3779B9) & 0xFFFF) / 65535, all 32-bit wrapping
// (an int multiply read as uint; i + 1 wraps like Rust's wrapping_add), with MurmurHash3's
// fmix32(h) = h ^= h >> 16; h *= 0x85EBCA6B; h ^= h >> 13; h *= 0xC2B2AE35; h ^= h >> 16.
// A coordinate that is not finite has no grain (factor 1); one past the int range saturates as Rust's
// `as i32` does.
//
// Every uint literal here is below 2^31: Qt's shader baking also emits GLSL ES 100, where SPIRV-Cross refuses a
// larger one. The arithmetic is the same mod 2^32: h * C == 0 - h * (2^32 - C), and XOR 0x9E3779B9 is XOR
// 0x1E3779B9 followed by adding 2^31 (twice 2^30), which flips the top bit.
uint fmix32(uint h)
{
    h ^= h >> 16u;
    h = 0u - h * 0x7A143595u; // h *= 0x85EBCA6B
    h ^= h >> 13u;
    h = 0u - h * 0x3D4D51CBu; // h *= 0xC2B2AE35
    h ^= h >> 16u;
    return h;
}
float hash(int i, int j)
{
    uint v = uint(i * 73856093) ^ uint(j * 19349663) ^ 0x1E3779B9u;
    v = (v + 0x40000000u) + 0x40000000u; // ^ 0x80000000: with the line above, ^ 0x9E3779B9
    return float(fmix32(v) & 0xFFFFu) / 65535.0;
}
int saturatingInt(float f)
{
    if (f >= 2147483648.0)
        return 2147483647;
    if (f < -2147483648.0)
        return -2147483647 - 1;
    return int(f);
}
float noise(vec2 u)
{
    if (isnan(u.x) || isnan(u.y) || isinf(u.x) || isinf(u.y))
        return 0.0;
    vec2 f = floor(u);
    int ix = saturatingInt(f.x);
    int iy = saturatingInt(f.y);
    vec2 t = clamp(u - f, 0.0, 1.0);
    float a = hash(ix, iy);
    float b = hash(ix + 1, iy);
    float c = hash(ix, iy + 1);
    float d = hash(ix + 1, iy + 1);
    return clamp(mix(mix(a, b, t.x), mix(c, d, t.x), t.y), 0.0, 1.0);
}
float grain(vec2 p, float strength) { return 1.0 - clamp(strength, 0.0, 1.0) * noise(p * 0.5); }

void main()
{
    float coverage = 1.0;
    if (vFill < 0.5) {
        float d = sdUnevenCapsule(vLocal, vSeg.xy, vSeg.zw, vRadii.x, vRadii.y);
        coverage = clamp(0.5 - d * pxPerUnit, 0.0, 1.0);
    }
    // The first of a per-stroke pair of draws takes only the stroke's interior, so a later
    // segment's full coverage is never hidden behind an earlier segment's antialiased rim.
    if (pass > 0.5 && coverage < 1.0)
        discard;
    if (mode > 2.5) {
        // An eraser in an offscreen layer: its coverage e in every channel. The layer's blends
        // turn it into destination-out (A × (1 − e)) and the backdrop's return (e + K × (1 − e)).
        if (coverage <= 0.0)
            discard;
        fragColor = vec4(coverage);
        return;
    }
    float g = mode > 0.5 ? grain(vLocal, vGrain) : 1.0;
    float a = vColor.a * coverage * g * qt_Opacity;
    // Nothing to draw: also writes no stencil (a stroke marks exactly what it covers, not the
    // antialiasing margin of its quads). Visually neutral for every blend used.
    if (a <= 0.0)
        discard;
    fragColor = vec4(vColor.rgb * a, a); // premultiplied
}
