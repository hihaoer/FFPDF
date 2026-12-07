//! Pure-vector ISO 32000-1 PDF annotation persistence with single-pass `lopdf`
//! output, lossless FFPDF round-tripping, and two-way sync for external edits.
//!
//! Unlike raster stamp layers, every FFPDF annotation is emitted directly in a
//! single `lopdf` pass as a standards-compliant, unlocked PDF annotation:
//! - `/FreeText` (+ `/IT /FreeText` or `/FreeTextCallout`), complete with
//!   document-level `/AcroForm << /DR << /Font << /Helv ... /STSong ... >> >> >>`,
//!   page back-reference `/P`, UTF-16BE `/Contents`, XHTML `/RC`, CSS `/DS`,
//!   `/DA`, and a pure-vector `/Tx BMC ... EMC` appearance stream so external
//!   editors (Acrobat, WPS, Foxit, Edge, Preview) can both render CJK/Latin
//!   crisply and double-click to edit text directly.
//! - `/Highlight`, `/Underline`, `/Squiggly`, `/StrikeOut` with exact
//!   `/QuadPoints` and pure-vector `/AP` (using `/BM /Multiply` for highlights).
//! - `/Square` (including `/BE << /S /C /I 1 >>` wavy hint), `/Circle`, `/Line`
//!   (with `/LE` arrow caps), `/Polygon`, `/PolyLine`, `/Ink` with complete
//!   native geometry (`/L`, `/LE`, `/Vertices`, `/InkList`, `/C`, `/IC`, `/CA`,
//!   `/BS`) and crisp pure-vector PDF path `/AP` streams (zero 216 DPI bitmaps!).
//! - `/Stamp` only for user-pasted bitmap images (`Shape::Image`), written
//!   directly as RGB + `/SMask` PDF Image XObjects.
//!
//! Lossless vector JSON is stored in the `/EmbeddedFiles` attachment
//! `ffpdf-annotations-index.v1.json` (backward-compatible with legacy
//! `folio-flow-annotations-index.v1.json`). On reopen, FFPDF matches each entry
//! by `/NM = ffpdf-ann-<id>` so deletions and `/FreeText` edits done in external
//! PDF tools sync back seamlessly.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;

use iced::{Color, Point, Rectangle, Size};
use lopdf::{Dictionary, Document as LopdfDoc, Object, ObjectId, Stream, StringFormat};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use super::bubble::{BubbleMetrics, BubblePalette, LaidOutItem, layout_bubble_with_font};
use super::geometry::{NormPoint, PaperFrame, VisPoint};
use super::model::{
    Annotation, AnnotationStyle, EndpointStyle, PageSourceId, RectBorderStyle, Shape,
    StrokePattern, TextKind, TextMarkupKind, layout_text_paragraphs_with_font,
    margin_note_card_layout, margin_note_leader_geometry, sticky_note_badge_rect,
};
use super::paths::{self, PathSink};
use super::rasterize::AnnotationExportSnapshot;
use crate::engine::OutlineItem;

/// Creator (`/T`) tag identifying native PDF annotations owned by FFPDF.
const FFPDF_CREATOR: &str = "FFPDF";
/// Legacy creator (`/T`) tag from upstream Folio Flow (supported on reopen).
const LEGACY_FOLIO_CREATOR: &str = "Folio Flow";
/// Prefix for ISO 32000-1 unique annotation names (`/NM`).
const FFPDF_NM_PREFIX: &str = "ffpdf-ann-";

/// Document-level lossless vector index attachment name (new FFPDF format).
const FFPDF_INDEX_ATTACHMENT: &str = "ffpdf-annotations-index.v1.json";
/// Legacy Folio Flow attachment name (read & cleaned up for backward compat).
const LEGACY_INDEX_ATTACHMENT: &str = "folio-flow-annotations-index.v1.json";

/// ISO 32000-1 annotation flag bits: `Hidden = 2`, `Print = 4` (never ReadOnly/Locked).
const PDF_ANNOT_FLAG_HIDDEN: i64 = 2;
const PDF_ANNOT_FLAG_PRINT: i64 = 4;

/// Fast-path index + lossless annotation payload embedded as a PDF attachment.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AnnotationIndexAttachment {
    #[serde(default)]
    pages: Vec<u32>,
    #[serde(default = "default_true")]
    visible: bool,
    #[serde(default)]
    native_per_object: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    page_annotations: HashMap<u32, Vec<Annotation>>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    page_margin_splits: HashMap<u32, f32>,
}

fn default_true() -> bool {
    true
}

/// Lossless annotations extracted from a PDF document on open.
#[derive(Debug, Clone, Default)]
pub struct LoadedDocumentAnnotations {
    pub visible: bool,
    pub pages: HashMap<PageSourceId, Vec<Annotation>>,
    pub page_margin_splits: HashMap<PageSourceId, f32>,
}

impl LoadedDocumentAnnotations {
    pub fn empty() -> Self {
        Self {
            visible: true,
            pages: HashMap::new(),
            page_margin_splits: HashMap::new(),
        }
    }
}

/// Visual top-left PDF points -> page user-space basis probed from PDFium so
/// `lopdf` geometry (`/Rect`, `/QuadPoints`, `/L`, `/Vertices`, `/InkList`,
/// `/CL`, and pure-vector `/AP` streams) aligns across `/Rotate` 0/90/180/270
/// and non-zero CropBox origins.
#[derive(Debug, Clone, Copy)]
pub struct PagePdfBasis {
    origin: (f32, f32),
    x_axis: (f32, f32),
    y_axis: (f32, f32),
    page_points: Size,
}

impl PagePdfBasis {
    #[inline]
    fn visual_to_pdf(self, vx: f32, vy: f32) -> (f32, f32) {
        (
            self.origin.0 + self.x_axis.0 * vx + self.y_axis.0 * vy,
            self.origin.1 + self.x_axis.1 * vx + self.y_axis.1 * vy,
        )
    }

    #[inline]
    fn norm_to_pdf(self, norm: NormPoint) -> (f32, f32) {
        let vx = norm.x * self.page_points.width;
        let vy = norm.y * self.page_points.height;
        self.visual_to_pdf(vx, vy)
    }

    /// Maps a visual-space rectangle `[x0, y0, x1, y1]` into an axis-aligned
    /// PDF user-space `/Rect` `[llx, lly, urx, ury]`.
    fn visual_rect_to_pdf_rect(self, rect: Rectangle) -> [f32; 4] {
        let corners = [
            self.visual_to_pdf(rect.x, rect.y),
            self.visual_to_pdf(rect.x + rect.width, rect.y),
            self.visual_to_pdf(rect.x, rect.y + rect.height),
            self.visual_to_pdf(rect.x + rect.width, rect.y + rect.height),
        ];
        let mut min_x = f32::INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for (px, py) in corners {
            min_x = min_x.min(px);
            min_y = min_y.min(py);
            max_x = max_x.max(px);
            max_y = max_y.max(py);
        }
        [min_x, min_y, max_x, max_y]
    }
}

/// Probes only the pages that contain annotations (or serve as internal link targets) in `snapshot`.
pub fn probe_document_bases(
    document: &PdfDocument,
    snapshot: &AnnotationExportSnapshot,
) -> HashMap<u32, PagePdfBasis> {
    let mut bases = HashMap::new();
    let page_count = document.pages().len() as u32;
    for (&slot, list) in &snapshot.pages {
        if list.is_empty() || slot >= page_count {
            continue;
        }
        if !bases.contains_key(&slot)
            && let Ok(page) = document.pages().get(slot as PdfPageIndex)
        {
            bases.insert(slot, probe_page_pdf_basis(&page));
        }
        for ann in list {
            if let Shape::InternalLink { target_source, .. } = &ann.shape
                && *target_source < page_count
                && !bases.contains_key(target_source)
                && let Ok(page) = document.pages().get(*target_source as PdfPageIndex)
            {
                bases.insert(*target_source, probe_page_pdf_basis(&page));
            }
        }
    }
    bases
}

fn read_annotation_index(document: &PdfDocument) -> Option<AnnotationIndexAttachment> {
    let mut legacy: Option<AnnotationIndexAttachment> = None;
    for attachment in document.attachments().iter() {
        let name = attachment.name();
        if name == FFPDF_INDEX_ATTACHMENT {
            if let Ok(bytes) = attachment.save_to_bytes()
                && let Ok(index) = serde_json::from_slice::<AnnotationIndexAttachment>(&bytes)
            {
                return Some(index);
            }
            return Some(AnnotationIndexAttachment {
                pages: Vec::new(),
                visible: true,
                native_per_object: false,
                page_annotations: HashMap::new(),
                page_margin_splits: HashMap::new(),
            });
        } else if name == LEGACY_INDEX_ATTACHMENT && legacy.is_none() {
            legacy = attachment
                .save_to_bytes()
                .ok()
                .and_then(|bytes| serde_json::from_slice::<AnnotationIndexAttachment>(&bytes).ok())
                .or_else(|| {
                    Some(AnnotationIndexAttachment {
                        pages: Vec::new(),
                        visible: true,
                        native_per_object: false,
                        page_annotations: HashMap::new(),
                        page_margin_splits: HashMap::new(),
                    })
                });
        }
    }
    legacy
}

fn remove_annotation_index(document: &mut PdfDocument) {
    let mut indices = Vec::new();
    for (idx, attachment) in document.attachments().iter().enumerate() {
        let name = attachment.name();
        if name == FFPDF_INDEX_ATTACHMENT || name == LEGACY_INDEX_ATTACHMENT {
            indices.push(idx as PdfAttachmentIndex);
        }
    }
    for idx in indices.into_iter().rev() {
        let _ = document.attachments_mut().delete_at_index(idx);
    }
}

fn is_managed_creator(creator: Option<&str>) -> bool {
    matches!(creator, Some(FFPDF_CREATOR | LEGACY_FOLIO_CREATOR))
}

fn strip_managed_annotations_from_page(document: &mut PdfDocument, page_idx: PdfPageIndex) -> bool {
    let Ok(mut page) = document.pages_mut().get(page_idx) else {
        return false;
    };

    let mut to_remove = Vec::new();
    for (ann_idx, ann) in page.annotations().iter().enumerate() {
        let creator = ann.creator();
        if is_managed_creator(creator.as_deref()) {
            to_remove.push(ann_idx);
        }
    }

    let had_managed = !to_remove.is_empty();
    let annotations = page.annotations_mut();
    for ann_idx in to_remove.into_iter().rev() {
        if let Ok(ann) = annotations.get(ann_idx as PdfPageAnnotationIndex) {
            let _ = annotations.delete_annotation(ann);
        }
    }
    had_managed
}

/// Scans a `lopdf::Document` for all surviving FFPDF-managed native annotations
/// (`/NM = ffpdf-ann-<id>`), returning `id -> decoded /Contents`.
fn scan_live_native_annotations_doc(doc: &LopdfDoc) -> HashMap<u64, Option<String>> {
    let mut live = HashMap::new();
    for page_id in doc.get_pages().into_values() {
        let Ok(page_dict) = doc.get_dictionary(page_id) else {
            continue;
        };
        let Ok(annots_obj) = page_dict.get(b"Annots") else {
            continue;
        };
        let annots_arr = match annots_obj {
            Object::Array(arr) => arr,
            Object::Reference(id) => match doc.get_object(*id) {
                Ok(Object::Array(arr)) => arr,
                _ => continue,
            },
            _ => continue,
        };
        for entry in annots_arr {
            let dict = match entry {
                Object::Reference(id) => doc.get_dictionary(*id).ok(),
                Object::Dictionary(d) => Some(d),
                _ => None,
            };
            let Some(dict) = dict else {
                continue;
            };
            let Some(nm) = dict.get(b"NM").ok().and_then(decode_pdf_text_string) else {
                continue;
            };
            let Some(id_str) = nm.strip_prefix(FFPDF_NM_PREFIX) else {
                continue;
            };
            let id_clean = id_str.strip_suffix("-hl").unwrap_or(id_str);
            let Ok(ann_id) = id_clean.parse::<u64>() else {
                continue;
            };
            let contents = dict.get(b"Contents").ok().and_then(decode_pdf_text_string);
            live.entry(ann_id)
                .and_modify(|existing: &mut Option<String>| {
                    if existing.as_deref().is_none_or(|s| s.trim().is_empty())
                        && contents.as_deref().is_some_and(|s| !s.trim().is_empty())
                    {
                        *existing = contents.clone();
                    }
                })
                .or_insert(contents);
        }
    }
    live
}

/// Fast-path extractor for documents opened directly from disk: reads surviving
/// `/NM` tags via `lopdf::Document::load(path)` instead of forcing a full
/// in-memory `document.save_to_bytes()` round-trip.
pub fn extract_and_strip_annotations_from_path(
    document: &mut PdfDocument,
    source_path: Option<&Path>,
) -> LoadedDocumentAnnotations {
    let Some(index) = read_annotation_index(document) else {
        return LoadedDocumentAnnotations::empty();
    };

    let live_native = if index.native_per_object {
        source_path
            .and_then(|p| LopdfDoc::load(p).ok())
            .or_else(|| {
                document
                    .save_to_bytes()
                    .ok()
                    .and_then(|bytes| LopdfDoc::load_mem(&bytes).ok())
            })
            .map(|doc| scan_live_native_annotations_doc(&doc))
    } else {
        None
    };

    finish_extract_and_strip(document, index, live_native)
}

/// Extracts all FFPDF (and legacy Folio Flow) lossless annotations from
/// `document`, reconciles any deletions or `/FreeText` text edits made in
/// external PDF editors, and strips our managed annotations from the in-memory
/// document so FFPDF renders only its live interactive vector layer without
/// double-rendering (third-party PDF annotations remain completely untouched).
pub fn extract_and_strip_annotations(document: &mut PdfDocument) -> LoadedDocumentAnnotations {
    extract_and_strip_annotations_from_path(document, None)
}

fn finish_extract_and_strip(
    document: &mut PdfDocument,
    index: AnnotationIndexAttachment,
    live_native: Option<HashMap<u64, Option<String>>>,
) -> LoadedDocumentAnnotations {
    let mut loaded = LoadedDocumentAnnotations {
        visible: index.visible,
        pages: HashMap::new(),
        page_margin_splits: HashMap::new(),
    };
    let page_count = document.pages().len();

    let mut scanned = HashSet::new();
    let mut found_pages = 0usize;
    for &slot in &index.pages {
        if (slot as usize) < (page_count as usize)
            && scanned.insert(slot)
            && strip_managed_annotations_from_page(document, slot as PdfPageIndex)
        {
            found_pages += 1;
        }
    }

    if found_pages < index.pages.len() {
        for page_idx in 0..page_count {
            if scanned.contains(&(page_idx as u32)) {
                continue;
            }
            let _ = strip_managed_annotations_from_page(document, page_idx);
        }
    }

    for (slot, anns) in index.page_annotations {
        if (slot as usize) >= (page_count as usize) || anns.is_empty() {
            continue;
        }
        let reconciled: Vec<Annotation> = if let Some(live) = &live_native {
            anns.into_iter()
                .filter_map(|mut ann| {
                    let external_contents = live.get(&ann.id.0)?;
                    if let Some(new_text) = external_contents {
                        let normalized = new_text.replace("\r\n", "\n").replace('\r', "\n");
                        if !normalized.trim().is_empty() {
                            match &mut ann.shape {
                                Shape::Text { content, .. }
                                | Shape::MarginNote { content, .. }
                                | Shape::Bubble { content, .. }
                                | Shape::StickyNote { content, .. }
                                    if *content != normalized =>
                                {
                                    *content = normalized;
                                }
                                _ => {}
                            }
                        }
                    }
                    Some(ann)
                })
                .collect()
        } else {
            anns
        };
        if !reconciled.is_empty() {
            loaded.pages.insert(slot, reconciled);
        }
    }
    for (slot, split) in index.page_margin_splits {
        if (slot as usize) < (page_count as usize)
            && split.is_finite()
            && split > 0.1
            && split < 0.99
        {
            loaded.page_margin_splits.insert(slot, split);
        }
    }

    remove_annotation_index(document);
    loaded
}

/// Single-pass pure-vector PDF writer: strips any existing FFPDF annotations &
/// index attachment, emits every annotation in `snapshot` as an unlocked native
/// ISO 32000-1 PDF annotation with crisp vector `/AP` streams, ensures
/// `/AcroForm << /DR << /Font << /Helv ... /STSong ... >> >> >>` for external
/// `/FreeText` editing, embeds `ffpdf-annotations-index.v1.json`, and optionally
/// writes `/Outlines` in the exact same `lopdf::Document` save pass!
pub fn write_annotations_and_outlines_to_pdf_bytes(
    pdf_bytes: &[u8],
    page_bases: &HashMap<u32, PagePdfBasis>,
    snapshot: Option<&AnnotationExportSnapshot>,
    outline: Option<(&[OutlineItem], &[f32])>,
) -> Result<Vec<u8>, String> {
    let mut doc = LopdfDoc::load_mem(pdf_bytes).map_err(|e| format!("lopdf load failed: {e}"))?;

    if let Some(snap) = snapshot {
        apply_annotations_to_lopdf(&mut doc, page_bases, snap)?;
    }
    if let Some((items, heights)) = outline {
        crate::engine::outline_pdf::apply_outlines_to_lopdf(&mut doc, items, heights)?;
    }

    let mut out = Vec::with_capacity(pdf_bytes.len() + 4096);
    doc.save_to(&mut out)
        .map_err(|e| format!("lopdf save failed: {e}"))?;
    Ok(out)
}

/// Compatibility helper that updates an in-memory `PdfDocument` with pure-vector
/// ISO 32000-1 annotations (used by unit tests).
#[cfg(test)]
pub fn apply_annotations_to_document<'p>(
    pdfium: &'p Pdfium,
    document: &mut PdfDocument<'p>,
    snapshot: &AnnotationExportSnapshot,
    _dpi: f32,
) -> Result<(), String> {
    let bases = probe_document_bases(document, snapshot);
    let raw_bytes = document.save_to_bytes().map_err(|e| e.to_string())?;
    let updated =
        write_annotations_and_outlines_to_pdf_bytes(&raw_bytes, &bases, Some(snapshot), None)?;
    let reloaded = pdfium
        .load_pdf_from_byte_vec(updated, None)
        .map_err(|e| e.to_string())?;
    *document = reloaded;
    Ok(())
}

/// Shared font object IDs registered once per document in `/AcroForm /DR /Font`
/// and referenced by `/FreeText` `/AP` Form XObjects.
#[derive(Debug, Clone, Copy)]
struct SharedPdfFonts {
    helv_id: ObjectId,
    cjk_id: ObjectId,
}

fn ensure_acroform_fonts(doc: &mut LopdfDoc) -> Result<SharedPdfFonts, String> {
    // 1. Standard Type1 Helvetica (`/Helv`)
    let helv_id = doc.new_object_id();
    let mut helv = Dictionary::new();
    helv.set("Type", Object::Name(b"Font".to_vec()));
    helv.set("Subtype", Object::Name(b"Type1".to_vec()));
    helv.set("BaseFont", Object::Name(b"Helvetica".to_vec()));
    helv.set("Encoding", Object::Name(b"WinAnsiEncoding".to_vec()));
    doc.objects.insert(helv_id, Object::Dictionary(helv));

    // 2. Standard Adobe-GB1-4 Type0 CJK font (`/STSong`) — zero embedded font
    // bloat; recognized natively by Acrobat, WPS, Foxit, Edge, Chrome, Preview.
    let desc_id = doc.new_object_id();
    let mut desc = Dictionary::new();
    desc.set("Type", Object::Name(b"FontDescriptor".to_vec()));
    desc.set("FontName", Object::Name(b"STSong-Light".to_vec()));
    desc.set("Flags", Object::Integer(4));
    desc.set(
        "FontBBox",
        Object::Array(vec![
            Object::Integer(-250),
            Object::Integer(-143),
            Object::Integer(1000),
            Object::Integer(880),
        ]),
    );
    desc.set("ItalicAngle", Object::Integer(0));
    desc.set("Ascent", Object::Integer(880));
    desc.set("Descent", Object::Integer(-143));
    desc.set("CapHeight", Object::Integer(800));
    desc.set("StemV", Object::Integer(80));
    doc.objects.insert(desc_id, Object::Dictionary(desc));

    let cid_id = doc.new_object_id();
    let mut sys_info = Dictionary::new();
    sys_info.set(
        "Registry",
        Object::String(b"Adobe".to_vec(), StringFormat::Literal),
    );
    sys_info.set(
        "Ordering",
        Object::String(b"GB1".to_vec(), StringFormat::Literal),
    );
    sys_info.set("Supplement", Object::Integer(4));

    let mut cid = Dictionary::new();
    cid.set("Type", Object::Name(b"Font".to_vec()));
    cid.set("Subtype", Object::Name(b"CIDFontType0".to_vec()));
    cid.set("BaseFont", Object::Name(b"STSong-Light".to_vec()));
    cid.set("CIDSystemInfo", Object::Dictionary(sys_info));
    cid.set("FontDescriptor", Object::Reference(desc_id));
    cid.set("DW", Object::Integer(1000));
    doc.objects.insert(cid_id, Object::Dictionary(cid));

    let cjk_id = doc.new_object_id();
    let mut type0 = Dictionary::new();
    type0.set("Type", Object::Name(b"Font".to_vec()));
    type0.set("Subtype", Object::Name(b"Type0".to_vec()));
    type0.set("BaseFont", Object::Name(b"STSong-Light".to_vec()));
    type0.set("Encoding", Object::Name(b"UniGB-UTF16-H".to_vec()));
    type0.set(
        "DescendantFonts",
        Object::Array(vec![Object::Reference(cid_id)]),
    );
    doc.objects.insert(cjk_id, Object::Dictionary(type0));

    // Merge into `/Catalog -> /AcroForm -> /DR -> /Font` without clobbering existing fields.
    let existing_acro = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"AcroForm").ok().cloned());

    let mut acro_dict = match existing_acro {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    };

    if acro_dict.get(b"Fields").is_err() {
        acro_dict.set("Fields", Object::Array(Vec::new()));
    }
    if acro_dict.get(b"DA").is_err() {
        acro_dict.set(
            "DA",
            Object::String(b"/Helv 12 Tf 0 g".to_vec(), StringFormat::Literal),
        );
    }

    let mut dr_dict = match acro_dict.get(b"DR").ok().cloned() {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    };
    let mut font_dict = match dr_dict.get(b"Font").ok().cloned() {
        Some(Object::Dictionary(d)) => d,
        Some(Object::Reference(id)) => doc.get_dictionary(id).cloned().unwrap_or_default(),
        _ => Dictionary::new(),
    };
    font_dict.set("Helv", Object::Reference(helv_id));
    font_dict.set("STSong", Object::Reference(cjk_id));
    dr_dict.set("Font", Object::Dictionary(font_dict));
    acro_dict.set("DR", Object::Dictionary(dr_dict));

    let acro_id = doc.new_object_id();
    doc.objects.insert(acro_id, Object::Dictionary(acro_dict));
    let catalog = doc
        .catalog_mut()
        .map_err(|e| format!("lopdf catalog missing: {e}"))?;
    catalog.set("AcroForm", Object::Reference(acro_id));

    Ok(SharedPdfFonts { helv_id, cjk_id })
}

fn is_managed_lopdf_annot(dict: &Dictionary) -> bool {
    if let Ok(creator_obj) = dict.get(b"T")
        && let Some(creator) = decode_pdf_text_string(creator_obj)
        && is_managed_creator(Some(creator.as_str()))
    {
        return true;
    }
    if let Ok(nm_obj) = dict.get(b"NM")
        && let Some(nm) = decode_pdf_text_string(nm_obj)
        && nm.starts_with(FFPDF_NM_PREFIX)
    {
        return true;
    }
    false
}

fn apply_annotations_to_lopdf(
    doc: &mut LopdfDoc,
    page_bases: &HashMap<u32, PagePdfBasis>,
    snapshot: &AnnotationExportSnapshot,
) -> Result<(), String> {
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    let page_count = page_ids.len();

    // 1. Strip any previously saved FFPDF/Folio Flow annotations from every page
    // while leaving third-party PDF annotations untouched.
    for &page_id in &page_ids {
        strip_managed_annotations_from_lopdf_page(doc, page_id);
    }

    let valid_splits: HashMap<u32, f32> = snapshot
        .page_margin_splits
        .iter()
        .filter(|&(slot, split)| {
            (*slot as usize) < page_count && split.is_finite() && *split > 0.1 && *split < 0.99
        })
        .map(|(&k, &v)| (k, v))
        .collect();

    let has_any_anns = snapshot
        .pages
        .iter()
        .any(|(&slot, list)| (slot as usize) < page_count && !list.is_empty());

    if !has_any_anns && valid_splits.is_empty() {
        update_embedded_index_attachment(doc, None)?;
        return Ok(());
    }

    let fonts = if has_any_anns {
        Some(ensure_acroform_fonts(doc)?)
    } else {
        None
    };

    let mut written_pages = Vec::new();
    let mut written_annotations: HashMap<u32, Vec<Annotation>> = HashMap::new();

    for (page_idx, &page_id) in page_ids.iter().enumerate() {
        let slot = page_idx as u32;
        let Some(annotations) = snapshot.pages.get(&slot).filter(|list| !list.is_empty()) else {
            continue;
        };
        let basis = page_bases
            .get(&slot)
            .copied()
            .unwrap_or_else(|| fallback_basis_from_lopdf_page(doc, page_id));
        let fonts = fonts.expect("fonts initialized");

        let mut new_annot_refs = Vec::with_capacity(annotations.len());
        let mut page_written = Vec::with_capacity(annotations.len());

        for ann in annotations {
            let mut emitted_any = false;
            // Adobe Acrobat / ISO 32000-1 spec compliance: a StickyNote with highlighted
            // text emits a standalone `/Subtype /Highlight` (`ffpdf-ann-<id>-hl`) for the
            // text quads PLUS a compact icon-only `/Subtype /Text` (`ffpdf-ann-<id>`) so
            // external PDF viewers never drift, clip, or double-render the icon on zoom.
            if let Shape::StickyNote { quads, content, .. } = &ann.shape
                && !quads.is_empty()
                && let Some(hl_id) = build_sticky_highlight_object(
                    doc,
                    page_id,
                    ann.id.0,
                    quads,
                    content,
                    ann.style,
                    basis,
                    fonts,
                    snapshot.visible,
                )
            {
                new_annot_refs.push(Object::Reference(hl_id));
                emitted_any = true;
            }
            if let Some(annot_id) = build_native_annotation_object(
                doc,
                page_id,
                &page_ids,
                page_bases,
                ann,
                basis,
                fonts,
                snapshot.visible,
            ) {
                new_annot_refs.push(Object::Reference(annot_id));
                emitted_any = true;
            }
            if emitted_any {
                page_written.push(ann.clone());
            }
        }

        if !new_annot_refs.is_empty() {
            append_annots_to_lopdf_page(doc, page_id, new_annot_refs);
            written_pages.push(slot);
            written_annotations.insert(slot, page_written);
        }
    }

    let index = AnnotationIndexAttachment {
        pages: written_pages,
        visible: snapshot.visible,
        native_per_object: true,
        page_annotations: written_annotations,
        page_margin_splits: valid_splits,
    };
    let index_bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
    update_embedded_index_attachment(doc, Some(&index_bytes))?;
    Ok(())
}

fn strip_managed_annotations_from_lopdf_page(doc: &mut LopdfDoc, page_id: ObjectId) {
    let annots_ref_id: Option<ObjectId> = match doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
    {
        Some(Object::Reference(id)) => Some(*id),
        Some(Object::Array(_)) => None,
        _ => return,
    };

    let entries: Vec<Object> = if let Some(arr_id) = annots_ref_id {
        match doc.get_object(arr_id) {
            Ok(Object::Array(arr)) => arr.clone(),
            _ => return,
        }
    } else {
        match doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Annots").ok())
        {
            Some(Object::Array(arr)) => arr.clone(),
            _ => return,
        }
    };

    let orig_len = entries.len();
    let kept: Vec<Object> = entries
        .into_iter()
        .filter(|entry| {
            let dict = match entry {
                Object::Reference(id) => doc.get_dictionary(*id).ok(),
                Object::Dictionary(d) => Some(d),
                _ => None,
            };
            !dict.is_some_and(is_managed_lopdf_annot)
        })
        .collect();

    if kept.len() != orig_len {
        if let Some(arr_id) = annots_ref_id {
            doc.objects.insert(arr_id, Object::Array(kept));
        } else if let Some(Object::Dictionary(page_dict)) = doc.objects.get_mut(&page_id) {
            if kept.is_empty() {
                page_dict.remove(b"Annots");
            } else {
                page_dict.set("Annots", Object::Array(kept));
            }
        }
    }
}

fn append_annots_to_lopdf_page(doc: &mut LopdfDoc, page_id: ObjectId, new_refs: Vec<Object>) {
    let annots_ref_id: Option<ObjectId> = match doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"Annots").ok())
    {
        Some(Object::Reference(id)) => Some(*id),
        _ => None,
    };

    if let Some(arr_id) = annots_ref_id
        && let Some(Object::Array(arr)) = doc.objects.get_mut(&arr_id)
    {
        arr.extend(new_refs);
        return;
    }

    if let Some(Object::Dictionary(page_dict)) = doc.objects.get_mut(&page_id) {
        let mut arr = match page_dict.get(b"Annots").ok().cloned() {
            Some(Object::Array(existing)) => existing,
            _ => Vec::new(),
        };
        arr.extend(new_refs);
        page_dict.set("Annots", Object::Array(arr));
    }
}

fn fallback_basis_from_lopdf_page(doc: &LopdfDoc, page_id: ObjectId) -> PagePdfBasis {
    let box_arr = doc
        .get_dictionary(page_id)
        .ok()
        .and_then(|d| d.get(b"CropBox").or_else(|_| d.get(b"MediaBox")).ok())
        .and_then(|o| o.as_array().ok());
    let (x0, y0, x1, y1) = if let Some(arr) = box_arr
        && arr.len() >= 4
    {
        let num = |o: &Object| match o {
            Object::Real(v) => *v as f32,
            Object::Integer(v) => *v as f32,
            _ => 0.0,
        };
        (num(&arr[0]), num(&arr[1]), num(&arr[2]), num(&arr[3]))
    } else {
        (0.0, 0.0, 595.28, 841.89)
    };
    let w = (x1 - x0).abs().max(1.0);
    let h = (y1 - y0).abs().max(1.0);
    PagePdfBasis {
        origin: (x0.min(x1), y0.max(y1)),
        x_axis: (1.0, 0.0),
        y_axis: (0.0, -1.0),
        page_points: Size::new(w, h),
    }
}

/// Inserts or removes `ffpdf-annotations-index.v1.json` (and cleans up legacy
/// `folio-flow-annotations-index.v1.json`) in `/Catalog -> /Names -> /EmbeddedFiles`
/// while preserving any third-party attachments in the PDF.
fn update_embedded_index_attachment(
    doc: &mut LopdfDoc,
    payload: Option<&[u8]>,
) -> Result<(), String> {
    let existing_names_obj = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"Names").ok().cloned());
    let (names_id_opt, mut names_dict) = match existing_names_obj {
        Some(Object::Reference(id)) => (
            Some(id),
            doc.get_dictionary(id).cloned().unwrap_or_default(),
        ),
        Some(Object::Dictionary(d)) => (None, d),
        _ => (None, Dictionary::new()),
    };

    let existing_ef_obj = names_dict.get(b"EmbeddedFiles").ok().cloned();
    let mut pairs: Vec<(String, Object)> = Vec::new();
    if let Some(ef_obj) = existing_ef_obj {
        collect_name_tree_pairs(doc, &ef_obj, &mut pairs);
    }

    // Drop previous FFPDF / legacy Folio Flow index entries, keep everything else.
    pairs.retain(|(name, _)| name != FFPDF_INDEX_ATTACHMENT && name != LEGACY_INDEX_ATTACHMENT);

    if let Some(bytes) = payload {
        let stream_id = doc.new_object_id();
        let mut params = Dictionary::new();
        params.set("Size", Object::Integer(bytes.len() as i64));
        let mut sdict = Dictionary::new();
        sdict.set("Type", Object::Name(b"EmbeddedFile".to_vec()));
        sdict.set("Subtype", Object::Name(b"application#2Fjson".to_vec()));
        sdict.set("Params", Object::Dictionary(params));
        doc.objects.insert(
            stream_id,
            Object::Stream(Stream::new(sdict, bytes.to_vec())),
        );

        let mut ef = Dictionary::new();
        ef.set("F", Object::Reference(stream_id));
        ef.set("UF", Object::Reference(stream_id));

        let filespec_id = doc.new_object_id();
        let mut filespec = Dictionary::new();
        filespec.set("Type", Object::Name(b"Filespec".to_vec()));
        filespec.set(
            "F",
            Object::String(
                FFPDF_INDEX_ATTACHMENT.as_bytes().to_vec(),
                StringFormat::Literal,
            ),
        );
        filespec.set("UF", encode_pdf_text_string(FFPDF_INDEX_ATTACHMENT));
        filespec.set("EF", Object::Dictionary(ef));
        doc.objects
            .insert(filespec_id, Object::Dictionary(filespec));

        pairs.push((
            FFPDF_INDEX_ATTACHMENT.to_owned(),
            Object::Reference(filespec_id),
        ));
    }

    if pairs.is_empty() {
        names_dict.remove(b"EmbeddedFiles");
        if names_dict.is_empty() {
            if let Ok(catalog) = doc.catalog_mut() {
                catalog.remove(b"Names");
            }
        } else if let Some(id) = names_id_opt {
            doc.objects.insert(id, Object::Dictionary(names_dict));
        } else if let Ok(catalog) = doc.catalog_mut() {
            catalog.set("Names", Object::Dictionary(names_dict));
        }
        return Ok(());
    }

    pairs.sort_by(|a, b| a.0.cmp(&b.0));
    let mut flat = Vec::with_capacity(pairs.len() * 2);
    for (name, obj) in pairs {
        flat.push(Object::String(name.into_bytes(), StringFormat::Literal));
        flat.push(obj);
    }

    let ef_tree_id = doc.new_object_id();
    let mut ef_tree = Dictionary::new();
    ef_tree.set("Names", Object::Array(flat));
    doc.objects.insert(ef_tree_id, Object::Dictionary(ef_tree));

    names_dict.set("EmbeddedFiles", Object::Reference(ef_tree_id));
    let names_id = names_id_opt.unwrap_or_else(|| doc.new_object_id());
    doc.objects.insert(names_id, Object::Dictionary(names_dict));

    let catalog = doc
        .catalog_mut()
        .map_err(|e| format!("lopdf catalog missing: {e}"))?;
    catalog.set("Names", Object::Reference(names_id));
    Ok(())
}

fn collect_name_tree_pairs(doc: &LopdfDoc, node_obj: &Object, out: &mut Vec<(String, Object)>) {
    let dict = match node_obj {
        Object::Reference(id) => match doc.get_dictionary(*id) {
            Ok(d) => d,
            Err(_) => return,
        },
        Object::Dictionary(d) => d,
        _ => return,
    };
    if let Ok(names_obj) = dict.get(b"Names") {
        let arr = match names_obj {
            Object::Array(a) => Some(a.as_slice()),
            Object::Reference(id) => doc
                .get_object(*id)
                .ok()
                .and_then(|o| o.as_array().ok())
                .map(Vec::as_slice),
            _ => None,
        };
        if let Some(arr) = arr {
            for pair in arr.chunks_exact(2) {
                if let Some(name) = decode_pdf_text_string(&pair[0]) {
                    out.push((name, pair[1].clone()));
                }
            }
        }
    }
    if let Ok(kids_obj) = dict.get(b"Kids") {
        let kids = match kids_obj {
            Object::Array(a) => Some(a.clone()),
            Object::Reference(id) => doc
                .get_object(*id)
                .ok()
                .and_then(|o| o.as_array().ok())
                .cloned(),
            _ => None,
        };
        if let Some(kids) = kids {
            for kid in kids {
                collect_name_tree_pairs(doc, &kid, out);
            }
        }
    }
}

/// Pure PDF vector path writer implementing [`paths::PathSink`] so every vector
/// path builder in `paths.rs` emits crisp ISO 32000-1 PDF operators directly.
struct PdfPathWriter {
    basis: PagePdfBasis,
    rot: Option<(Point, f32, f32)>,
    ops: String,
    cur: (f32, f32),
}

impl PdfPathWriter {
    fn new(basis: PagePdfBasis, rot: Option<(Point, f32)>) -> Self {
        let rot =
            rot.and_then(|(c, angle)| (angle.abs() > 1e-5).then(|| (c, angle.cos(), angle.sin())));
        Self {
            basis,
            rot,
            ops: String::with_capacity(256),
            cur: (0.0, 0.0),
        }
    }

    #[inline]
    fn to_pdf(&self, x: f32, y: f32) -> (f32, f32) {
        let (rx, ry) = if let Some((c, cos, sin)) = self.rot {
            let dx = x - c.x;
            let dy = y - c.y;
            (c.x + dx * cos - dy * sin, c.y + dx * sin + dy * cos)
        } else {
            (x, y)
        };
        self.basis.visual_to_pdf(rx, ry)
    }

    fn finish(self) -> String {
        self.ops
    }
}

impl PathSink for PdfPathWriter {
    fn move_to(&mut self, x: f32, y: f32) {
        let (px, py) = self.to_pdf(x, y);
        let _ = writeln!(self.ops, "{px:.3} {py:.3} m");
        self.cur = (x, y);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        let (px, py) = self.to_pdf(x, y);
        let _ = writeln!(self.ops, "{px:.3} {py:.3} l");
        self.cur = (x, y);
    }

    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32) {
        // Exact degree elevation from quadratic to cubic Bezier.
        let (x0, y0) = self.cur;
        let c1x = x0 + (2.0 / 3.0) * (cx - x0);
        let c1y = y0 + (2.0 / 3.0) * (cy - y0);
        let c2x = x + (2.0 / 3.0) * (cx - x);
        let c2y = y + (2.0 / 3.0) * (cy - y);
        self.cubic_to(c1x, c1y, c2x, c2y, x, y);
    }

    fn cubic_to(&mut self, c1x: f32, c1y: f32, c2x: f32, c2y: f32, x: f32, y: f32) {
        let (p1x, p1y) = self.to_pdf(c1x, c1y);
        let (p2x, p2y) = self.to_pdf(c2x, c2y);
        let (px, py) = self.to_pdf(x, y);
        let _ = writeln!(
            self.ops,
            "{p1x:.3} {p1y:.3} {p2x:.3} {p2y:.3} {px:.3} {py:.3} c"
        );
        self.cur = (x, y);
    }

    fn close(&mut self) {
        self.ops.push_str("h\n");
    }
}

/// Computes tight visual-space bounds (in 72 DPI PDF points) for `ann` with
/// generous stroke/cap/shadow padding so `/Rect` & `/AP /BBox` never clip.
fn annotation_visual_rect(
    ann: &Annotation,
    pt_tf: PaperFrame,
    page_points: Size,
) -> Option<Rectangle> {
    let bounds = ann.rotated_visual_bounds(pt_tf, page_points);
    let tl = pt_tf.vis_to_screen(VisPoint::new(bounds.x0, bounds.y0));
    let br = pt_tf.vis_to_screen(VisPoint::new(bounds.x1, bounds.y1));
    let mut min_x = tl.x.min(br.x);
    let mut min_y = tl.y.min(br.y);
    let mut max_x = tl.x.max(br.x);
    let mut max_y = tl.y.max(br.y);

    let pad = match &ann.shape {
        Shape::Bubble { .. } => ann.style.font_size.max(8.0) * 0.75 + 8.0,
        Shape::Arrow { .. } => (ann.style.stroke_width * 4.5).max(16.0),
        Shape::Rect { .. } if ann.style.rect_border == RectBorderStyle::Wavy => {
            ann.style.stroke_width * 0.75 + 8.0
        }
        Shape::Text { .. } => 4.0,
        Shape::StickyNote { .. } => 1.5,
        Shape::InternalLink { .. } => 0.5,
        _ => ann.style.stroke_width * 0.75 + 3.0,
    };
    min_x -= pad;
    min_y -= pad;
    max_x += pad;
    max_y += pad;

    if let Shape::Text { .. } = &ann.shape {
        // Extra right/bottom breathing room keeps external FreeText editors from
        // hard-wrapping the last character when opening the edit box.
        max_x += ann.style.font_size.clamp(8.0, 48.0) * 0.65;
        max_y += 4.0;
        if max_x - min_x < 28.0 {
            max_x = min_x + 28.0;
        }
        if max_y - min_y < 16.0 {
            max_y = min_y + 16.0;
        }
    }

    if let Shape::MarginNote { quads, .. } = &ann.shape {
        for &(qa, qb) in quads {
            let p0 = pt_tf.norm_to_screen(qa);
            let p1 = pt_tf.norm_to_screen(qb);
            min_x = min_x.min(p0.x.min(p1.x) - 4.0);
            min_y = min_y.min(p0.y.min(p1.y) - 4.0);
            max_x = max_x.max(p0.x.max(p1.x) + 4.0);
            max_y = max_y.max(p0.y.max(p1.y) + 4.0);
        }
    }

    let x0 = min_x.clamp(0.0, page_points.width);
    let y0 = min_y.clamp(0.0, page_points.height);
    let x1 = max_x.clamp(0.0, page_points.width);
    let y1 = max_y.clamp(0.0, page_points.height);
    let w = (x1 - x0).max(2.0);
    let h = (y1 - y0).max(2.0);
    if !w.is_finite() || !h.is_finite() {
        return None;
    }
    Some(Rectangle::new(Point::new(x0, y0), Size::new(w, h)))
}

/// Emits the standalone ISO 32000-1 `/Subtype /Highlight` companion annotation for a
/// [`Shape::StickyNote`]'s source text `quads` so external PDF readers anchor the text
/// highlight cleanly to the text lines without distorting the `/Subtype /Text` icon.
#[allow(clippy::too_many_arguments)]
fn build_sticky_highlight_object(
    doc: &mut LopdfDoc,
    page_id: ObjectId,
    ann_id: u64,
    quads: &[(NormPoint, NormPoint)],
    content: &str,
    style: AnnotationStyle,
    basis: PagePdfBasis,
    fonts: SharedPdfFonts,
    visible: bool,
) -> Option<ObjectId> {
    if quads.is_empty() {
        return None;
    }
    let hl_style = AnnotationStyle {
        opacity: (0.28 * style.opacity).clamp(0.06, 0.58),
        ..style
    };
    let hl_ann = Annotation {
        id: super::model::AnnotationId(ann_id),
        shape: Shape::Highlight {
            quads: quads.to_vec(),
            kind: TextMarkupKind::Highlight,
        },
        style: hl_style,
        rotation: 0.0,
    };
    let pt_tf = PaperFrame::identity(
        Rectangle::new(Point::ORIGIN, basis.page_points),
        basis.page_points,
    );
    let vis_rect = annotation_visual_rect(&hl_ann, pt_tf, basis.page_points)?;
    let pdf_rect = basis.visual_rect_to_pdf_rect(vis_rect);
    let ap_id = build_vector_appearance_stream(doc, &hl_ann, basis, pt_tf, pdf_rect, fonts)?;

    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"Annot".to_vec()));
    dict.set("Subtype", Object::Name(b"Highlight".to_vec()));
    dict.set("P", Object::Reference(page_id));
    dict.set(
        "Rect",
        Object::Array(vec![
            Object::Real(f64::from(pdf_rect[0])),
            Object::Real(f64::from(pdf_rect[1])),
            Object::Real(f64::from(pdf_rect[2])),
            Object::Real(f64::from(pdf_rect[3])),
        ]),
    );
    dict.set(
        "NM",
        Object::String(
            format!("{FFPDF_NM_PREFIX}{ann_id}-hl").into_bytes(),
            StringFormat::Literal,
        ),
    );
    dict.set("T", encode_pdf_text_string(FFPDF_CREATOR));
    dict.set(
        "M",
        Object::String(b"D:20260101000000Z".to_vec(), StringFormat::Literal),
    );
    dict.set(
        "CreationDate",
        Object::String(b"D:20260101000000Z".to_vec(), StringFormat::Literal),
    );
    dict.set(
        "F",
        Object::Integer(if visible {
            PDF_ANNOT_FLAG_PRINT
        } else {
            PDF_ANNOT_FLAG_HIDDEN
        }),
    );
    dict.set("CA", Object::Real(f64::from(hl_style.opacity)));
    dict.set("C", color_array(style.color));
    if !content.is_empty() {
        dict.set("Contents", encode_pdf_text_string(content));
    }
    let qp = build_quad_points(quads, basis);
    if !qp.is_empty() {
        dict.set("QuadPoints", Object::Array(qp));
    }
    let mut ap_dict = Dictionary::new();
    ap_dict.set("N", Object::Reference(ap_id));
    dict.set("AP", Object::Dictionary(ap_dict));

    let id = doc.new_object_id();
    doc.objects.insert(id, Object::Dictionary(dict));
    Some(id)
}

#[allow(clippy::too_many_arguments)]
fn build_native_annotation_object(
    doc: &mut LopdfDoc,
    page_id: ObjectId,
    all_page_ids: &[ObjectId],
    page_bases: &HashMap<u32, PagePdfBasis>,
    ann: &Annotation,
    basis: PagePdfBasis,
    fonts: SharedPdfFonts,
    visible: bool,
) -> Option<ObjectId> {
    let pt_tf = PaperFrame::identity(
        Rectangle::new(Point::ORIGIN, basis.page_points),
        basis.page_points,
    );
    let vis_rect = annotation_visual_rect(ann, pt_tf, basis.page_points)?;
    let pdf_rect = basis.visual_rect_to_pdf_rect(vis_rect);
    let rect_obj = Object::Array(vec![
        Object::Real(f64::from(pdf_rect[0])),
        Object::Real(f64::from(pdf_rect[1])),
        Object::Real(f64::from(pdf_rect[2])),
        Object::Real(f64::from(pdf_rect[3])),
    ]);

    let style = ann.style;
    let rgb = color_array(style.color);
    let fill_rgb = color_array(style.fill_color);

    let mut dict = Dictionary::new();
    dict.set("Type", Object::Name(b"Annot".to_vec()));
    dict.set("P", Object::Reference(page_id));
    dict.set("Rect", rect_obj);
    dict.set(
        "NM",
        Object::String(
            format!("{FFPDF_NM_PREFIX}{}", ann.id.0).into_bytes(),
            StringFormat::Literal,
        ),
    );
    dict.set("T", encode_pdf_text_string(FFPDF_CREATOR));
    dict.set(
        "M",
        Object::String(b"D:20260101000000Z".to_vec(), StringFormat::Literal),
    );
    dict.set(
        "CreationDate",
        Object::String(b"D:20260101000000Z".to_vec(), StringFormat::Literal),
    );
    dict.set(
        "F",
        Object::Integer(if visible {
            PDF_ANNOT_FLAG_PRINT
        } else {
            PDF_ANNOT_FLAG_HIDDEN
        }),
    );
    dict.set(
        "CA",
        Object::Real(f64::from(style.opacity.clamp(0.05, 1.0))),
    );

    // Build pure-vector `/AP << /N <form_xobj> >>` alongside standard native metadata.
    let ap_id = build_vector_appearance_stream(doc, ann, basis, pt_tf, pdf_rect, fonts)?;
    let mut ap_dict = Dictionary::new();
    ap_dict.set("N", Object::Reference(ap_id));
    dict.set("AP", Object::Dictionary(ap_dict));

    match &ann.shape {
        Shape::Highlight { quads, kind } => {
            let subtype: &[u8] = match kind {
                TextMarkupKind::Highlight | TextMarkupKind::TextColor => b"Highlight",
                TextMarkupKind::Underline => b"Underline",
                TextMarkupKind::Squiggly => b"Squiggly",
                TextMarkupKind::Strikeout => b"StrikeOut",
            };
            dict.set("Subtype", Object::Name(subtype.to_vec()));
            dict.set("C", rgb);
            let qp = build_quad_points(quads, basis);
            if !qp.is_empty() {
                dict.set("QuadPoints", Object::Array(qp));
            }
        }
        Shape::Text { content, .. } => {
            populate_freetext_metadata(
                &mut dict,
                content,
                style.font_size.clamp(6.0, 144.0),
                style.color,
                false,
                0.0,
            );
        }
        Shape::Bubble { content, .. } => {
            let bp = BubblePalette::from_style(style);
            populate_freetext_metadata(
                &mut dict,
                content,
                style.font_size.clamp(6.0, 72.0),
                [bp.text.r, bp.text.g, bp.text.b, 1.0],
                false,
                0.0,
            );
            dict.set("C", rgb);
            dict.set("Subj", encode_pdf_text_string("Note"));
        }
        Shape::MarginNote {
            quads,
            box_a,
            box_b,
            content,
            control_points,
            highlight_side,
            box_side,
        } => {
            populate_freetext_metadata(
                &mut dict,
                content,
                style.font_size.clamp(6.0, 72.0),
                [0.14, 0.15, 0.17, 1.0],
                true,
                1.0,
            );
            dict.set("C", rgb);
            let (card, _, _) = margin_note_card_layout(*box_a, *box_b, content, style, pt_tf);
            if let Some(leader) = margin_note_leader_geometry(
                quads,
                card,
                control_points,
                *highlight_side,
                *box_side,
                pt_tf,
            ) {
                let p0 = basis.visual_to_pdf(leader.start.x, leader.start.y);
                let mid = leader.control_points.first().copied().unwrap_or_else(|| {
                    Point::new((leader.start.x + leader.end.x) * 0.5, leader.end.y)
                });
                let p1 = basis.visual_to_pdf(mid.x, mid.y);
                let p2 = basis.visual_to_pdf(leader.end.x, leader.end.y);
                dict.set(
                    "CL",
                    Object::Array(vec![
                        Object::Real(f64::from(p0.0)),
                        Object::Real(f64::from(p0.1)),
                        Object::Real(f64::from(p1.0)),
                        Object::Real(f64::from(p1.1)),
                        Object::Real(f64::from(p2.0)),
                        Object::Real(f64::from(p2.1)),
                    ]),
                );
            }
        }
        Shape::Rect { .. } => {
            dict.set("Subtype", Object::Name(b"Square".to_vec()));
            dict.set("C", rgb);
            if style.fill_enabled {
                dict.set("IC", fill_rgb);
            }
            dict.set("BS", Object::Dictionary(build_border_style(style)));
            if style.rect_border == RectBorderStyle::Wavy {
                let mut be = Dictionary::new();
                be.set("S", Object::Name(b"C".to_vec()));
                be.set("I", Object::Real(1.0));
                dict.set("BE", Object::Dictionary(be));
            }
        }
        Shape::Ellipse { .. } => {
            dict.set("Subtype", Object::Name(b"Circle".to_vec()));
            dict.set("C", rgb);
            if style.fill_enabled {
                dict.set("IC", fill_rgb);
            }
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Line {
            start,
            end,
            control_points,
        } => {
            if control_points.is_empty() {
                let p0 = basis.norm_to_pdf(*start);
                let p1 = basis.norm_to_pdf(*end);
                dict.set("Subtype", Object::Name(b"Line".to_vec()));
                dict.set(
                    "L",
                    Object::Array(vec![
                        Object::Real(f64::from(p0.0)),
                        Object::Real(f64::from(p0.1)),
                        Object::Real(f64::from(p1.0)),
                        Object::Real(f64::from(p1.1)),
                    ]),
                );
            } else {
                let pts = collect_line_curve_points(*start, *end, control_points, pt_tf);
                let sampled = paths::sample_catmull_rom(&pts, false, 10);
                dict.set("Subtype", Object::Name(b"Ink".to_vec()));
                dict.set("InkList", build_ink_list(&sampled, basis));
            }
            dict.set("C", rgb);
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Arrow {
            start,
            end,
            control_points,
        } => {
            if control_points.is_empty() {
                let p0 = basis.norm_to_pdf(*start);
                let p1 = basis.norm_to_pdf(*end);
                dict.set("Subtype", Object::Name(b"Line".to_vec()));
                dict.set(
                    "L",
                    Object::Array(vec![
                        Object::Real(f64::from(p0.0)),
                        Object::Real(f64::from(p0.1)),
                        Object::Real(f64::from(p1.0)),
                        Object::Real(f64::from(p1.1)),
                    ]),
                );
                dict.set(
                    "LE",
                    Object::Array(vec![
                        Object::Name(endpoint_to_pdf_name(style.start_cap).to_vec()),
                        Object::Name(endpoint_to_pdf_name(style.end_cap).to_vec()),
                    ]),
                );
            } else {
                let pts = collect_line_curve_points(*start, *end, control_points, pt_tf);
                let sampled = paths::sample_catmull_rom(&pts, false, 10);
                dict.set("Subtype", Object::Name(b"Ink".to_vec()));
                dict.set("InkList", build_ink_list(&sampled, basis));
            }
            dict.set("C", rgb);
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Polygon { points, closed } => {
            let subtype: &[u8] = if *closed { b"Polygon" } else { b"PolyLine" };
            dict.set("Subtype", Object::Name(subtype.to_vec()));
            let mut verts = Vec::with_capacity(points.len() * 2);
            for pt in points {
                let (x, y) = basis.norm_to_pdf(*pt);
                verts.push(Object::Real(f64::from(x)));
                verts.push(Object::Real(f64::from(y)));
            }
            dict.set("Vertices", Object::Array(verts));
            dict.set("C", rgb);
            if *closed && style.fill_enabled {
                dict.set("IC", fill_rgb);
            }
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Curve { points, closed } => {
            let subtype: &[u8] = if *closed { b"Polygon" } else { b"PolyLine" };
            dict.set("Subtype", Object::Name(subtype.to_vec()));
            let screen_pts: Vec<Point> = points.iter().map(|p| pt_tf.norm_to_screen(*p)).collect();
            let sampled = paths::sample_catmull_rom(&screen_pts, *closed, 8);
            let mut verts = Vec::with_capacity(sampled.len() * 2);
            for pt in &sampled {
                let (x, y) = basis.visual_to_pdf(pt.x, pt.y);
                verts.push(Object::Real(f64::from(x)));
                verts.push(Object::Real(f64::from(y)));
            }
            dict.set("Vertices", Object::Array(verts));
            dict.set("C", rgb);
            if *closed && style.fill_enabled {
                dict.set("IC", fill_rgb);
            }
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Freehand { points } => {
            dict.set("Subtype", Object::Name(b"Ink".to_vec()));
            let mut stroke = Vec::with_capacity(points.len() * 2);
            for (pt, _) in points {
                let (x, y) = basis.norm_to_pdf(*pt);
                stroke.push(Object::Real(f64::from(x)));
                stroke.push(Object::Real(f64::from(y)));
            }
            dict.set("InkList", Object::Array(vec![Object::Array(stroke)]));
            dict.set("C", rgb);
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Image { .. } => {
            dict.set("Subtype", Object::Name(b"Stamp".to_vec()));
            dict.set("C", rgb);
        }
        Shape::StickyNote { content, .. } => {
            dict.set("Subtype", Object::Name(b"Text".to_vec()));
            dict.set("Name", Object::Name(b"Comment".to_vec()));
            dict.set("Open", Object::Boolean(false));
            dict.set("Contents", encode_pdf_text_string(content));
            dict.set("Subj", encode_pdf_text_string("Sticky Note"));
            dict.set("C", rgb);
        }
        Shape::InternalLink {
            quads,
            target_source,
            target_top_norm,
            target_label,
        } => {
            dict.set("Subtype", Object::Name(b"Link".to_vec()));
            dict.set(
                "Border",
                Object::Array(vec![
                    Object::Integer(0),
                    Object::Integer(0),
                    Object::Integer(0),
                ]),
            );
            dict.set("H", Object::Name(b"I".to_vec()));
            dict.set("C", rgb);
            let qp = build_quad_points(quads, basis);
            if !qp.is_empty() {
                dict.set("QuadPoints", Object::Array(qp));
            }
            if !target_label.is_empty() {
                dict.set("Contents", encode_pdf_text_string(target_label));
            }
            if let Some(&target_page_id) = all_page_ids.get(*target_source as usize) {
                let target_basis = page_bases
                    .get(target_source)
                    .copied()
                    .unwrap_or_else(|| fallback_basis_from_lopdf_page(doc, target_page_id));
                let target_vy = target_top_norm.clamp(0.0, 1.0) * target_basis.page_points.height;
                let (_, pdf_y) = target_basis.visual_to_pdf(0.0, target_vy);
                dict.set(
                    "Dest",
                    Object::Array(vec![
                        Object::Reference(target_page_id),
                        Object::Name(b"XYZ".to_vec()),
                        Object::Null,
                        Object::Real(f64::from(pdf_y)),
                        Object::Null,
                    ]),
                );
            }
        }
    }

    let annot_id = doc.new_object_id();
    doc.objects.insert(annot_id, Object::Dictionary(dict));
    Some(annot_id)
}

fn populate_freetext_metadata(
    dict: &mut Dictionary,
    content: &str,
    font_size: f32,
    text_color: [f32; 4],
    is_callout: bool,
    border_width: f32,
) {
    let r = text_color[0].clamp(0.0, 1.0);
    let g = text_color[1].clamp(0.0, 1.0);
    let b = text_color[2].clamp(0.0, 1.0);
    let hex = format!(
        "#{:02X}{:02X}{:02X}",
        (r * 255.0).round() as u8,
        (g * 255.0).round() as u8,
        (b * 255.0).round() as u8,
    );
    let has_non_ascii = !content.is_ascii();
    let pdf_font = if has_non_ascii { "STSong" } else { "Helv" };
    let css_font = if has_non_ascii {
        "SimSun,Helvetica,sans-serif"
    } else {
        "Helvetica,sans-serif"
    };

    dict.set("Subtype", Object::Name(b"FreeText".to_vec()));
    dict.set(
        "IT",
        Object::Name(if is_callout {
            b"FreeTextCallout".to_vec()
        } else {
            b"FreeText".to_vec()
        }),
    );
    dict.set(
        "Subj",
        encode_pdf_text_string(if is_callout { "Callout" } else { "Text Box" }),
    );
    dict.set("Contents", encode_pdf_text_string(content));
    dict.set("Q", Object::Integer(0));

    let da = format!("{r:.3} {g:.3} {b:.3} rg /{pdf_font} {font_size:.1} Tf");
    dict.set("DA", Object::String(da.into_bytes(), StringFormat::Literal));

    let ds = format!("font: {css_font} {font_size:.1}pt; text-align:left; color:{hex}");
    dict.set("DS", Object::String(ds.into_bytes(), StringFormat::Literal));
    dict.set(
        "RC",
        encode_pdf_text_string(&build_freetext_xhtml(content, css_font, font_size, &hex)),
    );

    let mut bs = Dictionary::new();
    bs.set("W", Object::Real(f64::from(border_width)));
    bs.set("S", Object::Name(b"S".to_vec()));
    dict.set("BS", Object::Dictionary(bs));
    dict.set("C", Object::Array(Vec::new()));
}

fn build_freetext_xhtml(content: &str, css_font: &str, font_size: f32, hex: &str) -> String {
    let mut xml = format!(
        "<?xml version=\"1.0\"?><body xmlns=\"http://www.w3.org/1999/xhtml\" \
         xmlns:xfa=\"http://www.xfa.org/schema/xfa-data/1.0/\" \
         xfa:APIVersion=\"Acrobat:11.0.0\" xfa:spec=\"2.0.2\" \
         style=\"font-size:{font_size:.1}pt;text-align:left;color:{hex};\
         font-family:{css_font};font-weight:normal;font-style:normal\">"
    );
    for line in content.split('\n') {
        xml.push_str("<p dir=\"ltr\">");
        for ch in line.chars() {
            match ch {
                '&' => xml.push_str("&amp;"),
                '<' => xml.push_str("&lt;"),
                '>' => xml.push_str("&gt;"),
                '"' => xml.push_str("&quot;"),
                '\'' => xml.push_str("&#39;"),
                other => xml.push(other),
            }
        }
        xml.push_str("</p>");
    }
    xml.push_str("</body>");
    xml
}

fn collect_line_curve_points(
    start: NormPoint,
    end: NormPoint,
    control_points: &[NormPoint],
    pt_tf: PaperFrame,
) -> Vec<Point> {
    let mut pts = Vec::with_capacity(control_points.len() + 2);
    pts.push(pt_tf.norm_to_screen(start));
    for cp in control_points {
        pts.push(pt_tf.norm_to_screen(*cp));
    }
    pts.push(pt_tf.norm_to_screen(end));
    pts
}

fn build_ink_list(pts: &[Point], basis: PagePdfBasis) -> Object {
    let mut stroke = Vec::with_capacity(pts.len() * 2);
    for pt in pts {
        let (x, y) = basis.visual_to_pdf(pt.x, pt.y);
        stroke.push(Object::Real(f64::from(x)));
        stroke.push(Object::Real(f64::from(y)));
    }
    Object::Array(vec![Object::Array(stroke)])
}

/// Emits a pure-vector ISO 32000-1 Form XObject (`/AP /N`) whose `/BBox` matches
/// the annotation's `/Rect` with identity `/Matrix` so coordinates equal PDF page space.
fn build_vector_appearance_stream(
    doc: &mut LopdfDoc,
    ann: &Annotation,
    basis: PagePdfBasis,
    pt_tf: PaperFrame,
    pdf_rect: [f32; 4],
    fonts: SharedPdfFonts,
) -> Option<ObjectId> {
    let style = ann.style;
    let op = style.opacity.clamp(0.02, 1.0);
    let mut ext_gstates: Dictionary = Dictionary::new();
    let mut xobjects: Dictionary = Dictionary::new();
    let mut needs_fonts = false;
    let mut stream = String::with_capacity(512);

    let add_gs = |ext: &mut Dictionary, name: &str, alpha: f32, multiply: bool| {
        let mut gs = Dictionary::new();
        gs.set("Type", Object::Name(b"ExtGState".to_vec()));
        gs.set("ca", Object::Real(f64::from(alpha.clamp(0.0, 1.0))));
        gs.set("CA", Object::Real(f64::from(alpha.clamp(0.0, 1.0))));
        if multiply {
            gs.set("BM", Object::Name(b"Multiply".to_vec()));
        } else {
            gs.set("BM", Object::Name(b"Normal".to_vec()));
        }
        ext.set(name, Object::Dictionary(gs));
    };

    let rot_info = (ann.rotation.abs() > 1e-5 && ann.supports_rotation()).then(|| {
        let c = ann.visual_bounds(pt_tf, basis.page_points).center();
        (pt_tf.vis_to_screen(c), ann.rotation)
    });

    match &ann.shape {
        Shape::Highlight { quads, kind } => {
            if quads.is_empty() {
                return None;
            }
            let [r, g, b, _] = style.color;
            match kind {
                TextMarkupKind::Highlight => {
                    add_gs(&mut ext_gstates, "GS0", op, true);
                    let _ = writeln!(stream, "q /GS0 gs {r:.3} {g:.3} {b:.3} rg");
                    let mut pw = PdfPathWriter::new(basis, None);
                    for (rect, radius) in paths::highlight_quads_screen(quads, pt_tf, 1.0) {
                        paths::emit_rounded_rect(&mut pw, rect, radius);
                    }
                    stream.push_str(&pw.finish());
                    stream.push_str("f Q\n");
                }
                TextMarkupKind::Underline => {
                    add_gs(&mut ext_gstates, "GS0", op, false);
                    let lw = style.stroke_width.clamp(1.0, 4.0);
                    let _ = writeln!(stream, "q /GS0 gs {r:.3} {g:.3} {b:.3} RG {lw:.2} w 1 J");
                    let mut pw = PdfPathWriter::new(basis, None);
                    for &(qa, qb) in quads {
                        let raw = paths::text_markup_rect_screen(qa, qb, pt_tf);
                        let y = paths::text_underline_y(raw, 1.0, false);
                        pw.move_to(raw.x, y);
                        pw.line_to(raw.x + raw.width, y);
                    }
                    stream.push_str(&pw.finish());
                    stream.push_str("S Q\n");
                }
                TextMarkupKind::Squiggly => {
                    add_gs(&mut ext_gstates, "GS0", op, false);
                    let lw = style.stroke_width.clamp(1.0, 3.0);
                    let _ = writeln!(
                        stream,
                        "q /GS0 gs {r:.3} {g:.3} {b:.3} RG {lw:.2} w 1 J 1 j"
                    );
                    let mut pw = PdfPathWriter::new(basis, None);
                    for &(qa, qb) in quads {
                        let raw = paths::text_markup_rect_screen(qa, qb, pt_tf);
                        let y = paths::text_underline_y(raw, 1.0, true);
                        paths::emit_squiggly_line(&mut pw, raw.x, raw.x + raw.width, y, 1.0);
                    }
                    stream.push_str(&pw.finish());
                    stream.push_str("S Q\n");
                }
                TextMarkupKind::Strikeout => {
                    add_gs(&mut ext_gstates, "GS0", op, false);
                    let lw = style.stroke_width.clamp(1.0, 3.5);
                    let _ = writeln!(stream, "q /GS0 gs {r:.3} {g:.3} {b:.3} RG {lw:.2} w 1 J");
                    let mut pw = PdfPathWriter::new(basis, None);
                    for &(qa, qb) in quads {
                        let raw = paths::text_markup_rect_screen(qa, qb, pt_tf);
                        let y = raw.y + raw.height * 0.52;
                        pw.move_to(raw.x, y);
                        pw.line_to(raw.x + raw.width, y);
                    }
                    stream.push_str(&pw.finish());
                    stream.push_str("S Q\n");
                }
                TextMarkupKind::TextColor => {
                    let mut gs = Dictionary::new();
                    gs.set("Type", Object::Name(b"ExtGState".to_vec()));
                    gs.set("ca", Object::Real(f64::from(op)));
                    gs.set("CA", Object::Real(f64::from(op)));
                    gs.set("BM", Object::Name(b"Screen".to_vec()));
                    ext_gstates.set("GS_SCREEN", Object::Dictionary(gs));

                    let _ = writeln!(stream, "q /GS_SCREEN gs {r:.3} {g:.3} {b:.3} rg");
                    let mut pw = PdfPathWriter::new(basis, None);
                    for &(qa, qb) in quads {
                        let raw = paths::text_markup_rect_screen(qa, qb, pt_tf);
                        if raw.width < 0.5 || raw.height < 0.5 {
                            continue;
                        }
                        paths::emit_rounded_rect(&mut pw, raw, 0.0);
                    }
                    stream.push_str(&pw.finish());
                    stream.push_str("f Q\n");
                }
            }
        }
        Shape::Rect { a, b } => {
            let p0 = pt_tf.norm_to_screen(*a);
            let p1 = pt_tf.norm_to_screen(*b);
            let rect = Rectangle::new(
                Point::new(p0.x.min(p1.x), p0.y.min(p1.y)),
                Size::new((p1.x - p0.x).abs(), (p1.y - p0.y).abs()),
            );
            let mut pw = PdfPathWriter::new(basis, rot_info);
            if style.rect_border == RectBorderStyle::Wavy {
                paths::emit_wavy_rect(&mut pw, rect, 1.0);
            } else if style.corner_radius > 0.25 {
                paths::emit_rounded_rect(&mut pw, rect, style.corner_radius);
            } else {
                paths::emit_rounded_rect(&mut pw, rect, 0.0);
            }
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, true);
        }
        Shape::Ellipse { a, b } => {
            let p0 = pt_tf.norm_to_screen(*a);
            let p1 = pt_tf.norm_to_screen(*b);
            let cx = (p0.x + p1.x) * 0.5;
            let cy = (p0.y + p1.y) * 0.5;
            let rx = (p1.x - p0.x).abs() * 0.5;
            let ry = (p1.y - p0.y).abs() * 0.5;
            let mut pw = PdfPathWriter::new(basis, rot_info);
            paths::emit_ellipse(&mut pw, cx, cy, rx, ry);
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, true);
        }
        Shape::Line {
            start,
            end,
            control_points,
        } => {
            let pts = collect_line_curve_points(*start, *end, control_points, pt_tf);
            let mut pw = PdfPathWriter::new(basis, rot_info);
            if control_points.is_empty() {
                paths::emit_polyline(&mut pw, &pts, false);
            } else {
                paths::emit_catmull_rom(&mut pw, &pts, false);
            }
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, false);
        }
        Shape::Arrow {
            start,
            end,
            control_points,
        } => {
            let ctrl = collect_line_curve_points(*start, *end, control_points, pt_tf);
            let sampled = if control_points.is_empty() {
                ctrl
            } else {
                paths::sample_catmull_rom(&ctrl, false, 14)
            };
            if let Some(tangents) = paths::polyline_end_tangents(&sampled) {
                let lw = style.stroke_width.max(0.75);
                let start_m =
                    paths::endpoint_cap_metrics(style.start_cap, lw, 1.0, tangents.total_len);
                let end_m = paths::endpoint_cap_metrics(style.end_cap, lw, 1.0, tangents.total_len);
                let trimmed = paths::trim_polyline_ends(
                    &sampled,
                    start_m.map_or(0.0, |m| m.shaft_trim),
                    end_m.map_or(0.0, |m| m.shaft_trim),
                );
                add_gs(&mut ext_gstates, "GS0", op, false);
                let [r, g, b, _] = style.color;
                let _ = writeln!(
                    stream,
                    "q /GS0 gs {r:.3} {g:.3} {b:.3} RG {r:.3} {g:.3} {b:.3} rg {lw:.2} w 1 J 1 j"
                );
                if trimmed.len() >= 2 {
                    let mut shaft_pw = PdfPathWriter::new(basis, rot_info);
                    paths::emit_polyline(&mut shaft_pw, &trimmed, false);
                    stream.push_str("q ");
                    write_dash_pattern(&mut stream, style);
                    stream.push_str(&shaft_pw.finish());
                    stream.push_str("S Q\n");
                }
                if let Some(m) = start_m {
                    let mut cap_pw = PdfPathWriter::new(basis, rot_info);
                    paths::emit_endpoint_cap(
                        &mut cap_pw,
                        sampled[0],
                        tangents.start_dir.0,
                        tangents.start_dir.1,
                        style.start_cap,
                        m.head_len,
                    );
                    stream.push_str(&cap_pw.finish());
                    stream.push_str(match m.mode {
                        paths::CapDrawMode::Filled => "f\n",
                        paths::CapDrawMode::Stroked => "S\n",
                    });
                }
                if let Some(m) = end_m {
                    let mut cap_pw = PdfPathWriter::new(basis, rot_info);
                    paths::emit_endpoint_cap(
                        &mut cap_pw,
                        *sampled.last().unwrap(),
                        tangents.end_dir.0,
                        tangents.end_dir.1,
                        style.end_cap,
                        m.head_len,
                    );
                    stream.push_str(&cap_pw.finish());
                    stream.push_str(match m.mode {
                        paths::CapDrawMode::Filled => "f\n",
                        paths::CapDrawMode::Stroked => "S\n",
                    });
                }
                stream.push_str("Q\n");
            }
        }
        Shape::Polygon { points, closed } => {
            let screen_pts: Vec<Point> = points.iter().map(|p| pt_tf.norm_to_screen(*p)).collect();
            let mut pw = PdfPathWriter::new(basis, rot_info);
            paths::emit_polyline(&mut pw, &screen_pts, *closed);
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, *closed);
        }
        Shape::Curve { points, closed } => {
            let screen_pts: Vec<Point> = points.iter().map(|p| pt_tf.norm_to_screen(*p)).collect();
            let mut pw = PdfPathWriter::new(basis, rot_info);
            paths::emit_catmull_rom(&mut pw, &screen_pts, *closed);
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, *closed);
        }
        Shape::Freehand { points } => {
            let screen_pts: Vec<Point> = points
                .iter()
                .map(|(p, _)| pt_tf.norm_to_screen(*p))
                .collect();
            let mut pw = PdfPathWriter::new(basis, rot_info);
            paths::emit_smooth_freehand(&mut pw, &screen_pts);
            let path_ops = pw.finish();
            emit_fill_and_stroke(&mut stream, &mut ext_gstates, &path_ops, style, false);
        }
        Shape::Text {
            anchor,
            kind,
            content,
        } => {
            needs_fonts = true;
            add_gs(&mut ext_gstates, "GS0", op, false);
            let p0 = pt_tf.norm_to_screen(*anchor);
            let (origin, max_w) = match *kind {
                TextKind::Point => (p0, f32::INFINITY),
                TextKind::Area { end } => {
                    let p1 = pt_tf.norm_to_screen(end);
                    (
                        Point::new(p0.x.min(p1.x), p0.y.min(p1.y)),
                        (p1.x - p0.x).abs().max(style.font_size * 2.0),
                    )
                }
            };
            let font_pt = style.font_size.clamp(6.0, 144.0);
            let [r, g, b, _] = style.color;
            if super::rich_text::has_rich_syntax(content) {
                let layout = super::rich_text::layout_rich_text_cached(
                    content,
                    super::rich_text::RichLayoutOptions {
                        font_px: font_pt,
                        max_width: max_w,
                        line_height: style.line_height,
                        paragraph_spacing: style.paragraph_spacing,
                        font_family: style.font_family,
                        allow_bubble_pills: false,
                    },
                );
                let ink = Color::from_rgba(r, g, b, op);
                stream.push_str("/Tx BMC\n");
                emit_rich_layout_to_pdf_stream(
                    &mut stream,
                    &mut ext_gstates,
                    &layout,
                    origin,
                    None,
                    super::rich_text::RichPalette::from_ink(ink),
                    basis,
                    rot_info,
                );
                stream.push_str("EMC\n");
            } else {
                let (paragraphs, _) = layout_text_paragraphs_with_font(
                    content,
                    font_pt,
                    max_w,
                    style.line_height,
                    style.paragraph_spacing,
                    style.font_family,
                );
                let _ = writeln!(stream, "/Tx BMC\nq /GS0 gs {r:.3} {g:.3} {b:.3} rg");
                let line_step = font_pt * style.line_height.max(1.0);
                for para in paragraphs {
                    let wrapped = wrap_pdf_lines(para.text, max_w, font_pt);
                    for (line_idx, line) in wrapped.into_iter().enumerate() {
                        if line.is_empty() {
                            continue;
                        }
                        let vy =
                            origin.y + para.y_offset + line_idx as f32 * line_step + font_pt * 0.85;
                        write_pdf_text_line(
                            &mut stream,
                            &line,
                            origin.x,
                            vy,
                            font_pt,
                            basis,
                            rot_info,
                        );
                    }
                }
                stream.push_str("Q\nEMC\n");
            }
        }
        Shape::Bubble {
            anchor,
            kind,
            tail,
            content,
        } => {
            needs_fonts = true;
            let font_pt = style.font_size.clamp(6.0, 72.0);
            let p0 = pt_tf.norm_to_screen(*anchor);
            let (max_body_w, min_body_h, tl) = match *kind {
                TextKind::Point => (None, 0.0, p0),
                TextKind::Area { end } => {
                    let p1 = pt_tf.norm_to_screen(end);
                    (
                        Some((p1.x - p0.x).abs().max(font_pt * 3.0)),
                        (p1.y - p0.y).abs(),
                        Point::new(p0.x.min(p1.x), p0.y.min(p1.y)),
                    )
                }
            };
            let layout = layout_bubble_with_font(
                content,
                font_pt,
                max_body_w,
                min_body_h,
                style.font_family,
            );
            let body = Rectangle::new(tl, layout.body_size);
            let metrics = BubbleMetrics::for_font(font_pt);
            let bp = BubblePalette::from_style(style);

            add_gs(&mut ext_gstates, "GS0", bp.bg.a.clamp(0.05, 1.0), false);
            add_gs(
                &mut ext_gstates,
                "GS_BORDER",
                bp.border.a.clamp(0.05, 1.0),
                false,
            );
            add_gs(
                &mut ext_gstates,
                "GS_TEXT",
                bp.text.a.clamp(0.05, 1.0),
                false,
            );
            add_gs(
                &mut ext_gstates,
                "GS_SOFT",
                bp.soft_pill_bg.a.clamp(0.02, 1.0),
                false,
            );
            add_gs(
                &mut ext_gstates,
                "GS_SOLID",
                bp.solid_pill_bg.a.clamp(0.05, 1.0),
                false,
            );

            // 1. Bubble body + concave beak fill & border
            let mut body_pw = PdfPathWriter::new(basis, rot_info);
            paths::emit_bubble(&mut body_pw, body, *tail, metrics, 0.0);
            let body_ops = body_pw.finish();
            let _ = writeln!(
                stream,
                "q /GS0 gs {:.3} {:.3} {:.3} rg\n{}f Q",
                bp.bg.r, bp.bg.g, bp.bg.b, body_ops
            );
            let _ = writeln!(
                stream,
                "q /GS_BORDER gs {:.3} {:.3} {:.3} RG 0.8 w\n{}S Q",
                bp.border.r, bp.border.g, bp.border.b, body_ops
            );

            // 2. Bubble text & inline pills inside `/Tx BMC ... EMC`
            if let Some(rich) = &layout.rich {
                stream.push_str("/Tx BMC\n");
                emit_rich_layout_to_pdf_stream(
                    &mut stream,
                    &mut ext_gstates,
                    rich,
                    Point::new(body.x + metrics.pad_x, body.y + metrics.pad_y),
                    None,
                    super::rich_text::RichPalette::from_bubble(bp),
                    basis,
                    rot_info,
                );
                stream.push_str("EMC\n");
            } else {
                stream.push_str("/Tx BMC\nq\n");
                for item in &layout.items {
                    match item {
                        LaidOutItem::Text { text, pos } => {
                            let _ = writeln!(
                                stream,
                                "/GS_TEXT gs {:.3} {:.3} {:.3} rg",
                                bp.text.r, bp.text.g, bp.text.b
                            );
                            write_pdf_text_line(
                                &mut stream,
                                text,
                                body.x + pos.x,
                                body.y + pos.y + font_pt * 0.85,
                                font_pt,
                                basis,
                                rot_info,
                            );
                        }
                        LaidOutItem::Pill {
                            text,
                            rect,
                            solid,
                            text_pos,
                        } => {
                            let abs_rect = Rectangle::new(
                                Point::new(body.x + rect.x, body.y + rect.y),
                                rect.size(),
                            );
                            let (gs_name, bg_c, tx_c) = if *solid {
                                ("GS_SOLID", bp.solid_pill_bg, bp.solid_pill_text)
                            } else {
                                ("GS_SOFT", bp.soft_pill_bg, bp.soft_pill_text)
                            };
                            let mut pill_pw = PdfPathWriter::new(basis, rot_info);
                            paths::emit_rounded_rect(
                                &mut pill_pw,
                                abs_rect,
                                abs_rect.height * 0.45,
                            );
                            let _ = writeln!(
                                stream,
                                "q /{gs_name} gs {:.3} {:.3} {:.3} rg\n{}f Q",
                                bg_c.r,
                                bg_c.g,
                                bg_c.b,
                                pill_pw.finish()
                            );
                            let pill_font = (font_pt * 0.86).max(6.0);
                            let _ = writeln!(
                                stream,
                                "/GS_TEXT gs {:.3} {:.3} {:.3} rg",
                                tx_c.r, tx_c.g, tx_c.b
                            );
                            write_pdf_text_line(
                                &mut stream,
                                text,
                                body.x + text_pos.x,
                                body.y + text_pos.y + pill_font * 0.85,
                                pill_font,
                                basis,
                                rot_info,
                            );
                        }
                    }
                }
                stream.push_str("Q\nEMC\n");
            }
        }
        Shape::MarginNote {
            quads,
            box_a,
            box_b,
            content,
            control_points,
            highlight_side,
            box_side,
        } => {
            needs_fonts = true;
            let [r, g, b, _] = style.color;
            let (card, text_rect, metrics) =
                margin_note_card_layout(*box_a, *box_b, content, style, pt_tf);

            // 1. Source text highlight (Multiply blend)
            if !quads.is_empty() {
                add_gs(&mut ext_gstates, "GS_HL", 0.36 * op, true);
                let _ = writeln!(stream, "q /GS_HL gs {r:.3} {g:.3} {b:.3} rg");
                let mut hl_pw = PdfPathWriter::new(basis, None);
                for (qrect, rad) in paths::highlight_quads_screen(quads, pt_tf, 1.0) {
                    paths::emit_rounded_rect(&mut hl_pw, qrect, rad);
                }
                stream.push_str(&hl_pw.finish());
                stream.push_str("f Q\n");
            }

            // 2. Curved leader line + endpoint dots
            add_gs(&mut ext_gstates, "GS_FULL", op, false);
            if let Some(leader) = margin_note_leader_geometry(
                quads,
                card,
                control_points,
                *highlight_side,
                *box_side,
                pt_tf,
            ) {
                let mut lead_pw = PdfPathWriter::new(basis, None);
                if leader.control_points.is_empty() {
                    let (c1, c2) = leader.auto_bezier_handles();
                    lead_pw.move_to(leader.start.x, leader.start.y);
                    lead_pw.cubic_to(c1.x, c1.y, c2.x, c2.y, leader.end.x, leader.end.y);
                } else {
                    let mut pts = Vec::with_capacity(leader.control_points.len() + 2);
                    pts.push(leader.start);
                    pts.extend_from_slice(&leader.control_points);
                    pts.push(leader.end);
                    paths::emit_catmull_rom(&mut lead_pw, &pts, false);
                }
                let _ = writeln!(
                    stream,
                    "q /GS_FULL gs {r:.3} {g:.3} {b:.3} RG 1.4 w 1 J 1 j\n{}S Q",
                    lead_pw.finish()
                );

                let mut dots_pw = PdfPathWriter::new(basis, None);
                paths::emit_ellipse(&mut dots_pw, leader.start.x, leader.start.y, 2.4, 2.4);
                paths::emit_ellipse(&mut dots_pw, leader.end.x, leader.end.y, 2.4, 2.4);
                let _ = writeln!(
                    stream,
                    "q /GS_FULL gs {r:.3} {g:.3} {b:.3} rg\n{}f Q",
                    dots_pw.finish()
                );
            }

            // 3. Comment card background, left accent bar & subtle border
            let mut card_pw = PdfPathWriter::new(basis, None);
            paths::emit_rounded_rect(&mut card_pw, card, metrics.radius);
            let card_ops = card_pw.finish();
            let _ = writeln!(
                stream,
                "q /GS_FULL gs 0.992 0.993 0.996 rg\n{}f Q",
                card_ops
            );
            let accent_rect = Rectangle::new(
                Point::new(card.x, card.y),
                Size::new(metrics.accent_bar, card.height),
            );
            let mut bar_pw = PdfPathWriter::new(basis, None);
            paths::emit_rounded_rect(&mut bar_pw, accent_rect, metrics.accent_bar * 0.5);
            let _ = writeln!(
                stream,
                "q /GS_FULL gs {r:.3} {g:.3} {b:.3} rg\n{}f Q",
                bar_pw.finish()
            );
            let _ = writeln!(
                stream,
                "q /GS_FULL gs {r:.3} {g:.3} {b:.3} RG 0.85 w\n{}S Q",
                card_ops
            );

            // 4. Note text inside `/Tx BMC ... EMC` (supports Markdown + LaTeX)
            let font_pt = metrics.font_px.clamp(6.0, 72.0);
            if super::rich_text::has_rich_syntax(content) {
                let layout = super::rich_text::layout_rich_text_cached(
                    content,
                    super::rich_text::RichLayoutOptions {
                        font_px: font_pt,
                        max_width: text_rect.width,
                        line_height: metrics.line_height,
                        paragraph_spacing: style.paragraph_spacing,
                        font_family: style.font_family,
                        allow_bubble_pills: false,
                    },
                );
                let ink = Color::from_rgba(0.14, 0.15, 0.17, op);
                stream.push_str("/Tx BMC\n");
                emit_rich_layout_to_pdf_stream(
                    &mut stream,
                    &mut ext_gstates,
                    &layout,
                    text_rect.position(),
                    Some(text_rect.height),
                    super::rich_text::RichPalette::from_ink(ink),
                    basis,
                    None,
                );
                stream.push_str("EMC\n");
            } else {
                let (paragraphs, _) = layout_text_paragraphs_with_font(
                    content,
                    font_pt,
                    text_rect.width,
                    metrics.line_height,
                    style.paragraph_spacing,
                    style.font_family,
                );
                let _ = writeln!(stream, "/Tx BMC\nq /GS_FULL gs 0.140 0.150 0.170 rg");
                let line_step = font_pt * metrics.line_height;
                for para in paragraphs {
                    let wrapped = wrap_pdf_lines(para.text, text_rect.width, font_pt);
                    for (line_idx, line) in wrapped.into_iter().enumerate() {
                        if line.is_empty() {
                            continue;
                        }
                        let vy = text_rect.y
                            + para.y_offset
                            + line_idx as f32 * line_step
                            + font_pt * 0.85;
                        write_pdf_text_line(
                            &mut stream,
                            &line,
                            text_rect.x,
                            vy,
                            font_pt,
                            basis,
                            None,
                        );
                    }
                }
                stream.push_str("Q\nEMC\n");
            }
        }
        Shape::Image { a, b, png, .. } => {
            let rgba = image::load_from_memory_with_format(png.as_slice(), image::ImageFormat::Png)
                .ok()?
                .to_rgba8();
            let (img_w, img_h) = rgba.dimensions();
            if img_w == 0 || img_h == 0 {
                return None;
            }
            let pixel_count = (img_w as usize) * (img_h as usize);
            let mut rgb_bytes = Vec::with_capacity(pixel_count * 3);
            let mut alpha_bytes = Vec::with_capacity(pixel_count);
            let mut has_alpha = false;
            for px in rgba.as_raw().chunks_exact(4) {
                rgb_bytes.push(px[0]);
                rgb_bytes.push(px[1]);
                rgb_bytes.push(px[2]);
                alpha_bytes.push(px[3]);
                if px[3] < 255 {
                    has_alpha = true;
                }
            }

            let smask_id = if has_alpha {
                let id = doc.new_object_id();
                let mut sm = Dictionary::new();
                sm.set("Type", Object::Name(b"XObject".to_vec()));
                sm.set("Subtype", Object::Name(b"Image".to_vec()));
                sm.set("Width", Object::Integer(img_w as i64));
                sm.set("Height", Object::Integer(img_h as i64));
                sm.set("ColorSpace", Object::Name(b"DeviceGray".to_vec()));
                sm.set("BitsPerComponent", Object::Integer(8));
                doc.objects
                    .insert(id, Object::Stream(Stream::new(sm, alpha_bytes)));
                Some(id)
            } else {
                None
            };

            let img_id = doc.new_object_id();
            let mut img_dict = Dictionary::new();
            img_dict.set("Type", Object::Name(b"XObject".to_vec()));
            img_dict.set("Subtype", Object::Name(b"Image".to_vec()));
            img_dict.set("Width", Object::Integer(img_w as i64));
            img_dict.set("Height", Object::Integer(img_h as i64));
            img_dict.set("ColorSpace", Object::Name(b"DeviceRGB".to_vec()));
            img_dict.set("BitsPerComponent", Object::Integer(8));
            if let Some(sm) = smask_id {
                img_dict.set("SMask", Object::Reference(sm));
            }
            doc.objects
                .insert(img_id, Object::Stream(Stream::new(img_dict, rgb_bytes)));
            xobjects.set("Im0", Object::Reference(img_id));

            let p0 = pt_tf.norm_to_screen(*a);
            let p1 = pt_tf.norm_to_screen(*b);
            let x0 = p0.x.min(p1.x);
            let y0 = p0.y.min(p1.y);
            let x1 = p0.x.max(p1.x);
            let y1 = p0.y.max(p1.y);

            let map_corner = |x: f32, y: f32| -> (f32, f32) {
                let (rx, ry) = if let Some((c, angle)) = rot_info {
                    let dx = x - c.x;
                    let dy = y - c.y;
                    let (cos, sin) = (angle.cos(), angle.sin());
                    (c.x + dx * cos - dy * sin, c.y + dx * sin + dy * cos)
                } else {
                    (x, y)
                };
                basis.visual_to_pdf(rx, ry)
            };
            let bl = map_corner(x0, y1);
            let br = map_corner(x1, y1);
            let tl = map_corner(x0, y0);
            let m = [
                br.0 - bl.0,
                br.1 - bl.1,
                tl.0 - bl.0,
                tl.1 - bl.1,
                bl.0,
                bl.1,
            ];
            add_gs(&mut ext_gstates, "GS0", op, false);
            let _ = writeln!(
                stream,
                "q /GS0 gs {:.3} {:.3} {:.3} {:.3} {:.3} {:.3} cm /Im0 Do Q",
                m[0], m[1], m[2], m[3], m[4], m[5]
            );
        }
        Shape::StickyNote { anchor, .. } => {
            // Render ONLY the compact icon badge in `/Subtype /Text`'s `/AP /N`
            // (source highlight quads are emitted as a standalone `/Subtype /Highlight`
            // so external PDF readers never drift or double-render the icon on zoom).
            let [r, g, b, _] = style.color;
            add_gs(&mut ext_gstates, "GS_FULL", op, false);
            let badge = sticky_note_badge_rect(*anchor, pt_tf);
            let mut body_pw = PdfPathWriter::new(basis, None);
            paths::emit_sticky_note_badge(&mut body_pw, badge);
            let body_ops = body_pw.finish();
            let br = (r * 0.64).clamp(0.0, 1.0);
            let bg = (g * 0.56).clamp(0.0, 1.0);
            let bb = (b * 0.40).clamp(0.0, 1.0);
            let _ = writeln!(
                stream,
                "q /GS_FULL gs {r:.3} {g:.3} {b:.3} rg\n{body_ops}f Q"
            );
            let _ = writeln!(
                stream,
                "q /GS_FULL gs {br:.3} {bg:.3} {bb:.3} RG 0.85 w 1 j\n{body_ops}S Q"
            );
            let mut lines_pw = PdfPathWriter::new(basis, None);
            paths::emit_sticky_note_lines(&mut lines_pw, badge);
            let _ = writeln!(
                stream,
                "q /GS_FULL gs 1.000 1.000 1.000 RG 0.95 w 1 J\n{}S Q",
                lines_pw.finish()
            );
        }
        Shape::InternalLink { quads, .. } => {
            if quads.is_empty() {
                return None;
            }
            // Pure `#0000FF` hyperlink text via PDF `/BM /Screen` optical blending:
            // white page paper stays 100% transparent (no background block, no underline)
            // while dark text turns crisp pure blue without touching the page content stream.
            let [r, g, b, _] = style.color;
            let mut gs = Dictionary::new();
            gs.set("Type", Object::Name(b"ExtGState".to_vec()));
            gs.set("ca", Object::Real(f64::from(op)));
            gs.set("CA", Object::Real(f64::from(op)));
            gs.set("BM", Object::Name(b"Screen".to_vec()));
            ext_gstates.set("GS_SCREEN", Object::Dictionary(gs));

            let _ = writeln!(stream, "q /GS_SCREEN gs {r:.3} {g:.3} {b:.3} rg");
            let mut pw = PdfPathWriter::new(basis, None);
            for &(qa, qb) in quads {
                let raw = paths::text_markup_rect_screen(qa, qb, pt_tf);
                if raw.width < 0.5 || raw.height < 0.5 {
                    continue;
                }
                paths::emit_rounded_rect(&mut pw, raw, 0.0);
            }
            stream.push_str(&pw.finish());
            stream.push_str("f Q\n");
        }
    }

    let mut resources = Dictionary::new();
    if !ext_gstates.is_empty() {
        resources.set("ExtGState", Object::Dictionary(ext_gstates));
    }
    if !xobjects.is_empty() {
        resources.set("XObject", Object::Dictionary(xobjects));
    }
    if needs_fonts {
        let mut fdict = Dictionary::new();
        fdict.set("Helv", Object::Reference(fonts.helv_id));
        fdict.set("STSong", Object::Reference(fonts.cjk_id));
        resources.set("Font", Object::Dictionary(fdict));
    }

    let mut form_dict = Dictionary::new();
    form_dict.set("Type", Object::Name(b"XObject".to_vec()));
    form_dict.set("Subtype", Object::Name(b"Form".to_vec()));
    form_dict.set("FormType", Object::Integer(1));
    form_dict.set(
        "BBox",
        Object::Array(vec![
            Object::Real(f64::from(pdf_rect[0])),
            Object::Real(f64::from(pdf_rect[1])),
            Object::Real(f64::from(pdf_rect[2])),
            Object::Real(f64::from(pdf_rect[3])),
        ]),
    );
    form_dict.set(
        "Matrix",
        Object::Array(vec![
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
            Object::Integer(1),
            Object::Integer(0),
            Object::Integer(0),
        ]),
    );
    if !resources.is_empty() {
        form_dict.set("Resources", Object::Dictionary(resources));
    }

    let ap_id = doc.new_object_id();
    doc.objects.insert(
        ap_id,
        Object::Stream(Stream::new(form_dict, stream.into_bytes())),
    );
    Some(ap_id)
}

fn emit_fill_and_stroke(
    stream: &mut String,
    ext_gstates: &mut Dictionary,
    path_ops: &str,
    style: AnnotationStyle,
    allow_fill: bool,
) {
    let op = style.opacity.clamp(0.02, 1.0);
    if allow_fill && style.fill_enabled {
        let fill_alpha = (style.fill_color[3].clamp(0.0, 1.0) * op).clamp(0.02, 1.0);
        let mut gs = Dictionary::new();
        gs.set("Type", Object::Name(b"ExtGState".to_vec()));
        gs.set("ca", Object::Real(f64::from(fill_alpha)));
        gs.set("CA", Object::Real(f64::from(fill_alpha)));
        ext_gstates.set("GS_FILL", Object::Dictionary(gs));
        let [fr, fg, fb, _] = style.fill_color;
        let _ = writeln!(
            stream,
            "q /GS_FILL gs {fr:.3} {fg:.3} {fb:.3} rg\n{path_ops}f Q"
        );
    }
    if style.stroke_width > 0.05 {
        let mut gs = Dictionary::new();
        gs.set("Type", Object::Name(b"ExtGState".to_vec()));
        gs.set("ca", Object::Real(f64::from(op)));
        gs.set("CA", Object::Real(f64::from(op)));
        ext_gstates.set("GS_STROKE", Object::Dictionary(gs));
        let [sr, sg, sb, _] = style.color;
        let lw = style.stroke_width.max(0.25);
        let _ = writeln!(
            stream,
            "q /GS_STROKE gs {sr:.3} {sg:.3} {sb:.3} RG {lw:.2} w 1 J 1 j"
        );
        write_dash_pattern(stream, style);
        stream.push_str(path_ops);
        stream.push_str("S Q\n");
    }
}

fn write_dash_pattern(stream: &mut String, style: AnnotationStyle) {
    if let Some(segs) = paths::dash_segments(
        style.stroke_pattern,
        style.stroke_width.max(1.0),
        style.dash_scale,
    ) {
        stream.push('[');
        for (i, seg) in segs.iter().enumerate() {
            if i > 0 {
                stream.push(' ');
            }
            let _ = write!(stream, "{:.2}", seg.max(0.5));
        }
        stream.push_str("] 0 d\n");
    }
}

/// Wraps a paragraph into visual lines within `max_width` PDF points using fast
/// character-width estimation (ASCII ≈ 0.54em, CJK ≈ 1.0em).
fn wrap_pdf_lines(para: &str, max_width: f32, font_pt: f32) -> Vec<String> {
    if !max_width.is_finite() || para.is_empty() {
        return vec![para.to_owned()];
    }
    let limit = max_width.max(font_pt);
    let mut lines = Vec::new();
    let mut current = String::new();
    let mut cur_w = 0.0_f32;
    for ch in para.chars() {
        let cw = if ch.is_ascii() {
            if ch == ' ' || ch == 'i' || ch == 'l' || ch == '!' || ch == '.' || ch == ',' {
                font_pt * 0.30
            } else {
                font_pt * 0.55
            }
        } else {
            font_pt * 1.0
        };
        if !current.is_empty() && cur_w + cw > limit {
            lines.push(std::mem::take(&mut current));
            cur_w = 0.0;
        }
        current.push(ch);
        cur_w += cw;
    }
    if !current.is_empty() || lines.is_empty() {
        lines.push(current);
    }
    lines
}

/// Emits a single visual text line into the PDF content stream, seamlessly
/// switching between `/Helv` (WinAnsi ASCII runs) and `/STSong` (UTF-16BE hex
/// runs) so mixed English + CJK lines render crisply and stay 100% vector.
fn write_pdf_text_line(
    stream: &mut String,
    line: &str,
    vx: f32,
    vy: f32,
    font_pt: f32,
    basis: PagePdfBasis,
    rot: Option<(Point, f32)>,
) {
    let (rx, ry, cos, sin) = if let Some((c, angle)) = rot {
        let (cos, sin) = (angle.cos(), angle.sin());
        let dx = vx - c.x;
        let dy = vy - c.y;
        (
            c.x + dx * cos - dy * sin,
            c.y + dx * sin + dy * cos,
            cos,
            sin,
        )
    } else {
        (vx, vy, 1.0, 0.0)
    };
    let (bx, by) = basis.visual_to_pdf(rx, ry);
    // Visual right vector `(cos, sin)` -> PDF advance axis `(a, b)`;
    // visual up vector `(sin, -cos)` -> PDF glyph-up axis `(c, d)`.
    let a = basis.x_axis.0 * cos + basis.y_axis.0 * sin;
    let b = basis.x_axis.1 * cos + basis.y_axis.1 * sin;
    let c = basis.x_axis.0 * sin - basis.y_axis.0 * cos;
    let d = basis.x_axis.1 * sin - basis.y_axis.1 * cos;

    let _ = writeln!(stream, "BT {a:.4} {b:.4} {c:.4} {d:.4} {bx:.3} {by:.3} Tm");
    let mut chars = line.chars().peekable();
    while let Some(&first) = chars.peek() {
        let ascii_run = first.is_ascii() && (0x20..=0x7E).contains(&(first as u32));
        let mut run = String::new();
        while let Some(&ch) = chars.peek() {
            let is_a = ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32));
            if is_a != ascii_run {
                break;
            }
            run.push(ch);
            chars.next();
        }
        if ascii_run {
            let _ = write!(stream, "/Helv {font_pt:.2} Tf (");
            for ch in run.chars() {
                match ch {
                    '\\' | '(' | ')' => {
                        stream.push('\\');
                        stream.push(ch);
                    }
                    other => stream.push(other),
                }
            }
            stream.push_str(") Tj\n");
        } else {
            let _ = write!(stream, "/STSong {font_pt:.2} Tf <");
            for unit in run.encode_utf16() {
                let _ = write!(stream, "{unit:04X}");
            }
            stream.push_str("> Tj\n");
        }
    }
    stream.push_str("ET\n");
}

/// Emits a cached Markdown + LaTeX [`RichDocLayout`] as pure-vector PDF drawing
/// & text operators inside an annotation's `/AP /N` Form XObject stream.
#[allow(clippy::too_many_arguments)]
fn emit_rich_layout_to_pdf_stream(
    stream: &mut String,
    ext_gstates: &mut Dictionary,
    layout: &super::rich_text::RichDocLayout,
    origin: Point,
    clip_height: Option<f32>,
    palette: super::rich_text::RichPalette,
    basis: PagePdfBasis,
    rot: Option<(Point, f32)>,
) {
    use super::rich_text::{RichOp, RichTone};

    let ensure_tone_gs = |ext: &mut Dictionary, tone: RichTone, alpha: f32| -> &'static str {
        let name = match tone {
            RichTone::Primary => "GS_RP",
            RichTone::Muted => "GS_RM",
            RichTone::CodeBg => "GS_RC",
            RichTone::Rule => "GS_RR",
            RichTone::SoftPillBg => "GS_RSPB",
            RichTone::SoftPillText => "GS_RSPT",
            RichTone::SolidPillBg => "GS_RLPB",
            RichTone::SolidPillText => "GS_RLPT",
        };
        if ext.get(name.as_bytes()).is_err() {
            let mut gs = Dictionary::new();
            gs.set("Type", Object::Name(b"ExtGState".to_vec()));
            gs.set("ca", Object::Real(f64::from(alpha.clamp(0.01, 1.0))));
            gs.set("CA", Object::Real(f64::from(alpha.clamp(0.01, 1.0))));
            gs.set("BM", Object::Name(b"Normal".to_vec()));
            ext.set(name, Object::Dictionary(gs));
        }
        name
    };

    let max_y = clip_height.map(|h| origin.y + h);
    for op in &layout.ops {
        match op {
            RichOp::FillRoundedRect { rect, radius, tone } => {
                let y = origin.y + rect.y;
                if max_y.is_some_and(|my| y >= my) {
                    continue;
                }
                let c = palette.color(*tone);
                let gs = ensure_tone_gs(ext_gstates, *tone, c.a);
                let abs = Rectangle::new(Point::new(origin.x + rect.x, y), rect.size());
                let mut pw = PdfPathWriter::new(basis, rot);
                paths::emit_rounded_rect(&mut pw, abs, *radius);
                let _ = writeln!(
                    stream,
                    "q /{gs} gs {:.3} {:.3} {:.3} rg\n{}f Q",
                    c.r,
                    c.g,
                    c.b,
                    pw.finish()
                );
            }
            RichOp::Line {
                from,
                to,
                width,
                tone,
            } => {
                let y0 = origin.y + from.y;
                let y1 = origin.y + to.y;
                if max_y.is_some_and(|my| y0.min(y1) >= my) {
                    continue;
                }
                let c = palette.color(*tone);
                let gs = ensure_tone_gs(ext_gstates, *tone, c.a);
                let mut pw = PdfPathWriter::new(basis, rot);
                pw.move_to(origin.x + from.x, y0);
                pw.line_to(origin.x + to.x, y1);
                let _ = writeln!(
                    stream,
                    "q /{gs} gs {:.3} {:.3} {:.3} RG {:.2} w 1 J\n{}S Q",
                    c.r,
                    c.g,
                    c.b,
                    width.max(0.5),
                    pw.finish()
                );
            }
            RichOp::Polyline {
                points,
                width,
                tone,
            } => {
                if points.len() < 2 {
                    continue;
                }
                let shifted: Vec<Point> = points
                    .iter()
                    .map(|p| Point::new(origin.x + p.x, origin.y + p.y))
                    .collect();
                if max_y.is_some_and(|my| shifted.iter().all(|p| p.y >= my)) {
                    continue;
                }
                let c = palette.color(*tone);
                let gs = ensure_tone_gs(ext_gstates, *tone, c.a);
                let mut pw = PdfPathWriter::new(basis, rot);
                paths::emit_polyline(&mut pw, &shifted, false);
                let _ = writeln!(
                    stream,
                    "q /{gs} gs {:.3} {:.3} {:.3} RG {:.2} w 1 J 1 j\n{}S Q",
                    c.r,
                    c.g,
                    c.b,
                    width.max(0.5),
                    pw.finish()
                );
            }
            RichOp::Text {
                text,
                pos,
                font_px,
                style,
                tone,
            } => {
                let y = origin.y + pos.y;
                if text.is_empty() || max_y.is_some_and(|my| y >= my) {
                    continue;
                }
                let c = palette.color(*tone);
                let gs = ensure_tone_gs(ext_gstates, *tone, c.a);
                let font_pt = font_px.clamp(4.5, 144.0);
                let vx = origin.x + pos.x;
                let vy = y + font_pt * 0.85;
                let _ = write!(stream, "q /{gs} gs {:.3} {:.3} {:.3} rg ", c.r, c.g, c.b);
                if style.bold {
                    let bold_w = (font_pt * 0.032).clamp(0.25, 1.1);
                    let _ = write!(
                        stream,
                        "{:.3} {:.3} {:.3} RG {bold_w:.2} w 2 Tr ",
                        c.r, c.g, c.b
                    );
                }
                stream.push('\n');
                write_pdf_text_line_styled(stream, text, vx, vy, font_pt, style.italic, basis, rot);
                stream.push_str("Q\n");
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_pdf_text_line_styled(
    stream: &mut String,
    line: &str,
    vx: f32,
    vy: f32,
    font_pt: f32,
    italic: bool,
    basis: PagePdfBasis,
    rot: Option<(Point, f32)>,
) {
    if !italic {
        write_pdf_text_line(stream, line, vx, vy, font_pt, basis, rot);
        return;
    }
    let (rx, ry, cos, sin) = if let Some((c, angle)) = rot {
        let (cos, sin) = (angle.cos(), angle.sin());
        let dx = vx - c.x;
        let dy = vy - c.y;
        (
            c.x + dx * cos - dy * sin,
            c.y + dx * sin + dy * cos,
            cos,
            sin,
        )
    } else {
        (vx, vy, 1.0, 0.0)
    };
    let (bx, by) = basis.visual_to_pdf(rx, ry);
    let skew = 0.21_f32;
    let a = basis.x_axis.0 * cos + basis.y_axis.0 * sin;
    let b = basis.x_axis.1 * cos + basis.y_axis.1 * sin;
    let up_x = basis.x_axis.0 * sin - basis.y_axis.0 * cos;
    let up_y = basis.x_axis.1 * sin - basis.y_axis.1 * cos;
    let c = up_x + a * skew;
    let d = up_y + b * skew;

    let _ = writeln!(stream, "BT {a:.4} {b:.4} {c:.4} {d:.4} {bx:.3} {by:.3} Tm");
    let mut chars = line.chars().peekable();
    while let Some(&first) = chars.peek() {
        let ascii_run = first.is_ascii() && (0x20..=0x7E).contains(&(first as u32));
        let mut run = String::new();
        while let Some(&ch) = chars.peek() {
            let is_a = ch.is_ascii() && (0x20..=0x7E).contains(&(ch as u32));
            if is_a != ascii_run {
                break;
            }
            run.push(ch);
            chars.next();
        }
        if ascii_run {
            let _ = write!(stream, "/Helv {font_pt:.2} Tf (");
            for ch in run.chars() {
                match ch {
                    '\\' | '(' | ')' => {
                        stream.push('\\');
                        stream.push(ch);
                    }
                    other => stream.push(other),
                }
            }
            stream.push_str(") Tj\n");
        } else {
            let _ = write!(stream, "/STSong {font_pt:.2} Tf <");
            for unit in run.encode_utf16() {
                let _ = write!(stream, "{unit:04X}");
            }
            stream.push_str("> Tj\n");
        }
    }
    stream.push_str("ET\n");
}

fn color_array(rgba: [f32; 4]) -> Object {
    Object::Array(vec![
        Object::Real(f64::from(rgba[0].clamp(0.0, 1.0))),
        Object::Real(f64::from(rgba[1].clamp(0.0, 1.0))),
        Object::Real(f64::from(rgba[2].clamp(0.0, 1.0))),
    ])
}

fn build_border_style(style: AnnotationStyle) -> Dictionary {
    let mut bs = Dictionary::new();
    bs.set("W", Object::Real(f64::from(style.stroke_width.max(0.0))));
    if style.stroke_pattern == StrokePattern::Solid {
        bs.set("S", Object::Name(b"S".to_vec()));
    } else {
        bs.set("S", Object::Name(b"D".to_vec()));
        if let Some(segs) = paths::dash_segments(
            style.stroke_pattern,
            style.stroke_width.max(1.0),
            style.dash_scale,
        ) {
            bs.set(
                "D",
                Object::Array(
                    segs.into_iter()
                        .map(|v| Object::Real(f64::from(v.max(0.5))))
                        .collect(),
                ),
            );
        }
    }
    bs
}

fn endpoint_to_pdf_name(cap: EndpointStyle) -> &'static [u8] {
    match cap {
        EndpointStyle::None => b"None",
        EndpointStyle::Triangle | EndpointStyle::Stealth => b"ClosedArrow",
        EndpointStyle::OpenArrow => b"OpenArrow",
        EndpointStyle::Circle => b"Circle",
        EndpointStyle::Diamond => b"Diamond",
        EndpointStyle::Bar => b"Butt",
    }
}

fn build_quad_points(quads: &[(NormPoint, NormPoint)], basis: PagePdfBasis) -> Vec<Object> {
    let mut out = Vec::with_capacity(quads.len() * 8);
    for &(a, b) in quads {
        let x0 = a.x.min(b.x);
        let y0 = a.y.min(b.y);
        let x1 = a.x.max(b.x);
        let y1 = a.y.max(b.y);
        // ISO 32000-1 QuadPoints order: Top-Left, Top-Right, Bottom-Left, Bottom-Right.
        let tl = basis.norm_to_pdf(NormPoint::new(x0, y0));
        let tr = basis.norm_to_pdf(NormPoint::new(x1, y0));
        let bl = basis.norm_to_pdf(NormPoint::new(x0, y1));
        let br = basis.norm_to_pdf(NormPoint::new(x1, y1));
        for (px, py) in [tl, tr, bl, br] {
            out.push(Object::Real(f64::from(px)));
            out.push(Object::Real(f64::from(py)));
        }
    }
    out
}

/// Encodes a Rust string into a PDF UTF-16BE text string with BOM (`0xFE 0xFF`).
fn encode_pdf_text_string(text: &str) -> Object {
    let mut bytes = Vec::with_capacity(2 + text.len() * 2);
    bytes.push(0xFE);
    bytes.push(0xFF);
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_be_bytes());
    }
    Object::String(bytes, StringFormat::Literal)
}

/// Decodes a PDF string object (`UTF-16BE` with BOM, `UTF-16LE` with BOM,
/// `UTF-8` with/without BOM, or PDFDocEncoding fallback) into a Rust `String`.
fn decode_pdf_text_string(obj: &Object) -> Option<String> {
    let bytes = match obj {
        Object::String(b, _) => b.as_slice(),
        _ => return None,
    };
    if bytes.len() >= 2 && bytes[0] == 0xFE && bytes[1] == 0xFF {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes.len() >= 2 && bytes[0] == 0xFF && bytes[1] == 0xFE {
        let units: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return Some(String::from_utf16_lossy(&units));
    }
    if bytes.len() >= 3 && bytes[0] == 0xEF && bytes[1] == 0xBB && bytes[2] == 0xBF {
        return Some(String::from_utf8_lossy(&bytes[3..]).into_owned());
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Some(s.to_owned()),
        Err(_) => Some(bytes.iter().map(|&b| char::from(b)).collect()),
    }
}

fn probe_page_pdf_basis(page: &PdfPage) -> PagePdfBasis {
    let page_points = Size::new(page.width().value, page.height().value);
    let max_dim = page_points.width.max(page_points.height).max(1.0);
    let scale = (1_000_000.0 / max_dim).clamp(1.0, 64.0).floor().max(1.0);
    const SPAN_PX: Pixels = 4096;
    let span_pt = SPAN_PX as f32 / scale;
    let config = PdfRenderConfig::new().scale_page_by_factor(scale);

    let probe = |px: Pixels, py: Pixels| -> Option<(f32, f32)> {
        page.pixels_to_points(px, py, &config)
            .ok()
            .map(|(x, y)| (x.value, y.value))
    };

    let (origin, x_axis, y_axis) = match (probe(0, 0), probe(SPAN_PX, 0), probe(0, SPAN_PX)) {
        (Some(o), Some(px), Some(py)) => (
            o,
            (
                ((px.0 - o.0) / span_pt).round(),
                ((px.1 - o.1) / span_pt).round(),
            ),
            (
                ((py.0 - o.0) / span_pt).round(),
                ((py.1 - o.1) / span_pt).round(),
            ),
        ),
        _ => ((0.0, page_points.height), (1.0, 0.0), (0.0, -1.0)),
    };

    PagePdfBasis {
        origin,
        x_axis,
        y_axis,
        page_points,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::annotation::bubble::BubbleTail;
    use crate::annotation::geometry::NormPoint;
    use crate::annotation::model::{AnchorSide, AnnotationId, AnnotationStyle, Shape, TextKind};
    use crate::annotation::rasterize::STAMP_DPI;

    fn bind_test_pdfium() -> &'static Pdfium {
        crate::engine::shared_pdfium()
    }

    #[test]
    fn native_per_object_annotations_write_pure_vector_editable_subtypes_and_round_trip() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let original_anns = vec![
            Annotation {
                id: AnnotationId(1),
                shape: Shape::Rect {
                    a: NormPoint::new(0.15, 0.10),
                    b: NormPoint::new(0.45, 0.20),
                },
                style: AnnotationStyle {
                    fill_enabled: true,
                    stroke_width: 2.0,
                    ..AnnotationStyle::default_shape()
                },
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(2),
                shape: Shape::Text {
                    anchor: NormPoint::new(0.15, 0.28),
                    kind: TextKind::Point,
                    content: "Hello 可编辑的 PDF 原生文本框".into(),
                },
                style: AnnotationStyle::default_text(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(3),
                shape: Shape::Highlight {
                    quads: vec![(NormPoint::new(0.15, 0.36), NormPoint::new(0.60, 0.39))],
                    kind: TextMarkupKind::Highlight,
                },
                style: AnnotationStyle::default_highlight(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(4),
                shape: Shape::Arrow {
                    start: NormPoint::new(0.15, 0.45),
                    end: NormPoint::new(0.55, 0.48),
                    control_points: Vec::new(),
                },
                style: AnnotationStyle::default_arrow(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(5),
                shape: Shape::Polygon {
                    points: vec![
                        NormPoint::new(0.15, 0.55),
                        NormPoint::new(0.35, 0.55),
                        NormPoint::new(0.25, 0.65),
                    ],
                    closed: true,
                },
                style: AnnotationStyle::default_shape(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(6),
                shape: Shape::Freehand {
                    points: vec![
                        (NormPoint::new(0.55, 0.55), 0.5),
                        (NormPoint::new(0.70, 0.62), 0.5),
                    ],
                },
                style: AnnotationStyle::default_freehand(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(7),
                shape: Shape::Bubble {
                    anchor: NormPoint::new(0.20, 0.72),
                    kind: TextKind::Point,
                    tail: BubbleTail::default(),
                    content: "核对数据 [关键] [[已完成]]".into(),
                },
                style: AnnotationStyle::default_bubble(),
                rotation: 0.0,
            },
        ];

        let mut pages = HashMap::new();
        pages.insert(0, original_anns.clone());
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            ..Default::default()
        };

        let bases = probe_document_bases(&doc, &snapshot);
        let raw_bytes = doc.save_to_bytes().unwrap();
        let saved_bytes =
            write_annotations_and_outlines_to_pdf_bytes(&raw_bytes, &bases, Some(&snapshot), None)
                .unwrap();

        // Inspect with `lopdf` to verify ISO 32000-1 editable FreeText, AcroForm /DR, /P, and pure-vector /AP.
        let lopdf_doc = LopdfDoc::load_mem(&saved_bytes).unwrap();
        let catalog = lopdf_doc.catalog().unwrap();
        let acro_ref = catalog.get(b"AcroForm").unwrap().as_reference().unwrap();
        let acro = lopdf_doc.get_dictionary(acro_ref).unwrap();
        let dr = acro.get(b"DR").unwrap().as_dict().unwrap();
        let dr_fonts = dr.get(b"Font").unwrap().as_dict().unwrap();
        assert!(
            dr_fonts.get(b"Helv").is_ok(),
            "AcroForm must register /Helv"
        );
        assert!(
            dr_fonts.get(b"STSong").is_ok(),
            "AcroForm must register /STSong"
        );

        let page_id = *lopdf_doc.get_pages().values().next().unwrap();
        let annots = lopdf_doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(annots.len(), original_anns.len());

        let mut subtypes_by_id: HashMap<u64, String> = HashMap::new();
        for entry in annots {
            let dict = lopdf_doc
                .get_dictionary(entry.as_reference().unwrap())
                .unwrap();
            let flags = dict.get(b"F").unwrap().as_i64().unwrap();
            assert_eq!(flags & 64, 0, "annotation must not be ReadOnly");
            assert_eq!(flags & 128, 0, "annotation must not be Locked");
            assert_eq!(
                dict.get(b"P").unwrap().as_reference().unwrap(),
                page_id,
                "annotation must carry /P page reference"
            );
            assert!(
                dict.get(b"Name").is_err(),
                "must NOT leak PDFium /Stamp /Name key"
            );
            let ap_ref = dict
                .get(b"AP")
                .unwrap()
                .as_dict()
                .unwrap()
                .get(b"N")
                .unwrap()
                .as_reference()
                .unwrap();
            let ap_stream = lopdf_doc.get_object(ap_ref).unwrap().as_stream().unwrap();
            // Ensure pure vector (no raster Image XObject for non-Image annotations).
            let has_image_xobj = ap_stream
                .dict
                .get(b"Resources")
                .ok()
                .and_then(|r| r.as_dict().ok())
                .and_then(|r| r.get(b"XObject").ok())
                .is_some();
            assert!(!has_image_xobj, "vector annotations must not embed bitmaps");

            let nm = decode_pdf_text_string(dict.get(b"NM").unwrap()).unwrap();
            let id: u64 = nm.strip_prefix(FFPDF_NM_PREFIX).unwrap().parse().unwrap();
            let subtype =
                String::from_utf8(dict.get(b"Subtype").unwrap().as_name().unwrap().to_vec())
                    .unwrap();
            subtypes_by_id.insert(id, subtype);
            if id == 1 {
                assert!(
                    dict.get(b"Contents").is_err(),
                    "Square must not carry hover tooltip /Contents"
                );
            }
            if id == 2 {
                assert_eq!(
                    decode_pdf_text_string(dict.get(b"Contents").unwrap()).unwrap(),
                    "Hello 可编辑的 PDF 原生文本框"
                );
                assert_eq!(dict.get(b"IT").unwrap().as_name().unwrap(), b"FreeText");
                assert!(dict.get(b"DA").is_ok());
                assert!(dict.get(b"DS").is_ok());
                assert!(dict.get(b"RC").is_ok());
            }
            if id == 3 {
                assert!(dict.get(b"QuadPoints").is_ok());
            }
            if id == 4 {
                assert!(dict.get(b"L").is_ok());
                assert!(dict.get(b"LE").is_ok());
            }
            if id == 5 {
                assert!(dict.get(b"Vertices").is_ok());
            }
            if id == 6 {
                assert!(dict.get(b"InkList").is_ok());
            }
        }
        assert_eq!(subtypes_by_id.get(&1).map(String::as_str), Some("Square"));
        assert_eq!(subtypes_by_id.get(&2).map(String::as_str), Some("FreeText"));
        assert_eq!(
            subtypes_by_id.get(&3).map(String::as_str),
            Some("Highlight")
        );
        assert_eq!(subtypes_by_id.get(&4).map(String::as_str), Some("Line"));
        assert_eq!(subtypes_by_id.get(&5).map(String::as_str), Some("Polygon"));
        assert_eq!(subtypes_by_id.get(&6).map(String::as_str), Some("Ink"));
        assert_eq!(subtypes_by_id.get(&7).map(String::as_str), Some("FreeText"));

        // External viewer (PDFium) renders crisp vector pixels including CJK FreeText.
        let mut reopened = pdfium.load_pdf_from_byte_vec(saved_bytes, None).unwrap();
        let non_white_ext = {
            let page = reopened.pages().get(0).unwrap();
            let rendered_ext = page
                .render_with_config(
                    &PdfRenderConfig::new()
                        .set_fixed_size(595, 842)
                        .set_clear_color(PdfColor::WHITE)
                        .render_annotations(true),
                )
                .unwrap();
            rendered_ext
                .as_rgba_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] < 245 || px[1] < 245 || px[2] < 245)
                .count()
        };
        assert!(non_white_ext > 4_000, "got {non_white_ext} px");

        // FFPDF extracts lossless JSON and strips all managed annotations cleanly.
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert!(loaded.visible);
        assert_eq!(loaded.pages.get(&0).unwrap(), &original_anns);
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 0);
    }

    #[test]
    fn cjk_freetext_vector_appearance_renders_visible_glyphs_in_pdfium() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let text_ann = Annotation {
            id: AnnotationId(200),
            shape: Shape::Text {
                anchor: NormPoint::new(0.10, 0.20),
                kind: TextKind::Point,
                content: "中文测试标题 FFPDF 2026".into(),
            },
            style: AnnotationStyle {
                color: [0.0, 0.0, 0.0, 1.0],
                font_size: 20.0,
                ..AnnotationStyle::default_text()
            },
            rotation: 0.0,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![text_ann]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            ..Default::default()
        };
        let bases = probe_document_bases(&doc, &snapshot);
        let raw_bytes = doc.save_to_bytes().unwrap();
        let saved =
            write_annotations_and_outlines_to_pdf_bytes(&raw_bytes, &bases, Some(&snapshot), None)
                .unwrap();

        let reopened = pdfium.load_pdf_from_byte_vec(saved, None).unwrap();
        let page = reopened.pages().get(0).unwrap();
        let bmp = page
            .render_with_config(
                &PdfRenderConfig::new()
                    .set_fixed_size(595, 842)
                    .set_clear_color(PdfColor::WHITE)
                    .render_annotations(true),
            )
            .unwrap();
        let rgba = bmp.as_rgba_bytes();
        // Check left part (pure Chinese "中文测试标题") renders inked pixels!
        let mut left_ink = 0usize;
        for y in 150..230 {
            for x in 55..195 {
                let idx = (y * 595 + x) * 4;
                if rgba[idx] < 200 && rgba[idx + 1] < 200 && rgba[idx + 2] < 200 {
                    left_ink += 1;
                }
            }
        }
        assert!(
            left_ink > 80,
            "expected visible CJK glyphs in FreeText /AP, got {left_ink} inked px"
        );
    }

    #[test]
    fn external_pdf_editor_deletion_and_freetext_edits_sync_back_into_ffpdf() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let rect = Annotation {
            id: AnnotationId(10),
            shape: Shape::Rect {
                a: NormPoint::new(0.1, 0.1),
                b: NormPoint::new(0.4, 0.25),
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.0,
        };
        let text_ann = Annotation {
            id: AnnotationId(11),
            shape: Shape::Text {
                anchor: NormPoint::new(0.15, 0.40),
                kind: TextKind::Point,
                content: "原始文本".into(),
            },
            style: AnnotationStyle::default_text(),
            rotation: 0.0,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![rect, text_ann]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            ..Default::default()
        };
        apply_annotations_to_document(pdfium, &mut doc, &snapshot, 144.0).unwrap();
        let saved_bytes = doc.save_to_bytes().unwrap();

        // Simulate an external PDF editor deleting #10, editing #11, and adding a third-party note.
        let mut ext = LopdfDoc::load_mem(&saved_bytes).unwrap();
        let page_id = *ext.get_pages().values().next().unwrap();
        let third_party_id = ext.new_object_id();
        let mut third_party = Dictionary::new();
        third_party.set("Type", Object::Name(b"Annot".to_vec()));
        third_party.set("Subtype", Object::Name(b"Text".to_vec()));
        third_party.set(
            "Rect",
            Object::Array(vec![
                Object::Real(10.0),
                Object::Real(10.0),
                Object::Real(30.0),
                Object::Real(30.0),
            ]),
        );
        third_party.set("T", encode_pdf_text_string("ThirdPartyReviewer"));
        third_party.set("Contents", encode_pdf_text_string("Keep me"));
        ext.objects
            .insert(third_party_id, Object::Dictionary(third_party));

        let mut kept_refs = Vec::new();
        let old_refs: Vec<ObjectId> = ext
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|o| o.as_reference().unwrap())
            .collect();
        for r in old_refs {
            let nm =
                decode_pdf_text_string(ext.get_dictionary(r).unwrap().get(b"NM").unwrap()).unwrap();
            if nm == "ffpdf-ann-10" {
                continue;
            }
            if nm == "ffpdf-ann-11"
                && let Some(Object::Dictionary(d)) = ext.objects.get_mut(&r)
            {
                d.set("Contents", encode_pdf_text_string("外部软件修改后的中文"));
            }
            kept_refs.push(Object::Reference(r));
        }
        kept_refs.push(Object::Reference(third_party_id));
        if let Some(Object::Dictionary(page_dict)) = ext.objects.get_mut(&page_id) {
            page_dict.set("Annots", Object::Array(kept_refs));
        }
        let mut edited_bytes = Vec::new();
        ext.save_to(&mut edited_bytes).unwrap();

        let mut reopened = pdfium.load_pdf_from_byte_vec(edited_bytes, None).unwrap();
        let loaded = extract_and_strip_annotations(&mut reopened);
        let page0 = loaded.pages.get(&0).unwrap();
        assert_eq!(page0.len(), 1);
        assert_eq!(page0[0].id, AnnotationId(11));
        match &page0[0].shape {
            Shape::Text { content, .. } => assert_eq!(content, "外部软件修改后的中文"),
            other => panic!("expected Text, got {other:?}"),
        }
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 1);
    }

    #[test]
    fn rotated_pages_stamp_in_exact_visual_quadrant_across_all_rotations() {
        let pdfium = bind_test_pdfium();
        let rotations = [
            PdfPageRenderRotation::None,
            PdfPageRenderRotation::Degrees90,
            PdfPageRenderRotation::Degrees180,
            PdfPageRenderRotation::Degrees270,
        ];

        for rotation in rotations {
            let mut doc = pdfium.create_new_pdf().unwrap();
            {
                let mut page = doc
                    .pages_mut()
                    .create_page_at_end(PdfPagePaperSize::a4())
                    .unwrap();
                page.set_rotation(rotation);
            }

            let rect_ann = Annotation {
                id: AnnotationId(1),
                shape: Shape::Rect {
                    a: NormPoint::new(0.05, 0.05),
                    b: NormPoint::new(0.32, 0.28),
                },
                style: AnnotationStyle {
                    color: [1.0, 0.0, 0.0, 1.0],
                    fill_color: [1.0, 0.0, 0.0, 1.0],
                    fill_enabled: true,
                    stroke_width: 0.0,
                    ..AnnotationStyle::default_shape()
                },
                rotation: 0.0,
            };
            let mut pages = HashMap::new();
            pages.insert(0, vec![rect_ann.clone()]);
            let snapshot = AnnotationExportSnapshot {
                visible: true,
                pages,
                ..Default::default()
            };

            apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
            let bytes = doc.save_to_bytes().unwrap();
            let mut reopened = pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();

            let (w, h, rgba) = {
                let page = reopened.pages().get(0).unwrap();
                let w = page.width().value.round() as u32;
                let h = page.height().value.round() as u32;
                let bmp = page
                    .render_with_config(
                        &PdfRenderConfig::new()
                            .set_fixed_size(w as Pixels, h as Pixels)
                            .set_clear_color(PdfColor::WHITE)
                            .render_annotations(true),
                    )
                    .unwrap();
                (w, h, bmp.as_rgba_bytes())
            };

            let mut tl_red = 0usize;
            let mut other_red = 0usize;
            for y in 0..h {
                for x in 0..w {
                    let idx = ((y * w + x) * 4) as usize;
                    let is_red = rgba[idx] > 180 && rgba[idx + 1] < 80 && rgba[idx + 2] < 80;
                    if is_red {
                        if x < w / 2 && y < h / 2 {
                            tl_red += 1;
                        } else {
                            other_red += 1;
                        }
                    }
                }
            }
            assert!(
                tl_red > 5_000,
                "rotation {rotation:?}: expected solid red block in visual top-left, got {tl_red} px (other={other_red})"
            );
            assert_eq!(
                other_red, 0,
                "rotation {rotation:?}: red pixels leaked outside top-left quadrant ({other_red} px)"
            );

            let loaded = extract_and_strip_annotations(&mut reopened);
            assert_eq!(loaded.pages.get(&0).unwrap(), &[rect_ann]);
        }
    }

    #[test]
    fn hidden_annotations_persist_losslessly_and_empty_save_clears_annotations() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let ann = Annotation {
            id: AnnotationId(7),
            shape: Shape::Rect {
                a: NormPoint::new(0.1, 0.1),
                b: NormPoint::new(0.5, 0.4),
            },
            style: AnnotationStyle {
                fill_enabled: true,
                ..AnnotationStyle::default_shape()
            },
            rotation: 0.0,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![ann.clone()]);
        let hidden_snapshot = AnnotationExportSnapshot {
            visible: false,
            pages,
            ..Default::default()
        };

        apply_annotations_to_document(pdfium, &mut doc, &hidden_snapshot, STAMP_DPI).unwrap();
        let bytes = doc.save_to_bytes().unwrap();
        let mut reopened = pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();

        let non_white = {
            let page = reopened.pages().get(0).unwrap();
            let bmp = page
                .render_with_config(
                    &PdfRenderConfig::new()
                        .set_fixed_size(595, 842)
                        .set_clear_color(PdfColor::WHITE)
                        .render_annotations(true),
                )
                .unwrap();
            bmp.as_rgba_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] < 245 || px[1] < 245 || px[2] < 245)
                .count()
        };
        assert_eq!(non_white, 0, "hidden annotation should not render");

        let loaded = extract_and_strip_annotations(&mut reopened);
        assert!(!loaded.visible);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[ann]);

        let empty = AnnotationExportSnapshot {
            visible: true,
            pages: HashMap::new(),
            ..Default::default()
        };
        apply_annotations_to_document(pdfium, &mut reopened, &empty, STAMP_DPI).unwrap();
        let cleaned_bytes = reopened.save_to_bytes().unwrap();
        let mut reopened2 = pdfium.load_pdf_from_byte_vec(cleaned_bytes, None).unwrap();
        assert!(read_annotation_index(&reopened2).is_none());
        let loaded2 = extract_and_strip_annotations(&mut reopened2);
        assert!(loaded2.pages.is_empty());
    }

    #[test]
    fn strip_removes_index_attachment_and_oversized_cad_page_transforms_without_overflow() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::new_custom(
                PdfPoints::new(14_400.0),
                PdfPoints::new(10_800.0),
            ))
            .unwrap();

        let ann = Annotation {
            id: AnnotationId(42),
            shape: Shape::Rect {
                a: NormPoint::new(0.1, 0.1),
                b: NormPoint::new(0.2, 0.2),
            },
            style: AnnotationStyle {
                color: [1.0, 0.0, 0.0, 1.0],
                fill_color: [1.0, 0.0, 0.0, 1.0],
                fill_enabled: true,
                stroke_width: 0.0,
                ..AnnotationStyle::default_shape()
            },
            rotation: 0.0,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![ann]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            ..Default::default()
        };

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
        let bytes = doc.save_to_bytes().unwrap();
        let mut reopened = pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();

        {
            let page = reopened.pages().get(0).unwrap();
            let annot = page.annotations().get(0).unwrap();
            let rect = annot.bounds().unwrap();
            assert!(rect.left().value > 1_000.0 && rect.right().value < 3_500.0);
        }

        let _ = extract_and_strip_annotations(&mut reopened);
        assert!(read_annotation_index(&reopened).is_none());
    }

    #[test]
    fn image_annotation_round_trips_losslessly_and_renders_into_stamp() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        doc.pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let rgba = image::RgbaImage::from_pixel(32, 24, image::Rgba([40, 180, 90, 255]));
        let (w, h, png) = crate::annotation::image_store::encode_rgba_image(&rgba).unwrap();
        let ann = Annotation {
            id: AnnotationId(7),
            shape: Shape::Image {
                a: NormPoint::new(0.2, 0.2),
                b: NormPoint::new(0.6, 0.5),
                width: w,
                height: h,
                png,
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.35,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![ann.clone()]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            ..Default::default()
        };

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, 144.0).unwrap();
        let bytes = doc.save_to_bytes().unwrap();
        let mut reopened = pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 1);
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[ann]);
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 0);
    }

    #[test]
    fn margin_note_writes_freetext_callout_and_round_trips_with_margin_splits() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        doc.pages_mut()
            .create_page_at_end(PdfPagePaperSize::new_custom(
                PdfPoints::new(833.0),
                PdfPoints::new(842.0),
            ))
            .unwrap();

        let note = Annotation {
            id: AnnotationId(99),
            shape: Shape::MarginNote {
                quads: vec![(NormPoint::new(0.10, 0.20), NormPoint::new(0.55, 0.23))],
                box_a: NormPoint::new(0.74, 0.19),
                box_b: NormPoint::new(0.96, 0.30),
                content: "Key thesis point".into(),
                control_points: Vec::new(),
                highlight_side: AnchorSide::Auto,
                box_side: AnchorSide::Auto,
            },
            style: AnnotationStyle::default_margin_note(),
            rotation: 0.0,
        };
        let mut pages = HashMap::new();
        pages.insert(0, vec![note.clone()]);
        let mut splits = HashMap::new();
        splits.insert(0, 595.0 / 833.0);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            page_margin_splits: splits,
        };

        let bases = probe_document_bases(&doc, &snapshot);
        let raw = doc.save_to_bytes().unwrap();
        let bytes =
            write_annotations_and_outlines_to_pdf_bytes(&raw, &bases, Some(&snapshot), None)
                .unwrap();

        let lopdf_doc = LopdfDoc::load_mem(&bytes).unwrap();
        let page_id = *lopdf_doc.get_pages().values().next().unwrap();
        let annot_ref = lopdf_doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap()[0]
            .as_reference()
            .unwrap();
        let dict = lopdf_doc.get_dictionary(annot_ref).unwrap();
        assert_eq!(
            dict.get(b"Subtype").unwrap().as_name().unwrap(),
            b"FreeText"
        );
        assert_eq!(
            dict.get(b"IT").unwrap().as_name().unwrap(),
            b"FreeTextCallout"
        );
        assert!(dict.get(b"CL").is_ok());
        assert!(dict.get(b"RC").is_ok());
        assert!(dict.get(b"DS").is_ok());
        assert_eq!(
            decode_pdf_text_string(dict.get(b"Contents").unwrap()).unwrap(),
            "Key thesis point"
        );

        let mut reopened = pdfium.load_pdf_from_byte_vec(bytes, None).unwrap();
        let non_white = {
            let page = reopened.pages().get(0).unwrap();
            let bmp = page
                .render_with_config(
                    &PdfRenderConfig::new()
                        .set_fixed_size(833, 842)
                        .set_clear_color(PdfColor::WHITE)
                        .render_annotations(true),
                )
                .unwrap();
            bmp.as_rgba_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] < 245 || px[1] < 245 || px[2] < 245)
                .count()
        };
        assert!(non_white > 2_000, "got {non_white} px");

        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[note]);
        let restored_split = loaded.page_margin_splits.get(&0).copied().unwrap();
        assert!((restored_split - 595.0 / 833.0).abs() < 1e-4);
    }

    #[test]
    fn legacy_folio_flow_stamp_and_index_still_load_and_strip_cleanly() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let ann = Annotation {
            id: AnnotationId(3),
            shape: Shape::Rect {
                a: NormPoint::new(0.2, 0.2),
                b: NormPoint::new(0.5, 0.4),
            },
            style: AnnotationStyle::default_shape(),
            rotation: 0.0,
        };
        {
            let mut page = doc.pages_mut().get(0).unwrap();
            let mut stamp = page.annotations_mut().create_stamp_annotation().unwrap();
            stamp
                .set_bounds(PdfRect::new(
                    PdfPoints::new(100.0),
                    PdfPoints::new(100.0),
                    PdfPoints::new(200.0),
                    PdfPoints::new(200.0),
                ))
                .unwrap();
            stamp.set_creator(LEGACY_FOLIO_CREATOR).unwrap();
            stamp.set_is_read_only(true).unwrap();
            stamp.set_is_locked(true).unwrap();
            page.regenerate_content().unwrap();
        }
        let mut pages = HashMap::new();
        pages.insert(0, vec![ann.clone()]);
        let legacy_index = AnnotationIndexAttachment {
            pages: vec![0],
            visible: true,
            native_per_object: false,
            page_annotations: pages,
            page_margin_splits: HashMap::new(),
        };
        let bytes_idx = serde_json::to_vec(&legacy_index).unwrap();
        doc.attachments_mut()
            .create_attachment_from_bytes(LEGACY_INDEX_ATTACHMENT, &bytes_idx)
            .unwrap();

        let saved = doc.save_to_bytes().unwrap();
        let mut reopened = pdfium.load_pdf_from_byte_vec(saved, None).unwrap();
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 1);
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[ann]);
        assert_eq!(reopened.pages().get(0).unwrap().annotations().len(), 0);
        assert!(read_annotation_index(&reopened).is_none());
    }

    #[test]
    fn markdown_and_latex_freetext_annotations_roundtrip_with_vector_appearance() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let rich_text = "# 推导\n**能量**：$E = \\frac{1}{2} m v^2 + \\sqrt{a^2 + b^2}$";
        let rich_bubble = "[推导] **$\\sum_{i=1}^{n} \\alpha_i \\le 1$** [[重点]]";
        let anns = vec![
            Annotation {
                id: AnnotationId(201),
                shape: Shape::Text {
                    anchor: NormPoint::new(0.10, 0.12),
                    kind: TextKind::Area {
                        end: NormPoint::new(0.75, 0.30),
                    },
                    content: rich_text.to_string(),
                },
                style: AnnotationStyle::default_text(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(202),
                shape: Shape::MarginNote {
                    quads: vec![(NormPoint::new(0.10, 0.38), NormPoint::new(0.50, 0.41))],
                    box_a: NormPoint::new(0.66, 0.38),
                    box_b: NormPoint::new(0.96, 0.56),
                    content: rich_text.to_string(),
                    control_points: Vec::new(),
                    highlight_side: AnchorSide::Auto,
                    box_side: AnchorSide::Auto,
                },
                style: AnnotationStyle::default_margin_note(),
                rotation: 0.0,
            },
            Annotation {
                id: AnnotationId(203),
                shape: Shape::Bubble {
                    anchor: NormPoint::new(0.15, 0.68),
                    kind: TextKind::Point,
                    tail: crate::annotation::bubble::BubbleTail::default(),
                    content: rich_bubble.to_string(),
                },
                style: AnnotationStyle::default_bubble(),
                rotation: 0.0,
            },
        ];

        let mut pages = HashMap::new();
        pages.insert(0, anns.clone());
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            page_margin_splits: HashMap::new(),
        };

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
        let saved = doc.save_to_bytes().unwrap();
        let mut reopened = pdfium.load_pdf_from_byte_vec(saved, None).unwrap();

        // Native PDF rendering of `/AP` must produce visible ink.
        let non_white = {
            let page = reopened.pages().get(0).unwrap();
            let bmp = page
                .render_with_config(
                    &PdfRenderConfig::new()
                        .set_fixed_size(595, 842)
                        .set_clear_color(PdfColor::WHITE)
                        .render_annotations(true),
                )
                .unwrap();
            bmp.as_rgba_bytes()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[0] < 245 || px[1] < 245 || px[2] < 245)
                .count()
        };
        assert!(
            non_white > 150,
            "vector rich-text /AP must paint visible ink: {non_white}"
        );

        // Reloading must preserve the exact Markdown + LaTeX source verbatim.
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &anns);
    }

    #[test]
    fn sticky_note_and_internal_link_export_native_pdf_annots_and_roundtrip() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let sticky = Annotation {
            id: AnnotationId(401),
            shape: Shape::StickyNote {
                quads: vec![(NormPoint::new(0.12, 0.20), NormPoint::new(0.45, 0.23))],
                anchor: NormPoint::new(0.47, 0.21),
                content: "**附注**：公式 $\\sqrt{2}$ 测试".to_string(),
            },
            style: AnnotationStyle::default_sticky_note(),
            rotation: 0.0,
        };
        let link = Annotation {
            id: AnnotationId(402),
            shape: Shape::InternalLink {
                quads: vec![(NormPoint::new(0.12, 0.40), NormPoint::new(0.48, 0.43))],
                target_source: 1,
                target_top_norm: 0.35,
                target_label: "3.2 实验结果".to_string(),
            },
            style: AnnotationStyle::default_internal_link(),
            rotation: 0.0,
        };

        let mut pages = HashMap::new();
        pages.insert(0, vec![sticky.clone(), link.clone()]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            page_margin_splits: HashMap::new(),
        };

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
        let saved = doc.save_to_bytes().unwrap();

        // Inspect native ISO 32000-1 PDF objects via `lopdf`.
        let lopdf_doc = LopdfDoc::load_mem(&saved).unwrap();
        let page_ids: Vec<ObjectId> = lopdf_doc.get_pages().into_values().collect();
        assert_eq!(page_ids.len(), 2);
        let annots = lopdf_doc
            .get_dictionary(page_ids[0])
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        // StickyNote emits standalone `/Highlight` + compact icon-only `/Text`, plus `/Link` = 3 objects.
        assert_eq!(annots.len(), 3);

        let d_hl = lopdf_doc
            .get_dictionary(annots[0].as_reference().unwrap())
            .unwrap();
        assert_eq!(
            d_hl.get(b"Subtype").unwrap().as_name().unwrap(),
            b"Highlight"
        );
        assert!(d_hl.get(b"QuadPoints").is_ok());

        let d_text = lopdf_doc
            .get_dictionary(annots[1].as_reference().unwrap())
            .unwrap();
        assert_eq!(d_text.get(b"Subtype").unwrap().as_name().unwrap(), b"Text");
        assert_eq!(d_text.get(b"Name").unwrap().as_name().unwrap(), b"Comment");
        // Verify `/Text` rect strictly wraps ONLY the compact ~10.5pt icon (never the text highlight).
        let text_rect = d_text.get(b"Rect").unwrap().as_array().unwrap();
        let num = |o: &Object| match o {
            Object::Real(v) => *v,
            Object::Integer(v) => *v as f64,
            _ => 0.0,
        };
        let rw = (num(&text_rect[2]) - num(&text_rect[0])).abs();
        let rh = (num(&text_rect[3]) - num(&text_rect[1])).abs();
        assert!(
            rw <= 18.0 && rh <= 18.0,
            "compact /Text badge rect must stay icon-only: {rw}x{rh}"
        );
        assert!(d_text.get(b"AP").is_ok());

        let d_link = lopdf_doc
            .get_dictionary(annots[2].as_reference().unwrap())
            .unwrap();
        assert_eq!(d_link.get(b"Subtype").unwrap().as_name().unwrap(), b"Link");
        let dest = d_link.get(b"Dest").unwrap().as_array().unwrap();
        assert_eq!(dest[0], Object::Reference(page_ids[1]));
        assert_eq!(dest[1], Object::Name(b"XYZ".to_vec()));
        assert!(d_link.get(b"AP").is_ok());

        // Round-trip via FFPDF reload merges highlight + badge seamlessly back into the original StickyNote.
        let mut reopened = pdfium.load_pdf_from_byte_vec(saved, None).unwrap();
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[sticky, link]);
    }

    #[test]
    fn text_color_exports_screen_blend_appearance_and_roundtrips() {
        let pdfium = bind_test_pdfium();
        let mut doc = pdfium.create_new_pdf().unwrap();
        let _ = doc
            .pages_mut()
            .create_page_at_end(PdfPagePaperSize::a4())
            .unwrap();

        let text_color = Annotation {
            id: AnnotationId(409),
            shape: Shape::Highlight {
                quads: vec![(NormPoint::new(0.15, 0.25), NormPoint::new(0.55, 0.28))],
                kind: TextMarkupKind::TextColor,
            },
            style: AnnotationStyle {
                color: [0.851, 0.176, 0.125, 1.0],
                opacity: 1.0,
                ..AnnotationStyle::default_highlight()
            },
            rotation: 0.0,
        };

        let mut pages = HashMap::new();
        pages.insert(0, vec![text_color.clone()]);
        let snapshot = AnnotationExportSnapshot {
            visible: true,
            pages,
            page_margin_splits: HashMap::new(),
        };
        apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
        let saved = doc.save_to_bytes().unwrap();

        // Verify native `/Highlight` carries `/AP` whose `/ExtGState` uses `/BM /Screen`.
        let lopdf_doc = LopdfDoc::load_mem(&saved).unwrap();
        let page_id = *lopdf_doc.get_pages().values().next().unwrap();
        let annots = lopdf_doc
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(annots.len(), 1);
        let d_annot = lopdf_doc
            .get_dictionary(annots[0].as_reference().unwrap())
            .unwrap();
        assert_eq!(
            d_annot.get(b"Subtype").unwrap().as_name().unwrap(),
            b"Highlight"
        );
        let ap_ref = d_annot
            .get(b"AP")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"N")
            .unwrap()
            .as_reference()
            .unwrap();
        let ap_stream = lopdf_doc.get_object(ap_ref).unwrap().as_stream().unwrap();
        let ext_gs = ap_stream
            .dict
            .get(b"Resources")
            .unwrap()
            .as_dict()
            .unwrap()
            .get(b"ExtGState")
            .unwrap()
            .as_dict()
            .unwrap();
        let gs = ext_gs.get(b"GS_SCREEN").unwrap().as_dict().unwrap();
        assert_eq!(gs.get(b"BM").unwrap().as_name().unwrap(), b"Screen");

        // Reloading restores `TextMarkupKind::TextColor` losslessly.
        let mut reopened = pdfium.load_pdf_from_byte_vec(saved, None).unwrap();
        let loaded = extract_and_strip_annotations(&mut reopened);
        assert_eq!(loaded.pages.get(&0).unwrap(), &[text_color]);
    }
}
