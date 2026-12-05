//! Standards-compliant per-object PDF annotation persistence with lossless
//! FFPDF round-tripping and two-way sync for external edits/deletions.
//!
//! Each FFPDF annotation is saved as its own unlocked ISO 32000-1 PDF
//! annotation dictionary (`/Highlight`, `/Underline`, `/Squiggly`, `/StrikeOut`,
//! `/FreeText`, `/Square`, `/Circle`, `/Line`, `/Polygon`, `/PolyLine`, `/Ink`,
//! or `/Stamp`) carrying:
//! - Standard PDF geometry & text properties (`/QuadPoints`, `/Contents`, `/DA`,
//!   `/CL`, `/L`, `/LE`, `/Vertices`, `/InkList`, `/C`, `/IC`, `/CA`, `/BS`);
//! - A crisp per-object `/AP << /N ... >>` appearance stream generated at 216 DPI
//!   so external viewers (Acrobat, WPS, Edge, Chrome, Preview, Foxit) render
//!   CJK text, wavy frames, stealth arrows, bubbles, and margin-note callouts
//!   with 100% fidelity;
//! - Unlocked interactive flags (`/F 4` Print, NEVER `ReadOnly` or `Locked`), so
//!   every element can be individually selected and deleted in external PDF
//!   editors, and `/FreeText` text boxes & margin notes can be edited directly!
//!
//! Lossless vector JSON is stored alongside in the document-level PDF attachment
//! (`ffpdf-annotations-index.v1.json`, backward-compatible with legacy
//! `folio-flow-annotations-index.v1.json`). On reopen, FFPDF matches each entry
//! by its PDF `/NM` (`ffpdf-ann-<id>`) so deletions and `/FreeText` text edits
//! performed in external PDF software sync back cleanly into FFPDF.

use std::collections::{HashMap, HashSet};

use iced::{Point, Rectangle, Size};
use lopdf::{Dictionary, Document as LopdfDoc, Object, ObjectId, StringFormat};
use pdfium_render::prelude::*;
use serde::{Deserialize, Serialize};

use super::geometry::{NormPoint, PaperFrame};
use super::model::{
    Annotation, EndpointStyle, PageSourceId, RectBorderStyle, Shape, StrokePattern, TextMarkupKind,
    margin_note_card_layout, margin_note_leader_geometry,
};
use super::rasterize::{AnnotationExportSnapshot, render_annotations_tight_pixmap};

/// Creator (`/T`) tag identifying native PDF annotations owned by FFPDF.
const FFPDF_CREATOR: &str = "FFPDF";
/// Legacy creator (`/T`) tag from upstream Folio Flow (supported on reopen).
const LEGACY_FOLIO_CREATOR: &str = "Folio Flow";
/// Prefix for ISO 32000-1 unique annotation names (`/NM`).
const FFPDF_NM_PREFIX: &str = "ffpdf-ann-";
/// Temporary staging `/Contents` marker placed before `lopdf` upgrades each
/// per-object annotation in place; always stripped or replaced with real text.
const STAGING_TAG_PREFIX: &str = "__ffpdf_stage__:";

/// Document-level lossless vector index attachment name (new FFPDF format).
const FFPDF_INDEX_ATTACHMENT: &str = "ffpdf-annotations-index.v1.json";
/// Legacy Folio Flow attachment name (read & cleaned up for backward compat).
const LEGACY_INDEX_ATTACHMENT: &str = "folio-flow-annotations-index.v1.json";

/// ISO 32000-1 annotation flag bits: `Hidden = 2`, `Print = 4` (no ReadOnly/Locked).
const PDF_ANNOT_FLAG_HIDDEN: i64 = 2;
const PDF_ANNOT_FLAG_PRINT: i64 = 4;

/// Fast-path index + lossless annotation payload embedded as a PDF attachment.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct AnnotationIndexAttachment {
    #[serde(default)]
    pages: Vec<u32>,
    #[serde(default = "default_true")]
    visible: bool,
    /// `true` when annotations were written as individual unlocked native PDF
    /// annotations tagged with `/NM = ffpdf-ann-<id>`.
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
/// `lopdf` geometry (`/QuadPoints`, `/L`, `/Vertices`, `/InkList`, `/CL`) aligns
/// with `/Rotate` 0/90/180/270 and non-zero CropBox origins.
#[derive(Debug, Clone, Copy)]
struct PagePdfBasis {
    origin: (f32, f32),
    x_axis: (f32, f32),
    y_axis: (f32, f32),
    page_points: Size,
}

impl PagePdfBasis {
    fn visual_to_pdf(self, vx: f32, vy: f32) -> (f32, f32) {
        (
            self.origin.0 + self.x_axis.0 * vx + self.y_axis.0 * vy,
            self.origin.1 + self.x_axis.1 * vx + self.y_axis.1 * vy,
        )
    }

    fn norm_to_pdf(self, norm: NormPoint) -> (f32, f32) {
        let vx = norm.x * self.page_points.width;
        let vy = norm.y * self.page_points.height;
        self.visual_to_pdf(vx, vy)
    }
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

fn strip_managed_annotations_from_page(
    document: &mut PdfDocument,
    page_idx: PdfPageIndex,
) -> bool {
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

/// Scans a saved PDF via `lopdf` for all surviving FFPDF-managed native
/// annotations (`/NM = ffpdf-ann-<id>`), returning `id -> decoded /Contents`.
fn scan_live_native_annotations(pdf_bytes: &[u8]) -> Option<HashMap<u64, Option<String>>> {
    let doc = LopdfDoc::load_mem(pdf_bytes).ok()?;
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
            let Ok(ann_id) = id_str.parse::<u64>() else {
                continue;
            };
            let contents = dict.get(b"Contents").ok().and_then(decode_pdf_text_string);
            live.insert(ann_id, contents);
        }
    }
    Some(live)
}

/// Extracts all FFPDF (and legacy Folio Flow) lossless annotations from
/// `document`, reconciles any deletions or `/FreeText` text edits made in
/// external PDF editors, and strips our managed annotations from the in-memory
/// document so FFPDF renders only its live interactive vector layer without
/// double-rendering (third-party PDF annotations remain completely untouched).
pub fn extract_and_strip_annotations(document: &mut PdfDocument) -> LoadedDocumentAnnotations {
    let Some(index) = read_annotation_index(document) else {
        return LoadedDocumentAnnotations::empty();
    };

    // For per-object native PDF annotations, inspect surviving `/NM` entries
    // before stripping so external deletions and `/FreeText` text edits sync back.
    let live_native = if index.native_per_object {
        document
            .save_to_bytes()
            .ok()
            .and_then(|bytes| scan_live_native_annotations(&bytes))
    } else {
        None
    };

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

    // If an external PDF tool reordered pages or deleted all annotations on an
    // indexed page, scan the remaining pages to strip any relocated managed items.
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

    // Always strip the index attachment from the in-memory document as well so
    // saving after deleting all annotations never leaves a stale index behind.
    remove_annotation_index(document);

    loaded
}

/// Strips any pre-existing FFPDF / Folio Flow annotation layers from `document`
/// and writes each annotation as its own unlocked standard ISO 32000-1 PDF
/// annotation (`/Highlight`, `/Underline`, `/Squiggly`, `/StrikeOut`,
/// `/FreeText`, `/Square`, `/Circle`, `/Line`, `/Polygon`, `/PolyLine`, `/Ink`,
/// or `/Stamp`) with high-DPI `/AP` appearance streams plus the lossless vector
/// index attachment.
pub fn apply_annotations_to_document<'p>(
    pdfium: &'p Pdfium,
    document: &mut PdfDocument<'p>,
    snapshot: &AnnotationExportSnapshot,
    dpi: f32,
) -> Result<(), String> {
    // First remove any old FFPDF / Folio Flow layers and index cleanly.
    let _ = extract_and_strip_annotations(document);
    remove_annotation_index(document);

    if !snapshot.has_any_payload() {
        return Ok(());
    }

    let mut written_pages = Vec::new();
    let mut written_annotations: HashMap<u32, Vec<Annotation>> = HashMap::new();
    let mut page_bases: HashMap<u32, PagePdfBasis> = HashMap::new();
    let page_count = document.pages().len();

    for page_idx in 0..page_count {
        let slot = page_idx as u32;
        let Some(annotations) = snapshot.pages.get(&slot).filter(|list| !list.is_empty()) else {
            continue;
        };

        let basis = {
            let page = document.pages().get(page_idx).map_err(|e| e.to_string())?;
            probe_page_pdf_basis(&page)
        };
        page_bases.insert(slot, basis);

        let mut page_written = Vec::with_capacity(annotations.len());
        for ann in annotations {
            let Some((crop_vis, pixmap)) =
                render_annotations_tight_pixmap(std::slice::from_ref(ann), basis.page_points, dpi)
            else {
                continue;
            };

            let width = pixmap.width() as Pixels;
            let height = pixmap.height() as Pixels;
            let mut bgra = premultiplied_rgba_to_straight_bgra(
                pixmap.data(),
                pixmap.width() as usize,
                pixmap.height() as usize,
            );

            let bitmap = PdfBitmap::from_bytes(width, height, PdfBitmapFormat::BGRA, &mut bgra)
                .map_err(|e| e.to_string())?;
            let mut image_object = PdfPageImageObject::new(document).map_err(|e| e.to_string())?;
            image_object
                .set_bitmap(&bitmap)
                .map_err(|e| e.to_string())?;

            let mut page = document
                .pages_mut()
                .get(page_idx)
                .map_err(|e| e.to_string())?;

            let (matrix, bounds) = basis_rect_to_pdf_transform(basis, crop_vis);
            image_object
                .transform(
                    matrix[0], matrix[1], matrix[2], matrix[3], matrix[4], matrix[5],
                )
                .map_err(|e| e.to_string())?;

            let mut stamp = page
                .annotations_mut()
                .create_stamp_annotation()
                .map_err(|e| e.to_string())?;
            stamp.set_bounds(bounds).map_err(|e| e.to_string())?;
            stamp
                .set_creator(FFPDF_CREATOR)
                .map_err(|e| e.to_string())?;
            // Temporary staging tag used by `lopdf` immediately below to locate
            // this exact annotation dictionary and upgrade it to its standard
            // ISO 32000-1 subtype (always removed or replaced with real text).
            let staging_tag = format!("{STAGING_TAG_PREFIX}{slot}:{}", ann.id.0);
            stamp
                .set_contents(&staging_tag)
                .map_err(|e| e.to_string())?;
            // Unlocked interactive flags: Print (when visible) or Hidden; NEVER ReadOnly/Locked!
            stamp.set_is_read_only(false).map_err(|e| e.to_string())?;
            stamp.set_is_locked(false).map_err(|e| e.to_string())?;
            stamp
                .set_is_printed(snapshot.visible)
                .map_err(|e| e.to_string())?;
            stamp
                .set_is_hidden(!snapshot.visible)
                .map_err(|e| e.to_string())?;
            stamp
                .objects_mut()
                .add_image_object(image_object)
                .map_err(|e| e.to_string())?;

            page_written.push(ann.clone());
        }

        if !page_written.is_empty() {
            let mut page = document
                .pages_mut()
                .get(page_idx)
                .map_err(|e| e.to_string())?;
            page.regenerate_content().map_err(|e| e.to_string())?;
            written_pages.push(slot);
            written_annotations.insert(slot, page_written);
        }
    }

    let valid_splits: HashMap<u32, f32> = snapshot
        .page_margin_splits
        .iter()
        .filter(|&(slot, split)| {
            (*slot as usize) < (page_count as usize)
                && split.is_finite()
                && *split > 0.1
                && *split < 0.99
        })
        .map(|(&k, &v)| (k, v))
        .collect();

    if !written_pages.is_empty() || !valid_splits.is_empty() {
        let index = AnnotationIndexAttachment {
            pages: written_pages,
            visible: snapshot.visible,
            native_per_object: true,
            page_annotations: written_annotations.clone(),
            page_margin_splits: valid_splits,
        };
        let index_bytes = serde_json::to_vec(&index).map_err(|e| e.to_string())?;
        document
            .attachments_mut()
            .create_attachment_from_bytes(FFPDF_INDEX_ATTACHMENT, &index_bytes)
            .map_err(|e| e.to_string())?;
    }

    // Upgrade every staged per-object annotation dictionary in place to its true
    // standard ISO 32000-1 PDF subtype & properties while keeping PDFium's exact
    // `/AP << /N ... >>` appearance stream intact.
    if !written_annotations.is_empty() {
        let raw_bytes = document.save_to_bytes().map_err(|e| e.to_string())?;
        let upgraded = upgrade_staged_annotations_with_lopdf(
            &raw_bytes,
            &written_annotations,
            &page_bases,
            snapshot.visible,
        )?;
        let reloaded = pdfium
            .load_pdf_from_byte_vec(upgraded, None)
            .map_err(|e| e.to_string())?;
        *document = reloaded;
    }

    Ok(())
}

/// Walks every page's `/Annots` array in `lopdf` (handling both inline
/// `Dictionary` entries emitted by PDFium and indirect `Reference` entries),
/// upgrades each staged FFPDF annotation dictionary in place to its standard
/// ISO 32000-1 `/Subtype` and native PDF geometry/text attributes while
/// preserving its crisp `/AP` appearance stream, and promotes inline entries
/// to standard indirect annotation objects for maximum cross-viewer compat.
fn upgrade_staged_annotations_with_lopdf(
    pdf_bytes: &[u8],
    written_annotations: &HashMap<u32, Vec<Annotation>>,
    page_bases: &HashMap<u32, PagePdfBasis>,
    visible: bool,
) -> Result<Vec<u8>, String> {
    let mut doc = LopdfDoc::load_mem(pdf_bytes).map_err(|e| format!("lopdf load failed: {e}"))?;

    let mut by_key: HashMap<(u32, u64), &Annotation> = HashMap::new();
    for (&slot, list) in written_annotations {
        for ann in list {
            by_key.insert((slot, ann.id.0), ann);
        }
    }

    let parse_staging_key = |dict: &Dictionary| -> Option<(u32, u64)> {
        let contents = dict.get(b"Contents").ok().and_then(decode_pdf_text_string)?;
        let tag = contents.strip_prefix(STAGING_TAG_PREFIX)?;
        let (slot_str, id_str) = tag.split_once(':')?;
        Some((slot_str.parse().ok()?, id_str.parse().ok()?))
    };

    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    for page_id in page_ids {
        // Resolve whether `/Annots` is stored inline on the page dictionary or via an indirect array object.
        let annots_ref_id: Option<ObjectId> = match doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Annots").ok())
        {
            Some(Object::Reference(id)) => Some(*id),
            Some(Object::Array(_)) => None,
            _ => continue,
        };

        let entries: Vec<Object> = if let Some(arr_id) = annots_ref_id {
            match doc.get_object(arr_id) {
                Ok(Object::Array(arr)) => arr.clone(),
                _ => continue,
            }
        } else {
            match doc
                .get_dictionary(page_id)
                .ok()
                .and_then(|d| d.get(b"Annots").ok())
            {
                Some(Object::Array(arr)) => arr.clone(),
                _ => continue,
            }
        };

        let mut updated_entries = Vec::with_capacity(entries.len());
        let mut array_changed = false;

        for entry in entries {
            match entry {
                Object::Dictionary(mut dict) => {
                    if let Some((slot, ann_id)) = parse_staging_key(&dict)
                        && let Some(&ann) = by_key.get(&(slot, ann_id))
                        && let Some(&basis) = page_bases.get(&slot)
                    {
                        upgrade_annotation_dict(&mut dict, ann, basis, visible);
                        // Promote to a standard indirect annotation object referenced from `/Annots`.
                        let new_id = doc.new_object_id();
                        doc.objects.insert(new_id, Object::Dictionary(dict));
                        updated_entries.push(Object::Reference(new_id));
                        array_changed = true;
                    } else {
                        updated_entries.push(Object::Dictionary(dict));
                    }
                }
                Object::Reference(obj_id) => {
                    let key = doc
                        .get_dictionary(obj_id)
                        .ok()
                        .and_then(parse_staging_key);
                    if let Some((slot, ann_id)) = key
                        && let Some(&ann) = by_key.get(&(slot, ann_id))
                        && let Some(&basis) = page_bases.get(&slot)
                        && let Some(Object::Dictionary(dict)) = doc.objects.get_mut(&obj_id)
                    {
                        upgrade_annotation_dict(dict, ann, basis, visible);
                    }
                    updated_entries.push(Object::Reference(obj_id));
                }
                other => updated_entries.push(other),
            }
        }

        if array_changed {
            if let Some(arr_id) = annots_ref_id {
                doc.objects.insert(arr_id, Object::Array(updated_entries));
            } else if let Some(Object::Dictionary(page_dict)) = doc.objects.get_mut(&page_id) {
                page_dict.set("Annots", Object::Array(updated_entries));
            }
        }
    }

    let mut out = Vec::with_capacity(pdf_bytes.len() + 2048);
    doc.save_to(&mut out)
        .map_err(|e| format!("lopdf save failed: {e}"))?;
    Ok(out)
}

fn upgrade_annotation_dict(
    dict: &mut Dictionary,
    ann: &Annotation,
    basis: PagePdfBasis,
    visible: bool,
) {
    let style = ann.style;
    let rgb = color_array(style.color);
    let fill_rgb = color_array(style.fill_color);

    // Clear the staging tag first; only text-bearing annotations re-populate `/Contents`.
    dict.remove(b"Contents");
    dict.set(
        "NM",
        Object::String(
            format!("{FFPDF_NM_PREFIX}{}", ann.id.0).into_bytes(),
            StringFormat::Literal,
        ),
    );
    dict.set("T", encode_pdf_text_string(FFPDF_CREATOR));
    dict.set(
        "F",
        Object::Integer(if visible {
            PDF_ANNOT_FLAG_PRINT
        } else {
            PDF_ANNOT_FLAG_HIDDEN
        }),
    );
    dict.set("CA", Object::Real(f64::from(style.opacity.clamp(0.05, 1.0))));

    match &ann.shape {
        Shape::Highlight { quads, kind } => {
            let subtype: &[u8] = match kind {
                TextMarkupKind::Highlight => b"Highlight",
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
            dict.set("Subtype", Object::Name(b"FreeText".to_vec()));
            dict.set("Contents", encode_pdf_text_string(content));
            let da = format!(
                "/Helv {:.1} Tf {:.3} {:.3} {:.3} rg",
                style.font_size.clamp(6.0, 144.0),
                style.color[0].clamp(0.0, 1.0),
                style.color[1].clamp(0.0, 1.0),
                style.color[2].clamp(0.0, 1.0),
            );
            dict.set("DA", Object::String(da.into_bytes(), StringFormat::Literal));
            let mut bs = Dictionary::new();
            bs.set("W", Object::Real(0.0));
            dict.set("BS", Object::Dictionary(bs));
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
            dict.set("Subtype", Object::Name(b"FreeText".to_vec()));
            dict.set("IT", Object::Name(b"FreeTextCallout".to_vec()));
            dict.set("Contents", encode_pdf_text_string(content));
            dict.set("C", rgb);
            let da = format!(
                "/Helv {:.1} Tf 0.140 0.150 0.170 rg",
                style.font_size.clamp(6.0, 72.0),
            );
            dict.set("DA", Object::String(da.into_bytes(), StringFormat::Literal));
            let pt_tf = PaperFrame::identity(
                Rectangle::new(Point::ORIGIN, basis.page_points),
                basis.page_points,
            );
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
                let mid = leader
                    .control_points
                    .first()
                    .copied()
                    .unwrap_or_else(|| {
                        Point::new(
                            (leader.start.x + leader.end.x) * 0.5,
                            leader.end.y,
                        )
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
        Shape::Rect { .. } if style.rect_border == RectBorderStyle::Normal => {
            dict.set("Subtype", Object::Name(b"Square".to_vec()));
            dict.set("C", rgb);
            if style.fill_enabled {
                dict.set("IC", fill_rgb);
            }
            dict.set("BS", Object::Dictionary(build_border_style(style)));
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
        } if control_points.is_empty() => {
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
            dict.set("C", rgb);
            dict.set("BS", Object::Dictionary(build_border_style(style)));
        }
        Shape::Arrow {
            start,
            end,
            control_points,
        } if control_points.is_empty() => {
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
        Shape::Bubble { content, .. } => {
            // Keep crisp custom pill-badge & concave-beak appearance as an
            // individual unlocked `/Stamp` while exposing its text in `/Contents`.
            dict.set("Subtype", Object::Name(b"Stamp".to_vec()));
            dict.set("Contents", encode_pdf_text_string(content));
            dict.set("C", rgb);
        }
        // Rich FFPDF shapes (Wavy rect, curved line/arrow with control points,
        // smooth Catmull-Rom curve, embedded image) are each emitted as their
        // own individual unlocked `/Stamp` so every element can be independently
        // selected, moved, and deleted in external PDF editors.
        Shape::Rect { .. }
        | Shape::Line { .. }
        | Shape::Arrow { .. }
        | Shape::Curve { .. }
        | Shape::Image { .. } => {
            dict.set("Subtype", Object::Name(b"Stamp".to_vec()));
            dict.set("C", rgb);
        }
    }
}

fn color_array(rgba: [f32; 4]) -> Object {
    Object::Array(vec![
        Object::Real(f64::from(rgba[0].clamp(0.0, 1.0))),
        Object::Real(f64::from(rgba[1].clamp(0.0, 1.0))),
        Object::Real(f64::from(rgba[2].clamp(0.0, 1.0))),
    ])
}

fn build_border_style(style: super::model::AnnotationStyle) -> Dictionary {
    let mut bs = Dictionary::new();
    bs.set("W", Object::Real(f64::from(style.stroke_width.max(0.0))));
    if style.stroke_pattern == StrokePattern::Solid {
        bs.set("S", Object::Name(b"S".to_vec()));
    } else {
        bs.set("S", Object::Name(b"D".to_vec()));
        if let Some(segs) = super::paths::dash_segments(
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

/// Converts premultiplied RGBA8 pixels into straight BGRA8 for PDFium image objects,
/// then performs 2-ring RGB edge dilation into `alpha == 0` pixels adjacent to
/// non-transparent pixels.
fn premultiplied_rgba_to_straight_bgra(rgba: &[u8], width: usize, height: usize) -> Vec<u8> {
    let pixel_count = width * height;
    let mut bgra = vec![0_u8; pixel_count * 4];
    let mut seeded = vec![false; pixel_count];

    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let base = i * 4;
        let a = px[3];
        if a == 0 {
            bgra[base] = 255;
            bgra[base + 1] = 255;
            bgra[base + 2] = 255;
            bgra[base + 3] = 0;
        } else if a == 255 {
            bgra[base] = px[2];
            bgra[base + 1] = px[1];
            bgra[base + 2] = px[0];
            bgra[base + 3] = 255;
            seeded[i] = true;
        } else {
            let a32 = u32::from(a);
            let r = ((u32::from(px[0]) * 255 + a32 / 2) / a32).min(255) as u8;
            let g = ((u32::from(px[1]) * 255 + a32 / 2) / a32).min(255) as u8;
            let b = ((u32::from(px[2]) * 255 + a32 / 2) / a32).min(255) as u8;
            bgra[base] = b;
            bgra[base + 1] = g;
            bgra[base + 2] = r;
            bgra[base + 3] = a;
            seeded[i] = true;
        }
    }

    if width == 0 || height == 0 {
        return bgra;
    }

    let mut next_seeded = seeded.clone();
    for _ in 0..2 {
        let mut changed = false;
        for y in 0..height {
            let row = y * width;
            for x in 0..width {
                let idx = row + x;
                if seeded[idx] {
                    continue;
                }
                let mut sum_b = 0_u32;
                let mut sum_g = 0_u32;
                let mut sum_r = 0_u32;
                let mut count = 0_u32;

                let y0 = y.saturating_sub(1);
                let y1 = (y + 1).min(height - 1);
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(width - 1);
                for ny in y0..=y1 {
                    let nrow = ny * width;
                    for nx in x0..=x1 {
                        let nidx = nrow + nx;
                        if seeded[nidx] {
                            let nb = nidx * 4;
                            sum_b += u32::from(bgra[nb]);
                            sum_g += u32::from(bgra[nb + 1]);
                            sum_r += u32::from(bgra[nb + 2]);
                            count += 1;
                        }
                    }
                }
                if let Some(avg_b) = (sum_b + count / 2).checked_div(count) {
                    let base = idx * 4;
                    bgra[base] = avg_b as u8;
                    bgra[base + 1] = ((sum_g + count / 2) / count) as u8;
                    bgra[base + 2] = ((sum_r + count / 2) / count) as u8;
                    next_seeded[idx] = true;
                    changed = true;
                }
            }
        }
        if !changed {
            break;
        }
        seeded.copy_from_slice(&next_seeded);
    }

    bgra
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

fn basis_rect_to_pdf_transform(basis: PagePdfBasis, crop_vis: Rectangle) -> ([f32; 6], PdfRect) {
    let bl = basis.visual_to_pdf(crop_vis.x, crop_vis.y + crop_vis.height);
    let br = basis.visual_to_pdf(crop_vis.x + crop_vis.width, crop_vis.y + crop_vis.height);
    let tl = basis.visual_to_pdf(crop_vis.x, crop_vis.y);
    let tr = basis.visual_to_pdf(crop_vis.x + crop_vis.width, crop_vis.y);

    let matrix = [
        br.0 - bl.0,
        br.1 - bl.1,
        tl.0 - bl.0,
        tl.1 - bl.1,
        bl.0,
        bl.1,
    ];

    let min_x = bl.0.min(br.0).min(tl.0).min(tr.0);
    let max_x = bl.0.max(br.0).max(tl.0).max(tr.0);
    let min_y = bl.1.min(br.1).min(tl.1).min(tr.1);
    let max_y = bl.1.max(br.1).max(tl.1).max(tr.1);

    let bounds = PdfRect::new(
        PdfPoints::new(min_y),
        PdfPoints::new(min_x),
        PdfPoints::new(max_y),
        PdfPoints::new(max_x),
    );
    (matrix, bounds)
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
    fn native_per_object_annotations_write_standard_unlocked_subtypes_and_round_trip() {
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
                    content: "可编辑的 PDF 原生文本框".into(),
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

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, STAMP_DPI).unwrap();
        let saved_bytes = doc.save_to_bytes().unwrap();

        // Inspect with `lopdf` to verify standard ISO 32000-1 subtypes, unlocked flags, and /NM.
        let lopdf_doc = LopdfDoc::load_mem(&saved_bytes).unwrap();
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
            let dict = lopdf_doc.get_dictionary(entry.as_reference().unwrap()).unwrap();
            let flags = dict.get(b"F").unwrap().as_i64().unwrap();
            assert_eq!(flags & 64, 0, "annotation must not be ReadOnly");
            assert_eq!(flags & 128, 0, "annotation must not be Locked");
            assert!(dict.get(b"AP").is_ok(), "annotation must carry /AP stream");
            let nm = decode_pdf_text_string(dict.get(b"NM").unwrap()).unwrap();
            let id: u64 = nm.strip_prefix(FFPDF_NM_PREFIX).unwrap().parse().unwrap();
            let subtype = String::from_utf8(dict.get(b"Subtype").unwrap().as_name().unwrap().to_vec()).unwrap();
            subtypes_by_id.insert(id, subtype);
            if id == 1 {
                assert!(dict.get(b"Contents").is_err(), "Square must not carry hover tooltip /Contents");
            }
            if id == 2 {
                assert_eq!(
                    decode_pdf_text_string(dict.get(b"Contents").unwrap()).unwrap(),
                    "可编辑的 PDF 原生文本框"
                );
                assert!(dict.get(b"DA").is_ok());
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
        assert_eq!(subtypes_by_id.get(&3).map(String::as_str), Some("Highlight"));
        assert_eq!(subtypes_by_id.get(&4).map(String::as_str), Some("Line"));
        assert_eq!(subtypes_by_id.get(&5).map(String::as_str), Some("Polygon"));
        assert_eq!(subtypes_by_id.get(&6).map(String::as_str), Some("Ink"));
        assert_eq!(subtypes_by_id.get(&7).map(String::as_str), Some("Stamp"));

        // External viewer renders crisp pixels for every annotation.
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

        // Simulate an external PDF editor (Acrobat/WPS) deleting annotation #10
        // and editing #11's FreeText `/Contents`, while also adding a third-party note.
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
        ext.objects.insert(third_party_id, Object::Dictionary(third_party));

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
            let nm = decode_pdf_text_string(
                ext.get_dictionary(r).unwrap().get(b"NM").unwrap(),
            )
            .unwrap();
            if nm == "ffpdf-ann-10" {
                // Externally deleted!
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

        // Reopen in FFPDF: #10 is gone, #11 carries the edited text, and ThirdParty stays untouched!
        let mut reopened = pdfium.load_pdf_from_byte_vec(edited_bytes, None).unwrap();
        let loaded = extract_and_strip_annotations(&mut reopened);
        let page0 = loaded.pages.get(&0).unwrap();
        assert_eq!(page0.len(), 1);
        assert_eq!(page0[0].id, AnnotationId(11));
        match &page0[0].shape {
            Shape::Text { content, .. } => assert_eq!(content, "外部软件修改后的中文"),
            other => panic!("expected Text, got {other:?}"),
        }
        // Only the third-party annotation remains in the PDFium page.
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
    fn edge_dilation_bleeds_rgb_into_transparent_neighbors_without_dark_halos() {
        let mut rgba = vec![0_u8; 3 * 3 * 4];
        rgba[4 * 4] = 240;
        rgba[4 * 4 + 1] = 20;
        rgba[4 * 4 + 2] = 30;
        rgba[4 * 4 + 3] = 255;

        let bgra = premultiplied_rgba_to_straight_bgra(&rgba, 3, 3);
        for i in 0..9 {
            let b = bgra[i * 4];
            let g = bgra[i * 4 + 1];
            let r = bgra[i * 4 + 2];
            let a = bgra[i * 4 + 3];
            assert_eq!((r, g, b), (240, 20, 30));
            assert_eq!(a, if i == 4 { 255 } else { 0 });
        }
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

        apply_annotations_to_document(pdfium, &mut doc, &snapshot, 144.0).unwrap();
        let bytes = doc.save_to_bytes().unwrap();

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
        assert_eq!(dict.get(b"Subtype").unwrap().as_name().unwrap(), b"FreeText");
        assert_eq!(dict.get(b"IT").unwrap().as_name().unwrap(), b"FreeTextCallout");
        assert!(dict.get(b"CL").is_ok());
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
}
