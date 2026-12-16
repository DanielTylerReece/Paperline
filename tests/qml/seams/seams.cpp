// SPDX-License-Identifier: AGPL-3.0-or-later
#include "seams.h"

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

QString Seams::encryptedPdf()
{
    const rust::String id = paperline::bridge::seam_encrypted_pdf();
    return QString::fromUtf8(id.data(), static_cast<qsizetype>(id.size()));
}
