// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QSize>
#include <QtCore/QString>
#include <QtQuick/QQuickAsyncImageProvider>

// `image://thumb/<doc>/<page|cover>/<width>` (CA29): library and filmstrip thumbnails, rendered off
// the GUI thread (Task E5 fills it; until then every request fails at once).
class ThumbnailProvider : public QQuickAsyncImageProvider
{
public:
    QQuickImageResponse *requestImageResponse(
        const QString &id, const QSize &requestedSize) override;
};
