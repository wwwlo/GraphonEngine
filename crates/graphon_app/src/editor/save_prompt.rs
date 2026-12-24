//! Unsaved-document prompts share a single, exclusive input and foreground layer.
use super::{EditorSession, World};
use crate::content_browser::PreviewStore;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Guard {
    Scene,
    Ui,
    Shader,
    Sequence,
}

fn active(s: &EditorSession) -> Option<Guard> {
    if s.pending_guard.is_some() {
        Some(Guard::Scene)
    } else if s.ui_close_pending.is_some() {
        Some(Guard::Ui)
    } else if s.shader_close_pending {
        Some(Guard::Shader)
    } else if s.sequence_editor.has_pending_draft() {
        Some(Guard::Sequence)
    } else {
        None
    }
}

pub(crate) fn pending(session: &EditorSession) -> bool {
    active(session).is_some()
}

/// egui blocks background widgets; several editor canvases also poll InputState directly.
/// Lend events, held keys, drag state and scroll only to the foreground prompt this pass.
/// Widget layout and egui's interaction bookkeeping stay live behind the backdrop.
pub(super) fn mask_background(
    ctx: &egui::Context,
    session: &EditorSession,
) -> impl FnOnce(&egui::Context) {
    let saved = pending(session).then(|| {
        crate::texture_picker::suspend_for_pass(ctx);
        ctx.input_mut(|i| {
            (
                std::mem::take(&mut i.events),
                std::mem::take(&mut i.keys_down),
                std::mem::take(&mut i.pointer),
                std::mem::take(&mut i.modifiers),
                std::mem::take(&mut i.smooth_scroll_delta),
            )
        })
    });
    move |ctx| {
        if let Some((events, keys, pointer, modifiers, scroll)) = saved {
            ctx.input_mut(|i| {
                i.events = events;
                i.keys_down = keys;
                i.pointer = pointer;
                i.modifiers = modifiers;
                i.smooth_scroll_delta = scroll;
            });
        }
    }
}

/// Exactly one decision per frame; resolving one guard may enqueue the next one.
pub(super) fn draw(
    ctx: &egui::Context,
    world: &mut World,
    s: &mut EditorSession,
    previews: &PreviewStore,
) {
    match active(s) {
        Some(Guard::Scene) => super::guard_ui(ctx, world, s),
        Some(Guard::Ui) => super::ui_guard_ui(ctx, world, s),
        Some(Guard::Shader) => super::shader_guard_ui(ctx, world, s, previews),
        Some(Guard::Sequence) => crate::sequence_editor::draft_guard_ui(ctx, s),
        None => (),
    }
}

/// Use Modal's stock viewport-sized scrim, exactly like the texture picker. Outside
/// clicks never decide the fate of a draft; Escape is only the non-destructive cancel.
pub(crate) fn show(
    ctx: &egui::Context,
    name: &'static str,
    title: &str,
    body: impl FnOnce(&mut egui::Ui),
) -> bool {
    let id = egui::Id::new(name);
    let layer = egui::LayerId::new(egui::Order::Foreground, id);
    ctx.move_to_top(layer);
    ctx.memory_mut(|m| {
        if m.top_modal_layer() != Some(layer) {
            if let Some(focus) = m.focused() {
                m.surrender_focus(focus);
            }
        }
    });
    egui::Modal::new(id).show(ctx, |ui| {
        ui.strong(title);
        ui.separator();
        body(ui);
    });
    // The dispatcher draws only this decision; a popup owned by the obscured
    // document must not swallow Escape (including the prompt's opening frame).
    ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape))
}
