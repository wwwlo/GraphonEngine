//! Геометрия в логических пунктах окна редактора. Пропорции панелей остаются в сеансе.
use egui::{self, CursorIcon, Id, PointerButton, Pos2, Rect, Response, Ui, Vec2};
use std::sync::{Arc, Mutex};

pub(super) const PADDING: f32 = 10.0;
const VIEWPORT_MARGIN: f32 = 8.0;
const GRIP: f32 = 8.0;
const CORNER: f32 = 17.0;
const DIVIDER: f32 = 12.0;
const MIN_WIDTH: f32 = 334.0;
const MIN_HEIGHT: f32 = 315.0;

pub(super) const ICON_MIN: f32 = 24.0;
pub(super) const ICON_MAX: f32 = 144.0;
const ICON_DEFAULT: f32 = 30.0;

#[derive(Clone, Copy, Default)]
pub(crate) struct SavedLayout {
    pub(crate) bounds: Option<[f32; 4]>,
    pub(crate) icon_size: Option<f32>,
}

/// Shared by the editor settings lifecycle and the active picker. Restoring
/// layout never opens the catalog or starts previews.
#[derive(Clone, Default)]
pub(crate) struct SavedPreferences(Arc<Mutex<SavedLayout>>);

impl SavedPreferences {
    pub(crate) fn bind(&self, ctx: &egui::Context) {
        ctx.data_mut(|d| d.insert_temp(Self::id(), self.clone()));
    }

    pub(super) fn id() -> Id {
        super::state_id().with("saved_layout")
    }

    pub(crate) fn snapshot(&self) -> SavedLayout {
        *self.0.lock().unwrap()
    }

    pub(crate) fn restore(&self, bounds: Option<[f32; 4]>, icon_size: Option<f32>) {
        *self.0.lock().unwrap() = SavedLayout {
            bounds: bounds.filter(valid_bounds),
            icon_size: icon_size.and_then(normalize_icon_size),
        };
    }

    fn set_bounds(&self, position: Pos2, size: Vec2, viewport: Rect) {
        let local = position - viewport.min;
        self.0.lock().unwrap().bounds =
            Some([local.x, local.y, size.x, size.y]).filter(valid_bounds);
    }
}

fn valid_bounds(b: &[f32; 4]) -> bool {
    b.iter().all(|n| n.is_finite()) && b[2] > 0.0 && b[3] > 0.0
}

fn normalize_icon_size(size: f32) -> Option<f32> {
    size.is_finite()
        .then(|| size.round().clamp(ICON_MIN, ICON_MAX))
}

pub(super) struct Preferences {
    pub(super) saved: SavedPreferences,
    split: f32,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            saved: SavedPreferences::default(),
            split: 0.66,
        }
    }
}

impl Preferences {
    fn desired_size(&self) -> Vec2 {
        self.saved
            .snapshot()
            .bounds
            .map_or(egui::vec2(546.0, 504.0), |b| egui::vec2(b[2], b[3]))
    }

    pub(super) fn icon_size(&self) -> f32 {
        self.saved.snapshot().icon_size.unwrap_or(ICON_DEFAULT)
    }

    pub(super) fn set_icon_size(&self, size: f32) {
        self.saved.0.lock().unwrap().icon_size = normalize_icon_size(size);
    }
}

pub(super) fn row_height(icon_size: f32) -> f32 {
    (icon_size + 4.0).max(34.0)
}

/// Only transient mouse gesture origins belong to one opening.
#[derive(Default)]
pub(super) struct Placement {
    move_start: Option<Pos2>,
    window_drag: Option<(ResizeEdge, Vec2)>,
    divider_drag: Option<f32>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    Right,
    Bottom,
    Corner,
}

fn work_area(viewport: Rect) -> Rect {
    let margin = VIEWPORT_MARGIN.min(viewport.size().min_elem() * 0.04);
    viewport.shrink(margin)
}

fn clamp_size(size: Vec2, area: Rect) -> Vec2 {
    let max = area.size();
    let min = egui::vec2(MIN_WIDTH, MIN_HEIGHT).min(max);
    size.max(min).min(max)
}

fn clamp_origin(origin: Pos2, size: Vec2, area: Rect) -> Pos2 {
    origin.clamp(area.min, (area.max - size).max(area.min))
}

impl Placement {
    pub(super) fn resolve(&self, viewport: Rect, preferences: &Preferences) -> Rect {
        let area = work_area(viewport);
        let size = clamp_size(preferences.desired_size(), area);
        let initial = preferences
            .saved
            .snapshot()
            .bounds
            .map_or(area.center() - size / 2.0, |b| {
                viewport.min + egui::vec2(b[0], b[1])
            });
        // Resolution of a constrained viewport must never modify the saved layout.
        Rect::from_min_size(clamp_origin(initial, size, area), size)
    }
}

#[derive(Clone, Copy)]
pub(super) struct Grips {
    pub(super) right: Rect,
    pub(super) bottom: Rect,
    pub(super) corner: Rect,
}

impl Grips {
    pub(super) fn new(window: Rect, title_bottom: f32) -> Self {
        let right = window.right();
        let bottom = window.bottom();
        Self {
            right: Rect::from_min_max(
                egui::pos2(right - GRIP, title_bottom),
                egui::pos2(right, (bottom - CORNER).max(title_bottom)),
            ),
            bottom: Rect::from_min_max(
                egui::pos2(window.left(), bottom - GRIP),
                egui::pos2(right - CORNER, bottom),
            ),
            corner: Rect::from_min_size(
                window.right_bottom() - Vec2::splat(CORNER),
                Vec2::splat(CORNER),
            ),
        }
    }
}

#[derive(Default)]
pub(super) struct Gesture {
    pub(super) active: bool,
    pub(super) stopped: bool,
}

impl Gesture {
    fn from_response(resp: &Response) -> Self {
        let stopped = resp.drag_stopped_by(PointerButton::Primary);
        Self {
            active: resp.dragged_by(PointerButton::Primary) || stopped,
            stopped,
        }
    }
}

pub(super) fn move_from_title(
    area: &mut Ui,
    band: Rect,
    corners: egui::CornerRadius,
    window: Rect,
    placement: &mut Placement,
    prefs: &Preferences,
) -> Gesture {
    // Use the outer modal UI. The inner header clip excludes the top padding.
    let response = area.interact(
        band,
        area.id().with("texture_picker_move"),
        egui::Sense::drag(),
    );
    let visible = |pos: Pos2| {
        let in_corner = |from_side: f32, radius: u8| {
            let r = f32::from(radius).min(window.size().min_elem() * 0.5);
            let d = egui::vec2(r - from_side, r - (pos.y - window.top())).max(Vec2::ZERO);
            d.length_sq() <= r * r
        };
        band.contains(pos)
            && in_corner(pos.x - window.left(), corners.nw)
            && in_corner(window.right() - pos.x, corners.ne)
    };
    if response.drag_started_by(PointerButton::Primary) {
        placement.move_start = area
            .input(|i| i.pointer.press_origin())
            .filter(|&p| visible(p))
            .map(|_| window.min);
    }
    let Some(start) = placement.move_start else {
        if response.hover_pos().is_some_and(visible) {
            area.ctx().set_cursor_icon(CursorIcon::Grab);
        }
        return Gesture::default();
    };
    if response.dragged_by(PointerButton::Primary) {
        area.ctx().set_cursor_icon(CursorIcon::Grabbing);
        if let Some(delta) = response.total_drag_delta() {
            let viewport = area.ctx().content_rect();
            let origin = clamp_origin(start + delta, window.size(), work_area(viewport));
            prefs
                .saved
                .set_bounds(origin, prefs.desired_size(), viewport);
            area.ctx().request_repaint();
        }
    }
    let gesture = Gesture::from_response(&response);
    if gesture.stopped {
        placement.move_start = None;
    }
    gesture
}

pub(super) fn resize_window(
    ui: &mut Ui,
    window: Rect,
    grip: Grips,
    id: Id,
    placement: &mut Placement,
    prefs: &mut Preferences,
) -> Gesture {
    let mut gesture = Gesture::default();
    for (edge, rect, cursor, suffix) in [
        (
            ResizeEdge::Right,
            grip.right,
            CursorIcon::ResizeHorizontal,
            "right",
        ),
        (
            ResizeEdge::Bottom,
            grip.bottom,
            CursorIcon::ResizeVertical,
            "bottom",
        ),
        (
            ResizeEdge::Corner,
            grip.corner,
            CursorIcon::ResizeNwSe,
            "corner",
        ),
    ] {
        let response = ui
            .interact(rect, id.with(suffix), egui::Sense::drag())
            .on_hover_and_drag_cursor(cursor);
        if response.drag_started_by(PointerButton::Primary) {
            placement.window_drag = Some((edge, window.size()));
        }
        if response.dragged_by(PointerButton::Primary) {
            if let (Some((active, initial)), Some(delta)) =
                (placement.window_drag, response.total_drag_delta())
            {
                if active == edge {
                    let wanted = match edge {
                        ResizeEdge::Right => initial + egui::vec2(delta.x, 0.0),
                        ResizeEdge::Bottom => initial + egui::vec2(0.0, delta.y),
                        ResizeEdge::Corner => initial + delta,
                    };
                    let viewport = ui.ctx().content_rect();
                    // The edge under the mouse moves, never the opposite corner.
                    let allowed = Rect::from_min_max(window.min, work_area(viewport).max);
                    let size = clamp_size(wanted, allowed);
                    let preferred = prefs.desired_size();
                    let size = match edge {
                        ResizeEdge::Right => egui::vec2(size.x, preferred.y),
                        ResizeEdge::Bottom => egui::vec2(preferred.x, size.y),
                        ResizeEdge::Corner => size,
                    };
                    prefs.saved.set_bounds(window.min, size, viewport);
                    ui.ctx().request_repaint();
                }
            }
        }
        let status = Gesture::from_response(&response);
        if status.stopped {
            placement.window_drag = None;
        }
        gesture.active |= status.active;
        gesture.stopped |= status.stopped;
        if edge == ResizeEdge::Corner {
            let at = rect.right_bottom() - Vec2::splat(4.0);
            let fg = if response.hovered() || status.active {
                ui.visuals().widgets.hovered.fg_stroke
            } else {
                ui.visuals().widgets.inactive.fg_stroke
            };
            for n in [3.0, 7.0, 11.0] {
                ui.painter()
                    .line_segment([at - egui::vec2(n, 0.0), at - egui::vec2(0.0, n)], fg);
            }
        }
    }
    gesture
}

#[derive(Clone, Copy)]
pub(super) struct Panes {
    pub(super) list: Rect,
    pub(super) divider: Rect,
    pub(super) details: Rect,
}

impl Panes {
    pub(super) fn new(area: Rect, prefs: &Preferences) -> Self {
        let available = (area.height() - DIVIDER).max(0.0);
        let list_h = Self::bounded_list_height(available * prefs.split, available);
        let split = area.top() + list_h;
        let after_split = (split + DIVIDER).min(area.bottom());
        Self {
            list: Rect::from_min_max(area.min, egui::pos2(area.right(), split)),
            divider: Rect::from_min_max(
                egui::pos2(area.left(), split),
                egui::pos2(area.right(), after_split),
            ),
            details: Rect::from_min_max(egui::pos2(area.left(), after_split), area.max),
        }
    }

    fn bounded_list_height(wanted: f32, budget: f32) -> f32 {
        let min_list = (budget * 0.45).min(58.0);
        let min_details = (budget * 0.48).min(105.0);
        wanted.clamp(min_list, budget - min_details)
    }

    pub(super) fn drag_divider(
        self,
        ui: &mut Ui,
        id: Id,
        placement: &mut Placement,
        prefs: &mut Preferences,
    ) -> Gesture {
        let response = ui
            .interact(self.divider, id, egui::Sense::drag())
            .on_hover_and_drag_cursor(CursorIcon::ResizeVertical);
        if response.drag_started_by(PointerButton::Primary) {
            placement.divider_drag = Some(self.list.height());
        }
        if response.dragged_by(PointerButton::Primary) {
            if let (Some(initial), Some(delta)) =
                (placement.divider_drag, response.total_drag_delta())
            {
                let budget = self.list.height() + self.details.height();
                if budget > 0.0 {
                    prefs.split = Self::bounded_list_height(initial + delta.y, budget) / budget;
                    ui.ctx().request_repaint();
                }
            }
        }
        let gesture = Gesture::from_response(&response);
        if gesture.stopped {
            placement.divider_drag = None;
        }
        let center = self.divider.center();
        let painter = ui.painter();
        let grip = Rect::from_center_size(center, egui::vec2(46.0, 5.0));
        let color = if response.hovered() || gesture.active {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().widgets.noninteractive.fg_stroke.color
        };
        painter.line_segment(
            [self.divider.left_center(), self.divider.right_center()],
            ui.visuals().widgets.noninteractive.bg_stroke,
        );
        painter.rect_filled(grip, 2.0, color);
        gesture
    }
}
