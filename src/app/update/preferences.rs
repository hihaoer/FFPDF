//! Menus, recent files, theme, language, preferences, and system integration.

use super::super::*;

impl App {
    pub(super) fn handle_toggle_more(&mut self) {
        self.more_open = !self.more_open;
        self.recent_menu_open = false;
        if self.more_open {
            self.can_merge_windows = !cfg!(test) && crate::instance::has_other_live_windows();
        }
    }

    pub(super) fn handle_clear_recent_files(&mut self) {
        self.recent_files.clear();
        self.recent_menu_open = false;
        if !cfg!(test) {
            let _ = crate::preferences::save_recent_files(&self.recent_files);
        }
    }

    pub(super) fn handle_set_chrome_style(&mut self, style: theme::ChromeStyle) -> Task<Message> {
        if self.chrome_style == style && self.hidden.chrome == Some(style) {
            return Task::none();
        }
        self.chrome_style = style;
        self.hidden.chrome = Some(style);
        self.palette = resolve_palette(
            self.theme_mode,
            self.system_theme_light,
            self.chrome_style,
            self.hidden.accent,
        );
        let top_layout = self.top_chrome_layout();
        self.sidebar.height = (self.window_size.height
            - top_layout.sidebar_top
            - theme::sidebar_bottom_for(self.chrome_style)
            - sidebar::header_height(self.chrome_style)
            - sidebar::footer_height())
        .max(0.0);
        let insets = self.reader_insets_at(self.window_size.width);
        self.tab.viewer.set_viewport(Size::new(
            (self.window_size.width - insets.left - insets.right).max(1.0),
            (self.window_size.height - insets.top - insets.bottom).max(1.0),
        ));
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
        self.sync();
        native_window::shape_window_task(
            native_window::window_border_color(self.palette),
            native_window::window_canvas_color(self.palette),
            self.palette.is_dark,
        )
    }

    pub(super) fn handle_set_font_rendering(&mut self, rendering: FontRendering) {
        if self.hidden.font_rendering == rendering {
            return;
        }
        self.hidden.font_rendering = rendering;
        self.tab
            .engine
            .set_lcd_text(rendering == FontRendering::Sharp);
        self.tab.viewer.invalidate_tiles();
        self.tab.last_wanted = None;
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
        self.sync();
    }

    pub(super) fn handle_set_wheel_behavior(&mut self, behavior: WheelBehavior) {
        if self.hidden.wheel_behavior == behavior {
            return;
        }
        self.hidden.wheel_behavior = behavior;
        self.tab
            .viewer
            .set_wheel_zoom_default(behavior == WheelBehavior::Zoom);
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
    }

    pub(super) fn handle_set_accent_style(&mut self, accent: AccentStyle) {
        if self.hidden.accent == accent {
            return;
        }
        self.hidden.accent = accent;
        self.palette = resolve_palette(
            self.theme_mode,
            self.system_theme_light,
            self.chrome_style,
            self.hidden.accent,
        );
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
    }

    pub(super) fn handle_set_margin_note_expand_all(&mut self, expand_all: bool) {
        if self.hidden.margin_note_expand_all == expand_all {
            return;
        }
        self.hidden.margin_note_expand_all = expand_all;
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
    }

    pub(super) fn handle_set_margin_note_expand_mode(
        &mut self,
        mode: crate::preferences::MarginNoteExpandMode,
    ) {
        if self.hidden.margin_note_expand_mode == mode {
            return;
        }
        self.hidden.margin_note_expand_mode = mode;
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
    }

    pub(super) fn handle_set_tab_bar_mode(&mut self, mode: TabBarMode) {
        if self.hidden.tab_bar_mode == mode {
            return;
        }
        self.hidden.tab_bar_mode = mode;
        self.tab_overflow_hovered = false;
        self.tab_overflow_close_at = None;
        self.tab_overflow_motion = Tween::cubic(0.0);
        if !cfg!(test) {
            let _ = crate::preferences::save_hidden_preferences(self.hidden);
        }
    }

    pub(super) fn handle_toggle_remember(&mut self) {
        let enabled = !self.remember_reading;
        match crate::preferences::save_remember(enabled) {
            Ok(()) => {
                self.remember_reading = enabled;
                self.tab.reading_suppressed = false;
            }
            Err(error) => self.notify(
                self.language.save_remember_error(&error.to_string()),
                Tone::Error,
            ),
        }
    }

    pub(super) fn handle_toggle_open_in_tabs(&mut self) {
        let enabled = !self.open_in_tabs;
        if cfg!(test) {
            self.open_in_tabs = enabled;
        } else {
            match crate::preferences::save_open_in_tabs(enabled) {
                Ok(()) => self.open_in_tabs = enabled,
                Err(error) => self.notify(
                    format!(
                        "{}{error}",
                        self.language
                            .pick("无法保存标签页设置：", "Could not save tab preference: ",)
                    ),
                    Tone::Error,
                ),
            }
        }
    }

    pub(super) fn handle_clear_reading(&mut self) {
        let empty = crate::reading::Store::default();
        if let Some(path) = &self.reading_path {
            match empty.save(path) {
                Ok(()) => {
                    self.reading_store = empty;
                    self.tab.reading_suppressed = true;
                    self.notify(
                        self.language
                            .pick("已清除阅读记录", "Reading history cleared"),
                        Tone::Info,
                    );
                }
                Err(error) => self.notify(
                    self.language.clear_reading_error(&error.to_string()),
                    Tone::Error,
                ),
            }
        }
    }

    pub(super) fn handle_open_project(&self, releases: bool) {
        if let Some(address) = web::Address::parse(if releases {
            "https://github.com/kelsoz/Folio-Flow/releases"
        } else {
            "https://github.com/kelsoz/Folio-Flow"
        }) {
            address.open();
        }
    }

    pub(super) fn handle_check_updates(&mut self) -> Task<Message> {
        let (channel, cmd) = if cfg!(windows) {
            (
                "Scoop",
                "scoop bucket add kelsoz https://github.com/kelsoz/scoop-bucket; scoop update; if ($?) { scoop install kelsoz/folio-flow; scoop update folio-flow }",
            )
        } else {
            (
                "Homebrew",
                "brew update && if brew list --cask folio-flow >/dev/null 2>&1; then brew upgrade --cask kelsoz/tap/folio-flow; else brew install --cask --force kelsoz/tap/folio-flow; fi",
            )
        };
        let notice = match self.language {
            Language::Zh => {
                format!(
                    "已复制 {channel} 更新命令，请在终端粘贴运行（未安装 {channel} 可点「更新说明」手动下载）"
                )
            }
            Language::En => {
                format!(
                    "Copied {channel} update command — paste in Terminal (or use Release Notes)"
                )
            }
        };
        self.notify(notice, Tone::Info);
        iced::clipboard::write(cmd.to_string())
    }

    pub(super) fn handle_default_pdf_result(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => self.notify(
                self.language.pick(
                    "请在 Windows 设置中选择 FFPDF 作为 PDF 默认应用",
                    "Choose FFPDF as your default PDF app in Windows Settings",
                ),
                Tone::Info,
            ),
            Err(error) => self.notify(self.language.default_pdf_error(&error), Tone::Error),
        }
    }

    pub(super) fn handle_set_theme(&mut self, mode: ThemeMode) -> Task<Message> {
        if self.theme_mode == mode {
            return Task::none();
        }
        self.theme_mode = mode;
        if mode == ThemeMode::System && !cfg!(test) {
            self.system_theme_light =
                crate::preferences::system_is_light().or(self.system_theme_light);
        }
        self.palette = resolve_palette(
            self.theme_mode,
            self.system_theme_light,
            self.chrome_style,
            self.hidden.accent,
        );
        if !cfg!(test)
            && let Err(error) = crate::preferences::save_theme(mode)
        {
            self.notify(
                self.language.save_theme_error(&error.to_string()),
                Tone::Error,
            );
        }
        let border = native_window::shape_window_task(
            native_window::window_border_color(self.palette),
            native_window::window_canvas_color(self.palette),
            self.palette.is_dark,
        );
        let query = if mode == ThemeMode::System && !cfg!(test) {
            iced::system::theme().map(Message::SystemThemeChanged)
        } else {
            Task::none()
        };
        Task::batch([border, query])
    }

    pub(super) fn handle_system_theme_changed(&mut self, mode: iced::theme::Mode) -> Task<Message> {
        match mode {
            iced::theme::Mode::Light => self.system_theme_light = Some(true),
            iced::theme::Mode::Dark => self.system_theme_light = Some(false),
            iced::theme::Mode::None => {}
        }
        if self.theme_mode == ThemeMode::System {
            let next = resolve_palette(
                self.theme_mode,
                self.system_theme_light,
                self.chrome_style,
                self.hidden.accent,
            );
            if next != self.palette {
                self.palette = next;
                return native_window::shape_window_task(
                    native_window::window_border_color(self.palette),
                    native_window::window_canvas_color(self.palette),
                    self.palette.is_dark,
                );
            }
        }
        Task::none()
    }

    pub(super) fn handle_set_language(&mut self, language: Language) {
        if self.language != language {
            self.language = language;
            if !cfg!(test) {
                crate::i18n::set_current(language);
                if let Err(error) = crate::preferences::save_language(language) {
                    self.notify(
                        self.language.save_language_error(&error.to_string()),
                        Tone::Error,
                    );
                }
            }
        }
    }

    pub(super) fn handle_select_highlight_preset_slot(&mut self, index: usize) {
        if index >= self.highlight_colors.len() {
            return;
        }
        if self.highlight_editor_slot == Some(index) {
            self.highlight_editor_slot = None;
            self.highlight_editor_hex.clear();
            self.highlight_editor_hue = None;
        } else {
            self.highlight_editor_slot = Some(index);
            self.highlight_editor_hex =
                crate::annotation::color::rgba_to_hex(self.highlight_colors[index]);
            self.highlight_editor_hue = None;
        }
    }

    pub(super) fn handle_set_highlight_preset_hsv(
        &mut self,
        index: usize,
        h: f32,
        s: f32,
        v: f32,
    ) {
        if index >= self.highlight_colors.len() {
            return;
        }
        let rgba = crate::annotation::color::hsv_to_rgb(h, s, v);
        self.highlight_colors[index] = rgba;
        self.highlight_editor_slot = Some(index);
        self.highlight_editor_hue = Some(h.rem_euclid(360.0));
        self.highlight_editor_hex = crate::annotation::color::rgba_to_hex(rgba);
        if !cfg!(test) {
            let _ = crate::preferences::save_highlight_colors(&self.highlight_colors);
        }
    }

    pub(super) fn handle_highlight_preset_hex_input(&mut self, index: usize, hex: String) {
        if index >= self.highlight_colors.len() {
            return;
        }
        self.highlight_editor_slot = Some(index);
        self.highlight_editor_hex = hex.clone();
        if let Some(rgba) = crate::annotation::color::parse_hex_color(&hex) {
            self.highlight_colors[index] = rgba;
            self.highlight_editor_hue = None;
            if !cfg!(test) {
                let _ = crate::preferences::save_highlight_colors(&self.highlight_colors);
            }
        }
    }

    pub(super) fn handle_reset_highlight_preset_colors(&mut self) {
        self.highlight_colors = crate::preferences::DEFAULT_HIGHLIGHT_COLORS;
        if let Some(slot) = self.highlight_editor_slot {
            self.highlight_editor_hex =
                crate::annotation::color::rgba_to_hex(self.highlight_colors[slot]);
            self.highlight_editor_hue = None;
        }
        if !cfg!(test) {
            let _ = crate::preferences::save_highlight_colors(&self.highlight_colors);
        }
    }

    pub(super) fn handle_start_eyedropper(
        &mut self,
        target: crate::annotation::color::EyedropperTarget,
    ) {
        let initial = match target {
            crate::annotation::color::EyedropperTarget::Annotation(
                crate::annotation::color::ColorTarget::Stroke,
            ) => self.tab.annotation.active_style().color,
            crate::annotation::color::EyedropperTarget::Annotation(
                crate::annotation::color::ColorTarget::Fill,
            ) => self.tab.annotation.active_style().fill_color,
            crate::annotation::color::EyedropperTarget::HighlightPreset(idx) => self
                .highlight_colors
                .get(idx)
                .copied()
                .unwrap_or(crate::preferences::DEFAULT_HIGHLIGHT_COLORS[0]),
        };
        let preview = native_window::sample_screen_pixel_at_cursor()
            .map(|s| s.rgba)
            .unwrap_or(initial);
        self.eyedropper = Some(EyedropperState {
            target,
            preview,
            armed: false,
        });
    }

    pub(super) fn handle_eyedropper_tick(&mut self) {
        let Some(mut state) = self.eyedropper else {
            return;
        };
        let Some(sample) = native_window::sample_screen_pixel_at_cursor() else {
            self.eyedropper = None;
            self.notify(
                self.language.pick(
                    "当前平台暂不支持屏幕取色",
                    "Screen eyedropper is not supported on this platform",
                ),
                Tone::Info,
            );
            return;
        };
        if sample.cancel_down {
            self.eyedropper = None;
            return;
        }
        state.preview = sample.rgba;
        if !sample.left_down {
            state.armed = true;
            self.eyedropper = Some(state);
            return;
        }
        if state.armed && sample.left_down {
            self.eyedropper = None;
            self.apply_eyedropper_color(state.target, sample.rgba);
        } else {
            self.eyedropper = Some(state);
        }
    }

    pub(super) fn apply_eyedropper_color(
        &mut self,
        target: crate::annotation::color::EyedropperTarget,
        rgba: [f32; 4],
    ) {
        match target {
            crate::annotation::color::EyedropperTarget::Annotation(color_target) => {
                let effect = self.tab.annotation.update(AnnotationMessage::SetColorFor {
                    target: color_target,
                    rgba,
                });
                if effect.recorded_edit {
                    self.record_annotation_undo();
                }
            }
            crate::annotation::color::EyedropperTarget::HighlightPreset(index) => {
                if index < self.highlight_colors.len() {
                    self.highlight_colors[index] = rgba;
                    self.highlight_editor_slot = Some(index);
                    self.highlight_editor_hex = crate::annotation::color::rgba_to_hex(rgba);
                    self.highlight_editor_hue = None;
                    if !cfg!(test) {
                        let _ = crate::preferences::save_highlight_colors(&self.highlight_colors);
                    }
                }
            }
        }
    }
}
