//! Shared export/compression panel and its options.
use iced::widget::{
    Button, Column, button, column, container, mouse_area, opaque, row, scrollable, space, stack,
    text, text_input,
};
use iced::{Center, Color, Element, Fill, Length, Padding};

use super::theme;
use crate::app::{App, Message};
use crate::engine::raster::{Format, Settings};
use crate::i18n::Language;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Export,
    Compress,
    DeletePages,
    InsertBlankPages,
    Leave,
    Settings,
    About,
    HiddenOptions,
    UnlockPdf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlankInsertPosition {
    BeforeCurrent,
    AfterCurrent,
    AfterPage,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlankPaperSize {
    MatchCurrent,
    A4Portrait,
    A4Landscape,
    LetterPortrait,
}

impl BlankPaperSize {
    pub fn dimensions(self, current: (f32, f32)) -> (f32, f32) {
        match self {
            Self::MatchCurrent => current,
            Self::A4Portrait => (595.28, 841.89),
            Self::A4Landscape => (841.89, 595.28),
            Self::LetterPortrait => (612.0, 792.0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Markdown,
    Pdf,
    Jpg,
    Png,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportScope {
    All,
    Selected,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageSelectionPreset {
    All,
    Invert,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy)]
pub enum Operation {
    Markdown,
    Pdf,
    Compact,
    Raster(Settings),
}

pub struct State {
    pub kind: Kind,
    pub format: ExportFormat,
    pub scope: ExportScope,
    pub selected_pages: Vec<u32>,
    pub range_input: String,
    pub blank_position: BlankInsertPosition,
    pub blank_after_page: String,
    pub blank_count: u32,
    pub blank_paper: BlankPaperSize,
    pub scale: f32,
    pub image_pdf: bool,
    pub dpi: f32,
    pub quality: u8,
    pub estimate: Option<Result<u64, String>>,
    pub choosing: bool,
    pub original_bytes: Option<u64>,
    pub unlock_input: Option<std::path::PathBuf>,
    pub unlock_password: String,
    pub unlock_remove_encryption: bool,
    pub unlock_remove_signatures: bool,
    pub unlock_remove_sig_appearances: bool,
    pub unlock_running: bool,
    pub unlock_result: Option<Result<crate::engine::unlock::UnlockSummary, String>>,
}

impl State {
    pub fn new(kind: Kind) -> Self {
        Self {
            kind,
            format: ExportFormat::Markdown,
            scope: ExportScope::All,
            selected_pages: Vec::new(),
            range_input: String::new(),
            blank_position: BlankInsertPosition::AfterCurrent,
            blank_after_page: String::new(),
            blank_count: 1,
            blank_paper: BlankPaperSize::MatchCurrent,
            scale: 1.0,
            image_pdf: false,
            dpi: 144.0,
            quality: 75,
            estimate: None,
            choosing: false,
            original_bytes: None,
            unlock_input: None,
            unlock_password: String::new(),
            unlock_remove_encryption: true,
            unlock_remove_signatures: true,
            unlock_remove_sig_appearances: false,
            unlock_running: false,
            unlock_result: None,
        }
    }
    pub fn export_pages(&self) -> Option<Vec<u32>> {
        (self.kind == Kind::Export && self.scope == ExportScope::Selected)
            .then(|| self.selected_pages.clone())
    }
    pub fn operation(&self) -> Operation {
        match self.kind {
            Kind::Leave
            | Kind::Settings
            | Kind::About
            | Kind::HiddenOptions
            | Kind::UnlockPdf
            | Kind::DeletePages
            | Kind::InsertBlankPages => Operation::Compact,
            Kind::Compress if !self.image_pdf => Operation::Compact,
            Kind::Compress => Operation::Raster(Settings {
                format: Format::Pdf,
                dpi: self.dpi,
                quality: self.quality,
            }),
            Kind::Export if self.format == ExportFormat::Markdown => Operation::Markdown,
            Kind::Export if self.format == ExportFormat::Pdf => Operation::Pdf,
            Kind::Export => Operation::Raster(Settings {
                format: if self.format == ExportFormat::Png {
                    Format::Png
                } else {
                    Format::Jpg
                },
                dpi: 72.0 * self.scale,
                quality: self.quality,
            }),
        }
    }
}

fn rule(palette: theme::Palette) -> Element<'static, Message> {
    container(space().height(1))
        .width(Fill)
        .style(move |_| theme::rule(palette))
        .into()
}

fn note(value: impl Into<String>, palette: theme::Palette) -> Element<'static, Message> {
    text(value.into())
        .size(12)
        .line_height(1.6)
        .color(palette.muted)
        .width(Fill)
        .into()
}

// Keep labels close to their controls; the parent column separates groups.
fn field<'a>(
    label: Element<'a, Message>,
    control: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    column![label, control.into()].spacing(9).width(Fill).into()
}

fn choice<'a>(
    name: &'a str,
    active: bool,
    enabled: bool,
    message: Message,
    palette: theme::Palette,
) -> (bool, Element<'a, Message>) {
    let btn = button(
        text(name)
            .size(12)
            .line_height(1.6)
            .width(Fill)
            .align_x(Center),
    )
    .padding([6, 12])
    .width(Fill)
    .on_press_maybe(enabled.then_some(message))
    .style(move |_, status| {
        let mut style = theme::ghost_button(palette, status, false);
        if active {
            style.background = None;
            style.text_color = palette.text;
        }
        style
    });
    (active, super::tactile::press_bounce(btn))
}

fn segment<'a>(
    items: Vec<(bool, Element<'a, Message>)>,
    palette: theme::Palette,
) -> Element<'a, Message> {
    let active_index = items.iter().position(|(active, _)| *active);
    let elements = items.into_iter().map(|(_, el)| el).collect();
    super::tactile::sliding_segment_fill(
        active_index,
        super::tactile::PillStyle {
            track_background: Some(palette.raised.into()),
            track_border: iced::Border {
                color: palette.border,
                width: 1.0,
                radius: palette.radii().segment.into(),
            },
            pill_background: palette.surface.into(),
            pill_border: iced::border::rounded(palette.radii().control),
            pill_shadow: theme::pill_shadow(palette),
            padding: iced::Padding::from(3.0),
            spacing: 3.0,
        },
        elements,
    )
}

fn title<'a>(value: &'a str, palette: theme::Palette) -> Element<'a, Message> {
    row![
        text(value)
            .font(super::strong())
            .size(19)
            .color(palette.text),
        space().width(Fill),
        super::tactile::press_bounce(
            button(super::icon::Icon::Close.view(16.0, palette.muted))
                .padding(6)
                .on_press(Message::DialogClose)
                .style(move |_, status| theme::ghost_button(palette, status, false)),
        )
    ]
    .align_y(Center)
    .into()
}

fn dimensions(app: &App, state: &State, settings: Settings) -> String {
    let lang = app.language;
    let reference = if state.kind == Kind::Export && state.scope == ExportScope::Selected {
        state
            .selected_pages
            .first()
            .copied()
            .unwrap_or_else(|| app.current_page())
    } else {
        app.current_page()
    };
    app.tab
        .viewer
        .document()
        .and_then(|doc| doc.pages.get(reference as usize))
        .map(|page| match settings.dimensions(*page) {
            Ok((w, h)) => lang.dimensions(w, h),
            Err(_) => lang.pick("尺寸过大", "Too large").into(),
        })
        .unwrap_or_default()
}

fn dimension_label<'a>(
    label: &'a str,
    value: String,
    palette: theme::Palette,
) -> Element<'a, Message> {
    row![
        text(label).size(12).line_height(1.6).color(palette.muted),
        space().width(Fill),
        text(value).size(12).line_height(1.6).color(palette.muted)
    ]
    .align_y(Center)
    .into()
}

fn secondary_button<'a>(
    p: theme::Palette,
    label: &'static str,
    message: Message,
) -> Button<'a, Message> {
    button(text(label).size(12))
        .padding([8, 16])
        .on_press(message)
        .style(move |_, status| theme::ghost_button(p, status, false))
}

fn primary_button<'a>(
    p: theme::Palette,
    label: &'static str,
    message: Message,
) -> Element<'a, Message> {
    super::tactile::press_bounce(
        button(text(label).size(12).font(super::strong()))
            .padding([8, 16])
            .on_press(message)
            .style(move |_, status| theme::primary_button(p, status)),
    )
}

fn dialog_title(kind: Kind, lang: Language) -> &'static str {
    match kind {
        Kind::Export => lang.pick("导出", "Export"),
        Kind::Compress => lang.pick("压缩 PDF", "Compress PDF"),
        Kind::DeletePages => lang.pick("删除多页", "Delete Pages"),
        Kind::InsertBlankPages => lang.pick("插入空白页", "Insert Blank Pages"),
        Kind::Leave => lang.pick("保存更改？", "Save changes?"),
        Kind::Settings => lang.pick("设置", "Settings"),
        Kind::About => lang.pick("关于", "About"),
        Kind::HiddenOptions => lang.pick("隐藏选项", "Hidden Options"),
        Kind::UnlockPdf => lang.pick("PDF 解密与去限制", "Unlock & Strip Restrictions"),
    }
}

pub fn view(app: &App, size: iced::Size) -> Element<'_, Message> {
    let state = app.dialog.as_ref().expect("visible dialog");
    let header = dialog_title(state.kind, app.language);
    let spacing = if state.kind == Kind::Settings { 8 } else { 20 };
    let content = column![title(header, app.palette)]
        .spacing(spacing)
        .width(Fill);
    let content = match state.kind {
        Kind::Settings => view_settings(app, content),
        Kind::About => view_about(app, content),
        Kind::HiddenOptions => view_hidden_options(app, content),
        Kind::UnlockPdf => view_unlock_pdf(app, state, content),
        Kind::Leave => view_leave(app, content),
        Kind::DeletePages => view_delete_pages(app, state, content),
        Kind::InsertBlankPages => view_insert_blank_pages(app, state, content),
        Kind::Export | Kind::Compress => view_export_or_compress(app, state, content),
    };
    shell(app, size, content.into())
}

fn view_settings<'a>(app: &'a App, mut content: Column<'a, Message>) -> Column<'a, Message> {
    use crate::preferences::ThemeMode;
    let p = app.palette;
    let lang = app.language;
    let theme_choice = |label: &'static str, mode: ThemeMode| {
        let active = app.theme_mode == mode;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetTheme(mode)
            },
            p,
        )
    };
    let theme_options = segment(
        vec![
            theme_choice(lang.pick("浅色", "Light"), ThemeMode::Light),
            theme_choice(lang.pick("深色", "Dark"), ThemeMode::Dark),
            theme_choice(lang.pick("系统", "System"), ThemeMode::System),
        ],
        p,
    );
    let language_options = segment(
        vec![
            choice(
                "中文",
                lang == Language::Zh,
                true,
                if lang == Language::Zh {
                    Message::DialogIgnore
                } else {
                    Message::SetLanguage(Language::Zh)
                },
                p,
            ),
            choice(
                "English",
                lang == Language::En,
                true,
                if lang == Language::En {
                    Message::DialogIgnore
                } else {
                    Message::SetLanguage(Language::En)
                },
                p,
            ),
        ],
        p,
    );
    content = content
        .push(note(lang.pick("偏好", "Preferences"), p))
        .push(
            row![
                text(lang.pick("外观", "Appearance")).size(13),
                space().width(Fill),
                container(theme_options).width(216)
            ]
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                text(lang.pick("语言", "Language")).size(13),
                space().width(Fill),
                container(language_options).width(160)
            ]
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("记住阅读位置", "Remember reading position")).size(13),
                    note(
                        lang.pick(
                            "再次打开 PDF 时继续阅读",
                            "Resume where you left off when reopening a PDF",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                super::tactile::spring_toggle(app.remember_reading, 21.0, p, |_| {
                    Message::ToggleRemember
                },)
            ]
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("默认在标签中打开", "Open documents in tabs")).size(13),
                    note(
                        lang.pick(
                            "双击新文档时合并到当前窗口标签页，关闭则在独立窗口打开",
                            "Open double-clicked documents in a tab; turn off for separate windows",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                super::tactile::spring_toggle(app.open_in_tabs, 21.0, p, |_| {
                    Message::ToggleOpenInTabs
                },)
            ]
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("多 PDF 标签栏显示", "Multi-PDF tab bar style")).size(13),
                    note(
                        lang.pick(
                            "下拉折叠默认显示 5 个并下拉展开更多；经典并排保留原有紧凑布局",
                            "Dropdown shows 5 tabs with a hover list for more; Classic keeps compact inline tabs",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(segment(
                    vec![
                        choice(
                            lang.pick("下拉折叠", "Dropdown"),
                            app.hidden.tab_bar_mode == crate::preferences::TabBarMode::DropdownLimit,
                            true,
                            if app.hidden.tab_bar_mode == crate::preferences::TabBarMode::DropdownLimit {
                                Message::DialogIgnore
                            } else {
                                Message::SetTabBarMode(crate::preferences::TabBarMode::DropdownLimit)
                            },
                            p,
                        ),
                        choice(
                            lang.pick("经典并排", "Classic"),
                            app.hidden.tab_bar_mode == crate::preferences::TabBarMode::ClassicInline,
                            true,
                            if app.hidden.tab_bar_mode == crate::preferences::TabBarMode::ClassicInline {
                                Message::DialogIgnore
                            } else {
                                Message::SetTabBarMode(crate::preferences::TabBarMode::ClassicInline)
                            },
                            p,
                        ),
                    ],
                    p,
                ))
                .width(168)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("页面滑动效果", "Page scrolling")).size(13),
                    note(
                        lang.pick(
                            "缓动平滑带弹性缓冲；常规直接无滑动缓冲",
                            "Smooth spring inertia or standard immediate scroll",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(segment(
                    vec![
                        choice(
                            lang.pick("缓动平滑", "Smooth"),
                            app.hidden.scroll_mode == crate::preferences::ScrollMode::Smooth,
                            true,
                            if app.hidden.scroll_mode == crate::preferences::ScrollMode::Smooth {
                                Message::DialogIgnore
                            } else {
                                Message::SetScrollMode(crate::preferences::ScrollMode::Smooth)
                            },
                            p,
                        ),
                        choice(
                            lang.pick("常规直接", "Standard"),
                            app.hidden.scroll_mode == crate::preferences::ScrollMode::Direct,
                            true,
                            if app.hidden.scroll_mode == crate::preferences::ScrollMode::Direct {
                                Message::DialogIgnore
                            } else {
                                Message::SetScrollMode(crate::preferences::ScrollMode::Direct)
                            },
                            p,
                        ),
                    ],
                    p,
                ))
                .width(168)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(highlight_colors_section(app));
    if cfg!(windows) && app.chrome_style == theme::ChromeStyle::Windows {
        content = content.push(rule(p)).push(
            row![
                column![
                    text(lang.pick("默认 PDF 阅读器", "Default PDF reader")).size(13),
                    note(
                        lang.pick("在 Windows 设置中确认", "Confirm in Windows Settings"),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                secondary_button(
                    p,
                    lang.pick("设为默认…", "Set default…"),
                    Message::DefaultPdf
                )
            ]
            .align_y(Center),
        );
    }
    content
        .push(rule(p))
        .push(bleed_horizontal(
            ABOUT_ROW_BLEED,
            button(
                row![
                    text(lang.pick("隐藏选项", "Hidden options")).size(13),
                    space().width(Fill),
                    super::icon::Icon::ChevronRight.view(16.0, p.muted)
                ]
                .align_y(Center),
            )
            .width(Fill)
            .padding([8.0, ABOUT_ROW_BLEED])
            .on_press(Message::ShowHiddenOptions)
            .style(move |_, status| theme::ghost_button(p, status, false)),
        ))
        .push(rule(p))
        .push(bleed_horizontal(
            ABOUT_ROW_BLEED,
            button(
                row![
                    text(lang.pick("关于 FFPDF", "About FFPDF")).size(13),
                    space().width(Fill),
                    super::icon::Icon::ChevronRight.view(16.0, p.muted)
                ]
                .align_y(Center),
            )
            .width(Fill)
            .padding([8.0, ABOUT_ROW_BLEED])
            .on_press(Message::ShowAbout)
            .style(move |_, status| theme::ghost_button(p, status, false)),
        ))
        .push(rule(p))
        .push(
            row![
                button(
                    text(lang.pick("清除阅读记录", "Clear reading history"))
                        .size(12)
                        .color(p.danger)
                )
                .padding(0)
                .on_press(Message::ClearReading)
                .style(move |_, status| {
                    let mut style = theme::ghost_button(p, status, false);
                    style.text_color = p.danger;
                    style
                }),
                space().width(Fill),
                primary_button(p, lang.pick("完成", "Done"), Message::DialogClose)
            ]
            .align_y(Center),
        )
}

fn highlight_colors_section<'a>(app: &'a App) -> Element<'a, Message> {
    let p = app.palette;
    let lang = app.language;

    let preset_row = |title: &'static str,
                      colors: [[f32; 4]; 5],
                      active_slot: Option<usize>,
                      on_select: fn(usize) -> Message,
                      on_reset: Message| {
        let mut dots = row![].spacing(8).align_y(Center);
        for (idx, rgba) in colors.into_iter().enumerate() {
            let active = active_slot == Some(idx);
            let fill = Color::from_rgb(rgba[0], rgba[1], rgba[2]);
            let inner_ring = theme::swatch_ring(p);
            let inner = container(space().width(18).height(18)).style(move |_| container::Style {
                background: Some(fill.into()),
                border: iced::Border {
                    color: inner_ring,
                    width: 0.75,
                    radius: iced::border::radius(9.0),
                },
                ..Default::default()
            });
            let btn = button(container(inner).center(24))
                .width(24)
                .height(24)
                .padding(0)
                .on_press(on_select(idx))
                .style(move |_, status| {
                    let ring = if active {
                        p.accent
                    } else if matches!(status, button::Status::Hovered | button::Status::Pressed) {
                        p.muted
                    } else {
                        Color::TRANSPARENT
                    };
                    button::Style {
                        background: None,
                        border: iced::Border {
                            color: ring,
                            width: if active { 1.8 } else { 1.0 },
                            radius: iced::border::radius(12.0),
                        },
                        ..Default::default()
                    }
                });
            dots = dots.push(btn);
        }

        let reset_btn = button(
            text(lang.pick("恢复默认", "Reset"))
                .size(11.5)
                .color(p.muted),
        )
        .padding([4, 8])
        .on_press(on_reset)
        .style(move |_, status| theme::ghost_button(p, status, false));

        row![text(title).size(13).width(Fill), dots, reset_btn,]
            .spacing(10)
            .align_y(Center)
    };

    let mut section = column![
        preset_row(
            lang.pick("默认高亮颜色", "Default highlight colors"),
            app.highlight_colors,
            app.highlight_editor_slot,
            Message::SelectHighlightPresetSlot,
            Message::ResetHighlightPresetColors,
        ),
        preset_row(
            lang.pick("默认文字颜色", "Default text colors"),
            app.text_colors,
            app.text_color_editor_slot,
            Message::SelectTextColorPresetSlot,
            Message::ResetTextColorPresetColors,
        ),
        note(
            lang.pick(
                "点击色点可用调色板或屏幕取色自定义右键预设色",
                "Click any swatch to customize with palette or eyedropper",
            ),
            p,
        ),
    ]
    .spacing(6)
    .width(Fill);

    if let Some(slot) = app.highlight_editor_slot
        && let Some(&rgba) = app.highlight_colors.get(slot)
    {
        let hex_value = if app.highlight_editor_hex.is_empty() {
            crate::annotation::color::rgba_to_hex(rgba)
        } else {
            app.highlight_editor_hex.clone()
        };
        section = section.push(crate::annotation::color::custom_color_editor(
            p,
            lang,
            rgba,
            app.highlight_editor_hue,
            hex_value,
            crate::annotation::color::EyedropperTarget::HighlightPreset(slot),
        ));
    } else if let Some(slot) = app.text_color_editor_slot
        && let Some(&rgba) = app.text_colors.get(slot)
    {
        let hex_value = if app.text_color_editor_hex.is_empty() {
            crate::annotation::color::rgba_to_hex(rgba)
        } else {
            app.text_color_editor_hex.clone()
        };
        section = section.push(crate::annotation::color::custom_color_editor(
            p,
            lang,
            rgba,
            app.text_color_editor_hue,
            hex_value,
            crate::annotation::color::EyedropperTarget::TextColorPreset(slot),
        ));
    }
    section.into()
}

fn view_about<'a>(app: &'a App, content: Column<'a, Message>) -> Column<'a, Message> {
    use crate::update_check::{MIT_LICENSE_TEXT, RELEASES_PAGE, UpdateCheckState};

    let p = app.palette;
    let lang = app.language;

    let license_toggle_label = if app.about_license_expanded {
        lang.pick("收起协议全文 ▴", "Hide License ▴")
    } else {
        lang.pick("查看 MIT 协议全文 ▾", "View MIT License ▾")
    };
    let mut license_col = column![
        row![
            text(lang.pick("开源许可（MIT License）", "Open-Source License (MIT)"))
                .size(12.5)
                .font(super::strong())
                .color(p.text),
            space().width(Fill),
            button(
                text(license_toggle_label)
                    .size(11.0)
                    .color(p.accent),
            )
            .padding([2, 6])
            .on_press(Message::ToggleAboutLicense)
            .style(move |_, status| theme::ghost_button(p, status, false)),
        ]
        .align_y(Center),
        note(
            lang.pick(
                "FFPDF 采用 MIT License 开源协议发布。本项目基于开源软件 Folio Flow（Copyright © 2026 Francisco Crespo, MIT License）二次开发构建，完整保留上游版权及许可声明。",
                "FFPDF is released under the MIT License. Built on the open-source Folio Flow project (Copyright © 2026 Francisco Crespo, MIT License), preserving all upstream copyright and license notices.",
            ),
            p,
        ),
        note(
            lang.pick(
                "主要开源组件：PDFium (Apache-2.0 / BSD-3-Clause) · Iced (MIT) · lopdf (MIT) · resvg (MPL-2.0)",
                "Core open-source libraries: PDFium (Apache-2.0 / BSD-3-Clause) · Iced (MIT) · lopdf (MIT) · resvg (MPL-2.0)",
            ),
            p,
        ),
    ]
    .spacing(6)
    .width(Fill);

    if app.about_license_expanded {
        license_col = license_col.push(
            container(
                scrollable(
                    text(MIT_LICENSE_TEXT)
                        .size(10.5)
                        .line_height(1.45)
                        .color(p.muted),
                )
                .height(Length::Fixed(132.0)),
            )
            .width(Fill)
            .padding([8, 10])
            .style(move |_| container::Style {
                background: Some(p.surface.into()),
                border: iced::Border {
                    color: p.border,
                    width: 1.0,
                    radius: p.radii().control.into(),
                },
                ..Default::default()
            }),
        );
    }

    let license_card = container(license_col)
        .width(Fill)
        .padding([10, 12])
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: iced::Border {
                color: p.border,
                width: 1.0,
                radius: p.radii().control.into(),
            },
            ..Default::default()
        });

    let update_banner: Option<Element<'a, Message>> = match &app.update_check {
        UpdateCheckState::Idle => None,
        UpdateCheckState::Checking => Some(
            container(
                text(lang.pick(
                    "正在查询 GitHub Releases 最新版本…",
                    "Checking GitHub Releases for updates…",
                ))
                .size(12.0)
                .color(p.muted),
            )
            .width(Fill)
            .padding([8, 12])
            .style(move |_| container::Style {
                background: Some(p.raised.into()),
                border: iced::Border {
                    color: p.border,
                    width: 1.0,
                    radius: p.radii().control.into(),
                },
                ..Default::default()
            })
            .into(),
        ),
        UpdateCheckState::UpToDate { current } => Some(
            container(
                text(match lang {
                    Language::Zh => format!("✓ 当前已是最新版本 (v{current})"),
                    Language::En => format!("✓ You are up to date (v{current})"),
                })
                .size(12.0)
                .color(Color::from_rgb(0.11, 0.56, 0.30)),
            )
            .width(Fill)
            .padding([8, 12])
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(0.16, 0.72, 0.38, 0.12).into()),
                border: iced::Border {
                    color: Color::from_rgba(0.16, 0.72, 0.38, 0.42),
                    width: 1.0,
                    radius: p.radii().control.into(),
                },
                ..Default::default()
            })
            .into(),
        ),
        UpdateCheckState::Available {
            latest_version,
            release_url,
            download_url,
            asset_name,
        } => {
            let dl_url = download_url.clone().unwrap_or_else(|| release_url.clone());
            let dl_label = match asset_name {
                Some(name) => match lang {
                    Language::Zh => format!("下载 {name} ↗"),
                    Language::En => format!("Download {name} ↗"),
                },
                None => lang.pick("前往下载 ↗", "Download ↗").to_string(),
            };
            Some(
                container(
                    column![
                        text(match lang {
                            Language::Zh => format!("发现新版本 v{latest_version}"),
                            Language::En => format!("New version v{latest_version} available"),
                        })
                        .size(12.5)
                        .font(super::strong())
                        .color(p.accent),
                        row![
                            button(
                                text(dl_label)
                                    .size(11.5)
                                    .font(super::strong())
                                    .color(p.on_accent),
                            )
                            .padding([6, 12])
                            .on_press(Message::OpenExternalUrl(dl_url))
                            .style(move |_, status| theme::primary_button(p, status)),
                            secondary_button(
                                p,
                                lang.pick("打开发布页 ↗", "View Release ↗"),
                                Message::OpenExternalUrl(release_url.clone()),
                            ),
                        ]
                        .spacing(8)
                        .align_y(Center),
                    ]
                    .spacing(8),
                )
                .width(Fill)
                .padding([10, 12])
                .style(move |_| container::Style {
                    background: Some(Color::from_rgba(0.08, 0.48, 0.96, 0.10).into()),
                    border: iced::Border {
                        color: Color::from_rgba(0.08, 0.48, 0.96, 0.40),
                        width: 1.0,
                        radius: p.radii().control.into(),
                    },
                    ..Default::default()
                })
                .into(),
            )
        }
        UpdateCheckState::Failed(err) => Some(
            container(
                row![
                    text(err)
                        .size(11.5)
                        .line_height(1.45)
                        .color(Color::from_rgb(0.84, 0.22, 0.20))
                        .width(Fill),
                    secondary_button(
                        p,
                        lang.pick("打开发布页 ↗", "Releases ↗"),
                        Message::OpenExternalUrl(RELEASES_PAGE.to_string()),
                    ),
                ]
                .spacing(8)
                .align_y(Center),
            )
            .width(Fill)
            .padding([8, 12])
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(0.88, 0.24, 0.22, 0.08).into()),
                border: iced::Border {
                    color: Color::from_rgba(0.88, 0.24, 0.22, 0.35),
                    width: 1.0,
                    radius: p.radii().control.into(),
                },
                ..Default::default()
            })
            .into(),
        ),
    };

    let checking = matches!(app.update_check, UpdateCheckState::Checking);
    let check_btn = if checking {
        Element::from(
            button(
                text(lang.pick("正在检查…", "Checking…"))
                    .size(12)
                    .color(p.muted),
            )
            .padding([7, 14])
            .style(move |_, status| theme::ghost_button(p, status, false)),
        )
    } else {
        super::tactile::press_bounce(secondary_button(
            p,
            lang.pick("检查更新", "Check for Updates"),
            Message::CheckUpdates,
        ))
    };

    let mut out = content
        .push(
            secondary_button(
                p,
                lang.pick("‹ 返回设置", "‹ Back to Settings"),
                Message::ShowSettings,
            )
            .padding(0),
        )
        .push(
            container(
                column![
                    super::icon::app_icon(64.0),
                    text("FFPDF").size(22).font(super::strong()),
                    text(lang.version(env!("FOLIO_DISPLAY_VERSION")))
                        .size(12)
                        .color(p.faint)
                        .width(Fill)
                        .align_x(Center),
                    text(lang.pick(
                        "轻盈高效的 PDF 阅读器与编辑工具箱，基于开源项目 Folio Flow 构建。",
                        "A lightweight, fast PDF reader and editor toolbox built on Folio Flow.",
                    ))
                    .size(12.5)
                    .color(p.muted)
                    .align_x(Center),
                    row![
                        secondary_button(
                            p,
                            lang.pick("项目主页 ↗", "Project Home ↗"),
                            Message::OpenProject(false),
                        ),
                        secondary_button(
                            p,
                            lang.pick("发布与更新 ↗", "Releases ↗"),
                            Message::OpenProject(true),
                        )
                    ]
                    .spacing(8)
                ]
                .spacing(12)
                .align_x(Center),
            )
            .width(Fill)
            .center_x(Fill)
            .padding([6, 0]),
        )
        .push(license_card);

    if let Some(banner) = update_banner {
        out = out.push(banner);
    }

    out.push(rule(p))
        .push(row![space().width(Fill), check_btn].align_y(Center))
}

fn view_hidden_options<'a>(app: &'a App, content: Column<'a, Message>) -> Column<'a, Message> {
    use crate::preferences::{AccentStyle, FontRendering, MarginNoteExpandMode, WheelBehavior};
    let p = app.palette;
    let lang = app.language;

    let chrome_choice = |label: &'static str, style: theme::ChromeStyle| {
        let active = app.chrome_style == style;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetChromeStyle(style)
            },
            p,
        )
    };
    let chrome_options = segment(
        vec![
            chrome_choice("Windows", theme::ChromeStyle::Windows),
            chrome_choice("macOS", theme::ChromeStyle::MacOs),
        ],
        p,
    );

    let font_choice = |label: &'static str, mode: FontRendering| {
        let active = app.hidden.font_rendering == mode;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetFontRendering(mode)
            },
            p,
        )
    };
    let font_options = segment(
        vec![
            font_choice(lang.pick("饱满", "Rich"), FontRendering::Full),
            font_choice(lang.pick("锐利", "Sharp"), FontRendering::Sharp),
        ],
        p,
    );

    let wheel_choice = |label: &'static str, behavior: WheelBehavior| {
        let active = app.hidden.wheel_behavior == behavior;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetWheelBehavior(behavior)
            },
            p,
        )
    };
    let wheel_options = segment(
        vec![
            wheel_choice(lang.pick("滚动", "Scroll"), WheelBehavior::Scroll),
            wheel_choice(lang.pick("缩放", "Zoom"), WheelBehavior::Zoom),
        ],
        p,
    );

    let accent_choice = |label: &'static str, accent: AccentStyle| {
        let active = app.hidden.accent == accent;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetAccentStyle(accent)
            },
            p,
        )
    };
    let accent_options = segment(
        vec![
            accent_choice(lang.pick("默认", "Default"), AccentStyle::Default),
            accent_choice(lang.pick("透蓝", "Blue"), AccentStyle::Blue),
        ],
        p,
    );

    let margin_expand_mode_choice = |label: &'static str, mode: MarginNoteExpandMode| {
        let active = app.hidden.margin_note_expand_mode == mode;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetMarginNoteExpandMode(mode)
            },
            p,
        )
    };
    let margin_expand_mode_options = segment(
        vec![
            margin_expand_mode_choice(
                lang.pick("首次加宽", "First time"),
                MarginNoteExpandMode::FirstTimeAuto,
            ),
            margin_expand_mode_choice(
                lang.pick("不加宽", "Never"),
                MarginNoteExpandMode::NeverAuto,
            ),
        ],
        p,
    );

    let margin_expand_choice = |label: &'static str, expand_all: bool| {
        let active = app.hidden.margin_note_expand_all == expand_all;
        choice(
            label,
            active,
            true,
            if active {
                Message::DialogIgnore
            } else {
                Message::SetMarginNoteExpandAll(expand_all)
            },
            p,
        )
    };
    let margin_expand_options = segment(
        vec![
            margin_expand_choice(lang.pick("当前页", "Current"), false),
            margin_expand_choice(lang.pick("全部页", "All pages"), true),
        ],
        p,
    );

    content
        .push(
            secondary_button(
                p,
                lang.pick("‹ 返回设置", "‹ Back to Settings"),
                Message::ShowSettings,
            )
            .padding(0),
        )
        .push(
            row![
                column![
                    text(lang.pick("UI 风格", "UI style")).size(13),
                    note(
                        lang.pick(
                            "切换 Windows 与 macOS 工具栏与圆角风格",
                            "Switch between Windows and macOS chrome & radii",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(chrome_options).width(168)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("字体渲染偏好", "Font rendering")).size(13),
                    note(
                        lang.pick(
                            "默认饱满柔和；锐利启用 LCD 次像素渲染",
                            "Rich grayscale by default; Sharp uses LCD subpixel text",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(font_options).width(140)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("默认滚轮行为", "Default wheel")).size(13),
                    note(
                        lang.pick(
                            "设为缩放时，按住 Ctrl + 滚轮改为滚动",
                            "When set to Zoom, Ctrl + wheel scrolls instead",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(wheel_options).width(140)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("高亮颜色", "Accent color")).size(13),
                    note(
                        lang.pick(
                            "同步按钮、滑块与缩略图选中高亮色",
                            "Applies to active buttons, sliders, and thumbnail selection",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(accent_options).width(140)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("批注自动加宽页面", "Margin note auto-widen")).size(13),
                    note(
                        lang.pick(
                            "默认仅空白页首次加宽右侧，已有元素则直接叠放；也可关闭自动加宽，手动拖出页边再加宽",
                            "Auto-widen once on pristine pages (never again once elements exist), or never auto-widen until dragged past the edge",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(margin_expand_mode_options).width(168)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                column![
                    text(lang.pick("批注自动加宽范围", "Auto-widen scope for margin notes")).size(13),
                    note(
                        lang.pick(
                            "选中文本右键「增加批注」时自动右侧加宽当前页或全部页面",
                            "Automatically widen only the current page or all pages when adding a margin note",
                        ),
                        p,
                    )
                ]
                .spacing(4)
                .width(Fill),
                container(margin_expand_options).width(148)
            ]
            .spacing(12)
            .align_y(Center),
        )
        .push(rule(p))
        .push(
            row![
                space().width(Fill),
                primary_button(p, lang.pick("完成", "Done"), Message::DialogClose)
            ]
            .align_y(Center),
        )
}

fn view_delete_pages<'a>(
    app: &'a App,
    state: &'a State,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let p = app.palette;
    let lang = app.language;
    let page_count = app.tab.viewer.page_count();
    let selected_count = state.selected_pages.len();
    let can_confirm = selected_count > 0 && (selected_count as u32) < page_count;

    let summary = match lang {
        Language::Zh => format!("已选 {selected_count} / 共 {page_count} 页"),
        Language::En => format!("{selected_count} of {page_count} pages selected"),
    };
    content = content
        .push(dimension_label(
            lang.pick("选择要删除的页面", "Select pages to delete"),
            summary,
            p,
        ))
        .push(export_page_picker(app, state, true));

    if selected_count as u32 >= page_count && page_count > 0 {
        content = content.push(
            text(lang.pick(
                "PDF 文档至少需要保留 1 页，请取消选择至少一页。",
                "A PDF must keep at least 1 page. Deselect at least one page.",
            ))
            .size(12)
            .color(p.danger),
        );
    } else {
        content = content.push(note(
            lang.pick(
                "删除操作可通过 Ctrl+Z 撤销，保存文档后才会写入原文件。",
                "Deletions can be undone with Ctrl+Z; original file changes only on Save.",
            ),
            p,
        ));
    }

    let action_label = match lang {
        Language::Zh => {
            if selected_count > 0 {
                format!("删除所选 {selected_count} 页")
            } else {
                "删除页面".to_string()
            }
        }
        Language::En => {
            if selected_count > 0 {
                format!("Delete {selected_count} Pages")
            } else {
                "Delete Pages".to_string()
            }
        }
    };
    let confirm_btn = button(text(action_label).size(12).font(super::strong()))
        .padding([8, 16])
        .on_press_maybe(can_confirm.then_some(Message::DialogConfirm))
        .style(move |_, status| {
            let mut st = theme::primary_button(p, status);
            if can_confirm {
                st.background = Some(p.danger.into());
                st.text_color = Color::WHITE;
            }
            st
        });

    content.push(rule(p)).push(
        row![
            space().width(Fill),
            secondary_button(p, lang.pick("取消", "Cancel"), Message::DialogClose),
            confirm_btn,
        ]
        .spacing(8)
        .align_y(Center),
    )
}

fn view_insert_blank_pages<'a>(
    app: &'a App,
    state: &'a State,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let p = app.palette;
    let lang = app.language;
    let page_count = app.tab.viewer.page_count().max(1);
    let current_page = app.current_page() + 1;

    let pos_hint = match state.blank_position {
        BlankInsertPosition::BeforeCurrent => match lang {
            Language::Zh => format!("插入到第 {current_page} 页前"),
            Language::En => format!("Before page {current_page}"),
        },
        BlankInsertPosition::AfterCurrent => match lang {
            Language::Zh => format!("插入到第 {current_page} 页后"),
            Language::En => format!("After page {current_page}"),
        },
        BlankInsertPosition::AfterPage => {
            let n = state
                .blank_after_page
                .trim()
                .parse::<u32>()
                .unwrap_or(current_page)
                .min(page_count);
            if n == 0 {
                lang.pick("插入到文档开头", "At start of document")
                    .to_string()
            } else {
                match lang {
                    Language::Zh => format!("插入到第 {n} 页后"),
                    Language::En => format!("After page {n}"),
                }
            }
        }
    };

    content = content.push(field(
        dimension_label(lang.pick("插入位置", "Position"), pos_hint, p),
        segment(
            vec![
                choice(
                    lang.pick("当前页前", "Before current"),
                    state.blank_position == BlankInsertPosition::BeforeCurrent,
                    true,
                    Message::DialogBlankPosition(BlankInsertPosition::BeforeCurrent),
                    p,
                ),
                choice(
                    lang.pick("当前页后", "After current"),
                    state.blank_position == BlankInsertPosition::AfterCurrent,
                    true,
                    Message::DialogBlankPosition(BlankInsertPosition::AfterCurrent),
                    p,
                ),
                choice(
                    lang.pick("指定页后", "After page…"),
                    state.blank_position == BlankInsertPosition::AfterPage,
                    true,
                    Message::DialogBlankPosition(BlankInsertPosition::AfterPage),
                    p,
                ),
            ],
            p,
        ),
    ));

    if state.blank_position == BlankInsertPosition::AfterPage {
        let placeholder = match lang {
            Language::Zh => format!("输入页码（0 表示文档开头，1-{page_count}）"),
            Language::En => format!("Page number (0 for start, 1-{page_count})"),
        };
        let input = text_input(&placeholder, &state.blank_after_page)
            .on_input(Message::DialogBlankAfterPage)
            .size(12)
            .padding([6, 10])
            .width(Fill)
            .style(move |_, status| theme::input(p, status));
        content = content.push(input);
    }

    let count = state.blank_count.clamp(1, 99);
    let dec_btn = button(text("−").size(13).width(Fill).align_x(Center))
        .width(28)
        .height(28)
        .padding(0)
        .on_press_maybe((count > 1).then_some(Message::DialogBlankCount(count - 1)))
        .style(move |_, status| theme::ghost_button(p, status, false));
    let inc_btn = button(text("+").size(13).width(Fill).align_x(Center))
        .width(28)
        .height(28)
        .padding(0)
        .on_press_maybe((count < 99).then_some(Message::DialogBlankCount(count + 1)))
        .style(move |_, status| theme::ghost_button(p, status, false));
    let count_pill = container(
        text(format!("{count}"))
            .size(13)
            .font(super::strong())
            .color(p.text),
    )
    .width(42)
    .height(28)
    .align_x(Center)
    .align_y(Center)
    .style(move |_| container::Style {
        background: Some(p.raised.into()),
        border: iced::Border {
            color: p.border,
            width: 1.0,
            radius: p.radii().control.into(),
        },
        ..Default::default()
    });
    let mut count_row = row![dec_btn, count_pill, inc_btn, space().width(Fill)]
        .spacing(6)
        .align_y(Center);
    for preset in [1u32, 2, 5, 10] {
        let active = count == preset;
        let label = match lang {
            Language::Zh => format!("{preset} 页"),
            Language::En => format!("{preset}p"),
        };
        let btn = button(
            text(label)
                .size(11.5)
                .color(if active { p.on_accent } else { p.text }),
        )
        .padding([4, 10])
        .on_press(Message::DialogBlankCount(preset))
        .style(move |_, status| theme::ghost_button(p, status, active));
        count_row = count_row.push(btn);
    }
    content = content.push(field(
        note(lang.pick("插入页数", "Page count"), p),
        count_row,
    ));

    content = content.push(field(
        note(lang.pick("纸张尺寸", "Page size"), p),
        segment(
            vec![
                choice(
                    lang.pick("同当前页", "Current"),
                    state.blank_paper == BlankPaperSize::MatchCurrent,
                    true,
                    Message::DialogBlankPaper(BlankPaperSize::MatchCurrent),
                    p,
                ),
                choice(
                    lang.pick("A4 竖向", "A4"),
                    state.blank_paper == BlankPaperSize::A4Portrait,
                    true,
                    Message::DialogBlankPaper(BlankPaperSize::A4Portrait),
                    p,
                ),
                choice(
                    lang.pick("A4 横向", "A4 Land."),
                    state.blank_paper == BlankPaperSize::A4Landscape,
                    true,
                    Message::DialogBlankPaper(BlankPaperSize::A4Landscape),
                    p,
                ),
                choice(
                    "Letter",
                    state.blank_paper == BlankPaperSize::LetterPortrait,
                    true,
                    Message::DialogBlankPaper(BlankPaperSize::LetterPortrait),
                    p,
                ),
            ],
            p,
        ),
    ));

    let confirm_label = match lang {
        Language::Zh => format!("插入 {count} 页空白页"),
        Language::En => {
            if count == 1 {
                "Insert 1 Blank Page".to_string()
            } else {
                format!("Insert {count} Blank Pages")
            }
        }
    };
    let confirm_btn = super::tactile::press_bounce(
        button(text(confirm_label).size(12).font(super::strong()))
            .padding([8, 16])
            .on_press(Message::DialogConfirm)
            .style(move |_, status| theme::primary_button(p, status)),
    );

    content.push(rule(p)).push(
        row![
            space().width(Fill),
            secondary_button(p, lang.pick("取消", "Cancel"), Message::DialogClose),
            confirm_btn,
        ]
        .spacing(8)
        .align_y(Center),
    )
}

fn view_unlock_pdf<'a>(
    app: &'a App,
    state: &'a State,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let p = app.palette;
    let lang = app.language;
    let busy = state.choosing || state.unlock_running;

    // 1. Source PDF file picker card
    let current_doc_path = app.tab.viewer.document().map(|d| d.path.as_path());
    let file_display = match &state.unlock_input {
        Some(path) => path
            .file_name()
            .and_then(|n| n.to_str())
            .map(str::to_owned)
            .unwrap_or_else(|| path.display().to_string()),
        None => lang
            .pick("尚未选择 PDF 文件", "No PDF file selected")
            .to_string(),
    };
    let path_sub = state
        .unlock_input
        .as_ref()
        .and_then(|path| path.parent())
        .map(|parent| parent.display().to_string())
        .unwrap_or_default();

    let mut file_actions = row![].spacing(6).align_y(Center);
    if let Some(cur_path) = current_doc_path
        && state.unlock_input.as_deref() != Some(cur_path)
    {
        file_actions = file_actions.push(
            button(
                text(lang.pick("使用当前文档", "Use Current"))
                    .size(11.5)
                    .color(p.text),
            )
            .padding([5, 10])
            .on_press_maybe((!busy).then_some(Message::DialogUnlockUseCurrent))
            .style(move |_, status| theme::ghost_button(p, status, false)),
        );
    }
    file_actions = file_actions.push(
        button(
            text(lang.pick("选择 PDF…", "Choose PDF…"))
                .size(11.5)
                .color(p.text),
        )
        .padding([5, 10])
        .on_press_maybe((!busy).then_some(Message::DialogUnlockPickInput))
        .style(move |_, status| theme::ghost_button(p, status, false)),
    );

    let file_card = container(
        row![
            column![
                text(file_display).size(12.5).font(super::strong()).color(
                    if state.unlock_input.is_some() {
                        p.text
                    } else {
                        p.muted
                    }
                ),
                if path_sub.is_empty() {
                    Element::from(space().height(0))
                } else {
                    text(path_sub).size(11).color(p.muted).into()
                },
            ]
            .spacing(2)
            .width(Fill),
            file_actions,
        ]
        .spacing(10)
        .align_y(Center),
    )
    .width(Fill)
    .padding([10, 12])
    .style(move |_| container::Style {
        background: Some(p.raised.into()),
        border: iced::Border {
            color: p.border,
            width: 1.0,
            radius: p.radii().control.into(),
        },
        ..Default::default()
    });

    content = content.push(field(
        note(lang.pick("源 PDF 文件", "Source PDF"), p),
        file_card,
    ));

    // 2. Optional open password
    let pw_input = text_input(
        lang.pick(
            "仅解除打印/编辑限制或移除数字签名时可留空",
            "Leave blank if no open password is required",
        ),
        &state.unlock_password,
    )
    .secure(true)
    .on_input(Message::DialogUnlockPassword)
    .on_submit(Message::DialogConfirm)
    .size(12.5)
    .padding([7, 10])
    .width(Fill)
    .style(move |_, status| theme::input(p, status));

    content = content.push(field(
        note(lang.pick("打开密码（可选）", "Open password (optional)"), p),
        pw_input,
    ));

    // 3. Unlock option toggle rows
    let option_row = |title_str: &'static str,
                      sub_str: &'static str,
                      checked: bool,
                      enabled: bool,
                      msg: Message|
     -> Element<'a, Message> {
        let check_box = container(
            text(if checked { "✓" } else { "" })
                .size(11.5)
                .font(super::strong())
                .color(p.on_accent),
        )
        .width(18)
        .height(18)
        .center_x(18)
        .center_y(18)
        .style(move |_| container::Style {
            background: Some(
                if checked {
                    if enabled {
                        p.accent
                    } else {
                        Color {
                            a: 0.45,
                            ..p.accent
                        }
                    }
                } else {
                    p.surface
                }
                .into(),
            ),
            border: iced::Border {
                color: if checked { p.accent } else { p.border },
                width: 1.0,
                radius: iced::border::radius(4.0),
            },
            ..Default::default()
        });

        let row_body = row![
            check_box,
            column![
                text(title_str)
                    .size(12.5)
                    .color(if enabled { p.text } else { p.faint }),
                text(sub_str)
                    .size(11.0)
                    .color(if enabled { p.muted } else { p.faint }),
            ]
            .spacing(2)
            .width(Fill),
        ]
        .spacing(10)
        .align_y(Center);

        button(row_body)
            .width(Fill)
            .padding([8, 10])
            .on_press_maybe(enabled.then_some(msg))
            .style(move |_, status| {
                let hovered =
                    enabled && matches!(status, button::Status::Hovered | button::Status::Pressed);
                button::Style {
                    background: Some(if hovered { p.hover } else { p.raised }.into()),
                    border: iced::Border {
                        color: p.border,
                        width: 1.0,
                        radius: p.radii().control.into(),
                    },
                    ..button::Style::default()
                }
            })
            .into()
    };

    let options_col = column![
        option_row(
            lang.pick("解除加密与权限限制", "Remove encryption & permissions"),
            lang.pick(
                "去除打开密码及打印、复制、编辑、批注等权限限制",
                "Strip open password and print/copy/edit/comment restrictions",
            ),
            state.unlock_remove_encryption,
            !busy,
            Message::DialogUnlockToggleEncryption(!state.unlock_remove_encryption),
        ),
        option_row(
            lang.pick("移除数字签名与保护锁", "Remove digital signatures & locks"),
            lang.pick(
                "清除数字签名认证、/Perms 文档锁与表单只读限制",
                "Strip /FT /Sig digital signatures, /Perms & /DocMDP locks",
            ),
            state.unlock_remove_signatures,
            !busy,
            Message::DialogUnlockToggleSignatures(!state.unlock_remove_signatures),
        ),
        option_row(
            lang.pick(
                "同时删除页面上的可见签名印章",
                "Also delete visible signature stamps",
            ),
            lang.pick(
                "不勾选则保留印章图案，仅解除签名校验与锁定",
                "Unchecked keeps visible seal artwork as static stamps",
            ),
            state.unlock_remove_sig_appearances && state.unlock_remove_signatures,
            !busy && state.unlock_remove_signatures,
            Message::DialogUnlockToggleSigAppearances(!state.unlock_remove_sig_appearances),
        ),
    ]
    .spacing(8)
    .width(Fill);

    content = content.push(field(
        note(lang.pick("处理项目", "Options"), p),
        options_col,
    ));

    // 4. Inline result feedback banner (success with quick open button, or error)
    if let Some(result) = &state.unlock_result {
        let banner: Element<'a, Message> = match result {
            Ok(summary) => {
                let out_name = summary
                    .output_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("unlocked.pdf")
                    .to_string();
                let open_path = summary.output_path.clone();
                let desc = summary.describe(lang);
                container(
                    row![
                        column![
                            text(desc)
                                .size(12.0)
                                .font(super::strong())
                                .color(Color::from_rgb(0.11, 0.56, 0.30)),
                            text(out_name).size(11.0).color(p.muted),
                        ]
                        .spacing(2)
                        .width(Fill),
                        button(
                            text(lang.pick("立即打开", "Open Now"))
                                .size(11.5)
                                .font(super::strong())
                                .color(p.on_accent),
                        )
                        .padding([6, 12])
                        .on_press(Message::DialogUnlockOpenOutput(open_path))
                        .style(move |_, status| theme::primary_button(p, status)),
                    ]
                    .spacing(10)
                    .align_y(Center),
                )
                .width(Fill)
                .padding([10, 12])
                .style(move |_| container::Style {
                    background: Some(Color::from_rgba(0.16, 0.72, 0.38, 0.12).into()),
                    border: iced::Border {
                        color: Color::from_rgba(0.16, 0.72, 0.38, 0.45),
                        width: 1.0,
                        radius: p.radii().control.into(),
                    },
                    ..Default::default()
                })
                .into()
            }
            Err(err) => container(
                text(err)
                    .size(12.0)
                    .line_height(1.5)
                    .color(Color::from_rgb(0.84, 0.22, 0.20)),
            )
            .width(Fill)
            .padding([10, 12])
            .style(move |_| container::Style {
                background: Some(Color::from_rgba(0.88, 0.24, 0.22, 0.10).into()),
                border: iced::Border {
                    color: Color::from_rgba(0.88, 0.24, 0.22, 0.40),
                    width: 1.0,
                    radius: p.radii().control.into(),
                },
                ..Default::default()
            })
            .into(),
        };
        content = content.push(banner);
    }

    let can_run = !busy
        && state.unlock_input.is_some()
        && (state.unlock_remove_encryption || state.unlock_remove_signatures);

    let confirm_label = if state.unlock_running {
        lang.pick("正在解锁…", "Unlocking…")
    } else {
        lang.pick("解密并另存为…", "Unlock & Save As…")
    };
    let confirm_btn = super::tactile::press_bounce(
        button(text(confirm_label).size(12).font(super::strong()))
            .padding([8, 16])
            .on_press_maybe(can_run.then_some(Message::DialogConfirm))
            .style(move |_, status| theme::primary_button(p, status)),
    );

    content.push(rule(p)).push(
        row![
            space().width(Fill),
            secondary_button(p, lang.pick("关闭", "Close"), Message::DialogClose),
            confirm_btn,
        ]
        .spacing(8)
        .align_y(Center),
    )
}

fn view_leave<'a>(app: &'a App, content: Column<'a, Message>) -> Column<'a, Message> {
    let p = app.palette;
    let lang = app.language;
    content
        .push(note(
            lang.pick(
                "文档有未保存的页面编辑。",
                "This document has unsaved page edits.",
            ),
            p,
        ))
        .push(rule(p))
        .push(
            row![
                secondary_button(p, lang.pick("取消", "Cancel"), Message::DialogClose),
                space().width(Fill),
                secondary_button(
                    p,
                    lang.pick("不保存", "Don't Save"),
                    Message::LeaveChoice(crate::app::LeaveChoice::Discard),
                ),
                primary_button(
                    p,
                    lang.pick("保存并继续", "Save & Continue"),
                    Message::LeaveChoice(crate::app::LeaveChoice::Save),
                )
            ]
            .spacing(8),
        )
}

fn view_export_or_compress<'a>(
    app: &'a App,
    state: &'a State,
    mut content: Column<'a, Message>,
) -> Column<'a, Message> {
    let p = app.palette;
    let lang = app.language;
    let enabled = !state.choosing;
    if state.kind == Kind::Export {
        content = content.push(field(
            note(lang.pick("文件格式", "Format"), p),
            row![
                format_card(
                    "Markdown",
                    lang.pick("提取文字", "Extract text"),
                    state.format == ExportFormat::Markdown,
                    enabled,
                    Message::DialogFormat(ExportFormat::Markdown),
                    p
                ),
                format_card(
                    "PDF",
                    lang.pick("原生文档", "Native PDF"),
                    state.format == ExportFormat::Pdf,
                    enabled,
                    Message::DialogFormat(ExportFormat::Pdf),
                    p
                ),
                format_card(
                    "JPG",
                    lang.pick("体积更小", "Smaller size"),
                    state.format == ExportFormat::Jpg,
                    enabled,
                    Message::DialogFormat(ExportFormat::Jpg),
                    p
                ),
                format_card(
                    "PNG",
                    lang.pick("清晰无损", "Lossless quality"),
                    state.format == ExportFormat::Png,
                    enabled,
                    Message::DialogFormat(ExportFormat::Png),
                    p
                ),
            ]
            .spacing(8),
        ));
        let scope_hint = match state.scope {
            ExportScope::All => lang.pick("导出全部页", "Export all pages").into(),
            ExportScope::Selected => lang.export_selected_summary(&state.selected_pages),
        };
        content = content.push(field(
            dimension_label(lang.pick("导出范围", "Page range"), scope_hint, p),
            segment(
                vec![
                    choice(
                        lang.pick("全部页面", "All pages"),
                        state.scope == ExportScope::All,
                        enabled,
                        Message::DialogScope(ExportScope::All),
                        p,
                    ),
                    choice(
                        lang.pick("选定页面", "Selected pages"),
                        state.scope == ExportScope::Selected,
                        enabled,
                        Message::DialogScope(ExportScope::Selected),
                        p,
                    ),
                ],
                p,
            ),
        ));
        if state.scope == ExportScope::Selected {
            content = content.push(export_page_picker(app, state, enabled));
        }
        if state.format == ExportFormat::Markdown {
            content = content.push(note(
                lang.pick(
                    "保留文字与基本排版，保存为 .md 文件。",
                    "Preserve text and basic layout as a .md file.",
                ),
                p,
            ));
        } else if state.format == ExportFormat::Pdf {
            content = content.push(note(
                if state.scope == ExportScope::Selected {
                    lang.pick(
                        "将所选页面提取并保存为新的 .pdf 文件。",
                        "Extract selected pages into a new .pdf file.",
                    )
                } else {
                    lang.pick(
                        "保留原样与当前编辑，另存为新的 .pdf 文件。",
                        "Save all pages with current edits as a new .pdf file.",
                    )
                },
                p,
            ));
        } else if let Operation::Raster(settings) = state.operation() {
            content = content.push(field(
                dimension_label(
                    lang.pick("图片尺寸", "Image size"),
                    dimensions(app, state, settings),
                    p,
                ),
                segment(
                    vec![
                        choice(
                            "1×",
                            state.scale == 1.0,
                            enabled,
                            Message::DialogScale(1.0),
                            p,
                        ),
                        choice(
                            "1.5×",
                            state.scale == 1.5,
                            enabled,
                            Message::DialogScale(1.5),
                            p,
                        ),
                        choice(
                            "2×",
                            state.scale == 2.0,
                            enabled,
                            Message::DialogScale(2.0),
                            p,
                        ),
                        choice(
                            "3×",
                            state.scale == 3.0,
                            enabled,
                            Message::DialogScale(3.0),
                            p,
                        ),
                    ],
                    p,
                ),
            ));
        }
    } else {
        content = content.push(field(
            note(lang.pick("压缩方式", "Method"), p),
            segment(
                vec![
                    choice(
                        lang.pick("无损整理", "Lossless"),
                        !state.image_pdf,
                        enabled,
                        Message::DialogImagePdf(false),
                        p,
                    ),
                    choice(
                        lang.pick("纯图压缩", "Image-only"),
                        state.image_pdf,
                        enabled,
                        Message::DialogImagePdf(true),
                        p,
                    ),
                ],
                p,
            ),
        ));
        if state.image_pdf {
            if let Operation::Raster(settings) = state.operation() {
                content = content.push(field(
                    dimension_label(
                        lang.pick("清晰度", "Resolution"),
                        dimensions(app, state, settings),
                        p,
                    ),
                    segment(
                        vec![
                            choice(
                                lang.pick("轻巧", "Compact"),
                                state.dpi == 72.0,
                                enabled,
                                Message::DialogDpi(72.0),
                                p,
                            ),
                            choice(
                                lang.pick("标准", "Standard"),
                                state.dpi == 144.0,
                                enabled,
                                Message::DialogDpi(144.0),
                                p,
                            ),
                            choice(
                                lang.pick("高清", "High"),
                                state.dpi == 216.0,
                                enabled,
                                Message::DialogDpi(216.0),
                                p,
                            ),
                        ],
                        p,
                    ),
                ));
            }
        } else {
            content = content.push(note(
                lang.pick(
                    "保留内容与画质，优化文件结构。体积可能不变或增大。",
                    "Keep content and visual quality while optimizing structure. File size may stay the same or increase.",
                ),
                p,
            ));
        }
    }
    if let Operation::Raster(settings) = state.operation() {
        if settings.format != Format::Png {
            content = content.push(field(
                note(lang.pick("图片质量", "Image quality"), p),
                segment(
                    vec![
                        choice(
                            lang.pick("体积优先", "Smaller"),
                            state.quality == 60,
                            enabled,
                            Message::DialogQuality(60),
                            p,
                        ),
                        choice(
                            lang.pick("均衡", "Balanced"),
                            state.quality == 75,
                            enabled,
                            Message::DialogQuality(75),
                            p,
                        ),
                        choice(
                            lang.pick("画质优先", "Higher"),
                            state.quality == 90,
                            enabled,
                            Message::DialogQuality(90),
                            p,
                        ),
                    ],
                    p,
                ),
            ));
        }
        if settings.format == Format::Pdf {
            content = content.push(
                container(note(
                    lang.pick(
                        "仅保留页面外观，文字将无法搜索或复制，链接、书签与表单数据也会移除。",
                        "Preserves page appearance only. Text cannot be searched or copied, and links, bookmarks, and form data will be removed.",
                    ),
                    p,
                ))
                .padding(12)
                .style(move |_| container::Style {
                    background: Some(p.raised.into()),
                    border: iced::Border {
                        radius: p.radii().card.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            );
        } else {
            content = content.push(note(
                lang.pick(
                    "每页一张图片，保存到新文件夹。",
                    "One image per page, saved to a new folder.",
                ),
                p,
            ));
        }
        let mixed_sizes = app.tab.viewer.document().is_some_and(|doc| {
            if state.kind == Kind::Export && state.scope == ExportScope::Selected {
                let mut sizes = state
                    .selected_pages
                    .iter()
                    .filter_map(|&page| doc.pages.get(page as usize));
                let Some(first) = sizes.next() else {
                    return false;
                };
                sizes.any(|size| size != first)
            } else {
                doc.pages.windows(2).any(|pages| pages[0] != pages[1])
            }
        });
        if mixed_sizes {
            content = content.push(note(
                lang.pick(
                    "尺寸以当前页为参考，各页按自身尺寸输出。",
                    "Dimensions reflect the current page; each page is exported at its own size.",
                ),
                p,
            ));
        }
    }
    if state.kind == Kind::Compress {
        let estimate = if state.image_pdf {
            match &state.estimate {
                None => lang.pick("估算中…", "Estimating…").into(),
                Some(Ok(bytes)) => format!("≈ {}", crate::app::format_bytes(*bytes)),
                Some(Err(_)) => lang.pick("暂无法估算", "Unavailable").into(),
            }
        } else {
            lang.pick("待估算", "Not estimated").into()
        };
        let original = state
            .original_bytes
            .map(crate::app::format_bytes)
            .unwrap_or_else(|| "—".into());
        content = content.push(
            container(
                row![
                    column![
                        note(lang.pick("原文件", "Original"), p),
                        text(original).size(14)
                    ]
                    .spacing(4),
                    space().width(Fill),
                    column![
                        note(lang.pick("预计大小", "Estimated"), p),
                        text(estimate).size(18)
                    ]
                    .spacing(4)
                ]
                .align_y(Center),
            )
            .padding(16)
            .style(move |_| container::Style {
                background: Some(p.raised.into()),
                border: iced::Border {
                    radius: p.radii().card.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
        );
        if state.image_pdf {
            content = content.push(note(
                lang.pick(
                    "抽样估算，实际大小可能有差异。",
                    "Sample-based estimate; actual size may vary.",
                ),
                p,
            ));
        }
    }
    let can_export = enabled
        && app.tab.viewer.document().is_some_and(|doc| {
            let target_valid = if state.kind == Kind::Export && state.scope == ExportScope::Selected
            {
                !state.selected_pages.is_empty()
                    && state
                        .selected_pages
                        .iter()
                        .all(|&page| (page as usize) < doc.pages.len())
            } else {
                !doc.pages.is_empty()
            };
            target_valid
                && match state.operation() {
                    Operation::Raster(settings) => {
                        if state.kind == Kind::Export && state.scope == ExportScope::Selected {
                            state
                                .selected_pages
                                .iter()
                                .all(|&page| settings.dimensions(doc.pages[page as usize]).is_ok())
                        } else {
                            doc.pages.iter().all(|p| settings.dimensions(*p).is_ok())
                        }
                    }
                    _ => true,
                }
        });
    let meta = if state.kind == Kind::Compress {
        lang.pick("原文件不变", "Original unchanged").into()
    } else if state.scope == ExportScope::Selected {
        lang.export_selected_meta(state.selected_pages.len())
    } else {
        lang.all_pages(app.tab.viewer.page_count())
    };
    content.push(rule(p)).push(
        row![
            note(meta, p),
            secondary_button(p, lang.pick("取消", "Cancel"), Message::DialogClose),
            button(
                text(if state.choosing {
                    lang.pick("选择保存位置…", "Choose location…")
                } else if state.kind == Kind::Compress {
                    lang.pick("另存为副本…", "Save as copy…")
                } else {
                    lang.pick("选择保存位置…", "Choose location…")
                })
                .size(12)
                .font(super::strong())
            )
            .padding([8, 16])
            .on_press_maybe(can_export.then_some(Message::DialogConfirm))
            .style(move |_, status| theme::primary_button(p, status))
        ]
        .spacing(8)
        .align_y(Center),
    )
}

fn export_page_picker<'a>(app: &'a App, state: &'a State, enabled: bool) -> Element<'a, Message> {
    const MAX_GRID_PAGES: u32 = 200;
    const COLS: usize = 8;

    let p = app.palette;
    let lang = app.language;
    let page_count = app.tab.viewer.page_count();
    let placeholder = match lang {
        Language::Zh => format!("页码范围，如 1-3, 5（共 {page_count} 页）"),
        Language::En => format!("Page range, e.g. 1-3, 5 ({page_count} pages)"),
    };

    let preset_btn = |label: &'static str, preset: PageSelectionPreset| {
        button(text(label).size(11).color(p.text))
            .padding([4, 8])
            .on_press_maybe(enabled.then_some(Message::DialogExportPagesPreset(preset)))
            .style(move |_, status| theme::ghost_button(p, status, false))
    };

    let input = text_input(&placeholder, &state.range_input)
        .on_input_maybe(enabled.then_some(Message::DialogPageRangeInput))
        .size(12)
        .padding([6, 10])
        .width(Fill)
        .style(move |_, status| theme::input(p, status));

    let presets = row![
        preset_btn(lang.pick("全选", "All"), PageSelectionPreset::All),
        preset_btn(lang.pick("反选", "Invert"), PageSelectionPreset::Invert),
        preset_btn(lang.pick("奇数页", "Odd"), PageSelectionPreset::Odd),
        preset_btn(lang.pick("偶数页", "Even"), PageSelectionPreset::Even),
    ]
    .spacing(4)
    .align_y(Center);

    let mut panel = column![input, presets].spacing(8).width(Fill);

    let shown = page_count.min(MAX_GRID_PAGES);
    if shown > 0 {
        let mut grid = column![].spacing(4).width(Fill);
        let mut idx = 0u32;
        while idx < shown {
            let mut r = row![].spacing(4).width(Fill);
            for col in 0..COLS {
                let page = idx + col as u32;
                if page < shown {
                    let selected = state.selected_pages.binary_search(&page).is_ok();
                    let label = (page + 1).to_string();
                    let cell = button(
                        text(label)
                            .size(11)
                            .color(if selected { p.on_accent } else { p.text })
                            .width(Fill)
                            .align_x(Center),
                    )
                    .padding([4, 2])
                    .width(Fill)
                    .on_press_maybe(enabled.then_some(Message::DialogToggleExportPage(page)))
                    .style(move |_, status| theme::ghost_button(p, status, selected));
                    r = r.push(cell);
                } else {
                    r = r.push(space().width(Fill));
                }
            }
            grid = grid.push(r);
            idx += COLS as u32;
        }
        let grid_scroll = scrollable(container(grid).padding(Padding {
            right: 8.0,
            ..Padding::ZERO
        }))
        .height(Length::Fixed(if shown <= 16 { 64.0 } else { 104.0 }))
        .width(Fill)
        .style(move |_, status| theme::scroller(p, status));
        panel = panel.push(grid_scroll);
        if page_count > MAX_GRID_PAGES {
            panel = panel.push(note(
                lang.pick(
                    "文档超过 200 页，可使用上方页码范围输入框直接指定任意页码。",
                    "Over 200 pages; use the range box above to pick any page.",
                ),
                p,
            ));
        }
    }

    container(panel)
        .padding(10)
        .width(Fill)
        .style(move |_| container::Style {
            background: Some(p.raised.into()),
            border: iced::Border {
                color: p.border,
                width: 1.0,
                radius: p.radii().card.into(),
            },
            ..Default::default()
        })
        .into()
}

fn format_card<'a>(
    name: &'a str,
    hint: &'a str,
    active: bool,
    enabled: bool,
    message: Message,
    p: theme::Palette,
) -> Element<'a, Message> {
    button(
        column![
            text(if active {
                "✓"
            } else if name == "Markdown" {
                "≡"
            } else if name == "PDF" {
                "▤"
            } else {
                "▧"
            })
            .size(14)
            .height(18)
            .color(if active { p.text } else { p.faint }),
            space().height(12),
            column![
                text(name).size(13).line_height(1.6).font(super::strong()),
                text(hint).size(11).line_height(1.6).color(p.muted)
            ]
            .spacing(3),
        ]
        .spacing(0),
    )
    .padding([14, 8])
    .width(Fill)
    .on_press_maybe(enabled.then_some(message))
    .style(move |_, status| {
        let mut style = theme::ghost_button(p, status, false);
        if active {
            style.background = Some(p.raised.into());
        }
        style.border = iced::Border {
            color: if active { p.accent } else { p.border },
            width: 1.0,
            radius: p.radii().card.into(),
        };
        style
    })
    .into()
}

const DIALOG_PADDING: f32 = 26.0;
const ABOUT_ROW_BLEED: f32 = 12.0;
const SCROLLBAR_WIDTH: f32 = 8.0;
const SCROLLBAR_MARGIN: f32 = 8.0;

/// Lets a full-width row button bleed horizontally beyond the dialog's inner
/// padding by `bleed` px on both sides so its hover highlight pill gives generous
/// breathing room while inner text & trailing icon stay flush with sibling rows.
fn bleed_horizontal<'a>(
    bleed: f32,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(HorizontalBleed {
        bleed,
        content: content.into(),
    })
}

struct HorizontalBleed<'a> {
    bleed: f32,
    content: Element<'a, Message>,
}

impl iced::advanced::Widget<Message, iced::Theme, iced::Renderer> for HorizontalBleed<'_> {
    fn children(&self) -> Vec<iced::advanced::widget::Tree> {
        vec![iced::advanced::widget::Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut iced::advanced::widget::Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> iced::Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        renderer: &iced::Renderer,
        limits: &iced::advanced::layout::Limits,
    ) -> iced::advanced::layout::Node {
        let base_max = limits.max();
        let widened = iced::advanced::layout::Limits::new(
            iced::Size::new(limits.min().width + self.bleed * 2.0, limits.min().height),
            iced::Size::new(base_max.width + self.bleed * 2.0, base_max.height),
        );
        let child = self
            .content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, &widened)
            .move_to(iced::Point::new(-self.bleed, 0.0));
        let outer_width = (child.size().width - self.bleed * 2.0).max(0.0);
        iced::advanced::layout::Node::with_children(
            iced::Size::new(outer_width, child.size().height),
            vec![child],
        )
    }

    fn operate(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn iced::advanced::widget::Operation,
    ) {
        self.content.as_widget_mut().operate(
            &mut tree.children[0],
            layout.children().next().unwrap(),
            renderer,
            operation,
        );
    }

    fn update(
        &mut self,
        tree: &mut iced::advanced::widget::Tree,
        event: &iced::Event,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn iced::advanced::Clipboard,
        shell: &mut iced::advanced::Shell<'_, Message>,
        viewport: &iced::Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
        renderer: &iced::Renderer,
    ) -> iced::advanced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout.children().next().unwrap(),
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &iced::advanced::widget::Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &iced::advanced::renderer::Style,
        layout: iced::advanced::Layout<'_>,
        cursor: iced::advanced::mouse::Cursor,
        viewport: &iced::Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout.children().next().unwrap(),
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut iced::advanced::widget::Tree,
        layout: iced::advanced::Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &iced::Rectangle,
        translation: iced::Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next().unwrap(),
            renderer,
            viewport,
            translation,
        )
    }
}

fn shell<'a>(
    app: &'a App,
    size: iced::Size,
    content: Element<'a, Message>,
) -> Element<'a, Message> {
    let palette = app.palette;
    let progress = app.dialog_motion.value.clamp(0.0, 1.0);
    let panel = container(
        scrollable(container(content).width(Fill).padding(Padding {
            left: DIALOG_PADDING,
            right: DIALOG_PADDING,
            ..Padding::ZERO
        }))
        .direction(scrollable::Direction::Vertical(
            scrollable::Scrollbar::new()
                .width(SCROLLBAR_WIDTH)
                .scroller_width(SCROLLBAR_WIDTH)
                .margin(SCROLLBAR_MARGIN),
        ))
        .height(Length::Shrink)
        .style(move |_, status| theme::scroller(palette, status)),
    )
    .padding(Padding {
        top: DIALOG_PADDING,
        bottom: DIALOG_PADDING,
        ..Padding::ZERO
    })
    .width(480)
    .max_height((size.height - 64.0).max(1.0))
    .style(move |_| theme::dialog(palette, progress));
    let backdrop = mouse_area(container(space()).width(Fill).height(Fill).style(move |_| {
        container::Style {
            background: Some(
                Color::from_rgba(
                    0.0,
                    0.0,
                    0.0,
                    progress * if palette.is_dark { 0.42 } else { 0.2 },
                )
                .into(),
            ),
            ..container::Style::default()
        }
    }))
    .on_press(Message::DialogIgnore)
    .on_scroll(|_| Message::DialogIgnore);
    stack![
        opaque(backdrop),
        container(mouse_area(opaque(panel)).on_scroll(|_| Message::DialogIgnore))
            .center(Fill)
            .padding(Padding {
                top: (1.0 - progress) * 24.0,
                ..Padding::new(24.0)
            })
    ]
    .into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::Options;
    use crate::motion::Tween;
    use std::time::{Duration, Instant};

    #[test]
    fn shared_dialog_layouts_keep_cancel_reachable() {
        let (mut app, _) = App::boot(Options {
            file: Some(crate::engine::tests::fixture_path()),
            ..Options::default()
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.tab.viewer.document().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            let _ = app.update(Message::Engine);
        }
        let snapshots = std::env::var_os("FOLIO_DIALOG_SNAPSHOTS").is_some();
        let snapshot_directory = std::env::var_os("FOLIO_SNAPSHOT_DIRECTORY")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from("../TEMP/v041-dialog-corrected"));
        for palette in [theme::Palette::DARK, theme::Palette::LIGHT] {
            app.palette = palette;
            for (width, height) in [(560.0, 380.0), (1360.0, 870.0)] {
                for variant in 0..8 {
                    let mut state = State::new(match variant {
                        0..=2 => Kind::Export,
                        5 => Kind::Leave,
                        6 => Kind::Settings,
                        7 => Kind::About,
                        _ => Kind::Compress,
                    });
                    state.format = match variant {
                        1 => ExportFormat::Jpg,
                        2 => ExportFormat::Png,
                        _ => ExportFormat::Markdown,
                    };
                    state.image_pdf = variant == 4;
                    app.dialog = Some(state);
                    app.dialog_motion = Tween::new(1.0);
                    let mut ui = iced_test::Simulator::with_size(
                        iced::Settings {
                            default_font: super::super::font(),
                            ..iced::Settings::default()
                        },
                        iced::Size::new(width, height),
                        super::super::view_at(&app, iced::Size::new(width, height)),
                    );
                    if snapshots {
                        ui.snapshot(&app.theme())
                            .unwrap()
                            .matches_image(
                                snapshot_directory
                                    .join(format!("{width}-{}-{variant}.png", palette.is_dark)),
                            )
                            .unwrap();
                    }
                    // Short windows scroll the dialog itself; they must not spill into the PDF view.
                    if height < 400.0 {
                        ui.point_at(iced::Point::new(width / 2.0, height / 2.0));
                        ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                            delta: iced::mouse::ScrollDelta::Lines { x: 0.0, y: -100.0 },
                        })]);
                    }
                    ui.click(match (app.language, variant) {
                        (Language::Zh, 6) => "完成",
                        (Language::Zh, 7) => "检查更新",
                        (Language::Zh, _) => "取消",
                        (Language::En, 6) => "Done",
                        (Language::En, 7) => "Check for Updates",
                        (Language::En, _) => "Cancel",
                    })
                    .unwrap();
                    let messages: Vec<_> = ui.into_messages().collect();
                    assert!(messages.iter().any(|message| if variant == 7 {
                        matches!(message, Message::CheckUpdates)
                    } else {
                        matches!(message, Message::DialogClose)
                    }));
                    assert!(!messages.iter().any(|message| matches!(
                        message,
                        Message::Viewer(crate::ui::viewer::Interaction::Scrolled { .. })
                    )));
                }
            }
        }
    }

    #[test]
    fn english_dialog_layouts_keep_actions_reachable() {
        let (mut app, _) = App::boot(Options {
            file: Some(crate::engine::tests::fixture_path()),
            ..Options::default()
        });
        app.language = Language::En;
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.tab.viewer.document().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            let _ = app.update(Message::Engine);
        }
        for (width, height) in [(560.0, 380.0), (1360.0, 870.0)] {
            for variant in 0..8 {
                let mut state = State::new(match variant {
                    0..=2 => Kind::Export,
                    5 => Kind::Leave,
                    6 => Kind::Settings,
                    7 => Kind::About,
                    _ => Kind::Compress,
                });
                state.format = match variant {
                    1 => ExportFormat::Jpg,
                    2 => ExportFormat::Png,
                    _ => ExportFormat::Markdown,
                };
                state.image_pdf = variant == 4;
                app.dialog = Some(state);
                app.dialog_motion = Tween::new(1.0);
                let mut ui = iced_test::Simulator::with_size(
                    iced::Settings {
                        default_font: super::super::font(),
                        ..iced::Settings::default()
                    },
                    iced::Size::new(width, height),
                    super::super::view_at(&app, iced::Size::new(width, height)),
                );
                if height < 400.0 {
                    ui.point_at(iced::Point::new(width / 2.0, height / 2.0));
                    ui.simulate([iced::Event::Mouse(iced::mouse::Event::WheelScrolled {
                        delta: iced::mouse::ScrollDelta::Lines { x: 0.0, y: -100.0 },
                    })]);
                }
                ui.click(match variant {
                    6 => "Done",
                    7 => "Check for Updates",
                    _ => "Cancel",
                })
                .unwrap();
                let messages: Vec<_> = ui.into_messages().collect();
                assert!(messages.iter().any(|message| if variant == 7 {
                    matches!(message, Message::CheckUpdates)
                } else {
                    matches!(message, Message::DialogClose)
                }));
            }
        }
    }

    #[test]
    fn settings_dialog_switches_between_chinese_and_english() {
        let (mut app, _) = App::boot(Options::default());
        assert_eq!(app.language, Language::Zh);
        app.dialog = Some(State::new(Kind::Settings));
        app.dialog_motion = Tween::new(1.0);

        let size = iced::Size::new(1360.0, 870.0);
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: super::super::font(),
                ..iced::Settings::default()
            },
            size,
            super::super::view_at(&app, size),
        );
        ui.click("English").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::SetLanguage(Language::En)))
        );

        let _ = app.update(Message::SetLanguage(Language::En));
        assert_eq!(app.language, Language::En);

        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: super::super::font(),
                ..iced::Settings::default()
            },
            size,
            super::super::view_at(&app, size),
        );
        assert!(ui.find("Appearance").is_ok());
        assert!(ui.find("Language").is_ok());
        assert!(ui.find("Done").is_ok());
        ui.click("中文").unwrap();
        let messages: Vec<_> = ui.into_messages().collect();
        assert!(
            messages
                .iter()
                .any(|message| matches!(message, Message::SetLanguage(Language::Zh)))
        );

        let _ = app.update(Message::SetLanguage(Language::Zh));
        assert_eq!(app.language, Language::Zh);

        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: super::super::font(),
                ..iced::Settings::default()
            },
            size,
            super::super::view_at(&app, size),
        );
        assert!(ui.find("外观").is_ok());
        assert!(ui.find("语言").is_ok());
        assert!(ui.find("完成").is_ok());
    }

    #[test]
    fn dialog_horizontal_padding_is_symmetric() {
        const {
            assert!(SCROLLBAR_WIDTH + 2.0 * SCROLLBAR_MARGIN <= DIALOG_PADDING);
        }

        let (mut app, _) = App::boot(Options {
            file: Some(crate::engine::tests::fixture_path()),
            ..Options::default()
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.tab.viewer.document().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            let _ = app.update(Message::Engine);
        }

        let cases = [
            (Kind::Export, "文件格式"),
            (Kind::Compress, "压缩方式"),
            (Kind::Settings, "偏好"),
            (Kind::Leave, "文档有未保存的页面编辑。"),
        ];

        for (width, height) in [(560.0, 380.0), (1360.0, 870.0)] {
            let panel_left = (width - 480.0) / 2.0;
            let panel_right = panel_left + 480.0;

            for (kind, probe) in cases {
                app.dialog = Some(State::new(kind));
                app.dialog_motion = Tween::new(1.0);
                let size = iced::Size::new(width, height);
                let mut ui = iced_test::Simulator::with_size(
                    iced::Settings {
                        default_font: super::super::font(),
                        ..iced::Settings::default()
                    },
                    size,
                    super::super::view_at(&app, size),
                );

                let bounds = ui.find(probe).unwrap().bounds();
                let left_inset = bounds.x - panel_left;
                let right_inset = panel_right - (bounds.x + bounds.width);

                assert!(
                    (left_inset - right_inset).abs() < 0.5,
                    "{kind:?} at {width}x{height}: left_inset={left_inset}, right_inset={right_inset}"
                );
                assert!(
                    (left_inset - DIALOG_PADDING).abs() < 0.5,
                    "{kind:?} at {width}x{height}: left_inset={left_inset}, expected={DIALOG_PADDING}"
                );
            }
        }
    }

    #[test]
    fn export_dialog_defaults_to_all_and_captures_reader_and_organizer_selections() {
        use crate::app::ViewMode;

        let (mut app, _) = App::boot(Options {
            file: Some(crate::engine::tests::fixture_path()),
            ..Options::default()
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.tab.viewer.document().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            let _ = app.update(Message::Engine);
        }
        let size = iced::Size::new(1000.0, 800.0);

        // 1. Reader mode (single & double page): defaults to All, captures current page.
        for double in [false, true] {
            let _ = app.update(Message::SetReadingLayout(double));
            let _ = app.update(Message::Export);
            let state = app.dialog.as_ref().expect("export dialog open");
            assert_eq!(state.scope, ExportScope::All);
            assert_eq!(state.selected_pages, vec![app.current_page()]);
            assert_eq!(state.export_pages(), None);

            {
                let mut ui = iced_test::Simulator::with_size(
                    iced::Settings {
                        default_font: super::super::font(),
                        ..iced::Settings::default()
                    },
                    size,
                    super::super::view_at(&app, size),
                );
                assert!(ui.find("Markdown").is_ok());
                assert!(ui.find("PDF").is_ok());
                assert!(ui.find("JPG").is_ok());
                assert!(ui.find("PNG").is_ok());
                assert!(ui.find("导出范围").is_ok());
                assert!(ui.find("全部页面").is_ok());
                assert!(ui.find("选定页面").is_ok());
                assert!(ui.find("导出全部页").is_ok());
                assert!(ui.find("全部 3 页").is_ok());
            }

            let _ = app.update(Message::DialogScope(ExportScope::Selected));
            assert_eq!(app.dialog.as_ref().unwrap().scope, ExportScope::Selected);
            assert_eq!(
                app.dialog.as_ref().unwrap().export_pages(),
                Some(vec![app.current_page()])
            );

            {
                let mut ui = iced_test::Simulator::with_size(
                    iced::Settings {
                        default_font: super::super::font(),
                        ..iced::Settings::default()
                    },
                    size,
                    super::super::view_at(&app, size),
                );
                assert!(ui.find("已选：第 1 页").is_ok());
                assert!(ui.find("选定 1 页").is_ok());
            }

            let _ = app.update(Message::DialogFormat(ExportFormat::Pdf));
            assert!(matches!(
                app.dialog.as_ref().unwrap().operation(),
                Operation::Pdf
            ));
            app.dialog = None;
        }

        // 2. Organizer mode with multi-selection [0, 2]: defaults to All, displays scope hint & selected pages.
        let _ = app.update(Message::SetView(ViewMode::Organizer));
        app.tab.organizer.selected.clear();
        app.tab
            .organizer
            .selected
            .insert(app.tab.order.source_at(0));
        app.tab
            .organizer
            .selected
            .insert(app.tab.order.source_at(2));
        let _ = app.update(Message::Export);
        let state = app.dialog.as_ref().expect("export dialog open");
        assert_eq!(state.scope, ExportScope::All);
        assert_eq!(state.selected_pages, vec![0, 2]);
        assert_eq!(state.export_pages(), None);

        {
            let mut ui = iced_test::Simulator::with_size(
                iced::Settings {
                    default_font: super::super::font(),
                    ..iced::Settings::default()
                },
                size,
                super::super::view_at(&app, size),
            );
            assert!(ui.find("导出全部页").is_ok());
        }

        let _ = app.update(Message::DialogScope(ExportScope::Selected));
        assert_eq!(
            app.dialog.as_ref().unwrap().export_pages(),
            Some(vec![0, 2])
        );
        {
            let mut ui = iced_test::Simulator::with_size(
                iced::Settings {
                    default_font: super::super::font(),
                    ..iced::Settings::default()
                },
                size,
                super::super::view_at(&app, size),
            );
            assert!(ui.find("已选：第 1, 3 页（2 页）").is_ok());
        }
        {
            let mut ui = iced_test::Simulator::with_size(
                iced::Settings {
                    default_font: super::super::font(),
                    ..iced::Settings::default()
                },
                size,
                super::super::view_at(&app, size),
            );
            assert!(ui.find("选定 2 页").is_ok());
        }
        app.dialog = None;

        // 3. Organizer mode with empty selection: users can still switch to Selected
        //    to pick pages inside the dialog via the range input / page grid.
        app.tab.organizer.clear_selection();
        let _ = app.update(Message::Export);
        assert!(app.dialog.as_ref().unwrap().selected_pages.is_empty());
        assert_eq!(app.dialog.as_ref().unwrap().scope, ExportScope::All);
        let _ = app.update(Message::DialogScope(ExportScope::Selected));
        assert_eq!(app.dialog.as_ref().unwrap().scope, ExportScope::Selected);
        let _ = app.update(Message::DialogToggleExportPage(0));
        assert_eq!(app.dialog.as_ref().unwrap().selected_pages, vec![0]);
        let mut ui = iced_test::Simulator::with_size(
            iced::Settings {
                default_font: super::super::font(),
                ..iced::Settings::default()
            },
            size,
            super::super::view_at(&app, size),
        );
        assert!(ui.find("选定 1 页").is_ok());
    }

    #[test]
    fn export_dialog_remembers_format_jpg_and_png_settings_but_resets_scope() {
        let (mut app, _) = App::boot(Options {
            file: Some(crate::engine::tests::fixture_path()),
            ..Options::default()
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        while app.tab.viewer.document().is_none() {
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(2));
            let _ = app.update(Message::Engine);
        }

        // Configure JPG (2x, quality 90) and PNG (3x), plus Selected scope.
        let _ = app.update(Message::Export);
        let _ = app.update(Message::DialogFormat(ExportFormat::Jpg));
        let _ = app.update(Message::DialogScale(2.0));
        let _ = app.update(Message::DialogQuality(90));
        let _ = app.update(Message::DialogScope(ExportScope::Selected));

        // Switch to PNG: should start with PNG's own scale (1.0), then remember 3.0.
        let _ = app.update(Message::DialogFormat(ExportFormat::Png));
        assert_eq!(app.dialog.as_ref().unwrap().scale, 1.0);
        let _ = app.update(Message::DialogScale(3.0));

        // Switch back to JPG: restores JPG's 2.0 scale and 90 quality.
        let _ = app.update(Message::DialogFormat(ExportFormat::Jpg));
        assert_eq!(app.dialog.as_ref().unwrap().scale, 2.0);
        assert_eq!(app.dialog.as_ref().unwrap().quality, 90);

        // Close and reopen Export dialog: format/JPG/PNG settings persist, scope resets to All.
        app.dialog = None;
        let _ = app.update(Message::Export);
        let reopened = app.dialog.as_ref().unwrap();
        assert_eq!(reopened.format, ExportFormat::Jpg);
        assert_eq!(reopened.scale, 2.0);
        assert_eq!(reopened.quality, 90);
        assert_eq!(reopened.scope, ExportScope::All);

        // Switching to PNG inside reopened dialog still restores PNG's 3.0 scale.
        let _ = app.update(Message::DialogFormat(ExportFormat::Png));
        assert_eq!(app.dialog.as_ref().unwrap().scale, 3.0);

        // Compress dialog quality changes must not overwrite Export's JPG quality.
        app.dialog = None;
        let _ = app.update(Message::Compact);
        let _ = app.update(Message::DialogImagePdf(true));
        let _ = app.update(Message::DialogQuality(60));
        app.dialog = None;
        let _ = app.update(Message::Export);
        let _ = app.update(Message::DialogFormat(ExportFormat::Jpg));
        assert_eq!(app.dialog.as_ref().unwrap().quality, 90);
    }

    #[test]
    fn macos_settings_dialog_omits_windows_default_pdf_section() {
        let size = iced::Size::new(1360.0, 870.0);
        let settings = iced::Settings {
            default_font: super::super::font(),
            ..iced::Settings::default()
        };

        let (mut mac_app, _) = App::boot(Options {
            chrome: Some(theme::ChromeStyle::MacOs),
            ..Options::default()
        });
        mac_app.dialog = Some(State::new(Kind::Settings));
        mac_app.dialog_motion = Tween::new(1.0);
        let mut mac_ui = iced_test::Simulator::with_size(
            settings.clone(),
            size,
            super::super::view_at(&mac_app, size),
        );
        assert!(mac_ui.find("默认 PDF 阅读器").is_err());
        assert!(mac_ui.find("关于 FFPDF").is_ok());

        let (mut win_app, _) = App::boot(Options {
            chrome: Some(theme::ChromeStyle::Windows),
            ..Options::default()
        });
        win_app.dialog = Some(State::new(Kind::Settings));
        win_app.dialog_motion = Tween::new(1.0);
        let mut win_ui =
            iced_test::Simulator::with_size(settings, size, super::super::view_at(&win_app, size));
        if cfg!(windows) {
            assert!(win_ui.find("默认 PDF 阅读器").is_ok());
        } else {
            assert!(win_ui.find("默认 PDF 阅读器").is_err());
        }
    }

    #[test]
    fn about_opens_hidden_options_subpage_and_applies_all_four_switches() {
        use crate::preferences::{AccentStyle, FontRendering, WheelBehavior};

        let size = iced::Size::new(1360.0, 870.0);
        let settings = iced::Settings {
            default_font: super::super::font(),
            ..iced::Settings::default()
        };

        let (mut app, _) = App::boot(Options {
            chrome: Some(theme::ChromeStyle::Windows),
            ..Options::default()
        });
        let _ = app.update(Message::ShowSettings);
        app.dialog_motion = Tween::new(1.0);
        {
            let mut ui = iced_test::Simulator::with_size(
                settings.clone(),
                size,
                super::super::view_at(&app, size),
            );
            ui.click("隐藏选项").unwrap();
            let messages: Vec<_> = ui.into_messages().collect();
            assert!(
                messages
                    .iter()
                    .any(|m| matches!(m, Message::ShowHiddenOptions))
            );
        }

        let _ = app.update(Message::ShowHiddenOptions);
        assert_eq!(
            app.dialog.as_ref().map(|d| d.kind),
            Some(Kind::HiddenOptions)
        );
        app.dialog_motion = Tween::new(1.0);
        {
            let mut ui =
                iced_test::Simulator::with_size(settings, size, super::super::view_at(&app, size));
            ui.click("macOS").unwrap();
            ui.click("锐利").unwrap();
            ui.click("缩放").unwrap();
            ui.click("透蓝").unwrap();
            ui.click("不加宽").unwrap();
            let messages: Vec<_> = ui.into_messages().collect();
            assert!(
                messages
                    .iter()
                    .any(|m| matches!(m, Message::SetChromeStyle(theme::ChromeStyle::MacOs)))
            );
            assert!(
                messages
                    .iter()
                    .any(|m| matches!(m, Message::SetFontRendering(FontRendering::Sharp)))
            );
            assert!(
                messages
                    .iter()
                    .any(|m| matches!(m, Message::SetWheelBehavior(WheelBehavior::Zoom)))
            );
            assert!(
                messages
                    .iter()
                    .any(|m| matches!(m, Message::SetAccentStyle(AccentStyle::Blue)))
            );
            assert!(messages.iter().any(|m| matches!(
                m,
                Message::SetMarginNoteExpandMode(
                    crate::preferences::MarginNoteExpandMode::NeverAuto
                )
            )));
        }

        let _ = app.update(Message::SetChromeStyle(theme::ChromeStyle::MacOs));
        let _ = app.update(Message::SetFontRendering(FontRendering::Sharp));
        let _ = app.update(Message::SetWheelBehavior(WheelBehavior::Zoom));
        let _ = app.update(Message::SetAccentStyle(AccentStyle::Blue));

        assert_eq!(app.chrome_style, theme::ChromeStyle::MacOs);
        assert_eq!(app.hidden.font_rendering, FontRendering::Sharp);
        assert_eq!(app.hidden.wheel_behavior, WheelBehavior::Zoom);
        assert!(app.tab.viewer.wheel_zoom_default());
        assert_eq!(app.hidden.accent, AccentStyle::Blue);
        assert_eq!(app.palette.chrome, theme::ChromeStyle::MacOs);
        // Dark macOS system blue `#0A84FF` with pure white on_accent.
        assert!(app.palette.accent.b > 0.95 && app.palette.accent.r < 0.1);
        assert_eq!(app.palette.on_accent, iced::Color::WHITE);
    }
}
