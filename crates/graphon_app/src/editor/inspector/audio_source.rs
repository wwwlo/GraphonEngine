//! Component view of a real child audio entity. The object never stores a second emitter.
use super::*;
use crate::scene::AudioSourceSettings;
use crate::world::AudioEmitter;

fn clip_key(value: &str) -> String {
    let v = value.trim().replace('\\', "/");
    if v.is_empty() || v.starts_with("procedural:") || v.starts_with("assets/") {
        v
    } else {
        format!("assets/{v}")
    }
}

fn authorable(world: &World, session: &EditorSession, owner: u64) -> Result<(), String> {
    let slot = EditorSession::entity_slot_of_id(world, owner).ok_or("Объект не найден")?;
    if !matches!(slot, EntitySlot::Object(_) | EntitySlot::Group(_)) {
        return Err("Нужен объект или группа".into());
    }
    if session.locked.contains(&owner) {
        return Err("Объект заблокирован".into());
    }
    if session
        .scene_of_entity(owner)
        .is_some_and(|h| h != session.active_scene())
    {
        return Err("Сначала сделайте сцену объекта активной".into());
    }
    Ok(())
}

pub(super) fn add_source(
    world: &mut World,
    session: &mut EditorSession,
    owner: u64,
    clip: Option<&str>,
) -> Result<u64, String> {
    authorable(world, session, owner)?;
    let id = crate::scene::new_scene_id();
    let buffer = clip.map(clip_key).unwrap_or_default();
    world.ensure_audio_buffer(&buffer);
    let e = AudioEmitter {
        id,
        parent: Some(owner),
        name: "Источник звука".into(),
        source: AudioSourceSettings::component(),
        tags: Vec::new(),
        local: Mat4::IDENTITY,
        transform: Mat4::IDENTITY,
        buffer,
        bus: String::new(),
        gain: 1.0,
        pitch: 1.0,
        looping: false,
        reference_distance: 1.0,
        max_distance: 100.0,
        send_reverb: 0.0,
        send_echo: 0.0,
        occlusion: 0.0,
    };
    if world.link_of(owner).is_some() {
        return session.prefab_audio_source_add(world, owner, &e);
    }
    let idx = world.emitters.len();
    world.emitters.push(e.clone());
    world.recompute_hierarchy();
    session.push(Command::EmitterAdd { idx, emitter: e });
    world.touch();
    Ok(id)
}

fn remove_source(
    world: &mut World,
    session: &mut EditorSession,
    owner: u64,
    id: u64,
) -> Result<(), String> {
    authorable(world, session, owner)?;
    let i = world
        .emitters
        .iter()
        .position(|e| e.id == id && e.parent == Some(owner))
        .ok_or("Источник не принадлежит объекту")?;
    if session.locked.contains(&id) {
        return Err("Источник заблокирован".into());
    }
    if world.link_of(id).is_some() {
        return session.prefab_audio_source_remove(world, id);
    }
    let emitter = world.emitters.remove(i);
    world.audio_source_transport.remove(&id);
    session.push(Command::EmitterDelete { idx: i, emitter });
    world.recompute_hierarchy();
    world.touch();
    Ok(())
}

/// Only value fields may cross clipboard/Reset boundaries: never copy UID,
/// parent, transform, tags, or prefab identity from another instance.
#[derive(Clone, Debug)]
struct Values {
    buffer: String,
    bus: String,
    settings: AudioSourceSettings,
    gain: f32,
    pitch: f32,
    looping: bool,
    reference: f32,
    max: f32,
    reverb: f32,
    echo: f32,
    occlusion: f32,
}
impl Values {
    fn read(e: &AudioEmitter) -> Self {
        Self {
            buffer: e.buffer.clone(),
            bus: e.bus.clone(),
            settings: e.source,
            gain: e.gain,
            pitch: e.pitch,
            looping: e.looping,
            reference: e.reference_distance,
            max: e.max_distance,
            reverb: e.send_reverb,
            echo: e.send_echo,
            occlusion: e.occlusion,
        }
    }
    fn reset() -> Self {
        Self {
            buffer: String::new(),
            bus: String::new(),
            settings: AudioSourceSettings::component(),
            gain: 1.0,
            pitch: 1.0,
            looping: false,
            reference: 1.0,
            max: 100.0,
            reverb: 0.0,
            echo: 0.0,
            occlusion: 0.0,
        }
    }
    fn write(self, e: &mut AudioEmitter) {
        e.buffer = self.buffer;
        e.bus = self.bus;
        e.source = self.settings;
        e.gain = self.gain.max(0.0);
        e.pitch = self.pitch.max(0.01);
        e.looping = self.looping;
        e.reference_distance = self.reference.max(0.0);
        e.max_distance = self.max.max(e.reference_distance);
        e.send_reverb = self.reverb.clamp(0.0, 1.0);
        e.send_echo = self.echo.clamp(0.0, 1.0);
        e.occlusion = self.occlusion.clamp(0.0, 1.0);
    }
}

fn apply_values(world: &mut World, session: &mut EditorSession, idx: usize, values: Values) {
    let before = world.emitters[idx].clone();
    let mut after = before.clone();
    values.write(&mut after);
    if before == after {
        return;
    }
    if before.buffer != after.buffer {
        world.ensure_audio_buffer(&after.buffer);
    }
    if !after.source.enabled {
        world.audio_source_transport.remove(&after.id);
    }
    let slot = EntitySlot::Emitter(idx);
    world.set_entity(slot, EntityValue::Emitter(after.clone()));
    session.push_entity_edit(
        world,
        slot,
        EntityValue::Emitter(before),
        EntityValue::Emitter(after),
    );
    world.touch();
}

/// Reused by the parent inspector. Keys are entity IDs, never mutable list positions.
pub(super) fn source_card(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    owner: u64,
    child_id: u64,
) {
    let Some(idx) = world
        .emitters
        .iter()
        .position(|e| e.id == child_id && e.parent == Some(owner))
    else {
        return;
    };
    let readonly = session.locked.contains(&owner)
        || session.locked.contains(&child_id)
        || session
            .scene_of_entity(owner)
            .is_some_and(|h| h != session.active_scene());
    ui.push_id(("audio_source", owner, child_id), |ui| {
        let mut edits = None;
        let mut remove = false;
        let mut play_request = None;
        let clipboard = egui::Id::new("component-audio-source-values");
        let e = &world.emitters[idx];
        ui.add_enabled_ui(!readonly, |ui| {
            ui.horizontal_wrapped(|ui| {
                let mut enabled = e.source.enabled;
                if ui.checkbox(&mut enabled, "Источник звука").changed() {
                    let mut v = Values::read(e);
                    v.settings.enabled = enabled;
                    edits = Some(v);
                }
                ui.label(&e.name);
                ui.menu_button("⋮", |ui| {
                    if ui.button("Копировать значения").clicked() {
                        ui.data_mut(|d| d.insert_temp(clipboard, Values::read(e)));
                        ui.close();
                    }
                    let has_clip = ui.data(|d| d.get_temp::<Values>(clipboard).is_some());
                    if ui
                        .add_enabled(has_clip, egui::Button::new("Вставить значения"))
                        .clicked()
                    {
                        edits = ui.data(|d| d.get_temp::<Values>(clipboard));
                        ui.close();
                    }
                    if ui.button("Сбросить").clicked() {
                        edits = Some(Values::reset());
                        ui.close();
                    }
                    if ui.button("Удалить компонент").clicked() {
                        remove = true;
                        ui.close();
                    }
                });
            });
            egui::CollapsingHeader::new("Параметры источника")
                .id_salt(("audio-values", child_id))
                .default_open(true)
                .show(ui, |ui| {
                    let had_edit = edits.is_some();
                    let mut draft = edits.take().unwrap_or_else(|| Values::read(e));
                    let v = &mut draft;
                    let mut changed = false;
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Клип");
                        let rel = v.buffer.strip_prefix("assets/").unwrap_or(&v.buffer);
                        match asset_pick_ui_labeled(
                            ui,
                            egui::Id::new(("source-clip", child_id)),
                            &[crate::content_browser::AssetKind::Sound],
                            (!rel.is_empty()).then_some(rel),
                            rel.rsplit('/').next().filter(|n| !n.is_empty()),
                        ) {
                            PickChange::None => {}
                            PickChange::Clear => {
                                v.buffer.clear();
                                changed = true;
                            }
                            PickChange::Assign(path) => {
                                v.buffer = clip_key(&path);
                                changed = true;
                            }
                        }
                        if ui
                            .add_enabled(!v.buffer.is_empty(), egui::Button::new("▶ Превью"))
                            .clicked()
                        {
                            session.browser.request_sound_preview(&v.buffer);
                        }
                    });
                    if world.playing {
                        ui.horizontal(|ui| {
                            if ui
                                .add_enabled(
                                    v.settings.enabled && !v.buffer.is_empty(),
                                    egui::Button::new("▶ Играть"),
                                )
                                .clicked()
                            {
                                play_request = Some(true);
                            }
                            if ui.small_button("■ Стоп").clicked() {
                                play_request = Some(false);
                            }
                        });
                    }
                    if !v.buffer.is_empty() && world.audio_buffers.id_of(&v.buffer).is_none() {
                        ui.weak("Клип не загружен: источник беззвучен");
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Режим");
                        let spatial = v.settings.spatial;
                        changed |= ui
                            .selectable_value(&mut v.settings.spatial, false, "2D")
                            .changed();
                        changed |= ui
                            .selectable_value(&mut v.settings.spatial, true, "3D")
                            .changed();
                        if !spatial && v.settings.spatial {
                            v.settings.spatialize_stereo = true;
                        }
                    });
                    changed |= ui
                        .checkbox(&mut v.settings.play_on_awake, "Играть при запуске")
                        .changed();
                    changed |= ui.checkbox(&mut v.looping, "Зациклить").changed();
                    changed |= drag_f32(ui, "Громкость", &mut v.gain, 0.02);
                    changed |= drag_f32(ui, "Питч", &mut v.pitch, 0.02);
                    ui.horizontal_wrapped(|ui| {
                        ui.label("Шина микшера");
                        egui::ComboBox::from_id_salt("mixer-bus")
                            .selected_text(if v.bus.is_empty() {
                                "Мастер"
                            } else {
                                v.bus.as_str()
                            })
                            .show_ui(ui, |ui| {
                                changed |= ui
                                    .selectable_value(&mut v.bus, String::new(), "Мастер")
                                    .changed();
                                for bus in &world.project.audio.buses {
                                    changed |= ui
                                        .selectable_value(&mut v.bus, bus.name.clone(), &bus.name)
                                        .changed();
                                }
                            });
                    });
                    if v.settings.spatial {
                        changed |= ui
                            .checkbox(
                                &mut v.settings.spatialize_stereo,
                                "Позиционировать стереоклипы в 3D",
                            )
                            .changed();
                        changed |= drag_f32(ui, "Начало затухания, м", &mut v.reference, 0.1);
                        changed |= drag_f32(ui, "Дальность, м", &mut v.max, 0.1);
                    }
                    changed |= ui
                        .add(egui::Slider::new(&mut v.occlusion, 0.0..=1.0).text("Окклюзия"))
                        .changed();
                    changed |= ui
                        .add(egui::Slider::new(&mut v.reverb, 0.0..=1.0).text("Реверб"))
                        .changed();
                    changed |= ui
                        .add(egui::Slider::new(&mut v.echo, 0.0..=1.0).text("Эхо"))
                        .changed();
                    changed |= ui
                        .checkbox(
                            &mut v.settings.editor_autoplay,
                            "Автовоспроизведение в редакторе",
                        )
                        .changed();
                    if had_edit || changed {
                        edits = Some(draft);
                    }
                });
        });
        if remove {
            if let Err(message) = remove_source(world, session, owner, child_id) {
                session.add_toast(crate::toast::Kind::Warn, message);
            }
        } else {
            if let Some(v) = edits {
                apply_values(world, session, idx, v);
            }
            if let Some(play) = play_request {
                if let Err(message) = world.set_audio_source_playing(child_id, play) {
                    session.add_toast(crate::toast::Kind::Warn, message);
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{asset_ids::AssetRegistry, scene::SceneData};

    fn setup() -> (World, EditorSession, u64) {
        let w = World::from_scene(&SceneData::demo());
        let owner = w.instances[0].id;
        (w, crate::editor::test_session(), owner)
    }
    fn index(w: &World, id: u64) -> usize {
        w.emitters.iter().position(|e| e.id == id).unwrap()
    }
    #[test]
    fn audio_source_add_undo_redo_remove_keeps_identity_and_parent() {
        let (mut w, mut s, owner) = setup();
        let count = w.emitters.len();
        let a = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let b = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        assert_ne!(a, b);
        assert_eq!(w.emitters.len(), count + 2);
        assert_eq!(w.emitters[index(&w, a)].parent, Some(owner));
        assert_eq!(w.emitters[index(&w, a)].local, Mat4::IDENTITY);
        assert_eq!(
            w.emitters[index(&w, a)].transform,
            w.world_transform_of(owner).unwrap()
        );
        s.undo(&mut w);
        assert!(!w.emitters.iter().any(|e| e.id == b));
        s.redo(&mut w);
        assert_eq!(w.emitters[index(&w, b)].parent, Some(owner));
        assert!(remove_source(&mut w, &mut s, owner.wrapping_add(1), a).is_err());
        remove_source(&mut w, &mut s, owner, a).unwrap();
        assert_eq!(w.emitters.len(), count + 1);
        s.undo(&mut w);
        assert_eq!(w.emitters[index(&w, a)].id, a);
    }

    #[test]
    fn audio_source_disabled_ancestor_and_move_are_resolved_without_changing_other_sources() {
        let (mut w, mut s, owner) = setup();
        let child = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let other = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let other_idx = index(&w, other);
        w.emitters[other_idx].parent = None;
        let oi = w.instances.iter().position(|o| o.id == owner).unwrap();
        let gi = (oi + 1) % w.instances.len();
        let grand = w.instances[gi].id;
        w.instances[gi].parent = None;
        w.instances[oi].parent = Some(grand);
        w.recompute_hierarchy();
        w.playing = true;
        let active = |w: &World, id| {
            w.audio_frame()
                .emitters
                .iter()
                .any(|e| e.name == w.audio_source_voice_key(id))
        };
        assert!(active(&w, child) && active(&w, other));
        let p = w.emitters[index(&w, child)].position();
        let mut m = w.instances[oi].instance.transform;
        m.w_axis.x += 3.0;
        w.set_world_transform(oi, m);
        assert!((w.emitters[index(&w, child)].position().x - (p.x + 3.0)).abs() < 1e-4);
        for disabled in [oi, gi] {
            w.instances[disabled].enabled = false;
            assert!(
                !active(&w, child) && active(&w, other),
                "disabled ancestor {disabled}"
            );
            w.instances[disabled].enabled = true;
            assert!(active(&w, child));
        }
        // Direct legacy mutations cannot make a stale ordinal alias another owner.
        w.instances.swap(oi, gi);
        w.instances[oi].enabled = false;
        assert!(!active(&w, child) && active(&w, other));
    }

    #[test]
    fn audio_source_runtime_duplicate_names_and_lifecycle() {
        let (mut w, mut s, owner) = setup();
        let a = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let b = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let ai = index(&w, a);
        let bi = index(&w, b);
        assert_eq!(w.emitters[ai].name, w.emitters[bi].name);
        assert!(!w
            .audio_frame()
            .emitters
            .iter()
            .any(|e| e.name == w.audio_source_voice_key(a)));
        w.playing = true;
        let active = |w: &World, id: u64| {
            w.audio_frame()
                .emitters
                .iter()
                .any(|e| e.name == w.audio_source_voice_key(id))
        };
        assert!(active(&w, a) && active(&w, b));
        let original_key = w.audio_source_voice_key(a);
        w.emitters[ai].name = "Renamed".to_owned();
        assert_eq!(original_key, w.audio_source_voice_key(a));
        w.emitters[ai].source.enabled = false;
        assert!(!active(&w, a) && active(&w, b));
        w.emitters[ai].source.enabled = true;
        w.emitters[ai].source.play_on_awake = false;
        assert!(!active(&w, a));
        w.set_audio_source_playing(a, true).unwrap();
        assert!(active(&w, a));
        let key = w.audio_source_voice_key(a);
        w.set_audio_source_playing(a, true).unwrap();
        assert_ne!(key, w.audio_source_voice_key(a));
        w.set_audio_source_playing(a, false).unwrap();
        assert!(!active(&w, a));
        w.emitters[bi].buffer = "missing:clip".into();
        assert!(!active(&w, b));
        let other = w.instances[1].id;
        w.set_parent_emitter(ai, Some(other)).unwrap();
        assert_eq!(w.emitters[ai].id, a);
        assert_eq!(w.emitters[ai].parent, Some(other));
    }

    #[test]
    fn audio_source_copy_reset_preserves_entity_and_compatibility() {
        let (mut w, mut s, owner) = setup();
        let a = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let b = add_source(&mut w, &mut s, owner, Some("procedural:hum")).unwrap();
        let ai = index(&w, a);
        let bi = index(&w, b);
        w.emitters[ai].source.spatial = false;
        w.emitters[ai].gain = 0.25;
        w.emitters[bi].name = "Target".into();
        let v = Values::read(&w.emitters[ai]);
        apply_values(&mut w, &mut s, bi, v);
        assert_eq!(w.emitters[bi].id, b);
        assert_eq!(w.emitters[bi].name, "Target");
        assert_eq!(w.emitters[bi].gain, 0.25);
        assert!(!w.emitters[bi].source.spatial);
        let text = SceneData::from_world(&w).to_ges_string(None).unwrap();
        let loaded = SceneData::from_ges_str(&text, &AssetRegistry::default()).unwrap();
        let b2 = loaded.audio.iter().find(|e| e.id == b).unwrap();
        assert_eq!(b2.parent, Some(owner));
        assert_eq!(b2.source, w.emitters[bi].source);
        assert_eq!(b2.buffer, w.emitters[ai].buffer);
        apply_values(&mut w, &mut s, bi, Values::reset());
        assert_eq!(w.emitters[bi].id, b);
        assert_eq!(w.emitters[bi].gain, 1.);
        let legacy = SceneData::demo();
        let old = legacy.to_ges_string(None).unwrap();
        let legacy2 = SceneData::from_ges_str(&old, &AssetRegistry::default()).unwrap();
        for e in legacy2.audio {
            assert!(e.source.is_legacy());
        }
    }

    #[test]
    fn audio_source_card_visible_and_idle_does_not_create_undo() {
        let (mut w, mut s, owner) = setup();
        let id = add_source(&mut w, &mut s, owner, Some("procedural:ping")).unwrap();
        let before = w.emitters[index(&w, id)].clone();
        let history = s.undo.len();
        let ctx = egui::Context::default();
        for width in [336.0, 720.0] {
            let frame = |w: &mut World, s: &mut EditorSession| {
                let input = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(width, 720.),
                    )),
                    ..Default::default()
                };
                let mut out = ctx.run_ui(input, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| source_card(ui, w, s, owner, id));
                });
                out.textures_delta.clear();
                out.shapes
                    .into_iter()
                    .filter_map(|s| match s.shape {
                        egui::epaint::Shape::Text(t)
                            if s.clip_rect.intersects(t.visual_bounding_rect()) =>
                        {
                            Some(t.galley.job.text.clone())
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            };
            let _ = frame(&mut w, &mut s);
            let text = frame(&mut w, &mut s);
            for expected in [
                "Источник звука",
                "Параметры источника",
                "Клип",
                "2D",
                "3D",
                "Шина микшера",
                "Окклюзия",
            ] {
                assert!(
                    text.iter().any(|s| s.contains(expected)),
                    "missing {expected} in {width}: {text:?}"
                );
            }
            assert_eq!(s.undo.len(), history);
            assert_eq!(w.emitters[index(&w, id)], before);
        }
    }
}
