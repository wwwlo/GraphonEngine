//! Transactional egui_dnd lists. Only the grip starts a sort; the floating
//! row and insertion gap belong to egui_dnd, never to the authored scene.
use egui::{Id, Ui};
use egui_dnd::{dnd, DragAxis, DragDropConfig, DragDropItem, Handle};
use std::{sync::Arc, time::Duration};

/// Scene handles restart at 1 on full Open/New, even when reloading the same
/// path. A gesture belongs to the document lifetime, not just its handle.
pub(crate) fn owner(session: &crate::editor::EditorSession, scene: Option<u32>) -> Id {
    Id::new((session.scene_registry_generation, scene))
}

#[derive(Clone)]
struct Hold<T> {
    entries: Arc<[T]>,
    rows: Arc<[usize]>,
    frame: u64,
    pressed_at: Option<u64>,
    origin: egui::Pos2,
}

struct Item {
    id: Id,
    ordinal: usize,
}

impl DragDropItem for Item {
    fn id(&self) -> Id {
        self.id
    }
}

pub(crate) struct Grip<'a> {
    handle: Option<Handle<'a>>,
    pressed: &'a mut bool,
}

impl Grip<'_> {
    pub(crate) fn draw(self, ui: &mut Ui) {
        let draw = |ui: &mut Ui| {
            ui.add_sized([20., 19.], egui::Label::new("⠿").selectable(false));
        };
        if let Some(handle) = self.handle {
            let response = handle.ui(ui, draw);
            *self.pressed |=
                response.contains_pointer() && ui.input(|i| i.pointer.primary_pressed());
            response.on_hover_text("Перетащите для изменения порядка. Esc: отмена.");
        } else {
            ui.add_enabled_ui(false, draw);
        }
    }
}

/// Move through the projected stage, leaving every intervening foreign stage
/// untouched. Each entry moves whole, including its material parameters.
#[derive(Clone, Debug)]
pub(crate) struct Move {
    pub(crate) from: usize,
    pub(crate) to: usize,
}

impl Move {
    pub(crate) fn apply<T>(&self, entries: &mut [T], slots: &[usize]) {
        if self.from >= slots.len() || self.to >= slots.len() {
            return;
        }
        if self.from < self.to {
            for pair in slots[self.from..=self.to].windows(2) {
                entries.swap(pair[0], pair[1]);
            }
        } else {
            for pair in slots[self.to..=self.from].windows(2).rev() {
                entries.swap(pair[0], pair[1]);
            }
        }
    }
}

/// `scope` identifies the owner and stage. `key` identifies the asset (plus
/// occurrence for repeated camera graphs); equality of the complete snapshot
/// rejects structural changes or changed overrides even for duplicate UIDs.
pub(crate) fn show<T: Clone + PartialEq + Send + Sync + 'static>(
    ui: &mut Ui,
    scope: impl egui::AsId,
    entries: &[T],
    slots: &[usize],
    enabled: bool,
    key: impl Fn(usize) -> Id,
    mut row: impl FnMut(&mut Ui, usize, Grip<'_>),
) -> Option<Move> {
    let list = ui.make_persistent_id(("sortable_post_list", scope));
    let frame = ui.ctx().cumulative_frame_nr();
    let (pressed, released, down, any_down, escape, pressed_at, focused) = ui.input(|i| {
        (
            i.pointer.primary_pressed(),
            i.pointer.primary_released(),
            i.pointer.primary_down(),
            i.pointer.any_down(),
            i.key_pressed(egui::Key::Escape),
            i.pointer.press_start_time().map(f64::to_bits),
            i.focused,
        )
    });
    let editable = enabled
        && slots.len() > 1
        && ui.is_enabled()
        && focused
        && !crate::texture_picker::is_open(ui.ctx())
        && ui.memory(|m| m.allows_interaction(ui.layer_id()));
    let mut hold = ui.data_mut(|d| d.get_temp::<Hold<T>>(list));
    let valid = hold.as_ref().is_some_and(|h| {
        editable
            && !escape
            && frame <= h.frame.saturating_add(1)
            && (!down || h.pressed_at == pressed_at)
            && h.entries.as_ref() == entries
            && h.rows.as_ref() == slots
    });
    // Disabled/aborted gestures use a passive lane, so they cannot show a
    // tooltip over a modal or start again simply by re-entering the panel.
    let live = editable && !escape && (valid || pressed || (!any_down && !released));
    if !valid && hold.is_some() {
        hold = None;
        ui.data_mut(|d| d.insert_temp(list.with("drain"), true));
    }
    if !any_down && ui.data_mut(|d| d.remove_temp::<bool>(list.with("drain"))) == Some(true) {
        // A list can disappear while held. Drain the upstream recognizer on a
        // neutral pointer state before ever accepting another gesture.
        dnd(ui, list.with(true)).show(std::iter::empty::<Id>(), |_, _, _, _| {});
    }
    let mut pressed_grip = false;
    let mut occurrences = std::collections::HashMap::<Id, usize>::new();
    let items = slots.iter().enumerate().map(|(ordinal, &slot)| {
        let asset = key(slot);
        let occurrence = occurrences.entry(asset).or_default();
        let id = list.with((asset, *occurrence));
        *occurrence += 1;
        Item { id, ordinal }
    });
    let group = ui.scope(|ui| {
        dnd(ui, list.with(live))
            .with_drag_axis(DragAxis::Vertical)
            // Exclusive grip: claim it on press so a fast first mouse move
            // need not land back on the small handle. A click alone is never committed.
            .with_mouse_config(DragDropConfig {
                click_tolerance_timeout: Duration::ZERO,
                ..DragDropConfig::mouse()
            })
            .with_touch_config(Some(egui_dnd::DragDropConfig::touch_scroll()))
            .show(items, |ui, item, handle, _| {
                row(
                    ui,
                    item.ordinal,
                    Grip {
                        handle: live.then_some(handle),
                        pressed: &mut pressed_grip,
                    },
                );
            })
    });
    if pressed && pressed_grip && live {
        hold = Some(Hold {
            entries: Arc::from(entries),
            rows: Arc::from(slots),
            origin: ui.input(|i| i.pointer.press_origin()).unwrap_or_default(),
            frame,
            pressed_at,
        });
    }
    let moved = hold.as_ref().is_some_and(|h| {
        ui.input(|i| i.pointer.latest_pos())
            .is_some_and(|p| p.distance(h.origin) > 2.)
    });
    let update = (valid && moved && released && ui.rect_contains_pointer(group.response.rect))
        .then(|| group.inner.final_update())
        .flatten();
    ui.data_mut(|d| {
        if down {
            if let Some(mut hold) = hold {
                hold.frame = frame;
                d.insert_temp(list, hold);
                return;
            }
        }
        d.remove::<Hold<T>>(list);
    });
    update.and_then(|m| {
        if m.from >= slots.len() || m.to > slots.len() {
            return None;
        }
        let to = m.to - usize::from(m.to > m.from);
        (to != m.from).then_some(Move { from: m.from, to })
    })
}
