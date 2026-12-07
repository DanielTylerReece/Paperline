// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Highlights (multiply), find hits and selection (source-over); straight colour in, premultiplied out.
layout(location = 0) in vec4 vColor;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
};
void main()
{
    float a = vColor.a * qt_Opacity;
    fragColor = vec4(vColor.rgb * a, a);
}
