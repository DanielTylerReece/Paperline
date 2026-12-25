// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QMutex>
#include <QtCore/QSize>
#include <QtCore/QString>
#include <QtGui/QImage>
#include <QtQuick/QQuickAsyncImageProvider>

#include <memory>

class ThumbResponse;

// Serves image://thumb/<docId>/<pageId|cover>/<width>[/<rev>] (Task E5; CA29, CA57): asks Rust
// (pl_bridge thumbs.rs), which draws on the background pool and completes the response from that
// worker thread. The width is one of 128, 256 or 512 (the requested size's bucket when the
// engine gives one); the optional revision only makes a re-requested thumbnail a new URL.
class ThumbnailProvider : public QQuickAsyncImageProvider
{
public:
    QQuickImageResponse *requestImageResponse(
        const QString &id, const QSize &requestedSize) override;

    // The thumbnail width for `width` pixels: 128, 256 or 512
    // (pl_logic::logic::thumbs::width_bucket).
    static int bucket(int width);
};

// Shared between a response and the Rust sink: the sink may outlive the response (cancel, delete).
struct ThumbState
{
    QMutex mutex;
    ThumbResponse *response = nullptr; // cleared by ~ThumbResponse under the mutex
    QImage image;
    QString error;
    bool finishedPosted = false; // finished() is posted at most once
};

// One thumbnail request. Qt's pixmap reader constructs it on its own thread (through
// ThumbnailProvider::requestImageResponse) and deletes it once it handles finished(). A response
// still alive when the thread it was constructed on finishes deletes itself then (G101), so nothing
// may own one past the end of that thread.
class ThumbResponse : public QQuickImageResponse
{
    Q_OBJECT

public:
    explicit ThumbResponse(std::shared_ptr<ThumbState> state);
    ~ThumbResponse() override;
    QQuickTextureFactory *textureFactory() const override;
    QString errorString() const override;
    void cancel() override;

private:
    std::shared_ptr<ThumbState> m_state;
};
