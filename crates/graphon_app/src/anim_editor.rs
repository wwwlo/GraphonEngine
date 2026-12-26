//! Редактор анимации (этап 53): интерактивный таймлайн (скруббинг playhead,
//! метки событий мышью), управление клипами (создание/дублирование/
//! переименование/удаление/сохранение в .gean), dope-sheet ключей TRS,
//! редактор кривых параметров (AnimCurve, 51g). Плейбек-секции (секции/
//! бленд-спейсы/слои/журнал) переехали из windows.rs без изменения логики.
//!
//! Состояние панели — [`AnimEditorState`] (в EditorSession); undo — команда
//! `AnimClip { before, after }` (снимки клипа целиком), drag'и и правки
//! одного поля поглощаются по жесту (счётчик `gesture`). Плейбек (время,
//! активные клипы) в undo не входит — как и раньше для всей анимации.
//! Сохранение на диск — явное: «💾 .gean» у клипа, «💾 sidecar» у событий.

use crate::editor::EditorSession;
use crate::world::World;

/// Форма нового клипа: буферы полей.
#[derive(Default)]
pub struct NewClipForm {
    pub name: String,
    pub duration: f32,
}

/// Состояние редактора анимации (этап 53). Живёт в EditorSession.
pub struct AnimEditorState {
    /// Видимое окно таймлайна/допа/кривых, сек [start, end]. None — весь
    /// клип целиком.
    pub view: Option<[f32; 2]>,
    /// Выбранное событие выбранного клипа (синк маркера таймлайна и строки
    /// формы событий).
    pub sel_event: Option<usize>,
    /// Выбранная кривая (индекс в clip.curves).
    pub sel_curve: Option<usize>,
    /// Выбранный канал в dope-sheet: (joint, target).
    pub sel_channel: Option<(u16, graphon_render::anim::ChannelTarget)>,
    /// Выбранный ключ в выбранном канале (индекс во временах).
    pub sel_key: Option<usize>,
    /// Selected skeleton joint shared with interactive viewport overlay.
    pub selected_bone: Option<usize>,
    pub(crate) lod_summary: crate::skeleton_editor::LodSummary,
    /// Length of the new multi-joint IK chain terminating at the selected bone.
    pub multi_chain_length: usize,
    /// Axis of the bone-curve editor (X=0, Y=1, Z=2).
    pub curve_axis: usize,
    /// Whether a graph marker is being dragged by the pointer.
    pub curve_drag_active: bool,
    /// Frozen vertical bounds while a curve key is being dragged.
    pub curve_drag_range: Option<(f32, f32)>,
    /// Local TRS draft; only the explicit key action writes to the clip.
    pub pose_draft: Option<crate::skeleton_editor::PoseDraft>,
    /// Morph target weights draft for the current clip and playhead.
    pub morph_draft: Option<crate::skeleton_editor::MorphDraft>,
    /// Фильтр треков dope-sheet по имени кости.
    pub track_filter: String,
    /// Буфер имени новой кривой.
    pub new_curve_name: String,
    /// Форма нового клипа (Some — открыта).
    pub new_clip: Option<NewClipForm>,
    /// Клип, ожидающий подтверждения удаления (индекс).
    pub remove_confirm: Option<usize>,
    /// Переименование клипа: индекс + буфер.
    rename_clip: Option<usize>,
    rename_buf: String,
    /// Счётчик жестов: уникальное значение — дискретная операция, одно и то
    /// же внутри drag'а/правки одного поля — слияние в merge_push.
    gesture: u64,
    /// Последний тронутый контрол (для слияния правок одного поля).
    last_control: Option<u64>,
    /// Активный drag: цель + снимок «было» + жест.
    drag: Option<DragState>,
    /// Позиция playhead последнего скруббинга (приведённого клипа).
    pub scrub_t: f32,
    /// Шаг сетки снапа времени при Ctrl+drag, сек.
    pub snap_step: f32,
}

impl Default for AnimEditorState {
    fn default() -> Self {
        AnimEditorState {
            view: None,
            sel_event: None,
            sel_curve: None,
            sel_channel: None,
            sel_key: None,
            selected_bone: None,
            lod_summary: Default::default(),
            multi_chain_length: 4,
            curve_axis: 0,
            curve_drag_active: false,
            curve_drag_range: None,
            pose_draft: None,
            morph_draft: None,
            track_filter: String::new(),
            new_curve_name: String::new(),
            new_clip: None,
            remove_confirm: None,
            rename_clip: None,
            rename_buf: String::new(),
            gesture: 0,
            last_control: None,
            drag: None,
            scrub_t: 0.0,
            snap_step: 1.0 / 30.0,
        }
    }
}

impl AnimEditorState {
    /// Жест контрола: пока трогаем один и тот же контрол (поле ввода),
    /// жест прежний — merge_push сольёт правки в одну команду. Новый
    /// контрол — новый жест.
    pub(crate) fn gesture_for(&mut self, control: u64) -> u64 {
        if self.last_control != Some(control) {
            self.gesture += 1;
            self.last_control = Some(control);
        }
        self.gesture
    }

    /// Свежий жест для дискретной операции / начала drag'а.
    pub(crate) fn fresh_gesture(&mut self) -> u64 {
        self.gesture += 1;
        self.last_control = None;
        self.gesture
    }
}

/// Активный drag: что тянем + снимок «было» для undo + жест.
struct DragState {
    target: DragTarget,
    before: graphon_render::anim::Clip,
    gesture: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum DragTarget {
    /// Скруббинг playhead (в undo не входит).
    Scrub,
    /// Событие: индекс; t_end — тянем конец окна (Shift).
    EventT(usize),
    EventEnd(usize),
    /// Ключ канала dope-sheet: (joint, target, индекс ключа на старте).
    Key(u16, graphon_render::anim::ChannelTarget, usize),
    /// Ключ кривой: (кривая, индекс ключа).
    CurveKey(usize, usize),
}

/// Эллипсис середины строки (по образцу sg_blackboard::clip_middle):
/// длинные имена клипов не раздвигают ряд, полный текст — в hover.
fn clip_middle(s: &str, max: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max {
        return s.to_string();
    }
    let head = max * 2 / 3;
    let tail = max - head - 1;
    format!(
        "{}…{}",
        chars[..head].iter().collect::<String>(),
        chars[chars.len() - tail..].iter().collect::<String>()
    )
}

/// Снимок клипа для undo: «до» берём из мира, мутируем, «после» — из мира.
fn push_clip_edit(
    session: &mut EditorSession,
    world: &World,
    mesh: graphon_render::mesh::MeshId,
    clip: usize,
    before: graphon_render::anim::Clip,
    gesture: u64,
) {
    let Some(skin) = world.meshes.skin_of(mesh) else {
        return;
    };
    let Some(after) = skin.clips.get(clip).cloned() else {
        return;
    };
    session.push_anim_clip(mesh, clip, gesture, before, after);
}

/// Мутабельная правка клипа с записью в undo: снимаем «до», применяем
/// замыкание, пушим команду (поглощение — по жесту вызывающего).
fn edit_clip(
    session: &mut EditorSession,
    world: &mut World,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip: usize,
    gesture: u64,
    f: impl FnOnce(&mut graphon_render::anim::Clip),
) {
    let Some(before) = world.clip_mut(obj, clip).cloned() else {
        return;
    };
    let Some(c) = world.clip_mut(obj, clip) else {
        return;
    };
    f(c);
    push_clip_edit(session, world, mesh, clip, before, gesture);
}

/// Завершение drag'а: пушим «было → стало» накопленной правки.
fn finish_drag(
    session: &mut EditorSession,
    world: &mut World,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip: usize,
) {
    let Some(d) = session.anim_editor.drag.take() else {
        return;
    };
    let _ = obj;
    push_clip_edit(session, world, mesh, clip, d.before, d.gesture);
}

/// Время playhead для ключей: приведённого клипа, если он играет, иначе
/// позиция последнего скруббинга.
pub(crate) fn playhead_t(
    world: &World,
    session: &EditorSession,
    obj: usize,
    clip: usize,
    duration: f32,
) -> f32 {
    world
        .anim_layers(obj)
        .and_then(|ls| ls.first())
        .and_then(|l| {
            l.controller
                .active_clips()
                .iter()
                .find(|a| a.clip == clip)
                .map(|a| a.time)
        })
        .unwrap_or(session.anim_editor.scrub_t)
        .clamp(0.0, duration.max(0.0))
}

/// Тело панели «Анимация» (док и плавающее окно зовут из windows.rs).
pub fn panel_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let skinned = world.skinned_instances();
    if skinned.is_empty() {
        crate::skeleton_editor::clear_previews(world, session);
        session.anim_object = None;
        ui.label("Скин-объектов нет: откройте сцену с glTF-скелетом");
        return;
    }
    // Выбор объекта: прежний выбор, отвалившийся после
    // удаления/загрузки сцены, заменяется первым живым.
    let previously_selected = session.anim_object;
    session.anim_object = session
        .anim_object
        .filter(|i| skinned.iter().any(|(idx, _)| idx == i))
        .or_else(|| skinned.first().map(|(i, _)| *i));
    if previously_selected != session.anim_object {
        crate::skeleton_editor::clear_previews(world, session);
    }
    for (idx, _) in &skinned {
        let name = &world.instances[*idx].name;
        if ui
            .selectable_label(session.anim_object == Some(*idx), name)
            .clicked()
        {
            if session.anim_object != Some(*idx) {
                crate::skeleton_editor::clear_previews(world, session);
                session.anim_retarget_source = None;
                session.anim_retarget_overrides.clear();
            }
            session.anim_object = Some(*idx);
            // The skeleton overlay follows the editor's selected object.
            // Selecting a character here must expose that same rig in 3D.
            session.select_entity_slot(world, crate::world::EntitySlot::Object(*idx));
        }
    }
    let Some(obj) = session.anim_object else {
        return;
    };
    let Some((_, mesh)) = skinned.iter().find(|(i, _)| *i == obj) else {
        return;
    };
    let mesh = *mesh;
    // Копия данных скинового ассета до мутабельных вызовов:
    // skin держит immutable-заём мира, кнопки — mutable.
    let Some(skin) = world.meshes.skin_of(mesh) else {
        return;
    };
    let skeleton_info = format!(
        "Скелет «{}»: {} джойнтов",
        skin.skeleton.name,
        skin.skeleton.num_joints()
    );
    let clips_info: Vec<(String, f32)> = skin
        .clips
        .iter()
        .map(|c| (c.name.clone(), c.duration))
        .collect();
    // Имена костей скелета (этап 2 UI GesAnim): пикер start_bone слоя
    // вместо свободного TextEdit — опечатка молча гасила анимацию слоя.
    let bones_info: Vec<String> = skin.skeleton.names.clone();
    // Бленд-спейсы (32d): снимок до мутабельных вызовов (имена клипов,
    // точки сэмплов, диапазоны осей).
    let spaces_info: Vec<(String, bool, Vec<String>, Vec<[f32; 2]>, Vec<(f32, f32)>)> = skin
        .blend_spaces
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                s.auto_speed,
                s.samples
                    .iter()
                    .map(|smp| {
                        skin.clips
                            .get(smp.clip)
                            .map(|c| c.name.clone())
                            .unwrap_or_default()
                    })
                    .collect(),
                s.samples.iter().map(|smp| smp.values).collect(),
                s.axes.iter().map(|a| (a.min, a.max)).collect(),
            )
        })
        .collect();
    // Секции-монтажи (51a): снимок реестра до мутабельных вызовов (имена
    // клипов и цепочек next — читатели skin).
    let sections_info: Vec<(String, String, (f32, f32), String)> = skin
        .sections
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                skin.clips
                    .get(s.clip)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "?".into()),
                (s.start, s.end),
                s.next
                    .and_then(|i| skin.sections.get(i))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| "—".into()),
            )
        })
        .collect();
    ui.separator();
    ui.label(skeleton_info);
    ui.add(egui::Slider::new(&mut session.anim_fade, 0.0..=2.0).text("фейд, с"));
    retarget_ui(ui, world, session, obj, mesh, &skinned);
    ui.separator();

    let clip_count = clips_info.len();
    let chosen = session
        .anim_events_clip
        .unwrap_or(0)
        .min(clip_count.saturating_sub(1));
    session.anim_events_clip = Some(chosen);

    crate::skeleton_editor::panel_ui(ui, world, session, obj, mesh, chosen);
    timeline_ui(ui, world, session, obj, mesh, chosen);
    clips_ui(ui, world, session, obj, mesh, &clips_info);
    dope_ui(ui, world, session, obj, mesh, chosen);
    curves_ui(ui, world, session, obj, mesh, chosen);
    events_ui(ui, world, session, obj, mesh, chosen);
    // Плейбек-секции (перенос из windows.rs без изменения логики).
    playback_ui(
        ui,
        world,
        session,
        obj,
        mesh,
        &clips_info,
        &bones_info,
        &sections_info,
        &spaces_info,
    );
    // Этап E: отладка машины выбранного объекта.
    machine_debug_ui(ui, world, obj);
}

/// Редакторская карта костей и пакетный импорт retargeted .gean.
fn retarget_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    target_index: usize,
    target_mesh: graphon_render::mesh::MeshId,
    skinned: &[(usize, graphon_render::mesh::MeshId)],
) {
    let sources: Vec<_> = skinned
        .iter()
        .filter(|(index, mesh)| *index != target_index && *mesh != target_mesh)
        .map(|(index, mesh)| (*index, *mesh, world.instances[*index].name.clone()))
        .collect();
    if sources.is_empty() {
        return;
    }
    ui.collapsing("Retargeting · перенос клипов", |ui| {
        let previous = session.anim_retarget_source;
        session.anim_retarget_source = previous
            .filter(|index| sources.iter().any(|(i, _, _)| i == index))
            .or_else(|| sources.first().map(|(i, _, _)| *i));
        ui.horizontal(|ui| {
            ui.label("Исходный персонаж:");
            let label = sources
                .iter()
                .find(|(i, _, _)| Some(*i) == session.anim_retarget_source)
                .map(|(_, _, n)| n.as_str())
                .unwrap_or("—");
            egui::ComboBox::from_id_salt(("retarget_source", target_index))
                .selected_text(label)
                .show_ui(ui, |ui| {
                    for (i, _, name) in &sources {
                        ui.selectable_value(&mut session.anim_retarget_source, Some(*i), name);
                    }
                });
        });
        if previous != session.anim_retarget_source {
            session.anim_retarget_overrides.clear();
        }
        let Some((_, source_mesh, _)) = sources
            .iter()
            .find(|(i, _, _)| Some(*i) == session.anim_retarget_source)
        else {
            return;
        };
        let Some(source) = world.meshes.skin_of(*source_mesh) else {
            return;
        };
        let Some(target) = world.meshes.skin_of(target_mesh) else {
            return;
        };
        let source_skeleton = source.skeleton.clone();
        let target_skeleton = target.skeleton.clone();
        let auto = graphon_render::anim::RetargetMap::auto(&source_skeleton, &target_skeleton);
        if let Ok(map) = &auto {
            ui.small(format!(
                "Автокарта: {} / {} костей, масштаб {:.3}",
                map.mapped_joints(),
                target_skeleton.num_joints(),
                map.translation_scale
            ));
        } else {
            ui.small("Кости не совпадают: задайте ручную карту.");
        }
        ui.collapsing(
            "Карта костей (целевая → исходная)",
            |ui| {
                for (ti, name) in target_skeleton.names.iter().enumerate() {
                    let current =
                        session
                            .anim_retarget_overrides
                            .get(name)
                            .cloned()
                            .or_else(|| {
                                auto.as_ref()
                                    .ok()
                                    .and_then(|map| map.source_for_target(ti))
                                    .and_then(|si| source_skeleton.names.get(si).cloned())
                            });
                    ui.horizontal(|ui| {
                        ui.label(name);
                        egui::ComboBox::from_id_salt(("retarget_joint", target_index, ti))
                            .selected_text(current.as_deref().unwrap_or("—"))
                            .show_ui(ui, |ui| {
                                for source_name in &source_skeleton.names {
                                    if ui
                                        .selectable_label(
                                            current.as_deref() == Some(source_name.as_str()),
                                            source_name,
                                        )
                                        .clicked()
                                    {
                                        session
                                            .anim_retarget_overrides
                                            .insert(name.clone(), source_name.clone());
                                    }
                                }
                            });
                    });
                }
                if ui.button("Сбросить карту").clicked() {
                    session.anim_retarget_overrides.clear();
                }
            },
        );
        let overrides: Vec<(String, String)> = session
            .anim_retarget_overrides
            .iter()
            .map(|(target, source)| (source.clone(), target.clone()))
            .collect();
        if ui.button("Перенести клипы и сохранить .gean").clicked() {
            match world.retarget_clips_to_instance(*source_mesh, target_index, &overrides) {
                Ok(indices) => {
                    let mut written = 0;
                    let mut errors = Vec::new();
                    for clip in &indices {
                        match world.save_clip_gean(target_index, *clip) {
                            Ok(_) => written += 1,
                            Err(e) => errors.push(e),
                        }
                    }
                    if errors.is_empty() {
                        session.add_toast(
                            crate::toast::Kind::Success,
                            format!(
                                "Retarget: {} клипов, сохранено .gean: {written}",
                                indices.len()
                            ),
                        );
                    } else {
                        session.add_toast(
                            crate::toast::Kind::Warn,
                            format!(
                                "Retarget: {} клипов, сохранено {written}: {}",
                                indices.len(),
                                errors.join("; ")
                            ),
                        );
                    }
                }
                Err(e) => session.add_toast(crate::toast::Kind::Warn, format!("Retarget: {e}")),
            }
        }
    });
}

/// ── Этап E: отладка анимационной машины (.geam) объекта ──────────────────
///
/// Текущая запись (current), рантайм-параметры графа состояний и стек
/// активных источников слоя машины с весами/временем. Читается и в Play, и
/// в редакторе (панель живёт без Play-режима; машину назначить — нода
/// «Машина: назначить» / поле сцены animation_machine).
fn machine_debug_ui(ui: &mut egui::Ui, world: &World, obj: usize) {
    let Some(animator) = world.animators.iter().find(|a| a.instance == obj) else {
        return;
    };
    let Some(pb) = &animator.machine else {
        return;
    };
    ui.separator();
    ui.label(egui::RichText::new("Машина (.geam)").strong());
    let Some(asset) = world.machines.get(&pb.asset) else {
        ui.label("— ассет не загружен");
        return;
    };
    ui.monospace(format!(
        "текущая запись: {} · слой {}",
        pb.current.as_deref().unwrap_or("—"),
        asset.layer
    ));
    if !pb.params.is_empty() {
        ui.label("Параметры:");
        for (name, v) in &pb.params {
            let val = match v {
                crate::anim_machine::MachineParamValue::F32(x) => format!("{x:.2}"),
                crate::anim_machine::MachineParamValue::Bool(b) => b.to_string(),
            };
            ui.monospace(format!("  {name} = {val}"));
        }
    }
    let Some(skin) = world.meshes.skin_of(animator.mesh) else {
        return;
    };
    if let Some(layer) = animator.controller.layers().get(asset.layer as usize) {
        for a in layer.controller.active_clips() {
            let name = skin
                .clips
                .get(a.clip)
                .map(|c| c.name.as_str())
                .unwrap_or("?");
            ui.monospace(format!("  {name}: вес {:.2}, t {:.2} с", a.weight, a.time));
        }
        for s in layer.controller.active_spaces() {
            let name = skin
                .blend_spaces
                .get(s.space)
                .map(|b| b.name.as_str())
                .unwrap_or("?");
            ui.monospace(format!("  ⬡ {name}: вес {:.2}", s.weight));
        }
    }
}

/// ── Этап 1: интерактивный таймлайн выбранного клипа ─────────────────────
///
/// Drag по пустому месту — скруббинг playhead (приведённый клип гасит
/// прочие на базовом слое и играет с нулевым фейдом). Метки событий:
/// drag — сдвиг t (Shift — t_end), двойной клик по пустому месту — новое
/// событие, правый клик по метке — удаление, клик — выбор. Ctrl+колесо —
/// zoom окна под курсором, колесо — pan, средняя кнопка — pan.
fn timeline_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
) {
    let snap = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip_idx))
        .map(|c| (c.name.clone(), c.duration, c.events.clone()));
    let Some((name, duration, events)) = snap else {
        return;
    };
    let playhead = playhead_t(world, session, obj, clip_idx, duration);

    ui.separator();
    let title = format!("Таймлайн: {name}");
    ui.label(clip_middle(&title, 30)).on_hover_text(&title);
    let height = 56.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let response = ui.interact(
        rect,
        ui.id().with(("anim_timeline", obj, clip_idx)),
        egui::Sense::click_and_drag(),
    );
    let view = session
        .anim_editor
        .view
        .unwrap_or([0.0, duration.max(1e-3)]);
    let span = (view[1] - view[0]).max(1e-3);
    let t_at = |x: f32| view[0] + ((x - rect.left()) / rect.width().max(1.0)) * span;
    let x_at = |t: f32| rect.left() + ((t - view[0]) / span) * rect.width();

    // Zoom (Ctrl+колесо, якорь — курсор) и pan (колесо / средняя кнопка).
    let scroll = ui.input(|i| i.smooth_scroll_delta.y);
    if response.hovered() && scroll.abs() > 0.01 {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        if ctrl {
            let anchor = response
                .hover_pos()
                .map(|p| t_at(p.x))
                .unwrap_or(view[0] + span * 0.5);
            let factor = if scroll > 0.0 { 0.9 } else { 1.1 };
            let mut v0 = anchor - (anchor - view[0]) * factor;
            let mut v1 = anchor + (view[1] - anchor) * factor;
            if v1 - v0 < 0.05 {
                v0 = anchor - 0.025;
                v1 = anchor + 0.025;
            }
            if v1 - v0 >= duration.max(0.05) {
                session.anim_editor.view = None;
            } else {
                v0 = v0.max(0.0);
                v1 = v1.min(duration.max(v1));
                session.anim_editor.view = Some([v0, v1]);
            }
        } else {
            let dt = scroll * 0.002 * span;
            let mut v0 = (view[0] + dt).max(0.0);
            let mut v1 = v0 + span;
            if v1 > duration {
                v1 = duration.max(span);
                v0 = (v1 - span).max(0.0);
            }
            session.anim_editor.view = Some([v0, v1]);
        }
    }
    if response.dragged_by(egui::PointerButton::Middle) {
        let dt = -response.drag_delta().x / rect.width().max(1.0) * span;
        let mut v0 = (view[0] + dt).max(0.0);
        let mut v1 = v0 + span;
        if v1 > duration {
            v1 = duration.max(span);
            v0 = (v1 - span).max(0.0);
        }
        session.anim_editor.view = Some([v0, v1]);
    }

    // Хит-тест меток: ближайшая в радиусе 6 px.
    let hit_event = |px: f32| {
        (0..events.len())
            .filter(|&i| (x_at(events[i].t) - px).abs() <= 6.0)
            .min_by(|&a, &b| {
                (x_at(events[a].t) - px)
                    .abs()
                    .total_cmp(&(x_at(events[b].t) - px).abs())
            })
    };
    let shift = ui.input(|i| i.modifiers.shift);

    // Старт drag'а.
    if response.drag_started() {
        if let Some(before) = world.clip_mut(obj, clip_idx).cloned() {
            let gesture = session.anim_editor.fresh_gesture();
            let target = response
                .interact_pointer_pos()
                .and_then(|p| hit_event(p.x))
                .map(|i| {
                    if shift {
                        DragTarget::EventEnd(i)
                    } else {
                        DragTarget::EventT(i)
                    }
                })
                .unwrap_or(DragTarget::Scrub);
            // Скруббинг: приведённый клип должен играть, иначе seek некуда.
            if target == DragTarget::Scrub
                && !world.anim_layers(obj).is_some_and(|ls| {
                    ls.first().is_some_and(|l| {
                        l.controller
                            .active_clips()
                            .iter()
                            .any(|a| a.clip == clip_idx)
                    })
                })
            {
                world.play_clip(obj, clip_idx, 0.0);
            }
            session.anim_editor.drag = Some(DragState {
                target,
                before,
                gesture,
            });
        }
    }
    // Продолжение drag'а.
    let drag_target = session.anim_editor.drag.as_ref().map(|d| d.target);
    if response.dragged() {
        if let (Some(target), Some(pos)) = (drag_target, response.interact_pointer_pos()) {
            let t = t_at(pos.x).clamp(0.0, duration.max(0.0));
            match target {
                DragTarget::Scrub => {
                    world.anim_seek(obj, t);
                    session.anim_editor.scrub_t = t;
                }
                DragTarget::EventT(i) => {
                    if let Some(c) = world.clip_mut(obj, clip_idx) {
                        if let Some(ev) = c.events.get_mut(i) {
                            ev.t = t;
                            ev.t_end = ev.t_end.max(t);
                        }
                    }
                }
                DragTarget::EventEnd(i) => {
                    if let Some(c) = world.clip_mut(obj, clip_idx) {
                        if let Some(ev) = c.events.get_mut(i) {
                            ev.t_end = t.max(ev.t);
                        }
                    }
                }
                DragTarget::Key(..) | DragTarget::CurveKey(..) => {}
            }
        }
    }
    if response.drag_stopped() {
        match drag_target {
            Some(DragTarget::Scrub) => {
                session.anim_editor.drag = None;
            }
            Some(DragTarget::EventT(_) | DragTarget::EventEnd(_)) => {
                finish_drag(session, world, obj, mesh, clip_idx);
            }
            _ => {}
        }
    }
    // Клик — выбор метки; клик по пустому — снятие выбора.
    if response.clicked() {
        let p = response.interact_pointer_pos();
        session.anim_editor.sel_event = p.and_then(|p| hit_event(p.x));
    }
    // Двойной клик по пустому месту — новое событие в этой позиции.
    if response.double_clicked() {
        if let Some(pos) = response.interact_pointer_pos() {
            if hit_event(pos.x).is_none() {
                let t = t_at(pos.x).clamp(0.0, duration.max(0.0));
                let gesture = session.anim_editor.fresh_gesture();
                edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                    c.events.push(graphon_render::anim::AnimEvent {
                        name: "событие".into(),
                        t,
                        t_end: t,
                        custom: String::new(),
                    });
                });
                session.anim_editor.sel_event = world
                    .meshes
                    .skin_of(mesh)
                    .and_then(|s| s.clips.get(clip_idx))
                    .and_then(|c| c.events.len().checked_sub(1));
            }
        }
    }
    // Правый клик по метке — удаление.
    let mut delete_event = None;
    response.context_menu(|ui| {
        if let Some(pos) = response.hover_pos() {
            if let Some(i) = hit_event(pos.x) {
                if ui.button(format!("Удалить «{}»", events[i].name)).clicked() {
                    delete_event = Some(i);
                    ui.close();
                }
            } else {
                ui.label("Метка не под курсором");
            }
        }
    });
    if let Some(i) = delete_event {
        let gesture = session.anim_editor.fresh_gesture();
        edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
            c.events.remove(i);
        });
        if session.anim_editor.sel_event == Some(i) {
            session.anim_editor.sel_event = None;
        }
    }

    // ── Отрисовка ──
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_rgb(24, 32, 44));
    // Риски времени: шаг — ближайший «красивый», при котором ≥ 40 px/сек.
    let step = [0.1, 0.2, 0.5, 1.0, 2.0, 5.0, 10.0, 30.0]
        .iter()
        .copied()
        .find(|s| rect.width() / span * s >= 40.0)
        .unwrap_or(30.0);
    let first_tick = (view[0] / step).ceil() as i32;
    let last_tick = (view[1] / step).floor() as i32;
    for k in first_tick..=last_tick {
        let t = k as f32 * step;
        let x = x_at(t);
        painter.line_segment(
            [
                egui::pos2(x, rect.top() + 14.0),
                egui::pos2(x, rect.bottom() - 2.0),
            ],
            egui::Stroke::new(1.0, egui::Color32::from_gray(60)),
        );
        painter.text(
            egui::pos2(x + 2.0, rect.top() + 2.0),
            egui::Align2::LEFT_TOP,
            format!("{t:.1}"),
            egui::FontId::monospace(9.0),
            egui::Color32::from_gray(150),
        );
    }
    // Окна событий и метки.
    for (i, ev) in events.iter().enumerate() {
        let selected = session.anim_editor.sel_event == Some(i);
        let color = if selected {
            crate::theme::ACCENT
        } else {
            crate::theme::HIGHLIGHT
        };
        if ev.t_end > ev.t {
            let x0 = x_at(ev.t).max(rect.left());
            let x1 = x_at(ev.t_end).min(rect.right());
            if x1 > x0 {
                painter.rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(x0, rect.top() + 20.0),
                        egui::pos2(x1, rect.bottom() - 3.0),
                    ),
                    2.0,
                    color.gamma_multiply(0.25),
                );
            }
        }
        painter.line_segment(
            [
                egui::pos2(x_at(ev.t), rect.top() + 18.0),
                egui::pos2(x_at(ev.t), rect.bottom() - 2.0),
            ],
            egui::Stroke::new(if selected { 3.0 } else { 2.0 }, color),
        );
    }
    // Playhead.
    painter.line_segment(
        [
            egui::pos2(x_at(playhead), rect.top()),
            egui::pos2(x_at(playhead), rect.bottom()),
        ],
        egui::Stroke::new(2.0, crate::theme::ACCENT),
    );
}

/// ── Этап 5: клипы — выбор, плейбек, создание/дублирование/имя/удаление,
/// сохранение в .gean ──────────────────────────────────────────────────────
fn clips_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clips_info: &[(String, f32)],
) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Клипы").strong());
        if ui
            .button("＋ клип")
            .on_hover_text("Новый пустой клип (каналы появятся от «ключа в позе»)")
            .clicked()
        {
            let mut form = NewClipForm {
                duration: 1.0,
                ..Default::default()
            };
            form.name = format!("Клип {}", clips_info.len() + 1);
            session.anim_editor.new_clip = Some(form);
        }
    });
    // Форма нового клипа.
    let mut create = None;
    let mut cancel = false;
    if let Some(form) = &mut session.anim_editor.new_clip {
        ui.horizontal(|ui| {
            ui.label("имя:");
            ui.add(egui::TextEdit::singleline(&mut form.name).desired_width(90.0));
            ui.add(
                egui::DragValue::new(&mut form.duration)
                    .speed(0.02)
                    .range(0.05..=3600.0)
                    .prefix("длит. "),
            );
            if ui.button("создать").clicked() {
                create = Some((form.name.trim().to_string(), form.duration));
            }
            if ui.button("отмена").clicked() {
                cancel = true;
            }
        });
    }
    if cancel {
        session.anim_editor.new_clip = None;
    }
    if let Some((name, duration)) = create {
        if name.is_empty() {
            session.add_toast(crate::toast::Kind::Error, "Клип: пустое имя");
        } else {
            let clip = graphon_render::anim::Clip {
                name: name.clone(),
                duration: duration.max(0.05),
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            };
            if let Some(idx) = world.insert_clip(obj, clip.clone(), Vec::new()) {
                session.push_anim_clip_add(mesh, clip, Vec::new());
                session.anim_events_clip = Some(idx);
                session.anim_editor.sel_event = None;
                session.anim_editor.sel_channel = None;
                session.anim_editor.sel_key = None;
            }
        }
        session.anim_editor.new_clip = None;
    }
    // Длинный набор не должен отталкивать редактор ключей и слои за окно.
    egui::ScrollArea::vertical()
        .id_salt(("anim_clips", obj))
        .max_height(180.0)
        .show(ui, |ui| {
            for (ci, (name, duration)) in clips_info.iter().enumerate() {
                ui.horizontal(|ui| {
                    let selected = session.anim_events_clip == Some(ci);
                    let full = format!("{name} ({duration:.2} с)");
                    if ui
                        .selectable_label(selected, clip_middle(&full, 24))
                        .on_hover_text(&full)
                        .clicked()
                    {
                        session.anim_events_clip = Some(ci);
                        session.anim_editor.sel_event = None;
                        session.anim_editor.sel_channel = None;
                        session.anim_editor.sel_key = None;
                    }
                    if ui.button("▶").on_hover_text("Играть с фейдом").clicked() {
                        world.play_clip(obj, ci, session.anim_fade);
                    }
                    if ui.button("■").on_hover_text("Погасить с фейдом").clicked()
                    {
                        world.stop_clip(obj, ci, session.anim_fade);
                    }
                    if selected {
                        if ui
                            .button("💾 .gean")
                            .on_hover_text(
                                "Сохранить клип в <меш>_<имя>.gean рядом с источником. \
                         Файл первичнее inline при загрузке; реимпорт меша \
                         перезапишет его (правки каналов живут до реимпорта)",
                            )
                            .clicked()
                        {
                            match world.save_clip_gean(obj, ci) {
                                Ok(path) => {
                                    log::info!("клип сохранён: {path}");
                                    session.add_toast(
                                        crate::toast::Kind::Success,
                                        "Клип сохранён в .gean",
                                    );
                                }
                                Err(e) => {
                                    log::warn!("{e}");
                                    session
                                        .add_toast(crate::toast::Kind::Error, format!("Клип: {e}"));
                                }
                            }
                        }
                        if ui.button("✎").on_hover_text("Переименовать").clicked() {
                            session.anim_editor.rename_clip = Some(ci);
                            session.anim_editor.rename_buf = name.clone();
                        }
                        if ui
                            .button("⧉")
                            .on_hover_text("Дублировать клип (копия в конец набора)")
                            .clicked()
                        {
                            if let Some((mut copy, tags)) = world
                                .meshes
                                .skin_of(mesh)
                                .and_then(|s| s.clips.get(ci))
                                .map(|c| (c.clone(), s_tags(world, mesh, ci)))
                            {
                                copy.name = format!("{name} копия");
                                if let Some(idx) =
                                    world.insert_clip(obj, copy.clone(), tags.clone())
                                {
                                    session.push_anim_clip_add(mesh, copy, tags);
                                    session.anim_events_clip = Some(idx);
                                }
                            }
                        }
                        let removable = ci + 1 == clips_info.len();
                        let resp = ui
                            .add_enabled(removable, egui::Button::new("✕"))
                            .on_hover_text(if removable {
                                "Удалить клип (только последний клип набора)"
                            } else {
                                "Удалять можно только последний клип набора"
                            });
                        if resp.clicked() {
                            session.anim_editor.remove_confirm = Some(ci);
                        }
                    }
                });
                if session.anim_editor.rename_clip == Some(ci) {
                    let mut buf = session.anim_editor.rename_buf.clone();
                    let mut apply = false;
                    ui.horizontal(|ui| {
                        ui.add(egui::TextEdit::singleline(&mut buf).desired_width(110.0));
                        if ui.button("применить").clicked() {
                            apply = true;
                        }
                        if ui.button("отмена").clicked() {
                            session.anim_editor.rename_clip = None;
                        }
                    });
                    session.anim_editor.rename_buf = buf;
                    if apply {
                        let new_name = session.anim_editor.rename_buf.trim().to_string();
                        if !new_name.is_empty() {
                            let gesture = session.anim_editor.fresh_gesture();
                            edit_clip(session, world, obj, mesh, ci, gesture, |c| {
                                c.name = new_name;
                            });
                        }
                        session.anim_editor.rename_clip = None;
                    }
                }
            }
        });
    // Подтверждение удаления.
    let mut confirmed = None;
    if let Some(ci) = session.anim_editor.remove_confirm {
        let label = clips_info
            .get(ci)
            .map(|(n, _)| n.clone())
            .unwrap_or_default();
        egui::Window::new("Удаление клипа")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::Vec2::ZERO)
            .show(ui.ctx(), |ui| {
                ui.label(format!("Удалить клип «{label}»?"));
                ui.horizontal(|ui| {
                    if ui.button("Удалить").clicked() {
                        confirmed = Some(ci);
                    }
                    if ui.button("Отмена").clicked() {
                        session.anim_editor.remove_confirm = None;
                    }
                });
            });
    }
    if let Some(ci) = confirmed {
        session.anim_editor.remove_confirm = None;
        // Снимок до удаления — undo вернёт клип в конец набора.
        let snapshot = world
            .meshes
            .skin_of(mesh)
            .and_then(|s| s.clips.get(ci))
            .map(|c| (c.clone(), s_tags(world, mesh, ci)));
        match world.remove_clip(obj, ci) {
            Ok(()) => {
                if let Some((clip, tags)) = snapshot {
                    session.push_anim_clip_remove(mesh, clip, tags);
                }
                if session.anim_events_clip == Some(ci) {
                    session.anim_events_clip =
                        Some(ci.saturating_sub(1).min(clips_info.len().saturating_sub(2)));
                }
                session.add_toast(crate::toast::Kind::Success, "Клип удалён");
            }
            Err(e) => {
                session.add_toast(crate::toast::Kind::Error, format!("Удаление: {e}"));
            }
        }
    }
}

/// Теги клипа (обёртка-снимок для панели).
fn s_tags(world: &World, mesh: graphon_render::mesh::MeshId, clip: usize) -> Vec<String> {
    world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clip_tags.get(clip).cloned())
        .unwrap_or_default()
}

/// ── Этап 4: dope-sheet ключей TRS ───────────────────────────────────────
///
/// Ряды — каналы клипа (кость · T/R/S), ромбы — ключи. Drag ромба — сдвиг
/// во времени (Ctrl — снап к сетке), Alt+клик по ряду — ключ из позы клипа
/// в этот момент, правый клик по ромбу — удаление, клик — выбор. «⏺ в позе»
/// пишет текущую позу аниматора (все слои + модификаторы) в playhead.
fn dope_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
) {
    use graphon_render::anim::ChannelTarget;
    let joint_names: Vec<String> = world
        .meshes
        .skin_of(mesh)
        .map(|s| s.skeleton.names.clone())
        .unwrap_or_default();
    let n_joints = joint_names.len();
    let snap = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip_idx))
        .map(|c| {
            (
                c.duration,
                c.channels
                    .iter()
                    .map(|ch| (ch.joint, ch.target, ch.interp, ch.times.clone()))
                    .collect::<Vec<_>>(),
            )
        });
    let Some((duration, channels)) = snap else {
        return;
    };

    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Ключи каналов").strong());
        if ui
            .button("⏺ в позе")
            .on_hover_text(
                "Ключ текущей позы в playhead: выбранный трек, без выбора — \
                 все джойнты скелета",
            )
            .clicked()
        {
            let joints: Vec<usize> = match session.anim_editor.sel_channel {
                Some((j, _)) => vec![j as usize],
                None => (0..n_joints).collect(),
            };
            let t = playhead_t(world, session, obj, clip_idx, duration);
            key_pose_op(session, world, obj, mesh, clip_idx, joints, t);
        }
        let mut add_track = None;
        egui::ComboBox::from_id_salt(("anim_add_track", obj, clip_idx))
            .selected_text("＋ трек")
            .width(120.0)
            .show_ui(ui, |ui| {
                for (j, name) in joint_names.iter().enumerate() {
                    if ui.button(name).clicked() {
                        add_track = Some(j);
                    }
                }
            });
        if let Some(j) = add_track {
            let t = playhead_t(world, session, obj, clip_idx, duration);
            key_pose_op(session, world, obj, mesh, clip_idx, vec![j], t);
        }
        let mut f = session.anim_editor.track_filter.clone();
        if ui
            .add(
                egui::TextEdit::singleline(&mut f)
                    .desired_width(80.0)
                    .hint_text("фильтр"),
            )
            .changed()
        {
            session.anim_editor.track_filter = f;
        }
    });
    if channels.is_empty() {
        ui.label("Каналов нет: «＋ трек» или «⏺ в позе».");
        return;
    }
    let filter = session.anim_editor.track_filter.trim().to_lowercase();
    let t_order = |t: ChannelTarget| match t {
        ChannelTarget::Translation => 0,
        ChannelTarget::Rotation => 1,
        ChannelTarget::Scale => 2,
        ChannelTarget::MorphWeights => 3,
    };
    let mut rows: Vec<(
        u16,
        ChannelTarget,
        graphon_render::anim::Interpolation,
        Vec<f32>,
    )> = channels
        .iter()
        .filter(|(j, _, _, _)| {
            filter.is_empty()
                || joint_names
                    .get(*j as usize)
                    .is_some_and(|n| n.to_lowercase().contains(&filter))
        })
        .cloned()
        .collect();
    rows.sort_by(|a, b| (a.0, t_order(a.1)).cmp(&(b.0, t_order(b.1))));

    let playhead = playhead_t(world, session, obj, clip_idx, duration);
    let label_w = 116.0;
    let row_h = 18.0;
    let header_h = 14.0;
    let content_h = rows.len() as f32 * row_h + header_h;
    egui::ScrollArea::vertical()
        .id_salt(("anim_dope", obj, clip_idx))
        .max_height(230.0)
        .show(ui, |ui| {
            let (rect, _) = ui.allocate_exact_size(
                egui::vec2(ui.available_width(), content_h),
                egui::Sense::hover(),
            );
            let response = ui.interact(
                rect,
                ui.id().with(("anim_dope_canvas", obj, clip_idx)),
                egui::Sense::click_and_drag(),
            );
            let view = session
                .anim_editor
                .view
                .unwrap_or([0.0, duration.max(1e-3)]);
            let span = (view[1] - view[0]).max(1e-3);
            let t_at = |x: f32| {
                view[0] + ((x - rect.left() - label_w) / (rect.width() - label_w).max(1.0)) * span
            };
            let x_at =
                |t: f32| rect.left() + label_w + ((t - view[0]) / span) * (rect.width() - label_w);
            let y_at = |r: usize| rect.top() + header_h + r as f32 * row_h + row_h * 0.5;

            // Хит-тест ромба: ряд + близость по x.
            let hit_key = |p: egui::Pos2| -> Option<(usize, usize)> {
                let r = ((p.y - rect.top() - header_h) / row_h) as usize;
                if r >= rows.len() || p.x < rect.left() + label_w {
                    return None;
                }
                let t = t_at(p.x);
                rows[r]
                    .3
                    .iter()
                    .position(|&kt| (kt - t).abs() * (rect.width() - label_w) / span <= 5.0)
                    .map(|ki| (r, ki))
            };
            let alt = ui.input(|i| i.modifiers.alt);
            let ctrl = ui.input(|i| i.modifiers.ctrl);
            let snap_step = session.anim_editor.snap_step;
            let snap_t = move |t: f32| {
                if ctrl {
                    (t / snap_step).round() * snap_step
                } else {
                    t
                }
            };

            if response.drag_started() {
                if let (Some(before), Some(p)) = (
                    world.clip_mut(obj, clip_idx).cloned(),
                    response.interact_pointer_pos(),
                ) {
                    let target = hit_key(p).map(|(r, ki)| {
                        let (j, tg, _, _) = rows[r];
                        DragTarget::Key(j, tg, ki)
                    });
                    if let Some(target) = target {
                        let gesture = session.anim_editor.fresh_gesture();
                        session.anim_editor.drag = Some(DragState {
                            target,
                            before,
                            gesture,
                        });
                        let (j, tg, ki) = target.idx();
                        session.anim_editor.sel_channel = Some((j, tg));
                        session.anim_editor.sel_key = Some(ki);
                    }
                }
            }
            // Drag: сдвиг ключа во времени (ряд не меняется).
            if response.dragged() {
                if let (Some(DragTarget::Key(j, tg, ki)), Some(p)) = (
                    session.anim_editor.drag.as_ref().map(|d| d.target),
                    response.interact_pointer_pos(),
                ) {
                    let t = snap_t(t_at(p.x)).clamp(0.0, duration.max(0.0));
                    if let Some(c) = world.clip_mut(obj, clip_idx) {
                        if let Some(ch) = c
                            .channels
                            .iter_mut()
                            .find(|c| c.joint == j && c.target == tg)
                        {
                            if let Some(slot) = ch.times.get_mut(ki) {
                                *slot = t;
                            }
                            sort_channel(ch);
                            // Индекс ключа после сортировки — по времени.
                            if let Some(new_i) =
                                ch.times.iter().position(|&kt| (kt - t).abs() < 1e-6)
                            {
                                if let Some(d) = &mut session.anim_editor.drag {
                                    d.target = DragTarget::Key(j, tg, new_i);
                                }
                                session.anim_editor.sel_key = Some(new_i);
                            }
                        }
                    }
                }
            }
            if response.drag_stopped()
                && matches!(
                    session.anim_editor.drag.as_ref().map(|d| d.target),
                    Some(DragTarget::Key(..))
                )
            {
                finish_drag(session, world, obj, mesh, clip_idx);
            }
            // Клик — выбор ключа/канала.
            if response.clicked() {
                if let Some(p) = response.interact_pointer_pos() {
                    session.anim_editor.sel_channel = None;
                    session.anim_editor.sel_key = None;
                    if let Some((r, ki)) = hit_key(p) {
                        session.anim_editor.sel_channel = Some((rows[r].0, rows[r].1));
                        session.anim_editor.sel_key = Some(ki);
                    }
                }
            }
            // Alt+клик — ключ из позы клипа в этот момент.
            if response.clicked() && alt {
                if let (Some(before), Some(p)) = (
                    world.clip_mut(obj, clip_idx).cloned(),
                    response.interact_pointer_pos(),
                ) {
                    let r = ((p.y - rect.top() - header_h) / row_h) as usize;
                    if r < rows.len() && p.x >= rect.left() + label_w {
                        let (j, tg, _, _) = rows[r];
                        let t = snap_t(t_at(p.x)).clamp(0.0, duration.max(0.0));
                        if world.key_sampled_at(obj, clip_idx, j as usize, tg, t) {
                            let gesture = session.anim_editor.fresh_gesture();
                            push_clip_edit(session, world, mesh, clip_idx, before, gesture);
                            session.anim_editor.sel_channel = Some((j, tg));
                            session.anim_editor.sel_key = world
                                .meshes
                                .skin_of(mesh)
                                .and_then(|s| s.clips.get(clip_idx))
                                .and_then(|c| {
                                    c.channels.iter().find(|c| c.joint == j && c.target == tg)
                                })
                                .and_then(|ch| {
                                    ch.times.iter().position(|&kt| (kt - t).abs() < 1e-6)
                                });
                        }
                    }
                }
            }
            // Правый клик по ромбу — удаление ключа.
            let mut delete_key = None;
            response.context_menu(|ui| {
                if let Some(p) = response.hover_pos() {
                    if let Some((r, ki)) = hit_key(p) {
                        if ui.button("Удалить ключ").clicked() {
                            delete_key = Some((rows[r].0, rows[r].1, ki));
                            ui.close();
                        }
                    } else {
                        ui.label("Ключ не под курсором");
                    }
                }
            });
            if let Some((j, tg, ki)) = delete_key {
                let gesture = session.anim_editor.fresh_gesture();
                edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                    if let Some(pos) = c
                        .channels
                        .iter()
                        .position(|c| c.joint == j && c.target == tg)
                    {
                        let ch = &mut c.channels[pos];
                        if ki < ch.times.len() {
                            ch.times.remove(ki);
                            match &mut ch.values {
                                graphon_render::anim::ChannelValues::Vec3(v) => {
                                    v.remove(ki);
                                }
                                graphon_render::anim::ChannelValues::Quat(q) => {
                                    q.remove(ki);
                                }
                                graphon_render::anim::ChannelValues::Weights(w) => {
                                    w.remove(ki);
                                }
                            }
                        }
                        if ch.times.is_empty() {
                            c.channels.remove(pos);
                        }
                    }
                });
                session.anim_editor.sel_channel = None;
                session.anim_editor.sel_key = None;
            }

            // ── Отрисовка ──
            let painter = ui.painter_at(rect);
            painter.rect_filled(rect, 3.0, egui::Color32::from_gray(22));
            let target_label = |t: ChannelTarget| match t {
                ChannelTarget::Translation => "T",
                ChannelTarget::Rotation => "R",
                ChannelTarget::Scale => "S",
                ChannelTarget::MorphWeights => "M",
            };
            for (r, (j, tg, _, times)) in rows.iter().enumerate() {
                let y = y_at(r);
                let name = joint_names
                    .get(*j as usize)
                    .map(String::as_str)
                    .unwrap_or("?");
                let selected = session.anim_editor.sel_channel == Some((*j, *tg));
                painter.text(
                    egui::pos2(rect.left() + 3.0, y),
                    egui::Align2::LEFT_CENTER,
                    format!("{name} · {}", target_label(*tg)),
                    egui::FontId::monospace(9.0),
                    if selected {
                        crate::theme::ACCENT
                    } else {
                        egui::Color32::from_gray(170)
                    },
                );
                painter.line_segment(
                    [
                        egui::pos2(rect.left() + label_w, y),
                        egui::pos2(rect.right() - 2.0, y),
                    ],
                    egui::Stroke::new(1.0, egui::Color32::from_gray(45)),
                );
                for (ki, kt) in times.iter().enumerate() {
                    let x = x_at(*kt);
                    if x < rect.left() + label_w || x > rect.right() {
                        continue;
                    }
                    let key_sel = selected && session.anim_editor.sel_key == Some(ki);
                    let d = if key_sel { 5.0 } else { 4.0 };
                    let color = if key_sel {
                        crate::theme::ACCENT
                    } else {
                        crate::theme::HIGHLIGHT
                    };
                    painter.add(egui::Shape::convex_polygon(
                        vec![
                            egui::pos2(x, y - d),
                            egui::pos2(x + d, y),
                            egui::pos2(x, y + d),
                            egui::pos2(x - d, y),
                        ],
                        color,
                        egui::Stroke::new(1.0, egui::Color32::BLACK),
                    ));
                }
            }
            // Playhead.
            let px = x_at(playhead);
            painter.line_segment(
                [egui::pos2(px, rect.top()), egui::pos2(px, rect.bottom())],
                egui::Stroke::new(1.5, crate::theme::ACCENT),
            );
        });

    // Редактор выбранного ключа: значение + интерполяция канала.
    key_editor_ui(ui, world, session, obj, mesh, clip_idx, &joint_names);
}

/// DragTarget-подобный доступ к полям Key (индексы): (joint, target, key).
trait KeyDragIdx {
    fn idx(&self) -> (u16, graphon_render::anim::ChannelTarget, usize);
}
impl KeyDragIdx for DragTarget {
    fn idx(&self) -> (u16, graphon_render::anim::ChannelTarget, usize) {
        match *self {
            DragTarget::Key(j, t, k) => (j, t, k),
            _ => (0, graphon_render::anim::ChannelTarget::Translation, 0),
        }
    }
}

/// Ключ текущей позы аниматора с undo (обёртка над `World::key_pose_at`).
fn key_pose_op(
    session: &mut EditorSession,
    world: &mut World,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip: usize,
    joints: Vec<usize>,
    t: f32,
) {
    let Some(before) = world.clip_mut(obj, clip).cloned() else {
        return;
    };
    match world.key_pose_at(obj, clip, &joints, t) {
        Ok(n) => {
            let gesture = session.anim_editor.fresh_gesture();
            push_clip_edit(session, world, mesh, clip, before, gesture);
            session.add_toast(
                crate::toast::Kind::Success,
                format!("Ключ в позе: {n} каналов на t={t:.2}"),
            );
        }
        Err(e) => session.add_toast(crate::toast::Kind::Error, format!("Ключ: {e}")),
    }
}

/// Сортировка ключей канала по времени (после drag'а во времени);
/// кватернионы выравниваются по знаку соседей.
fn sort_channel(ch: &mut graphon_render::anim::Channel) {
    use graphon_render::anim::ChannelValues;
    match &mut ch.values {
        ChannelValues::Vec3(v) => {
            let mut pairs: Vec<(f32, glam::Vec3)> = ch.times.drain(..).zip(v.drain(..)).collect();
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            ch.times = pairs.iter().map(|p| p.0).collect();
            v.extend(pairs.into_iter().map(|p| p.1));
        }
        ChannelValues::Quat(q) => {
            let mut pairs: Vec<(f32, glam::Quat)> = ch.times.drain(..).zip(q.drain(..)).collect();
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            for i in 1..pairs.len() {
                if pairs[i].1.dot(pairs[i - 1].1) < 0.0 {
                    pairs[i].1 = -pairs[i].1;
                }
            }
            ch.times = pairs.iter().map(|p| p.0).collect();
            q.extend(pairs.into_iter().map(|p| p.1));
        }
        ChannelValues::Weights(w) => {
            let mut pairs: Vec<(f32, Vec<f32>)> = ch.times.drain(..).zip(w.drain(..)).collect();
            pairs.sort_by(|a, b| a.0.total_cmp(&b.0));
            ch.times = pairs.iter().map(|p| p.0).collect();
            w.extend(pairs.into_iter().map(|p| p.1));
        }
    }
}

/// Панель ключа: значение (T/S — вектор, R — эйлер в градусах) и
/// интерполяция канала. Правки пишутся в undo с слиянием по контролу.
/// Заём мира не переживает правки: значение ключа снято owned-копией.
#[allow(clippy::too_many_arguments)]
fn key_editor_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
    joint_names: &[String],
) {
    use graphon_render::anim::{ChannelValues, Interpolation};
    let (Some((sel_j, sel_t)), Some(sel_k)) =
        (session.anim_editor.sel_channel, session.anim_editor.sel_key)
    else {
        return;
    };
    let snap = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip_idx))
        .and_then(|clip| {
            clip.channels
                .iter()
                .find(|c| c.joint == sel_j && c.target == sel_t)
        })
        .and_then(|ch| {
            ch.times
                .get(sel_k)
                .map(|&t| (t, ch.interp, ch.values.clone()))
        });
    let Some((t, interp, values)) = snap else {
        return;
    };
    let mut vec3_val = match &values {
        ChannelValues::Vec3(v) => v.get(sel_k).copied(),
        _ => None,
    };
    let quat_val = match &values {
        ChannelValues::Quat(q) => q.get(sel_k).copied(),
        _ => None,
    };
    let is_weights = matches!(values, ChannelValues::Weights(_));
    let name = joint_names
        .get(sel_j as usize)
        .cloned()
        .unwrap_or_else(|| format!("#{sel_j}"));
    ui.horizontal(|ui| {
        ui.monospace(format!("Ключ {name}·{:?} @ {t:.3} с", sel_t));
        let mut interp_edit = interp;
        // changed() кнопки комбобокса при выборе пункта не выставляется —
        // ловим на selectable_value внутри попапа.
        let mut interp_picked = false;
        egui::ComboBox::from_id_salt(("anim_interp", obj, clip_idx))
            .selected_text(match interp_edit {
                Interpolation::Step => "ступень",
                Interpolation::Linear => "линейно",
            })
            .width(86.0)
            .show_ui(ui, |ui| {
                interp_picked |= ui
                    .selectable_value(&mut interp_edit, Interpolation::Step, "ступень")
                    .changed();
                interp_picked |= ui
                    .selectable_value(&mut interp_edit, Interpolation::Linear, "линейно")
                    .changed();
            });
        if interp_picked {
            let gesture = session.anim_editor.fresh_gesture();
            edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                if let Some(ch) = c
                    .channels
                    .iter_mut()
                    .find(|c| c.joint == sel_j && c.target == sel_t)
                {
                    ch.interp = interp_edit;
                }
            });
        }
    });
    if let Some(mut x) = vec3_val.take() {
        let resp = ui.horizontal(|ui| {
            let mut changed = false;
            for (i, lab) in ["x", "y", "z"].iter().enumerate() {
                let mut c = x[i];
                if ui
                    .add(
                        egui::DragValue::new(&mut c)
                            .speed(0.01)
                            .prefix(format!("{lab} ")),
                    )
                    .changed()
                {
                    x[i] = c;
                    changed = true;
                }
            }
            changed
        });
        if resp.inner {
            let control =
                0xA00_0000u64 ^ (clip_idx as u64) << 24 ^ (sel_j as u64) << 8 ^ sel_k as u64;
            let gesture = session.anim_editor.gesture_for(control);
            edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                if let Some(ch) = c
                    .channels
                    .iter_mut()
                    .find(|c| c.joint == sel_j && c.target == sel_t)
                {
                    if let ChannelValues::Vec3(v) = &mut ch.values {
                        if let Some(slot) = v.get_mut(sel_k) {
                            *slot = x;
                        }
                    }
                }
            });
        }
    }
    if let Some(qk) = quat_val {
        let (ex, ey, ez) = qk.to_euler(glam::EulerRot::XYZ);
        let mut deg = [ex.to_degrees(), ey.to_degrees(), ez.to_degrees()];
        let resp = ui.horizontal(|ui| {
            let mut changed = false;
            for (i, lab) in ["rx", "ry", "rz"].iter().enumerate() {
                if ui
                    .add(
                        egui::DragValue::new(&mut deg[i])
                            .speed(0.5)
                            .prefix(format!("{lab} ")),
                    )
                    .changed()
                {
                    changed = true;
                }
            }
            changed
        });
        if resp.inner {
            let control =
                0xB00_0000u64 ^ (clip_idx as u64) << 24 ^ (sel_j as u64) << 8 ^ sel_k as u64;
            let gesture = session.anim_editor.gesture_for(control);
            let new_q = glam::Quat::from_euler(
                glam::EulerRot::XYZ,
                deg[0].to_radians(),
                deg[1].to_radians(),
                deg[2].to_radians(),
            );
            edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                if let Some(ch) = c
                    .channels
                    .iter_mut()
                    .find(|c| c.joint == sel_j && c.target == sel_t)
                {
                    if let ChannelValues::Quat(q) = &mut ch.values {
                        if let Some(slot) = q.get_mut(sel_k) {
                            *slot = new_q;
                        }
                    }
                }
            });
        }
    }
    if is_weights {
        ui.label("Весовые ключи редактируются в разделе «Морф-ключи».");
    }
}

/// ── Этап 3: кривые параметров (AnimCurve, 51g) ──────────────────────────
///
/// Скалярные треки клипа (шина anim_curves). Drag ключа — (t, значение),
/// Alt+клик — новый ключ, правый клик — удаление, Ctrl — снап времени.
fn curves_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
) {
    let snap = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip_idx))
        .map(|c| {
            (
                c.duration,
                c.curves
                    .iter()
                    .map(|cv| (cv.name.clone(), cv.times.clone(), cv.values.clone()))
                    .collect::<Vec<_>>(),
            )
        });
    let Some((duration, curves)) = snap else {
        return;
    };

    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Кривые параметров").strong());
        let mut name = session.anim_editor.new_curve_name.clone();
        if ui
            .add(
                egui::TextEdit::singleline(&mut name)
                    .desired_width(80.0)
                    .hint_text("имя кривой"),
            )
            .changed()
        {
            session.anim_editor.new_curve_name = name;
        }
        if ui
            .button("＋")
            .on_hover_text("Новая кривая (ключ в нуле)")
            .clicked()
        {
            let n = session.anim_editor.new_curve_name.trim().to_string();
            if !n.is_empty() {
                let gesture = session.anim_editor.fresh_gesture();
                let new_i = curves.len();
                edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                    c.curves.push(graphon_render::anim::AnimCurve {
                        name: n,
                        times: vec![0.0],
                        values: vec![0.0],
                    });
                });
                session.anim_editor.new_curve_name.clear();
                session.anim_editor.sel_curve = Some(new_i);
            }
        }
    });
    if curves.is_empty() {
        return;
    }
    for (i, (name, times, _)) in curves.iter().enumerate() {
        ui.horizontal(|ui| {
            if ui
                .selectable_label(
                    session.anim_editor.sel_curve == Some(i),
                    format!("{name} ({} ключей)", times.len()),
                )
                .clicked()
            {
                session.anim_editor.sel_curve = Some(i);
            }
            if ui.button("✕").on_hover_text("Удалить кривую").clicked() {
                let gesture = session.anim_editor.fresh_gesture();
                edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                    c.curves.remove(i);
                });
                if session.anim_editor.sel_curve == Some(i) {
                    session.anim_editor.sel_curve = None;
                }
            }
        });
    }
    let Some(ci) = session.anim_editor.sel_curve.filter(|&i| i < curves.len()) else {
        return;
    };
    let (cname, times, values) = &curves[ci];
    ui.monospace(format!(
        "Кривая «{cname}»: drag — двигать, Alt+клик — ключ, правый клик — удалить"
    ));
    let height = 110.0;
    let (rect, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), height),
        egui::Sense::hover(),
    );
    let response = ui.interact(
        rect,
        ui.id().with(("anim_curves", obj, clip_idx, ci)),
        egui::Sense::click_and_drag(),
    );
    let view = session
        .anim_editor
        .view
        .unwrap_or([0.0, duration.max(1e-3)]);
    let span = (view[1] - view[0]).max(1e-3);
    // Диапазон значений: по ключам с запасом; один ключ — симметрично.
    let (mut vmin, mut vmax) = times
        .iter()
        .zip(values)
        .fold((f32::MAX, f32::MIN), |(a, b), (_, &v)| (a.min(v), b.max(v)));
    if !vmin.is_finite() {
        vmin = 0.0;
        vmax = 1.0;
    }
    if (vmax - vmin).abs() < 1e-4 {
        vmin -= 1.0;
        vmax += 1.0;
    }
    let pad = (vmax - vmin) * 0.15;
    vmin -= pad;
    vmax += pad;
    let t_at = |x: f32| view[0] + ((x - rect.left()) / rect.width().max(1.0)) * span;
    let x_at = |t: f32| rect.left() + ((t - view[0]) / span) * rect.width();
    let v_at = |y: f32| vmin + (rect.bottom() - y) / rect.height().max(1.0) * (vmax - vmin);
    let y_at = |v: f32| rect.bottom() - ((v - vmin) / (vmax - vmin)) * rect.height();

    let ctrl = ui.input(|i| i.modifiers.ctrl);
    let alt = ui.input(|i| i.modifiers.alt);
    let snap_step = session.anim_editor.snap_step;
    let snap_t = move |t: f32| {
        if ctrl {
            (t / snap_step).round() * snap_step
        } else {
            t
        }
    };
    let hit_key = |p: egui::Pos2| -> Option<usize> {
        times
            .iter()
            .enumerate()
            .find(|(i, &kt)| (x_at(kt) - p.x).abs() <= 5.0 && (y_at(values[*i]) - p.y).abs() <= 5.0)
            .map(|(i, _)| i)
    };

    if response.drag_started() {
        if let (Some(before), Some(p)) = (
            world.clip_mut(obj, clip_idx).cloned(),
            response.interact_pointer_pos(),
        ) {
            if let Some(ki) = hit_key(p) {
                let gesture = session.anim_editor.fresh_gesture();
                session.anim_editor.drag = Some(DragState {
                    target: DragTarget::CurveKey(ci, ki),
                    before,
                    gesture,
                });
            }
        }
    }
    if response.dragged() {
        if let (Some(DragTarget::CurveKey(cvi, ki)), Some(p)) = (
            session.anim_editor.drag.as_ref().map(|d| d.target),
            response.interact_pointer_pos(),
        ) {
            if cvi == ci {
                let t = snap_t(t_at(p.x)).clamp(0.0, duration.max(0.0));
                let v = v_at(p.y);
                if let Some(c) = world.clip_mut(obj, clip_idx) {
                    if let Some(cv) = c.curves.get_mut(cvi) {
                        if let (Some(ts), Some(vs)) = (cv.times.get_mut(ki), cv.values.get_mut(ki))
                        {
                            *ts = t;
                            *vs = v;
                        }
                    }
                }
            }
        }
    }
    if response.drag_stopped()
        && matches!(
            session.anim_editor.drag.as_ref().map(|d| d.target),
            Some(DragTarget::CurveKey(..))
        )
    {
        finish_drag(session, world, obj, mesh, clip_idx);
    }
    // Alt+клик — новый ключ в (t, v).
    if response.clicked() && alt {
        if let Some(p) = response.interact_pointer_pos() {
            let t = snap_t(t_at(p.x)).clamp(0.0, duration.max(0.0));
            let v = v_at(p.y);
            let gesture = session.anim_editor.fresh_gesture();
            edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                if let Some(cv) = c.curves.get_mut(ci) {
                    let i = cv.times.partition_point(|&x| x < t);
                    cv.times.insert(i, t);
                    cv.values.insert(i, v);
                }
            });
        }
    }
    // Правый клик по ключу — удаление.
    let mut delete_key = None;
    response.context_menu(|ui| {
        if let Some(p) = response.hover_pos() {
            if let Some(ki) = hit_key(p) {
                if ui.button("Удалить ключ").clicked() {
                    delete_key = Some(ki);
                    ui.close();
                }
            } else {
                ui.label("Ключ не под курсором");
            }
        }
    });
    if let Some(ki) = delete_key {
        let gesture = session.anim_editor.fresh_gesture();
        edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
            if let Some(cv) = c.curves.get_mut(ci) {
                if ki < cv.times.len() {
                    cv.times.remove(ki);
                    cv.values.remove(ki);
                }
            }
        });
    }

    // ── Отрисовка ──
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(22));
    // Горизонтальная нулевая линия (если в диапазоне).
    if vmin <= 0.0 && vmax >= 0.0 {
        let y = y_at(0.0);
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0, egui::Color32::from_gray(70)),
        );
    }
    let pts: Vec<egui::Pos2> = times
        .iter()
        .zip(values)
        .map(|(&t, &v)| egui::pos2(x_at(t), y_at(v)))
        .collect();
    for w in pts.windows(2) {
        painter.line_segment(
            [w[0], w[1]],
            egui::Stroke::new(1.5, crate::theme::HIGHLIGHT),
        );
    }
    for p in &pts {
        painter.rect_filled(
            egui::Rect::from_center_size(*p, egui::vec2(7.0, 7.0)),
            1.0,
            crate::theme::ACCENT,
        );
    }
    let playhead = playhead_t(world, session, obj, clip_idx, duration);
    painter.line_segment(
        [
            egui::pos2(x_at(playhead), rect.top()),
            egui::pos2(x_at(playhead), rect.bottom()),
        ],
        egui::Stroke::new(1.5, crate::theme::ACCENT.gamma_multiply(0.6)),
    );
    // Подписи диапазона значений.
    painter.text(
        rect.left_top() + egui::vec2(3.0, 2.0),
        egui::Align2::LEFT_TOP,
        format!("{vmax:.2}"),
        egui::FontId::monospace(9.0),
        egui::Color32::from_gray(150),
    );
    painter.text(
        rect.left_bottom() + egui::vec2(3.0, -11.0),
        egui::Align2::LEFT_BOTTOM,
        format!("{vmin:.2}"),
        egui::FontId::monospace(9.0),
        egui::Color32::from_gray(150),
    );
}

/// ── События клипа: форма правки (синк с маркерами таймлайна) + sidecar ──
fn events_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
) {
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("События клипа").strong());
        if ui
            .button("💾 sidecar")
            .on_hover_text(
                "Сохранить события/кривые/секции/теги в <меш>.anim.yaml рядом \
                 с источником (реимпорт применит их к .gesk)",
            )
            .clicked()
        {
            match world.save_anim_sidecar(obj) {
                Ok(path) => {
                    log::info!("sidecar событий: {path}");
                    session.add_toast(crate::toast::Kind::Success, "Sidecar событий сохранён");
                }
                Err(e) => {
                    log::warn!("{e}");
                    session.add_toast(crate::toast::Kind::Error, format!("Sidecar: {e}"));
                }
            }
        }
    });
    let events_snapshot: Vec<graphon_render::anim::AnimEvent> = world
        .meshes
        .skin_of(mesh)
        .and_then(|s| s.clips.get(clip_idx))
        .map(|c| c.events.clone())
        .unwrap_or_default();
    for (ei, ev) in events_snapshot.iter().enumerate() {
        let selected = session.anim_editor.sel_event == Some(ei);
        if selected {
            ui.scope(|ui| {
                ui.visuals_mut().selection.bg_fill = crate::theme::ACCENT.gamma_multiply(0.3);
                events_row(ui, world, session, obj, mesh, clip_idx, ei, ev);
            });
        } else {
            events_row(ui, world, session, obj, mesh, clip_idx, ei, ev);
        }
    }
    if ui
        .button("＋ событие")
        .on_hover_text("Новое событие в позиции playhead")
        .clicked()
    {
        let t = playhead_t(
            world,
            session,
            obj,
            clip_idx,
            world
                .meshes
                .skin_of(mesh)
                .and_then(|s| s.clips.get(clip_idx))
                .map(|c| c.duration)
                .unwrap_or(0.0),
        );
        let gesture = session.anim_editor.fresh_gesture();
        edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
            c.events.push(graphon_render::anim::AnimEvent {
                name: "событие".into(),
                t,
                t_end: t,
                custom: String::new(),
            });
        });
        session.anim_editor.sel_event = world
            .meshes
            .skin_of(mesh)
            .and_then(|s| s.clips.get(clip_idx))
            .and_then(|c| c.events.len().checked_sub(1));
    }
}

/// Строка события: поля с записью в undo (слияние по контролу внутри строки).
#[allow(clippy::too_many_arguments)]
fn events_row(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    mesh: graphon_render::mesh::MeshId,
    clip_idx: usize,
    ei: usize,
    ev: &graphon_render::anim::AnimEvent,
) {
    let mut name = ev.name.clone();
    let mut t = ev.t;
    let mut t_end = ev.t_end;
    let mut custom = ev.custom.clone();
    let mut changed: Option<u64> = None;
    ui.horizontal(|ui| {
        ui.label(format!("{ei}."));
        if ui
            .add(egui::TextEdit::singleline(&mut name).desired_width(70.0))
            .changed()
        {
            changed = Some(0);
        }
        if ui
            .add(egui::DragValue::new(&mut t).speed(0.05).prefix("t "))
            .changed()
        {
            changed = Some(1);
        }
        if ui
            .add(egui::DragValue::new(&mut t_end).speed(0.05).prefix("…"))
            .changed()
        {
            changed = Some(2);
        }
        if ui
            .add(egui::TextEdit::singleline(&mut custom).desired_width(90.0))
            .changed()
        {
            changed = Some(3);
        }
        if ui.button("✕").on_hover_text("Удалить событие").clicked() {
            let gesture = session.anim_editor.fresh_gesture();
            edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
                c.events.remove(ei);
            });
            if session.anim_editor.sel_event == Some(ei) {
                session.anim_editor.sel_event = None;
            }
            return;
        }
    });
    if let Some(field) = changed {
        let control = 0xC00_0000u64 ^ (clip_idx as u64) << 16 ^ (ei as u64) << 2 ^ field;
        let gesture = session.anim_editor.gesture_for(control);
        edit_clip(session, world, obj, mesh, clip_idx, gesture, |c| {
            if let Some(slot) = c.events.get_mut(ei) {
                slot.name = name;
                slot.t = t;
                slot.t_end = t_end.max(t);
                slot.custom = custom;
            }
        });
    }
}

/// ── Плейбек-секции (перенос из windows.rs без изменения логики):
/// секции-монтажи, бленд-спейсы, слои, журнал событий ─────────────────────
#[allow(clippy::too_many_arguments)]
fn playback_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    obj: usize,
    _mesh: graphon_render::mesh::MeshId,
    clips_info: &[(String, f32)],
    bones_info: &[String],
    sections_info: &[(String, String, (f32, f32), String)],
    spaces_info: &[(String, bool, Vec<String>, Vec<[f32; 2]>, Vec<(f32, f32)>)],
) {
    if !sections_info.is_empty() {
        ui.separator();
        ui.label(egui::RichText::new("Секции (монтаж)").strong());
        for (si, (name, clip_name, window, next_name)) in sections_info.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.monospace(format!(
                    "{name}: «{clip_name}» [{:.2}..{:.2}] с → {next_name}",
                    window.0, window.1
                ));
                if ui.button("▶").on_hover_text("Играть (с фейдом)").clicked() {
                    world.play_section(obj, si, session.anim_fade);
                }
                if ui
                    .button("⤳")
                    .on_hover_text("Жёсткий прыжок (JumpToSection)")
                    .clicked()
                {
                    world.jump_to_section(obj, si);
                }
            });
        }
    }
    if !spaces_info.is_empty() {
        ui.separator();
        ui.label(egui::RichText::new("Бленд-спейсы").strong());
        let snap = world.spaces_snapshot(obj);
        for (si, (name, auto, clip_names, values, ranges)) in spaces_info.iter().enumerate() {
            ui.collapsing(
                format!("{name}{}", if *auto { " · авто-speed" } else { "" }),
                |ui| {
                    let (params, auto_speed, playing) =
                        snap.clone().unwrap_or(([0.0; 2], 0.0, Vec::new()));
                    if *auto {
                        ui.monospace(format!("ось 0 = скорость: {auto_speed:.1}"));
                    } else {
                        let mut v = params[0];
                        let (mn, mx) = ranges.first().copied().unwrap_or((0.0, 1.0));
                        if ui
                            .add(egui::Slider::new(&mut v, mn..=mx).text("ось 0"))
                            .changed()
                        {
                            world.set_anim_param(obj, 0, v);
                        }
                    }
                    if ranges.len() > 1 {
                        let mut v = params[1];
                        let (mn, mx) = ranges[1];
                        if ui
                            .add(egui::Slider::new(&mut v, mn..=mx).text("ось 1"))
                            .changed()
                        {
                            world.set_anim_param(obj, 1, v);
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button("▶").on_hover_text("Играть спейс").clicked() {
                            world.play_blend_space(obj, si, 0, session.anim_fade);
                        }
                        if ui.button("■").on_hover_text("Погасить спейс").clicked() {
                            world.stop_blend_space(obj, si, session.anim_fade);
                        }
                    });
                    // Скаттер: нормируем точки в квадрат, сэмплы — круги
                    // (радиус по весу играющего спейса), текущая точка — крест.
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(140.0, 110.0), egui::Sense::hover());
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(26));
                    let norm = |p: [f32; 2]| -> egui::Pos2 {
                        let (a0, a1) = (
                            ranges.first().copied().unwrap_or((0.0, 1.0)),
                            ranges.get(1).copied().unwrap_or((0.0, 0.0)),
                        );
                        let nx = if a0.1 > a0.0 {
                            (p[0] - a0.0) / (a0.1 - a0.0)
                        } else {
                            0.0
                        };
                        let ny = if a1.1 > a1.0 {
                            (p[1] - a1.0) / (a1.1 - a1.0)
                        } else {
                            0.5
                        };
                        egui::pos2(
                            rect.left() + 8.0 + nx * (rect.width() - 16.0),
                            rect.bottom() - 8.0 - ny * (rect.height() - 16.0),
                        )
                    };
                    let weights = playing
                        .iter()
                        .find(|(s, _, _)| *s == si)
                        .map(|(_, _, w)| w.clone());
                    for (i, p) in values.iter().enumerate() {
                        let at = norm(*p);
                        let w = weights
                            .as_ref()
                            .and_then(|w| w.get(i))
                            .copied()
                            .unwrap_or(0.0);
                        let r = 3.0 + w * 4.0;
                        let color = if w > 1e-3 {
                            crate::theme::ACCENT
                        } else {
                            egui::Color32::from_gray(150)
                        };
                        painter.circle_filled(at, r, color);
                        if let Some(cname) = clip_names.get(i) {
                            painter.text(
                                at + egui::vec2(0.0, -r - 3.0),
                                egui::Align2::CENTER_BOTTOM,
                                cname,
                                egui::FontId::proportional(9.0),
                                egui::Color32::from_gray(180),
                            );
                        }
                    }
                    let cur = norm([params[0], if *auto { auto_speed } else { params[1] }]);
                    let stroke = egui::Stroke::new(1.5, crate::theme::HIGHLIGHT);
                    painter.line_segment(
                        [cur - egui::vec2(6.0, 0.0), cur + egui::vec2(6.0, 0.0)],
                        stroke,
                    );
                    painter.line_segment(
                        [cur - egui::vec2(0.0, 6.0), cur + egui::vec2(0.0, 6.0)],
                        stroke,
                    );
                },
            );
        }
    }
    // ── Слои (этап 31d): вес/режим/очередь на слой, старт клипа на слое ──
    // Правки слоёв здесь — авторские (этап 4 UI GesAnim): каждая метит
    // сцену touch() (паритет play_nla/stop_nla, world/nla.rs) — иначе
    // Ctrl+S не выгрузит снапшот стартовых слоёв. Рантайм-скраббинг
    // (секции/спейсы/■) намеренно не метит: «Ctrl+S = текущий плейбек»
    // — фича, а не грязь.
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Слои").strong());
        let count = world.anim_layers(obj).map(|l| l.len()).unwrap_or(0);
        if count < graphon_render::anim::MAX_ANIM_LAYERS
            && ui
                .button("＋ слой")
                .on_hover_text("Новый слой сверху (вес 1, перезапись)")
                .clicked()
        {
            world.touch();
            world.add_anim_layer(obj, graphon_render::anim::LayerMode::Overwrite);
        }
    });
    let layer_count = world.anim_layers(obj).map(|l| l.len()).unwrap_or(0);
    for li in 0..layer_count {
        let snapshot = world.anim_layers(obj).and_then(|ls| ls.get(li)).map(|l| {
            (
                l.weight,
                l.mode,
                l.start_bone.clone(),
                l.controller
                    .active_clips()
                    .iter()
                    .map(|c| (c.clip, c.weight, c.time, c.speed, c.looping))
                    .collect::<Vec<_>>(),
            )
        });
        let Some((weight, mode, bone, active)) = snapshot else {
            break;
        };
        use graphon_render::anim::LayerMode;
        let mode_label = |m: LayerMode| match m {
            LayerMode::Overwrite => "перезапись",
            LayerMode::Additive => "аддитив",
        };
        // default_open: слой — основная поверхность авторинга стартовых
        // слоёв (GesAnim); закрытый по умолчанию прятал бы пикер клипов
        // и кость от стража видимости.
        egui::CollapsingHeader::new(format!("Слой {li} — {:.2}, {}", weight, mode_label(mode)))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Пикер кости (этап 2 UI GesAnim): комбо вместо свободного
                    // TextEdit — опечатка молча гасила анимацию слоя (кость не
                    // резолвится, evaluate слоя даёт None). 0 — «всё покрытие»,
                    // i+1 — кость i; неизвестное имя комбо не затирает —
                    // сброс кнопкой «очистить» в строке валидации ниже.
                    let current_pick = bone
                        .as_ref()
                        .and_then(|b| bones_info.iter().position(|n| n == b))
                        .map(|p| p + 1)
                        .unwrap_or(0);
                    let mut pick = current_pick;
                    egui::ComboBox::from_id_salt(("layer_bone", obj, li))
                        .selected_text(if pick == 0 {
                            "— всё покрытие каналов".to_owned()
                        } else {
                            bones_info[pick - 1].clone()
                        })
                        .width(130.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut pick, 0usize, "— всё покрытие каналов");
                            for (bi, n) in bones_info.iter().enumerate() {
                                ui.selectable_value(&mut pick, bi + 1, n);
                            }
                        });
                    if pick != current_pick {
                        world.touch();
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            l.start_bone = (pick > 0).then(|| bones_info[pick - 1].clone());
                        }
                    }
                    let mut w = weight;
                    if ui
                        .add(egui::Slider::new(&mut w, 0.0..=1.0).text("вес"))
                        .changed()
                    {
                        world.touch();
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            l.weight = w;
                        }
                    }
                    let mut m = mode;
                    let mut mode_picked = false;
                    egui::ComboBox::from_id_salt(("anim_mode", li))
                        .selected_text(mode_label(m))
                        .width(96.0)
                        .show_ui(ui, |ui| {
                            mode_picked |= ui
                                .selectable_value(&mut m, LayerMode::Overwrite, "перезапись")
                                .changed();
                            mode_picked |= ui
                                .selectable_value(&mut m, LayerMode::Additive, "аддитив")
                                .changed();
                        });
                    if mode_picked {
                        world.touch();
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            l.mode = m;
                        }
                    }
                    if li > 0 && ui.button("✕").on_hover_text("Удалить слой").clicked()
                    {
                        world.touch();
                        world.remove_anim_layer(obj, li);
                    }
                });
                // Валидация (этап 2): кости нет в скелете — слой гаснет
                // (start_bone не резолвится). Показываем явно, сброс —
                // кнопкой, а не молчаливой перезаписью комбо.
                if let Some(b) = &bone {
                    if !bones_info.iter().any(|n| n == b) {
                        ui.horizontal(|ui| {
                            ui.colored_label(
                                crate::theme::STATUS_ERROR,
                                format!("⚠ кости «{b}» нет в скелете — слой гаснет"),
                            );
                            if ui.small_button("очистить").clicked() {
                                world.touch();
                                if let Some(l) = world.anim_layer_mut(obj, li) {
                                    l.start_bone = None;
                                }
                            }
                        });
                    }
                }
                if active.is_empty() {
                    ui.label("— пусто");
                }
                for (clip, weight, time, speed, looping) in active {
                    ui.horizontal(|ui| {
                        let name = clips_info.get(clip).map(|(n, _)| n.as_str()).unwrap_or("?");
                        ui.monospace(format!("{name}: вес {weight:.2}, t {time:.2} с"));
                        // Зациклить (этап 3 UI GesAnim): round-trip через
                        // animation_snapshot несёт looping — терять нечего.
                        let mut lp = looping;
                        if ui.checkbox(&mut lp, "зациклить").changed() {
                            world.touch();
                            if let Some(l) = world.anim_layer_mut(obj, li) {
                                l.controller.set_looping(clip, lp);
                            }
                        }
                        let mut s = speed;
                        if ui
                            .add(egui::Slider::new(&mut s, 0.0..=3.0).text("скорость"))
                            .changed()
                        {
                            world.touch();
                            if let Some(l) = world.anim_layer_mut(obj, li) {
                                l.controller.set_speed(clip, s);
                            }
                        }
                        if ui
                            .button("■")
                            .on_hover_text("Погасить на этом слое")
                            .clicked()
                        {
                            if let Some(l) = world.anim_layer_mut(obj, li) {
                                l.controller.stop(clip, session.anim_fade);
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("играть:");
                    // Пикер клипа по имени (UI GesAnim, этап 1): вместо
                    // DragValue-индекса — комбо skin.clips. Выбор держим в
                    // temp-data egui; id — от (объект, слой), не от точки в
                    // дереве ui, чтобы сгиб коллапса (заголовок с весом)
                    // сбрасывал только попап, не выбор.
                    let pick_id = egui::Id::new(("layer_clip_pick", obj, li));
                    let mut pick = ui
                        .ctx()
                        .data_mut(|d| d.get_temp::<usize>(pick_id))
                        .unwrap_or(0);
                    if pick >= clips_info.len() {
                        pick = 0;
                    }
                    let clip_label = |n: &str, d: f32| format!("{n} ({d:.1} с)");
                    let selected = clips_info
                        .get(pick)
                        .map(|(n, d)| clip_label(n, *d))
                        .unwrap_or_else(|| "— нет клипов —".into());
                    egui::ComboBox::from_id_salt(("layer_clip", obj, li))
                        .selected_text(selected)
                        .width(140.0)
                        .show_ui(ui, |ui| {
                            for (ci, (n, d)) in clips_info.iter().enumerate() {
                                ui.selectable_value(&mut pick, ci, clip_label(n, *d));
                            }
                        });
                    ui.ctx().data_mut(|d| d.insert_temp(pick_id, pick));
                    if ui
                        .button("▶")
                        .on_hover_text("Играть на этом слое")
                        .clicked()
                        && !clips_info.is_empty()
                    {
                        world.touch();
                        world.play_clip_on(obj, li, pick, session.anim_fade);
                    }
                });
            });
    }

    // ── Журнал сработавших (последние 8) ──
    ui.separator();
    ui.label(egui::RichText::new("Журнал событий").strong());
    let journal: Vec<String> = world
        .anim_event_log
        .iter()
        .take(8)
        .map(|(t, e)| format!("[{t:.2} с] слой {}: {}", e.layer, e.event.name))
        .collect();
    if journal.is_empty() {
        ui.label("— пусто");
    }
    for line in journal {
        ui.monospace(line);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Мини-Манекин (по образцу world::anim::tests): двухджойнтный скин с
    /// клипами, привязанный к первому инстансу демо-сцены.
    fn mannequin() -> (World, usize) {
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let mk_clip = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            duration: 1.0,
            channels: vec![],
            events: vec![graphon_render::anim::AnimEvent {
                name: "шаг".into(),
                t: 0.25,
                t_end: 0.3,
                custom: String::new(),
            }],
            root_motion: false,
            curves: vec![graphon_render::anim::AnimCurve {
                name: "хитбокс".into(),
                times: vec![0.0, 1.0],
                values: vec![0.0, 1.0],
            }],
            sync_group: None,
        };
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![mk_clip("Run"), mk_clip("Idle")]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: vec![Vec::new(), Vec::new()],
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        (world, 0)
    }

    /// Страж видимости (egui-layout-guard): док-панель и плавающее окно
    /// показывают весь контент — таймлайн, клипы, ключи, кривые, события,
    /// слои, журнал. Опорные подписи — снизу предполагаемого сгиба;
    /// «Run (1.0 с)» — пикер клипа в открытом по умолчанию слое.
    #[test]
    fn anim_panel_visible_headless() {
        let (mut world, _) = mannequin();
        // Играющий клип на слое 0: без него строка активного клипа
        // (скорость, чекбокс «зациклить») не рисуется — слой пуст.
        world.animators[0].controller.play_on(0, 0, 0.0);
        // Этап E: машина назначена — секция отладки рисуется (текущая
        // запись + параметры + стек).
        let mut machine = crate::anim_machine::MachineAsset::new_empty();
        machine.params.push(crate::anim_machine::MachineParam {
            name: "speed".into(),
            value: crate::anim_machine::MachineParamValue::F32(0.0),
        });
        world.machines.insert(777, machine);
        world.animators[0].machine = Some(crate::world::MachinePlayback::new(777));
        world.animators[0].machine.as_mut().unwrap().current = Some("Run".into());
        // Второй скин-объект — новая сворачиваемая секция Retargeting
        // обязана оставаться видимой в floating и dock.
        let source_skin = world
            .meshes
            .skin_of(world.animators[0].mesh)
            .unwrap()
            .clone();
        let source_mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "source-rig".into(),
            graphon_render::mesh::cube(),
            source_skin,
        );
        let mut source_actor = world.instances[0].clone();
        source_actor.id = crate::scene::new_scene_id();
        source_actor.instance.mesh = source_mesh;
        let new_idx = world.instances.len();
        world.insert_entity(
            crate::world::EntitySlot::Object(new_idx),
            crate::world::EntityValue::Object(source_actor),
        );
        let mut session = crate::editor::test_session();
        session.anim_open = true;
        session.anim_events_clip = Some(0);
        let ctx = egui::Context::default();
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::editor::windows::anim_docked_ui(ui, world, session);
                    crate::editor::windows::anim_float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Плавающее окно: первый прогон — sizing-пасс; проверяем второй.
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        session.anim_docked = true;
        let _ = run(&mut session, &mut world);
        let docked = run(&mut session, &mut world);
        for needle in [
            "Таймлайн: Run",
            "Retargeting · перенос клипов",
            "Skeleton Editor · кости и поза",
            "Клипы",
            "Ключи каналов",
            "Кривые параметров",
            "События клипа",
            "Журнал событий",
            "Машина (.geam)",
            "текущая запись:",
            "Run (1.0 с)",
            "— всё покрытие каналов",
            "зациклить",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропало из кадра"
            );
            assert!(
                docked.iter().any(|t| t.contains(needle)),
                "док-панель: «{needle}» пропало из кадра"
            );
        }
    }

    #[test]
    fn skeleton_lod_visible_and_undoable_in_dock_and_window() {
        for docked in [true, false] {
            for size in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
                let (mut world, _) = mannequin();
                let mut session = crate::editor::test_session();
                session.anim_open = true;
                session.anim_docked = docked;
                session.anim_editor.selected_bone = Some(1);
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|style| style.animation_time = 0.0);
                let mut draw = |events| {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                        events,
                        ..Default::default()
                    };
                    let mut frame = ctx.run_ui(raw, |root| {
                        egui::CentralPanel::default().show(root, |ui| {
                            crate::editor::windows::anim_docked_ui(ui, &mut world, &mut session);
                            crate::editor::windows::anim_float_ui(ui, &mut world, &mut session);
                        });
                    });
                    frame.textures_delta.clear();
                    frame
                };
                let mut click = |needle: &str| {
                    draw(vec![]);
                    draw(vec![]);
                    let frame = draw(vec![]);
                    let pos = frame
                        .shapes
                        .iter()
                        .find_map(|c| match &c.shape {
                            egui::epaint::Shape::Text(t) if t.galley.job.text.contains(needle) => {
                                let center = t.pos + t.galley.size() * 0.5;
                                c.clip_rect.contains(center).then_some(center)
                            }
                            _ => None,
                        })
                        .unwrap_or_else(|| {
                            panic!("«{needle}» вне кадра, docked={docked}, size={size:?}")
                        });
                    draw(vec![egui::Event::PointerMoved(pos)]);
                    for pressed in [true, false] {
                        draw(vec![
                            egui::Event::PointerMoved(pos),
                            egui::Event::PointerButton {
                                pos,
                                button: egui::PointerButton::Primary,
                                pressed,
                                modifiers: Default::default(),
                            },
                        ]);
                    }
                };
                click("Skeleton Editor · кости и поза");
                click("С LOD2");
                draw(vec![]);
                let frame = draw(vec![]);
                let summary_visible = frame.shapes.iter().any(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => {
                        t.galley.job.text.contains("LOD2 1 от")
                            && c.clip_rect.contains(t.pos + t.galley.size() * 0.5)
                    }
                    _ => false,
                });
                assert!(summary_visible, "docked={docked}, size={size:?}");
                session.undo(&mut world);
                assert!(world.animators[0].controller.skeleton_lod().is_empty());
                session.redo(&mut world);
                assert_eq!(
                    world.animators[0].controller.skeleton_lod()["кончик"],
                    graphon_render::anim::BranchLod::Lod2
                );
            }
        }
    }

    /// Длинный список клипов ограничен по высоте и прокручивается колесом;
    /// нижние секции остаются в кадре и в доке, и в плавающем окне.
    #[test]
    fn clip_list_scrolls_headless_both_variants() {
        for docked in [true, false] {
            let (mut world, obj) = mannequin();
            let mesh = world.animators[0].mesh;
            let template = world.meshes.skin_of(mesh).unwrap().clips[0].clone();
            for i in 0..24 {
                let mut clip = template.clone();
                clip.name = format!("Clip {i:02}");
                world
                    .insert_clip(obj, clip, Vec::new())
                    .expect("клип добавлен");
            }
            let mut session = crate::editor::test_session();
            session.anim_open = true;
            session.anim_docked = docked;
            session.anim_events_clip = Some(0);
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let run = |session: &mut EditorSession,
                       world: &mut World,
                       events: Vec<egui::Event>|
             -> egui::FullOutput {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1600.0, 900.0),
                    )),
                    events,
                    ..Default::default()
                };
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            crate::editor::windows::anim_docked_ui(ui, world, session);
                        } else {
                            crate::editor::windows::anim_float_ui(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full
            };
            let visible = |full: &egui::FullOutput, needle: &str| {
                full.shapes.iter().any(|c| match &c.shape {
                    egui::epaint::Shape::Text(text) if text.galley.job.text.contains(needle) => {
                        egui::Rect::from_min_size(text.pos, text.galley.size())
                            .intersects(c.clip_rect)
                    }
                    _ => false,
                })
            };
            let mut full = run(&mut session, &mut world, Vec::new());
            for _ in 0..4 {
                full = run(&mut session, &mut world, Vec::new());
            }
            assert!(
                !visible(&full, "Clip 23"),
                "последний клип виден до прокрутки, docked={docked}"
            );
            assert!(
                visible(&full, "Ключи каналов"),
                "список оттолкнул нижнюю секцию, docked={docked}"
            );
            let pointer = full
                .shapes
                .iter()
                .find_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(text)
                        if text.galley.job.text.contains("Run (1.00 с)") =>
                    {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("первый клип виден до прокрутки");
            full = run(
                &mut session,
                &mut world,
                vec![egui::Event::PointerMoved(pointer)],
            );
            full = run(
                &mut session,
                &mut world,
                vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -1000.0),
                    modifiers: egui::Modifiers::default(),
                    phase: egui::TouchPhase::Move,
                }],
            );
            for _ in 0..8 {
                full = run(&mut session, &mut world, Vec::new());
            }
            assert!(
                visible(&full, "Clip 23"),
                "колесо не сделало последний клип видимым, docked={docked}"
            );
        }
    }

    /// Неизвестная start_bone слоя: панель показывает красное предупреждение
    /// (этап 2 UI GesAnim) — без него опечатка в имени гасила слой молча.
    #[test]
    fn layer_unknown_bone_warns_in_panel() {
        let (mut world, _) = mannequin();
        world.animators[0]
            .controller
            .layer_mut(0)
            .unwrap()
            .start_bone = Some("несуществует".into());
        let mut session = crate::editor::test_session();
        session.anim_open = true;
        session.anim_docked = true;
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::editor::windows::anim_docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let _ = run(&mut world, &mut session);
        let texts = run(&mut world, &mut session);
        assert!(
            texts
                .iter()
                .any(|t| t.contains("нет в скелете — слой гаснет")),
            "предупреждение о неизвестной кости не показано: {texts:?}"
        );
    }

    /// Looping слоя живёт в снапшоте стартовых слоёв (этап 3 UI GesAnim):
    /// set_looping → animation_snapshot несёт looping=true — иначе чекбокс
    /// терялся бы при Ctrl+S.
    #[test]
    fn layer_looping_roundtrips_through_snapshot() {
        let (mut world, obj) = mannequin();
        world.animators[0].controller.play_on(0, 0, 0.0);
        world.animators[0]
            .controller
            .layer_mut(0)
            .unwrap()
            .controller
            .set_looping(0, true);
        let snap = world.animation_snapshot(obj).expect("слой играет");
        assert_eq!(snap.layers.len(), 1);
        assert_eq!(snap.layers[0].clip, "Run");
        assert!(snap.layers[0].looping);
    }
}
