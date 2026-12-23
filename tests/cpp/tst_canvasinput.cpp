// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QLineF>
#include <QtCore/QPointer>
#include <QtGui/QClipboard>
#include <QtGui/QDesktopServices>
#include <QtGui/QGuiApplication>
#include <QtGui/QPointingDevice>
#include <QtGui/QShortcut>
#include <QtQml/QQmlApplicationEngine>
#include <QtQuick/QQuickWindow>
#include <QtTest/QSignalSpy>

#include <climits>
#include <cmath>

#include "canvasinput.h"
#include "pagecanvas.h"
#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/session.cxxqt.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "test_main.h"
#include "textlayout.h"
#include "windows.h"

using paperline::bridge::ParagraphDesc;
using paperline::bridge::RunDesc;
using paperline::bridge::TextBlockDesc;

namespace {
// The seed bits that add the typed-text document (E12) and the right-to-left PDF (E13) to a seam
// library, and their ids (crates/pl_bridge/src/app_core/seams.rs pins both:
// the_cpp_tests_name_the_rtl_seam_document, and canvas.rs
// the_cpp_tests_name_the_typed_text_seam_document).
constexpr quint64 kWithRtlText = quint64(1) << 61;
constexpr quint64 kWithTypedText = quint64(1) << 62;
constexpr const char *kSeamTypedText = "270e9702-2c08-410e-8387-01bd078e2378";
constexpr const char *kSeamRtl = "725dc867-043f-43e0-9b9b-da918fde91cf";
// The dense-text PDF (E13 review M10; seams.rs WITH_DENSE_TEXT, id pinned by
// tst_canvasinput_bench.cpp): one page holding "Paperline" thousands of times (E14's find test).
constexpr quint64 kWithDenseText = quint64(1) << 60;
constexpr const char *kSeamDense = "73f77caf-2489-4acd-9457-7d9d50f37210";
// Page units per PDF point (226 dpi).
constexpr qreal kUnitsPerPt = 226.0 / 72.0;
// The seam PDF's URI link (48-300 pt across, 100-120 pt from the top) and its target.
constexpr const char *kSeamUrl = "https://example.org/paperline";
// Why a held tap() failed (G57 review M3): the tests rest on Qt Quick hovering at a finger that
// is down, which is not the product's doing.
constexpr const char *kNoFingerHover
    = "no hover reached the canvas at a held finger: Qt Quick no longer hovers at a finger that "
      "is down; re-check G57's Qt premise (qquickdeliveryagent.cpp, lastMousePositionFromTouch)";
// The canvas's size in the editor window.
constexpr qreal kWidth = 800.0;
constexpr qreal kHeight = 600.0;

class InputCanvas : public PageCanvas
{
public:
    using PageCanvas::backend;
    using PageCanvas::findOverlayQuads;
    using PageCanvas::input;
    using PageCanvas::textLayout;
};

TextBlockDesc blockOf(std::initializer_list<const char *> paragraphs)
{
    TextBlockDesc b;
    b.present = true;
    b.x = -468.0f;
    b.y = 200.0f;
    b.width = 936.0f;
    for (const char *text : paragraphs) {
        ParagraphDesc p;
        p.style = 3; // Body
        RunDesc r;
        r.text = rust::String(text);
        p.runs.push_back(std::move(r));
        b.paragraphs.push_back(std::move(p));
    }
    return b;
}

// Counts the hover enters and moves an item receives (an event filter on it).
class HoverCount : public QObject
{
public:
    int count = 0;

protected:
    bool eventFilter(QObject *, QEvent *event) override
    {
        if (event->type() == QEvent::HoverEnter || event->type() == QEvent::HoverMove) {
            ++count;
        }
        return false;
    }
};
} // namespace

// Receives the URLs QDesktopServices would hand to the desktop: no browser starts in a test.
class UrlCatcher : public QObject
{
    Q_OBJECT

public:
    QList<QUrl> urls;

public slots:
    void open(const QUrl &url)
    {
        urls.append(url);
    }
};

class TestCanvasInput : public QObject
{
    Q_OBJECT

    QQmlApplicationEngine m_engine;
    std::unique_ptr<WindowManager> m_windows;
    QPointer<InputCanvas> m_canvas;
    QPointer<QObject> m_session;
    QPointer<QQuickWindow> m_window;
    UrlCatcher m_urls;
    // QTest::createTouchDevice's caller owns the device: one for the class, made in initTestCase
    // and deleted in cleanupTestCase.
    std::unique_ptr<QPointingDevice> m_touchScreen;

    static QAbstractItemModel *library()
    {
        return paperline::bridge::LibraryModelBase::instance();
    }

    // The first LibraryModel row of that kind (role Qt::UserRole + 3), not the right-to-left or the
    // dense PDF.
    QString docOfKind(const QString &kind) const
    {
        auto *model = library();
        for (int row = 0; row < model->rowCount({}); ++row) {
            const QModelIndex index = model->index(row, 0, {});
            const QString id = model->data(index, Qt::UserRole + 1).toString();
            if (model->data(index, Qt::UserRole + 3).toString() == kind
                && id != QLatin1String(kSeamRtl) && id != QLatin1String(kSeamDense)) {
                return id;
            }
        }
        return {};
    }

    static bool listed(const QString &docId)
    {
        auto *model = library();
        for (int row = 0; row < model->rowCount({}); ++row) {
            if (model->data(model->index(row, 0, {}), Qt::UserRole + 1).toString() == docId) {
                return true;
            }
        }
        return false;
    }

    // WindowManager::openDocument, then a PageCanvas child of the window's content item bound to
    // the session in place of the window's own canvas (E14), with focus, once the session is ready
    // and the canvas knows the page. The window's canvas is taken off the session first: the app
    // drives a session from one canvas. Two race in the render pool (G65): the window's took its
    // page epoch while the document loaded and asked for the page's text when the pages came,
    // after this one had; latest-wins replaced this one's request with it, the pool dropped it as
    // stale, and neither asked again. Each failure says which step failed (G65 fix round 1), never
    // which document.
    bool openOnCanvas(const QString &docId)
    {
        if (docId.isEmpty()) {
            qWarning("openOnCanvas: the library has no document of that kind");
            return false;
        }
        m_windows->openDocument(docId);
        m_window = m_windows->windowFor(docId);
        m_session = m_windows->sessionFor(docId);
        if (m_window == nullptr) {
            qWarning("openOnCanvas: the document has no editor window");
            return false;
        }
        if (m_session == nullptr) {
            qWarning("openOnCanvas: the document has no session");
            return false;
        }
        auto *own = m_window->findChild<PageCanvas *>(QStringLiteral("canvas"));
        if (own == nullptr) {
            qWarning("openOnCanvas: the editor window has no PageCanvas named \"canvas\"");
            return false;
        }
        if (own->session() != m_session) {
            qWarning("openOnCanvas: the editor window's canvas is not on the session");
            return false;
        }
        own->setSession(nullptr);
        if (!QTest::qWaitFor(
                [this] { return m_session->property("state").toString() == u"ready"; }, 10000)) {
            qWarning("openOnCanvas: the session was not ready in 10 s (state \"%s\")",
                qPrintable(m_session->property("state").toString()));
            return false;
        }
        m_canvas = new InputCanvas;
        m_canvas->setParentItem(m_window->contentItem());
        m_canvas->setSize(QSizeF(kWidth, kHeight));
        m_canvas->setSession(m_session);
        m_window->requestActivate();
        if (!QTest::qWaitForWindowActive(m_window)) {
            qWarning("openOnCanvas: the editor window did not become active");
            return false;
        }
        m_canvas->forceActiveFocus();
        const auto known = [this] {
            return m_canvas->backend()->page_geometry(quint32(m_canvas->page())).valid;
        };
        if (!QTest::qWaitFor([&] { return known() && m_canvas->hasActiveFocus(); }, 10000)) {
            if (!known()) {
                qWarning("openOnCanvas: the canvas did not know its page in 10 s");
            } else {
                qWarning("openOnCanvas: the canvas did not get the active focus in 10 s");
            }
            return false;
        }
        return true;
    }

    void wheel(QPoint at, QPoint angle, Qt::KeyboardModifiers mods = Qt::NoModifier)
    {
        QWheelEvent e(
            at, m_canvas->mapToGlobal(at), {}, angle, Qt::NoButton, mods, Qt::NoScrollPhase, false);
        QCoreApplication::sendEvent(m_canvas, &e);
    }

    int sessionPage() const
    {
        return m_session->property("currentPage").toInt();
    }

    int pageCount() const
    {
        return m_session->property("pageCount").toInt();
    }

    void goToPage(int page)
    {
        QMetaObject::invokeMethod(m_session, "goToPage", Q_ARG(int, page));
    }

    // Page units of a point of the current PDF page given in points from its top-left corner.
    QPointF pdfPoint(qreal xPt, qreal yPt) const
    {
        const auto g = m_canvas->backend()->page_geometry(quint32(m_canvas->page()));
        return QPointF(xPt * kUnitsPerPt - qreal(g.width) / 2.0, yPt * kUnitsPerPt);
    }

    // The window point of a page point.
    QPoint at(QPointF pagePoint) const
    {
        return m_canvas->mapToScene(m_canvas->pageToItem(pagePoint)).toPoint();
    }

    // Whether an item point is inside the canvas (a NaN point is not: QRectF::contains says it is).
    static bool inView(QPointF itemPoint)
    {
        return std::isfinite(itemPoint.x()) && std::isfinite(itemPoint.y())
            && QRectF(0, 0, kWidth, kHeight).contains(itemPoint);
    }

    bool hasText(QPointF pagePoint) const
    {
        return m_canvas->backend()->text_hit(
                   quint32(m_canvas->page()), float(pagePoint.x()), float(pagePoint.y()))
            >= 0;
    }

    // A left drag from `from` to `to` (window points) through their midpoint.
    void drag(QPoint from, QPoint to, Qt::MouseButton button = Qt::LeftButton)
    {
        QTest::mousePress(m_window, button, {}, from);
        QTest::mouseMove(m_window, (from + to) / 2);
        QTest::mouseMove(m_window, to);
        QTest::mouseRelease(m_window, button, {}, to);
    }

    // A one-finger tap at a window point. G57: while a finger is down, Qt Quick hovers what is
    // under it (its frame-synchronous hover at the touch point, when a frame is drawn, at most
    // every 100 ms). A real tap meets it whenever the window draws a frame during the tap; a test
    // tap did only at random, under load. The finger is held down until that hover has reached the
    // canvas, and lifted whatever happens. False when no hover came within 5 s (kNoFingerHover).
    bool tap(QPoint at)
    {
        HoverCount hovers;
        m_canvas->installEventFilter(&hovers);
        QTest::touchEvent(m_window, m_touchScreen.get()).press(0, at);
        const int before = hovers.count;
        m_canvas->update(); // the hover comes with a frame
        const bool fingerHovered = QTest::qWaitFor([&] { return hovers.count > before; }, 5000);
        QTest::touchEvent(m_window, m_touchScreen.get()).release(0, at);
        m_canvas->removeEventFilter(&hovers);
        return fingerHovered;
    }

    // A one-finger touch pan from `from` to `to` (window points) through their midpoint.
    void swipe(QPoint from, QPoint to)
    {
        QTest::touchEvent(m_window, m_touchScreen.get()).press(0, from);
        QTest::touchEvent(m_window, m_touchScreen.get()).move(0, (from + to) / 2);
        QTest::touchEvent(m_window, m_touchScreen.get()).move(0, to);
        QTest::touchEvent(m_window, m_touchScreen.get()).release(0, to);
    }

    // The item rectangle of the link at a page point, as the canvas shows it now.
    QRectF linkItemRect(QPointF pagePoint) const
    {
        const auto hit = m_canvas->backend()->link_at(
            quint32(m_canvas->page()), float(pagePoint.x()), float(pagePoint.y()));
        const QRectF page(hit.x, hit.y, hit.w, hit.h);
        return QRectF(
            m_canvas->pageToItem(page.topLeft()), m_canvas->pageToItem(page.bottomRight()))
            .normalized();
    }

    // Two item rectangles within 1e-6 px of each other (a view change's arithmetic).
    static bool sameRect(const QRectF &a, const QRectF &b)
    {
        return QLineF(a.topLeft(), b.topLeft()).length() < 1e-6
            && QLineF(a.bottomRight(), b.bottomRight()).length() < 1e-6;
    }

    // The selected text of a drag between two page points.
    QString selectBetween(QPointF from, QPointF to)
    {
        drag(at(from), at(to));
        return m_canvas->input()->selectedText();
    }

    // The canvas's view of the typed-text layout of its page, once laid out.
    bool typedLaidOut(std::size_t paragraphs)
    {
        return QTest::qWaitFor(
            [&] { return m_canvas->textLayout().layouts().size() == paragraphs; }, 20000);
    }

private slots:
    void initTestCase()
    {
        for (const char *scheme : {"http", "https", "mailto"}) {
            QDesktopServices::setUrlHandler(QString::fromLatin1(scheme), &m_urls, "open");
        }
        QVERIFY(paperline::bridge::seam_library(
            13 | kWithTypedText | kWithRtlText | kWithDenseText, 1, 1, 0, 0));
        QTRY_VERIFY_WITH_TIMEOUT(!docOfKind(QStringLiteral("pdf")).isEmpty()
                && listed(QString::fromLatin1(kSeamTypedText))
                && listed(QString::fromLatin1(kSeamRtl)) && listed(QString::fromLatin1(kSeamDense)),
            10000);
        m_windows = std::make_unique<WindowManager>(&m_engine, nullptr);
        m_touchScreen.reset(QTest::createTouchDevice());
    }

    void cleanupTestCase()
    {
        for (const char *scheme : {"http", "https", "mailto"}) {
            QDesktopServices::unsetUrlHandler(QString::fromLatin1(scheme));
        }
        m_touchScreen.reset();
    }

    void cleanup()
    {
        if (auto *settings = paperline::bridge::SettingsModelBase::instance()) {
            settings->resetShortcuts();
        }
        paperline::bridge::seam_canvas(rust::Str("{}"));
        const std::string pdf = docOfKind(QStringLiteral("pdf")).toStdString();
        paperline::bridge::seam_session_state(rust::Str(pdf.data(), pdf.size()), rust::Str(""));
        delete m_canvas;
        m_windows->closeAll();
        QTRY_COMPARE(m_windows->openCount(), 0);
        m_urls.urls.clear();
    }

    void wheel_scrolls_and_flips_one_page_at_the_edge()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        QVERIFY(pageCount() >= 2);
        QCOMPARE(sessionPage(), 0);
        m_canvas->fit(QStringLiteral("width"));
        QVERIFY(m_canvas->pageRect().height() > m_canvas->height());
        QSignalSpy pages(m_session, SIGNAL(pageChanged()));
        const QPoint c(400, 300);
        const qreal top = m_canvas->center().y();
        wheel(c, {0, -120});
        QVERIFY(m_canvas->center().y() > top);
        // Down to the page's bottom edge, 60 px a notch; the notch the edge refuses flips.
        qreal bottom = 0;
        for (int i = 0; i < 400 && sessionPage() == 0; ++i) {
            bottom = m_canvas->pageRect().bottom();
            wheel(c, {0, -120});
        }
        QCOMPARE(sessionPage(), 1);
        QCOMPARE(pages.count(), 1);
        QVERIFY2(bottom <= m_canvas->height(), "it flipped only at the page's bottom edge");
        // Two more notches at once, the canvas still at the old page's edge: within 300 ms of the
        // flip, so one fling flips one page.
        wheel(c, {0, -120});
        wheel(c, {0, -120});
        QCOMPARE(sessionPage(), 1);
        QCOMPARE(pages.count(), 1);
        // The new page shows from its top.
        QTRY_COMPARE(m_canvas->page(), 1);
        QVERIFY(m_canvas->center().y() <= m_canvas->height() / m_canvas->zoom());
        QVERIFY(std::abs(m_canvas->pageRect().top() - 28.0) < 1.0);
    }

    void wheel_up_at_the_top_flips_back_to_the_bottom_of_the_page_before()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        goToPage(1);
        QTRY_COMPARE(m_canvas->page(), 1);
        wheel({400, 300}, {0, 120}); // at the top: refused
        QCOMPARE(sessionPage(), 0);
        QTRY_COMPARE(m_canvas->page(), 0);
        // The page before shows its bottom edge.
        QTRY_VERIFY(std::abs(m_canvas->pageRect().bottom() - (m_canvas->height() - 28.0)) < 1.0);
        // On the first page the top edge flips nowhere.
        for (int i = 0; i < 100 && m_canvas->pageRect().top() < 27.0; ++i) {
            wheel({400, 300}, {0, 120});
        }
        QTest::qWait(350); // past the flip's 300 ms
        wheel({400, 300}, {0, 120});
        QCOMPARE(sessionPage(), 0);
    }

    void ctrl_wheel_zooms_about_the_pointer()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        const QPoint p(200, 150);
        const QPointF before = m_canvas->itemToPage(p);
        const qreal zoom = m_canvas->zoom();
        wheel(p, {0, 120}, Qt::ControlModifier);
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), zoom * 1.25));
        QVERIFY(QLineF(before, m_canvas->itemToPage(p)).length() < 0.5);
        // Shift+wheel scrolls horizontally (the page is wider than the view now).
        const QPointF c = m_canvas->center();
        wheel({400, 300}, {0, -120}, Qt::ShiftModifier);
        QVERIFY(m_canvas->center().x() > c.x());
        QCOMPARE(m_canvas->center().y(), c.y());
        // Ctrl+wheel the other way zooms out by the same factor.
        wheel(p, {0, -120}, Qt::ControlModifier);
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), zoom));
    }

    void a_native_pinch_zooms()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const qreal zoom = m_canvas->zoom();
        const QPointF p(400, 300);
        const QPointF anchor = m_canvas->itemToPage(p);
        const auto send = [&](Qt::NativeGestureType type, qreal value) {
            QNativeGestureEvent e(type, QPointingDevice::primaryPointingDevice(), 2, p, p,
                m_canvas->mapToGlobal(p), value, QPointF(), 0);
            QCoreApplication::sendEvent(m_canvas, &e);
            return e.isAccepted();
        };
        QVERIFY(send(Qt::BeginNativeGesture, 0));
        QVERIFY(m_canvas->gestureActive());
        QVERIFY(send(Qt::ZoomNativeGesture, 0.25));
        QVERIFY(send(Qt::EndNativeGesture, 0));
        QVERIFY(!m_canvas->gestureActive());
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), zoom * 1.25));
        QVERIFY(QLineF(anchor, m_canvas->itemToPage(p)).length() < 0.5);
    }

    void two_fingers_pinch_and_one_finger_pans_on_a_touch_screen()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        QPointingDevice *screen = m_touchScreen.get();
        const qreal zoom = m_canvas->zoom();
        const QPointF mid(400, 300);
        const QPointF anchor = m_canvas->itemToPage(mid);
        QTest::touchEvent(m_window, screen).press(0, {300, 300}).press(1, {500, 300});
        QTest::touchEvent(m_window, screen).move(0, {250, 300}).move(1, {550, 300});
        QVERIFY(m_canvas->gestureActive());
        QTest::touchEvent(m_window, screen).release(0, {250, 300}).release(1, {550, 300});
        QVERIFY(!m_canvas->gestureActive());
        // The fingers' distance went from 200 to 300 px about the same midpoint.
        QVERIFY(qFuzzyCompare(m_canvas->zoom(), zoom * 1.5));
        QVERIFY(QLineF(anchor, m_canvas->itemToPage(mid)).length() < 0.5);
        // One finger pans: moved up, the view goes down the page.
        const QPointF c = m_canvas->center();
        QTest::touchEvent(m_window, screen).press(0, {400, 400});
        QTest::touchEvent(m_window, screen).move(0, {400, 330});
        QTest::touchEvent(m_window, screen).move(0, {400, 300});
        QTest::touchEvent(m_window, screen).release(0, {400, 300});
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), c.y() + 100.0 / m_canvas->zoom()));
    }

    void pan_lock_keeps_the_horizontal_position()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300)); // wider and taller than the view
        // The seam text lies under (100, 100) at "width" fit (a drag there selects): the drag
        // starts on blank paper.
        const QPoint from(500, 400);
        const QPoint to(440, 360);
        QVERIFY(!hasText(m_canvas->itemToPage(from)));
        // Positive control: without the lock both components move the view.
        QPointF c = m_canvas->center();
        drag(from, to);
        QVERIFY(qFuzzyCompare(m_canvas->center().x(), c.x() + 60.0 / m_canvas->zoom()));
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), c.y() + 40.0 / m_canvas->zoom()));
        QVERIFY(!m_canvas->input()->hasSelection());
        m_canvas->setProperty("panLock", true);
        c = m_canvas->center();
        drag(from, to);
        QCOMPARE(m_canvas->center().x(), c.x());
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), c.y() + 40.0 / m_canvas->zoom()));
        // The lock holds for the wheel's horizontal scroll too.
        c = m_canvas->center();
        wheel({400, 300}, {0, -120}, Qt::ShiftModifier);
        QCOMPARE(m_canvas->center(), c);
    }

    void a_middle_drag_pans_over_text()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        const QPointF onText = pdfPoint(60, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(onText), 10000);
        const QPointF c = m_canvas->center();
        drag(at(onText), at(onText) - QPoint(0, 50), Qt::MiddleButton);
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), c.y() + 50.0 / m_canvas->zoom()));
        QVERIFY(!m_canvas->input()->hasSelection());
        QVERIFY(!m_canvas->gestureActive());
    }

    void rebound_navigation_keys_are_honoured()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const int last = pageCount() - 1;
        QVERIFY(last >= 2);
        auto *settings = paperline::bridge::SettingsModelBase::instance();
        QVERIFY(settings != nullptr);
        QCOMPARE(settings->setShortcut(QStringLiteral("page-next"), QStringLiteral("Shift+N")),
            QString());
        QTest::keyClick(m_window, Qt::Key_N, Qt::ShiftModifier);
        QCOMPARE(sessionPage(), 1);
        QTest::keyClick(m_window, Qt::Key_PageDown);
        QTest::keyClick(m_window, Qt::Key_Right);
        QCOMPARE(sessionPage(), 1);
        settings->resetShortcuts();
        QTest::keyClick(m_window, Qt::Key_PageDown);
        QCOMPARE(sessionPage(), 2);
        QTest::keyClick(m_window, Qt::Key_Home);
        QCOMPARE(sessionPage(), 0);
        QTest::keyClick(m_window, Qt::Key_PageUp); // the first page: nowhere to go
        QCOMPARE(sessionPage(), 0);
        QTest::keyClick(m_window, Qt::Key_Right);
        QCOMPARE(sessionPage(), 1);
        QTest::keyClick(m_window, Qt::Key_Left);
        QCOMPARE(sessionPage(), 0);
        QTest::keyClick(m_window, Qt::Key_End);
        QCOMPARE(sessionPage(), last);
        QTest::keyClick(m_window, Qt::Key_PageDown); // the last page: nowhere to go
        QCOMPARE(sessionPage(), last);
    }

    void up_and_down_scroll_and_flip_at_the_edge()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        const qreal top = m_canvas->center().y();
        QTest::keyClick(m_window, Qt::Key_Down);
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), top + 64.0 / m_canvas->zoom()));
        QTest::keyClick(m_window, Qt::Key_Up);
        QVERIFY(qFuzzyCompare(m_canvas->center().y(), top));
        QTest::keyClick(m_window, Qt::Key_Up); // the first page's top: no flip
        QCOMPARE(sessionPage(), 0);
        for (int i = 0; i < 400 && sessionPage() == 0; ++i) {
            QTest::keyClick(m_window, Qt::Key_Down);
        }
        QCOMPARE(sessionPage(), 1);
        QTRY_COMPARE(m_canvas->page(), 1);
    }

    void f11_toggles_fullscreen()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QWindow::Visibility before = m_window->visibility();
        QVERIFY(before != QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), before);
        // Esc leaves fullscreen when nothing is selected (leave-mode).
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_Escape);
        QTRY_COMPARE(m_window->visibility(), before);
    }

    void pdf_text_can_be_selected_and_copied()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        // "Paperline seam page 1": 18 pt Helvetica, 48 pt in, its baseline 72 pt below the top.
        const QPointF start = pdfPoint(49, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(start), 10000);
        // Its end: inside the line's last character (the line's one quad, from its first
        // character on).
        const auto line = m_canvas->backend()->selection_quads(0, 0, 1000);
        QCOMPARE(line.size(), std::size_t(1));
        const QPointF end(qreal(line[0].p[2]) - 2.0, start.y());
        // Level with the line but far right of its end is no character: a drag from there pans.
        drag(at(pdfPoint(450, 66)), at(pdfPoint(450, 66)) - QPoint(40, 0));
        QVERIFY(!m_canvas->input()->hasSelection());
        QSignalSpy changed(m_canvas, &PageCanvas::selectionChanged);
        const QString text = selectBetween(start, end);
        QVERIFY(m_canvas->input()->hasSelection());
        QVERIFY(!changed.isEmpty() && changed.last().at(0).toBool());
        QVERIFY2(text.startsWith(u"Paperline") && text.endsWith(u"seam page 1"), qPrintable(text));
        QGuiApplication::clipboard()->clear();
        QTest::keyClick(m_window, Qt::Key_C, Qt::ControlModifier);
        QVERIFY(QGuiApplication::clipboard()->text().contains(u"seam page 1"));
        QTest::keyClick(m_window, Qt::Key_Escape);
        QVERIFY(!m_canvas->input()->hasSelection());
        QCOMPARE(changed.last().at(0).toBool(), false);
        // Copy with nothing selected leaves the clipboard alone.
        QGuiApplication::clipboard()->setText(QStringLiteral("kept"));
        QTest::keyClick(m_window, Qt::Key_C, Qt::ControlModifier);
        QCOMPARE(QGuiApplication::clipboard()->text(), QStringLiteral("kept"));
        // A drag from the end back to the start selects the same characters.
        QCOMPARE(selectBetween(end, start), text);
    }

    void a_click_elsewhere_or_a_page_change_clears_the_selection()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QPointF start = pdfPoint(49, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(start), 10000);
        QVERIFY(!selectBetween(start, pdfPoint(120, 66)).isEmpty());
        QTest::mouseClick(m_window, Qt::LeftButton, {}, at(pdfPoint(300, 400)));
        QVERIFY(!m_canvas->input()->hasSelection());
        QVERIFY(!selectBetween(start, pdfPoint(120, 66)).isEmpty());
        QSignalSpy changed(m_canvas, &PageCanvas::selectionChanged);
        goToPage(1);
        QTRY_VERIFY(!m_canvas->input()->hasSelection());
        QCOMPARE(changed.count(), 1);
        QCOMPARE(changed.last().at(0).toBool(), false);
    }

    void right_to_left_text_is_selected_in_logical_order()
    {
        // The synthetic PDF's Type3 glyphs map to Hebrew through a ToUnicode CMap (no RTL font is
        // needed). Line 1 draws "shalom" (U+05E9 U+05DC U+05D5 U+05DD) in visual
        // order (its last letter leftmost), as most producers do, so MuPDF reverses it; line 2
        // draws "todah" (U+05EA U+05D5 U+05D3 U+05D4) in logical order (each glyph left of the one
        // before). Selection runs in reading order either way.
        QVERIFY(openOnCanvas(QString::fromLatin1(kSeamRtl)));
        // Line 1: four 14.4 pt glyphs from x 72 pt, baseline 192 pt below the top.
        const QPointF right1 = pdfPoint(127.6, 185);
        const QPointF left1 = pdfPoint(74, 185);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(right1), 10000);
        const QString shalom = QStringLiteral("\u05E9\u05DC\u05D5\u05DD");
        QCOMPARE(selectBetween(right1, left1), shalom);
        QCOMPARE(selectBetween(left1, right1), shalom);
        // From the right end to the second glyph from the right: the first two letters.
        QCOMPARE(selectBetween(right1, pdfPoint(108, 185)), shalom.left(2));
        // Line 2: glyphs at x 300, 285.6, 271.2 and 256.8 pt, baseline 292 pt below the top.
        const QString todah = QStringLiteral("\u05EA\u05D5\u05D3\u05D4");
        QCOMPARE(selectBetween(pdfPoint(312, 285), pdfPoint(259, 285)), todah);
        QCOMPARE(selectBetween(pdfPoint(259, 285), pdfPoint(312, 285)), todah);
        QGuiApplication::clipboard()->clear();
        QTest::keyClick(m_window, Qt::Key_C, Qt::ControlModifier);
        QCOMPARE(QGuiApplication::clipboard()->text(), todah);
    }

    void typed_text_can_be_selected_and_copied()
    {
        QVERIFY(openOnCanvas(QString::fromLatin1(kSeamTypedText)));
        QVERIFY(typedLaidOut(10));
        m_canvas->fit(QStringLiteral("width"));
        // Paragraph 0 is the title "Synthetic notebook", paragraph 1 "Section" (its starting
        // "\n" is its offset 0).
        const auto &layout = m_canvas->textLayout();
        const auto title = layout.rects(0, 0, INT_MAX);
        const auto section = layout.rects(1, 0, INT_MAX);
        QVERIFY(!title.empty() && !section.empty());
        const QPointF titleStart(title.front().left() + 2.0, title.front().center().y());
        const QPointF titleEnd(title.front().right() - 2.0, title.front().center().y());
        QCOMPARE(selectBetween(titleStart, titleEnd), QStringLiteral("Synthetic notebook"));
        QGuiApplication::clipboard()->clear();
        QTest::keyClick(m_window, Qt::Key_C, Qt::ControlModifier);
        QCOMPARE(QGuiApplication::clipboard()->text(), QStringLiteral("Synthetic notebook"));
        // Across two paragraphs: joined by one newline.
        const QPointF sectionEnd(section.front().right() - 2.0, section.front().center().y());
        QCOMPARE(
            selectBetween(titleStart, sectionEnd), QStringLiteral("Synthetic notebook\nSection"));
        // A press beside the text pans rather than selects.
        QVERIFY(!CanvasInput::typedHit(
            layout, QPointF(title.front().right() + 300.0, title.front().center().y()), false));
    }

    void typed_copy_keeps_tabs_and_soft_hyphens()
    {
        // The export string (E12): a typed tab and soft hyphen stay U+0009 and U+00AD, where the
        // screen draws stand-ins (U+E000, and U+200B or '-'); other controls are spaces.
        TextLayoutEngine layout;
        layout.layout(blockOf({"col\tumn",
            "\nhy\xC2\xADphen\x07"
            "end",
            "\nthird"}));
        QCOMPARE(layout.layouts().size(), std::size_t(3));
        using P = CanvasInput::TextPos;
        QCOMPARE(CanvasInput::typedText(layout, P{0, 0}, P{0, 6}), QStringLiteral("col\tumn"));
        QCOMPARE(
            CanvasInput::typedText(layout, P{1, 1}, P{1, 11}), QStringLiteral("hy\u00ADphen end"));
        // Either order; whole paragraphs joined by one newline (a paragraph's starting "\n").
        QCOMPARE(CanvasInput::typedText(layout, P{2, 5}, P{0, 4}),
            QStringLiteral("umn\nhy\u00ADphen end\nthird"));
        // The screen shows the stand-ins.
        QVERIFY(layout.layouts()[0]->text().contains(QChar(0xE000)));
        // Hits and rectangles: the first character of each paragraph's first line, and the
        // rectangles of a selection over two paragraphs (one per covered line).
        const auto first = layout.rects(0, 0, 1);
        QCOMPARE(first.size(), std::size_t(1));
        const auto hit = CanvasInput::typedHit(layout, first.front().center(), false);
        QVERIFY(hit.has_value());
        QCOMPARE(*hit, (P{0, 0}));
        QCOMPARE(CanvasInput::typedRects(layout, P{0, 2}, P{1, 3}).size(), std::size_t(2));
        // Far below the text: no hit for a press, the last character for a drag.
        const QPointF below(first.front().left(), first.front().bottom() + 2000.0);
        QVERIFY(!CanvasInput::typedHit(layout, below, false).has_value());
        const auto nearest = CanvasInput::typedHit(layout, below, true);
        QVERIFY(nearest.has_value());
        QCOMPARE(nearest->paragraph, 2);
    }

    void the_current_find_hit_is_scrolled_into_view()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        // To the page's bottom: the seam text near the top is out of view.
        m_canvas->scrollBy(0, 1e6);
        const QPointF text = pdfPoint(100, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(text), 10000);
        QVERIFY(m_canvas->pageToItem(text).y() < 0);
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("seam")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(m_canvas->findOverlayQuads() > 0, 10000);
        // The first hit quad of the page is inside the view.
        const auto firstHit = [this] {
            const auto quads = m_canvas->backend()->find_quads(0);
            if (quads.empty()) {
                return QPointF(qQNaN(), qQNaN());
            }
            const auto &p = quads[0].p;
            return m_canvas->pageToItem(
                QPointF((p[0] + p[2] + p[4] + p[6]) / 4.0, (p[1] + p[3] + p[5] + p[7]) / 4.0));
        };
        QTRY_VERIFY_WITH_TIMEOUT(inView(firstHit()), 10000);
    }

    void typed_find_hits_are_drawn_and_scrolled_into_view()
    {
        QVERIFY(openOnCanvas(QString::fromLatin1(kSeamTypedText)));
        QVERIFY(typedLaidOut(10));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(4.0, QPointF(0, 0)); // the top-left corner, far from the last paragraph
        const auto done = m_canvas->textLayout().rects(9, 0, INT_MAX); // "Done task"
        QVERIFY(!done.empty());
        const QPointF target = done.front().center();
        QVERIFY(!QRectF(0, 0, kWidth, kHeight).contains(m_canvas->pageToItem(target)));
        QCOMPARE(m_canvas->findOverlayQuads(), 0);
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("Done")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(m_canvas->findOverlayQuads() == 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(
            QRectF(0, 0, kWidth, kHeight).contains(m_canvas->pageToItem(done.front().topLeft())),
            10000);
        // Closing the find removes the highlight.
        QMetaObject::invokeMethod(m_session, "closeFind");
        QTRY_COMPARE_WITH_TIMEOUT(m_canvas->findOverlayQuads(), 0, 10000);
    }

    // E14 (E13 report concern 1): find shows the CURRENT hit, not the first of its page. Two
    // typed-text hits far apart on one page ("Synthetic notebook" at the top, "Plain synthetic body
    // text" further down); at the highest zoom they are never in view together, so each move must
    // scroll.
    void the_current_typed_hit_is_scrolled_into_view_not_the_first()
    {
        QVERIFY(openOnCanvas(QString::fromLatin1(kSeamTypedText)));
        QVERIFY(typedLaidOut(10));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(64.0, QPointF(0, 0)); // clamped to the highest zoom
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("synthetic")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findCount").toInt(), 2, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(
            m_canvas->backend()->text_find_hits(0).size(), std::size_t(2), 10000);
        const auto hits = m_canvas->backend()->text_find_hits(0);
        const auto rectOf = [&](std::size_t i) {
            const auto rects = m_canvas->textLayout().rects(
                int(hits[i].paragraph), int(hits[i].start), int(hits[i].len));
            return rects.empty() ? QRectF() : rects.front();
        };
        const QRectF first = rectOf(0);
        const QRectF second = rectOf(1);
        QVERIFY(first.isValid() && second.isValid());
        // A hit is shown when some of it is in view (ensureVisible leaves a hit wider than the view
        // where it already covers the view).
        const auto shown = [this](const QRectF &r) {
            const QRectF item(
                m_canvas->pageToItem(r.topLeft()), m_canvas->pageToItem(r.bottomRight()));
            return QRectF(0, 0, kWidth, kHeight).intersects(item.normalized());
        };
        QTRY_VERIFY_WITH_TIMEOUT(shown(first), 10000);
        QVERIFY2(!shown(second), "the two hits are never in view together at this zoom");
        QCOMPARE(m_session->property("findHitOrdinal").toInt(), 0);
        QMetaObject::invokeMethod(m_session, "findNext");
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 2, 10000);
        QCOMPARE(m_session->property("findHitPage").toInt(), 0);
        QCOMPARE(m_session->property("findHitOrdinal").toInt(), 1);
        QTRY_VERIFY_WITH_TIMEOUT(shown(second), 10000);
        QVERIFY(!shown(first));
        QMetaObject::invokeMethod(m_session, "findPrev");
        QTRY_VERIFY_WITH_TIMEOUT(shown(first), 10000);
        QVERIFY(!shown(second));
        // Moving to the only hit again shows it again after the view moved away from it.
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("notebook")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findCount").toInt(), 1, 10000);
        QTRY_COMPARE_WITH_TIMEOUT(
            m_canvas->backend()->text_find_hits(0).size(), std::size_t(1), 10000);
        const auto only = m_canvas->backend()->text_find_hits(0);
        const auto onlyRects = m_canvas->textLayout().rects(
            int(only[0].paragraph), int(only[0].start), int(only[0].len));
        QVERIFY(!onlyRects.empty());
        QTRY_VERIFY_WITH_TIMEOUT(shown(onlyRects.front()), 10000);
        m_canvas->scrollBy(0, 1e6);
        QVERIFY(!shown(onlyRects.front()));
        QMetaObject::invokeMethod(m_session, "findNext");
        QTRY_VERIFY_WITH_TIMEOUT(shown(onlyRects.front()), 10000);
        QCOMPARE(m_session->property("findIndex").toInt(), 1);
    }

    // The same for PDF hits: a page of the dense seam PDF holds "Paperline" hundreds of times (512
    // kept, CA46); the last kept hit is far from the first at four times the page width.
    void the_current_pdf_hit_is_scrolled_into_view_not_the_first()
    {
        QVERIFY(openOnCanvas(QString::fromLatin1(kSeamDense)));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(4.0, QPointF(0, 0));
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("Paperline")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findCount").toInt(), 512, 60000);
        QTRY_COMPARE_WITH_TIMEOUT(
            m_canvas->backend()->find_quads(0).size(), std::size_t(512), 10000);
        const auto centre = [this](std::size_t i) {
            const auto quads = m_canvas->backend()->find_quads(0);
            if (i >= quads.size()) {
                return QPointF(qQNaN(), qQNaN());
            }
            const auto &p = quads[i].p;
            return m_canvas->pageToItem(
                QPointF((p[0] + p[2] + p[4] + p[6]) / 4.0, (p[1] + p[3] + p[5] + p[7]) / 4.0));
        };
        QTRY_VERIFY_WITH_TIMEOUT(inView(centre(0)), 10000);
        QVERIFY2(
            !inView(centre(511)), "the first and the last kept hit are never in view together");
        QMetaObject::invokeMethod(m_session, "findPrev"); // before the first: the last
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 512, 10000);
        QCOMPARE(m_session->property("findHitOrdinal").toInt(), 511);
        QTRY_VERIFY_WITH_TIMEOUT(inView(centre(511)), 10000);
        QVERIFY(!inView(centre(0)));
        QMetaObject::invokeMethod(m_session, "findNext");
        QTRY_VERIFY_WITH_TIMEOUT(inView(centre(0)), 10000);
    }

    // E14 review M2: a new query whose first hit sits where the old one's current hit did comes
    // with the same findHitPage and findHitOrdinal; when the GUI only sees the new run's last view
    // (its first views coalesced), only E10's move count differs, and the canvas shows the hit
    // again. The session seam stands in for that view, deterministically.
    void a_hit_moved_to_again_is_shown_again()
    {
        const QString doc = docOfKind(QStringLiteral("pdf"));
        QVERIFY(openOnCanvas(doc));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        QMetaObject::invokeMethod(
            m_session, "find", Q_ARG(QString, QStringLiteral("seam")), Q_ARG(bool, true));
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 1, 10000);
        const auto firstHit = [this] {
            const auto quads = m_canvas->backend()->find_quads(0);
            if (quads.empty()) {
                return QPointF(qQNaN(), qQNaN());
            }
            const auto &p = quads[0].p;
            return m_canvas->pageToItem(
                QPointF((p[0] + p[2] + p[4] + p[6]) / 4.0, (p[1] + p[3] + p[5] + p[7]) / 4.0));
        };
        QTRY_VERIFY_WITH_TIMEOUT(inView(firstHit()), 10000);
        m_canvas->scrollBy(0, 1e6);
        QVERIFY(!inView(firstHit()));
        const std::string id = doc.toStdString();
        // A new view with the same hit and the same move count is not a move: the view stays.
        QVERIFY(paperline::bridge::seam_session_state(
            rust::Str(id.data(), id.size()), rust::Str("{\"findTruncated\": false}")));
        QTest::qWait(300);
        QVERIFY(!inView(firstHit()));
        QVERIFY(paperline::bridge::seam_session_state(
            rust::Str(id.data(), id.size()), rust::Str("{\"findMoves\": 4000000}")));
        QTRY_VERIFY_WITH_TIMEOUT(inView(firstHit()), 10000);
        QCOMPARE(m_session->property("findHitOrdinal").toInt(), 0);
        QVERIFY(
            paperline::bridge::seam_session_state(rust::Str(id.data(), id.size()), rust::Str("")));
    }

    void ensure_visible_scrolls_the_smallest_amount()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        const QRectF view(m_canvas->itemToPage({0, 0}), m_canvas->itemToPage({kWidth, kHeight}));
        // Already visible: nothing moves.
        const QPointF c = m_canvas->center();
        m_canvas->ensureVisible(QRectF(view.center(), QSizeF(10, 10)));
        QCOMPARE(m_canvas->center(), c);
        // Below the view: its bottom edge comes to the view's bottom edge.
        const QRectF below(view.left() + 10, view.bottom() + 100, 20, 30);
        m_canvas->ensureVisible(below);
        QVERIFY(std::abs(m_canvas->pageToItem(below.bottomLeft()).y() - kHeight) < 0.01);
        // Left of the view: its left edge comes to the view's left edge.
        const QRectF left(view.left() - 200, below.top(), 20, 30);
        m_canvas->ensureVisible(left);
        QVERIFY(std::abs(m_canvas->pageToItem(left.topLeft()).x()) < 0.01);
        // Not finite: ignored.
        const QPointF kept = m_canvas->center();
        m_canvas->ensureVisible(QRectF(qQNaN(), 0, 10, 10));
        QCOMPARE(m_canvas->center(), kept);
    }

    void hovering_a_link_reports_its_target()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        // The URI link spans 48-300 pt across, 100-120 pt from the top; the page link 140-160 pt.
        const QPointF uri = pdfPoint(174, 110);
        const QPointF page = pdfPoint(174, 150);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(uri.x()), float(uri.y())).kind == 2, 10000);
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        QTest::mouseMove(m_window, at(uri));
        QTRY_VERIFY(!hovered.isEmpty());
        QCOMPARE(hovered.last().at(0).toString(), QStringLiteral("https://example.org/paperline"));
        const QRectF rect = hovered.last().at(1).toRectF();
        QVERIFY(!rect.isEmpty());
        QVERIFY(rect.contains(m_canvas->pageToItem(uri)));
        QCOMPARE(m_canvas->cursor().shape(), Qt::PointingHandCursor);
        // Moving within the link reports nothing new.
        const int count = int(hovered.count());
        QTest::mouseMove(m_window, at(uri) + QPoint(5, 0));
        QCOMPARE(hovered.count(), count);
        QTest::mouseMove(m_window, at(page));
        QTRY_COMPARE(hovered.last().at(0).toString(), QStringLiteral("page:%1").arg(pageCount()));
        QTest::mouseMove(m_window, at(pdfPoint(400, 400)));
        QTRY_COMPARE(hovered.last().at(0).toString(), QString());
        QVERIFY(hovered.last().at(1).toRectF().isEmpty());
        QCOMPARE(m_canvas->cursor().shape(), Qt::ArrowCursor);
    }

    void an_internal_link_jumps_to_its_page()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QPointF page = pdfPoint(174, 150);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(page.x()), float(page.y())).kind == 1, 10000);
        QTest::mouseClick(m_window, Qt::LeftButton, {}, at(page));
        QTRY_COMPARE(sessionPage(), pageCount() - 1);
        QVERIFY(m_urls.urls.isEmpty());
    }

    void a_url_link_opens_through_the_desktop()
    {
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QPointF uri = pdfPoint(174, 110);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(uri.x()), float(uri.y())).kind == 2, 10000);
        // A press and release more than 4 px apart is a drag, not a click.
        drag(at(uri), at(uri) + QPoint(6, 0));
        QVERIFY(m_urls.urls.isEmpty());
        QTest::mouseClick(m_window, Qt::LeftButton, {}, at(uri));
        QCOMPARE(m_urls.urls, QList<QUrl>({QUrl(QStringLiteral("https://example.org/paperline"))}));
        QCOMPARE(sessionPage(), 0);
    }

    void only_http_https_and_mailto_open()
    {
        for (const char *yes : {"https://a.example", "http://a.example", "mailto:x@example.org",
                 "HTTPS://A.EXAMPLE/path?q=1"}) {
            QVERIFY2(CanvasInput::openable(QUrl(QString::fromLatin1(yes))), yes);
        }
        for (const char *no : {"javascript:alert(1)", "file:///etc/passwd", "data:text/html,x",
                 "ftp://a.example", "", "https://", "https:a.example", "about:blank"}) {
            QVERIFY2(!CanvasInput::openable(QUrl(QString::fromLatin1(no))), no);
        }
        QVERIFY(!CanvasInput::openable(QUrl()));
        // A mail link opens with only its to, cc, bcc, subject and body fields (E13 review M3).
        const auto opened = [](const char *url) {
            return CanvasInput::openableUrl(QUrl(QString::fromLatin1(url))).toString();
        };
        QCOMPARE(opened("mailto:x@example.org?attach=/home/u/.ssh/id&subject=Hi&X-Unknown=1&BODY=b"
                        "&cc=y@example.org"),
            QStringLiteral("mailto:x@example.org?subject=Hi&BODY=b&cc=y@example.org"));
        QCOMPARE(
            opened("mailto:x@example.org?attach=a.pdf"), QStringLiteral("mailto:x@example.org"));
        QCOMPARE(opened("mailto:x@example.org?Attachment=a&in-reply-to=z"),
            QStringLiteral("mailto:x@example.org"));
        QCOMPARE(opened("mailto:x@example.org"), QStringLiteral("mailto:x@example.org"));
        QCOMPARE(
            opened("https://a.example/p?attach=1"), QStringLiteral("https://a.example/p?attach=1"));
        QCOMPARE(opened("javascript:alert(1)"), QString());
    }

    void a_press_needs_a_character_box()
    {
        // E13 review M4: within half the box's height of it; no box (a zero-width character) is
        // no character, and a press there selects nothing.
        const QRectF box(0, 0, 10, 20);
        QVERIFY(CanvasInput::onCharacterBox({5, 10}, box));
        QVERIFY(CanvasInput::onCharacterBox({19.9, 10}, box));
        QVERIFY(!CanvasInput::onCharacterBox({20.1, 10}, box));
        QVERIFY(CanvasInput::onCharacterBox({5, -9.9}, box));
        QVERIFY(!CanvasInput::onCharacterBox({5, 30.1}, box));
        QVERIFY(!CanvasInput::onCharacterBox({0, 0}, QRectF()));
        QVERIFY(!CanvasInput::onCharacterBox({0, 0}, QRectF(0, 0, 0, 20)));
        QVERIFY(!CanvasInput::onCharacterBox({qQNaN(), 0}, box));
    }

    void navigation_actions_name_the_bound_action()
    {
        const auto action = [](int key, Qt::KeyboardModifiers mods = Qt::NoModifier) {
            QKeyEvent e(QEvent::KeyPress, key, mods);
            return CanvasInput::navigationAction(&e);
        };
        QCOMPARE(action(Qt::Key_PageUp), QStringLiteral("page-prev"));
        QCOMPARE(action(Qt::Key_Left), QStringLiteral("page-prev"));
        QCOMPARE(action(Qt::Key_PageDown), QStringLiteral("page-next"));
        QCOMPARE(action(Qt::Key_Right), QStringLiteral("page-next"));
        QCOMPARE(action(Qt::Key_Home), QStringLiteral("page-first"));
        QCOMPARE(action(Qt::Key_End), QStringLiteral("page-last"));
        QCOMPARE(action(Qt::Key_F11), QStringLiteral("fullscreen"));
        QCOMPARE(action(Qt::Key_C, Qt::ControlModifier), QStringLiteral("copy"));
        QCOMPARE(action(Qt::Key_Escape), QStringLiteral("leave-mode"));
        // A keypad key counts as its main-keyboard twin.
        QCOMPARE(action(Qt::Key_PageDown, Qt::KeypadModifier), QStringLiteral("page-next"));
        QCOMPARE(action(Qt::Key_C), QString());
        QCOMPARE(action(Qt::Key_End, Qt::ShiftModifier), QString());
        QCOMPARE(action(Qt::Key_Down), QString());
    }

    void a_fling_flips_one_page_however_long_it_lasts()
    {
        // E13 review M1: at "page" fit every notch is refused; refusals 100 ms apart keep the
        // quiet window open, so a one-second fling flips one page.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        QVERIFY(pageCount() >= 3);
        QSignalSpy pages(m_session, SIGNAL(pageChanged()));
        for (int i = 0; i < 10; ++i) {
            wheel({400, 300}, {0, -120});
            QTest::qWait(100);
        }
        QCOMPARE(pages.count(), 1);
        QCOMPARE(sessionPage(), 1);
        // After a pause past the window, the next fling flips again.
        QTest::qWait(350);
        wheel({400, 300}, {0, -120});
        QCOMPARE(sessionPage(), 2);
    }

    void a_backward_flip_keeps_the_bottom_when_the_geometry_arrives_late()
    {
        // Review item 12: page 0 is not described yet when the flip shows it (the seam hides its
        // geometry), so the view is placed at the bottom of a stand-in page; when the geometry
        // arrives, the refit must keep the bottom edge, not jump to the top.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        goToPage(1);
        QTRY_COMPARE(m_canvas->page(), 1);
        const qreal described = m_canvas->pageRect().height();
        QVERIFY(paperline::bridge::seam_canvas(rust::Str(R"({"pageGeometryHidden": 0})")));
        wheel({400, 300}, {0, 120}); // the top of page 1: flips back
        QTRY_COMPARE(m_canvas->page(), 0);
        QVERIFY(!m_canvas->backend()->page_geometry(0).valid);
        const auto atBottom = [this] {
            return m_canvas->pageRect().top() < 27.0
                && std::abs(m_canvas->pageRect().bottom() - (m_canvas->height() - 28.0)) < 1.0;
        };
        QTRY_VERIFY(atBottom());
        QVERIFY(std::abs(m_canvas->pageRect().height() - described) > 1.0); // the stand-in size
        // The geometry arrives (the session's next renderReady refreshes the canvas).
        QVERIFY(paperline::bridge::seam_canvas(rust::Str("{}")));
        QVERIFY(QMetaObject::invokeMethod(m_canvas, "onRenderReady", Qt::DirectConnection));
        QVERIFY(std::abs(m_canvas->pageRect().height() - described) < 1.0); // described now
        QVERIFY(atBottom());
        // A view that was not at the bottom still refits to the top.
        QVERIFY(paperline::bridge::seam_canvas(rust::Str(R"({"pageGeometryHidden": 1})")));
        goToPage(1);
        QTRY_COMPARE(m_canvas->page(), 1);
        QVERIFY(paperline::bridge::seam_canvas(rust::Str("{}")));
        QVERIFY(QMetaObject::invokeMethod(m_canvas, "onRenderReady", Qt::DirectConnection));
        QVERIFY(std::abs(m_canvas->pageRect().top() - 28.0) < 1.0);
    }

    void holding_a_key_repeats_paging_but_not_toggles_or_copies()
    {
        // E13 review M2: auto-repeat never toggles fullscreen, leaves a mode or copies.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const auto press = [this](int key, Qt::KeyboardModifiers mods, bool repeat) {
            QKeyEvent e(QEvent::KeyPress, key, mods, QString(), repeat);
            QCoreApplication::sendEvent(m_canvas, &e);
        };
        const QWindow::Visibility before = m_window->visibility();
        press(Qt::Key_F11, Qt::NoModifier, true);
        QTest::qWait(50);
        QCOMPARE(m_window->visibility(), before);
        press(Qt::Key_F11, Qt::NoModifier, false);
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        press(Qt::Key_F11, Qt::NoModifier, true);
        press(Qt::Key_Escape, Qt::NoModifier, true);
        QTest::qWait(50);
        QCOMPARE(m_window->visibility(), QWindow::FullScreen);
        press(Qt::Key_Escape, Qt::NoModifier, false);
        QTRY_COMPARE(m_window->visibility(), before);
        // Copy and leave-mode with a selection.
        const QPointF start = pdfPoint(49, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(start), 10000);
        QVERIFY(!selectBetween(start, pdfPoint(120, 66)).isEmpty());
        QGuiApplication::clipboard()->setText(QStringLiteral("kept"));
        press(Qt::Key_C, Qt::ControlModifier, true);
        QCOMPARE(QGuiApplication::clipboard()->text(), QStringLiteral("kept"));
        press(Qt::Key_Escape, Qt::NoModifier, true);
        QVERIFY(m_canvas->input()->hasSelection());
        press(Qt::Key_C, Qt::ControlModifier, false);
        QVERIFY(QGuiApplication::clipboard()->text().startsWith(u"Paperline"));
        // Paging repeats.
        press(Qt::Key_PageDown, Qt::NoModifier, true);
        press(Qt::Key_PageDown, Qt::NoModifier, true);
        QCOMPARE(sessionPage(), 2);
    }

    void fullscreen_returns_to_the_state_it_was_entered_from()
    {
        // E13 review M6 and M10: fullscreen entered another way (E14, the window manager) still
        // returns to the state before it, maximized included.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_window->showMaximized();
        QTRY_COMPARE(m_window->visibility(), QWindow::Maximized);
        m_window->showFullScreen();
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_Escape);
        QTRY_COMPARE(m_window->visibility(), QWindow::Maximized);
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), QWindow::Maximized);
        m_window->showNormal();
        QTRY_COMPARE(m_window->visibility(), QWindow::Windowed);
        m_window->showFullScreen();
        QTRY_COMPARE(m_window->visibility(), QWindow::FullScreen);
        QTest::keyClick(m_window, Qt::Key_F11);
        QTRY_COMPARE(m_window->visibility(), QWindow::Windowed);
    }

    void pan_lock_lets_a_find_hit_show_and_returns_to_the_column()
    {
        // OD-E13-1 as ruled for E13 review M7: find wins over pan lock; the view returns to the
        // locked column when the find closes or the page changes, and a pan may move back towards
        // the column, never past it.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        m_canvas->zoomAt(2.0, QPointF(400, 300));
        m_canvas->scrollBy(1e6, 1e6); // the bottom right of page 1: the seam text is far away
        QTRY_VERIFY_WITH_TIMEOUT(hasText(pdfPoint(100, 66)), 10000);
        m_canvas->setProperty("panLock", true);
        const qreal column = m_canvas->center().x();
        const auto firstHit = [this] {
            const auto quads = m_canvas->backend()->find_quads(0);
            if (quads.empty()) {
                return QPointF(qQNaN(), qQNaN());
            }
            const auto &p = quads[0].p;
            return m_canvas->pageToItem(
                QPointF((p[0] + p[2] + p[4] + p[6]) / 4.0, (p[1] + p[3] + p[5] + p[7]) / 4.0));
        };
        const auto find = [this] {
            QMetaObject::invokeMethod(
                m_session, "find", Q_ARG(QString, QStringLiteral("seam")), Q_ARG(bool, true));
        };
        const auto close = [this] { QMetaObject::invokeMethod(m_session, "closeFind"); };
        // 1. The hit beside the column is shown.
        find();
        QTRY_COMPARE_WITH_TIMEOUT(m_session->property("findIndex").toInt(), 1, 10000);
        QTRY_VERIFY_WITH_TIMEOUT(inView(firstHit()), 10000);
        const qreal off = m_canvas->center().x();
        QVERIFY(off < column - 1.0);
        // A pan further from the column is held; one back towards it stops at the column.
        const QPoint paper(300, 450);
        QVERIFY(!hasText(m_canvas->itemToPage(paper)));
        drag(paper, paper + QPoint(200, 0));
        QCOMPARE(m_canvas->center().x(), off);
        drag(QPoint(750, 450), QPoint(20, 450));
        QVERIFY(std::abs(m_canvas->center().x() - column) < 1e-6);
        drag(QPoint(750, 450), QPoint(450, 450)); // locked again: no further
        QVERIFY(std::abs(m_canvas->center().x() - column) < 1e-6);
        // 2. Closing the find returns the view to the column.
        close();
        QTRY_COMPARE(m_session->property("findIndex").toInt(), 0);
        find();
        QTRY_VERIFY_WITH_TIMEOUT(m_canvas->center().x() < column - 1.0, 10000);
        close();
        QTRY_VERIFY(std::abs(m_canvas->center().x() - column) < 1e-6);
        // 3. So does a page change.
        find();
        QTRY_VERIFY_WITH_TIMEOUT(m_canvas->center().x() < column - 1.0, 10000);
        goToPage(1);
        QTRY_COMPARE(m_canvas->page(), 1);
        QTRY_VERIFY(std::abs(m_canvas->center().x() - column) < 1e-6);
    }

    void a_tap_clears_the_selection_and_follows_links()
    {
        // E13 review M8: a one-finger tap is a click without hover. An internal link is followed;
        // a URL is previewed by the first tap and opened by a second. Each tap is held until Qt
        // Quick's hover at the finger has reached the canvas (G57, tap()).
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QString url = QString::fromLatin1(kSeamUrl);
        const QPointF start = pdfPoint(49, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(start), 10000);
        QVERIFY(!selectBetween(start, pdfPoint(120, 66)).isEmpty());
        QVERIFY2(tap(at(pdfPoint(300, 400))), kNoFingerHover);
        QVERIFY(!m_canvas->input()->hasSelection());
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        const QPoint uri = at(pdfPoint(174, 110));
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()
                    ->link_at(0, float(pdfPoint(174, 110).x()), float(pdfPoint(174, 110).y()))
                    .kind
                == 2,
            10000);
        // The pointer rests on the canvas, where the selection's drag ended.
        QVERIFY2(tap(uri), kNoFingerHover);
        QVERIFY(!hovered.isEmpty());
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY(m_urls.urls.isEmpty());
        QVERIFY2(tap(uri), kNoFingerHover);
        QCOMPARE(m_urls.urls, QList<QUrl>({QUrl(url)}));
        // The pointer off the canvas, as with a touch screen alone: the hover the finger began
        // ends when it lifts, and the preview stays.
        QTest::mouseMove(m_window, QPoint(int(kWidth) + 50, 50));
        QVERIFY2(tap(uri), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY2(tap(uri), kNoFingerHover);
        QCOMPARE(m_urls.urls, QList<QUrl>({QUrl(url), QUrl(url)}));
        // A pointer that moves over the canvas hovers again, and takes a preview over.
        QVERIFY2(tap(uri), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        QTest::mouseMove(m_window, at(pdfPoint(300, 400)));
        QCOMPARE(hovered.last().at(0).toString(), QString());
        QTest::mouseMove(m_window, uri + QPoint(2, 0));
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY2(tap(at(pdfPoint(174, 150))), kNoFingerHover);
        QTRY_COMPARE(sessionPage(), pageCount() - 1);
        QCOMPARE(m_urls.urls.size(), 2);
    }

    void a_pointer_on_the_previewed_link_takes_the_tap_preview_over()
    {
        // G57 review M1: a pointer that moves onto the link a tap previews takes the outline over
        // without a new signal, so the pointer leaving the canvas then withdraws it.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QPointF link = pdfPoint(174, 110);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(link.x()), float(link.y())).kind == 2, 10000);
        QTest::mouseMove(m_window, QPoint(int(kWidth) + 50, 50)); // no cursor on the canvas
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), QString::fromLatin1(kSeamUrl));
        const int count = int(hovered.count());
        QTest::mouseMove(m_window, at(link) + QPoint(2, 0));
        QCOMPARE(hovered.count(), count); // the same link: nothing new to report
        QTest::mouseMove(m_window, QPoint(int(kWidth) + 50, 50));
        QCOMPARE(hovered.last().at(0).toString(), QString());
        QVERIFY(m_urls.urls.isEmpty());
    }

    void a_cancelled_touch_gives_hover_back_to_the_pointer()
    {
        // G57 review M2: hover is ignored while the canvas has a touch sequence. A sequence that
        // ends without its TouchEnd reaching the canvas (an ungrab: cancel()) ends that too.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        const QPointF link = pdfPoint(174, 110);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(link.x()), float(link.y())).kind == 2, 10000);
        QTest::mouseMove(m_window, QPoint(int(kWidth) + 50, 50));
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        const QPoint blank = at(pdfPoint(300, 400));
        QTest::touchEvent(m_window, m_touchScreen.get()).press(0, blank);
        m_canvas->input()->cancel();
        QTest::mouseMove(m_window, at(link));
        // What the pointer hovered with the finger still down, read before it lifts (the finger
        // is lifted whatever the outcome).
        const QString whileDown = hovered.isEmpty() ? QString() : hovered.last().at(0).toString();
        QTest::touchEvent(m_window, m_touchScreen.get()).release(0, blank);
        QCOMPARE(whileDown, QString::fromLatin1(kSeamUrl));
        QCOMPARE(hovered.last().at(0).toString(), QString::fromLatin1(kSeamUrl));
        QVERIFY(m_urls.urls.isEmpty());
    }

    void a_tap_preview_follows_its_link_as_the_view_moves()
    {
        // G57 review I1: LinkPreview is placed from the item rectangle linkHovered gives. A tap's
        // preview outlives a touch pan, so that rectangle moves with the link; once the link has
        // left the canvas, the preview is withdrawn.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        const QPointF link = pdfPoint(174, 110);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(link.x()), float(link.y())).kind == 2, 10000);
        QTest::mouseMove(m_window, QPoint(int(kWidth) + 50, 50)); // a touch screen alone
        const QString url = QString::fromLatin1(kSeamUrl);
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        const QRectF first = hovered.last().at(1).toRectF();
        QVERIFY(sameRect(first, linkItemRect(link)));
        // One finger pans 100 px up from a blank spot: the preview's place moves with the link.
        swipe(QPoint(400, 500), QPoint(400, 400));
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY(sameRect(hovered.last().at(1).toRectF(), first.translated(0, -100)));
        // Still the preview: a tap on the link at its new place opens it.
        QVERIFY(m_urls.urls.isEmpty());
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(m_urls.urls, QList<QUrl>({QUrl(url)}));
        // Previewed again, then panned until the link has left the canvas: withdrawn.
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        swipe(QPoint(400, 500), QPoint(400, 300));
        QVERIFY(linkItemRect(link).bottom() < 0.0);
        QCOMPARE(hovered.last().at(0).toString(), QString());
        QVERIFY(hovered.last().at(1).toRectF().isEmpty());
        // Back on the canvas, the link is not previewed again: the next tap previews it.
        swipe(QPoint(400, 300), QPoint(400, 500));
        QCOMPARE(hovered.last().at(0).toString(), QString());
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        QCOMPARE(m_urls.urls.size(), 1);
    }

    void a_view_change_under_a_resting_cursor_keeps_a_tap_preview()
    {
        // G57 review I1: a cursor resting on the canvas, not moving, takes nothing over. A wheel
        // scroll or zoom under it moves a tap's preview with its link, as a touch pan does, and
        // no longer withdraws it.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        const QPointF link = pdfPoint(174, 110);
        QTRY_VERIFY_WITH_TIMEOUT(
            m_canvas->backend()->link_at(0, float(link.x()), float(link.y())).kind == 2, 10000);
        const QPoint cursor(400, 300);
        QVERIFY(m_canvas->backend()
                    ->link_at(0, float(m_canvas->itemToPage(cursor).x()),
                        float(m_canvas->itemToPage(cursor).y()))
                    .kind
            == 0);
        QTest::mouseMove(m_window, cursor);
        const QString url = QString::fromLatin1(kSeamUrl);
        QSignalSpy hovered(m_canvas, &PageCanvas::linkHovered);
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(hovered.last().at(0).toString(), url);
        const QRectF first = hovered.last().at(1).toRectF();
        // One notch down scrolls 60 px.
        wheel(cursor, {0, -120});
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY(sameRect(hovered.last().at(1).toRectF(), first.translated(0, -60)));
        // Ctrl+wheel zooms about the cursor.
        const qreal zoom = m_canvas->zoom();
        wheel(cursor, {0, 120}, Qt::ControlModifier);
        QVERIFY(m_canvas->zoom() > zoom);
        QCOMPARE(hovered.last().at(0).toString(), url);
        QVERIFY(sameRect(hovered.last().at(1).toRectF(), linkItemRect(link)));
        // Still the preview: the second tap opens it.
        QVERIFY(m_urls.urls.isEmpty());
        QVERIFY2(tap(at(link)), kNoFingerHover);
        QCOMPARE(m_urls.urls, QList<QUrl>({QUrl(url)}));
    }

    void two_fingers_after_one_keep_the_gesture_running()
    {
        // E13 review M8: one finger to two and back is one gesture for the canvas.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        m_canvas->fit(QStringLiteral("width"));
        QPointingDevice *screen = m_touchScreen.get();
        QSignalSpy gesture(m_canvas, &PageCanvas::gestureActiveChanged);
        QTest::touchEvent(m_window, screen).press(0, {400, 400});
        QTest::touchEvent(m_window, screen).move(0, {400, 350});
        QTest::touchEvent(m_window, screen).stationary(0).press(1, {500, 350});
        QTest::touchEvent(m_window, screen).move(0, {380, 350}).move(1, {520, 350});
        QTest::touchEvent(m_window, screen).stationary(0).release(1, {520, 350});
        QTest::touchEvent(m_window, screen).move(0, {380, 300});
        QTest::touchEvent(m_window, screen).release(0, {380, 300});
        QCOMPARE(gesture.count(), 2); // on once, off once
        QVERIFY(!m_canvas->gestureActive());
    }

    void keys_match_as_a_qml_shortcut_does()
    {
        // E13 review M9: a two-chord binding, and shifted punctuation decided as a Shortcut on a
        // window decides it on this platform (QKeyMapper's combinations).
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        auto *settings = paperline::bridge::SettingsModelBase::instance();
        QCOMPARE(settings->setShortcut(QStringLiteral("page-next"), QStringLiteral("Ctrl+K, N")),
            QString());
        QTest::keyClick(m_window, Qt::Key_K, Qt::ControlModifier);
        QCOMPARE(sessionPage(), 0);
        QTest::keyClick(m_window, Qt::Key_N);
        QCOMPARE(sessionPage(), 1);
        // A key that continues nothing starts again: Ctrl+K, X, N is not the binding.
        QTest::keyClick(m_window, Qt::Key_K, Qt::ControlModifier);
        QTest::keyClick(m_window, Qt::Key_X);
        QTest::keyClick(m_window, Qt::Key_N);
        QCOMPARE(sessionPage(), 1);
        // The other bindings of page-next are gone; the old ones of page-prev still work.
        QTest::keyClick(m_window, Qt::Key_Left);
        QCOMPARE(sessionPage(), 0);
        // Shifted punctuation: the canvas acts exactly when a Shortcut with the same sequence
        // fires for the same key event.
        QWindow probe;
        probe.resize(200, 200);
        probe.show();
        for (const char *binding : {"Shift+1", "!", "Shift+!"}) {
            QCOMPARE(
                settings->setShortcut(QStringLiteral("page-next"), QString::fromLatin1(binding)),
                QString());
            for (const auto &[key, mods] : {std::pair{Qt::Key_Exclam, Qt::ShiftModifier},
                     std::pair{Qt::Key_1, Qt::ShiftModifier}}) {
                QShortcut shortcut(QKeySequence::fromString(QString::fromLatin1(binding)), &probe);
                QSignalSpy fired(&shortcut, &QShortcut::activated);
                probe.requestActivate();
                QVERIFY(QTest::qWaitForWindowActive(&probe));
                QTest::keyClick(&probe, key, mods);
                goToPage(0);
                m_window->requestActivate();
                QVERIFY(QTest::qWaitForWindowActive(m_window));
                m_canvas->forceActiveFocus();
                QTest::keyClick(m_window, key, mods);
                QVERIFY2((sessionPage() == 1) == (fired.count() == 1),
                    qPrintable(QStringLiteral("%1 with key %2: shortcut fired %3, canvas page %4")
                            .arg(QLatin1String(binding))
                            .arg(int(key))
                            .arg(fired.count())
                            .arg(sessionPage())));
                goToPage(0);
            }
        }
    }

    void a_window_shortcut_never_takes_the_canvas_keys()
    {
        // E13 review M10: while the canvas has focus its own keys never reach a window Shortcut
        // (E14 relies on it); keys it does not consume still do.
        QVERIFY(openOnCanvas(docOfKind(QStringLiteral("pdf"))));
        QShortcut right(QKeySequence(Qt::Key_Right), m_window);
        QShortcut esc(QKeySequence(Qt::Key_Escape), m_window);
        QSignalSpy rightFired(&right, &QShortcut::activated);
        QSignalSpy escFired(&esc, &QShortcut::activated);
        QTest::keyClick(m_window, Qt::Key_Right);
        QCOMPARE(sessionPage(), 1);
        QCOMPARE(rightFired.count(), 0);
        // Esc with nothing selected and no fullscreen to leave is not the canvas's.
        QTest::keyClick(m_window, Qt::Key_Escape);
        QCOMPARE(escFired.count(), 1);
        // With a selection, Esc clears it and the Shortcut stays quiet.
        goToPage(0);
        QTRY_COMPARE(m_canvas->page(), 0);
        const QPointF start = pdfPoint(49, 66);
        QTRY_VERIFY_WITH_TIMEOUT(hasText(start), 10000);
        QVERIFY(!selectBetween(start, pdfPoint(120, 66)).isEmpty());
        QTest::keyClick(m_window, Qt::Key_Escape);
        QVERIFY(!m_canvas->input()->hasSelection());
        QCOMPARE(escFired.count(), 1);
    }
};

PAPERLINE_TEST_MAIN(TestCanvasInput)
#include "tst_canvasinput.moc"
