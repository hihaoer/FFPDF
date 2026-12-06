//! Floating vertical annotation toolbar and context-aware property popover.
//!
//! Both surfaces are generated declaratively from [`TOOL_REGISTRY`] and
//! [`ToolCapabilities`], keeping future tool additions localized to `tool.rs`.

use iced::keyboard;
use iced::widget::canvas::{self, Frame, Geometry, LineCap, LineDash, LineJoin, Path, Stroke};
use iced::widget::{
    button, column, container, mouse_area, pick_list, row, slider, space, stack, text, text_editor,
    tooltip,
};
use iced::{
    Border, Center, Color, Element, Fill, Length, Padding, Point, Rectangle, Size, Vector, border,
    mouse,
};

use crate::app::{App, Message, ViewMode};
use crate::ui::icon::Icon;
use crate::ui::theme::{self, Palette};

use super::bubble::BubblePalette;
use super::color::{self, ColorTarget, rgba_to_color, rgba_with_opacity};
use super::interaction::TextEditTarget;
use super::model::{
    EndpointStyle, FontChoice, LayerAction, RectBorderStyle, StrokePattern, available_font_choices,
    measure_plain_text_px_with_font,
};
use super::paths;
use super::state::{AnnotationMessage, AnnotationState};
use super::tool::{TOOL_REGISTRY, ToolCapabilities, ToolDescriptor, ToolId};

const RAIL_WIDTH: f32 = 44.0;
const RAIL_PAD_X: f32 = 6.0;
const RAIL_PAD_Y: f32 = 7.0;
const TOOL_BUTTON_SIZE: f32 = 32.0;
const POPOVER_WIDTH: f32 = 220.0;
const POPOVER_GAP: f32 = 10.0;
const SHADOW_CLEARANCE: f32 = 28.0;

/// Mounts the transparent native-IME multiline text editor directly over the
/// page at the active text/bubble annotation's exact coordinates.
pub fn text_editor_overlay<'a>(app: &'a App, size: Size) -> Option<Element<'a, Message>> {
    if app.immersive || app.presenting() || app.tab.view_mode != ViewMode::Reader {
        return None;
    }
    let edit = app.tab.annotation.active_text_edit()?;
    let (pos, area_size, font_px) = app.annotation_text_overlay_layout(size)?;
    let lang = app.language;
    let is_bubble = matches!(edit.target, TextEditTarget::Bubble { .. });
    let is_margin_note = matches!(edit.target, TextEditTarget::MarginNote { .. });
    let palette = app.palette;
    let font_px = font_px.clamp(8.0, 72.0);
    let pad = if is_bubble || is_margin_note {
        0.0
    } else {
        2.0
    };

    const PLACEHOLDER_ALPHA: f32 = 0.45;
    let (text_color, placeholder_color, border) = if is_bubble {
        let bp = BubblePalette::from_style(edit.style);
        (
            bp.text,
            Color {
                a: PLACEHOLDER_ALPHA,
                ..bp.text
            },
            Border::default(),
        )
    } else if is_margin_note {
        let dark_ink = Color::from_rgba(0.14, 0.15, 0.17, 1.0);
        (
            dark_ink,
            Color {
                a: PLACEHOLDER_ALPHA,
                ..dark_ink
            },
            Border::default(),
        )
    } else {
        (
            rgba_with_opacity(edit.style.color, edit.style.opacity),
            Color {
                a: PLACEHOLDER_ALPHA,
                ..palette.muted
            },
            Border {
                color: theme::SYSTEM_BLUE_LIGHT,
                width: 1.0,
                radius: border::radius(2.0),
            },
        )
    };

    let raw_text = edit.content.text();
    let edit_line_h = if is_bubble || is_margin_note {
        1.4
    } else {
        edit.style.line_height.max(1.0)
    };
    let (editor_width, editor_height_px, wrapping) = match area_size {
        Some(box_size) => {
            let max_avail_w = (size.width - pos.x - 12.0).max(120.0);
            // Guarantee enough width when double-clicking short rendered LaTeX/Markdown
            // (e.g. `$\sqrt{2}$`) whose source is wider than its rendered glyph box.
            let min_edit_w = if is_bubble || is_margin_note {
                font_px * 3.0
            } else {
                (font_px * 8.0).min(max_avail_w)
            };
            let w = box_size.width.max(min_edit_w).min(max_avail_w);
            let wrap_mode = if is_bubble && matches!(edit.kind, super::model::TextKind::Point) {
                text::Wrapping::None
            } else {
                text::Wrapping::WordOrGlyph
            };
            let raw_measured = measure_plain_text_px_with_font(
                &raw_text,
                font_px,
                if matches!(wrap_mode, text::Wrapping::None) {
                    f32::INFINITY
                } else {
                    w
                },
                edit_line_h,
                edit_line_h,
                edit.style.font_family,
            );
            let h = box_size
                .height
                .max(raw_measured.height + font_px * 0.65)
                .max(font_px * edit_line_h + 4.0);
            (w + pad * 2.0, h + pad * 2.0, wrap_mode)
        }
        None => {
            // Measure RAW source text (never folded Markdown/LaTeX!) so editing
            // `$\sqrt{2} $` or Markdown always shows the full source cleanly,
            // and automatically wraps once reaching the viewport's right margin.
            let max_w = (size.width - pos.x - 16.0).max(120.0);
            let single_line = measure_plain_text_px_with_font(
                &raw_text,
                font_px,
                f32::INFINITY,
                edit_line_h,
                edit_line_h,
                edit.style.font_family,
            );
            let needs_wrap = single_line.width + font_px * 2.0 > max_w;
            let inner_w = if needs_wrap {
                max_w
            } else {
                (single_line.width + font_px * 2.2).clamp(120.0, max_w)
            };
            let wrapped = if needs_wrap {
                measure_plain_text_px_with_font(
                    &raw_text,
                    font_px,
                    inner_w,
                    edit_line_h,
                    edit_line_h,
                    edit.style.font_family,
                )
            } else {
                single_line
            };
            let inner_h = (wrapped.height + font_px * 0.55).max(font_px * edit_line_h + 4.0);
            (
                inner_w + pad * 2.0,
                inner_h + pad * 2.0,
                if needs_wrap {
                    text::Wrapping::WordOrGlyph
                } else {
                    text::Wrapping::None
                },
            )
        }
    };
    let editor_height = Length::Fixed(editor_height_px);

    let left = (pos.x - pad).clamp(4.0, (size.width - editor_width - 4.0).max(4.0));
    let top = (pos.y - pad).clamp(4.0, (size.height - font_px * 1.5 - 8.0).max(4.0));
    let placeholder = if is_margin_note {
        lang.pick(
            "输入批注内容（Ctrl+Enter 确认）",
            "Type margin note (Ctrl+Enter to finish)",
        )
    } else if is_bubble {
        lang.pick(
            "输入批注内容（[标签]  [[重点]]）",
            "Type note ([tag]  [[bold]])",
        )
    } else if area_size.is_some() {
        lang.pick(
            "输入区域文字（Ctrl+Enter 确认）",
            "Type area text (Ctrl+Enter to finish)",
        )
    } else {
        lang.pick(
            "输入文字（Enter 换行，Ctrl+Enter 确认）",
            "Type text (Enter newline, Ctrl+Enter finish)",
        )
    };
    let line_height = if is_bubble || is_margin_note {
        1.4
    } else {
        edit.style.line_height.max(1.0)
    };

    let field = text_editor(&edit.content)
        .id(AnnotationState::TEXT_FIELD)
        .placeholder(placeholder)
        .on_action(|action| Message::Annotation(AnnotationMessage::TextEditAction(action)))
        .key_binding(|key_press| {
            if key_press.modifiers.command()
                && matches!(
                    key_press.key.as_ref(),
                    keyboard::Key::Named(keyboard::key::Named::Enter)
                )
            {
                return Some(text_editor::Binding::Custom(Message::Annotation(
                    AnnotationMessage::TextEditSubmit,
                )));
            }
            text_editor::Binding::from_key_press(key_press)
        })
        .size(font_px)
        .line_height(text::LineHeight::Relative(line_height))
        .font(edit.style.font_family.to_iced_font())
        .wrapping(wrapping)
        .padding(pad)
        .width(editor_width)
        .height(editor_height)
        .style(move |_, _| text_editor::Style {
            background: Color::TRANSPARENT.into(),
            border,
            placeholder: placeholder_color,
            value: text_color,
            selection: palette.selection,
        });

    let wrapped =
        mouse_area(field).on_press(Message::Annotation(AnnotationMessage::SurfaceCaptured));

    let editor_layer = container(wrapped)
        .width(Fill)
        .height(Fill)
        .align_x(iced::Left)
        .align_y(iced::Top)
        .padding(Padding {
            top,
            left,
            right: 0.0,
            bottom: 0.0,
        });

    const BAR_W: f32 = 248.0;
    const BAR_H: f32 = 34.0;
    const BAR_GAP: f32 = 8.0;
    let bar_left = left.clamp(8.0, (size.width - BAR_W - 8.0).max(8.0));
    let bar_top = if top >= BAR_H + BAR_GAP + 52.0 {
        top - BAR_H - BAR_GAP
    } else {
        (top + editor_height_px + BAR_GAP).min((size.height - BAR_H - 8.0).max(8.0))
    };

    let format_bar = inline_text_format_bar(palette, lang, edit.style.font_family, edit.style.font_size);
    let bar_layer = container(format_bar)
        .width(Fill)
        .height(Fill)
        .align_x(iced::Left)
        .align_y(iced::Top)
        .padding(Padding {
            top: bar_top,
            left: bar_left,
            right: 0.0,
            bottom: 0.0,
        });

    Some(stack![editor_layer, bar_layer].width(Fill).height(Fill).into())
}

fn inline_text_format_bar<'a>(
    palette: Palette,
    lang: crate::i18n::Language,
    current_font: FontChoice,
    current_size: f32,
) -> Element<'a, Message> {
    let font_picker = pick_list(available_font_choices(), Some(current_font), |family| {
        Message::Annotation(AnnotationMessage::SetFontFamily(family))
    })
    .text_size(11.5)
    .padding([3, 7])
    .width(126.0)
    .style(move |_, status| theme::pick_list(palette, status))
    .menu_style(move |_| theme::pick_list_menu(palette));

    let dec_btn = button(text("−").size(12).color(palette.text))
        .padding([2, 6])
        .on_press(Message::Annotation(AnnotationMessage::SetFontSize(
            (current_size - 1.0).max(9.0),
        )))
        .style(move |_, status| theme::ghost_button(palette, status, false));

    let size_label = text(format!("{:.0}", current_size))
        .size(11.5)
        .color(palette.muted);

    let inc_btn = button(text("+").size(12).color(palette.text))
        .padding([2, 6])
        .on_press(Message::Annotation(AnnotationMessage::SetFontSize(
            (current_size + 1.0).min(72.0),
        )))
        .style(move |_, status| theme::ghost_button(palette, status, false));

    let done_btn = button(
        text(lang.pick("完成", "Done"))
            .size(11.5)
            .color(palette.on_accent),
    )
    .padding([3, 8])
    .on_press(Message::Annotation(AnnotationMessage::TextEditSubmit))
    .style(move |_, status| theme::primary_button(palette, status));

    let bar = container(
        row![font_picker, dec_btn, size_label, inc_btn, done_btn]
            .spacing(4)
            .align_y(Center),
    )
    .padding([4, 6])
    .style(move |_| theme::solid_capsule(palette));

    mouse_area(bar)
        .on_press(Message::Annotation(AnnotationMessage::SurfaceCaptured))
        .into()
}

/// Renders the right-hand vertical annotation rail and (when applicable) its
/// adjacent compact property popover.
pub fn view<'a>(
    app: &'a App,
    size: Size,
    top_layout: theme::TopChromeLayout,
) -> Option<Element<'a, Message>> {
    let progress = app.motion.annotation.value.clamp(0.0, 1.0);
    if app.immersive
        || app.presenting()
        || app.tab.view_mode != ViewMode::Reader
        || app.tab.viewer.document().is_none()
        || (!app.tab.annotation.mode_open && progress <= 0.001)
    {
        return None;
    }

    let edge = theme::edge_for(app.chrome_style, size.width);
    let right_inset =
        app.reader_insets_at(size.width).right + crate::ui::viewer::FIT_WIDTH_RIGHT_INSET;
    let popover_open =
        !app.tab.annotation.properties_collapsed && app.tab.annotation.active_tool_has_properties();
    let popover_progress = app.motion.annotation_popover.value.clamp(0.0, 1.0);
    let render_popover = (popover_open || popover_progress > 0.001)
        && app.tab.annotation.popover_display_descriptor().is_some();
    let cluster_width = if render_popover {
        POPOVER_WIDTH + POPOVER_GAP + RAIL_WIDTH
    } else {
        RAIL_WIDTH
    };
    let offset_x = (1.0 - progress) * (cluster_width + right_inset + SHADOW_CLEARANCE);

    // Keep a fixed 2-slot row (`[popover_slot, tool_rail]`) so toggling the
    // property popover never shifts `tool_rail`'s widget tree index or resets
    // its state. The popover slides out of / tucks behind `tool_rail`'s left edge
    // inside a clipped sleeve so it disappears cleanly into the rail.
    let popover_slot: Element<'a, Message> = if render_popover {
        let travel = POPOVER_WIDTH + POPOVER_GAP + SHADOW_CLEARANCE;
        let popover_offset_x = (1.0 - popover_progress) * travel;
        let card = container(property_popover(app)).padding(Padding {
            top: SHADOW_CLEARANCE,
            right: POPOVER_GAP,
            bottom: SHADOW_CLEARANCE,
            left: SHADOW_CLEARANCE,
        });
        crate::ui::surface::slide_clipped(Vector::new(popover_offset_x, 0.0), card)
    } else {
        space().width(0).height(0).into()
    };
    let cluster = row![popover_slot, tool_rail(app)].align_y(Center);

    let translated = crate::ui::surface::slide(Vector::new(offset_x, 0.0), cluster);

    let overlay = container(translated)
        .width(Fill)
        .height(Fill)
        .align_x(iced::Right)
        .align_y(Center)
        .padding(Padding {
            top: top_layout.content_top,
            right: right_inset,
            bottom: edge,
            left: edge,
        });

    Some(overlay.into())
}

fn tool_rail<'a>(app: &'a App) -> Element<'a, Message> {
    let palette = app.palette;
    let lang = app.language;
    let active_tool = app.tab.annotation.active_tool;

    let mut items = column![].spacing(3).align_x(Center);
    let mut previous_group = None;

    for descriptor in TOOL_REGISTRY
        .iter()
        .filter(|descriptor| descriptor.id != ToolId::Hand)
    {
        if previous_group.is_some_and(|group| group != descriptor.group) {
            items = items.push(rail_divider(palette));
        }
        previous_group = Some(descriptor.group);

        items = items.push(rail_tool_button(
            palette,
            lang,
            descriptor,
            descriptor.is_ready() && active_tool == descriptor.id,
        ));
    }

    items = items.push(rail_divider(palette));
    items = items.push(visibility_button(app));

    let capsule =
        crate::ui::surface::glass(crate::ui::surface::SurfaceKind::Capsule, palette, items)
            .width(RAIL_WIDTH)
            .padding([RAIL_PAD_Y, RAIL_PAD_X])
            .align_x(Center);

    mouse_area(capsule)
        .on_press(Message::Annotation(AnnotationMessage::SurfaceCaptured))
        .into()
}

fn rail_tool_button<'a>(
    palette: Palette,
    lang: crate::i18n::Language,
    descriptor: &'static ToolDescriptor,
    active: bool,
) -> Element<'a, Message> {
    let ready = descriptor.is_ready();
    let icon_color = if !ready {
        palette.faint
    } else if active {
        palette.on_accent
    } else {
        palette.muted
    };

    let message = ready.then_some(Message::Annotation(AnnotationMessage::RailToolClicked(
        descriptor.id,
    )));

    let label = if ready {
        match descriptor.shortcut {
            Some(key) => format!("{}  {}", descriptor.label(lang), key.to_ascii_uppercase()),
            None => descriptor.label(lang).to_string(),
        }
    } else {
        format!(
            "{} · {}",
            descriptor.label(lang),
            lang.pick("即将推出", "Coming soon")
        )
    };

    let btn = crate::ui::tactile::press_bounce(
        button(container(descriptor.icon.view(16.0, icon_color)).center(TOOL_BUTTON_SIZE))
            .padding(0)
            .on_press_maybe(message)
            .style(move |_, status| theme::ghost_button(palette, status, active)),
    );

    crate::ui::tip(palette, btn, label, tooltip::Position::Left)
}

fn visibility_button<'a>(app: &'a App) -> Element<'a, Message> {
    let palette = app.palette;
    let lang = app.language;
    let visible = app.tab.annotation.visible;
    let icon = if visible { Icon::Eye } else { Icon::EyeOff };
    let icon_color = if visible {
        palette.text
    } else {
        palette.danger
    };
    let label = if visible {
        lang.pick(
            "隐藏标注（同步影响放映与打印）",
            "Hide annotations (applies to presentation & print)",
        )
    } else {
        lang.pick(
            "显示标注（当前已隐藏）",
            "Show annotations (currently hidden)",
        )
    };

    let btn = crate::ui::tactile::press_bounce(
        button(container(icon.view(16.0, icon_color)).center(TOOL_BUTTON_SIZE))
            .padding(0)
            .on_press(Message::Annotation(AnnotationMessage::ToggleVisible))
            .style(move |_, status| theme::ghost_button(palette, status, false)),
    );

    crate::ui::tip(palette, btn, label, tooltip::Position::Left)
}

fn property_popover<'a>(app: &'a App) -> Element<'a, Message> {
    let palette = app.palette;
    let lang = app.language;
    let Some(descriptor) = app.tab.annotation.popover_display_descriptor() else {
        return space().width(0).height(0).into();
    };
    let capabilities: ToolCapabilities = descriptor.capabilities;
    let style = app.tab.annotation.active_style();

    let preview_swatch = container(space().width(10).height(10)).style(move |_| {
        let mut color = rgba_to_color(style.color);
        color.a = style.opacity;
        let ring = theme::swatch_ring(palette);
        container::Style {
            background: Some(color.into()),
            border: Border {
                color: ring,
                width: 0.75,
                radius: border::radius(5.0),
            },
            ..container::Style::default()
        }
    });

    let can_delete = app.tab.annotation.selected().is_some();
    let del_color = if can_delete {
        palette.danger
    } else {
        palette.faint
    };
    let del_btn = crate::ui::tactile::press_bounce(
        button(container(Icon::Delete.view(13.0, del_color)).center(22.0))
            .padding(0)
            .on_press_maybe(
                can_delete.then_some(Message::Annotation(AnnotationMessage::DeleteSelected)),
            )
            .style(move |_, status| theme::ghost_button(palette, status, false)),
    );

    let delete_control: Element<'_, Message> = if can_delete {
        crate::ui::tip(
            palette,
            del_btn,
            lang.pick("删除标注  Delete", "Delete annotation  Delete"),
            tooltip::Position::Top,
        )
    } else {
        del_btn
    };

    let header = row![
        text(descriptor.label(lang))
            .size(theme::TEXT_SMALL)
            .font(crate::ui::strong())
            .color(palette.text),
        space().width(Fill),
        preview_swatch,
        delete_control,
    ]
    .spacing(6)
    .align_y(Center);

    let mut content = column![header].spacing(10).width(Fill);

    if capabilities.rect_border {
        content = content.push(rect_border_picker(palette, lang, style.rect_border));
    }

    if capabilities.color {
        content = content.push(color::swatch_picker(
            palette,
            lang,
            style.color,
            &app.tab.annotation.color_palette,
            ColorTarget::Stroke,
        ));
    }

    if let Some((min, max)) = capabilities.stroke_width {
        let effective_min = if capabilities.fill && style.fill_enabled {
            0.0
        } else {
            min
        };
        let step = if max - effective_min > 20.0 { 1.0 } else { 0.5 };
        let value_text = if (style.stroke_width - style.stroke_width.round()).abs() < 0.05 {
            format!("{:.0} px", style.stroke_width)
        } else {
            format!("{:.1} px", style.stroke_width)
        };
        content = content.push(property_slider(
            palette,
            lang.pick("粗细", "Stroke"),
            value_text,
            effective_min..=max,
            style.stroke_width.clamp(effective_min, max),
            step,
            |v| Message::Annotation(AnnotationMessage::SetStrokeWidth(v)),
        ));
    }

    if capabilities.stroke_pattern {
        content = content.push(stroke_pattern_picker(palette, lang, style.stroke_pattern));
        if style.stroke_pattern != StrokePattern::Solid {
            let density_text = format!("{:.1}×", style.dash_scale);
            content = content.push(property_slider(
                palette,
                lang.pick("虚线疏密", "Dash spacing"),
                density_text,
                0.5..=2.5,
                style.dash_scale.clamp(0.5, 2.5),
                0.1,
                |v| Message::Annotation(AnnotationMessage::SetDashScale(v)),
            ));
        }
    }

    if capabilities.endpoints {
        content = content.push(arrow_endpoints_picker(
            palette,
            lang,
            style.start_cap,
            style.end_cap,
        ));
    }

    if let Some((min, max)) = capabilities.corner_radius
        && style.rect_border == RectBorderStyle::Normal
    {
        let value_text = format!("{:.0} px", style.corner_radius);
        content = content.push(property_slider(
            palette,
            lang.pick("圆角", "Radius"),
            value_text,
            min..=max,
            style.corner_radius,
            1.0,
            |v| Message::Annotation(AnnotationMessage::SetCornerRadius(v)),
        ));
    }

    if let Some((min, max)) = capabilities.font_size {
        let font_picker = column![
            text(lang.pick("字体", "Font"))
                .size(11)
                .color(palette.muted),
            pick_list(available_font_choices(), Some(style.font_family), |family| {
                Message::Annotation(AnnotationMessage::SetFontFamily(family))
            })
            .text_size(12)
            .padding([4, 8])
            .width(Fill)
            .style(move |_, status| theme::pick_list(palette, status))
            .menu_style(move |_| theme::pick_list_menu(palette)),
        ]
        .spacing(4)
        .width(Fill);
        content = content.push(font_picker);

        let value_text = format!("{:.0} pt", style.font_size);
        content = content.push(property_slider(
            palette,
            lang.pick("字号", "Font size"),
            value_text,
            min..=max,
            style.font_size,
            1.0,
            |v| Message::Annotation(AnnotationMessage::SetFontSize(v)),
        ));
    }

    if capabilities.opacity {
        let percent = format!("{:.0}%", style.opacity * 100.0);
        content = content.push(property_slider(
            palette,
            lang.pick("不透明度", "Opacity"),
            percent,
            0.1..=1.0,
            style.opacity,
            0.02,
            |v| Message::Annotation(AnnotationMessage::SetOpacity(v)),
        ));
    }

    if capabilities.fill {
        let fill_header = row![
            text(lang.pick("填充", "Fill"))
                .size(11)
                .color(palette.muted),
            space().width(Fill),
            crate::ui::tactile::spring_toggle(style.fill_enabled, 16.0, palette, |enabled| {
                Message::Annotation(AnnotationMessage::ToggleFill(enabled))
            },),
        ]
        .align_y(Center);

        content = content.push(fill_header);

        if style.fill_enabled {
            content = content.push(color::swatch_picker(
                palette,
                lang,
                style.fill_color,
                &app.tab.annotation.color_palette,
                ColorTarget::Fill,
            ));
        }
    }

    if descriptor.id == ToolId::Bubble {
        content = content.push(
            text(lang.pick(
                "[标签] 柔和胶囊 · [[重点]] 反色",
                "[tag] soft pill · [[bold]] solid",
            ))
            .size(10.5)
            .color(palette.faint),
        );
    }

    if let Some((layer_pos, total_layers)) = app.tab.annotation.selected_layer_info()
        && total_layers > 1
    {
        content = content.push(layer_order_bar(palette, lang, layer_pos, total_layers));
    }

    let card = crate::ui::surface::glass(crate::ui::surface::SurfaceKind::Card, palette, content)
        .width(POPOVER_WIDTH)
        .padding([12, 14]);

    mouse_area(card)
        .on_press(Message::Annotation(AnnotationMessage::SurfaceCaptured))
        .into()
}

fn property_slider<'a>(
    palette: Palette,
    label: &'a str,
    value_label: String,
    range: std::ops::RangeInclusive<f32>,
    value: f32,
    step: f32,
    on_change: impl Fn(f32) -> Message + 'a,
) -> Element<'a, Message> {
    let header = row![
        text(label).size(11).color(palette.muted),
        space().width(Fill),
        text(value_label).size(11).color(palette.text),
    ]
    .align_y(Center);

    let control = slider(range, value, on_change)
        .step(step)
        .width(Fill)
        .height(18)
        .style(move |_, status| theme::slider(palette, status));

    column![header, control].spacing(3).into()
}

fn rail_divider(palette: Palette) -> Element<'static, Message> {
    container(
        container(space().width(22).height(1)).style(move |_| theme::toolbar_divider(palette)),
    )
    .padding([3, 0])
    .into()
}

fn rect_border_picker(
    palette: Palette,
    lang: crate::i18n::Language,
    current: RectBorderStyle,
) -> Element<'static, Message> {
    let seg_btn = |label: &'static str, style_opt: RectBorderStyle| {
        let active = current == style_opt;
        let color = if active {
            palette.on_accent
        } else {
            palette.muted
        };
        button(
            container(text(label).size(11.5).color(color))
                .width(Fill)
                .center_y(24.0)
                .align_x(Center),
        )
        .width(Fill)
        .height(24.0)
        .padding(0)
        .on_press(Message::Annotation(AnnotationMessage::SetRectBorder(
            style_opt,
        )))
        .style(move |_, status| theme::ghost_button(palette, status, active))
    };

    container(
        row![
            seg_btn(lang.pick("矩形框", "Rectangle"), RectBorderStyle::Normal),
            seg_btn(lang.pick("波浪框", "Wavy"), RectBorderStyle::Wavy),
        ]
        .spacing(4)
        .width(Fill),
    )
    .padding(3)
    .width(Fill)
    .style(move |_| container::Style {
        background: Some(palette.raised.into()),
        border: border::rounded(8.0),
        ..container::Style::default()
    })
    .into()
}

fn stroke_pattern_picker(
    palette: Palette,
    lang: crate::i18n::Language,
    current: StrokePattern,
) -> Element<'static, Message> {
    let mut buttons = row![].spacing(3).width(Fill);
    for pattern in StrokePattern::ALL {
        let active = current == pattern;
        let tip = match pattern {
            StrokePattern::Solid => lang.pick("实线", "Solid"),
            StrokePattern::Dashed => lang.pick("虚线", "Dashed"),
            StrokePattern::LongDash => lang.pick("长虚线", "Long dash"),
            StrokePattern::Dotted => lang.pick("点线", "Dotted"),
            StrokePattern::DashDot => lang.pick("点划线", "Dash-dot"),
        };
        let fg = if active {
            palette.on_accent
        } else {
            palette.text
        };
        let btn = button(
            canvas::Canvas::new(PatternSwatch { pattern, color: fg })
                .width(Fill)
                .height(16),
        )
        .width(Fill)
        .height(24)
        .padding([3, 4])
        .on_press(Message::Annotation(AnnotationMessage::SetStrokePattern(
            pattern,
        )))
        .style(move |_, status| theme::ghost_button(palette, status, active));
        buttons = buttons.push(crate::ui::tip(palette, btn, tip, tooltip::Position::Top));
    }

    column![
        text(lang.pick("线型", "Line style"))
            .size(11)
            .color(palette.muted),
        buttons,
    ]
    .spacing(4)
    .width(Fill)
    .into()
}

fn arrow_endpoints_picker(
    palette: Palette,
    lang: crate::i18n::Language,
    start_cap: EndpointStyle,
    end_cap: EndpointStyle,
) -> Element<'static, Message> {
    let cap_row = |label: &'static str, current: EndpointStyle, is_end: bool| {
        let mut dots = row![].spacing(2).width(Fill);
        for cap in EndpointStyle::ALL {
            let active = current == cap;
            let fg = if active {
                palette.on_accent
            } else {
                palette.text
            };
            let tip = match cap {
                EndpointStyle::None => lang.pick("无", "None"),
                EndpointStyle::Triangle => lang.pick("实心三角", "Triangle"),
                EndpointStyle::Stealth => lang.pick("燕尾箭头", "Stealth"),
                EndpointStyle::OpenArrow => lang.pick("开放箭头", "Open arrow"),
                EndpointStyle::Circle => lang.pick("圆点", "Circle"),
                EndpointStyle::Diamond => lang.pick("菱形", "Diamond"),
                EndpointStyle::Bar => lang.pick("短杠", "Bar"),
            };
            let msg = if is_end {
                AnnotationMessage::SetEndCap(cap)
            } else {
                AnnotationMessage::SetStartCap(cap)
            };
            let btn = button(
                canvas::Canvas::new(CapSwatch {
                    cap,
                    is_end,
                    color: fg,
                })
                .width(Fill)
                .height(14),
            )
            .width(Fill)
            .height(22)
            .padding([3, 2])
            .on_press(Message::Annotation(msg))
            .style(move |_, status| theme::ghost_button(palette, status, active));
            dots = dots.push(crate::ui::tip(palette, btn, tip, tooltip::Position::Top));
        }
        column![text(label).size(10.5).color(palette.faint), dots]
            .spacing(3)
            .width(Fill)
    };

    let swap_btn = crate::ui::tip(
        palette,
        button(text("⇄").size(12).color(palette.muted))
            .padding([1, 6])
            .on_press(Message::Annotation(AnnotationMessage::SwapArrowCaps))
            .style(move |_, status| theme::ghost_button(palette, status, false)),
        lang.pick("互换首尾样式", "Swap start & end"),
        tooltip::Position::Top,
    );

    column![
        row![
            text(lang.pick("首尾样式", "Endpoints"))
                .size(11)
                .color(palette.muted),
            space().width(Fill),
            swap_btn,
        ]
        .align_y(Center),
        cap_row(lang.pick("起点", "Start"), start_cap, false),
        cap_row(lang.pick("终点", "End"), end_cap, true),
    ]
    .spacing(5)
    .width(Fill)
    .into()
}

fn layer_order_bar(
    palette: Palette,
    lang: crate::i18n::Language,
    pos: usize,
    total: usize,
) -> Element<'static, Message> {
    let can_up = pos < total;
    let can_down = pos > 1;
    let layer_btn = |label: &'static str, tip: &'static str, action: LayerAction, enabled: bool| {
        let color = if enabled { palette.text } else { palette.faint };
        let btn =
            button(
                container(text(label).size(11).color(color))
                    .width(Fill)
                    .center_y(22.0)
                    .align_x(Center),
            )
            .width(Fill)
            .height(22)
            .padding(0)
            .on_press_maybe(enabled.then_some(Message::Annotation(
                AnnotationMessage::ReorderSelected(action),
            )))
            .style(move |_, status| theme::ghost_button(palette, status, false));
        crate::ui::tip(palette, btn, tip, tooltip::Position::Top)
    };

    column![
        row![
            Icon::Layers.view(12.0, palette.muted),
            text(lang.pick("图层", "Layer"))
                .size(11)
                .color(palette.muted),
            space().width(Fill),
            text(format!("{pos}/{total}")).size(11).color(palette.faint),
        ]
        .spacing(4)
        .align_y(Center),
        row![
            layer_btn(
                lang.pick("置顶", "Top"),
                lang.pick("置于顶层  Ctrl+Alt+]", "Bring to Front  Ctrl+Alt+]"),
                LayerAction::BringToFront,
                can_up,
            ),
            layer_btn(
                lang.pick("上移", "Up"),
                lang.pick("上移一层  Ctrl+]", "Bring Forward  Ctrl+]"),
                LayerAction::BringForward,
                can_up,
            ),
            layer_btn(
                lang.pick("下移", "Down"),
                lang.pick("下移一层  Ctrl+[", "Send Backward  Ctrl+["),
                LayerAction::SendBackward,
                can_down,
            ),
            layer_btn(
                lang.pick("置底", "Bot"),
                lang.pick("置于底层  Ctrl+Alt+[", "Send to Back  Ctrl+Alt+["),
                LayerAction::SendToBack,
                can_down,
            ),
        ]
        .spacing(3)
        .width(Fill),
    ]
    .spacing(4)
    .width(Fill)
    .into()
}

struct PatternSwatch {
    pattern: StrokePattern,
    color: Color,
}

impl canvas::Program<Message> for PatternSwatch {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let y = bounds.height * 0.5;
        let path = Path::line(Point::new(2.0, y), Point::new(bounds.width - 2.0, y));
        let dash = paths::dash_segments(self.pattern, 1.8, 0.85);
        let cap = if self.pattern == StrokePattern::Dotted {
            LineCap::Round
        } else {
            LineCap::Butt
        };
        let mut stroke = Stroke::default()
            .with_width(1.8)
            .with_color(self.color)
            .with_line_cap(cap);
        if let Some(segments) = dash.as_deref() {
            stroke.line_dash = LineDash {
                segments,
                offset: 0,
            };
        }
        frame.stroke(&path, stroke);
        vec![frame.into_geometry()]
    }
}

struct CapSwatch {
    cap: EndpointStyle,
    is_end: bool,
    color: Color,
}

impl canvas::Program<Message> for CapSwatch {
    type State = ();

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        let y = bounds.height * 0.5;
        let x0 = 2.5_f32;
        let x1 = (bounds.width - 2.5).max(x0 + 2.0);
        let head_len = 7.5_f32.min((x1 - x0) * 0.65);

        let (tip, dir_x, shaft_a, shaft_b) = if self.is_end {
            let trim = paths::endpoint_cap_metrics(self.cap, 1.5, 0.6, x1 - x0)
                .map_or(0.0, |m| m.shaft_trim.min((x1 - x0) * 0.55));
            (
                Point::new(x1, y),
                1.0_f32,
                Point::new(x0, y),
                Point::new(x1 - trim, y),
            )
        } else {
            let trim = paths::endpoint_cap_metrics(self.cap, 1.5, 0.6, x1 - x0)
                .map_or(0.0, |m| m.shaft_trim.min((x1 - x0) * 0.55));
            (
                Point::new(x0, y),
                -1.0_f32,
                Point::new(x0 + trim, y),
                Point::new(x1, y),
            )
        };

        frame.stroke(
            &Path::line(shaft_a, shaft_b),
            Stroke::default()
                .with_width(1.5)
                .with_color(self.color)
                .with_line_cap(LineCap::Round),
        );

        if self.cap != EndpointStyle::None {
            let cap_path = paths::canvas_path(|sink| {
                paths::emit_endpoint_cap(sink, tip, dir_x, 0.0, self.cap, head_len);
            });
            match self.cap {
                EndpointStyle::OpenArrow | EndpointStyle::Bar => {
                    frame.stroke(
                        &cap_path,
                        Stroke::default()
                            .with_width(1.5)
                            .with_color(self.color)
                            .with_line_cap(LineCap::Round)
                            .with_line_join(LineJoin::Round),
                    );
                }
                _ => frame.fill(&cap_path, self.color),
            }
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;

    use iced::Size;

    use crate::annotation::state::AnnotationMessage;
    use crate::annotation::tool::ToolId;
    use crate::app::{App, Message, Options, ViewMode};
    use crate::engine::{DocInfo, PageSize};
    use crate::i18n::Language;
    use crate::motion::Spring;
    use crate::ui::theme::{ChromeStyle, Palette};

    fn app_with_doc(chrome: ChromeStyle, palette: Palette) -> App {
        let (mut app, _) = App::boot(Options {
            chrome: Some(chrome),
            ..Options::default()
        });
        app.palette = Palette { chrome, ..palette };
        app.language = Language::Zh;
        let doc = Arc::new(DocInfo {
            id: 1,
            path: PathBuf::from("sample.pdf"),
            title: String::new(),
            pages: vec![
                PageSize {
                    width: 612.0,
                    height: 792.0,
                };
                2
            ],
            outline: Vec::new(),
        });
        app.tab.order.reset(2);
        app.tab.viewer_order.reset(2);
        app.sidebar.set_document(&doc);
        app.tab.viewer.set_document(doc);
        app
    }

    #[test]
    fn context_popover_appears_only_when_active_tool_has_properties() {
        let window = Size::new(1360.0, 870.0);
        for chrome in [ChromeStyle::Windows, ChromeStyle::MacOs] {
            for palette in [Palette::DARK, Palette::LIGHT] {
                let mut app = app_with_doc(chrome, palette);

                // Toggle annotation mode on (default tool is Select -> no popover).
                let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
                app.motion.annotation = Spring::new(1.0);
                assert!(app.tab.annotation.mode_open);

                {
                    let mut ui = iced_test::Simulator::with_size(
                        iced::Settings {
                            default_font: crate::ui::font(),
                            ..iced::Settings::default()
                        },
                        window,
                        app.view(),
                    );
                    assert!(ui.find("文本高亮").is_err());
                    assert!(ui.find("不透明度").is_err());
                }

                // Switch to Highlight -> compact popover appears with Color & Opacity (no Stroke/Fill).
                let _ = app.update(Message::Annotation(AnnotationMessage::SelectTool(
                    ToolId::Highlight,
                )));
                {
                    let mut ui = iced_test::Simulator::with_size(
                        iced::Settings {
                            default_font: crate::ui::font(),
                            ..iced::Settings::default()
                        },
                        window,
                        app.view(),
                    );
                    assert!(ui.find("高亮").is_ok());
                    assert!(ui.find("粗细").is_ok());
                    assert!(ui.find("不透明度").is_ok());
                    assert!(ui.find("填充").is_err());
                }

                // Switch to Rect -> Fill toggle appears automatically from ToolCapabilities.
                let _ = app.update(Message::Annotation(AnnotationMessage::SelectTool(
                    ToolId::Rect,
                )));
                {
                    let mut ui = iced_test::Simulator::with_size(
                        iced::Settings {
                            default_font: crate::ui::font(),
                            ..iced::Settings::default()
                        },
                        window,
                        app.view(),
                    );
                    assert!(ui.find("矩形").is_ok());
                    assert!(ui.find("填充").is_ok());
                }
            }
        }
    }

    #[test]
    fn annotation_overlay_hides_in_immersive_and_organizer_modes() {
        let window = Size::new(1360.0, 870.0);
        let mut app = app_with_doc(ChromeStyle::Windows, Palette::DARK);
        let _ = app.update(Message::Annotation(AnnotationMessage::ToggleMode));
        let _ = app.update(Message::Annotation(AnnotationMessage::SelectTool(
            ToolId::Rect,
        )));
        app.motion.annotation = Spring::new(1.0);

        // Immersive mode hides the annotation rail and popover.
        app.immersive = true;
        assert!(super::view(&app, window, app.top_chrome_layout_at(window.width)).is_none());

        // Leaving immersive restores it.
        app.immersive = false;
        assert!(super::view(&app, window, app.top_chrome_layout_at(window.width)).is_some());

        // Switching to Organizer suspends annotation mode; returning to Reader restores it.
        let _ = app.update(Message::SetView(ViewMode::Organizer));
        assert!(!app.tab.annotation.mode_open);
        assert!(super::view(&app, window, app.top_chrome_layout_at(window.width)).is_none());

        let _ = app.update(Message::SetView(ViewMode::Reader));
        assert!(app.tab.annotation.mode_open);
    }
}
