// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QQuickImageProvider>
#include <QtQuick/QQuickTextureFactory>

#include <memory>

#include "test_main.h"
#include "thumbprovider.h"

// One QBENCHMARK slot per public method of ThumbnailProvider and ThumbResponse (index
// "Benchmarks"), each asserting its result. The provider is measured on its immediate failure path
// (a bad id), so the bench covers the C++ side only, not a render; the response methods run on a
// pre-filled state.
class BenchThumbProvider : public QObject
{
    Q_OBJECT

    static std::shared_ptr<ThumbState> filled()
    {
        auto state = std::make_shared<ThumbState>();
        state->image = QImage(128, 170, QImage::Format_RGBA8888);
        state->image.fill(Qt::white);
        state->error = QString();
        return state;
    }

private slots:
    void requestImageResponse()
    {
        ThumbnailProvider provider;
        QQuickImageResponse *response = nullptr;
        QBENCHMARK {
            delete response;
            response = provider.requestImageResponse(QStringLiteral("../bad"), QSize());
        }
        QVERIFY(response != nullptr);
        QCOMPARE(response->errorString(), QStringLiteral("bad thumbnail id"));
        delete response;
    }

    void bucket()
    {
        int width = 0;
        QBENCHMARK {
            width = ThumbnailProvider::bucket(300);
        }
        QCOMPARE(width, 512);
    }

    void textureFactory()
    {
        ThumbResponse response(filled());
        QQuickTextureFactory *factory = nullptr;
        QBENCHMARK {
            delete factory;
            factory = response.textureFactory();
        }
        QVERIFY(factory != nullptr);
        QCOMPARE(factory->image().width(), 128);
        delete factory;
    }

    void errorString()
    {
        auto state = filled();
        state->error = QStringLiteral("not downloaded");
        ThumbResponse response(state);
        QString error;
        QBENCHMARK {
            error = response.errorString();
        }
        QCOMPARE(error, QStringLiteral("not downloaded"));
    }

    void cancel()
    {
        auto state = std::make_shared<ThumbState>();
        ThumbResponse response(state);
        QBENCHMARK {
            response.cancel();
        }
        QMutexLocker lock(&state->mutex);
        QVERIFY(state->finishedPosted);
        QCOMPARE(state->error, QStringLiteral("cancelled"));
    }

    // E17: a response registers itself on its state and its destruction unregisters it.
    void ThumbResponse_construct()
    {
        auto state = filled();
        bool registered = true;
        QBENCHMARK {
            ThumbResponse response(state);
            QMutexLocker lock(&state->mutex);
            registered = registered && state->response == &response;
        }
        QVERIFY(registered);
        QMutexLocker lock(&state->mutex);
        QVERIFY(state->response == nullptr);
    }
};

PAPERLINE_TEST_MAIN(BenchThumbProvider)
#include "tst_thumbprovider_bench.moc"
