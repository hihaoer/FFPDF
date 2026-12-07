//! Viewer pointer interactions, annotation messages, trackpad gestures, keyboard, and clipboard input.

use super::super::*;

impl App {
    fn trackpad_rotate_target(&self, window_point: Point) -> Option<u32> {
        match self.tab.view_mode {
            ViewMode::Reader => {
                let anchor = self.reader_viewport_point(window_point)?;
                self.tab.viewer.hit_page(anchor)
            }
            ViewMode::Organizer => self
                .tab
                .organizer
                .hit_slot(window_point, self.tab.viewer.page_count()),
        }
    }

    pub(in crate::app) fn handle_trackpad_gesture(
        &mut self,
        gesture: native_window::TrackpadGesture,
    ) {
        if self.dialog.is_some()
            || self.presenting()
            || self.tab.crop.is_some()
            || self.tab.expand.is_some()
            || self.tab.viewer.page_count() == 0
        {
            return;
        }

        if let native_window::TrackpadGesture::ScrollEnded { momentum } = gesture {
            self.tab.viewer.end_trackpad_scroll(momentum);
            self.sidebar
                .end_trackpad_scroll(momentum, &self.tab.order, &self.tab.viewer_order);
            self.tab
                .organizer
                .end_trackpad_scroll(momentum, self.tab.viewer.page_count());
            return;
        }

        if let native_window::TrackpadGesture::Rotate {
            degrees,
            position,
            ended,
        } = gesture
        {
            const START_DEADZONE_DEG: f32 = 4.0;
            const SNAP_THRESHOLD_DEG: f32 = 30.0;
            const MAX_LIVE_DEG: f32 = 135.0;

            if ended {
                self.gesture.trackpad_rotate_accum = 0.0;
                let Some(current_angle) = self
                    .edit_animation
                    .as_ref()
                    .and_then(EditAnimation::live_angle)
                else {
                    return;
                };
                let targets: Vec<u32> = self
                    .edit_animation
                    .as_ref()
                    .map(|anim| anim.pages.iter().filter_map(|p| p.to_slot).collect())
                    .unwrap_or_default();
                if current_angle.abs() >= SNAP_THRESHOLD_DEG.to_radians()
                    && !targets.is_empty()
                    && !self.document_busy()
                {
                    let raw_turns = (current_angle / std::f32::consts::FRAC_PI_2).round() as i8;
                    let quarter_turns = if raw_turns == 0 {
                        if current_angle > 0.0 { 1 } else { -1 }
                    } else {
                        raw_turns.clamp(-2, 2)
                    };
                    // Keep the live preview frozen at `current_angle` until the engine edit
                    // finishes, then seamlessly continue from `current_angle` to the 90° target,
                    // without changing the active page or jumping the viewport.
                    self.gesture.pending_rotate_start_angle = Some(current_angle);
                    self.tab.crop = None;
                    self.tab.expand = None;
                    let mut next = self.tab.edits.current().clone();
                    next.rotate_slots(&targets, quarter_turns.rem_euclid(4) as u8);
                    self.commit_edit_in_place(next);
                } else if let Some(animation) = &mut self.edit_animation {
                    animation.snap_back_from_live();
                }
                return;
            }

            if !degrees.is_finite() || self.document_busy() {
                return;
            }

            let is_live = self
                .edit_animation
                .as_ref()
                .is_some_and(EditAnimation::is_live);
            let hovered_slot = if is_live {
                None
            } else {
                let Some(slot) = self.trackpad_rotate_target(position) else {
                    return;
                };
                Some(slot)
            };

            // AppKit `NSEvent.rotation` is positive counterclockwise; canvas `Radians` is positive clockwise.
            self.gesture.trackpad_rotate_accum -= degrees;
            if !is_live {
                if self.gesture.trackpad_rotate_accum.abs() < START_DEADZONE_DEG {
                    return;
                }
                let Some(slot) = hovered_slot else {
                    return;
                };
                self.close_more_menu();
                if !self.start_live_rotate_animation(&[slot]) {
                    return;
                }
                // Subtract the initial deadzone so live rotation begins smoothly at 0°.
                self.gesture.trackpad_rotate_accum -=
                    self.gesture.trackpad_rotate_accum.signum() * START_DEADZONE_DEG;
            }
            let clamped = self
                .gesture
                .trackpad_rotate_accum
                .clamp(-MAX_LIVE_DEG, MAX_LIVE_DEG)
                .to_radians();
            if let Some(animation) = &mut self.edit_animation {
                animation.set_live_angle(clamped);
            }
            return;
        }

        match self.tab.view_mode {
            ViewMode::Reader => match gesture {
                native_window::TrackpadGesture::Magnify {
                    magnification,
                    position,
                } => {
                    if !magnification.is_finite() || magnification == 0.0 {
                        return;
                    }
                    // While an interactive two-finger rotation is in progress, ignore incidental
                    // pinch jitter from slight finger-distance drift (matches macOS Preview).
                    if self
                        .edit_animation
                        .as_ref()
                        .is_some_and(EditAnimation::is_live)
                    {
                        return;
                    }
                    let Some(anchor) = self.reader_viewport_point(position) else {
                        return;
                    };
                    if magnification.abs() > 0.008 {
                        self.gesture.trackpad_rotate_accum = 0.0;
                    }
                    self.close_more_menu();
                    let factor = magnification.clamp(-0.5, 0.5).exp();
                    self.tab.viewer.zoom_by(factor, Some(anchor));
                }
                native_window::TrackpadGesture::SmartMagnify { position } => {
                    let Some(anchor) = self.reader_viewport_point(position) else {
                        return;
                    };
                    self.close_more_menu();
                    self.animate_viewer_transition(|viewer| viewer.smart_zoom(anchor));
                }
                native_window::TrackpadGesture::Rotate { .. }
                | native_window::TrackpadGesture::ScrollEnded { .. } => {}
            },
            ViewMode::Organizer => {
                if let native_window::TrackpadGesture::Magnify {
                    magnification,
                    position,
                } = gesture
                {
                    if !magnification.is_finite() || magnification == 0.0 {
                        return;
                    }
                    let bounds = self.tab.organizer.drop_bounds;
                    if bounds.width > 0.0 && bounds.height > 0.0 && !bounds.contains(position) {
                        return;
                    }
                    self.close_more_menu();
                    let factor = magnification.clamp(-0.5, 0.5).exp();
                    self.tab.organizer.track = (self.tab.organizer.track * factor)
                        .clamp(organizer::MIN_TRACK, organizer::MAX_TRACK);
                    self.tab.organizer.clamp(self.tab.viewer.page_count());
                }
            }
        }
    }

    pub(super) fn handle_viewer_interaction(&mut self, interaction: Interaction) -> Task<Message> {
        match interaction {
            Interaction::Resized(size) => {
                // Published while the first frame was being drawn.
                trace::mark("first frame drawn");
                self.tab.viewer.set_viewport(size);
            }
            Interaction::PresentationStep(direction) => {
                let _ = self.presentation_step(direction);
            }
            Interaction::Scrolled { dx, dy } => self.tab.viewer.wheel_by(dx, dy),
            Interaction::TrackpadScrolled { dx, dy } => {
                self.tab
                    .viewer
                    .wheel_by_trackpad(dx, dy, native_window::current_scroll_phase())
            }
            Interaction::Panned { dx, dy } => {
                self.tab.viewer.scroll_by(dx, dy);
                if dx == 0.0 && dy == 0.0 {
                    return native_window::apply_grabbing_cursor_task();
                }
            }
            Interaction::Zoomed { factor, at } => self.tab.viewer.zoom_by(factor, Some(at)),
            Interaction::Pressed {
                at,
                granularity,
                extend,
            } => {
                if !self.presenting() && self.pending_link_pick.is_some() {
                    if let Some(page) = self.tab.viewer.hit_page(at) {
                        self.tab.viewer.focus_page(page);
                        self.refresh_page_input();
                        self.sync_active_tab_slot();
                    }
                    self.gesture.annotation_consumed_press = false;
                    self.tab.viewer.press(at, granularity, extend);
                    return Task::none();
                }
                if let Some(page) = self.tab.viewer.hit_page(at) {
                    self.tab.viewer.focus_page(page);
                    self.refresh_page_input();
                    self.sync_active_tab_slot();
                }
                if !self.presenting() && self.tab.annotation.is_text_editing() {
                    if self.tab.annotation.commit_text_edit() {
                        self.record_annotation_undo();
                    }
                    self.gesture.annotation_consumed_press = true;
                    return iced::widget::operation::focus(iced::widget::Id::new("document"));
                }
                if !self.presenting() && self.tab.annotation.mode_open {
                    let temp_select = self.modifiers.command();
                    let effective_tool = self.tab.annotation.effective_tool(temp_select);
                    if effective_tool == ToolId::Highlight && self.tab.viewer.is_over_text(at) {
                        let initial = self.text_highlight_pages(at, at, granularity);
                        self.tab
                            .annotation
                            .begin_text_highlight(at, granularity, initial);
                        self.gesture.annotation_consumed_press = true;
                        self.tab.viewer.clear_selection();
                    } else if let Some(hit) = self.annotation_page_hit(at) {
                        let double_click = granularity == crate::engine::Granularity::Word;
                        let outcome = self.tab.annotation.pointer_down_with_mods(
                            hit,
                            double_click,
                            temp_select,
                            self.modifiers.shift(),
                        );
                        if outcome.recorded_edit {
                            self.record_annotation_undo();
                        }
                        if outcome.consumed {
                            self.gesture.annotation_consumed_press = true;
                            self.tab.viewer.clear_selection();
                            if outcome.focus_text_input {
                                return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                            }
                        } else {
                            self.gesture.annotation_consumed_press = false;
                            self.tab.annotation.clear_selection();
                            self.tab.viewer.press(at, granularity, extend);
                        }
                    } else {
                        self.gesture.annotation_consumed_press = false;
                        self.tab.annotation.clear_selection();
                        self.tab.viewer.press(at, granularity, extend);
                    }
                } else {
                    if !self.presenting()
                        && let Some(hit) = self.annotation_page_hit(at)
                    {
                        if self.tab.annotation.try_edit_sticky_note_at(hit) {
                            self.hovered_sticky = None;
                            self.hovered_link = None;
                            self.gesture.annotation_consumed_press = true;
                            self.tab.viewer.clear_selection();
                            return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                        }
                        if granularity == crate::engine::Granularity::Word
                            && self.tab.annotation.try_edit_margin_note_at(hit)
                        {
                            self.gesture.annotation_consumed_press = true;
                            self.tab.viewer.clear_selection();
                            return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                        }
                    }
                    self.gesture.annotation_consumed_press = false;
                    self.tab.viewer.press(at, granularity, extend);
                }
            }
            Interaction::Dragged { at } => {
                if let Some((start, granularity)) = self.tab.annotation.text_highlight_drag() {
                    let pages = self.text_highlight_pages(start, at, granularity);
                    self.tab.annotation.update_text_highlight(pages);
                } else if let Some((source, id, anchor_screen)) =
                    self.tab.annotation.margin_highlight_drag()
                {
                    let pages = self.text_highlight_pages(
                        anchor_screen,
                        at,
                        crate::engine::Granularity::Char,
                    );
                    if let Some((_, quads)) = pages.into_iter().find(|(s, _)| *s == source) {
                        self.tab
                            .annotation
                            .update_margin_highlight_quads(source, id, quads);
                    }
                } else if self.tab.annotation.is_dragging() {
                    if let Some(source) = self.tab.annotation.dragging_source()
                        && let Some(origin_view) = self.annotation_page_view(source)
                    {
                        let mods = PointerMods {
                            shift: self.modifiers.shift(),
                            alt: self.modifiers.alt(),
                            space: self.gesture.annotation_space_held,
                        };
                        let target = self
                            .tab
                            .viewer
                            .page_at_screen(at)
                            .or_else(|| {
                                self.tab
                                    .annotation
                                    .move_preview_center_screen(at, origin_view, mods.shift)
                                    .and_then(|center| self.tab.viewer.page_at_screen(center))
                            })
                            .map(|(slot, rect, page_size)| {
                                let target_source = self.tab.viewer_order.source_at(slot);
                                let rotation = self.tab.edits.current().rotation_of(target_source);
                                let crop = self
                                    .tab
                                    .edits
                                    .current()
                                    .crop_of(target_source)
                                    .unwrap_or(crate::engine::NormalizedCrop::FULL);
                                (
                                    target_source,
                                    PageView::new(
                                        rect,
                                        Size::new(page_size.width, page_size.height),
                                        rotation,
                                        crop,
                                    ),
                                )
                            });
                        self.tab
                            .annotation
                            .pointer_drag_with_target(at, origin_view, target, mods);
                    }
                } else {
                    self.tab.viewer.drag(at);
                }
            }
            Interaction::Released => {
                if !self.presenting()
                    && self.pending_link_pick.is_some()
                    && self.complete_internal_link_pick_from_selection()
                {
                    self.gesture.annotation_consumed_press = true;
                    return Task::none();
                }
                if self.tab.annotation.is_dragging() {
                    let outcome = self.tab.annotation.pointer_up();
                    self.gesture.annotation_space_held = false;
                    if outcome.recorded_edit {
                        self.record_annotation_undo();
                    }
                    if let Some((source, id)) = outcome.moved_or_resized {
                        self.maybe_expand_page_for_overflow_annotation(source, id);
                    }
                    if outcome.focus_text_input {
                        return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                    }
                }
            }
            Interaction::Clicked { at } => {
                if self.gesture.annotation_consumed_press {
                    self.gesture.annotation_consumed_press = false;
                } else if !self.presenting() && self.pending_link_pick.is_some() {
                    self.tab.viewer.clear_selection();
                    self.complete_internal_link_pick(at);
                } else if !self.presenting()
                    && let Some(hit) = self.annotation_page_hit(at)
                    && let Some(link) = self.tab.annotation.internal_link_at(hit)
                {
                    self.hovered_link = None;
                    if let Some(target_slot) = self.tab.viewer_order.slot_of(link.target_source) {
                        let page_h = self.tab.viewer.size(target_slot).height;
                        let top_pt = (link.target_top_norm * page_h).clamp(0.0, page_h);
                        self.jump(navigation::Destination::LoadedSlot {
                            page: target_slot,
                            top: Some(top_pt),
                        });
                    } else {
                        self.notify(
                            self.language
                                .pick("链接的目标页已被删除", "Link target page was removed"),
                            Tone::Error,
                        );
                    }
                } else if let Some(target) =
                    self.tab.viewer.link_at(at).map(|link| link.target.clone())
                {
                    self.follow(target);
                }
            }
            Interaction::ScrolledTo { fraction } => self.tab.viewer.scroll_to_fraction(fraction),
            Interaction::ScrolledXTo { fraction } => self.tab.viewer.scroll_x_to_fraction(fraction),
            Interaction::ContextMenu { at, window_at } => {
                self.close_more_menu();
                if self.presenting() || self.document().is_none() {
                    self.context_menu = None;
                    return Task::none();
                }
                if self.tab.annotation.is_text_editing() && self.tab.annotation.commit_text_edit() {
                    self.record_annotation_undo();
                }
                if self.tab.annotation.is_multipoint_drawing() {
                    if self.tab.annotation.finish_multipoint(false) {
                        self.record_annotation_undo();
                    }
                    self.context_menu = None;
                    return Task::none();
                }
                if let Some((pages, anchor_slot, anchor_top_pt)) = self.selected_markup_pages() {
                    let selected_text = self.tab.viewer.selected_text_preview().unwrap_or_default();
                    let has_overlapping_markup =
                        self.tab.annotation.has_overlapping_text_markup(&pages);
                    let has_overlapping_text_color =
                        self.tab.annotation.has_overlapping_text_color(&pages);
                    self.context_menu = Some(ui::context_menu::ContextMenu::TextSelection {
                        window_at,
                        selected_text,
                        pages,
                        anchor_slot,
                        anchor_top_pt,
                        has_overlapping_markup,
                        has_overlapping_text_color,
                    });
                } else if let Some(hit) = self.annotation_page_hit(at)
                    && let Some(sticky) = self.tab.annotation.sticky_note_badge_at(hit)
                {
                    self.context_menu = Some(ui::context_menu::ContextMenu::StickyNote {
                        window_at,
                        source: hit.source,
                        id: sticky.id,
                    });
                } else if let Some(hit) = self.annotation_page_hit(at)
                    && let Some(link) = self.tab.annotation.internal_link_at(hit)
                {
                    self.context_menu = Some(ui::context_menu::ContextMenu::InternalLink {
                        window_at,
                        source: hit.source,
                        id: link.id,
                        quads: link.quads,
                    });
                } else if self.tab.annotation.mode_open
                    && let Some(hit) = self.annotation_page_hit(at)
                    && let Some(id) = self.tab.annotation.hit_test_at(hit)
                {
                    self.tab.annotation.select(hit.source, id);
                    self.context_menu = Some(ui::context_menu::ContextMenu::Annotation {
                        window_at,
                        source: hit.source,
                        id,
                    });
                } else {
                    self.context_menu =
                        Some(ui::context_menu::ContextMenu::ViewerPage { window_at });
                }
            }
            Interaction::Hovered { at } => {
                if self.tab.annotation.is_multipoint_drawing() {
                    let hit = self.annotation_page_hit(at);
                    self.tab
                        .annotation
                        .update_multipoint_hover(hit, self.modifiers.shift());
                } else if !self.presenting()
                    && self.pending_link_pick.is_none()
                    && !self.tab.annotation.is_text_editing()
                {
                    let hit = self.annotation_page_hit(at);
                    self.hovered_sticky =
                        hit.and_then(|h| self.tab.annotation.sticky_note_badge_at(h));
                    self.hovered_link = if self.hovered_sticky.is_none() {
                        hit.and_then(|h| self.tab.annotation.internal_link_at(h))
                    } else {
                        None
                    };
                }
            }
        }
        Task::none()
    }

    pub(super) fn handle_context_menu_action(
        &mut self,
        action: ui::context_menu::Action,
    ) -> Task<Message> {
        use crate::annotation::model::TextMarkupKind;
        use ui::context_menu::{
            Action, ContextMenu, SQUIGGLY_COLOR, STRIKEOUT_COLOR, UNDERLINE_COLOR,
        };

        let Some(menu) = self.context_menu.take() else {
            return Task::none();
        };
        if matches!(menu, ContextMenu::DocumentTitle { .. })
            && !self.tab_overflow_hovered
            && self.tab_overflow_motion.to > 0.5
        {
            self.tab_overflow_close_at =
                Some(Instant::now() + std::time::Duration::from_millis(140));
        }

        match (menu, action) {
            (_, Action::Close) => Task::none(),
            (ContextMenu::TextSelection { selected_text, .. }, Action::Copy) => {
                if !selected_text.is_empty() {
                    self.notify(
                        self.language.pick("已复制到剪贴板", "Copied to clipboard"),
                        Tone::Info,
                    );
                    iced::clipboard::write(selected_text)
                } else if let Some((from, to, granularity)) = self.tab.viewer.selection() {
                    self.tab.engine.copy(from, to, granularity);
                    Task::none()
                } else {
                    Task::none()
                }
            }
            (ContextMenu::TextSelection { pages, .. }, Action::Highlight(rgba)) => {
                if self
                    .tab
                    .annotation
                    .add_text_markup(pages, TextMarkupKind::Highlight, rgba, 0.38)
                {
                    self.record_annotation_undo();
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::Underline) => {
                if self.tab.annotation.add_text_markup(
                    pages,
                    TextMarkupKind::Underline,
                    UNDERLINE_COLOR,
                    0.95,
                ) {
                    self.record_annotation_undo();
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::Squiggly) => {
                if self.tab.annotation.add_text_markup(
                    pages,
                    TextMarkupKind::Squiggly,
                    SQUIGGLY_COLOR,
                    0.95,
                ) {
                    self.record_annotation_undo();
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::Strikeout) => {
                if self.tab.annotation.add_text_markup(
                    pages,
                    TextMarkupKind::Strikeout,
                    STRIKEOUT_COLOR,
                    0.92,
                ) {
                    self.record_annotation_undo();
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::ClearHighlight) => {
                if self.tab.annotation.remove_overlapping_text_markup(&pages) {
                    self.record_annotation_undo();
                    self.notify(
                        self.language
                            .pick("已清除选中区域高亮", "Cleared highlight"),
                        Tone::Info,
                    );
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::TextColor(rgba)) => {
                if self
                    .tab
                    .annotation
                    .add_text_markup(pages, TextMarkupKind::TextColor, rgba, 1.0)
                {
                    self.record_annotation_undo();
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::ClearTextColor) => {
                if self.tab.annotation.remove_overlapping_text_color(&pages) {
                    self.record_annotation_undo();
                    self.notify(
                        self.language
                            .pick("已恢复原文字颜色", "Restored text color"),
                        Tone::Info,
                    );
                }
                self.tab.viewer.clear_selection();
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::AddNote) => {
                self.tab.viewer.clear_selection();
                let Some((source, quads)) = pages.into_iter().find(|(_, q)| !q.is_empty()) else {
                    return Task::none();
                };
                self.begin_margin_note_with_auto_expand(source, quads)
            }
            (ContextMenu::TextSelection { pages, .. }, Action::AddStickyNote) => {
                self.tab.viewer.clear_selection();
                let Some((source, quads)) = pages.into_iter().find(|(_, q)| !q.is_empty()) else {
                    return Task::none();
                };
                if let Some(view) = self.annotation_page_view(source) {
                    self.hovered_sticky = None;
                    self.hovered_link = None;
                    self.tab.annotation.begin_sticky_note(source, view, quads);
                    return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                }
                Task::none()
            }
            (ContextMenu::TextSelection { pages, .. }, Action::AddInternalLink) => {
                self.tab.viewer.clear_selection();
                let Some((source, quads)) = pages.into_iter().find(|(_, q)| !q.is_empty()) else {
                    return Task::none();
                };
                self.hovered_sticky = None;
                self.hovered_link = None;
                self.pending_link_pick = Some(PendingInternalLinkPick {
                    source,
                    quads,
                    editing_id: None,
                    return_slot: self.current_page(),
                    return_scroll_y: self.tab.viewer.scroll_y(),
                });
                Task::none()
            }
            (ContextMenu::StickyNote { source, id, .. }, Action::EditStickyNote) => {
                if let Some(view) = self.annotation_page_view(source)
                    && self.tab.annotation.edit_sticky_note_by_id(source, id, view)
                {
                    self.hovered_sticky = None;
                    self.hovered_link = None;
                    return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
                }
                Task::none()
            }
            (
                ContextMenu::InternalLink {
                    source, id, quads, ..
                },
                Action::EditInternalLink,
            ) => {
                self.hovered_sticky = None;
                self.hovered_link = None;
                self.pending_link_pick = Some(PendingInternalLinkPick {
                    source,
                    quads,
                    editing_id: Some(id),
                    return_slot: self.current_page(),
                    return_scroll_y: self.tab.viewer.scroll_y(),
                });
                Task::none()
            }
            (
                ContextMenu::StickyNote { source, id, .. }
                | ContextMenu::InternalLink { source, id, .. },
                Action::DeleteAnnotation,
            ) => {
                if self.tab.annotation.remove_annotation(source, id) {
                    self.record_annotation_undo();
                }
                self.hovered_sticky = None;
                self.hovered_link = None;
                Task::none()
            }
            (
                ContextMenu::TextSelection {
                    selected_text,
                    anchor_slot,
                    anchor_top_pt,
                    ..
                },
                Action::AddOutline,
            ) => {
                let title = normalize_outline_title(&selected_text, anchor_slot, self.language);
                let mut outline = self
                    .document()
                    .map(|doc| doc.outline.clone())
                    .unwrap_or_default();
                let inserted_at = insert_outline_item_by_page(
                    &mut outline,
                    engine::OutlineItem {
                        title,
                        depth: 0,
                        page: Some(anchor_slot),
                        top: anchor_top_pt,
                    },
                );
                self.apply_outline_update(outline);
                self.motion.set_sidebar(true);
                let scroll_task = self
                    .document()
                    .cloned()
                    .map(|doc| self.sidebar.reveal_outline_index(&doc, inserted_at))
                    .unwrap_or_else(Task::none);
                self.tab.viewer.clear_selection();
                self.notify(
                    self.language
                        .pick("已添加到书签大纲", "Added to bookmarks outline"),
                    Tone::Info,
                );
                scroll_task
            }
            (
                ContextMenu::Annotation { source, id, .. },
                Action::ReorderAnnotation(layer_action),
            ) => {
                if self
                    .tab
                    .annotation
                    .reorder_annotation(source, id, layer_action)
                {
                    self.record_annotation_undo();
                }
                Task::none()
            }
            (ContextMenu::Annotation { source, id, .. }, Action::DeleteAnnotation) => {
                if self.tab.annotation.remove_annotation(source, id) {
                    self.record_annotation_undo();
                }
                Task::none()
            }
            (ContextMenu::SidebarPage { slots, .. }, Action::ExportPages) => {
                self.show_export_dialog_for(slots);
                Task::none()
            }
            (
                ContextMenu::SidebarPage { .. } | ContextMenu::PageInsert { .. },
                Action::InsertBlankAt(slot),
            ) => {
                self.insert_blank_page_at(slot);
                Task::none()
            }
            (
                ContextMenu::SidebarPage { .. } | ContextMenu::PageInsert { .. },
                Action::InsertFileAt(slot),
            ) => self.handle_insert_file_at(slot),
            (ContextMenu::SidebarPage { slots, .. }, Action::RotatePages(turns)) => {
                if !slots.is_empty() {
                    self.tab.crop = None;
                    self.tab.expand = None;
                    let mut next = self.tab.edits.current().clone();
                    next.rotate_slots(&slots, turns.rem_euclid(4) as u8);
                    self.commit_edit(next);
                }
                Task::none()
            }
            (ContextMenu::SidebarPage { slots, .. }, Action::ExpandPages) => {
                self.open_expand_for_slots(slots);
                Task::none()
            }
            (
                ContextMenu::SidebarPage {
                    slots, can_delete, ..
                },
                Action::DeletePages,
            ) => {
                if can_delete && !slots.is_empty() {
                    let mut next = self.tab.edits.current().clone();
                    next.delete_slots(&slots);
                    self.commit_edit(next);
                }
                Task::none()
            }
            (ContextMenu::OutlineItem { .. }, Action::RenameOutline(index)) => {
                self.handle_outline_rename_start(index)
            }
            (ContextMenu::OutlineItem { .. }, Action::DeleteOutline(index)) => {
                self.handle_remove_outline_item(index);
                Task::none()
            }
            (ContextMenu::ViewerPage { .. }, Action::FitWidth) => {
                self.animate_viewer_transition(|viewer| viewer.set_fit(ui::viewer::Fit::Width));
                Task::none()
            }
            (ContextMenu::ViewerPage { .. }, Action::FitPage) => {
                self.animate_viewer_transition(|viewer| viewer.set_fit(ui::viewer::Fit::Page));
                Task::none()
            }
            (ContextMenu::DocumentTitle { .. }, Action::OpenFileLocation(path)) => {
                if !cfg!(test)
                    && let Err(error) = crate::web::open_file_location(&path)
                {
                    self.notify(
                        format!(
                            "{}{error}",
                            self.language
                                .pick("无法打开文件位置：", "Could not open file location: ")
                        ),
                        Tone::Error,
                    );
                }
                Task::none()
            }
            (ContextMenu::DocumentTitle { .. }, Action::CloseFile(tab_index)) => {
                if let Some(index) = tab_index {
                    self.request_close_tab(index)
                } else {
                    self.handle_close_document()
                }
            }
            (ContextMenu::ViewerPage { .. }, Action::ExpandPages) => {
                let page = self.current_page();
                self.open_expand_for_slots(vec![page]);
                Task::none()
            }
            _ => Task::none(),
        }
    }

    /// Completes an in-progress internal link target pick when the user dragged
    /// a text selection on the target page, using the selected text line & snippet.
    fn complete_internal_link_pick_from_selection(&mut self) -> bool {
        let raw = self.tab.viewer.selected_quads();
        let Some((target_slot, page_size, rects)) = raw.into_iter().find(|(_, _, r)| !r.is_empty())
        else {
            return false;
        };
        let min_top = rects
            .iter()
            .map(|r| r.y0.min(r.y1))
            .reduce(f32::min)
            .unwrap_or(0.0);
        let top_norm = if page_size.height > 1.0 {
            (min_top / page_size.height).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let cleaned = self
            .tab
            .viewer
            .selected_text_preview()
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        let target_label = truncate_link_label(&cleaned);
        self.tab.viewer.clear_selection();
        self.finalize_internal_link_pick(target_slot, top_norm, target_label);
        true
    }

    /// Completes an in-progress internal link target pick at viewport-local `at`
    /// (supports clicking either a target text line or a target annotation/element).
    fn complete_internal_link_pick(&mut self, at: Point) {
        let Some((mut target_slot, mut target_top_norm, mut target_label)) =
            self.tab.viewer.link_target_at(at)
        else {
            return;
        };
        // If the click landed on an existing annotation element (e.g. an image, box,
        // text box, or bubble), anchor precisely to that element's top edge.
        if let Some(hit) = self.annotation_page_hit(at)
            && let Some(hit_id) = self.tab.annotation.hit_test_at(hit)
            && let Some(ann) = self
                .tab
                .annotation
                .page_annotations(hit.source)
                .and_then(|list| list.iter().find(|a| a.id == hit_id))
            && let Some(slot) = self.tab.viewer_order.slot_of(hit.source)
        {
            let paper = hit.view.paper_frame();
            let b = ann.rotated_visual_bounds(paper, paper.page_points);
            let top_screen =
                hit.view
                    .paper_vis_to_screen(crate::annotation::geometry::VisPoint::new(
                        b.center().x,
                        b.y0,
                    ));
            if hit.view.rect.height > 1.0 {
                target_slot = slot;
                target_top_norm =
                    ((top_screen.y - hit.view.rect.y) / hit.view.rect.height).clamp(0.0, 1.0);
            }
            if target_label.is_empty() {
                target_label = match &ann.shape {
                    crate::annotation::model::Shape::Text { content, .. }
                    | crate::annotation::model::Shape::Bubble { content, .. }
                    | crate::annotation::model::Shape::MarginNote { content, .. }
                    | crate::annotation::model::Shape::StickyNote { content, .. } => {
                        truncate_link_label(
                            &content.split_whitespace().collect::<Vec<_>>().join(" "),
                        )
                    }
                    crate::annotation::model::Shape::Image { .. } => {
                        self.language.pick("图片元素", "Image").to_string()
                    }
                    _ => self.language.pick("页面元素", "Element").to_string(),
                };
            }
        }
        self.finalize_internal_link_pick(target_slot, target_top_norm, target_label);
    }

    fn finalize_internal_link_pick(
        &mut self,
        target_slot: u32,
        target_top_norm: f32,
        target_label: String,
    ) {
        let Some(pick) = self.pending_link_pick.take() else {
            return;
        };
        let target_source = self.tab.viewer_order.source_at(target_slot);
        let is_edit = pick.editing_id.is_some();
        if self.tab.annotation.add_or_update_internal_link(
            pick.source,
            pick.quads,
            target_source,
            target_top_norm,
            target_label,
            pick.editing_id,
        ) {
            self.record_annotation_undo();
        }
        self.tab.viewer.set_scroll_y(pick.return_scroll_y);
        if pick.return_slot < self.tab.viewer.page_count() {
            self.tab.viewer.focus_page(pick.return_slot);
        }
        self.refresh_page_input();
        self.sync_active_tab_slot();
        let page_num = target_slot + 1;
        let msg = match (self.language, is_edit) {
            (Language::Zh, false) => format!("已添加链接跳转（指向第 {page_num} 页）"),
            (Language::Zh, true) => format!("已更新链接目标（指向第 {page_num} 页）"),
            (Language::En, false) => format!("Added link jump (to Page {page_num})"),
            (Language::En, true) => format!("Updated link target (to Page {page_num})"),
        };
        self.notify(msg, Tone::Info);
    }

    pub(in crate::app) fn begin_margin_note_with_auto_expand(
        &mut self,
        source: u32,
        quads: Vec<(
            crate::annotation::geometry::NormPoint,
            crate::annotation::geometry::NormPoint,
        )>,
    ) -> Task<Message> {
        const MIN_MARGIN_PT: f32 = 160.0;

        let Some(slot) = self.tab.viewer_order.slot_of(source) else {
            return Task::none();
        };
        let cur_w_pt = self.tab.viewer.size(slot).width.max(1.0);
        let turns = self.tab.edits.current().rotation_of(source) % 4;
        let crop = self
            .tab
            .edits
            .current()
            .crop_of(source)
            .unwrap_or(engine::NormalizedCrop::FULL);

        // For rotated pages fall back cleanly to an anchored bubble note.
        if turns != 0 {
            if let Some(&(a, b)) = quads.first()
                && let Some(view) = self.annotation_page_view(source)
            {
                let p0 = view.paper_norm_to_screen(a);
                let p1 = view.paper_norm_to_screen(b);
                let tip = Point::new(p0.x.max(p1.x) + 4.0, (p0.y + p1.y) * 0.5);
                self.tab.annotation.begin_bubble_note_at(source, view, tip);
                return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
            }
            return Task::none();
        }

        let saved_split = self.tab.annotation.saved_margin_split(source);
        let orig_right_norm = saved_split.unwrap_or(1.0);
        let span_x = (crop.x1 - crop.x0).max(engine::NormalizedCrop::MIN_SPAN);
        let pt_per_norm = cur_w_pt / span_x;
        let right_margin_norm = (crop.x1 - orig_right_norm).max(0.0);
        let right_margin_pt = right_margin_norm * pt_per_norm;
        let already_widened = saved_split.is_some() || crop.x1 > orig_right_norm + 0.02;

        // Detect whether any non-text-markup element already occupies the right side
        // of the page (existing margin note, text box, shape, etc.). When present,
        // never auto-widen again — place the new note on the right even if overlapping,
        // and only widen later if the user manually drags it past the right edge.
        let has_right_element = self.annotation_page_view(source).is_some_and(|view| {
            let paper = view.paper_frame();
            let aspect = paper.aspect().max(1e-4);
            let right_zone_x = orig_right_norm - 0.28 * (orig_right_norm - crop.x0).max(0.2);
            self.tab
                .annotation
                .page_annotations(source)
                .into_iter()
                .flatten()
                .any(|ann| {
                    if matches!(ann.shape, crate::annotation::model::Shape::Highlight { .. }) {
                        return false;
                    }
                    let b = ann.rotated_visual_bounds(paper, paper.page_points);
                    (b.x1 / aspect) > right_zone_x
                })
        });

        let never_auto = self.hidden.margin_note_expand_mode
            == crate::preferences::MarginNoteExpandMode::NeverAuto;

        if never_auto
            || already_widened
            || has_right_element
            || right_margin_pt >= MIN_MARGIN_PT
            || self.document_busy()
        {
            if let Some(view) = self.annotation_page_view(source) {
                let default_card_norm = (220.0 / pt_per_norm).clamp(0.16, span_x * 0.36);
                let (slot_x0, slot_x1) = if already_widened && right_margin_norm > 0.04 {
                    // Anchor right next to original content edge with a consistent card width
                    // instead of stretching all the way to the far right of an extra-wide page.
                    let x0 = orig_right_norm;
                    let x1 = (x0 + default_card_norm.max(right_margin_norm.min(0.42))).min(crop.x1);
                    (x0, x1)
                } else {
                    // Overlay cleanly on the right edge of the current page without widening.
                    let x1 = crop.x1;
                    let x0 = (x1 - default_card_norm).max(crop.x0 + span_x * 0.58);
                    (x0, x1)
                };
                self.tab
                    .annotation
                    .begin_margin_note(source, view, quads, slot_x0, slot_x1);
                return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
            }
            return Task::none();
        }

        // Automatically widen the page on the right by clamp(40% * orig_w, 180pt, 280pt).
        let orig_w_pt = ((orig_right_norm - crop.x0).max(0.2) / span_x) * cur_w_pt;
        let target_margin_pt = (0.40 * orig_w_pt).clamp(180.0, 280.0);
        let need_pt = (target_margin_pt - right_margin_pt).max(MIN_MARGIN_PT);
        let add_ratio = (need_pt / cur_w_pt).clamp(0.15, 1.20);
        let visual_expand = engine::NormalizedCrop::from_bounds(0.0, 0.0, 1.0 + add_ratio, 1.0);

        let page_count = self.tab.viewer.page_count();
        let target_slots: Vec<u32> = if self.hidden.margin_note_expand_all {
            (0..page_count)
                .filter(|&s| {
                    let src = self.tab.edits.current().order.source_at(s);
                    let c = self
                        .tab
                        .edits
                        .current()
                        .crop_of(src)
                        .unwrap_or(engine::NormalizedCrop::FULL);
                    let base = self.tab.annotation.saved_margin_split(src).unwrap_or(1.0);
                    let sp = (c.x1 - c.x0).max(engine::NormalizedCrop::MIN_SPAN);
                    let w = self.tab.viewer.size(s).width.max(1.0);
                    ((c.x1 - base).max(0.0) / sp) * w < MIN_MARGIN_PT
                })
                .collect()
        } else {
            vec![slot]
        };

        let mut next = self.tab.edits.current().clone();
        next.crop_slots(&target_slots, visual_expand);
        let new_crop = next.crop_of(source).unwrap_or(engine::NormalizedCrop::FULL);
        let pending_note = crate::app::types::PendingMarginNote {
            source,
            quads,
            margin_x0_norm: orig_right_norm,
            margin_x1_norm: new_crop.x1,
            prev_zoom: self.tab.viewer.zoom(),
            prev_scroll_y: self.tab.viewer.scroll_y(),
        };
        self.tab.crop = None;
        self.tab.expand = None;
        self.commit_edit_in_place(next);
        if let Some(pending) = self.jobs.pending_edit.as_mut() {
            pending.after_expand_note = Some(pending_note);
        }
        Task::none()
    }

    /// Automatically widens the page on demand when the user moves or resizes a
    /// margin note / text box / bubble card beyond the current page's horizontal edges,
    /// keeping existing content and annotations pinned in place.
    pub(super) fn maybe_expand_page_for_overflow_annotation(
        &mut self,
        source: u32,
        id: crate::annotation::model::AnnotationId,
    ) {
        if self.document_busy() {
            return;
        }
        let turns = self.tab.edits.current().rotation_of(source) % 4;
        if turns != 0 {
            return;
        }
        let Some(slot) = self.tab.viewer_order.slot_of(source) else {
            return;
        };
        let Some(view) = self.annotation_page_view(source) else {
            return;
        };
        let Some(ann) = self
            .tab
            .annotation
            .page_annotations(source)
            .and_then(|list| list.iter().find(|a| a.id == id))
            .cloned()
        else {
            return;
        };
        if !matches!(
            ann.shape,
            crate::annotation::model::Shape::MarginNote { .. }
                | crate::annotation::model::Shape::Text { .. }
                | crate::annotation::model::Shape::Bubble { .. }
        ) {
            return;
        }

        let paper = view.paper_frame();
        let bounds = ann.rotated_visual_bounds(paper, paper.page_points);
        let aspect = paper.aspect().max(1e-4);
        let min_x_norm = bounds.x0 / aspect;
        let max_x_norm = bounds.x1 / aspect;

        let crop = self
            .tab
            .edits
            .current()
            .crop_of(source)
            .unwrap_or(engine::NormalizedCrop::FULL);
        let span_x = (crop.x1 - crop.x0).max(engine::NormalizedCrop::MIN_SPAN);
        let cur_w_pt = self.tab.viewer.size(slot).width.max(1.0);
        let pt_per_norm = cur_w_pt / span_x;
        let overflow_right_pt = (max_x_norm - crop.x1) * pt_per_norm;
        let overflow_left_pt = (crop.x0 - min_x_norm) * pt_per_norm;
        if overflow_right_pt <= 2.0 && overflow_left_pt <= 2.0 {
            return;
        }

        const EXTRA_PAD_PT: f32 = 24.0;
        let add_right = if overflow_right_pt > 2.0 {
            ((overflow_right_pt + EXTRA_PAD_PT) / cur_w_pt).clamp(0.05, 1.50)
        } else {
            0.0
        };
        let add_left = if overflow_left_pt > 2.0 {
            ((overflow_left_pt + EXTRA_PAD_PT) / cur_w_pt).clamp(0.05, 1.50)
        } else {
            0.0
        };
        let visual_expand =
            engine::NormalizedCrop::from_bounds(-add_left, 0.0, 1.0 + add_right, 1.0);
        let mut next = self.tab.edits.current().clone();
        next.crop_slots(&[slot], visual_expand);
        self.tab.crop = None;
        self.tab.expand = None;
        self.commit_edit_in_place(next);
    }

    pub(super) fn handle_go_to_outline(&mut self, index: usize) {
        let Some(item) = self
            .document()
            .and_then(|doc| doc.outline.get(index))
            .cloned()
        else {
            return;
        };
        if let Some(page) = item.page {
            self.jump(navigation::Destination::LoadedSlot {
                page,
                top: item.top,
            });
        }
    }

    pub(super) fn handle_add_current_page_outline(&mut self) -> Task<Message> {
        let Some(doc) = self.document().cloned() else {
            return Task::none();
        };
        let page = self.current_page();
        let top = self
            .tab
            .viewer
            .page_geometry(page)
            .map(|(rect, page_size)| {
                if rect.height <= 1.0 {
                    0.0
                } else {
                    ((-rect.y) / rect.height * page_size.height).clamp(0.0, page_size.height)
                }
            });
        let mut outline = doc.outline.clone();
        let title = match self.language {
            Language::Zh => format!("第 {} 页", page + 1),
            Language::En => format!("Page {}", page + 1),
        };
        let inserted_at = insert_outline_item_by_page(
            &mut outline,
            engine::OutlineItem {
                title,
                depth: 0,
                page: Some(page),
                top,
            },
        );
        self.apply_outline_update(outline);
        self.motion.set_sidebar(true);
        let scroll_task = self
            .document()
            .cloned()
            .map(|updated| self.sidebar.reveal_outline_index(&updated, inserted_at))
            .unwrap_or_else(Task::none);
        self.notify(
            self.language
                .pick("已添加当前页书签", "Added current page bookmark"),
            Tone::Info,
        );
        scroll_task
    }

    pub(super) fn handle_remove_outline_item(&mut self, index: usize) {
        let Some(mut outline) = self.document().map(|doc| doc.outline.clone()) else {
            return;
        };
        if index >= outline.len() {
            return;
        }
        self.sidebar.editing_outline = None;
        self.sidebar.outline_drag = None;
        outline.remove(index);
        self.apply_outline_update(outline);
    }

    pub(super) fn handle_outline_row_pressed(&mut self, index: usize) -> Task<Message> {
        let now = Instant::now();
        let is_double = self
            .sidebar
            .outline_last_click
            .is_some_and(|(last_idx, at)| {
                last_idx == index && now.duration_since(at) <= Duration::from_millis(380)
            });
        if is_double {
            self.sidebar.outline_last_click = None;
            return self.handle_outline_rename_start(index);
        }
        self.sidebar.outline_last_click = Some((index, now));
        self.handle_go_to_outline(index);
        Task::none()
    }

    pub(super) fn handle_outline_rename_start(&mut self, index: usize) -> Task<Message> {
        let Some(title) = self
            .document()
            .and_then(|doc| doc.outline.get(index))
            .map(|item| item.title.clone())
        else {
            return Task::none();
        };
        self.sidebar.editing_outline = Some((index, title));
        self.sidebar.outline_drag = None;
        let id = iced::widget::Id::new(sidebar::OUTLINE_RENAME_FIELD);
        Task::batch([
            iced::widget::operation::focus(id.clone()),
            iced::widget::operation::select_all(id),
        ])
    }

    pub(super) fn handle_outline_rename_commit(&mut self) {
        let Some((index, draft)) = self.sidebar.editing_outline.take() else {
            return;
        };
        let trimmed = draft.trim();
        if trimmed.is_empty() {
            return;
        }
        let Some(doc) = self.document() else {
            return;
        };
        if index >= doc.outline.len() || doc.outline[index].title == trimmed {
            return;
        }
        let mut outline = doc.outline.clone();
        outline[index].title = trimmed.to_owned();
        self.apply_outline_update(outline);
    }

    pub(super) fn handle_outline_drag_release(&mut self) {
        let Some((from, to)) = self.sidebar.outline_drag.take() else {
            return;
        };
        if from == to {
            return;
        }
        let Some(doc) = self.document() else {
            return;
        };
        let mut outline = doc.outline.clone();
        if reorder_outline_item(&mut outline, from, to) {
            self.apply_outline_update(outline);
            self.sidebar.ensure_outline_visible(to);
        }
    }

    pub(super) fn handle_toggle_hand_tool(&mut self) -> Task<Message> {
        if self.presenting() || self.tab.view_mode != ViewMode::Reader || self.document().is_none()
        {
            return Task::none();
        }
        if self.tab.annotation.mode_open {
            let next = if self.tab.annotation.active_tool == ToolId::Hand {
                ToolId::Select
            } else {
                ToolId::Hand
            };
            return self.handle_annotation_message(AnnotationMessage::SelectTool(next));
        }
        self.tab.hand_tool = !self.tab.hand_tool;
        Task::none()
    }

    pub(super) fn handle_annotation_message(
        &mut self,
        annotation_message: AnnotationMessage,
    ) -> Task<Message> {
        if matches!(annotation_message, AnnotationMessage::ToggleMode)
            && (self.tab.view_mode != ViewMode::Reader || self.tab.viewer.document().is_none())
        {
            return Task::none();
        }
        let effect = self.tab.annotation.update(annotation_message);
        if effect.recorded_edit {
            self.record_annotation_undo();
        }
        if effect.mode_changed {
            if !self.tab.annotation.mode_open {
                self.gesture.annotation_space_held = false;
            } else {
                self.tab.crop = None;
                self.tab.expand = None;
                // Entering annotation mode: snap popover spring to its initial
                // expanded/hidden target so the whole cluster slides in together.
                let want = self.tab.annotation.should_show_properties();
                self.motion.annotation_popover = crate::motion::Spring::with_spec(
                    if want { 1.0 } else { 0.0 },
                    crate::motion::spring::PANEL,
                );
            }
            self.motion.set_annotation(self.tab.annotation.mode_open);
        } else if self.tab.annotation.mode_open {
            self.motion
                .set_annotation_popover(self.tab.annotation.should_show_properties());
        }
        if effect.focus_text_input {
            return iced::widget::operation::focus(AnnotationState::TEXT_FIELD);
        }
        if effect.focus_document {
            return iced::widget::operation::focus(iced::widget::Id::new("document"));
        }
        Task::none()
    }

    pub(super) fn handle_escape(&mut self) -> Task<Message> {
        if let Some(menu) = self.context_menu.take() {
            if matches!(menu, ui::context_menu::ContextMenu::DocumentTitle { .. })
                && !self.tab_overflow_hovered
                && self.tab_overflow_motion.to > 0.5
            {
                self.tab_overflow_close_at =
                    Some(Instant::now() + std::time::Duration::from_millis(140));
            }
            return Task::none();
        }
        if self.eyedropper.take().is_some() {
            return Task::none();
        }
        if self.pending_link_pick.take().is_some() {
            return Task::none();
        }
        if self.sidebar.editing_outline.take().is_some()
            || self.sidebar.outline_drag.take().is_some()
        {
            return Task::none();
        }
        if self.tab_overflow_motion.value > 0.01 || self.tab_overflow_motion.to > 0.5 {
            self.tab_overflow_hovered = false;
            self.tab_overflow_close_at = None;
            self.tab_overflow_motion
                .retarget(0.0, crate::motion::duration::TAB_DROPDOWN_CLOSE);
            return Task::none();
        }
        if self.presenting() {
            return self.stop_presentation();
        }
        if self.dialog.is_some() {
            return self.handle(Message::DialogClose);
        }
        if self.cancel_sidebar_resize() {
            return Task::none();
        }
        if self.more_open {
            self.close_more_menu();
            return Task::none();
        } else if self.tab.crop.is_some() {
            self.tab.crop = None;
            return Task::none();
        } else if self.tab.expand.is_some() {
            self.tab.expand = None;
            return Task::none();
        } else if self.tab.find.open {
            return self.close_find();
        } else if self.tab.annotation.is_text_editing() {
            if self.tab.annotation.commit_text_edit() {
                self.record_annotation_undo();
            }
            return iced::widget::operation::focus(iced::widget::Id::new("document"));
        } else if self.tab.annotation.cancel_multipoint() {
            return Task::none();
        } else if self.tab.annotation.cancel_drag() {
            self.gesture.annotation_space_held = false;
            return Task::none();
        } else if self.tab.annotation.selected().is_some() {
            self.tab.annotation.clear_selection();
            return Task::none();
        } else if self.tab.annotation.mode_open && self.tab.annotation.active_tool != ToolId::Select
        {
            self.tab
                .annotation
                .update(AnnotationMessage::SelectTool(ToolId::Select));
            return Task::none();
        }

        match self.tab.view_mode {
            ViewMode::Reader => {
                if !self.sidebar.selected_sources.is_empty() {
                    self.sidebar.clear_page_selection();
                } else if self.tab.hand_tool && !self.tab.annotation.mode_open {
                    self.tab.hand_tool = false;
                } else {
                    self.tab.viewer.clear_selection();
                }
            }
            ViewMode::Organizer => self.tab.organizer.clear_selection(),
        }
        Task::none()
    }

    pub(super) fn handle_key_event(&mut self, event: keyboard::Event) -> Task<Message> {
        match event {
            keyboard::Event::KeyPressed { key, modifiers, .. } => self.key_pressed(key, modifiers),
            keyboard::Event::KeyReleased { key, .. } => {
                if matches!(key.as_ref(), Key::Named(Named::Space)) {
                    self.gesture.annotation_space_held = false;
                }
                Task::none()
            }
            keyboard::Event::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers;
                Task::none()
            }
        }
    }

    pub(super) fn try_drop_image_annotation(
        &mut self,
        path: &std::path::Path,
        window_point: Point,
    ) -> bool {
        let canvas = self.viewer_canvas_bounds();
        if !canvas.contains(window_point) {
            return false;
        }
        let local_pt = Point::new(window_point.x - canvas.x, window_point.y - canvas.y);
        let (slot, rect, page_size, target_screen) =
            if let Some((slot, rect, page_size)) = self.tab.viewer.page_at_screen(local_pt) {
                (slot, rect, page_size, local_pt)
            } else {
                let slot = self.current_page();
                let Some((rect, page_size)) = self.tab.viewer.page_geometry(slot) else {
                    return false;
                };
                (slot, rect, page_size, rect.center())
            };
        let Ok((width, height, png)) = crate::annotation::image_store::decode_image_file(path)
        else {
            self.notify(
                self.language
                    .pick("无法读取该图片文件", "Could not decode image file"),
                Tone::Error,
            );
            return true;
        };
        let source = self.tab.viewer_order.source_at(slot);
        let rotation = self.tab.edits.current().rotation_of(source);
        let crop = self
            .tab
            .edits
            .current()
            .crop_of(source)
            .unwrap_or(crate::engine::NormalizedCrop::FULL);
        let view = PageView::new(
            rect,
            Size::new(page_size.width, page_size.height),
            rotation,
            crop,
        );
        if self.tab.annotation.insert_image_annotation(
            source,
            view,
            target_screen,
            width,
            height,
            png,
        ) {
            self.record_annotation_undo();
            self.notify(
                self.language
                    .pick("已插入图片标注", "Inserted image annotation"),
                Tone::Info,
            );
        }
        true
    }

    pub(in crate::app) fn paste_annotation_from_clipboard(&mut self) {
        if !self.tab.annotation.mode_open
            || self.tab.view_mode != ViewMode::Reader
            || self.document().is_none()
            || self.tab.annotation.is_text_editing()
        {
            return;
        }
        let Some(content) = crate::annotation::clipboard::read_clipboard() else {
            return;
        };
        self.insert_clipboard_annotation(content);
    }

    pub(crate) fn insert_clipboard_annotation(
        &mut self,
        content: crate::annotation::clipboard::ClipboardContent,
    ) {
        let slot = self.current_page();
        let Some((rect, page_size)) = self.tab.viewer.page_geometry(slot) else {
            return;
        };
        let vp = self.tab.viewer.viewport();
        let vis_x0 = rect.x.max(0.0);
        let vis_y0 = rect.y.max(0.0);
        let vis_x1 = (rect.x + rect.width).min(vp.width);
        let vis_y1 = (rect.y + rect.height).min(vp.height);
        let screen_center = if vis_x1 > vis_x0 && vis_y1 > vis_y0 {
            Point::new((vis_x0 + vis_x1) * 0.5, (vis_y0 + vis_y1) * 0.5)
        } else {
            rect.center()
        };
        let source = self.tab.viewer_order.source_at(slot);
        let rotation = self.tab.edits.current().rotation_of(source);
        let crop = self
            .tab
            .edits
            .current()
            .crop_of(source)
            .unwrap_or(crate::engine::NormalizedCrop::FULL);
        let view = PageView::new(
            rect,
            Size::new(page_size.width, page_size.height),
            rotation,
            crop,
        );

        match content {
            crate::annotation::clipboard::ClipboardContent::Image { width, height, png } => {
                if self.tab.annotation.insert_image_annotation(
                    source,
                    view,
                    screen_center,
                    width,
                    height,
                    png,
                ) {
                    self.record_annotation_undo();
                    self.notify(
                        self.language
                            .pick("已粘贴图片标注", "Pasted image annotation"),
                        Tone::Info,
                    );
                }
            }
            crate::annotation::clipboard::ClipboardContent::Text(text) => {
                if self.tab.annotation.insert_pasted_text_annotation(
                    source,
                    view,
                    screen_center,
                    text,
                ) {
                    self.record_annotation_undo();
                    self.notify(
                        self.language
                            .pick("已粘贴文本标注", "Pasted text annotation"),
                        Tone::Info,
                    );
                }
            }
        }
    }
}

/// Inserts a newly added bookmark into the outline by page and vertical position
/// (`top` in PDF points from page top) so multiple bookmarks on the same page
/// automatically land in their exact reading order rather than always at the end.
pub(crate) fn insert_outline_item_by_page(
    outline: &mut Vec<engine::OutlineItem>,
    mut item: engine::OutlineItem,
) -> usize {
    let Some(target_page) = item.page else {
        outline.push(item);
        return outline.len() - 1;
    };

    // First, check if there are already bookmarks on `target_page`.
    let same_page_indices: Vec<usize> = outline
        .iter()
        .enumerate()
        .filter(|(_, existing)| existing.page == Some(target_page))
        .map(|(idx, _)| idx)
        .collect();

    if !same_page_indices.is_empty() {
        let new_top = item.top.unwrap_or(0.0);
        // Find the first existing bookmark on the same page located strictly below `new_top`.
        if let Some(&below_idx) = same_page_indices
            .iter()
            .find(|&&idx| outline[idx].top.unwrap_or(0.0) > new_top + 1.0)
        {
            item.depth = outline[below_idx].depth;
            outline.insert(below_idx, item);
            return below_idx;
        }
        let last_same = *same_page_indices.last().unwrap();
        item.depth = outline[last_same].depth;
        let insert_at = last_same + 1;
        outline.insert(insert_at, item);
        return insert_at;
    }

    // Otherwise, place right after the last bookmark belonging to an earlier page.
    let anchor = outline
        .iter()
        .enumerate()
        .rev()
        .find(|(_, existing)| existing.page.is_some_and(|p| p < target_page));
    match anchor {
        Some((idx, existing)) => {
            item.depth = existing.depth;
            let insert_at = idx + 1;
            outline.insert(insert_at, item);
            insert_at
        }
        None => {
            item.depth = outline.first().map_or(0, |first| first.depth);
            outline.insert(0, item);
            0
        }
    }
}

/// Reorders any outline entry freely across the entire bookmark list, normalizing
/// depth to stay structurally valid at the destination position.
pub(crate) fn reorder_outline_item(
    outline: &mut Vec<engine::OutlineItem>,
    from: usize,
    to: usize,
) -> bool {
    if from == to || from >= outline.len() || to >= outline.len() {
        return false;
    }
    let target_depth = outline[to].depth;
    let mut item = outline.remove(from);
    let dest = to.min(outline.len());
    item.depth = target_depth;
    outline.insert(dest, item);
    true
}

fn normalize_outline_title(raw: &str, page_slot: u32, language: Language) -> String {
    let flat: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.is_empty() {
        return match language {
            Language::Zh => format!("第 {} 页", page_slot + 1),
            Language::En => format!("Page {}", page_slot + 1),
        };
    }
    let mut chars = flat.chars();
    let head: String = chars.by_ref().take(80).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}

fn truncate_link_label(cleaned: &str) -> String {
    if cleaned.is_empty() {
        return String::new();
    }
    let mut chars = cleaned.chars();
    let head: String = chars.by_ref().take(24).collect();
    if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    }
}
