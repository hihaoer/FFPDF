//! Primary Elm `update` / `handle` message dispatcher and macOS menu command routing.

mod document_ops;
pub(super) mod input;
mod preferences;
mod view_nav;
mod window_lifecycle;

use super::*;

impl App {
    pub fn update(&mut self, message: Message) -> Task<Message> {
        if matches!(message, Message::Animate(_)) {
            if self.has_pending_engine_events() {
                let produced = self.drain();
                let task = self.handle(message);
                return Task::batch([produced, task]);
            }
            return self.handle(message);
        }

        let page_before = self.current_page();
        let focus_before = self.focus_source();
        let produced = self.drain();
        let task = self.handle(message);

        self.sync_annotation_popover_motion();
        self.sync();

        let page = self.current_page();
        let focus = self.focus_source();

        if page != page_before {
            self.refresh_page_input();
        }
        if focus != focus_before
            && let Some(source) = focus
        {
            self.sidebar
                .reveal_source(source, &self.tab.order, &self.tab.viewer_order);
        }

        let menu_sync = self.sync_menu_task();
        Task::batch([produced, task, menu_sync])
    }

    fn reader_viewport_point(&self, window_point: Point) -> Option<Point> {
        let origin = if self.immersive {
            Point::ORIGIN
        } else {
            let insets = self.reader_insets_at(self.window_size.width);
            Point::new(insets.left, insets.top)
        };
        let size = self.tab.viewer.viewport();
        if size.width <= 0.0 || size.height <= 0.0 {
            return None;
        }
        let local = Point::new(window_point.x - origin.x, window_point.y - origin.y);
        (local.x >= 0.0 && local.y >= 0.0 && local.x <= size.width && local.y <= size.height)
            .then_some(local)
    }

    fn animate_viewer_transition(&mut self, apply: impl FnOnce(&mut Viewer)) {
        let old_zoom = self.tab.viewer.zoom();
        let old_page = self.tab.viewer.current_page();
        let old_rect = self.tab.viewer.page_rect(old_page);
        let transition = ui::transition::Transition::capture(self);
        apply(&mut self.tab.viewer);
        let new_rect = self.tab.viewer.page_rect(old_page);
        let moved = (self.tab.viewer.zoom() - old_zoom).abs() > 0.001
            || (new_rect.x - old_rect.x).abs() > 0.5
            || (new_rect.y - old_rect.y).abs() > 0.5;
        self.view_transition = if moved { transition } else { None };
    }

    pub(crate) fn viewer_canvas_bounds(&self) -> Rectangle {
        if self.immersive || self.presenting() {
            return Rectangle::new(Point::ORIGIN, self.window_size);
        }
        let insets = self.reader_insets_at(self.window_size.width);
        Rectangle {
            x: insets.left,
            y: insets.top,
            width: (self.window_size.width - insets.left - insets.right).max(0.0),
            height: (self.window_size.height - insets.top - insets.bottom).max(0.0),
        }
    }

    pub(super) fn handle(&mut self, message: Message) -> Task<Message> {
        if self.presenting()
            && matches!(
                &message,
                Message::ToggleImmersive
                    | Message::SetReadingLayout(_)
                    | Message::SetView(_)
                    | Message::Annotation(_)
            )
        {
            return Task::none();
        }
        if self.context_menu.is_some()
            && !matches!(
                &message,
                Message::Animate(_)
                    | Message::Engine
                    | Message::Tick(_)
                    | Message::Frame(_)
                    | Message::ToolbarHover { .. }
                    | Message::TabHover { .. }
                    | Message::TabOverflowHover(_)
                    | Message::SidebarPagesFrame { .. }
                    | Message::OrganizerFrame { .. }
                    | Message::SidebarScrolled(_)
                    | Message::WindowFocus(_)
                    | Message::WindowSize(_)
                    | Message::WindowMaximized { .. }
                    | Message::ScaleFactor(_)
                    | Message::Key(keyboard::Event::ModifiersChanged(_))
                    | Message::ContextMenuAction(_)
                    | Message::SidebarPageContextMenu { .. }
                    | Message::SidebarGapClicked { .. }
                    | Message::OutlineRowRightClicked { .. }
                    | Message::TitleRightClicked { .. }
                    | Message::EyedropperTick
                    | Message::Viewer(
                        Interaction::ContextMenu { .. }
                            | Interaction::Hovered { .. }
                            | Interaction::Released
                            | Interaction::Resized(_)
                    )
                    | Message::Escape
            )
        {
            self.context_menu = None;
        }
        if matches!(
            message,
            Message::Save | Message::SaveAs | Message::WindowAction(WindowAction::Close)
        ) {
            self.close_more_menu();
        }
        let is_tiny_transition_scroll_jitter = matches!(
            &message,
            Message::Viewer(
                Interaction::Scrolled { dx, dy } | Interaction::TrackpadScrolled { dx, dy }
            ) if dx.abs() + dy.abs() < 6.0
        ) && self.view_transition.as_ref().is_some_and(
            |transition| transition.progress.started.elapsed() < Duration::from_millis(180),
        );
        if is_tiny_transition_scroll_jitter {
            return Task::none();
        }
        if matches!(
            &message,
            Message::SelectTab(_) | Message::CloseTab(_) | Message::CloseDocument
        ) {
            self.pending_link_pick = None;
        }
        if matches!(
            &message,
            Message::Viewer(
                Interaction::Scrolled { .. }
                    | Interaction::TrackpadScrolled { .. }
                    | Interaction::Panned { .. }
                    | Interaction::Zoomed { .. }
                    | Interaction::Pressed { .. }
                    | Interaction::Dragged { .. }
                    | Interaction::ScrolledTo { .. }
                    | Interaction::ScrolledXTo { .. }
                    | Interaction::ContextMenu { .. }
            ) | Message::SelectTab(_)
                | Message::CloseTab(_)
                | Message::CloseDocument
                | Message::GoTo(_)
                | Message::NavigateBack
                | Message::NavigateForward
                | Message::SetView(_)
        ) {
            self.hovered_sticky = None;
            self.hovered_link = None;
        }
        if matches!(
            &message,
            Message::Viewer(
                Interaction::Scrolled { .. }
                    | Interaction::TrackpadScrolled { .. }
                    | Interaction::Panned { .. }
                    | Interaction::Zoomed { .. }
                    | Interaction::Pressed { .. }
                    | Interaction::Dragged { .. }
                    | Interaction::ScrolledTo { .. }
                    | Interaction::ScrolledXTo { .. }
            ) | Message::TrackpadGesture(native_window::TrackpadGesture::Magnify { .. })
                | Message::OrganizerScrolled(_)
                | Message::OrganizerTrackpadWheel(_)
                | Message::OrganizerScrolledTo(_)
                | Message::OrganizerClicked { .. }
                | Message::ZoomTo(_)
                | Message::ZoomStep(_)
                | Message::ZoomReset
                | Message::Rotate(_)
                | Message::DeletePages
        ) {
            self.view_transition = None;
        }
        match message {
            // Every update takes in what the engine has produced.
            Message::Engine => Task::none(),
            Message::Animate(now) => self.handle_animate(now),
            Message::ToolbarHover { control, hovered } => {
                self.handle_toolbar_hover(control, hovered);
                Task::none()
            }
            Message::ExternalActivate(command) => {
                let _ = self.focus_open_document(&command.document);
                Task::none()
            }
            Message::MenuCommand(command) => self.handle_menu_command(command),
            Message::TrackpadGesture(gesture) => {
                self.handle_trackpad_gesture(gesture);
                Task::none()
            }
            Message::Viewer(interaction) => self.handle_viewer_interaction(interaction),
            Message::Annotation(annotation_message) => {
                self.handle_annotation_message(annotation_message)
            }
            Message::ContextMenuAction(action) => self.handle_context_menu_action(action),
            Message::TitleRightClicked {
                path,
                tab_index,
                window_at,
            } => {
                self.close_more_menu();
                self.tab_overflow_close_at = None;
                self.context_menu = Some(ui::context_menu::ContextMenu::DocumentTitle {
                    window_at,
                    path,
                    tab_index,
                });
                Task::none()
            }
            Message::CancelLinkPick => {
                self.pending_link_pick = None;
                Task::none()
            }
            Message::ToggleHandTool => self.handle_toggle_hand_tool(),
            Message::ToggleImmersive => {
                self.handle_toggle_immersive();
                Task::none()
            }
            Message::PresentationMouseMoved => {
                self.presentation_mouse_moved();
                Task::none()
            }
            Message::SetReadingLayout(double_page) => {
                self.change_view(ViewMode::Reader, Some(double_page));
                Task::none()
            }
            Message::SetView(mode) => {
                self.handle_set_view(mode);
                Task::none()
            }
            Message::OrganizerFrame {
                size,
                bounds,
                animating,
            } => {
                self.handle_organizer_frame(size, bounds, animating);
                Task::none()
            }
            Message::OrganizerScrolled(delta) => {
                if self.hidden.scroll_mode == ScrollMode::Direct {
                    self.tab
                        .organizer
                        .scroll_by(delta, self.tab.viewer.page_count());
                } else {
                    self.tab
                        .organizer
                        .wheel_by(delta, self.tab.viewer.page_count());
                }
                Task::none()
            }
            Message::OrganizerTrackpadWheel(delta) => {
                self.tab.organizer.wheel_by_trackpad(
                    delta,
                    self.tab.viewer.page_count(),
                    native_window::current_scroll_phase(),
                );
                Task::none()
            }
            Message::OrganizerScrolledTo(offset) => {
                self.tab
                    .organizer
                    .scroll_to(offset, self.tab.viewer.page_count());
                Task::none()
            }
            Message::OrganizerClicked {
                slot,
                modifiers,
                double_click,
            } => {
                self.handle_organizer_clicked(slot, modifiers, double_click);
                Task::none()
            }
            Message::OrganizerDrag {
                source,
                slot,
                scroll,
                clone,
                commit,
            } => {
                self.handle_organizer_drag(source, slot, scroll, clone, commit);
                Task::none()
            }
            Message::SidebarPagesFrame {
                size,
                bounds,
                animating,
            } => {
                self.handle_sidebar_pages_frame(size, bounds, animating);
                Task::none()
            }
            Message::SidebarPageClicked { source } => {
                self.sidebar.clear_page_selection();
                self.sidebar.selection_anchor = Some(source);
                self.jump(navigation::Destination::Source(source));
                Task::none()
            }
            Message::SidebarPageSelect { source, modifiers } => {
                let current = self.current_source();
                self.sidebar
                    .select_page(source, current, modifiers, &self.tab.order);
                Task::none()
            }
            Message::SidebarPageContextMenu { source, window_at } => {
                if !self.document_busy() && self.document().is_some() {
                    let Some(anchor_slot) = self.edit_slot(source) else {
                        return Task::none();
                    };
                    if !self.sidebar.selected_sources.contains(&source) {
                        self.sidebar.selected_sources.clear();
                        self.sidebar.selected_sources.insert(source);
                        self.sidebar.selection_anchor = Some(source);
                    }
                    let mut slots: Vec<u32> = self
                        .sidebar
                        .selected_sources
                        .iter()
                        .filter_map(|s| self.edit_slot(*s))
                        .collect();
                    slots.sort_unstable();
                    if slots.is_empty() {
                        slots.push(anchor_slot);
                    }
                    let page_count = self.tab.viewer.page_count() as usize;
                    let can_delete = !slots.is_empty() && slots.len() < page_count;
                    self.context_menu = Some(ui::context_menu::ContextMenu::SidebarPage {
                        window_at,
                        anchor_slot,
                        slots,
                        can_delete,
                    });
                }
                Task::none()
            }
            Message::SidebarGapClicked { slot, window_at } => {
                if !self.document_busy() && self.document().is_some() {
                    self.context_menu = Some(ui::context_menu::ContextMenu::PageInsert {
                        window_at,
                        slot: slot.min(self.tab.viewer.page_count()),
                    });
                }
                Task::none()
            }
            Message::InsertFileTo {
                doc,
                serial,
                slot,
                path,
            } => {
                self.handle_insert_file_to(doc, serial, slot, path);
                Task::none()
            }
            Message::SidebarPageDrag {
                source,
                slot,
                scroll,
                clone,
                commit,
            } => {
                self.handle_sidebar_page_drag(source, slot, scroll, clone, commit);
                Task::none()
            }
            Message::SidebarStopWheel => {
                self.sidebar.stop_scroll();
                Task::none()
            }
            Message::SidebarResize(resize) => {
                self.handle_sidebar_resize(resize);
                Task::none()
            }
            Message::SidebarWheel(delta) => {
                if self.hidden.scroll_mode == ScrollMode::Direct {
                    if self.sidebar.tab == sidebar::Tab::Outline {
                        return self.sidebar.scroll_outline_by(delta);
                    }
                    self.sidebar
                        .scroll_by(delta, &self.tab.order, &self.tab.viewer_order);
                } else {
                    self.sidebar
                        .wheel_by(delta, &self.tab.order, &self.tab.viewer_order);
                }
                Task::none()
            }
            Message::SidebarTrackpadWheel(delta) => {
                if self.hidden.scroll_mode == ScrollMode::Direct {
                    if self.sidebar.tab == sidebar::Tab::Outline {
                        return self.sidebar.scroll_outline_by(delta);
                    }
                    self.sidebar
                        .scroll_by(delta, &self.tab.order, &self.tab.viewer_order);
                    return Task::none();
                }
                self.sidebar.wheel_by_trackpad(
                    delta,
                    &self.tab.order,
                    &self.tab.viewer_order,
                    native_window::current_scroll_phase(),
                )
            }
            Message::SidebarPagesScrolled(delta) => {
                self.sidebar
                    .scroll_by(delta, &self.tab.order, &self.tab.viewer_order);
                Task::none()
            }
            Message::GridSize(track) => {
                self.handle_grid_size(track);
                Task::none()
            }
            Message::DragWindow => native_window::drag_window_task(),
            Message::WindowSize(size) => self.handle_window_size(size),
            Message::WindowMaximized {
                revision,
                maximized,
            } => {
                self.handle_window_maximized(revision, maximized);
                Task::none()
            }
            Message::WindowAction(action) => self.handle_window_action(action),
            Message::OpenDialog => self.handle_open_dialog(),
            Message::Open(path) => {
                if let Some(path) = path {
                    self.request_open(path)
                } else {
                    Task::none()
                }
            }
            Message::ToggleSidebar => {
                self.handle_toggle_sidebar();
                Task::none()
            }
            Message::ShowTab(tab) => {
                self.handle_show_tab(tab);
                Task::none()
            }
            Message::ToggleOutline(index) => {
                let doc = self.document().cloned();
                self.sidebar.toggle(doc.as_deref(), index);
                Task::none()
            }
            Message::ExpandAllOutline => {
                let doc = self.document().cloned();
                if let Some(doc) = doc.as_deref() {
                    self.sidebar.expand_all_outline(doc);
                }
                self.sidebar.outline_scroll_task()
            }
            Message::CollapseAllOutline => {
                let doc = self.document().cloned();
                if let Some(doc) = doc.as_deref() {
                    self.sidebar.collapse_all_outline(doc);
                }
                self.sidebar.outline_scroll_task()
            }
            Message::GoToOutline(index) => {
                self.handle_go_to_outline(index);
                Task::none()
            }
            Message::AddCurrentPageOutline => self.handle_add_current_page_outline(),
            Message::RemoveOutlineItem(index) => {
                self.handle_remove_outline_item(index);
                Task::none()
            }
            Message::OutlineRowPressed(index) => self.handle_outline_row_pressed(index),
            Message::OutlineRowRightClicked { index, window_at } => {
                if self.document().is_some_and(|d| index < d.outline.len()) {
                    self.context_menu =
                        Some(ui::context_menu::ContextMenu::OutlineItem { window_at, index });
                }
                Task::none()
            }
            Message::OutlineRenameStart(index) => self.handle_outline_rename_start(index),
            Message::OutlineRenameInput(value) => {
                if let Some((_, draft)) = &mut self.sidebar.editing_outline {
                    *draft = value;
                }
                Task::none()
            }
            Message::OutlineRenameCommit => {
                self.handle_outline_rename_commit();
                Task::none()
            }
            Message::OutlineRenameCancel => {
                self.sidebar.editing_outline = None;
                Task::none()
            }
            Message::OutlineDragStart(index) => {
                if self.document().is_some_and(|d| index < d.outline.len()) {
                    self.sidebar.editing_outline = None;
                    self.sidebar.outline_drag = Some((index, index));
                }
                Task::none()
            }
            Message::OutlineDragHover(target) => {
                if let Some((from, _)) = self.sidebar.outline_drag
                    && self
                        .document()
                        .is_some_and(|doc| target < doc.outline.len())
                {
                    self.sidebar.outline_drag = Some((from, target));
                }
                Task::none()
            }
            Message::OutlineDragRelease => {
                self.handle_outline_drag_release();
                Task::none()
            }
            Message::SelectHighlightPresetSlot(index) => {
                self.handle_select_highlight_preset_slot(index);
                Task::none()
            }
            Message::SetHighlightPresetHsv { index, h, s, v } => {
                self.handle_set_highlight_preset_hsv(index, h, s, v);
                Task::none()
            }
            Message::HighlightPresetHexInput { index, hex } => {
                self.handle_highlight_preset_hex_input(index, hex);
                Task::none()
            }
            Message::ResetHighlightPresetColors => {
                self.handle_reset_highlight_preset_colors();
                Task::none()
            }
            Message::SelectTextColorPresetSlot(index) => {
                self.handle_select_text_color_preset_slot(index);
                Task::none()
            }
            Message::SetTextColorPresetHsv { index, h, s, v } => {
                self.handle_set_text_color_preset_hsv(index, h, s, v);
                Task::none()
            }
            Message::TextColorPresetHexInput { index, hex } => {
                self.handle_text_color_preset_hex_input(index, hex);
                Task::none()
            }
            Message::ResetTextColorPresetColors => {
                self.handle_reset_text_color_preset_colors();
                Task::none()
            }
            Message::StartEyedropper(target) => {
                self.handle_start_eyedropper(target);
                Task::none()
            }
            Message::EyedropperTick => {
                self.handle_eyedropper_tick();
                Task::none()
            }
            Message::CancelEyedropper => {
                self.eyedropper = None;
                Task::none()
            }
            Message::GoTo(page) => {
                self.jump(navigation::Destination::LoadedSlot { page, top: None });
                Task::none()
            }
            Message::NavigateBack => {
                self.handle_navigate_back();
                Task::none()
            }
            Message::NavigateForward => {
                self.handle_navigate_forward();
                Task::none()
            }
            Message::SidebarScrolled(viewport) => {
                self.handle_sidebar_scrolled(viewport);
                Task::none()
            }
            Message::PageInput(value) => {
                self.tab.page_input = value.chars().filter(char::is_ascii_digit).take(7).collect();
                Task::none()
            }
            Message::PageSubmit => self.handle_page_submit(),
            Message::ZoomTo(zoom) => {
                if self.tab.view_mode == ViewMode::Reader {
                    self.tab.viewer.zoom_to(zoom, None);
                }
                Task::none()
            }
            Message::ZoomStep(step) => {
                if self.tab.view_mode == ViewMode::Reader && self.tab.viewer.document().is_some() {
                    self.tab.viewer.zoom_step(step);
                }
                Task::none()
            }
            Message::ZoomReset => {
                self.tab.viewer.zoom_to(1.0, None);
                Task::none()
            }
            Message::Fit(fit) => {
                self.handle_fit(fit);
                Task::none()
            }
            Message::Undo => {
                self.perform_undo();
                Task::none()
            }
            Message::Redo => {
                self.perform_redo();
                Task::none()
            }
            Message::Rotate(quarter_turns) => {
                self.handle_rotate(quarter_turns);
                Task::none()
            }
            Message::CropToggle => {
                self.handle_crop_toggle();
                Task::none()
            }
            Message::CropUpdate(rect) => {
                if let Some(session) = &mut self.tab.crop {
                    session.rect = rect;
                }
                Task::none()
            }
            Message::CropScope(scope) => {
                if let Some(session) = &mut self.tab.crop {
                    session.scope = scope;
                }
                Task::none()
            }
            Message::CropReset => {
                self.handle_crop_reset();
                Task::none()
            }
            Message::CropApply => {
                self.handle_crop_apply();
                Task::none()
            }
            Message::CropCancel => {
                self.tab.crop = None;
                Task::none()
            }
            Message::ExpandToggle => {
                self.handle_expand_toggle();
                Task::none()
            }
            Message::ExpandScope(scope) => {
                if let Some(session) = &mut self.tab.expand {
                    session.scope = scope;
                }
                Task::none()
            }
            Message::ExpandRangeInput(raw) => {
                if let Some(session) = &mut self.tab.expand {
                    session.range_input = raw;
                }
                Task::none()
            }
            Message::ExpandDirection(dir) => {
                if let Some(session) = &mut self.tab.expand {
                    session.direction = dir;
                }
                Task::none()
            }
            Message::ExpandRatio(ratio) => {
                if let Some(session) = &mut self.tab.expand {
                    session.ratio = ratio.clamp(ui::expand::MIN_RATIO, ui::expand::MAX_RATIO);
                }
                Task::none()
            }
            Message::ExpandReset => {
                self.handle_expand_reset();
                Task::none()
            }
            Message::ExpandApply => {
                self.handle_expand_apply();
                Task::none()
            }
            Message::ExpandCancel => {
                self.tab.expand = None;
                Task::none()
            }
            Message::InsertBlankPage => {
                self.handle_insert_blank_page();
                Task::none()
            }
            Message::ShowInsertBlankDialog => {
                self.show_dialog(dialog::Kind::InsertBlankPages);
                Task::none()
            }
            Message::ShowDeletePagesDialog => {
                if self.can_delete() {
                    self.show_dialog(dialog::Kind::DeletePages);
                }
                Task::none()
            }
            Message::DeletePages => {
                self.handle_delete_pages();
                Task::none()
            }
            Message::DialogBlankPosition(pos) => {
                self.dialog_blank_position(pos);
                Task::none()
            }
            Message::DialogBlankAfterPage(raw) => {
                self.dialog_blank_after_page(raw);
                Task::none()
            }
            Message::DialogBlankCount(count) => {
                self.dialog_blank_count(count);
                Task::none()
            }
            Message::DialogBlankPaper(paper) => {
                self.dialog_blank_paper(paper);
                Task::none()
            }
            Message::Extract => self.handle_extract(),
            Message::ExtractTo {
                doc,
                serial,
                path,
                pages,
            } => {
                self.handle_extract_to(doc, serial, path, pages);
                Task::none()
            }
            Message::Save => self.handle_save(),
            Message::CloseDocument => self.handle_close_document(),
            Message::SaveAs => self.handle_save_as(),
            Message::SaveTo { doc, serial, path } => {
                self.handle_save_to(doc, serial, path);
                Task::none()
            }
            Message::Compact => {
                self.show_dialog(dialog::Kind::Compress);
                Task::none()
            }
            Message::ShowUnlockDialog => {
                self.show_dialog(dialog::Kind::UnlockPdf);
                Task::none()
            }
            Message::DialogUnlockPickInput => self.dialog_unlock_pick_input(),
            Message::DialogUnlockInputPicked { serial, path } => {
                self.dialog_unlock_input_picked(serial, path);
                Task::none()
            }
            Message::DialogUnlockUseCurrent => {
                self.dialog_unlock_use_current();
                Task::none()
            }
            Message::DialogUnlockPassword(pw) => {
                if let Some(dialog) = &mut self.dialog
                    && dialog.kind == dialog::Kind::UnlockPdf
                {
                    dialog.unlock_password = pw;
                    dialog.unlock_result = None;
                }
                Task::none()
            }
            Message::DialogUnlockToggleEncryption(value) => {
                if let Some(dialog) = &mut self.dialog
                    && dialog.kind == dialog::Kind::UnlockPdf
                {
                    dialog.unlock_remove_encryption = value;
                    dialog.unlock_result = None;
                }
                Task::none()
            }
            Message::DialogUnlockToggleSignatures(value) => {
                if let Some(dialog) = &mut self.dialog
                    && dialog.kind == dialog::Kind::UnlockPdf
                {
                    dialog.unlock_remove_signatures = value;
                    if !value {
                        dialog.unlock_remove_sig_appearances = false;
                    }
                    dialog.unlock_result = None;
                }
                Task::none()
            }
            Message::DialogUnlockToggleSigAppearances(value) => {
                if let Some(dialog) = &mut self.dialog
                    && dialog.kind == dialog::Kind::UnlockPdf
                {
                    dialog.unlock_remove_sig_appearances = value;
                    dialog.unlock_result = None;
                }
                Task::none()
            }
            Message::DialogUnlockSavePicked { serial, path } => {
                self.dialog_unlock_save_picked(serial, path)
            }
            Message::DialogUnlockFinished { serial, result } => {
                self.dialog_unlock_finished(serial, result);
                Task::none()
            }
            Message::DialogUnlockOpenOutput(path) => {
                self.dialog_close();
                self.open(path);
                Task::none()
            }
            Message::LeaveChoice(choice) => self.handle_leave_choice(choice),
            Message::DialogIgnore => Task::none(),
            Message::DialogClose => {
                self.dialog_close();
                Task::none()
            }
            Message::DialogFormat(format) => {
                self.dialog_format(format);
                Task::none()
            }
            Message::DialogScope(scope) => {
                self.dialog_scope(scope);
                Task::none()
            }
            Message::DialogPageRangeInput(raw) => {
                self.dialog_page_range_input(raw);
                Task::none()
            }
            Message::DialogToggleExportPage(page) => {
                self.dialog_toggle_export_page(page);
                Task::none()
            }
            Message::DialogExportPagesPreset(preset) => {
                self.dialog_export_pages_preset(preset);
                Task::none()
            }
            Message::DialogScale(scale) => {
                self.dialog_scale(scale);
                Task::none()
            }
            Message::DialogImagePdf(value) => {
                self.dialog_image_pdf(value);
                Task::none()
            }
            Message::DialogDpi(dpi) => {
                self.dialog_dpi(dpi);
                Task::none()
            }
            Message::DialogQuality(quality) => {
                self.dialog_quality(quality);
                Task::none()
            }
            Message::DialogConfirm => self.dialog_confirm(),
            Message::DialogDestination {
                doc,
                serial,
                operation,
                pages,
                path,
            } => {
                self.dialog_destination(doc, serial, operation, pages, path);
                Task::none()
            }
            Message::ToggleMore => {
                self.handle_toggle_more();
                Task::none()
            }
            Message::SetRecentMenu(open) => {
                self.recent_menu_open = self.more_open && open;
                Task::none()
            }
            Message::OpenRecent(path) => {
                self.close_more_menu();
                self.request_open(path)
            }
            Message::ClearRecentFiles => {
                self.handle_clear_recent_files();
                Task::none()
            }
            Message::ShowSettings => {
                self.show_dialog(dialog::Kind::Settings);
                Task::none()
            }
            Message::ShowAbout => {
                self.show_dialog(dialog::Kind::About);
                Task::none()
            }
            Message::ShowHiddenOptions => {
                self.show_dialog(dialog::Kind::HiddenOptions);
                Task::none()
            }
            Message::SetChromeStyle(style) => self.handle_set_chrome_style(style),
            Message::SetFontRendering(rendering) => {
                self.handle_set_font_rendering(rendering);
                Task::none()
            }
            Message::SetWheelBehavior(behavior) => {
                self.handle_set_wheel_behavior(behavior);
                Task::none()
            }
            Message::SetAccentStyle(accent) => {
                self.handle_set_accent_style(accent);
                Task::none()
            }
            Message::SetMarginNoteExpandAll(expand_all) => {
                self.handle_set_margin_note_expand_all(expand_all);
                Task::none()
            }
            Message::SetMarginNoteExpandMode(mode) => {
                self.handle_set_margin_note_expand_mode(mode);
                Task::none()
            }
            Message::SetTabBarMode(mode) => {
                self.handle_set_tab_bar_mode(mode);
                Task::none()
            }
            Message::SetScrollMode(mode) => {
                self.handle_set_scroll_mode(mode);
                Task::none()
            }
            Message::TabOverflowHover(hovered) => {
                self.handle_tab_overflow_hover(hovered);
                Task::none()
            }
            Message::TabOverflowToggle => {
                self.handle_tab_overflow_toggle();
                Task::none()
            }
            Message::TabOverflowPress(index) => self.tab_overflow_press(index),
            Message::TabOverflowSelect(index) => self.select_tab_from_overflow(index),
            Message::ToggleRemember => {
                self.handle_toggle_remember();
                Task::none()
            }
            Message::ToggleOpenInTabs => {
                self.handle_toggle_open_in_tabs();
                Task::none()
            }
            Message::WindowFocus(focused) => {
                self.handle_window_focus(focused);
                Task::none()
            }
            Message::OpenExternal(path) => self.handle_open_external(path),
            Message::ClearReading => {
                self.handle_clear_reading();
                Task::none()
            }
            Message::OpenProject(releases) => {
                self.handle_open_project(releases);
                Task::none()
            }
            Message::OpenExternalUrl(url) => {
                if let Some(address) = web::Address::parse(&url) {
                    address.open();
                }
                Task::none()
            }
            Message::ToggleAboutLicense => {
                self.about_license_expanded = !self.about_license_expanded;
                Task::none()
            }
            Message::CheckUpdates => self.handle_check_updates(),
            Message::UpdateCheckFinished(state) => {
                self.handle_update_check_finished(state);
                Task::none()
            }
            Message::DefaultPdf => Task::perform(
                async { crate::web::default_pdf().map_err(|e| e.to_string()) },
                Message::DefaultPdfResult,
            ),
            Message::DefaultPdfResult(result) => {
                self.handle_default_pdf_result(result);
                Task::none()
            }
            Message::Export => {
                self.show_dialog(dialog::Kind::Export);
                Task::none()
            }
            Message::Print => self.handle_print(),
            Message::CancelPrint => {
                self.handle_cancel_print();
                Task::none()
            }
            Message::PrintOwner { owner, doc, serial } => {
                self.handle_print_owner(owner, doc, serial)
            }
            Message::PrintTarget {
                doc,
                serial,
                target,
            } => {
                self.handle_print_target(doc, serial, target);
                Task::none()
            }
            Message::SetTheme(mode) => self.handle_set_theme(mode),
            Message::SystemThemeChanged(mode) => self.handle_system_theme_changed(mode),
            Message::SetLanguage(language) => {
                self.handle_set_language(language);
                Task::none()
            }
            Message::Find => {
                self.close_more_menu();
                self.set_view(ViewMode::Reader);
                self.open_find()
            }
            Message::FindInput(query) => {
                self.tab.find.query = query;
                self.search();
                Task::none()
            }
            Message::FindSubmit => self.handle(Message::FindStep(step_match(&self.modifiers))),
            Message::FindStep(direction) => {
                let before = self.current_spot();
                self.tab.viewer.step_match(direction);
                self.record_navigation_if_moved(before);
                Task::none()
            }
            Message::Escape => self.handle_escape(),
            Message::Key(event) => self.handle_key_event(event),
            Message::FileHovered(path) => self.handle_file_hovered(path),
            Message::FileHoverLeft => {
                self.handle_file_hover_left();
                Task::none()
            }
            Message::ExternalPoll => {
                if self.external_drop.hovering {
                    external_position_task(None)
                } else {
                    Task::none()
                }
            }
            Message::ExternalPosition(point) => {
                if self.external_drop.hovering {
                    self.update_drop_target(point, true);
                }
                Task::none()
            }
            Message::FileDropped(path) => external_position_task(Some(path)),
            Message::DropAt { path, point } => self.handle_drop_at(path, point),
            Message::ScaleFactor(scale_factor) => {
                self.set_scale_factor(scale_factor);
                self.shape_or_prepare_window_task()
            }
            Message::Tick(now) => self.handle_tick(now),
            Message::Frame(now) => self.scroll_test_frame(now),
            Message::DismissToast => {
                self.toast = None;
                Task::none()
            }
            Message::SelectTab(index) => self.select_tab(index),
            Message::CloseTab(index) => self.request_close_tab(index),
            Message::StepTab(delta) => self.step_tab(delta),
            Message::TabHover { index, hovered } => {
                self.handle_tab_hover(index, hovered);
                Task::none()
            }
            Message::TabPress(index) => self.tab_press(index),
            Message::TabDragMove(position) => {
                self.tab_drag_move(position);
                Task::none()
            }
            Message::TabDragRelease => self.tab_drag_release(),
            Message::MergeAllWindows => self.merge_all_windows(),
            Message::Screenshot(shot) => self.handle_screenshot(shot),
        }
    }
}
