// SPDX-License-Identifier: AGPL-3.0-or-later
#include "inkmaterial.h"

#include <QtCore/QFile>
#include <QtGui/QMatrix4x4>
#include <rhi/qrhi.h>

#include <algorithm>
#include <array>
#include <cmath>
#include <cstddef>
#include <cstring>
#include <limits>
#include <memory>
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

// The ink uniform block (std140): qt_Matrix, qt_Opacity, pxPerUnit, mode, pad0.
constexpr int kInkUniformBytes = 80;
constexpr int kOpacityOffset = 64;
constexpr int kPxPerUnitOffset = 68;
constexpr int kModeOffset = 72;
// The uniform buffer of InkStrokeNode (the block above, rounded up).
constexpr int kStrokeUniformBytes = 96;
// A mesh whose bounding box is not finite is cleared over this box instead (page units).
constexpr qreal kHugeBox = 1.0e7;
// Stencil references per cycle: 1..255, then the box is cleared and the cycle restarts.
constexpr quint32 kMaxStencilRef = 255;

// Device pixels per page unit along x: the length of the matrix's first column in normalised
// device coordinates (2 across the viewport), scaled to the viewport's width in pixels.
float pixelsPerUnit(const QMatrix4x4 &m, int viewportWidth)
{
    return float(std::hypot(m(0, 0), m(1, 0)) * viewportWidth / 2.0);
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

// What a pipeline does with colour: nothing (stencil only), or a blend of premultiplied colour.
enum class Colour : std::uint8_t { None, Over, Multiply };

std::unique_ptr<QRhiGraphicsPipeline> makePipeline(QRhi *rhi, QRhiRenderPassDescriptor *pass,
    int samples, QRhiShaderResourceBindings *srb, const QShader &vert, const QShader &frag,
    Colour colour, S::StencilOpState stencil, quint32 writeMask)
{
    std::unique_ptr<QRhiGraphicsPipeline> p(rhi->newGraphicsPipeline());
    p->setShaderStages({{QRhiShaderStage::Vertex, vert}, {QRhiShaderStage::Fragment, frag}});
    p->setVertexInputLayout(inkLayout());
    p->setShaderResourceBindings(srb);
    p->setRenderPassDescriptor(pass);
    p->setSampleCount(samples);
    p->setFlags(S::UsesStencilRef | S::UsesScissor);
    S::TargetBlend blend;
    switch (colour) {
    case Colour::None:
        blend.colorWrite = {};
        break;
    case Colour::Over: // premultiplied source over
        blend.enable = true;
        blend.srcColor = S::One;
        blend.dstColor = S::OneMinusSrcAlpha;
        blend.srcAlpha = S::One;
        blend.dstAlpha = S::OneMinusSrcAlpha;
        break;
    case Colour::Multiply: // dst × (1 − a + c·a), as HighlightMaterial
        blend.enable = true;
        blend.srcColor = S::DstColor;
        blend.dstColor = S::OneMinusSrcAlpha;
        blend.srcAlpha = S::DstAlpha;
        blend.dstAlpha = S::OneMinusSrcAlpha;
        break;
    }
    p->setTargetBlends({blend});
    p->setDepthTest(false);
    p->setDepthWrite(false);
    p->setStencilTest(true);
    p->setStencilFront(stencil);
    p->setStencilBack(stencil);
    p->setStencilReadMask(0xFF);
    p->setStencilWriteMask(writeMask);
    p->create();
    return p;
}

std::unique_ptr<QRhiBuffer> newUniforms(QRhi *rhi)
{
    std::unique_ptr<QRhiBuffer> buffer(
        rhi->newBuffer(QRhiBuffer::Dynamic, QRhiBuffer::UniformBuffer, kStrokeUniformBytes));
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

// The ink uniform block for `mvp` (projection × the node's matrix).
void writeUniforms(QRhiResourceUpdateBatch *updates, QRhiBuffer *buffer, const QMatrix4x4 &mvp,
    float opacity, int targetWidth, InkMode mode)
{
    std::array<char, kStrokeUniformBytes> uniforms{};
    std::memcpy(uniforms.data(), mvp.constData(), 64);
    std::memcpy(uniforms.data() + kOpacityOffset, &opacity, 4);
    const float px = pixelsPerUnit(mvp, targetWidth);
    std::memcpy(uniforms.data() + kPxPerUnitOffset, &px, 4);
    const auto m = float(int(mode));
    std::memcpy(uniforms.data() + kModeOffset, &m, 4);
    updates->updateDynamicBuffer(buffer, 0, kStrokeUniformBytes, uniforms.data());
}

// Six fill vertices over `bounds`: the stencil clear quad.
std::unique_ptr<QRhiBuffer> clearQuad(QRhi *rhi, QRhiResourceUpdateBatch *updates, QRectF bounds)
{
    const auto l = float(bounds.left());
    const auto t = float(bounds.top());
    const auto r = float(bounds.right());
    const auto b = float(bounds.bottom());
    const std::array<paperline::bridge::InkVertexPod, 6> quad = {fillVertex(l, t), fillVertex(r, t),
        fillVertex(l, b), fillVertex(l, b), fillVertex(r, t), fillVertex(r, b)};
    std::unique_ptr<QRhiBuffer> buffer(
        rhi->newBuffer(QRhiBuffer::Immutable, QRhiBuffer::VertexBuffer, sizeof(quad)));
    buffer->create();
    updates->uploadStaticBuffer(buffer.get(), quad.data());
    return buffer;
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
} // namespace

// --- InkStrokeNode

struct InkStrokeNode::Gpu
{
    QRhi *rhi = nullptr;
    QRhiRenderPassDescriptor *pass = nullptr; // the pipelines were built for it
    int samples = 1;
    std::unique_ptr<QRhiBuffer> vertices;
    std::unique_ptr<QRhiBuffer> indices;
    std::unique_ptr<QRhiBuffer> quad; // six fill vertices over the bounds: the stencil clear
    std::unique_ptr<QRhiBuffer> uniforms;
    std::unique_ptr<QRhiShaderResourceBindings> srb;
    std::unique_ptr<QRhiGraphicsPipeline> draw; // per-stroke stencil
    std::unique_ptr<QRhiGraphicsPipeline> clear; // writes stencil 0, no colour
    std::unique_ptr<QRhiGraphicsPipeline> clipped; // under Qt's own stencil clip
    bool haveGeometry = false;
};

InkStrokeNode::InkStrokeNode() = default;

InkStrokeNode::~InkStrokeNode()
{
    releaseResources();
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
        m_gpu->uniforms = newUniforms(rhi);
        m_gpu->srb = newBindings(rhi, m_gpu->uniforms.get());
    }
    QRhiResourceUpdateBatch *updates = rhi->nextResourceUpdateBatch();
    if (m_dirty || !m_gpu->haveGeometry) {
        uploadMesh(rhi, updates, m_vertices, m_indices, m_gpu->vertices, m_gpu->indices);
        m_gpu->quad = clearQuad(rhi, updates, m_bounds);
        m_gpu->haveGeometry = true;
        m_dirty = false;
    }
    QRhiRenderPassDescriptor *pass = rt->renderPassDescriptor();
    if (!m_gpu->draw || m_gpu->pass != pass || m_gpu->samples != rt->sampleCount()) {
        m_gpu->pass = pass;
        m_gpu->samples = rt->sampleCount();
        const QShader vert = loadShader(kCapsuleVert);
        const QShader frag = loadShader(kCapsuleFrag);
        QRhiShaderResourceBindings *srb = m_gpu->srb.get();
        const int samples = m_gpu->samples;
        m_gpu->draw = makePipeline(rhi, pass, samples, srb, vert, frag, Colour::Over,
            {S::Keep, S::Keep, S::Replace, S::NotEqual}, 0xFF);
        m_gpu->clear = makePipeline(rhi, pass, samples, srb, vert, frag, Colour::None,
            {S::Replace, S::Replace, S::Replace, S::Always}, 0xFF);
        m_gpu->clipped = makePipeline(rhi, pass, samples, srb, vert, frag, Colour::Over,
            {S::Keep, S::Keep, S::Keep, S::Equal}, 0x00);
    }
    writeUniforms(updates, m_gpu->uniforms.get(), *projectionMatrix() * *matrix(),
        float(inheritedOpacity()), rt->pixelSize().width(), InkMode::Pencil);
    cb->resourceUpdate(updates);
}

void InkStrokeNode::render(const RenderState *state)
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (m_gpu == nullptr || !m_gpu->haveGeometry || !m_gpu->draw || cb == nullptr || rt == nullptr
        || m_indices.empty()) {
        return;
    }
    const QSize size = rt->pixelSize();
    const QRhiViewport viewport(0, 0, float(size.width()), float(size.height()));
    const QRect sc = state->scissorEnabled() ? state->scissorRect() : QRect(QPoint(0, 0), size);
    const QRhiScissor scissor(sc.x(), sc.y(), sc.width(), sc.height());
    const QRhiCommandBuffer::VertexInput mesh(m_gpu->vertices.get(), 0);
    const QRhiCommandBuffer::VertexInput quad(m_gpu->quad.get(), 0);
    auto use = [&](QRhiGraphicsPipeline *pipeline, bool meshInput) {
        cb->setGraphicsPipeline(pipeline);
        cb->setViewport(viewport);
        cb->setScissor(scissor);
        cb->setShaderResources(m_gpu->srb.get());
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
        use(m_gpu->clipped.get(), true);
        cb->setStencilRef(quint32(state->stencilValue()));
        cb->drawIndexed(quint32(m_indices.size()));
        return;
    }
    auto clear = [&]() {
        use(m_gpu->clear.get(), false);
        cb->setStencilRef(0);
        cb->draw(6);
    };
    // An earlier clipped batch may have left values in the box: start from 0 there.
    clear();
    use(m_gpu->draw.get(), true);
    quint32 ref = 0;
    for (std::size_t s = 0; s < m_starts.size(); ++s) {
        if (ref == kMaxStencilRef) {
            clear();
            use(m_gpu->draw.get(), true);
            ref = 0;
        }
        ++ref;
        const auto [first, n] = range(s);
        if (n == 0) {
            continue;
        }
        cb->setStencilRef(ref);
        cb->drawIndexed(n, 1, first);
    }
    clear();
}

// --- InkLayerNode

struct InkLayerNode::Gpu
{
    QRhi *rhi = nullptr;
    QRhiRenderPassDescriptor *pass = nullptr;
    int samples = 1;
    std::unique_ptr<QRhiBuffer> vertices;
    std::unique_ptr<QRhiBuffer> indices;
    std::unique_ptr<QRhiBuffer> quad;
    // One uniform block per ink mode (the shaders read `mode` from it).
    std::array<std::unique_ptr<QRhiBuffer>, 3> uniforms;
    std::array<std::unique_ptr<QRhiShaderResourceBindings>, 3> srb;
    std::unique_ptr<QRhiGraphicsPipeline> clear; // stencil 0, no colour
    std::unique_ptr<QRhiGraphicsPipeline> mark; // an eraser's rank, no colour
    // Ink: [capsule, translucent] × [over, multiply], tested against the erasers' ranks, or
    // (clipped) against Qt's own stencil clip.
    std::array<std::unique_ptr<QRhiGraphicsPipeline>, 4> ink;
    std::array<std::unique_ptr<QRhiGraphicsPipeline>, 4> clipped;
    bool haveGeometry = false;
};

namespace {
// Most eraser ranks the stencil holds; later erasers share the last rank (C6 joins consecutive
// eraser strokes into one mesh, so a layer rarely has more than a few).
constexpr quint32 kMaxEraserRank = 255;

std::size_t inkPipeline(InkLayerNode::Kind kind, InkBlend blend)
{
    return (kind == InkLayerNode::Kind::Translucent ? 2 : 0)
        + (blend == InkBlend::Multiply ? 1 : 0);
}
} // namespace

InkLayerNode::InkLayerNode() = default;

InkLayerNode::~InkLayerNode()
{
    releaseResources();
}

void InkLayerNode::addMesh(Kind kind, InkMode mode, InkBlend blend,
    rust::Slice<const paperline::bridge::InkVertexPod> vertices,
    rust::Slice<const std::uint16_t> indices)
{
    if (vertices.empty() || indices.empty()) {
        return;
    }
    Part part;
    part.kind = kind;
    part.mode = mode;
    part.blend = blend;
    part.firstIndex = quint32(m_indices.size());
    part.indexCount = quint32(indices.size());
    part.vertexBase = qint32(m_vertices.size());
    if (kind == Kind::Eraser) {
        m_erasers = std::min(m_erasers + 1, kMaxEraserRank);
        part.ref = m_erasers;
    } else {
        part.ref = m_erasers;
    }
    m_vertices.insert(m_vertices.end(), vertices.begin(), vertices.end());
    m_indices.insert(m_indices.end(), indices.begin(), indices.end());
    m_parts.push_back(part);
    m_bounds = m_bounds.isNull() ? inkBounds(vertices) : m_bounds.united(inkBounds(vertices));
    m_dirty = true;
    markDirty(DirtyMaterial);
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

QSGRenderNode::StateFlags InkLayerNode::changedStates() const
{
    return StencilState | ColorState | BlendState | ViewportState | ScissorState;
}

QSGRenderNode::RenderingFlags InkLayerNode::flags() const
{
    return BoundedRectRendering;
}

QRectF InkLayerNode::rect() const
{
    return finiteBounds(m_bounds);
}

void InkLayerNode::releaseResources()
{
    delete m_gpu;
    m_gpu = nullptr;
    m_dirty = true;
}

void InkLayerNode::prepare()
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (cb == nullptr || rt == nullptr || m_parts.empty()) {
        return;
    }
    QRhi *rhi = cb->rhi();
    if (m_gpu != nullptr && m_gpu->rhi != rhi) {
        releaseResources();
    }
    if (m_gpu == nullptr) {
        m_gpu = new Gpu;
        m_gpu->rhi = rhi;
        for (std::size_t m = 0; m < 3; ++m) {
            m_gpu->uniforms.at(m) = newUniforms(rhi);
            m_gpu->srb.at(m) = newBindings(rhi, m_gpu->uniforms.at(m).get());
        }
    }
    QRhiResourceUpdateBatch *updates = rhi->nextResourceUpdateBatch();
    if (m_dirty || !m_gpu->haveGeometry) {
        uploadMesh(rhi, updates, m_vertices, m_indices, m_gpu->vertices, m_gpu->indices);
        m_gpu->quad = clearQuad(rhi, updates, rect());
        m_gpu->haveGeometry = true;
        m_dirty = false;
    }
    QRhiRenderPassDescriptor *pass = rt->renderPassDescriptor();
    if (!m_gpu->clear || m_gpu->pass != pass || m_gpu->samples != rt->sampleCount()) {
        m_gpu->pass = pass;
        m_gpu->samples = rt->sampleCount();
        const QShader vert = loadShader(kCapsuleVert);
        const QShader capsule = loadShader(kCapsuleFrag);
        const QShader translucent = loadShader(kTranslucentFrag);
        // Every pipeline is built with the first bindings; the three are layout-compatible.
        QRhiShaderResourceBindings *srb = m_gpu->srb.at(0).get();
        const int samples = m_gpu->samples;
        m_gpu->clear = makePipeline(rhi, pass, samples, srb, vert, capsule, Colour::None,
            {S::Replace, S::Replace, S::Replace, S::Always}, 0xFF);
        // Erasers are drawn in rising rank, so a plain replace keeps the highest.
        m_gpu->mark = makePipeline(rhi, pass, samples, srb, vert, capsule, Colour::None,
            {S::Keep, S::Keep, S::Replace, S::Always}, 0xFF);
        for (const Kind kind : {Kind::Capsule, Kind::Translucent}) {
            for (const InkBlend blend : {InkBlend::Normal, InkBlend::Multiply}) {
                const QShader &frag = kind == Kind::Translucent ? translucent : capsule;
                const Colour colour = blend == InkBlend::Multiply ? Colour::Multiply : Colour::Over;
                const std::size_t i = inkPipeline(kind, blend);
                // Drawn where no later eraser marked: its rank (the stencil) <= this mesh's ref.
                m_gpu->ink.at(i) = makePipeline(rhi, pass, samples, srb, vert, frag, colour,
                    {S::Keep, S::Keep, S::Keep, S::GreaterOrEqual}, 0x00);
                m_gpu->clipped.at(i) = makePipeline(rhi, pass, samples, srb, vert, frag, colour,
                    {S::Keep, S::Keep, S::Keep, S::Equal}, 0x00);
            }
        }
    }
    const QMatrix4x4 mvp = *projectionMatrix() * *matrix();
    for (std::size_t m = 0; m < 3; ++m) {
        writeUniforms(updates, m_gpu->uniforms.at(m).get(), mvp, float(inheritedOpacity()),
            rt->pixelSize().width(), InkMode(int(m)));
    }
    cb->resourceUpdate(updates);
}

void InkLayerNode::render(const RenderState *state)
{
    QRhiCommandBuffer *cb = commandBuffer();
    QRhiRenderTarget *rt = renderTarget();
    if (m_gpu == nullptr || !m_gpu->haveGeometry || !m_gpu->clear || cb == nullptr || rt == nullptr
        || m_parts.empty()) {
        return;
    }
    const QSize size = rt->pixelSize();
    const QRhiViewport viewport(0, 0, float(size.width()), float(size.height()));
    const QRect sc = state->scissorEnabled() ? state->scissorRect() : QRect(QPoint(0, 0), size);
    const QRhiScissor scissor(sc.x(), sc.y(), sc.width(), sc.height());
    const QRhiCommandBuffer::VertexInput mesh(m_gpu->vertices.get(), 0);
    const QRhiCommandBuffer::VertexInput quad(m_gpu->quad.get(), 0);
    QRhiGraphicsPipeline *bound = nullptr;
    QRhiShaderResourceBindings *boundSrb = nullptr;
    const auto use = [&](QRhiGraphicsPipeline *pipeline, InkMode mode, bool meshInput) {
        QRhiShaderResourceBindings *srb = m_gpu->srb.at(std::size_t(mode)).get();
        if (pipeline != bound) {
            cb->setGraphicsPipeline(pipeline);
            cb->setViewport(viewport);
            cb->setScissor(scissor);
            bound = pipeline;
            boundSrb = nullptr;
        }
        if (srb != boundSrb) {
            cb->setShaderResources(srb);
            boundSrb = srb;
        }
        if (meshInput) {
            cb->setVertexInput(
                0, 1, &mesh, m_gpu->indices.get(), 0, QRhiCommandBuffer::IndexUInt16);
        } else {
            cb->setVertexInput(0, 1, &quad);
        }
    };
    const auto draw = [&](const Part &part) {
        cb->drawIndexed(part.indexCount, 1, part.firstIndex, part.vertexBase);
    };
    if (state->stencilEnabled()) {
        // Qt's own stencil clip owns the buffer: draw the ink against it and erase nothing.
        for (const Part &part : m_parts) {
            if (part.kind != Kind::Eraser) {
                use(m_gpu->clipped.at(inkPipeline(part.kind, part.blend)).get(), part.mode, true);
                cb->setStencilRef(quint32(state->stencilValue()));
                draw(part);
            }
        }
        return;
    }
    const auto clear = [&] {
        use(m_gpu->clear.get(), InkMode::Opaque, false);
        cb->setStencilRef(0);
        cb->draw(6);
    };
    clear();
    for (const Part &part : m_parts) {
        if (part.kind == Kind::Eraser) {
            use(m_gpu->mark.get(), InkMode::Opaque, true);
            cb->setStencilRef(part.ref);
            draw(part);
        }
    }
    for (const Part &part : m_parts) {
        if (part.kind != Kind::Eraser) {
            use(m_gpu->ink.at(inkPipeline(part.kind, part.blend)).get(), part.mode, true);
            cb->setStencilRef(part.ref);
            draw(part);
        }
    }
    clear();
}
