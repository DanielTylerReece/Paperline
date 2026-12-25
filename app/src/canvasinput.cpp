// SPDX-License-Identifier: AGPL-3.0-or-later
#include "canvasinput.h"

#include <QtCore/QLineF>
#include <QtCore/QLoggingCategory>
#include <QtCore/QStringList>
#include <QtCore/QUrlQuery>
#include <QtGui/QClipboard>
#include <QtGui/QDesktopServices>
#include <QtGui/QGuiApplication>
#include <QtGui/QKeySequence>
#include <QtGui/QTextLayout>
#include <QtGui/private/qkeymapper_p.h>
#include <QtGui/qevent.h>
#include <QtQuick/QQuickWindow>

#include <algorithm>
#include <array>
#include <climits>
#include <cmath>
#include <limits>
#include <optional>
#include <utility>
#include <vector>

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
// The current find hit's page and geometry are waited for at most this long.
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
    connect(canvas, &PageCanvas::panLockChanged, this, [this] { m_lockColumn.reset(); });
    connect(canvas, &QQuickItem::windowChanged, this, &CanvasInput::onWindowChanged);
    connect(this, &CanvasInput::linkHovered, canvas, &PageCanvas::linkHovered);
    connect(this, &CanvasInput::selectionChanged, canvas, &PageCanvas::selectionChanged);
    onWindowChanged(canvas->window());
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
    // E10 publishes the current hit (its page and its place among the page's hits) before
    // findIndex, and signals a move to the same hit again.
    connectTo("findIndexChanged()", "onFindChanged()");
    connectTo("findHitPageChanged()", "onFindChanged()");
    connectTo("findHitOrdinalChanged()", "onFindChanged()");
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
    returnToColumn(); // a page change ends a find's excursion from the pan-locked column
    if (m_pointerIn && m_drag == Drag::None) {
        setHover(linkAt(m_hoverPos));
    }
    tryReveal();
}

void CanvasInput::onViewChanged()
{
    if (m_tapPreview) {
        // A tap's preview moves with its link, whatever pointer rests on the canvas: only a
        // pointer that moves takes it over (G57). Once the link has left the canvas the preview
        // is withdrawn, so that LinkPreview is never placed beside a link no one can see.
        const QRectF r = itemRect(m_hover);
        if (r.right() > 0.0 && r.left() < m_canvas->width() && r.bottom() > 0.0
            && r.top() < m_canvas->height()) {
            emitHover(m_hover);
        } else {
            setHover({});
        }
        return;
    }
    // The hovered link moved with the view: report its new place, or that the pointer left it.
    if (!m_pointerIn || m_drag != Drag::None) {
        return;
    }
    const Link link = linkAt(m_hoverPos);
    if (link == m_hover && link.kind != 0) {
        emitHover(link);
        return;
    }
    setHover(link);
}

void CanvasInput::onWindowChanged(QQuickWindow *window)
{
    disconnect(m_windowVisibility);
    if (window == nullptr) {
        return;
    }
    // The state fullscreen returns to, however fullscreen was entered (F11, E14, the window
    // manager): the last windowed or maximized state the window had.
    const auto track = [this](QWindow::Visibility v) {
        if (v == QWindow::Windowed || v == QWindow::Maximized) {
            m_beforeFullscreen = v;
        }
    };
    track(window->visibility());
    m_windowVisibility = connect(window, &QWindow::visibilityChanged, this, track);
}

// --- find (VIEW-15)

void CanvasInput::onFindChanged()
{
    if (m_session == nullptr || m_session->property("findIndex").toInt() <= 0) {
        // The find closed (or found nothing): the view goes back to the pan-locked column.
        m_revealPending = false;
        returnToColumn();
        return;
    }
    m_revealPending = true;
    m_revealSince.start();
    tryReveal();
}

void CanvasInput::reveal(const QRectF &pageRect)
{
    // OD-E13-1: pan lock keeps the view in its column, but a find hit beside it is shown all the
    // same (find wins). The column is remembered; the view returns to it when the find closes or
    // the page changes, and a user pan or scroll may move back towards it (never past it).
    const qreal x = m_canvas->center().x();
    m_canvas->ensureVisible(pageRect);
    if (m_canvas->panLock() && !m_lockColumn && m_canvas->center().x() != x) {
        m_lockColumn = x;
    }
}

void CanvasInput::returnToColumn()
{
    if (!m_lockColumn) {
        return;
    }
    const qreal column = *m_lockColumn;
    m_lockColumn.reset();
    if (m_canvas->panLock()) {
        m_canvas->scrollBy((column - m_canvas->center().x()) * m_canvas->zoom(), 0.0);
    }
}

qreal CanvasInput::lockedDx(qreal dx)
{
    if (!m_canvas->panLock()) {
        return dx;
    }
    if (!m_lockColumn || dx == 0.0) {
        return 0.0; // vertical scrolling only
    }
    // Off the column after a find: only a move back towards it, and no further.
    const qreal toward = (*m_lockColumn - m_canvas->center().x()) * m_canvas->zoom();
    if (toward == 0.0 || (dx > 0.0) != (toward > 0.0)) {
        return 0.0;
    }
    if (std::abs(dx) >= std::abs(toward)) {
        m_lockColumn.reset(); // back in the column
        return toward;
    }
    return dx;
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
    if (m_session == nullptr) {
        return;
    }
    // The current hit: its page and its place among that page's hits (E10's findHitPage and
    // findHitOrdinal), the index of its quad, or of its typed-text hit, in what the session
    // published for the page. E10 moves the session to the hit's page first; the canvas follows a
    // moment later. A hit on another page that the session does not move to (a find's first hit
    // before any Next) is not revealed here.
    const int hitPage = m_session->property("findHitPage").toInt();
    const int ordinal = m_session->property("findHitOrdinal").toInt();
    if (hitPage < 0 || ordinal < 0 || hitPage != m_canvas->page()
        || m_session->property("currentPage").toInt() != m_canvas->page()) {
        return;
    }
    const auto at = std::size_t(ordinal);
    const quint32 page = quint32(m_canvas->page());
    const rust::Vec<QuadF> quads = m_canvas->backend()->find_quads(page);
    if (!quads.empty()) {
        // Past the quads the session kept (CA65: at most 10,000 across the document), the page is
        // shown and the hit is not drawn: nothing to scroll to.
        m_revealPending = false;
        if (at < quads.size()) {
            reveal(boundsOf(quads[at]));
        }
        return;
    }
    if (!m_canvas->typedTextCurrent()) {
        return; // the typed hits' rectangles come with the layout (textLaidOut)
    }
    const auto hits = m_canvas->backend()->text_find_hits(page);
    if (hits.empty()) {
        return;
    }
    if (at >= hits.size()) {
        m_revealPending = false; // not kept: nothing drawn to scroll to
        return;
    }
    const auto &hit = hits[at];
    if (hit.paragraph > quint32(INT_MAX) || hit.start > quint32(INT_MAX)
        || hit.len > quint32(INT_MAX)) {
        m_revealPending = false;
        return;
    }
    const std::vector<QRectF> rects
        = m_canvas->textLayout().rects(int(hit.paragraph), int(hit.start), int(hit.len));
    if (!rects.empty()) {
        m_revealPending = false;
        reveal(rects.front());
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
    dx = lockedDx(dx); // OD-E13-1: vertical scrolling only under pan lock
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
        // The quiet window counts from the last refusal: a fling, however long, flips one page.
        m_lastFlip.start();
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
    const qreal dx = lockedDx(-delta.x());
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
    while (hi < 16'777'216 && exists(hi)) { // 2^24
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
        // Back to the state it had before (VIEW-05), however fullscreen was entered.
        w->setVisibility(m_beforeFullscreen);
    } else {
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
    const bool cancelled = event->type() == QEvent::TouchCancel;
    const bool over = event->type() == QEvent::TouchEnd || cancelled;
    m_touchDown = !over;
    QPointF down[2];
    QPointF lifted; // where the last finger came up (a tap's place)
    int count = 0;
    for (const QEventPoint &p : event->points()) {
        const QPointF at = m_canvas->mapFromScene(p.scenePosition());
        if (over || p.state() == QEventPoint::State::Released) {
            lifted = at;
            continue;
        }
        if (count < 2) {
            down[count] = at;
        }
        ++count;
    }
    if (event->type() == QEvent::TouchBegin) {
        m_touchTap = count == 1;
        m_touchStart = down[0];
    }
    if (count >= 2) {
        // Two fingers: the ratio of their distances zooms about their midpoint, which pans. The
        // pinch begins before a one-finger pan ends, so the canvas's gesture runs on throughout.
        m_touchTap = false;
        const qreal distance = QLineF(down[0], down[1]).length();
        const QPointF mid = (down[0] + down[1]) / 2.0;
        if (!m_pinching) {
            m_pinching = true;
            begin(kPinchSource);
            if (m_touchPanning) {
                m_touchPanning = false;
                end(kTouchSource);
            }
        } else if (m_pinchDistance > 0.0 && distance > 0.0) {
            pan(mid - m_touchPoint);
            m_revealPending = false;
            m_canvas->zoomAt(distance / m_pinchDistance, mid);
        }
        m_pinchDistance = distance;
        m_touchPoint = mid;
    } else if (count == 1) {
        if (m_pinching) {
            // Two fingers to one: the pan begins before the pinch ends.
            m_touchPanning = true;
            begin(kTouchSource);
            m_pinching = false;
            end(kPinchSource);
        } else if (!m_touchPanning) {
            if (m_touchTap && QLineF(m_touchStart, down[0]).length() <= kClickSlop) {
                return true; // not moved yet: perhaps a tap
            }
            // One finger pans, from where it went down.
            m_touchTap = false;
            m_touchPanning = true;
            begin(kTouchSource);
            pan(down[0] - m_touchStart);
        } else {
            pan(down[0] - m_touchPoint);
        }
        m_touchPoint = down[0];
    } else {
        // Every finger is up, or the sequence was cancelled.
        const bool tapped
            = m_touchTap && !cancelled && QLineF(m_touchStart, lifted).length() <= kClickSlop;
        cancel();
        if (tapped) {
            tap(lifted);
        }
    }
    return true;
}

void CanvasInput::tap(QPointF itemPoint)
{
    // A one-finger tap is a click without hover: it clears the selection and goes to an internal
    // link's page. A URL is previewed first (linkHovered: the window's LinkPreview shows where it
    // goes; VIEW-09 opens URLs after a preview of the target) and opened by a second tap on the
    // same link. Settled by E14: a touch screen has no hover to preview with, so the first tap is
    // the preview; a tap elsewhere withdraws it.
    clearSelection();
    const Link link = linkAt(itemPoint);
    if (link.kind == 2 && !(link == m_hover)) {
        setHover(link);
        m_tapPreview = true;
        return;
    }
    if (link.kind != 0) {
        activate(link);
    }
    setHover({});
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
    m_touchDown = false;
    m_touchPanning = false;
    m_touchTap = false;
    m_pinchDistance = 0.0;
}

// --- links (VIEW-09)

bool CanvasInput::hover(QHoverEvent *event)
{
    if (m_touchDown) {
        // While a finger is down Qt Quick hovers what is under it (its frame-synchronous hover
        // at the touch point). A finger is no pointer: what it does is the tap's to decide, or a
        // URL under it would count as previewed and open at the first tap (G57).
        return true;
    }
    if (event->type() == QEvent::HoverLeave) {
        // A tap's preview is the finger's: a pointer leaving keeps it, as does the leave with
        // which Qt Quick ends the finger's own hover once it lifts.
        m_pointerIn = false;
        if (!m_tapPreview) {
            setHover({});
        }
        return true;
    }
    m_pointerIn = true;
    m_hoverPos = event->position();
    if (m_drag == Drag::None) {
        m_tapPreview = false; // the pointer on the canvas takes the outline over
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
    m_tapPreview = false;
    if (link.kind == 0) {
        m_canvas->unsetCursor();
        m_canvas->setOverlay(PageCanvas::Overlay::LinkHover, {});
    } else {
        m_canvas->setCursor(Qt::PointingHandCursor);
        m_canvas->setOverlay(PageCanvas::Overlay::LinkHover, {quadOf(link.rect)});
    }
    emitHover(link);
}

QRectF CanvasInput::itemRect(const Link &link) const
{
    return QRectF(
        m_canvas->pageToItem(link.rect.topLeft()), m_canvas->pageToItem(link.rect.bottomRight()))
        .normalized();
}

void CanvasInput::emitHover(const Link &link)
{
    if (link.kind == 0) {
        emit linkHovered(QString(), QRectF());
        return;
    }
    // E14's preview reads a page link as the page number the user sees (1-based).
    emit linkHovered(
        link.kind == 1 ? QStringLiteral("page:%1").arg(link.page + 1) : link.uri, itemRect(link));
}

void CanvasInput::activate(const Link &link)
{
    if (link.kind == 1) {
        m_bottomOf = -1;
        goToPage(int(std::min<quint32>(link.page, quint32(INT_MAX))));
        return;
    }
    const QUrl url(link.uri, QUrl::StrictMode);
    const QUrl open = openableUrl(url);
    if (!open.isEmpty()) {
        QDesktopServices::openUrl(open);
    } else {
        // CA27: anything else is ignored; the log names the scheme only.
        qCInfo(lcCanvasInput, "a link was not opened (scheme \"%s\")",
            qPrintable(url.scheme().left(kSchemeLogChars)));
    }
}

bool CanvasInput::openable(const QUrl &url)
{
    return !openableUrl(url).isEmpty();
}

QUrl CanvasInput::openableUrl(const QUrl &url)
{
    if (!url.isValid() || url.isEmpty()) {
        return {};
    }
    const QString scheme = url.scheme(); // QUrl keeps schemes in lower case
    if (scheme == u"http" || scheme == u"https") {
        return url.host().isEmpty() ? QUrl() : url;
    }
    if (scheme != u"mailto" || url.path().isEmpty()) {
        return {};
    }
    // A mail link keeps only the RFC 6068 fields a reader can see in the draft (to, cc, bcc,
    // subject, body), never attach or a client's own extension.
    static const QStringList kept = {QStringLiteral("to"), QStringLiteral("cc"),
        QStringLiteral("bcc"), QStringLiteral("subject"), QStringLiteral("body")};
    QList<std::pair<QString, QString>> items;
    const QList<std::pair<QString, QString>> query = QUrlQuery(url).queryItems(QUrl::FullyEncoded);
    for (const auto &[name, value] : query) {
        if (kept.contains(QUrl::fromPercentEncoding(name.toUtf8()), Qt::CaseInsensitive)) {
            items.append({name, value});
        }
    }
    QUrl out = url;
    out.setFragment(QString());
    if (items.isEmpty()) {
        out.setQuery(QString());
    } else {
        QUrlQuery query;
        query.setQueryItems(items);
        out.setQuery(query);
    }
    return out;
}

// --- keys (§4.10)

QString CanvasInput::navigationAction(const QKeyEvent *event)
{
    QKeySequence chord;
    return navigationAction(event, &chord);
}

QString CanvasInput::navigationAction(const QKeyEvent *event, QKeySequence *chord)
{
    QKeySequence none;
    QKeySequence &prefix = chord != nullptr ? *chord : none;
    if (event == nullptr) {
        prefix = {};
        return {};
    }
    const int key = event->key();
    if (key == Qt::Key_Shift || key == Qt::Key_Control || key == Qt::Key_Alt || key == Qt::Key_Meta
        || key == Qt::Key_AltGr) {
        return {}; // a modifier alone continues nothing and ends nothing
    }
    // As Qt's shortcut map matches a QML Shortcut: every key combination the layout can mean by
    // the event (QKeyMapper::possibleKeys; a shifted symbol also as its key with Shift, a keypad
    // key as its main-keyboard twin), after the keys of a multi-chord binding pressed so far.
    QList<QKeyCombination> combinations = QKeyMapper::possibleKeys(event);
    if (combinations.isEmpty() && key != 0 && key != Qt::Key_unknown) {
        combinations.append(event->keyCombination());
    }
    for (qsizetype i = 0, n = combinations.size(); i < n; ++i) {
        const QKeyCombination c = combinations.at(i);
        if (c.keyboardModifiers() & Qt::KeypadModifier) {
            combinations.append(
                QKeyCombination(c.keyboardModifiers() & ~Qt::KeypadModifier, c.key()));
        }
    }
    struct Bound
    {
        QString action;
        QKeySequence keys;
    };
    std::vector<Bound> bound;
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
            const QKeySequence seq = QKeySequence::fromString(k, QKeySequence::PortableText);
            if (!seq.isEmpty()) {
                bound.push_back({action, seq});
            }
        }
    }
    // The keys so far plus this one; when that matches nothing, this key alone (the map starts a
    // new sequence with it).
    for (int attempt = 0; attempt < 2; ++attempt) {
        std::optional<QKeySequence> partial;
        for (const QKeyCombination c : std::as_const(combinations)) {
            if (prefix.count() >= 4) {
                break;
            }
            // An unused slot is combination 0 (a default QKeyCombination is Key_unknown, a key).
            std::array<QKeyCombination, 4> keys;
            keys.fill(QKeyCombination::fromCombined(0));
            const int n = prefix.count();
            for (int i = 0; i < n; ++i) {
                keys.at(std::size_t(i)) = prefix[i];
            }
            keys.at(std::size_t(n)) = c;
            const QKeySequence typed(keys[0], keys[1], keys[2], keys[3]);
            for (const Bound &b : bound) {
                const QKeySequence::SequenceMatch match = typed.matches(b.keys);
                if (match == QKeySequence::ExactMatch) {
                    prefix = {};
                    return b.action;
                }
                if (match == QKeySequence::PartialMatch && !partial) {
                    partial = typed;
                }
            }
        }
        if (partial) {
            prefix = *partial; // the first keys of a multi-chord binding: wait for the rest
            return {};
        }
        if (prefix.isEmpty()) {
            break;
        }
        prefix = {};
    }
    return {};
}

bool CanvasInput::key(QKeyEvent *event)
{
    const bool act = event->type() == QEvent::KeyPress;
    if (!act && event->type() != QEvent::ShortcutOverride) {
        return false;
    }
    // A ShortcutOverride only asks: the chord state moves on the press that follows it.
    QKeySequence probe = m_chord;
    QKeySequence &chord = act ? m_chord : probe;
    const QString action = navigationAction(event, &chord);
    if (!action.isEmpty()) {
        return keyAction(action, act, event->isAutoRepeat());
    }
    if (!chord.isEmpty()) {
        return true; // the first keys of a multi-chord binding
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

bool CanvasInput::keyAction(const QString &action, bool act, bool repeat)
{
    // Holding a key repeats paging and scrolling, never a toggle or a copy (E13 review M2).
    if (repeat && (action == u"fullscreen" || action == u"leave-mode" || action == u"copy")) {
        act = false;
    }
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

std::optional<CanvasInput::TextPos> CanvasInput::textAt(
    QPointF itemPoint, bool nearest, int domain) const
{
    const QPointF p = m_canvas->itemToPage(itemPoint);
    if (!finite(p)) {
        return std::nullopt;
    }
    if (domain != kPdfText && m_canvas->typedTextCurrent()) {
        if (auto hit = typedHit(m_canvas->textLayout(), p, nearest)) {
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
        // its end, which is paper, not text. A character without a box (zero width) is none.
        const rust::Vec<QuadF> quads = backend->selection_quads(page, quint32(hit), quint32(hit));
        if (!onCharacterBox(p, quads.empty() ? QRectF() : boundsOf(quads[0]))) {
            return std::nullopt;
        }
    }
    return TextPos{-1, hit};
}

bool CanvasInput::onCharacterBox(QPointF point, const QRectF &box)
{
    if (!finite(point) || !finite(box) || box.isEmpty()) {
        return false; // fails closed: no box, no character
    }
    const qreal slop = box.height() / 2.0;
    return outside(point.x(), box.left(), box.right()) <= slop
        && outside(point.y(), box.top(), box.bottom()) <= slop;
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
        for (const QRectF &r : typedRects(m_canvas->textLayout(), anchor, head)) {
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
    return typedText(m_canvas->textLayout(), m_anchor, m_head);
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
