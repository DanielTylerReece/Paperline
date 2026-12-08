// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtGui/QImage>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGGeometryNode>
#include <QtQuick/QSGTransformNode>

#include <cmath>
#include <cstdint>
#include <functional>
#include <iterator>
#include <memory>
#include <vector>

#include "inkmaterial.h"
#include "test_main.h"

namespace {
using Pod = paperline::bridge::InkVertexPod;
constexpr std::uint32_t kFill = 4;
constexpr std::uint32_t kBlack = 0x000000FFU;

Pod vertex(QPointF p0, QPointF p1, float r0, float r1, std::uint32_t rgba, std::uint32_t corner)
{
    Pod v{};
    v.p0x = float(p0.x());
    v.p0y = float(p0.y());
    v.p1x = float(p1.x());
    v.p1y = float(p1.y());
    v.r0 = r0;
    v.r1 = r1;
    v.rgba = rgba;
    v.corner = corner;
    return v;
}

struct Mesh
{
    std::vector<Pod> vertices;
    std::vector<std::uint16_t> indices;
    std::vector<std::uint32_t> starts;

    // One capsule segment (four corners, the C5 quad); `grain` 0..255.
    void capsule(
        QPointF p0, QPointF p1, float r0, float r1, std::uint32_t rgba, std::uint32_t grain = 0)
    {
        const auto b = std::uint16_t(vertices.size());
        for (std::uint32_t c = 0; c < 4; ++c) {
            vertices.push_back(vertex(p0, p1, r0, r1, rgba, c | (grain << 8)));
        }
        indices.insert(indices.end(),
            {b, std::uint16_t(b + 1), std::uint16_t(b + 2), std::uint16_t(b + 2),
                std::uint16_t(b + 1), std::uint16_t(b + 3)});
    }
    // A polyline stroke of capsules sharing their end points.
    void stroke(const std::vector<QPointF> &points, float r, std::uint32_t rgba)
    {
        starts.push_back(std::uint32_t(indices.size()));
        for (std::size_t i = 0; i + 1 < points.size(); ++i) {
            capsule(points[i], points[i + 1], r, r, rgba);
        }
        if (points.size() == 1) {
            capsule(points[0], points[0], r, r, rgba);
        }
    }
    void fill(QPointF p, std::uint32_t rgba, std::uint32_t grain = 0)
    {
        indices.push_back(std::uint16_t(vertices.size()));
        vertices.push_back(vertex(p, p, 0, 0, rgba, kFill | (grain << 8)));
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

QSGGeometryNode *meshNode(const Mesh &mesh, QSGMaterial *material)
{
    auto *g = new QSGGeometry(inkAttributes(), int(mesh.vertices.size()), int(mesh.indices.size()),
        QSGGeometry::UnsignedShortType);
    g->setDrawingMode(QSGGeometry::DrawTriangles);
    std::memcpy(g->vertexData(), mesh.vertices.data(), mesh.vertices.size() * sizeof(Pod));
    std::memcpy(g->indexData(), mesh.indices.data(), mesh.indices.size() * sizeof(std::uint16_t));
    auto *node = new QSGGeometryNode;
    node->setGeometry(g);
    node->setMaterial(material);
    node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
    return node;
}

InkStrokeNode *strokeNode(const Mesh &mesh)
{
    auto *node = new InkStrokeNode;
    node->setMesh(mesh.v(), mesh.i(), mesh.s(), inkBounds(mesh.v()));
    return node;
}

// A highlight rectangle in ColoredPoint2D triangles.
QSGGeometryNode *rectNode(QRectF r, QColor c, bool multiply)
{
    auto *g = new QSGGeometry(QSGGeometry::defaultAttributes_ColoredPoint2D(), 6);
    g->setDrawingMode(QSGGeometry::DrawTriangles);
    auto *v = g->vertexDataAsColoredPoint2D();
    const auto set = [&](int k, QPointF p) {
        v[k].set(float(p.x()), float(p.y()), uchar(c.red()), uchar(c.green()), uchar(c.blue()),
            uchar(c.alpha()));
    };
    set(0, r.topLeft());
    set(1, r.topRight());
    set(2, r.bottomLeft());
    set(3, r.bottomLeft());
    set(4, r.topRight());
    set(5, r.bottomRight());
    auto *node = new QSGGeometryNode;
    node->setGeometry(g);
    node->setMaterial(new HighlightMaterial(multiply));
    node->setFlags(QSGNode::OwnsGeometry | QSGNode::OwnsMaterial);
    return node;
}

// Draws the nodes `build` makes (on the render thread), translated to `origin`, at zoom 1.
class NodeItem : public QQuickItem
{
public:
    std::function<void(QSGNode *)> build;
    QPointF origin;
    NodeItem()
    {
        setFlag(ItemHasContents, true);
    }

protected:
    QSGNode *updatePaintNode(QSGNode *old, UpdatePaintNodeData *) override
    {
        if (old != nullptr) {
            return old;
        }
        auto *root = new QSGTransformNode;
        QMatrix4x4 m;
        m.translate(float(origin.x()), float(origin.y()));
        root->setMatrix(m);
        build(root);
        return root;
    }
};

// A white window of 400 × 300 with the item (and optional QML on top), grabbed once shown.
struct Scene
{
    QQuickWindow window;
    NodeItem item;
    QQmlEngine engine;
    std::unique_ptr<QQuickItem> overlay;
    QImage image;
    qreal dpr = 1;

    bool show(QPointF origin, std::function<void(QSGNode *)> build, const QByteArray &qml = {})
    {
        window.setColor(Qt::white);
        window.resize(400, 300);
        item.origin = origin;
        item.build = std::move(build);
        item.setSize(QSizeF(400, 300));
        item.setParentItem(window.contentItem());
        if (!qml.isEmpty()) {
            QQmlComponent component(&engine);
            component.setData(qml, QUrl());
            overlay.reset(qobject_cast<QQuickItem *>(component.create()));
            if (!overlay) {
                qWarning("%s", qPrintable(component.errorString()));
                return false;
            }
            overlay->setParentItem(window.contentItem());
        }
        window.show();
        if (!QTest::qWaitForWindowExposed(&window)) {
            return false;
        }
        image = window.grabWindow();
        dpr = image.devicePixelRatio();
        return !image.isNull();
    }
    // The pixel at logical point p.
    QColor at(QPointF p) const
    {
        return image.pixelColor(int(std::floor(p.x() * dpr)), int(std::floor(p.y() * dpr)));
    }
    int gray(QPointF p) const
    {
        return qGray(at(p).rgb());
    }
};

QString where(QPointF p, int value)
{
    return QStringLiteral("(%1, %2) = %3").arg(p.x()).arg(p.y()).arg(value);
}
} // namespace

class TestInkMaterial : public QObject
{
    Q_OBJECT

private slots:
    void initTestCase()
    {
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
    }

    void a_capsule_has_its_radius()
    {
        Mesh mesh;
        mesh.capsule({-100, 0}, {100, 0}, 10, 10, kBlack);
        Scene scene;
        const QPointF o(200.5, 150.5); // the axis on pixel centres
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(meshNode(mesh, new InkMaterial)); }));
        for (const qreal side : {-1.0, 1.0}) {
            QVERIFY2(scene.gray(o + QPointF(0, 9 * side)) < 64,
                qPrintable(where(o, scene.gray(o + QPointF(0, 9 * side)))));
            QVERIFY(scene.gray(o + QPointF(0, 11 * side)) > 240);
            QVERIFY(scene.gray(o + QPointF(109 * side, 0)) < 64); // the round cap
            QVERIFY(scene.gray(o + QPointF(111 * side, 0)) > 240);
        }
    }

    void antialiasing_is_one_device_pixel_wide()
    {
        // pxPerUnit comes from the viewport in device pixels: the edge's ramp is one device pixel
        // wide at any devicePixelRatio (run once with QT_SCALE_FACTOR=2 to see it hold there;
        // a viewport read in logical pixels would make it two device pixels wide at 2).
        Mesh mesh;
        mesh.capsule({-100, 0}, {100, 0}, 10, 10, kBlack);
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(meshNode(mesh, new InkMaterial)); }));
        const int axis = int(std::floor(o.y() * scene.dpr));
        int ramp = 0;
        for (int y = axis; y < axis + int(30 * scene.dpr); ++y) {
            const int g = qGray(scene.image.pixel(int(o.x() * scene.dpr), y));
            ramp += g > 16 && g < 239 ? 1 : 0;
        }
        QVERIFY2(ramp <= 1,
            qPrintable(QStringLiteral("%1 ramp pixels at dpr %2").arg(ramp).arg(scene.dpr)));
    }

    void a_tapered_capsule_narrows()
    {
        Mesh mesh;
        mesh.capsule({-100, 0}, {100, 0}, 4, 12, kBlack);
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(meshNode(mesh, new InkMaterial)); }));
        const auto thickness = [&](qreal x) {
            int dark = 0;
            for (int dy = -40; dy <= 40; ++dy) {
                dark += scene.gray(o + QPointF(x, dy)) < 128 ? 1 : 0;
            }
            return dark;
        };
        const int near0 = thickness(-90);
        const int near1 = thickness(90);
        QVERIFY2(near1 - near0 >= 12, qPrintable(QStringLiteral("%1 vs %2").arg(near0).arg(near1)));
    }

    void colour_bytes_are_unpacked_as_rrggbbaa()
    {
        Mesh mesh;
        mesh.capsule({-50, 0}, {50, 0}, 20, 20, 0xFF0000FFU);
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(meshNode(mesh, new InkMaterial)); }));
        const QColor c = scene.at(o);
        QVERIFY2(c.red() > 230 && c.green() < 25 && c.blue() < 25, qPrintable(c.name()));
    }

    void fill_vertices_draw_an_exact_triangle()
    {
        Mesh mesh;
        mesh.fill({0, 0}, kBlack);
        mesh.fill({100, 0}, kBlack);
        mesh.fill({0, 100}, kBlack);
        Scene scene;
        const QPointF o(50, 50);
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(meshNode(mesh, new InkMaterial)); }));
        QVERIFY(scene.gray(o + QPointF(20.5, 20.5)) < 16);
        QVERIFY(scene.gray(o + QPointF(48.5, 48.5)) < 16); // just inside the hypotenuse
        QVERIFY(scene.gray(o + QPointF(52.5, 52.5)) > 240);
        QVERIFY(scene.gray(o + QPointF(80.5, 80.5)) > 240);
    }

    void multiply_darkens_without_hiding()
    {
        Mesh line;
        line.capsule({-100, 0}, {100, 0}, 5, 5, kBlack);
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            root->appendChildNode(meshNode(line, new InkMaterial));
            root->appendChildNode(
                rectNode(QRectF(-100, -30, 200, 60), QColor(255, 255, 0, 77), true));
        }));
        QVERIFY2(scene.gray(o) < 40, "the line stays black under the highlight");
        const QColor paper = scene.at(o + QPointF(0, -20));
        QVERIFY2(paper.red() > 245 && paper.green() > 245 && std::abs(paper.blue() - 178) <= 4,
            qPrintable(paper.name()));
        const QColor outside = scene.at(o + QPointF(0, -60));
        QCOMPARE(outside, QColor(Qt::white));
    }

    void source_over_blends_premultiplied_colour()
    {
        Mesh line;
        line.capsule({-100, 0}, {100, 0}, 20, 20, kBlack);
        Mesh over;
        over.capsule({0, -60}, {0, 60}, 10, 10, 0xFFFFFFFFU);
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            root->appendChildNode(meshNode(line, new InkMaterial));
            // Source over with a 0.5 alpha green.
            root->appendChildNode(rectNode(QRectF(-90, -5, 20, 10), QColor(0, 255, 0, 128), false));
            root->appendChildNode(
                meshNode(over, new TranslucentInkMaterial(InkMode::Opaque, InkBlend::Normal)));
        }));
        const QColor green = scene.at(o + QPointF(-80, 0));
        QVERIFY2(std::abs(green.green() - 128) <= 4 && green.red() < 8, qPrintable(green.name()));
        QVERIFY2(scene.gray(o) > 245, "white translucent ink paints over");
    }

    void grain_varies_but_stays_bounded()
    {
        Mesh mesh;
        mesh.capsule({-150, 0}, {150, 0}, 60, 60, 0x000000CCU, 255); // alpha 0.8, full grain
        Scene scene;
        const QPointF o(200.5, 150.5);
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            root->appendChildNode(meshNode(mesh, new InkMaterial(InkMode::Pencil)));
        }));
        int lo = 255;
        int hi = 0;
        for (int y = -40; y <= 40; y += 3) {
            for (int x = -120; x <= 120; x += 3) {
                const int g = scene.gray(o + QPointF(x, y));
                lo = std::min(lo, g);
                hi = std::max(hi, g);
            }
        }
        // grey = 255 × (1 − 0.8 × grain), grain in 0..1: never darker than the colour's alpha.
        QVERIFY2(lo >= 50, qPrintable(QString::number(lo)));
        QVERIFY2(hi - lo > 20, qPrintable(QStringLiteral("%1..%2").arg(lo).arg(hi)));
    }

    void grain_matches_the_pinned_lattice()
    {
        // pl-render's vector/grain.rs pins h(i, j) × 65535 for seven cells
        // (the_lattice_is_pinned_for_the_shader_port). At page point (2i, 2j) the noise is exactly
        // h(i, j), so a black fill with full grain leaves grey = 255 × h there. Each cell's fill
        // sits under its own translation that puts that page point on a device pixel centre, at any
        // devicePixelRatio whose double is whole (1, 1.5, 2, ...). The seventh cell is the next
        // test.
        struct Cell
        {
            int i, j, h;
        };
        const Cell cells[] = {{0, 0, 12046}, {1, 0, 27954}, {0, 1, 17697}, {-1, -1, 60858},
            {2, 3, 9663}, {1000, -1000, 1273}};
        Scene scene;
        const qreal d = scene.window.effectiveDevicePixelRatio();
        QVERIFY2(std::abs(2 * d - std::round(2 * d)) < 1e-9, qPrintable(QString::number(d)));
        const int k0 = int(std::floor(20 * d));
        const qreal origin = (k0 + 0.5) / d; // a device pixel centre
        const auto screen = [](int c) { return QPointF(40.0 * (c + 1), 40.0); };
        QVERIFY(scene.show(QPointF(origin, origin), [&](QSGNode *root) {
            for (int c = 0; c < int(std::size(cells)); ++c) {
                const QPointF p(2 * cells[c].i, 2 * cells[c].j);
                Mesh mesh;
                for (const QPointF corner : {QPointF(-10, -10), QPointF(10, -10), QPointF(-10, 10),
                         QPointF(-10, 10), QPointF(10, -10), QPointF(10, 10)}) {
                    mesh.fill(p + corner, kBlack, 255);
                }
                auto *place = new QSGTransformNode;
                QMatrix4x4 m;
                const QPointF shift = screen(c) - p;
                m.translate(float(shift.x()), float(shift.y()));
                place->setMatrix(m);
                place->appendChildNode(meshNode(mesh, new InkMaterial(InkMode::Pencil)));
                root->appendChildNode(place);
            }
        }));
        QCOMPARE(scene.dpr, d);
        for (int c = 0; c < int(std::size(cells)); ++c) {
            const QPointF s = screen(c) * d;
            const int got = qGray(
                scene.image.pixel(k0 + int(std::lround(s.x())), k0 + int(std::lround(s.y()))));
            const int expected = int(std::lround(cells[c].h / 65535.0 * 255.0));
            QVERIFY2(std::abs(got - expected) <= 3,
                qPrintable(QStringLiteral("h(%1, %2) at dpr %3: %4, expected %5")
                        .arg(cells[c].i)
                        .arg(cells[c].j)
                        .arg(d)
                        .arg(got)
                        .arg(expected)));
        }
    }

    void grain_saturates_far_out_as_rust_does()
    {
        // The seventh pinned cell, h(i32::MAX, i32::MIN) = 13102: every point with x / 2 >= 2^31
        // and y / 2 < -2^31 floors onto it (Rust's `as i32` saturates, so does the shader) with no
        // fraction left in f32, so a fill far out there shows that one value everywhere. A disc of
        // radius 1e9 around (1.5 × 2^32, −1.5 × 2^32) covers the window whatever the rounding.
        const double far = 1.5 * 4294967296.0;
        Mesh mesh;
        mesh.capsule({far, -far}, {far, -far}, 1.0e9F, 1.0e9F, kBlack, 255);
        Scene scene;
        QVERIFY(scene.show(QPointF(0, 0), [&](QSGNode *root) {
            auto *place = new QSGTransformNode;
            QMatrix4x4 m;
            m.translate(float(200.0 - far), float(150.0 + far));
            place->setMatrix(m);
            place->appendChildNode(meshNode(mesh, new InkMaterial(InkMode::Pencil)));
            root->appendChildNode(place);
        }));
        const int expected = int(std::lround(13102 / 65535.0 * 255.0));
        for (const QPointF p : {QPointF(20, 20), QPointF(200, 150), QPointF(380, 280)}) {
            QVERIFY2(std::abs(scene.gray(p) - expected) <= 3, qPrintable(where(p, scene.gray(p))));
        }
    }

    void mechanical_pencil_joins_do_not_double_blend()
    {
        Mesh mesh;
        const std::vector<QPointF> zigzag = {{-120, -40}, {-40, 40}, {40, -40}, {120, 40}};
        mesh.stroke(zigzag, 8, 0x000000B3U); // alpha 0.7
        const QPointF o(200.5, 150.5);
        const QPointF join = o + zigzag[1];
        const QPointF mid = o + (zigzag[0] + zigzag[1]) / 2.0;
        Scene stencil;
        QVERIFY(stencil.show(o, [&](QSGNode *root) { root->appendChildNode(strokeNode(mesh)); }));
        const int joinGray = stencil.gray(join);
        const int midGray = stencil.gray(mid);
        QVERIFY2(std::abs(joinGray - midGray) <= 3,
            qPrintable(QStringLiteral("join %1, mid %2").arg(joinGray).arg(midGray)));
        QVERIFY2(std::abs(midGray - 76) <= 4, qPrintable(QString::number(midGray)));
        // The same mesh as one plain geometry node blends twice at the join: the test can fail.
        Scene plain;
        QVERIFY(plain.show(o, [&](QSGNode *root) {
            root->appendChildNode(meshNode(mesh, new InkMaterial(InkMode::Pencil)));
        }));
        QVERIFY2(plain.gray(join) < plain.gray(mid) - 20,
            qPrintable(
                QStringLiteral("join %1, mid %2").arg(plain.gray(join)).arg(plain.gray(mid))));
    }

    void separate_strokes_still_blend_over_each_other()
    {
        Mesh mesh;
        mesh.stroke({{-100, 0}, {100, 0}}, 8, 0x000000B3U);
        mesh.stroke({{0, -100}, {0, 100}}, 8, 0x000000B3U);
        const QPointF o(200.5, 150.5);
        Scene scene;
        QVERIFY(scene.show(o, [&](QSGNode *root) { root->appendChildNode(strokeNode(mesh)); }));
        QVERIFY2(scene.gray(o) < scene.gray(o + QPointF(50, 0)) - 20,
            qPrintable(QStringLiteral("cross %1, single %2")
                    .arg(scene.gray(o))
                    .arg(scene.gray(o + QPointF(50, 0)))));
    }

    void many_strokes_wrap_the_stencil_reference()
    {
        // 300 strokes: the stencil reference passes 255 and the box is cleared mid-mesh.
        Mesh mesh;
        for (int k = 0; k < 300; ++k) {
            mesh.stroke({QPointF(-180 + (k % 20) * 18, -130 + (k / 20) * 18)}, 4, 0x000000B3U);
        }
        QCOMPARE(int(mesh.starts.size()), 300);
        const QPointF o(200.5, 150.5);
        Scene scene;
        InkStrokeNode *node = nullptr;
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            node = strokeNode(mesh);
            root->appendChildNode(node);
        }));
        QCOMPARE(node->strokeCount(), 300);
        for (int k = 0; k < 300; ++k) {
            const QPointF p = o + QPointF(-180 + (k % 20) * 18, -130 + (k / 20) * 18);
            QVERIFY2(std::abs(scene.gray(p) - 76) <= 6, qPrintable(where(p, scene.gray(p))));
            QVERIFY(scene.gray(p + QPointF(9, 9)) > 240);
        }
    }

    void an_eraser_removes_only_earlier_ink_of_its_layer()
    {
        // Ink A, then an eraser across it, then ink B across the eraser: A is erased where the
        // eraser runs, B is not, and what lies under the layer (the red "paper") stays.
        Mesh a;
        a.capsule({-150, -40}, {150, -40}, 12, 12, kBlack);
        Mesh eraser;
        eraser.capsule({0, -100}, {0, 100}, 20, 20, 0xFFFFFFFFU);
        Mesh b;
        b.capsule({-150, 40}, {150, 40}, 12, 12, 0x0000FFFFU);
        Mesh highlight;
        highlight.capsule({-150, 0}, {150, 0}, 30, 30, 0xFFFF00FFU);
        const QPointF o(200.5, 150.5);
        Scene scene;
        InkLayerNode *layer = nullptr;
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            root->appendChildNode(rectNode(QRectF(-180, -120, 360, 240), QColor(255, 0, 0), false));
            layer = new InkLayerNode;
            layer->addMesh(
                InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, a.v(), a.i());
            layer->addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal,
                eraser.v(), eraser.i());
            layer->addMesh(
                InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, b.v(), b.i());
            root->appendChildNode(layer);
        }));
        QCOMPARE(layer->meshCount(), 3);
        QCOMPARE(layer->eraserCount(), 1);
        const auto red = [&](QPointF p) {
            const QColor c = scene.at(o + p);
            return c.red() > 240 && c.green() < 16 && c.blue() < 16;
        };
        QVERIFY2(red(QPointF(0, -40)), "A is erased where the eraser runs; the paper shows");
        QVERIFY(scene.gray(o + QPointF(-100, -40)) < 16); // A elsewhere
        const QColor blue = scene.at(o + QPointF(0, 40));
        QVERIFY2(blue.blue() > 240 && blue.red() < 16, "B, drawn after the eraser, stays");
        QVERIFY(red(QPointF(0, -80))); // the eraser alone shows the paper
        QVERIFY(red(QPointF(100, 0)));
    }

    void an_eraser_layer_stays_under_upper_layers_and_overlays()
    {
        // The eraser layer (A, then an eraser across it) is followed by an upper layer's stroke
        // along the eraser's path and an overlay: both draw over the erased area as usual.
        Mesh a;
        a.capsule({-150, 0}, {150, 0}, 12, 12, kBlack);
        Mesh eraser;
        eraser.capsule({0, -100}, {0, 100}, 20, 20, 0xFFFFFFFFU);
        Mesh upper;
        upper.capsule({0, -100}, {0, 100}, 6, 6, 0x0000FFFFU);
        const QPointF o(200.5, 150.5);
        Scene scene;
        QVERIFY(scene.show(o, [&](QSGNode *root) {
            root->appendChildNode(rectNode(QRectF(-180, -120, 360, 240), QColor(255, 0, 0), false));
            auto *layer = new InkLayerNode;
            layer->addMesh(
                InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal, a.v(), a.i());
            layer->addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal,
                eraser.v(), eraser.i());
            root->appendChildNode(layer);
            root->appendChildNode(meshNode(upper, new InkMaterial));
            root->appendChildNode(rectNode(QRectF(-10, -40, 20, 10), QColor(0, 255, 0), false));
        }));
        const QColor blue = scene.at(o);
        QVERIFY2(
            blue.blue() > 240 && blue.red() < 16, "the upper layer draws over the erased area");
        const QColor paper = scene.at(o + QPointF(15, 0));
        QVERIFY2(paper.red() > 240 && paper.green() < 16 && paper.blue() < 16,
            "A is erased beside the upper stroke: the paper shows");
        const QColor overlay = scene.at(o + QPointF(0, -35));
        QVERIFY2(overlay.green() > 240 && overlay.red() < 16 && overlay.blue() < 16,
            "the overlay draws over the eraser layer and the upper stroke");
        QVERIFY(scene.gray(o + QPointF(-100, 0)) < 16); // A outside the eraser
    }

    void an_eraser_layer_draws_every_kind_and_leaves_the_stencil_clean()
    {
        Mesh capsule;
        capsule.capsule({-150, -60}, {150, -60}, 10, 10, kBlack);
        Mesh fill; // a translucent outline: fill vertices, a 0.3 yellow multiplied
        fill.fill({-150, 0}, 0xFFFF004DU);
        fill.fill({150, 0}, 0xFFFF004DU);
        fill.fill({-150, 40}, 0xFFFF004DU);
        Mesh eraser;
        eraser.capsule({120, -100}, {120, 100}, 10, 10, 0xFFFFFFFFU);
        const QPointF o(200.5, 150.5);
        Scene scene;
        QVERIFY(scene.show(
            o,
            [&](QSGNode *root) {
                auto *layer = new InkLayerNode;
                layer->addMesh(InkLayerNode::Kind::Capsule, InkMode::Opaque, InkBlend::Normal,
                    capsule.v(), capsule.i());
                layer->addMesh(InkLayerNode::Kind::Translucent, InkMode::Opaque, InkBlend::Multiply,
                    fill.v(), fill.i());
                layer->addMesh(InkLayerNode::Kind::Eraser, InkMode::Opaque, InkBlend::Normal,
                    eraser.v(), eraser.i());
                root->appendChildNode(layer);
            },
            "import QtQuick\nItem { x: 150; y: 100; width: 100; height: 100; rotation: 30; clip: "
            "true\n"
            "  Rectangle { x: -50; y: -50; width: 200; height: 200; color: \"#00ff00\" } }"));
        QVERIFY(scene.gray(o + QPointF(-100, -60)) < 16); // the capsule
        QVERIFY(scene.gray(o + QPointF(120, -60)) > 240); // erased
        const QColor multiplied = scene.at(o + QPointF(-140, 10));
        QVERIFY2(multiplied.red() > 245 && std::abs(multiplied.blue() - 178) <= 6,
            qPrintable(multiplied.name()));
        const QColor clipped = scene.at(QPointF(200, 150));
        QVERIFY2(clipped.green() > 240 && clipped.red() < 16, qPrintable(clipped.name()));
    }

    void the_stencil_is_clean_afterwards()
    {
        Mesh mesh;
        mesh.stroke({{-150, -100}, {150, 100}}, 60, 0x000000B3U);
        const QPointF o(200.5, 150.5);
        Scene scene;
        // A rotated, clipping item drawn after the stroke: Qt clips it with the stencil buffer.
        QVERIFY(scene.show(
            o, [&](QSGNode *root) { root->appendChildNode(strokeNode(mesh)); },
            "import QtQuick\nItem { x: 150; y: 100; width: 100; height: 100; rotation: 30; clip: "
            "true\n"
            "  Rectangle { x: -50; y: -50; width: 200; height: 200; color: \"#00ff00\" } }"));
        const QPointF centre(200, 150);
        for (const QPointF d :
            {QPointF(0, 0), QPointF(30, 0), QPointF(-30, 0), QPointF(0, 30), QPointF(0, -30)}) {
            const QColor c = scene.at(centre + d);
            QVERIFY2(c.green() > 240 && c.red() < 16 && c.blue() < 16, qPrintable(c.name()));
        }
        // Outside the rotated square the clip holds: no green at the item's unrotated corner.
        QVERIFY(
            scene.at(QPointF(152, 102)).green() < 250 || scene.at(QPointF(152, 102)).red() > 16);
    }
};

PAPERLINE_GPU_TEST_MAIN(TestInkMaterial)
#include "tst_inkmaterial.moc"
