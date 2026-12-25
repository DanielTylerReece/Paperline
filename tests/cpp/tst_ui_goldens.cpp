// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDateTime>
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QFileInfo>
#include <QtCore/QHash>
#include <QtCore/QJsonArray>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QMutex>
#include <QtCore/QScopeGuard>
#include <QtCore/QSet>
#include <QtCore/QTimeZone>
#include <QtCore/QTimer>
#include <QtGui/QColor>
#include <QtGui/QCursor>
#include <QtGui/QImage>
#include <QtGui/QPainter>
#include <QtGui/QScreen>
#include <QtGui/QStyleHints>
#include <QtGui/QTextLayout>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlProperty>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>
#include <QtQuick/QSGRendererInterface>

#include <algorithm>
#include <array>
#include <atomic>
#include <cmath>
#include <cstdio>
#include <cstring>
#include <ctime>
#include <functional>
#include <memory>
#include <vector>

#include "bridgeinstances.h"
#include "pagecanvas.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "scene_tools.h"
#include "test_main.h"
#include "textlayout.h"
#include "thumbprovider.h"
#include "windows.h"

// UI goldens (spec §15.6 "UI screens": each screen and state of §4 in both themes, compared per
// pixel, reviewed on change) and the screen-versus-export golden (§8.10, §15.6: SSIM ≥ 0.98),
// Task E16. Pixels need a real scene graph: the scenes run under scripts/test-gpu.sh (Xvfb with
// lavapipe) and skip anywhere else; the check that ties the goldens to the scene list runs
// everywhere.
//
// Every scene is set up from synthetic seams only, rendered in the light and the dark scheme,
// and compared with tests/goldens/ui/<scene>-<scheme>.png. A new or different scene writes
// <name>.actual.png and <name>.diff.png to $PAPERLINE_GOLDEN_OUT (default <build
// dir>/ui-goldens) and fails; scripts/approve-ui-goldens.sh copies reviewed actual images over
// the goldens. Approve only from a full run: a scene run alone can draw differently from the
// same scene in the full run (one differed by 4,972 pixels). Nothing a scene shows depends on
// the calendar, the time zone, the locale, the
// caret or an animation: the test fixes all five.
using scenetools::find;

namespace {

// 2026-01-01T00:00:00Z: "now" for every relative date a scene shows (Gates.fixedNow).
constexpr qint64 kFixedNow = 1767225600000;
// The last full sync the scenes show (2025-12-31T09:30:00Z).
constexpr qint64 kLastSync = 1767173400000;
// The scenes' synthetic library: seam_library(kLibrarySeed, 5 notebooks, 2 PDFs, 1 EPUB, 2
// folders).
constexpr quint64 kLibrarySeed = 71;
const QSize kWindow(1100, 800);
const QSize kMinimum(840, 640);
// The widest windows the screen tasks measured (CA73: the editor at 1400; CA74: the library at
// 1600).
const QSize kEditorWide(1400, 900);
const QSize kWide(1600, 900);
// Per-pixel tolerance (OD-E16-1, plan values): a pixel differs when its largest channel
// difference exceeds 3 levels; a scene fails when more than 0.1 % of its pixels differ. They
// absorb lavapipe's antialiasing noise.
constexpr int kChannelTolerance = 3;
constexpr double kPixelShare = 0.001;
// Fix round 1 (review M8): 0.1 % of 1100 × 800 is 880 pixels, more than one changed character
// of body text differs in (the_comparison_sees_one_changed_character measures it: 608 pixels for
// one digit of the smallest body text, 116 of them in one 16 × 16 window). So a scene also fails
// when differing pixels gather: more than kClusterPixels of them in one 16 × 16 window (cells of
// kClusterCell px, windows of 2 × 2 cells, at every cell). Noise spread over the window stays
// under both limits; a changed word, digit or icon does not.
constexpr int kClusterCell = 8;
constexpr int kClusterPixels = 12;
// Screen versus export (spec §15.6: SSIM ≥ 0.98; §20 #35).
constexpr double kSsimThreshold = 0.98;
// The colour guard of C11a (pl-render tests/golden.rs, CA48), applied to screen versus export
// because SSIM sees only luminance (dispatch note): tiles of about 16 px, colour mass floor
// 1024, limit 1.1 (a red/blue swap or a lost colour scores 2).
constexpr int kColourTile = 16;
constexpr double kColourFloor = 1024.0;
constexpr double kColourLimit = 1.1;
// The page the guard judges holds colour in at least this many tiles, of at least two hues
// (review I3: several colour pens), each hue in at least kHuePixels clearly coloured pixels.
// Both are read from the export (the CPU raster, the same on every host), so the page picked does
// not depend on the host's screen. The page kExportSeed gives holds the export's colour in 16
// tiles (fix round 1, measured); 12 leaves it room.
constexpr int kJudgedTiles = 12;
constexpr int kHuePixels = 100;
// The page: the typed-text notebook of synthetic library kExportSeed (pl_format::fixtures::library
// with 3 notebooks; its second notebook always has typed text) whose first page carries the most
// points of coloured ink of two pens on a built-in template among the seeds 72-3,000 (4 blue and
// 3 red strokes on "P Checklist"; found by walking the fixture generator's pages once, fix round
// 1); the next seeds are tried if the generator changes, and the slot fails when none qualifies.
constexpr quint64 kExportSeed = 150;
constexpr quint64 kExportSeeds = 20;
// Typed text: the screen draws its glyphs with the platform's subpixel antialiasing where
// fontconfig asks for it (colour fringes on grey text), the export draws them grey; the guard
// leaves out the laid-out lines' boxes, grown by this many pixels.
constexpr int kTextMargin = 2;
// Waits.
constexpr int kLoadMs = 20000;
constexpr int kFrameMs = 5000;
// A scene is grabbed again until two grabs agree; at most this many times.
constexpr int kStableTries = 30;

const char *const kSchemes[] = {"light", "dark"};

// Every scene, by the slot that runs it. tests/goldens/ui holds exactly one golden per scene and
// scheme (every_golden_is_a_scene_and_every_scene_has_its_goldens, CA48).
const QList<std::pair<QString, QStringList>> &sceneFamilies()
{
    static const QList<std::pair<QString, QStringList>> families = {
        {QStringLiteral("first_run"),
            {QStringLiteral("firstrun-welcome"), QStringLiteral("firstrun-server-unreachable"),
                QStringLiteral("firstrun-code"), QStringLiteral("firstrun-tablet-discovering"),
                QStringLiteral("firstrun-tablet-found"), QStringLiteral("firstrun-tablet-notfound"),
                QStringLiteral("firstrun-tablet-multiple"), QStringLiteral("firstrun-paired")}},
        {QStringLiteral("library"),
            {QStringLiteral("library-grid"), QStringLiteral("library-list"),
                QStringLiteral("library-tags"), QStringLiteral("library-skeleton"),
                QStringLiteral("library-empty-trash"), QStringLiteral("library-empty-favorites"),
                QStringLiteral("library-offline"), QStringLiteral("library-sync10"),
                QStringLiteral("library-cloud-warning"), QStringLiteral("library-context-menu"),
                QStringLiteral("library-split-menu"), QStringLiteral("library-minimum"),
                QStringLiteral("library-wide"), QStringLiteral("library-tags-wide"),
                QStringLiteral("library-tags-minimum")}},
        {QStringLiteral("cards"), {QStringLiteral("library-card-states")}},
        {QStringLiteral("settings"),
            {QStringLiteral("settings-overview"), QStringLiteral("settings-tablet-found"),
                QStringLiteral("settings-hostkey-changed"),
                QStringLiteral("settings-shortcut-conflict"), QStringLiteral("settings-about"),
                QStringLiteral("settings-backup-running"),
                QStringLiteral("settings-backup-verified"),
                QStringLiteral("settings-backup-incomplete"), QStringLiteral("settings-unpair"),
                QStringLiteral("settings-filtered"), QStringLiteral("settings-minimum"),
                QStringLiteral("settings-backups-list"),
                QStringLiteral("settings-backups-unreadable"),
                QStringLiteral("settings-backups-cut")}},
        {QStringLiteral("editor"),
            {QStringLiteral("editor-tray"), QStringLiteral("editor-rail"),
                QStringLiteral("editor-focus"), QStringLiteral("editor-find"),
                QStringLiteral("editor-overview"), QStringLiteral("editor-inspector-page"),
                QStringLiteral("editor-inspector-info"), QStringLiteral("editor-link-preview"),
                QStringLiteral("editor-toast"), QStringLiteral("editor-downloading"),
                QStringLiteral("editor-password"), QStringLiteral("editor-epub-pending"),
                QStringLiteral("editor-download-failed"), QStringLiteral("editor-newer-format"),
                QStringLiteral("editor-minimum"), QStringLiteral("editor-wide"),
                QStringLiteral("editor-fit-menu")}},
        {QStringLiteral("export_dialog"),
            {QStringLiteral("export-pdf"), QStringLiteral("export-png")}},
        {QStringLiteral("tooltip"), {QStringLiteral("disabled-reason")}},
    };
    return families;
}

QStringList scenesOf(const QString &family)
{
    for (const auto &[name, scenes] : sceneFamilies()) {
        if (name == family) {
            return scenes;
        }
    }
    return {};
}

const char kSyncOnline[] = R"({"paired": true, "connected": true, "serverLabel": "Synthetic server",
    "serverKind": "rmfakecloud", "accountName": "synthetic-user", "notice": "", "fetchDone": 0, "fetchTotal": 0,
    "lastSyncMs": 1767173400000, "keyringBackend": "Secret Service", "keyringPersistent": true,
    "cloudLimitWarning": false, "unpairPending": false, "tlsFingerprint": ""})";
const char kDeviceIdle[] = R"({"state": "idle", "ssh": "notChecked", "address": "", "foundBy": "",
    "hostKeyFingerprint": "", "previousHostKeyFingerprint": "", "model": "", "software": "", "infoReadMs": null,
    "hasPassword": false, "message": "", "backupState": "idle", "backupPhase": "", "backupPass": 0, "backupDone": 0,
    "backupTotal": 0, "backupPath": "", "backupChanged": [], "candidates": []})";
// A tablet found on the network and checked (Settings scenes).
const char kDeviceReady[] = R"({"state": "found", "ssh": "reachable", "address": "192.0.2.40",
    "foundBy": "lanScan", "hostKeyFingerprint": "SHA256:synthetic-host-key", "previousHostKeyFingerprint": "",
    "model": "reMarkable 2", "software": "3.0.0.0", "infoReadMs": 1767173400000, "hasPassword": true,
    "message": "", "backupState": "idle", "backupPhase": "", "backupPass": 0, "backupDone": 0, "backupTotal": 0,
    "backupPath": "", "backupChanged": [], "candidates": []})";

// `base` with the keys of `extra` replaced (both JSON objects).
QString merged(const char *base, const char *extra)
{
    QJsonObject object = QJsonDocument::fromJson(QByteArray(base)).object();
    const QJsonObject more = QJsonDocument::fromJson(QByteArray(extra)).object();
    for (auto it = more.begin(); it != more.end(); ++it) {
        object.insert(it.key(), it.value());
    }
    return QString::fromUtf8(QJsonDocument(object).toJson(QJsonDocument::Compact));
}

// One backup of the Settings backup list (G39 fix round 1), in the keys the device seam takes: the
// model as its folder-name slug, `taken` in RFC 3339 UTC (shown in UTC: the scenes set TZ).
QJsonObject backupRow(
    const QString &taken, const char *model, qint64 bytes, bool approximate, bool verified)
{
    return QJsonObject{
        {QStringLiteral("path"), QStringLiteral("/nonexistent/paperline-backups/%1").arg(taken)},
        {QStringLiteral("model"), QString::fromLatin1(model)}, {QStringLiteral("taken"), taken},
        {QStringLiteral("bytes"), bytes}, {QStringLiteral("bytesApproximate"), approximate},
        {QStringLiteral("verified"), verified}};
}

// kDeviceReady with a backup list: `rows` newest first, whether pl-device cut it at LIST_MAX, and
// the list's message id. Byte counts stay JSON integers (the seam reads them as u64).
QByteArray readyWithBackups(const QJsonArray &rows, bool cut, const char *message)
{
    QJsonObject object = QJsonDocument::fromJson(QByteArray(kDeviceReady)).object();
    object.insert(QStringLiteral("backups"), rows);
    object.insert(QStringLiteral("backupsCut"), cut);
    object.insert(QStringLiteral("backupsMessage"), QString::fromLatin1(message));
    return QJsonDocument(object).toJson(QJsonDocument::Compact);
}

rust::Str rustStr(const std::string &text)
{
    return rust::Str(text.data(), text.size());
}

bool syncStatus(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_sync_status(rustStr(text));
}

bool device(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_device(rustStr(text));
}

bool pairing(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_pairing(rustStr(text));
}

bool sessionState(const QString &docId, const QString &json)
{
    const std::string id = docId.toStdString();
    const std::string text = json.toStdString();
    return paperline::bridge::seam_session_state(rustStr(id), rustStr(text));
}

bool isImage(const QObject *object)
{
    for (const QMetaObject *mo = object->metaObject(); mo != nullptr; mo = mo->superClass()) {
        if (qstrcmp(mo->className(), "QQuickImageBase") == 0) {
            return true;
        }
    }
    return false;
}

// Whether an Image (or IconImage) under `root` is still loading (status Loading = 2).
bool imageLoading(QQuickItem *root)
{
    QList<QQuickItem *> stack{root};
    while (!stack.isEmpty()) {
        QQuickItem *item = stack.takeLast();
        if (isImage(item) && item->property("status").toInt() == 2) {
            return true;
        }
        const auto children = item->childItems();
        for (QQuickItem *child : children) {
            stack << child;
        }
    }
    return false;
}

// Why `actual` does not match `golden` (both RGBA8888), "" when it does: the sizes differ, more
// than kPixelShare of the pixels differ (largest channel difference over kChannelTolerance), or
// more than kClusterPixels differing pixels lie in one 16 × 16 window. `diff`, when given, gets
// the differing pixels red over a faded grey copy of the golden.
QString mismatch(const QImage &golden, const QImage &actual, QImage *diff)
{
    if (golden.size() != actual.size()) {
        if (diff != nullptr) {
            *diff = QImage(actual.size(), QImage::Format_RGBA8888);
            diff->fill(QColor(255, 0, 0));
        }
        return QStringLiteral("size %1x%2, golden %3x%4")
            .arg(actual.width())
            .arg(actual.height())
            .arg(golden.width())
            .arg(golden.height());
    }
    if (diff != nullptr) {
        *diff = QImage(golden.size(), QImage::Format_RGBA8888);
    }
    const int cellsX = (golden.width() + kClusterCell - 1) / kClusterCell;
    const int cellsY = (golden.height() + kClusterCell - 1) / kClusterCell;
    QList<int> cells(qsizetype(cellsX) * cellsY, 0);
    qint64 count = 0;
    for (int y = 0; y < golden.height(); ++y) {
        const uchar *pa = golden.constScanLine(y);
        const uchar *pb = actual.constScanLine(y);
        uchar *pd = diff != nullptr ? diff->scanLine(y) : nullptr;
        for (int x = 0; x < golden.width(); ++x) {
            int worst = 0;
            for (int c = 0; c < 4; ++c) {
                worst = std::max(worst, std::abs(int(pa[4 * x + c]) - int(pb[4 * x + c])));
            }
            const bool differs = worst > kChannelTolerance;
            if (differs) {
                ++count;
                ++cells[qsizetype(y / kClusterCell) * cellsX + x / kClusterCell];
            }
            if (pd != nullptr) {
                const int luma
                    = (299 * pa[4 * x] + 587 * pa[4 * x + 1] + 114 * pa[4 * x + 2]) / 1000;
                const int grey = 191 + luma / 4; // 25 % of the golden over white
                pd[4 * x] = differs ? 255 : grey;
                pd[4 * x + 1] = differs ? 0 : grey;
                pd[4 * x + 2] = differs ? 0 : grey;
                pd[4 * x + 3] = 255;
            }
        }
    }
    const qint64 allowed
        = qint64(std::floor(kPixelShare * double(golden.width()) * golden.height()));
    if (count > allowed) {
        return QStringLiteral("%1 pixels differ (at most %2)").arg(count).arg(allowed);
    }
    for (int cy = 0; cy < cellsY; ++cy) {
        for (int cx = 0; cx < cellsX; ++cx) {
            int gathered = 0;
            for (int dy = 0; dy < 2 && cy + dy < cellsY; ++dy) {
                for (int dx = 0; dx < 2 && cx + dx < cellsX; ++dx) {
                    gathered += cells.at(qsizetype(cy + dy) * cellsX + cx + dx);
                }
            }
            if (gathered > kClusterPixels) {
                return QStringLiteral("%1 pixels differ within 16 px of (%2, %3) (at most %4)")
                    .arg(gathered)
                    .arg(cx * kClusterCell)
                    .arg(cy * kClusterCell)
                    .arg(kClusterPixels);
            }
        }
    }
    return {};
}

// How many pixels of `a` and `b` differ and the most of them in one 16 × 16 window (as
// mismatch() counts them), for the measurements the report quotes.
std::pair<qint64, int> difference(const QImage &a, const QImage &b)
{
    const int cellsX = (a.width() + kClusterCell - 1) / kClusterCell;
    const int cellsY = (a.height() + kClusterCell - 1) / kClusterCell;
    QList<int> cells(qsizetype(cellsX) * cellsY, 0);
    qint64 count = 0;
    for (int y = 0; y < a.height(); ++y) {
        const uchar *pa = a.constScanLine(y);
        const uchar *pb = b.constScanLine(y);
        for (int x = 0; x < a.width(); ++x) {
            int worst = 0;
            for (int c = 0; c < 4; ++c) {
                worst = std::max(worst, std::abs(int(pa[4 * x + c]) - int(pb[4 * x + c])));
            }
            if (worst > kChannelTolerance) {
                ++count;
                ++cells[qsizetype(y / kClusterCell) * cellsX + x / kClusterCell];
            }
        }
    }
    int most = 0;
    for (int cy = 0; cy < cellsY; ++cy) {
        for (int cx = 0; cx < cellsX; ++cx) {
            int gathered = 0;
            for (int dy = 0; dy < 2 && cy + dy < cellsY; ++dy) {
                for (int dx = 0; dx < 2 && cx + dx < cellsX; ++dx) {
                    gathered += cells.at(qsizetype(cy + dy) * cellsX + cx + dx);
                }
            }
            most = std::max(most, gathered);
        }
    }
    return {count, most};
}

// The colour guard's measure, C11a's (pl-render tests/golden.rs `colour_change`, CA48), screen
// `a` against the export `b` over every tile of the page: the largest, over ~16 px tiles, of the
// tile's colour change relative to the colour it holds. A pixel's colour is R − G and B − G; its
// change is the mean absolute change of the two, its mass the mean of the two images' colour
// magnitudes; a tile's value is its summed change over its summed mass held to at least the
// floor. A red/blue swap scores 2, and so does a colour one side lost (screen colour over grey
// export ink, or the reverse). Pixels that `mask` holds (non-zero; the typed text's line boxes)
// count on neither side. Also returns how many tiles hold the export's colour (its own mass, the
// mean colour magnitude summed, at least the floor): the colour the guard has to judge.
std::pair<double, int> colourChange(const QImage &a, const QImage &b, const QImage &mask)
{
    const auto edges = [](int len) {
        const int n = std::max(1, len / kColourTile);
        QList<int> e;
        for (int i = 0; i <= n; ++i) {
            e << int(qint64(i) * len / n);
        }
        return e;
    };
    const QList<int> xs = edges(a.width());
    const QList<int> ys = edges(a.height());
    double worst = 0.0;
    int judged = 0;
    for (int r = 0; r + 1 < ys.size(); ++r) {
        for (int c = 0; c + 1 < xs.size(); ++c) {
            double change = 0.0;
            double mass = 0.0;
            double exported = 0.0;
            for (int y = ys.at(r); y < ys.at(r + 1); ++y) {
                const uchar *pa = a.constScanLine(y);
                const uchar *pb = b.constScanLine(y);
                const uchar *pm = mask.isNull() ? nullptr : mask.constScanLine(y);
                for (int x = xs.at(c); x < xs.at(c + 1); ++x) {
                    if (pm != nullptr && pm[x] != 0) {
                        continue;
                    }
                    const double ar = double(pa[4 * x]) - pa[4 * x + 1];
                    const double ab = double(pa[4 * x + 2]) - pa[4 * x + 1];
                    const double br = double(pb[4 * x]) - pb[4 * x + 1];
                    const double bb = double(pb[4 * x + 2]) - pb[4 * x + 1];
                    change += (std::abs(ar - br) + std::abs(ab - bb)) / 2.0;
                    mass += ((std::abs(ar) + std::abs(ab)) / 2.0
                                + (std::abs(br) + std::abs(bb)) / 2.0)
                        / 2.0;
                    exported += (std::abs(br) + std::abs(bb)) / 2.0;
                }
            }
            judged += exported >= kColourFloor ? 1 : 0;
            worst = std::max(worst, change / std::max(mass, kColourFloor));
        }
    }
    return {worst, judged};
}

// The hues of the clearly coloured pixels of `image` (|R − G| + |B − G| over 60): how many of six
// 60° sectors hold at least kHuePixels of them (the colour pens a page shows).
int hues(const QImage &image)
{
    std::array<int, 6> sectors{};
    for (int y = 0; y < image.height(); ++y) {
        const uchar *p = image.constScanLine(y);
        for (int x = 0; x < image.width(); ++x) {
            const int r = p[4 * x];
            const int g = p[4 * x + 1];
            const int b = p[4 * x + 2];
            if (std::abs(r - g) + std::abs(b - g) <= 60) {
                continue;
            }
            const double angle = std::atan2(std::sqrt(3.0) * (g - b), 2.0 * r - g - b);
            const int sector = int(std::floor((angle + M_PI) / (M_PI / 3.0))) % 6;
            ++sectors[std::size_t(sector)];
        }
    }
    return int(
        std::count_if(sectors.begin(), sectors.end(), [](int n) { return n >= kHuePixels; }));
}

// `image` with every pixel's colour taken away (each channel its luminance): an export that lost
// every pen's colour.
QImage withoutColour(const QImage &image)
{
    QImage out = image.copy();
    for (int y = 0; y < out.height(); ++y) {
        uchar *p = out.scanLine(y);
        for (int x = 0; x < out.width(); ++x) {
            const int luma = (299 * p[4 * x] + 587 * p[4 * x + 1] + 114 * p[4 * x + 2]) / 1000;
            p[4 * x] = p[4 * x + 1] = p[4 * x + 2] = uchar(luma);
        }
    }
    return out;
}

// The canvas's protected text layout (E12's test hook), reached through a pointer to member, so
// the canvas the editor made is read as it is.
struct CanvasText : PageCanvas
{
    using PageCanvas::textLayout;
};

} // namespace

class TestUiGoldens : public QObject
{
    Q_OBJECT

    using Setup = std::function<QQuickWindow *()>;

    std::unique_ptr<QQmlApplicationEngine> m_engine;
    std::unique_ptr<WindowManager> m_windows;
    QObject *m_theme = nullptr;
    QObject *m_gates = nullptr;
    QDir m_out;
    QHash<QString, Setup> m_scenes;
    // The window a scene made itself (cards, tooltip), deleted before the next scene.
    std::unique_ptr<QQuickWindow> m_scratch;
    // Whether the scenes run: under scripts/test-gpu.sh only.
    bool m_gpu = false;
    // A scene installed another synthetic library: the next scene installs the scenes' own again.
    bool m_otherLibrary = false;
    // The rows the scenes' library shows at its root (Files view, every type): what every scene
    // starts from.
    QStringList m_rootRows;
    // The notebooks of the scenes' library (folders walked breadth first); the editor scenes show
    // the first.
    QStringList m_notebooks;
    QString m_editorDoc;

    QQuickWindow *mainWindow() const
    {
        return qobject_cast<QQuickWindow *>(m_engine->rootObjects().value(0));
    }
    QObject *model() const
    {
        return paperline::bridge::LibraryModelBase::instance();
    }
    QObject *screen() const
    {
        return find(mainWindow()->contentItem(), QStringLiteral("screen"));
    }
    QObject *screenItem() const
    {
        return screen() != nullptr ? screen()->property("item").value<QObject *>() : nullptr;
    }

    // ---- The harness ----

    // Waits until no image under the window is loading, then three frames, then grabs; grabs
    // again (three frames apart) until two grabs agree, so a canvas still drawing or a late
    // thumbnail never makes a golden.
    QImage settle(QQuickWindow *w)
    {
        if (!QTest::qWaitFor([w] { return !imageLoading(w->contentItem()); }, kLoadMs)) {
            qWarning("settle: an image is still loading");
        }
        frames(w, 3);
        QImage last = w->grabWindow().convertToFormat(QImage::Format_RGBA8888);
        for (int i = 0; i < kStableTries; ++i) {
            frames(w, 3);
            if (!QTest::qWaitFor([w] { return !imageLoading(w->contentItem()); }, kLoadMs)) {
                qWarning("settle: an image is still loading");
            }
            QImage next = w->grabWindow().convertToFormat(QImage::Format_RGBA8888);
            if (next == last) {
                return next;
            }
            last = next;
        }
        qWarning("settle: %s never held still", qPrintable(w->objectName()));
        return last;
    }

    // Waits for `n` frames of `w`. The count is shared, not on this stack: frameSwapped comes from
    // the render thread, and a queued call already posted is delivered after the disconnect too.
    static void frames(QQuickWindow *w, int n)
    {
        const auto swapped = std::make_shared<std::atomic<int>>(0);
        const auto connection = QObject::connect(
            w, &QQuickWindow::frameSwapped, w, [swapped] { ++*swapped; }, Qt::QueuedConnection);
        for (int i = 0; i < n; ++i) {
            const int target = *swapped + 1;
            w->update();
            if (!QTest::qWaitFor([swapped, target] { return *swapped >= target; }, kFrameMs)) {
                break; // a window that is not exposed swaps nothing; the grab renders it anyway
            }
        }
        QObject::disconnect(connection);
    }

    // Compares `actual` with tests/goldens/ui/<name>.png (mismatch()). A failure writes
    // <name>.actual.png and <name>.diff.png to the output directory and is returned as a message
    // ("" when it matches). Images are written as opaque RGB at the strongest compression: what
    // scripts/approve-ui-goldens.sh copies is the golden committed (review M4).
    QString compareGolden(const QString &name, const QImage &actual)
    {
        const QString path
            = QStringLiteral(PAPERLINE_SOURCE_DIR "/tests/goldens/ui/%1.png").arg(name);
        const QImage golden = QImage(path).convertToFormat(QImage::Format_RGBA8888);
        QImage diff;
        QString why;
        if (golden.isNull()) {
            why = QStringLiteral("no golden");
            diff = QImage(actual.size(), QImage::Format_RGBA8888);
            diff.fill(QColor(255, 0, 0));
        } else {
            why = mismatch(golden, actual, &diff);
            if (why.isEmpty()) {
                return {};
            }
        }
        const QString actualPath = m_out.filePath(name + QStringLiteral(".actual.png"));
        const QString diffPath = m_out.filePath(name + QStringLiteral(".diff.png"));
        if (!actual.convertToFormat(QImage::Format_RGB888).save(actualPath, "PNG", 0)
            || !diff.convertToFormat(QImage::Format_RGB888).save(diffPath, "PNG", 0)) {
            why += QStringLiteral(" (the images could not be written)");
        }
        return QStringLiteral("%1: %2; wrote %3 and %4").arg(name, why, actualPath, diffPath);
    }

    // Runs scene `name` in both schemes; QFAILs with every message once both are done.
    void scene(const QString &name)
    {
        if (!m_gpu) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        const Setup setup = m_scenes.value(name);
        QVERIFY2(setup, qPrintable(QStringLiteral("no scene %1").arg(name)));
        QStringList failures;
        for (const char *scheme : kSchemes) {
            m_theme->setProperty("scheme", QString::fromLatin1(scheme));
            QQuickWindow *window = setup();
            if (window == nullptr) {
                failures << QStringLiteral("%1-%2: the scene could not be set up")
                                .arg(name, QLatin1String(scheme));
                continue;
            }
            // The window a user looks at is the active one (focus, the caret); every scene is
            // grabbed that way.
            window->requestActivate();
            if (!QTest::qWaitForWindowActive(window, kFrameMs)) {
                qWarning("%s: the window did not become active", qPrintable(name));
            }
            const QString failure
                = compareGolden(name + QLatin1Char('-') + QLatin1String(scheme), settle(window));
            if (!failure.isEmpty()) {
                qWarning("%s", qPrintable(failure));
                failures << failure;
            }
        }
        if (!failures.isEmpty()) {
            QFAIL(qPrintable(failures.join(QLatin1Char('\n'))));
        }
    }

    void addRows(const QStringList &names)
    {
        QTest::addColumn<QString>("name");
        for (const QString &n : names) {
            QTest::newRow(qPrintable(n)) << n;
        }
    }

    // ---- State shared by the scenes ----

    // The main window at `size` on `route`, with the online sync status, an idle tablet and no
    // document window; the screen is made anew (no state of an earlier scene survives in it).
    // `before` sets the library's state while no screen shows it (a change of the rows waits for
    // them through scenetools::settleRows), so its first frame is the scene's. Every wait ends on
    // a condition (I4).
    QQuickWindow *mainAt(QSize size, const QString &route, const std::function<bool()> &before = {})
    {
        m_scratch.reset();
        closeEditors();
        if (m_otherLibrary) {
            // resetLibrary() below waits until the scenes' rows show.
            m_otherLibrary = false;
            if (!paperline::bridge::seam_library(kLibrarySeed, 5, 2, 1, 2)) {
                return nullptr;
            }
        }
        QQuickWindow *w = mainWindow();
        if (!syncStatus(QString::fromLatin1(kSyncOnline))
            || !device(QString::fromLatin1(kDeviceIdle)) || !pairing(QStringLiteral("{}"))) {
            return nullptr;
        }
        QTest::qWait(0);
        // Every scene shows the one synthetic server, whatever an earlier scene chose: the
        // closed loopback port, the only server a test may name (E7's test rule).
        QMetaObject::invokeMethod(TestCore::current()->instances()->pairing(), "setServer",
            Q_ARG(QString, QStringLiteral("rmfakecloud")),
            Q_ARG(QString, QStringLiteral("http://127.0.0.1:1")));
        w->setProperty("route", QString());
        w->resize(size);
        if (!resetLibrary()) {
            qWarning("mainAt: the library did not show its root");
            return nullptr;
        }
        if (!QTest::qWaitFor(
                [w, size] { return w->size() == size && w->contentItem()->size() == size; },
                kFrameMs)) {
            qWarning("mainAt: the window was not resized");
            return nullptr;
        }
        // The empty window drawn at its new size before a screen is made in it: a screen made
        // while the resized window has not been drawn yet draws some of its text differently.
        frames(w, 2);
        if (before && !before()) {
            return nullptr;
        }
        w->setProperty("route", route);
        if (!QTest::qWaitFor([this] { return screenItem() != nullptr; }, kFrameMs)) {
            return nullptr;
        }
        w->requestActivate();
        if (!QTest::qWaitForWindowActive(w, kFrameMs)) {
            qWarning("mainAt: the main window did not become active");
        }
        return w;
    }

    // The library as every scene starts: the Files view at the root, every type, the grid, no tag,
    // no selection and no current row. True once it shows the root's rows (at once when it did
    // already: a setter given the value it has requests nothing).
    bool resetLibrary()
    {
        QObject *m = model();
        m->setProperty("view", QStringLiteral("files"));
        QMetaObject::invokeMethod(m, "openFolder", Q_ARG(QString, QString()));
        m->setProperty("filter", QStringLiteral("all"));
        m->setProperty("layoutMode", QStringLiteral("grid"));
        m->setProperty("selectedTags", QStringList());
        m->setProperty("tagTab", QStringLiteral("all"));
        QMetaObject::invokeMethod(m, "clearSelection");
        m->setProperty("currentRow", -1);
        return QTest::qWaitFor(
            [this] {
                return !model()->property("loading").toBool()
                    && model()->property("breadcrumbIds").toStringList().isEmpty()
                    && scenetools::rowIds() == m_rootRows;
            },
            kLoadMs);
    }

    void closeEditors()
    {
        if (m_windows->openCount() > 0) {
            m_windows->closeAll();
            if (!QTest::qWaitFor([this] { return m_windows->openCount() == 0; }, kFrameMs)) {
                qWarning("closeEditors: a document window stayed open");
            }
        }
        for (const QString &doc : std::as_const(m_notebooks)) {
            sessionState(doc, QString());
        }
    }

    // The row of the first document (not a folder) at or after `from`, -1 for none.
    int documentRow(int from = 0) const
    {
        QAbstractItemModel *rows = scenetools::libraryRows();
        for (int row = from; row < rows->rowCount(); ++row) {
            if (rows->data(rows->index(row, 0), scenetools::kKindRole).toString()
                != QLatin1String("folder")) {
                return row;
            }
        }
        return -1;
    }

    // The ids of the library's notebooks, folders walked breadth first.
    static QStringList notebookIds()
    {
        QStringList ids;
        for (const auto &notebook : scenetools::notebooks()) {
            ids << notebook.second;
        }
        return ids;
    }

    // The editor window of notebook `doc` at `size`, ready, with no override, at page 1 and the
    // panels of `tray` and `inspector`.
    QQuickWindow *openEditor(
        const QString &doc, QSize size, const QString &tray, const QString &inspector)
    {
        m_windows->openDocument(doc);
        QQuickWindow *editor = m_windows->windowFor(doc);
        if (editor == nullptr) {
            return nullptr;
        }
        auto *session = editor->property("session").value<QObject *>();
        if (!QTest::qWaitFor(
                [session] {
                    return session->property("state").toString() == QLatin1String("ready");
                },
                kLoadMs)) {
            qWarning("editor: the notebook did not open (state %s)",
                qPrintable(session->property("state").toString()));
            return nullptr;
        }
        editor->resize(size);
        if (!QTest::qWaitFor([editor, size] { return editor->size() == size; }, kFrameMs)) {
            qWarning("editor: the window was not resized");
            return nullptr;
        }
        editor->setProperty("panelsChosen", true);
        editor->setProperty("trayMode", tray);
        editor->setProperty("inspectorMode", inspector);
        return editor;
    }

    // The editor window of the scenes' notebook, over the main window at the library's root.
    QQuickWindow *editorAt(QSize size, const QString &tray, const QString &inspector)
    {
        if (mainAt(kWindow, QStringLiteral("library")) == nullptr) {
            return nullptr;
        }
        return openEditor(m_editorDoc, size, tray, inspector);
    }

    static QObject *sessionOf(QQuickWindow *editor)
    {
        return editor->property("session").value<QObject *>();
    }

    // A window made from QML `source` in the test's engine (it shares the singletons), shown at
    // `size`.
    QQuickWindow *scratch(const QByteArray &source, QSize size)
    {
        mainAt(kWindow, QStringLiteral("library"));
        QQmlComponent component(m_engine.get());
        component.setData(source, QUrl(QStringLiteral("qrc:/tst_ui_goldens/scene.qml")));
        QObject *object = component.create();
        if (object == nullptr) {
            qWarning("scratch: %s", qPrintable(component.errorString()));
            return nullptr;
        }
        m_scratch.reset(qobject_cast<QQuickWindow *>(object));
        if (!m_scratch) {
            delete object;
            return nullptr;
        }
        m_scratch->resize(size);
        m_scratch->show();
        return QTest::qWaitForWindowExposed(m_scratch.get()) ? m_scratch.get() : nullptr;
    }

    // ---- Scenes ----

    QQuickWindow *firstRun(int step, const std::function<bool(QObject *)> &prepare = {})
    {
        QQuickWindow *w = mainAt(kWindow, QStringLiteral("firstrun"));
        if (w == nullptr
            || !syncStatus(
                QStringLiteral(R"({"paired": false, "connected": false, "accountName": "",
                "serverLabel": "", "fetchDone": 0, "fetchTotal": 0, "lastSyncMs": null, "notice": ""})"))) {
            return nullptr;
        }
        QObject *flow = screenItem();
        if (prepare && !prepare(flow)) {
            return nullptr;
        }
        flow->setProperty("step", step);
        QTest::qWait(0);
        return w;
    }

    QQuickWindow *tabletStep(const char *deviceJson)
    {
        QQuickWindow *w = firstRun(4);
        if (w == nullptr || !device(merged(kDeviceIdle, deviceJson))) {
            return nullptr;
        }
        return w;
    }

    // The library at `size`: `before` sets the model's state before the screen is made, `after`
    // acts on the screen (opens a menu).
    QQuickWindow *libraryScene(QSize size, const std::function<bool()> &before = {},
        const std::function<bool()> &after = {})
    {
        QQuickWindow *w = mainAt(size, QStringLiteral("library"), before);
        if (w == nullptr || (after && !after())) {
            return nullptr;
        }
        return w;
    }

    QQuickWindow *settingsScene(
        QSize size, const char *deviceJson, const std::function<bool(QObject *)> &prepare = {})
    {
        QQuickWindow *w = mainAt(size, QStringLiteral("settings"));
        // The synthetic server answers: the account card shows a paired, connected installation.
        if (w == nullptr || !device(merged(kDeviceIdle, deviceJson))
            || !pairing(QStringLiteral(R"({"probeState": "ok", "probeMessage": "probeOk"})"))) {
            return nullptr;
        }
        QObject *settings = screenItem();
        if (prepare && !prepare(settings)) {
            return nullptr;
        }
        return w;
    }

    // Scrolls the settings page so `name` is near the top.
    static bool reveal(QObject *settings, const QString &name)
    {
        auto *flick = qobject_cast<QQuickItem *>(find(settings, QStringLiteral("settingsFlick")));
        auto *item = qobject_cast<QQuickItem *>(find(settings, name));
        if (flick == nullptr || item == nullptr) {
            return false;
        }
        auto *content = flick->property("contentItem").value<QQuickItem *>();
        const qreal y = item->mapToItem(content, QPointF(0, 0)).y();
        const qreal most
            = std::max(0.0, flick->property("contentHeight").toReal() - flick->height());
        flick->setProperty("contentY", std::clamp(y - 24.0, 0.0, most));
        return true;
    }

    static bool openPopup(QObject *root, const QString &name)
    {
        QObject *popup = find(root, name);
        if (popup == nullptr || !QMetaObject::invokeMethod(popup, "open")) {
            return false;
        }
        return QTest::qWaitFor([popup] { return popup->property("opened").toBool(); }, kFrameMs);
    }

    QQuickWindow *editorScene(QSize size, const QString &tray, const QString &inspector,
        const std::function<bool(QQuickWindow *)> &prepare = {})
    {
        QQuickWindow *editor = editorAt(size, tray, inspector);
        if (editor == nullptr || (prepare && !prepare(editor))) {
            return nullptr;
        }
        return editor;
    }

    // A §4.4.7 state other than ready, over the notebook's window: as a session in that state has
    // no pages yet, the override also leaves no page, page info or layer.
    QQuickWindow *editorState(const char *json)
    {
        return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"),
            [this, json](QQuickWindow *editor) {
                auto *session = sessionOf(editor);
                const QString state = QJsonDocument::fromJson(QByteArray(json))
                                          .object()
                                          .value(QLatin1String("state"))
                                          .toString();
                const QString full
                    = merged(R"({"pageCount": 0, "pageInfo": {}, "layers": []})", json);
                return sessionState(m_editorDoc, full)
                    && QTest::qWaitFor(
                        [session, state] { return session->property("state").toString() == state; },
                        kFrameMs);
            });
    }

    void defineScenes()
    {
        // first_run
        m_scenes.insert(QStringLiteral("firstrun-welcome"), [this] { return firstRun(1); });
        m_scenes.insert(QStringLiteral("firstrun-server-unreachable"), [this] {
            return firstRun(2,
                       [](QObject *) {
                           QObject *controller = TestCore::current()->instances()->pairing();
                           QMetaObject::invokeMethod(controller, "setServer",
                               Q_ARG(QString, QStringLiteral("rmfakecloud")),
                               Q_ARG(QString, QStringLiteral("http://127.0.0.1:1")));
                           return controller->property("serverUrl").toString()
                               == QLatin1String("http://127.0.0.1:1");
                       })
                        != nullptr
                    && QTest::qWaitFor(
                        [] {
                            return TestCore::current()
                                       ->instances()
                                       ->pairing()
                                       ->property("probeState")
                                       .toString()
                                == QLatin1String("unreachable");
                        },
                        kLoadMs)
                ? mainWindow()
                : nullptr;
        });
        m_scenes.insert(QStringLiteral("firstrun-code"), [this] {
            QQuickWindow *w = firstRun(3);
            if (w == nullptr) {
                return w;
            }
            auto *boxes
                = qobject_cast<QQuickItem *>(find(screenItem(), QStringLiteral("codeBoxes")));
            if (boxes == nullptr) {
                return static_cast<QQuickWindow *>(nullptr);
            }
            // Six of the eight characters, typed into the boxes' one hidden field.
            QQuickItem *input = nullptr;
            const auto children = boxes->childItems();
            for (QQuickItem *child : children) {
                if (qstrcmp(child->metaObject()->className(), "QQuickTextInput") == 0) {
                    input = child;
                }
            }
            if (input == nullptr) {
                return static_cast<QQuickWindow *>(nullptr);
            }
            input->setProperty("text", QStringLiteral("abcd12"));
            boxes->forceActiveFocus();
            return boxes->property("code").toString() == QLatin1String("abcd12") ? w : nullptr;
        });
        m_scenes.insert(QStringLiteral("firstrun-tablet-discovering"),
            [this] { return tabletStep(R"({"state": "discovering", "ssh": "waiting"})"); });
        m_scenes.insert(QStringLiteral("firstrun-tablet-found"), [this] {
            return tabletStep(
                R"({"state": "found", "address": "192.0.2.40", "model": "reMarkable 2",
                "foundBy": "lanScan", "ssh": "reachable"})");
        });
        m_scenes.insert(QStringLiteral("firstrun-tablet-notfound"), [this] {
            return tabletStep(
                R"({"state": "notFound", "address": "", "foundBy": "", "ssh": "notChecked",
                "message": "notFound"})");
        });
        m_scenes.insert(QStringLiteral("firstrun-tablet-multiple"), [this] {
            return tabletStep(R"({"state": "multiple", "candidates": [
                {"address": "192.0.2.40", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"},
                {"address": "192.0.2.41", "banner": "SSH-2.0-dropbear", "foundBy": "lanScan"}]})");
        });
        m_scenes.insert(QStringLiteral("firstrun-paired"), [this] {
            QQuickWindow *w = firstRun(5);
            if (w == nullptr) {
                return w;
            }
            return syncStatus(merged(kSyncOnline, R"({"fetchDone": 3, "fetchTotal": 7})"))
                ? w
                : nullptr;
        });

        // library
        m_scenes.insert(QStringLiteral("library-grid"), [this] {
            return libraryScene(kWindow, [this] {
                const int first = documentRow();
                const int second = documentRow(first + 1);
                QMetaObject::invokeMethod(model(), "select", Q_ARG(int, first),
                    Q_ARG(QString, QStringLiteral("replace")));
                QMetaObject::invokeMethod(model(), "select", Q_ARG(int, second),
                    Q_ARG(QString, QStringLiteral("toggle")));
                return first >= 0 && second >= 0
                    && model()->property("selectionCount").toInt() == 2;
            });
        });
        m_scenes.insert(QStringLiteral("library-list"), [this] {
            return libraryScene(kWindow, [this] {
                model()->setProperty("layoutMode", QStringLiteral("list"));
                return true;
            });
        });
        m_scenes.insert(QStringLiteral("library-tags"), [this] {
            return libraryScene(kWindow, [this] {
                // Every tag of the library, whatever the view (each result carries them).
                const QVariantList tags = model()->property("allTags").toList();
                if (tags.isEmpty()) {
                    qWarning("library-tags: the synthetic library has no tags");
                    return false;
                }
                const QVariant first = tags.first();
                const QString tag = first.canConvert<QVariantMap>()
                    ? first.toMap().value(QStringLiteral("name")).toString()
                    : first.toString();
                return !tag.isEmpty() && scenetools::settleRows([this, tag] {
                    model()->setProperty("view", QStringLiteral("tags"));
                    model()->setProperty("selectedTags", QStringList{tag});
                });
            });
        });
        m_scenes.insert(QStringLiteral("library-skeleton"), [this] {
            return libraryScene(kWindow, [this] {
                return scenetools::settleRows([this] {
                    model()->setProperty("view", QStringLiteral("tags"));
                    model()->setProperty(
                        "selectedTags", QStringList{QStringLiteral("paperline-test-no-such-tag")});
                }) && syncStatus(merged(kSyncOnline, R"({"fetchDone": 2, "fetchTotal": 10})"));
            });
        });
        m_scenes.insert(QStringLiteral("library-empty-trash"), [this] {
            return libraryScene(kWindow, [this] {
                return scenetools::settleRows(
                    [this] { model()->setProperty("view", QStringLiteral("trash")); });
            });
        });
        m_scenes.insert(QStringLiteral("library-empty-favorites"), [this] {
            // The scenes' library has a favourite: a small synthetic library without one (the first
            // such seed, so always the same one); the next scene installs the scenes' library
            // again.
            return libraryScene(kWindow, [this] {
                m_otherLibrary = true;
                for (quint64 seed = 1; seed < 32; ++seed) {
                    // Each step changes the rows shown: another library, then its favourites (a
                    // root of three documents, fewer of them pinned), then its root again.
                    bool installed = false;
                    if (!scenetools::settleRows([seed, &installed] {
                            installed = paperline::bridge::seam_library(seed, 2, 1, 0, 0);
                        })
                        || !installed || !scenetools::settleRows([this] {
                               model()->setProperty("view", QStringLiteral("favorites"));
                           })) {
                        return false;
                    }
                    if (model()->property("emptyReason").toString()
                        == QLatin1String("noFavorites")) {
                        return true;
                    }
                    if (!scenetools::settleRows(
                            [this] { model()->setProperty("view", QStringLiteral("files")); })) {
                        return false;
                    }
                }
                qWarning("library-empty-favorites: no small synthetic library without a favourite");
                return false;
            });
        });
        m_scenes.insert(QStringLiteral("library-offline"), [this] {
            return libraryScene(kWindow, [] {
                return syncStatus(
                    merged(kSyncOnline, R"({"connected": false, "notice": "offline"})"));
            });
        });
        m_scenes.insert(QStringLiteral("library-sync10"), [this] {
            return libraryScene(
                kWindow, [] { return syncStatus(merged(kSyncOnline, R"({"notice": "sync10"})")); });
        });
        m_scenes.insert(QStringLiteral("library-cloud-warning"), [this] {
            return libraryScene(kWindow, [] {
                return syncStatus(merged(kSyncOnline,
                    R"({"serverKind": "official", "serverLabel": "reMarkable cloud",
                    "cloudLimitWarning": true})"));
            });
        });
        m_scenes.insert(QStringLiteral("library-context-menu"), [this] {
            return libraryScene(kWindow, {}, [this] {
                const int row = documentRow();
                model()->setProperty("currentRow", row);
                // The menu opens at the current card: once the grid shows it.
                QObject *grid = find(screenItem(), QStringLiteral("libraryGrid"));
                return row >= 0 && grid != nullptr
                    && QTest::qWaitFor(
                        [grid, row] {
                            return grid->property("currentIndex").toInt() == row
                                && grid->property("currentItem").value<QQuickItem *>() != nullptr;
                        },
                        kFrameMs)
                    && QMetaObject::invokeMethod(screenItem(), "openContextMenuAtCurrent")
                    && QTest::qWaitFor(
                        [this] {
                            QObject *menu = find(screenItem(), QStringLiteral("contextMenu"));
                            return menu != nullptr && menu->property("opened").toBool();
                        },
                        kFrameMs);
            });
        });
        m_scenes.insert(QStringLiteral("library-split-menu"), [this] {
            return libraryScene(kWindow, {},
                [this] { return openPopup(screenItem(), QStringLiteral("splitMenu")); });
        });
        m_scenes.insert(
            QStringLiteral("library-minimum"), [this] { return libraryScene(kMinimum); });
        // E6's hand-off (CA74): Files and Tags at the widest of the measured widths, and Tags
        // at the minimum.
        m_scenes.insert(QStringLiteral("library-wide"), [this] { return libraryScene(kWide); });
        m_scenes.insert(QStringLiteral("library-tags-wide"), [this] {
            return libraryScene(kWide, [this] {
                return scenetools::settleRows(
                    [this] { model()->setProperty("view", QStringLiteral("tags")); });
            });
        });
        m_scenes.insert(QStringLiteral("library-tags-minimum"), [this] {
            return libraryScene(kMinimum, [this] {
                return scenetools::settleRows(
                    [this] { model()->setProperty("view", QStringLiteral("tags")); });
            });
        });

        // cards
        m_scenes.insert(QStringLiteral("library-card-states"), [this] { return cardStates(); });

        // settings
        m_scenes.insert(
            QStringLiteral("settings-overview"), [this] { return settingsScene(kWindow, "{}"); });
        m_scenes.insert(QStringLiteral("settings-tablet-found"), [this] {
            return settingsScene(kWindow, kDeviceReady,
                [](QObject *s) { return reveal(s, QStringLiteral("tabletCard")); });
        });
        m_scenes.insert(QStringLiteral("settings-hostkey-changed"), [this] {
            return settingsScene(kWindow, kDeviceReady, [](QObject *s) {
                if (!reveal(s, QStringLiteral("tabletCard"))
                    || !device(merged(kDeviceReady,
                        R"({"ssh": "hostKeyChanged", "hostKeyFingerprint": "SHA256:synthetic-new-key",
                        "previousHostKeyFingerprint": "SHA256:synthetic-old-key", "message": "hostKeyChanged"})"))) {
                    return false;
                }
                QObject *sheet = find(s, QStringLiteral("hostKeySheet"));
                return sheet != nullptr
                    && QTest::qWaitFor(
                        [sheet] { return sheet->property("opened").toBool(); }, kFrameMs);
            });
        });
        m_scenes.insert(QStringLiteral("settings-shortcut-conflict"), [this] {
            return settingsScene(kWindow, "{}", [](QObject *s) {
                QObject *card = find(s, QStringLiteral("shortcutsCard"));
                if (card == nullptr) {
                    return false;
                }
                card->setProperty("capturingAction", QStringLiteral("tool-select"));
                card->setProperty("conflict", QString());
                QMetaObject::invokeMethod(card, "bind",
                    Q_ARG(QString, QStringLiteral("tool-select")),
                    Q_ARG(QString, QStringLiteral("T")));
                // The row being captured (the refusal text sits at the card's top, far above it).
                return reveal(s, QStringLiteral("shortcut-tool-select"))
                    && card->property("capturingAction").toString() == QLatin1String("tool-select")
                    && !card->property("conflict").toString().isEmpty();
            });
        });
        m_scenes.insert(QStringLiteral("settings-about"), [this] {
            return settingsScene(kWindow, "{}", [](QObject *s) {
                if (!openPopup(s, QStringLiteral("aboutSheet"))) {
                    return false;
                }
                // The commit changes with every commit: the golden shows a fixed one.
                QObject *commit = find(s, QStringLiteral("commit"));
                return commit != nullptr
                    && commit->setProperty("text", QStringLiteral("0123456789ab"));
            });
        });
        const auto backup = [this](const char *deviceJson) {
            return settingsScene(kWindow, kDeviceReady, [deviceJson](QObject *s) {
                return reveal(s, QStringLiteral("tabletCard"))
                    && openPopup(s, QStringLiteral("backupDialog"))
                    && device(merged(kDeviceReady, deviceJson));
            });
        };
        m_scenes.insert(QStringLiteral("settings-backup-running"), [backup] {
            return backup(
                R"({"backupState": "running", "backupPhase": "copying", "backupDone": 50, "backupTotal": 200})");
        });
        m_scenes.insert(QStringLiteral("settings-backup-verified"), [backup] {
            return backup(
                R"({"backupState": "verified", "backupPath": "/nonexistent/paperline-backup"})");
        });
        m_scenes.insert(QStringLiteral("settings-backup-incomplete"), [backup] {
            return backup(
                R"({"backupState": "incomplete", "message": "incomplete", "backupPath": "/nonexistent/paperline-backup"})");
        });
        m_scenes.insert(QStringLiteral("settings-unpair"), [this] {
            return settingsScene(kWindow, "{}",
                [](QObject *s) { return openPopup(s, QStringLiteral("unpairSheet")); });
        });
        m_scenes.insert(QStringLiteral("settings-filtered"), [this] {
            return settingsScene(kWindow, kDeviceReady, [](QObject *s) {
                QObject *field = find(s, QStringLiteral("findSetting"));
                return field != nullptr && field->setProperty("text", QStringLiteral("backup"))
                    && QTest::qWaitFor(
                        [s] { return s->property("filter").toString() == QLatin1String("backup"); },
                        kFrameMs);
            });
        });
        m_scenes.insert(
            QStringLiteral("settings-minimum"), [this] { return settingsScene(kMinimum, "{}"); });
        // The Tablet card's backup list (spec §11.4, G39 fix round 1), scrolled to the top once
        // the list shows the seam's state: `rows` rows, or the list's message when it has none.
        const auto backups = [this](const QByteArray &deviceJson, int rows) {
            return settingsScene(kWindow, deviceJson.constData(), [rows](QObject *s) {
                const bool shown = QTest::qWaitFor(
                    [s, rows] {
                        QObject *list = find(s, QStringLiteral("backupRows"));
                        QObject *message = find(s, QStringLiteral("backupsMessage"));
                        return rows > 0
                            ? list != nullptr && list->property("count").toInt() == rows
                            : message != nullptr && message->property("visible").toBool();
                    },
                    kFrameMs);
                return shown && reveal(s, QStringLiteral("backupList"));
            });
        };
        // Newest first; one size the listing counted only in part, so it and the total say
        // "at least"; one backup not verified.
        m_scenes.insert(QStringLiteral("settings-backups-list"), [backups] {
            const QJsonArray rows{backupRow(QStringLiteral("2025-12-31T09:10:00Z"), "paper-pro",
                                      1288490189, false, true),
                backupRow(QStringLiteral("2025-12-24T18:45:00Z"), "rm2", 734003200, true, false),
                backupRow(QStringLiteral("2025-12-17T08:05:00Z"), "rm2", 1181116006, false, true),
                backupRow(QStringLiteral("2025-11-30T20:30:00Z"), "rm1", 524288000, false, true)};
            return backups(readyWithBackups(rows, false, ""), int(rows.size()));
        });
        // A backup folder that cannot be read, or a chosen one that is not there: the list's
        // message, not "No backups yet.".
        m_scenes.insert(QStringLiteral("settings-backups-unreadable"), [backups] {
            return backups(readyWithBackups(QJsonArray(), false, "backupsUnreadable"), 0);
        });
        // pl-device's LIST_MAX (256) newest backups of a folder that holds more: every size
        // exact, the total "at least".
        m_scenes.insert(QStringLiteral("settings-backups-cut"), [backups] {
            constexpr int kListMax = 256;
            const QDateTime newest(QDate(2025, 12, 31), QTime(6, 0), QTimeZone::UTC);
            QJsonArray rows;
            for (int i = 0; i < kListMax; ++i) {
                rows.append(backupRow(newest.addSecs(qint64(i) * -6 * 3600).toString(Qt::ISODate),
                    "rm2", 1073741824 + qint64(i % 7) * 52428800, false, true));
            }
            return backups(readyWithBackups(rows, true, ""), kListMax);
        });

        // editor
        m_scenes.insert(QStringLiteral("editor-tray"), [this] {
            return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"));
        });
        m_scenes.insert(QStringLiteral("editor-rail"), [this] {
            return editorScene(kWindow, QStringLiteral("rail"), QStringLiteral("open"));
        });
        m_scenes.insert(QStringLiteral("editor-focus"), [this] {
            return editorScene(kWindow, QStringLiteral("rail"), QStringLiteral("strip"));
        });
        m_scenes.insert(QStringLiteral("editor-find"), [this] {
            return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"),
                [this](QQuickWindow *editor) {
                    editor->setProperty("findOpen", true);
                    QObject *field = find(editor->contentItem(), QStringLiteral("findField"));
                    if (field != nullptr) {
                        field->setProperty("text", QStringLiteral("synthetic"));
                    }
                    return field != nullptr
                        && sessionState(m_editorDoc,
                            QStringLiteral(
                                R"({"findCount": 4, "findIndex": 2, "scanPage": 3, "scanTotal": 10})"))
                        && QTest::qWaitFor(
                            [editor] {
                                return sessionOf(editor)->property("findCount").toInt() == 4;
                            },
                            kFrameMs);
                });
        });
        m_scenes.insert(QStringLiteral("editor-overview"), [this] {
            return editorScene(
                kWindow, QStringLiteral("tray"), QStringLiteral("open"), [](QQuickWindow *editor) {
                    editor->setProperty("overviewOpen", true);
                    return true;
                });
        });
        m_scenes.insert(QStringLiteral("editor-inspector-page"), [this] {
            return editorScene(
                kWindow, QStringLiteral("tray"), QStringLiteral("open"), [](QQuickWindow *editor) {
                    QObject *inspector
                        = find(editor->contentItem(), QStringLiteral("editorInspector"));
                    return inspector != nullptr
                        && inspector->setProperty("tab", QStringLiteral("page"));
                });
        });
        m_scenes.insert(QStringLiteral("editor-inspector-info"), [this] {
            return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"),
                [this](QQuickWindow *editor) {
                    QObject *inspector
                        = find(editor->contentItem(), QStringLiteral("editorInspector"));
                    // The document's own Info (the override replaces the whole map), with the note
                    // that typed text is laid out approximately.
                    QObject *session = sessionOf(editor);
                    if (!QTest::qWaitFor(
                            [session] { return !session->property("docInfo").toMap().isEmpty(); },
                            kFrameMs)) {
                        return false;
                    }
                    QJsonObject info
                        = QJsonObject::fromVariantMap(session->property("docInfo").toMap());
                    info.insert(QStringLiteral("approximateTextLayout"), QStringLiteral("true"));
                    // Opening the document records the clock's time: the golden shows a fixed one.
                    info.insert(QStringLiteral("lastOpened"), QString::number(kLastSync));
                    QJsonObject json;
                    json.insert(QStringLiteral("docInfo"), info);
                    return inspector != nullptr
                        && inspector->setProperty("tab", QStringLiteral("info"))
                        && sessionState(m_editorDoc,
                            QString::fromUtf8(QJsonDocument(json).toJson(QJsonDocument::Compact)));
                });
        });
        m_scenes.insert(QStringLiteral("editor-link-preview"), [this] {
            return editorScene(
                kWindow, QStringLiteral("tray"), QStringLiteral("open"), [](QQuickWindow *editor) {
                    QObject *preview = find(editor->contentItem(), QStringLiteral("linkPreview"));
                    if (preview == nullptr) {
                        return false;
                    }
                    preview->setProperty("anchorRect", QRectF(420, 300, 160, 22));
                    return preview->setProperty(
                        "target", QStringLiteral("https://example.org/notes"));
                });
        });
        m_scenes.insert(QStringLiteral("editor-toast"), [this] {
            return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"),
                [this](QQuickWindow *editor) {
                    // The toast a gated shortcut shows (Ctrl+B, say), kept on screen past its 4
                    // s for the grab.
                    QObject *toasts = find(editor->contentItem(), QStringLiteral("editorToasts"));
                    int id = 0;
                    return toasts != nullptr && toasts->setProperty("timeoutMs", 600000)
                        && QMetaObject::invokeMethod(toasts, "show", Q_RETURN_ARG(int, id),
                            Q_ARG(QString, m_gates->property("text").toString()),
                            Q_ARG(QString, QString()), Q_ARG(bool, false), Q_ARG(bool, false));
                });
        });
        m_scenes.insert(QStringLiteral("editor-downloading"), [this] {
            return editorState(
                R"({"state": "downloading", "downloadDone": 2, "downloadTotal": 5})");
        });
        m_scenes.insert(QStringLiteral("editor-password"),
            [this] { return editorState(R"({"state": "needsPassword"})"); });
        m_scenes.insert(QStringLiteral("editor-epub-pending"), [this] {
            return editorState(R"({"state": "epubPending", "messageId": "epubPending",
                "docInfo": {"title": "Synthetic EPUB", "authors": "A. Synthetic"}})");
        });
        m_scenes.insert(QStringLiteral("editor-download-failed"),
            [this] { return editorState(R"({"state": "error", "messageId": "downloadFailed"})"); });
        m_scenes.insert(QStringLiteral("editor-newer-format"),
            [this] { return editorState(R"({"state": "error", "messageId": "newerFormat"})"); });
        m_scenes.insert(QStringLiteral("editor-minimum"), [this] {
            QQuickWindow *editor
                = editorAt(kMinimum, QStringLiteral("tray"), QStringLiteral("open"));
            if (editor == nullptr) {
                return editor;
            }
            // The responsive defaults of the width (spec §4.1): the rail and the edge strip.
            editor->setProperty("panelsChosen", false);
            QMetaObject::invokeMethod(editor, "applyDefaults");
            return editor->property("trayMode").toString() == QLatin1String("rail")
                    && editor->property("inspectorMode").toString() == QLatin1String("strip")
                ? editor
                : nullptr;
        });

        // E14's hand-off (CA73, E14 review R2-2): the header at 1400 px, and the Fit menu with
        // its lock entry below the three fit modes.
        m_scenes.insert(QStringLiteral("editor-wide"), [this] {
            return editorScene(kEditorWide, QStringLiteral("tray"), QStringLiteral("open"));
        });
        m_scenes.insert(QStringLiteral("editor-fit-menu"), [this] {
            return editorScene(
                kWindow, QStringLiteral("tray"), QStringLiteral("open"), [](QQuickWindow *editor) {
                    return openPopup(editor->contentItem(), QStringLiteral("fitMenu"));
                });
        });

        // export
        const auto exportScene = [this](const char *format) {
            return editorScene(kWindow, QStringLiteral("tray"), QStringLiteral("open"),
                [format](QQuickWindow *editor) {
                    QMetaObject::invokeMethod(editor, "openExport", Q_ARG(QVariant, QVariantList()),
                        Q_ARG(QString, QString::fromLatin1(format)));
                    QObject *dialog = find(editor->contentItem(), QStringLiteral("exportDialog"));
                    if (dialog == nullptr) {
                        dialog = find(editor, QStringLiteral("exportDialog"));
                    }
                    return dialog != nullptr
                        && QTest::qWaitFor(
                            [dialog] { return dialog->property("opened").toBool(); }, kFrameMs);
                });
        };
        m_scenes.insert(QStringLiteral("export-pdf"), [exportScene] { return exportScene("pdf"); });
        m_scenes.insert(QStringLiteral("export-png"), [exportScene] { return exportScene("png"); });

        // tooltip
        m_scenes.insert(QStringLiteral("disabled-reason"), [this] { return disabledReason(); });
    }

    // A page on screen and as the export draws it: the editor's first page fitted, settled and
    // cropped to the page (window pixels at device pixel ratio 1), the CPU render of the same
    // page at the crop's width, both `w × h`, and the typed text's line boxes on the crop (grown
    // by kTextMargin; non-zero where they are); `why` says what went wrong instead.
    struct PageCapture
    {
        QImage screen;
        QImage cpu;
        QImage textMask;
        QString why;
    };

    PageCapture capturePage(QQuickWindow *editor)
    {
        PageCapture out;
        QObject *session = sessionOf(editor);
        auto *canvas
            = qobject_cast<PageCanvas *>(find(editor->contentItem(), QStringLiteral("canvas")));
        if (canvas == nullptr
            || !QMetaObject::invokeMethod(canvas, "fit", Q_ARG(QString, QStringLiteral("page")))) {
            out.why = QStringLiteral("no canvas to fit");
            return out;
        }
        if (!QTest::qWaitFor(
                [session] { return !session->property("pageText").toString().isEmpty(); },
                kLoadMs)) {
            out.why = QStringLiteral("the page's text alternative never came");
            return out;
        }
        const QImage frame = settle(editor);
        if (editor->devicePixelRatio() != 1.0) {
            out.why = QStringLiteral("device pixel ratio %1").arg(editor->devicePixelRatio());
            return out;
        }
        const QRect page = canvas->mapRectToScene(canvas->property("pageRect").toRectF())
                               .toAlignedRect()
                               .intersected(frame.rect());
        if (page.width() <= 200 || page.height() <= 200) {
            out.why = QStringLiteral("page %1x%2").arg(page.width()).arg(page.height());
            return out;
        }
        const auto id = session->property("sessionId").value<quint64>();
        const rust::Vec<uint8_t> exported
            = paperline::bridge::seam_render_page_cpu(id, 0, uint32_t(page.width()));
        // CA48: a golden render is never approximated (the seam answers nothing then).
        if (exported.empty() || exported.size() % (4 * size_t(page.width())) != 0) {
            out.why = QStringLiteral("the CPU render failed or was approximated");
            return out;
        }
        const int exportHeight = int(exported.size() / (4 * size_t(page.width())));
        // The two heights can differ by the rounding of the page's edge.
        if (std::abs(exportHeight - page.height()) > 2) {
            out.why = QStringLiteral("export %1 px high, screen %2")
                          .arg(exportHeight)
                          .arg(page.height());
            return out;
        }
        const int w = page.width();
        const int h = std::min(exportHeight, page.height());
        out.screen = frame.copy(QRect(page.topLeft(), QSize(w, h)))
                         .convertToFormat(QImage::Format_RGBA8888);
        out.cpu = QImage(w, h, QImage::Format_RGBA8888);
        for (int y = 0; y < h; ++y) {
            std::memcpy(
                out.cpu.scanLine(y), exported.data() + size_t(y) * 4 * size_t(w), 4 * size_t(w));
        }
        // The laid-out lines (paragraphs and list markers) the canvas drew, page units, on the
        // crop.
        const TextLayoutEngine &(PageCanvas::*layoutOf)() const = &CanvasText::textLayout;
        const TextLayoutEngine &text = (canvas->*layoutOf)();
        out.textMask = QImage(w, h, QImage::Format_Grayscale8);
        out.textMask.fill(0);
        QPainter painter(&out.textMask);
        const auto onCrop = [canvas, page](QPointF pagePoint) {
            return canvas->mapToScene(canvas->pageToItem(pagePoint)) - QPointF(page.topLeft());
        };
        for (const auto *layouts : {&text.layouts(), &text.markerLayouts()}) {
            for (const auto &layout : *layouts) {
                for (int i = 0; i < layout->lineCount(); ++i) {
                    const QRectF box
                        = layout->lineAt(i).naturalTextRect().translated(layout->position());
                    const QRectF onPage
                        = QRectF(onCrop(box.topLeft()), onCrop(box.bottomRight()))
                              .normalized()
                              .adjusted(-kTextMargin, -kTextMargin, kTextMargin, kTextMargin);
                    painter.fillRect(onPage.toAlignedRect(), Qt::white);
                }
            }
        }
        painter.end();
        return out;
    }

    // One card per state of LIB-12 (synthetic rows; no thumbnail).
    QQuickWindow *cardStates()
    {
        static const QByteArray source = R"(
import QtQuick
import Paperline
import Paperline.Style

Window {
    objectName: "cardStates"
    color: Theme.bg
    function row(state, extra) {
        const base = {
            docId: "11111111-2222-4333-8444-555555555555",
            name: "Synthetic " + state,
            kind: "notebook",
            fileType: "notebook",
            pageCount: 3,
            modified: 1766880000000,
            sizeBytes: 2048,
            tags: [],
            pinned: false,
            state: state,
            isNew: false,
            selected: false,
            thumbSource: "",
            itemCount: 0,
            pageId: "",
            pageNumber: 0
        };
        for (const key in extra)
            base[key] = extra[key];
        return base;
    }
    Grid {
        x: 24
        y: 24
        columns: 5
        spacing: 24
        DocCard { index: 0; model: row("ready", {}) }
        DocCard { index: 1; model: row("downloading", {}) }
        DocCard { index: 2; model: row("downloadFailed", {}) }
        DocCard { index: 3; model: row("quarantined", {}) }
        DocCard { index: 4; model: row("newerFormat", {}) }
        DocCard { index: 5; model: row("archived", {}) }
        DocCard { index: 6; model: row("incomplete", {}) }
        DocCard { index: 7; model: row("ready", {name: "Synthetic new", isNew: true}) }
        DocCard { index: 8; model: row("ready", {name: "Synthetic selected favourite", selected: true, pinned: true}) }
        DocCard { index: 9; model: row("ready", {name: "Synthetic folder", kind: "folder", fileType: "", itemCount: 3}) }
    }
}
)";
        return scratch(source, kWindow);
    }

    // A disabled button's reason as its tooltip (shown directly: hover cannot be synthesised
    // reliably).
    QQuickWindow *disabledReason()
    {
        static const QByteArray source = R"(
import QtQuick
import Paperline
import Paperline.Style

Window {
    objectName: "disabledReason"
    color: Theme.bg
    PlButton {
        id: button
        objectName: "gatedButton"
        x: 40
        y: 40
        text: qsTr("New notebook")
        iconName: "plus"
        enabled: false
        disabledReason: Gates.library
    }
    PlToolTip {
        objectName: "reasonTip"
        parent: button
        x: 12
        y: button.height + 6
        delay: 0
        visible: true
        text: button.disabledReason
    }
}
)";
        QQuickWindow *w = scratch(source, QSize(560, 220));
        if (w == nullptr) {
            return w;
        }
        QObject *tip = find(w->contentItem(), QStringLiteral("reasonTip"));
        if (tip == nullptr) {
            tip = find(w, QStringLiteral("reasonTip"));
        }
        return tip != nullptr
                && QTest::qWaitFor([tip] { return tip->property("opened").toBool(); }, kFrameMs)
            ? w
            : nullptr;
    }

private slots:
    void initTestCase()
    {
        // The scene list is checked everywhere; the scenes themselves draw only under
        // scripts/test-gpu.sh.
        defineScenes();
        m_gpu = property("gpu").toBool();
        if (!m_gpu) {
            return;
        }
        qputenv("TZ", "UTC");
        tzset();
        QLocale::setDefault(QLocale(QLocale::English, QLocale::UnitedStates));
        QGuiApplication::styleHints()->setCursorFlashTime(0);
        // The pointer far from every window: no hover state in any golden (Xvfb puts it in the
        // screen's centre).
        // The pointer goes to the screen's last pixel, out of every scene, whatever the screen
        // size.
        QScreen *screen = QGuiApplication::primaryScreen();
        QCursor::setPos(screen, screen->geometry().bottomRight());
        const QByteArray out = qgetenv("PAPERLINE_GOLDEN_OUT");
        // The test binary sits in <build dir>/tests.
        m_out = QDir(out.isEmpty() ? QDir(QCoreApplication::applicationDirPath())
                                         .filePath(QStringLiteral("../ui-goldens"))
                                   : QString::fromLocal8Bit(out));
        QVERIFY(m_out.mkpath(QStringLiteral(".")));
        m_out = QDir(m_out.canonicalPath());

        QVERIFY(paperline::bridge::seam_library(kLibrarySeed, 5, 2, 1, 2));
        QVERIFY(syncStatus(QString::fromLatin1(kSyncOnline)));
        QVERIFY(device(QString::fromLatin1(kDeviceIdle)));
        m_engine = std::make_unique<QQmlApplicationEngine>();
        m_engine->addImageProvider(QStringLiteral("thumb"), new ThumbnailProvider);
        m_windows
            = std::make_unique<WindowManager>(m_engine.get(), TestCore::current()->instances());
        QObject::connect(TestCore::current()->instances()->library(),
            &paperline::bridge::LibraryModel::openDocument, m_windows.get(),
            &WindowManager::openDocument);
        m_theme = m_engine->singletonInstance<QObject *>("Paperline.Style", "Theme");
        m_gates = m_engine->singletonInstance<QObject *>("Paperline", "Gates");
        QVERIFY(m_theme != nullptr && m_gates != nullptr);
        QVERIFY(m_theme->setProperty("reducedMotion", true));
        QVERIFY(m_gates->setProperty("fixedNow", double(kFixedNow)));
        m_engine->loadFromModule("Paperline", "Main");
        QVERIFY(mainWindow() != nullptr);
        mainWindow()->resize(kWindow);
        mainWindow()->show();
        QVERIFY(QTest::qWaitForWindowExposed(mainWindow()));
        // The library's first answer: its root in the Files view with every type, the state
        // every scene starts from.
        QTRY_VERIFY_WITH_TIMEOUT(
            !model()->property("loading").toBool() && model()->property("count").toInt() > 0,
            10000);
        QCOMPARE(model()->property("view").toString(), QStringLiteral("files"));
        QCOMPARE(model()->property("filter").toString(), QStringLiteral("all"));
        m_rootRows = scenetools::rowIds();

        // The library's notebooks, folders walked breadth first in the order the Files view
        // lists them; the editor scenes show the first.
        m_notebooks = notebookIds();
        m_editorDoc = m_notebooks.value(0);
        qInfo("%d notebooks", int(m_notebooks.size()));
        QVERIFY(!m_editorDoc.isEmpty());
        QCOMPARE(scenetools::rowIds(), m_rootRows);
    }

    void cleanupTestCase()
    {
        m_scratch.reset();
        if (m_windows) {
            closeEditors();
        }
        m_windows.reset();
        m_engine.reset();
    }

    // CA48: the golden list is tied to the approved images. tests/goldens/ui holds one PNG per
    // scene and scheme and nothing else, and every scene listed is defined (a scene renamed or
    // dropped would otherwise leave its goldens behind for good).
    void every_golden_is_a_scene_and_every_scene_has_its_goldens()
    {
        QSet<QString> expected;
        QSet<QString> listed;
        for (const auto &[family, names] : sceneFamilies()) {
            for (const QString &name : names) {
                QVERIFY2(!listed.contains(name), qPrintable(name));
                listed << name;
                for (const char *scheme : kSchemes) {
                    expected << name + QLatin1Char('-') + QLatin1String(scheme)
                            + QStringLiteral(".png");
                }
            }
        }
        const QSet<QString> defined(m_scenes.keyBegin(), m_scenes.keyEnd());
        QCOMPARE(defined, listed);
        const QDir dir(QStringLiteral(PAPERLINE_SOURCE_DIR "/tests/goldens/ui"));
        QVERIFY(dir.exists());
        const QStringList files = dir.entryList(QDir::Files | QDir::Hidden);
        const QSet<QString> present(files.begin(), files.end());
        QStringList stray = (present - expected).values();
        QStringList missing = (expected - present).values();
        stray.sort();
        missing.sort();
        QVERIFY2(stray.isEmpty() && missing.isEmpty(),
            qPrintable(QStringLiteral("not a scene: %1; no golden: %2")
                    .arg(stray.join(QLatin1String(", ")), missing.join(QLatin1String(", ")))));
    }

    // M8: the comparison fails a scene in which one character of body text changed, and passes
    // the same scene and the scene with differences spread thin. The scene: a window of the
    // scenes' size with a line of the smallest body text, "9:30" then "9:31".
    void the_comparison_sees_one_changed_character()
    {
        if (!m_gpu) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        m_theme->setProperty("scheme", QStringLiteral("light"));
        static const QByteArray source = R"(
import QtQuick
import Paperline.Style

Window {
    objectName: "oneCharacter"
    color: Theme.bg
    Text {
        objectName: "line"
        x: 40
        y: 40
        text: "Last sync 9:30 AM"
        textFormat: Text.PlainText
        font: Theme.small
        color: Theme.ink2
    }
}
)";
        QQuickWindow *w = scratch(source, kWindow);
        QVERIFY(w != nullptr);
        QObject *line = find(w->contentItem(), QStringLiteral("line"));
        QVERIFY(line != nullptr);
        const QImage before = settle(w);
        QVERIFY(line->setProperty("text", QStringLiteral("Last sync 9:31 AM")));
        const QImage after = settle(w);
        const auto [count, most] = difference(before, after);
        qInfo("one changed character: %lld pixels differ, %d of them within 16 px (a scene may "
              "have %lld, %d)",
            count, most, qint64(std::floor(kPixelShare * double(before.width()) * before.height())),
            kClusterPixels);
        QVERIFY(count > 0);
        QCOMPARE(mismatch(before, before, nullptr), QString());
        QVERIFY2(!mismatch(before, after, nullptr).isEmpty(), "a changed digit went unseen");
        // Noise spread thin passes: one pixel in 41 of every row's first 800, off by 20 levels,
        // under the share and never more than one per window.
        QImage noisy = before.copy();
        int nudged = 0;
        for (int y = 0; y < noisy.height(); y += 41) {
            uchar *p = noisy.scanLine(y);
            for (int x = (y / 41) % 17; x < noisy.width() && nudged < 800; x += 41) {
                p[4 * x] = uchar(p[4 * x] > 127 ? p[4 * x] - 20 : p[4 * x] + 20);
                ++nudged;
            }
        }
        QCOMPARE(mismatch(before, noisy, nullptr), QString());
        m_scratch.reset();
    }

    void first_run_data()
    {
        addRows(scenesOf(QStringLiteral("first_run")));
    }
    void first_run()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void library_data()
    {
        addRows(scenesOf(QStringLiteral("library")));
    }
    void library()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void cards_data()
    {
        addRows(scenesOf(QStringLiteral("cards")));
    }
    void cards()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void settings_data()
    {
        addRows(scenesOf(QStringLiteral("settings")));
    }
    void settings()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void editor_data()
    {
        addRows(scenesOf(QStringLiteral("editor")));
    }
    void editor()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void export_dialog_data()
    {
        addRows(scenesOf(QStringLiteral("export_dialog")));
    }
    void export_dialog()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void tooltip_data()
    {
        addRows(scenesOf(QStringLiteral("tooltip")));
    }
    void tooltip()
    {
        QFETCH(QString, name);
        scene(name);
    }

    // Spec §8.10 and §15.6: a page on screen and the same page exported agree (SSIM ≥ 0.98).
    // The page: a notebook page with ink of several colour pens, typed text and a built-in
    // template (kExportSeed). The screen is the RHI frame read back under Xvfb with lavapipe,
    // cropped to the page; the export is pl-render's CPU raster of the same page from the
    // session's own inputs (its laid-out text lines, anchors and templates), at the crop's width.
    // SSIM sees luminance only, so C11a's colour guard runs too, over every tile of the page
    // (review I3): a hue changed, swapped or lost on either side fails it.
    void screen_matches_export()
    {
        if (!m_gpu) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        m_theme->setProperty("scheme", QStringLiteral("light"));
        closeEditors();
        m_otherLibrary = true; // the next scene installs the scenes' library again
        PageCapture capture;
        QString picked;
        int pageHues = 0;
        int judged = 0;
        for (quint64 seed = kExportSeed; seed < kExportSeed + kExportSeeds && picked.isEmpty();
            ++seed) {
            bool installed = false;
            QVERIFY(scenetools::settleRows([seed, &installed] {
                installed = paperline::bridge::seam_library(seed, 3, 0, 0, 0);
            }));
            QVERIFY(installed);
            for (const QString &doc : notebookIds()) {
                QQuickWindow *editor
                    = openEditor(doc, kWindow, QStringLiteral("tray"), QStringLiteral("open"));
                QVERIFY(editor != nullptr);
                QObject *session = sessionOf(editor);
                const QString tpl = session->property("pageInfo")
                                        .toMap()
                                        .value(QStringLiteral("template"))
                                        .toString();
                if (session->property("hasTypedText").toBool() && !tpl.isEmpty()
                    && tpl != QLatin1String("Blank")) {
                    capture = capturePage(editor);
                    QVERIFY2(capture.why.isEmpty(), qPrintable(capture.why));
                    pageHues = hues(capture.cpu);
                    judged = colourChange(capture.screen, capture.cpu, capture.textMask).second;
                    qInfo("library %llu, notebook %s: template %s, %d hues, %d tiles with "
                          "colour",
                        seed, qPrintable(doc), qPrintable(tpl), pageHues, judged);
                    if (pageHues >= 2 && judged >= kJudgedTiles) {
                        picked = QStringLiteral("library %1, notebook %2").arg(seed).arg(doc);
                        break;
                    }
                }
                closeEditors();
            }
        }
        QVERIFY2(!picked.isEmpty(),
            "no synthetic library from kExportSeed on has a typed-text page with enough ink of "
            "two colour pens on a built-in template: search the fixture generator again");
        const int w = capture.screen.width();
        const int h = capture.screen.height();
        const auto bytes = [](const QImage &image) {
            QByteArray data;
            data.reserve(qsizetype(image.width()) * image.height() * 4);
            for (int y = 0; y < image.height(); ++y) {
                data.append(reinterpret_cast<const char *>(image.constScanLine(y)),
                    qsizetype(image.width()) * 4);
            }
            return data;
        };
        const QByteArray a = bytes(capture.screen);
        const QByteArray b = bytes(capture.cpu);
        const double score = paperline::bridge::seam_ssim(
            rust::Slice<const uint8_t>(
                reinterpret_cast<const uint8_t *>(a.constData()), size_t(a.size())),
            rust::Slice<const uint8_t>(
                reinterpret_cast<const uint8_t *>(b.constData()), size_t(b.size())),
            uint32_t(w), uint32_t(h));
        const double colour = colourChange(capture.screen, capture.cpu, capture.textMask).first;
        // Pixels only: a row's padding bytes are not part of the image.
        int masked = 0;
        for (int y = 0; y < h; ++y) {
            const uchar *row = capture.textMask.constScanLine(y);
            masked += int(std::count_if(row, row + w, [](uchar v) { return v != 0; }));
        }
        qInfo("screen versus export (%s): SSIM %.4f, colour change %.3f over %d tiles with colour "
              "(%d hues; %d px of typed text left out; %.3f with it) (%dx%d)",
            qPrintable(picked), score, colour, judged, pageHues, masked,
            colourChange(capture.screen, capture.cpu, QImage()).first, w, h);
        if (score < kSsimThreshold || colour > kColourLimit) {
            capture.screen.save(m_out.filePath(QStringLiteral("screen-vs-export.screen.png")));
            capture.cpu.save(m_out.filePath(QStringLiteral("screen-vs-export.export.png")));
        }
        QVERIFY2(score >= kSsimThreshold,
            qPrintable(
                QStringLiteral("SSIM %1 < %2; wrote screen-vs-export.{screen,export}.png to %3")
                    .arg(score, 0, 'f', 4)
                    .arg(kSsimThreshold)
                    .arg(m_out.path())));
        QVERIFY2(colour <= kColourLimit,
            qPrintable(
                QStringLiteral("colour change %1 > %2").arg(colour, 0, 'f', 3).arg(kColourLimit)));
        // The guard sees what SSIM cannot (C11a's check): the same capture with red and blue
        // swapped fails it, and so do an export that lost every pen's colour and a screen that did.
        const auto fails = [&capture](const QImage &screen, const QImage &exported) {
            const double change = colourChange(screen, exported, capture.textMask).first;
            qInfo("  colour change %.3f", change);
            return change > kColourLimit;
        };
        QVERIFY(fails(capture.screen.rgbSwapped(), capture.cpu));
        QVERIFY2(fails(capture.screen, withoutColour(capture.cpu)),
            "an export that lost its pens' colour passed the guard");
        QVERIFY2(fails(withoutColour(capture.screen), capture.cpu),
            "a screen that lost its pens' colour passed the guard");
        // The seam measures what it is given: equal rasters score 1, others less, and a wrong
        // size is refused.
        QCOMPARE(paperline::bridge::seam_ssim(
                     rust::Slice<const uint8_t>(
                         reinterpret_cast<const uint8_t *>(b.constData()), size_t(b.size())),
                     rust::Slice<const uint8_t>(
                         reinterpret_cast<const uint8_t *>(b.constData()), size_t(b.size())),
                     uint32_t(w), uint32_t(h)),
            1.0);
        QCOMPARE(paperline::bridge::seam_ssim(
                     rust::Slice<const uint8_t>(
                         reinterpret_cast<const uint8_t *>(a.constData()), size_t(a.size())),
                     rust::Slice<const uint8_t>(
                         reinterpret_cast<const uint8_t *>(b.constData()), size_t(b.size())),
                     uint32_t(w), uint32_t(h) - 1),
            -1.0);
        closeEditors();
    }

    // Spike R4 §7 #5 (Task E17): the canvas's frame times on the RHI backend in use
    // (QSG_RHI_BACKEND), for OpenGL against Vulkan; scripts/spike-rhi-backends.sh runs it once per
    // backend. The notebook of the scenes' library with the most pages, in an editor window at
    // 1100 × 800 fitted to the page width: 300 frames each scroll it 24 px down (a page's foot
    // turns to the next page, through the session as CA65 asks), then 120 frames each zoom it
    // 2 % around the canvas's centre. A driven frame's interval is the time between the swap just
    // before its own, whichever frame that was, and its own (frameSwapped, timed on the thread
    // that emits it): a frame the canvas schedules itself in between (a tile upload's update())
    // is neither a sample nor folded into the next driven frame's interval, and is counted as
    // `extra` (E17 fix round 1, review M5). Prints one line, `frame-times backend=<api>
    // frames=<n> p50=<ms> p95=<ms> p99=<ms> max=<ms> extra=<n>`. Not a golden: skipped unless
    // PAPERLINE_SPIKE_FRAMES=1.
    void spike_frame_times()
    {
        if (qEnvironmentVariable("PAPERLINE_SPIKE_FRAMES") != QLatin1String("1")) {
            QSKIP("spike #5 runs with PAPERLINE_SPIKE_FRAMES=1 (scripts/spike-rhi-backends.sh)");
        }
        if (!m_gpu) {
            QSKIP("spike #5 draws real frames: scripts/test-gpu.sh or a desktop session");
        }
        QVERIFY(mainAt(kWindow, QStringLiteral("library")) != nullptr);
        // The library's notebooks with their page counts, folders walked breadth first.
        QAbstractItemModel *rows = scenetools::libraryRows();
        QString doc;
        int most = 0;
        QStringList folders{QString()};
        while (!folders.isEmpty()) {
            QVERIFY(scenetools::openFolder(folders.takeFirst()));
            for (int row = 0; row < rows->rowCount(); ++row) {
                const QModelIndex at = rows->index(row, 0);
                const QString kind = at.data(scenetools::kKindRole).toString();
                if (kind == QLatin1String("folder")) {
                    folders << at.data(scenetools::kDocIdRole).toString();
                } else if (kind == QLatin1String("notebook")
                    && at.data(Qt::UserRole + 5).toInt() > most) {
                    most = at.data(Qt::UserRole + 5).toInt();
                    doc = at.data(scenetools::kDocIdRole).toString();
                }
            }
        }
        QVERIFY(scenetools::openFolder(QString()));
        QVERIFY(!doc.isEmpty());
        QQuickWindow *editor
            = openEditor(doc, kWindow, QStringLiteral("tray"), QStringLiteral("open"));
        QVERIFY(editor != nullptr);
        QObject *session = sessionOf(editor);
        auto *canvas
            = qobject_cast<PageCanvas *>(find(editor->contentItem(), QStringLiteral("canvas")));
        QVERIFY(canvas != nullptr);
        const int pages = session->property("pageCount").toInt();
        QVERIFY(pages > 0);
        canvas->fit(QStringLiteral("width"));
        frames(editor, 3);

        QElapsedTimer clock;
        clock.start();
        QMutex mutex;
        std::vector<qint64> swaps; // ns since `clock` started, one per frame swapped
        swaps.reserve(1024);
        const auto timed = QObject::connect(
            editor, &QQuickWindow::frameSwapped, editor,
            [&] {
                const qint64 now = clock.nsecsElapsed();
                const QMutexLocker lock(&mutex);
                swaps.push_back(now);
            },
            Qt::DirectConnection);
        // A queued call per swap wakes the wait below; the timer bounds it.
        const auto wake = QObject::connect(
            editor, &QQuickWindow::frameSwapped, editor, [] { }, Qt::QueuedConnection);
        // On every way out (a failed check returns at once) the window and its render thread go
        // before `mutex` and `swaps`, which a swap under way when the connection went could reach.
        const auto cleanup = qScopeGuard([&] {
            QObject::disconnect(timed);
            QObject::disconnect(wake);
            closeEditors();
        });
        QTimer tick;
        tick.start(20);
        const auto swapped = [&] {
            const QMutexLocker lock(&mutex);
            return swaps.size();
        };
        // The swap after `seen` swaps, or -1 when none came within kFrameMs.
        const auto nextSwap = [&](std::size_t seen) -> qint64 {
            QElapsedTimer waited;
            waited.start();
            while (swapped() <= seen) {
                if (waited.elapsed() > kFrameMs) {
                    return -1;
                }
                QCoreApplication::processEvents(QEventLoop::WaitForMoreEvents);
            }
            const QMutexLocker lock(&mutex);
            return swaps[seen];
        };
        const QPointF centre(canvas->width() / 2, canvas->height() / 2);
        constexpr int kScrollFrames = 300;
        constexpr int kZoomFrames = 120;
        editor->update();
        QVERIFY2(nextSwap(0) >= 0, "the editor drew no frame");
        std::vector<double> intervals; // ms, one per driven frame
        std::size_t previous = 0; // the index in `swaps` of the last driven frame
        std::size_t extra = 0; // frames the canvas drew between driven frames
        for (int i = 0; i < kScrollFrames + kZoomFrames; ++i) {
            const std::size_t seen = swapped();
            if (i < kScrollFrames) {
                if (!canvas->scrollBy(0, 24)) {
                    const int next = (session->property("currentPage").toInt() + 1) % pages;
                    QVERIFY(QMetaObject::invokeMethod(
                        session, "goToPage", Qt::DirectConnection, Q_ARG(int, next)));
                }
            } else {
                canvas->zoomAt(1.02, centre);
            }
            editor->update(); // a frame even when the view did not change (the zoom's limit)
            const qint64 swap = nextSwap(seen);
            QVERIFY2(swap >= 0, qPrintable(QStringLiteral("no frame %1").arg(i)));
            const QMutexLocker lock(&mutex);
            intervals.push_back(double(swap - swaps[seen - 1]) / 1e6);
            extra += seen - previous - 1;
            previous = seen;
        }
        QString api;
        switch (editor->rendererInterface()->graphicsApi()) {
        case QSGRendererInterface::OpenGL:
            api = QStringLiteral("opengl");
            break;
        case QSGRendererInterface::Vulkan:
            api = QStringLiteral("vulkan");
            break;
        case QSGRendererInterface::Software:
            api = QStringLiteral("software");
            break;
        default:
            api = QString::number(int(editor->rendererInterface()->graphicsApi()));
        }
        std::sort(intervals.begin(), intervals.end());
        const auto percentile = [&intervals](int p) {
            const std::size_t rank = (intervals.size() * std::size_t(p) + 99) / 100;
            return intervals[std::max<std::size_t>(rank, 1) - 1];
        };
        qInfo("spike #5: a notebook of %d pages", pages);
        std::printf(
            "frame-times backend=%s frames=%d p50=%.2f p95=%.2f p99=%.2f max=%.2f extra=%zu\n",
            qPrintable(api), int(intervals.size()), percentile(50), percentile(95), percentile(99),
            intervals.back(), extra);
        std::fflush(stdout);
    }
};

PAPERLINE_GPU_TEST_MAIN(TestUiGoldens)
#include "tst_ui_goldens.moc"
