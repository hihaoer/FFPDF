//! Pure-Rust PDF decryption, permission unlocking, and digital signature removal.
//!
//! Combines PDFium (for full RC4/AES/PDF-2.0 decryption and permission stripping
//! via clean page reconstruction) with `lopdf` (for lossless outline preservation,
//! `/Perms` / `/DocMDP` / `/UR3` lock removal, `/AcroForm` `/SigFlags` cleanup,
//! and `/FT /Sig` signature stripping with optional visual stamp preservation).

use std::collections::HashSet;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lopdf::{Dictionary, Document as LopdfDoc, Object, ObjectId};
use pdfium_render::prelude::*;

use crate::i18n::Language;

static UNLOCK_TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// User-selected options for unlocking a PDF file.
#[derive(Debug, Clone)]
pub struct UnlockOptions {
    pub input_path: PathBuf,
    pub output_path: PathBuf,
    /// Optional open/user password for password-protected PDFs.
    /// Leave `None` or empty when only removing owner/permission restrictions or signatures.
    pub password: Option<String>,
    /// Remove PDF encryption (`/Encrypt`) and printing/copying/editing permission restrictions.
    pub remove_encryption: bool,
    /// Remove digital signatures (`/FT /Sig`, `/SigFlags`) and modification locks (`/Perms`).
    pub remove_signatures: bool,
    /// When `remove_signatures` is enabled, also delete visible signature stamp appearances
    /// from pages instead of flattening them into static non-signature stamps.
    pub remove_signature_appearances: bool,
}

/// Result summary returned after successfully unlocking a PDF file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnlockSummary {
    pub output_path: PathBuf,
    pub page_count: u32,
    pub had_encryption: bool,
    pub removed_perms: bool,
    pub removed_signatures: usize,
}

impl UnlockSummary {
    pub fn describe(&self, lang: Language) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.had_encryption {
            parts.push(
                lang.pick("已解除加密与权限限制", "Removed encryption & restrictions")
                    .to_string(),
            );
        }
        if self.removed_perms {
            parts.push(
                lang.pick("已清除文档修改锁", "Removed document modification locks")
                    .to_string(),
            );
        }
        if self.removed_signatures > 0 {
            let n = self.removed_signatures;
            parts.push(match lang {
                Language::Zh => format!("已移除 {n} 个数字签名"),
                Language::En => format!(
                    "Removed {n} digital signature{}",
                    if n == 1 { "" } else { "s" }
                ),
            });
        }
        if parts.is_empty() {
            lang.pick(
                "已生成无限制明文 PDF 副本",
                "Saved unlocked unrestricted PDF copy",
            )
            .to_string()
        } else {
            parts.join(lang.pick("，", ", "))
        }
    }
}

/// Unlocks `opts.input_path` according to `opts` and writes the result atomically
/// to `opts.output_path`. Safe to invoke from a background thread (acquires the
/// global PDFium exclusive lock only for the brief PDFium decryption step).
pub fn unlock_pdf_file(opts: &UnlockOptions) -> Result<UnlockSummary, String> {
    let lang = crate::i18n::current();
    if !opts.remove_encryption && !opts.remove_signatures {
        return Err(lang
            .pick(
                "请至少勾选一项解锁操作",
                "Select at least one unlock option",
            )
            .to_string());
    }
    let raw_bytes = fs::read(&opts.input_path).map_err(|e| match lang {
        Language::Zh => format!("无法读取源文件：{e}"),
        Language::En => format!("Could not read source PDF: {e}"),
    })?;

    let lopdf_probe = LopdfDoc::load_mem(&raw_bytes);
    let had_encryption = match &lopdf_probe {
        Ok(doc) => doc.is_encrypted() || doc.trailer.get(b"Encrypt").is_ok(),
        Err(_) => raw_bytes.windows(8).any(|w| w == b"/Encrypt"),
    };

    let (mut doc, page_count) = if had_encryption || lopdf_probe.is_err() {
        decrypt_with_pdfium(opts, lang)?
    } else if let Ok(mut direct_doc) = lopdf_probe {
        let count = direct_doc.get_pages().len() as u32;
        if opts.remove_encryption {
            direct_doc.trailer.remove(b"Encrypt");
        }
        (direct_doc, count)
    } else {
        decrypt_with_pdfium(opts, lang)?
    };

    if opts.remove_encryption {
        doc.trailer.remove(b"Encrypt");
    }

    let (removed_perms, removed_signatures) = if opts.remove_signatures {
        strip_signatures_and_perms(&mut doc, opts.remove_signature_appearances)
    } else {
        (false, 0)
    };

    let mut out_bytes = Vec::with_capacity(raw_bytes.len() + 2048);
    doc.save_to(&mut out_bytes).map_err(|e| match lang {
        Language::Zh => format!("生成解锁后的 PDF 失败：{e}"),
        Language::En => format!("Failed to serialize unlocked PDF: {e}"),
    })?;

    write_file_atomically(&opts.output_path, &out_bytes, lang)?;

    Ok(UnlockSummary {
        output_path: opts.output_path.clone(),
        page_count,
        had_encryption,
        removed_perms,
        removed_signatures,
    })
}

fn decrypt_with_pdfium(opts: &UnlockOptions, lang: Language) -> Result<(LopdfDoc, u32), String> {
    let password = opts
        .password
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let (plain_bytes, outlines, heights, page_count) = {
        let _exclusive = super::worker::exclusive();
        let pdfium = super::worker::pdfium().as_ref().map_err(|e| e.clone())?;

        let src_doc = pdfium
            .load_pdf_from_file(&opts.input_path, password)
            .map_err(|e| describe_unlock_open_error(&e, password.is_some(), lang))?;

        let info = super::worker::describe(&src_doc, 0, &opts.input_path);
        let page_count = info.pages.len() as u32;
        if page_count == 0 {
            return Err(lang
                .pick("源 PDF 不包含任何页面", "Source PDF contains no pages")
                .to_string());
        }
        let heights: Vec<f32> = info.pages.iter().map(|p| p.height).collect();
        let outlines = info.outline;

        // Rebuilding into a fresh PdfDocument guarantees 100% removal of `/Encrypt`
        // and every owner/permission restriction while keeping all vector graphics,
        // fonts, text layers, links, and page annotations lossless.
        let mut clean_doc = pdfium.create_new_pdf().map_err(|e| e.to_string())?;
        let range = if page_count == 1 {
            "1".to_string()
        } else {
            format!("1-{page_count}")
        };
        clean_doc
            .pages_mut()
            .copy_pages_from_document(&src_doc, &range, 0)
            .map_err(|e| match lang {
                Language::Zh => format!("重建解密页面失败：{e}"),
                Language::En => format!("Failed to rebuild decrypted pages: {e}"),
            })?;

        let bytes = clean_doc.save_to_bytes().map_err(|e| match lang {
            Language::Zh => format!("导出解密 PDF 数据失败：{e}"),
            Language::En => format!("Failed to export decrypted PDF bytes: {e}"),
        })?;

        (bytes, outlines, heights, page_count)
    };

    let mut doc = LopdfDoc::load_mem(&plain_bytes).map_err(|e| match lang {
        Language::Zh => format!("解析解密后的 PDF 失败：{e}"),
        Language::En => format!("Failed to parse decrypted PDF: {e}"),
    })?;
    doc.trailer.remove(b"Encrypt");

    if !outlines.is_empty() {
        let _ = super::outline_pdf::apply_outlines_to_lopdf(&mut doc, &outlines, &heights);
    }

    Ok((doc, page_count))
}

fn describe_unlock_open_error(
    error: &PdfiumError,
    supplied_password: bool,
    lang: Language,
) -> String {
    let is_pw = matches!(
        error,
        PdfiumError::PdfiumLibraryInternalError(PdfiumInternalError::PasswordError)
    ) || error.to_string().to_ascii_lowercase().contains("password");
    if is_pw {
        if supplied_password {
            lang.pick(
                "打开密码不正确，请核对后重试",
                "Incorrect open password. Please verify and try again.",
            )
            .to_string()
        } else {
            lang.pick(
                "该 PDF 设有打开密码，请输入密码后重试",
                "This PDF requires an open password. Please enter it and try again.",
            )
            .to_string()
        }
    } else {
        match lang {
            Language::Zh => format!("无法打开源 PDF：{error}"),
            Language::En => format!("Could not open source PDF: {error}"),
        }
    }
}

/// Removes document modification locks (`/Perms` containing `/DocMDP` / `/UR3` / `/UR`),
/// `/AcroForm /SigFlags`, and all `/FT /Sig` digital signature fields & widgets.
///
/// Returns `(removed_perms, removed_signature_count)`.
pub(crate) fn strip_signatures_and_perms(
    doc: &mut LopdfDoc,
    remove_appearances: bool,
) -> (bool, usize) {
    let mut removed_perms = false;
    if let Ok(catalog) = doc.catalog_mut()
        && catalog.remove(b"Perms").is_some()
    {
        removed_perms = true;
    }

    // 1. Collect all indirect object IDs that represent signature fields or signature widgets.
    let sig_ids = collect_signature_object_ids(doc);
    let mut removed_sig_ids: HashSet<ObjectId> = HashSet::new();
    let mut removed_inline_sigs: usize = 0;

    // 2. Clean `/Catalog -> /AcroForm`: drop `/SigFlags` and remove signature fields from `/Fields`
    //    and any container `/Kids`.
    let acro_info = doc
        .catalog()
        .ok()
        .and_then(|c| c.get(b"AcroForm").ok().cloned());
    match acro_info {
        Some(Object::Reference(acro_id)) => {
            if let Ok(mut acro_dict) = doc.get_dictionary(acro_id).cloned() {
                acro_dict.remove(b"SigFlags");
                if let Ok(fields_obj) = acro_dict.get(b"Fields").cloned() {
                    let filtered = filter_sig_array(
                        doc,
                        fields_obj,
                        &sig_ids,
                        &mut removed_sig_ids,
                        &mut removed_inline_sigs,
                    );
                    acro_dict.set("Fields", filtered);
                }
                doc.objects.insert(acro_id, Object::Dictionary(acro_dict));
            }
        }
        Some(Object::Dictionary(mut acro_dict)) => {
            acro_dict.remove(b"SigFlags");
            if let Ok(fields_obj) = acro_dict.get(b"Fields").cloned() {
                let filtered = filter_sig_array(
                    doc,
                    fields_obj,
                    &sig_ids,
                    &mut removed_sig_ids,
                    &mut removed_inline_sigs,
                );
                acro_dict.set("Fields", filtered);
            }
            if let Ok(catalog) = doc.catalog_mut() {
                catalog.set("AcroForm", Object::Dictionary(acro_dict));
            }
        }
        _ => {}
    }

    // Also prune signature entries from any parent field `/Kids` arrays.
    let container_ids: Vec<ObjectId> = doc
        .objects
        .iter()
        .filter_map(|(&id, obj)| match obj {
            Object::Dictionary(d) if d.get(b"Kids").is_ok() && !sig_ids.contains(&id) => Some(id),
            _ => None,
        })
        .collect();
    for cid in container_ids {
        if let Ok(kids_obj) = doc
            .get_dictionary(cid)
            .and_then(|d| d.get(b"Kids").cloned())
        {
            let filtered = filter_sig_array(
                doc,
                kids_obj,
                &sig_ids,
                &mut removed_sig_ids,
                &mut removed_inline_sigs,
            );
            if let Some(Object::Dictionary(d)) = doc.objects.get_mut(&cid) {
                d.set("Kids", filtered);
            }
        }
    }

    // 3. Process every page's `/Annots`: strip signature widgets or convert visible
    //    signature stamps into static non-signature `/Stamp` annotations.
    let page_ids: Vec<ObjectId> = doc.get_pages().into_values().collect();
    for page_id in page_ids {
        let annots_entry = doc
            .get_dictionary(page_id)
            .ok()
            .and_then(|d| d.get(b"Annots").ok().cloned());
        let (arr_id_opt, entries) = match annots_entry {
            Some(Object::Reference(arr_id)) => match doc.get_object(arr_id) {
                Ok(Object::Array(arr)) => (Some(arr_id), arr.clone()),
                _ => continue,
            },
            Some(Object::Array(arr)) => (None, arr),
            _ => continue,
        };

        let mut kept: Vec<Object> = Vec::with_capacity(entries.len());
        let mut modified = false;
        for entry in entries {
            match entry {
                Object::Reference(id) => {
                    let is_sig = sig_ids.contains(&id)
                        || doc
                            .get_dictionary(id)
                            .ok()
                            .is_some_and(|d| is_signature_dict(doc, d));
                    if !is_sig {
                        kept.push(Object::Reference(id));
                        continue;
                    }
                    removed_sig_ids.insert(id);
                    modified = true;
                    let has_ap = doc
                        .get_dictionary(id)
                        .ok()
                        .is_some_and(|d| d.get(b"AP").is_ok());
                    if !remove_appearances && has_ap {
                        if let Some(Object::Dictionary(d)) = doc.objects.get_mut(&id) {
                            flatten_sig_widget_to_stamp(d);
                        }
                        kept.push(Object::Reference(id));
                    }
                }
                Object::Dictionary(mut d) => {
                    if !is_signature_dict(doc, &d) {
                        kept.push(Object::Dictionary(d));
                        continue;
                    }
                    removed_inline_sigs += 1;
                    modified = true;
                    if !remove_appearances && d.get(b"AP").is_ok() {
                        flatten_sig_widget_to_stamp(&mut d);
                        kept.push(Object::Dictionary(d));
                    }
                }
                other => kept.push(other),
            }
        }

        if modified {
            if let Some(arr_id) = arr_id_opt {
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

    (removed_perms, removed_sig_ids.len() + removed_inline_sigs)
}

fn collect_signature_object_ids(doc: &LopdfDoc) -> HashSet<ObjectId> {
    let mut ids = HashSet::new();
    for (&id, obj) in &doc.objects {
        if let Object::Dictionary(d) = obj
            && is_signature_dict(doc, d)
        {
            ids.insert(id);
        }
    }
    ids
}

fn is_signature_dict(doc: &LopdfDoc, dict: &Dictionary) -> bool {
    if matches!(dict.get(b"FT").ok(), Some(Object::Name(n)) if n == b"Sig") {
        return true;
    }
    if matches!(dict.get(b"Type").ok(), Some(Object::Name(n)) if n == b"Sig") {
        return true;
    }
    if let Ok(v_obj) = dict.get(b"V") {
        let v_dict = match v_obj {
            Object::Reference(id) => doc.get_dictionary(*id).ok(),
            Object::Dictionary(d) => Some(d),
            _ => None,
        };
        if let Some(vd) = v_dict
            && (matches!(vd.get(b"Type").ok(), Some(Object::Name(n)) if n == b"Sig")
                || (vd.get(b"ByteRange").is_ok() && vd.get(b"Contents").is_ok()))
        {
            return true;
        }
    }
    // Walk `/Parent` chain up to 8 levels for inherited `/FT /Sig`.
    let mut cur_parent = dict.get(b"Parent").ok();
    for _ in 0..8 {
        let Some(Object::Reference(pid)) = cur_parent else {
            break;
        };
        let Ok(pdict) = doc.get_dictionary(*pid) else {
            break;
        };
        if matches!(pdict.get(b"FT").ok(), Some(Object::Name(n)) if n == b"Sig") {
            return true;
        }
        cur_parent = pdict.get(b"Parent").ok();
    }
    false
}

fn filter_sig_array(
    doc: &mut LopdfDoc,
    arr_obj: Object,
    sig_ids: &HashSet<ObjectId>,
    removed_sig_ids: &mut HashSet<ObjectId>,
    removed_inline_sigs: &mut usize,
) -> Object {
    match arr_obj {
        Object::Reference(arr_id) => {
            if let Ok(Object::Array(items)) = doc.get_object(arr_id).cloned() {
                let filtered =
                    filter_sig_items(doc, items, sig_ids, removed_sig_ids, removed_inline_sigs);
                doc.objects.insert(arr_id, Object::Array(filtered));
            }
            Object::Reference(arr_id)
        }
        Object::Array(items) => {
            let filtered =
                filter_sig_items(doc, items, sig_ids, removed_sig_ids, removed_inline_sigs);
            Object::Array(filtered)
        }
        other => other,
    }
}

fn filter_sig_items(
    doc: &LopdfDoc,
    items: Vec<Object>,
    sig_ids: &HashSet<ObjectId>,
    removed_sig_ids: &mut HashSet<ObjectId>,
    removed_inline_sigs: &mut usize,
) -> Vec<Object> {
    items
        .into_iter()
        .filter(|item| match item {
            Object::Reference(id) => {
                if sig_ids.contains(id) {
                    removed_sig_ids.insert(*id);
                    false
                } else {
                    true
                }
            }
            Object::Dictionary(d) if is_signature_dict(doc, d) => {
                *removed_inline_sigs += 1;
                false
            }
            _ => true,
        })
        .collect()
}

/// Converts a visible signature widget annotation into an ordinary static `/Stamp`
/// annotation so its visual seal remains on the page while all cryptographic
/// signature bindings, form fields, and modification locks are completely removed.
fn flatten_sig_widget_to_stamp(dict: &mut Dictionary) {
    dict.set("Type", Object::Name(b"Annot".to_vec()));
    dict.set("Subtype", Object::Name(b"Stamp".to_vec()));
    dict.set("F", Object::Integer(4)); // Print flag only (not ReadOnly/Locked)
    for key in [
        &b"FT"[..],
        &b"V"[..],
        &b"T"[..],
        &b"TU"[..],
        &b"TM"[..],
        &b"Ff"[..],
        &b"Lock"[..],
        &b"SV"[..],
        &b"Parent"[..],
        &b"Kids"[..],
        &b"SigFlags"[..],
        &b"AA"[..],
        &b"A"[..],
        &b"DR"[..],
        &b"DA"[..],
    ] {
        dict.remove(key);
    }
}

fn write_file_atomically(dest: &Path, bytes: &[u8], lang: Language) -> Result<(), String> {
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let seq = UNLOCK_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let tmp_name = format!(
        ".{}.ffpdf-unlock-{pid}-{seq}.tmp",
        dest.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output.pdf")
    );
    let tmp_path = parent.join(tmp_name);
    {
        let mut file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)
            .map_err(|e| match lang {
                Language::Zh => format!("无法创建临时输出文件：{e}"),
                Language::En => format!("Could not create temporary output file: {e}"),
            })?;
        file.write_all(bytes).map_err(|e| {
            let _ = fs::remove_file(&tmp_path);
            match lang {
                Language::Zh => format!("写入解锁文件失败：{e}"),
                Language::En => format!("Failed writing unlocked PDF: {e}"),
            }
        })?;
        let _ = file.sync_all();
    }
    if dest.exists() {
        let _ = fs::remove_file(dest);
    }
    fs::rename(&tmp_path, dest).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        match lang {
            Language::Zh => format!("无法保存到目标路径：{e}"),
            Language::En => format!("Could not save to destination path: {e}"),
        }
    })
}

/// Suggests `<stem>_unlocked.pdf` beside `input_path`.
pub fn default_unlocked_filename(input_path: &Path) -> String {
    let stem = input_path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("document");
    format!("{stem}_unlocked.pdf")
}

#[cfg(test)]
mod tests {
    use super::*;
    use lopdf::Stream;

    fn build_signed_locked_pdf() -> Vec<u8> {
        let mut doc = LopdfDoc::with_version("1.7");
        let pages_id = doc.new_object_id();
        let content_id = doc.new_object_id();
        doc.objects.insert(
            content_id,
            Object::Stream(Stream::new(
                Dictionary::new(),
                b"BT /F1 12 Tf 72 720 Td (Signed) Tj ET".to_vec(),
            )),
        );

        // Signature value dictionary (`/Type /Sig` + `/ByteRange` + `/Contents`).
        let sig_val_id = doc.new_object_id();
        let mut sig_val = Dictionary::new();
        sig_val.set("Type", Object::Name(b"Sig".to_vec()));
        sig_val.set("Filter", Object::Name(b"Adobe.PPKLite".to_vec()));
        sig_val.set("SubFilter", Object::Name(b"adbe.pkcs7.detached".to_vec()));
        sig_val.set(
            "ByteRange",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(100),
                Object::Integer(200),
                Object::Integer(50),
            ]),
        );
        sig_val.set(
            "Contents",
            Object::String(vec![0x30, 0x82], lopdf::StringFormat::Hexadecimal),
        );
        doc.objects.insert(sig_val_id, Object::Dictionary(sig_val));

        // Visible signature appearance Form XObject.
        let ap_id = doc.new_object_id();
        let mut ap_dict = Dictionary::new();
        ap_dict.set("Type", Object::Name(b"XObject".to_vec()));
        ap_dict.set("Subtype", Object::Name(b"Form".to_vec()));
        ap_dict.set(
            "BBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(120),
                Object::Integer(40),
            ]),
        );
        doc.objects.insert(
            ap_id,
            Object::Stream(Stream::new(ap_dict, b"1 0 0 rg 0 0 120 40 re f".to_vec())),
        );

        let mut ap_map = Dictionary::new();
        ap_map.set("N", Object::Reference(ap_id));

        // Signature widget annotation (visible).
        let sig_widget_id = doc.new_object_id();
        let mut sig_widget = Dictionary::new();
        sig_widget.set("Type", Object::Name(b"Annot".to_vec()));
        sig_widget.set("Subtype", Object::Name(b"Widget".to_vec()));
        sig_widget.set("FT", Object::Name(b"Sig".to_vec()));
        sig_widget.set(
            "T",
            Object::String(b"Signature1".to_vec(), lopdf::StringFormat::Literal),
        );
        sig_widget.set("V", Object::Reference(sig_val_id));
        sig_widget.set(
            "Rect",
            Object::Array(vec![
                Object::Integer(72),
                Object::Integer(600),
                Object::Integer(192),
                Object::Integer(640),
            ]),
        );
        sig_widget.set("AP", Object::Dictionary(ap_map));
        doc.objects
            .insert(sig_widget_id, Object::Dictionary(sig_widget));

        // Invisible signature field (no `/AP`).
        let invis_sig_id = doc.new_object_id();
        let mut invis_sig = Dictionary::new();
        invis_sig.set("Type", Object::Name(b"Annot".to_vec()));
        invis_sig.set("Subtype", Object::Name(b"Widget".to_vec()));
        invis_sig.set("FT", Object::Name(b"Sig".to_vec()));
        invis_sig.set(
            "T",
            Object::String(b"DocCert".to_vec(), lopdf::StringFormat::Literal),
        );
        invis_sig.set("V", Object::Reference(sig_val_id));
        invis_sig.set(
            "Rect",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(0),
            ]),
        );
        doc.objects
            .insert(invis_sig_id, Object::Dictionary(invis_sig));

        let page_id = doc.new_object_id();
        let mut page = Dictionary::new();
        page.set("Type", Object::Name(b"Page".to_vec()));
        page.set("Parent", Object::Reference(pages_id));
        page.set(
            "MediaBox",
            Object::Array(vec![
                Object::Integer(0),
                Object::Integer(0),
                Object::Integer(595),
                Object::Integer(842),
            ]),
        );
        page.set("Contents", Object::Reference(content_id));
        page.set(
            "Annots",
            Object::Array(vec![
                Object::Reference(sig_widget_id),
                Object::Reference(invis_sig_id),
            ]),
        );
        doc.objects.insert(page_id, Object::Dictionary(page));

        let mut pages = Dictionary::new();
        pages.set("Type", Object::Name(b"Pages".to_vec()));
        pages.set("Kids", Object::Array(vec![Object::Reference(page_id)]));
        pages.set("Count", Object::Integer(1));
        doc.objects.insert(pages_id, Object::Dictionary(pages));

        let acro_id = doc.new_object_id();
        let mut acro = Dictionary::new();
        acro.set("SigFlags", Object::Integer(3));
        acro.set(
            "Fields",
            Object::Array(vec![
                Object::Reference(sig_widget_id),
                Object::Reference(invis_sig_id),
            ]),
        );
        doc.objects.insert(acro_id, Object::Dictionary(acro));

        let mut perms = Dictionary::new();
        perms.set("DocMDP", Object::Reference(sig_val_id));

        let catalog_id = doc.new_object_id();
        let mut catalog = Dictionary::new();
        catalog.set("Type", Object::Name(b"Catalog".to_vec()));
        catalog.set("Pages", Object::Reference(pages_id));
        catalog.set("AcroForm", Object::Reference(acro_id));
        catalog.set("Perms", Object::Dictionary(perms));
        doc.objects.insert(catalog_id, Object::Dictionary(catalog));
        doc.trailer.set("Root", Object::Reference(catalog_id));

        let mut out = Vec::new();
        doc.save_to(&mut out).expect("save signed pdf");
        out
    }

    #[test]
    fn unlock_removes_perms_and_converts_visible_sig_to_static_stamp_by_default() {
        let dir = std::env::temp_dir().join(format!(
            "ffpdf_unlock_test_{}_{}",
            std::process::id(),
            UNLOCK_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let input = dir.join("signed.pdf");
        let output = dir.join("signed_unlocked.pdf");
        fs::write(&input, build_signed_locked_pdf()).unwrap();

        let summary = unlock_pdf_file(&UnlockOptions {
            input_path: input.clone(),
            output_path: output.clone(),
            password: None,
            remove_encryption: true,
            remove_signatures: true,
            remove_signature_appearances: false,
        })
        .expect("unlock succeeded");

        assert!(summary.removed_perms);
        assert_eq!(summary.removed_signatures, 2);
        assert_eq!(summary.page_count, 1);

        let cleaned = LopdfDoc::load(&output).expect("load unlocked pdf");
        assert!(cleaned.catalog().unwrap().get(b"Perms").is_err());
        let acro_ref = cleaned
            .catalog()
            .unwrap()
            .get(b"AcroForm")
            .unwrap()
            .as_reference()
            .unwrap();
        let acro = cleaned.get_dictionary(acro_ref).unwrap();
        assert!(acro.get(b"SigFlags").is_err());
        assert!(acro.get(b"Fields").unwrap().as_array().unwrap().is_empty());

        // Visible signature widget kept as ordinary `/Stamp` with `/AP`, invisible one removed.
        let page_id = *cleaned.get_pages().values().next().unwrap();
        let annots = cleaned
            .get_dictionary(page_id)
            .unwrap()
            .get(b"Annots")
            .unwrap()
            .as_array()
            .unwrap();
        assert_eq!(annots.len(), 1);
        let stamp_id = annots[0].as_reference().unwrap();
        let stamp = cleaned.get_dictionary(stamp_id).unwrap();
        assert_eq!(stamp.get(b"Subtype").unwrap().as_name().unwrap(), b"Stamp");
        assert!(stamp.get(b"FT").is_err());
        assert!(stamp.get(b"V").is_err());
        assert!(stamp.get(b"AP").is_ok());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unlock_removes_visible_signature_appearances_when_requested() {
        let dir = std::env::temp_dir().join(format!(
            "ffpdf_unlock_test_strip_ap_{}_{}",
            std::process::id(),
            UNLOCK_TMP_SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&dir).unwrap();
        let input = dir.join("signed.pdf");
        let output = dir.join("signed_clean.pdf");
        fs::write(&input, build_signed_locked_pdf()).unwrap();

        let summary = unlock_pdf_file(&UnlockOptions {
            input_path: input,
            output_path: output.clone(),
            password: None,
            remove_encryption: true,
            remove_signatures: true,
            remove_signature_appearances: true,
        })
        .expect("unlock succeeded");

        assert!(summary.removed_perms);
        assert_eq!(summary.removed_signatures, 2);

        let cleaned = LopdfDoc::load(&output).expect("load cleaned pdf");
        let page_id = *cleaned.get_pages().values().next().unwrap();
        assert!(
            cleaned
                .get_dictionary(page_id)
                .unwrap()
                .get(b"Annots")
                .is_err()
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
