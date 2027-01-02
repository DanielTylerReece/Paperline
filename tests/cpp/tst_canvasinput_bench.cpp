// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QLineF>
#include <QtCore/QUrl>
#include <QtGui/QPointingDevice>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>
#include <QtTest/QTest>

#include <array>
#include <climits>
#include <cmath>
#include <memory>

#include "canvasinput.h"
#include "pagecanvas.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "seam_documents.h"
#include "test_main.h"
#include "textlayout.h"

// One QBENCHMARK slot per public method of CanvasInput (spec §16.1), each event handler with a
// synthetic event of its kind on a canvas bound to the seam PDF, and PageCanvas::ensureVisible
// (E13). Each slot also asserts that the measured code produced its expected result, so a
// benchmark cannot pass on a no-op.
namespace {
// The dense-text PDF a seam library adds with the seed bit kWithDenseText (E13 review M10;
// crates/pl_bridge/src/app_core/seams.rs pins both): one page of 260 lines of 1,000 characters,
// just under CA46's 262,144 characters per page.
constexpr quint64 kWithDenseText = quint64(1) << 60;
const char *const kSeamDense = "73f77caf-2489-4acd-9457-7d9d50f37210";
constexpr qreal kUnitsPerPt = 226.0 / 72.0;

class InputCanvas : public PageCanvas
{
public:
    using PageCanvas::backend;
    using PageCanvas::input;
};

paperline::bridge::TextBlockDesc typedBlock()
{
    paperline::bridge::TextBlockDesc b;
    b.present = true;
    b.x = -468.0f;
    b.y = 200.0f;
    b.width = 936.0f;
    for (const char *text : {"A first paragraph of typed text, long enough to wrap onto a second "
                             "line at the tablet's default width of 936 page units.",
             "\nA second paragraph\twith a tab.", "\nThe third."}) {
        paperline::bridge::ParagraphDesc p;
        p.style = 3;
        paperline::bridge::RunDesc r;
        r.text = rust::String(text);
        p.runs.push_back(std::move(r));
        b.paragraphs.push_back(std::move(p));
    }
    return b;
}
} // namespace

class BenchCanvasInput : public QObject
{
    Q_OBJECT

    QQuickWindow m_window;
    // Declared after the window, so destroyed before it: a visual parent does not own an item (the
    // window's content item only un-parents its children when it goes). cleanupTestCase deletes
    // it first.
    std::unique_ptr<InputCanvas> m_canvas;
    // QTest::createTouchDevice's caller owns the device: one for the class, deleted in
    // cleanupTestCase.
    std::unique_ptr<QPointingDevice> m_touchScreen;
    TextLayoutEngine m_layout;

    CanvasInput *input() const
    {
        return m_canvas->input();
    }

    QPointF item(qreal xPt, qreal yPt) const
    {
        const auto g = m_canvas->backend()->page_geometry(0);
        return m_canvas->pageToItem(
            QPointF(xPt * kUnitsPerPt - qreal(g.width) / 2.0, yPt * kUnitsPerPt));
    }

    bool send(QEvent::Type type, QPointF at, Qt::MouseButton button, Qt::MouseButtons buttons)
    {
        QMouseEvent e(type, at, m_canvas->mapToScene(at), m_canvas->mapToGlobal(at), button,
            buttons, Qt::NoModifier);
        switch (type) {
        case QEvent::MouseButtonPress:
            return input()->press(&e);
        case QEvent::MouseMove:
            return input()->move(&e);
        default:
            return input()->release(&e);
        }
    }

    // A selection over the seam text, as a drag makes it.
    bool select()
    {
        const QPointF a = item(49, 66);
        const QPointF b = item(150, 66);
        return send(QEvent::MouseButtonPress, a, Qt::LeftButton, Qt::LeftButton)
            && send(QEvent::MouseMove, b, Qt::NoButton, Qt::LeftButton)
            && send(QEvent::MouseButtonRelease, b, Qt::LeftButton, Qt::NoButton)
            && input()->hasSelection();
    }

private slots:
    void initTestCase()
    {
        QVERIFY(paperline::bridge::seam_library(9 | kWithDenseText, 1, 1, 0, 0));
        const quint64 pdf = paperline::bridge::seam_session(kSeamPdf9);
        QVERIFY(pdf != 0);
        m_touchScreen.reset(QTest::createTouchDevice());
        m_window.resize(800, 600);
        m_canvas = std::make_unique<InputCanvas>();
        m_canvas->setParentItem(m_window.contentItem());
        m_canvas->setSize(QSizeF(800, 600));
        m_canvas->setSessionId(pdf);
        m_window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&m_window));
        // The seam text and links of page 1 arrived.
        QTRY_VERIFY_WITH_TIMEOUT(m_canvas->backend()->page_geometry(0).valid, 10000);
        const QPointF text = m_canvas->itemToPage(item(49, 66));
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->text_hit(0, float(text.x()), float(text.y())) >= 0, 10000);
        const QPointF link = m_canvas->itemToPage(item(174, 110));
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(link.x()), float(link.y())).kind == 2, 10000);
        m_layout.layout(typedBlock());
        QCOMPARE(m_layout.layouts().size(), std::size_t(3));
    }

    void cleanupTestCase()
    {
        // The canvas while its window is still up (as tst_canvasinput's cleanup() does), then the
        // touch screen.
        m_canvas.reset();
        m_touchScreen.reset();
    }

    void bench_wheel()
    {
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300)); // the view inside the page: no edge flip
        const QPointF start = m_canvas->center();
        bool consumed = true;
        bool down = false;
        QBENCHMARK {
            down = !down;
            QWheelEvent e(QPointF(400, 300), m_canvas->mapToGlobal(QPointF(400, 300)), {},
                QPoint(0, down ? -120 : 120), Qt::NoButton, Qt::NoModifier, Qt::NoScrollPhase,
                false);
            consumed = input()->wheel(&e) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(QLineF(m_canvas->center(), start).length() <= 60.0 / m_canvas->zoom() + 1e-6);
        QCOMPARE(m_canvas->page(), 0);
        QTRY_VERIFY(!m_canvas->gestureActive());
        m_canvas->fit(QStringLiteral("page"));
    }

    void bench_press()
    {
        // A press on text (text_hit, the character's box, link_at); cancel() resets it for the
        // next iteration.
        const QPointF at = item(60, 66);
        bool consumed = true;
        QBENCHMARK {
            consumed
                = send(QEvent::MouseButtonPress, at, Qt::LeftButton, Qt::LeftButton) && consumed;
            input()->cancel();
        }
        QVERIFY(consumed);
        QVERIFY(!input()->hasSelection());
    }

    void bench_move()
    {
        // The head of a text selection moving between two characters (text_hit, selection quads).
        QVERIFY(send(QEvent::MouseButtonPress, item(49, 66), Qt::LeftButton, Qt::LeftButton));
        const QPointF a = item(100, 66);
        const QPointF b = item(150, 66);
        bool flip = false;
        bool consumed = true;
        QBENCHMARK {
            flip = !flip;
            consumed
                = send(QEvent::MouseMove, flip ? a : b, Qt::NoButton, Qt::LeftButton) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(input()->hasSelection());
        QVERIFY(send(QEvent::MouseButtonRelease, b, Qt::LeftButton, Qt::NoButton));
        input()->clearSelection();
    }

    void bench_release()
    {
        // A click on paper away from text and links (press first, outside the measurement).
        const QPointF at = item(300, 400);
        bool consumed = true;
        QBENCHMARK {
            send(QEvent::MouseButtonPress, at, Qt::LeftButton, Qt::LeftButton);
            consumed
                = send(QEvent::MouseButtonRelease, at, Qt::LeftButton, Qt::NoButton) && consumed;
        }
        QVERIFY(consumed);
        QCOMPARE(m_canvas->page(), 0);
    }

    void bench_hover()
    {
        QSignalSpy hovered(m_canvas.get(), &PageCanvas::linkHovered);
        const QPointF link = item(174, 110);
        const QPointF paper = item(300, 400);
        bool on = false;
        bool consumed = true;
        QBENCHMARK {
            on = !on;
            QHoverEvent e(QEvent::HoverMove, on ? link : paper, m_canvas->mapToGlobal(link),
                on ? paper : link);
            consumed = input()->hover(&e) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(!hovered.isEmpty());
        QCOMPARE(hovered.last().at(0).toString(),
            on ? QStringLiteral("https://example.org/paperline") : QString());
        QHoverEvent leave(QEvent::HoverLeave, paper, m_canvas->mapToGlobal(paper), paper);
        input()->hover(&leave);
    }

    void bench_key()
    {
        // Down and Up scroll 64 px (the navigation lookup runs for each first).
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        const QPointF start = m_canvas->center();
        bool down = false;
        bool consumed = true;
        QBENCHMARK {
            down = !down;
            QKeyEvent e(QEvent::KeyPress, down ? Qt::Key_Down : Qt::Key_Up, Qt::NoModifier);
            consumed = input()->key(&e) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(QLineF(m_canvas->center(), start).length() <= 64.0 / m_canvas->zoom() + 1e-6);
        m_canvas->fit(QStringLiteral("page"));
    }

    void bench_nativeGesture()
    {
        const qreal zoom = m_canvas->zoom();
        const QPointF p(400, 300);
        bool in = false;
        bool consumed = true;
        QBENCHMARK {
            in = !in;
            QNativeGestureEvent e(Qt::ZoomNativeGesture, QPointingDevice::primaryPointingDevice(),
                2, p, p, m_canvas->mapToGlobal(p), in ? 0.25 : -0.2, QPointF(), 0);
            consumed = input()->nativeGesture(&e) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), in ? zoom * 1.25 : zoom));
        m_canvas->fit(QStringLiteral("page"));
    }

    void bench_touch()
    {
        // A two-finger pinch step (the first event starts it, outside the measurement).
        const QPointingDevice *screen = m_touchScreen.get();
        const auto points = [](qreal half) {
            QList<QEventPoint> p;
            p.append(QEventPoint(0, QEventPoint::State::Updated, QPointF(400 - half, 300),
                QPointF(400 - half, 300)));
            p.append(QEventPoint(1, QEventPoint::State::Updated, QPointF(400 + half, 300),
                QPointF(400 + half, 300)));
            return p;
        };
        QTouchEvent start(QEvent::TouchBegin, screen, Qt::NoModifier, points(100));
        QVERIFY(input()->touch(&start));
        const qreal zoom = m_canvas->zoom();
        bool wide = false;
        bool consumed = true;
        QBENCHMARK {
            wide = !wide;
            QTouchEvent e(QEvent::TouchUpdate, screen, Qt::NoModifier, points(wide ? 125 : 100));
            consumed = input()->touch(&e) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), wide ? zoom * 1.25 : zoom));
        QVERIFY(m_canvas->gestureActive());
        QTouchEvent end(QEvent::TouchEnd, screen, Qt::NoModifier, QList<QEventPoint>());
        QVERIFY(input()->touch(&end));
        QVERIFY(!m_canvas->gestureActive());
        m_canvas->fit(QStringLiteral("page"));
    }

    void bench_cancel()
    {
        // Ends a middle-button pan (each iteration presses the middle button first).
        const QPointF at(400, 300);
        QBENCHMARK {
            send(QEvent::MouseButtonPress, at, Qt::MiddleButton, Qt::MiddleButton);
            input()->cancel();
        }
        QVERIFY(!m_canvas->gestureActive());
    }

    void bench_textLaidOut()
    {
        QVERIFY(select());
        QBENCHMARK {
            input()->textLaidOut();
        }
        // A PDF selection does not depend on the typed-text layout.
        QVERIFY(input()->hasSelection());
        input()->clearSelection();
    }

    void bench_hasSelection()
    {
        QVERIFY(select());
        bool selected = false;
        QBENCHMARK {
            selected = input()->hasSelection();
        }
        QVERIFY(selected);
        input()->clearSelection();
    }

    void bench_selectedText()
    {
        QVERIFY(select());
        QString text;
        QBENCHMARK {
            text = input()->selectedText();
        }
        QVERIFY(text.startsWith(u"Paperline"));
        input()->clearSelection();
    }

    void bench_clearSelection()
    {
        // Selecting again is part of each iteration (there is nothing to clear otherwise).
        bool selected = false;
        QBENCHMARK {
            selected = select();
            input()->clearSelection();
        }
        QVERIFY(selected);
        QVERIFY(!input()->hasSelection());
    }

    void bench_openable()
    {
        const std::array<QUrl, 10> urls = {QUrl(QStringLiteral("https://a.example")),
            QUrl(QStringLiteral("http://a.example/path?q=1")),
            QUrl(QStringLiteral("mailto:x@example.org")), QUrl(QStringLiteral("HTTPS://A.EXAMPLE")),
            QUrl(QStringLiteral("javascript:alert(1)")), QUrl(QStringLiteral("file:///etc/passwd")),
            QUrl(QStringLiteral("data:text/html,x")), QUrl(QStringLiteral("ftp://a.example")),
            QUrl(QStringLiteral("https://")), QUrl()};
        int open = 0;
        QBENCHMARK {
            open = 0;
            for (const QUrl &url : urls) {
                open += CanvasInput::openable(url) ? 1 : 0;
            }
        }
        QCOMPARE(open, 4);
    }

    void bench_openableUrl()
    {
        const QUrl mail(QStringLiteral(
            "mailto:x@example.org?attach=/a/b&subject=Hi&X-Unknown=1&body=b&cc=y@example.org"));
        QUrl open;
        QBENCHMARK {
            open = CanvasInput::openableUrl(mail);
        }
        QCOMPARE(
            open, QUrl(QStringLiteral("mailto:x@example.org?subject=Hi&body=b&cc=y@example.org")));
    }

    void bench_onCharacterBox()
    {
        const QRectF box(0, 0, 10, 20);
        const std::array<QPointF, 4> points
            = {QPointF(5, 10), QPointF(25, 10), QPointF(5, -9), QPointF(5, 40)};
        int on = 0;
        QBENCHMARK {
            on = 0;
            for (const QPointF &p : points) {
                on += CanvasInput::onCharacterBox(p, box) ? 1 : 0;
            }
        }
        QCOMPARE(on, 2);
    }

    void bench_navigationAction_chord()
    {
        // The second key of a two-chord binding, after its first (the defaults have none: the
        // lookup through the effective bindings ends in "page-next" of "Ctrl+K, N").
        auto *settings = paperline::bridge::SettingsModelBase::instance();
        QVERIFY(settings != nullptr);
        QCOMPARE(settings->setShortcut(QStringLiteral("page-next"), QStringLiteral("Ctrl+K, N")),
            QString());
        const QKeyEvent first(QEvent::KeyPress, Qt::Key_K, Qt::ControlModifier);
        const QKeyEvent second(QEvent::KeyPress, Qt::Key_N, Qt::NoModifier);
        QKeySequence chord;
        QCOMPARE(CanvasInput::navigationAction(&first, &chord), QString());
        QCOMPARE(chord.count(), 1);
        QString action;
        QBENCHMARK {
            QKeySequence pressed = chord;
            action = CanvasInput::navigationAction(&second, &pressed);
        }
        QCOMPARE(action, QStringLiteral("page-next"));
        settings->resetShortcuts();
    }

    void bench_move_near_the_text_cap()
    {
        // E13 review M10: the head of a selection over a whole page of 260,000 characters (one
        // text_hit and selection_quads over the range per move, on the GUI thread).
        const quint64 dense = paperline::bridge::seam_session(kSeamDense);
        QVERIFY(dense != 0);
        QQuickWindow window;
        window.resize(800, 600);
        // Declared after the window, so destroyed before it on every way out of the slot (which
        // runs once per benchmark pass).
        const auto canvas = std::make_unique<InputCanvas>();
        canvas->setParentItem(window.contentItem());
        canvas->setSize(QSizeF(800, 600));
        canvas->setSessionId(dense);
        window.show();
        QVERIFY(QTest::qWaitForWindowExposed(&window));
        QTRY_VERIFY_WITH_TIMEOUT(canvas->backend()->page_geometry(0).valid, 10000);
        const auto g = canvas->backend()->page_geometry(0);
        const auto item = [&](qreal xPt, qreal yPt) {
            return canvas->pageToItem(
                QPointF(xPt * kUnitsPerPt - qreal(g.width) / 2.0, yPt * kUnitsPerPt));
        };
        // The first line's first character (1 pt text 12 pt below the top, 20 pt in), the last
        // line's end and the middle of the page.
        const QPointF first = item(20.3, 11.8);
        const QPointF last = item(560, 11.8 + 2.9 * 259);
        const QPointF middle = item(300, 11.8 + 2.9 * 130);
        const QPointF firstPage = canvas->itemToPage(first);
        QTRY_VERIFY_WITH_TIMEOUT(
            canvas->backend()->text_hit(0, float(firstPage.x()), float(firstPage.y())) >= 0, 30000);
        const auto send
            = [&](QEvent::Type type, QPointF at, Qt::MouseButton button, Qt::MouseButtons buttons) {
                  QMouseEvent e(type, at, canvas->mapToScene(at), canvas->mapToGlobal(at), button,
                      buttons, Qt::NoModifier);
                  return type == QEvent::MouseButtonPress ? canvas->input()->press(&e)
                                                          : canvas->input()->move(&e);
              };
        QVERIFY(send(QEvent::MouseButtonPress, first, Qt::LeftButton, Qt::LeftButton));
        QVERIFY(send(QEvent::MouseMove, middle, Qt::NoButton, Qt::LeftButton));
        bool whole = false;
        bool consumed = true;
        QBENCHMARK {
            whole = !whole;
            consumed = send(QEvent::MouseMove, whole ? last : middle, Qt::NoButton, Qt::LeftButton)
                && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(canvas->input()->hasSelection());
        QVERIFY(send(QEvent::MouseMove, last, Qt::NoButton, Qt::LeftButton));
        QVERIFY(canvas->input()->selectedText().size() > 250000);
        canvas->input()->cancel();
        canvas->input()->clearSelection();
    }

    void bench_navigationAction()
    {
        // The seven defaults, through the SettingsModel instance's effective bindings.
        const std::array<std::pair<int, Qt::KeyboardModifiers>, 7> keys = {{
            {Qt::Key_PageUp, Qt::NoModifier},
            {Qt::Key_PageDown, Qt::NoModifier},
            {Qt::Key_Home, Qt::NoModifier},
            {Qt::Key_End, Qt::NoModifier},
            {Qt::Key_F11, Qt::NoModifier},
            {Qt::Key_C, Qt::ControlModifier},
            {Qt::Key_Escape, Qt::NoModifier},
        }};
        QStringList actions;
        QBENCHMARK {
            actions.clear();
            for (const auto &[key, mods] : keys) {
                QKeyEvent e(QEvent::KeyPress, key, mods);
                actions.append(CanvasInput::navigationAction(&e));
            }
        }
        QCOMPARE(actions,
            QStringList({QStringLiteral("page-prev"), QStringLiteral("page-next"),
                QStringLiteral("page-first"), QStringLiteral("page-last"),
                QStringLiteral("fullscreen"), QStringLiteral("copy"),
                QStringLiteral("leave-mode")}));
    }

    void bench_typedHit()
    {
        const auto rects = m_layout.rects(1, 3, 1);
        QCOMPARE(rects.size(), std::size_t(1));
        const QPointF at = rects.front().center();
        std::optional<CanvasInput::TextPos> hit;
        QBENCHMARK {
            hit = CanvasInput::typedHit(m_layout, at, false);
        }
        QVERIFY(hit.has_value());
        QCOMPARE(hit->paragraph, 1);
        QCOMPARE(hit->offset, 3);
    }

    void bench_typedRects()
    {
        std::vector<QRectF> rects;
        QBENCHMARK {
            rects = CanvasInput::typedRects(m_layout, {0, 10}, {2, 4});
        }
        // Every line of paragraph 0 (it wraps; offset 10 is on its first line), then one line
        // each of paragraphs 1 and 2.
        QVERIFY(m_layout.layouts()[0]->lineCount() >= 2);
        QCOMPARE(rects.size(), std::size_t(m_layout.layouts()[0]->lineCount() + 2));
    }

    void bench_typedText()
    {
        QString text;
        QBENCHMARK {
            text = CanvasInput::typedText(m_layout, {2, 10}, {0, 0});
        }
        QVERIFY(text.startsWith(u"A first paragraph"));
        QVERIFY(text.contains(QStringLiteral("\nA second paragraph\twith a tab.\nThe third.")));
    }

    void bench_ensureVisible()
    {
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        const QRectF view(m_canvas->itemToPage({0, 0}), m_canvas->itemToPage({800, 600}));
        const QRectF above(view.left() + 10, view.top() - 200, 20, 20);
        const QRectF below(view.left() + 10, view.bottom() + 200, 20, 20);
        bool up = false;
        QBENCHMARK {
            up = !up;
            m_canvas->ensureVisible(up ? above : below);
        }
        const QRectF shown = up ? above : below;
        const QPointF corner = m_canvas->pageToItem(up ? shown.topLeft() : shown.bottomLeft());
        QVERIFY(std::abs(corner.y() - (up ? 0.0 : 600.0)) < 0.01);
        m_canvas->fit(QStringLiteral("page"));
    }

    // E17: the constructor (PageCanvas makes one per canvas), here a second input object on the
    // canvas, which connects to it and its window; its destruction leaves the canvas as it was.
    void bench_constructor()
    {
        const qsizetype children = m_canvas->children().size();
        bool idle = false;
        QBENCHMARK {
            CanvasInput extra(m_canvas.get());
            idle = !extra.hasSelection();
        }
        QVERIFY(idle);
        QCOMPARE(m_canvas->children().size(), children);
    }

    // E17: press and release called directly (bench_press and bench_release reach them through
    // send()), on the middle button, which pans over text without a text or link lookup.
    void bench_press_middle_button_starts_a_pan()
    {
        const QPointF at = item(60, 66);
        bool consumed = true;
        QBENCHMARK {
            QMouseEvent e(QEvent::MouseButtonPress, at, m_canvas->mapToScene(at),
                m_canvas->mapToGlobal(at), Qt::MiddleButton, Qt::MiddleButton, Qt::NoModifier);
            consumed = input()->press(&e) && consumed;
            input()->cancel();
        }
        QVERIFY(consumed);
        QVERIFY(!m_canvas->gestureActive());
        QVERIFY(!input()->hasSelection());
    }

    void bench_release_ends_a_middle_button_pan()
    {
        const QPointF at = item(300, 400);
        bool consumed = true;
        QBENCHMARK {
            QMouseEvent down(QEvent::MouseButtonPress, at, m_canvas->mapToScene(at),
                m_canvas->mapToGlobal(at), Qt::MiddleButton, Qt::MiddleButton, Qt::NoModifier);
            input()->press(&down);
            QMouseEvent up(QEvent::MouseButtonRelease, at, m_canvas->mapToScene(at),
                m_canvas->mapToGlobal(at), Qt::MiddleButton, Qt::NoButton, Qt::NoModifier);
            consumed = input()->release(&up) && consumed;
        }
        QVERIFY(consumed);
        QVERIFY(!m_canvas->gestureActive());
        QCOMPARE(m_canvas->page(), 0);
    }
};

PAPERLINE_TEST_MAIN(BenchCanvasInput)
#include "tst_canvasinput_bench.moc"
