//! Pure-Rust ISO 32000-1 PDF `/Outlines` writer built on `lopdf`.
//!
//! PDFium exposes read-only bookmark iteration (`FPDFBookmark_*`) without a
//! creation API, so modified outlines are injected directly into the saved PDF
//! byte stream as standard `/Outlines` dictionaries with UTF-16BE `/Title`
//! strings and `/Dest` page targets.

use lopdf::{Dictionary, Document, Object, ObjectId, StringFormat};

use super::OutlineItem;

/// Encodes a Rust string into a PDF UTF-16BE text string with BOM (`0xFE 0xFF`).
/// Works uniformly for ASCII, CJK, and emoji across Chrome, Edge, Acrobat,
/// Preview, and PDFium.
fn encode_pdf_text_string(text: &str) -> Object {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFE);
    bytes.push(0xFF);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Literal)
}

#[derive(Debug)]
struct OutlineNode {
    item_idx: usize,
    children: Vec<OutlineNode>,
}

/// Converts a flat depth-annotated outline slice into a forest of nodes.
/// Tolerates skipped depth jumps by attaching under the deepest active ancestor.
fn build_forest(outline: &[OutlineItem]) -> Vec<OutlineNode> {
    let mut roots: Vec<OutlineNode> = Vec::new();
    // Stack holds `(depth, node)` along the active right spine.
    let mut stack: Vec<(u16, OutlineNode)> = Vec::new();

    for (idx, item) in outline.iter().enumerate() {
        while stack.last().is_some_and(|(d, _)| *d >= item.depth) {
            let (_, completed) = stack.pop().unwrap();
            if let Some((_, parent)) = stack.last_mut() {
                parent.children.push(completed);
            } else {
                roots.push(completed);
            }
        }
        stack.push((
            item.depth,
            OutlineNode {
                item_idx: idx,
                children: Vec::new(),
            },
        ));
    }

    while let Some((_, completed)) = stack.pop() {
        if let Some((_, parent)) = stack.last_mut() {
            parent.children.push(completed);
        } else {
            roots.push(completed);
        }
    }

    roots
}

fn assign_ids(doc: &mut Document, nodes: &[OutlineNode], out: &mut Vec<ObjectId>) {
    for node in nodes {
        out[node.item_idx] = doc.new_object_id();
        assign_ids(doc, &node.children, out);
    }
}

fn count_visible(nodes: &[OutlineNode]) -> usize {
    nodes
        .iter()
        .map(|node| 1 + count_visible(&node.children))
        .sum()
}

fn build_dest(item: &OutlineItem, page_ids: &[ObjectId], page_heights: &[f32]) -> Option<Object> {
    let page = item.page? as usize;
    let &page_id = page_ids.get(page)?;
    let arr = if let Some(top) = item.top {
        let height = page_heights.get(page).copied().unwrap_or(792.0).max(1.0);
        let pdf_y = (height - top).clamp(0.0, height);
        vec![
            Object::Reference(page_id),
            Object::Name(b"XYZ".to_vec()),
            Object::Null,
            Object::Real(f64::from(pdf_y)),
            Object::Null,
        ]
    } else {
        vec![Object::Reference(page_id), Object::Name(b"Fit".to_vec())]
    };
    Some(Object::Array(arr))
}

fn populate_siblings(
    doc: &mut Document,
    parent_id: ObjectId,
    siblings: &[OutlineNode],
    ids: &[ObjectId],
    outline: &[OutlineItem],
    page_ids: &[ObjectId],
    page_heights: &[f32],
) {
    for (pos, node) in siblings.iter().enumerate() {
        let my_id = ids[node.item_idx];
        let item = &outline[node.item_idx];
        let mut dict = Dictionary::new();
        dict.set("Title", encode_pdf_text_string(&item.title));
        dict.set("Parent", Object::Reference(parent_id));

        if pos > 0 {
            dict.set("Prev", Object::Reference(ids[siblings[pos - 1].item_idx]));
        }
        if pos + 1 < siblings.len() {
            dict.set("Next", Object::Reference(ids[siblings[pos + 1].item_idx]));
        }
        if !node.children.is_empty() {
            let first = ids[node.children.first().unwrap().item_idx];
            let last = ids[node.children.last().unwrap().item_idx];
            let total = count_visible(&node.children) as i64;
            dict.set("First", Object::Reference(first));
            dict.set("Last", Object::Reference(last));
            dict.set("Count", Object::Integer(total));
            populate_siblings(
                doc,
                my_id,
                &node.children,
                ids,
                outline,
                page_ids,
                page_heights,
            );
        }
        if let Some(dest) = build_dest(item, page_ids, page_heights) {
            dict.set("Dest", dest);
        }
        doc.objects.insert(my_id, Object::Dictionary(dict));
    }
}

/// Replaces the PDF `/Outlines` tree directly on an already-loaded `lopdf::Document`.
pub fn apply_outlines_to_lopdf(
    doc: &mut Document,
    outline: &[OutlineItem],
    page_heights: &[f32],
) -> Result<(), String> {
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();

    if outline.is_empty() {
        let catalog = doc
            .catalog_mut()
            .map_err(|e| format!("lopdf catalog missing: {e}"))?;
        catalog.remove(b"Outlines");
    } else {
        let forest = build_forest(outline);
        let root_id = doc.new_object_id();
        let mut ids = vec![(0, 0); outline.len()];
        assign_ids(doc, &forest, &mut ids);

        populate_siblings(
            doc,
            root_id,
            &forest,
            &ids,
            outline,
            &page_ids,
            page_heights,
        );

        let mut root_dict = Dictionary::new();
        root_dict.set("Type", Object::Name(b"Outlines".to_vec()));
        root_dict.set(
            "First",
            Object::Reference(ids[forest.first().unwrap().item_idx]),
        );
        root_dict.set(
            "Last",
            Object::Reference(ids[forest.last().unwrap().item_idx]),
        );
        root_dict.set("Count", Object::Integer(count_visible(&forest) as i64));
        doc.objects.insert(root_id, Object::Dictionary(root_dict));

        let catalog = doc
            .catalog_mut()
            .map_err(|e| format!("lopdf catalog missing: {e}"))?;
        catalog.set("Outlines", Object::Reference(root_id));
    }
    Ok(())
}

/// Replaces the PDF `/Outlines` tree in `pdf_bytes` with `outline` and returns
/// the updated PDF byte stream.
#[cfg(test)]
pub fn write_outlines_to_pdf_bytes(
    pdf_bytes: &[u8],
    outline: &[OutlineItem],
    page_heights: &[f32],
) -> Result<Vec<u8>, String> {
    let mut doc = Document::load_mem(pdf_bytes).map_err(|e| format!("lopdf load failed: {e}"))?;
    apply_outlines_to_lopdf(&mut doc, outline, page_heights)?;

    let mut out = Vec::with_capacity(pdf_bytes.len() + 1024);
    doc.save_to(&mut out)
        .map_err(|e| format!("lopdf save failed: {e}"))?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pdfium_render::prelude::*;

    #[test]
    fn outline_round_trips_cjk_hierarchy_and_clears_cleanly_through_pdfium() {
        let pdfium = crate::engine::shared_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        for _ in 0..3 {
            let _ = doc
                .pages_mut()
                .create_page_at_end(PdfPagePaperSize::a4())
                .unwrap();
        }
        let heights = vec![842.0_f32; 3];
        let base_bytes = doc.save_to_bytes().unwrap();

        let items = vec![
            OutlineItem {
                title: "第一章 引言 Introduction".into(),
                depth: 0,
                page: Some(0),
                top: Some(120.0),
            },
            OutlineItem {
                title: "1.1 核心方法".into(),
                depth: 1,
                page: Some(1),
                top: Some(300.0),
            },
            OutlineItem {
                title: "第二章 实验结果".into(),
                depth: 0,
                page: Some(2),
                top: None,
            },
        ];

        let with_outlines = write_outlines_to_pdf_bytes(&base_bytes, &items, &heights).unwrap();
        let reopened = pdfium
            .load_pdf_from_byte_vec(with_outlines.clone(), None)
            .unwrap();

        let mut read_back = Vec::new();
        if let Some(root) = reopened.bookmarks().root() {
            crate::engine::worker::collect_outline(root, 0, &heights, &mut read_back);
        }

        assert_eq!(read_back.len(), 3);
        assert_eq!(read_back[0].title, "第一章 引言 Introduction");
        assert_eq!(read_back[0].depth, 0);
        assert_eq!(read_back[0].page, Some(0));
        assert!(read_back[0].top.is_some_and(|y| (y - 120.0).abs() < 1.0));
        assert_eq!(read_back[1].title, "1.1 核心方法");
        assert_eq!(read_back[1].depth, 1);
        assert_eq!(read_back[1].page, Some(1));
        assert_eq!(read_back[2].title, "第二章 实验结果");
        assert_eq!(read_back[2].depth, 0);
        assert_eq!(read_back[2].page, Some(2));
        assert_eq!(read_back[2].top, None);

        // Clearing the outline removes `/Outlines` cleanly.
        let cleared = write_outlines_to_pdf_bytes(&with_outlines, &[], &heights).unwrap();
        let reopened_cleared = pdfium.load_pdf_from_byte_vec(cleared, None).unwrap();
        assert!(reopened_cleared.bookmarks().root().is_none());
    }
}
