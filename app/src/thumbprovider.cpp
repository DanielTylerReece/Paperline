// SPDX-License-Identifier: AGPL-3.0-or-later
#include "thumbprovider.h"

#include <QtCore/QMetaObject>

namespace {
// A response that fails at once (Task E5 replaces it).
class FailedResponse : public QQuickImageResponse
{
public:
    FailedResponse()
    {
        // Queued: the engine connects to `finished` only after requestImageResponse returns.
        QMetaObject::invokeMethod(this, &QQuickImageResponse::finished, Qt::QueuedConnection);
    }

    QQuickTextureFactory *textureFactory() const override
    {
        return nullptr;
    }

    QString errorString() const override
    {
        return QStringLiteral("thumbnails arrive with Task E5");
    }
};
} // namespace

QQuickImageResponse *ThumbnailProvider::requestImageResponse(
    const QString &id, const QSize &requestedSize)
{
    Q_UNUSED(id);
    Q_UNUSED(requestedSize);
    return new FailedResponse;
}
