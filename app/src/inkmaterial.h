// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QHash>
#include <QtCore/QPointF>
#include <QtCore/QRectF>
#include <QtGui/QMatrix4x4>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGMaterial>
#include <QtQuick/QSGMaterialShader>
#include <QtQuick/QSGRenderNode>

#include <array>
#include <cstdint>
#include <vector>

#include "pl_bridge/src/canvas.cxxqt.h"

class QSGTexture;

// The vertex layout of pl_render::ink::InkVertex (32 bytes): p0 (Float2), p1 (Float2), r0+r1
// (Float2), rgba (UNormByte4 of a little-endian u32), corner (UNormByte4). No attribute is marked
// as the vertex coordinate: the batch renderer must not merge these nodes, because merging
// transforms only that attribute on the CPU, which would move p0 but not p1 and break the capsule.
// Unmerged batches still group by material and draw one call per mesh chunk (research note R4
// §2.3).
const QSGGeometry::AttributeSet &inkAttributes();

// Ink modes in the shaders' `mode` uniform (3, an eraser's coverage, is InkLayerNode's own).
enum class InkMode : std::uint8_t { Opaque = 0, Pencil = 1, Brush = 2 };

// Capsule SDF material: ballpoint, fineliner, marker, calligraphy, mechanical pencil (§8.4), and
// the template meshes.
class InkMaterial : public QSGMaterial
{
public:
    explicit InkMaterial(InkMode mode = InkMode::Opaque);
    QSGMaterialType *type() const override;
    QSGMaterialShader *createShader(QSGRendererInterface::RenderMode) const override;
    int compare(const QSGMaterial *other) const override;
    InkMode mode() const
    {
        return m_mode;
    }

private:
    InkMode m_mode;
};

// Translucent outlines: Highlighter and Shader (multiply), Pencil and Paintbrush (grain, normal
// blend). Erasers are drawn by their layer's InkLayerNode.
enum class InkBlend : std::uint8_t { Normal = 0, Multiply = 1, DestinationOut = 2 };
class TranslucentInkMaterial : public QSGMaterial
{
public:
    TranslucentInkMaterial(InkMode mode, InkBlend blend);
    QSGMaterialType *type() const override;
    QSGMaterialShader *createShader(QSGRendererInterface::RenderMode) const override;
    int compare(const QSGMaterial *other) const override;
    InkMode mode() const
    {
        return m_mode;
    }
    InkBlend blend() const
    {
        return m_blend;
    }

private:
    InkMode m_mode;
    InkBlend m_blend;
};

// Highlights (GlyphRange, multiply), find hits and selection (normal): ColoredPoint2D triangles.
class HighlightMaterial : public QSGMaterial
{
public:
    explicit HighlightMaterial(bool multiply);
    QSGMaterialType *type() const override;
    QSGMaterialShader *createShader(QSGRendererInterface::RenderMode) const override;
    int compare(const QSGMaterial *other) const override;
    bool multiply() const
    {
        return m_multiply;
    }

private:
    bool m_multiply;
};

// Draws a per-stroke mesh (CA27, the mechanical pencil) so the overlapping quads of one stroke
// never blend twice and their joins keep full antialiased coverage, as pl-render's CPU path draws
// each stroke as one knockout group: each stroke is two draw calls with one stencil reference, the
// first taking only the fragments the stroke covers fully, the second the rest, both with stencil
// test "not equal ref, then replace with ref" (so a later segment's interior is never hidden behind
// an earlier segment's antialiased rim, and only the rim pixels no segment covers fully take the
// first coverage that reaches them). The reference changes per stroke (1..255, then the mesh's box
// is stencil-cleared and the cycle restarts); the box, grown by two device pixels, is cleared to 0
// again at the end, so Qt's own stencil clipping is unaffected. Under a stencil clip of Qt's own
// it draws every stroke tested against that clip instead (joins then blend twice, but nothing
// outside the clip is drawn).
class InkStrokeNode : public QSGRenderNode
{
public:
    InkStrokeNode();
    ~InkStrokeNode() override;
    InkStrokeNode(const InkStrokeNode &) = delete;
    InkStrokeNode &operator=(const InkStrokeNode &) = delete;
    // Copies the mesh (called from updatePaintNode, GUI thread blocked) and the stroke offsets.
    // `bounds` is the mesh's bounding box in its own coordinates (page units); one that is not
    // finite is held to a large finite box.
    void setMesh(rust::Slice<const paperline::bridge::InkVertexPod> vertices,
        rust::Slice<const std::uint16_t> indices, rust::Slice<const std::uint32_t> strokeStarts,
        QRectF bounds);
    void prepare() override;
    void render(const RenderState *state) override;
    void releaseResources() override;
    StateFlags changedStates() const override;
    RenderingFlags flags() const override;
    QRectF rect() const override;
    int strokeCount() const;
    // Test hook: frames whose render() recorded the strokes' draws.
    int framesDrawn() const;

private:
    struct Gpu;
    Gpu *m_gpu = nullptr;
    std::vector<paperline::bridge::InkVertexPod> m_vertices;
    std::vector<std::uint16_t> m_indices;
    std::vector<std::uint32_t> m_starts;
    QRectF m_bounds;
    bool m_dirty = true;
    int m_frames = 0;
};

// Draws one ink layer that holds eraser lines (§8.4: an eraser removes only the earlier ink of its
// own layer, never the paper, template, PDF or lower layers under it), as pl-render's CPU path
// does: in prepare() (outside the frame's render pass) the layer's meshes and images are drawn in
// z-order into textures of their own, over the part of the layer the frame shows, one texture
// pixel per frame pixel; render() then composites them into the frame.
//
// The layer is kept as an affine map of whatever lies under it, page' = page × K + A: A
// (premultiplied colour) and K (the factor the page keeps, per channel). Source-over ink and images
// give A' = s + A(1 − a), K' = K(1 − a); multiply ink (highlighter, shader) gives A' = A(1 − a +
// s), K' = K(1 − a + s); an eraser of coverage e returns its area to the page under the layer, as
// pl-render's luminosity mask does (lerp to the page by e): A' = A(1 − e), K' = e + K(1 − e).
// K is drawn only for a layer with multiply ink (without it K = 1 − A's alpha, and the composite
// is plain premultiplied source-over). The mechanical pencil is drawn per stroke and each eraser
// mesh as one stencil reference, both with InkStrokeNode's two draws (interior, then the rest), so
// a stroke's joins neither blend twice nor lose coverage and an eraser's own joins do not erase
// twice; anchored meshes take their anchor group's matrix (setAnchorMatrix); images are drawn
// before the mesh their `beforeMesh` names. Nothing about the layer is limited: stencil
// references cycle, and the textures follow the frame's size.
class InkLayerNode : public QSGRenderNode
{
public:
    enum class Kind : std::uint8_t { Capsule, Translucent, Eraser };
    // An image asset of the layer: drawn before the mesh whose `order` equals `beforeMesh` (after
    // every mesh when none does). `corners` are page units in the stored order c0, c1, c2 (the
    // fourth corner is c0 + c2 − c1, the parallelogram pl-render draws). The texture belongs to
    // PageCanvas, which sets the images again before it deletes a texture.
    struct Image
    {
        std::uint32_t beforeMesh = 0;
        QSGTexture *texture = nullptr;
        std::array<QPointF, 3> corners;
    };
    InkLayerNode();
    ~InkLayerNode() override;
    InkLayerNode(const InkLayerNode &) = delete;
    InkLayerNode &operator=(const InkLayerNode &) = delete;
    // Appends a mesh in z-order (called from updatePaintNode, GUI thread blocked). `order` is the
    // mesh's position among the page's meshes (images refer to it); `anchor` >= 0 moves it with
    // that anchor group's matrix; non-empty `strokeStarts` draws it one stroke at a time.
    void addMesh(Kind kind, InkMode mode, InkBlend blend, std::uint32_t order, std::int32_t anchor,
        rust::Slice<const paperline::bridge::InkVertexPod> vertices,
        rust::Slice<const std::uint16_t> indices, rust::Slice<const std::uint32_t> strokeStarts);
    // Replaces the layer's images.
    void setImages(std::vector<Image> images);
    // The matrix of anchor group `anchor` (page units to page units; identity until set).
    void setAnchorMatrix(std::int32_t anchor, const QMatrix4x4 &matrix);
    void prepare() override;
    void render(const RenderState *state) override;
    void releaseResources() override;
    StateFlags changedStates() const override;
    RenderingFlags flags() const override;
    QRectF rect() const override;
    int meshCount() const;
    int eraserCount() const;
    int imageCount() const;
    bool hasMultiply() const;
    // Test hooks: how many times prepare() drew the layer's textures, and whether the last frame
    // composited them.
    int offscreenRenders() const;
    bool composited() const;

private:
    struct Gpu;
    struct Part
    {
        Kind kind = Kind::Capsule;
        InkMode mode = InkMode::Opaque;
        InkBlend blend = InkBlend::Normal;
        std::uint32_t order = 0;
        std::int32_t anchor = -1;
        quint32 firstIndex = 0;
        quint32 indexCount = 0;
        quint32 vertexBase = 0;
        quint32 firstStart = 0; // into m_starts
        quint32 startCount = 0;
        QRectF bounds; // page units, before the anchor matrix
    };
    QMatrix4x4 anchorMatrix(std::int32_t anchor) const;
    QRectF layerBounds() const;
    Gpu *m_gpu = nullptr;
    std::vector<paperline::bridge::InkVertexPod> m_vertices;
    std::vector<std::uint16_t> m_indices;
    std::vector<std::uint32_t> m_starts;
    std::vector<Part> m_parts;
    std::vector<Image> m_images;
    QHash<std::int32_t, QMatrix4x4> m_anchors;
    bool m_dirty = true; // geometry to upload
    bool m_contentDirty = true; // textures to draw again
    int m_renders = 0;
    bool m_composited = false;
};

// The bounding box of an ink mesh's vertices in page units (each capsule grown by its radius); an
// empty rectangle for no vertices.
QRectF inkBounds(rust::Slice<const paperline::bridge::InkVertexPod> vertices);
