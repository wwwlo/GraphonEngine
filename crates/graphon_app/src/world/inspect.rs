//! Play-only, schema-driven 3D object inspection. Authoring remains in
//! `Inspect.gcs`; the World owns camera state and emits Behavior Graph events.
//! This mode never creates separate item assets or mutates scene transforms.

use super::*;

#[derive(Clone, Debug)]
pub(super) struct InspectSession {
    pub target: u64,
    actor: u64,
    pub(super) original_camera: PlayCamera,
    transition: f32,
    elapsed: f32,
    original_manual: bool,
    yaw_origin: f32,
    pitch_origin: f32,
    roll_origin: f32,
    yaw: f32,
    pitch: f32,
    roll: f32,
    limit: [f32; 3],
    distance: f32,
    zoom_min: f32,
    zoom_max: f32,
    zoom_step: f32,
    sensitivity: f32,
    roll_step: f32,
    hotspots: Vec<u64>,
    selected: usize,
    exit_action: String,
    zoom_in_action: String,
    zoom_out_action: String,
    hotspot_next_action: String,
    hotspot_prev_action: String,
    hotspot_activate_action: String,
    roll_left_action: String,
    roll_right_action: String,
    begin_event: String,
    close_event: String,
    hotspot_event: String,
}

fn positive_number(
    fields: &crate::scene::GameplayFields,
    key: &str,
    fallback: f32,
    allow_zero: bool,
) -> Result<f32, String> {
    match fields.get(key) {
        Some(crate::scene::GameplayValue::Float(value))
            if value.is_finite() && (*value > 0.0 || (allow_zero && *value == 0.0)) =>
        {
            Ok(*value)
        }
        None => Ok(fallback),
        _ => Err(format!(
            "Inspect.{key}: требуется конечное неотрицательное число"
        )),
    }
}

fn string_field(
    fields: &crate::scene::GameplayFields,
    key: &str,
    fallback: &str,
) -> Result<String, String> {
    let value = match fields.get(key) {
        Some(crate::scene::GameplayValue::String(value)) => value.clone(),
        None => fallback.to_string(),
        _ => return Err(format!("Inspect.{key}: требуется строка")),
    };
    if key.ends_with("_action") && value.trim().is_empty() {
        return Err(format!("Inspect.{key}: имя Input Action обязательно"));
    }
    Ok(value)
}

impl World {
    /// Enter inspection only when the target has an authored Inspect
    /// component. Graph-only Interactable(kind=Inspect) stays compatible.
    /// No camera, interactable or gameplay property is modified on failure.
    pub(crate) fn begin_inspection(
        &mut self,
        actor: u64,
        target: u64,
    ) -> Result<Option<String>, String> {
        use crate::scene::GameplayValue;

        if !self.playing {
            return Err("режим осмотра доступен только в Play".into());
        }
        let Some(object) = self.instances.iter().find(|object| object.id == target) else {
            return Err(format!("объект осмотра #{target} отсутствует"));
        };
        if !object.enabled {
            return Err(format!("объект осмотра #{target} выключен"));
        }
        let Some(fields) = object.active_gameplay("Inspect") else {
            return Ok(None);
        };
        if self.inspect_session.is_some() {
            return Err("другой предмет уже осматривается".into());
        }
        if self.sequence_owns_camera() {
            return Err("камера управляется Timeline".into());
        }
        let pivot = object.instance.transform.w_axis.truncate();
        if !pivot.is_finite() {
            return Err("позиция объекта осмотра некорректна".into());
        }
        let camera = match fields.get("camera") {
            Some(GameplayValue::Entity(value)) => *value,
            None => 0,
            _ => return Err("Inspect.camera: требуется Entity".into()),
        };
        let source_camera = if camera == 0 {
            self.play_cam
        } else {
            self.game_camera_pose(camera)
                .ok_or_else(|| format!("Inspect.camera: камера #{camera} отсутствует"))?
        };
        if !source_camera.pos.is_finite() {
            return Err("камера осмотра имеет некорректную позицию".into());
        }
        let zoom_min = positive_number(fields, "zoom_min", 0.5, false)?;
        let zoom_max = positive_number(fields, "zoom_max", 3.0, false)?;
        if zoom_min > zoom_max {
            return Err("Inspect.zoom_min больше Inspect.zoom_max".into());
        }
        let zoom_step = positive_number(fields, "zoom_step", 0.25, false)?;
        let sensitivity = positive_number(fields, "rotation_sensitivity", 0.13, true)?;
        let roll_step = positive_number(fields, "roll_step", 8.0, true)?;
        let limit = match fields.get("rotation_limit") {
            Some(GameplayValue::Vec3(values))
                if values.iter().all(|v| v.is_finite() && *v >= 0.0) =>
            {
                values.map(f32::to_radians)
            }
            None => [
                180.0f32.to_radians(),
                90.0f32.to_radians(),
                180.0f32.to_radians(),
            ],
            _ => return Err("Inspect.rotation_limit: требуются три неотрицательных угла".into()),
        };
        let hotspots = match fields.get("hotspots") {
            Some(GameplayValue::List(items)) => items
                .iter()
                .map(|value| match value {
                    GameplayValue::Entity(id)
                        if *id != 0
                            && self
                                .instances
                                .iter()
                                .any(|object| object.id == *id && object.enabled) =>
                    {
                        Ok(*id)
                    }
                    _ => Err("Inspect.hotspots: неверная ссылка на объект".to_string()),
                })
                .collect::<Result<Vec<_>, _>>()?,
            None => Vec::new(),
            _ => return Err("Inspect.hotspots: требуется список Entity".into()),
        };

        // Authorable Input Action Map entries may be remapped per object.
        let exit_action = string_field(fields, "exit_action", "inspect_exit")?;
        let available = self.play_input_state.action_names();
        if !available.is_empty() && !available.iter().any(|action| action == &exit_action) {
            return Err(format!(
                "Inspect.exit_action: действие '{exit_action}' отсутствует в Input Action Map"
            ));
        }
        let zoom_in_action = string_field(fields, "zoom_in_action", "inspect_zoom_in")?;
        let zoom_out_action = string_field(fields, "zoom_out_action", "inspect_zoom_out")?;
        let hotspot_next_action =
            string_field(fields, "hotspot_next_action", "inspect_hotspot_next")?;
        let hotspot_prev_action =
            string_field(fields, "hotspot_prev_action", "inspect_hotspot_prev")?;
        let hotspot_activate_action = string_field(
            fields,
            "hotspot_activate_action",
            "inspect_hotspot_activate",
        )?;
        let roll_left_action = string_field(fields, "roll_left_action", "inspect_roll_left")?;
        let roll_right_action = string_field(fields, "roll_right_action", "inspect_roll_right")?;
        let begin_event = string_field(fields, "begin_event", "")?;
        let close_event = string_field(fields, "close_event", "")?;
        let hotspot_event = string_field(fields, "hotspot_event", "")?;

        let toward = pivot - source_camera.pos;
        let length = toward.length();
        let direction = if length > 1e-5 {
            toward / length
        } else {
            camera_dir(source_camera.yaw, source_camera.pitch)
        };
        let yaw = direction.z.atan2(direction.x);
        let pitch = direction
            .y
            .clamp(-1.0, 1.0)
            .asin()
            .clamp(-89.0f32.to_radians(), 89.0f32.to_radians());
        let roll = source_camera.roll;
        let session = InspectSession {
            target,
            actor,
            original_camera: self.play_cam,
            transition: positive_number(fields, "transition", 0.0, true)?,
            elapsed: 0.0,
            original_manual: self.play_cam_manual,
            yaw_origin: yaw,
            pitch_origin: pitch,
            roll_origin: roll,
            yaw,
            pitch,
            roll,
            limit,
            distance: length.clamp(zoom_min, zoom_max),
            zoom_min,
            zoom_max,
            zoom_step,
            sensitivity: sensitivity.to_radians(),
            roll_step: roll_step.to_radians(),
            hotspots,
            selected: 0,
            exit_action,
            zoom_in_action,
            zoom_out_action,
            hotspot_next_action,
            hotspot_prev_action,
            hotspot_activate_action,
            roll_left_action,
            roll_right_action,
            begin_event,
            close_event,
            hotspot_event,
        };
        // A non-finite user transform must never propagate into the renderer.
        if !session.distance.is_finite() || !session.roll.is_finite() {
            return Err("камера осмотра имеет некорректный transform".into());
        }
        // The configured camera's roll is the zero-offset orientation.
        self.inspect_session = Some(session);
        self.apply_inspection_camera();
        self.play_cam_manual = true;
        self.emit_inspect_event("inspect-begin", 0);
        let event = self
            .inspect_session
            .as_ref()
            .map(|session| session.begin_event.clone())
            .unwrap_or_default();
        if !event.trim().is_empty() && event != "inspect-begin" {
            self.emit_inspect_event(&event, 0);
        }
        Ok(Some(String::new()))
    }

    /// Current Play inspection target / selected hotspot. Suitable for UI
    /// ViewModel projection without moving ownership to the widget.
    pub fn inspection_focus(&self) -> Option<(u64, Option<u64>)> {
        self.inspect_session.as_ref().map(|session| {
            (
                session.target,
                session
                    .hotspots
                    .get(session.selected)
                    .copied()
                    .filter(|hotspot| {
                        self.instances
                            .iter()
                            .any(|object| object.id == *hotspot && object.enabled)
                    }),
            )
        })
    }

    fn emit_inspect_event(&mut self, name: &str, hotspot: u64) {
        let Some(session) = self.inspect_session.as_ref() else {
            return;
        };
        self.queue_play_event(GameEvent::Custom {
            name: name.into(),
            sender: session.actor,
            target: session.target,
            f32: session.distance,
            flag: hotspot != 0,
            vec3: self
                .instances
                .iter()
                .find(|object| object.id == session.target)
                .map_or(Vec3::ZERO, |object| {
                    object.instance.transform.w_axis.truncate()
                })
                .to_array(),
            entity: hotspot,
        });
    }

    pub(crate) fn apply_inspection_camera(&mut self) {
        let Some(session) = self.inspect_session.as_ref() else {
            return;
        };
        let Some(target) = self
            .instances
            .iter()
            .find(|object| object.id == session.target && object.enabled)
        else {
            return;
        };
        let pivot = target.instance.transform.w_axis.truncate();
        if !pivot.is_finite() {
            return;
        }
        self.play_cam = PlayCamera {
            pos: pivot - camera_dir(session.yaw, session.pitch) * session.distance,
            yaw: session.yaw,
            pitch: session.pitch,
            roll: session.roll,
        };
        if session.elapsed < session.transition {
            let t = session.elapsed / session.transition;
            let weight = t * t * (3.0 - 2.0 * t);
            let start = session.original_camera;
            let delta = self.play_cam.yaw - start.yaw;
            self.play_cam.pos = start.pos.lerp(self.play_cam.pos, weight);
            self.play_cam.yaw = start.yaw + delta.sin().atan2(delta.cos()) * weight;
            self.play_cam.pitch = start.pitch + (self.play_cam.pitch - start.pitch) * weight;
            self.play_cam.roll = start.roll + (self.play_cam.roll - start.roll) * weight;
        }
        self.play_cam_manual = true;
    }

    /// Stop Play without delivering gameplay events into a dead session.
    /// Keep the authored camera unchanged even if the Editor does not take
    /// the usual pre-Play WorldSnapshot.
    pub(crate) fn reset_inspection_without_events(&mut self) {
        if let Some(session) = self.inspect_session.take() {
            self.play_cam = session.original_camera;
            self.play_cam_manual = session.original_manual;
        }
    }

    pub(crate) fn finish_inspection(&mut self) -> bool {
        let Some(session) = self.inspect_session.take() else {
            return false;
        };
        // Emit after taking the session, so closing cannot be re-entered.
        let close_event = session.close_event.clone();
        let actor = session.actor;
        let target = session.target;
        let distance = session.distance;
        let position = self
            .instances
            .iter()
            .find(|object| object.id == target)
            .map_or(Vec3::ZERO, |object| {
                object.instance.transform.w_axis.truncate()
            });
        for (index, name) in ["inspect-end", close_event.trim()].into_iter().enumerate() {
            if name.is_empty() || (index == 1 && name == "inspect-end") {
                continue;
            }
            self.queue_play_event(GameEvent::Custom {
                name: name.into(),
                sender: actor,
                target,
                f32: distance,
                flag: false,
                vec3: position.to_array(),
                entity: 0,
            });
        }
        self.play_cam = session.original_camera;
        self.play_cam_manual = session.original_manual;
        true
    }

    /// Consumes the authorable inspect actions, never sends ordinary player
    /// commands or camera flight to Behavior Graph while this mode is active.
    pub(crate) fn update_inspection(&mut self, input: &crate::input::InputState, dt: f32) {
        let should_close = {
            let Some(session) = self.inspect_session.as_ref() else {
                return;
            };
            input.pressed(&session.exit_action)
                || self.sequence_owns_camera()
                || !self
                    .instances
                    .iter()
                    .any(|object| object.id == session.target && object.enabled)
        };
        if should_close {
            self.finish_inspection();
            return;
        }

        let mut triggered = false;
        if let Some(session) = self.inspect_session.as_mut() {
            session.elapsed += dt.max(0.0);
            let (dx, dy) = input.look;
            if dx.is_finite() && dy.is_finite() {
                session.yaw = (session.yaw + dx * session.sensitivity).clamp(
                    session.yaw_origin - session.limit[0],
                    session.yaw_origin + session.limit[0],
                );
                session.pitch = (session.pitch - dy * session.sensitivity).clamp(
                    (session.pitch_origin - session.limit[1]).max(-89.0f32.to_radians()),
                    (session.pitch_origin + session.limit[1]).min(89.0f32.to_radians()),
                );
            }
            let roll_delta = (input.pressed(&session.roll_right_action) as i32
                - input.pressed(&session.roll_left_action) as i32)
                as f32
                * session.roll_step;
            session.roll = (session.roll + roll_delta).clamp(
                session.roll_origin - session.limit[2],
                session.roll_origin + session.limit[2],
            );
            let zoom = (input.pressed(&session.zoom_out_action) as i32
                - input.pressed(&session.zoom_in_action) as i32) as f32
                * session.zoom_step;
            session.distance = (session.distance + zoom).clamp(session.zoom_min, session.zoom_max);
            if !session.hotspots.is_empty() {
                if input.pressed(&session.hotspot_next_action) {
                    session.selected = (session.selected + 1) % session.hotspots.len();
                }
                if input.pressed(&session.hotspot_prev_action) {
                    session.selected =
                        (session.selected + session.hotspots.len() - 1) % session.hotspots.len();
                }
                triggered = input.pressed(&session.hotspot_activate_action);
            }
        }
        self.apply_inspection_camera();
        if triggered {
            if let Some(session) = self.inspect_session.as_ref() {
                if let Some(hotspot) = session.hotspots.get(session.selected).copied() {
                    if !self
                        .instances
                        .iter()
                        .any(|object| object.id == hotspot && object.enabled)
                    {
                        log::warn!("Inspect hotspot #{hotspot} стал недоступен во время осмотра");
                        return;
                    }
                    let event = session.hotspot_event.clone();
                    self.emit_inspect_event("inspect-hotspot", hotspot);
                    if !event.trim().is_empty() && event != "inspect-hotspot" {
                        self.emit_inspect_event(&event, hotspot);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{GameplaySchemaRegistry, GameplayValue};

    fn configured_scene() -> (crate::scene::SceneData, u64, u64) {
        let mut scene = crate::scene::SceneData::demo();
        let target = scene.objects[0].id;
        let hotspot = scene.objects[1].id;
        let schemas = GameplaySchemaRegistry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/gameplay_components"),
        )
        .unwrap();
        let mut fields = schemas.instantiate("Inspect").unwrap();
        fields.insert(
            "hotspots".into(),
            GameplayValue::List(vec![GameplayValue::Entity(hotspot)]),
        );
        fields.insert("zoom_min".into(), GameplayValue::Float(1.0));
        fields.insert("zoom_max".into(), GameplayValue::Float(2.0));
        fields.insert(
            "rotation_limit".into(),
            GameplayValue::Vec3([20.0, 15.0, 10.0]),
        );
        fields.insert(
            "begin_event".into(),
            GameplayValue::String("item-open".into()),
        );
        fields.insert(
            "close_event".into(),
            GameplayValue::String("item-close".into()),
        );
        fields.insert(
            "hotspot_event".into(),
            GameplayValue::String("item-detail".into()),
        );
        scene.objects[0].gameplay.insert("Inspect".into(), fields);
        (scene, target, hotspot)
    }

    #[test]
    fn escape_inspect_mode_orbits_zooms_hotspots_and_restores_camera() {
        let (scene, target, hotspot) = configured_scene();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let previous = world.play_cam;
        assert_eq!(
            world.begin_inspection(777, target).unwrap(),
            Some(String::new())
        );
        assert_eq!(world.inspection_focus(), Some((target, Some(hotspot))));
        assert!(world.play_events.iter().any(|event| matches!(event, GameEvent::Custom { name, target: id, .. } if name == "item-open" && *id == target)));

        let mut input = crate::input::InputState::default();
        input.look = (5000.0, 5000.0);
        input.move_forward = 1.0; // Ordinary movement is suppressed.
        input.set_action("inspect_zoom_out", true);
        world.play_update(&input, 1.0);
        let session = world.inspect_session.as_ref().unwrap();
        assert!((session.yaw - session.yaw_origin).abs() <= 20.0f32.to_radians() + 1e-4);
        assert!((session.pitch - session.pitch_origin).abs() <= 15.0f32.to_radians() + 1e-4);
        assert_eq!(session.distance, 2.0);
        let orbit = world.play_cam.pos;
        assert!(orbit.is_finite());
        assert_eq!(world.inspection_focus(), Some((target, Some(hotspot))));
        assert!(!world.play_input_state.action("inspect_zoom_out"));

        input.release_all();
        input.set_action("inspect_hotspot_activate", true);
        world.play_update(&input, 1.0 / 60.0);
        assert!(world.play_events.iter().any(|event| matches!(event, GameEvent::Custom { name, target: id, entity, .. } if name == "item-detail" && *id == target && *entity == hotspot)));

        input.release_all();
        input.set_action("inspect_exit", true);
        world.play_update(&input, 1.0 / 60.0);
        assert_eq!(world.inspection_focus(), None);
        assert_eq!(world.play_cam, previous);
        assert!(world
            .play_events
            .iter()
            .any(|event| matches!(event, GameEvent::Custom { name, .. } if name == "item-close")));
        world.stop_play();
    }

    #[test]
    fn escape_inspect_interaction_enters_mode_via_raycast_and_input_action() {
        use crate::scene::{
            GesBodyKind, GesColliderKind, GesPhysics, Interactable, InteractionKind,
        };
        let schemas = GameplaySchemaRegistry::load_dir(
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../assets/gameplay_components"),
        )
        .unwrap();
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.truncate(1);
        let target = scene.objects[0].id;
        scene.objects[0].pos = [2.0, 0.0, 0.0];
        scene.objects[0].physics = Some(GesPhysics {
            body: GesBodyKind::Static,
            collider: GesColliderKind::Box,
            ..Default::default()
        });
        scene.objects[0].interactable = Some(Interactable {
            kind: InteractionKind::Inspect,
            distance: 3.0,
            ..Default::default()
        });
        scene.objects[0]
            .gameplay
            .insert("Inspect".into(), schemas.instantiate("Inspect").unwrap());
        let mut world = World::from_scene(&scene);
        world.start_play();
        world.play_cam = PlayCamera {
            pos: Vec3::ZERO,
            yaw: 0.0,
            pitch: 0.0,
            roll: 0.0,
        };
        world.update_interaction();
        assert_eq!(world.interaction_focus.unwrap().target, target);
        let previous = world.play_cam;

        let mut input =
            crate::input::InputState::with_actions(vec!["interact".into(), "inspect_exit".into()]);
        input.set_action("interact", true);
        world.play_update(&input, 1.0 / 60.0);
        world.update_interaction();
        assert_eq!(world.inspection_focus(), Some((target, None)));
        let events = world.drain_game_events();
        assert!(events.iter().any(|event| matches!(event, GameEvent::Custom { name, target: id, .. } if name == "interaction-inspect" && *id == target)));
        assert!(events.iter().any(|event| matches!(event, GameEvent::Custom { name, target: id, .. } if name == "inspect-begin" && *id == target)));

        input.release_all();
        input.set_action("inspect_exit", true);
        world.play_update(&input, 1.0 / 60.0);
        assert!(world.inspection_focus().is_none());
        assert_eq!(world.play_cam, previous);
        world.stop_play();
    }

    #[test]
    fn escape_inspect_vertical_camera_and_duplicate_close_event_are_safe() {
        let (mut scene, target, _) = configured_scene();
        let fields = scene.objects[0].gameplay.get_mut("Inspect").unwrap();
        fields.insert(
            "rotation_limit".into(),
            GameplayValue::Vec3([0.0, 0.0, 0.0]),
        );
        fields.insert(
            "close_event".into(),
            GameplayValue::String("inspect-end".into()),
        );
        let mut world = World::from_scene(&scene);
        world.start_play();
        let pivot = world
            .instances
            .iter()
            .find(|object| object.id == target)
            .unwrap()
            .instance
            .transform
            .w_axis
            .truncate();
        world.play_cam.pos = pivot - Vec3::Y * 2.0;
        world.play_cam.pitch = std::f32::consts::FRAC_PI_2;
        world.begin_inspection(0, target).unwrap();
        let mut input = crate::input::InputState::default();
        input.look = (1000.0, 1000.0);
        world.play_update(&input, 1.0 / 60.0);
        assert!(world.play_cam.pitch.abs() <= 89.0f32.to_radians() + 1e-5);
        assert!(world.finish_inspection());
        let count = world
            .drain_game_events()
            .iter()
            .filter(
                |event| matches!(event, GameEvent::Custom { name, .. } if name == "inspect-end"),
            )
            .count();
        assert_eq!(count, 1);
    }

    #[test]
    fn escape_inspect_stop_restores_camera_without_writing_transient_pose_to_scene() {
        let (scene, target, _) = configured_scene();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let original_view = world.play_cam;
        let camera_entity = world.cameras.first().map(|node| node.transform);
        world.begin_inspection(0, target).unwrap();
        assert_ne!(world.play_cam, original_view);
        world.sync_play_camera_to_node();
        assert_eq!(
            world.cameras.first().map(|node| node.transform),
            camera_entity
        );
        world.stop_play();
        assert!(world.inspection_focus().is_none());
        assert_eq!(world.play_cam, original_view);
    }

    #[test]
    fn escape_inspect_rejects_missing_exit_action_and_stale_hotspot() {
        let (mut scene, target, hotspot) = configured_scene();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let mut input = crate::input::InputState::with_actions(vec!["interact".into()]);
        world.play_update(&input, 1.0 / 60.0);
        let original_view = world.play_cam;
        assert!(world.begin_inspection(0, target).is_err());
        assert_eq!(world.play_cam, original_view);
        assert!(world.inspection_focus().is_none());

        scene.objects[0]
            .gameplay
            .get_mut("Inspect")
            .unwrap()
            .insert("exit_action".into(), GameplayValue::String(String::new()));
        let mut invalid = World::from_scene(&scene);
        invalid.start_play();
        assert!(invalid.begin_inspection(0, target).is_err());
        assert!(invalid.inspection_focus().is_none());

        scene.objects[0]
            .gameplay
            .get_mut("Inspect")
            .unwrap()
            .insert(
                "exit_action".into(),
                GameplayValue::String("inspect_exit".into()),
            );
        let mut world = World::from_scene(&scene);
        world.start_play();
        world.begin_inspection(0, target).unwrap();
        world
            .instances
            .iter_mut()
            .find(|object| object.id == hotspot)
            .unwrap()
            .enabled = false;
        assert_eq!(world.inspection_focus(), Some((target, None)));
        input.release_all();
        input.set_action("inspect_hotspot_activate", true);
        world.play_update(&input, 1.0 / 60.0);
        assert!(!world.drain_game_events().iter().any(|event| matches!(
            event, GameEvent::Custom { name, .. } if name == "inspect-hotspot"
        )));
    }

    #[test]
    fn escape_inspect_invalid_config_is_atomic_and_legacy_event_only_is_supported() {
        let (mut scene, target, _) = configured_scene();
        let mut world = World::from_scene(&scene);
        world.start_play();
        let previous = world.play_cam;
        assert!(world.begin_inspection(0, target).unwrap().is_some());
        assert!(world.begin_inspection(0, target).is_err());
        assert!(world.finish_inspection());

        scene.objects[0]
            .gameplay
            .get_mut("Inspect")
            .unwrap()
            .insert("zoom_min".into(), GameplayValue::Float(10.0));
        let mut invalid = World::from_scene(&scene);
        invalid.start_play();
        assert!(invalid.begin_inspection(0, target).is_err());
        assert_eq!(invalid.inspection_focus(), None);
        assert_eq!(invalid.play_cam, previous);

        scene.objects[0].gameplay.remove("Inspect");
        let mut legacy = World::from_scene(&scene);
        legacy.start_play();
        assert_eq!(legacy.begin_inspection(0, target).unwrap(), None);
        assert_eq!(legacy.inspection_focus(), None);
    }
}
