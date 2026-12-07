// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtGui/QMatrix4x4>
#include <QtGui/QRegion>

#include <cstdint>
#include <memory>
#include <vector>

#include "inkmaterial.h"
#include "test_main.h"

// One QBENCHMARK slot per public method of the three materials, InkStrokeNode and the free
// functions of inkmaterial.h, each asserting its result (M0 N5). Offscreen: no GPU work here (the
// pixel tests are tst_inkmaterial).
namespace {
using Pod = paperline::bridge::InkVertexPod;

// A 2,000-segment mechanical-pencil stroke as C5 emits it: four corners per segment.
struct Stroke
{
    std::vector<Pod> vertices;
    std::vector<std::uint16_t> indices;
    std::vector<std::uint32_t> starts{0};
    Stroke()
    {
        for (int k = 0; k < 2000; ++k) {
            const auto b = std::uint16_t(vertices.size());
            for (std::uint32_t c = 0; c < 4; ++c) {
                Pod v{};
                v.p0x = float(k);
                v.p0y = float(k % 7);
                v.p1x = float(k + 1);
                v.p1y = float((k + 1) % 7);
                v.r0 = 1.5F;
                v.r1 = 1.5F;
                v.rgba = 0x000000B3U;
                v.corner = c | (64U << 8);
                vertices.push_back(v);
            }
            indices.insert(indices.end(),
                {b, std::uint16_t(b + 1), std::uint16_t(b + 2), std::uint16_t(b + 2),
                    std::uint16_t(b + 1), std::uint16_t(b + 3)});
        }
    }
    rust::Slice<const Pod> v() const
    {
        return {vertices.data(), vertices.size()};
    }
    rust::Slice<const std::uint16_t> i() const
    {
        return {indices.data(), indices.size()};
    }
    rust::Slice<const std::uint32_t> s() const
    {
        return {starts.data(), starts.size()};
    }
};

// A RenderState with nothing set (render() without GPU resources returns at once).
class NoState : public QSGRenderNode::RenderState
{
public:
    const QMatrix4x4 *projectionMatrix() const override
    {
        return &m_matrix;
    }
    QRect scissorRect() const override
    {
        return {};
    }
    bool scissorEnabled() const override
    {
        return false;
    }
    int stencilValue() const override
    {
        return 0;
    }
    bool stencilEnabled() const override
    {
        return false;
    }
    const QRegion *clipRegion() const override
    {
        return nullptr;
    }

private:
    QMatrix4x4 m_matrix;
};
} // namespace

class BenchInkMaterial : public QObject
{
    Q_OBJECT

    Stroke m_stroke;

private slots:
    void bench_inkAttributes()
    {
        int count = 0;
        QBENCHMARK {
            count = inkAttributes().count;
        }
        QCOMPARE(count, 5);
        QCOMPARE(inkAttributes().stride, 32);
    }

    void bench_inkBounds()
    {
        QRectF bounds;
        QBENCHMARK {
            bounds = inkBounds(m_stroke.v());
        }
        QCOMPARE(bounds, QRectF(QPointF(-1.5, -1.5), QPointF(2001.5, 7.5)));
    }

    void bench_InkMaterial_constructor()
    {
        InkMode mode = InkMode::Opaque;
        QBENCHMARK {
            InkMaterial m(InkMode::Pencil);
            mode = m.mode();
        }
        QCOMPARE(mode, InkMode::Pencil);
    }

    void bench_InkMaterial_type()
    {
        const InkMaterial a(InkMode::Opaque);
        const InkMaterial b(InkMode::Pencil);
        QSGMaterialType *t = nullptr;
        QBENCHMARK {
            t = a.type();
        }
        QVERIFY(t != nullptr && t != b.type());
        QCOMPARE(t, InkMaterial(InkMode::Opaque).type());
    }

    void bench_InkMaterial_createShader()
    {
        const InkMaterial m;
        std::unique_ptr<QSGMaterialShader> shader;
        QBENCHMARK {
            shader.reset(m.createShader(QSGRendererInterface::RenderMode2D));
        }
        QVERIFY(shader != nullptr);
        QVERIFY(shader->flags().testFlag(QSGMaterialShader::UpdatesGraphicsPipelineState));
    }

    void bench_InkMaterial_compare()
    {
        const InkMaterial a(InkMode::Opaque);
        const InkMaterial b(InkMode::Brush);
        int order = 0;
        QBENCHMARK {
            order = a.compare(&b);
        }
        QVERIFY(order < 0);
        QCOMPARE(a.compare(&a), 0);
    }

    void bench_InkMaterial_mode()
    {
        const InkMaterial m(InkMode::Brush);
        InkMode mode = InkMode::Opaque;
        QBENCHMARK {
            mode = m.mode();
        }
        QCOMPARE(mode, InkMode::Brush);
    }

    void bench_TranslucentInkMaterial_constructor()
    {
        InkBlend blend = InkBlend::Normal;
        QBENCHMARK {
            TranslucentInkMaterial m(InkMode::Opaque, InkBlend::Multiply);
            blend = m.blend();
        }
        QCOMPARE(blend, InkBlend::Multiply);
    }

    void bench_TranslucentInkMaterial_type()
    {
        const TranslucentInkMaterial a(InkMode::Pencil, InkBlend::Normal);
        QSGMaterialType *t = nullptr;
        QBENCHMARK {
            t = a.type();
        }
        QVERIFY(t != TranslucentInkMaterial(InkMode::Pencil, InkBlend::Multiply).type());
        QVERIFY(t != TranslucentInkMaterial(InkMode::Opaque, InkBlend::Normal).type());
        QCOMPARE(t, TranslucentInkMaterial(InkMode::Pencil, InkBlend::Normal).type());
    }

    void bench_TranslucentInkMaterial_createShader()
    {
        const TranslucentInkMaterial m(InkMode::Opaque, InkBlend::DestinationOut);
        std::unique_ptr<QSGMaterialShader> shader;
        QBENCHMARK {
            shader.reset(m.createShader(QSGRendererInterface::RenderMode2D));
        }
        QVERIFY(shader != nullptr);
    }

    void bench_TranslucentInkMaterial_compare()
    {
        const TranslucentInkMaterial a(InkMode::Opaque, InkBlend::Normal);
        const TranslucentInkMaterial b(InkMode::Opaque, InkBlend::Multiply);
        int order = 0;
        QBENCHMARK {
            order = a.compare(&b);
        }
        QVERIFY(order < 0);
        QVERIFY(b.compare(&a) > 0);
    }

    void bench_TranslucentInkMaterial_mode()
    {
        const TranslucentInkMaterial m(InkMode::Brush, InkBlend::Normal);
        InkMode mode = InkMode::Opaque;
        QBENCHMARK {
            mode = m.mode();
        }
        QCOMPARE(mode, InkMode::Brush);
    }

    void bench_TranslucentInkMaterial_blend()
    {
        const TranslucentInkMaterial m(InkMode::Opaque, InkBlend::DestinationOut);
        InkBlend blend = InkBlend::Normal;
        QBENCHMARK {
            blend = m.blend();
        }
        QCOMPARE(blend, InkBlend::DestinationOut);
    }

    void bench_HighlightMaterial_constructor()
    {
        bool multiply = false;
        QBENCHMARK {
            HighlightMaterial m(true);
            multiply = m.multiply();
        }
        QVERIFY(multiply);
    }

    void bench_HighlightMaterial_type()
    {
        const HighlightMaterial a(true);
        QSGMaterialType *t = nullptr;
        QBENCHMARK {
            t = a.type();
        }
        QVERIFY(t != HighlightMaterial(false).type());
    }

    void bench_HighlightMaterial_createShader()
    {
        const HighlightMaterial m(false);
        std::unique_ptr<QSGMaterialShader> shader;
        QBENCHMARK {
            shader.reset(m.createShader(QSGRendererInterface::RenderMode2D));
        }
        QVERIFY(shader != nullptr);
    }

    void bench_HighlightMaterial_compare()
    {
        const HighlightMaterial a(false);
        const HighlightMaterial b(true);
        int order = 0;
        QBENCHMARK {
            order = a.compare(&b);
        }
        QVERIFY(order < 0);
    }

    void bench_HighlightMaterial_multiply()
    {
        const HighlightMaterial m(false);
        bool multiply = true;
        QBENCHMARK {
            multiply = m.multiply();
        }
        QVERIFY(!multiply);
    }

    void bench_InkStrokeNode_constructor()
    {
        int strokes = -1;
        QBENCHMARK {
            InkStrokeNode node;
            strokes = node.strokeCount();
        }
        QCOMPARE(strokes, 0);
    }

    void bench_InkStrokeNode_setMesh()
    {
        InkStrokeNode node;
        const QRectF bounds = inkBounds(m_stroke.v());
        QBENCHMARK {
            node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), bounds);
        }
        QCOMPARE(node.strokeCount(), 1);
        QCOMPARE(node.rect(), bounds);
    }

    void bench_InkStrokeNode_prepare()
    {
        InkStrokeNode node;
        node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), inkBounds(m_stroke.v()));
        QBENCHMARK {
            node.prepare(); // outside a frame: no command buffer, nothing to do
        }
        QCOMPARE(node.strokeCount(), 1);
    }

    void bench_InkStrokeNode_render()
    {
        InkStrokeNode node;
        node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), inkBounds(m_stroke.v()));
        const NoState state;
        QBENCHMARK {
            node.render(&state); // no GPU resources yet: returns at once
        }
        QCOMPARE(node.strokeCount(), 1);
    }

    void bench_InkStrokeNode_releaseResources()
    {
        InkStrokeNode node;
        node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), inkBounds(m_stroke.v()));
        QBENCHMARK {
            node.releaseResources();
        }
        QCOMPARE(node.strokeCount(), 1); // the copied mesh stays for the next prepare
    }

    void bench_InkStrokeNode_changedStates()
    {
        const InkStrokeNode node;
        QSGRenderNode::StateFlags states;
        QBENCHMARK {
            states = node.changedStates();
        }
        QVERIFY(states.testFlag(QSGRenderNode::StencilState));
        QVERIFY(states.testFlag(QSGRenderNode::BlendState));
        QVERIFY(states.testFlag(QSGRenderNode::ScissorState));
    }

    void bench_InkStrokeNode_flags()
    {
        const InkStrokeNode node;
        QSGRenderNode::RenderingFlags flags;
        QBENCHMARK {
            flags = node.flags();
        }
        QCOMPARE(flags, QSGRenderNode::RenderingFlags(QSGRenderNode::BoundedRectRendering));
    }

    void bench_InkStrokeNode_rect()
    {
        InkStrokeNode node;
        node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), QRectF(1, 2, 3, 4));
        QRectF rect;
        QBENCHMARK {
            rect = node.rect();
        }
        QCOMPARE(rect, QRectF(1, 2, 3, 4));
    }

    void bench_InkStrokeNode_strokeCount()
    {
        InkStrokeNode node;
        node.setMesh(m_stroke.v(), m_stroke.i(), m_stroke.s(), inkBounds(m_stroke.v()));
        int strokes = 0;
        QBENCHMARK {
            strokes = node.strokeCount();
        }
        QCOMPARE(strokes, 1);
    }

    void bench_InkLayerNode_constructor()
    {
        int meshes = -1;
        QBENCHMARK {
            InkLayerNode node;
            meshes = node.meshCount();
        }
        QCOMPARE(meshes, 0);
    }

    void bench_InkLayerNode_addMesh()
    {
        int meshes = 0;
        QBENCHMARK {
            InkLayerNode node;
            node.addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal,
                m_stroke.v(), m_stroke.i());
            node.addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal,
                m_stroke.v(), m_stroke.i());
            meshes = node.meshCount();
        }
        QCOMPARE(meshes, 2);
    }

    void bench_InkLayerNode_prepare()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        QBENCHMARK {
            node.prepare(); // outside a frame: nothing to do
        }
        QCOMPARE(node.meshCount(), 1);
    }

    void bench_InkLayerNode_render()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        const NoState state;
        QBENCHMARK {
            node.render(&state);
        }
        QCOMPARE(node.meshCount(), 1);
    }

    void bench_InkLayerNode_releaseResources()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        QBENCHMARK {
            node.releaseResources();
        }
        QCOMPARE(node.eraserCount(), 1);
    }

    void bench_InkLayerNode_changedStates()
    {
        const InkLayerNode node;
        QSGRenderNode::StateFlags states;
        QBENCHMARK {
            states = node.changedStates();
        }
        QVERIFY(states.testFlag(QSGRenderNode::StencilState));
    }

    void bench_InkLayerNode_flags()
    {
        const InkLayerNode node;
        QSGRenderNode::RenderingFlags flags;
        QBENCHMARK {
            flags = node.flags();
        }
        QCOMPARE(flags, QSGRenderNode::RenderingFlags(QSGRenderNode::BoundedRectRendering));
    }

    void bench_InkLayerNode_rect()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        QRectF rect;
        QBENCHMARK {
            rect = node.rect();
        }
        QCOMPARE(rect, QRectF(QPointF(-1.5, -1.5), QPointF(2001.5, 7.5)));
    }

    void bench_InkLayerNode_meshCount()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        int meshes = 0;
        QBENCHMARK {
            meshes = node.meshCount();
        }
        QCOMPARE(meshes, 1);
    }

    void bench_InkLayerNode_eraserCount()
    {
        InkLayerNode node;
        node.addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal, m_stroke.v(),
            m_stroke.i());
        int erasers = 0;
        QBENCHMARK {
            erasers = node.eraserCount();
        }
        QCOMPARE(erasers, 1);
    }
};

PAPERLINE_TEST_MAIN(BenchInkMaterial)
#include "tst_inkmaterial_bench.moc"
