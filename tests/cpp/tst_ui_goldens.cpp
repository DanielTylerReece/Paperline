// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QDir>
#include <QtCore/QElapsedTimer>
#include <QtCore/QFileInfo>
#include <QtCore/QHash>
#include <QtCore/QJsonDocument>
#include <QtCore/QJsonObject>
#include <QtCore/QSet>
#include <QtGui/QColor>
#include <QtGui/QCursor>
#include <QtGui/QImage>
#include <QtGui/QStyleHints>
#include <QtQml/QQmlApplicationEngine>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlProperty>
#include <QtQuick/QQuickItem>
#include <QtQuick/QQuickWindow>

#include <atomic>
#include <cmath>
#include <cstring>
#include <ctime>
#include <functional>
#include <memory>

#include "bridgeinstances.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "pl_bridge/src/pairing.cxxqt.h"
#include "test_main.h"
#include "thumbprovider.h"
#include "windows.h"

// UI goldens (spec §15.6 "UI screens": each screen and state of §4 in both themes, compared per
// pixel, reviewed on change) and the screen-versus-export golden (§8.10, §15.6: SSIM ≥ 0.98),
// Task E16. Pixels need a real scene graph: the test runs under scripts/test-gpu.sh (Xvfb with
// lavapipe) and skips anywhere else.
//
// Every scene is set up from synthetic seams only, rendered in the light and the dark scheme,
// and compared with tests/goldens/ui/<scene>-<scheme>.png. A new or different scene writes
// <name>.actual.png and <name>.diff.png to $PAPERLINE_GOLDEN_OUT (default <build
// dir>/ui-goldens) and fails; scripts/approve-ui-goldens.sh copies reviewed actual images over
// the goldens. Nothing a scene shows depends on the calendar, the time zone, the locale, the
// caret or an animation: the test fixes all five.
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
// Screen versus export (spec §15.6: SSIM ≥ 0.98; §20 #35).
constexpr double kSsimThreshold = 0.98;
// The colour guard of C11a (pl-render tests/golden.rs, CA48), applied to screen versus export
// because SSIM sees only luminance (dispatch note): tiles of about 16 px, colour mass floor
// 1024, limit 1.1 (a red/blue swap scores 2).
constexpr int kColourTile = 16;
constexpr double kColourFloor = 1024.0;
constexpr double kColourLimit = 1.1;
// The least colour an export pixel holds (|R − G| + |B − G|) / 2 to be judged: grey and
// antialiased grey are not.
constexpr double kColourPixel = 4.0;
// Waits.
constexpr int kLoadMs = 20000;
constexpr int kFrameMs = 5000;
// A scene is grabbed again until two grabs agree; at most this many times.
constexpr int kStableTries = 30;

const char *const kSchemes[] = {"light", "dark"};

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

// The first object named `name` under `root`: its QObject children and, for items, its child
// items (popups put their items under the window's overlay, which is a child item of the
// content item). Each object is visited once.
QObject *find(QObject *root, const QString &name)
{
    if (root == nullptr) {
        return nullptr;
    }
    QList<QObject *> queue{root};
    QSet<QObject *> seen;
    while (!queue.isEmpty()) {
        QObject *object = queue.takeFirst();
        if (seen.contains(object)) {
            continue;
        }
        seen.insert(object);
        if (object != root && object->objectName() == name) {
            return object;
        }
        const auto children = object->children();
        for (QObject *child : children) {
            queue << child;
        }
        if (auto *item = qobject_cast<QQuickItem *>(object)) {
            const auto items = item->childItems();
            for (QQuickItem *child : items) {
                queue << child;
            }
        }
    }
    return nullptr;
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

// Pixels whose largest channel difference exceeds the tolerance; `diff` gets them red over a
// faded grey copy of `a`.
qint64 differingPixels(const QImage &a, const QImage &b, QImage *diff)
{
    qint64 count = 0;
    if (diff != nullptr) {
        *diff = QImage(a.size(), QImage::Format_RGBA8888);
    }
    for (int y = 0; y < a.height(); ++y) {
        const uchar *pa = a.constScanLine(y);
        const uchar *pb = b.constScanLine(y);
        uchar *pd = diff != nullptr ? diff->scanLine(y) : nullptr;
        for (int x = 0; x < a.width(); ++x) {
            int worst = 0;
            for (int c = 0; c < 4; ++c) {
                worst = std::max(worst, std::abs(int(pa[4 * x + c]) - int(pb[4 * x + c])));
            }
            const bool differs = worst > kChannelTolerance;
            count += differs ? 1 : 0;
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
    return count;
}

// C11a's colour guard (CA48), screen `a` against the export `b`: the largest, over ~16 px
// tiles, of the tile's colour change relative to the colour it holds (a pixel's colour is R − G
// and B − G; a red/blue swap scores 2). Only tiles where the export holds colour (at least the
// floor's mass) are judged, and how many is returned too: the screen draws typed text with the
// platform's subpixel antialiasing where fontconfig asks for it (colour fringes on grey text,
// which this guard would read as a reversal), while the export's text is grey; a hue error of
// the ink is a change of the colour the export holds, so only the export's coloured pixels
// (kColourPixel) are judged.
std::pair<double, int> colourChange(const QImage &a, const QImage &b)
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
                for (int x = xs.at(c); x < xs.at(c + 1); ++x) {
                    const double ar = double(pa[4 * x]) - pa[4 * x + 1];
                    const double ab = double(pa[4 * x + 2]) - pa[4 * x + 1];
                    const double br = double(pb[4 * x]) - pb[4 * x + 1];
                    const double bb = double(pb[4 * x + 2]) - pb[4 * x + 1];
                    // Only where the export has colour (see above): grey there is not judged.
                    if ((std::abs(br) + std::abs(bb)) / 2.0 < kColourPixel) {
                        continue;
                    }
                    change += (std::abs(ar - br) + std::abs(ab - bb)) / 2.0;
                    mass += ((std::abs(ar) + std::abs(ab)) / 2.0
                                + (std::abs(br) + std::abs(bb)) / 2.0)
                        / 2.0;
                    exported += (std::abs(br) + std::abs(bb)) / 2.0;
                }
            }
            if (exported >= kColourFloor) {
                ++judged;
                worst = std::max(worst, change / std::max(mass, kColourFloor));
            }
        }
    }
    return {worst, judged};
}

// Pixels with clear colour (|R − G| + |B − G| over 60): whether a page has coloured ink to
// judge.
int colouredPixels(const QImage &image)
{
    int count = 0;
    for (int y = 0; y < image.height(); ++y) {
        const uchar *p = image.constScanLine(y);
        for (int x = 0; x < image.width(); ++x) {
            const int g = p[4 * x + 1];
            count += std::abs(p[4 * x] - g) + std::abs(p[4 * x + 2] - g) > 60 ? 1 : 0;
        }
    }
    return count;
}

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
    // A scene installed another synthetic library: the next scene installs the scenes' own again.
    bool m_otherLibrary = false;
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

    // Compares `actual` with tests/goldens/ui/<name>.png. A failure writes <name>.actual.png
    // and <name>.diff.png to the output directory and is returned as a message ("" when it
    // matches).
    QString compareGolden(const QString &name, const QImage &actual)
    {
        const QString path
            = QStringLiteral(PAPERLINE_SOURCE_DIR "/tests/goldens/ui/%1.png").arg(name);
        const QImage golden = QImage(path).convertToFormat(QImage::Format_RGBA8888);
        QString why;
        QImage diff;
        if (golden.isNull()) {
            why = QStringLiteral("no golden");
            diff = QImage(actual.size(), QImage::Format_RGBA8888);
            diff.fill(QColor(255, 0, 0));
        } else if (golden.size() != actual.size()) {
            why = QStringLiteral("size %1x%2, golden %3x%4")
                      .arg(actual.width())
                      .arg(actual.height())
                      .arg(golden.width())
                      .arg(golden.height());
            diff = QImage(actual.size(), QImage::Format_RGBA8888);
            diff.fill(QColor(255, 0, 0));
        } else {
            const qint64 differing = differingPixels(golden, actual, &diff);
            const qint64 allowed
                = qint64(std::floor(kPixelShare * double(golden.width()) * golden.height()));
            if (differing <= allowed) {
                return {};
            }
            why = QStringLiteral("%1 pixels differ (at most %2)").arg(differing).arg(allowed);
        }
        const QString actualPath = m_out.filePath(name + QStringLiteral(".actual.png"));
        const QString diffPath = m_out.filePath(name + QStringLiteral(".diff.png"));
        actual.save(actualPath);
        diff.save(diffPath);
        return QStringLiteral("%1: %2; wrote %3 and %4").arg(name, why, actualPath, diffPath);
    }

    // Runs scene `name` in both schemes; QFAILs with every message once both are done.
    void scene(const QString &name)
    {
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
    // `before` sets the library's state while no screen shows it, and the model's answer arrives
    // before the screen is made: its first frame is the scene's.
    QQuickWindow *mainAt(QSize size, const QString &route, const std::function<bool()> &before = {})
    {
        m_scratch.reset();
        closeEditors();
        if (m_otherLibrary) {
            m_otherLibrary = false;
            bool installed = false;
            settleModel([&installed] {
                installed = paperline::bridge::seam_library(kLibrarySeed, 5, 2, 1, 2);
            });
            if (!installed) {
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
        settleModel([this] { resetLibrary(); });
        if (!QTest::qWaitFor([w, size] { return w->size() == size; }, kFrameMs)
            || !QTest::qWaitFor(
                [this] { return !model()->property("loading").toBool(); }, kLoadMs)) {
            qWarning("mainAt: the window was not resized or the library did not load");
            return nullptr;
        }
        bool ready = true;
        if (before) {
            settleModel([&before, &ready] { ready = before(); });
        }
        if (!ready) {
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

    void resetLibrary()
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
        QAbstractItemModel *rows = qobject_cast<QAbstractItemModel *>(model());
        for (int row = from; row < rows->rowCount(); ++row) {
            if (rows->data(rows->index(row, 0), Qt::UserRole + 3).toString()
                != QLatin1String("folder")) {
                return row;
            }
        }
        return -1;
    }

    // Runs `change` (a query or folder change) and waits until the library model shows its
    // result: the first row signal of the computation (it runs on a pool), then the event loop
    // once more; at most 3 s for a change whose result equals the rows shown (it sends none).
    void settleModel(const std::function<void()> &change) const
    {
        auto *rows = qobject_cast<QAbstractItemModel *>(model());
        bool changed = false;
        const auto mark = [&changed] { changed = true; };
        const QList<QMetaObject::Connection> connections{
            QObject::connect(rows, &QAbstractItemModel::modelReset, mark),
            QObject::connect(rows, &QAbstractItemModel::rowsInserted, mark),
            QObject::connect(rows, &QAbstractItemModel::rowsRemoved, mark),
            QObject::connect(rows, &QAbstractItemModel::dataChanged, mark)};
        change();
        if (QTest::qWaitFor([&changed] { return changed; }, 3000)) {
            QTest::qWait(50);
        }
        for (const auto &c : connections) {
            QObject::disconnect(c);
        }
    }

    // Every notebook of the library, the folders walked breadth first in the order the Files
    // view lists them (at most 64 folders); the view is back at the root afterwards.
    QStringList notebooks() const
    {
        QObject *m = model();
        auto *rows = qobject_cast<QAbstractItemModel *>(m);
        m->setProperty("view", QStringLiteral("files"));
        m->setProperty("filter", QStringLiteral("all"));
        QStringList found;
        QStringList folders{QString()};
        for (int visited = 0; visited < 64 && !folders.isEmpty(); ++visited) {
            const QString folder = folders.takeFirst();
            settleModel([m, folder] {
                QMetaObject::invokeMethod(m, "openFolder", Q_ARG(QString, folder));
            });
            for (int row = 0; row < rows->rowCount(); ++row) {
                const QString kind = rows->data(rows->index(row, 0), Qt::UserRole + 3).toString();
                const QString id = rows->data(rows->index(row, 0), Qt::UserRole + 1).toString();
                if (kind == QLatin1String("folder")) {
                    folders << id;
                } else if (kind == QLatin1String("notebook")) {
                    found << id;
                }
            }
        }
        settleModel([m] { QMetaObject::invokeMethod(m, "openFolder", Q_ARG(QString, QString())); });
        return found;
    }

    // The editor window of the scenes' notebook at `size`, ready, with no override, at page 1
    // and the panels of `tray` and `inspector`.
    QQuickWindow *editorAt(QSize size, const QString &tray, const QString &inspector)
    {
        if (mainAt(kWindow, QStringLiteral("library")) == nullptr) {
            return nullptr;
        }
        m_windows->openDocument(m_editorDoc);
        QQuickWindow *editor = m_windows->windowFor(m_editorDoc);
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
                model()->setProperty("view", QStringLiteral("tags"));
                const QVariantList tags = model()->property("allTags").toList();
                if (tags.isEmpty()) {
                    qWarning("library-tags: the synthetic library has no tags");
                    return false;
                }
                const QVariant first = tags.first();
                const QString tag = first.canConvert<QVariantMap>()
                    ? first.toMap().value(QStringLiteral("name")).toString()
                    : first.toString();
                model()->setProperty("selectedTags", QStringList{tag});
                return !tag.isEmpty();
            });
        });
        m_scenes.insert(QStringLiteral("library-skeleton"), [this] {
            return libraryScene(kWindow, [this] {
                model()->setProperty("view", QStringLiteral("tags"));
                model()->setProperty(
                    "selectedTags", QStringList{QStringLiteral("paperline-test-no-such-tag")});
                return syncStatus(merged(kSyncOnline, R"({"fetchDone": 2, "fetchTotal": 10})"));
            });
        });
        m_scenes.insert(QStringLiteral("library-empty-trash"), [this] {
            return libraryScene(kWindow, [this] {
                model()->setProperty("view", QStringLiteral("trash"));
                return true;
            });
        });
        m_scenes.insert(QStringLiteral("library-empty-favorites"), [this] {
            // The scenes' library has a favourite: a small synthetic library without one (the first
            // such seed, so always the same one); the next scene installs the scenes' library
            // again.
            return libraryScene(kWindow, [this] {
                m_otherLibrary = true;
                for (quint64 seed = 1; seed < 32; ++seed) {
                    bool installed = false;
                    settleModel([seed, &installed] {
                        installed = paperline::bridge::seam_library(seed, 2, 1, 0, 0);
                    });
                    if (!installed) {
                        return false;
                    }
                    settleModel(
                        [this] { model()->setProperty("view", QStringLiteral("favorites")); });
                    if (model()->property("emptyReason").toString()
                        == QLatin1String("noFavorites")) {
                        return true;
                    }
                    settleModel([this] { model()->setProperty("view", QStringLiteral("files")); });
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
                QTest::qWait(50);
                return QMetaObject::invokeMethod(screenItem(), "openContextMenuAtCurrent")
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
                model()->setProperty("view", QStringLiteral("tags"));
                return true;
            });
        });
        m_scenes.insert(QStringLiteral("library-tags-minimum"), [this] {
            return libraryScene(kMinimum, [this] {
                model()->setProperty("view", QStringLiteral("tags"));
                return true;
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
    // cropped to the page (window pixels at device pixel ratio 1), and the CPU render of the
    // same page at the crop's width, both `w × h`; `why` says what went wrong instead.
    struct PageCapture
    {
        QImage screen;
        QImage cpu;
        QString why;
    };

    PageCapture capturePage(QQuickWindow *editor)
    {
        PageCapture out;
        QObject *session = sessionOf(editor);
        auto *canvas
            = qobject_cast<QQuickItem *>(find(editor->contentItem(), QStringLiteral("canvas")));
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
        if (!property("gpu").toBool()) {
            QSKIP("pixel tests run under scripts/test-gpu.sh");
        }
        qputenv("TZ", "UTC");
        tzset();
        QLocale::setDefault(QLocale(QLocale::English, QLocale::UnitedStates));
        QGuiApplication::styleHints()->setCursorFlashTime(0);
        // The pointer far from every window: no hover state in any golden (Xvfb puts it in the
        // screen's centre).
        QCursor::setPos(QGuiApplication::primaryScreen(), QPoint(1919, 1079));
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
        QTRY_VERIFY_WITH_TIMEOUT(
            !model()->property("loading").toBool() && model()->property("count").toInt() > 0,
            10000);

        // The library's notebooks, folders walked breadth first in the order the Files view
        // lists them; the editor scenes show the first.
        m_notebooks = notebooks();
        m_editorDoc = m_notebooks.value(0);
        qInfo("%d notebooks", int(m_notebooks.size()));
        QVERIFY(!m_editorDoc.isEmpty());
        defineScenes();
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

    void first_run_data()
    {
        addRows({QStringLiteral("firstrun-welcome"), QStringLiteral("firstrun-server-unreachable"),
            QStringLiteral("firstrun-code"), QStringLiteral("firstrun-tablet-discovering"),
            QStringLiteral("firstrun-tablet-found"), QStringLiteral("firstrun-tablet-notfound"),
            QStringLiteral("firstrun-tablet-multiple"), QStringLiteral("firstrun-paired")});
    }
    void first_run()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void library_data()
    {
        addRows({QStringLiteral("library-grid"), QStringLiteral("library-list"),
            QStringLiteral("library-tags"), QStringLiteral("library-skeleton"),
            QStringLiteral("library-empty-trash"), QStringLiteral("library-empty-favorites"),
            QStringLiteral("library-offline"), QStringLiteral("library-sync10"),
            QStringLiteral("library-cloud-warning"), QStringLiteral("library-context-menu"),
            QStringLiteral("library-split-menu"), QStringLiteral("library-minimum"),
            QStringLiteral("library-wide"), QStringLiteral("library-tags-wide"),
            QStringLiteral("library-tags-minimum")});
    }
    void library()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void cards_data()
    {
        addRows({QStringLiteral("library-card-states")});
    }
    void cards()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void settings_data()
    {
        addRows({QStringLiteral("settings-overview"), QStringLiteral("settings-tablet-found"),
            QStringLiteral("settings-hostkey-changed"),
            QStringLiteral("settings-shortcut-conflict"), QStringLiteral("settings-about"),
            QStringLiteral("settings-backup-running"), QStringLiteral("settings-backup-verified"),
            QStringLiteral("settings-backup-incomplete"), QStringLiteral("settings-unpair"),
            QStringLiteral("settings-filtered"), QStringLiteral("settings-minimum")});
    }
    void settings()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void editor_data()
    {
        addRows({QStringLiteral("editor-tray"), QStringLiteral("editor-rail"),
            QStringLiteral("editor-focus"), QStringLiteral("editor-find"),
            QStringLiteral("editor-overview"), QStringLiteral("editor-inspector-page"),
            QStringLiteral("editor-inspector-info"), QStringLiteral("editor-link-preview"),
            QStringLiteral("editor-toast"), QStringLiteral("editor-downloading"),
            QStringLiteral("editor-password"), QStringLiteral("editor-epub-pending"),
            QStringLiteral("editor-download-failed"), QStringLiteral("editor-newer-format"),
            QStringLiteral("editor-minimum"), QStringLiteral("editor-wide"),
            QStringLiteral("editor-fit-menu")});
    }
    void editor()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void export_dialog_data()
    {
        addRows({QStringLiteral("export-pdf"), QStringLiteral("export-png")});
    }
    void export_dialog()
    {
        QFETCH(QString, name);
        scene(name);
    }

    void tooltip_data()
    {
        addRows({QStringLiteral("disabled-reason")});
    }
    void tooltip()
    {
        QFETCH(QString, name);
        scene(name);
    }

    // Spec §8.10 and §15.6: a page on screen and the same page exported agree (SSIM ≥ 0.98).
    // The page: a notebook page with ink of several pens, typed text and a built-in template
    // (the library's typed-text notebooks carry all three, pl_format::fixtures::library). The
    // screen is the RHI frame read back under Xvfb with lavapipe, cropped to the page; the
    // export is pl-render's CPU raster of the same page from the session's own inputs (its
    // laid-out text lines, anchors and templates), at the crop's width. SSIM sees luminance
    // only, so C11a's colour guard runs too.
    void screen_matches_export()
    {
        m_theme->setProperty("scheme", QStringLiteral("light"));
        // The first notebook whose first page has typed text on a template other than Blank and
        // coloured ink (the colour guard needs colour to judge).
        PageCapture capture;
        QObject *session = nullptr;
        const auto pick = [this, &capture, &session](const QStringList &docs) {
            for (const QString &doc : docs) {
                m_editorDoc = doc;
                QQuickWindow *editor
                    = editorAt(kWindow, QStringLiteral("tray"), QStringLiteral("open"));
                if (editor == nullptr) {
                    continue;
                }
                session = sessionOf(editor);
                const QString tpl = session->property("pageInfo")
                                        .toMap()
                                        .value(QStringLiteral("template"))
                                        .toString();
                const bool typed = session->property("hasTypedText").toBool();
                if (!typed || tpl.isEmpty() || tpl == QLatin1String("Blank")) {
                    continue;
                }
                capture = capturePage(editor);
                const int coloured = capture.why.isEmpty() ? colouredPixels(capture.cpu) : 0;
                qInfo("notebook %s: template %s, %d coloured pixels%s", qPrintable(doc),
                    qPrintable(tpl), coloured,
                    qPrintable(capture.why.isEmpty()
                            ? QString()
                            : QStringLiteral(" (") + capture.why + QLatin1Char(')')));
                if (!capture.why.isEmpty() || coloured >= 64) {
                    return true;
                }
            }
            return false;
        };
        // The scenes' library first, then the next synthetic libraries in turn (fixed seeds:
        // always the same page).
        bool found = pick(m_notebooks);
        for (quint64 seed = 72; seed < 92 && !found; ++seed) {
            QVERIFY(paperline::bridge::seam_library(seed, 3, 0, 0, 0));
            found = pick(notebooks());
            if (found) {
                qInfo("screen versus export: library seed %llu", seed);
            }
        }
        QVERIFY2(found,
            "no synthetic library has a typed-text notebook with coloured ink on a built-in "
            "template");
        QVERIFY2(capture.why.isEmpty(), qPrintable(capture.why));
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
        const auto [colour, judged] = colourChange(capture.screen, capture.cpu);
        qInfo("screen versus export: SSIM %.4f, colour change %.3f over %d coloured tiles "
              "(%dx%d)",
            score, colour, judged, w, h);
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
        QVERIFY(judged > 0);
        QVERIFY2(colour <= kColourLimit,
            qPrintable(
                QStringLiteral("colour change %1 > %2").arg(colour, 0, 'f', 3).arg(kColourLimit)));
        // The guard sees what SSIM cannot: the same capture with red and blue swapped fails it
        // (C11a's check).
        QImage swapped = capture.screen.rgbSwapped();
        QVERIFY(colourChange(swapped, capture.cpu).first > kColourLimit);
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
};

PAPERLINE_GPU_TEST_MAIN(TestUiGoldens)
#include "tst_ui_goldens.moc"
