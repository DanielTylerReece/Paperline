// SPDX-License-Identifier: AGPL-3.0-or-later
//! Builds a [`VectorPage`] from an [`ExportPage`] (spec §8.1): paper, background, highlights,
//! typed text and the visible ink layers. Task C10a.
#![deny(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing
)]
#![cfg_attr(
    test,
    allow(
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::panic,
        clippy::indexing_slicing
    )
)]

use std::sync::Arc;

use pl_format::crdt::CrdtId;
use pl_format::rm::file::RmFile;
use pl_format::rm::scene::{ItemView, LayerView, TextAnchor};

use crate::error::RenderError;
use crate::export::{AnchorOffset, ExportPage};
use crate::geom::Background;
use crate::ink::page::{anchor_key, glyph_highlights, image_quad};
use crate::ink::{InkVertex, PAGE_INK_BUDGET};
use crate::pens::InkClass;
use crate::pens::PenRegistry;
use crate::vector::{LayerItem, LayerItems, VItem, VectorPage};

/// What one segment costs once replayed (review Minor 3): its capsule path packed into the MuPDF
/// display list (about 120-180 B: a move, two lines, four to six cubic Béziers and a close in
/// floats, plus the node) and its 28 B `Seg`.
pub(crate) const BYTES_PER_SEGMENT: u64 = 208;
/// What one capsule segment costs the mesh path within [`PAGE_INK_BUDGET`] (C6): four 32 B
/// `InkVertex`es and six `u16` indices, 140 B.
const MESH_BYTES_PER_CAPSULE: u64 = 4 * size_of::<InkVertex>() as u64 + 6 * size_of::<u16>() as u64;
/// The capsule segments the mesh path's budget holds: 179,755.
const MESH_CAPSULE_CAPACITY: u64 = PAGE_INK_BUDGET.div_ceil(MESH_BYTES_PER_CAPSULE);
/// The vector page's budget (review, fix round 2): room for every capsule segment the mesh path
/// holds, at [`BYTES_PER_SEGMENT`] each (about 35.7 MiB), so a page that draws whole on the canvas
/// draws whole in exports and thumbnails (P10's whole page is 100,000 segments). Past it the ink
/// that fits, in z-order, is drawn, the result is flagged `approximated` and a warning is logged,
/// so a hostile page cannot allocate without bound. A test ties it to the mesh path's measured
/// cost, so the two capacities cannot drift apart.
pub(crate) const VECTOR_PAGE_BUDGET: u64 = MESH_CAPSULE_CAPACITY * BYTES_PER_SEGMENT;
/// What a highlight costs: its `HighlightRect` and its rectangle path in the list.
const BYTES_PER_HIGHLIGHT: u64 = 96;
/// What an image placement costs: its `LayerItem` and its list node (the asset's bytes are the
/// caller's, shared through an `Arc`).
const BYTES_PER_IMAGE: u64 = 160;

/// What one page draws, in composition order (spec §8.1):
/// 1. white paper;
/// 2. the PDF page (`Background::Pdf` and the scene's `root_document_visible`, true without a
///    `.rm`), then the template (`Background::Template` or `page.template`, the scene's
///    `background_visible`, and not `hide_template`; the caller evaluates templates, so a page
///    whose descriptor names one but whose `template` is `None` draws none);
/// 3. the text highlights of the visible layers;
/// 4. typed text [I: its order relative to ink is unverified, spec §20 Q33];
/// 5. each visible layer: strokes, images and erasers in z-order, the erasers applied by
///    `layers::plan`.
///
/// Strokes hanging off typed text move to their anchor's layout position from `page.anchors`
/// (CR7), matched by the key the mesh path groups them by (`anchor_key`: the anchor character and
/// its x origin, so E12's offset for each `AnchoredGroup` applies to exactly that group); a
/// character with offsets for other origins only gives its line's top with this group's own
/// origin; a character the layout did not place draws at `(origin_x, 0)` [I: E12 logs it].
///
/// # Errors
///
/// `RenderError::Format` for a `.rm` that does not parse; `RenderError::MuPdf` for a page size
/// that is not finite and positive.
pub(crate) fn build(page: &ExportPage, pens: &PenRegistry) -> Result<VectorPage, RenderError> {
    build_budgeted(page, pens, VECTOR_PAGE_BUDGET)
}

/// [`build`] with a page budget of `budget` bytes.
fn build_budgeted(
    page: &ExportPage,
    pens: &PenRegistry,
    budget: u64,
) -> Result<VectorPage, RenderError> {
    let g = &page.desc.geometry;
    let positive = |v: f32| v.is_finite() && v > 0.0;
    if ![g.width_pt, g.height_pt, g.width, g.height]
        .into_iter()
        .all(positive)
        || !g.to_pdf.iter().all(|v| v.is_finite())
    {
        return Err(RenderError::MuPdf("the page has no drawable size".into()));
    }
    let file = page.rm_bytes.as_deref().map(RmFile::parse).transpose()?;
    let scene = file.as_ref().map(RmFile::scene).transpose()?;
    let root_visible = scene.as_ref().is_none_or(|s| s.root_document_visible());
    let background_visible = scene.as_ref().is_none_or(|s| s.background_visible());

    let mut items = vec![VItem::Paper];
    if let Background::Pdf { page: n, .. } = page.desc.background
        && root_visible
    {
        items.push(VItem::PdfPage { page: n });
    }
    // `Background::Template` only names the template; what is drawn is what the caller evaluated.
    if background_visible
        && !page.hide_template
        && let Some(prims) = page.template.as_ref().filter(|p| !p.is_empty())
    {
        items.push(VItem::Prims(Arc::clone(prims)));
    }

    let mut walk = Walk {
        pens,
        anchors: &page.anchors,
        images: &page.images,
        budget,
        truncated: false,
        skipped: 0,
        last_anchor: None,
    };
    let mut highlights = Vec::new();
    let mut layers = Vec::new();
    for (index, layer) in scene.iter().flat_map(|s| s.layers().iter()).enumerate() {
        if !layer.visible {
            continue;
        }
        let index = u8::try_from(index).unwrap_or(u8::MAX);
        let layer_items = walk.layer(layer, index, &mut highlights);
        if !layer_items.is_empty() {
            layers.push(VItem::Layer(LayerItems {
                index,
                items: layer_items,
            }));
        }
    }
    if !highlights.is_empty() {
        items.push(VItem::Highlights(highlights));
    }
    if !page.text.is_empty() {
        items.push(VItem::Text(page.text.clone()));
    }
    items.extend(layers);
    if walk.skipped > 0 {
        tracing::debug!(
            skipped = walk.skipped,
            "lines with no pen or no finite point, unplaceable lines and images without a usable quad or asset left out"
        );
    }
    if walk.truncated {
        tracing::warn!(
            budget = budget,
            "page ink over its memory budget; drawing what fits"
        );
    }
    Ok(VectorPage {
        size_pt: (g.width_pt, g.height_pt),
        size_units: (g.width, g.height),
        to_pt: g.to_pdf,
        items,
        truncated: walk.truncated,
    })
}

/// The key strokes hanging off typed text are grouped by (`anchor_key`).
type AnchorKey = (CrdtId, u32);

/// One walk over a page's layers.
struct Walk<'p> {
    pens: &'p PenRegistry,
    anchors: &'p [AnchorOffset],
    images: &'p [([u8; 16], Arc<[u8]>)],
    /// Bytes still allowed.
    budget: u64,
    /// Something did not fit the budget: nothing later is drawn.
    truncated: bool,
    skipped: u64,
    /// The last anchor looked up and its offset (lines of one group come together).
    last_anchor: Option<(AnchorKey, Option<[f32; 2]>)>,
}

impl Walk<'_> {
    /// A visible layer's drawable items in z-order, depth first through its groups as the mesh
    /// path walks them; its highlights go to `highlights`.
    fn layer(
        &mut self,
        layer: &LayerView<'_>,
        index: u8,
        highlights: &mut Vec<crate::ink::HighlightRect>,
    ) -> Vec<LayerItem> {
        let mut out = Vec::new();
        let mut stack = vec![layer.items.iter()];
        while let Some(top) = stack.last_mut() {
            let Some(item) = top.next() else {
                stack.pop();
                continue;
            };
            match item {
                ItemView::Group(group) => stack.push(group.items.iter()),
                ItemView::Glyph(glyph) => {
                    for rect in glyph_highlights(glyph, index, self.pens) {
                        match rect {
                            Some(rect) if self.charge(BYTES_PER_HIGHLIGHT) => highlights.push(rect),
                            Some(_) => {}
                            None => self.skipped += 1,
                        }
                    }
                }
                ItemView::Line(line) => {
                    if self.truncated {
                        continue;
                    }
                    // Charged before the segments are built, for as many as the line can make (one
                    // fewer than its points, a dot one), as the mesh path counts capsules.
                    let points = u64::try_from(line.line.points.len()).unwrap_or(u64::MAX);
                    let segments = points.saturating_sub(1).max(1);
                    if !self.charge(segments.saturating_mul(BYTES_PER_SEGMENT)) {
                        continue;
                    }
                    let Some(offset) = self.offset(line.anchor) else {
                        self.skipped += 1;
                        continue;
                    };
                    let Some(geom) = self.pens.geometry(line.line) else {
                        self.skipped += 1;
                        continue;
                    };
                    out.push(if geom.class == InkClass::Eraser {
                        LayerItem::Eraser { geom, offset }
                    } else {
                        LayerItem::Stroke { geom, offset }
                    });
                }
                ItemView::Image(item) => {
                    if self.truncated {
                        continue;
                    }
                    let Some(image) = &item.image else {
                        continue;
                    };
                    let png = self
                        .images
                        .iter()
                        .find(|(asset, _)| *asset == image.asset)
                        .map(|(_, bytes)| Arc::clone(bytes));
                    match (image_quad(image), png) {
                        (Some(quad), Some(png)) if self.charge(BYTES_PER_IMAGE) => {
                            out.push(LayerItem::Image { quad, png })
                        }
                        (Some(_), Some(_)) => {}
                        _ => self.skipped += 1,
                    }
                }
            }
        }
        out
    }

    /// Takes `bytes` from the budget; false (and nothing later drawn) when they do not fit.
    fn charge(&mut self, bytes: u64) -> bool {
        if self.truncated || bytes > self.budget {
            self.truncated = true;
            return false;
        }
        self.budget -= bytes;
        true
    }

    /// Where a line with `anchor` is drawn from: `[0, 0]` without an anchor, else the anchor's
    /// layout position (see [`build`]); `None` when that is not finite.
    fn offset(&mut self, anchor: Option<TextAnchor>) -> Option<[f32; 2]> {
        let (Some(key), Some(a)) = (anchor_key(anchor), anchor) else {
            return Some([0.0, 0.0]);
        };
        if let Some((last, offset)) = self.last_anchor
            && last == key
        {
            return offset;
        }
        let offset = anchor_offset(a, self.anchors);
        let offset = offset.filter(|o| o.iter().all(|v| v.is_finite()));
        self.last_anchor = Some((key, offset));
        offset
    }
}

/// The offset of a group anchored at `a`: the layout's entry for its key (character and x
/// origin), else the line top of any entry for its character with its own origin, else
/// `(origin_x, 0)`.
fn anchor_offset(a: TextAnchor, anchors: &[AnchorOffset]) -> Option<[f32; 2]> {
    let key = anchor_key(Some(a));
    let exact = anchors.iter().find(|o| {
        key == anchor_key(Some(TextAnchor {
            char_id: o.char_id,
            origin_x: o.x,
            origin_y: 0.0,
        }))
    });
    if let Some(o) = exact {
        return Some([o.x, o.y]);
    }
    let same_char = anchors.iter().find(|o| o.char_id == a.char_id);
    Some(match same_char {
        Some(o) => [a.origin_x, o.y],
        None => [a.origin_x, 0.0],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geom::{DocKey, NOTE_H, NOTE_W, PageDescriptor, PageGeometry, TemplateRef};
    use pl_format::fixtures;
    use pl_format::ids::{Hash, PageId};
    use pl_format::template::TemplatePrim;

    fn page(rm: Option<Vec<u8>>, background: Background) -> ExportPage {
        ExportPage {
            desc: PageDescriptor {
                doc: DocKey(1),
                page: PageId(uuid::Uuid::nil()),
                number: 1,
                geometry: PageGeometry::note(NOTE_W, NOTE_H),
                rm: None,
                template: None,
                background,
            },
            rm_bytes: rm.map(Arc::from),
            template: None,
            text: Vec::new(),
            hide_template: false,
            anchors: Vec::new(),
            images: Vec::new(),
        }
    }

    fn kinds(vp: &VectorPage) -> Vec<&'static str> {
        vp.items
            .iter()
            .map(|i| match i {
                VItem::Paper => "paper",
                VItem::PdfPage { .. } => "pdf",
                VItem::Prims(_) => "template",
                VItem::Highlights(_) => "highlights",
                VItem::Text(_) => "text",
                VItem::Layer(_) => "layer",
            })
            .collect()
    }

    fn anchored_offsets(vp: &VectorPage) -> Vec<[f32; 2]> {
        vp.items
            .iter()
            .filter_map(|i| match i {
                VItem::Layer(l) => Some(l),
                _ => None,
            })
            .flat_map(|l| l.items.iter())
            .filter_map(|i| match i {
                LayerItem::Stroke { offset, .. } if *offset != [0.0, 0.0] => Some(*offset),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn the_composition_follows_spec_8_1() {
        let pens = PenRegistry::builtin();
        let mut p = page(
            Some(fixtures::pen_page(3, 15, 2, 10)),
            Background::Template(TemplateRef::Builtin("P Lines medium".into())),
        );
        p.template = Some(
            vec![TemplatePrim::Line {
                x0: 0.0,
                y0: 140.0,
                x1: 1404.0,
                y1: 140.0,
                width: 2.0,
                rgba: 0xC3C3_C3FF,
            }]
            .into(),
        );
        assert_eq!(
            kinds(&build(&p, &pens).unwrap()),
            ["paper", "template", "layer"]
        );
        p.hide_template = true;
        assert_eq!(kinds(&build(&p, &pens).unwrap()), ["paper", "layer"]);
        p.hide_template = false;
        p.template = None;
        assert_eq!(
            kinds(&build(&p, &pens).unwrap()),
            ["paper", "layer"],
            "a named template the caller did not evaluate draws nothing"
        );
        let pdf = page(
            None,
            Background::Pdf {
                source: Hash::EMPTY_SHA256,
                page: 4,
            },
        );
        let vp = build(&pdf, &pens).unwrap();
        assert!(matches!(vp.items[1], VItem::PdfPage { page: 4 }));
        assert!(vp.needs_source());
    }

    #[test]
    fn anchored_strokes_take_their_layout_position_or_fall_back_to_the_origin() {
        let rm = fixtures::typed_text_page(3);
        let file = RmFile::parse(&rm).unwrap();
        let scene = file.scene().unwrap();
        let ink = crate::ink::tessellate_page(&scene, &PenRegistry::builtin(), 0.25, 0);
        let group = ink.anchored[0].clone();
        let pens = PenRegistry::builtin();
        let mut p = page(Some(rm), Background::None);
        // No layout position: the synthetic origin, at the top of the page.
        let fallback = anchored_offsets(&build(&p, &pens).unwrap());
        assert_eq!(fallback, vec![[group.origin_x, 0.0]; 2]);
        assert_eq!(group.origin_x, -460.0);
        // The layout's entry for this group's key.
        p.anchors = vec![
            AnchorOffset {
                char_id: CrdtId {
                    author: 9,
                    counter: 9,
                },
                x: 1.0,
                y: 2.0,
            },
            AnchorOffset {
                char_id: group.anchor_char,
                x: -460.0,
                y: 612.5,
            },
        ];
        assert_eq!(
            anchored_offsets(&build(&p, &pens).unwrap()),
            vec![[-460.0, 612.5]; 2]
        );
        // An entry for the character with another origin: its line top, this group's origin.
        p.anchors = vec![AnchorOffset {
            char_id: group.anchor_char,
            x: -300.0,
            y: 700.0,
        }];
        assert_eq!(
            anchored_offsets(&build(&p, &pens).unwrap()),
            vec![[-460.0, 700.0]; 2]
        );
        // A position that is not finite cannot place the strokes: they are left out.
        p.anchors = vec![AnchorOffset {
            char_id: group.anchor_char,
            x: -460.0,
            y: f32::NAN,
        }];
        assert!(anchored_offsets(&build(&p, &pens).unwrap()).is_empty());
    }

    #[test]
    fn highlights_and_images_count_against_the_page_budget() {
        let pens = PenRegistry::builtin();
        let summary = |vp: &VectorPage| {
            let mut strokes = 0;
            let mut images = 0;
            let mut highlights = 0;
            for item in &vp.items {
                match item {
                    VItem::Highlights(h) => highlights += h.len(),
                    VItem::Layer(l) => {
                        for i in &l.items {
                            match i {
                                LayerItem::Stroke { .. } => strokes += 1,
                                LayerItem::Image { .. } => images += 1,
                                LayerItem::Eraser { .. } => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
            (strokes, highlights, images)
        };
        // An annotated PDF page: a 40-point (39-segment) highlighter stroke, one glyph rectangle,
        // then two ballpoint strokes. A budget for the first stroke and less than a highlight keeps
        // only it.
        let doc = fixtures::pdf_shell(4, b"%PDF placeholder".to_vec(), 1, &[0]);
        let rm = doc
            .files
            .iter()
            .find(|(n, _)| n.ends_with(".rm"))
            .unwrap()
            .1
            .clone();
        let p = page(Some(rm), Background::None);
        assert_eq!(summary(&build(&p, &pens).unwrap()), (3, 1, 0));
        let tight =
            build_budgeted(&p, &pens, 39 * BYTES_PER_SEGMENT + BYTES_PER_HIGHLIGHT - 1).unwrap();
        assert_eq!(
            summary(&tight),
            (1, 0, 0),
            "the highlight does not fit, nor what follows"
        );
        // The image page: a 24-point (23-segment) stroke, an image, a 24-point stroke.
        let rm = fixtures::image_page(5);
        let file = RmFile::parse(&rm).unwrap();
        let asset =
            crate::ink::tessellate_page(&file.scene().unwrap(), &pens, 0.25, 0).images[0].asset;
        let mut p = page(Some(rm), Background::None);
        p.images = vec![(asset, Arc::from(&b"bytes"[..]))];
        assert_eq!(summary(&build(&p, &pens).unwrap()), (2, 0, 1));
        let tight =
            build_budgeted(&p, &pens, 23 * BYTES_PER_SEGMENT + BYTES_PER_IMAGE - 1).unwrap();
        assert_eq!(
            summary(&tight),
            (1, 0, 0),
            "the image does not fit, nor what follows"
        );
    }

    #[test]
    fn the_vector_page_holds_every_capsule_segment_the_mesh_path_holds() {
        // The mesh path's real cost of a capsule segment, measured from its builder: 10 ballpoint
        // strokes of 101 points (1,000 segments).
        let rm = fixtures::pen_page(1, 15, 10, 101);
        let file = RmFile::parse(&rm).unwrap();
        let ink =
            crate::ink::tessellate_page(&file.scene().unwrap(), &PenRegistry::builtin(), 0.25, 0);
        let (v, i) = ink.meshes.iter().fold((0, 0), |(v, i), m| {
            (v + m.vertices.len(), i + m.indices.len())
        });
        let per_segment =
            (v * size_of::<crate::ink::InkVertex>() + i * size_of::<u16>()) as u64 / 1000;
        assert_eq!(
            per_segment, MESH_BYTES_PER_CAPSULE,
            "the mesh path's capsule cost changed"
        );
        let mesh_capacity = PAGE_INK_BUDGET / per_segment;
        let vector_capacity = VECTOR_PAGE_BUDGET / BYTES_PER_SEGMENT;
        assert!(
            vector_capacity >= mesh_capacity,
            "vector page {vector_capacity} segments < mesh path {mesh_capacity}"
        );
    }

    #[test]
    fn the_largest_page_of_the_budgets_fits_whole() {
        // Spec P10's page: 1,000 ballpoint strokes of 100 points (100,000 segments' worth).
        let pens = PenRegistry::builtin();
        let p = page(
            Some(fixtures::pen_page(10, 15, 1000, 100)),
            Background::None,
        );
        let vp = build(&p, &pens).unwrap();
        let strokes: usize = vp
            .items
            .iter()
            .map(|i| match i {
                VItem::Layer(l) => l.items.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(strokes, 1000);
        const { assert!(100_000 * BYTES_PER_SEGMENT <= VECTOR_PAGE_BUDGET) };
    }

    #[test]
    fn images_need_their_asset_and_bad_pages_are_errors() {
        let pens = PenRegistry::builtin();
        let rm = fixtures::image_page(5);
        let count_images = |vp: &VectorPage| {
            vp.items
                .iter()
                .filter_map(|i| match i {
                    VItem::Layer(l) => Some(l),
                    _ => None,
                })
                .flat_map(|l| l.items.iter())
                .filter(|i| matches!(i, LayerItem::Image { .. }))
                .count()
        };
        let mut p = page(Some(rm.clone()), Background::None);
        assert_eq!(
            count_images(&build(&p, &pens).unwrap()),
            0,
            "no asset: left out"
        );
        let file = RmFile::parse(&rm).unwrap();
        let asset =
            crate::ink::tessellate_page(&file.scene().unwrap(), &pens, 0.25, 0).images[0].asset;
        p.images = vec![(asset, Arc::from(&b"bytes"[..]))];
        assert_eq!(count_images(&build(&p, &pens).unwrap()), 1);
        p.rm_bytes = Some(Arc::from(&b"not an rm file"[..]));
        assert!(matches!(build(&p, &pens), Err(RenderError::Format(_))));
        let mut zero = page(None, Background::None);
        zero.desc.geometry.width_pt = 0.0;
        assert!(matches!(build(&zero, &pens), Err(RenderError::MuPdf(_))));
        zero.desc.geometry = PageGeometry::note(NOTE_W, NOTE_H);
        zero.desc.geometry.to_pdf[4] = f32::INFINITY;
        assert!(matches!(build(&zero, &pens), Err(RenderError::MuPdf(_))));
    }
}
