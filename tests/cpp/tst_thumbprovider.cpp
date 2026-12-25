// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtCore/QMutexLocker>
#include <QtCore/QScopeGuard>
#include <QtCore/QSemaphore>
#include <QtCore/QThread>
#include <QtQml/QQmlComponent>
#include <QtQml/QQmlEngine>
#include <QtQuick/QQuickImageProvider>
#include <QtQuick/QQuickTextureFactory>
#include <QtTest/QAbstractItemModelTester>
#include <QtTest/QSignalSpy>

#include <atomic>
#include <memory>
#include <vector>

#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "thumbprovider.h"

namespace {
// What a PendingProvider handed out, and whether it was deleted; outlives the provider.
struct PendingLedger
{
    QMutex mutex;
    std::vector<std::shared_ptr<ThumbState>> states;
    std::atomic<bool> providerDeleted{false};

    std::shared_ptr<ThumbState> first()
    {
        QMutexLocker lock(&mutex);
        return states.empty() ? nullptr : states.front();
    }
};

// Hands Qt's pixmap reader real ThumbResponses that never finish by themselves, as if Rust were
// still drawing them (G101).
class PendingProvider final : public QQuickAsyncImageProvider
{
public:
    explicit PendingProvider(std::shared_ptr<PendingLedger> ledger)
        : m_ledger(std::move(ledger))
    {
    }
    ~PendingProvider() override
    {
        m_ledger->providerDeleted = true;
    }
    PendingProvider(const PendingProvider &) = delete;
    PendingProvider &operator=(const PendingProvider &) = delete;

    QQuickImageResponse *requestImageResponse(const QString &, const QSize &) override
    {
        auto state = std::make_shared<ThumbState>();
        auto *response = new ThumbResponse(state);
        QMutexLocker lock(&m_ledger->mutex);
        m_ledger->states.push_back(std::move(state));
        return response;
    }

private:
    std::shared_ptr<PendingLedger> m_ledger;
};

// The response that `state` belongs to while it lives, else null (read under the state's lock).
ThumbResponse *liveResponse(ThumbState &state)
{
    QMutexLocker lock(&state.mutex);
    return state.response;
}

// An engine with a PendingProvider and an Image whose request the pixmap reader has taken.
struct PendingImage
{
    std::shared_ptr<PendingLedger> ledger = std::make_shared<PendingLedger>();
    QQmlEngine *engine = nullptr;
    std::unique_ptr<QQmlComponent> component;
    std::unique_ptr<QObject> image;

    PendingImage() = default;
    // A test that returns early leaves nothing behind: the image, its component, then the engine
    // (the supported order).
    ~PendingImage()
    {
        image.reset();
        component.reset();
        delete engine;
    }
    PendingImage(const PendingImage &) = delete;
    PendingImage &operator=(const PendingImage &) = delete;

    bool start()
    {
        engine = new QQmlEngine;
        engine->addImageProvider(QStringLiteral("pending"), new PendingProvider(ledger));
        component = std::make_unique<QQmlComponent>(engine);
        component->setData(
            "import QtQuick\nImage { asynchronous: true; source: \"image://pending/a\" }", QUrl());
        image.reset(component->create());
        if (!image) {
            qWarning("%s", qPrintable(component->errorString()));
            return false;
        }
        return QTest::qWaitFor([this] { return ledger->first() != nullptr; }, 10000);
    }
};
} // namespace

// ThumbnailProvider against the seam library: real CPU renders, offscreen is fine (no scene graph).
// The seam library of seed 7 (pl_format::fixtures::library: 3 notebooks, 1 PDF, 1 folder) holds 3
// rows at its root (the folder, a notebook and the PDF); the generator puts the other two notebooks
// in the folder.
class TestThumbProvider : public QObject
{
    Q_OBJECT

    static QImage request(ThumbnailProvider &provider, const QString &id, QSize size = {})
    {
        std::unique_ptr<QQuickImageResponse> response(provider.requestImageResponse(id, size));
        QSignalSpy finished(response.get(), &QQuickImageResponse::finished);
        if (!finished.wait(10000) && finished.isEmpty()) {
            return {};
        }
        std::unique_ptr<QQuickTextureFactory> factory(response->textureFactory());
        return factory ? factory->image() : QImage();
    }

    QString firstNotebookId() const
    {
        auto *model = paperline::bridge::LibraryModelBase::instance();
        for (int row = 0; row < model->rowCount({}); ++row) {
            const QModelIndex i = model->index(row, 0, {});
            if (model->data(i, Qt::UserRole + 3).toString() == QLatin1String("notebook")) {
                return model->data(i, Qt::UserRole + 1).toString();
            }
        }
        return {};
    }

private slots:
    void initTestCase()
    {
        QVERIFY(paperline::bridge::seam_library(7, 3, 1, 0, 1));
        QTRY_VERIFY_WITH_TIMEOUT(
            paperline::bridge::LibraryModelBase::instance()->rowCount({}) >= 3, 10000);
    }

    void a_notebook_cover_renders_at_the_bucket_width_with_ink()
    {
        ThumbnailProvider provider;
        const QString doc = firstNotebookId();
        QVERIFY(!doc.isEmpty());
        const QImage image = request(provider, doc + QStringLiteral("/cover/256"));
        QCOMPARE(image.width(), 256);
        QVERIFY(image.height() > 256); // portrait page
        int dark = 0;
        for (int y = 0; y < image.height(); y += 4) {
            for (int x = 0; x < image.width(); x += 4) {
                dark += qGray(image.pixel(x, y)) < 128 ? 1 : 0;
            }
        }
        QVERIFY2(dark > 0, "the fixture's strokes appear");
    }

    void the_requested_size_picks_the_bucket()
    {
        ThumbnailProvider provider;
        QCOMPARE(request(provider, firstNotebookId() + QStringLiteral("/cover/512"), QSize(100, 0))
                     .width(),
            128);
    }

    void a_revision_segment_is_accepted()
    {
        ThumbnailProvider provider;
        // Step 4 item 9: a re-requested thumbnail carries /<rev>; it renders like the plain id.
        QCOMPARE(
            request(provider, firstNotebookId() + QStringLiteral("/cover/256/3")).width(), 256);
    }

    void a_bad_id_fails_without_an_image()
    {
        ThumbnailProvider provider;
        std::unique_ptr<QQuickImageResponse> response(
            provider.requestImageResponse(QStringLiteral("../etc/passwd"), {}));
        QSignalSpy finished(response.get(), &QQuickImageResponse::finished);
        QVERIFY(finished.wait(5000) || !finished.isEmpty());
        QVERIFY(!response->errorString().isEmpty());
    }

    void a_cancelled_request_never_crashes()
    {
        ThumbnailProvider provider;
        for (int i = 0; i < 20; ++i) {
            std::unique_ptr<QQuickImageResponse> response(provider.requestImageResponse(
                firstNotebookId() + QStringLiteral("/cover/128"), {}));
            response->cancel();
        }
        QTest::qWait(500); // late deliveries arrive after the responses are gone
    }

    // G101, the order tst_qml met in CI: QuickTest deletes a test's window, which cancels its
    // images still loading, and then at once its engine. Qt's pixmap reader deletes a response only
    // when it handles finished() on its own thread, and the engine ends that thread without waiting
    // for the responses in flight. Here the reader thread is busy (held in an event of its own)
    // while the image and the engine go: Qt 6.12.1 ended its loop without handling the image's
    // cancel at all, so the response stayed, and so did the provider (the reader ties the
    // provider's life to the response's destroyed()). The engine's teardown waits for the reader
    // thread; the hold ends by its timeout.
    void a_response_whose_image_and_engine_go_together_is_deleted_with_its_provider()
    {
        PendingImage p;
        QVERIFY(p.start());
        const auto state = p.ledger->first();
        QThread *reader = nullptr;
        {
            QMutexLocker lock(&state->mutex);
            QVERIFY(state->response != nullptr);
            reader = state->response->thread();
        }
        QVERIFY(reader != QThread::currentThread());
        auto holding = std::make_shared<QSemaphore>();
        auto never = std::make_shared<QSemaphore>();
        auto *hold = new QObject;
        hold->moveToThread(reader);
        QMetaObject::invokeMethod(
            hold,
            [hold, holding, never] {
                holding->release();
                never->tryAcquire(1, 2000);
                hold->deleteLater();
            },
            Qt::QueuedConnection);
        QVERIFY(holding->tryAcquire(1, 10000));
        p.image.reset(); // cancels the request
        p.component.reset();
        delete p.engine; // ends the reader thread
        p.engine = nullptr;
        // Only now: before, the reader still held the response.
        const auto leftover = qScopeGuard([&state] { delete liveResponse(*state); });
        QVERIFY2(liveResponse(*state) == nullptr, "the response outlived its engine");
        QVERIFY2(p.ledger->providerDeleted, "the provider outlived its engine");
    }

    // G101: a response still loading when its engine goes (its Image outlives the engine). Qt
    // 6.12.1's reader cancels it as its thread ends and never handles the finished() that cancel()
    // posts, so the response stayed, with the provider. It is deleted once: the reader deletes its
    // own job then, not the response (a second delete would fail under ASan).
    void a_response_still_loading_when_its_engine_goes_is_deleted_with_its_provider()
    {
        PendingImage p;
        QVERIFY(p.start());
        const auto state = p.ledger->first();
        p.component.reset();
        delete p.engine; // ends the reader thread
        p.engine = nullptr;
        // Qt 6.12.1 leaves the Image pointing at the reader's cancelled job, which waits for the
        // GUI thread's deferred deletes: the Image goes before anything runs the GUI loop.
        p.image.reset();
        const auto leftover = qScopeGuard([&state] { delete liveResponse(*state); });
        QVERIFY2(liveResponse(*state) == nullptr, "the response outlived its engine");
        QVERIFY2(p.ledger->providerDeleted, "the provider outlived its engine");
    }

    // The row signals of a diff with several ranges keep the model consistent at every step
    // (QAbstractItemModelTester checks counts and the rows around each change; E5 fix round 1, M6).
    void the_model_stays_consistent_through_multi_op_diffs()
    {
        auto *model = paperline::bridge::LibraryModelBase::instance();
        QAbstractItemModelTester tester(
            model, QAbstractItemModelTester::FailureReportingMode::QtTest);
        QSignalSpy removed(model, &QAbstractItemModel::rowsRemoved);
        QSignalSpy inserted(model, &QAbstractItemModel::rowsInserted);
        QSignalSpy reset(model, &QAbstractItemModel::modelReset);
        // The root of seed 7: the folder, a notebook, the PDF (folders first, then newest first).
        QCOMPARE(model->rowCount({}), 3);
        QString folder;
        for (int row = 0; row < model->rowCount({}); ++row) {
            const QModelIndex i = model->index(row, 0, {});
            if (model->data(i, Qt::UserRole + 3).toString() == QLatin1String("folder")) {
                folder = model->data(i, Qt::UserRole + 1).toString();
            }
        }
        QVERIFY(!folder.isEmpty());
        // Two removal ranges (rows 2 and 0), then two insertion ranges back.
        QVERIFY(model->setProperty("filter", QStringLiteral("notebooks")));
        QTRY_COMPARE_WITH_TIMEOUT(model->rowCount({}), 1, 10000);
        QCOMPARE(removed.count(), 2);
        QVERIFY(model->setProperty("filter", QStringLiteral("all")));
        QTRY_COMPARE_WITH_TIMEOUT(model->rowCount({}), 3, 10000);
        QCOMPARE(inserted.count(), 2);
        // Into the folder (its two notebooks): one removal and one insertion in one diff.
        QVERIFY(QMetaObject::invokeMethod(model, "openFolder", Q_ARG(QString, folder)));
        QTRY_COMPARE_WITH_TIMEOUT(model->rowCount({}), 2, 10000);
        QCOMPARE(removed.count(), 3);
        QCOMPARE(inserted.count(), 3);
        QVERIFY(QMetaObject::invokeMethod(model, "openFolder", Q_ARG(QString, QString())));
        QTRY_COMPARE_WITH_TIMEOUT(model->rowCount({}), 3, 10000);
        QCOMPARE(reset.count(), 0);
    }
};

PAPERLINE_TEST_MAIN(TestThumbProvider)
#include "tst_thumbprovider.moc"
