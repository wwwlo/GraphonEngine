//! Uniform keyboard and drop semantics over a panel's already-flattened rows.
//! The caller owns stable IDs, selection, validation, undo and virtualization.
use egui::{Event, Id, Key, Modifiers, Rect, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SelectionMode {
    Replace,
    Extend,
    Toggle,
    CursorOnly,
    AddRange,
}

impl SelectionMode {
    pub(crate) fn click(m: Modifiers) -> Self {
        match (m.ctrl || m.command, m.shift) {
            (true, true) => Self::AddRange,
            (true, false) => Self::Toggle,
            (false, true) => Self::Extend,
            (false, false) => Self::Replace,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeAction {
    Select(usize, SelectionMode),
    SetOpen(usize, bool),
    Activate(usize),
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct TreeKey {
    pub key: Key,
    pub selection: SelectionMode,
}
impl TreeKey {
    pub(crate) fn resolve(
        self,
        len: usize,
        current: Option<usize>,
        depth: impl Fn(usize) -> usize,
        branch: impl Fn(usize) -> Option<bool>,
    ) -> Option<TreeAction> {
        self.resolve_indexed(len, current, &depth, branch, |i| {
            let target = depth(i).checked_sub(1)?;
            (0..i)
                .rev()
                .find(|&j| depth(j) <= target)
                .filter(|&j| depth(j) == target)
        })
    }

    pub(crate) fn resolve_indexed(
        self,
        len: usize,
        current: Option<usize>,
        depth: impl Fn(usize) -> usize,
        branch: impl Fn(usize) -> Option<bool>,
        parent: impl Fn(usize) -> Option<usize>,
    ) -> Option<TreeAction> {
        if len == 0 {
            return None;
        }
        let current = current.filter(|&x| x < len);
        let i = current.unwrap_or(0);
        let select = |idx| Some(TreeAction::Select(idx, self.selection));
        match self.key {
            Key::Home => select(0),
            Key::End => select(len - 1),
            Key::ArrowUp => select(current.map_or(len - 1, |i| i.saturating_sub(1))),
            Key::ArrowDown => select(current.map_or(0, |i| (i + 1).min(len - 1))),
            Key::ArrowRight if current.is_none() => select(0),
            Key::ArrowLeft if current.is_none() => select(0),
            Key::ArrowRight => match branch(i) {
                Some(false) => Some(TreeAction::SetOpen(i, true)),
                Some(true) if i + 1 < len && depth(i + 1) > depth(i) => select(i + 1),
                _ => None,
            },
            Key::ArrowLeft => {
                if branch(i) == Some(true) {
                    Some(TreeAction::SetOpen(i, false))
                } else {
                    parent(i).filter(|&j| j < i).and_then(select)
                }
            }
            Key::Enter => Some(TreeAction::Activate(i)),
            Key::Space => select(i),
            _ => None,
        }
    }
}

/// Stable identities allow the window event router to distinguish an editor tree
/// from text entry without inferring the owner from the pointer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TreeOwner {
    Outliner,
    AssetBrowser,
    UiEditor,
}
impl TreeOwner {
    pub(crate) fn id(self) -> Id {
        Id::new(match self {
            Self::Outliner => "graphon hierarchy tree keyboard",
            Self::AssetBrowser => "graphon asset folders keyboard",
            Self::UiEditor => "graphon ui document tree keyboard",
        })
    }
}
/// One noninteractive focus target survives scrolling, unlike a row button.
/// This creates no geometry and does not intercept pointer/drag interactions.
#[derive(Clone, Copy)]
pub(crate) struct TreeFocus {
    id: Id,
}
impl TreeFocus {
    pub(crate) fn new(ui: &Ui, id: Id) -> Self {
        let clip = ui.max_rect().intersect(ui.clip_rect());
        ui.interact(
            Rect::from_min_size(clip.min, egui::Vec2::ZERO),
            id,
            egui::Sense::focusable_noninteractive(),
        );
        if ui.memory(|m| m.has_focus(id)) {
            let press = ui.input(|i| {
                i.pointer
                    .any_pressed()
                    .then(|| i.pointer.interact_pos())
                    .flatten()
            });
            if press.is_some_and(|p| {
                !clip.contains(p) || ui.ctx().layer_id_at(p) != Some(ui.layer_id())
            }) {
                ui.memory_mut(|m| m.surrender_focus(id));
            } else {
                Self { id }.remember_layer(ui);
                Self { id }.lock(ui);
            }
        }
        Self { id }
    }
    pub(crate) fn paint_cursor(self, ui: &Ui, rect: Rect) {
        if self.active(ui) {
            ui.painter().rect_stroke(
                rect,
                2.,
                egui::Stroke::new(1., crate::theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
    }
    pub(crate) fn existing(id: Id) -> Self {
        Self { id }
    }
    // Context::read_response calls get_response again. In egui 0.36 this
    // can surrender focus on a physical release outside the zero-sized target.
    // The global shortcut router must observe ownership, never mutate it.
    fn remember_layer(self, ui: &Ui) {
        let key = self.id.with("focus layer");
        ui.data_mut(|d| d.insert_temp(key, ui.layer_id()));
    }

    pub(crate) fn owns(ctx: &egui::Context, id: Id) -> bool {
        if !ctx.memory(|m| m.has_focus(id)) || egui::Popup::is_any_open(ctx) {
            return false;
        }
        ctx.data(|d| d.get_temp::<egui::LayerId>(id.with("focus layer")))
            .is_some_and(|layer| ctx.memory(|m| m.is_above_modal_layer(layer)))
    }
    pub(crate) fn owner(ctx: &egui::Context) -> Option<TreeOwner> {
        let id = ctx.memory(|m| m.focused())?;
        [
            TreeOwner::Outliner,
            TreeOwner::AssetBrowser,
            TreeOwner::UiEditor,
        ]
        .into_iter()
        .find(|owner| owner.id() == id && Self::owns(ctx, id))
    }
    fn lock(self, ui: &Ui) {
        ui.memory_mut(|m| {
            m.set_focus_lock_filter(
                self.id,
                egui::EventFilter {
                    horizontal_arrows: true,
                    vertical_arrows: true,
                    ..Default::default()
                },
            )
        });
    }
    pub(crate) fn claim(self, ui: &Ui) {
        if ui.is_enabled() && ui.memory(|m| m.is_above_modal_layer(ui.layer_id())) {
            self.remember_layer(ui);
            ui.memory_mut(|m| m.request_focus(self.id));
            self.lock(ui);
        }
    }
    pub(crate) fn active(self, ui: &Ui) -> bool {
        ui.is_enabled()
            && ui.memory(|m| m.has_focus(self.id) && m.is_above_modal_layer(ui.layer_id()))
            && !egui::Popup::is_any_open(ui.ctx())
    }
    pub(crate) fn input(self, ui: &Ui, enabled: bool) -> Option<TreeKey> {
        if !enabled || !self.active(ui) {
            return None;
        }
        let result=ui.input_mut(|i|{
            let p=i.events.iter().position(|event| matches!(event,Event::Key{key:Key::ArrowUp|Key::ArrowDown|Key::ArrowLeft|Key::ArrowRight|Key::Home|Key::End|Key::Enter|Key::Space,pressed:true,modifiers,..} if !modifiers.alt))?;
            let Event::Key{key,modifiers,..}=i.events.remove(p) else{unreachable!()};
            let mut selection=SelectionMode::click(modifiers);
            if selection==SelectionMode::Toggle && !matches!(key,Key::Space|Key::Enter){
                selection=SelectionMode::CursorOnly;
            }
            Some(TreeKey{key,selection})
        });
        if result.is_some() {
            // The very first arrow after clicking can precede egui's first
            // stored lock filter. Do not then move focus a second time.
            ui.memory_mut(|m| m.move_focus(egui::FocusDirection::None));
        }
        result
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum DropZone {
    Above,
    Into,
    Below,
}
impl DropZone {
    pub(crate) fn at(rect: Rect, y: f32) -> Self {
        let t = (y - rect.top()) / rect.height().max(1.);
        if t < 0.34 {
            Self::Above
        } else if t > 0.66 {
            Self::Below
        } else {
            Self::Into
        }
    }
    pub(crate) fn paint(self, ui: &Ui, rect: Rect) {
        let stroke = egui::Stroke::new(2., crate::theme::ACCENT);
        match self {
            Self::Into => {
                ui.painter()
                    .rect_stroke(rect, 2., stroke, egui::StrokeKind::Inside);
            }
            Self::Above | Self::Below => {
                let y = if self == Self::Above {
                    rect.top()
                } else {
                    rect.bottom()
                };
                ui.painter().line_segment(
                    [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
                    stroke,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn observing_tree_owner_on_row_release_does_not_surrender_keyboard_focus() {
        let ctx = egui::Context::default();
        let mut clicked = false;
        let mut center = egui::Pos2::ZERO;
        for stage in 0..5 {
            let mut input = egui::RawInput::default();
            if stage == 2 || stage == 3 {
                input.events.push(Event::PointerMoved(center));
                input.events.push(Event::PointerButton {
                    pos: center,
                    button: egui::PointerButton::Primary,
                    pressed: stage == 2,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut out = ctx.run_ui(input, |ui| {
                let owner = TreeOwner::UiEditor;
                let focus = TreeFocus::new(ui, owner.id());
                let row = ui.button("row");
                center = row.rect.center();
                if row.clicked() {
                    focus.claim(ui);
                    clicked = true;
                }
                if clicked {
                    assert_eq!(TreeFocus::owner(ui.ctx()), Some(owner));
                    assert_eq!(TreeFocus::owner(ui.ctx()), Some(owner));
                    assert!(focus.active(ui));
                }
            });
            out.textures_delta.clear();
        }
        assert!(clicked);
    }

    #[test]
    fn navigation_uses_the_logical_flat_order_not_submitted_widgets() {
        let depth = [0, 1, 1, 2, 0];
        let resolve = |key, i| {
            TreeKey {
                key,
                selection: SelectionMode::Replace,
            }
            .resolve(
                5,
                Some(i),
                |j| depth[j],
                |j| {
                    if j == 0 {
                        Some(true)
                    } else if j == 2 {
                        Some(false)
                    } else {
                        None
                    }
                },
            )
        };
        assert_eq!(
            resolve(Key::ArrowRight, 0),
            Some(TreeAction::Select(1, SelectionMode::Replace))
        );
        assert_eq!(
            resolve(Key::ArrowRight, 2),
            Some(TreeAction::SetOpen(2, true))
        );
        assert_eq!(
            resolve(Key::ArrowLeft, 3),
            Some(TreeAction::Select(2, SelectionMode::Replace))
        );
        assert_eq!(
            resolve(Key::ArrowLeft, 0),
            Some(TreeAction::SetOpen(0, false))
        );
        assert_eq!(resolve(Key::ArrowLeft, 4), None);
        assert_eq!(
            resolve(Key::End, 0),
            Some(TreeAction::Select(4, SelectionMode::Replace))
        );
        assert_eq!(resolve(Key::Enter, 2), Some(TreeAction::Activate(2)));
        assert_eq!(
            SelectionMode::click(Modifiers::CTRL | Modifiers::SHIFT),
            SelectionMode::AddRange
        );
        assert_eq!(
            SelectionMode::click(Modifiers::COMMAND),
            SelectionMode::Toggle
        );
    }
    #[test]
    fn drop_band_uses_common_before_into_after_thresholds() {
        let row = Rect::from_min_size(egui::pos2(11., 31.), egui::vec2(80., 23.));
        assert_eq!(DropZone::at(row, row.top()), DropZone::Above);
        assert_eq!(DropZone::at(row, row.center().y), DropZone::Into);
        assert_eq!(DropZone::at(row, row.bottom()), DropZone::Below);
    }
}
