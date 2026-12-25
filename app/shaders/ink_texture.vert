// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Textured quads of an offscreen ink layer (E11 fix round 1): image assets drawn in the layer's z-order, and the
// layer's own textures composited into the frame. Position in the matrix's space, texture coordinates as given.
layout(location = 0) in vec2 position;
layout(location = 1) in vec2 uv;
layout(location = 0) out vec2 vUv;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float mode; // 0 premultiplied colour × opacity; 1 the layer's backdrop factor K, faded by opacity
};
void main()
{
    vUv = uv;
    gl_Position = qt_Matrix * vec4(position, 0.0, 1.0);
}
