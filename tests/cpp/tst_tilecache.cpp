// SPDX-License-Identifier: AGPL-3.0-or-later
#include <QtQuick/QSGTexture>

#include <algorithm>
#include <memory>

#include "test_main.h"
#include "tilecache.h"

namespace {
constexpr std::int64_t kMiB = std::int64_t(1) << 20;

// A texture with no GPU object that counts its destructor calls.
class FakeTexture : public QSGTexture
{
public:
    explicit FakeTexture(int *destroyed)
        : m_destroyed(destroyed)
    {
    }
    ~FakeTexture() override
    {
        ++*m_destroyed;
    }
    FakeTexture(const FakeTexture &) = delete;
    FakeTexture &operator=(const FakeTexture &) = delete;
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

private:
    int *m_destroyed;
};

TileId tile(std::uint16_t tx, std::uint32_t page = 0, std::int8_t level = 0)
{
    return TileId{7, page, level, tx, 0};
}
} // namespace

class TestTileCache : public QObject
{
    Q_OBJECT

private slots:
    void eviction_drops_the_least_recently_used_unpinned_tile()
    {
        int destroyed = 0;
        TileCache cache(3 * kMiB);
        for (std::uint16_t tx = 0; tx < 4; ++tx) {
            cache.insert(tile(tx), std::make_unique<FakeTexture>(&destroyed), kMiB);
        }
        QCOMPARE(cache.size(), 4);
        QCOMPARE(cache.weight(), 4 * kMiB);
        QVERIFY(cache.find(tile(0)) != nullptr);
        cache.beginFrame();
        cache.evict();
        QCOMPARE(cache.size(), 3);
        QCOMPARE(cache.weight(), 3 * kMiB);
        QCOMPARE(destroyed, 1);
        QVERIFY(cache.find(tile(1)) == nullptr); // the least recently used one went
        QVERIFY(cache.find(tile(0)) != nullptr);
        QVERIFY(cache.find(tile(2)) != nullptr);
        QVERIFY(cache.find(tile(3)) != nullptr);
    }

    void pinned_tiles_survive_over_budget()
    {
        int destroyed = 0;
        TileCache cache(2 * kMiB);
        for (std::uint16_t tx = 0; tx < 4; ++tx) {
            cache.insert(tile(tx), std::make_unique<FakeTexture>(&destroyed), kMiB);
        }
        // Inserted this frame: all four are in use, so none goes, whatever the budget.
        cache.evict();
        QCOMPARE(cache.size(), 4);
        QCOMPARE(destroyed, 0);
        cache.beginFrame();
        QVERIFY(cache.find(tile(3)) != nullptr);
        QVERIFY(cache.find(tile(0)) != nullptr);
        QVERIFY(cache.find(tile(1)) != nullptr);
        cache.evict();
        QCOMPARE(cache.size(), 3); // only the unpinned tile 2 could go
        QCOMPARE(destroyed, 1);
        QVERIFY(cache.find(tile(2)) == nullptr);
        // A replaced texture is deleted and its weight replaced.
        cache.insert(tile(0), std::make_unique<FakeTexture>(&destroyed), 2 * kMiB);
        QCOMPARE(destroyed, 2);
        QCOMPARE(cache.size(), 3);
        QCOMPARE(cache.weight(), 4 * kMiB);
    }

    void set_budget_halves_and_evicts()
    {
        int destroyed = 0;
        TileCache cache(4 * kMiB);
        QCOMPARE(cache.budget(), 4 * kMiB);
        for (std::uint16_t tx = 0; tx < 4; ++tx) {
            cache.insert(tile(tx), std::make_unique<FakeTexture>(&destroyed), kMiB);
        }
        cache.beginFrame();
        cache.setBudget(cache.budget() / 2);
        QCOMPARE(cache.budget(), 2 * kMiB);
        QCOMPARE(cache.size(), 2);
        QCOMPARE(cache.weight(), 2 * kMiB);
        QCOMPARE(destroyed, 2);
        QVERIFY(cache.find(tile(3)) != nullptr); // the most recent ones stay
        QVERIFY(cache.find(tile(2)) != nullptr);
    }

    void clear_deletes_every_texture()
    {
        int destroyed = 0;
        TileCache cache;
        QCOMPARE(cache.budget(), TileCache::kDefaultBudget);
        for (std::uint16_t tx = 0; tx < 5; ++tx) {
            cache.insert(tile(tx), std::make_unique<FakeTexture>(&destroyed), kMiB);
        }
        cache.clear();
        QCOMPARE(destroyed, 5);
        QCOMPARE(cache.size(), 0);
        QCOMPARE(cache.weight(), 0);
        QVERIFY(cache.find(tile(0)) == nullptr);
        {
            TileCache scoped;
            scoped.insert(tile(0), std::make_unique<FakeTexture>(&destroyed), kMiB);
        }
        QCOMPARE(destroyed, 6); // and so does the destructor
    }

    void ids_for_lists_one_page_and_level()
    {
        int destroyed = 0;
        TileCache cache;
        cache.insert(tile(0, 1, 0), std::make_unique<FakeTexture>(&destroyed), kMiB);
        cache.insert(tile(1, 1, 0), std::make_unique<FakeTexture>(&destroyed), kMiB);
        cache.insert(tile(0, 1, 2), std::make_unique<FakeTexture>(&destroyed), kMiB);
        cache.insert(tile(0, 2, 0), std::make_unique<FakeTexture>(&destroyed), kMiB);
        cache.insert(TileId{8, 1, 0, 5, 0}, std::make_unique<FakeTexture>(&destroyed), kMiB);
        QList<TileId> ids = cache.idsFor(7, 1, 0);
        std::sort(
            ids.begin(), ids.end(), [](const TileId &a, const TileId &b) { return a.tx < b.tx; });
        QCOMPARE(ids.size(), 2);
        QVERIFY(ids.at(0) == tile(0, 1, 0));
        QVERIFY(ids.at(1) == tile(1, 1, 0));
        QCOMPARE(cache.idsFor(7, 1, 2).size(), 1);
        QVERIFY(cache.idsFor(7, 3, 0).isEmpty());
    }
};

PAPERLINE_TEST_MAIN(TestTileCache)
#include "tst_tilecache.moc"
