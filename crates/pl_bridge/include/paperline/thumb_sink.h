// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include "rust/cxx.h"

#include <cstdint>

namespace paperline {
// Receives one thumbnail from Rust on a worker thread (Task E5). ThumbnailProvider's response
// object implements it; all three calls are thread-safe and each sink is completed exactly once.
class ThumbSink
{
public:
    virtual ~ThumbSink() = default;
    virtual void deliver(
        std::uint32_t width, std::uint32_t height, rust::Slice<const std::uint8_t> rgba) const = 0;
    virtual void fail(rust::Str reason) const = 0;
    // True once nobody wants the thumbnail any more (the engine cancelled or deleted the response,
    // or it already finished): Rust then skips drawing it (E5 fix round 1).
    virtual bool cancelled() const = 0;
};
} // namespace paperline
