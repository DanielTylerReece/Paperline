// SPDX-License-Identifier: AGPL-3.0-or-later
//! Links, annotations and optional content of grafted pages (spec §8.10). Task C10b.
//!
//! MuPDF's page graft copies only a page's content, resources and boxes (`pdf_graft_mapped_page`
//! has no `/Annots` in its copy list), so what refers to pages is carried over here, after every
//! page exists:
//! - links through mupdf-rs's link API: an internal destination moves to the first output page
//!   grafted from its target (named destinations resolved), and is dropped when its target is not
//!   exported; actions that API does not read (such as JavaScript) are dropped;
//! - every other annotation except popups is grafted through the export's graft map without its
//!   back-references (`/P`, `/Popup`, `/IRT`, `/Parent`: a form widget keeps its appearance, not
//!   its field), and left out (debug log) when it still reaches a page, which would drag the
//!   source's page tree along;
//! - the document's `/OCProperties`, pruned to the layers the exported pages use (their resources
//!   and kept annotations), so content in layers the source hides by default stays hidden and the
//!   names of other pages' layers do not ride along (the pages' optional-content groups came
//!   through the same map, so they are the same objects).
//!
//! Whether an object reaches a page is decided by [`Reach`]: one budget and one set of objects
//! already proven page-free for the whole export, so annotations that share a large object graph
//! cost one walk of it. Every grafted page and every annotation checks `cancel`.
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

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};

use mupdf::pdf::{
    LinkAction, PdfAction, PdfDestination, PdfDocument, PdfGraftMap, PdfLink, PdfObject, PdfPage,
};

use crate::error::RenderError;

/// Objects one export may visit, in all, deciding whether its annotations and optional-content
/// properties reach a page (each visit is a few MuPDF calls: about a second at most). Past it,
/// whatever is not yet proven page-free is treated as reaching one, so left out.
pub(crate) const REACH_BUDGET: u64 = 1_000_000;

/// Decides whether objects reach a page object, sharing its budget and its proofs across calls.
pub(crate) struct Reach {
    /// Visits still allowed.
    left: u64,
    /// Indirect objects (source object numbers) whose whole graph is known to reach no page.
    proven: HashSet<i32>,
    /// The optional-content groups (source object numbers) the exported pages use.
    layers: HashSet<i32>,
    /// Indirect objects already searched for groups.
    searched: HashSet<i32>,
    /// False once the budget ran out while searching: `layers` may then miss some.
    layers_complete: bool,
}

impl Reach {
    /// A fresh decider allowed `budget` visits in all.
    pub(crate) fn new(budget: u64) -> Reach {
        Reach {
            left: budget,
            proven: HashSet::new(),
            layers: HashSet::new(),
            searched: HashSet::new(),
            layers_complete: true,
        }
    }

    /// True when `root` reaches a page or page-tree object through its values, or when that cannot
    /// be ruled out within what is left of the budget (checked before each object is queued).
    /// Only a walk that ends without finding one adds the objects it saw to the proven set: a walk
    /// that stops early has not explored everything it queued. Such a walk also adds the
    /// optional-content groups it met to the export's layers (an annotation that is kept uses
    /// them), so a kept annotation's graph is not walked a second time for its layers.
    pub(crate) fn reaches_page(&mut self, root: &PdfObject) -> Result<bool, RenderError> {
        let mut stack = vec![root.clone()];
        let mut seen: HashSet<i32> = HashSet::new();
        // Groups met on the way: the root's layers once the walk proves it page-free.
        let mut groups: Vec<i32> = Vec::new();
        while let Some(obj) = stack.pop() {
            let (obj, num) = if obj.is_indirect()? {
                let num = obj.as_indirect()?;
                if self.proven.contains(&num) || !seen.insert(num) {
                    continue;
                }
                match obj.resolve()? {
                    Some(r) => (r, Some(num)),
                    None => continue,
                }
            } else {
                (obj, None)
            };
            let dict = obj.is_dict()?;
            let children = if dict {
                if is_page(&obj)? {
                    return Ok(true);
                }
                if let Some(num) = num
                    && is_group(&obj)?
                {
                    groups.push(num);
                }
                obj.dict_len()?
            } else if obj.is_array()? {
                obj.len()?
            } else {
                0
            };
            for i in 0..children {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("object".into()))?;
                let child = if dict {
                    obj.get_dict_val(i)?
                } else {
                    obj.get_array(i)?
                };
                let Some(child) = child else { continue };
                if !(child.is_indirect()? || child.is_dict()? || child.is_array()?) {
                    continue;
                }
                if self.left == 0 {
                    return Ok(true);
                }
                self.left -= 1;
                stack.push(child);
            }
        }
        self.proven.extend(seen.iter().copied());
        self.searched.extend(seen);
        self.layers.extend(groups);
        Ok(false)
    }

    /// Adds every optional-content group (`/Type /OCG`) that `root` reaches to the layers the
    /// export uses: directly, through `/Properties`, through a form's or image's `/OC`, or
    /// through an `/OCMD`. A group's own dictionary is not searched further, nor is a page (a
    /// malformed graph that reaches the page tree must not pull in every page's layers). Objects
    /// are searched once per export, within the shared budget; when it runs out, the layers are
    /// marked incomplete (and none are copied).
    pub(crate) fn collect_layers(&mut self, root: &PdfObject) -> Result<(), RenderError> {
        let mut stack = vec![root.clone()];
        while let Some(obj) = stack.pop() {
            let (obj, num) = if obj.is_indirect()? {
                let num = obj.as_indirect()?;
                if !self.searched.insert(num) {
                    continue;
                }
                match obj.resolve()? {
                    Some(r) => (r, Some(num)),
                    None => continue,
                }
            } else {
                (obj, None)
            };
            let dict = obj.is_dict()?;
            let children = if dict {
                if is_group(&obj)? {
                    if let Some(num) = num {
                        self.layers.insert(num);
                    }
                    continue;
                }
                if is_page(&obj)? {
                    continue;
                }
                obj.dict_len()?
            } else if obj.is_array()? {
                obj.len()?
            } else {
                0
            };
            for i in 0..children {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("object".into()))?;
                let child = if dict {
                    obj.get_dict_val(i)?
                } else {
                    obj.get_array(i)?
                };
                let Some(child) = child else { continue };
                if !(child.is_indirect()? || child.is_dict()? || child.is_array()?) {
                    continue;
                }
                if self.left == 0 {
                    self.layers_complete = false;
                    return Ok(());
                }
                self.left -= 1;
                stack.push(child);
            }
        }
        Ok(())
    }

    /// Visits left (tests).
    #[cfg(test)]
    fn left(&self) -> u64 {
        self.left
    }
}

/// True when `obj` (a dictionary) is an optional-content group (`/Type /OCG`).
fn is_group(obj: &PdfObject) -> Result<bool, RenderError> {
    Ok(match obj.get_dict("Type")? {
        Some(t) if t.is_name()? => t.as_name()? == b"OCG",
        _ => false,
    })
}

/// True when `obj` (a dictionary) is a page or a page-tree node: `/Type /Page` or `/Pages`, a
/// `/Kids` entry, or a page leaf without `/Type` (MuPDF accepts one): `/Contents` that is a stream
/// or an array, with `/MediaBox` or `/Parent`. An annotation's `/Contents` is a text string.
fn is_page(obj: &PdfObject) -> Result<bool, RenderError> {
    if obj.get_dict("Kids")?.is_some() {
        return Ok(true);
    }
    if let Some(t) = obj.get_dict("Type")?
        && t.is_name()?
        && matches!(t.as_name()?.as_slice(), b"Page" | b"Pages")
    {
        return Ok(true);
    }
    let contents = match obj.get_dict("Contents")? {
        Some(c) => c.is_stream()? || c.is_array()?,
        None => false,
    };
    Ok(contents && (obj.get_dict("MediaBox")?.is_some() || obj.get_dict("Parent")?.is_some()))
}

/// Carries the links and other annotations of each grafted source page (`(output page, source
/// page)`) to its output page; `cancel` is checked before each page and each annotation.
///
/// # Errors
///
/// [`RenderError::Cancelled`] when cancelled; `MuPdf` for a MuPDF failure.
pub(crate) fn carry(
    out: &mut PdfDocument,
    map: &mut PdfGraftMap,
    src: &PdfDocument,
    grafted: &[(u32, u32)],
    reach: &mut Reach,
    cancel: &AtomicBool,
) -> Result<(), RenderError> {
    let mut first: HashMap<u32, u32> = HashMap::new();
    for &(o, s) in grafted {
        first.entry(s).or_insert(o);
    }
    let (mut dropped_links, mut skipped) = (0_u32, 0_u32);
    for &(o, s) in grafted {
        if cancel.load(Ordering::Relaxed) {
            return Err(RenderError::Cancelled);
        }
        let (o, s) = (
            i32::try_from(o).map_err(|_| RenderError::MuPdf("page index".into()))?,
            i32::try_from(s).map_err(|_| RenderError::MuPdf("page index".into()))?,
        );
        let spage = src.load_pdf_page(s)?;
        // The layers this page uses: its resources (/Properties, forms and images with /OC).
        if let Some(resources) = spage.object().get_dict_inheritable("Resources")? {
            reach.collect_layers(&resources)?;
        }
        let mut dpage = out.load_pdf_page(o)?;
        let mut links = Vec::new();
        for link in spage.links_from_annotations_lossy()? {
            match remap(link, src, &first) {
                Some(link) => links.push(link),
                None => dropped_links += 1,
            }
        }
        if !links.is_empty() {
            dpage.add_links(out, &links)?;
        }
        skipped += copy_annotations(out, map, &spage, &dpage, reach, cancel)?;
    }
    if dropped_links + skipped > 0 {
        tracing::debug!(
            dropped_links,
            skipped,
            "links to pages not exported and annotations reaching other pages left out"
        );
    }
    Ok(())
}

/// Copies the source's `/OCProperties` to `out`'s catalog, pruned to the layers the exported
/// pages use (collected by `carry`), so layer names of pages left out do not ride along:
/// - `/OCGs` keeps the used groups, in the source's order;
/// - the default configuration `/D` keeps its other entries, with `/ON`, `/OFF`, `/Locked` and
///   `/RBGroups` filtered to the used groups, `/Order` filtered recursively (a nested list left
///   with no group, its label included, is dropped) and `/AS` usage entries filtered the same way;
/// - alternate configurations (`/Configs`) are left out: they would carry every layer's state and
///   name again, and the default configuration decides what a viewer shows.
///
/// Nothing is written when no exported page uses a layer of the list, when the search ran out of
/// budget, or when the pruned properties reach a page.
///
/// # Errors
///
/// `MuPdf` for a MuPDF failure.
pub(crate) fn copy_optional_content(
    out: &mut PdfDocument,
    map: &mut PdfGraftMap,
    src: &PdfDocument,
    reach: &mut Reach,
) -> Result<(), RenderError> {
    let Some(properties) = src.catalog()?.get_dict("OCProperties")? else {
        return Ok(());
    };
    if !properties.is_dict()? {
        return Ok(());
    }
    if !reach.layers_complete {
        tracing::debug!("layer search over its budget; optional-content properties left out");
        return Ok(());
    }
    let used = &reach.layers;
    let Some(groups) = properties.get_dict("OCGs")?.filter(|_| !used.is_empty()) else {
        return Ok(());
    };
    let groups = prune_list(src, &groups, used, 0)?;
    if groups.as_ref().is_none_or(|g| g.len().unwrap_or(0) == 0) {
        return Ok(());
    }
    let mut pruned = src.new_dict()?;
    if let Some(groups) = groups {
        pruned.dict_put("OCGs", groups)?;
    }
    if let Some(config) = properties.get_dict("D")?
        && config.is_dict()?
    {
        pruned.dict_put("D", prune_config(src, &config, used)?)?;
    }
    if reach.reaches_page(&pruned)? {
        tracing::debug!("optional-content properties reaching a page left out");
        return Ok(());
    }
    let copied = map.graft_object(&pruned)?;
    out.catalog()?.dict_put("OCProperties", copied)?;
    Ok(())
}

/// Nested `/Order` lists deeper than this are dropped (a hostile file could nest without end).
const MAX_ORDER_DEPTH: u32 = 32;

/// A copy of configuration `config` (a dictionary) with its group lists pruned to `used`.
fn prune_config(
    src: &PdfDocument,
    config: &PdfObject,
    used: &HashSet<i32>,
) -> Result<PdfObject, RenderError> {
    let mut pruned = config.copy_dict()?;
    for key in ["ON", "OFF", "Locked", "Order"] {
        if let Some(list) = config.get_dict(key)? {
            match prune_list(src, &list, used, 0)? {
                Some(list) => pruned.dict_put(key, list)?,
                None => pruned.dict_delete(key)?,
            }
        }
    }
    if let Some(groups) = config.get_dict("RBGroups")? {
        let mut kept = src.new_array()?;
        if groups.is_array()? {
            for i in 0..groups.len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("RBGroups".into()))?;
                if let Some(group) = groups.get_array(i)?
                    && let Some(group) = prune_list(src, &group, used, MAX_ORDER_DEPTH)?
                    && group.len()? > 0
                {
                    kept.array_push(group)?;
                }
            }
        }
        pruned.dict_put("RBGroups", kept)?;
    }
    if let Some(usage) = config.get_dict("AS")? {
        let mut kept = src.new_array()?;
        if usage.is_array()? {
            for i in 0..usage.len()? {
                let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("AS".into()))?;
                let Some(entry) = usage
                    .get_array(i)?
                    .map(|e| e.resolve())
                    .transpose()?
                    .flatten()
                else {
                    continue;
                };
                if !entry.is_dict()? {
                    continue;
                }
                let Some(groups) = entry.get_dict("OCGs")? else {
                    continue;
                };
                if let Some(groups) = prune_list(src, &groups, used, MAX_ORDER_DEPTH)?
                    && groups.len()? > 0
                {
                    let mut entry = entry.copy_dict()?;
                    entry.dict_put("OCGs", groups)?;
                    kept.array_push(entry)?;
                }
            }
        }
        pruned.dict_put("AS", kept)?;
    }
    Ok(pruned)
}

/// `list` (an array of groups, possibly with labels and nested lists, as `/Order`) pruned to the
/// groups in `used`: a group reference is kept when used; a nested list is pruned the same way and
/// kept only when it still holds a group (a label alone is dropped with its list); a label is kept
/// beside what remains. `None` for something that is not an array; at `depth` past
/// [`MAX_ORDER_DEPTH`] nested lists are dropped.
fn prune_list(
    src: &PdfDocument,
    list: &PdfObject,
    used: &HashSet<i32>,
    depth: u32,
) -> Result<Option<PdfObject>, RenderError> {
    let list = if list.is_indirect()? {
        match list.resolve()? {
            Some(l) => l,
            None => return Ok(None),
        }
    } else {
        list.clone()
    };
    if !list.is_array()? {
        return Ok(None);
    }
    let mut kept = src.new_array()?;
    let mut groups = 0_usize;
    for i in 0..list.len()? {
        let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("layer list".into()))?;
        let Some(item) = list.get_array(i)? else {
            continue;
        };
        if item.is_indirect()? {
            let resolved = item.resolve()?;
            if resolved.as_ref().map(|r| r.is_array()).transpose()? == Some(true) {
                if depth < MAX_ORDER_DEPTH
                    && let Some(nested) = prune_list(src, &item, used, depth + 1)?
                    && nested.len()? > 0
                {
                    kept.array_push(nested)?;
                    groups += 1;
                }
            } else if used.contains(&item.as_indirect()?) {
                kept.array_push(item)?;
                groups += 1;
            }
        } else if item.is_array()? {
            if depth < MAX_ORDER_DEPTH
                && let Some(nested) = prune_list(src, &item, used, depth + 1)?
                && nested.len()? > 0
            {
                kept.array_push(nested)?;
                groups += 1;
            }
        } else if item.is_string()? {
            kept.array_push(item)?;
        }
    }
    if groups == 0 {
        return Ok(Some(src.new_array()?));
    }
    Ok(Some(kept))
}

/// `link` with an internal destination moved to the output page grafted first from its target;
/// `None` when that page is not exported (or a named destination does not resolve).
fn remap(link: PdfLink, src: &PdfDocument, first: &HashMap<u32, u32>) -> Option<PdfLink> {
    let action = match link.action {
        LinkAction::Dest(d) => LinkAction::Dest(remap_dest(d, src, first)?),
        LinkAction::Action(PdfAction::GoTo(d)) => {
            LinkAction::Action(PdfAction::GoTo(remap_dest(d, src, first)?))
        }
        other => other,
    };
    Some(PdfLink {
        bounds: link.bounds,
        action,
    })
}

fn remap_dest(
    d: PdfDestination,
    src: &PdfDocument,
    first: &HashMap<u32, u32>,
) -> Option<PdfDestination> {
    match d {
        PdfDestination::Page { page, kind } => Some(PdfDestination::Page {
            page: *first.get(&page)?,
            kind,
        }),
        named @ PdfDestination::Named(_) => {
            let dest = src.resolve_link(&LinkAction::Dest(named).to_uri()).ok()??;
            Some(PdfDestination::Page {
                page: *first.get(&dest.loc.page_number)?,
                kind: dest.kind,
            })
        }
    }
}

/// Grafts the annotations of `spage` other than links and popups onto `dpage`, each without its
/// back-references; returns how many were left out because they still reach a page.
fn copy_annotations(
    out: &mut PdfDocument,
    map: &mut PdfGraftMap,
    spage: &PdfPage,
    dpage: &PdfPage,
    reach: &mut Reach,
    cancel: &AtomicBool,
) -> Result<u32, RenderError> {
    let Some(annots) = spage.object().get_dict("Annots")? else {
        return Ok(0);
    };
    if !annots.is_array()? {
        return Ok(0);
    }
    let mut dpage_obj = dpage.object();
    let mut copies: Vec<PdfObject> = Vec::new();
    let mut skipped = 0_u32;
    for i in 0..annots.len()? {
        if cancel.load(Ordering::Relaxed) {
            return Err(RenderError::Cancelled);
        }
        let i = i32::try_from(i).map_err(|_| RenderError::MuPdf("annotations".into()))?;
        let Some(annot) = annots
            .get_array(i)?
            .map(|a| a.resolve())
            .transpose()?
            .flatten()
        else {
            continue;
        };
        if !annot.is_dict()? {
            continue;
        }
        let subtype = match annot.get_dict("Subtype")? {
            Some(s) if s.is_name()? => s.as_name()?,
            _ => Vec::new(),
        };
        if matches!(subtype.as_slice(), b"Link" | b"Popup") {
            continue;
        }
        let mut copy = annot.copy_dict()?;
        for key in ["P", "Popup", "IRT", "Parent"] {
            copy.dict_delete(key)?;
        }
        if reach.reaches_page(&copy)? {
            skipped += 1;
            continue;
        }
        let mut grafted = map.graft_object(&copy)?;
        grafted.dict_put("P", dpage_obj.clone())?;
        copies.push(out.add_object(&grafted)?);
    }
    if copies.is_empty() {
        return Ok(skipped);
    }
    let mut list = match dpage_obj.get_dict("Annots")? {
        Some(a) if a.is_array()? => {
            if a.is_indirect()? {
                a.copy_array()?
            } else {
                a
            }
        }
        _ => out.new_array()?,
    };
    for c in copies {
        list.array_push(c)?;
    }
    dpage_obj.dict_put("Annots", list)?;
    Ok(skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dict_reaching_a_page_is_detected_and_a_self_contained_one_is_not() {
        let mut doc = PdfDocument::new();
        let page = doc.new_page((100.0, 100.0)).unwrap();
        let mut annot = doc
            .new_object_from_str(
                "<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /Contents (note) >>",
            )
            .unwrap();
        let ap = doc
            .new_object_from_str("<< /N << /Type /XObject /Subtype /Form /BBox [0 0 10 10] >> >>")
            .unwrap();
        annot.dict_put("AP", ap).unwrap();
        let mut reach = Reach::new(REACH_BUDGET);
        assert!(
            !reach.reaches_page(&annot).unwrap(),
            "a text /Contents is not a page's"
        );
        let mut action = doc.new_object_from_str("<< /S /GoTo >>").unwrap();
        let mut dest = doc.new_array().unwrap();
        dest.array_push(page.object()).unwrap();
        action.dict_put("D", dest).unwrap();
        annot.dict_put("A", action).unwrap();
        assert!(
            reach.reaches_page(&annot).unwrap(),
            "through /A /D [page …]"
        );
        // A cycle that never reaches a page terminates.
        let mut a = doc.add_object(&doc.new_dict().unwrap()).unwrap();
        let b = doc.add_object(&doc.new_dict().unwrap()).unwrap();
        a.dict_put("Next", b.clone()).unwrap();
        b.clone().dict_put("Next", a.clone()).unwrap();
        assert!(!reach.reaches_page(&a).unwrap());
    }

    #[test]
    fn a_page_leaf_without_a_type_counts_as_a_page() {
        let mut doc = PdfDocument::new();
        let stream = doc
            .add_stream(
                &mupdf::Buffer::from_copied_bytes(b"0 0 1 1 re f").unwrap(),
                None,
                false,
            )
            .unwrap();
        let mut leaf = doc
            .new_object_from_str("<< /MediaBox [0 0 10 10] >>")
            .unwrap();
        leaf.dict_put("Contents", stream).unwrap();
        let leaf = doc.add_object(&leaf).unwrap();
        let mut annot = doc.new_object_from_str("<< /Subtype /Text >>").unwrap();
        annot.dict_put("Target", leaf).unwrap();
        assert!(Reach::new(REACH_BUDGET).reaches_page(&annot).unwrap());
    }

    /// `count` annotations whose appearance resources all hold one array of `shared` indirect
    /// dictionaries, on one page of a source document.
    fn shared_graph_source(count: usize, shared: usize) -> Vec<u8> {
        let mut doc = PdfDocument::new();
        let mut big = doc.new_array().unwrap();
        for i in 0..shared {
            let d = doc.new_object_from_str(&format!("<< /N {i} >>")).unwrap();
            big.array_push(doc.add_object(&d).unwrap()).unwrap();
        }
        let big = doc.add_object(&big).unwrap();
        let mut annots = doc.new_array().unwrap();
        for i in 0..count {
            let mut a = doc
                .new_object_from_str(&format!(
                    "<< /Type /Annot /Subtype /Square /Rect [{i} 0 {} 10] >>",
                    i + 5
                ))
                .unwrap();
            a.dict_put("Shared", big.clone()).unwrap();
            annots.array_push(doc.add_object(&a).unwrap()).unwrap();
        }
        let page = doc.new_page((612.0, 792.0)).unwrap();
        page.object().dict_put("Annots", annots).unwrap();
        let mut out = Vec::new();
        doc.write_to(&mut out).unwrap();
        out
    }

    #[test]
    fn annotations_sharing_a_large_graph_walk_it_once_within_one_budget() {
        // 200 annotations sharing 25,000 objects: the old per-annotation budget of 20,000 left
        // every one out; one shared budget walks the graph once and keeps them all.
        let src = PdfDocument::from_copied_bytes(&shared_graph_source(200, 25_000)).unwrap();
        let mut out = PdfDocument::new();
        let mut map = out.new_graft_map().unwrap();
        crate::export::pdf_content::graft_page(&mut out, &mut map, &src, 0).unwrap();
        let mut reach = Reach::new(REACH_BUDGET);
        carry(
            &mut out,
            &mut map,
            &src,
            &[(0, 0)],
            &mut reach,
            &AtomicBool::new(false),
        )
        .unwrap();
        let annots = out
            .load_pdf_page(0)
            .unwrap()
            .object()
            .get_dict("Annots")
            .unwrap()
            .unwrap();
        assert_eq!(annots.len().unwrap(), 200, "every annotation kept");
        let used = REACH_BUDGET - reach.left();
        assert!(
            used < 25_000 + 200 * 4,
            "the shared graph walked once: {used} visits"
        );
        // A budget too small for the graph leaves them out rather than walking without end.
        let mut out = PdfDocument::new();
        let mut map = out.new_graft_map().unwrap();
        crate::export::pdf_content::graft_page(&mut out, &mut map, &src, 0).unwrap();
        let mut small = Reach::new(1_000);
        carry(
            &mut out,
            &mut map,
            &src,
            &[(0, 0)],
            &mut small,
            &AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(small.left(), 0);
        assert!(
            out.load_pdf_page(0)
                .unwrap()
                .object()
                .get_dict("Annots")
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn layer_lists_are_pruned_to_the_used_groups_and_labels_go_with_their_lists() {
        let mut doc = PdfDocument::new();
        let mut group = |name: &str| {
            let g = doc
                .new_object_from_str(&format!("<< /Type /OCG /Name ({name}) >>"))
                .unwrap();
            doc.add_object(&g).unwrap().as_indirect().unwrap()
        };
        let (a, b, c) = (group("a"), group("b"), group("c"));
        let config = doc
            .new_object_from_str(&format!(
                "<< /Name (Default) /ON [{a} 0 R {b} 0 R] /OFF [{c} 0 R] \
                 /Order [{a} 0 R [(Label B) {b} 0 R] [(Label C) {c} 0 R] [(Empty)]] \
                 /RBGroups [[{a} 0 R {c} 0 R] [{c} 0 R]] \
                 /AS [<< /Event /View /OCGs [{c} 0 R] /Category [/View] >> \
                      << /Event /Print /OCGs [{a} 0 R {c} 0 R] /Category [/Print] >>] >>"
            ))
            .unwrap();
        let used: HashSet<i32> = [a].into_iter().collect();
        let pruned = prune_config(&doc, &config, &used).unwrap();
        let refs = |key: &str| -> Vec<i32> {
            let list = pruned.get_dict(key).unwrap().unwrap();
            (0..list.len().unwrap() as i32)
                .filter_map(|i| list.get_array(i).unwrap())
                .filter(|o| o.is_indirect().unwrap())
                .map(|o| o.as_indirect().unwrap())
                .collect()
        };
        assert_eq!(refs("ON"), [a]);
        assert!(refs("OFF").is_empty());
        let order = pruned.get_dict("Order").unwrap().unwrap();
        assert_eq!(
            order.len().unwrap(),
            1,
            "B's and C's lists and the empty one dropped"
        );
        let groups = pruned.get_dict("RBGroups").unwrap().unwrap();
        assert_eq!(groups.len().unwrap(), 1, "[a c] keeps a; [c] goes");
        let usage = pruned.get_dict("AS").unwrap().unwrap();
        assert_eq!(usage.len().unwrap(), 1, "only the entry naming a");
        assert_eq!(
            pruned
                .get_dict("Name")
                .unwrap()
                .unwrap()
                .as_string()
                .unwrap(),
            "Default"
        );
        // Used b: its labelled list stays, label included.
        let used: HashSet<i32> = [b].into_iter().collect();
        let order = prune_config(&doc, &config, &used)
            .unwrap()
            .get_dict("Order")
            .unwrap()
            .unwrap();
        assert_eq!(order.len().unwrap(), 1);
        let nested = order.get_array(0).unwrap().unwrap();
        assert_eq!(nested.len().unwrap(), 2);
        assert_eq!(
            nested.get_array(0).unwrap().unwrap().as_string().unwrap(),
            "Label B"
        );
    }

    #[test]
    fn a_cancel_during_the_annotation_phase_stops_it() {
        let src = PdfDocument::from_copied_bytes(&shared_graph_source(3, 10)).unwrap();
        let mut out = PdfDocument::new();
        let mut map = out.new_graft_map().unwrap();
        crate::export::pdf_content::graft_page(&mut out, &mut map, &src, 0).unwrap();
        let mut reach = Reach::new(REACH_BUDGET);
        let err = carry(
            &mut out,
            &mut map,
            &src,
            &[(0, 0)],
            &mut reach,
            &AtomicBool::new(true),
        )
        .unwrap_err();
        assert!(matches!(err, RenderError::Cancelled), "{err:?}");
        assert!(
            out.load_pdf_page(0)
                .unwrap()
                .object()
                .get_dict("Annots")
                .unwrap()
                .is_none()
        );
        assert_eq!(reach.left(), REACH_BUDGET, "nothing walked");
    }
}
