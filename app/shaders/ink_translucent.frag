// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
};
void main()
{
    fragColor = vec4(0.0, 0.0, 0.0, qt_Opacity);
}
