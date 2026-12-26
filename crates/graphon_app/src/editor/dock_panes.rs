//! Stable editor pane identities. Each active tile runs the same document/body
//! lifecycle as its standalone window; only its outer chrome belongs to the tree.

use super::{windows, EditorSession, Tool, UiCloseAction};
use crate::{content_browser::PreviewStore, input_map::InputBindings, world::World};
use serde::{Deserialize, Serialize};
use windows::DockSide;

// A tag on this *exact* child Ui, not a global flag: floating windows, subpanels
// and popups created while drawing a tile keep their own layout and input.
const TILE_HOST: &str = "graphon.editor.tile_host";

pub(super) fn is_tile_host(ui: &egui::Ui) -> bool {
    ui.stack().tags().contains(TILE_HOST)
}

// Keep the persisted identity independent of tab ordering, document paths and
// localized text. Map each pair of legacy flags once, for both reads and writes.
macro_rules! editor_panes {
    ($( $pane:ident: ($title:expr, $side:ident, $($open:ident).+, $($docked:ident).+); )+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub(crate) enum DockPane {
            Scene, $( $pane, )+
        }

        impl DockPane {
            pub(super) const ALL: [Self; 21] = [Self::Scene, $(Self::$pane,)+];

            pub(super) fn title(self) -> &'static str {
                match self { Self::Scene => "Сцена", $(Self::$pane => $title,)+ }
            }

            // Scene is the central anchor; its fallback side is never consulted.
            pub(super) fn side(self) -> DockSide {
                match self { Self::Scene => DockSide::Right, $(Self::$pane => DockSide::$side,)+ }
            }

            pub(super) fn flags(self, s: &EditorSession) -> (bool, bool) {
                let (open, docked) = match self {
                    Self::Scene => (true, true),
                    $( Self::$pane => (s.$($open).+, s.$($docked).+), )+
                };
                (open && (self != Self::Scatter || s.tool == Tool::Scatter), docked)
            }

            fn set_raw_open(self, s: &mut EditorSession, value: bool) {
                match self { Self::Scene => {}, $( Self::$pane => s.$($open).+ = value, )+ }
            }

            pub(super) fn set_docked(self, s: &mut EditorSession, value: bool) {
                match self { Self::Scene => {}, $( Self::$pane => s.$($docked).+ = value, )+ }
            }
        }
    };
}

editor_panes! {
    Browser: ("Ассеты", Bottom, browser.open, browser.docked);
    Details: (super::WIN_DETAILS, Left, details.open, details.docked);
    Outliner: (super::WIN_OUTLINER, Right, outliner.open, outliner.docked);
    Main: (super::WIN_MAIN, Left, main_open, main_docked);
    History: (super::WIN_HISTORY, Left, history_open, history_docked);
    Anim: (super::WIN_ANIM, Right, anim_open, anim_docked);
    Console: (super::WIN_CONSOLE, Right, console_open, console_docked);
    Project: (super::WIN_PROJECT, Right, project_open, project_docked);
    Shader: (super::WIN_SHADER_GRAPH, Bottom, shader_editor_open, shader_editor_docked);
    Behavior: (super::WIN_BEHAVIOR, Bottom, behavior_editor_open, behavior_editor_docked);
    UiEditor: (super::WIN_UI, Bottom, ui_editor_open, ui_editor_docked);
    Profiler: (super::WIN_PROFILER, Right, profiler_open, profiler_docked);
    AudioMixer: (super::WIN_AUDIO_MIXER, Right, audio_mixer_open, audio_mixer_docked);
    Curve: (super::WIN_CURVE, Right, curve_editor_open, curve_docked);
    Input: (super::WIN_INPUT, Right, input_window_open, input_window_docked);
    Navmesh: (super::WIN_NAVMESH, Right, navmesh_window_open, navmesh_window_docked);
    Nla: (super::WIN_NLA, Right, nla_window_open, nla_window_docked);
    Machine: (super::WIN_MACHINE, Right, machine_window_open, machine_window_docked);
    Sequence: (super::WIN_SEQUENCE, Bottom, sequence_open, sequence_docked);
    Scatter: (super::WIN_SCATTER, Right, scatter_window_open, scatter_window_docked);
}

impl DockPane {
    /// Closing a tab hides the editor, not the document. Respect the same
    /// unsaved-document guards as the floating title-bar close button.
    pub(super) fn set_open(self, s: &mut EditorSession, open: bool) {
        match (self, open) {
            (Self::Shader, _) if s.shader_editor_open != open => s.toggle_shader_panel(),
            (Self::UiEditor, false) if s.ui_editor_open && s.any_ui_dirty() => {
                s.ui_close_pending = Some(UiCloseAction::Editor);
            }
            (Self::UiEditor, true) => {
                s.ui_editing.get_or_insert_with(String::new);
                s.ui_editor_open = true;
            }
            (Self::Behavior, true) => {
                s.behavior_editing.get_or_insert_with(String::new);
                s.behavior_editor_open = true;
            }
            (Self::Scatter, true) => s.open_scene_scatter(),
            _ => self.set_raw_open(s, open),
        }
    }

    pub(super) fn body_ui(
        self,
        ui: &mut egui::Ui,
        world: &mut World,
        session: &mut EditorSession,
        input: &mut InputBindings,
        previews: &PreviewStore,
    ) {
        // Scene is drawn by the renderer behind a transparent, input-aware tile.
        if self == Self::Scene {
            return;
        }
        let rect = ui.available_rect_before_wrap();
        let mut tile = ui.new_child(
            egui::UiBuilder::new()
                .id(egui::Id::new(("editor_tile_body", self)))
                .ui_stack_info(egui::UiStackInfo::default().with_tag(TILE_HOST))
                .max_rect(rect)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        tile.shrink_clip_rect(rect);
        let ui = &mut tile;
        match self {
            Self::Scene => None,
            Self::Browser => {
                crate::content_browser::browser_docked_ui(ui, world, session, previews)
            }
            Self::Details => crate::details::docked_ui(ui, world, session),
            Self::Outliner => crate::outliner::docked_ui(ui, world, session),
            Self::Main => windows::main_docked_ui(ui, world, session),
            Self::History => windows::history_docked_ui(ui, world, session),
            Self::Anim => windows::anim_docked_ui(ui, world, session),
            Self::Console => crate::console::console_docked_ui(ui, session),
            Self::Project => super::project_window::docked_ui(ui, world, session),
            Self::Shader => crate::shader_graph_panel::docked_ui(ui, world, session, previews),
            Self::Behavior => crate::behavior_panel::docked_ui(ui, world, session, input),
            Self::UiEditor => crate::ui_panel::docked_ui(ui, world, session),
            Self::Profiler => windows::profiler_docked_ui(ui, session),
            Self::AudioMixer => crate::audio_mixer::docked_ui(ui, world, session),
            Self::Curve => crate::curve_editor::docked_ui(ui, world, session),
            Self::Input => crate::input_window::docked_ui(ui, world, session, input),
            Self::Navmesh => crate::navmesh_window::docked_ui(ui, world, session),
            Self::Nla => crate::nla_editor::docked_ui(ui, world, session),
            Self::Machine => crate::machine_editor::docked_ui(ui, world, session),
            Self::Sequence => crate::sequence_editor::docked_ui(ui, world, session),
            Self::Scatter => super::scatter_window::docked_ui(ui, world, session, previews),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui::{Pos2, Rect, Vec2};

    #[test]
    fn tab_close_respects_dirty_documents_and_scene_is_permanent() {
        let mut s = crate::editor::test_session();
        for pane in DockPane::ALL {
            if pane == DockPane::Scene {
                pane.set_open(&mut s, false);
                pane.set_docked(&mut s, false);
                assert_eq!(pane.flags(&s), (true, true));
                continue;
            }
            pane.set_open(&mut s, true);
            pane.set_docked(&mut s, true);
            assert_eq!(pane.flags(&s), (true, true), "{pane:?}");
            pane.set_docked(&mut s, false);
            assert_eq!(pane.flags(&s), (true, false), "{pane:?}");
        }
        s.shader_panel.dirty = true;
        DockPane::Shader.set_open(&mut s, false);
        assert!(s.shader_editor_open && s.shader_close_pending);
        s.ui_panel.dirty = true;
        DockPane::UiEditor.set_open(&mut s, false);
        assert!(s.ui_editor_open && matches!(s.ui_close_pending, Some(UiCloseAction::Editor)));
    }

    /// Probe actual lower-body glyph bounds (not whether a label merely exists
    /// in a clipped shape list). Exercise the nested Details panel/ScrollArea
    /// and a regular body at a displaced tile origin and in a floating window.
    #[test]
    fn actual_bodies_visible_in_docked_and_floating_hosts_at_both_scales() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut input = InputBindings::new();
        let previews = PreviewStore::default();
        for scale in [1.0, 2.0] {
            for docked in [true, false] {
                for (pane, needle) in [
                    (DockPane::Details, "строка в «Иерархии»."),
                    (DockPane::History, "шагов: 0 назад, 0 вперёд"),
                ] {
                    let ctx = egui::Context::default();
                    let mut session = crate::editor::test_session();
                    session.clear_entity_selection();
                    pane.set_open(&mut session, true);
                    pane.set_docked(&mut session, docked);
                    let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1024.0, 720.0));
                    let target = Rect::from_min_size(Pos2::new(205., 115.), Vec2::new(440., 365.));
                    session.capture_float_rect(pane.title(), target);
                    let mut found = false;
                    for _ in 0..4 {
                        let mut raw = egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        };
                        raw.viewports
                            .entry(egui::ViewportId::ROOT)
                            .or_default()
                            .native_pixels_per_point = Some(scale);
                        let mut out = ctx.run_ui(raw, |ui| {
                            if docked {
                                let mut slot =
                                    ui.new_child(egui::UiBuilder::new().max_rect(target));
                                pane.body_ui(
                                    &mut slot,
                                    &mut world,
                                    &mut session,
                                    &mut input,
                                    &previews,
                                );
                            } else if pane == DockPane::History {
                                windows::history_float_ui(ui, &mut world, &mut session);
                            } else {
                                crate::details::float_ui(ui, &mut world, &mut session);
                            }
                        });
                        out.textures_delta.clear();
                        let host = if docked {
                            target
                        } else {
                            let [x, y, w, h] = session.float_rect_of(pane.title()).unwrap();
                            Rect::from_min_size(Pos2::new(x, y), Vec2::new(w, h))
                        };
                        found = out.shapes.iter().any(|s| {
                            let egui::Shape::Text(t) = &s.shape else {
                                return false;
                            };
                            t.galley.job.text == needle
                                && s.clip_rect
                                    .intersect(host)
                                    .expand(1.)
                                    .contains_rect(Rect::from_min_size(t.pos, t.galley.size()))
                        });
                    }
                    assert!(
                        found,
                        "unreachable {needle:?}, {pane:?}, docked={docked}, scale={scale}"
                    );
                }
            }
        }
    }
}
