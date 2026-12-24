// SPDX-License-Identifier: AGPL-3.0-or-later
#include "thumbprovider.h"

#include <QtCore/QMetaObject>
#include <QtCore/QMutexLocker>
#include <QtCore/QStringList>
#include <QtCore/QThread>
#include <QtQuick/QQuickTextureFactory>

#include <cstring>

#include "paperline/thumb_sink.h"
#include "perfmarks.h"
#include "pl_bridge/src/thumbs.cxxqt.h"

namespace {
// The largest thumbnail side Rust draws is 512 wide; a page's height follows its aspect. Anything
// wildly larger is not a thumbnail and is refused before allocating.
constexpr std::uint32_t kMaxSide = 16384;

// Posts `finished` once (queued: the engine connects to it only after requestImageResponse
// returns). The caller holds state.mutex. Every path that finishes a response (image, error,
// cancel) comes here once, so the performance marks count one finish per request (Task F2a).
// The count is posted after `finished`; Qt's pixmap reader handles `finished` on its own thread,
// so thumbs_drawn can land up to about two frames before the thumbnail shows (F2a review).
void postFinishedLocked(ThumbState &state)
{
    if (state.finishedPosted) {
        return;
    }
    state.finishedPosted = true;
    if (state.response != nullptr) {
        QMetaObject::invokeMethod(
            state.response, &QQuickImageResponse::finished, Qt::QueuedConnection);
    }
    paperline::PerfMarks::thumbFinished();
}

// The Rust side's view of one response: completed once, from a worker thread or at once.
class Sink final : public paperline::ThumbSink
{
public:
    explicit Sink(std::shared_ptr<ThumbState> state)
        : m_state(std::move(state))
    {
    }

    void deliver(std::uint32_t width, std::uint32_t height,
        rust::Slice<const std::uint8_t> rgba) const override
    {
        QImage image;
        QString error;
        const std::size_t expected = std::size_t(width) * std::size_t(height) * 4;
        if (width == 0 || height == 0 || width > kMaxSide || height > kMaxSide
            || rgba.size() != expected) {
            error = QStringLiteral("bad thumbnail size");
        } else {
            image = QImage(int(width), int(height), QImage::Format_RGBA8888);
            if (image.isNull()) {
                error = QStringLiteral("out of memory");
            } else {
                const std::size_t row = std::size_t(width) * 4;
                for (std::uint32_t y = 0; y < height; ++y) {
                    std::memcpy(image.scanLine(int(y)), rgba.data() + y * row, row);
                }
            }
        }
        QMutexLocker lock(&m_state->mutex);
        if (m_state->finishedPosted) {
            return;
        }
        m_state->image = std::move(image);
        m_state->error = std::move(error);
        postFinishedLocked(*m_state);
    }

    void fail(rust::Str reason) const override
    {
        const QString error = QString::fromUtf8(reason.data(), qsizetype(reason.size()));
        QMutexLocker lock(&m_state->mutex);
        if (m_state->finishedPosted) {
            return;
        }
        m_state->error = error.isEmpty() ? QStringLiteral("no thumbnail") : error;
        postFinishedLocked(*m_state);
    }

    // Nobody wants the image any more: the engine cancelled or deleted the response, or it already
    // finished.
    bool cancelled() const override
    {
        QMutexLocker lock(&m_state->mutex);
        return m_state->finishedPosted || m_state->response == nullptr;
    }

private:
    std::shared_ptr<ThumbState> m_state;
};
} // namespace

int ThumbnailProvider::bucket(int width)
{
    if (width <= 128) {
        return 128;
    }
    if (width <= 256) {
        return 256;
    }
    return 512;
}

QQuickImageResponse *ThumbnailProvider::requestImageResponse(
    const QString &id, const QSize &requestedSize)
{
    paperline::PerfMarks::thumbRequested();
    QString request = id;
    std::uint32_t width = 0;
    if (requestedSize.width() > 0) {
        width = std::uint32_t(bucket(requestedSize.width()));
        QStringList parts = id.split(QLatin1Char('/'));
        if (parts.size() >= 3) {
            parts[2] = QString::number(width);
            request = parts.join(QLatin1Char('/'));
        }
    }
    auto state = std::make_shared<ThumbState>();
    auto *response = new ThumbResponse(state);
    const QByteArray utf8 = request.toUtf8();
    paperline::bridge::thumb_request(rust::Str(utf8.constData(), std::size_t(utf8.size())), width,
        std::make_shared<Sink>(state));
    return response;
}

ThumbResponse::ThumbResponse(std::shared_ptr<ThumbState> state)
    : m_state(std::move(state))
{
    {
        QMutexLocker lock(&m_state->mutex);
        m_state->response = this;
    }
    // Qt's pixmap reader deletes a response only when it handles finished() on its own thread
    // (this one), and when its engine goes it ends that thread without waiting for the responses
    // in flight: a cancel handled in the last pass leaves the finished() that cancel() posts
    // unhandled, and a cancel never handled leaves the response waiting. Such a response stayed for
    // good, and kept the provider (the reader ties the provider's life to the response's
    // destroyed()), so it deletes itself as its thread ends (G101): a thread emits finished, then
    // handles its deferred deletes. Deleted earlier, it is disconnected.
    connect(QThread::currentThread(), &QThread::finished, this, &QObject::deleteLater,
        Qt::DirectConnection);
}

ThumbResponse::~ThumbResponse()
{
    QMutexLocker lock(&m_state->mutex);
    m_state->response = nullptr;
    // Deleted before it finished (the engine going away): it counts as finished for the
    // performance marks, and a late delivery is dropped as it would be after a cancel.
    if (!m_state->finishedPosted) {
        m_state->finishedPosted = true;
        paperline::PerfMarks::thumbFinished();
    }
}

QQuickTextureFactory *ThumbResponse::textureFactory() const
{
    QMutexLocker lock(&m_state->mutex);
    if (m_state->image.isNull()) {
        return nullptr;
    }
    return QQuickTextureFactory::textureFactoryForImage(m_state->image);
}

QString ThumbResponse::errorString() const
{
    QMutexLocker lock(&m_state->mutex);
    return m_state->error;
}

void ThumbResponse::cancel()
{
    // The engine no longer needs the image, but it still waits for finished() to delete the
    // response (QQuickImageResponse::cancel). The sink keeps only the shared state, never this
    // object, so finishing now is safe; a late delivery is then dropped.
    QMutexLocker lock(&m_state->mutex);
    if (m_state->error.isEmpty() && m_state->image.isNull()) {
        m_state->error = QStringLiteral("cancelled");
    }
    postFinishedLocked(*m_state);
}
