// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QByteArrayList>
#include <QtCore/QCoreApplication>
#include <QtCore/QDeadlineTimer>
#include <QtCore/QDir>
#include <QtCore/QEvent>
#include <QtCore/QFile>
#include <QtCore/QLoggingCategory>
#include <QtCore/QMap>
#include <QtCore/QProcess>
#include <QtCore/QProcessEnvironment>
#include <QtCore/QRegularExpression>
#include <QtCore/QScopeGuard>
#include <QtCore/QStandardPaths>
#include <QtCore/QStringList>
#include <QtCore/QTemporaryDir>
#include <QtCore/QThread>
#include <QtCore/QUrl>
#include <QtCore/QVariantMap>
#include <QtDBus/QDBusConnection>
#include <QtDBus/QDBusMessage>
#include <QtDBus/QDBusObjectPath>
#include <QtGui/QGuiApplication>
#include <QtGui/QWindow>
#include <QtGui/private/qguiapplication_p.h>
#include <QtGui/qpa/qplatformdialoghelper.h>
#include <QtGui/qpa/qplatformtheme.h>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtTest/QTest>

#include <algorithm>
#include <cstdio>
#include <functional>
#include <memory>
#include <optional>
#include <vector>

#include "pl_bridge/src/export.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "portaltheme.h"
#include "test_main.h"

// G54: when main() asks Qt for the xdgdesktopportal platform theme (the decision table); what the
// dialogs are under that theme without a FileChooser portal (the guard turns native dialogs off and
// Qt Quick's own still work: brief item 3); when the guard trusts the FileChooser's answer (fix
// round 1, review M1) and that the app runs it (M2); and, with a FileChooser, that every export
// opening sends its own suggestion and start folder to the portal, opens no second dialog while one
// is up (I1), and takes only the answer of the form's own last dialog (M5). The portal cases run
// this binary again as a child with that theme and the case's session bus; this process plays the
// portal on a private dbus-daemon.
//
// Under AddressSanitizer (G54ci) every child ends with nothing leaked: it opens dialogs only from a
// window on screen, lets the portal's answers reach their dialogs before a dialog goes, and deletes
// what Qt scheduled with deleteLater() before it exits. One leak is Qt's own and certain: without a
// session bus the portal theme's call watcher is never deleted. Only the two children that run
// without a bus get tst_portaltheme-lsan-suppressions.txt, and each must use every rule in it.

#if defined(__SANITIZE_ADDRESS__)
#define PAPERLINE_ASAN 1
#elif defined(__has_feature)
#if __has_feature(address_sanitizer)
#define PAPERLINE_ASAN 1
#endif
#endif

namespace {

// The child's mode: "fallback" (no FileChooser portal), "guard" (only the guard's verdict), or,
// with a FileChooser portal, "portal", "twice" or "answers" (the export sheet's dialogs).
constexpr char kChildMode[] = "PAPERLINE_G54_CHILD";
// The child's temporary directory.
constexpr char kChildDir[] = "PAPERLINE_G54_DIR";
// "expired": the child gives the guard a deadline that has passed (review M1).
constexpr char kChildDeadline[] = "PAPERLINE_G54_DEADLINE";
// What the guard logs when it turns native dialogs off (portaltheme.cpp).
constexpr char kGuardLine[]
    = "paperline: no FileChooser portal answered in time on the session bus; file dialogs are Qt "
      "Quick's own";
// The fake FileChooser's request objects: this prefix and the number of the call.
constexpr char kRequestPath[] = "/org/freedesktop/portal/desktop/request/g54/";
// The fake portal's connection in this process.
constexpr char kFakeConnection[] = "g54-fake-portal";
// What the portal theme logs when the session bus cannot tell it the FileChooser's version (Qt 6.12
// qxdgdesktopportaltheme.cpp). Until that answer arrives the theme offers no portal dialog,
// whatever the bus holds.
constexpr char kVersionCallFailed[]
    = "Call for getting org.freedesktop.portal.FileChooser version failed";
constexpr char kPortalPath[] = "/org/freedesktop/portal/desktop";
constexpr char kPortalService[] = "org.freedesktop.portal.Desktop";
// LeakSanitizer's rules for the children that run without a session bus (G54ci).
constexpr char kLsanSuppressions[]
    = PAPERLINE_SOURCE_DIR "/tests/cpp/tst_portaltheme-lsan-suppressions.txt";

// A private session bus that can activate nothing: its configuration names no service directory, so
// no portal can start on it.
const char kBusConfig[]
    = "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\"\n"
      " \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">\n"
      "<busconfig>\n"
      "  <type>session</type>\n"
      "  <listen>unix:path=@SOCKET@</listen>\n"
      "  <auth>EXTERNAL</auth>\n"
      "  <policy context=\"default\">\n"
      "    <allow send_destination=\"*\" eavesdrop=\"true\"/>\n"
      "    <allow eavesdrop=\"true\"/>\n"
      "    <allow own=\"*\"/>\n"
      "  </policy>\n"
      "</busconfig>\n";

// The fallback child's window: one save dialog and one folder dialog, whose answers go through
// DialogPath as the app's do.
const char kFallbackQml[]
    = "import QtQuick\n"
      "import QtQuick.Dialogs\n"
      "import Paperline\n"
      "\n"
      "Window {\n"
      "    id: window\n"
      "\n"
      "    width: 800\n"
      "    height: 600\n"
      "    visible: true\n"
      "\n"
      "    property string saved: \"\"\n"
      "    property string folder: \"\"\n"
      "\n"
      "    FileDialog {\n"
      "        id: save\n"
      "        objectName: \"save\"\n"
      "        fileMode: FileDialog.SaveFile\n"
      "        nameFilters: [\"PDF files (*.pdf)\"]\n"
      "        onAccepted: window.saved = DialogPath.chosen(save.selectedFile, "
      "save.currentFolder)\n"
      "    }\n"
      "    FolderDialog {\n"
      "        id: folderDialog\n"
      "        objectName: \"folder\"\n"
      "        onAccepted: window.folder = DialogPath.chosen(folderDialog.selectedFolder, "
      "folderDialog.currentFolder)\n"
      "    }\n"
      "}\n";

// The portal child's window: the app's export sheet.
const char kPortalQml[] = "import QtQuick\n"
                          "import Paperline\n"
                          "\n"
                          "Window {\n"
                          "    width: 900\n"
                          "    height: 700\n"
                          "    visible: true\n"
                          "\n"
                          "    ExportDialog {\n"
                          "        objectName: \"export\"\n"
                          "    }\n"
                          "}\n";

QStringList childWarnings;
// Qt Quick's dialog log (qt.quick.dialogs): how each dialog chose its backend.
QStringList childDialogLog;
QtMessageHandler previousHandler = nullptr;

void childMessageHandler(QtMsgType type, const QMessageLogContext &context, const QString &message)
{
    if (type == QtWarningMsg) {
        childWarnings.append(message);
    }
    if (qstrcmp(context.category, "qt.quick.dialogs") == 0) {
        childDialogLog.append(message);
        return;
    }
    if (previousHandler != nullptr) {
        previousHandler(type, context, message);
    }
}

// One line of the child's report; the parent compares them.
void report(const QString &line)
{
    std::printf("child: %s\n", qPrintable(line));
    std::fflush(stdout);
}

int childFailed(const QString &why)
{
    report(QStringLiteral("FAIL ") + why);
    return 1;
}

QString helperName(QPlatformTheme *theme)
{
    const std::unique_ptr<QPlatformDialogHelper> helper(
        theme->createPlatformDialogHelper(QPlatformTheme::FileDialog));
    return QLatin1String(helper != nullptr ? helper->metaObject()->className() : "none");
}

// Whether `window` is on screen, within five seconds. The children open dialogs only then, as the
// app does: a Qt Quick popup in a window of its own (Qt Quick's dialogs) opened while its parent
// window is not yet exposed leaves behind an event filter Qt never deletes (Qt 6.12 qquickpopup.cpp
// openPopup: its QWindowExposedObserver is released, not deleted), which LeakSanitizer reports.
bool exposed(QObject *window)
{
    auto *shown = qobject_cast<QWindow *>(window);
    return shown != nullptr && QTest::qWaitForWindowExposed(shown);
}

// Deletes every object Qt scheduled with deleteLater(), and those these deletions schedule in turn.
// Only the event loop deletes them, and none runs after a child's window and engine go: Qt Quick's
// dialogs and their popup windows, the export sheet's abandoned portal dialogs and the portal
// dialogs' call watchers would be left to LeakSanitizer at exit.
class DeferredDeletions : public QObject
{
public:
    void deliver()
    {
        QCoreApplication::instance()->installEventFilter(this);
        do {
            m_delivered = 0;
            QCoreApplication::sendPostedEvents(nullptr, QEvent::DeferredDelete);
        } while (m_delivered > 0);
        QCoreApplication::instance()->removeEventFilter(this);
    }

protected:
    bool eventFilter(QObject *, QEvent *event) override
    {
        if (event->type() == QEvent::DeferredDelete) {
            ++m_delivered;
        }
        return false;
    }

private:
    int m_delivered = 0;
};

// The first object under `root` named `name` that is visible, within five seconds.
QObject *waitForVisible(QObject *root, const char *name)
{
    QObject *found = nullptr;
    const bool shown = QTest::qWaitFor(
        [&] {
            found = root->findChild<QObject *>(QLatin1String(name));
            return found != nullptr && found->property("visible").toBool();
        },
        5000);
    return shown ? found : nullptr;
}

// A visible button of `root` whose text is `text` (Qt Quick's own dialogs put "&" in some).
QObject *buttonOf(QObject *root, const QString &text)
{
    const QList<QObject *> all = root->findChildren<QObject *>();
    for (QObject *object : all) {
        if (object->metaObject()->indexOfSignal("clicked()") >= 0
            && object->property("visible").toBool()
            && object->property("text").toString().remove(QLatin1Char('&')) == text) {
            return object;
        }
    }
    return nullptr;
}

// Fallback: Qt Quick's own save and folder dialogs, a full path typed into the save dialog's name
// field.
int fallbackChild(QPlatformTheme *theme)
{
    // Wait for the theme's answer about the FileChooser, so the dialog below is not merely too
    // early. Without a session bus no answer ever comes, and the theme never offers the portal.
    if (!QDBusConnection::sessionBus().isConnected()) {
        report(QStringLiteral("no session bus"));
    } else {
        const auto versionCallFailed = [] {
            return std::any_of(childWarnings.cbegin(), childWarnings.cend(),
                [](const QString &w) { return w.startsWith(QLatin1String(kVersionCallFailed)); });
        };
        if (!QTest::qWaitFor(versionCallFailed, 20000)) {
            return childFailed(
                QStringLiteral("the theme never got an answer about the FileChooser portal"));
        }
        report(QStringLiteral("version call failed"));
    }
    // Safe here: offscreen, the base theme gives no dialog (KDE's would abort; the guard is why).
    report(QStringLiteral("helper ") + helperName(theme));
    report(QStringLiteral("portal in use ")
        + QLatin1String(paperline::FileDialogPortal().inUse() ? "yes" : "no"));

    QQmlEngine engine;
    QQmlComponent component(&engine);
    component.setData(QByteArray(kFallbackQml), QUrl());
    const std::unique_ptr<QObject> window(component.create());
    if (window == nullptr) {
        return childFailed(component.errorString());
    }
    if (!exposed(window.get())) {
        return childFailed(QStringLiteral("the window was never exposed"));
    }
    const QString dir = qEnvironmentVariable(kChildDir);

    QObject *save = window->findChild<QObject *>(QStringLiteral("save"));
    save->setProperty("currentFolder", QUrl::fromLocalFile(dir));
    save->setProperty(
        "selectedFile", QUrl::fromLocalFile(dir + QStringLiteral("/suggested name.pdf")));
    QMetaObject::invokeMethod(save, "open");
    QObject *field = waitForVisible(window.get(), "fileNameTextField");
    if (field == nullptr) {
        return childFailed(QStringLiteral("no Qt Quick save dialog"));
    }
    report(QStringLiteral("save dialog is Qt Quick's own"));
    const bool nativeAttempted
        = std::any_of(childDialogLog.cbegin(), childDialogLog.cend(), [](const QString &line) {
              return line.contains(QLatin1String("attempting to create a native dialog"));
          });
    report(
        QStringLiteral("native dialog attempted ") + QLatin1String(nativeAttempted ? "yes" : "no"));
    const QString typed = dir + QStringLiteral("/typed folder/a b #1 100%.pdf");
    QMetaObject::invokeMethod(field, "selectAll");
    QMetaObject::invokeMethod(field, "remove", 0, field->property("length").toInt());
    QMetaObject::invokeMethod(field, "insert", 0, typed);
    QMetaObject::invokeMethod(field, "editingFinished");
    QObject *saveButton = buttonOf(window.get(), QStringLiteral("Save"));
    if (saveButton == nullptr) {
        return childFailed(QStringLiteral("no Save button"));
    }
    QMetaObject::invokeMethod(saveButton, "clicked");
    if (!QTest::qWaitFor([&] { return !window->property("saved").toString().isEmpty(); }, 5000)) {
        return childFailed(QStringLiteral("the save dialog did not answer"));
    }
    report(QStringLiteral("saved ") + window->property("saved").toString());

    // The folder dialog: a folder with a space, a '#' and a '%' in its name, chosen in it.
    const QString chosen = dir + QStringLiteral("/backup #2 100%");
    if (!QDir().mkpath(chosen)) {
        return childFailed(QStringLiteral("no folder to choose"));
    }
    QObject *folder = window->findChild<QObject *>(QStringLiteral("folder"));
    folder->setProperty("currentFolder", QUrl::fromLocalFile(dir));
    QMetaObject::invokeMethod(folder, "open");
    if (waitForVisible(window.get(), "folderDialogListView") == nullptr) {
        return childFailed(QStringLiteral("no Qt Quick folder dialog"));
    }
    report(QStringLiteral("folder dialog is Qt Quick's own"));
    folder->setProperty("selectedFolder", QUrl::fromLocalFile(chosen));
    QObject *openButton = buttonOf(window.get(), QStringLiteral("Open"));
    if (openButton == nullptr) {
        return childFailed(QStringLiteral("no Open button"));
    }
    QMetaObject::invokeMethod(openButton, "clicked");
    if (!QTest::qWaitFor([&] { return !window->property("folder").toString().isEmpty(); }, 5000)) {
        return childFailed(QStringLiteral("the folder dialog did not answer"));
    }
    report(QStringLiteral("folder ") + window->property("folder").toString());
    return 0;
}

QString docAt(int row)
{
    auto *model = paperline::bridge::LibraryModelBase::instance();
    return model->data(model->index(row, 0, {}), Qt::UserRole + 1).toString();
}

// A barrier: one call to the portal, answered after every earlier message of this connection
// reached it (and so after every earlier answer of the portal reached this process).
bool portalBarrier()
{
    const QDBusMessage barrier = QDBusConnection::sessionBus().call(
        QDBusMessage::createMethodCall(QLatin1String(kPortalService), QLatin1String(kPortalPath),
            QStringLiteral("org.freedesktop.DBus.Properties"), QStringLiteral("Get"))
        << QStringLiteral("org.freedesktop.portal.FileChooser") << QStringLiteral("version"));
    if (barrier.type() != QDBusMessage::ReplyMessage) {
        report(QStringLiteral("FAIL the portal did not answer: ") + barrier.errorMessage());
        return false;
    }
    return true;
}

// The portal answered every earlier call, and the answers reached their dialogs (the barrier, then
// the events Qt D-Bus posted for them). Qt 6.12's portal dialog deletes the watcher of its OpenFile
// or SaveFile call when that call's answer reaches the dialog (qxdgdesktopportalfiledialog.cpp
// openPortal); a dialog that goes first, abandoned by the form's next opening or at the child's
// end, leaves the watcher to LeakSanitizer. The app's dialogs stay up far longer than that.
bool portalAnswered()
{
    if (!portalBarrier()) {
        return false;
    }
    QCoreApplication::sendPostedEvents();
    return true;
}

// The export sheet of the portal modes, over a synthetic library of two documents.
class Sheet
{
public:
    explicit Sheet(QObject *sheet)
        : m_sheet(sheet)
    {
    }

    QObject *object() const
    {
        return m_sheet;
    }

    // Opens the form for `ids` in `format`, as the app's Export does.
    void openFor(const QStringList &ids, const QString &format) const
    {
        QMetaObject::invokeMethod(m_sheet, "openFor", Q_ARG(QVariant, QVariant(ids)),
            Q_ARG(QVariant, QVariant(QVariantList())), Q_ARG(QString, format));
    }

    // "Choose…": the save dialog for one document, the folder dialog for several.
    void choose() const
    {
        QMetaObject::invokeMethod(m_sheet, "chooseDestination");
    }

    // The save and folder dialogs of the last "Choose…".
    QList<QObject *> dialogs() const
    {
        auto *save = m_sheet->property("saveDialog").value<QObject *>();
        if (save == nullptr) {
            save = m_sheet->findChild<QObject *>(QStringLiteral("saveDialog"));
        }
        return {save, m_sheet->property("folderChooser").value<QObject *>()};
    }

    QString dest() const
    {
        return m_sheet->property("dest").toString();
    }

    static QString suggestedName(const QString &docId, const QString &format)
    {
        QString name;
        QMetaObject::invokeMethod(paperline::bridge::ExportControllerBase::instance(),
            "suggestedName", Q_RETURN_ARG(QString, name), Q_ARG(QString, docId),
            Q_ARG(QString, format));
        return name;
    }

private:
    QObject *m_sheet;
};

// The portal modes: waits until the theme offers the portal's dialog, then shows the app's export
// sheet over a synthetic library of two documents and runs `body` on it.
int withExportSheet(QPlatformTheme *theme, const std::function<int(const Sheet &)> &body)
{
    // The theme asks the FileChooser for its version without waiting; it offers the portal's dialog
    // once answered.
    if (!QTest::qWaitFor(
            [&] { return helperName(theme) == QLatin1String("QXdgDesktopPortalFileDialog"); },
            20000)) {
        return childFailed(QStringLiteral("the theme never offered the portal's dialog"));
    }
    report(QStringLiteral("helper ") + helperName(theme));
    report(QStringLiteral("portal in use ")
        + QLatin1String(paperline::FileDialogPortal().inUse() ? "yes" : "no"));

    TestCore core;
    if (!paperline::bridge::seam_library(5, 2, 0, 0, 0)
        || !QTest::qWaitFor(
            [] { return paperline::bridge::LibraryModelBase::instance()->rowCount({}) == 2; },
            10000)) {
        return childFailed(QStringLiteral("no synthetic library"));
    }
    QQmlEngine engine;
    QQmlComponent component(&engine);
    component.setData(QByteArray(kPortalQml), QUrl());
    const std::unique_ptr<QObject> window(component.create());
    if (window == nullptr) {
        return childFailed(component.errorString());
    }
    if (!exposed(window.get())) {
        return childFailed(QStringLiteral("the window was never exposed"));
    }
    QObject *exportSheet = window->findChild<QObject *>(QStringLiteral("export"));
    QString start;
    QMetaObject::invokeMethod(exportSheet, "startFolder", Q_RETURN_ARG(QString, start));
    report(QStringLiteral("start ") + start);
    return body(Sheet(exportSheet));
}

// Portal: the export sheet opens its save dialog twice, for two documents and formats, then its
// folder dialog; the parent's FileChooser records what each opening asked for.
int portalChild(const Sheet &sheet)
{
    // Opens the sheet for `ids` in `format`, then its save or folder dialog, and closes that dialog
    // again once the portal answered it.
    bool answered = true;
    const auto choose = [&](const QStringList &ids, const QString &format) {
        sheet.openFor(ids, format);
        sheet.choose();
        answered = portalAnswered() && answered;
        for (QObject *dialog : sheet.dialogs()) {
            if (dialog != nullptr && dialog->property("visible").toBool()) {
                QMetaObject::invokeMethod(dialog, "close");
            }
        }
    };
    const QString first = docAt(0);
    const QString second = docAt(1);
    choose({first}, QStringLiteral("pdf"));
    report(QStringLiteral("suggested ") + Sheet::suggestedName(first, QStringLiteral("pdf")));
    choose({second}, QStringLiteral("png"));
    report(QStringLiteral("suggested ") + Sheet::suggestedName(second, QStringLiteral("png")));
    choose({first, second}, QStringLiteral("pdf"));
    return answered ? 0 : 1;
}

// Twice (review I1): "Choose…" pressed again while the desktop's save dialog, then its folder
// dialog, is up (a double click, or a click beside the desktop's dialog) opens no second one.
int twiceChild(const Sheet &sheet)
{
    const QString first = docAt(0);
    const QString second = docAt(1);
    sheet.openFor({first}, QStringLiteral("pdf"));
    sheet.choose();
    sheet.choose();
    const bool answered = portalAnswered();
    report(QStringLiteral("suggested ") + Sheet::suggestedName(first, QStringLiteral("pdf")));
    sheet.openFor({first, second}, QStringLiteral("pdf"));
    sheet.choose();
    sheet.choose();
    return portalAnswered() && answered ? 0 : 1;
}

// The parent's FileChooser answers its call `call` (1 for the first) with `path` chosen.
bool answer(int call, const QString &path)
{
    const QDBusMessage reply = QDBusConnection::sessionBus().call(
        QDBusMessage::createMethodCall(QLatin1String(kPortalService), QLatin1String(kPortalPath),
            QStringLiteral("org.freedesktop.portal.FileChooser"), QStringLiteral("Answer"))
        << uint(call) << uint(0)
        << QStringList{QUrl::fromLocalFile(path).toString(QUrl::FullyEncoded)});
    if (reply.type() != QDBusMessage::ReplyMessage) {
        report(QStringLiteral("FAIL no answer: ") + reply.errorMessage());
        return false;
    }
    return true;
}

// Answers (review M5): the desktop's dialog stays up when the form is opened again for other
// documents; its answer, arriving then, reaches no form. The form's own next dialog opens and
// answers as before, also while the abandoned one is still up. Each answer arrives once the dialog
// listens for it (after a barrier, as the portal answers at once); the destination is reported
// after each.
int answersChild(const Sheet &sheet)
{
    const QString dir = qEnvironmentVariable(kChildDir);
    const QString first = docAt(0);
    const QString second = docAt(1);
    // The dialog's request is answered; its answer, if taken, has reached the form.
    const auto settle = [] {
        const bool answered = portalBarrier();
        QTest::qWait(100);
        return answered;
    };
    const auto destination = [&] { report(QStringLiteral("dest ") + sheet.dest()); };
    const auto taken = [&] {
        if (!QTest::qWaitFor([&] { return !sheet.dest().isEmpty(); }, 5000)) {
            report(QStringLiteral("no answer taken"));
        }
        destination();
    };
    report(QStringLiteral("suggested ") + Sheet::suggestedName(first, QStringLiteral("pdf")));
    report(QStringLiteral("suggested ") + Sheet::suggestedName(second, QStringLiteral("png")));

    sheet.openFor({first}, QStringLiteral("pdf"));
    sheet.choose(); // call 1
    bool ok = settle();
    sheet.openFor({second}, QStringLiteral("png"));
    ok = ok && answer(1, dir + QStringLiteral("/stale #1.pdf")) && settle();
    destination();
    sheet.choose(); // call 2
    ok = ok && settle() && answer(2, dir + QStringLiteral("/a b #1 100% é.png"));
    taken();

    sheet.openFor({first, second}, QStringLiteral("pdf"));
    sheet.choose(); // call 3
    ok = ok && settle();
    sheet.openFor({second, first}, QStringLiteral("pdf"));
    sheet.choose(); // call 4
    ok = ok && settle() && answer(3, dir + QStringLiteral("/stale folder")) && settle();
    destination();
    ok = ok && answer(4, dir + QStringLiteral("/chosen #2 é"));
    taken();
    return ok && portalAnswered() ? 0 : 1;
}

// The child's `mode` after the guard's verdict.
int childMode(const QByteArray &mode, QPlatformTheme *theme)
{
    if (mode == "guard") {
        return 0;
    }
    if (!theme->usePlatformNativeDialog(QPlatformTheme::FileDialog)) {
        return childFailed(QStringLiteral("the theme offers no native file dialog"));
    }
    report(QStringLiteral("native file dialogs offered"));
    if (mode == "portal") {
        return withExportSheet(theme, portalChild);
    }
    if (mode == "twice") {
        return withExportSheet(theme, twiceChild);
    }
    if (mode == "answers") {
        return withExportSheet(theme, answersChild);
    }
    return fallbackChild(theme);
}

// The child: the application is made under the environment the parent chose, between the guard's
// deadline and the guard, as main() does.
int childMain(int argc, char **argv)
{
    const QByteArray mode = qgetenv(kChildMode);
    previousHandler = qInstallMessageHandler(childMessageHandler);
    QLoggingCategory::setFilterRules(QStringLiteral("qt.quick.dialogs.debug=true"));
    const QDeadlineTimer deadline = qgetenv(kChildDeadline) == "expired"
        ? QDeadlineTimer(0)
        : paperline::portalAnswerDeadline();
    QGuiApplication app(argc, argv);
    paperline::guardPortalFileDialogs(deadline);
    QPlatformTheme *theme = QGuiApplicationPrivate::platformTheme();
    report(QStringLiteral("theme ") + theme->name());
    report(QStringLiteral("native dialogs off ")
        + QLatin1String(
            QCoreApplication::testAttribute(Qt::AA_DontUseNativeDialogs) ? "yes" : "no"));
    const int result = childMode(mode, theme);
    DeferredDeletions().deliver();
    return result;
}

// Whether the children's leaks are checked at exit: an AddressSanitizer build with LeakSanitizer
// on, as CI's sanitizers job runs it (on by default; the last detect_leaks in ASAN_OPTIONS counts).
bool leaksChecked()
{
#ifdef PAPERLINE_ASAN
    static const QRegularExpression separators(QStringLiteral("[\\s,:]+"));
    bool on = true;
    const QStringList options
        = qEnvironmentVariable("ASAN_OPTIONS").split(separators, Qt::SkipEmptyParts);
    for (const QString &option : options) {
        if (option.startsWith(QLatin1String("detect_leaks="))) {
            const QString value = option.mid(13);
            on = value != QLatin1String("0") && value != QLatin1String("false")
                && value != QLatin1String("no");
        }
    }
    return on;
#else
    return false;
#endif
}

// The rules of tst_portaltheme-lsan-suppressions.txt.
QStringList leakRules()
{
    QFile file{QString::fromUtf8(kLsanSuppressions)};
    QStringList rules;
    if (file.open(QIODevice::ReadOnly | QIODevice::Text)) {
        for (const QByteArray &line : file.readAll().split('\n')) {
            const QByteArray rule = line.trimmed();
            if (!rule.isEmpty() && !rule.startsWith('#')) {
                rules.append(QString::fromUtf8(rule));
            }
        }
    }
    return rules;
}

// The environment of a child that runs without a session bus: its LeakSanitizer takes the rules
// of tst_portaltheme-lsan-suppressions.txt and prints at exit how often it used each. Nothing when
// leaks are not checked.
QMap<QString, QString> noBusLeakRules()
{
    if (!leaksChecked()) {
        return {};
    }
    QString options = qEnvironmentVariable("LSAN_OPTIONS");
    if (!options.isEmpty()) {
        options += QLatin1Char(':');
    }
    options += QStringLiteral("suppressions=") + QString::fromUtf8(kLsanSuppressions)
        + QStringLiteral(":print_suppressions=1");
    return {{QStringLiteral("LSAN_OPTIONS"), options}};
}

// The rules a child's LeakSanitizer did not use: its "Suppressions used" table, printed at exit
// after `output`'s child report, shows no count for them. Such a rule hides nothing any more (Qt
// fixed its leak) and goes. Nothing when leaks are not checked.
QStringList unusedLeakRules(const QString &output)
{
    if (!leaksChecked()) {
        return {};
    }
    // A row of the table: count, bytes and the rule's pattern (without its "leak:" type).
    static const QRegularExpression row(QStringLiteral("^\\s*([0-9]+)\\s+[0-9]+\\s+(\\S.*?)\\s*$"));
    QStringList used;
    bool inTable = false;
    for (const QString &line : output.split(QLatin1Char('\n'))) {
        if (line.startsWith(QLatin1String("Suppressions used:"))) {
            inTable = true;
        } else if (inTable && line.startsWith(QLatin1String("---"))) {
            inTable = false;
        } else if (const QRegularExpressionMatch match = row.match(line);
            inTable && match.hasMatch() && match.captured(1).toInt() > 0) {
            used.append(match.captured(2));
        }
    }
    QStringList unused;
    for (const QString &rule : leakRules()) {
        if (!used.contains(rule.section(QLatin1Char(':'), 1))) {
            unused.append(rule);
        }
    }
    return unused;
}

// A private dbus-daemon (killed when this goes); `address` is empty when it could not start.
class PrivateBus
{
public:
    explicit PrivateBus(const QString &dir)
    {
        const QString daemon = QStandardPaths::findExecutable(QStringLiteral("dbus-daemon"));
        if (daemon.isEmpty()) {
            return;
        }
        QFile config(dir + QStringLiteral("/bus.conf"));
        if (!config.open(QIODevice::WriteOnly)) {
            return;
        }
        config.write(QByteArray(kBusConfig)
                .replace("@SOCKET@", QFile::encodeName(dir + QStringLiteral("/bus"))));
        config.close();
        m_daemon.start(daemon,
            {QStringLiteral("--config-file=") + config.fileName(), QStringLiteral("--nofork"),
                QStringLiteral("--nopidfile"), QStringLiteral("--print-address=1")});
        if (m_daemon.waitForStarted(5000) && m_daemon.waitForReadyRead(10000)) {
            m_address = QString::fromUtf8(m_daemon.readLine()).trimmed();
        }
    }
    ~PrivateBus()
    {
        m_daemon.kill();
        m_daemon.waitForFinished(5000);
    }
    PrivateBus(const PrivateBus &) = delete;
    PrivateBus &operator=(const PrivateBus &) = delete;
    QString address() const
    {
        return m_address;
    }

private:
    QProcess m_daemon;
    QString m_address;
};

} // namespace

// A desktop portal without the FileChooser: the object answers for another portal interface only.
class FakeOpenUriPortal : public QObject
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.freedesktop.portal.OpenURI")
    Q_PROPERTY(uint version READ version CONSTANT)

public:
    uint version() const
    {
        return 4;
    }
};

// A desktop portal with the FileChooser (version 4, as xdg-desktop-portal 1.22 on VM 121). It
// records what every dialog asked for and leaves each one open until the child asks it, through
// its test-only Answer method, to answer one as the desktop's dialog would.
class FakeFileChooserPortal : public QObject
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.freedesktop.portal.FileChooser")
    Q_PROPERTY(uint version READ version CONSTANT)

public:
    // Each read of the version (the theme's, then the guard's); the read numbered `slowRead` is
    // answered only after `slowMs`.
    uint version() const
    {
        ++versionReads;
        if (versionReads == slowRead) {
            QThread::msleep(slowMs);
        }
        return 4;
    }
    QStringList calls;
    mutable int versionReads = 0;
    int slowRead = 0;
    unsigned long slowMs = 0;

public slots:
    QDBusObjectPath OpenFile(
        const QString &parentWindow, const QString &title, const QVariantMap &options)
    {
        return record(QStringLiteral("OpenFile"), parentWindow, title, options);
    }
    QDBusObjectPath SaveFile(
        const QString &parentWindow, const QString &title, const QVariantMap &options)
    {
        return record(QStringLiteral("SaveFile"), parentWindow, title, options);
    }
    // Not the portal's: the request of call `call` (1 for the first) answers `response` (0 chosen,
    // 1 cancelled) with `uris`, as org.freedesktop.portal.Request's Response signal.
    void Answer(uint call, uint response, const QStringList &uris)
    {
        QDBusMessage signal
            = QDBusMessage::createSignal(QLatin1String(kRequestPath) + QString::number(call),
                QStringLiteral("org.freedesktop.portal.Request"), QStringLiteral("Response"));
        signal << response << QVariantMap{{QStringLiteral("uris"), uris}};
        QDBusConnection(QLatin1String(kFakeConnection)).send(signal);
    }

private:
    QDBusObjectPath record(
        const QString &method, const QString &, const QString &, const QVariantMap &options)
    {
        QString call = method;
        if (options.value(QStringLiteral("directory")).toBool()) {
            call += QStringLiteral(" directory");
        }
        if (options.contains(QStringLiteral("current_name"))) {
            call += QStringLiteral(" name=")
                + options.value(QStringLiteral("current_name")).toString();
        }
        QByteArray folder = options.value(QStringLiteral("current_folder")).toByteArray();
        if (folder.endsWith('\0')) {
            folder.chop(1);
        }
        call += QStringLiteral(" folder=") + QFile::decodeName(folder);
        calls.append(call);
        return QDBusObjectPath(QLatin1String(kRequestPath) + QString::number(calls.size()));
    }
};

// A private session bus with the fake FileChooser on it as the desktop portal, for one test. No
// `address` when dbus-daemon is missing (the test skips).
class FileChooserOnBus
{
public:
    explicit FileChooserOnBus(const QString &dir)
        : m_bus(dir)
    {
        if (m_bus.address().isEmpty()) {
            return;
        }
        QDBusConnection portal
            = QDBusConnection::connectToBus(m_bus.address(), QLatin1String(kFakeConnection));
        m_ready = portal.isConnected()
            && portal.registerObject(QLatin1String(kPortalPath), &fileChooser,
                QDBusConnection::ExportAllProperties | QDBusConnection::ExportAllSlots)
            && portal.registerService(QLatin1String(kPortalService));
    }
    ~FileChooserOnBus()
    {
        QDBusConnection::disconnectFromBus(QLatin1String(kFakeConnection));
    }
    FileChooserOnBus(const FileChooserOnBus &) = delete;
    FileChooserOnBus &operator=(const FileChooserOnBus &) = delete;

    QString address() const
    {
        return m_bus.address();
    }
    // The portal is on the bus.
    bool ready() const
    {
        return m_ready;
    }

    FakeFileChooserPortal fileChooser;

private:
    PrivateBus m_bus;
    bool m_ready = false;
};

class TestPortalTheme : public QObject
{
    Q_OBJECT

    // Runs this binary as a child in `mode` with the portal theme and the session bus at
    // `busAddress`, and `extra` in its environment; its report, and in `output` all it printed.
    static QStringList runChild(const QString &mode, const QString &busAddress, const QString &dir,
        const QMap<QString, QString> &extra = {}, QString *output = nullptr)
    {
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QLatin1String(kChildMode), mode);
        env.remove(QLatin1String(kChildDeadline));
        for (auto it = extra.cbegin(); it != extra.cend(); ++it) {
            env.insert(it.key(), it.value());
        }
        env.insert(QLatin1String(kChildDir), dir);
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("offscreen"));
        env.insert(QStringLiteral("QT_QPA_PLATFORMTHEME"), QStringLiteral("xdgdesktopportal"));
        env.insert(QStringLiteral("DBUS_SESSION_BUS_ADDRESS"), busAddress);
        env.insert(QStringLiteral("XDG_CACHE_HOME"), dir + QStringLiteral("/cache"));
        env.remove(QStringLiteral("QT_LOGGING_RULES"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        QProcess child;
        child.setProcessEnvironment(env);
        child.setProcessChannelMode(QProcess::MergedChannels);
        child.start(QCoreApplication::applicationFilePath(), {});
        if (!child.waitForStarted(10000)) {
            return {QStringLiteral("not started")};
        }
        // The event loop runs meanwhile: this process answers the child's calls to the fake
        // portals.
        if (!QTest::qWaitFor([&] { return child.state() == QProcess::NotRunning; }, 90000)) {
            child.kill();
            child.waitForFinished(5000);
        }
        const QString printed = QString::fromUtf8(child.readAll());
        QStringList lines;
        for (const QString &line : printed.split(QLatin1Char('\n'))) {
            if (line.startsWith(QLatin1String("child: "))) {
                lines.append(line.mid(7));
            }
        }
        if (child.exitStatus() != QProcess::NormalExit || child.exitCode() != 0) {
            lines.append(QStringLiteral("exit ") + QString::number(child.exitCode()));
            qWarning().noquote() << "the child's output:\n" << printed;
        }
        if (output != nullptr) {
            *output = printed;
        }
        return lines;
    }

    // Why a child without a session bus, which printed `output`, did not use every rule of
    // tst_portaltheme-lsan-suppressions.txt (G54ci); empty when it did. An unused rule is stale.
    static QString staleLeakRules(const QString &output)
    {
        const QStringList unused = unusedLeakRules(output);
        if (unused.isEmpty()) {
            return {};
        }
        qWarning().noquote() << "the child's output:\n" << output;
        return QStringLiteral("LeakSanitizer did not use %1 in a child without a session bus: Qt "
                              "no longer leaks there, so delete the rule from "
                              "tests/cpp/tst_portaltheme-lsan-suppressions.txt")
            .arg(unused.join(QLatin1String(", ")));
    }

private slots:
    void decision_data()
    {
        QTest::addColumn<QByteArrayList>("environment"); // NAME=value; NAME= is set but empty
        QTest::addColumn<QByteArrayList>("arguments"); // argv, the program first
        QTest::addColumn<bool>("expected");

        const QByteArray app("paperline");
        QTest::newRow("a desktop session") << QByteArrayList{} << QByteArrayList{app} << true;
        QTest::newRow("Plasma Wayland (VM 121's session)")
            << QByteArrayList{"XDG_CURRENT_DESKTOP=KDE", "XDG_SESSION_TYPE=wayland",
                   "QT_QPA_PLATFORM=wayland"}
            << QByteArrayList{app} << true;
        QTest::newRow("GNOME on X11") << QByteArrayList{"XDG_CURRENT_DESKTOP=GNOME", "DISPLAY=:0"}
                                      << QByteArrayList{app} << true;
        QTest::newRow("the app's own options")
            << QByteArrayList{} << QByteArrayList{app, "--data-root", "/tmp/x", "--smoke"} << true;
        // The user chose a theme.
        QTest::newRow("QT_QPA_PLATFORMTHEME=kde")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=kde"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME=gtk3")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=gtk3"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME set but empty")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME="} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORMTHEME=xdgdesktopportal")
            << QByteArrayList{"QT_QPA_PLATFORMTHEME=xdgdesktopportal"} << QByteArrayList{app}
            << false;
        QTest::newRow("-platformtheme kde")
            << QByteArrayList{} << QByteArrayList{app, "-platformtheme", "kde"} << false;
        QTest::newRow("--platformtheme kde")
            << QByteArrayList{} << QByteArrayList{app, "--platformtheme", "kde"} << false;
        QTest::newRow("-platformtheme after other options")
            << QByteArrayList{}
            << QByteArrayList{app, "--data-root", "/tmp/x", "-platformtheme", "gtk3"} << false;
        QTest::newRow("-platformtheme without its value")
            << QByteArrayList{} << QByteArrayList{app, "-platformtheme"} << false;
        // Not a desktop session (tests, the --smoke run).
        QTest::newRow("QT_QPA_PLATFORM=offscreen")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen"} << QByteArrayList{app} << false;
        QTest::newRow("QT_QPA_PLATFORM=minimal")
            << QByteArrayList{"QT_QPA_PLATFORM=minimal"} << QByteArrayList{app} << false;
        QTest::newRow("offscreen with plugin options (tst_windows)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen:configfile=/tmp/screens.json"}
            << QByteArrayList{app} << false;
        QTest::newRow("OFFSCREEN (Qt lowercases plugin names)")
            << QByteArrayList{"QT_QPA_PLATFORM=OFFSCREEN"} << QByteArrayList{app} << false;
        QTest::newRow("offscreen as a fallback in a list")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland;offscreen"} << QByteArrayList{app} << false;
        QTest::newRow("the --smoke run (ctest app_smoke)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen", "QT_FORCE_STDERR_LOGGING=1"}
            << QByteArrayList{app, "--smoke", "--data-root", "/tmp/smoke"} << false;
        QTest::newRow("-platform offscreen")
            << QByteArrayList{} << QByteArrayList{app, "-platform", "offscreen"} << false;
        QTest::newRow("--platform minimal")
            << QByteArrayList{} << QByteArrayList{app, "--platform", "minimal"} << false;
        QTest::newRow("-platform overrides QT_QPA_PLATFORM (to a desktop)")
            << QByteArrayList{"QT_QPA_PLATFORM=offscreen"}
            << QByteArrayList{app, "-platform", "wayland"} << true;
        QTest::newRow("-platform overrides QT_QPA_PLATFORM (to offscreen)")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland"}
            << QByteArrayList{app, "-platform", "offscreen"} << false;
        QTest::newRow("the last -platform counts")
            << QByteArrayList{} << QByteArrayList{app, "-platform", "offscreen", "-platform", "xcb"}
            << true;
        QTest::newRow("-platform without its value is ignored, as Qt does") << QByteArrayList{
            "QT_QPA_PLATFORM=offscreen"} << QByteArrayList{app, "-platform"} << false;
        // A desktop platform.
        QTest::newRow("QT_QPA_PLATFORM=xcb")
            << QByteArrayList{"QT_QPA_PLATFORM=xcb"} << QByteArrayList{app} << true;
        QTest::newRow("QT_QPA_PLATFORM=wayland;xcb")
            << QByteArrayList{"QT_QPA_PLATFORM=wayland;xcb"} << QByteArrayList{app} << true;
        QTest::newRow("QT_QPA_PLATFORM set but empty (Qt ignores it)")
            << QByteArrayList{"QT_QPA_PLATFORM="} << QByteArrayList{app} << true;
        QTest::newRow("the program's own name is not an argument")
            << QByteArrayList{} << QByteArrayList{"-platformtheme"} << true;
        QTest::newRow("no arguments at all") << QByteArrayList{} << QByteArrayList{} << true;
        // Flatpak and Snap: Qt adds xdgdesktopportal itself (checkNeedPortalSupport); asking for it
        // changes nothing.
        QTest::newRow("a Flatpak")
            << QByteArrayList{"FLATPAK_ID=io.github.DanielTylerReece.Paperline",
                   "container=flatpak"}
            << QByteArrayList{app} << true;
        QTest::newRow("a Snap") << QByteArrayList{"SNAP=/snap/paperline/1"} << QByteArrayList{app}
                                << true;
    }

    void decision()
    {
        QFETCH(QByteArrayList, environment);
        QFETCH(QByteArrayList, arguments);
        QFETCH(bool, expected);

        QMap<QByteArray, QByteArray> variables;
        for (const QByteArray &entry : std::as_const(environment)) {
            const qsizetype eq = entry.indexOf('=');
            variables.insert(entry.left(eq), entry.mid(eq + 1));
        }
        QByteArrayList asked;
        const paperline::EnvLookup env = [&](const char *name) -> std::optional<QByteArray> {
            asked.append(name);
            const auto it = variables.constFind(name);
            if (it == variables.cend()) {
                return std::nullopt;
            }
            return *it;
        };
        std::vector<const char *> argv;
        for (const QByteArray &argument : std::as_const(arguments)) {
            argv.push_back(argument.constData());
        }
        const int argc = static_cast<int>(argv.size());
        argv.push_back(nullptr);
        QCOMPARE(paperline::wantsPortalTheme(env, argc, argv.data()), expected);
        // Only Qt's own two variables decide.
        for (const QByteArray &name : std::as_const(asked)) {
            QVERIFY2(name == "QT_QPA_PLATFORMTHEME" || name == "QT_QPA_PLATFORM", name.constData());
        }
    }

    void the_process_environment_tells_unset_from_empty()
    {
        const char *name = "PAPERLINE_G54_PROBE";
        const QByteArray unset("<unset>");
        qunsetenv(name);
        QCOMPARE(paperline::processEnvironment(name).value_or(unset), unset);
        qputenv(name, "");
        QCOMPARE(paperline::processEnvironment(name).value_or(unset), QByteArray(""));
        qputenv(name, "xdgdesktopportal");
        QCOMPARE(
            paperline::processEnvironment(name).value_or(unset), QByteArray("xdgdesktopportal"));
        qunsetenv(name);
    }

    void offscreen_dialogs_are_qt_quicks_own()
    {
        QCOMPARE(QGuiApplication::platformName(), QStringLiteral("offscreen"));
        QVERIFY(!paperline::FileDialogPortal().inUse());
        // Not the portal theme: the guard leaves native dialogs alone (and asks no bus).
        QVERIFY(!paperline::guardPortalFileDialogs(paperline::portalAnswerDeadline()));
        QVERIFY(!QCoreApplication::testAttribute(Qt::AA_DontUseNativeDialogs));
    }

    // Brief item 3: with no FileChooser portal the theme would hand file dialogs to its base theme
    // (KDE's makes a QtWidgets dialog and aborts a QGuiApplication; offscreen's, here, makes none).
    // The guard, run right after the application is constructed, turns native dialogs off first, so
    // Qt Quick never asks the theme and shows its own, which still answers through DialogPath.
    void without_a_file_chooser_portal_the_dialogs_are_qt_quicks_own_data()
    {
        QTest::addColumn<QString>("bus");
        QTest::newRow("no session bus") << QStringLiteral("none");
        QTest::newRow("a session bus without the portal") << QStringLiteral("empty");
        QTest::newRow("a portal without the FileChooser") << QStringLiteral("openuri");
    }

    void without_a_file_chooser_portal_the_dialogs_are_qt_quicks_own()
    {
        QFETCH(QString, bus);
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QString address = QStringLiteral("unix:path=") + dir.path() + QStringLiteral("/no-bus");
        std::optional<PrivateBus> privateBus;
        const QString connection = QLatin1String(kFakeConnection);
        FakeOpenUriPortal openUri;
        const auto disconnect
            = qScopeGuard([&] { QDBusConnection::disconnectFromBus(connection); });
        if (bus != QLatin1String("none")) {
            privateBus.emplace(dir.path());
            if (privateBus->address().isEmpty()) {
                QSKIP("dbus-daemon is not available (the dbus package)");
            }
            address = privateBus->address();
        }
        if (bus == QLatin1String("openuri")) {
            QDBusConnection portal = QDBusConnection::connectToBus(address, connection);
            QVERIFY(portal.isConnected());
            QVERIFY(portal.registerObject(
                QLatin1String(kPortalPath), &openUri, QDBusConnection::ExportAllProperties));
            QVERIFY(portal.registerService(QLatin1String(kPortalService)));
        }
        const QString folder = dir.path();
        const QStringList expected{QStringLiteral("theme xdgdesktopportal"),
            QStringLiteral("native dialogs off yes"), QStringLiteral("native file dialogs offered"),
            bus == QLatin1String("none") ? QStringLiteral("no session bus")
                                         : QStringLiteral("version call failed"),
            QStringLiteral("helper none"), QStringLiteral("portal in use no"),
            QStringLiteral("save dialog is Qt Quick's own"),
            QStringLiteral("native dialog attempted no"),
            QStringLiteral("saved ") + folder + QStringLiteral("/typed folder/a b #1 100%.pdf"),
            QStringLiteral("folder dialog is Qt Quick's own"),
            QStringLiteral("folder ") + folder + QStringLiteral("/backup #2 100%")};
        // Only the child without a session bus gets the leak rules for Qt's leak there (G54ci).
        const bool noBus = bus == QLatin1String("none");
        QString output;
        QCOMPARE(runChild(QStringLiteral("fallback"), address, folder,
                     noBus ? noBusLeakRules() : QMap<QString, QString>(), &output),
            expected);
        if (noBus) {
            const QString stale = staleLeakRules(output);
            QVERIFY2(stale.isEmpty(), qPrintable(stale));
        }
    }

    // Review M2: the app binary runs the guard itself, right after constructing its
    // QGuiApplication (a startup function of the static UI library is not guaranteed to be linked
    // in). With a portal theme the user chose and no session bus, it turns native dialogs off and
    // says so (--version exits after that).
    void the_app_runs_the_guard()
    {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        QProcessEnvironment env = QProcessEnvironment::systemEnvironment();
        env.insert(QStringLiteral("QT_QPA_PLATFORM"), QStringLiteral("offscreen"));
        env.insert(QStringLiteral("QT_QPA_PLATFORMTHEME"), QStringLiteral("xdgdesktopportal"));
        env.insert(QStringLiteral("DBUS_SESSION_BUS_ADDRESS"),
            QStringLiteral("unix:path=") + dir.path() + QStringLiteral("/no-bus"));
        env.insert(QStringLiteral("XDG_CACHE_HOME"), dir.path() + QStringLiteral("/cache"));
        env.remove(QStringLiteral("QT_LOGGING_RULES"));
        env.insert(QStringLiteral("QT_FORCE_STDERR_LOGGING"), QStringLiteral("1"));
        // Without a session bus: the leak rules for Qt's leak there (G54ci).
        const QMap<QString, QString> rules = noBusLeakRules();
        for (auto it = rules.cbegin(); it != rules.cend(); ++it) {
            env.insert(it.key(), it.value());
        }
        QProcess app;
        app.setProcessEnvironment(env);
        app.setProcessChannelMode(QProcess::MergedChannels);
        app.start(QStringLiteral(PAPERLINE_APP_BINARY), {QStringLiteral("--version")});
        QVERIFY(app.waitForFinished(60000));
        const QString output = QString::fromUtf8(app.readAll());
        if (app.exitStatus() != QProcess::NormalExit || app.exitCode() != 0) {
            qWarning().noquote() << "the app's output:\n" << output;
        }
        QCOMPARE(app.exitStatus(), QProcess::NormalExit);
        QCOMPARE(app.exitCode(), 0);
        QVERIFY2(output.contains(QLatin1String(kGuardLine)), qPrintable(output));
        const QString stale = staleLeakRules(output);
        QVERIFY2(stale.isEmpty(), qPrintable(stale));
    }

    // Review M1: the guard trusts the FileChooser's answer only when it proves the theme had its
    // own: within 1 s, and before the deadline taken right before the application was constructed
    // (portaltheme.h). Otherwise the theme may have given up on the portal, so native dialogs go
    // off, and with the deadline passed no call is made.
    void the_guard_trusts_only_an_answer_in_time_data()
    {
        QTest::addColumn<QString>("deadline"); // "start" as main() takes it, or "expired"
        QTest::addColumn<int>("guardAnswerMs"); // how long the guard's call waits for its answer
        QTest::addColumn<QString>("off"); // native dialogs off
        QTest::addColumn<int>("versionReads"); // the theme's call, then the guard's

        QTest::newRow("an answer at once")
            << QStringLiteral("start") << 0 << QStringLiteral("no") << 2;
        QTest::newRow("an answer after the guard's second")
            << QStringLiteral("start") << 3000 << QStringLiteral("yes") << 2;
        QTest::newRow("the deadline passed: no call")
            << QStringLiteral("expired") << 0 << QStringLiteral("yes") << 1;
    }

    void the_guard_trusts_only_an_answer_in_time()
    {
        QFETCH(QString, deadline);
        QFETCH(int, guardAnswerMs);
        QFETCH(QString, off);
        QFETCH(int, versionReads);
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        FileChooserOnBus portal(dir.path());
        if (portal.address().isEmpty()) {
            QSKIP("dbus-daemon is not available (the dbus package)");
        }
        QVERIFY(portal.ready());
        if (guardAnswerMs > 0) {
            portal.fileChooser.slowRead = 2;
            portal.fileChooser.slowMs = static_cast<unsigned long>(guardAnswerMs);
        }
        QMap<QString, QString> extra;
        if (deadline == QLatin1String("expired")) {
            extra.insert(QLatin1String(kChildDeadline), QStringLiteral("expired"));
        }
        QCOMPARE(runChild(QStringLiteral("guard"), portal.address(), dir.path(), extra),
            QStringList({QStringLiteral("theme xdgdesktopportal"),
                QStringLiteral("native dialogs off ") + off}));
        QCOMPARE(portal.fileChooser.versionReads, versionReads);
    }

    // With a FileChooser the dialogs are the portal's, and each opening of the export sheet's save
    // dialog sends its own document's name and the start folder: Qt 6.12's portal dialog suggests
    // the first name its FileDialog was ever given, so the sheet makes a new FileDialog for every
    // opening.
    void with_a_file_chooser_portal_each_export_opening_sends_its_own_suggestion()
    {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        FileChooserOnBus portal(dir.path());
        if (portal.address().isEmpty()) {
            QSKIP("dbus-daemon is not available (the dbus package)");
        }
        QVERIFY(portal.ready());

        const QStringList report = runChild(QStringLiteral("portal"), portal.address(), dir.path());
        QCOMPARE(report.size(), 8);
        QCOMPARE(report.mid(0, 5), portalPrefix());
        const QString start = startOf(report);
        QVERIFY2(report.at(6).startsWith(QLatin1String("suggested ")), qPrintable(report.at(6)));
        QVERIFY2(report.at(7).startsWith(QLatin1String("suggested ")), qPrintable(report.at(7)));
        const QString firstName = report.at(6).mid(10);
        const QString secondName = report.at(7).mid(10);
        QVERIFY(firstName.endsWith(QLatin1String(".pdf")));
        QVERIFY(secondName.endsWith(QLatin1String(".png")));
        QCOMPARE(portal.fileChooser.calls,
            QStringList(
                {saveCall(firstName, start), saveCall(secondName, start), folderCall(start)}));
    }

    // Review I1: "Choose…" again while the desktop's dialog is up (a double click, or a click
    // beside it) opens no second dialog, for the save dialog as for the folder dialog: the one up
    // answers.
    void with_a_file_chooser_portal_a_second_choose_opens_no_second_dialog()
    {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        FileChooserOnBus portal(dir.path());
        if (portal.address().isEmpty()) {
            QSKIP("dbus-daemon is not available (the dbus package)");
        }
        QVERIFY(portal.ready());

        const QStringList report = runChild(QStringLiteral("twice"), portal.address(), dir.path());
        QCOMPARE(report.size(), 7);
        QCOMPARE(report.mid(0, 5), portalPrefix());
        const QString start = startOf(report);
        QVERIFY2(report.at(6).startsWith(QLatin1String("suggested ")), qPrintable(report.at(6)));
        QCOMPARE(portal.fileChooser.calls,
            QStringList({saveCall(report.at(6).mid(10), start), folderCall(start)}));
    }

    // Review M5: the desktop's dialog stays up when its form is opened again for other documents.
    // Its answer, arriving then, reaches no form (E15 I4: nothing left over from the last use); the
    // form's own next dialog opens, also beside the abandoned one, and its answer is taken, names
    // with spaces, '#', '%' and non-ASCII letters included.
    void with_a_file_chooser_portal_an_answer_reaches_only_the_form_that_asked()
    {
        QTemporaryDir dir;
        QVERIFY(dir.isValid());
        FileChooserOnBus portal(dir.path());
        if (portal.address().isEmpty()) {
            QSKIP("dbus-daemon is not available (the dbus package)");
        }
        QVERIFY(portal.ready());

        const QString folder = dir.path();
        const QStringList report = runChild(QStringLiteral("answers"), portal.address(), folder);
        QCOMPARE(report.size(), 12);
        QCOMPARE(report.mid(0, 5), portalPrefix());
        const QString start = startOf(report);
        const QString firstName = report.at(6).mid(10);
        const QString secondName = report.at(7).mid(10);
        QVERIFY2(firstName.endsWith(QLatin1String(".pdf")), qPrintable(report.at(6)));
        QVERIFY2(secondName.endsWith(QLatin1String(".png")), qPrintable(report.at(7)));
        QCOMPARE(report.mid(8),
            QStringList({QStringLiteral("dest "),
                QStringLiteral("dest ") + folder + QStringLiteral("/a b #1 100% é.png"),
                QStringLiteral("dest "),
                QStringLiteral("dest ") + folder + QStringLiteral("/chosen #2 é")}));
        QCOMPARE(portal.fileChooser.calls,
            QStringList({saveCall(firstName, start), saveCall(secondName, start), folderCall(start),
                folderCall(start)}));
    }

private:
    // The portal child's first lines: the theme, the guard's verdict and the portal's dialog.
    static QStringList portalPrefix()
    {
        return {QStringLiteral("theme xdgdesktopportal"), QStringLiteral("native dialogs off no"),
            QStringLiteral("native file dialogs offered"),
            QStringLiteral("helper QXdgDesktopPortalFileDialog"),
            QStringLiteral("portal in use yes")};
    }

    // The export sheet's start folder, from the portal child's report.
    static QString startOf(const QStringList &report)
    {
        const QString line = report.value(5);
        return line.startsWith(QLatin1String("start /")) ? line.mid(6) : QStringLiteral("<none>");
    }

    // What the fake FileChooser records for a save dialog and a folder dialog.
    static QString saveCall(const QString &name, const QString &folder)
    {
        return QStringLiteral("SaveFile name=") + name + QStringLiteral(" folder=") + folder;
    }
    static QString folderCall(const QString &folder)
    {
        return QStringLiteral("OpenFile directory folder=") + folder;
    }
};

int main(int argc, char **argv)
{
    if (qEnvironmentVariableIsSet(kChildMode)) {
        return childMain(argc, argv);
    }
    if (qEnvironmentVariableIsEmpty("QT_QPA_PLATFORM")) {
        qputenv("QT_QPA_PLATFORM", "offscreen");
    }
    QGuiApplication app(argc, argv);
    TestPortalTheme test;
    return QTest::qExec(&test, argc, argv);
}

#include "tst_portaltheme.moc"
