// SPDX-License-Identifier: AGPL-3.0-or-later
#version 440
// Textured quads of an offscreen ink layer (E11 fix round 1). Textures hold premultiplied colour; mode 1 reads the
// layer's backdrop factor K (what the layer multiplies the page under it by) and fades it towards 1 with opacity.
layout(location = 0) in vec2 vUv;
layout(location = 0) out vec4 fragColor;
layout(std140, binding = 0) uniform buf {
    mat4 qt_Matrix;
    float qt_Opacity;
    float mode;
};
layout(binding = 1) uniform sampler2D tex;
void main()
{
    vec4 t = texture(tex, vUv);
    if (mode > 0.5)
        fragColor = vec4(mix(vec3(1.0), t.rgb, qt_Opacity), 1.0);
    else
        fragColor = t * qt_Opacity;
}
