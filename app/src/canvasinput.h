// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QElapsedTimer>
#include <QtCore/QList>
#include <QtCore/QMetaObject>
#include <QtCore/QObject>
#include <QtCore/QPointF>
#include <QtCore/QPointer>
#include <QtCore/QRectF>
#include <QtCore/QString>
#include <QtCore/QTimer>
#include <QtCore/QUrl>
#include <QtGui/QWindow>

#include <compare>
#include <cstdint>
#include <optional>
#include <vector>

class PageCanvas;
class TextLayoutEngine;
class QHoverEvent;
class QKeyEvent;
class QMouseEvent;
class QNativeGestureEvent;
class QTouchEvent;
class QWheelEvent;

// View-mode input on the page canvas (spec §4.4.3, §4.10, §5.4 "Input"; VIEW-03, VIEW-04,
// VIEW-05, VIEW-09, VIEW-10, VIEW-15; Task E13). Owned by its PageCanvas, whose event overrides
// forward here; each handler returns whether it consumed the event. GUI thread only.
//
// - Wheel: scrolls (pixelDelta, else 60 px per notch), Shift+wheel horizontally, Ctrl+wheel zooms
//   about the pointer; a scroll the page edge refuses flips once to the next or previous page (the
//   view at its top or bottom), and further refusals are ignored for 300 ms.
// - Pinch (a touchpad's native zoom gesture, or two fingers on a touch screen) zooms about its
//   centre; left or middle drag and one finger pan. With panLock, horizontal movement is dropped
//   from every pan and scroll (OD-E13-1: vertical scrolling only).
// - Keys: the §4.10 document actions page-prev, page-next, page-first, page-last, fullscreen, copy
//   and leave-mode through the user's effective bindings (E14 adds no Shortcut for them); Up and
//   Down scroll 64 px and flip at the page edge like the wheel.
// - Text: a left press on a character of the PDF text layer or of the typed text (E12's layout)
//   starts a selection once the pointer moves 4 px; copy puts its text on the clipboard (typed text
//   as export writes it: tabs and soft hyphens kept). Esc, a click elsewhere, a page change, a new
//   session or a new typed-text layout clears it.
// - Links: hovering one shows the pointing hand, outlines it and reports linkHovered (the URL, or
//   "page:<n>" with n the 1-based page number); a click (press and release within 4 px, no
//   selection made) goes to an internal link's page or opens an http, https or mailto URL.
// - Find: when the session's current hit changes, the first hit of the shown page is scrolled
//   into view (PDF quads, or typed-text rectangles from E12's layout), once that page is shown.
class CanvasInput : public QObject
{
    Q_OBJECT

public:
    // A character of the page's text: `paragraph` -1 for the PDF text layer (offset = MuPDF's
    // character index), else a typed-text paragraph and a character offset in it (Unicode scalar
    // values, as E10's TextHit and E12's layout count them). Ordered in reading order.
    struct TextPos
    {
        int paragraph = -1;
        int offset = -1;
        auto operator<=>(const TextPos &) const = default;
    };

    explicit CanvasInput(PageCanvas *canvas);
    ~CanvasInput() override;
    CanvasInput(const CanvasInput &) = delete;
    CanvasInput &operator=(const CanvasInput &) = delete;

    bool wheel(QWheelEvent *event);
    bool press(QMouseEvent *event);
    bool move(QMouseEvent *event);
    bool release(QMouseEvent *event);
    bool hover(QHoverEvent *event);
    // A key press acts; a ShortcutOverride only answers whether that press would be consumed.
    bool key(QKeyEvent *event);
    bool nativeGesture(QNativeGestureEvent *event);
    bool touch(QTouchEvent *event);
    // The canvas lost the mouse or touch grab: a drag, pan or pinch in progress ends.
    void cancel();
    // PageCanvas::updatePolish laid the page's typed text out again: a typed selection no longer
    // applies, and a find hit that waited for its rectangle is shown.
    void textLaidOut();

    bool hasSelection() const;
    QString selectedText() const;
    void clearSelection();

    // Whether a link URL may be opened (CA27): http and https with a host, and mailto, only.
    static bool openable(const QUrl &url);
    // The §4.10 document action whose effective key sequences match the event exactly:
    // "page-prev", "page-next", "page-first", "page-last", "fullscreen", "copy", "leave-mode", or
    // "" (without a SettingsModel instance, the §4.10 defaults).
    static QString navigationAction(const QKeyEvent *event);

    // Typed text in E12's layout (page units). The character at `point`: with `nearest` false only
    // one under a laid-out line's text, with `nearest` true the nearest one (a drag's head).
    static std::optional<TextPos> typedHit(
        const TextLayoutEngine &layout, QPointF point, bool nearest);
    // The rectangles of typed characters a..=b (either order), one per covered line.
    static std::vector<QRectF> typedRects(const TextLayoutEngine &layout, TextPos a, TextPos b);
    // The text of typed characters a..=b (either order) as export writes it (typed tabs and soft
    // hyphens, not the screen's stand-ins), paragraphs joined by "\n".
    static QString typedText(const TextLayoutEngine &layout, TextPos a, TextPos b);

signals:
    void linkHovered(QString target, QRectF itemRect);
    void selectionChanged(bool hasSelection);

private slots:
    void onSessionChanged();
    void onPageChanged();
    void onViewChanged();
    void onFindIndexChanged();
    void tryReveal();

private:
    enum class Drag : std::uint8_t { None, Pending, Selecting, Panning };
    // Gesture sources: PageCanvas::beginGesture/endGesture are one flag, so the canvas's gesture
    // runs while any source does.
    enum Source : std::uint8_t {
        kWheelSource = 1,
        kDragSource = 2,
        kPinchSource = 4,
        kTouchSource = 8,
    };
    struct Link
    {
        std::uint8_t kind = 0; // 0 none, 1 page, 2 uri
        quint32 page = 0;
        QString uri;
        QRectF rect; // page units
        bool operator==(const Link &) const = default;
    };

    void afterPageChanged(int page);
    void begin(Source source);
    void end(Source source);
    void scroll(qreal dx, qreal dy);
    void edgeFlip(int direction);
    void pan(QPointF delta);
    void goToPage(int page);
    int currentPage() const;
    int pageCount() const;
    void toggleFullscreen();
    bool keyAction(const QString &action, bool act);

    Link linkAt(QPointF itemPoint) const;
    void setHover(const Link &link);
    void activate(const Link &link);

    bool typedLaidOut() const;
    std::optional<TextPos> textAt(QPointF itemPoint, bool nearest, int domain) const;
    void setSelection(TextPos anchor, TextPos head);

    PageCanvas *m_canvas;
    QPointer<QObject> m_session;
    QList<QMetaObject::Connection> m_sessionConnections;

    std::uint8_t m_gestures = 0;
    QTimer m_wheelEnd;
    QElapsedTimer m_lastFlip; // the last edge flip: refusals within 300 ms of it are ignored
    int m_bottomOf = -1; // the page a backward flip shows at its bottom once it is current

    Drag m_drag = Drag::None;
    Qt::MouseButton m_button = Qt::NoButton;
    QPointF m_pressPos;
    QPointF m_lastPos;
    std::optional<TextPos> m_pressText;
    Link m_pressLink;

    bool m_selected = false; // a selection exists
    TextPos m_anchor;
    TextPos m_head;

    Link m_hover;
    bool m_pointerIn = false;
    QPointF m_hoverPos;

    bool m_pinching = false;
    bool m_touchPanning = false;
    qreal m_pinchDistance = 0.0;
    QPointF m_touchPoint;

    QWindow::Visibility m_beforeFullscreen = QWindow::Windowed;

    bool m_revealPending = false;
    QElapsedTimer m_revealSince;
};
