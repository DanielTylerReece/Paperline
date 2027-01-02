// SPDX-License-Identifier: AGPL-3.0-or-later
#pragma once

#include <cstdint>

// The seam documents that more than one C++ test opens with seam_session. seam_library(9, 1, 1,
// ...) makes them, whatever its other arguments; crates/pl_bridge/src/canvas.rs pins the ids
// (the_cpp_canvas_tests_name_the_seam_documents).

// The notebook.
inline constexpr const char *kSeamNotebook9 = "e58df79a-c22c-428e-96e6-cb5b24d76a2d";
// The PDF: three pages (612 x 792 pt) of "Paperline seam page <n>" (18 pt, 48 pt in, its baseline
// 72 pt below the top) and, on page 1, an https link at 100-120 pt and a page link at 140-160 pt
// below the top, 48-300 pt across.
inline constexpr const char *kSeamPdf9 = "88b38eb0-12ab-4c26-9e36-a68577a50ede";
// The image document, added by the seed bit kWithImages (crates/pl_bridge/src/app_core/seams.rs
// image_document; canvas.rs checks pl-render's raster of it): a stroke, image A (left half red,
// right half green) at x -300..300, y 400..800, a stroke, image B (top half blue, bottom half
// yellow) over A's lower right quarter at x 100..500, y 600..1000, and A again at x -500..-200,
// y 1200..1400.
inline constexpr const char *kSeamImages = "1ba70726-7053-405c-bb1d-35c0ced29b0e";
inline constexpr std::uint64_t kWithImages = std::uint64_t(1) << 63;
