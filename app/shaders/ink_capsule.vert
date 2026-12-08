// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
layout(location = 0) in vec2 p0;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
};
void main()
{
    gl_Position = qt_Matrix * vec4(p0, 0.0, 1.0);
}
