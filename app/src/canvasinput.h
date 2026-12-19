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
#include <QtGui/QKeySequence>
#include <QtGui/QWindow>

#include <compare>
#include <cstdint>
#include <optional>
#include <vector>

class PageCanvas;
class QQuickWindow;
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
//   view at its top or bottom), and refusals within 300 ms of the last flip or refusal are
//   ignored, so one fling flips one page however long it lasts.
// - Pinch (a touchpad's native zoom gesture, or two fingers on a touch screen) zooms about its
//   centre; left or middle drag and one finger pan. A one-finger tap is a click without hover: a
//   page link is followed at once; a URL is previewed by the first tap (the window's LinkPreview
//   shows where it goes, VIEW-09: a URL opens after a preview of its target) and opened by a
//   second tap on the same link (E14 settled E13's interim choice). A finger is no pointer (G57):
//   the hover Qt Quick delivers at a finger that is down is ignored, and a pointer leaving the
//   canvas (or Qt Quick ending the finger's hover as it lifts) keeps a tap's preview; a pointer
//   moving over the canvas takes it over. A pan, scroll or zoom moves a tap's preview with its
//   link, a resting cursor taking nothing over, and withdraws it once the link has left the canvas.
// - Pan lock (OD-E13-1, vertical scrolling only): horizontal movement is dropped from every pan
//   and scroll. A find hit beside the locked column is still shown (find wins); the view returns
//   to the column when the find closes or the page changes, and until then a pan or scroll may
//   move back towards the column, never past it.
// - Keys: the §4.10 document actions page-prev, page-next, page-first, page-last, fullscreen, copy
//   and leave-mode through the user's effective bindings, matched as a QML Shortcut matches
//   (multi-chord bindings, every combination the layout can mean); E14 adds no Shortcut for them.
//   Auto-repeat pages and scrolls but never toggles fullscreen, leaves a mode or copies. Up and
//   Down scroll 64 px and flip at the page edge like the wheel.
// - Text: a left press on a character of the PDF text layer (within half its height of its box;
//   a character without a box is none) or of the typed text (E12's layout) starts a selection
//   once the pointer moves 4 px; copy puts its text on the clipboard (typed text as export writes
//   it: tabs and soft hyphens kept). Esc, a click elsewhere, a page change, a new session or a new
//   typed-text layout clears it.
// - Links: hovering one shows the pointing hand, outlines it and reports linkHovered (the URL, or
//   "page:<n>" with n the 1-based page number); a click (press and release within 4 px, no
//   selection made) goes to an internal link's page or opens an http, https or mailto URL (a mail
//   link without attach or other extension fields).
// - Fullscreen returns to the window's last windowed or maximized state, however it was entered.
// - Find: when the session's current hit changes (or a Next/Previous moves to it again), that hit
//   is scrolled into view (its PDF quad, or its typed-text rectangle from E12's layout; E10's
//   findHitPage and findHitOrdinal name it), once its page is shown.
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
    // The URL a link click opens: `url` when openable, a mailto link with only its to, cc, bcc,
    // subject and body fields (never attach or another client's extension), or empty.
    static QUrl openableUrl(const QUrl &url);
    // The §4.10 document action whose effective key sequences match the event exactly, as a QML
    // Shortcut matches (every combination the keyboard layout can mean by it):
    // "page-prev", "page-next", "page-first", "page-last", "fullscreen", "copy", "leave-mode", or
    // "" (without a SettingsModel instance, the §4.10 defaults).
    static QString navigationAction(const QKeyEvent *event);
    // The same after the keys in `chord` (the first keys of a multi-chord binding pressed so far):
    // on a partial match `chord` becomes the keys so far and "" is returned; otherwise `chord` is
    // cleared.
    static QString navigationAction(const QKeyEvent *event, QKeySequence *chord);
    // Whether a press at `point` is on the character whose box is `box` (page units): within half
    // the box's height of it. No box (a zero-width character) is no character.
    static bool onCharacterBox(QPointF point, const QRectF &box);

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
    void onFindChanged();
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
    void onWindowChanged(QQuickWindow *window);
    void reveal(const QRectF &pageRect);
    void returnToColumn();
    qreal lockedDx(qreal dx);
    void begin(Source source);
    void end(Source source);
    void scroll(qreal dx, qreal dy);
    void edgeFlip(int direction);
    void pan(QPointF delta);
    void goToPage(int page);
    int currentPage() const;
    int pageCount() const;
    void toggleFullscreen();
    bool keyAction(const QString &action, bool act, bool repeat);
    void tap(QPointF itemPoint);

    Link linkAt(QPointF itemPoint) const;
    void setHover(const Link &link);
    // The link's rectangle in item coordinates, as the view shows it now.
    QRectF itemRect(const Link &link) const;
    void emitHover(const Link &link);
    void activate(const Link &link);

    std::optional<TextPos> textAt(QPointF itemPoint, bool nearest, int domain) const;
    void setSelection(TextPos anchor, TextPos head);

    PageCanvas *m_canvas;
    QPointer<QObject> m_session;
    QList<QMetaObject::Connection> m_sessionConnections;

    std::uint8_t m_gestures = 0;
    QTimer m_wheelEnd;
    // The last edge flip or ignored refusal: refusals within 300 ms of it are ignored.
    QElapsedTimer m_lastFlip;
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
    // m_hover is a tap's URL preview, not a pointer's hover: a pointer leaving keeps it, and a view
    // change moves it with its link rather than hovering at a resting cursor (G57).
    bool m_tapPreview = false;
    bool m_pointerIn = false;
    QPointF m_hoverPos;

    bool m_pinching = false;
    // A touch sequence is on the canvas (TouchBegin until its end, cancel or ungrab): the hover
    // Qt Quick delivers meanwhile is at the finger, not a pointer's (G57).
    bool m_touchDown = false;
    bool m_touchPanning = false;
    bool m_touchTap = false; // one finger down, not moved past the click slop
    QPointF m_touchStart;
    qreal m_pinchDistance = 0.0;
    QPointF m_touchPoint;

    // The window's last windowed or maximized state: what leaving fullscreen restores.
    QWindow::Visibility m_beforeFullscreen = QWindow::Windowed;
    QMetaObject::Connection m_windowVisibility;

    QKeySequence m_chord; // the first keys of a multi-chord binding pressed so far
    // OD-E13-1: the pan-locked column (center x, page units) a find reveal moved the view off.
    std::optional<qreal> m_lockColumn;

    bool m_revealPending = false;
    QElapsedTimer m_revealSince;
};
