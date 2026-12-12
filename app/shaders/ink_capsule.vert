// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Capsule pens and fill vertices (spec §8.4). Vertex layout = pl_render::ink::InkVertex (32 bytes): p0, p1,
// r0+r1, rgba (UNormByte4 of the little-endian u32 0xRRGGBBAA, so A, B, G, R), corner (UNormByte4: corner
// index 0..3 or 4 = fill, then the grain strength byte). Each capsule segment is one quad: corners 0 and 1
// at p0, 2 and 3 at p1, 0 and 2 on the +normal side, grown by the radius and 1.5 screen pixels of
// antialiasing (the C5 vertex contract); a fill vertex stays where it is.
layout(location = 0) in vec2 p0;
layout(location = 1) in vec2 p1;
layout(location = 2) in vec2 radii;      // r0, r1
layout(location = 3) in vec4 rgbaBytes;  // UNormByte4 of the little-endian u32 0xRRGGBBAA, so (A, B, G, R)
layout(location = 4) in vec4 cornerBytes;// UNormByte4: x = corner index / 255 (0..3 or 4 = fill), y = grain / 255

layout(location = 0) out vec2 vLocal;
layout(location = 1) flat out vec4 vSeg;
layout(location = 2) flat out vec2 vRadii;
layout(location = 3) flat out vec4 vColor;
layout(location = 4) flat out float vGrain;
layout(location = 5) flat out float vFill;

layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float pxPerUnit; // device pixels per page unit (InkShader computes it from the matrix and viewport)
    float mode;      // 0 opaque capsule, 1 pencil grain, 2 brush grain, 3 eraser (offscreen layer)
    float pass;      // 0 every fragment; 1 only fully covered ones (the first draw of a stroke, CA27)
};

void main()
{
    int corner = int(cornerBytes.x * 255.0 + 0.5);
    vColor = vec4(rgbaBytes.w, rgbaBytes.z, rgbaBytes.y, rgbaBytes.x);
    vGrain = cornerBytes.y;
    vSeg = vec4(p0, p1);
    vRadii = radii;
    vFill = corner == 4 ? 1.0 : 0.0;
    if (corner == 4) {
        vLocal = p0;
    } else {
        vec2 d = p1 - p0;
        float len = length(d);
        vec2 t = len > 1e-6 ? d / len : vec2(1.0, 0.0);
        vec2 n = vec2(-t.y, t.x);
        float aa = 1.5 / max(pxPerUnit, 1e-6); // 1.5 screen pixels of antialiasing (C5 vertex contract)
        float r = max(radii.x, radii.y) + aa;
        vec2 base = corner < 2 ? p0 - t * (radii.x + aa) : p1 + t * (radii.y + aa);
        vec2 side = (corner == 0 || corner == 2) ? n * r : -n * r;
        vLocal = base + side;
    }
    gl_Position = qt_Matrix * vec4(vLocal, 0.0, 1.0);
}
