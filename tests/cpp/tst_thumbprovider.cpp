// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QQuickImageProvider>
#include <QtQuick/QQuickTextureFactory>
#include <QtTest/QAbstractItemModelTester>
#include <QtTest/QSignalSpy>

#include "pl_bridge/src/ffi_core.cxxqt.h"
#include "pl_bridge/src/library.cxxqt.h"
#include "test_main.h"
#include "thumbprovider.h"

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
