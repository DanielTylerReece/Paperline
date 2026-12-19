// SPDX-License-Identifier: AGPL-3.0-or-later
#include "tilecache.h"

#include <QtCore/QHashFunctions>

#include <algorithm>
#include <utility>

size_t qHash(const TileId &id, size_t seed) noexcept
{
    return qHashMulti(seed, id.doc, id.page, id.level, id.tx, id.ty);
}

TileCache::TileCache(std::int64_t budgetBytes)
    : m_budget(budgetBytes)
{
}

TileCache::~TileCache() = default;

QSGTexture *TileCache::find(const TileId &id)
{
    const auto it = m_index.constFind(id);
    if (it == m_index.cend()) {
        return nullptr;
    }
    const auto entry = it.value();
    entry->pinned = true;
    m_lru.splice(m_lru.begin(), m_lru, entry); // iterators stay valid
    return entry->texture.get();
}

std::int64_t TileCache::bytesOf(const TileId &id) const
{
    const auto it = m_index.constFind(id);
    return it == m_index.cend() ? -1 : it.value()->bytes;
}

std::unique_ptr<QSGTexture> TileCache::insert(
    const TileId &id, std::unique_ptr<QSGTexture> texture, std::int64_t bytes)
{
    if (!texture) {
        return nullptr;
    }
    bytes = std::max<std::int64_t>(bytes, 0);
    const auto it = m_index.constFind(id);
    if (it != m_index.cend()) {
        const auto entry = it.value();
        m_weight -= entry->bytes;
        std::unique_ptr<QSGTexture> replaced = std::exchange(entry->texture, std::move(texture));
        entry->bytes = bytes;
        entry->pinned = true;
        m_weight += bytes;
        m_lru.splice(m_lru.begin(), m_lru, entry);
        return replaced;
    }
    m_lru.push_front(Entry{id, std::move(texture), bytes, true});
    m_index.insert(id, m_lru.begin());
    m_weight += bytes;
    return nullptr;
}

void TileCache::beginFrame()
{
    for (Entry &entry : m_lru) {
        entry.pinned = false;
    }
}

void TileCache::evict()
{
    // From the least recently used end; pinned entries (used this frame) stay whatever the weight.
    auto it = m_lru.end();
    while (m_weight > m_budget && it != m_lru.begin()) {
        --it;
        if (it->pinned) {
            continue;
        }
        m_weight -= it->bytes;
        m_index.remove(it->id);
        it = m_lru.erase(it); // deletes the texture; `it` is the entry after it
    }
}

void TileCache::setBudget(std::int64_t bytes)
{
    m_budget = std::max<std::int64_t>(bytes, 0);
    evict();
}

std::int64_t TileCache::budget() const
{
    return m_budget;
}

std::int64_t TileCache::weight() const
{
    return m_weight;
}

std::int64_t TileCache::pinnedBytes() const
{
    std::int64_t bytes = 0;
    for (const Entry &entry : m_lru) {
        bytes += entry.pinned ? entry.bytes : 0;
    }
    return bytes;
}

int TileCache::size() const
{
    return int(m_index.size());
}

void TileCache::clear()
{
    m_index.clear();
    m_lru.clear();
    m_weight = 0;
}

QList<TileId> TileCache::idsFor(std::uint64_t doc, std::uint32_t page, std::int8_t level) const
{
    QList<TileId> ids;
    for (const Entry &entry : m_lru) {
        if (entry.id.doc == doc && entry.id.page == page && entry.id.level == level) {
            ids.append(entry.id);
        }
    }
    return ids;
}
