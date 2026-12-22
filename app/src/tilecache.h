// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <QtCore/QHash>
#include <QtCore/QList>
#include <QtQuick/QSGTexture>

#include <cstddef>
#include <cstdint>
#include <list>
#include <memory>

// One GPU texture per (document, page, level, tx, ty) (spec §8.3: 192 MiB, LRU). Textures used in
// the current frame are pinned and never evicted; the budget halves while the window is hidden.
// PageCanvas pins the extended view of the current level, which logic::canvas::extended_tiles keeps
// within three quarters of the budget (review M6), and draws other levels only within what is
// left (review round 2, minor 5).
// Used on the render thread only (inside updatePaintNode, or while the scene graph is invalidated);
// PageCanvas::handOverGpu swaps in an empty one on the GUI thread and leaves the old one to a
// render job.
struct TileId
{
    std::uint64_t doc = 0;
    std::uint32_t page = 0;
    std::int8_t level = 0;
    std::uint16_t tx = 0;
    std::uint16_t ty = 0;
    bool operator==(const TileId &) const = default;
};
size_t qHash(const TileId &id, size_t seed = 0) noexcept;

class TileCache
{
public:
    // logic::canvas::GPU_TILE_BUDGET (crates/pl-logic/src/logic/canvas.rs).
    static constexpr std::int64_t kDefaultBudget = std::int64_t(192) * 1024 * 1024;
    explicit TileCache(std::int64_t budgetBytes = kDefaultBudget);
    ~TileCache();
    TileCache(const TileCache &) = delete;
    TileCache &operator=(const TileCache &) = delete;
    QSGTexture *find(const TileId &id); // marks it used this frame (pinned, most recent)
    std::int64_t bytesOf(const TileId &id) const; // -1 when not cached; pins nothing
    // Takes ownership; the new texture is pinned for this frame. Hands back the texture it replaces
    // when `id` was cached (else null): scene graph nodes may still point at that one, so the
    // caller keeps it until it has re-pointed or removed them (G42).
    [[nodiscard]] std::unique_ptr<QSGTexture> insert(
        const TileId &id, std::unique_ptr<QSGTexture> texture, std::int64_t bytes);
    void beginFrame(); // unpins everything
    void evict(); // drops unpinned LRU entries over budget
    void setBudget(std::int64_t bytes);
    std::int64_t budget() const;
    std::int64_t weight() const;
    std::int64_t pinnedBytes() const; // the bytes of the entries pinned this frame
    int size() const;
    void clear(); // device loss, releaseResources
    QList<TileId> idsFor(std::uint64_t doc, std::uint32_t page, std::int8_t level) const;

private:
    struct Entry
    {
        TileId id;
        std::unique_ptr<QSGTexture> texture;
        std::int64_t bytes = 0;
        bool pinned = false;
    };
    std::list<Entry> m_lru; // front = most recent
    QHash<TileId, std::list<Entry>::iterator> m_index;
    std::int64_t m_budget;
    std::int64_t m_weight = 0;
};
