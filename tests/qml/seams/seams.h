// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QObject>
#include <QtCore/QString>
#include <QtCore/QStringList>
#include <QtCore/QTemporaryDir>
#include <QtQml/qqmlregistration.h>

#include <memory>
#include <vector>

// The test seams for QML tests (Paperline.TestSeams): each call forwards to
// paperline::bridge::seam_*. Its only state is the directories tempDir() made, so QML may construct
// it.
class Seams : public QObject
{
    Q_OBJECT
    QML_ELEMENT
    QML_SINGLETON

public:
    using QObject::QObject;

    // Whether this build has the seams (CMake PAPERLINE_TEST_SEAMS).
    Q_INVOKABLE bool enabled() const;
    // Installs a synthetic library as the account's store (pl_format::fixtures::library).
    Q_INVOKABLE bool library(int seed, int notebooks, int pdfs, int epubs, int folders);
    // Overrides SyncStatus's view state with a JSON object (E4 reads it).
    Q_INVOKABLE bool syncStatus(const QString &json);
    // Overrides DeviceController's view state with a JSON object (E9 reads it).
    Q_INVOKABLE bool device(const QString &json);
    // Overrides SettingsModel's settings-file notices with a JSON object (E3 reads it).
    Q_INVOKABLE bool settings(const QString &json);
    // Overrides the canvas's page state with a JSON object (E11 reads it).
    Q_INVOKABLE bool canvas(const QString &json);
    // Overrides PairingController's probe and pairing lines with a JSON object (E7's fix round 1:
    // pairing.rs names the fields). Nothing is probed or paired by it.
    Q_INVOKABLE bool pairing(const QString &json);
    // Overrides the DocumentSession view of document docId with a JSON object, "" clears it
    // (CR-E14-2: logic::session::apply_session_override names the fields).
    Q_INVOKABLE bool sessionState(const QString &docId, const QString &json);
    // Forgets document docId's saved window size and panel states (E10's window.<id>.* keys), so
    // a test leaves the windows it opened as it found them (E14).
    Q_INVOKABLE bool forgetWindow(const QString &docId);
    // G95: parks the settings actor until settleSettings (at most 10 s), so the changes made after
    // it wait as they do when the actor runs behind the GUI thread; whether it is parked (every
    // change made before it is then in the settings). After a hold, the next one is refused until
    // settleSettings, also once the 10 s let the actor go.
    Q_INVOKABLE bool holdSettings();
    // G95: lets a parked settings actor go on, then waits until the settings hold every change
    // made before the call (what a window opened next reads); whether they do.
    Q_INVOKABLE bool settleSettings();
    // G39: the folder DeviceController lists while tablet.backup_dir is not set (the test core's
    // own), "" without the seams. makeBackupDir creates the folder `name` in it (one level, no
    // '/'); removeBackupDir removes that folder with what is in it. Whether it could.
    Q_INVOKABLE QString backupRoot() const;
    Q_INVOKABLE bool makeBackupDir(const QString &name) const;
    Q_INVOKABLE bool removeBackupDir(const QString &name) const;
    // Installs a library of one password-protected two-page PDF (password "open-sesame") as the
    // account's store; its document id, "" on failure (E10's password flow test).
    Q_INVOKABLE QString encryptedPdf();
    // Export (Task E15): installs a library of four documents as the account's store: the
    // password-protected PDF, the typed-text notebook (two pages), a three-page notebook and a
    // one-page one on a template Paperline does not draw; their ids in that order, empty on
    // failure.
    Q_INVOKABLE QStringList exportLibrary();
    // A new empty directory, removed with this object.
    Q_INVOKABLE QString tempDir();
    // The names of the files in `dir`, sorted.
    Q_INVOKABLE QStringList files(const QString &dir) const;
    // Writes `text` to `path`, over what is there; whether it could.
    Q_INVOKABLE bool writeFile(const QString &path, const QString &text) const;
    // The first `bytes` bytes of `path` as Latin-1 text, "" when it cannot be read.
    Q_INVOKABLE QString readFile(const QString &path, int bytes) const;

private:
    std::vector<std::unique_ptr<QTemporaryDir>> m_dirs;
};
