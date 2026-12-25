// SPDX-License-Identifier: AGPL-3.0-or-later
#include "seams.h"

#include <QtCore/QDir>
#include <QtCore/QFile>

#include <cstdint>
#include <string>

#include "pl_bridge/src/ffi_core.cxxqt.h"

namespace {
rust::Str utf8(const std::string &text)
{
    return rust::Str(text.data(), text.size());
}

std::uint32_t count(int n)
{
    return n < 0 ? 0U : static_cast<std::uint32_t>(n);
}
} // namespace

bool Seams::enabled() const
{
    return paperline::bridge::seam_enabled();
}

bool Seams::library(int seed, int notebooks, int pdfs, int epubs, int folders)
{
    return paperline::bridge::seam_library(static_cast<std::uint64_t>(seed), count(notebooks),
        count(pdfs), count(epubs), count(folders));
}

bool Seams::syncStatus(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_sync_status(utf8(text));
}

bool Seams::device(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_device(utf8(text));
}

bool Seams::settings(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_settings(utf8(text));
}

bool Seams::canvas(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_canvas(utf8(text));
}

bool Seams::pairing(const QString &json)
{
    const std::string text = json.toStdString();
    return paperline::bridge::seam_pairing(utf8(text));
}

bool Seams::sessionState(const QString &docId, const QString &json)
{
    const std::string id = docId.toStdString();
    const std::string text = json.toStdString();
    return paperline::bridge::seam_session_state(utf8(id), utf8(text));
}

bool Seams::forgetWindow(const QString &docId)
{
    const std::string id = docId.toStdString();
    return paperline::bridge::seam_forget_window(utf8(id));
}

bool Seams::holdSettings()
{
    return paperline::bridge::seam_hold_settings();
}

bool Seams::settleSettings()
{
    return paperline::bridge::seam_settle_settings();
}

QString Seams::backupRoot() const
{
    const rust::String root = paperline::bridge::seam_backup_root();
    return QString::fromUtf8(root.data(), static_cast<qsizetype>(root.size()));
}

bool Seams::makeBackupDir(const QString &name) const
{
    const QString root = backupRoot();
    if (root.isEmpty() || name.isEmpty() || name.contains(u'/') || name == u".." || name == u".") {
        return false;
    }
    return QDir().mkpath(root + u'/' + name);
}

bool Seams::removeBackupDir(const QString &name) const
{
    const QString root = backupRoot();
    if (root.isEmpty() || name.isEmpty() || name.contains(u'/') || name == u".." || name == u".") {
        return false;
    }
    QDir dir(root + u'/' + name);
    return !dir.exists() || dir.removeRecursively();
}

QString Seams::encryptedPdf()
{
    const rust::String id = paperline::bridge::seam_encrypted_pdf();
    return QString::fromUtf8(id.data(), static_cast<qsizetype>(id.size()));
}

QStringList Seams::exportLibrary()
{
    const rust::String ids = paperline::bridge::seam_export_library();
    return QString::fromUtf8(ids.data(), static_cast<qsizetype>(ids.size()))
        .split(u',', Qt::SkipEmptyParts);
}

QString Seams::tempDir()
{
    auto dir = std::make_unique<QTemporaryDir>();
    const QString path = dir->isValid() ? dir->path() : QString();
    m_dirs.push_back(std::move(dir));
    return path;
}

QStringList Seams::files(const QString &dir) const
{
    return QDir(dir).entryList(QDir::Files | QDir::Hidden, QDir::Name);
}

bool Seams::writeFile(const QString &path, const QString &text) const
{
    QFile file(path);
    const QByteArray bytes = text.toUtf8();
    return file.open(QIODevice::WriteOnly) && file.write(bytes) == bytes.size();
}

QString Seams::readFile(const QString &path, int bytes) const
{
    QFile file(path);
    return file.open(QIODevice::ReadOnly) ? QString::fromLatin1(file.read(bytes)) : QString();
}
