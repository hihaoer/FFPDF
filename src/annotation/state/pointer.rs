//! Pointer press/drag/release state transitions, text-highlight brush
//! gestures, and hover cursor resolution for [`AnnotationState`].

use iced::{Point, keyboard, mouse};

use crate::app::native_window::CustomCursor;
use crate::engine::Granularity;

use super::super::bbox;
use super::super::bubble::{BubbleSide, BubbleTail};
use super::super::geometry::{NormPoint, PageView, PaperFrame, VisPoint, VisRect, drag_rect};
use super::super::history::AnnotationCommand;
use super::super::interaction::{
    AREA_TEXT_DRAG_PX, ActiveDrag, PageHit, PointerMods, SelectionHandle, TextEditTarget,
    bubble_tail_info, build_draw_annotation, drag_bubble_tail, drag_endpoint,
    exceeded_move_threshold, hit_selection_handle, hit_topmost_annotation, push_freehand_sample,
};
use super::super::model::{
    Annotation, AnnotationId, PageSourceId, Shape, TextKind, TextMarkupKind,
};
use super::super::tool::ToolId;
use super::{AnnotationState, PointerDownOutcome, PointerUpOutcome};

impl AnnotationState {
    /// Converts a selected text annotation between `TextKind::Point` and
    /// `TextKind::Area` in place (VectorCraft `typewidget.rs` double-click).
    #[allow(dead_code)]
pub(super) fn toggle_text_kind(
        &mut self,
        source: PageSourceId,
        id: AnnotationId,
        hit: PageHit,
    ) -> bool {
        let Some(list) = self.annotations.get_mut(&source) else {
            return false;
        };
        let Some(slot) = list.iter_mut().find(|a| a.id == id) else {
            return false;
        };
        let paper = hit.view.paper_frame();
        let before = slot.clone();
        let bounds = before.visual_bounds(paper, paper.page_points);
        let Shape::Text {
            anchor,
            kind,
            content,
        } = &before.shape
        else {
            return false;
        };
        let _ = anchor;
        let new_anchor = paper.vis_to_norm(VisPoint::new(bounds.x0, bounds.y0));
        let new_kind = match kind {
            TextKind::Point => {
                let min_w = paper.px_to_vis(120.0);
                let min_h = paper.px_to_vis(48.0);
                let end_vis = VisPoint::new(
                    bounds.x0 + bounds.width().max(min_w),
                    bounds.y0 + bounds.height().max(min_h),
                );
                TextKind::Area {
                    end: paper.vis_to_norm(end_vis),
                }
            }
            TextKind::Area { .. } => TextKind::Point,
        };
        let after = Annotation {
            id,
            shape: Shape::Text {
                anchor: new_anchor,
                kind: new_kind,
                content: content.clone(),
            },
            style: before.style,
            rotation: before.rotation,
        };
        *slot = after.clone();
        self.selected = Some((source, id));
        self.history.push(AnnotationCommand::Replace {
            source,
            before,
            after,
        });
        true
    }

    /// Cancels any in-flight drag and reverts the affected annotation to its pre-drag state.
    pub fn cancel_drag(&mut self) -> bool {
        let Some(drag) = self.drag.take() else {
            return false;
        };
        match drag {
            ActiveDrag::Draw { .. }
            | ActiveDrag::TextPlace { .. }
            | ActiveDrag::TextHighlight { .. } => {}
            ActiveDrag::Move {
                source,
                orig_index,
                current_source,
                id,
                original,
                clone_id,
                ..
            } => {
                if let Some(cid) = clone_id {
                    if let Some(list) = self.annotations.get_mut(&current_source) {
                        list.retain(|a| a.id != cid);
                    }
                    if let Some(list) = self.annotations.get_mut(&source)
                        && let Some(slot) = list.iter_mut().find(|a| a.id == id)
                    {
                        *slot = original;
                    }
                } else if current_source != source {
                    if let Some(list) = self.annotations.get_mut(&current_source) {
                        list.retain(|a| a.id != id);
                    }
                    let list = self.annotations.entry(source).or_default();
                    let pos = orig_index.min(list.len());
                    list.insert(pos, original);
                } else if let Some(list) = self.annotations.get_mut(&source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == id)
                {
                    *slot = original;
                }
                self.selected = Some((source, id));
            }
            ActiveDrag::ResizeBox {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::ResizeEndpoint {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragControlPoint {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragVertex {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::ResizeBubbleTail {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::Rotate {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::ResizeMarginHighlight {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragMarginAnchor {
                source,
                id,
                original,
                ..
            } => {
                if let Some(list) = self.annotations.get_mut(&source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == id)
                {
                    *slot = original;
                }
            }
        }
        true
    }

    /// Starts a text-snapping highlight brush gesture from `start_screen`.
    pub fn begin_text_highlight(
        &mut self,
        start_screen: Point,
        granularity: Granularity,
        initial_pages: Vec<(PageSourceId, Vec<(NormPoint, NormPoint)>)>,
    ) {
        if !self.visible {
            self.visible = true;
        }
        self.history.break_coalesce();
        self.selected = None;
        let style = self.style_for(ToolId::Highlight);
        let previews = initial_pages
            .into_iter()
            .filter(|(_, quads)| !quads.is_empty())
            .map(|(source, quads)| {
                (
                    source,
                    Annotation {
                        id: AnnotationId(0),
                        shape: Shape::Highlight {
                            quads,
                            kind: TextMarkupKind::Highlight,
                        },
                        style,
                        rotation: 0.0,
                    },
                )
            })
            .collect();
        self.drag = Some(ActiveDrag::TextHighlight {
            start_screen,
            granularity,
            style,
            previews,
        });
    }

    /// Updates the live preview quads of an in-flight text highlight brush.
    pub fn update_text_highlight(
        &mut self,
        pages: Vec<(PageSourceId, Vec<(NormPoint, NormPoint)>)>,
    ) {
        if let Some(ActiveDrag::TextHighlight {
            style, previews, ..
        }) = &mut self.drag
        {
            let style = *style;
            *previews = pages
                .into_iter()
                .filter(|(_, quads)| !quads.is_empty())
                .map(|(source, quads)| {
                    (
                        source,
                        Annotation {
                            id: AnnotationId(0),
                            shape: Shape::Highlight {
                                quads,
                                kind: TextMarkupKind::Highlight,
                            },
                            style,
                            rotation: 0.0,
                        },
                    )
                })
                .collect();
        }
    }

    /// Opens an existing `Shape::Text` or `Shape::Bubble` for live inline editing.
    pub(super) fn open_existing_inline_edit(
        &mut self,
        source: PageSourceId,
        ann: Annotation,
        paper: PaperFrame,
    ) -> bool {
        match ann.shape {
            Shape::Text {
                anchor,
                kind,
                content,
            } => {
                self.begin_text_edit(
                    source,
                    anchor,
                    kind,
                    TextEditTarget::Text,
                    Some(ann.id),
                    content,
                    ann.style,
                    0,
                    ann.rotation,
                );
                true
            }
            Shape::Bubble {
                anchor,
                kind,
                tail,
                content,
            } => {
                let pinned_tip = if matches!(kind, TextKind::Point) {
                    let temp = Annotation {
                        id: ann.id,
                        shape: Shape::Bubble {
                            anchor,
                            kind,
                            tail,
                            content: content.clone(),
                        },
                        style: ann.style,
                        rotation: ann.rotation,
                    };
                    bubble_tail_info(&temp, paper, paper.page_points)
                        .map(|(_, tip_vis, _)| paper.vis_to_norm(tip_vis))
                } else {
                    None
                };
                self.begin_text_edit(
                    source,
                    anchor,
                    kind,
                    TextEditTarget::Bubble {
                        tail,
                        pinned_tip,
                        paper,
                    },
                    Some(ann.id),
                    content,
                    ann.style,
                    0,
                    ann.rotation,
                );
                true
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
                self.begin_text_edit(
                    source,
                    box_a,
                    TextKind::Area { end: box_b },
                    TextEditTarget::MarginNote {
                        quads,
                        box_a,
                        box_b,
                        control_points,
                        highlight_side,
                        box_side,
                    },
                    Some(ann.id),
                    content,
                    ann.style,
                    0,
                    0.0,
                );
                true
            }
            Shape::StickyNote {
                quads,
                anchor,
                content,
            } => {
                self.begin_text_edit(
                    source,
                    anchor,
                    TextKind::Point,
                    TextEditTarget::StickyNote { quads, anchor },
                    Some(ann.id),
                    content,
                    ann.style,
                    0,
                    0.0,
                );
                true
            }
            _ => false,
        }
    }

    /// Opens inline editing when clicking a [`Shape::StickyNote`] badge even outside
    /// annotation mode (Adobe Acrobat sticky note behavior).
    pub fn try_edit_sticky_note_at(&mut self, hit: PageHit) -> bool {
        if !self.visible {
            return false;
        }
        let paper = hit.view.paper_frame();
        let target = self.annotations.get(&hit.source).and_then(|list| {
            list.iter().rev().find(|ann| {
                if let Shape::StickyNote { anchor, .. } = &ann.shape {
                    let badge = super::super::model::sticky_note_badge_rect(*anchor, paper);
                    let p = hit.view.screen_to_paper_screen(hit.point_screen);
                    let pad = 4.5;
                    p.x >= badge.x - pad
                        && p.x <= badge.x + badge.width + pad
                        && p.y >= badge.y - pad
                        && p.y <= badge.y + badge.height + pad
                } else {
                    false
                }
            })
        });
        let Some(ann) = target.cloned() else {
            return false;
        };
        self.open_existing_inline_edit(hit.source, ann, paper)
    }

    /// Opens inline editing when double-clicking a [`Shape::MarginNote`] card even outside
    /// annotation mode, so readers can immediately revise margin notes without toggling tools.
    pub fn try_edit_margin_note_at(&mut self, hit: PageHit) -> bool {
        if !self.visible {
            return false;
        }
        let paper = hit.view.paper_frame();
        let target = self.annotations.get(&hit.source).and_then(|list| {
            list.iter().rev().find(|ann| {
                matches!(ann.shape, Shape::MarginNote { .. })
                    && super::super::hit_test::hit_annotation(
                        ann,
                        hit.point_vis,
                        paper,
                        paper.page_points,
                    )
            })
        });
        let Some(ann) = target.cloned() else {
            return false;
        };
        self.open_existing_inline_edit(hit.source, ann, paper)
    }

    /// Returns the effective tool taking temporary `Ctrl`/`Cmd` Select lending
    /// into account. Disabled while inline text editing or mid-drag so editing
    /// shortcuts (`Ctrl+C/V/A/Z`) and in-flight gestures are never disrupted.
    pub fn effective_tool(&self, temp_select: bool) -> ToolId {
        if temp_select
            && self.mode_open
            && !self.is_text_editing()
            && !self.is_dragging()
            && !self.active_tool.is_pointer()
        {
            ToolId::Select
        } else {
            self.active_tool
        }
    }

    /// Handles a left mouse press on a page while annotation mode is active.
    /// When `outcome.consumed` is `false`, the viewer performs native PDF text
    /// selection / link clicking (1B).
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pointer_down(&mut self, hit: PageHit, double_click: bool) -> PointerDownOutcome {
        self.pointer_down_with_select(hit, double_click, false)
    }

    /// Handles a left mouse press on a page with optional temporary `Ctrl`/`Cmd`
    /// Select-tool lending (Illustrator / VectorCraft behaviour).
    pub fn pointer_down_with_select(
        &mut self,
        hit: PageHit,
        double_click: bool,
        temp_select: bool,
    ) -> PointerDownOutcome {
        self.pointer_down_with_mods(hit, double_click, temp_select, false)
    }

    /// Handles a left mouse press on a page with temporary `Ctrl`/`Cmd` Select
    /// lending and `Shift` angle-constraint support (used by multi-point Polygon/Curve).
    pub fn pointer_down_with_mods(
        &mut self,
        hit: PageHit,
        double_click: bool,
        temp_select: bool,
        shift: bool,
    ) -> PointerDownOutcome {
        if !self.mode_open {
            return PointerDownOutcome::default();
        }
        self.history.break_coalesce();
        let tool = self.effective_tool(temp_select);
        if tool.is_hand() {
            return PointerDownOutcome::default();
        }
        let paper = hit.view.paper_frame();

        // 1. If an annotation on this page is already selected and visible, check its
        //    bounding-box / endpoint / bubble-tail handles first across ALL tools
        //    (matching `hover_cursor` and VectorCraft #5477).
        let scale_properties = tool == ToolId::Scale;
        if self.visible
            && let Some(sel_id) = self.selected_on(hit.source)
            && let Some(selected_ann) = self
                .annotations
                .get(&hit.source)
                .and_then(|list| list.iter().find(|a| a.id == sel_id))
                .cloned()
            && let Some(handle) = hit_selection_handle(
                &selected_ann,
                hit.point_vis,
                paper,
                paper.page_points,
                scale_properties,
            )
        {
            self.drag = match handle {
                SelectionHandle::Box(h) => {
                    let orig_bounds = selected_ann.visual_bounds(paper, paper.page_points);
                    let mut scale_base = selected_ann.clone();
                    // In Select/Text mode, dragging any of the 8 surrounding handles on a
                    // Point text or Auto bubble seamlessly upgrades it to a fixed-width
                    // auto-wrapping box (PowerPoint-style). In Scale mode, keep `TextKind::Point`
                    // so font size scales proportionally.
                    if !scale_properties {
                        match &mut scale_base.shape {
                            Shape::Bubble {
                                anchor,
                                kind: kind @ TextKind::Point,
                                ..
                            }
                            | Shape::Text {
                                anchor,
                                kind: kind @ TextKind::Point,
                                ..
                            } => {
                                *anchor =
                                    paper.vis_to_norm(VisPoint::new(orig_bounds.x0, orig_bounds.y0));
                                *kind = TextKind::Area {
                                    end: paper
                                        .vis_to_norm(VisPoint::new(orig_bounds.x1, orig_bounds.y1)),
                                };
                            }
                            _ => {}
                        }
                    }
                    Some(ActiveDrag::ResizeBox {
                        source: hit.source,
                        id: sel_id,
                        original: selected_ann,
                        scale_base,
                        handle: h,
                        orig_bounds,
                        scale_properties,
                        view: hit.view,
                    })
                }
                SelectionHandle::LineStart => Some(ActiveDrag::ResizeEndpoint {
                    source: hit.source,
                    id: sel_id,
                    original: selected_ann,
                    is_end: false,
                    scale_properties,
                }),
                SelectionHandle::LineEnd => Some(ActiveDrag::ResizeEndpoint {
                    source: hit.source,
                    id: sel_id,
                    original: selected_ann,
                    is_end: true,
                    scale_properties,
                }),
                SelectionHandle::ControlPoint(idx) => {
                    if double_click {
                        let mut updated = selected_ann.clone();
                        let removed = match &mut updated.shape {
                            Shape::Line { control_points, .. }
                            | Shape::Arrow { control_points, .. }
                            | Shape::MarginNote { control_points, .. }
                                if idx < control_points.len() =>
                            {
                                control_points.remove(idx);
                                true
                            }
                            _ => false,
                        };
                        if removed
                            && let Some(list) = self.annotations.get_mut(&hit.source)
                            && let Some(slot) = list.iter_mut().find(|a| a.id == sel_id)
                        {
                            *slot = updated.clone();
                            self.history.push(AnnotationCommand::Replace {
                                source: hit.source,
                                before: selected_ann,
                                after: updated,
                            });
                            return PointerDownOutcome {
                                consumed: true,
                                focus_text_input: false,
                                recorded_edit: true,
                            };
                        }
                        None
                    } else {
                        Some(ActiveDrag::DragControlPoint {
                            source: hit.source,
                            id: sel_id,
                            original: selected_ann,
                            index: idx,
                        })
                    }
                }
                SelectionHandle::CurveInsert(seg_idx) => {
                    let norm = paper.vis_to_norm(hit.point_vis);
                    let mut inserted_idx = seg_idx;
                    if let Some(list) = self.annotations.get_mut(&hit.source)
                        && let Some(slot) = list.iter_mut().find(|a| a.id == sel_id)
                    {
                        match &mut slot.shape {
                            Shape::Line { control_points, .. }
                            | Shape::Arrow { control_points, .. }
                            | Shape::MarginNote { control_points, .. } => {
                                inserted_idx = seg_idx.min(control_points.len());
                                control_points.insert(inserted_idx, norm);
                            }
                            _ => {}
                        }
                    }
                    Some(ActiveDrag::DragControlPoint {
                        source: hit.source,
                        id: sel_id,
                        original: selected_ann,
                        index: inserted_idx,
                    })
                }
                SelectionHandle::Vertex(idx) => {
                    if double_click {
                        let mut updated = selected_ann.clone();
                        let removed = match &mut updated.shape {
                            Shape::Polygon { points, closed } | Shape::Curve { points, closed } => {
                                let min_keep = if *closed { 3 } else { 2 };
                                if points.len() > min_keep && idx < points.len() {
                                    points.remove(idx);
                                    true
                                } else {
                                    false
                                }
                            }
                            _ => false,
                        };
                        if removed
                            && let Some(list) = self.annotations.get_mut(&hit.source)
                            && let Some(slot) = list.iter_mut().find(|a| a.id == sel_id)
                        {
                            *slot = updated.clone();
                            self.history.push(AnnotationCommand::Replace {
                                source: hit.source,
                                before: selected_ann,
                                after: updated,
                            });
                            return PointerDownOutcome {
                                consumed: true,
                                focus_text_input: false,
                                recorded_edit: true,
                            };
                        }
                        None
                    } else {
                        Some(ActiveDrag::DragVertex {
                            source: hit.source,
                            id: sel_id,
                            original: selected_ann,
                            index: idx,
                        })
                    }
                }
                SelectionHandle::Rotate(corner) => {
                    let center_vis = selected_ann
                        .visual_bounds(paper, paper.page_points)
                        .center();
                    let start_angle =
                        (hit.point_vis.y - center_vis.y).atan2(hit.point_vis.x - center_vis.x);
                    Some(ActiveDrag::Rotate {
                        source: hit.source,
                        id: sel_id,
                        original: selected_ann,
                        center_vis,
                        start_angle,
                        corner,
                        view: hit.view,
                    })
                }
                SelectionHandle::BubbleTail => {
                    bubble_tail_info(&selected_ann, paper, paper.page_points).map(
                        |(body_rect_screen, _, metrics)| ActiveDrag::ResizeBubbleTail {
                            source: hit.source,
                            id: sel_id,
                            original: selected_ann,
                            body_rect_screen,
                            metrics,
                        },
                    )
                }
                SelectionHandle::MarginHighlightStart | SelectionHandle::MarginHighlightEnd => {
                    if let Shape::MarginNote { quads, .. } = &selected_ann.shape
                        && let Some((st, sb, et, eb)) =
                            super::super::model::margin_note_highlight_handles(quads, paper)
                    {
                        let anchor_paper = if handle == SelectionHandle::MarginHighlightStart {
                            // Dragging start -> keep trailing edge fixed.
                            Point::new((et.x - 2.0).max(st.x), (et.y + eb.y) * 0.5)
                        } else {
                            // Dragging end -> keep leading edge fixed.
                            Point::new((st.x + 2.0).min(et.x), (st.y + sb.y) * 0.5)
                        };
                        let anchor_screen = hit.view.paper_screen_to_screen(anchor_paper);
                        Some(ActiveDrag::ResizeMarginHighlight {
                            source: hit.source,
                            id: sel_id,
                            original: selected_ann,
                            anchor_screen,
                        })
                    } else {
                        None
                    }
                }
                SelectionHandle::MarginLeaderStart => Some(ActiveDrag::DragMarginAnchor {
                    source: hit.source,
                    id: sel_id,
                    original: selected_ann,
                    is_box_end: false,
                }),
                SelectionHandle::MarginLeaderEnd => Some(ActiveDrag::DragMarginAnchor {
                    source: hit.source,
                    id: sel_id,
                    original: selected_ann,
                    is_box_end: true,
                }),
            };
            return PointerDownOutcome {
                consumed: true,
                focus_text_input: false,
                recorded_edit: false,
            };
        }

        // 2. Text & Bubble tools: pressing an existing matching annotation lets you drag
        //    to reposition it (or click without dragging / double-click to edit); clicking
        //    or dragging empty page starts Point/Auto (click) or Fixed-width Area (drag).
        if matches!(tool, ToolId::Text | ToolId::Bubble) {
            let is_bubble = tool == ToolId::Bubble;
            if self.visible
                && let Some(list) = self.annotations.get(&hit.source)
                && let Some(hit_id) =
                    hit_topmost_annotation(list, hit.point_vis, paper, paper.page_points)
                && let Some(ann) = list.iter().find(|a| a.id == hit_id).cloned()
                && ((is_bubble && matches!(ann.shape, Shape::Bubble { .. }))
                    || (!is_bubble && matches!(ann.shape, Shape::Text { .. })))
            {
                if double_click {
                    let focused = self.open_existing_inline_edit(hit.source, ann, paper);
                    return PointerDownOutcome {
                        consumed: true,
                        focus_text_input: focused,
                        recorded_edit: false,
                    };
                }
                let orig_index = self
                    .annotations
                    .get(&hit.source)
                    .and_then(|list| list.iter().position(|a| a.id == ann.id))
                    .unwrap_or(0);
                self.selected = Some((hit.source, ann.id));
                self.drag = Some(ActiveDrag::Move {
                    source: hit.source,
                    orig_index,
                    current_source: hit.source,
                    origin_view: hit.view,
                    current_view: hit.view,
                    id: ann.id,
                    original: ann,
                    start_screen: hit.point_screen,
                    start_vis: hit.point_vis,
                    began: false,
                    clone_id: None,
                    open_text_on_click: true,
                });
                return PointerDownOutcome {
                    consumed: true,
                    focus_text_input: false,
                    recorded_edit: false,
                };
            }
            if !self.visible {
                self.visible = true;
            }
            self.selected = None;
            let norm = paper.vis_to_norm(hit.point_vis);
            self.drag = Some(ActiveDrag::TextPlace {
                source: hit.source,
                is_bubble,
                start_vis: hit.point_vis,
                current_vis: hit.point_vis,
                rect_vis: VisRect::from_points(hit.point_vis, hit.point_vis),
                anchor: norm,
                end: norm,
                began_area: false,
                view: hit.view,
            });
            return PointerDownOutcome {
                consumed: true,
                focus_text_input: false,
                recorded_edit: false,
            };
        }

        // 3. Pointer tools (`Select` and `Scale`, also lent temporarily via Ctrl/Cmd):
        //    Double-clicking a text or bubble annotation opens inline IME editor.
        //    Clicking an annotation selects it (and starts Move drag for movable shapes).
        //    Clicking empty space clears selection and passes through to PDF text/links!
        if tool.is_pointer() {
            if self.visible
                && let Some(list) = self.annotations.get(&hit.source)
                && let Some(hit_id) =
                    hit_topmost_annotation(list, hit.point_vis, paper, paper.page_points)
            {
                let original = list.iter().find(|a| a.id == hit_id).cloned().unwrap();
                if double_click
                    && matches!(
                        original.shape,
                        Shape::Text { .. }
                            | Shape::Bubble { .. }
                            | Shape::MarginNote { .. }
                            | Shape::StickyNote { .. }
                    )
                {
                    let focused = self.open_existing_inline_edit(hit.source, original, paper);
                    return PointerDownOutcome {
                        consumed: true,
                        focus_text_input: focused,
                        recorded_edit: false,
                    };
                }
                let orig_index = list.iter().position(|a| a.id == hit_id).unwrap_or(0);
                self.selected = Some((hit.source, hit_id));
                if !matches!(
                    original.shape,
                    Shape::Highlight { .. } | Shape::InternalLink { .. }
                ) {
                    self.drag = Some(ActiveDrag::Move {
                        source: hit.source,
                        orig_index,
                        current_source: hit.source,
                        origin_view: hit.view,
                        current_view: hit.view,
                        id: hit_id,
                        original,
                        start_screen: hit.point_screen,
                        start_vis: hit.point_vis,
                        began: false,
                        clone_id: None,
                        open_text_on_click: false,
                    });
                }
                return PointerDownOutcome {
                    consumed: true,
                    focus_text_input: false,
                    recorded_edit: false,
                };
            }
            self.selected = None;
            return PointerDownOutcome::default();
        }

        // 3.5 Multi-click Polygon / Curve tools with magnetic close-to-start snapping.
        if matches!(tool, ToolId::Polygon | ToolId::Curve) {
            if !self.visible {
                self.visible = true;
            }
            if let Some(draft) = &self.multipoint
                && draft.source == hit.source
                && draft.tool == tool
            {
                let start_screen = paper.norm_to_screen(draft.points[0]);
                let snap_close = draft.points.len() >= 3
                    && (draft.snapping_to_start
                        || start_screen.distance(hit.point_screen)
                            <= super::super::interaction::MAGNETIC_SNAP_PX);
                if snap_close {
                    let recorded_edit = self.finish_multipoint(true);
                    return PointerDownOutcome {
                        consumed: true,
                        focus_text_input: false,
                        recorded_edit,
                    };
                }
                if double_click && draft.points.len() >= 2 {
                    let recorded_edit = self.finish_multipoint(false);
                    return PointerDownOutcome {
                        consumed: true,
                        focus_text_input: false,
                        recorded_edit,
                    };
                }
                let next_vis = if shift
                    && let Some(&last) = draft.points.last()
                {
                    let prev = paper.norm_to_vis(last);
                    let (dx, dy) = super::super::geometry::constrain_angle_45(
                        hit.point_vis.x - prev.x,
                        hit.point_vis.y - prev.y,
                    );
                    VisPoint::new(prev.x + dx, prev.y + dy)
                } else {
                    hit.point_vis
                };
                let next_norm = paper.vis_to_norm(next_vis);
                let next_screen = paper.vis_to_screen(next_vis);
                if let Some(draft) = &mut self.multipoint {
                    let duplicate = draft.points.last().is_some_and(|prev| {
                        paper.norm_to_screen(*prev).distance(next_screen) < 1.5
                    });
                    if !duplicate {
                        draft.points.push(next_norm);
                    }
                    draft.cursor_vis = Some(next_vis);
                    draft.snapping_to_start = false;
                }
                return PointerDownOutcome {
                    consumed: true,
                    focus_text_input: false,
                    recorded_edit: false,
                };
            }
            let recorded_prev = self.finish_multipoint(false);
            self.selected = None;
            let style = self.style_for(tool);
            let first_norm = paper.vis_to_norm(hit.point_vis);
            self.multipoint = Some(super::super::interaction::MultiPointDraft {
                source: hit.source,
                tool,
                points: vec![first_norm],
                cursor_vis: Some(hit.point_vis),
                snapping_to_start: false,
                style,
            });
            return PointerDownOutcome {
                consumed: true,
                focus_text_input: false,
                recorded_edit: recorded_prev,
            };
        }

        // 4. Ready geometric / freehand drawing tool (including non-text highlight brush): start drawing on this page.
        if !tool.descriptor().is_ready() {
            return PointerDownOutcome::default();
        }
        if !self.visible {
            self.visible = true;
        }
        self.selected = None;
        let style = self.style_for(tool);
        self.drag = Some(ActiveDrag::Draw {
            source: hit.source,
            tool,
            start_vis: hit.point_vis,
            last_vis: hit.point_vis,
            current_vis: hit.point_vis,
            style,
            points_vis: vec![hit.point_vis],
            preview: None,
        });
        PointerDownOutcome {
            consumed: true,
            focus_text_input: false,
            recorded_edit: false,
        }
    }

    /// For an in-flight `Move` drag, returns the projected screen-space center
    /// of the moved annotation at `screen_pos` so callers can resolve the target
    /// page under the annotation body when the cursor rests inside a page gap.
    pub fn move_preview_center_screen(
        &self,
        screen_pos: Point,
        origin_view: PageView,
        shift: bool,
    ) -> Option<Point> {
        let ActiveDrag::Move {
            original,
            start_screen,
            ..
        } = self.drag.as_ref()?
        else {
            return None;
        };
        let (screen_dx, screen_dy) = if shift {
            let dx = screen_pos.x - start_screen.x;
            let dy = screen_pos.y - start_screen.y;
            if dx.abs() >= dy.abs() {
                (dx, 0.0)
            } else {
                (0.0, dy)
            }
        } else {
            (screen_pos.x - start_screen.x, screen_pos.y - start_screen.y)
        };
        let paper = origin_view.paper_frame();
        let orig_center = original.visual_bounds(paper, paper.page_points).center();
        let orig_screen = origin_view.paper_vis_to_screen(orig_center);
        Some(Point::new(
            orig_screen.x + screen_dx,
            orig_screen.y + screen_dy,
        ))
    }

    /// Updates an in-flight drag on pointer motion within its originating page.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn pointer_drag(&mut self, point_vis: VisPoint, view: PageView, mods: PointerMods) {
        self.pointer_drag_with_target(view.paper_vis_to_screen(point_vis), view, None, mods);
    }

    /// Updates an in-flight drag on pointer motion, transferring `Move` (and
    /// `Alt`-clone) gestures seamlessly onto `target` when dragged across pages.
    pub fn pointer_drag_with_target(
        &mut self,
        screen_pos: Point,
        origin_view: PageView,
        target: Option<(PageSourceId, PageView)>,
        mods: PointerMods,
    ) {
        let paper = origin_view.paper_frame();
        let point_vis = origin_view.screen_to_paper_vis(screen_pos);
        let tf = paper;
        let Some(mut drag) = self.drag.take() else {
            return;
        };

        match &mut drag {
            ActiveDrag::Draw {
                tool,
                start_vis,
                last_vis,
                current_vis,
                style,
                points_vis,
                preview,
                ..
            } => {
                // Illustrator Space-to-reposition while drawing geometric shapes.
                if mods.space && !matches!(*tool, ToolId::Freehand | ToolId::Highlight) {
                    let dx = point_vis.x - last_vis.x;
                    let dy = point_vis.y - last_vis.y;
                    start_vis.x += dx;
                    start_vis.y += dy;
                }
                *last_vis = point_vis;
                *current_vis = point_vis;
                if matches!(*tool, ToolId::Freehand | ToolId::Highlight) && !mods.shift {
                    push_freehand_sample(points_vis, point_vis, tf);
                }
                *preview = build_draw_annotation(
                    AnnotationId(0),
                    *tool,
                    *start_vis,
                    *current_vis,
                    points_vis,
                    *style,
                    tf,
                    mods,
                );
            }
            ActiveDrag::TextPlace {
                start_vis,
                current_vis,
                rect_vis,
                anchor,
                end,
                began_area,
                ..
            } => {
                *current_vis = point_vis;
                if !*began_area && start_vis.distance(point_vis) >= tf.px_to_vis(AREA_TEXT_DRAG_PX)
                {
                    *began_area = true;
                }
                if *began_area {
                    let r = drag_rect(*start_vis, *current_vis, mods.shift, mods.alt);
                    *rect_vis = r;
                    *anchor = tf.vis_to_norm(VisPoint::new(r.x0, r.y0));
                    *end = tf.vis_to_norm(VisPoint::new(r.x1, r.y1));
                }
            }
            ActiveDrag::TextHighlight { .. } => {}
            ActiveDrag::Move {
                source,
                orig_index,
                current_source,
                origin_view: drag_origin_view,
                current_view,
                id,
                original,
                start_screen,
                start_vis,
                began,
                clone_id,
                ..
            } => {
                if !*began && !exceeded_move_threshold(*start_vis, point_vis, tf) {
                    self.drag = Some(drag);
                    return;
                }
                *began = true;
                let (screen_dx, screen_dy) = if mods.shift {
                    let dx = screen_pos.x - start_screen.x;
                    let dy = screen_pos.y - start_screen.y;
                    if dx.abs() >= dy.abs() {
                        (dx, 0.0)
                    } else {
                        (0.0, dy)
                    }
                } else {
                    (screen_pos.x - start_screen.x, screen_pos.y - start_screen.y)
                };

                let (dst_source, dst_view) = if matches!(
                    original.shape,
                    Shape::MarginNote { .. } | Shape::StickyNote { .. }
                ) {
                    (*source, *drag_origin_view)
                } else {
                    match target {
                        Some((ts, tview)) => (ts, tview),
                        None => (*current_source, *current_view),
                    }
                };
                let moved =
                    original.moved_across_views(*drag_origin_view, dst_view, screen_dx, screen_dy);

                if mods.alt {
                    let cid = match *clone_id {
                        Some(cid) => {
                            let mut cloned = moved;
                            cloned.id = cid;
                            if *current_source != dst_source {
                                if let Some(list) = self.annotations.get_mut(current_source) {
                                    list.retain(|a| a.id != cid);
                                }
                                self.annotations.entry(dst_source).or_default().push(cloned);
                            } else if let Some(list) = self.annotations.get_mut(&dst_source)
                                && let Some(slot) = list.iter_mut().find(|a| a.id == cid)
                            {
                                *slot = cloned;
                            }
                            cid
                        }
                        None => {
                            let cid = self.allocate_id();
                            *clone_id = Some(cid);
                            // Ensure the original stays untouched on its home page.
                            if *current_source != *source {
                                if let Some(list) = self.annotations.get_mut(current_source) {
                                    list.retain(|a| a.id != *id);
                                }
                                let list = self.annotations.entry(*source).or_default();
                                let pos = (*orig_index).min(list.len());
                                list.insert(pos, original.clone());
                            } else if let Some(list) = self.annotations.get_mut(source)
                                && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                            {
                                *slot = original.clone();
                            }
                            let mut cloned = moved;
                            cloned.id = cid;
                            self.annotations.entry(dst_source).or_default().push(cloned);
                            cid
                        }
                    };
                    *current_source = dst_source;
                    *current_view = dst_view;
                    self.selected = Some((dst_source, cid));
                } else {
                    if let Some(cid) = clone_id.take() {
                        if let Some(list) = self.annotations.get_mut(current_source) {
                            list.retain(|a| a.id != cid);
                        }
                        // `id` is still resting on `*source`.
                        *current_source = *source;
                    }
                    if *current_source != dst_source {
                        if let Some(list) = self.annotations.get_mut(current_source) {
                            list.retain(|a| a.id != *id);
                        }
                        self.annotations.entry(dst_source).or_default().push(moved);
                    } else if let Some(list) = self.annotations.get_mut(&dst_source)
                        && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                    {
                        *slot = moved;
                    }
                    *current_source = dst_source;
                    *current_view = dst_view;
                    self.selected = Some((dst_source, *id));
                }
            }
            ActiveDrag::ResizeBox {
                source,
                id,
                scale_base,
                handle,
                orig_bounds,
                scale_properties,
                ..
            } => {
                let rot = if scale_base.supports_rotation() {
                    scale_base.rotation
                } else {
                    0.0
                };
                let orig_center = orig_bounds.center();
                let local_pt = if rot.abs() > 1e-5 {
                    super::super::geometry::rotate_vis(point_vis, orig_center, -rot)
                } else {
                    point_vis
                };
                let proportional = mods.shift
                    || (*scale_properties
                        && matches!(
                            scale_base.shape,
                            Shape::Text {
                                kind: TextKind::Point,
                                ..
                            } | Shape::Bubble {
                                kind: TextKind::Point,
                                ..
                            }
                        ));
                let scale =
                    bbox::scale_for_drag(*orig_bounds, *handle, local_pt, proportional, mods.alt);
                let mut resized = if *scale_properties {
                    let (ax, ay) = handle.axes();
                    let factor = if ax && ay {
                        (scale.sx.abs() * scale.sy.abs()).sqrt()
                    } else if ax {
                        scale.sx.abs()
                    } else {
                        scale.sy.abs()
                    };
                    scale_base.scaled_with_properties(tf, scale, *orig_bounds, factor)
                } else {
                    scale_base.scaled(tf, scale)
                };
                if rot.abs() > 1e-5 {
                    // Keep the world-space anchor (opposite handle or center) pinned
                    // even though the resized box rotates around its new center.
                    let local_anchor = scale.origin;
                    let world_before =
                        super::super::geometry::rotate_vis(local_anchor, orig_center, rot);
                    let new_bounds = VisRect::from_points(
                        scale.apply(VisPoint::new(orig_bounds.x0, orig_bounds.y0)),
                        scale.apply(VisPoint::new(orig_bounds.x1, orig_bounds.y1)),
                    );
                    let world_after =
                        super::super::geometry::rotate_vis(local_anchor, new_bounds.center(), rot);
                    let dx = world_before.x - world_after.x;
                    let dy = world_before.y - world_after.y;
                    if dx.abs() > 1e-6 || dy.abs() > 1e-6 {
                        resized = resized.translated(tf, dx, dy);
                    }
                }
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    *slot = resized;
                }
            }
            ActiveDrag::Rotate {
                source,
                id,
                original,
                center_vis,
                start_angle,
                ..
            } => {
                let angle = (point_vis.y - center_vis.y).atan2(point_vis.x - center_vis.x);
                let raw = original.rotation + (angle - *start_angle);
                let next_rot = if mods.shift {
                    super::super::geometry::snap_angle_15(raw)
                } else {
                    super::super::geometry::normalize_radians(raw)
                };
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    let mut updated = original.clone();
                    updated.rotation = next_rot;
                    *slot = updated;
                }
            }
            ActiveDrag::ResizeEndpoint {
                source,
                id,
                original,
                is_end,
                scale_properties,
            } => {
                let resized = drag_endpoint(
                    original,
                    *is_end,
                    point_vis,
                    tf,
                    mods.shift,
                    *scale_properties,
                );
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    *slot = resized;
                }
            }
            ActiveDrag::DragControlPoint {
                source, id, index, ..
            } => {
                let norm = tf.vis_to_norm(point_vis);
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    match &mut slot.shape {
                        Shape::Line { control_points, .. }
                        | Shape::Arrow { control_points, .. }
                        | Shape::MarginNote { control_points, .. }
                            if *index < control_points.len() =>
                        {
                            control_points[*index] = norm;
                        }
                        _ => {}
                    }
                }
            }
            ActiveDrag::DragVertex {
                source,
                id,
                original,
                index,
            } => {
                let local_vis = if original.rotation.abs() > 1e-5 && original.supports_rotation() {
                    let center = original.visual_bounds(tf, tf.page_points).center();
                    super::super::geometry::rotate_vis(point_vis, center, -original.rotation)
                } else {
                    point_vis
                };
                let norm = tf.vis_to_norm(local_vis);
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    match &mut slot.shape {
                        Shape::Polygon { points, .. } | Shape::Curve { points, .. }
                            if *index < points.len() =>
                        {
                            points[*index] = norm;
                        }
                        _ => {}
                    }
                }
            }
            ActiveDrag::ResizeBubbleTail {
                source,
                id,
                original,
                body_rect_screen,
                metrics,
            } => {
                let updated = drag_bubble_tail(
                    original,
                    *body_rect_screen,
                    *metrics,
                    tf.vis_to_screen(point_vis),
                );
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    *slot = updated;
                }
            }
            ActiveDrag::ResizeMarginHighlight { .. } => {}
            ActiveDrag::DragMarginAnchor {
                source,
                id,
                is_box_end,
                ..
            } => {
                let pt_screen = tf.vis_to_screen(point_vis);
                if let Some(list) = self.annotations.get_mut(source)
                    && let Some(slot) = list.iter_mut().find(|a| a.id == *id)
                {
                    let style = slot.style;
                    if let Shape::MarginNote {
                        quads,
                        box_a,
                        box_b,
                        content,
                        control_points,
                        highlight_side,
                        box_side,
                    } = &mut slot.shape
                    {
                        let (card, _, _) = super::super::model::margin_note_card_layout(
                            *box_a, *box_b, content, style, tf,
                        );
                        if *is_box_end {
                            *box_side = super::super::model::nearest_anchor_side(card, pt_screen);
                        } else if let Some(leader) =
                            super::super::model::margin_note_leader_geometry(
                                quads,
                                card,
                                control_points,
                                *highlight_side,
                                *box_side,
                                tf,
                            )
                        {
                            *highlight_side = super::super::model::nearest_anchor_side(
                                leader.highlight_bounds,
                                pt_screen,
                            );
                        }
                    }
                }
            }
        }

        self.drag = Some(drag);
    }

    /// Commits an in-flight drag on pointer release and records a reversible
    /// undo step (or opens the inline text editor for a `TextPlace` gesture).
    pub fn pointer_up(&mut self) -> PointerUpOutcome {
        let Some(drag) = self.drag.take() else {
            return PointerUpOutcome::default();
        };
        let mut moved_or_resized = None;
        let recorded_edit = match drag {
            ActiveDrag::Draw {
                source,
                preview: Some(mut ann),
                ..
            } => {
                let id = self.allocate_id();
                ann.id = id;
                self.annotations
                    .entry(source)
                    .or_default()
                    .push(ann.clone());
                self.selected = Some((source, id));
                self.history.push(AnnotationCommand::Add { source, ann });
                true
            }
            ActiveDrag::TextPlace {
                source,
                is_bubble,
                anchor,
                end,
                began_area,
                view,
                ..
            } => {
                let paper = view.paper_frame();
                let page_rotation = view.rotation;
                let upright_rotation = view.upright_paper_angle();
                let (anchor, kind) = if began_area {
                    if page_rotation % 2 == 1 {
                        // Swap half-width/half-height around center in paper space so
                        // `upright_rotation = ±90°` rotates it back to the user's screen W×H.
                        let p0 = paper.norm_to_vis(anchor);
                        let p1 = paper.norm_to_vis(end);
                        let c = VisPoint::new((p0.x + p1.x) * 0.5, (p0.y + p1.y) * 0.5);
                        let hw = (p1.x - p0.x).abs() * 0.5;
                        let hh = (p1.y - p0.y).abs() * 0.5;
                        let a_new = paper.vis_to_norm(VisPoint::new(c.x - hh, c.y - hw));
                        let b_new = paper.vis_to_norm(VisPoint::new(c.x + hh, c.y + hw));
                        (a_new, TextKind::Area { end: b_new })
                    } else {
                        (anchor, TextKind::Area { end })
                    }
                } else {
                    (anchor, TextKind::Point)
                };
                if is_bubble {
                    let style = self.style_for(ToolId::Bubble);
                    let click_y = view.paper_norm_to_screen(anchor).y;
                    let side = if !began_area && click_y - view.rect.y < 58.0 {
                        BubbleSide::Top
                    } else {
                        BubbleSide::Bottom
                    };
                    let target = TextEditTarget::Bubble {
                        tail: BubbleTail { side, offset: 0.5 },
                        pinned_tip: (!began_area).then_some(anchor),
                        paper,
                    };
                    self.begin_text_edit(
                        source,
                        anchor,
                        kind,
                        target,
                        None,
                        String::new(),
                        style,
                        page_rotation,
                        upright_rotation,
                    );
                } else {
                    let style = self.style_for(ToolId::Text);
                    self.begin_text_edit(
                        source,
                        anchor,
                        kind,
                        TextEditTarget::Text,
                        None,
                        String::new(),
                        style,
                        page_rotation,
                        upright_rotation,
                    );
                }
                return PointerUpOutcome {
                    recorded_edit: false,
                    focus_text_input: true,
                    moved_or_resized: None,
                };
            }
            ActiveDrag::TextHighlight { previews, .. } => {
                if previews.is_empty() {
                    false
                } else {
                    let mut commands = Vec::with_capacity(previews.len());
                    let mut last_added = None;
                    for (source, mut ann) in previews {
                        let id = self.allocate_id();
                        ann.id = id;
                        last_added = Some((source, id));
                        self.annotations
                            .entry(source)
                            .or_default()
                            .push(ann.clone());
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
            }
            ActiveDrag::Move {
                source,
                orig_index,
                current_source,
                origin_view,
                current_view,
                id,
                original,
                began,
                clone_id,
                open_text_on_click,
                ..
            } => {
                if !began {
                    if open_text_on_click
                        && self.open_existing_inline_edit(
                            source,
                            original,
                            origin_view.paper_frame(),
                        )
                    {
                        return PointerUpOutcome {
                            recorded_edit: false,
                            focus_text_input: true,
                            moved_or_resized: None,
                        };
                    }
                    false
                } else if let Some(cid) = clone_id {
                    let cloned = self
                        .annotations
                        .get_mut(&current_source)
                        .and_then(|list| list.iter_mut().find(|a| a.id == cid))
                        .map(|slot| {
                            *slot = slot.clamped_visible_on_page(current_view);
                            slot.clone()
                        });
                    if let Some(cloned) = cloned {
                        moved_or_resized = Some((current_source, cid));
                        self.history.push(AnnotationCommand::Add {
                            source: current_source,
                            ann: cloned,
                        });
                        true
                    } else {
                        false
                    }
                } else {
                    let after = self
                        .annotations
                        .get_mut(&current_source)
                        .and_then(|list| list.iter_mut().find(|a| a.id == id))
                        .map(|slot| {
                            *slot = slot.clamped_visible_on_page(current_view);
                            slot.clone()
                        });
                    if let Some(after) = after {
                        moved_or_resized = Some((current_source, id));
                        if current_source != source {
                            self.history.push(AnnotationCommand::Batch(vec![
                                AnnotationCommand::Remove {
                                    source,
                                    index: orig_index,
                                    ann: original,
                                },
                                AnnotationCommand::Add {
                                    source: current_source,
                                    ann: after,
                                },
                            ]));
                            true
                        } else if after != original {
                            self.history.push(AnnotationCommand::Replace {
                                source,
                                before: original,
                                after,
                            });
                            true
                        } else {
                            false
                        }
                    } else {
                        false
                    }
                }
            }
            ActiveDrag::ResizeBox {
                source,
                id,
                original,
                ..
            } => {
                if let Some(after) = self
                    .annotations
                    .get(&source)
                    .and_then(|list| list.iter().find(|a| a.id == id))
                    .cloned()
                    && after != original
                {
                    moved_or_resized = Some((source, id));
                    self.history.push(AnnotationCommand::Replace {
                        source,
                        before: original,
                        after,
                    });
                    true
                } else {
                    false
                }
            }
            ActiveDrag::ResizeEndpoint {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragControlPoint {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragVertex {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::ResizeBubbleTail {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::Rotate {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::ResizeMarginHighlight {
                source,
                id,
                original,
                ..
            }
            | ActiveDrag::DragMarginAnchor {
                source,
                id,
                original,
                ..
            } => {
                if let Some(after) = self
                    .annotations
                    .get(&source)
                    .and_then(|list| list.iter().find(|a| a.id == id))
                    .cloned()
                    && after != original
                {
                    self.history.push(AnnotationCommand::Replace {
                        source,
                        before: original,
                        after,
                    });
                    true
                } else {
                    false
                }
            }
            ActiveDrag::Draw { preview: None, .. } => false,
        };
        PointerUpOutcome {
            recorded_edit,
            focus_text_input: false,
            moved_or_resized,
        }
    }

    /// Returns an override cursor for the annotation layer without modifiers.
    #[cfg(test)]
    pub fn hover_cursor(&self, hit: Option<PageHit>) -> Option<mouse::Interaction> {
        self.hover_cursor_with_mods(hit, keyboard::Modifiers::default())
            .map(|c| c.interaction)
    }

    /// Returns a VectorCraft-matched cursor (standard `iced` interaction plus
    /// optional DPI-aware SVG cursor), or `None` to fall through to
    /// the viewer's native PDF text/link cursor.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn hover_cursor_with_mods(
        &self,
        hit: Option<PageHit>,
        mods: keyboard::Modifiers,
    ) -> Option<ResolvedCursor> {
        self.hover_cursor_for(hit, mods, false)
    }

    /// Resolves the annotation-layer cursor, taking into account whether the
    /// pointer is currently hovering selectable PDF text (`over_text`) so the
    /// Highlight tool can switch seamlessly between text-highlight and brush cursors.
    pub fn hover_cursor_for(
        &self,
        hit: Option<PageHit>,
        mods: keyboard::Modifiers,
        over_text: bool,
    ) -> Option<ResolvedCursor> {
        if !self.mode_open {
            return None;
        }
        let standard = |interaction| ResolvedCursor {
            interaction,
            custom: CustomCursor::None,
        };
        let custom = |interaction, custom| ResolvedCursor {
            interaction,
            custom,
        };

        if let Some(drag) = &self.drag {
            return Some(match drag {
                ActiveDrag::Draw { tool, .. } => match tool {
                    ToolId::Freehand => {
                        if mods.shift() {
                            custom(mouse::Interaction::Crosshair, CustomCursor::PencilStraight)
                        } else {
                            custom(mouse::Interaction::Crosshair, CustomCursor::PencilNew)
                        }
                    }
                    ToolId::Highlight => {
                        custom(mouse::Interaction::Crosshair, CustomCursor::HighlightBrush)
                    }
                    _ => custom(mouse::Interaction::Crosshair, CustomCursor::OpenCrosshair),
                },
                ActiveDrag::TextPlace { began_area, .. } => {
                    if *began_area {
                        custom(mouse::Interaction::Crosshair, CustomCursor::OpenCrosshair)
                    } else {
                        standard(mouse::Interaction::Text)
                    }
                }
                ActiveDrag::TextHighlight { .. } => standard(mouse::Interaction::Text),
                ActiveDrag::Move { .. } => {
                    if mods.alt() {
                        custom(mouse::Interaction::Copy, CustomCursor::SelectionCopy)
                    } else {
                        custom(mouse::Interaction::Grabbing, CustomCursor::SelectionArrow)
                    }
                }
                ActiveDrag::ResizeBubbleTail { .. } => {
                    custom(mouse::Interaction::Grabbing, CustomCursor::Grabbing)
                }
                ActiveDrag::ResizeBox {
                    handle,
                    scale_base,
                    view,
                    ..
                } => standard(handle.cursor_rotated(view.screen_angle(scale_base.rotation))),
                ActiveDrag::Rotate {
                    source,
                    id,
                    corner,
                    view,
                    ..
                } => {
                    let rot = self
                        .annotations
                        .get(source)
                        .and_then(|list| list.iter().find(|a| a.id == *id))
                        .map_or(0.0, |a| a.rotation);
                    custom(
                        mouse::Interaction::Grabbing,
                        rotate_cursor_for(*corner, view.screen_angle(rot)),
                    )
                }
                ActiveDrag::ResizeEndpoint { .. } => {
                    custom(mouse::Interaction::Crosshair, CustomCursor::OpenCrosshair)
                }
                ActiveDrag::DragControlPoint { .. }
                | ActiveDrag::DragVertex { .. }
                | ActiveDrag::DragMarginAnchor { .. } => {
                    custom(mouse::Interaction::Grabbing, CustomCursor::Grabbing)
                }
                ActiveDrag::ResizeMarginHighlight { .. } => {
                    standard(mouse::Interaction::ResizingHorizontally)
                }
            });
        }

        let temp_select = mods.command() && !self.is_text_editing();
        let tool = self.effective_tool(temp_select);

        if let Some(hit) = hit {
            let paper = hit.view.paper_frame();
            if self.visible
                && let Some(sel_id) = self.selected_on(hit.source)
                && let Some(ann) = self
                    .annotations
                    .get(&hit.source)
                    .and_then(|list| list.iter().find(|a| a.id == sel_id))
            {
                if let Some(handle) = hit_selection_handle(
                    ann,
                    hit.point_vis,
                    paper,
                    paper.page_points,
                    tool == ToolId::Scale,
                ) {
                    let screen_rot = hit.view.screen_angle(ann.rotation);
                    return Some(match handle {
                        SelectionHandle::Box(h) => standard(h.cursor_rotated(screen_rot)),
                        SelectionHandle::Rotate(corner) => custom(
                            mouse::Interaction::Grab,
                            rotate_cursor_for(corner, screen_rot),
                        ),
                        SelectionHandle::LineStart | SelectionHandle::LineEnd => ResolvedCursor {
                            interaction: handle.cursor(),
                            custom: CustomCursor::OpenCrosshair,
                        },
                        SelectionHandle::ControlPoint(_)
                        | SelectionHandle::CurveInsert(_)
                        | SelectionHandle::Vertex(_)
                        | SelectionHandle::BubbleTail
                        | SelectionHandle::MarginHighlightStart
                        | SelectionHandle::MarginHighlightEnd
                        | SelectionHandle::MarginLeaderStart
                        | SelectionHandle::MarginLeaderEnd => standard(handle.cursor()),
                    });
                }
                if ((tool == ToolId::Text && matches!(ann.shape, Shape::Text { .. }))
                    || (tool == ToolId::Bubble && matches!(ann.shape, Shape::Bubble { .. })))
                    && super::super::hit_test::hit_annotation(
                        ann,
                        hit.point_vis,
                        paper,
                        paper.page_points,
                    )
                {
                    return Some(if mods.alt() {
                        custom(mouse::Interaction::Copy, CustomCursor::SelectionCopy)
                    } else {
                        custom(mouse::Interaction::Grab, CustomCursor::SelectionMove)
                    });
                }
            }

            if tool.is_pointer()
                && self.visible
                && let Some(list) = self.annotations.get(&hit.source)
                && let Some(hit_id) =
                    hit_topmost_annotation(list, hit.point_vis, paper, paper.page_points)
            {
                let is_highlight = list
                    .iter()
                    .find(|a| a.id == hit_id)
                    .is_some_and(|a| matches!(a.shape, Shape::Highlight { .. }));
                return Some(if is_highlight {
                    standard(mouse::Interaction::Pointer)
                } else if mods.alt() {
                    custom(mouse::Interaction::Copy, CustomCursor::SelectionCopy)
                } else {
                    custom(mouse::Interaction::Grab, CustomCursor::SelectionMove)
                });
            }
        }

        if tool.is_pointer() {
            if temp_select && !self.active_tool.is_pointer() {
                return Some(custom(
                    mouse::Interaction::Idle,
                    CustomCursor::SelectionArrow,
                ));
            }
            // Permanent Select/Scale over empty page/canvas: let the viewer check PDF
            // links/text first, then fall back to `CustomCursor::SelectionArrow`.
            None
        } else {
            match tool {
                ToolId::Highlight => Some(if over_text {
                    standard(mouse::Interaction::Text)
                } else {
                    custom(mouse::Interaction::Crosshair, CustomCursor::HighlightBrush)
                }),
                ToolId::Text => Some(standard(mouse::Interaction::Text)),
                ToolId::Freehand => Some(if mods.shift() {
                    custom(mouse::Interaction::Crosshair, CustomCursor::PencilStraight)
                } else {
                    custom(mouse::Interaction::Crosshair, CustomCursor::PencilNew)
                }),
                ToolId::Bubble => Some(custom(
                    mouse::Interaction::Crosshair,
                    CustomCursor::BubbleCrosshair,
                )),
                ToolId::Rect
                | ToolId::Ellipse
                | ToolId::Line
                | ToolId::Arrow
                | ToolId::Polygon
                | ToolId::Curve => Some(custom(
                    mouse::Interaction::Crosshair,
                    CustomCursor::OpenCrosshair,
                )),
                ToolId::Hand => Some(custom(mouse::Interaction::Grab, CustomCursor::Grab)),
                ToolId::Select | ToolId::Scale => None,
            }
        }
    }
}

/// Maps a corner handle plus the annotation's current clockwise `rotation` to one
/// of the 4 Figma-style directional curved rotate cursors.
fn rotate_cursor_for(corner: bbox::Handle, rotation: f32) -> CustomCursor {
    let base = match corner {
        bbox::Handle::TopLeft => 0,
        bbox::Handle::TopRight => 1,
        bbox::Handle::BottomRight => 2,
        bbox::Handle::BottomLeft => 3,
        _ => 0,
    };
    let step = (rotation / std::f32::consts::FRAC_PI_2).round() as i32;
    match (base + step).rem_euclid(4) {
        0 => CustomCursor::RotateTopLeft,
        1 => CustomCursor::RotateTopRight,
        2 => CustomCursor::RotateBottomRight,
        _ => CustomCursor::RotateBottomLeft,
    }
}

/// Resolved cursor for the annotation layer: standard `iced` interaction plus
/// an optional VectorCraft custom SVG cursor rendered at native DPI on Windows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResolvedCursor {
    pub interaction: mouse::Interaction,
    pub custom: CustomCursor,
}

/// Convenience helper for building a [`PageHit`] from a [`PageView`] and viewport point.
pub fn make_page_hit(source: PageSourceId, view: PageView, screen_point: Point) -> PageHit {
    PageHit {
        source,
        view,
        point_vis: view.screen_to_paper_vis(screen_point),
        point_screen: screen_point,
    }
}
