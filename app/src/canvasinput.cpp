// SPDX-License-Identifier: AGPL-3.0-or-later
#include "canvasinput.h"

#include <QtCore/QLineF>
#include <QtCore/QLoggingCategory>
#include <QtCore/QStringList>
#include <QtGui/QClipboard>
#include <QtGui/QDesktopServices>
#include <QtGui/QGuiApplication>
#include <QtGui/QKeySequence>
#include <QtGui/QTextLayout>
#include <QtGui/qevent.h>
#include <QtQuick/QQuickWindow>

#include <algorithm>
#include <array>
#include <climits>
#include <cmath>
#include <limits>
#include <utility>

#include "pagecanvas.h"
#include "pl_bridge/src/settings.cxxqt.h"
#include "textlayout.h"

Q_STATIC_LOGGING_CATEGORY(lcCanvasInput, "paperline.canvas.input")

namespace {
using paperline::bridge::QuadF;

// VIEW-04, §4.4.3: logical pixels a wheel notch scrolls without pixelDelta, one notch's angle,
// and the zoom factor of one Ctrl+wheel notch.
constexpr qreal kNotchPx = 60.0;
constexpr qreal kNotchAngle = 120.0;
constexpr qreal kZoomPerNotch = 1.25;
// Ctrl+wheel notches taken from one event (a zoom past the canvas's limits is clamped anyway).
constexpr qreal kMaxNotches = 64.0;
// The wheel's gesture ends this long after its last event (PageCanvas then draws the settled
// view's tiles).
constexpr int kWheelEndMs = 100;
// After an edge flip, further edge refusals are ignored this long: one fling flips one page.
constexpr qint64 kFlipQuietMs = 300;
// Up and Down scroll this far.
constexpr qreal kArrowPx = 64.0;
// A press and release at most this far apart (logical px) are a click; a move further starts a
// drag (a selection on text, else a pan).
constexpr qreal kClickSlop = 4.0;
// A find hit's page and quads are waited for at most this long.
constexpr qint64 kRevealWithinMs = 5000;
// A URL scheme is logged at most this long.
constexpr qsizetype kSchemeLogChars = 16;
// Far enough to reach the page's bottom edge from anywhere (PageCanvas clamps the view).
constexpr qreal kToBottom = 1e9;

// Text domains for textAt: any (a press: typed text first, then the PDF text layer), or one only
// (a drag's head stays in its anchor's domain).
constexpr int kAnyText = 0;
constexpr int kPdfText = -1;
constexpr int kTypedText = 1;

// The §4.10 document actions the canvas owns, with their defaults (logic::shortcuts::ACTIONS),
// used when there is no SettingsModel instance.
struct Binding
{
    const char *action;
    std::array<const char *, 2> keys;
};
constexpr std::array<Binding, 7> kNavigation = {{
    {"page-prev", {"PgUp", "Left"}},
    {"page-next", {"PgDown", "Right"}},
    {"page-first", {"Home", nullptr}},
    {"page-last", {"End", nullptr}},
    {"fullscreen", {"F11", nullptr}},
    {"copy", {"Ctrl+C", nullptr}},
    {"leave-mode", {"Esc", nullptr}},
}};

QuadF quadOf(const QRectF &r)
{
    QuadF q{};
    const std::array<float, 8> p = {float(r.left()), float(r.top()), float(r.right()),
        float(r.top()), float(r.left()), float(r.bottom()), float(r.right()), float(r.bottom())};
    std::copy(p.begin(), p.end(), std::begin(q.p));
    return q;
}

QRectF boundsOf(const QuadF &q)
{
    qreal x0 = q.p[0];
    qreal x1 = q.p[0];
    qreal y0 = q.p[1];
    qreal y1 = q.p[1];
    for (int i = 2; i < 8; i += 2) {
        x0 = std::min<qreal>(x0, q.p[i]);
        x1 = std::max<qreal>(x1, q.p[i]);
        y0 = std::min<qreal>(y0, q.p[i + 1]);
        y1 = std::max<qreal>(y1, q.p[i + 1]);
    }
    return QRectF(QPointF(x0, y0), QPointF(x1, y1));
}

bool finite(QPointF p)
{
    return std::isfinite(p.x()) && std::isfinite(p.y());
}

bool finite(const QRectF &r)
{
    return finite(r.topLeft()) && finite(r.bottomRight());
}

QString fromRust(const rust::String &s)
{
    return QString::fromUtf8(s.data(), qsizetype(s.size()));
}

// The Unicode scalar value offset of UTF-16 position `pos` in `text` (E12's offsets: the screen
// text's stand-ins replace one unit for one, so it counts as the export text does).
int scalarOf(const QString &text, int pos)
{
    const int end = std::clamp(pos, 0, int(text.size()));
    int n = end;
    for (int i = 1; i < end; ++i) {
        if (text.at(i).isLowSurrogate() && text.at(i - 1).isHighSurrogate()) {
            --n;
        }
    }
    return n;
}

// Scalar values `from .. to` of `text` (clamped).
QString scalars(const QString &text, qint64 from, qint64 to)
{
    qint64 k = 0;
    qsizetype start = text.size();
    qsizetype end = text.size();
    for (qsizetype i = 0; i <= text.size(); ++i) {
        if (k == from && start == text.size()) {
            start = i;
        }
        if (k == to) {
            end = i;
            break;
        }
        if (i == text.size()) {
            break;
        }
        if (!(text.at(i).isHighSurrogate() && i + 1 < text.size()
                && text.at(i + 1).isLowSurrogate())) {
            ++k;
        } else {
            ++i;
            ++k;
        }
    }
    return start < end ? text.sliced(start, end - start) : QString();
}

// The distance from `v` to the interval [lo, hi] (0 inside).
qreal outside(qreal v, qreal lo, qreal hi)
{
    return v < lo ? lo - v : (v > hi ? v - hi : 0.0);
}
} // namespace

CanvasInput::CanvasInput(PageCanvas *canvas)
    : QObject(canvas)
    , m_canvas(canvas)
{
    m_wheelEnd.setSingleShot(true);
    m_wheelEnd.setInterval(kWheelEndMs);
    connect(&m_wheelEnd, &QTimer::timeout, this, [this] { end(kWheelSource); });
    connect(canvas, &PageCanvas::sessionChanged, this, &CanvasInput::onSessionChanged);
    connect(canvas, &PageCanvas::sessionIdChanged, this, [this] {
        clearSelection();
        setHover({});
    });
    connect(canvas, &PageCanvas::pageChanged, this, &CanvasInput::onPageChanged);
    connect(canvas, &PageCanvas::centerChanged, this, &CanvasInput::onViewChanged);
    connect(canvas, &PageCanvas::zoomChanged, this, &CanvasInput::onViewChanged);
    connect(this, &CanvasInput::linkHovered, canvas, &PageCanvas::linkHovered);
    connect(this, &CanvasInput::selectionChanged, canvas, &PageCanvas::selectionChanged);
}

// The canvas is its parent and is being destroyed: nothing here touches it.
CanvasInput::~CanvasInput() = default;

// --- session, page and view

void CanvasInput::onSessionChanged()
{
    for (const auto &c : std::as_const(m_sessionConnections)) {
        disconnect(c);
    }
    m_sessionConnections.clear();
    clearSelection();
    setHover({});
    m_revealPending = false;
    m_bottomOf = -1;
    m_session = m_canvas->session();
    if (m_session == nullptr) {
        return;
    }
    // Connected by name: the session is a QObject whose class this file does not include.
    const QMetaObject *meta = m_session->metaObject();
    const auto connectTo = [&](const char *signal, const char *slot) {
        const int index = meta->indexOfSignal(signal);
        if (index >= 0) {
            m_sessionConnections.append(connect(m_session, meta->method(index), this,
                metaObject()->method(metaObject()->indexOfSlot(slot))));
        }
    };
    connectTo("findIndexChanged()", "onFindIndexChanged()");
    connectTo("renderReady()", "tryReveal()");
}

void CanvasInput::onPageChanged()
{
    // Selection and link outline belong to the page that was shown.
    clearSelection();
    setHover({});
    const int page = m_canvas->page();
    if (m_bottomOf != page) {
        m_bottomOf = -1; // another page came instead of a backward flip's
    }
    // PageCanvas places the new page's view after it signals the change: continue then.
    QMetaObject::invokeMethod(this, [this, page] { afterPageChanged(page); }, Qt::QueuedConnection);
}

void CanvasInput::afterPageChanged(int page)
{
    if (page != m_canvas->page()) {
        return; // a later change has its own call
    }
    if (m_bottomOf == page) {
        m_bottomOf = -1;
        m_canvas->scrollBy(0.0, kToBottom); // a backward flip shows the page's bottom edge
    }
    if (m_pointerIn && m_drag == Drag::None) {
        setHover(linkAt(m_hoverPos));
    }
    tryReveal();
}

void CanvasInput::onViewChanged()
{
    // The hovered link moved with the view: report its new place, or that the pointer left it.
    if (!m_pointerIn || m_drag != Drag::None) {
        return;
    }
    const Link link = linkAt(m_hoverPos);
    if (link == m_hover && link.kind != 0) {
        const QRectF r(m_canvas->pageToItem(link.rect.topLeft()),
            m_canvas->pageToItem(link.rect.bottomRight()));
        emit linkHovered(link.kind == 1 ? QStringLiteral("page:%1").arg(link.page + 1) : link.uri,
            r.normalized());
        return;
    }
    setHover(link);
}

// --- find (VIEW-15)

void CanvasInput::onFindIndexChanged()
{
    if (m_session == nullptr || m_session->property("findIndex").toInt() <= 0) {
        m_revealPending = false;
        return;
    }
    m_revealPending = true;
    m_revealSince.start();
    tryReveal();
}

void CanvasInput::tryReveal()
{
    if (!m_revealPending) {
        return;
    }
    if (m_revealSince.elapsed() > kRevealWithinMs) {
        m_revealPending = false;
        return;
    }
    // E10 moves the session to the hit's page first; the canvas follows a moment later.
    if (m_session != nullptr && m_session->property("currentPage").toInt() != m_canvas->page()) {
        return;
    }
    const quint32 page = quint32(m_canvas->page());
    const rust::Vec<QuadF> quads = m_canvas->backend()->find_quads(page);
    if (!quads.empty()) {
        m_revealPending = false;
        m_canvas->ensureVisible(boundsOf(quads[0]));
        return;
    }
    if (!typedLaidOut()) {
        return; // the typed hits' rectangles come with the layout (textLaidOut)
    }
    const auto hits = m_canvas->backend()->text_find_hits(page);
    if (hits.empty() || hits[0].paragraph > quint32(INT_MAX) || hits[0].start > quint32(INT_MAX)
        || hits[0].len > quint32(INT_MAX)) {
        return;
    }
    const std::vector<QRectF> rects = m_canvas->textLayout().rects(
        int(hits[0].paragraph), int(hits[0].start), int(hits[0].len));
    if (!rects.empty()) {
        m_revealPending = false;
        m_canvas->ensureVisible(rects.front());
    }
}

void CanvasInput::textLaidOut()
{
    // Typed positions name paragraphs and offsets of the layout that was replaced.
    if (m_selected && m_anchor.paragraph >= 0) {
        clearSelection();
    }
    if (m_drag == Drag::Selecting && m_pressText && m_pressText->paragraph >= 0) {
        m_drag = Drag::None;
        m_pressText.reset();
    }
    tryReveal();
}

// --- gestures and scrolling

void CanvasInput::begin(Source source)
{
    if (m_gestures == 0) {
        m_canvas->beginGesture();
    }
    m_gestures |= source;
}

void CanvasInput::end(Source source)
{
    if ((m_gestures & source) == 0) {
        return;
    }
    m_gestures &= std::uint8_t(~source);
    if (m_gestures == 0) {
        m_canvas->endGesture();
    }
}

void CanvasInput::scroll(qreal dx, qreal dy)
{
    if (m_canvas->panLock()) {
        dx = 0.0; // OD-E13-1: vertical scrolling only
    }
    if (dx == 0.0 && dy == 0.0) {
        return;
    }
    m_revealPending = false;
    const bool moved = m_canvas->scrollBy(dx, dy);
    if (!moved && dy != 0.0 && std::abs(dy) >= std::abs(dx)) {
        edgeFlip(dy > 0.0 ? 1 : -1);
    }
}

void CanvasInput::edgeFlip(int direction)
{
    if (m_lastFlip.isValid() && m_lastFlip.elapsed() < kFlipQuietMs) {
        return;
    }
    const int target = currentPage() + direction;
    if (target < 0 || target >= pageCount()) {
        return;
    }
    m_lastFlip.start();
    m_bottomOf = direction < 0 ? target : -1;
    goToPage(target);
}

void CanvasInput::pan(QPointF delta)
{
    const qreal dx = m_canvas->panLock() ? 0.0 : -delta.x();
    const qreal dy = -delta.y();
    if (dx == 0.0 && dy == 0.0) {
        return;
    }
    m_revealPending = false;
    m_canvas->scrollBy(dx, dy);
}

void CanvasInput::goToPage(int page)
{
    // CA65: pages change only through the session's goToPage (the canvas follows its
    // pageChanged); a canvas bound by session id alone (tests) shows the page itself.
    if (m_session != nullptr) {
        QMetaObject::invokeMethod(m_session, "goToPage", Qt::DirectConnection, Q_ARG(int, page));
    } else {
        m_canvas->setPage(page);
    }
}

int CanvasInput::currentPage() const
{
    return m_session != nullptr ? m_session->property("currentPage").toInt() : m_canvas->page();
}

int CanvasInput::pageCount() const
{
    if (m_session != nullptr) {
        return m_session->property("pageCount").toInt();
    }
    // Without a session: the pages the backend describes, found in O(log n) calls.
    auto *backend = m_canvas->backend();
    const auto exists = [backend](int n) { return backend->page_geometry(quint32(n)).valid; };
    if (!exists(0)) {
        return 0;
    }
    int lo = 0; // exists
    int hi = 1;
    while (hi < (1 << 24) && exists(hi)) {
        lo = hi;
        hi *= 2;
    }
    while (hi - lo > 1) {
        const int mid = lo + (hi - lo) / 2;
        (exists(mid) ? lo : hi) = mid;
    }
    return lo + 1;
}

void CanvasInput::toggleFullscreen()
{
    QQuickWindow *w = m_canvas->window();
    if (w == nullptr) {
        return;
    }
    if (w->visibility() == QWindow::FullScreen) {
        // Back to the visibility it had before (VIEW-05).
        const QWindow::Visibility before = m_beforeFullscreen;
        w->setVisibility(before == QWindow::Maximized ? QWindow::Maximized : QWindow::Windowed);
    } else {
        m_beforeFullscreen = w->visibility();
        w->setVisibility(QWindow::FullScreen);
    }
}

// --- wheel, pinch, touch

bool CanvasInput::wheel(QWheelEvent *event)
{
    const QPoint angle = event->angleDelta();
    const QPoint pixels = event->pixelDelta();
    const Qt::KeyboardModifiers mods = event->modifiers();
    if (mods & Qt::ControlModifier) {
        // Ctrl+wheel zooms about the pointer, 1.25 per notch.
        const qreal notches = std::clamp(qreal(angle.y()) / kNotchAngle, -kMaxNotches, kMaxNotches);
        if (notches != 0.0) {
            m_revealPending = false;
            begin(kWheelSource);
            m_wheelEnd.start();
            m_canvas->zoomAt(std::pow(kZoomPerNotch, notches), event->position());
        }
        return true;
    }
    qreal dx = 0.0;
    qreal dy = 0.0;
    if (!pixels.isNull()) {
        dx = -qreal(pixels.x());
        dy = -qreal(pixels.y());
    } else {
        dx = -qreal(angle.x()) / kNotchAngle * kNotchPx;
        dy = -qreal(angle.y()) / kNotchAngle * kNotchPx;
    }
    if ((mods & Qt::ShiftModifier) && dx == 0.0) {
        std::swap(dx, dy); // Shift+wheel scrolls horizontally
    }
    if (dx == 0.0 && dy == 0.0) {
        return true;
    }
    begin(kWheelSource);
    m_wheelEnd.start();
    scroll(dx, dy);
    return true;
}

bool CanvasInput::nativeGesture(QNativeGestureEvent *event)
{
    switch (event->gestureType()) {
    case Qt::BeginNativeGesture:
        begin(kPinchSource);
        return true;
    case Qt::EndNativeGesture:
        end(kPinchSource);
        return true;
    case Qt::ZoomNativeGesture: {
        const qreal factor = 1.0 + event->value();
        if (std::isfinite(factor) && factor > 0.0) {
            m_revealPending = false;
            m_canvas->zoomAt(factor, event->position());
        }
        return true;
    }
    default:
        return false;
    }
}

bool CanvasInput::touch(QTouchEvent *event)
{
    const bool over = event->type() == QEvent::TouchEnd || event->type() == QEvent::TouchCancel;
    QPointF down[2];
    int count = 0;
    if (!over) {
        for (const QEventPoint &p : event->points()) {
            if (p.state() != QEventPoint::State::Released) {
                if (count < 2) {
                    down[count] = m_canvas->mapFromScene(p.scenePosition());
                }
                ++count;
            }
        }
    }
    if (count >= 2) {
        // Two fingers: the ratio of their distances zooms about their midpoint, which pans.
        const qreal distance = QLineF(down[0], down[1]).length();
        const QPointF mid = (down[0] + down[1]) / 2.0;
        if (m_touchPanning) {
            m_touchPanning = false;
            end(kTouchSource);
        }
        if (!m_pinching) {
            m_pinching = true;
            begin(kPinchSource);
        } else if (m_pinchDistance > 0.0 && distance > 0.0) {
            pan(mid - m_touchPoint);
            m_revealPending = false;
            m_canvas->zoomAt(distance / m_pinchDistance, mid);
        }
        m_pinchDistance = distance;
        m_touchPoint = mid;
    } else if (count == 1) {
        // One finger pans (from where it is when the pinch before it ended).
        if (m_pinching) {
            m_pinching = false;
            end(kPinchSource);
        }
        if (!m_touchPanning) {
            m_touchPanning = true;
            begin(kTouchSource);
        } else {
            pan(down[0] - m_touchPoint);
        }
        m_touchPoint = down[0];
    } else {
        cancel();
    }
    return true;
}

// --- mouse

bool CanvasInput::press(QMouseEvent *event)
{
    const Qt::MouseButton button = event->button();
    if (button != Qt::LeftButton && button != Qt::MiddleButton) {
        return false;
    }
    if (m_drag != Drag::None) {
        return true; // another button during a drag: the drag goes on
    }
    m_button = button;
    m_pressPos = event->position();
    m_lastPos = m_pressPos;
    if (button == Qt::MiddleButton) {
        // A middle drag pans, over text too.
        m_drag = Drag::Panning;
        begin(kDragSource);
        return true;
    }
    m_pressText = textAt(m_pressPos, false, kAnyText);
    m_pressLink = linkAt(m_pressPos);
    m_drag = Drag::Pending;
    return true;
}

bool CanvasInput::move(QMouseEvent *event)
{
    if (m_drag == Drag::None) {
        return false;
    }
    const QPointF pos = event->position();
    if (m_drag == Drag::Pending) {
        if (QLineF(m_pressPos, pos).length() <= kClickSlop) {
            return true;
        }
        if (m_pressText) {
            m_drag = Drag::Selecting;
        } else {
            m_drag = Drag::Panning;
            begin(kDragSource);
        }
    }
    if (m_drag == Drag::Selecting && m_pressText) {
        const int domain = m_pressText->paragraph < 0 ? kPdfText : kTypedText;
        const std::optional<TextPos> head = textAt(pos, true, domain);
        setSelection(*m_pressText, head.value_or(m_selected ? m_head : *m_pressText));
    } else if (m_drag == Drag::Panning) {
        pan(pos - m_lastPos);
    }
    m_lastPos = pos;
    return true;
}

bool CanvasInput::release(QMouseEvent *event)
{
    if (m_drag == Drag::None) {
        return false;
    }
    if (event->button() != m_button) {
        return true;
    }
    if (m_drag == Drag::Pending && QLineF(m_pressPos, event->position()).length() > kClickSlop) {
        move(event); // moved past the slop without a move event: a drag after all
    }
    const Drag drag = std::exchange(m_drag, Drag::None);
    m_button = Qt::NoButton;
    if (drag == Drag::Panning) {
        end(kDragSource);
    } else if (drag == Drag::Selecting) {
        // The X11/Wayland primary selection holds what was selected, as elsewhere on the desktop.
        QClipboard *clipboard = QGuiApplication::clipboard();
        if (m_selected && clipboard != nullptr && clipboard->supportsSelection()) {
            clipboard->setText(selectedText(), QClipboard::Selection);
        }
    } else if (drag == Drag::Pending) {
        // A click: it clears the selection, and follows the link it was made on.
        clearSelection();
        const Link link = linkAt(event->position());
        if (link.kind != 0 && link == m_pressLink) {
            activate(link);
        }
    }
    m_pressText.reset();
    m_pressLink = {};
    return true;
}

void CanvasInput::cancel()
{
    if (m_drag == Drag::Panning) {
        end(kDragSource);
    }
    m_drag = Drag::None;
    m_button = Qt::NoButton;
    m_pressText.reset();
    m_pressLink = {};
    if (m_pinching) {
        end(kPinchSource);
    }
    if (m_touchPanning) {
        end(kTouchSource);
    }
    m_pinching = false;
    m_touchPanning = false;
    m_pinchDistance = 0.0;
}

// --- links (VIEW-09)

bool CanvasInput::hover(QHoverEvent *event)
{
    if (event->type() == QEvent::HoverLeave) {
        m_pointerIn = false;
        setHover({});
        return true;
    }
    m_pointerIn = true;
    m_hoverPos = event->position();
    if (m_drag == Drag::None) {
        setHover(linkAt(m_hoverPos));
    }
    return true;
}

CanvasInput::Link CanvasInput::linkAt(QPointF itemPoint) const
{
    const QPointF p = m_canvas->itemToPage(itemPoint);
    if (!finite(p)) {
        return {};
    }
    const paperline::bridge::LinkHit hit
        = m_canvas->backend()->link_at(quint32(m_canvas->page()), float(p.x()), float(p.y()));
    const QRectF rect(hit.x, hit.y, hit.w, hit.h);
    if ((hit.kind != 1 && hit.kind != 2) || !finite(rect)) {
        return {};
    }
    Link link;
    link.kind = hit.kind;
    link.page = hit.page;
    link.uri = hit.kind == 2 ? fromRust(hit.uri) : QString();
    link.rect = rect;
    return link;
}

void CanvasInput::setHover(const Link &link)
{
    if (link == m_hover) {
        return;
    }
    m_hover = link;
    if (link.kind == 0) {
        m_canvas->unsetCursor();
        m_canvas->setOverlay(PageCanvas::Overlay::LinkHover, {});
        emit linkHovered(QString(), QRectF());
        return;
    }
    m_canvas->setCursor(Qt::PointingHandCursor);
    m_canvas->setOverlay(PageCanvas::Overlay::LinkHover, {quadOf(link.rect)});
    const QRectF r(
        m_canvas->pageToItem(link.rect.topLeft()), m_canvas->pageToItem(link.rect.bottomRight()));
    // E14's preview reads a page link as the page number the user sees (1-based).
    emit linkHovered(
        link.kind == 1 ? QStringLiteral("page:%1").arg(link.page + 1) : link.uri, r.normalized());
}

void CanvasInput::activate(const Link &link)
{
    if (link.kind == 1) {
        m_bottomOf = -1;
        goToPage(int(std::min<quint32>(link.page, quint32(INT_MAX))));
        return;
    }
    const QUrl url(link.uri, QUrl::StrictMode);
    if (openable(url)) {
        QDesktopServices::openUrl(url);
    } else {
        // CA27: anything else is ignored; the log names the scheme only.
        qCInfo(lcCanvasInput, "a link was not opened (scheme \"%s\")",
            qPrintable(url.scheme().left(kSchemeLogChars)));
    }
}

bool CanvasInput::openable(const QUrl &url)
{
    if (!url.isValid() || url.isEmpty()) {
        return false;
    }
    const QString scheme = url.scheme(); // QUrl keeps schemes in lower case
    if (scheme == u"http" || scheme == u"https") {
        return !url.host().isEmpty();
    }
    if (scheme == u"mailto") {
        return !url.path().isEmpty();
    }
    return false;
}

// --- keys (§4.10)

QString CanvasInput::navigationAction(const QKeyEvent *event)
{
    if (event == nullptr) {
        return {};
    }
    const int key = event->key();
    if (key == 0 || key == Qt::Key_unknown || key == Qt::Key_Shift || key == Qt::Key_Control
        || key == Qt::Key_Alt || key == Qt::Key_Meta || key == Qt::Key_AltGr) {
        return {};
    }
    // A keypad key counts as its main-keyboard twin.
    const QKeySequence pressed(
        QKeyCombination(event->modifiers() & ~Qt::KeypadModifier, Qt::Key(key)));
    auto *settings = paperline::bridge::SettingsModelBase::instance();
    for (const Binding &b : kNavigation) {
        const QString action = QString::fromLatin1(b.action);
        QStringList keys;
        if (settings != nullptr) {
            keys = settings->shortcutSequences(action);
        } else {
            for (const char *k : b.keys) {
                if (k != nullptr) {
                    keys.append(QString::fromLatin1(k));
                }
            }
        }
        for (const QString &k : std::as_const(keys)) {
            const QKeySequence bound = QKeySequence::fromString(k, QKeySequence::PortableText);
            if (!bound.isEmpty() && pressed.matches(bound) == QKeySequence::ExactMatch) {
                return action;
            }
        }
    }
    return {};
}

bool CanvasInput::key(QKeyEvent *event)
{
    const bool act = event->type() == QEvent::KeyPress;
    if (!act && event->type() != QEvent::ShortcutOverride) {
        return false;
    }
    const QString action = navigationAction(event);
    if (!action.isEmpty()) {
        return keyAction(action, act);
    }
    const Qt::KeyboardModifiers mods = event->modifiers() & ~Qt::KeypadModifier;
    if ((event->key() == Qt::Key_Up || event->key() == Qt::Key_Down) && mods == Qt::NoModifier) {
        if (act) {
            scroll(0.0, event->key() == Qt::Key_Down ? kArrowPx : -kArrowPx);
        }
        return true;
    }
    return false;
}

bool CanvasInput::keyAction(const QString &action, bool act)
{
    if (action == u"copy") {
        if (!m_selected) {
            return false; // nothing of the canvas's to copy
        }
        if (act) {
            QGuiApplication::clipboard()->setText(selectedText());
        }
        return true;
    }
    if (action == u"leave-mode") {
        // Leaves the selection, then fullscreen.
        QQuickWindow *w = m_canvas->window();
        if (!m_selected && (w == nullptr || w->visibility() != QWindow::FullScreen)) {
            return false;
        }
        if (act) {
            if (m_selected) {
                clearSelection();
            } else {
                toggleFullscreen();
            }
        }
        return true;
    }
    if (action == u"fullscreen") {
        if (m_canvas->window() == nullptr) {
            return false;
        }
        if (act) {
            toggleFullscreen();
        }
        return true;
    }
    if (act) {
        m_revealPending = false;
        m_bottomOf = -1;
        const int current = currentPage();
        const int last = pageCount() - 1;
        int target = current;
        if (action == u"page-prev") {
            target = current - 1;
        } else if (action == u"page-next") {
            target = current + 1;
        } else if (action == u"page-first") {
            target = 0;
        } else if (action == u"page-last") {
            target = last;
        }
        if (target >= 0 && target <= last && target != current) {
            goToPage(target);
        }
    }
    return true;
}

// --- selection (VIEW-10)

bool CanvasInput::typedLaidOut() const
{
    const PageCanvas::TextKey &k = m_canvas->m_textKey;
    return k.present && !k.hidden && k.page == m_canvas->m_page
        && k.session == m_canvas->m_sessionId && !m_canvas->m_text.layouts().empty();
}

std::optional<CanvasInput::TextPos> CanvasInput::textAt(
    QPointF itemPoint, bool nearest, int domain) const
{
    const QPointF p = m_canvas->itemToPage(itemPoint);
    if (!finite(p)) {
        return std::nullopt;
    }
    if (domain != kPdfText && typedLaidOut()) {
        if (auto hit = typedHit(m_canvas->m_text, p, nearest)) {
            return hit;
        }
    }
    if (domain == kTypedText) {
        return std::nullopt;
    }
    auto *backend = m_canvas->backend();
    const quint32 page = quint32(m_canvas->page());
    const std::int32_t hit = backend->text_hit(page, float(p.x()), float(p.y()));
    if (hit < 0) {
        return std::nullopt;
    }
    if (!nearest) {
        // A press on a character: text_hit also answers for a point level with a line far past
        // its end, which is paper, not text. Within half the character's height of its box.
        const rust::Vec<QuadF> quads = backend->selection_quads(page, quint32(hit), quint32(hit));
        if (!quads.empty()) {
            const QRectF box = boundsOf(quads[0]);
            const qreal slop = box.height() / 2.0;
            if (outside(p.x(), box.left(), box.right()) > slop
                || outside(p.y(), box.top(), box.bottom()) > slop) {
                return std::nullopt;
            }
        }
    }
    return TextPos{-1, hit};
}

void CanvasInput::setSelection(TextPos anchor, TextPos head)
{
    const bool changed = !m_selected || anchor != m_anchor || head != m_head;
    if (!changed) {
        return;
    }
    m_selected = true;
    m_anchor = anchor;
    m_head = head;
    std::vector<QuadF> quads;
    if (anchor.paragraph < 0) {
        const rust::Vec<QuadF> pdf = m_canvas->backend()->selection_quads(
            quint32(m_canvas->page()), quint32(anchor.offset), quint32(head.offset));
        quads.assign(pdf.begin(), pdf.end());
    } else {
        for (const QRectF &r : typedRects(m_canvas->m_text, anchor, head)) {
            quads.push_back(quadOf(r));
        }
    }
    m_canvas->setOverlay(PageCanvas::Overlay::Selection, std::move(quads));
    emit selectionChanged(true);
}

bool CanvasInput::hasSelection() const
{
    return m_selected;
}

QString CanvasInput::selectedText() const
{
    if (!m_selected) {
        return {};
    }
    if (m_anchor.paragraph < 0) {
        return fromRust(m_canvas->backend()->copy_selection(
            quint32(m_canvas->page()), quint32(m_anchor.offset), quint32(m_head.offset)));
    }
    return typedText(m_canvas->m_text, m_anchor, m_head);
}

void CanvasInput::clearSelection()
{
    if (!m_selected) {
        return;
    }
    m_selected = false;
    m_canvas->setOverlay(PageCanvas::Overlay::Selection, {});
    emit selectionChanged(false);
}

// --- typed text in E12's layout

std::optional<CanvasInput::TextPos> CanvasInput::typedHit(
    const TextLayoutEngine &layout, QPointF point, bool nearest)
{
    if (!finite(point)) {
        return std::nullopt;
    }
    // The line under the point (a press), or the nearest one, across first, then along (a drag).
    struct Best
    {
        qreal across;
        qreal along;
        int paragraph;
        QTextLine line;
    };
    std::optional<Best> best;
    const auto &layouts = layout.layouts();
    for (std::size_t i = 0; i < layouts.size(); ++i) {
        const QTextLayout &l = *layouts[i];
        const QPointF origin = l.position();
        for (int k = 0; k < l.lineCount(); ++k) {
            const QTextLine line = l.lineAt(k);
            if (line.textLength() <= 0) {
                continue;
            }
            const qreal top = origin.y() + line.y();
            const qreal a = origin.x() + line.cursorToX(line.textStart());
            const qreal b = origin.x() + line.cursorToX(line.textStart() + line.textLength());
            const qreal across = outside(point.y(), top, top + line.height());
            const qreal along = outside(point.x(), std::min(a, b), std::max(a, b));
            if (!nearest && (across > 0.0 || along > 0.0)) {
                continue;
            }
            if (!best || across < best->across || (across == best->across && along < best->along)) {
                best = Best{across, along, int(i), line};
            }
        }
    }
    if (!best) {
        return std::nullopt;
    }
    const QTextLayout &l = *layouts[std::size_t(best->paragraph)];
    const QTextLine &line = best->line;
    const int first = line.textStart();
    const int last = first + line.textLength() - 1;
    const int at = std::clamp(
        line.xToCursor(point.x() - l.position().x(), QTextLine::CursorOnCharacter), first, last);
    return TextPos{best->paragraph, scalarOf(l.text(), at)};
}

std::vector<QRectF> CanvasInput::typedRects(const TextLayoutEngine &layout, TextPos a, TextPos b)
{
    if (b < a) {
        std::swap(a, b);
    }
    std::vector<QRectF> out;
    if (a.paragraph < 0) {
        return out;
    }
    const int last = std::min(b.paragraph, int(layout.layouts().size()) - 1);
    for (int p = a.paragraph; p <= last; ++p) {
        const qint64 from = p == a.paragraph ? std::max(a.offset, 0) : 0;
        const qint64 to = p == b.paragraph ? qint64(b.offset) + 1 : qint64(INT_MAX);
        if (to <= from) {
            continue;
        }
        const std::vector<QRectF> rects
            = layout.rects(p, int(from), int(std::min<qint64>(to - from, INT_MAX)));
        out.insert(out.end(), rects.begin(), rects.end());
    }
    return out;
}

QString CanvasInput::typedText(const TextLayoutEngine &layout, TextPos a, TextPos b)
{
    if (b < a) {
        std::swap(a, b);
    }
    QString out;
    if (a.paragraph < 0) {
        return out;
    }
    // The laid-out lines carry the export string of each run segment (TextLineDesc.text), with
    // its first character and length; markers have no characters.
    for (const paperline::bridge::TextLineDesc &line : layout.lines()) {
        const qint64 p = line.paragraph;
        if (line.char_count == 0 || p < a.paragraph || p > b.paragraph) {
            continue;
        }
        const qint64 first = line.first_char;
        const qint64 end = first + line.char_count;
        const qint64 from = p == a.paragraph ? std::max(a.offset, 0) : 0;
        const qint64 to
            = p == b.paragraph ? qint64(b.offset) + 1 : std::numeric_limits<qint64>::max();
        const qint64 s = std::max(first, from);
        const qint64 e = std::min(end, to);
        if (s >= e) {
            continue;
        }
        QString piece = scalars(fromRust(line.text), s - first, e - first);
        if (s == 0 && p > 0) {
            // A paragraph's starting "\n" (its offset 0, laid out and exported as a space) joins
            // it to the paragraph before; a selection that starts on it leaves it out.
            if (piece.startsWith(u' ')) {
                piece.remove(0, 1);
            }
            if (p != a.paragraph) {
                piece.prepend(u'\n');
            }
        }
        out += piece;
    }
    return out;
}
