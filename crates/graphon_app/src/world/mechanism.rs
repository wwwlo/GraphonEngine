//! Data-driven activation of scene mechanisms; timeline playback uses the
//! existing sequence transport and gameplay state persists with the scene.
use super::{graph_rel_key, World};
use crate::scene::{GameplayValue, InteractionKind};

pub(crate) struct MechanismActivation {
    entity: u64,
    sequence: Option<String>,
    event: String,
    next_state: String,
}

impl World {
    /// Initialize only empty runtime states. Authored overrides and restored
    /// save states are never replaced when entering Play.
    pub(crate) fn initialize_mechanism_states(&mut self) {
        for object in &mut self.instances {
            let Some(fields) = object.gameplay.get_mut("Mechanism") else {
                continue;
            };
            if matches!(fields.get("activated"), Some(GameplayValue::Bool(true))) {
                continue;
            }
            if matches!(fields.get("state"), Some(GameplayValue::String(value)) if !value.is_empty())
            {
                continue;
            }
            let Some(GameplayValue::String(initial)) = fields.get("initial_state") else {
                continue;
            };
            if !initial.is_empty() {
                let initial = initial.clone();
                fields.insert("state".into(), GameplayValue::String(initial));
            }
        }
    }

    /// Validate every authored reference before the interaction can consume
    /// inventory, one-shot input, or change persistent gameplay state.
    pub(crate) fn prepare_mechanism_interaction(
        &self,
        entity: u64,
        kind: InteractionKind,
    ) -> Result<Option<MechanismActivation>, String> {
        if !matches!(kind, InteractionKind::Press | InteractionKind::Use) {
            return Ok(None);
        }
        let object = self
            .instances
            .iter()
            .find(|o| o.id == entity)
            .ok_or_else(|| format!("mechanism #{entity} not found"))?;
        let Some(fields) = object.gameplay.get("Mechanism") else {
            return Ok(None);
        };
        let activated = match fields.get("activated") {
            Some(GameplayValue::Bool(value)) => *value,
            None => false,
            _ => return Err("Mechanism.activated must be bool".into()),
        };
        let repeatable = match fields.get("repeatable") {
            Some(GameplayValue::Bool(value)) => *value,
            None => false,
            _ => return Err("Mechanism.repeatable must be bool".into()),
        };
        if activated && !repeatable {
            return Err("mechanism already activated".into());
        }
        let controlled = match fields.get("target") {
            Some(GameplayValue::Entity(0)) | None => entity,
            Some(GameplayValue::Entity(id)) => *id,
            _ => return Err("Mechanism.target must be an Entity reference".into()),
        };
        if !self.instances.iter().any(|o| o.id == controlled) {
            return Err(format!("Mechanism.target #{controlled} not found"));
        }
        let event = match fields.get("activate_event") {
            Some(GameplayValue::String(value)) => value.clone(),
            None => String::new(),
            _ => return Err("Mechanism.activate_event must be a string".into()),
        };
        let next_state = match fields.get("active_state") {
            Some(GameplayValue::String(value)) if !value.trim().is_empty() => value.clone(),
            None | Some(GameplayValue::String(_)) => "active".into(),
            _ => return Err("Mechanism.active_state must be a string".into()),
        };
        let sequence = match fields.get("timeline") {
            Some(GameplayValue::Asset(asset))
                if asset.uid != 0 || !asset.path.trim().is_empty() =>
            {
                let rel = if asset.uid != 0 {
                    self.sequence_refs
                        .iter()
                        .find(|r| r.uid == asset.uid)
                        .map(|r| r.path.as_str())
                        .unwrap_or(asset.path.as_str())
                } else {
                    asset.path.as_str()
                };
                let rel = graph_rel_key(rel);
                let assigned = self
                    .sequence_layers
                    .iter()
                    .any(|layer| graph_rel_key(&layer.rel) == rel)
                    || (self.sequence_layers.is_empty()
                        && self.sequence_asset.is_some()
                        && self
                            .sequence_rel
                            .as_deref()
                            .is_some_and(|path| graph_rel_key(path) == rel));
                if !self.playing || !assigned {
                    return Err(format!(
                        "Mechanism.timeline '{rel}' is not an active scene sequence"
                    ));
                }
                Some(rel)
            }
            Some(GameplayValue::Asset(_)) | None => None,
            _ => return Err("Mechanism.timeline must be an Asset reference".into()),
        };
        Ok(Some(MechanismActivation {
            entity,
            sequence,
            event,
            next_state,
        }))
    }

    /// Commit only after all other interaction conditions have succeeded.
    pub(crate) fn activate_mechanism(
        &mut self,
        activation: MechanismActivation,
    ) -> Result<Option<String>, String> {
        if let Some(sequence) = &activation.sequence {
            if !self.play_named_sequence(sequence) {
                return Err(format!("Mechanism.timeline '{sequence}' could not start"));
            }
        }
        let fields = self
            .instances
            .iter_mut()
            .find(|o| o.id == activation.entity)
            .and_then(|o| o.gameplay.get_mut("Mechanism"))
            .ok_or_else(|| "Mechanism component disappeared during activation".to_string())?;
        fields.insert("activated".into(), GameplayValue::Bool(true));
        fields.insert("state".into(), GameplayValue::String(activation.next_state));
        Ok(Some(activation.event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{GameplaySchemaRegistry, GesRef, Interactable, SceneData};
    use crate::sequence::{SequenceAsset, SEQ_VERSION};

    fn test_scene() -> (SceneData, u64) {
        let schemas = GameplaySchemaRegistry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/gameplay_components"),
        )
        .unwrap();
        let mut scene = SceneData::demo();
        let entity = scene.objects[0].id;
        let mut fields = schemas.instantiate("Mechanism").unwrap();
        fields.insert(
            "initial_state".into(),
            GameplayValue::String("closed".into()),
        );
        fields.insert(
            "active_state".into(),
            GameplayValue::String("opened".into()),
        );
        fields.insert(
            "activate_event".into(),
            GameplayValue::String("door-opened".into()),
        );
        scene.objects[0].gameplay.insert("Mechanism".into(), fields);
        scene.objects[0].interactable = Some(Interactable {
            kind: InteractionKind::Press,
            ..Default::default()
        });
        (scene, entity)
    }

    #[test]
    fn escape_mechanism_activation_is_persistent_and_repeatability_is_authorable() {
        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        let activation = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(
            world.activate_mechanism(activation).unwrap(),
            Some("door-opened".into())
        );
        let fields = &world
            .instances
            .iter()
            .find(|o| o.id == entity)
            .unwrap()
            .gameplay["Mechanism"];
        assert_eq!(fields["state"], GameplayValue::String("opened".into()));
        assert_eq!(fields["activated"], GameplayValue::Bool(true));
        assert_eq!(
            fields["initial_state"],
            GameplayValue::String("closed".into())
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Pickup)
            .unwrap()
            .is_none());

        world
            .instances
            .iter_mut()
            .find(|o| o.id == entity)
            .unwrap()
            .gameplay
            .get_mut("Mechanism")
            .unwrap()
            .insert("repeatable".into(), GameplayValue::Bool(true));
        let next = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(
            world.activate_mechanism(next).unwrap(),
            Some("door-opened".into())
        );
    }

    #[test]
    fn escape_mechanism_invalid_references_reject_without_state_mutation() {
        let (mut scene, entity) = test_scene();
        let fields = scene.objects[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert("target".into(), GameplayValue::Entity(u64::MAX));
        let mut world = World::from_scene(&scene);
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        let target = world.instances.iter().find(|o| o.id == entity).unwrap();
        assert_eq!(
            target.gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );

        let fields = world
            .instances
            .iter_mut()
            .find(|o| o.id == entity)
            .unwrap()
            .gameplay
            .get_mut("Mechanism")
            .unwrap();
        fields.insert("target".into(), GameplayValue::Entity(0));
        fields.insert(
            "timeline".into(),
            GameplayValue::Asset(GesRef {
                uid: 42,
                path: "sequences/missing.geseq".into(),
            }),
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        let target = world.instances.iter().find(|o| o.id == entity).unwrap();
        assert_eq!(
            target.gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );
    }

    #[test]
    fn escape_mechanism_timeline_uses_existing_play_transport_and_uid() {
        let (mut scene, entity) = test_scene();
        let rel = "sequences/test-mechanism.geseq";
        scene.objects[0]
            .gameplay
            .get_mut("Mechanism")
            .unwrap()
            .insert(
                "timeline".into(),
                GameplayValue::Asset(GesRef {
                    uid: 3141,
                    path: "stale/renamed.geseq".into(),
                }),
            );
        let mut world = World::from_scene(&scene);
        world.playing = true;
        world.sequence_refs.push(GesRef {
            uid: 3141,
            path: rel.into(),
        });
        world
            .sequence_layers
            .push(super::super::sequence::SequenceLayer {
                rel: rel.into(),
                take: 0,
                asset: SequenceAsset {
                    version: SEQ_VERSION,
                    name: "test".into(),
                    duration: 1.0,
                    autoplay: false,
                    bindings: Default::default(),
                    tracks: Vec::new(),
                    takes: Vec::new(),
                },
            });
        let plan = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(plan.sequence.as_deref(), Some(rel));
        assert_eq!(
            world.activate_mechanism(plan).unwrap(),
            Some("door-opened".into())
        );
        assert!(world.sequence_play.as_ref().is_some_and(|p| p.playing));
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == entity)
                .unwrap()
                .gameplay["Mechanism"]["state"],
            GameplayValue::String("opened".into())
        );
    }

    #[test]
    fn escape_mechanism_play_initial_state_preserves_authored_override() {
        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        world.initialize_mechanism_states();
        let fields = &world
            .instances
            .iter()
            .find(|o| o.id == entity)
            .unwrap()
            .gameplay["Mechanism"];
        assert_eq!(fields["state"], GameplayValue::String("closed".into()));
        world
            .instances
            .iter_mut()
            .find(|o| o.id == entity)
            .unwrap()
            .gameplay
            .get_mut("Mechanism")
            .unwrap()
            .insert("state".into(), GameplayValue::String("custom".into()));
        world.initialize_mechanism_states();
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == entity)
                .unwrap()
                .gameplay["Mechanism"]["state"],
            GameplayValue::String("custom".into())
        );
    }

    #[test]
    fn escape_mechanism_physical_interaction_dispatches_event_and_commits_state() {
        use crate::behavior_graph::BgHost;
        use crate::input::InputState;
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        use glam::Vec3;

        let (mut scene, entity) = test_scene();
        let mut object = scene.objects.remove(0);
        scene.objects.clear();
        object.pos = [2.0, 0.0, 0.0];
        object.physics = Some(GesPhysics {
            body: GesBodyKind::Static,
            collider: GesColliderKind::Box,
            ..Default::default()
        });
        scene.objects.push(object);
        let mut world = World::from_scene(&scene);
        world.start_play();
        world.play_cam.pos = Vec3::ZERO;
        world.play_cam.yaw = 0.0;
        world.play_cam.pitch = 0.0;
        world.update_interaction();
        assert_eq!(world.focused_interactable(), entity);
        world.drain_game_events();
        let mut input = InputState::default();
        input.set_action("interact", true);
        world.play_update(&input, 1.0 / 60.0);
        world.update_interaction();
        let names: Vec<_> = world
            .drain_game_events()
            .into_iter()
            .filter_map(|event| match event {
                super::super::GameEvent::Custom { name, target, .. } if target == entity => {
                    Some(name)
                }
                _ => None,
            })
            .collect();
        assert!(names.iter().any(|name| name == "door-opened"), "{names:?}");
        assert!(
            names.iter().any(|name| name == "interaction-press"),
            "{names:?}"
        );
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == entity)
                .unwrap()
                .gameplay["Mechanism"]["state"],
            GameplayValue::String("opened".into())
        );
        assert_eq!(
            world
                .instances
                .iter()
                .find(|o| o.id == entity)
                .unwrap()
                .gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(true)
        );
    }
}
