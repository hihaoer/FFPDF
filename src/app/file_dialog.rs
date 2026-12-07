use std::path::PathBuf;

use iced::Task;

use crate::engine::{self, JobKind};
use crate::motion::Tween;
use crate::ui::dialog;

use super::{App, Message, PendingJob, Toast, Tone};

impl App {
    fn export_prefs(&mut self) -> &mut crate::preferences::ExportPreferences {
        self.export_prefs.get_or_insert_with(|| {
            if cfg!(test) {
                crate::preferences::ExportPreferences::default()
            } else {
                crate::preferences::load_export_preferences()
            }
        })
    }

    pub(super) fn show_dialog(&mut self, kind: dialog::Kind) {
        if !matches!(
            kind,
            dialog::Kind::Settings
                | dialog::Kind::About
                | dialog::Kind::HiddenOptions
                | dialog::Kind::UnlockPdf
        ) && (self.document_busy()
            || self.tab.opening.is_some()
            || self.document().is_none_or(|doc| doc.pages.is_empty()))
        {
            return;
        }
        self.more_open = false;
        self.jobs.next_dialog_serial();
        let mut state = dialog::State::new(kind);
        if kind == dialog::Kind::UnlockPdf {
            state.unlock_input = self
                .document()
                .map(|doc| doc.path.clone())
                .filter(|p| !crate::formats::is_image(p));
        } else if kind == dialog::Kind::Export {
            let prefs = *self.export_prefs();
            state.format = prefs.format;
            state.scale = prefs.scale_for(state.format);
            state.quality = prefs.jpg_quality;
            state.selected_pages = self.target_slots();
            state.range_input = crate::ui::expand::format_page_range(&state.selected_pages);
        } else if kind == dialog::Kind::DeletePages {
            let page_count = self.tab.viewer.page_count();
            let mut slots = self.target_slots();
            slots.retain(|&s| s < page_count);
            slots.sort_unstable();
            slots.dedup();
            state.selected_pages = slots;
            state.range_input = crate::ui::expand::format_page_range(&state.selected_pages);
        } else if kind == dialog::Kind::InsertBlankPages {
            state.blank_position = dialog::BlankInsertPosition::AfterCurrent;
            state.blank_after_page = (self.current_page() + 1).to_string();
            state.blank_count = 1;
            state.blank_paper = dialog::BlankPaperSize::MatchCurrent;
        }
        state.original_bytes = self
            .document()
            .and_then(|doc| std::fs::metadata(&doc.path).ok())
            .map(|metadata| metadata.len());
        self.dialog = Some(state);
        self.dialog_motion = Tween::new(0.0);
        self.dialog_motion
            .retarget(1.0, crate::motion::duration::DIALOG_OPEN);
    }

    /// Opens the Export dialog pre-seeded with `slots` and switched directly to
    /// `ExportScope::Selected` so the user can refine pages before exporting.
    pub(super) fn show_export_dialog_for(&mut self, mut slots: Vec<u32>) {
        self.show_dialog(dialog::Kind::Export);
        let page_count = self.tab.viewer.page_count();
        slots.retain(|&s| s < page_count);
        slots.sort_unstable();
        slots.dedup();
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::Export
        {
            dialog.selected_pages = slots;
            dialog.range_input = crate::ui::expand::format_page_range(&dialog.selected_pages);
            dialog.scope = dialog::ExportScope::Selected;
        }
    }

    fn estimate_dialog(&mut self) {
        self.jobs.next_estimate_revision();
        if let Some(dialog) = &mut self.dialog {
            dialog.estimate = None;
            if let dialog::Operation::Raster(settings) = dialog.operation()
                && settings.format == engine::raster::Format::Pdf
            {
                self.tab
                    .engine
                    .estimate_raster(self.jobs.estimate_revision, settings);
            }
        }
    }

    pub(super) fn apply_raster_estimate(
        &mut self,
        doc: u64,
        request: u64,
        bytes: Result<u64, String>,
    ) {
        if self.document().is_some_and(|current| current.id == doc)
            && request == self.jobs.estimate_revision
            && let Some(dialog) = &mut self.dialog
        {
            dialog.estimate = Some(bytes);
        }
    }

    pub(super) fn dialog_close(&mut self) {
        if self
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == dialog::Kind::Leave)
        {
            self.jobs.leave_action = None;
            self.jobs.leave_after_save = false;
        }
        self.jobs.next_dialog_serial();
        self.dialog_motion
            .retarget(0.0, crate::motion::duration::DIALOG_CLOSE);
    }

    fn save_export_prefs(&self) {
        if !cfg!(test)
            && let Some(prefs) = self.export_prefs
            && let Err(error) = crate::preferences::save_export_preferences(prefs)
        {
            log::warn!("could not save export preferences: {error}");
        }
    }

    pub(super) fn dialog_format(&mut self, format: dialog::ExportFormat) {
        let mut changed = false;
        let is_export = self
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == dialog::Kind::Export);
        let prefs = is_export.then(|| *self.export_prefs());
        if let Some(dialog) = &mut self.dialog {
            dialog.format = format;
            if let Some(mut prefs) = prefs {
                dialog.scale = prefs.scale_for(format);
                dialog.quality = prefs.jpg_quality;
                if prefs.format != format {
                    prefs.format = format;
                    self.export_prefs = Some(prefs);
                    changed = true;
                }
            }
        }
        if changed {
            self.save_export_prefs();
        }
    }

    pub(super) fn dialog_scope(&mut self, scope: dialog::ExportScope) {
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::Export
        {
            dialog.scope = scope;
            if scope == dialog::ExportScope::Selected && dialog.range_input.is_empty() {
                dialog.range_input = crate::ui::expand::format_page_range(&dialog.selected_pages);
            }
        }
    }

    pub(super) fn dialog_page_range_input(&mut self, raw: String) {
        let page_count = self.tab.viewer.page_count();
        if let Some(dialog) = &mut self.dialog
            && matches!(
                dialog.kind,
                dialog::Kind::Export | dialog::Kind::DeletePages
            )
        {
            dialog.selected_pages = crate::ui::expand::parse_page_range(&raw, page_count);
            dialog.range_input = raw;
            if dialog.kind == dialog::Kind::Export {
                dialog.scope = dialog::ExportScope::Selected;
            }
        }
    }

    pub(super) fn dialog_toggle_export_page(&mut self, page: u32) {
        let page_count = self.tab.viewer.page_count();
        if page >= page_count {
            return;
        }
        if let Some(dialog) = &mut self.dialog
            && matches!(
                dialog.kind,
                dialog::Kind::Export | dialog::Kind::DeletePages
            )
        {
            match dialog.selected_pages.binary_search(&page) {
                Ok(idx) => {
                    dialog.selected_pages.remove(idx);
                }
                Err(idx) => {
                    dialog.selected_pages.insert(idx, page);
                }
            }
            dialog.range_input = crate::ui::expand::format_page_range(&dialog.selected_pages);
            if dialog.kind == dialog::Kind::Export {
                dialog.scope = dialog::ExportScope::Selected;
            }
        }
    }

    pub(super) fn dialog_export_pages_preset(&mut self, preset: dialog::PageSelectionPreset) {
        let page_count = self.tab.viewer.page_count();
        if let Some(dialog) = &mut self.dialog
            && matches!(
                dialog.kind,
                dialog::Kind::Export | dialog::Kind::DeletePages
            )
        {
            let next: Vec<u32> = match preset {
                dialog::PageSelectionPreset::All => (0..page_count).collect(),
                dialog::PageSelectionPreset::Invert => (0..page_count)
                    .filter(|p| dialog.selected_pages.binary_search(p).is_err())
                    .collect(),
                dialog::PageSelectionPreset::Odd => {
                    (0..page_count).filter(|p| p % 2 == 0).collect()
                }
                dialog::PageSelectionPreset::Even => {
                    (0..page_count).filter(|p| p % 2 == 1).collect()
                }
            };
            dialog.selected_pages = next;
            dialog.range_input = crate::ui::expand::format_page_range(&dialog.selected_pages);
            if dialog.kind == dialog::Kind::Export {
                dialog.scope = dialog::ExportScope::Selected;
            }
        }
    }

    pub(super) fn dialog_blank_position(&mut self, pos: dialog::BlankInsertPosition) {
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::InsertBlankPages
        {
            dialog.blank_position = pos;
        }
    }

    pub(super) fn dialog_blank_after_page(&mut self, raw: String) {
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::InsertBlankPages
        {
            dialog.blank_after_page = raw.chars().filter(char::is_ascii_digit).take(6).collect();
        }
    }

    pub(super) fn dialog_blank_count(&mut self, count: u32) {
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::InsertBlankPages
        {
            dialog.blank_count = count.clamp(1, 99);
        }
    }

    pub(super) fn dialog_blank_paper(&mut self, paper: dialog::BlankPaperSize) {
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::InsertBlankPages
        {
            dialog.blank_paper = paper;
        }
    }

    pub(super) fn dialog_scale(&mut self, scale: f32) {
        let mut changed = false;
        if [1.0, 1.5, 2.0, 3.0].contains(&scale) {
            let is_export = self
                .dialog
                .as_ref()
                .is_some_and(|dialog| dialog.kind == dialog::Kind::Export);
            let prefs = is_export.then(|| *self.export_prefs());
            if let Some(dialog) = &mut self.dialog {
                dialog.scale = scale;
                if let Some(mut prefs) = prefs {
                    match dialog.format {
                        dialog::ExportFormat::Jpg => {
                            if prefs.jpg_scale != scale {
                                prefs.jpg_scale = scale;
                                self.export_prefs = Some(prefs);
                                changed = true;
                            }
                        }
                        dialog::ExportFormat::Png => {
                            if prefs.png_scale != scale {
                                prefs.png_scale = scale;
                                self.export_prefs = Some(prefs);
                                changed = true;
                            }
                        }
                        dialog::ExportFormat::Markdown | dialog::ExportFormat::Pdf => {}
                    }
                }
            }
        }
        if changed {
            self.save_export_prefs();
        }
    }

    pub(super) fn dialog_image_pdf(&mut self, value: bool) {
        if let Some(dialog) = &mut self.dialog {
            dialog.image_pdf = value;
        }
        self.estimate_dialog();
    }

    pub(super) fn dialog_dpi(&mut self, dpi: f32) {
        if [72.0, 144.0, 216.0].contains(&dpi) {
            if let Some(dialog) = &mut self.dialog {
                dialog.dpi = dpi;
            }
            self.estimate_dialog();
        }
    }

    pub(super) fn dialog_quality(&mut self, quality: u8) {
        let mut changed = false;
        if [60, 75, 90].contains(&quality) {
            let is_export = self
                .dialog
                .as_ref()
                .is_some_and(|dialog| dialog.kind == dialog::Kind::Export);
            let prefs = is_export.then(|| *self.export_prefs());
            if let Some(dialog) = &mut self.dialog {
                dialog.quality = quality;
                if let Some(mut prefs) = prefs
                    && dialog.format == dialog::ExportFormat::Jpg
                    && prefs.jpg_quality != quality
                {
                    prefs.jpg_quality = quality;
                    self.export_prefs = Some(prefs);
                    changed = true;
                }
            }
            self.estimate_dialog();
        }
        if changed {
            self.save_export_prefs();
        }
    }

    pub(super) fn dialog_confirm(&mut self) -> Task<Message> {
        if self.dialog.as_ref().is_some_and(|d| {
            matches!(
                d.kind,
                dialog::Kind::Settings
                    | dialog::Kind::About
                    | dialog::Kind::HiddenOptions
                    | dialog::Kind::Leave
            )
        }) {
            return Task::none();
        }
        if self
            .dialog
            .as_ref()
            .is_some_and(|dialog| dialog.kind == dialog::Kind::UnlockPdf)
        {
            return self.dialog_unlock_confirm();
        }
        let Some(doc) = self.document().cloned() else {
            return Task::none();
        };
        if self.document_busy() || self.tab.opening.is_some() {
            return Task::none();
        }
        let current = self.current_page();
        let page_count = self.tab.viewer.page_count();
        let order_count = self.tab.order.as_sources().len() as u32;
        let Some(dialog) = &mut self.dialog else {
            return Task::none();
        };
        if dialog.choosing || self.dialog_motion.to == 0.0 {
            return Task::none();
        }
        if dialog.kind == dialog::Kind::DeletePages {
            let slots: Vec<u32> = dialog
                .selected_pages
                .iter()
                .copied()
                .filter(|&p| p < page_count)
                .collect();
            if slots.is_empty() || (slots.len() as u32) >= page_count {
                return Task::none();
            }
            self.dialog_close();
            let mut next = self.tab.edits.current().clone();
            next.delete_slots(&slots);
            self.commit_edit(next);
            return Task::none();
        }
        if dialog.kind == dialog::Kind::InsertBlankPages {
            let slot = match dialog.blank_position {
                dialog::BlankInsertPosition::BeforeCurrent => current.min(order_count),
                dialog::BlankInsertPosition::AfterCurrent => (current + 1).min(order_count),
                dialog::BlankInsertPosition::AfterPage => dialog
                    .blank_after_page
                    .trim()
                    .parse::<u32>()
                    .unwrap_or(current + 1)
                    .min(order_count),
            };
            let count = dialog.blank_count.clamp(1, 99);
            let paper = dialog.blank_paper;
            let ref_slot = current.min(order_count.saturating_sub(1)) as usize;
            let current_dims = doc
                .pages
                .get(ref_slot)
                .map(|p| (p.width, p.height))
                .unwrap_or((595.28, 841.89));
            let (width_pt, height_pt) = paper.dimensions(current_dims);
            self.dialog_close();
            self.insert_blank_pages_at(slot, width_pt, height_pt, count);
            return Task::none();
        }
        let operation = dialog.operation();
        let pages = dialog.export_pages();
        if pages.as_ref().is_some_and(|list| {
            list.is_empty() || list.iter().any(|&page| page as usize >= doc.pages.len())
        }) {
            return Task::none();
        }
        if let dialog::Operation::Raster(settings) = operation {
            let oversized = match pages.as_deref() {
                Some(list) => list
                    .iter()
                    .find_map(|&page| settings.dimensions(doc.pages[page as usize]).err()),
                None => doc
                    .pages
                    .iter()
                    .find_map(|page| settings.dimensions(*page).err()),
            };
            if let Some(error) = oversized {
                self.notify(error, Tone::Error);
                return Task::none();
            }
        }
        dialog.choosing = true;
        let serial = self.jobs.dialog_serial;
        let lang = self.language;
        let stem = doc
            .path
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let directory = doc.path.parent().map(PathBuf::from);
        Task::perform(
            async move {
                let mut picker = rfd::AsyncFileDialog::new();
                if let Some(directory) = directory {
                    picker = picker.set_directory(directory);
                }
                let path = match operation {
                    dialog::Operation::Raster(settings)
                        if settings.format != engine::raster::Format::Pdf =>
                    {
                        let folder_name =
                            engine::raster::export_folder_name(&stem, settings.format);
                        if let Some(folder) = picker
                            .set_title(lang.pick("选择图片导出位置", "Choose Image Export Folder"))
                            .pick_folder()
                            .await
                        {
                            let target = folder.path().join(&folder_name);
                            if target.is_dir() {
                                let overwrite = rfd::AsyncMessageDialog::new()
                                    .set_level(rfd::MessageLevel::Warning)
                                    .set_title(
                                        lang.pick("覆盖已有导出？", "Overwrite existing export?"),
                                    )
                                    .set_description(lang.overwrite_export_folder(&folder_name))
                                    .set_buttons(rfd::MessageButtons::YesNo)
                                    .show()
                                    .await;
                                (overwrite == rfd::MessageDialogResult::Yes).then_some(target)
                            } else {
                                Some(target)
                            }
                        } else {
                            None
                        }
                    }
                    _ => {
                        let (title, name, filter, extension) = match operation {
                            dialog::Operation::Markdown => (
                                lang.pick("导出 Markdown", "Export Markdown"),
                                format!("{stem}.md"),
                                lang.pick("Markdown 文档", "Markdown Document"),
                                "md",
                            ),
                            dialog::Operation::Pdf => match pages.as_deref() {
                                Some(list) => (
                                    lang.pick("提取页面", "Extract Pages"),
                                    if list.len() == 1 {
                                        format!("{stem}-page-{}.pdf", list[0] + 1)
                                    } else {
                                        format!("{stem}-extracted.pdf")
                                    },
                                    lang.pick("PDF 文档", "PDF Document"),
                                    "pdf",
                                ),
                                None => (
                                    lang.pick("导出 PDF", "Export PDF"),
                                    format!("{stem}.pdf"),
                                    lang.pick("PDF 文档", "PDF Document"),
                                    "pdf",
                                ),
                            },
                            dialog::Operation::Compact => (
                                lang.pick("保存压缩副本", "Save Compressed Copy"),
                                lang.compact_filename(&stem),
                                lang.pick("PDF 文档", "PDF Document"),
                                "pdf",
                            ),
                            _ => (
                                lang.pick("保存纯图 PDF", "Save Image-Only PDF"),
                                lang.image_pdf_filename(&stem),
                                lang.pick("PDF 文档", "PDF Document"),
                                "pdf",
                            ),
                        };
                        picker
                            .set_title(title)
                            .set_file_name(name)
                            .add_filter(filter, &[extension])
                            .save_file()
                            .await
                            .map(|file| file.path().to_path_buf())
                    }
                };
                Message::DialogDestination {
                    doc: doc.id,
                    serial,
                    operation,
                    pages,
                    path,
                }
            },
            |message| message,
        )
    }

    pub(super) fn dialog_destination(
        &mut self,
        doc: u64,
        serial: u64,
        operation: dialog::Operation,
        pages: Option<Vec<u32>>,
        path: Option<PathBuf>,
    ) {
        if self.document().is_none_or(|current| current.id != doc)
            || self.jobs.dialog_serial != serial
        {
            return;
        }
        if let Some(dialog) = &mut self.dialog {
            dialog.choosing = false;
        }
        let Some(path) = path else {
            return;
        };
        if self.document_busy() || self.tab.opening.is_some() {
            return;
        }
        if let Some(current) = self.document()
            && std::fs::canonicalize(&path)
                .ok()
                .zip(std::fs::canonicalize(&current.path).ok())
                .is_some_and(|(a, b)| a == b)
        {
            self.notify(
                self.language.pick(
                    "请选择其他路径，导出和压缩均保存为副本。",
                    "Please choose a different path; export and compression always save as a copy.",
                ),
                Tone::Error,
            );
            return;
        }
        self.dialog_motion
            .retarget(0.0, crate::motion::duration::DIALOG_CLOSE);
        self.toast = Some(Toast {
            text: self
                .language
                .pick("正在处理文档…", "Processing document…")
                .into(),
            tone: Tone::Info,
            expires: None,
            progress: Some(0.0),
            action: None,
        });
        let page_count = self
            .document()
            .map_or(0, |current| current.pages.len() as u32);
        let job_path = path.clone();
        let annotations = self.annotation_export_snapshot();
        let request =
            match operation {
                dialog::Operation::Markdown => self.tab.engine.export_markdown_pages(path, pages),
                dialog::Operation::Pdf => {
                    let target_pages = pages.unwrap_or_else(|| (0..page_count).collect());
                    self.tab
                        .engine
                        .extract_with_annotations(path, target_pages, Some(annotations))
                }
                dialog::Operation::Compact => self
                    .tab
                    .engine
                    .compact_with_annotations(path, Some(annotations)),
                dialog::Operation::Raster(settings) => self
                    .tab
                    .engine
                    .export_raster_with_annotations(path, settings, pages, Some(annotations)),
            };
        let kind = match operation {
            dialog::Operation::Markdown => JobKind::Export,
            dialog::Operation::Pdf => JobKind::Extract,
            dialog::Operation::Compact => JobKind::Compact,
            dialog::Operation::Raster(_) => JobKind::Raster,
        };
        self.jobs.pending_job = Some(PendingJob {
            request,
            doc,
            kind,
            path: job_path,
        });
    }

    pub(super) fn dialog_unlock_pick_input(&mut self) -> Task<Message> {
        let fallback_dir = self
            .document()
            .and_then(|d| d.path.parent())
            .map(PathBuf::from);
        let Some(dialog) = &mut self.dialog else {
            return Task::none();
        };
        if dialog.kind != dialog::Kind::UnlockPdf || dialog.choosing || dialog.unlock_running {
            return Task::none();
        }
        dialog.choosing = true;
        let serial = self.jobs.dialog_serial;
        let lang = self.language;
        let directory = dialog
            .unlock_input
            .as_deref()
            .and_then(|p| p.parent())
            .map(PathBuf::from)
            .or(fallback_dir);
        Task::perform(
            async move {
                let mut picker = rfd::AsyncFileDialog::new()
                    .set_title(lang.pick("选择需要解密的 PDF", "Choose PDF to Unlock"))
                    .add_filter(lang.pick("PDF 文档", "PDF Document"), &["pdf"]);
                if let Some(dir) = directory {
                    picker = picker.set_directory(dir);
                }
                picker.pick_file().await.map(|f| f.path().to_path_buf())
            },
            move |path| Message::DialogUnlockInputPicked { serial, path },
        )
    }

    pub(super) fn dialog_unlock_input_picked(&mut self, serial: u64, path: Option<PathBuf>) {
        if serial != self.jobs.dialog_serial {
            return;
        }
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::UnlockPdf
        {
            dialog.choosing = false;
            if let Some(p) = path {
                dialog.unlock_input = Some(p);
                dialog.unlock_result = None;
            }
        }
    }

    pub(super) fn dialog_unlock_use_current(&mut self) {
        let cur = self
            .document()
            .map(|d| d.path.clone())
            .filter(|p| !crate::formats::is_image(p));
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::UnlockPdf
            && !dialog.choosing
            && !dialog.unlock_running
        {
            dialog.unlock_input = cur;
            dialog.unlock_result = None;
        }
    }

    fn dialog_unlock_confirm(&mut self) -> Task<Message> {
        let Some(dialog) = &mut self.dialog else {
            return Task::none();
        };
        if dialog.kind != dialog::Kind::UnlockPdf
            || dialog.choosing
            || dialog.unlock_running
            || self.dialog_motion.to == 0.0
        {
            return Task::none();
        }
        let Some(input_path) = dialog.unlock_input.clone() else {
            return Task::none();
        };
        if !dialog.unlock_remove_encryption && !dialog.unlock_remove_signatures {
            return Task::none();
        }
        dialog.choosing = true;
        dialog.unlock_result = None;
        let serial = self.jobs.dialog_serial;
        let lang = self.language;
        let default_name = crate::engine::unlock::default_unlocked_filename(&input_path);
        let directory = input_path.parent().map(PathBuf::from);
        Task::perform(
            async move {
                let mut picker = rfd::AsyncFileDialog::new()
                    .set_title(lang.pick("保存解锁后的 PDF", "Save Unlocked PDF"))
                    .set_file_name(default_name)
                    .add_filter(lang.pick("PDF 文档", "PDF Document"), &["pdf"]);
                if let Some(dir) = directory {
                    picker = picker.set_directory(dir);
                }
                picker.save_file().await.map(|f| {
                    let mut p = f.path().to_path_buf();
                    if p.extension().is_none() {
                        p.set_extension("pdf");
                    }
                    p
                })
            },
            move |path| Message::DialogUnlockSavePicked { serial, path },
        )
    }

    pub(super) fn dialog_unlock_save_picked(
        &mut self,
        serial: u64,
        output_path: Option<PathBuf>,
    ) -> Task<Message> {
        if serial != self.jobs.dialog_serial {
            return Task::none();
        }
        let Some(dialog) = &mut self.dialog else {
            return Task::none();
        };
        if dialog.kind != dialog::Kind::UnlockPdf {
            return Task::none();
        }
        dialog.choosing = false;
        let Some(output_path) = output_path else {
            return Task::none();
        };
        let Some(input_path) = dialog.unlock_input.clone() else {
            return Task::none();
        };
        let opts = crate::engine::unlock::UnlockOptions {
            input_path,
            output_path,
            password: (!dialog.unlock_password.trim().is_empty())
                .then(|| dialog.unlock_password.clone()),
            remove_encryption: dialog.unlock_remove_encryption,
            remove_signatures: dialog.unlock_remove_signatures,
            remove_signature_appearances: dialog.unlock_remove_signatures
                && dialog.unlock_remove_sig_appearances,
        };
        dialog.unlock_running = true;
        dialog.unlock_result = None;

        let (tx, rx) = iced::futures::channel::oneshot::channel();
        let _ = std::thread::Builder::new()
            .name("ffpdf-unlock".into())
            .spawn(move || {
                let res = crate::engine::unlock::unlock_pdf_file(&opts);
                let _ = tx.send(res);
            });

        Task::perform(
            async move {
                rx.await
                    .unwrap_or_else(|_| Err("Unlock worker terminated unexpectedly".to_string()))
            },
            move |result| Message::DialogUnlockFinished { serial, result },
        )
    }

    pub(super) fn dialog_unlock_finished(
        &mut self,
        serial: u64,
        result: Result<crate::engine::unlock::UnlockSummary, String>,
    ) {
        if serial != self.jobs.dialog_serial {
            return;
        }
        let toast_msg = result.as_ref().ok().map(|s| s.describe(self.language));
        if let Some(dialog) = &mut self.dialog
            && dialog.kind == dialog::Kind::UnlockPdf
        {
            dialog.unlock_running = false;
            dialog.unlock_result = Some(result);
        }
        if let Some(msg) = toast_msg {
            self.notify(msg, Tone::Info);
        }
    }
}
