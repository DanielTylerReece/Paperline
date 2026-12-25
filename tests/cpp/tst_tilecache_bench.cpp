// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGTexture>

#include <memory>

#include "test_main.h"
#include "tilecache.h"

// One QBENCHMARK slot per public method of TileCache (and qHash(TileId)), each asserting its result
// (M0 N5).
namespace {
constexpr std::int64_t kTile = std::int64_t(512) * 512 * 4;

class FakeTexture : public QSGTexture
{
public:
    qint64 comparisonKey() const override
    {
        return qint64(reinterpret_cast<quintptr>(this));
    }
    QSize textureSize() const override
    {
        return {512, 512};
    }
    bool hasAlphaChannel() const override
    {
        return true;
    }
    bool hasMipmaps() const override
    {
        return false;
    }
};

TileId tile(int k)
{
    return TileId{1, std::uint32_t(k / 64), 0, std::uint16_t(k % 8), std::uint16_t((k / 8) % 8)};
}

// A cache holding `n` tiles of one page each.
std::unique_ptr<TileCache> filled(int n, std::int64_t budget = TileCache::kDefaultBudget)
{
    auto cache = std::make_unique<TileCache>(budget);
    for (int k = 0; k < n; ++k) {
        const auto replaced = cache->insert(tile(k), std::make_unique<FakeTexture>(), kTile);
        Q_ASSERT(replaced == nullptr);
    }
    return cache;
}
} // namespace

class BenchTileCache : public QObject
{
    Q_OBJECT

private slots:
    void bench_constructor()
    {
        std::int64_t budget = 0;
        QBENCHMARK {
            TileCache cache;
            budget = cache.budget();
        }
        QCOMPARE(budget, TileCache::kDefaultBudget);
    }

    void bench_qHash()
    {
        const TileId id = tile(77);
        size_t h = 0;
        QBENCHMARK {
            h = qHash(id);
        }
        QCOMPARE(h, qHash(id));
        QVERIFY(qHash(id) != qHash(tile(78)));
    }

    void bench_find()
    {
        auto cache = filled(128);
        QSGTexture *found = nullptr;
        QBENCHMARK {
            found = cache->find(tile(64));
        }
        QVERIFY(found != nullptr);
    }

    void bench_insert()
    {
        TileCache cache;
        int k = 0;
        QBENCHMARK {
            // From the 257th on, each replaces a texture and deletes the one handed back.
            const auto replaced
                = cache.insert(tile(k % 256), std::make_unique<FakeTexture>(), kTile);
            ++k;
        }
        QVERIFY(cache.insert(tile(0), std::make_unique<FakeTexture>(), kTile) != nullptr);
        QVERIFY(cache.size() >= 1 && cache.size() <= 256);
        QCOMPARE(cache.weight(), std::int64_t(cache.size()) * kTile);
    }

    void bench_beginFrame()
    {
        auto cache = filled(128);
        QBENCHMARK {
            cache->beginFrame();
        }
        cache->setBudget(0);
        QCOMPARE(cache->size(), 0); // every tile was unpinned
    }

    void bench_evict()
    {
        // 128 tiles over a budget of 64: every round drops the 64 least recently used.
        QBENCHMARK {
            auto cache = filled(128, 64 * kTile);
            cache->beginFrame();
            cache->evict();
            QCOMPARE(cache->size(), 64);
        }
    }

    void bench_setBudget()
    {
        auto cache = filled(128);
        cache->beginFrame();
        QBENCHMARK {
            cache->setBudget(TileCache::kDefaultBudget / 2);
            cache->setBudget(TileCache::kDefaultBudget);
        }
        QCOMPARE(cache->budget(), TileCache::kDefaultBudget);
        QCOMPARE(cache->size(), 96); // the half budget (96 MiB) kept the 96 most recent 1 MiB tiles
    }

    void bench_budget()
    {
        TileCache cache(12345);
        std::int64_t budget = 0;
        QBENCHMARK {
            budget = cache.budget();
        }
        QCOMPARE(budget, 12345);
    }

    void bench_weight()
    {
        auto cache = filled(16);
        std::int64_t weight = 0;
        QBENCHMARK {
            weight = cache->weight();
        }
        QCOMPARE(weight, 16 * kTile);
    }

    void bench_bytesOf()
    {
        auto cache = filled(64);
        std::int64_t bytes = 0;
        QBENCHMARK {
            bytes = cache->bytesOf(tile(9));
        }
        QCOMPARE(bytes, kTile);
        QCOMPARE(cache->bytesOf(TileId{9, 9, 9, 9, 9}), std::int64_t(-1));
    }

    void bench_pinnedBytes()
    {
        auto cache = filled(64);
        cache->beginFrame();
        for (int k = 0; k < 16; ++k) {
            cache->find(tile(k));
        }
        std::int64_t pinned = 0;
        QBENCHMARK {
            pinned = cache->pinnedBytes();
        }
        QCOMPARE(pinned, 16 * kTile);
    }

    void bench_size()
    {
        auto cache = filled(16);
        int size = 0;
        QBENCHMARK {
            size = cache->size();
        }
        QCOMPARE(size, 16);
    }

    void bench_clear()
    {
        QBENCHMARK {
            auto cache = filled(64);
            cache->clear();
            QCOMPARE(cache->size(), 0);
        }
    }

    void bench_idsFor()
    {
        auto cache = filled(192); // three pages of 64
        QList<TileId> ids;
        QBENCHMARK {
            ids = cache->idsFor(1, 1, 0);
        }
        QCOMPARE(ids.size(), 64);
    }
};

PAPERLINE_TEST_MAIN(BenchTileCache)
#include "tst_tilecache_bench.moc"
