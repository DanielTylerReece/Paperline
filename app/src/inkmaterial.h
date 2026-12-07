// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QRectF>
#include <QtQuick/QSGGeometry>
#include <QtQuick/QSGMaterial>
#include <QtQuick/QSGMaterialShader>
#include <QtQuick/QSGRenderNode>

#include <cstdint>
#include <vector>

#include "pl_bridge/src/canvas.cxxqt.h"

// The vertex layout of pl_render::ink::InkVertex (32 bytes): p0 (Float2), p1 (Float2), r0+r1
// (Float2), rgba (UNormByte4 of a little-endian u32), corner (UNormByte4). No attribute is marked
// as the vertex coordinate: the batch renderer must not merge these nodes, because merging
// transforms only that attribute on the CPU, which would move p0 but not p1 and break the capsule.
// Unmerged batches still group by material and draw one call per mesh chunk (research note R4
// §2.3).
const QSGGeometry::AttributeSet &inkAttributes();

// Ink modes in the shaders' `mode` uniform.
enum class InkMode : int { Opaque = 0, Pencil = 1, Brush = 2 };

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
// blend), eraser lines (destination-out inside the layer's offscreen pass).
enum class InkBlend : int { Normal = 0, Multiply = 1, DestinationOut = 2 };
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
// never blend twice: each stroke is one draw call with stencil test "not equal ref, then replace
// with ref", and ref changes per stroke (1..255, then the mesh's bounding box is stencil-cleared
// and the cycle restarts); the stencil of the box is cleared to 0 again at the end, so Qt's own
// stencil clipping is unaffected. Under a stencil clip of Qt's own it draws every stroke tested
// against that clip instead (joins then blend twice, but nothing outside the clip is drawn).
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

private:
    struct Gpu;
    Gpu *m_gpu = nullptr;
    std::vector<paperline::bridge::InkVertexPod> m_vertices;
    std::vector<std::uint16_t> m_indices;
    std::vector<std::uint32_t> m_starts;
    QRectF m_bounds;
    bool m_dirty = true;
};

// Draws one ink layer that holds eraser lines (§8.4: an eraser removes only the earlier ink of its
// own layer, never the paper, template or PDF under it). The layer's erasers first mark the stencil
// with their rank in z-order (1..255; later erasers rank higher), then each ink mesh draws only
// where no eraser after it marked (stencil <= the number of erasers before it). The layer's box is
// stencil-cleared to 0 before and after, so Qt's own stencil clipping is unaffected. Under a
// stencil clip of Qt's own it draws the ink tested against that clip and erases nothing. The
// mechanical pencil's strokes are not drawn one by one here (their joins blend twice in such a
// layer).
class InkLayerNode : public QSGRenderNode
{
public:
    enum class Kind : std::uint8_t { Capsule, Translucent, Eraser };
    InkLayerNode();
    ~InkLayerNode() override;
    InkLayerNode(const InkLayerNode &) = delete;
    InkLayerNode &operator=(const InkLayerNode &) = delete;
    // Appends a mesh in z-order (called from updatePaintNode, GUI thread blocked). `mode` and
    // `blend` matter for ink; an eraser draws into the stencil only.
    void addMesh(Kind kind, InkMode mode, InkBlend blend,
        rust::Slice<const paperline::bridge::InkVertexPod> vertices,
        rust::Slice<const std::uint16_t> indices);
    void prepare() override;
    void render(const RenderState *state) override;
    void releaseResources() override;
    StateFlags changedStates() const override;
    RenderingFlags flags() const override;
    QRectF rect() const override;
    int meshCount() const;
    int eraserCount() const;

private:
    struct Gpu;
    struct Part
    {
        Kind kind = Kind::Capsule;
        InkMode mode = InkMode::Opaque;
        InkBlend blend = InkBlend::Normal;
        quint32 firstIndex = 0;
        quint32 indexCount = 0;
        qint32 vertexBase = 0;
        quint32 ref = 0; // erasers before an ink mesh; an eraser's own rank
    };
    Gpu *m_gpu = nullptr;
    std::vector<paperline::bridge::InkVertexPod> m_vertices;
    std::vector<std::uint16_t> m_indices;
    std::vector<Part> m_parts;
    QRectF m_bounds;
    quint32 m_erasers = 0;
    bool m_dirty = true;
};

// The bounding box of an ink mesh's vertices in page units (each capsule grown by its radius); an
// empty rectangle for no vertices.
QRectF inkBounds(rust::Slice<const paperline::bridge::InkVertexPod> vertices);
