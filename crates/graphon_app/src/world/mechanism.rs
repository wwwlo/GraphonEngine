//! Data-driven activation of scene mechanisms; timeline playback uses the
//! existing sequence transport and gameplay state persists with the scene.
use super::{graph_rel_key, PlaySoundRequest, World};
use crate::scene::{GameplayFields, GameplayValue, GesRef, InteractionKind};

struct MechanismSound {
    target: u64,
    buffer: String,
    bus: String,
    gain: f32,
    pitch: f32,
    decoded: Option<graphon_audio::buffer::AudioAsset>,
}

struct MechanismAnimation {
    instance: usize,
    mesh: graphon_render::mesh::MeshId,
    clip: usize,
    fade: f32,
}

pub(crate) struct MechanismActivation {
    entity: u64,
    sequence: Option<String>,
    animation: Option<MechanismAnimation>,
    sound: Option<MechanismSound>,
    hinge: Option<(u64, glam::Vec3)>,
    event: String,
    next_state: String,
}

impl World {
    /// Initialize only empty runtime states. Authored overrides and restored
    /// save states are never replaced when entering Play.
    pub(crate) fn initialize_mechanism_states(&mut self) {
        for object in &mut self.instances {
            let Some(fields) = object.active_gameplay_mut("Mechanism") else {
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

    /// Resolve an authored animation against the target's already loaded skin.
    /// A .gean reference selects a specific clip set; without it the clip
    /// name/tag may refer to a clip embedded in the imported mesh.
    fn prepare_mechanism_animation(
        &self,
        target: u64,
        fields: &GameplayFields,
    ) -> Result<Option<MechanismAnimation>, String> {
        let selector = match fields.get("animation_clip") {
            Some(GameplayValue::String(value)) => value.trim(),
            None => "",
            _ => return Err("Mechanism.animation_clip must be a string".into()),
        };
        let asset = match fields.get("animation") {
            Some(GameplayValue::Asset(value)) => Some(value),
            None => None,
            _ => return Err("Mechanism.animation must be an Asset reference".into()),
        };
        let asset = asset.filter(|value| value.uid != 0 || !value.path.trim().is_empty());
        if selector.is_empty() && asset.is_none() {
            return Ok(None);
        }
        if !self.playing {
            return Err("Mechanism animation can only play in Play mode".into());
        }
        let instance = self
            .instances
            .iter()
            .position(|object| object.id == target)
            .ok_or_else(|| format!("Mechanism.target #{target} not found"))?;
        let mesh = self.instances[instance].instance.mesh;
        let animator = self
            .animators
            .iter()
            .find(|animator| animator.instance == instance && animator.mesh == mesh)
            .ok_or_else(|| format!("Mechanism.target #{target} has no Animator"))?;
        if animator.controller.layers().is_empty() {
            return Err("Mechanism target Animator has no base layer".into());
        }
        let skin = self
            .meshes
            .skin_of(mesh)
            .ok_or_else(|| format!("Mechanism.target #{target} has no skinned mesh"))?;

        let clip_name = if let Some(asset) = asset {
            let path = self.resolve_mechanism_animation_path(asset)?;
            let set = graphon_render::gem::read_anim_clip(&super::ui::on_disk(&path))
                .map_err(|error| format!("Mechanism.animation '{path}': {error}"))?;
            if !crate::gem_convert::skeleton_name_matches(&set.skeleton_name, &skin.skeleton.name) {
                return Err(format!(
                    "Mechanism.animation '{path}' targets skeleton '{}', not '{}'",
                    set.skeleton_name, skin.skeleton.name
                ));
            }
            if set
                .clips
                .iter()
                .flat_map(|clip| &clip.channels)
                .any(|channel| channel.joint as usize >= skin.skeleton.num_joints())
            {
                return Err(format!(
                    "Mechanism.animation '{path}' has invalid joint channels"
                ));
            }
            let clip_index = if selector.is_empty() {
                if set.clips.len() != 1 {
                    return Err(format!(
                        "Mechanism.animation '{path}' requires animation_clip ({} clips)",
                        set.clips.len()
                    ));
                }
                0
            } else {
                set.clips
                    .iter()
                    .position(|clip| clip.name.eq_ignore_ascii_case(selector))
                    .or_else(|| {
                        set.clip_tags.iter().position(|tags| {
                            tags.iter().any(|tag| tag.eq_ignore_ascii_case(selector))
                        })
                    })
                    .ok_or_else(|| {
                        format!("Mechanism.animation_clip '{selector}' missing in '{path}'")
                    })?
            };
            set.clips[clip_index].name.clone()
        } else {
            selector.to_owned()
        };
        let clip = skin
            .clip_index_by_name(&clip_name)
            .or_else(|| {
                asset
                    .is_none()
                    .then(|| skin.clip_index_by_tag(&clip_name))
                    .flatten()
            })
            .ok_or_else(|| {
                format!("Mechanism.animation_clip '{clip_name}' missing from target #{target}")
            })?;
        let fade = match fields.get("animation_fade") {
            Some(GameplayValue::Float(value))
                if value.is_finite() && (0.0..=10.0).contains(value) =>
            {
                *value
            }
            None => 0.12,
            _ => return Err("Mechanism.animation_fade must be between 0 and 10 seconds".into()),
        };
        Ok(Some(MechanismAnimation {
            instance,
            mesh,
            clip,
            fade,
        }))
    }

    fn resolve_mechanism_animation_path(&self, asset: &GesRef) -> Result<String, String> {
        let path = self
            .assets
            .path_of(asset.uid)
            .filter(|_| asset.uid != 0)
            .unwrap_or(&asset.path)
            .trim();
        if path.is_empty() {
            return Err(format!("Mechanism.animation UID {} has no path", asset.uid));
        }
        if !path.to_ascii_lowercase().ends_with(".gean") {
            return Err(format!("Mechanism.animation '{path}' must reference .gean"));
        }
        Ok(path.to_owned())
    }

    /// Validate and stage the optional one-shot sound before consuming any
    /// inventory or one-shot interaction. Decode once if the buffer is not
    /// already in the scene audio library; never silently accept missing audio.
    fn prepare_mechanism_sound(
        &self,
        target: u64,
        fields: &GameplayFields,
    ) -> Result<Option<MechanismSound>, String> {
        let sound = match fields.get("sound") {
            Some(GameplayValue::Asset(asset)) => asset,
            None => return Ok(None),
            _ => return Err("Mechanism.sound must be an Asset reference".into()),
        };
        if sound.uid == 0 && sound.path.trim().is_empty() {
            return Ok(None);
        }
        if !self.playing {
            return Err("Mechanism sound can only play in Play mode".into());
        }
        let path = self
            .assets
            .path_of(sound.uid)
            .filter(|_| sound.uid != 0)
            .unwrap_or(&sound.path)
            .trim();
        if path.is_empty() {
            return Err(format!("Mechanism.sound UID {} has no path", sound.uid));
        }
        let buffer =
            super::load::normalize_audio_buffer_key(path).unwrap_or_else(|| path.to_owned());
        let gain = match fields.get("sound_gain") {
            Some(GameplayValue::Float(value))
                if value.is_finite() && (0.0..=4.0).contains(value) =>
            {
                *value
            }
            None => 1.0,
            _ => return Err("Mechanism.sound_gain must be between 0 and 4".into()),
        };
        let pitch = match fields.get("sound_pitch") {
            Some(GameplayValue::Float(value))
                if value.is_finite() && (0.1..=4.0).contains(value) =>
            {
                *value
            }
            None => 1.0,
            _ => return Err("Mechanism.sound_pitch must be between 0.1 and 4".into()),
        };
        let bus = match fields.get("sound_bus") {
            Some(GameplayValue::String(value)) => value.clone(),
            None => String::new(),
            _ => return Err("Mechanism.sound_bus must be a string".into()),
        };
        if self.bg_self_pos(target).is_none() {
            return Err(format!("Mechanism sound target #{target} has no position"));
        }
        let decoded = if self.audio_buffers.id_of(&buffer).is_some() {
            None
        } else if buffer.starts_with("procedural:") {
            return Err(format!("Mechanism.sound '{buffer}' has no audio buffer"));
        } else {
            let path = super::ui::on_disk(&buffer);
            Some(
                graphon_audio::buffer::load_audio(&path)
                    .map_err(|error| format!("Mechanism.sound '{buffer}': {error}"))?,
            )
        };
        Ok(Some(MechanismSound {
            target,
            buffer,
            bus,
            gain,
            pitch,
            decoded,
        }))
    }

    pub(super) fn mechanism_timeline(
        &self,
        fields: &GameplayFields,
    ) -> Result<Option<String>, String> {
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
                self.validate_mechanism_sequence(&rel)?;
                Some(rel)
            }
            Some(GameplayValue::Asset(_)) | None => None,
            _ => return Err("Mechanism.timeline must be an Asset reference".into()),
        };
        Ok(sequence)
    }

    /// Validate every authored reference before the interaction can consume
    /// inventory, one-shot input, or change persistent gameplay state.
    fn mechanism_hinge(
        &self,
        target: u64,
        fields: &GameplayFields,
    ) -> Result<Option<(u64, glam::Vec3)>, String> {
        let strength = match fields.get("hinge_impulse") {
            None | Some(GameplayValue::Float(0.0)) => return Ok(None),
            Some(GameplayValue::Float(value)) if value.is_finite() => *value,
            _ => return Err("Mechanism.hinge_impulse must be finite".into()),
        };
        let physics = self
            .play_physics
            .as_ref()
            .ok_or("hinge requires Play physics")?;
        if physics.body_kind(target) != Some(graphon_physics::BodyKind::Dynamic) {
            return Err("hinge target must be dynamic".into());
        }
        let mut hinges = self.physics_joints.iter().filter_map(|joint| {
            if let graphon_physics::JointKind::Revolute { axis, .. } = &joint.kind {
                if joint.a == target || joint.b == target {
                    return Some((joint, *axis));
                }
            }
            None
        });
        let (joint, axis) = hinges.next().ok_or("missing revolute joint")?;
        if hinges.next().is_some() || joint.a == joint.b || physics.body_kind(joint.b).is_none() {
            return Err("expected one valid revolute joint".into());
        }
        let pose = physics
            .body_transform(joint.a)
            .ok_or("missing hinge anchor")?;
        let (_, rotation, _) = pose.to_scale_rotation_translation();
        let direction = (rotation * axis)
            .try_normalize()
            .ok_or("invalid hinge axis")?;
        Ok(Some((target, direction * strength)))
    }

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
        let Some(fields) = object.active_gameplay("Mechanism") else {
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
        let sequence = self.mechanism_timeline(fields)?;
        let animation = self.prepare_mechanism_animation(controlled, fields)?;
        let hinge = self.mechanism_hinge(controlled, fields)?;
        if hinge.is_some() && sequence.is_some() {
            return Err("choose either a physics hinge or a Timeline".into());
        }
        let sound = self.prepare_mechanism_sound(controlled, fields)?;
        Ok(Some(MechanismActivation {
            entity,
            sequence,
            animation,
            sound,
            hinge,
            event,
            next_state,
        }))
    }

    /// Commit only after all other interaction conditions have succeeded.
    pub(crate) fn activate_mechanism(
        &mut self,
        activation: MechanismActivation,
    ) -> Result<Option<String>, String> {
        if !self.instances.iter().any(|object| {
            object.id == activation.entity && object.active_gameplay("Mechanism").is_some()
        }) {
            return Err("Mechanism component disappeared during activation".into());
        }
        let sound_pos = activation
            .sound
            .as_ref()
            .map(|sound| {
                self.bg_self_pos(sound.target)
                    .ok_or_else(|| format!("Mechanism sound target #{} disappeared", sound.target))
            })
            .transpose()?;
        // Recheck the plan before starting a Timeline: a removed or replaced
        // Animator must not leave the sequence playing without committing state.
        if let Some(animation) = &activation.animation {
            let valid = self
                .instances
                .get(animation.instance)
                .is_some_and(|object| object.instance.mesh == animation.mesh)
                && self.animators.iter().any(|animator| {
                    animator.instance == animation.instance
                        && animator.mesh == animation.mesh
                        && !animator.controller.layers().is_empty()
                })
                && self
                    .meshes
                    .skin_of(animation.mesh)
                    .is_some_and(|skin| skin.clips.get(animation.clip).is_some());
            if !valid {
                return Err("Mechanism animation target changed before activation".into());
            }
        }
        if let Some((id, impulse)) = activation.hinge {
            if !self
                .play_physics
                .as_mut()
                .is_some_and(|physics| physics.apply_angular_impulse(id, impulse))
            {
                return Err("hinge impulse rejected".into());
            }
        }
        if let Some(sequence) = &activation.sequence {
            self.play_mechanism_sequence(activation.entity, sequence)?;
        }
        if let Some(animation) = &activation.animation {
            self.play_clip(animation.instance, animation.clip, animation.fade);
        }
        let fields = self
            .instances
            .iter_mut()
            .find(|o| o.id == activation.entity)
            .and_then(|o| o.active_gameplay_mut("Mechanism"))
            .ok_or_else(|| "Mechanism component disappeared during activation".to_string())?;
        fields.insert("activated".into(), GameplayValue::Bool(true));
        fields.insert("state".into(), GameplayValue::String(activation.next_state));
        if let (Some(sound), Some(pos)) = (activation.sound, sound_pos) {
            if let Some(decoded) = sound.decoded {
                // The validation stage decoded the asset once. Install it
                // under the same canonical key consumed by AudioSystem.
                if self.audio_buffers.id_of(&sound.buffer).is_none() {
                    std::sync::Arc::make_mut(&mut self.audio_buffers).push(
                        sound.buffer.clone(),
                        decoded.samples,
                        decoded.freq,
                        decoded.channels,
                    );
                }
                self.missing_audio_buffers.remove(&sound.buffer);
            }
            self.play_sound_requests.push(PlaySoundRequest {
                buffer: sound.buffer,
                bus: sound.bus,
                pos,
                gain: sound.gain,
                pitch: sound.pitch,
                trim: (0.0, 0.0),
                options: graphon_audio::OneShotOptions::default(),
            });
        }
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
    fn escape_mechanism_hinge_requires_a_joint_and_turns_dynamic_leaf() {
        use crate::scene::{GesBodyKind, GesJoint, GesJointKind, GesPhysics};
        let (mut scene, id) = test_scene();
        scene.objects.truncate(2);
        let frame = scene.objects[1].id;
        for (index, object) in scene.objects.iter_mut().enumerate() {
            object.mesh = "cube".into();
            object.pos = [index as f32, 2.0, 0.0];
            object.scale = [0.6; 3];
            object.physics = Some(GesPhysics {
                body: if index == 0 {
                    GesBodyKind::Dynamic
                } else {
                    GesBodyKind::Static
                },
                ..Default::default()
            });
        }
        scene.objects[0]
            .gameplay
            .get_mut("Mechanism")
            .unwrap()
            .insert("hinge_impulse".into(), GameplayValue::Float(0.12));
        let mut world = World::from_scene(&scene);
        world.start_play();
        assert!(world
            .prepare_mechanism_interaction(id, InteractionKind::Press)
            .is_err());
        scene.physics.joints.push(GesJoint {
            a: frame,
            b: id,
            kind: GesJointKind::Revolute,
            axis: [0., 1., 0.],
            limits: Some([-0.6, 0.6]),
            anchor_a: [-0.5, 0., 0.],
            anchor_b: [0.5, 0., 0.],
        });
        let mut world = World::from_scene(&scene);
        world.start_play();
        let activation = world
            .prepare_mechanism_interaction(id, InteractionKind::Press)
            .unwrap()
            .unwrap();
        world.activate_mechanism(activation).unwrap();
        for _ in 0..15 {
            world.update(1.0 / 60.0);
        }
        let physics = world.play_physics.as_ref().unwrap();
        assert_eq!(physics.joint_count(), 1);
        let pose = physics.body_transform(id).unwrap();
        assert!(pose.x_axis.z.abs() > 0.001);
        assert!((pose.w_axis.y - 2.0).abs() < 0.05);
    }

    fn skinned_test_world() -> (World, u64) {
        use graphon_render::anim::{Clip, LayeredAnimator, LocalTransform, Skeleton};
        use graphon_render::mesh::SkinAsset;
        use std::sync::Arc;

        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        let rest = vec![LocalTransform::default()];
        let clips = vec![
            Clip {
                name: "DoorOpen".into(),
                duration: 1.0,
                channels: Vec::new(),
                events: Vec::new(),
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
            Clip {
                name: "DoorClose".into(),
                duration: 1.0,
                channels: Vec::new(),
                events: Vec::new(),
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
        ];
        let skin = SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: Arc::new(Skeleton {
                name: "door_skeleton".into(),
                parents: vec![-1],
                names: vec!["hinge".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY],
            }),
            clips: Arc::new(clips),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![vec!["open".into()], vec!["close".into()]],
        };
        let mesh = Arc::make_mut(&mut world.meshes).push_skinned(
            "test_mechanism".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.animators.push(super::super::Animator {
            instance: 0,
            mesh,
            controller: LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        world.playing = true;
        (world, entity)
    }

    #[test]
    fn escape_mechanism_sound_dispatches_authored_one_shot_after_activation() {
        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        world.playing = true;
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "sound".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: "procedural:ping".into(),
            }),
        );
        fields.insert("sound_bus".into(), GameplayValue::String("Effects".into()));
        fields.insert("sound_gain".into(), GameplayValue::Float(0.75));
        fields.insert("sound_pitch".into(), GameplayValue::Float(1.25));

        let plan = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert!(plan.sound.as_ref().unwrap().decoded.is_none());
        assert!(world.play_sound_requests.is_empty());
        world.activate_mechanism(plan).unwrap();
        assert_eq!(world.play_sound_requests.len(), 1);
        let request = &world.play_sound_requests[0];
        assert_eq!(request.buffer, "procedural:ping");
        assert_eq!(request.bus, "Effects");
        assert_eq!(request.gain, 0.75);
        assert_eq!(request.pitch, 1.25);
        assert_eq!(
            request.pos,
            world.instances[0].instance.transform.w_axis.truncate()
        );
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(true)
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        assert_eq!(world.play_sound_requests.len(), 1);
    }

    #[test]
    fn escape_mechanism_sound_decodes_unloaded_asset_once_and_registers_buffer() {
        struct TemporaryAsset(std::path::PathBuf);
        impl Drop for TemporaryAsset {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
        let file_name = format!(
            "escape_mechanism_sound_{}_{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let file = root.join(&file_name);
        let _cleanup = TemporaryAsset(file.clone());
        // Valid mono PCM16 WAV, 16 samples at 8 kHz.
        let mut wav = Vec::new();
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&68u32.to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&8000u32.to_le_bytes());
        wav.extend_from_slice(&16000u32.to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&32u32.to_le_bytes());
        for i in 0..16i16 {
            wav.extend_from_slice(&(i * 600).to_le_bytes());
        }
        std::fs::write(&file, wav).unwrap();

        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        world.playing = true;
        let key = format!("assets/{file_name}");
        assert!(world.audio_buffers.id_of(&key).is_none());
        world.instances[0]
            .gameplay
            .get_mut("Mechanism")
            .unwrap()
            .insert(
                "sound".into(),
                GameplayValue::Asset(GesRef {
                    uid: 0,
                    path: key.clone(),
                }),
            );
        let plan = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.sound
                .as_ref()
                .unwrap()
                .decoded
                .as_ref()
                .unwrap()
                .channels,
            1
        );
        assert!(world.audio_buffers.id_of(&key).is_none());
        world.activate_mechanism(plan).unwrap();
        assert!(world.audio_buffers.id_of(&key).is_some());
        assert_eq!(world.play_sound_requests[0].buffer, key);
    }

    #[test]
    fn escape_mechanism_sound_invalid_configuration_is_transactional() {
        let (scene, entity) = test_scene();
        let mut world = World::from_scene(&scene);
        world.playing = true;
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "sound".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: "assets/missing/escape-mechanism.wav".into(),
            }),
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "sound".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: "procedural:missing-escape-mechanism".into(),
            }),
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "sound".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: "procedural:ping".into(),
            }),
        );
        fields.insert("sound_pitch".into(), GameplayValue::Float(f32::NAN));
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert("sound_pitch".into(), GameplayValue::Float(1.0));
        fields.insert("sound_gain".into(), GameplayValue::Float(-1.0));
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        assert!(world.play_sound_requests.is_empty());
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["state"],
            GameplayValue::String(String::new())
        );
    }

    #[test]
    fn escape_mechanism_animation_uses_target_animator_and_authorable_clip_tag() {
        let (mut world, entity) = skinned_test_world();
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "animation_clip".into(),
            GameplayValue::String("OPEN".into()),
        );
        fields.insert("animation_fade".into(), GameplayValue::Float(0.0));

        let plan = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.animation.as_ref().map(|animation| animation.clip),
            Some(0)
        );
        assert_eq!(
            world.activate_mechanism(plan).unwrap(),
            Some("door-opened".into())
        );
        let clips = world.animator_mut(0).unwrap().active_clips();
        assert!(clips.iter().any(|clip| clip.clip == 0));
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["state"],
            GameplayValue::String("opened".into())
        );
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(true)
        );
    }

    #[test]
    fn escape_mechanism_animation_bad_configuration_does_not_change_state() {
        let (mut world, entity) = skinned_test_world();
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "animation_clip".into(),
            GameplayValue::String("missing-clip".into()),
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );

        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "animation_clip".into(),
            GameplayValue::String(String::new()),
        );
        fields.insert(
            "animation".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: "assets/animations/nonexistent-mechanism.gean".into(),
            }),
        );
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());

        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "animation".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: String::new(),
            }),
        );
        fields.insert(
            "animation_clip".into(),
            GameplayValue::String("open".into()),
        );
        let staged = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        world.animators.clear();
        assert!(world.activate_mechanism(staged).is_err());
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );
    }

    #[test]
    fn escape_mechanism_animation_gean_asset_resolves_clip_and_checks_skeleton() {
        let (mut world, entity) = skinned_test_world();
        let mesh = world.instances[0].instance.mesh;
        let clip = world.meshes.skin_of(mesh).unwrap().clips[0].clone();
        let path = std::env::temp_dir().join(format!(
            "graphon_escape_mechanism_{}_{}.gean",
            std::process::id(),
            entity
        ));
        let write_clip = |skeleton: &str| {
            let bytes = graphon_render::gem::write_anim_clip_bytes(
                "test_animation",
                skeleton,
                1,
                std::slice::from_ref(&clip),
                &[],
                &[],
            )
            .unwrap();
            std::fs::write(&path, bytes).unwrap();
        };
        write_clip("door_skeleton");
        let fields = world.instances[0].gameplay.get_mut("Mechanism").unwrap();
        fields.insert(
            "animation".into(),
            GameplayValue::Asset(GesRef {
                uid: 0,
                path: path.to_string_lossy().into_owned(),
            }),
        );
        let plan = world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .unwrap()
            .unwrap();
        assert_eq!(
            plan.animation.as_ref().map(|animation| animation.clip),
            Some(0)
        );

        write_clip("wrong_skeleton");
        assert!(world
            .prepare_mechanism_interaction(entity, InteractionKind::Press)
            .is_err());
        assert_eq!(
            world.instances[0].gameplay["Mechanism"]["activated"],
            GameplayValue::Bool(false)
        );
        std::fs::remove_file(path).unwrap();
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
        assert!(
            world.sequence_play.is_none(),
            "mechanism must not replace cinematic playback"
        );
        assert!(world
            .mechanism_sequence_plays
            .iter()
            .any(|p| p.owner == entity && p.rel == rel));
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
