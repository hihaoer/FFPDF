//! Floating right-click context menus for PDF text selection and annotations.

use std::path::PathBuf;

use iced::advanced::layout::{self, Layout};
use iced::advanced::renderer;
use iced::advanced::widget::{Operation, Tree, Widget};
use iced::advanced::{Clipboard, Shell};
use iced::widget::canvas::{self, Frame, Geometry, Path, Stroke};
use iced::widget::{button, column, container, mouse_area, row, space, text};
use iced::{
    Border, Center, Color, Element, Event, Fill, Length, Padding, Point, Rectangle, Size, Vector,
    border, mouse,
};

use crate::annotation::geometry::NormPoint;
use crate::annotation::model::{AnnotationId, LayerAction, PageSourceId};
use crate::app::{App, Message};
use crate::ui::tactile;
use crate::ui::theme::{self, Palette};

/// Five curated highlight swatches matching standard PDF reader palettes:
/// Yellow, Sky Blue, Rose Pink, Mint Green, Coral Red.
#[allow(dead_code)]
pub const HIGHLIGHT_SWATCHES: [([f32; 4], &str, &str); 5] = [
    ([0.992, 0.878, 0.278, 1.0], "黄色高亮", "Yellow Highlight"),
    ([0.376, 0.647, 0.980, 1.0], "蓝色高亮", "Blue Highlight"),
    ([0.976, 0.659, 0.831, 1.0], "粉色高亮", "Pink Highlight"),
    ([0.525, 0.937, 0.675, 1.0], "绿色高亮", "Green Highlight"),
    ([0.988, 0.647, 0.647, 1.0], "红色高亮", "Red Highlight"),
];

pub const UNDERLINE_COLOR: [f32; 4] = [0.220, 0.560, 0.940, 1.0];
pub const SQUIGGLY_COLOR: [f32; 4] = [0.910, 0.300, 0.240, 1.0];
pub const STRIKEOUT_COLOR: [f32; 4] = [0.860, 0.240, 0.240, 1.0];

/// Five high-contrast ink swatches tuned for white-paper readability via Screen blending:
/// Crimson Red, Cobalt Blue, Emerald Green, Amber Orange, Vivid Purple.
#[allow(dead_code)]
pub const TEXT_COLOR_SWATCHES: [([f32; 4], &str, &str); 5] = [
    ([0.851, 0.176, 0.125, 1.0], "红色文字", "Red Text"),
    ([0.082, 0.369, 0.937, 1.0], "蓝色文字", "Blue Text"),
    ([0.024, 0.463, 0.278, 1.0], "绿色文字", "Green Text"),
    ([0.851, 0.467, 0.024, 1.0], "橙色文字", "Orange Text"),
    ([0.486, 0.227, 0.929, 1.0], "紫色文字", "Purple Text"),
];

#[derive(Debug, Clone)]
pub enum ContextMenu {
    TextSelection {
        window_at: Point,
        selected_text: String,
        pages: Vec<(PageSourceId, Vec<(NormPoint, NormPoint)>)>,
        anchor_slot: u32,
        anchor_top_pt: Option<f32>,
        has_overlapping_markup: bool,
        has_overlapping_text_color: bool,
    },
    Annotation {
        window_at: Point,
        source: PageSourceId,
        id: AnnotationId,
    },
    StickyNote {
        window_at: Point,
        source: PageSourceId,
        id: AnnotationId,
    },
    InternalLink {
        window_at: Point,
        source: PageSourceId,
        id: AnnotationId,
        quads: Vec<(NormPoint, NormPoint)>,
    },
    SidebarPage {
        window_at: Point,
        anchor_slot: u32,
        slots: Vec<u32>,
        can_delete: bool,
    },
    PageInsert {
        window_at: Point,
        slot: u32,
    },
    OutlineItem {
        window_at: Point,
        index: usize,
    },
    ViewerPage {
        window_at: Point,
    },
    DocumentTitle {
        window_at: Point,
        path: Option<PathBuf>,
        tab_index: Option<usize>,
    },
}

#[derive(Debug, Clone)]
pub enum Action {
    Copy,
    AddNote,
    AddStickyNote,
    AddInternalLink,
    Highlight([f32; 4]),
    ClearHighlight,
    TextColor([f32; 4]),
    ClearTextColor,
    Underline,
    Squiggly,
    Strikeout,
    AddOutline,
    EditStickyNote,
    EditInternalLink,
    ReorderAnnotation(LayerAction),
    DeleteAnnotation,
    ExportPages,
    InsertBlankAt(u32),
    InsertFileAt(u32),
    RotatePages(i8),
    ExpandPages,
    DeletePages,
    RenameOutline(usize),
    DeleteOutline(usize),
    FitWidth,
    FitPage,
    OpenFileLocation(PathBuf),
    CloseFile(Option<usize>),
    Close,
}

pub fn view<'a>(app: &'a App, menu: &'a ContextMenu, window_size: Size) -> Element<'a, Message> {
    let palette = app.palette;
    let lang = app.language;

    let (anchor, card_width, est_height, card): (Point, f32, f32, Element<'a, Message>) = match menu
    {
        ContextMenu::TextSelection {
            window_at,
            has_overlapping_markup,
            has_overlapping_text_color,
            ..
        } => {
            const WIDTH: f32 = 260.0;
            let rule = || {
                container(space().height(1))
                    .width(Fill)
                    .style(move |_| theme::rule(palette))
            };

            let make_swatch_dot = |rgba: [f32; 4], action: Action, tip_text: String| {
                let swatch_color = Color::from_rgb(rgba[0], rgba[1], rgba[2]);
                let ring = Color {
                    a: 0.22,
                    ..palette.text
                };
                let dot = button(space().width(16).height(16))
                    .width(18)
                    .height(18)
                    .padding(0)
                    .on_press(Message::ContextMenuAction(action))
                    .style(move |_, status| {
                        let hovered =
                            matches!(status, button::Status::Hovered | button::Status::Pressed);
                        button::Style {
                            background: Some(swatch_color.into()),
                            border: Border {
                                color: if hovered { palette.accent } else { ring },
                                width: if hovered { 1.6 } else { 1.0 },
                                radius: border::radius(9.0),
                            },
                            ..button::Style::default()
                        }
                    });
                crate::ui::tip(palette, dot, tip_text, iced::widget::tooltip::Position::Top)
            };

            let make_clear_btn = |clear_active: bool, action: Action, tip_label: &'static str| {
                let clear_btn = button(
                    canvas::Canvas::new(ClearSlashIcon {
                        ring: palette.muted,
                        slash: Color::from_rgb(0.88, 0.26, 0.24),
                    })
                    .width(18)
                    .height(18),
                )
                .width(22)
                .height(22)
                .padding(2)
                .on_press(Message::ContextMenuAction(action))
                .style(move |_, status| {
                    let hovered =
                        matches!(status, button::Status::Hovered | button::Status::Pressed);
                    button::Style {
                        background: Some(
                            if hovered {
                                palette.hover
                            } else {
                                Color::TRANSPARENT
                            }
                            .into(),
                        ),
                        border: Border {
                            color: if clear_active || hovered {
                                palette.accent
                            } else {
                                Color::TRANSPARENT
                            },
                            width: if clear_active || hovered { 1.25 } else { 0.0 },
                            radius: border::radius(6.0),
                        },
                        ..button::Style::default()
                    }
                });
                crate::ui::tip(
                    palette,
                    clear_btn,
                    tip_label,
                    iced::widget::tooltip::Position::Top,
                )
            };

            let mut swatch_row = row![
                text(lang.pick("高亮", "Highlight"))
                    .size(theme::TEXT_SMALL)
                    .color(palette.text),
                space().width(Fill),
            ]
            .spacing(6)
            .align_y(Center);

            for (idx, rgba) in app.highlight_colors.iter().copied().enumerate() {
                let tip_text = match lang {
                    crate::i18n::Language::Zh => format!("高亮色 {}", idx + 1),
                    crate::i18n::Language::En => format!("Highlight {}", idx + 1),
                };
                swatch_row =
                    swatch_row.push(make_swatch_dot(rgba, Action::Highlight(rgba), tip_text));
            }
            swatch_row = swatch_row.push(make_clear_btn(
                *has_overlapping_markup,
                Action::ClearHighlight,
                lang.pick("清除高亮", "Clear Highlight"),
            ));
            let highlight_row = container(swatch_row).padding([5, 9]).width(Fill);

            let mut text_color_swatches = row![
                text(lang.pick("文字颜色", "Text Color"))
                    .size(theme::TEXT_SMALL)
                    .color(palette.text),
                space().width(Fill),
            ]
            .spacing(6)
            .align_y(Center);

            for (idx, rgba) in app.text_colors.iter().copied().enumerate() {
                let tip_text = match lang {
                    crate::i18n::Language::Zh => format!("文字颜色 {}", idx + 1),
                    crate::i18n::Language::En => format!("Text Color {}", idx + 1),
                };
                text_color_swatches = text_color_swatches.push(make_swatch_dot(
                    rgba,
                    Action::TextColor(rgba),
                    tip_text,
                ));
            }
            text_color_swatches = text_color_swatches.push(make_clear_btn(
                *has_overlapping_text_color,
                Action::ClearTextColor,
                lang.pick("恢复原文字颜色", "Reset Text Color"),
            ));
            let text_color_row = container(text_color_swatches).padding([5, 9]).width(Fill);

            let items = column![
                row_action(
                    lang.pick("复制", "Copy"),
                    "Ctrl+C",
                    Some(Action::Copy),
                    palette,
                ),
                rule(),
                row_action(
                    lang.pick("增加批注", "Add Note"),
                    "",
                    Some(Action::AddNote),
                    palette,
                ),
                row_action(
                    lang.pick("添加附注", "Add Sticky Note"),
                    "",
                    Some(Action::AddStickyNote),
                    palette,
                ),
                highlight_row,
                text_color_row,
                row_action(
                    lang.pick("下划线", "Underline"),
                    "",
                    Some(Action::Underline),
                    palette,
                ),
                row_action(
                    lang.pick("波浪下划线", "Squiggly"),
                    "",
                    Some(Action::Squiggly),
                    palette,
                ),
                row_action(
                    lang.pick("删除线", "Strikeout"),
                    "",
                    Some(Action::Strikeout),
                    palette,
                ),
                rule(),
                row_action(
                    lang.pick("添加链接跳转…", "Add Link Jump…"),
                    "",
                    Some(Action::AddInternalLink),
                    palette,
                ),
                row_action(
                    lang.pick("添加到书签大纲", "Add Outline Item"),
                    "",
                    Some(Action::AddOutline),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);

            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 358.0, card)
        }
        ContextMenu::StickyNote { window_at, .. } => {
            const WIDTH: f32 = 188.0;
            let items = column![
                row_action(
                    lang.pick("编辑附注", "Edit Sticky Note"),
                    "",
                    Some(Action::EditStickyNote),
                    palette,
                ),
                row_action(
                    lang.pick("删除附注", "Delete Sticky Note"),
                    "",
                    Some(Action::DeleteAnnotation),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 76.0, card)
        }
        ContextMenu::InternalLink { window_at, .. } => {
            const WIDTH: f32 = 204.0;
            let items = column![
                row_action(
                    lang.pick("修改跳转目标…", "Change Link Target…"),
                    "",
                    Some(Action::EditInternalLink),
                    palette,
                ),
                row_action(
                    lang.pick("删除链接", "Delete Link"),
                    "",
                    Some(Action::DeleteAnnotation),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 76.0, card)
        }
        ContextMenu::Annotation { window_at, .. } => {
            const WIDTH: f32 = 212.0;
            let rule = || {
                container(space().height(1))
                    .width(Fill)
                    .style(move |_| theme::rule(palette))
            };
            let items = column![
                row_action(
                    lang.pick("置于顶层", "Bring to Front"),
                    "Ctrl+Alt+]",
                    Some(Action::ReorderAnnotation(LayerAction::BringToFront)),
                    palette,
                ),
                row_action(
                    lang.pick("上移一层", "Bring Forward"),
                    "Ctrl+]",
                    Some(Action::ReorderAnnotation(LayerAction::BringForward)),
                    palette,
                ),
                row_action(
                    lang.pick("下移一层", "Send Backward"),
                    "Ctrl+[",
                    Some(Action::ReorderAnnotation(LayerAction::SendBackward)),
                    palette,
                ),
                row_action(
                    lang.pick("置于底层", "Send to Back"),
                    "Ctrl+Alt+[",
                    Some(Action::ReorderAnnotation(LayerAction::SendToBack)),
                    palette,
                ),
                rule(),
                row_action(
                    lang.pick("删除标注", "Delete Annotation"),
                    "Del",
                    Some(Action::DeleteAnnotation),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 178.0, card)
        }
        ContextMenu::SidebarPage {
            window_at,
            anchor_slot,
            slots,
            can_delete,
        } => {
            const WIDTH: f32 = 224.0;
            let rule = || {
                container(space().height(1))
                    .width(Fill)
                    .style(move |_| theme::rule(palette))
            };
            let count = slots.len();
            let export_label = if count > 1 {
                match lang {
                    crate::i18n::Language::Zh => format!("导出所选 {count} 页…"),
                    crate::i18n::Language::En => format!("Export {count} Selected Pages…"),
                }
            } else {
                lang.pick("导出此页…", "Export Page…").to_string()
            };
            let delete_label = if count > 1 {
                match lang {
                    crate::i18n::Language::Zh => format!("删除所选 {count} 页"),
                    crate::i18n::Language::En => format!("Delete {count} Pages"),
                }
            } else {
                lang.pick("删除此页", "Delete Page").to_string()
            };
            let items = column![
                row_action_owned(export_label, "", Some(Action::ExportPages), palette),
                rule(),
                row_action(
                    lang.pick("在上方插入空白页", "Insert Blank Page Above"),
                    "",
                    Some(Action::InsertBlankAt(*anchor_slot)),
                    palette,
                ),
                row_action(
                    lang.pick("在下方插入空白页", "Insert Blank Page Below"),
                    "",
                    Some(Action::InsertBlankAt(anchor_slot.saturating_add(1))),
                    palette,
                ),
                row_action(
                    lang.pick(
                        "从文件插入（PDF / 图片）…",
                        "Insert from File (PDF / Image)…"
                    ),
                    "",
                    Some(Action::InsertFileAt(anchor_slot.saturating_add(1))),
                    palette,
                ),
                rule(),
                row_action(
                    lang.pick("向左旋转", "Rotate Left"),
                    "",
                    Some(Action::RotatePages(-1)),
                    palette,
                ),
                row_action(
                    lang.pick("向右旋转", "Rotate Right"),
                    "",
                    Some(Action::RotatePages(1)),
                    palette,
                ),
                row_action(
                    lang.pick("页面加宽…", "Widen Pages…"),
                    "",
                    Some(Action::ExpandPages),
                    palette,
                ),
                rule(),
                row_action_owned(
                    delete_label,
                    "Del",
                    can_delete.then_some(Action::DeletePages),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 296.0, card)
        }
        ContextMenu::PageInsert { window_at, slot } => {
            const WIDTH: f32 = 220.0;
            let items = column![
                row_action(
                    lang.pick("插入空白页", "Insert Blank Page"),
                    "",
                    Some(Action::InsertBlankAt(*slot)),
                    palette,
                ),
                row_action(
                    lang.pick(
                        "从文件插入（PDF 或图片）…",
                        "Insert from File (PDF or Image)…"
                    ),
                    "",
                    Some(Action::InsertFileAt(*slot)),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 76.0, card)
        }
        ContextMenu::OutlineItem { window_at, index } => {
            const WIDTH: f32 = 176.0;
            let items = column![
                row_action(
                    lang.pick("重命名", "Rename"),
                    "",
                    Some(Action::RenameOutline(*index)),
                    palette,
                ),
                row_action(
                    lang.pick("删除书签", "Delete Bookmark"),
                    "",
                    Some(Action::DeleteOutline(*index)),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 76.0, card)
        }
        ContextMenu::ViewerPage { window_at } => {
            const WIDTH: f32 = 196.0;
            let rule = || {
                container(space().height(1))
                    .width(Fill)
                    .style(move |_| theme::rule(palette))
            };
            let items = column![
                row_action(
                    lang.pick("适合宽度", "Fit Width"),
                    "Ctrl+1",
                    Some(Action::FitWidth),
                    palette,
                ),
                row_action(
                    lang.pick("适合页面", "Fit Page"),
                    "Ctrl+2",
                    Some(Action::FitPage),
                    palette,
                ),
                rule(),
                row_action(
                    lang.pick("页面加宽…", "Widen Pages…"),
                    "",
                    Some(Action::ExpandPages),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 114.0, card)
        }
        ContextMenu::DocumentTitle {
            window_at,
            path,
            tab_index,
        } => {
            const WIDTH: f32 = 176.0;
            let items = column![
                row_action(
                    lang.pick("打开文件位置", "Open File Location"),
                    "",
                    path.clone().map(Action::OpenFileLocation),
                    palette,
                ),
                row_action(
                    lang.pick("关闭文件", "Close File"),
                    "Ctrl+W",
                    Some(Action::CloseFile(*tab_index)),
                    palette,
                ),
            ]
            .spacing(2)
            .width(WIDTH);
            let card = container(items)
                .padding(6)
                .style(move |_| theme::popover(palette))
                .into();
            (*window_at, WIDTH + 12.0, 76.0, card)
        }
    };

    const MARGIN: f32 = 8.0;
    let left = anchor.x.clamp(
        MARGIN,
        (window_size.width - card_width - MARGIN).max(MARGIN),
    );
    let top = if anchor.y + est_height + MARGIN <= window_size.height {
        anchor.y.max(MARGIN)
    } else {
        (anchor.y - est_height).clamp(
            MARGIN,
            (window_size.height - est_height - MARGIN).max(MARGIN),
        )
    };

    let backdrop = mouse_area(space().width(Fill).height(Fill))
        .on_press(Message::ContextMenuAction(Action::Close));

    let positioned = container(tactile::pop_in(Vector::new(0.0, -4.0), card))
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

    iced::widget::stack![backdrop, positioned]
        .width(Fill)
        .height(Fill)
        .into()
}

fn row_action<'a>(
    label: &'a str,
    shortcut: &'a str,
    action: Option<Action>,
    palette: Palette,
) -> Element<'a, Message> {
    let color = if action.is_some() {
        palette.text
    } else {
        palette.faint
    };
    let mut line = row![text(label).size(theme::TEXT_SMALL).color(color)].align_y(Center);
    if !shortcut.is_empty() {
        line = line
            .push(space().width(Fill))
            .push(text(shortcut).size(11).color(palette.faint));
    }
    button(line)
        .padding([6, 9])
        .width(Fill)
        .on_press_maybe(action.map(Message::ContextMenuAction))
        .style(move |_, status| theme::ghost_button(palette, status, false))
        .into()
}

fn row_action_owned<'a>(
    label: String,
    shortcut: &'a str,
    action: Option<Action>,
    palette: Palette,
) -> Element<'a, Message> {
    let color = if action.is_some() {
        palette.text
    } else {
        palette.faint
    };
    let mut line = row![
        container(
            text(label)
                .size(theme::TEXT_SMALL)
                .color(color)
                .wrapping(text::Wrapping::None)
        )
        .width(Fill)
        .clip(true)
    ]
    .align_y(Center);
    if !shortcut.is_empty() {
        line = line.push(text(shortcut).size(11).color(palette.faint));
    }
    button(line)
        .padding([6, 9])
        .width(Fill)
        .on_press_maybe(action.map(Message::ContextMenuAction))
        .style(move |_, status| theme::ghost_button(palette, status, false))
        .into()
}

struct ClearSlashIcon {
    ring: Color,
    slash: Color,
}

impl canvas::Program<Message> for ClearSlashIcon {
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
        let center = Point::new(bounds.width * 0.5, bounds.height * 0.5);
        let radius = (bounds.width.min(bounds.height) * 0.5 - 1.5).max(3.0);

        frame.stroke(
            &Path::circle(center, radius),
            Stroke::default().with_color(self.ring).with_width(1.2),
        );
        let offset = radius * 0.62;
        frame.stroke(
            &Path::line(
                Point::new(center.x - offset, center.y + offset),
                Point::new(center.x + offset, center.y - offset),
            ),
            Stroke::default().with_color(self.slash).with_width(1.5),
        );
        vec![frame.into_geometry()]
    }
}

/// Transparent wrapper that invokes `on_right_click(window_at)` on secondary
/// mouse press without interfering with left-clicks, dragging, or double-clicks.
pub fn right_click_area<'a>(
    content: impl Into<Element<'a, Message>>,
    on_right_click: impl Fn(Point) -> Message + 'a,
) -> Element<'a, Message> {
    Element::new(RightClickArea {
        content: content.into(),
        on_right_click: Box::new(on_right_click),
    })
}

struct RightClickArea<'a> {
    content: Element<'a, Message>,
    on_right_click: Box<dyn Fn(Point) -> Message + 'a>,
}

impl Widget<Message, iced::Theme, iced::Renderer> for RightClickArea<'_> {
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }

    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
    }

    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &iced::Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget_mut()
            .layout(&mut tree.children[0], renderer, limits)
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &iced::Renderer,
        operation: &mut dyn Operation,
    ) {
        self.content
            .as_widget_mut()
            .operate(&mut tree.children[0], layout, renderer, operation);
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &iced::Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        if shell.is_event_captured() {
            return;
        }
        if matches!(
            event,
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Right))
        ) && let Some(pos) = cursor.position()
            && layout.bounds().contains(pos)
        {
            shell.publish((self.on_right_click)(pos));
            shell.capture_event();
        }
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &iced::Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut iced::Renderer,
        theme: &iced::Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &iced::Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<iced::advanced::overlay::Element<'b, Message, iced::Theme, iced::Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout,
            renderer,
            viewport,
            translation,
        )
    }
}
