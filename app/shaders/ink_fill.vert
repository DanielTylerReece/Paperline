// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Highlights, find hits and selection: plain coloured triangles (QSGGeometry::defaultAttributes_ColoredPoint2D,
// whose colour is unsigned bytes in r, g, b, a order).
layout(location = 0) in vec2 position;
layout(location = 1) in vec4 color;
layout(location = 0) out vec4 vColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
};
void main()
{
    vColor = color;
    gl_Position = qt_Matrix * vec4(position, 0.0, 1.0);
}
