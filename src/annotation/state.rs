//! Annotation mode state, per-page vector storage, undo/redo history,
//! inline text editing, and sub-message handling.
//!
//! Pointer hit-testing, drag state transitions, and hover cursors live in [`pointer`].

mod pointer;
#[cfg(test)]
mod tests;

pub use pointer::make_page_hit;

use std::collections::HashMap;

use iced::Point;
use iced::widget::text_editor;

use crate::engine::Granularity;

use super::bubble::{BubbleMetrics, body_tl_for_tip, layout_bubble_with_font};
use super::color::{ColorPaletteState, ColorTarget};
use super::geometry::{NormPoint, PageView, VisPoint, VisRect};
use super::history::{AnnotationCommand, AnnotationHistory, CoalesceKind};
use super::interaction::{ActiveDrag, ActiveTextEdit, MultiPointDraft, PageHit, TextEditTarget};
use super::model::{
    AnchorSide, Annotation, AnnotationId, AnnotationStyle, EndpointStyle, FontChoice, LayerAction,
    PageSourceId, RectBorderStyle, Shape, StrokePattern, TextKind, TextMarkupKind,
};
use super::pdf_sync::LoadedDocumentAnnotations;
use super::rasterize::AnnotationExportSnapshot;
use super::tool::{ToolDescriptor, ToolId};
use crate::engine::NormalizedCrop;

/// Self-contained messages routed from `app::Message::Annotation`.
#[derive(Debug, Clone)]
pub enum AnnotationMessage {
    ToggleMode,
    SelectTool(ToolId),
    /// Click coming from a vertical rail tool button: selects the tool and expands
    /// its properties popover, or toggles the popover collapsed/expanded when
    /// clicking the already-active tool again.
    RailToolClicked(ToolId),
    ToggleVisible,
    SetColorFor {
        target: ColorTarget,
        rgba: [f32; 4],
    },
    ToggleCustomColor(ColorTarget),
    SetColorHsv {
        target: ColorTarget,
        h: f32,
        s: f32,
        v: f32,
    },
    CustomHexInput {
        target: ColorTarget,
        hex: String,
    },
    SetStrokeWidth(f32),
    SetCornerRadius(f32),
    SetStrokePattern(StrokePattern),
    SetDashScale(f32),
    SetRectBorder(RectBorderStyle),
    SetStartCap(EndpointStyle),
    SetEndCap(EndpointStyle),
    SwapArrowCaps,
    ReorderSelected(LayerAction),
    SetOpacity(f32),
    ToggleFill(bool),
    SetFontSize(f32),
    SetFontFamily(FontChoice),
    DeleteSelected,
    DeleteActiveTextEdit,
    TextEditAction(text_editor::Action),
    TextEditSubmit,
    /// Swallows background clicks on floating annotation panels so they do not
    /// leak into the underlying document viewer.
    SurfaceCaptured,
}

/// Outcome returned by [`AnnotationState::update`] so `App` can drive motion,
/// focus, and unified undo timeline without reaching into annotation internals.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UpdateEffect {
    pub mode_changed: bool,
    pub recorded_edit: bool,
    pub focus_text_input: bool,
    pub focus_document: bool,
}

/// Outcome returned by [`AnnotationState::pointer_down`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointerDownOutcome {
    pub consumed: bool,
    pub focus_text_input: bool,
    pub recorded_edit: bool,
}

/// Lightweight hover info for a collapsed [`Shape::StickyNote`] badge in reader mode.
#[derive(Debug, Clone)]
pub struct HoveredStickyNote {
    #[allow(dead_code)]
    pub source: PageSourceId,
    #[allow(dead_code)]
    pub id: AnnotationId,
    pub content: String,
    pub badge_screen: iced::Rectangle,
    pub style: AnnotationStyle,
}

/// Lightweight hit info for an in-document [`Shape::InternalLink`].
#[derive(Debug, Clone)]
pub struct HoveredInternalLink {
    #[allow(dead_code)]
    pub source: PageSourceId,
    pub id: AnnotationId,
    pub quads: Vec<(NormPoint, NormPoint)>,
    pub target_source: PageSourceId,
    pub target_top_norm: f32,
    pub target_label: String,
    pub anchor_screen: iced::Point,
}

/// Outcome returned by [`AnnotationState::pointer_up`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PointerUpOutcome {
    pub recorded_edit: bool,
    pub focus_text_input: bool,
    /// Set when a `Move` or `ResizeBox` drag committed on `(source, id)` so the
    /// viewer can automatically widen the page if a note/text box overflowed.
    pub moved_or_resized: Option<(PageSourceId, AnnotationId)>,
}

/// Application-owned state for the annotation subsystem.
#[derive(Debug)]
pub struct AnnotationState {
    /// Whether annotation mode (and the right-hand vertical toolbar) is open.
    pub mode_open: bool,
    /// Global visibility toggle shared by Reader, Presentation, Print, and Export.
    pub visible: bool,
    /// Currently active annotation tool.
    pub active_tool: ToolId,
    /// Future-ready color system state (recent custom colors, Stroke/Fill target).
    pub color_palette: ColorPaletteState,
    /// Per-tool remembered visual styles.
    styles: HashMap<ToolId, AnnotationStyle>,
    /// Committed annotations bucketed by stable [`PageSourceId`].
    annotations: HashMap<PageSourceId, Vec<Annotation>>,
    /// Saved original-content-to-total-width ratios (`0.1..0.99`) loaded from the
    /// PDF's index attachment so widened margin-note pages are not widened again on reopen.
    page_margin_splits: HashMap<PageSourceId, f32>,
    /// Globally unique selected annotation `(page_source, annotation_id)`.
    selected: Option<(PageSourceId, AnnotationId)>,
    /// In-flight drawing / moving / resizing drag state.
    drag: Option<ActiveDrag>,
    /// Active multi-click Polygon / Curve drawing draft (persists across clicks until closed or finished).
    multipoint: Option<MultiPointDraft>,
    /// Active inline native-IME text editor overlay (for `ToolId::Text`).
    text_edit: Option<ActiveTextEdit>,
    /// Command-pattern Undo/Redo history stack.
    history: AnnotationHistory,
    /// Last saved value of [`Self::visible`] so toggling visibility marks dirty when annotations exist.
    saved_visible: bool,
    /// Monotonic ID generator for new annotations.
    next_id: u64,
    /// Remembers whether annotation mode was open before switching to Organizer.
    reader_mode_open: bool,
    /// Session-only collapsed state of the floating properties popover, shared
    /// across all tools while annotation mode stays open and reset when exiting.
    pub properties_collapsed: bool,
    /// Last tool that displayed a properties popover, retained briefly so the
    /// card can smoothly tuck into the rail even when switching to `ToolId::Select`.
    last_popover_tool: Option<ToolId>,
}

impl Default for AnnotationState {
    fn default() -> Self {
        Self {
            mode_open: false,
            visible: true,
            active_tool: ToolId::Select,
            color_palette: ColorPaletteState::default(),
            styles: HashMap::new(),
            annotations: HashMap::new(),
            page_margin_splits: HashMap::new(),
            selected: None,
            drag: None,
            multipoint: None,
            text_edit: None,
            history: AnnotationHistory::default(),
            saved_visible: true,
            next_id: 1,
            reader_mode_open: false,
            properties_collapsed: false,
            last_popover_tool: None,
        }
    }
}

impl AnnotationState {
    /// Widget ID for focusing the inline text annotation input.
    pub const TEXT_FIELD: &'static str = "annotation-text-input";

    pub(super) fn allocate_id(&mut self) -> AnnotationId {
        let id = AnnotationId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn clear_document(&mut self) {
        self.annotations.clear();
        self.page_margin_splits.clear();
        self.history.clear();
        self.visible = true;
        self.saved_visible = true;
        self.selected = None;
        self.drag = None;
        self.multipoint = None;
        self.text_edit = None;
        self.mode_open = false;
        self.reader_mode_open = false;
        self.properties_collapsed = false;
        self.last_popover_tool = None;
        self.active_tool = ToolId::Select;
        self.next_id = 1;
    }

    pub fn has_any_annotations(&self) -> bool {
        self.annotations.values().any(|list| !list.is_empty())
    }

    /// Returns `true` when any visible page holds a `StickyNote` or `InternalLink`
    /// that benefits from lightweight reader-mode hover previews.
    pub fn has_hover_targets(&self) -> bool {
        self.visible
            && self.annotations.values().any(|list| {
                list.iter().any(|ann| {
                    matches!(
                        ann.shape,
                        Shape::StickyNote { .. } | Shape::InternalLink { .. }
                    )
                })
            })
    }

    /// Opens an existing [`Shape::StickyNote`] by `(source, id)` for inline editing.
    pub fn edit_sticky_note_by_id(
        &mut self,
        source: PageSourceId,
        id: AnnotationId,
        view: PageView,
    ) -> bool {
        let Some(ann) = self
            .annotations
            .get(&source)
            .and_then(|list| list.iter().find(|a| a.id == id))
            .cloned()
        else {
            return false;
        };
        self.open_existing_inline_edit(source, ann, view.paper_frame())
    }

    pub fn is_dirty(&self) -> bool {
        self.history.is_dirty()
            || (self.has_any_annotations() && self.visible != self.saved_visible)
    }

    /// Loads lossless annotations extracted from an opened PDF document.
    pub fn load_document_annotations(&mut self, loaded: LoadedDocumentAnnotations) {
        self.annotations = loaded.pages;
        self.page_margin_splits = loaded.page_margin_splits;
        self.visible = loaded.visible;
        self.saved_visible = loaded.visible;
        self.selected = None;
        self.drag = None;
        self.multipoint = None;
        self.text_edit = None;
        self.history.clear();
        let max_id = self
            .annotations
            .values()
            .flat_map(|list| list.iter().map(|ann| ann.id.0))
            .max()
            .unwrap_or(0);
        self.next_id = max_id.saturating_add(1);
    }

    /// Returns the persisted original-content-to-total-width split ratio (`0.1..0.99`)
    /// recorded on disk for `source`, if any.
    pub fn saved_margin_split(&self, source: PageSourceId) -> Option<f32> {
        self.page_margin_splits.get(&source).copied()
    }

    /// Computes the effective original-content right-edge ratio (`0.0..=1.0` of the
    /// currently visible page width) combining any saved split with the active `crop`.
    pub fn effective_margin_split(
        &self,
        source: PageSourceId,
        crop: NormalizedCrop,
    ) -> Option<f32> {
        let base_right = self.page_margin_splits.get(&source).copied().unwrap_or(1.0);
        let span_x = (crop.x1 - crop.x0).max(NormalizedCrop::MIN_SPAN);
        let split = (base_right - crop.x0) / span_x;
        if split > 0.1 && split < 0.96 {
            Some(split)
        } else {
            None
        }
    }

    /// Produces a slot-indexed snapshot with user rotations and crops baked in,
    /// ready for engine-thread export, printing, or PDF saving.
    pub fn export_snapshot(
        &self,
        sources: &[u32],
        rotation_of: impl Fn(u32) -> u8,
        crop_of: impl Fn(u32) -> NormalizedCrop,
        page_points_of: impl Fn(u32) -> iced::Size,
    ) -> AnnotationExportSnapshot {
        let mut pages = HashMap::new();
        let mut page_margin_splits = HashMap::new();
        for (slot, &source) in sources.iter().enumerate() {
            let turns = rotation_of(source);
            let crop = crop_of(source);
            if let Some(list) = self.annotations.get(&source)
                && !list.is_empty()
            {
                let page_points = page_points_of(slot as u32);
                let baked: Vec<Annotation> = list
                    .iter()
                    .map(|ann| {
                        let mut baked = ann.baked(turns, crop, page_points);
                        if let Shape::InternalLink { target_source, .. } = &mut baked.shape
                            && let Some(new_slot) =
                                sources.iter().position(|&s| s == *target_source)
                        {
                            *target_source = new_slot as u32;
                        }
                        baked
                    })
                    .collect();
                pages.insert(slot as u32, baked);
            }
            if turns.is_multiple_of(4)
                && let Some(split) = self.effective_margin_split(source, crop)
            {
                page_margin_splits.insert(slot as u32, split);
            }
        }
        AnnotationExportSnapshot {
            visible: self.visible,
            pages,
            page_margin_splits,
        }
    }

    /// Re-indexes annotations to match the newly saved `0..saved_sources.len()` page
    /// order with baked rotations and crops, and resets dirty/undo history (mirroring `EditState::reset`).
    pub fn remap_after_save(
        &mut self,
        saved_sources: &[u32],
        rotation_of: impl Fn(u32) -> u8,
        crop_of: impl Fn(u32) -> NormalizedCrop,
        page_points_of: impl Fn(u32) -> iced::Size,
    ) {
        let snapshot = self.export_snapshot(saved_sources, rotation_of, crop_of, page_points_of);
        let old_selected = self.selected;
        self.annotations = snapshot.pages;
        self.page_margin_splits = snapshot.page_margin_splits;
        self.selected = old_selected.and_then(|(old_source, ann_id)| {
            saved_sources
                .iter()
                .position(|&s| s == old_source)
                .map(|slot| (slot as u32, ann_id))
        });
        self.drag = None;
        self.text_edit = None;
        self.history.clear();
        self.saved_visible = self.visible;
    }

    pub fn can_undo(&self) -> bool {
        self.history.can_undo()
    }

    pub fn can_redo(&self) -> bool {
        self.history.can_redo()
    }

    pub fn clear_redo(&mut self) {
        self.history.clear_redo();
    }

    pub fn undo(&mut self) -> bool {
        self.cancel_drag();
        self.multipoint = None;
        self.text_edit = None;
        let Some(selection) = self.history.undo(&mut self.annotations) else {
            return false;
        };
        self.selected = selection;
        true
    }

    pub fn redo(&mut self) -> bool {
        self.cancel_drag();
        self.multipoint = None;
        self.text_edit = None;
        let Some(selection) = self.history.redo(&mut self.annotations) else {
            return false;
        };
        self.selected = selection;
        true
    }

    pub fn page_annotations(&self, source: PageSourceId) -> Option<&[Annotation]> {
        self.annotations.get(&source).map(Vec::as_slice)
    }

    pub fn selected(&self) -> Option<(PageSourceId, AnnotationId)> {
        self.selected
    }

    pub fn selected_on(&self, source: PageSourceId) -> Option<AnnotationId> {
        self.selected
            .and_then(|(page, id)| (page == source).then_some(id))
    }

    pub fn selected_annotation(&self) -> Option<&Annotation> {
        let (source, id) = self.selected?;
        self.annotations
            .get(&source)?
            .iter()
            .find(|ann| ann.id == id)
    }

    pub fn active_text_edit(&self) -> Option<&ActiveTextEdit> {
        self.text_edit.as_ref()
    }

    pub fn is_text_editing(&self) -> bool {
        self.text_edit.is_some()
    }

    pub fn preview_on(&self, source: PageSourceId) -> Option<&Annotation> {
        match &self.drag {
            Some(ActiveDrag::Draw {
                source: drag_source,
                preview: Some(ann),
                ..
            }) if *drag_source == source => Some(ann),
            Some(ActiveDrag::TextHighlight { previews, .. }) => previews
                .iter()
                .find(|(s, _)| *s == source)
                .map(|(_, ann)| ann),
            _ => None,
        }
    }

    pub fn area_text_preview_on(&self, source: PageSourceId) -> Option<VisRect> {
        match &self.drag {
            Some(ActiveDrag::TextPlace {
                source: drag_source,
                rect_vis,
                began_area: true,
                ..
            }) if *drag_source == source => Some(*rect_vis),
            _ => None,
        }
    }

    pub fn is_dragging(&self) -> bool {
        self.drag.is_some()
    }

    pub fn is_multipoint_drawing(&self) -> bool {
        self.multipoint.is_some()
    }

    pub fn multipoint_draft_on(&self, source: PageSourceId) -> Option<&MultiPointDraft> {
        self.multipoint
            .as_ref()
            .filter(|draft| draft.source == source)
    }

    /// Updates the rubber-band preview and magnetic-close snap indicator for an
    /// active multi-click Polygon or Curve draft.
    pub fn update_multipoint_hover(&mut self, hit: Option<PageHit>, shift: bool) {
        let Some(draft) = &mut self.multipoint else {
            return;
        };
        let Some(hit) = hit else {
            draft.cursor_vis = None;
            draft.snapping_to_start = false;
            return;
        };
        if hit.source != draft.source {
            draft.cursor_vis = None;
            draft.snapping_to_start = false;
            return;
        }
        let paper = hit.view.paper_frame();
        if draft.points.len() >= 3 {
            let start_screen = paper.norm_to_screen(draft.points[0]);
            if start_screen.distance(hit.point_screen) <= super::interaction::MAGNETIC_SNAP_PX {
                draft.snapping_to_start = true;
                draft.cursor_vis = Some(paper.norm_to_vis(draft.points[0]));
                return;
            }
        }
        draft.snapping_to_start = false;
        let next_vis = if shift
            && matches!(draft.tool, ToolId::Polygon | ToolId::Curve)
            && let Some(&last) = draft.points.last()
        {
            let prev = paper.norm_to_vis(last);
            let (dx, dy) = super::geometry::constrain_angle_45(
                hit.point_vis.x - prev.x,
                hit.point_vis.y - prev.y,
            );
            VisPoint::new(prev.x + dx, prev.y + dy)
        } else {
            hit.point_vis
        };
        draft.cursor_vis = Some(next_vis);
    }

    /// Commits the active Polygon / Curve draft (open or closed), leaving the
    /// newly created annotation selected.
    pub fn finish_multipoint(&mut self, closed: bool) -> bool {
        let Some(draft) = self.multipoint.take() else {
            return false;
        };
        let min_pts = if closed { 3 } else { 2 };
        if draft.points.len() < min_pts {
            return false;
        }
        let shape = if draft.tool == ToolId::Curve {
            Shape::Curve {
                points: draft.points,
                closed,
            }
        } else {
            Shape::Polygon {
                points: draft.points,
                closed,
            }
        };
        let id = self.allocate_id();
        let ann = Annotation {
            id,
            shape,
            style: draft.style,
            rotation: 0.0,
        };
        self.annotations
            .entry(draft.source)
            .or_default()
            .push(ann.clone());
        self.selected = Some((draft.source, id));
        self.history.push(AnnotationCommand::Add {
            source: draft.source,
            ann,
        });
        true
    }

    /// Removes the last placed vertex from an active Polygon/Curve draft (`Backspace`).
    pub fn pop_multipoint_vertex(&mut self) -> bool {
        let Some(draft) = &mut self.multipoint else {
            return false;
        };
        let _ = draft.points.pop();
        if draft.points.is_empty() {
            self.multipoint = None;
        } else {
            draft.snapping_to_start = false;
        }
        true
    }

    /// Discards the active Polygon/Curve draft without committing (`Escape`).
    pub fn cancel_multipoint(&mut self) -> bool {
        self.multipoint.take().is_some()
    }

    pub fn text_highlight_drag(&self) -> Option<(Point, Granularity)> {
        match &self.drag {
            Some(ActiveDrag::TextHighlight {
                start_screen,
                granularity,
                ..
            }) => Some((*start_screen, *granularity)),
            _ => None,
        }
    }

    pub fn dragging_source(&self) -> Option<PageSourceId> {
        match &self.drag {
            Some(
                ActiveDrag::Draw { source, .. }
                | ActiveDrag::TextPlace { source, .. }
                | ActiveDrag::Move { source, .. }
                | ActiveDrag::ResizeBox { source, .. }
                | ActiveDrag::ResizeEndpoint { source, .. }
                | ActiveDrag::DragControlPoint { source, .. }
                | ActiveDrag::DragVertex { source, .. }
                | ActiveDrag::ResizeBubbleTail { source, .. }
                | ActiveDrag::Rotate { source, .. }
                | ActiveDrag::ResizeMarginHighlight { source, .. }
                | ActiveDrag::DragMarginAnchor { source, .. },
            ) => Some(*source),
            Some(ActiveDrag::TextHighlight { .. }) | None => None,
        }
    }

    pub fn margin_highlight_drag(&self) -> Option<(PageSourceId, AnnotationId, Point)> {
        match &self.drag {
            Some(ActiveDrag::ResizeMarginHighlight {
                source,
                id,
                anchor_screen,
                ..
            }) => Some((*source, *id, *anchor_screen)),
            _ => None,
        }
    }

    pub fn update_margin_highlight_quads(
        &mut self,
        source: PageSourceId,
        id: AnnotationId,
        new_quads: Vec<(NormPoint, NormPoint)>,
    ) {
        if new_quads.is_empty() {
            return;
        }
        if let Some(list) = self.annotations.get_mut(&source)
            && let Some(slot) = list.iter_mut().find(|a| a.id == id)
            && let Shape::MarginNote { quads, .. } = &mut slot.shape
        {
            *quads = new_quads;
        }
    }

    pub fn style_for(&self, tool: ToolId) -> AnnotationStyle {
        self.styles
            .get(&tool)
            .copied()
            .unwrap_or_else(|| (tool.descriptor().default_style)())
    }

    /// Descriptor driving the context-aware property popover (3C):
    /// - If inline text/bubble editing is active, show that tool's descriptor;
    /// - If the active tool has properties, show that tool's descriptor;
    /// - If on `Select` and an annotation is selected, show the selected annotation's descriptor!
    pub fn property_descriptor(&self) -> Option<&'static ToolDescriptor> {
        if let Some(edit) = &self.text_edit {
            let tool = match edit.target {
                TextEditTarget::Text => ToolId::Text,
                TextEditTarget::Bubble { .. }
                | TextEditTarget::MarginNote { .. }
                | TextEditTarget::StickyNote { .. } => ToolId::Bubble,
            };
            return Some(tool.descriptor());
        }
        let active = self.active_tool.descriptor();
        if active.capabilities.has_any() {
            Some(active)
        } else {
            self.selected_annotation()
                .map(|ann| ann.tool_id().descriptor())
        }
    }

    /// Active style displayed in the property popover.
    pub fn active_style(&self) -> AnnotationStyle {
        if let Some(edit) = &self.text_edit {
            return edit.style;
        }
        if let Some(selected) = self.selected_annotation()
            && (self.active_tool.is_pointer() || selected.tool_id() == self.active_tool)
        {
            return selected.style;
        }
        self.style_for(self.active_tool)
    }

    /// Whether the currently active tool or selection exposes configurable properties.
    pub fn active_tool_has_properties(&self) -> bool {
        self.property_descriptor().is_some()
    }

    /// Descriptor to render inside the properties popover: uses the active
    /// property-bearing tool, or falls back to the most recent one while the
    /// popover is finishing its tuck-into-rail collapse animation.
    pub fn popover_display_descriptor(&self) -> Option<&'static ToolDescriptor> {
        self.property_descriptor()
            .or_else(|| self.last_popover_tool.map(ToolId::descriptor))
    }

    /// Remembers the most recent property-bearing tool so the popover card can
    /// smoothly tuck into the rail even when selection clears in `Select` mode.
    pub fn remember_popover_tool(&mut self, tool: ToolId) {
        self.last_popover_tool = Some(tool);
    }

    /// Context-aware popover rule (3C).
    pub fn should_show_properties(&self) -> bool {
        self.mode_open && !self.properties_collapsed && self.active_tool_has_properties()
    }

    /// Returns `true` when `mode_open` changed and the toolbar spring should retarget.
    pub fn toggle_mode(&mut self) -> UpdateEffect {
        let mut recorded_edit = false;
        let mut focus_document = false;
        self.history.break_coalesce();
        self.mode_open = !self.mode_open;
        if self.mode_open {
            // Reset session-only collapsed state whenever re-entering annotation mode.
            self.properties_collapsed = false;
        } else {
            if self.text_edit.is_some() {
                recorded_edit |= self.commit_text_edit();
                focus_document = true;
            }
            if self.finish_multipoint(false) {
                recorded_edit = true;
            }
            self.cancel_drag();
            self.selected = None;
        }
        UpdateEffect {
            mode_changed: true,
            recorded_edit,
            focus_text_input: false,
            focus_document,
        }
    }

    pub fn suspend_for_organizer(&mut self) -> bool {
        self.reader_mode_open = self.mode_open;
        self.history.break_coalesce();
        let _ = self.commit_text_edit();
        let _ = self.finish_multipoint(false);
        self.cancel_drag();
        self.selected = None;
        if self.mode_open {
            self.mode_open = false;
            true
        } else {
            false
        }
    }

    pub fn restore_from_organizer(&mut self) -> bool {
        if self.reader_mode_open && !self.mode_open {
            self.mode_open = true;
            true
        } else {
            false
        }
    }

    pub fn clear_selection(&mut self) {
        self.history.break_coalesce();
        self.selected = None;
    }

    /// Selects a specific annotation on `source` (used by right-click context menu).
    pub fn select(&mut self, source: PageSourceId, id: AnnotationId) {
        self.history.break_coalesce();
        self.selected = Some((source, id));
    }

    /// Returns the topmost annotation ID under `hit`, if annotations are visible.
    pub fn hit_test_at(&self, hit: PageHit) -> Option<AnnotationId> {
        if !self.visible {
            return None;
        }
        let list = self.annotations.get(&hit.source)?;
        let tf = hit.view.paper_frame();
        let point = hit.view.screen_to_paper_vis(hit.point_screen);
        list.iter()
            .rev()
            .find(|ann| super::hit_test::hit_annotation(ann, point, tf, hit.view.page_points))
            .map(|ann| ann.id)
    }

    /// Removes a specific annotation by `(source, id)` and records an undo step.
    pub fn remove_annotation(&mut self, source: PageSourceId, id: AnnotationId) -> bool {
        self.history.break_coalesce();
        if let Some(list) = self.annotations.get_mut(&source)
            && let Some(index) = list.iter().position(|a| a.id == id)
        {
            let ann = list.remove(index);
            if self.selected == Some((source, id)) {
                self.selected = None;
            }
            self.history
                .push(AnnotationCommand::Remove { source, index, ann });
            return true;
        }
        false
    }

    /// Returns `(1-based layer position, total layers on page)` for the currently
    /// selected annotation, or `None` when nothing is selected.
    pub fn selected_layer_info(&self) -> Option<(usize, usize)> {
        let (source, id) = self.selected?;
        let list = self.annotations.get(&source)?;
        let idx = list.iter().position(|a| a.id == id)?;
        Some((idx + 1, list.len()))
    }

    /// Reorders the Z-order of `(source, id)` on its page and pushes an undoable
    /// [`AnnotationCommand::Reorder`]. Returns `true` when the order changed.
    pub fn reorder_annotation(
        &mut self,
        source: PageSourceId,
        id: AnnotationId,
        action: LayerAction,
    ) -> bool {
        self.history.break_coalesce();
        let Some(list) = self.annotations.get_mut(&source) else {
            return false;
        };
        let len = list.len();
        if len <= 1 {
            return false;
        }
        let Some(from) = list.iter().position(|a| a.id == id) else {
            return false;
        };
        let to = match action {
            LayerAction::BringToFront => len - 1,
            LayerAction::BringForward => (from + 1).min(len - 1),
            LayerAction::SendBackward => from.saturating_sub(1),
            LayerAction::SendToBack => 0,
        };
        if to == from {
            return false;
        }
        let ann = list.remove(from);
        list.insert(to, ann);
        self.selected = Some((source, id));
        self.history.push(AnnotationCommand::Reorder {
            source,
            id,
            from,
            to,
        });
        true
    }

    /// Reorders the currently selected annotation's Z-order on its page.
    pub fn reorder_selected(&mut self, action: LayerAction) -> bool {
        let Some((source, id)) = self.selected else {
            return false;
        };
        self.reorder_annotation(source, id, action)
    }

    /// Opens an inline speech-bubble note anchored with its tail tip at `tip_screen`.
    pub fn begin_bubble_note_at(
        &mut self,
        source: PageSourceId,
        view: PageView,
        tip_screen: iced::Point,
    ) {
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();
        let style = self.style_for(ToolId::Bubble);
        let paper = view.paper_frame();
        let tail = super::bubble::BubbleTail::default();
        let font_px = paper.stroke_px(style.font_size).max(1.0);
        let m = BubbleMetrics::for_font(font_px);
        let layout = layout_bubble_with_font("", font_px, None, 0.0, style.font_family);
        let tl_screen = body_tl_for_tip(tip_screen, layout.body_size, tail, m);
        self.selected = None;
        self.text_edit = Some(ActiveTextEdit {
            source,
            editing_id: None,
            anchor: paper.screen_to_norm(tl_screen),
            kind: TextKind::Point,
            target: TextEditTarget::Bubble {
                tail,
                pinned_tip: Some(paper.screen_to_norm(tip_screen)),
                paper,
            },
            style,
            page_rotation: view.rotation,
            initial_rotation: view.upright_paper_angle(),
            content: text_editor::Content::new(),
        });
    }

    /// Opens an inline Word-style margin callout note anchored to `quads`, placing
    /// the card directly on the right slot `[margin_x0_norm, margin_x1_norm]` aligned
    /// with the selected text's top row (allowing overlap with existing right-side
    /// elements so the user can reposition freely without unexpected jumps).
    pub fn begin_margin_note(
        &mut self,
        source: PageSourceId,
        view: PageView,
        quads: Vec<(NormPoint, NormPoint)>,
        margin_x0_norm: f32,
        margin_x1_norm: f32,
    ) {
        if quads.is_empty() {
            return;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let paper = view.paper_frame();
        let mut style = AnnotationStyle::default_margin_note();
        style.font_family = self.style_for(ToolId::Bubble).font_family;
        let margin_w = (margin_x1_norm - margin_x0_norm).max(0.12);
        let box_x0 = margin_x0_norm + margin_w * 0.06;
        let box_x1 = (margin_x1_norm - margin_w * 0.04).max(box_x0 + 0.08);

        let page_h_pt = paper.page_points.height.max(100.0);
        let card_h = (64.0 / page_h_pt).clamp(0.055, 0.16);

        let first_top_y = quads
            .first()
            .map(|(a, b)| a.y.min(b.y))
            .unwrap_or(view.crop.y0 + 0.05);
        let min_y = view.crop.y0 + 0.015;
        let max_y = (view.crop.y1 - card_h - 0.015).max(min_y);
        let y0 = first_top_y.clamp(min_y, max_y);

        let box_a = NormPoint::new(box_x0, y0);
        let box_b = NormPoint::new(box_x1, y0 + card_h);
        self.selected = None;
        self.text_edit = Some(ActiveTextEdit {
            source,
            editing_id: None,
            anchor: box_a,
            kind: TextKind::Area { end: box_b },
            target: TextEditTarget::MarginNote {
                quads,
                box_a,
                box_b,
                control_points: Vec::new(),
                highlight_side: AnchorSide::Auto,
                box_side: AnchorSide::Auto,
            },
            style,
            page_rotation: view.rotation,
            initial_rotation: 0.0,
            content: text_editor::Content::new(),
        });
    }

    /// Opens an Adobe Acrobat-style compact sticky note anchored to the end of
    /// `quads` (without widening the page). Hover previews Markdown/LaTeX; clicking
    /// the badge re-opens the floating editor card.
    pub fn begin_sticky_note(
        &mut self,
        source: PageSourceId,
        view: PageView,
        quads: Vec<(NormPoint, NormPoint)>,
    ) {
        if quads.is_empty() {
            return;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let paper = view.paper_frame();
        let mut style = AnnotationStyle::default_sticky_note();
        style.font_family = self.style_for(ToolId::Bubble).font_family;

        // Place the compact sticky note badge neatly in the inter-line gap just above
        // the top-right corner of the first quad so it never obscures neighboring text.
        let (first_a, first_b) = quads[0];
        let p0 = paper.norm_to_screen(first_a);
        let p1 = paper.norm_to_screen(first_b);
        let right_x = p0.x.max(p1.x);
        let top_y = p0.y.min(p1.y);
        let badge_side = paper.stroke_px(10.5).max(8.5);
        let anchor_screen = Point::new(
            (right_x + badge_side * 0.16).clamp(
                paper.rect.x + badge_side * 0.6,
                (paper.rect.x + paper.rect.width - badge_side * 0.6).max(paper.rect.x + 1.0),
            ),
            (top_y - badge_side * 0.25).clamp(
                paper.rect.y + badge_side * 0.6,
                (paper.rect.y + paper.rect.height - badge_side * 0.6).max(paper.rect.y + 1.0),
            ),
        );
        let anchor = paper.screen_to_norm(anchor_screen);

        self.selected = None;
        self.text_edit = Some(ActiveTextEdit {
            source,
            editing_id: None,
            anchor,
            kind: TextKind::Point,
            target: TextEditTarget::StickyNote { quads, anchor },
            style,
            page_rotation: view.rotation,
            initial_rotation: 0.0,
            content: text_editor::Content::new(),
        });
    }

    /// Returns the topmost [`Shape::StickyNote`] whose badge icon is under `hit`.
    pub fn sticky_note_badge_at(&self, hit: PageHit) -> Option<HoveredStickyNote> {
        if !self.visible {
            return None;
        }
        let list = self.annotations.get(&hit.source)?;
        let paper = hit.view.paper_frame();
        let p_paper = hit.view.screen_to_paper_screen(hit.point_screen);
        let editing_id = self.active_text_edit().and_then(|e| e.editing_id);
        list.iter().rev().find_map(|ann| {
            if editing_id == Some(ann.id) {
                return None;
            }
            let Shape::StickyNote {
                anchor, content, ..
            } = &ann.shape
            else {
                return None;
            };
            let badge_paper = super::model::sticky_note_badge_rect(*anchor, paper);
            let pad = 4.5;
            if p_paper.x >= badge_paper.x - pad
                && p_paper.x <= badge_paper.x + badge_paper.width + pad
                && p_paper.y >= badge_paper.y - pad
                && p_paper.y <= badge_paper.y + badge_paper.height + pad
            {
                let tl = hit.view.paper_screen_to_screen(badge_paper.position());
                let br = hit.view.paper_screen_to_screen(Point::new(
                    badge_paper.x + badge_paper.width,
                    badge_paper.y + badge_paper.height,
                ));
                let badge_screen = iced::Rectangle::new(
                    Point::new(tl.x.min(br.x), tl.y.min(br.y)),
                    iced::Size::new((br.x - tl.x).abs(), (br.y - tl.y).abs()),
                );
                Some(HoveredStickyNote {
                    source: hit.source,
                    id: ann.id,
                    content: content.clone(),
                    badge_screen,
                    style: ann.style,
                })
            } else {
                None
            }
        })
    }

    /// Returns the topmost [`Shape::InternalLink`] under `hit`.
    pub fn internal_link_at(&self, hit: PageHit) -> Option<HoveredInternalLink> {
        if !self.visible {
            return None;
        }
        let list = self.annotations.get(&hit.source)?;
        let paper = hit.view.paper_frame();
        let point = hit.view.screen_to_paper_vis(hit.point_screen);
        let pad = paper.px_to_vis(2.5);
        list.iter().rev().find_map(|ann| {
            let Shape::InternalLink {
                quads,
                target_source,
                target_top_norm,
                target_label,
            } = &ann.shape
            else {
                return None;
            };
            let hit_quad = quads.iter().find(|(a, b)| {
                let r = VisRect::from_points(paper.norm_to_vis(*a), paper.norm_to_vis(*b));
                r.inflate(pad, pad).contains(point)
            });
            let (qa, qb) = hit_quad?;
            let p0 = hit.view.paper_norm_to_screen(*qa);
            let p1 = hit.view.paper_norm_to_screen(*qb);
            let anchor_screen = Point::new((p0.x + p1.x) * 0.5, p0.y.max(p1.y));
            Some(HoveredInternalLink {
                source: hit.source,
                id: ann.id,
                quads: quads.clone(),
                target_source: *target_source,
                target_top_norm: *target_top_norm,
                target_label: target_label.clone(),
                anchor_screen,
            })
        })
    }

    /// Creates a new [`Shape::InternalLink`] or updates an existing one's target
    /// destination as a single undoable step.
    pub fn add_or_update_internal_link(
        &mut self,
        source: PageSourceId,
        quads: Vec<(NormPoint, NormPoint)>,
        target_source: PageSourceId,
        target_top_norm: f32,
        target_label: String,
        editing_id: Option<AnnotationId>,
    ) -> bool {
        if quads.is_empty() {
            return false;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let clamped_top = target_top_norm.clamp(0.0, 1.0);
        if let Some(id) = editing_id
            && let Some(list) = self.annotations.get_mut(&source)
            && let Some(slot) = list.iter_mut().find(|a| a.id == id)
        {
            let before = slot.clone();
            let after = Annotation {
                id,
                shape: Shape::InternalLink {
                    quads,
                    target_source,
                    target_top_norm: clamped_top,
                    target_label,
                },
                style: before.style,
                rotation: 0.0,
            };
            *slot = after.clone();
            self.selected = Some((source, id));
            self.history.push(AnnotationCommand::Replace {
                source,
                before,
                after,
            });
            return true;
        }

        let id = self.allocate_id();
        let ann = Annotation {
            id,
            shape: Shape::InternalLink {
                quads,
                target_source,
                target_top_norm: clamped_top,
                target_label,
            },
            style: AnnotationStyle::default_internal_link(),
            rotation: 0.0,
        };
        self.annotations
            .entry(source)
            .or_default()
            .push(ann.clone());
        self.selected = Some((source, id));
        self.history.push(AnnotationCommand::Add { source, ann });
        true
    }

    /// Cancels and deletes the currently open inline text/sticky-note annotation.
    pub fn delete_active_text_edit(&mut self) -> bool {
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        if let Some(id) = edit.editing_id {
            self.remove_annotation(edit.source, id)
        } else {
            false
        }
    }

    /// Adds line-aligned text markup annotations (`Highlight`, `Underline`,
    /// `Squiggly`, `Strikeout`, or `TextColor`) from a PDF text selection,
    /// recording a single undo step and leaving the newly added markup selected.
    ///
    /// When `kind == TextMarkupKind::TextColor`, any overlapping existing
    /// `TextColor` annotations are replaced in the same undo batch so colors
    /// never stack and muddle via double Screen blending.
    pub fn add_text_markup(
        &mut self,
        pages: Vec<(PageSourceId, Vec<(NormPoint, NormPoint)>)>,
        kind: TextMarkupKind,
        color: [f32; 4],
        opacity: f32,
    ) -> bool {
        let non_empty: Vec<_> = pages
            .into_iter()
            .filter(|(_, quads)| !quads.is_empty())
            .collect();
        if non_empty.is_empty() {
            return false;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let style = AnnotationStyle {
            color,
            opacity,
            ..AnnotationStyle::default_highlight()
        };
        let mut commands = Vec::with_capacity(non_empty.len());
        if kind == TextMarkupKind::TextColor {
            self.collect_overlapping_removals(
                &non_empty,
                |k| k == TextMarkupKind::TextColor,
                &mut commands,
            );
        }
        let mut last_added = None;
        for (source, quads) in non_empty {
            let id = self.allocate_id();
            let ann = Annotation {
                id,
                shape: Shape::Highlight { quads, kind },
                style,
                rotation: 0.0,
            };
            self.annotations
                .entry(source)
                .or_default()
                .push(ann.clone());
            last_added = Some((source, id));
            commands.push(AnnotationCommand::Add { source, ann });
        }
        self.selected = last_added;
        let cmd = if commands.len() == 1 {
            commands.pop().unwrap()
        } else {
            AnnotationCommand::Batch(commands)
        };
        self.history.push(cmd);
        true
    }

    fn has_overlapping_markup_matching(
        &self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
        predicate: impl Fn(TextMarkupKind) -> bool,
    ) -> bool {
        pages.iter().any(|(source, sel_quads)| {
            self.annotations.get(source).is_some_and(|list| {
                list.iter().any(|ann| match &ann.shape {
                    Shape::Highlight { quads, kind } if predicate(*kind) => {
                        quads_overlap(quads, sel_quads)
                    }
                    _ => false,
                })
            })
        })
    }

    fn collect_overlapping_removals(
        &mut self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
        predicate: impl Fn(TextMarkupKind) -> bool,
        commands: &mut Vec<AnnotationCommand>,
    ) {
        for (source, sel_quads) in pages {
            let Some(list) = self.annotations.get_mut(source) else {
                continue;
            };
            let indices: Vec<usize> = list
                .iter()
                .enumerate()
                .filter_map(|(i, ann)| match &ann.shape {
                    Shape::Highlight { quads, kind }
                        if predicate(*kind) && quads_overlap(quads, sel_quads) =>
                    {
                        Some(i)
                    }
                    _ => None,
                })
                .collect();
            for index in indices.into_iter().rev() {
                let ann = list.remove(index);
                if self.selected == Some((*source, ann.id)) {
                    self.selected = None;
                }
                commands.push(AnnotationCommand::Remove {
                    source: *source,
                    index,
                    ann,
                });
            }
        }
    }

    /// Returns `true` if any existing highlight/line markup annotation overlaps `pages`.
    pub fn has_overlapping_text_markup(
        &self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
    ) -> bool {
        self.has_overlapping_markup_matching(pages, |k| k != TextMarkupKind::TextColor)
    }

    /// Returns `true` if any existing text-color annotation overlaps `pages`.
    pub fn has_overlapping_text_color(
        &self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
    ) -> bool {
        self.has_overlapping_markup_matching(pages, |k| k == TextMarkupKind::TextColor)
    }

    /// Removes all highlight/line markup annotations overlapping `pages` as one undo step.
    pub fn remove_overlapping_text_markup(
        &mut self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
    ) -> bool {
        self.remove_overlapping_matching(pages, |k| k != TextMarkupKind::TextColor)
    }

    /// Removes all text-color annotations overlapping `pages` as one undo step.
    pub fn remove_overlapping_text_color(
        &mut self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
    ) -> bool {
        self.remove_overlapping_matching(pages, |k| k == TextMarkupKind::TextColor)
    }

    fn remove_overlapping_matching(
        &mut self,
        pages: &[(PageSourceId, Vec<(NormPoint, NormPoint)>)],
        predicate: impl Fn(TextMarkupKind) -> bool,
    ) -> bool {
        self.history.break_coalesce();
        self.cancel_drag();
        let mut commands = Vec::new();
        self.collect_overlapping_removals(pages, predicate, &mut commands);
        if commands.is_empty() {
            return false;
        }
        let cmd = if commands.len() == 1 {
            commands.pop().unwrap()
        } else {
            AnnotationCommand::Batch(commands)
        };
        self.history.push(cmd);
        true
    }

    /// Deletes the selected annotation and pushes a reversible `Remove` command.
    pub fn delete_selected(&mut self) -> bool {
        let Some((source, id)) = self.selected.take() else {
            return false;
        };
        self.drag = None;
        if let Some(list) = self.annotations.get_mut(&source)
            && let Some(index) = list.iter().position(|ann| ann.id == id)
        {
            let ann = list.remove(index);
            self.history
                .push(AnnotationCommand::Remove { source, index, ann });
            return true;
        }
        false
    }

    /// Nudges the selected annotation by `(dx_px, dy_px)` and records or coalesces
    /// an undo step. Returns `true` only when a brand-new undo step was pushed.
    pub fn nudge_selected(&mut self, view: PageView, dx_px: f32, dy_px: f32) -> bool {
        let Some((source, id)) = self.selected else {
            return false;
        };
        let paper = view.paper_frame();
        let (dx, dy) = view.screen_delta_to_paper_vis(dx_px, dy_px);
        let Some(list) = self.annotations.get_mut(&source) else {
            return false;
        };
        let Some(slot) = list.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        if matches!(
            slot.shape,
            Shape::Highlight { .. } | Shape::InternalLink { .. }
        ) {
            return false;
        }
        let before = slot.clone();
        let after = before.translated(paper, dx, dy);
        *slot = after.clone();
        self.history
            .push_coalesced(source, before, after, CoalesceKind::Nudge)
    }

    /// Opens an inline native-IME multiline text/bubble editor at `anchor`.
    #[allow(clippy::too_many_arguments)]
    pub fn begin_text_edit(
        &mut self,
        source: PageSourceId,
        anchor: NormPoint,
        kind: TextKind,
        target: TextEditTarget,
        editing_id: Option<AnnotationId>,
        content: String,
        style: AnnotationStyle,
        page_rotation: u8,
        initial_rotation: f32,
    ) {
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();
        self.selected = editing_id.map(|id| (source, id));
        let mut editor = text_editor::Content::with_text(&content);
        if !content.is_empty() {
            editor.perform(text_editor::Action::Move(text_editor::Motion::DocumentEnd));
        }
        self.text_edit = Some(ActiveTextEdit {
            source,
            anchor,
            kind,
            target,
            editing_id,
            content: editor,
            style,
            page_rotation,
            initial_rotation,
        });
    }

    /// Inserts an image annotation centered at `center_screen` on `source`,
    /// preserving aspect ratio and clamping within the page bounds.
    /// Leaves the newly inserted annotation unselected (consistent with all tools).
    #[allow(clippy::too_many_arguments)]
    pub fn insert_image_annotation(
        &mut self,
        source: PageSourceId,
        view: PageView,
        center_screen: iced::Point,
        width: u32,
        height: u32,
        png: super::image_store::ImageBytes,
    ) -> bool {
        if width == 0
            || height == 0
            || view.page_points.width <= 0.0
            || view.page_points.height <= 0.0
        {
            return false;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let paper = view.paper_frame();
        let center_vis = view.screen_to_paper_vis(center_screen);
        let tf = paper;
        let page_points = paper.page_points;
        let upright_rotation = view.upright_paper_angle();

        let aspect = tf.aspect().max(1e-4);
        // Natural size at 96 DPI -> 72 pt, capped to 48% of page width/height while preserving ratio.
        let mut w_pt = width as f32 * 0.75;
        let mut h_pt = height as f32 * 0.75;
        let max_w = (page_points.width * 0.48).max(48.0);
        let max_h = (page_points.height * 0.48).max(48.0);
        let scale_down = (max_w / w_pt).min(max_h / h_pt).min(1.0);
        w_pt *= scale_down;
        h_pt *= scale_down;
        let min_side = 48.0_f32
            .min(page_points.width * 0.4)
            .min(page_points.height * 0.4);
        let current_max = w_pt.max(h_pt);
        if current_max < min_side && current_max > 0.0 {
            let up = min_side / current_max;
            w_pt *= up;
            h_pt *= up;
        }

        let w_vis = (w_pt / page_points.height).min(aspect * 0.96);
        let h_vis = (h_pt / page_points.height).min(0.96);
        let half_w = w_vis * 0.5;
        let half_h = h_vis * 0.5;
        let cx = center_vis.x.clamp(half_w, (aspect - half_w).max(half_w));
        let cy = center_vis.y.clamp(half_h, (1.0 - half_h).max(half_h));

        let a = tf.vis_to_norm(VisPoint::new(cx - half_w, cy - half_h));
        let b = tf.vis_to_norm(VisPoint::new(cx + half_w, cy + half_h));
        let id = self.allocate_id();
        let ann = Annotation {
            id,
            shape: Shape::Image {
                a,
                b,
                width,
                height,
                png,
            },
            style: AnnotationStyle::default_shape(),
            rotation: upright_rotation,
        };
        self.annotations
            .entry(source)
            .or_default()
            .push(ann.clone());
        self.selected = Some((source, id));
        self.history.push(AnnotationCommand::Add { source, ann });
        true
    }

    /// Inserts a pasted plain-text annotation centered at `center_screen` on `source`.
    /// Short snippets become `TextKind::Point`; long paragraphs become a wrapped `TextKind::Area`.
    pub fn insert_pasted_text_annotation(
        &mut self,
        source: PageSourceId,
        view: PageView,
        center_screen: iced::Point,
        content: String,
    ) -> bool {
        let normalized = content.replace("\r\n", "\n");
        if normalized.trim().is_empty()
            || view.page_points.width <= 0.0
            || view.page_points.height <= 0.0
        {
            return false;
        }
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.cancel_drag();

        let paper = view.paper_frame();
        let center_vis = view.screen_to_paper_vis(center_screen);
        let tf = paper;
        let upright_rotation = view.upright_paper_angle();

        let style = self.style_for(ToolId::Text);
        let aspect = tf.aspect().max(1e-4);
        let font_px = tf.stroke_px(style.font_size);
        let is_long = normalized.lines().any(|line| line.chars().count() > 42);

        let shape = if is_long {
            let wrap_w_vis = (aspect * 0.55).min(aspect * 0.9);
            let wrap_w_px = wrap_w_vis * tf.rect.height.max(1.0);
            let measured = super::model::measure_text_px_with_font(
                &normalized,
                font_px,
                wrap_w_px,
                style.line_height,
                style.paragraph_spacing,
                style.font_family,
            );
            let h_vis = tf
                .px_to_vis(measured.height.max(font_px * style.line_height))
                .min(0.85);
            let half_w = wrap_w_vis * 0.5;
            let half_h = h_vis * 0.5;
            let cx = center_vis.x.clamp(half_w, (aspect - half_w).max(half_w));
            let cy = center_vis.y.clamp(half_h, (1.0 - half_h).max(half_h));
            Shape::Text {
                anchor: tf.vis_to_norm(VisPoint::new(cx - half_w, cy - half_h)),
                kind: TextKind::Area {
                    end: tf.vis_to_norm(VisPoint::new(cx + half_w, cy + half_h)),
                },
                content: normalized,
            }
        } else {
            let measured = super::model::measure_text_px_with_font(
                &normalized,
                font_px,
                f32::INFINITY,
                style.line_height,
                style.paragraph_spacing,
                style.font_family,
            );
            let w_vis = tf.px_to_vis(measured.width).min(aspect * 0.9);
            let h_vis = tf.px_to_vis(measured.height).min(0.9);
            let half_w = w_vis * 0.5;
            let half_h = h_vis * 0.5;
            let cx = center_vis.x.clamp(half_w, (aspect - half_w).max(half_w));
            let cy = center_vis.y.clamp(half_h, (1.0 - half_h).max(half_h));
            Shape::Text {
                anchor: tf.vis_to_norm(VisPoint::new(cx - half_w, cy - half_h)),
                kind: TextKind::Point,
                content: normalized,
            }
        };

        let id = self.allocate_id();
        let ann = Annotation {
            id,
            shape,
            style,
            rotation: upright_rotation,
        };
        self.annotations
            .entry(source)
            .or_default()
            .push(ann.clone());
        self.selected = Some((source, id));
        self.history.push(AnnotationCommand::Add { source, ann });
        true
    }

    /// Commits the active inline text/bubble edit into the annotation store & undo stack.
    /// Returns `true` if a reversible command was recorded.
    pub fn commit_text_edit(&mut self) -> bool {
        let Some(edit) = self.text_edit.take() else {
            return false;
        };
        let raw = edit.content.text().replace("\r\n", "\n");
        let is_blank = raw.trim().is_empty();
        let build_shape = |content: String| match edit.target {
            TextEditTarget::Text => {
                // If a clicked Point text receives a long paragraph wider than the
                // remaining page width, automatically promote it to a PowerPoint-style
                // wrapping Area text box so it wraps cleanly inside the page.
                let kind = match edit.kind {
                    TextKind::Point => {
                        let avail_norm = (0.96 - edit.anchor.x).clamp(0.24, 0.88);
                        let avail_pt = avail_norm * 595.0;
                        let single_w = super::model::measure_text_px_with_font(
                            &content,
                            edit.style.font_size.max(8.0),
                            f32::INFINITY,
                            edit.style.line_height,
                            edit.style.paragraph_spacing,
                            edit.style.font_family,
                        )
                        .width;
                        if single_w > avail_pt {
                            let end_x = (edit.anchor.x + avail_norm).min(0.98);
                            let end_y = (edit.anchor.y + 0.06).min(0.98);
                            TextKind::Area {
                                end: NormPoint::new(end_x, end_y),
                            }
                        } else {
                            TextKind::Point
                        }
                    }
                    other => other,
                };
                Shape::Text {
                    anchor: edit.anchor,
                    kind,
                    content,
                }
            }
            TextEditTarget::Bubble {
                tail,
                pinned_tip,
                paper,
            } => {
                let anchor = if matches!(edit.kind, TextKind::Point)
                    && let Some(tip) = pinned_tip
                {
                    let font_px = paper.stroke_px(edit.style.font_size).max(1.0);
                    let m = BubbleMetrics::for_font(font_px);
                    let layout = layout_bubble_with_font(
                        &content,
                        font_px,
                        None,
                        0.0,
                        edit.style.font_family,
                    );
                    let tl_screen =
                        body_tl_for_tip(paper.norm_to_screen(tip), layout.body_size, tail, m);
                    paper.screen_to_norm(tl_screen)
                } else {
                    edit.anchor
                };
                Shape::Bubble {
                    anchor,
                    kind: edit.kind,
                    tail,
                    content,
                }
            }
            TextEditTarget::MarginNote {
                quads,
                box_a,
                box_b,
                control_points,
                highlight_side,
                box_side,
            } => Shape::MarginNote {
                quads,
                box_a,
                box_b,
                content,
                control_points,
                highlight_side,
                box_side,
            },
            TextEditTarget::StickyNote { quads, anchor } => Shape::StickyNote {
                quads,
                anchor,
                content,
            },
        };
        match edit.editing_id {
            Some(id) => {
                if is_blank {
                    // Clearing an existing text/bubble annotation deletes it cleanly.
                    if let Some(list) = self.annotations.get_mut(&edit.source)
                        && let Some(index) = list.iter().position(|a| a.id == id)
                    {
                        let ann = list.remove(index);
                        self.selected = None;
                        self.history.push(AnnotationCommand::Remove {
                            source: edit.source,
                            index,
                            ann,
                        });
                        return true;
                    }
                    false
                } else {
                    if let Some(list) = self.annotations.get_mut(&edit.source)
                        && let Some(slot) = list.iter_mut().find(|a| a.id == id)
                    {
                        let before = slot.clone();
                        let after = Annotation {
                            id,
                            shape: build_shape(raw),
                            style: edit.style,
                            rotation: before.rotation,
                        };
                        if before == after {
                            self.selected = Some((edit.source, id));
                            return false;
                        }
                        *slot = after.clone();
                        self.selected = Some((edit.source, id));
                        self.history.push(AnnotationCommand::Replace {
                            source: edit.source,
                            before,
                            after,
                        });
                        return true;
                    }
                    false
                }
            }
            None => {
                if is_blank {
                    return false;
                }
                let id = self.allocate_id();
                let ann = Annotation {
                    id,
                    shape: build_shape(raw),
                    style: edit.style,
                    rotation: edit.initial_rotation,
                };
                self.annotations
                    .entry(edit.source)
                    .or_default()
                    .push(ann.clone());
                self.selected = Some((edit.source, id));
                self.history.push(AnnotationCommand::Add {
                    source: edit.source,
                    ann,
                });
                true
            }
        }
    }

    /// Applies an [`AnnotationMessage`].
    pub fn update(&mut self, message: AnnotationMessage) -> UpdateEffect {
        let mut effect = UpdateEffect::default();
        match message {
            AnnotationMessage::ToggleMode => return self.toggle_mode(),
            AnnotationMessage::SelectTool(tool) => {
                if tool.descriptor().is_ready() {
                    self.history.break_coalesce();
                    if self.active_tool != tool && self.finish_multipoint(false) {
                        effect.recorded_edit = true;
                    }
                    if self.text_edit.is_some() {
                        effect.recorded_edit |= self.commit_text_edit();
                        effect.focus_document = true;
                    }
                    self.cancel_drag();
                    self.active_tool = tool;
                    if let Some(d) = self.property_descriptor() {
                        self.last_popover_tool = Some(d.id);
                    }
                }
            }
            AnnotationMessage::RailToolClicked(tool) => {
                if tool.descriptor().is_ready() {
                    let was_active = self.active_tool == tool;

                    self.history.break_coalesce();
                    if !was_active && self.finish_multipoint(false) {
                        effect.recorded_edit = true;
                    }
                    if self.text_edit.is_some() {
                        effect.recorded_edit |= self.commit_text_edit();
                        effect.focus_document = true;
                    }
                    self.cancel_drag();
                    self.active_tool = tool;
                    if let Some(d) = self.property_descriptor() {
                        self.last_popover_tool = Some(d.id);
                    }

                    if was_active {
                        if self.active_tool_has_properties() {
                            self.properties_collapsed = !self.properties_collapsed;
                        }
                    } else if self.active_tool_has_properties() {
                        self.properties_collapsed = false;
                    }
                }
            }
            AnnotationMessage::ToggleVisible => {
                self.history.break_coalesce();
                if self.text_edit.is_some() {
                    effect.recorded_edit |= self.commit_text_edit();
                    effect.focus_document = true;
                }
                if self.finish_multipoint(false) {
                    effect.recorded_edit = true;
                }
                self.visible = !self.visible;
                if !self.visible {
                    self.cancel_drag();
                    self.selected = None;
                }
            }
            AnnotationMessage::SetColorFor { target, rgba } => {
                self.color_palette.active_target = target;
                self.color_palette.hue_override = None;
                self.color_palette.sync_hex_from(rgba);
                self.color_palette.record_color(rgba);
                effect.recorded_edit = match target {
                    ColorTarget::Stroke => self.mutate_active_style(None, |s| s.color = rgba),
                    ColorTarget::Fill => self.mutate_active_style(None, |s| s.fill_color = rgba),
                };
            }
            AnnotationMessage::ToggleCustomColor(target) => {
                if self.color_palette.custom_open == Some(target) {
                    self.color_palette.custom_open = None;
                } else {
                    let current = match target {
                        ColorTarget::Stroke => self.active_style().color,
                        ColorTarget::Fill => self.active_style().fill_color,
                    };
                    self.color_palette.active_target = target;
                    self.color_palette.custom_open = Some(target);
                    self.color_palette.hue_override = None;
                    self.color_palette.sync_hex_from(current);
                }
            }
            AnnotationMessage::SetColorHsv { target, h, s, v } => {
                let rgba = super::color::hsv_to_rgb(h, s, v);
                self.color_palette.active_target = target;
                self.color_palette.hue_override = Some(h.rem_euclid(360.0));
                self.color_palette.sync_hex_from(rgba);
                self.color_palette.record_color(rgba);
                effect.recorded_edit = match target {
                    ColorTarget::Stroke => {
                        self.mutate_active_style(Some(CoalesceKind::Color), |st| st.color = rgba)
                    }
                    ColorTarget::Fill => self
                        .mutate_active_style(Some(CoalesceKind::Color), |st| st.fill_color = rgba),
                };
            }
            AnnotationMessage::CustomHexInput { target, hex } => {
                self.color_palette.active_target = target;
                self.color_palette.hex_input = hex.clone();
                if let Some(rgba) = super::color::parse_hex_color(&hex) {
                    self.color_palette.hue_override = None;
                    self.color_palette.record_color(rgba);
                    effect.recorded_edit = match target {
                        ColorTarget::Stroke => self.mutate_active_style(None, |s| s.color = rgba),
                        ColorTarget::Fill => {
                            self.mutate_active_style(None, |s| s.fill_color = rgba)
                        }
                    };
                }
            }
            AnnotationMessage::SetStrokeWidth(width) => {
                let caps = self.property_descriptor().map(|d| d.capabilities);
                let range = caps.and_then(|c| c.stroke_width).unwrap_or((1.0, 36.0));
                let allow_zero = caps.is_some_and(|c| c.fill) && self.active_style().fill_enabled;
                let min_stroke = if allow_zero { 0.0 } else { range.0 };
                let clamped = width.clamp(min_stroke, range.1);
                effect.recorded_edit = self
                    .mutate_active_style(Some(CoalesceKind::StrokeWidth), |s| {
                        s.stroke_width = clamped
                    });
            }
            AnnotationMessage::SetCornerRadius(radius) => {
                let range = self
                    .property_descriptor()
                    .and_then(|d| d.capabilities.corner_radius)
                    .unwrap_or((0.0, 48.0));
                let clamped = radius.clamp(range.0, range.1);
                effect.recorded_edit = self
                    .mutate_active_style(Some(CoalesceKind::CornerRadius), |s| {
                        s.corner_radius = clamped
                    });
            }
            AnnotationMessage::SetStrokePattern(pattern) => {
                effect.recorded_edit =
                    self.mutate_active_style(None, |s| s.stroke_pattern = pattern);
            }
            AnnotationMessage::SetDashScale(scale) => {
                let clamped = scale.clamp(0.5, 2.5);
                effect.recorded_edit = self
                    .mutate_active_style(Some(CoalesceKind::DashScale), |s| s.dash_scale = clamped);
            }
            AnnotationMessage::SetRectBorder(border) => {
                effect.recorded_edit = self.mutate_active_style(None, |s| s.rect_border = border);
            }
            AnnotationMessage::SetStartCap(cap) => {
                effect.recorded_edit = self.mutate_active_style(None, |s| s.start_cap = cap);
            }
            AnnotationMessage::SetEndCap(cap) => {
                effect.recorded_edit = self.mutate_active_style(None, |s| s.end_cap = cap);
            }
            AnnotationMessage::SwapArrowCaps => {
                effect.recorded_edit = self.mutate_active_style(None, |s| {
                    std::mem::swap(&mut s.start_cap, &mut s.end_cap);
                });
            }
            AnnotationMessage::ReorderSelected(action) => {
                effect.recorded_edit = self.reorder_selected(action);
            }
            AnnotationMessage::SetOpacity(opacity) => {
                let clamped = opacity.clamp(0.1, 1.0);
                effect.recorded_edit =
                    self.mutate_active_style(Some(CoalesceKind::Opacity), |s| s.opacity = clamped);
            }
            AnnotationMessage::ToggleFill(enabled) => {
                let min_stroke = self
                    .property_descriptor()
                    .and_then(|d| d.capabilities.stroke_width.map(|(min, _)| min))
                    .unwrap_or(1.0);
                effect.recorded_edit = self.mutate_active_style(None, |s| {
                    s.fill_enabled = enabled;
                    if !enabled && s.stroke_width < min_stroke {
                        s.stroke_width = min_stroke;
                    }
                });
            }
            AnnotationMessage::SetFontSize(size) => {
                let range = self
                    .property_descriptor()
                    .and_then(|d| d.capabilities.font_size)
                    .unwrap_or((10.0, 48.0));
                let clamped = size.clamp(range.0, range.1);
                effect.recorded_edit = self
                    .mutate_active_style(Some(CoalesceKind::FontSize), |s| s.font_size = clamped);
            }
            AnnotationMessage::SetFontFamily(family) => {
                effect.recorded_edit = self.mutate_active_style(None, |s| s.font_family = family);
            }
            AnnotationMessage::DeleteSelected => {
                effect.recorded_edit = self.delete_selected();
            }
            AnnotationMessage::DeleteActiveTextEdit => {
                effect.recorded_edit = self.delete_active_text_edit();
                effect.focus_document = true;
            }
            AnnotationMessage::TextEditAction(action) => {
                if let Some(edit) = &mut self.text_edit {
                    edit.content.perform(action);
                }
            }
            AnnotationMessage::TextEditSubmit => {
                effect.recorded_edit = self.commit_text_edit();
                effect.focus_document = true;
            }
            AnnotationMessage::SurfaceCaptured => {}
        }
        effect
    }

    /// Updates both the active inline text edit / selected annotation (recording
    /// or coalescing an undo step when a committed annotation actually changed)
    /// and the remembered per-tool preset.
    fn mutate_active_style(
        &mut self,
        coalesce: Option<CoalesceKind>,
        apply: impl Fn(&mut AnnotationStyle),
    ) -> bool {
        if let Some(edit) = &mut self.text_edit {
            apply(&mut edit.style);
            let tool = match edit.target {
                TextEditTarget::Text => ToolId::Text,
                TextEditTarget::Bubble { .. }
                | TextEditTarget::MarginNote { .. }
                | TextEditTarget::StickyNote { .. } => ToolId::Bubble,
            };
            let preset = self
                .styles
                .entry(tool)
                .or_insert_with(|| (tool.descriptor().default_style)());
            apply(preset);
            return false;
        }

        if let Some(draft) = &mut self.multipoint {
            apply(&mut draft.style);
        }

        let tool_to_update = if self.active_tool.is_pointer() {
            self.selected_annotation().map(Annotation::tool_id)
        } else {
            Some(self.active_tool)
        };

        if let Some(tool) = tool_to_update {
            let entry = self
                .styles
                .entry(tool)
                .or_insert_with(|| (tool.descriptor().default_style)());
            apply(entry);
        }

        let active_tool = self.active_tool;
        if let Some((source, id)) = self.selected
            && let Some(list) = self.annotations.get_mut(&source)
            && let Some(slot) = list.iter_mut().find(|a| a.id == id)
            && (active_tool.is_pointer() || slot.tool_id() == active_tool)
        {
            let before = slot.clone();
            apply(&mut slot.style);
            if *slot != before {
                let after = slot.clone();
                return match coalesce {
                    Some(kind) => self.history.push_coalesced(source, before, after, kind),
                    None => {
                        self.history.push(AnnotationCommand::Replace {
                            source,
                            before,
                            after,
                        });
                        true
                    }
                };
            }
        }
        false
    }

    #[cfg(test)]
    pub fn total_count(&self) -> usize {
        self.annotations.values().map(Vec::len).sum()
    }
}

fn quads_overlap(a: &[(NormPoint, NormPoint)], b: &[(NormPoint, NormPoint)]) -> bool {
    const EPS: f32 = 1e-4;
    a.iter().any(|(a0, a1)| {
        let ax0 = a0.x.min(a1.x);
        let ay0 = a0.y.min(a1.y);
        let ax1 = a0.x.max(a1.x);
        let ay1 = a0.y.max(a1.y);
        b.iter().any(|(b0, b1)| {
            let bx0 = b0.x.min(b1.x);
            let by0 = b0.y.min(b1.y);
            let bx1 = b0.x.max(b1.x);
            let by1 = b0.y.max(b1.y);
            ax0 < bx1 - EPS && bx0 < ax1 - EPS && ay0 < by1 - EPS && by0 < ay1 - EPS
        })
    })
}
