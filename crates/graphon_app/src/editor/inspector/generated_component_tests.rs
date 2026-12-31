//! Real egui input through both inspector hosts; no direct widget state changes.
use super::super::*;
use crate::{
    details::InspectorCategory,
    scene::{GameplaySchema, GameplaySchemaRegistry, GameplayValue, GesRef},
};
use egui::{Pos2, Rect};
use graphon_behavior::{BehaviorGraph, BgComponentField, BgValue, BgVar};

#[test]
fn generated_component_flags_override_and_reset_without_exposing_private_data() {
    for dock in [true, false] {
        let scene = crate::scene::SceneData::demo();
        let mut world = World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.selected = Some(0);
        session.details.category = InspectorCategory::Behavior;
        session.details.docked = dock;
        session.details.open = true;
        session.capture_float_rect(
            crate::editor::WIN_DETAILS,
            Rect::from_min_size(egui::pos2(16., 16.), egui::vec2(260., 670.)),
        );
        let name = "FlagComponent";
        let mut graph = BehaviorGraph::new("Flag Graph");
        graph.vars = vec![
            BgVar {
                name: "flag".into(),
                value: BgValue::Bool(true),
            },
            BgVar {
                name: "private_tick".into(),
                value: BgValue::F32(0.),
            },
        ];
        graph.component_fields.insert(
            "flag".into(),
            BgComponentField {
                label: "Public flag".into(),
                tooltip: "Enabled when valid".into(),
                ..Default::default()
            },
        );
        // A linked declaration, stable sidecars and shared .gcp are generated under an isolated temporary asset root.
        let root = std::env::temp_dir().join(format!(
            "graphon-inspector-profile-{}",
            crate::asset_ids::new_uid()
        ));
        let dir = root.join("gameplay_components");
        std::fs::create_dir_all(&dir).unwrap();
        let geb = root.join("flag.geb");
        std::fs::write(&geb, graph.to_geb_string().unwrap()).unwrap();
        let uid =
            crate::asset_ids::ensure_uid(&geb, crate::asset_ids::MetaKind::BehaviorGraph).unwrap();
        let reference = GesRef {
            uid,
            path: "flag.geb".into(),
        };
        let schema = GameplaySchema::from_behavior_graph(name, reference, &graph).unwrap();
        let gcs = dir.join("Flag.gcs");
        std::fs::write(&gcs, schema.to_gcs_string().unwrap()).unwrap();
        crate::asset_ids::ensure_uid(&gcs, crate::asset_ids::MetaKind::GameplaySchema).unwrap();
        let first = GameplaySchemaRegistry::load_dir(&dir).unwrap();
        let link = first
            .create_profile(
                &dir,
                "Common",
                name,
                &[("flag".into(), GameplayValue::Bool(false))].into(),
            )
            .unwrap();
        let registry = GameplaySchemaRegistry::load_dir(&dir).unwrap();
        let schema_link = registry.schema_ref(name).unwrap().clone();
        assert_eq!(registry.bound_behavior(name).unwrap().uid, uid);
        world.component_schemas = Some(std::sync::Arc::new(registry));
        let obj = &mut world.instances[0];
        obj.interactable = None;
        obj.behavior_graph.clear();
        obj.gameplay.clear();
        obj.gameplay.insert(
            name.into(),
            [("retired".into(), GameplayValue::Int(7))].into(),
        );
        obj.component_metadata.set_profile(name, Some(link.clone()));
        obj.component_metadata
            .set_linked_schema(name, Some(schema_link.clone()));
        let ctx = egui::Context::default();
        ctx.data_mut(|d| {
            d.insert_persisted(
                egui::Id::new("details_panel").with("dock_good_size"),
                260.0_f32,
            )
        });
        let mut clock = 0.0;
        let mut frame =
            |world: &mut World, session: &mut EditorSession, events: Vec<egui::Event>| {
                clock += 0.1;
                let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1100., 850.));
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(screen),
                        time: Some(clock),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            if dock {
                                crate::details::docked_ui(ui, world, session);
                            } else {
                                crate::details::float_ui(ui, world, session);
                            }
                        });
                    },
                );
                out.textures_delta.clear();
                out.shapes
                    .into_iter()
                    .filter_map(|s| {
                        let egui::Shape::Text(t) = s.shape else {
                            return None;
                        };
                        let r = Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect
                            .intersect(screen)
                            .contains(r.center())
                            .then(|| (t.galley.job.text.clone(), r.center()))
                    })
                    .collect::<Vec<_>>()
            };
        for _ in 0..6 {
            frame(&mut world, &mut session, vec![]);
        }
        let mut labels = frame(&mut world, &mut session, vec![]);
        assert!(
            labels.iter().any(|(s, _)| s == "Public flag"),
            "dock={dock}: {labels:?}"
        );
        assert!(!labels
            .iter()
            .any(|(s, _)| s == "private_tick" || s == "retired"));
        assert!(!world.instances[0].gameplay[name].contains_key("flag"));
        assert!(labels.iter().any(|(s, _)| s == "Из профиля"));
        let open = labels.iter().find(|(t, _)| t == "Открыть граф").unwrap().1;
        for pressed in [true, false] {
            frame(
                &mut world,
                &mut session,
                vec![
                    egui::Event::PointerMoved(open),
                    egui::Event::PointerButton {
                        pos: open,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: Default::default(),
                    },
                ],
            );
        }
        assert_eq!(session.behavior_editing.as_deref(), Some("flag.geb"));
        assert!(session.behavior_editor_open);
        for (text, state) in [("Переопределить", true), ("Наследовать", false)]
        {
            let at = labels
                .iter()
                .find(|(s, _)| s == text)
                .unwrap_or_else(|| panic!("{text} dock={dock}: {labels:?}"))
                .1;
            for pressed in [true, false] {
                frame(
                    &mut world,
                    &mut session,
                    vec![
                        egui::Event::PointerMoved(at),
                        egui::Event::PointerButton {
                            pos: at,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
            assert_eq!(
                world.instances[0].gameplay[name].contains_key("flag"),
                state
            );
            labels = frame(&mut world, &mut session, vec![]);
        }
        assert_eq!(
            world.instances[0].gameplay[name].get("retired"),
            Some(&GameplayValue::Int(7))
        );
        session.undo(&mut world);
        assert_eq!(
            world.instances[0].gameplay[name].get("flag"),
            Some(&GameplayValue::Bool(false))
        );
        session.redo(&mut world);
        assert!(!world.instances[0].gameplay[name].contains_key("flag"));
        assert_eq!(
            world.instances[0].component_metadata.profile(name),
            Some(&link)
        );
        assert!(labels.iter().any(|(s, _)| s == "Из профиля"));
        let saved = world.instances[0].gameplay.clone();
        let mut stale = schema_link.clone();
        stale.uid = stale.uid.wrapping_add(1);
        for old in [Some(stale), None] {
            world.instances[0]
                .component_metadata
                .set_linked_schema(name, old);
            let labels = frame(&mut world, &mut session, vec![]);
            assert!(
                !labels.iter().any(|(t, _)| t == "Public flag"
                    || t == "Открыть граф"
                    || t == "Переопределить"
                    || t == "Создать .gcp…"),
                "Foreign declaration exposed: {labels:?}"
            );
            assert!(labels
                .iter()
                .any(|(t, _)| t == "Сохранённые значения не изменены."));
            assert_eq!(world.instances[0].gameplay, saved);
        }
        std::fs::remove_dir_all(&root).unwrap();
    }
}
