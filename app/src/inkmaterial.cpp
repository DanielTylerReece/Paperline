// SPDX-License-Identifier: AGPL-3.0-or-later
#include "inkmaterial.h"

#include <QtCore/QFile>
#include <QtGui/QMatrix4x4>
#include <QtGui/QPolygonF>
#include <QtQuick/QSGTexture>
#include <rhi/qrhi.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstring>
#include <limits>
#include <memory>
#include <unordered_map>
#include <utility>

static_assert(sizeof(paperline::bridge::InkVertexPod) == 32);
static_assert(offsetof(paperline::bridge::InkVertexPod, p1x) == 8);
static_assert(offsetof(paperline::bridge::InkVertexPod, r0) == 16);
static_assert(offsetof(paperline::bridge::InkVertexPod, rgba) == 24);
static_assert(offsetof(paperline::bridge::InkVertexPod, corner) == 28);
static_assert(sizeof(paperline::bridge::QuadF) == 32);

namespace {
const char *const kCapsuleVert = ":/qt/qml/Paperline/shaders/ink_capsule.vert.qsb";
const char *const kCapsuleFrag = ":/qt/qml/Paperline/shaders/ink_capsule.frag.qsb";
const char *const kTranslucentFrag = ":/qt/qml/Paperline/shaders/ink_translucent.frag.qsb";
const char *const kFillVert = ":/qt/qml/Paperline/shaders/ink_fill.vert.qsb";
const char *const kHighlightFrag = ":/qt/qml/Paperline/shaders/highlight.frag.qsb";
const char *const kTextureVert = ":/qt/qml/Paperline/shaders/ink_texture.vert.qsb";
const char *const kTextureFrag = ":/qt/qml/Paperline/shaders/ink_texture.frag.qsb";

// The ink uniform block (std140): qt_Matrix, qt_Opacity, pxPerUnit, mode, pass.
constexpr int kInkUniformBytes = 80;
constexpr int kOpacityOffset = 64;
constexpr int kPxPerUnitOffset = 68;
constexpr int kModeOffset = 72;
constexpr int kPassOffset = 76;
// The texture uniform block (std140): qt_Matrix, qt_Opacity, mode.
constexpr int kTextureModeOffset = 68;
// One uniform block in a buffer (either block above, rounded up).
constexpr int kStrokeUniformBytes = 96;
// The shaders' `mode` for an eraser's coverage (InkLayerNode).
constexpr float kEraserMode = 3.0F;
// A mesh whose bounding box is not finite is cleared over this box instead (page units).
constexpr qreal kHugeBox = 1.0e7;
// Stencil references per cycle: 1..255, then the box is cleared and the cycle restarts.
constexpr quint32 kMaxStencilRef = 255;

// Device pixels per page unit along x: the length of the matrix's first column in normalised
// device coordinates (2 across the viewport), scaled to the viewport's width in pixels.
float pixelsPerUnit(const QMatrix4x4 &m, int viewportWidth)
{
    return std::hypot(m(0, 0), m(1, 0)) * float(viewportWidth) / 2.0F;
}

// The blend factors of `blend` for premultiplied output.
void applyBlend(QSGMaterialShader::GraphicsPipelineState *ps, InkBlend blend)
{
    using P = QSGMaterialShader::GraphicsPipelineState;
    ps->blendEnable = true;
    ps->separateBlendFactors = false;
    switch (blend) {
    case InkBlend::Normal: // source over
        ps->srcColor = P::One;
        ps->dstColor = P::OneMinusSrcAlpha;
        break;
    case InkBlend::Multiply: // dst × (1 − a + c·a)
        ps->srcColor = P::DstColor;
        ps->dstColor = P::OneMinusSrcAlpha;
        break;
    case InkBlend::DestinationOut: // dst × (1 − a)
        ps->srcColor = P::Zero;
        ps->dstColor = P::OneMinusSrcAlpha;
        break;
    }
}

class InkShader : public QSGMaterialShader
{
public:
    InkShader(bool translucent, InkMode mode, InkBlend blend)
        : m_mode(mode)
        , m_blend(blend)
    {
        setShaderFileName(VertexStage, QLatin1String(kCapsuleVert));
        setShaderFileName(
            FragmentStage, QLatin1String(translucent ? kTranslucentFrag : kCapsuleFrag));
        setFlag(UpdatesGraphicsPipelineState);
    }

    bool updateUniformData(RenderState &state, QSGMaterial *, QSGMaterial *) override
    {
        QByteArray *buf = state.uniformData();
        Q_ASSERT(buf->size() >= kInkUniformBytes);
        char *data = buf->data();
        const QMatrix4x4 m = state.combinedMatrix();
        if (state.isMatrixDirty()) {
            std::memcpy(data, m.constData(), 64);
        }
        if (state.isOpacityDirty()) {
            const float opacity = state.opacity();
            std::memcpy(data + kOpacityOffset, &opacity, 4);
        }
        // viewportRect() is in device pixels (the renderer's viewport is the render target's).
        const float px = pixelsPerUnit(m, state.viewportRect().width());
        std::memcpy(data + kPxPerUnitOffset, &px, 4);
        const float mode = float(int(m_mode));
        std::memcpy(data + kModeOffset, &mode, 4);
        // Every fragment (the interior-only pass is the render nodes'): written every time, not
        // left to whatever the block held (review round 2, minor 1).
        const float pass = 0.0F;
        std::memcpy(data + kPassOffset, &pass, 4);
        return true;
    }

    bool updateGraphicsPipelineState(
        RenderState &, GraphicsPipelineState *ps, QSGMaterial *, QSGMaterial *) override
    {
        applyBlend(ps, m_blend);
        return true;
    }

private:
    InkMode m_mode;
    InkBlend m_blend;
};

class HighlightShader : public QSGMaterialShader
{
public:
    explicit HighlightShader(bool multiply)
        : m_multiply(multiply)
    {
        setShaderFileName(VertexStage, QLatin1String(kFillVert));
        setShaderFileName(FragmentStage, QLatin1String(kHighlightFrag));
        setFlag(UpdatesGraphicsPipelineState);
    }

    bool updateUniformData(RenderState &state, QSGMaterial *, QSGMaterial *) override
    {
        QByteArray *buf = state.uniformData();
        Q_ASSERT(buf->size() >= 68);
        bool changed = false;
        if (state.isMatrixDirty()) {
            const QMatrix4x4 m = state.combinedMatrix();
            std::memcpy(buf->data(), m.constData(), 64);
            changed = true;
        }
        if (state.isOpacityDirty()) {
            const float opacity = state.opacity();
            std::memcpy(buf->data() + kOpacityOffset, &opacity, 4);
            changed = true;
        }
        return changed;
    }

    bool updateGraphicsPipelineState(
        RenderState &, GraphicsPipelineState *ps, QSGMaterial *, QSGMaterial *) override
    {
        applyBlend(ps, m_multiply ? InkBlend::Multiply : InkBlend::Normal);
        return true;
    }

private:
    bool m_multiply;
};

QShader loadShader(const char *path)
{
    QFile file{QString::fromLatin1(path)};
    if (!file.open(QIODevice::ReadOnly)) {
        qWarning("PageCanvas: shader %s is missing from the resources", path);
        return {};
    }
    return QShader::fromSerialized(file.readAll());
}

// One fill vertex (corner 4, no radius) at (x, y) in page units.
paperline::bridge::InkVertexPod fillVertex(float x, float y)
{
    paperline::bridge::InkVertexPod v{};
    v.p0x = x;
    v.p0y = y;
    v.p1x = x;
    v.p1y = y;
    v.rgba = 0xFFFFFFFFU;
    v.corner = 4;
    return v;
}
} // namespace

const QSGGeometry::AttributeSet &inkAttributes()
{
    static const QSGGeometry::Attribute attributes[] = {
        QSGGeometry::Attribute::createWithAttributeType(
            0, 2, QSGGeometry::FloatType, QSGGeometry::UnknownAttribute),
        QSGGeometry::Attribute::createWithAttributeType(
            1, 2, QSGGeometry::FloatType, QSGGeometry::UnknownAttribute),
        QSGGeometry::Attribute::createWithAttributeType(
            2, 2, QSGGeometry::FloatType, QSGGeometry::UnknownAttribute),
        QSGGeometry::Attribute::createWithAttributeType(
            3, 4, QSGGeometry::UnsignedByteType, QSGGeometry::UnknownAttribute),
        QSGGeometry::Attribute::createWithAttributeType(
            4, 4, QSGGeometry::UnsignedByteType, QSGGeometry::UnknownAttribute),
    };
    static const QSGGeometry::AttributeSet set = {5, 32, attributes};
    return set;
}

QRectF inkBounds(rust::Slice<const paperline::bridge::InkVertexPod> vertices)
{
    if (vertices.empty()) {
        return {};
    }
    float x0 = std::numeric_limits<float>::infinity();
    float y0 = x0;
    float x1 = -x0;
    float y1 = -x0;
    for (const auto &v : vertices) {
        const float r = std::max(v.r0, v.r1);
        x0 = std::min({x0, v.p0x - r, v.p1x - r});
        y0 = std::min({y0, v.p0y - r, v.p1y - r});
        x1 = std::max({x1, v.p0x + r, v.p1x + r});
        y1 = std::max({y1, v.p0y + r, v.p1y + r});
    }
    return QRectF(QPointF(x0, y0), QPointF(x1, y1));
}

// --- InkMaterial

InkMaterial::InkMaterial(InkMode mode)
    : m_mode(mode)
{
    // Never merged: merging needs the shaders' batchable variant, which the build does not bake,
    // and would move only the attribute marked as the vertex position.
    setFlag(Blending, true);
    setFlag(NoBatching, true);
}

QSGMaterialType *InkMaterial::type() const
{
    static std::array<QSGMaterialType, 3> types;
    return &types.at(std::size_t(m_mode));
}

QSGMaterialShader *InkMaterial::createShader(QSGRendererInterface::RenderMode) const
{
    return new InkShader(false, m_mode, InkBlend::Normal);
}

int InkMaterial::compare(const QSGMaterial *other) const
{
    const auto *o = static_cast<const InkMaterial *>(other);
    return int(m_mode) - int(o->m_mode);
}

// --- TranslucentInkMaterial

TranslucentInkMaterial::TranslucentInkMaterial(InkMode mode, InkBlend blend)
    : m_mode(mode)
    , m_blend(blend)
{
    // Never merged: merging needs the shaders' batchable variant, which the build does not bake,
    // and would move only the attribute marked as the vertex position.
    setFlag(Blending, true);
    setFlag(NoBatching, true);
}

QSGMaterialType *TranslucentInkMaterial::type() const
{
    static std::array<QSGMaterialType, 9> types;
    return &types.at(std::size_t(m_mode) * 3 + std::size_t(m_blend));
}

QSGMaterialShader *TranslucentInkMaterial::createShader(QSGRendererInterface::RenderMode) const
{
    return new InkShader(true, m_mode, m_blend);
}

int TranslucentInkMaterial::compare(const QSGMaterial *other) const
{
    const auto *o = static_cast<const TranslucentInkMaterial *>(other);
    if (m_mode != o->m_mode) {
        return int(m_mode) - int(o->m_mode);
    }
    return int(m_blend) - int(o->m_blend);
}

// --- HighlightMaterial

HighlightMaterial::HighlightMaterial(bool multiply)
    : m_multiply(multiply)
{
    // Never merged: merging needs the shaders' batchable variant, which the build does not bake,
    // and would move only the attribute marked as the vertex position.
    setFlag(Blending, true);
    setFlag(NoBatching, true);
}

QSGMaterialType *HighlightMaterial::type() const
{
    static std::array<QSGMaterialType, 2> types;
    return &types.at(m_multiply ? 1 : 0);
}

QSGMaterialShader *HighlightMaterial::createShader(QSGRendererInterface::RenderMode) const
{
    return new HighlightShader(m_multiply);
}

int HighlightMaterial::compare(const QSGMaterial *other) const
{
    const auto *o = static_cast<const HighlightMaterial *>(other);
    return int(m_multiply) - int(o->m_multiply);
}

// --- RHI helpers shared by InkStrokeNode and InkLayerNode

namespace {
using S = QRhiGraphicsPipeline;

// The InkVertex layout (as inkAttributes()).
QRhiVertexInputLayout inkLayout()
{
    QRhiVertexInputLayout layout;
    layout.setBindings({QRhiVertexInputBinding(sizeof(paperline::bridge::InkVertexPod))});
    layout.setAttributes({
        QRhiVertexInputAttribute(0, 0, QRhiVertexInputAttribute::Float2, 0),
        QRhiVertexInputAttribute(0, 1, QRhiVertexInputAttribute::Float2, 8),
        QRhiVertexInputAttribute(0, 2, QRhiVertexInputAttribute::Float2, 16),
        QRhiVertexInputAttribute(0, 3, QRhiVertexInputAttribute::UNormByte4, 24),
        QRhiVertexInputAttribute(0, 4, QRhiVertexInputAttribute::UNormByte4, 28),
    });
    return layout;
}

// A textured vertex: position and texture coordinates (ink_texture.vert).
struct TexVertex
{
    float x, y, u, v;
};

QRhiVertexInputLayout textureLayout()
{
    QRhiVertexInputLayout layout;
    layout.setBindings({QRhiVertexInputBinding(sizeof(TexVertex))});
    layout.setAttributes({
        QRhiVertexInputAttribute(0, 0, QRhiVertexInputAttribute::Float2, 0),
        QRhiVertexInputAttribute(0, 1, QRhiVertexInputAttribute::Float2, 8),
    });
    return layout;
}

// What a pipeline does with colour. A pipeline of InkLayerNode's offscreen layer writes either the
// layer's colour A or its backdrop factor K (see inkmaterial.h); the composite pipelines write the
// frame.
enum class Colour : std::uint8_t {
    None, // stencil only
    Over, // premultiplied source over (A, and the frame)
    Multiply, // dst × (1 − a + s) (A and K alike, and the frame)
    KeepOver, // K under source-over ink: K × (1 − a)
    EraseA, // A under an eraser: A × (1 − e)
    EraseK, // K under an eraser: e + K × (1 − e)
    Scale, // the frame times the source colour (K composite)
    Add, // the frame plus the source (A composite after K)
};

S::TargetBlend blendFor(Colour colour)
{
    S::TargetBlend b;
    b.enable = true;
    switch (colour) {
    case Colour::None:
        b.enable = false;
        b.colorWrite = {};
        break;
    case Colour::Over:
        b.srcColor = S::One;
        b.dstColor = S::OneMinusSrcAlpha;
        b.srcAlpha = S::One;
        b.dstAlpha = S::OneMinusSrcAlpha;
        break;
    case Colour::Multiply: // as HighlightMaterial
        b.srcColor = S::DstColor;
        b.dstColor = S::OneMinusSrcAlpha;
        b.srcAlpha = S::DstAlpha;
        b.dstAlpha = S::OneMinusSrcAlpha;
        break;
    case Colour::KeepOver:
    case Colour::EraseA:
        b.srcColor = S::Zero;
        b.dstColor = S::OneMinusSrcAlpha;
        b.srcAlpha = S::Zero;
        b.dstAlpha = S::OneMinusSrcAlpha;
        break;
    case Colour::EraseK: // the eraser writes (e, e, e, e)
        b.srcColor = S::One;
        b.dstColor = S::OneMinusSrcAlpha;
        b.srcAlpha = S::One;
        b.dstAlpha = S::OneMinusSrcAlpha;
        break;
    case Colour::Scale:
        b.srcColor = S::Zero;
        b.dstColor = S::SrcColor;
        b.srcAlpha = S::Zero;
        b.dstAlpha = S::One;
        break;
    case Colour::Add:
        b.srcColor = S::One;
        b.dstColor = S::One;
        b.srcAlpha = S::Zero;
        b.dstAlpha = S::One;
        break;
    }
    return b;
}

// How a pipeline uses the stencil buffer.
enum class Stencil : std::uint8_t {
    Off,
    PerStroke, // not equal ref, then replace with ref
    Clear, // always replace with ref (the colour is off)
    Clip, // equal ref (Qt's own stencil clip), write nothing
};

struct PipelineSpec
{
    QRhiRenderPassDescriptor *pass = nullptr;
    int samples = 1;
    QRhiShaderResourceBindings *srb = nullptr;
    const QShader *vert = nullptr;
    const QShader *frag = nullptr;
    bool textured = false;
    Colour colour = Colour::Over;
    Stencil stencil = Stencil::Off;
    bool scissor = false;
};

std::unique_ptr<QRhiGraphicsPipeline> makePipeline(QRhi *rhi, const PipelineSpec &spec)
{
    std::unique_ptr<QRhiGraphicsPipeline> p(rhi->newGraphicsPipeline());
    p->setShaderStages(
        {{QRhiShaderStage::Vertex, *spec.vert}, {QRhiShaderStage::Fragment, *spec.frag}});
    p->setVertexInputLayout(spec.textured ? textureLayout() : inkLayout());
    if (spec.textured) {
        p->setTopology(S::TriangleStrip);
    }
    p->setShaderResourceBindings(spec.srb);
    p->setRenderPassDescriptor(spec.pass);
    p->setSampleCount(spec.samples);
    S::Flags flags;
    if (spec.stencil != Stencil::Off) {
        flags |= S::UsesStencilRef;
    }
    if (spec.scissor) {
        flags |= S::UsesScissor;
    }
    p->setFlags(flags);
    p->setTargetBlends({blendFor(spec.colour)});
    p->setDepthTest(false);
    p->setDepthWrite(false);
    S::StencilOpState ops;
    switch (spec.stencil) {
    case Stencil::Off:
        break;
    case Stencil::PerStroke:
        ops = {S::Keep, S::Keep, S::Replace, S::NotEqual};
        break;
    case Stencil::Clear:
        ops = {S::Replace, S::Replace, S::Replace, S::Always};
        break;
    case Stencil::Clip:
        ops = {S::Keep, S::Keep, S::Keep, S::Equal};
        break;
    }
    p->setStencilTest(spec.stencil != Stencil::Off);
    p->setStencilFront(ops);
    p->setStencilBack(ops);
    p->setStencilReadMask(0xFF);
    p->setStencilWriteMask(spec.stencil == Stencil::Clip ? 0x00 : 0xFF);
    if (!p->create()) {
        qWarning("PageCanvas: an ink pipeline could not be created");
        return {};
    }
    return p;
}

std::unique_ptr<QRhiBuffer> newUniforms(QRhi *rhi, quint32 bytes = kStrokeUniformBytes)
{
    std::unique_ptr<QRhiBuffer> buffer(
        rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, bytes));
    buffer->create();
    return buffer;
}

std::unique_ptr<QRhiShaderResourceBindings> newBindings(QRhi *rhi, QRhiBuffer *uniforms)
{
    std::unique_ptr<QRhiShaderResourceBindings> srb(rhi->newShaderResourceBindings());
    srb->setBindings({QRhiShaderResourceBinding::uniformBuffer(0,
        QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage,
        uniforms)});
    srb->create();
    return srb;
}

// The ink uniform block for `mvp` (the matrix to clip space) on a target `targetWidth` pixels wide.
std::array<char, kStrokeUniformBytes> inkUniforms(
    const QMatrix4x4 &mvp, float opacity, int targetWidth, float mode, float pass)
{
    std::array<char, kStrokeUniformBytes> uniforms{};
    std::memcpy(uniforms.data(), mvp.constData(), 64);
    std::memcpy(uniforms.data() + kOpacityOffset, &opacity, 4);
    const float px = pixelsPerUnit(mvp, targetWidth);
    std::memcpy(uniforms.data() + kPxPerUnitOffset, &px, 4);
    std::memcpy(uniforms.data() + kModeOffset, &mode, 4);
    std::memcpy(uniforms.data() + kPassOffset, &pass, 4);
    return uniforms;
}

// The texture uniform block.
std::array<char, kStrokeUniformBytes> textureUniforms(
    const QMatrix4x4 &mvp, float opacity, float mode)
{
    std::array<char, kStrokeUniformBytes> uniforms{};
    std::memcpy(uniforms.data(), mvp.constData(), 64);
    std::memcpy(uniforms.data() + kOpacityOffset, &opacity, 4);
    std::memcpy(uniforms.data() + kTextureModeOffset, &mode, 4);
    return uniforms;
}

// Six fill vertices over `box`: a stencil clear quad.
std::array<paperline::bridge::InkVertexPod, 6> quadVertices(QRectF box)
{
    const auto l = float(box.left());
    const auto t = float(box.top());
    const auto r = float(box.right());
    const auto b = float(box.bottom());
    return {fillVertex(l, t), fillVertex(r, t), fillVertex(l, b), fillVertex(l, b),
        fillVertex(r, t), fillVertex(r, b)};
}

// Uploads `vertices` and `indices` (indices padded to 4 bytes: some backends want aligned sizes).
void uploadMesh(QRhi *rhi, QRhiResourceUpdateBatch *updates,
    const std::vector<paperline::bridge::InkVertexPod> &vertices,
    const std::vector<std::uint16_t> &indices, std::unique_ptr<QRhiBuffer> &vbuf,
    std::unique_ptr<QRhiBuffer> &ibuf)
{
    const auto vbytes = quint32(vertices.size() * sizeof(paperline::bridge::InkVertexPod));
    const auto ibytes = quint32(indices.size() * sizeof(std::uint16_t));
    vbuf.reset(rhi->newBuffer(QRhiBuffer::Immutable, QRhiBuffer::VertexBuffer, vbytes));
    vbuf->create();
    ibuf.reset(rhi->newBuffer(QRhiBuffer::Immutable, QRhiBuffer::IndexBuffer, (ibytes + 3) & ~3U));
    ibuf->create();
    updates->uploadStaticBuffer(vbuf.get(), 0, vbytes, vertices.data());
    updates->uploadStaticBuffer(ibuf.get(), 0, ibytes, indices.data());
}

QRectF finiteBounds(QRectF bounds)
{
    const bool finite = std::isfinite(bounds.left()) && std::isfinite(bounds.top())
        && std::isfinite(bounds.right()) && std::isfinite(bounds.bottom());
    return finite ? bounds : QRectF(-kHugeBox, -kHugeBox, 2 * kHugeBox, 2 * kHugeBox);
}

// The viewport and scissor of a draw into the frame.
void frameViewport(
    QRhiCommandBuffer *cb, QRhiRenderTarget *rt, const QSGRenderNode::RenderState *state)
{
    const QSize size = rt->pixelSize();
    cb->setViewport(QRhiViewport(0, 0, float(size.width()), float(size.height())));
    const QRect sc = state->scissorEnabled() ? state->scissorRect() : QRect(QPoint(0, 0), size);
    cb->setScissor(QRhiScissor(sc.x(), sc.y(), sc.width(), sc.height()));
}
} // namespace

// --- InkStrokeNode

struct InkStrokeNode::Gpu
{
    QRhi *rhi = nullptr;
    QRhiRenderPassDescriptor *pass = nullptr; // the pipelines were built for it
    int samples = 1;
    std::unique_ptr<QRhiBuffer> vertices;
    std::unique_ptr<QRhiBuffer> indices;
    std::unique_ptr<QRhiBuffer> quad; // six fill vertices over the grown bounds: the stencil clear
    // [0] every fragment, [1] the fully covered ones (the first draw of each stroke).
    std::array<std::unique_ptr<QRhiBuffer>, 2> uniforms;
    std::array<std::unique_ptr<QRhiShaderResourceBindings>, 2> srb;
    std::unique_ptr<QRhiGraphicsPipeline> draw; // per-stroke stencil
    std::unique_ptr<QRhiGraphicsPipeline> clear; // writes stencil 0, no colour
    std::unique_ptr<QRhiGraphicsPipeline> clipped; // under Qt's own stencil clip
    bool haveGeometry = false;
};

InkStrokeNode::InkStrokeNode() = default;

InkStrokeNode::~InkStrokeNode()
{
    InkStrokeNode::releaseResources(); // this class's own: no virtual dispatch in a destructor
}

void InkStrokeNode::setMesh(rust::Slice<const paperline::bridge::InkVertexPod> vertices,
    rust::Slice<const std::uint16_t> indices, rust::Slice<const std::uint32_t> strokeStarts,
    QRectF bounds)
{
    m_vertices.assign(vertices.begin(), vertices.end());
    m_indices.assign(indices.begin(), indices.end());
    m_starts.clear();
    for (const std::uint32_t start : strokeStarts) {
        if (start < m_indices.size()) {
            m_starts.push_back(start);
        }
    }
    if (m_starts.empty() && !m_indices.empty()) {
        m_starts.push_back(0);
    }
    m_bounds = finiteBounds(bounds);
    m_dirty = true;
    markDirty(DirtyMaterial);
}

int InkStrokeNode::strokeCount() const
{
    return int(m_starts.size());
}

int InkStrokeNode::framesDrawn() const
{
    return m_frames;
}

QSGRenderNode::StateFlags InkStrokeNode::changedStates() const
{
    return StencilState | ColorState | BlendState | ViewportState | ScissorState;
}

QSGRenderNode::RenderingFlags InkStrokeNode::flags() const
{
    return BoundedRectRendering;
}

QRectF InkStrokeNode::rect() const
{
    return m_bounds;
}

void InkStrokeNode::releaseResources()
{
    delete m_gpu;
    m_gpu = nullptr;
    m_dirty = true;
}

void InkStrokeNode::prepare()
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (cb == nullptr || rt == nullptr || m_indices.empty()) {
        return;
    }
    QRhi *rhi = cb->rhi();
    if (m_gpu != nullptr && m_gpu->rhi != rhi) {
        releaseResources();
    }
    if (m_gpu == nullptr) {
        m_gpu = new Gpu;
        m_gpu->rhi = rhi;
        for (std::size_t i = 0; i < 2; ++i) {
            m_gpu->uniforms.at(i) = newUniforms(rhi);
            m_gpu->srb.at(i) = newBindings(rhi, m_gpu->uniforms.at(i).get());
        }
        m_gpu->quad.reset(rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::VertexBuffer,
            6 * sizeof(paperline::bridge::InkVertexPod)));
        m_gpu->quad->create();
    }
    QRhiResourceUpdateBatch *updates = rhi->nextResourceUpdateBatch();
    if (m_dirty || !m_gpu->haveGeometry) {
        uploadMesh(rhi, updates, m_vertices, m_indices, m_gpu->vertices, m_gpu->indices);
        m_gpu->haveGeometry = true;
        m_dirty = false;
    }
    QRhiRenderPassDescriptor *pass = rt->renderPassDescriptor();
    if (!m_gpu->draw || m_gpu->pass != pass || m_gpu->samples != rt->sampleCount()) {
        m_gpu->pass = pass;
        m_gpu->samples = rt->sampleCount();
        const QShader vert = loadShader(kCapsuleVert);
        const QShader frag = loadShader(kCapsuleFrag);
        PipelineSpec spec{pass, m_gpu->samples, m_gpu->srb[0].get(), &vert, &frag};
        spec.scissor = true;
        spec.colour = Colour::Over;
        spec.stencil = Stencil::PerStroke;
        m_gpu->draw = makePipeline(rhi, spec);
        spec.colour = Colour::None;
        spec.stencil = Stencil::Clear;
        m_gpu->clear = makePipeline(rhi, spec);
        spec.colour = Colour::Over;
        spec.stencil = Stencil::Clip;
        m_gpu->clipped = makePipeline(rhi, spec);
    }
    const QMatrix4x4 mvp = *projectionMatrix() * *matrix();
    const int width = rt->pixelSize().width();
    const auto opacity = float(inheritedOpacity());
    for (std::size_t i = 0; i < 2; ++i) {
        const auto u = inkUniforms(mvp, opacity, width, float(int(InkMode::Pencil)), float(i));
        updates->updateDynamicBuffer(m_gpu->uniforms.at(i).get(), 0, kStrokeUniformBytes, u.data());
    }
    // The clear quad covers every pixel a stroke can mark: the bounds grown by two device pixels
    // (a marked fragment lies at most half a pixel outside them; review M3).
    const float px = pixelsPerUnit(mvp, width);
    const qreal grow = px > 0.0F && std::isfinite(px) ? 2.0 / px : 0.0;
    const auto quad = quadVertices(m_bounds.adjusted(-grow, -grow, grow, grow));
    updates->updateDynamicBuffer(m_gpu->quad.get(), 0, sizeof(quad), quad.data());
    cb->resourceUpdate(updates);
}

void InkStrokeNode::render(const RenderState *state)
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (m_gpu == nullptr || !m_gpu->haveGeometry || !m_gpu->draw || !m_gpu->clear || !m_gpu->clipped
        || cb == nullptr || rt == nullptr || m_indices.empty()) {
        return;
    }
    const QRhiCommandBuffer::VertexInput mesh(m_gpu->vertices.get(), 0);
    const QRhiCommandBuffer::VertexInput quad(m_gpu->quad.get(), 0);
    auto use = [&](QRhiGraphicsPipeline *pipeline, std::size_t srb, bool meshInput) {
        cb->setGraphicsPipeline(pipeline);
        frameViewport(cb, rt, state);
        cb->setShaderResources(m_gpu->srb.at(srb).get());
        if (meshInput) {
            cb->setVertexInput(
                0, 1, &mesh, m_gpu->indices.get(), 0, QRhiCommandBuffer::IndexUInt16);
        } else {
            cb->setVertexInput(0, 1, &quad);
        }
    };
    // Stroke s is indices [first, end): from its start to the next stroke's (or the mesh's end).
    const auto range = [&](std::size_t s) {
        const auto first = quint32(m_starts[s]);
        const auto end
            = s + 1 < m_starts.size() ? quint32(m_starts[s + 1]) : quint32(m_indices.size());
        return std::pair<quint32, quint32>(first, end > first ? end - first : 0U);
    };
    if (state->stencilEnabled()) {
        // Qt's own stencil clip owns the buffer: test against it and write nothing.
        use(m_gpu->clipped.get(), 0, true);
        cb->setStencilRef(quint32(state->stencilValue()));
        cb->drawIndexed(quint32(m_indices.size()));
        return;
    }
    auto clear = [&]() {
        use(m_gpu->clear.get(), 0, false);
        cb->setStencilRef(0);
        cb->draw(6);
    };
    // An earlier clipped batch may have left values in the box: start from 0 there.
    clear();
    quint32 ref = 0;
    for (std::size_t s = 0; s < m_starts.size(); ++s) {
        if (ref == kMaxStencilRef) {
            clear();
            ref = 0;
        }
        ++ref;
        const auto [first, n] = range(s);
        if (n == 0) {
            continue;
        }
        // Interior first, then the antialiased rim the interior left (CA27, review I1).
        for (const std::size_t pass : {std::size_t(1), std::size_t(0)}) {
            use(m_gpu->draw.get(), pass, true);
            cb->setStencilRef(ref);
            cb->drawIndexed(n, 1, first);
        }
    }
    clear();
    ++m_frames;
}

// --- InkLayerNode

namespace {
// Offscreen textures grow in steps of this many pixels, so panning and small zooms reuse them.
constexpr int kTargetStep = 256;
// Antialiasing margin around the layer's bounds, frame pixels (quads reach 1.5 pixels past a
// capsule, coverage half a pixel past its edge).
constexpr double kMarginPx = 2.0;
// Uniform slots before the parts' (two per mesh: every fragment, interior only) and the images'.
constexpr quint32 kSlotCompositeA = 0;
constexpr quint32 kSlotCompositeK = 1;
constexpr quint32 kSlotClear = 2;
constexpr quint32 kFixedSlots = 3;

enum class Frag : std::uint8_t { Capsule, Translucent, Texture };

int roundUp(int v)
{
    return (v + kTargetStep - 1) / kTargetStep * kTargetStep;
}

std::uint32_t pipelineKey(Frag frag, Colour colour, Stencil stencil)
{
    return (std::uint32_t(frag) << 16U) | (std::uint32_t(colour) << 8U) | std::uint32_t(stencil);
}
} // namespace

struct InkLayerNode::Gpu
{
    QRhi *rhi = nullptr;
    QShader capsuleVert, capsuleFrag, translucentFrag, textureVert, textureFrag;
    // Resources (declared first, so the bindings and pipelines that use them go first).
    std::unique_ptr<QRhiBuffer> vertices;
    std::unique_ptr<QRhiBuffer> indices;
    std::unique_ptr<QRhiBuffer> clearQuad; // six fill vertices over clip space
    std::unique_ptr<QRhiBuffer> imageQuads; // four TexVertex per image
    quint32 imageQuadCapacity = 0;
    std::unique_ptr<QRhiBuffer> composite; // four TexVertex over the layer's region of the frame
    std::unique_ptr<QRhiBuffer> uniforms;
    quint32 slotCount = 0;
    quint32 slotSize = 0;
    std::unique_ptr<QRhiSampler> nearest;
    std::unique_ptr<QRhiSampler> linear;
    QSize targetSize;
    std::array<std::unique_ptr<QRhiTexture>, 2> colour; // [0] A, [1] K
    std::unique_ptr<QRhiRenderBuffer> depthStencil;
    std::unique_ptr<QRhiRenderPassDescriptor> offscreenPass;
    std::array<std::unique_ptr<QRhiTextureRenderTarget>, 2> target;
    // Bindings.
    std::unique_ptr<QRhiShaderResourceBindings> inkSrb;
    std::array<std::unique_ptr<QRhiShaderResourceBindings>, 2> compositeSrb;
    std::vector<std::unique_ptr<QRhiShaderResourceBindings>> imageSrb;
    std::vector<QRhiTexture *> imageSrbTexture;
    // Pipelines: the offscreen ones (built with inkSrb or compositeSrb[0]) and the frame's.
    std::unordered_map<std::uint32_t, std::unique_ptr<QRhiGraphicsPipeline>> offscreen;
    std::unordered_map<std::uint32_t, std::unique_ptr<QRhiGraphicsPipeline>> frame;
    QRhiRenderPassDescriptor *framePass = nullptr;
    int frameSamples = 1;
    // What the textures hold.
    bool haveGeometry = false;
    bool drawn = false;
    QMatrix4x4 drawnMvp;
    QRect drawnRegion;
    QSize drawnFrame;
    std::vector<QRhiTexture *> drawnImages;
    QRect region; // the layer's part of the frame, in NDC-aligned frame pixels
    bool hasK = false;

    QRhiGraphicsPipeline *pipeline(bool onFrame, Frag f, Colour c, Stencil s)
    {
        auto &cache = onFrame ? frame : offscreen;
        const std::uint32_t key = pipelineKey(f, c, s);
        auto it = cache.find(key);
        if (it != cache.end()) {
            return it->second.get();
        }
        PipelineSpec spec;
        spec.pass = onFrame ? framePass : offscreenPass.get();
        spec.samples = onFrame ? frameSamples : 1;
        spec.textured = f == Frag::Texture;
        spec.srb = spec.textured ? compositeSrb[0].get() : inkSrb.get();
        spec.vert = spec.textured ? &textureVert : &capsuleVert;
        spec.frag = f == Frag::Texture ? &textureFrag
            : f == Frag::Translucent   ? &translucentFrag
                                       : &capsuleFrag;
        spec.colour = c;
        spec.stencil = s;
        spec.scissor = onFrame;
        auto made = makePipeline(rhi, spec);
        QRhiGraphicsPipeline *raw = made.get();
        cache.emplace(key, std::move(made));
        return raw;
    }
};

InkLayerNode::InkLayerNode() = default;

InkLayerNode::~InkLayerNode()
{
    InkLayerNode::releaseResources(); // this class's own: no virtual dispatch in a destructor
}

void InkLayerNode::addMesh(Kind kind, InkMode mode, InkBlend blend, std::uint32_t order,
    std::int32_t anchor, rust::Slice<const paperline::bridge::InkVertexPod> vertices,
    rust::Slice<const std::uint16_t> indices, rust::Slice<const std::uint32_t> strokeStarts)
{
    if (vertices.empty() || indices.empty()) {
        return;
    }
    Part part;
    part.kind = kind;
    part.mode = mode;
    part.blend = blend;
    part.order = order;
    part.anchor = anchor;
    part.firstIndex = quint32(m_indices.size());
    part.indexCount = quint32(indices.size());
    part.vertexBase = quint32(m_vertices.size());
    part.firstStart = quint32(m_starts.size());
    for (const std::uint32_t start : strokeStarts) {
        if (start < indices.size()) {
            m_starts.push_back(start);
        }
    }
    part.startCount = quint32(m_starts.size()) - part.firstStart;
    part.bounds = finiteBounds(inkBounds(vertices));
    m_vertices.insert(m_vertices.end(), vertices.begin(), vertices.end());
    m_indices.insert(m_indices.end(), indices.begin(), indices.end());
    m_parts.push_back(part);
    m_dirty = true;
    m_contentDirty = true;
    markDirty(DirtyMaterial);
}

void InkLayerNode::setImages(std::vector<Image> images)
{
    m_images = std::move(images);
    m_contentDirty = true;
    markDirty(DirtyMaterial);
}

void InkLayerNode::setAnchorMatrix(std::int32_t anchor, const QMatrix4x4 &matrix)
{
    if (m_anchors.value(anchor) != matrix) {
        m_anchors.insert(anchor, matrix);
        m_contentDirty = true;
        markDirty(DirtyMaterial);
    }
}

QMatrix4x4 InkLayerNode::anchorMatrix(std::int32_t anchor) const
{
    return anchor >= 0 ? m_anchors.value(anchor) : QMatrix4x4();
}

int InkLayerNode::meshCount() const
{
    return int(m_parts.size());
}

int InkLayerNode::eraserCount() const
{
    return int(std::count_if(
        m_parts.begin(), m_parts.end(), [](const Part &p) { return p.kind == Kind::Eraser; }));
}

int InkLayerNode::imageCount() const
{
    return int(m_images.size());
}

bool InkLayerNode::hasMultiply() const
{
    return std::any_of(m_parts.begin(), m_parts.end(),
        [](const Part &p) { return p.kind != Kind::Eraser && p.blend == InkBlend::Multiply; });
}

int InkLayerNode::offscreenRenders() const
{
    return m_renders;
}

bool InkLayerNode::composited() const
{
    return m_composited;
}

QSGRenderNode::StateFlags InkLayerNode::changedStates() const
{
    return StencilState | ColorState | BlendState | ViewportState | ScissorState;
}

QSGRenderNode::RenderingFlags InkLayerNode::flags() const
{
    return BoundedRectRendering;
}

QRectF InkLayerNode::layerBounds() const
{
    QRectF bounds;
    const auto unite
        = [&bounds](const QRectF &r) { bounds = bounds.isNull() ? r : bounds.united(r); };
    for (const Part &part : m_parts) {
        unite(anchorMatrix(part.anchor).mapRect(part.bounds));
    }
    for (const Image &image : m_images) {
        const QPointF c3 = image.corners[0] + image.corners[2] - image.corners[1];
        const QPolygonF quad({image.corners[0], image.corners[1], image.corners[2], c3});
        unite(quad.boundingRect());
    }
    return bounds;
}

QRectF InkLayerNode::rect() const
{
    return finiteBounds(layerBounds());
}

void InkLayerNode::releaseResources()
{
    delete m_gpu;
    m_gpu = nullptr;
    m_dirty = true;
    m_contentDirty = true;
}

void InkLayerNode::prepare()
{
    m_composited = false;
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (cb == nullptr || rt == nullptr || (m_parts.empty() && m_images.empty())) {
        if (m_gpu != nullptr) {
            m_gpu->region = QRect();
        }
        return;
    }
    QRhi *rhi = cb->rhi();
    if (m_gpu != nullptr && m_gpu->rhi != rhi) {
        releaseResources();
    }
    if (m_gpu == nullptr) {
        m_gpu = new Gpu;
        Gpu &g = *m_gpu;
        g.rhi = rhi;
        g.capsuleVert = loadShader(kCapsuleVert);
        g.capsuleFrag = loadShader(kCapsuleFrag);
        g.translucentFrag = loadShader(kTranslucentFrag);
        g.textureVert = loadShader(kTextureVert);
        g.textureFrag = loadShader(kTextureFrag);
        g.slotSize = quint32(rhi->ubufAligned(kStrokeUniformBytes));
        g.clearQuad.reset(rhi->newBuffer(QRhiBuffer::Immutable, QRhiBuffer::VertexBuffer,
            6 * sizeof(paperline::bridge::InkVertexPod)));
        g.clearQuad->create();
        g.composite.reset(
            rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::VertexBuffer, 4 * sizeof(TexVertex)));
        g.composite->create();
        g.nearest.reset(rhi->newSampler(QRhiSampler::Nearest, QRhiSampler::Nearest,
            QRhiSampler::None, QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge));
        g.nearest->create();
        g.linear.reset(rhi->newSampler(QRhiSampler::Linear, QRhiSampler::Linear, QRhiSampler::None,
            QRhiSampler::ClampToEdge, QRhiSampler::ClampToEdge));
        g.linear->create();
    }
    Gpu &g = *m_gpu;
    QRhiResourceUpdateBatch *updates = rhi->nextResourceUpdateBatch();
    if (!g.haveGeometry) {
        const auto quad = quadVertices(QRectF(-1.0, -1.0, 2.0, 2.0));
        updates->uploadStaticBuffer(g.clearQuad.get(), quad.data());
    }
    if (m_dirty || !g.haveGeometry) {
        if (!m_vertices.empty()) {
            uploadMesh(rhi, updates, m_vertices, m_indices, g.vertices, g.indices);
        }
        g.haveGeometry = true;
        m_dirty = false;
    }
    // The images' textures, uploaded if they are new.
    std::vector<QRhiTexture *> textures;
    textures.reserve(m_images.size());
    for (const Image &image : m_images) {
        QRhiTexture *t = nullptr;
        if (image.texture != nullptr) {
            image.texture->commitTextureOperations(rhi, updates);
            t = image.texture->rhiTexture();
        }
        textures.push_back(t);
    }

    // The layer's part of the frame, in frame pixels counted along clip space's axes, grown by
    // the antialiasing margin and snapped outwards to whole pixels, so one texture pixel is one
    // frame pixel.
    const QSize frameSize = rt->pixelSize();
    const QMatrix4x4 mvp = *projectionMatrix() * *matrix();
    const double fw = frameSize.width();
    const double fh = frameSize.height();
    double a0 = std::numeric_limits<double>::infinity();
    double b0 = a0;
    double a1 = -a0;
    double b1 = -a0;
    const auto take = [&](const QMatrix4x4 &m, QPointF p) {
        const QPointF n = m.map(p);
        const double a = (n.x() + 1.0) / 2.0 * fw;
        const double b = (n.y() + 1.0) / 2.0 * fh;
        a0 = std::min(a0, a);
        a1 = std::max(a1, a);
        b0 = std::min(b0, b);
        b1 = std::max(b1, b);
    };
    for (const Part &part : m_parts) {
        const QMatrix4x4 m = mvp * anchorMatrix(part.anchor);
        const QRectF &r = part.bounds;
        for (const QPointF p : {r.topLeft(), r.topRight(), r.bottomLeft(), r.bottomRight()}) {
            take(m, p);
        }
    }
    for (std::size_t i = 0; i < m_images.size(); ++i) {
        if (textures[i] == nullptr) {
            continue;
        }
        const auto &c = m_images[i].corners;
        for (const QPointF p : {c[0], c[1], c[2], c[0] + c[2] - c[1]}) {
            take(mvp, p);
        }
    }
    QRect region;
    if (std::isfinite(a0) && std::isfinite(a1) && std::isfinite(b0) && std::isfinite(b1)) {
        const int x0 = int(std::floor(std::clamp(a0 - kMarginPx, 0.0, fw)));
        const int x1 = int(std::ceil(std::clamp(a1 + kMarginPx, 0.0, fw)));
        const int y0 = int(std::floor(std::clamp(b0 - kMarginPx, 0.0, fh)));
        const int y1 = int(std::ceil(std::clamp(b1 + kMarginPx, 0.0, fh)));
        region = QRect(x0, y0, x1 - x0, y1 - y0);
    }
    g.region = region;
    if (region.isEmpty()) {
        cb->resourceUpdate(updates);
        return;
    }
    const bool hasK = hasMultiply();

    // Targets: grown (never shrunk) to the region in steps; a new size means new bindings and
    // texture pipelines.
    const int maxSize = rhi->resourceLimit(QRhi::TextureSizeMax);
    const QSize want(
        std::min(roundUp(region.width()), maxSize), std::min(roundUp(region.height()), maxSize));
    bool rebind = false;
    if (!g.colour[0] || want.width() > g.targetSize.width() || want.height() > g.targetSize.height()
        || (hasK && !g.colour[1])) {
        const QSize size(std::max(want.width(), g.targetSize.width()),
            std::max(want.height(), g.targetSize.height()));
        g.target = {};
        g.colour = {};
        g.depthStencil.reset(rhi->newRenderBuffer(QRhiRenderBuffer::DepthStencil, size));
        g.depthStencil->create();
        for (std::size_t t = 0; t < (hasK ? 2U : 1U); ++t) {
            g.colour.at(t).reset(rhi->newTexture(QRhiTexture::RGBA8, size, 1,
                QRhiTexture::RenderTarget | QRhiTexture::UsedAsTransferSource));
            g.colour.at(t)->create();
            QRhiTextureRenderTargetDescription desc{QRhiColorAttachment(g.colour.at(t).get())};
            desc.setDepthStencilBuffer(g.depthStencil.get());
            g.target.at(t).reset(rhi->newTextureRenderTarget(desc));
            if (!g.offscreenPass) {
                g.offscreenPass.reset(g.target.at(t)->newCompatibleRenderPassDescriptor());
            }
            g.target.at(t)->setRenderPassDescriptor(g.offscreenPass.get());
            g.target.at(t)->create();
        }
        g.targetSize = size;
        g.drawn = false;
        rebind = true;
    }
    // Uniform slots: grown by doubling; a new buffer means new bindings and every pipeline.
    const quint32 needed = kFixedSlots + 2 * quint32(m_parts.size()) + quint32(m_images.size());
    if (!g.uniforms || needed > g.slotCount) {
        g.slotCount = std::max(needed, g.slotCount * 2);
        g.uniforms.reset(rhi->newBuffer(
            QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, g.slotCount * g.slotSize));
        g.uniforms->create();
        g.offscreen.clear();
        g.inkSrb.reset(rhi->newShaderResourceBindings());
        g.inkSrb->setBindings({QRhiShaderResourceBinding::uniformBufferWithDynamicOffset(0,
            QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage,
            g.uniforms.get(), kStrokeUniformBytes)});
        g.inkSrb->create();
        rebind = true;
    }
    const auto textureBindings = [&](QRhiTexture *texture, QRhiSampler *sampler) {
        std::unique_ptr<QRhiShaderResourceBindings> srb(rhi->newShaderResourceBindings());
        srb->setBindings(
            {QRhiShaderResourceBinding::uniformBufferWithDynamicOffset(0,
                 QRhiShaderResourceBinding::VertexStage | QRhiShaderResourceBinding::FragmentStage,
                 g.uniforms.get(), kStrokeUniformBytes),
                QRhiShaderResourceBinding::sampledTexture(
                    1, QRhiShaderResourceBinding::FragmentStage, texture, sampler)});
        srb->create();
        return srb;
    };
    if (rebind) {
        // Texture pipelines were built with compositeSrb[0]: build them again with the new one.
        for (auto it = g.offscreen.begin(); it != g.offscreen.end();) {
            it = (it->first >> 16U) == std::uint32_t(Frag::Texture) ? g.offscreen.erase(it)
                                                                    : std::next(it);
        }
        g.frame.clear();
        g.imageSrb.clear();
        g.imageSrbTexture.clear();
        for (std::size_t t = 0; t < 2; ++t) {
            g.compositeSrb.at(t)
                = g.colour.at(t) ? textureBindings(g.colour.at(t).get(), g.nearest.get()) : nullptr;
        }
    }
    g.imageSrb.resize(m_images.size());
    g.imageSrbTexture.resize(m_images.size(), nullptr);
    for (std::size_t i = 0; i < m_images.size(); ++i) {
        if (textures[i] != nullptr && (!g.imageSrb[i] || g.imageSrbTexture[i] != textures[i])) {
            g.imageSrb[i] = textureBindings(textures[i], g.linear.get());
            g.imageSrbTexture[i] = textures[i];
        }
    }

    // The offscreen matrix: the frame's, with the region moved to the target's corner.
    const QSize ts = g.targetSize;
    const double sx = fw / ts.width();
    const double sy = fh / ts.height();
    const QMatrix4x4 toTarget(float(sx), 0.0F, 0.0F,
        float((fw - 2.0 * region.x()) / ts.width() - 1.0), 0.0F, float(sy), 0.0F,
        float((fh - 2.0 * region.y()) / ts.height() - 1.0), 0.0F, 0.0F, 1.0F, 0.0F, 0.0F, 0.0F,
        0.0F, 1.0F);
    const QMatrix4x4 offscreenMvp = toTarget * mvp;
    const auto opacity = float(inheritedOpacity());

    // Uniforms, every frame (the composite's opacity can change on its own).
    QByteArray data(int(g.slotCount * g.slotSize), '\0');
    const auto put = [&](quint32 slot, const std::array<char, kStrokeUniformBytes> &u) {
        std::memcpy(data.data() + qsizetype(slot) * g.slotSize, u.data(), u.size());
    };
    const QMatrix4x4 identity;
    put(kSlotCompositeA, textureUniforms(identity, opacity, 0.0F));
    put(kSlotCompositeK, textureUniforms(identity, opacity, 1.0F));
    put(kSlotClear, inkUniforms(identity, 1.0F, ts.width(), 0.0F, 0.0F));
    for (std::size_t i = 0; i < m_parts.size(); ++i) {
        const Part &part = m_parts[i];
        const QMatrix4x4 m = offscreenMvp * anchorMatrix(part.anchor);
        const float mode = part.kind == Kind::Eraser ? kEraserMode : float(int(part.mode));
        for (quint32 pass = 0; pass < 2; ++pass) {
            put(kFixedSlots + 2 * quint32(i) + pass,
                inkUniforms(m, 1.0F, ts.width(), mode, float(pass)));
        }
    }
    const quint32 imageSlots = kFixedSlots + 2 * quint32(m_parts.size());
    for (std::size_t i = 0; i < m_images.size(); ++i) {
        put(imageSlots + quint32(i), textureUniforms(offscreenMvp, 1.0F, 0.0F));
    }
    updates->updateDynamicBuffer(g.uniforms.get(), 0, quint32(data.size()), data.constData());

    // The composite quad over the region, sampling the texture's corner one pixel to one pixel.
    const bool flipV = rhi->isYUpInNDC() != rhi->isYUpInFramebuffer();
    const auto corner = [&](int a, int b) {
        const double u = double(a - region.x()) / ts.width();
        double v = double(b - region.y()) / ts.height();
        if (flipV) {
            v = 1.0 - v;
        }
        return TexVertex{float(2.0 * a / fw - 1.0), float(2.0 * b / fh - 1.0), float(u), float(v)};
    };
    const std::array<TexVertex, 4> composite = {corner(region.left(), region.top()),
        corner(region.left() + region.width(), region.top()),
        corner(region.left(), region.top() + region.height()),
        corner(region.left() + region.width(), region.top() + region.height())};
    updates->updateDynamicBuffer(g.composite.get(), 0, sizeof(composite), composite.data());

    const bool redraw = m_contentDirty || !g.drawn || g.drawnMvp != mvp || g.drawnRegion != region
        || g.drawnFrame != frameSize || g.drawnImages != textures || g.hasK != hasK;
    if (!redraw) {
        cb->resourceUpdate(updates);
        return;
    }
    // The images' quads (page units).
    if (!m_images.empty()) {
        const auto bytes = quint32(m_images.size() * 4 * sizeof(TexVertex));
        if (!g.imageQuads || g.imageQuadCapacity < bytes) {
            g.imageQuads.reset(
                rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::VertexBuffer, bytes));
            g.imageQuads->create();
            g.imageQuadCapacity = bytes;
        }
        std::vector<TexVertex> quads;
        quads.reserve(m_images.size() * 4);
        for (const Image &image : m_images) {
            const auto &c = image.corners;
            const QPointF c3 = c[0] + c[2] - c[1];
            quads.push_back({float(c[0].x()), float(c[0].y()), 0.0F, 0.0F});
            quads.push_back({float(c[1].x()), float(c[1].y()), 1.0F, 0.0F});
            quads.push_back({float(c3.x()), float(c3.y()), 0.0F, 1.0F});
            quads.push_back({float(c[2].x()), float(c[2].y()), 1.0F, 1.0F});
        }
        updates->updateDynamicBuffer(g.imageQuads.get(), 0, bytes, quads.data());
    }

    // Draw order: each image before the first mesh at or after its place.
    struct Step
    {
        bool image;
        std::size_t index;
    };
    std::vector<Step> steps;
    steps.reserve(m_parts.size() + m_images.size());
    std::vector<std::size_t> imageOrder(m_images.size());
    for (std::size_t i = 0; i < imageOrder.size(); ++i) {
        imageOrder[i] = i;
    }
    std::stable_sort(imageOrder.begin(), imageOrder.end(), [this](std::size_t a, std::size_t b) {
        return m_images[a].beforeMesh < m_images[b].beforeMesh;
    });
    std::size_t nextImage = 0;
    for (std::size_t p = 0; p < m_parts.size(); ++p) {
        while (nextImage < imageOrder.size()
            && m_images[imageOrder[nextImage]].beforeMesh <= m_parts[p].order) {
            steps.push_back({true, imageOrder[nextImage++]});
        }
        steps.push_back({false, p});
    }
    while (nextImage < imageOrder.size()) {
        steps.push_back({true, imageOrder[nextImage++]});
    }

    const QRhiViewport viewport(0, 0, float(ts.width()), float(ts.height()));
    for (std::size_t t = 0; t < (hasK ? 2U : 1U); ++t) {
        const bool isA = t == 0;
        cb->beginPass(g.target.at(t).get(), isA ? QColor(0, 0, 0, 0) : QColor(255, 255, 255, 255),
            {1.0F, 0}, isA ? updates : nullptr);
        updates = nullptr;
        QRhiGraphicsPipeline *bound = nullptr;
        const auto bind
            = [&](QRhiGraphicsPipeline *p, QRhiShaderResourceBindings *srb, quint32 slot) {
                  if (p != bound) {
                      cb->setGraphicsPipeline(p);
                      cb->setViewport(viewport);
                      bound = p;
                  }
                  const QRhiCommandBuffer::DynamicOffset offset(0, slot * g.slotSize);
                  cb->setShaderResources(srb, 1, &offset);
              };
        quint32 ref = 0;
        const auto nextRef = [&] {
            if (ref == kMaxStencilRef) {
                QRhiGraphicsPipeline *clear
                    = g.pipeline(false, Frag::Capsule, Colour::None, Stencil::Clear);
                if (clear != nullptr) {
                    bind(clear, g.inkSrb.get(), kSlotClear);
                    const QRhiCommandBuffer::VertexInput quad(g.clearQuad.get(), 0);
                    cb->setVertexInput(0, 1, &quad);
                    cb->setStencilRef(0);
                    cb->draw(6);
                }
                ref = 0;
            }
            return ++ref;
        };
        for (const Step &step : steps) {
            if (step.image) {
                QRhiShaderResourceBindings *srb = g.imageSrb[step.index].get();
                if (srb == nullptr) {
                    continue;
                }
                QRhiGraphicsPipeline *p = g.pipeline(
                    false, Frag::Texture, isA ? Colour::Over : Colour::KeepOver, Stencil::Off);
                if (p == nullptr) {
                    continue;
                }
                bind(p, srb, imageSlots + quint32(step.index));
                const QRhiCommandBuffer::VertexInput quad(
                    g.imageQuads.get(), quint32(step.index * 4 * sizeof(TexVertex)));
                cb->setVertexInput(0, 1, &quad);
                cb->draw(4);
                continue;
            }
            const Part &part = m_parts[step.index];
            const bool eraser = part.kind == Kind::Eraser;
            const bool perStroke = !eraser && part.startCount > 0;
            Colour colour = isA ? Colour::Over : Colour::KeepOver;
            if (eraser) {
                colour = isA ? Colour::EraseA : Colour::EraseK;
            } else if (part.blend == InkBlend::Multiply) {
                colour = Colour::Multiply;
            }
            const Frag frag = part.kind == Kind::Translucent ? Frag::Translucent : Frag::Capsule;
            const Stencil stencil = eraser || perStroke ? Stencil::PerStroke : Stencil::Off;
            QRhiGraphicsPipeline *p = g.pipeline(false, frag, colour, stencil);
            if (p == nullptr) {
                continue;
            }
            const quint32 slot = kFixedSlots + 2 * quint32(step.index);
            // M2: each part's vertices from a byte offset (no base vertex: GL/GLES < 3.2 lack it).
            const QRhiCommandBuffer::VertexInput mesh(g.vertices.get(),
                part.vertexBase * quint32(sizeof(paperline::bridge::InkVertexPod)));
            const auto drawRange = [&](quint32 first, quint32 count, quint32 refValue) {
                if (count == 0) {
                    return;
                }
                if (stencil == Stencil::Off) {
                    bind(p, g.inkSrb.get(), slot);
                    cb->setVertexInput(
                        0, 1, &mesh, g.indices.get(), 0, QRhiCommandBuffer::IndexUInt16);
                    cb->drawIndexed(count, 1, part.firstIndex + first);
                    return;
                }
                // Interior first, then the rim the interior left (CA27).
                for (const quint32 pass : {1U, 0U}) {
                    bind(p, g.inkSrb.get(), slot + pass);
                    cb->setVertexInput(
                        0, 1, &mesh, g.indices.get(), 0, QRhiCommandBuffer::IndexUInt16);
                    cb->setStencilRef(refValue);
                    cb->drawIndexed(count, 1, part.firstIndex + first);
                }
            };
            if (perStroke) {
                for (quint32 s = 0; s < part.startCount; ++s) {
                    const quint32 first = m_starts[part.firstStart + s];
                    const quint32 end = s + 1 < part.startCount ? m_starts[part.firstStart + s + 1]
                                                                : part.indexCount;
                    const quint32 r = nextRef();
                    drawRange(first, end > first ? end - first : 0, r);
                }
            } else if (eraser) {
                // One reference for the whole eraser mesh: its own capsules never erase twice.
                drawRange(0, part.indexCount, nextRef());
            } else {
                drawRange(0, part.indexCount, 0);
            }
        }
        cb->endPass();
    }
    g.drawn = true;
    g.drawnMvp = mvp;
    g.drawnRegion = region;
    g.drawnFrame = frameSize;
    g.drawnImages = std::move(textures);
    g.hasK = hasK;
    m_contentDirty = false;
    ++m_renders;
}

void InkLayerNode::render(const RenderState *state)
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (m_gpu == nullptr || !m_gpu->drawn || m_gpu->region.isEmpty() || cb == nullptr
        || rt == nullptr || !m_gpu->compositeSrb[0]) {
        return;
    }
    Gpu &g = *m_gpu;
    QRhiRenderPassDescriptor *pass = rt->renderPassDescriptor();
    if (g.framePass != pass || g.frameSamples != rt->sampleCount()) {
        g.frame.clear();
        g.framePass = pass;
        g.frameSamples = rt->sampleCount();
    }
    const bool clip = state->stencilEnabled();
    const Stencil stencil = clip ? Stencil::Clip : Stencil::Off;
    const QRhiCommandBuffer::VertexInput quad(g.composite.get(), 0);
    const auto composite = [&](Colour colour, std::size_t texture, quint32 slot) {
        QRhiGraphicsPipeline *p = g.pipeline(true, Frag::Texture, colour, stencil);
        if (p == nullptr || !g.compositeSrb.at(texture)) {
            return false;
        }
        cb->setGraphicsPipeline(p);
        frameViewport(cb, rt, state);
        const QRhiCommandBuffer::DynamicOffset offset(0, slot * g.slotSize);
        cb->setShaderResources(g.compositeSrb.at(texture).get(), 1, &offset);
        cb->setVertexInput(0, 1, &quad);
        if (clip) {
            cb->setStencilRef(quint32(state->stencilValue()));
        }
        cb->draw(4);
        return true;
    };
    if (g.hasK) {
        m_composited = composite(Colour::Scale, 1, kSlotCompositeK)
            && composite(Colour::Add, 0, kSlotCompositeA);
    } else {
        m_composited = composite(Colour::Over, 0, kSlotCompositeA);
    }
}
