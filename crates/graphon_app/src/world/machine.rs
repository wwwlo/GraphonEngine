//! Библиотека анимационных машин .geam в мире: ленивая загрузка по uid
//! (по образцу NLA, world/nla.rs) — назначение аниматору (поле сцены
//! `animation_machine`) и ноды «Машина: играть/остановить» догружают
//! ассет при первом обращении; повторный вызов перечитывает файл (сейв
//! окна, вотчер).
//!
//! Семантика перехода: цель входит в слой корневой машины по своей кривой
//! fade_in, остальные активные источники гаснут по своим кривым fade_out.
//! Условия, exit-time, Any State и auto-next используют тот же план, что и
//! ручной вызов. Вложенные `.geam` образуют рекурсивный playback с отдельными
//! current/params/книжками, но разделяют слой и маску корня. Прерывание
//! кроссфейда начинается от текущих весов и не сбрасывает время цели.
//! Клип без записи гаснет дефолтом FOREIGN_FADE_OUT_SEC. Методы двухфазные:
//! план собирается по &self, затем применяется по &mut.

use graphon_render::anim::BlendCurve;

use super::graph_rel_key;
use super::{MachinePlayback, World};

/// Фейд одного источника стека (клип или спейс) — элемент плана перехода.
pub(crate) enum MachineFade {
    Clip(usize, f32, BlendCurve),
    Space(usize, f32, BlendCurve),
}

/// Один кадр состояния в цепочке вложенных машин (Этап H).
struct MachineStateStep {
    asset: Option<u64>,
    entry: String,
}

/// Полный план перехода: конечный источник, его запись и состояния от
/// текущего runtime-узла до листа вложенности.
struct MachinePlan {
    source: super::AnimSource,
    entry: crate::anim_machine::MachineEntry,
    layer: usize,
    fades: Vec<MachineFade>,
    states: Vec<MachineStateStep>,
}

/// Заявка автоматического перехода конкретного runtime-узла.
pub(crate) struct MachineTransitionRequest {
    pub(crate) instance: usize,
    /// Путь asset uid от корня до узла, чей переход сработал.
    pub(crate) path: Vec<u64>,
    pub(crate) to: String,
    pub(crate) transition: usize,
}

pub(crate) struct MachineEnded {
    pub(crate) instance: usize,
    pub(crate) entry: String,
    pub(crate) clip: usize,
    pub(crate) next: Option<String>,
    pub(crate) path: Vec<u64>,
}

/// Первая запись машины, чей источник — данный бленд-спейс
/// (Этап F4, общий резолв «спейс → запись»).
fn entry_for_space<'a>(
    asset: &'a crate::anim_machine::MachineAsset,
    skin: &graphon_render::mesh::SkinAsset,
    space: usize,
) -> Option<&'a crate::anim_machine::MachineEntry> {
    asset.entries.iter().find(|e| {
        super::skin_source_resolved(skin, &e.clip) == Some(super::AnimSource::Space(space))
    })
}

/// Активный лист вложенности (Этап H). События, маркеры, auto-next и оси
/// спейсов принадлежат именно ему; родительские записи-контейнеры клипов не
/// имеют.
pub(crate) fn machine_leaf(pb: &MachinePlayback) -> &MachinePlayback {
    let mut cur = pb;
    while let Some(child) = pb_child(cur) {
        cur = child;
    }
    cur
}

fn pb_child(pb: &MachinePlayback) -> Option<&MachinePlayback> {
    pb.child.as_deref()
}

fn machine_leaf_mut(pb: &mut MachinePlayback) -> &mut MachinePlayback {
    let mut cur = pb;
    loop {
        if cur.child.is_none() {
            return cur;
        }
        cur = cur.child.as_deref_mut().unwrap();
    }
}

/// Имя состояния события: `parent/child/leaf`; у невложенной машины это
/// прежнее простое имя записи.
fn machine_entry_path(pb: &MachinePlayback) -> String {
    let mut names = Vec::new();
    let mut cur = Some(pb);
    while let Some(node) = cur {
        if let Some(current) = &node.current {
            names.push(current.as_str());
        }
        cur = pb_child(node);
    }
    names.join("/")
}

fn machine_asset_path(pb: &MachinePlayback) -> Vec<u64> {
    let mut path = Vec::new();
    let mut cur = Some(pb);
    while let Some(node) = cur {
        path.push(node.asset);
        cur = pb_child(node);
    }
    path
}

fn machine_current_for_asset(pb: &MachinePlayback, uid: Option<u64>) -> Option<&str> {
    if uid.is_none_or(|uid| uid == pb.asset) {
        return pb.current.as_deref();
    }
    pb.child
        .as_deref()
        .and_then(|child| machine_current_for_asset(child, uid))
}

/// Runtime-узел по пути uid после корня.
fn machine_playback_at_mut<'a>(
    root: &'a mut MachinePlayback,
    path: &[u64],
) -> Option<&'a mut MachinePlayback> {
    let mut cur = root;
    for uid in path {
        cur = cur.child.as_deref_mut().filter(|pb| pb.asset == *uid)?;
    }
    Some(cur)
}

/// Детект «запись доиграла» (Этап B) для ОДНОГО аниматора — свободная
/// функция с раздобленными полями: вызывается из цикла `&mut
/// self.animators` в World::update, где `&self` целиком недоступен.
/// Свежие времена контроллера (тик только что отработал). Возвращает
/// (индекс инстанса, имя записи, клип, next): next — None у записей без
/// перехода и у самоперехода (play_full не ресетит время клипа в стеке —
/// переход на себя спамил бы каждый кадр; событие в таком случае всё
/// равно шлётся — повторный запуск даёт граф). Спейс-записи (Этап D,
/// loop-only) конца не имеют — в детекте не участвуют. Детект идёт по
/// слою машины (`asset.layer`, 0 = база — прежнее поведение).
pub(crate) fn machine_ended_clips(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animator: &super::Animator,
) -> Vec<MachineEnded> {
    let mut out = Vec::new();
    let Some(root) = &animator.machine else {
        return out;
    };
    let Some(root_asset) = machines.get(&root.asset) else {
        return out;
    };
    let pb = machine_leaf(root);
    let Some(asset) = machines.get(&pb.asset) else {
        return out;
    };
    let Some(skin) = meshes.skin_of(animator.mesh) else {
        return out;
    };
    let Some(layer) = animator.controller.layers().get(root_asset.layer as usize) else {
        return out;
    };
    let Some(current) = pb.current.as_deref() else {
        return out;
    };
    let Some(entry) = asset.entry(current) else {
        return out;
    };
    let Some(super::AnimSource::Clip(clip_idx)) = super::skin_source_resolved(skin, &entry.clip)
    else {
        return out;
    };
    let Some(a) = layer
        .controller
        .active_clips()
        .iter()
        .find(|a| a.clip == clip_idx)
    else {
        return out;
    };
    if a.looping || pb.auto_fired.contains(&a.clip) {
        return out;
    }
    let Some(clip) = skin.clips.get(a.clip) else {
        return out;
    };
    if clip.duration <= 0.0 || a.time < clip.duration - 1e-4 {
        return out;
    }
    let next = entry.next.clone().filter(|n| {
        let same_clip = *n == entry.name
            || asset.entry(n).is_some_and(|ne| {
                super::skin_source_resolved(skin, &ne.clip) == Some(super::AnimSource::Clip(a.clip))
            });
        !same_clip
    });
    out.push(MachineEnded {
        instance: animator.instance,
        entry: machine_entry_path(root),
        clip: a.clip,
        next,
        path: machine_asset_path(root),
    });
    out
}

/// Пересечение маркера границей кадра (той же семантикой, что
/// `event_fired` рендера, root_motion.rs: луп — с учётом wrap; t=0
/// стреляет на первом кадре). Локальная копия: рендерная pub(crate) за
/// крейт не видна.
fn marker_crossed(prev: f32, new: f32, t: f32, looping: bool) -> bool {
    if looping && new < prev {
        t > prev || t <= new
    } else {
        let entered = t > prev || (t == prev && prev <= 1e-6);
        entered && t <= new
    }
}

/// Детект маркеров записей (Этап E) для ОДНОГО аниматора — свободная
/// функция по образцу machine_ended_clips (цикл `&mut self.animators`).
/// Маркер стреляет по пересечению времени клипа границей кадра; у лупа —
/// каждый круг. Первый кадр видения клипа берёт prev=0: маркеры в
/// (0, t] на входе стреляют сразу (отличие от клип-событий на
/// sync-снепе — те молчат, см. `synced` рендера; маркеров в записи
/// немного, разовый всплеск на входе gameplay-допустим). Книжка seen
/// чистится до активных клипов слоя: выпавший клип на повторном входе
/// снова «первый кадр». Спейс-записи пропускаются (таймлайна записи
/// нет — как в machine_ended_clips). Возвращает (инстанс, запись, маркер).
pub(crate) fn machine_marker_hits(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animator: &mut super::Animator,
) -> Vec<(usize, String, String)> {
    let entry_path = animator
        .machine
        .as_ref()
        .map(machine_entry_path)
        .unwrap_or_default();
    let snaps: Vec<(usize, f32, bool, Vec<(String, f32)>)> = {
        let Some(root) = &animator.machine else {
            return Vec::new();
        };
        let Some(root_asset) = machines.get(&root.asset) else {
            return Vec::new();
        };
        let pb = machine_leaf(root);
        let Some(asset) = machines.get(&pb.asset) else {
            return Vec::new();
        };
        let Some(skin) = meshes.skin_of(animator.mesh) else {
            return Vec::new();
        };
        let Some(layer) = animator.controller.layers().get(root_asset.layer as usize) else {
            return Vec::new();
        };
        let Some(entry) = pb.current.as_deref().and_then(|name| asset.entry(name)) else {
            return Vec::new();
        };
        if entry.markers.is_empty() {
            if let Some(root) = animator.machine.as_mut() {
                machine_leaf_mut(root).marker_seen.clear();
            }
            return Vec::new();
        }
        let Some(super::AnimSource::Clip(clip_idx)) =
            super::skin_source_resolved(skin, &entry.clip)
        else {
            if let Some(root) = animator.machine.as_mut() {
                machine_leaf_mut(root).marker_seen.clear();
            }
            return Vec::new();
        };
        layer
            .controller
            .active_clips()
            .iter()
            .filter(|a| a.clip == clip_idx)
            .map(|a| {
                (
                    a.clip,
                    a.time,
                    a.looping,
                    entry
                        .markers
                        .iter()
                        .map(|m| (m.name.clone(), m.at))
                        .collect(),
                )
            })
            .collect()
    };
    let mut out = Vec::new();
    let inst = animator.instance;
    let Some(root) = animator.machine.as_mut() else {
        return out;
    };
    let pb = machine_leaf_mut(root);
    pb.marker_seen
        .retain(|clip, _| snaps.iter().any(|s| s.0 == *clip));
    for (clip, time, looping, markers) in snaps {
        let prev = pb.marker_seen.get(&clip).copied().unwrap_or(0.0);
        for (name, at) in markers {
            if marker_crossed(prev, time, at, looping) {
                out.push((inst, entry_path.clone(), name));
            }
        }
        pb.marker_seen.insert(clip, time);
    }
    out
}

/// Проекция параметров машины на оси бленд-спейсов записей (Этап F4,
/// locomotion): для каждого АКТИВНОГО спейса слоя машины, являющегося
/// источником записи, ось i заполняется машинным параметром с ИМЕНЕМ ОСИ
/// (f32; bool оси не двигает). Чужие спейсы слоя (запущенные не записью)
/// не трогаем — их оси задаёт нода «Параметр анимации». Ось 0 спейса с
/// auto_speed едет от скорости сущности — параметром не драйвится.
/// solve(p) клампит за края сэмплов сам — значение уходит как есть.
/// Применять ДО тика контроллера (solve в тике берёт свежие anim_params).
pub(crate) fn machine_sync_space_params(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animator: &mut super::Animator,
) {
    // Фаза чтения: (слот оси, значение) по активным спейсам-записям.
    let drives: Vec<(usize, f32)> = {
        let Some(root) = &animator.machine else {
            return;
        };
        let Some(root_asset) = machines.get(&root.asset) else {
            return;
        };
        let pb = machine_leaf(root);
        let Some(asset) = machines.get(&pb.asset) else {
            return;
        };
        let Some(skin) = meshes.skin_of(animator.mesh) else {
            return;
        };
        let Some(layer) = animator.controller.layers().get(root_asset.layer as usize) else {
            return;
        };
        let mut out = Vec::new();
        for s in layer.controller.active_spaces() {
            // Чужой спейс (не источник записи) — оси не наши.
            if entry_for_space(asset, skin, s.space).is_none() {
                continue;
            }
            let Some(space) = skin.blend_spaces.get(s.space) else {
                continue;
            };
            for (i, axis) in space.axes.iter().enumerate() {
                if i >= 2 {
                    break; // anim_params — два слота
                }
                if space.auto_speed && i == 0 {
                    continue; // ось 0 едет от auto_speed
                }
                if let Some(crate::anim_machine::MachineParamValue::F32(v)) =
                    pb.params.get(axis.name.trim())
                {
                    out.push((i, *v));
                }
            }
        }
        out
    };
    // Фаза записи: свежие значения — solve() тика возьмёт их сам.
    for (i, v) in drives {
        animator.controller.set_anim_param(i, v);
    }
}

/// Этап H: root-motion-флаг активного листа вложенной машины.
pub(crate) fn machine_root_motion_suppressed(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animator: &super::Animator,
    source_name: &str,
) -> bool {
    let Some(root) = &animator.machine else {
        return false;
    };
    let pb = machine_leaf(root);
    let Some(asset) = machines.get(&pb.asset) else {
        return false;
    };
    let Some(entry) = pb.current.as_deref().and_then(|name| asset.entry(name)) else {
        return false;
    };
    let Some(skin) = meshes.skin_of(animator.mesh) else {
        return false;
    };
    let same = match (
        super::skin_source_resolved(skin, &entry.clip),
        super::skin_source_resolved(skin, source_name),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => entry.clip == source_name,
    };
    same && !entry.root_motion
}

/// Этап E: имя записи машины для клип-события кадра — клип должен быть
/// источником записи и играть НАПРЯМУЮ в слое машины (события клипов
/// внутри активных спейсов не маршрутизируются: их клип не входит в
/// active_clips слоя — как у детектора конца). Свободная функция — тот
/// borrow-паттерн, что у machine_ended_clips.
pub(crate) fn machine_event_record(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animator: &super::Animator,
    fired: &graphon_render::anim::AnimEventFired,
) -> Option<String> {
    let root = animator.machine.as_ref()?;
    let root_asset = machines.get(&root.asset)?;
    if fired.layer != root_asset.layer as usize {
        return None;
    }
    let pb = machine_leaf(root);
    let asset = machines.get(&pb.asset)?;
    let skin = meshes.skin_of(animator.mesh)?;
    let layer = animator
        .controller
        .layers()
        .get(root_asset.layer as usize)?;
    let current = pb.current.as_deref()?;
    let entry = asset.entry(current)?;
    let source = super::skin_source_resolved(skin, &entry.clip)?;
    if source.clip_idx() != Some(fired.clip)
        || !layer
            .controller
            .active_clips()
            .iter()
            .any(|a| a.clip == fired.clip)
    {
        return None;
    }
    Some(machine_entry_path(root))
}

/// Часы текущего листа для перехода любого родительского уровня.
fn machine_clock(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    mesh: graphon_render::mesh::MeshId,
    controller: &graphon_render::anim::LayeredAnimator,
    layer_idx: usize,
    pb: &MachinePlayback,
    dt: f32,
    sync: &graphon_render::anim::SyncGroups,
) -> Option<(super::AnimSource, f32, f32, bool)> {
    let skin = meshes.skin_of(mesh)?;
    let layer = controller.layers().get(layer_idx)?;
    let leaf = machine_leaf(pb);
    let asset = machines.get(&leaf.asset)?;
    let entry = asset.entry(leaf.current.as_deref()?)?;
    match super::skin_source_resolved(skin, &entry.clip)? {
        super::AnimSource::Clip(clip_idx) => {
            let a = layer
                .controller
                .active_clips()
                .iter()
                .find(|a| a.clip == clip_idx)?;
            let clip = skin.clips.get(a.clip)?;
            let duration = clip.duration;
            if duration <= 0.0 {
                return None;
            }
            let advance = match (a.phase_source, clip.sync_group.as_deref()) {
                (graphon_render::anim::PhaseSource::Auto, Some(group)) => sync.rate(group) * dt,
                _ => a.speed * dt / duration,
            };
            let source = super::AnimSource::Clip(a.clip);
            let before = pb.exit_seen.get(&source).copied().unwrap_or(0.0);
            Some((source, before, a.time / duration, advance.abs() >= 1.0))
        }
        super::AnimSource::Space(space_idx) => {
            let s = layer
                .controller
                .active_spaces()
                .iter()
                .find(|s| s.space == space_idx)?;
            let space = skin.blend_spaces.get(s.space)?;
            let duration = space.duration(&skin.clips);
            if duration <= 0.0 {
                return None;
            }
            let advance = match (s.phase_source, space.sync_group.as_deref()) {
                (graphon_render::anim::PhaseSource::Auto, Some(group)) => sync.rate(group) * dt,
                _ => s.speed * dt / duration,
            };
            let source = super::AnimSource::Space(s.space);
            let before = pb.exit_seen.get(&source).copied().unwrap_or(0.0);
            Some((source, before, s.phase, advance.abs() >= 1.0))
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn visit_machine_transitions(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    mesh: graphon_render::mesh::MeshId,
    controller: &graphon_render::anim::LayeredAnimator,
    dt: f32,
    sync: &graphon_render::anim::SyncGroups,
    instance: usize,
    layer_idx: usize,
    pb: &mut MachinePlayback,
    path: &mut Vec<u64>,
    out: &mut Vec<MachineTransitionRequest>,
) {
    path.push(pb.asset);
    let observed = machine_clock(machines, meshes, mesh, controller, layer_idx, pb, dt, sync);
    if pb.last_transition.is_some() {
        let fully_entered = observed.is_some_and(|(source, _, _, _)| {
            let Some(layer) = controller.layers().get(layer_idx) else {
                return false;
            };
            match source {
                super::AnimSource::Clip(clip) => layer
                    .controller
                    .active_clips()
                    .iter()
                    .find(|a| a.clip == clip)
                    .is_some_and(|a| a.weight >= 1.0 - 1e-4),
                super::AnimSource::Space(space) => layer
                    .controller
                    .active_spaces()
                    .iter()
                    .find(|s| s.space == space)
                    .is_some_and(|s| s.weight >= 1.0 - 1e-4),
            }
        });
        if fully_entered {
            pb.last_transition = None;
        }
    }
    let hit = {
        let Some(cur) = pb.current.as_deref() else {
            path.pop();
            return;
        };
        let Some(asset) = machines.get(&pb.asset) else {
            path.pop();
            return;
        };
        let phase_crossed = |t: &crate::anim_machine::MachineTransition| {
            if !t.has_exit_time {
                return true;
            }
            let Some((_source, before, after, multi_cycle)) = observed else {
                return false;
            };
            let phase = t.exit_time.clamp(0.0, 1.0);
            phase <= 0.0
                || multi_cycle
                || after >= phase
                || (after < before && (phase > before || phase <= after))
        };
        let matches = |t: &crate::anim_machine::MachineTransition, any: bool| {
            (!t.conditions.is_empty() || t.has_exit_time)
                && t.to != cur
                && (if any { t.from == "*" } else { t.from == cur })
                && t.conditions.iter().all(|c| {
                    pb.params
                        .get(&c.param)
                        .is_some_and(|v| v.check(c.op, &c.value))
                })
                && phase_crossed(t)
        };
        asset
            .transitions
            .iter()
            .enumerate()
            .find(|(_, t)| matches(t, false))
            .or_else(|| {
                asset
                    .transitions
                    .iter()
                    .enumerate()
                    .find(|(_, t)| matches(t, true))
            })
            .map(|(i, t)| (i, t.to.clone()))
    };
    if let Some(layer) = controller.layers().get(layer_idx) {
        pb.exit_seen.retain(|source, _| match *source {
            super::AnimSource::Clip(clip) => layer
                .controller
                .active_clips()
                .iter()
                .any(|a| a.clip == clip),
            super::AnimSource::Space(space) => layer
                .controller
                .active_spaces()
                .iter()
                .any(|s| s.space == space),
        });
    }
    if let Some((source, _before, after, _multi_cycle)) = observed {
        pb.exit_seen.insert(source, after);
    }
    if let Some((transition, to)) = hit {
        out.push(MachineTransitionRequest {
            instance,
            path: path.clone(),
            to,
            transition,
        });
    } else if let Some(child) = pb.child.as_deref_mut() {
        visit_machine_transitions(
            machines, meshes, mesh, controller, dt, sync, instance, layer_idx, child, path, out,
        );
    }
    path.pop();
}

/// Условные и exit-time переходы графа состояний (D/F5/F6). Сначала
/// проверяется явное `from == current`, затем Any State (`from == "*"`).
/// Родительский переход прерывает вложенную машину; если родитель не
/// сработал, проверяется активный ребёнок.
pub(crate) fn machine_transition_requests(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    meshes: &graphon_render::mesh::MeshLibrary,
    animators: &mut [super::Animator],
    instances: &[super::WorldObject],
    dt: f32,
    sync: &graphon_render::anim::SyncGroups,
) -> Vec<MachineTransitionRequest> {
    let mut out = Vec::new();
    for animator in animators {
        if !instances.get(animator.instance).is_some_and(|o| o.enabled) {
            continue;
        }
        let Some(root) = animator.machine.as_mut() else {
            continue;
        };
        let Some(layer_idx) = machines.get(&root.asset).map(|a| a.layer as usize) else {
            continue;
        };
        visit_machine_transitions(
            machines,
            meshes,
            animator.mesh,
            &animator.controller,
            dt,
            sync,
            animator.instance,
            layer_idx,
            root,
            &mut Vec::new(),
            &mut out,
        );
    }
    out
}

fn set_machine_param_recursive(
    pb: &mut MachinePlayback,
    name: &str,
    value: crate::anim_machine::MachineParamValue,
) {
    pb.params.insert(name.to_string(), value);
    if let Some(child) = pb.child.as_deref_mut() {
        set_machine_param_recursive(child, name, value);
    }
}

fn apply_machine_states(
    pb: &mut MachinePlayback,
    states: &[MachineStateStep],
    source: super::AnimSource,
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    last_transition: Option<usize>,
) {
    let Some(step) = states.first() else {
        return;
    };
    if step.asset.is_some_and(|uid| uid != pb.asset) {
        return;
    }
    if pb.current.as_deref() != Some(step.entry.as_str()) {
        pb.previous = pb.current.clone();
        pb.current = Some(step.entry.clone());
    }
    if states.len() == 1 {
        pb.child = None;
        pb.exit_seen.remove(&source);
        if let Some(clip) = source.clip_idx() {
            pb.auto_fired.retain(|&c| c != clip);
        }
        pb.last_transition = last_transition;
        return;
    }
    pb.last_transition = last_transition;
    let Some(child_uid) = states[1].asset else {
        pb.child = None;
        return;
    };
    if pb
        .child
        .as_deref()
        .is_none_or(|child| child.asset != child_uid)
    {
        let mut child = MachinePlayback::new(child_uid);
        if let Some(asset) = machines.get(&child_uid) {
            for p in &asset.params {
                child.params.insert(p.name.clone(), p.value);
            }
        }
        pb.child = Some(Box::new(child));
    }
    if let Some(child) = pb.child.as_deref_mut() {
        apply_machine_states(child, &states[1..], source, machines, None);
    }
}

/// Дефолт выхода для клипа БЕЗ записи в машине (чужд машине контент
/// стека — например, запущенный нодой «Играть клип»): как fade-дефолт
/// ноды «Играть клип» (0.3 c) + штатная кривая кроссфейдов.
pub(crate) const FOREIGN_FADE_OUT_SEC: f32 = 0.3;

impl World {
    /// Загрузка .geam в мир: uid из sidecar .meta (ensure_uid) — стабильный
    /// между перезапусками; повторная загрузка того же пути обновляет ассет
    /// по тому же uid (сейв окна/реимпорт). Ошибка наружу, старый ассет
    /// под uid не затирается (битый файл не роняет аниматоры).
    pub fn load_machine_asset(&mut self, path: &str) -> Result<u64, String> {
        use crate::asset_ids::{ensure_uid, MetaKind};
        let resolved = crate::gltf::resolve_asset_path(path);
        let uid = ensure_uid(&resolved, MetaKind::AnimMachine)
            .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: {e}"))?;
        let asset = crate::anim_machine::MachineAsset::from_geam_str(&text)
            .map_err(|e| format!("{path}: {e}"))?;
        self.machines.insert(uid, asset);
        self.machine_paths.insert(uid, graph_rel_key(path));
        // Hot reload применяет не только записи, но и режим/маску слоя.
        if let Some(asset) = self.machines.get(&uid).cloned() {
            for animator in self
                .animators
                .iter_mut()
                .filter(|a| a.machine.as_ref().is_some_and(|pb| pb.asset == uid))
            {
                Self::configure_machine_layer(animator, &asset, self.meshes.skin_of(animator.mesh));
            }
        }
        self.touch();
        Ok(uid)
    }

    /// uid загруженной .geam по rel-пути ассета (панель/браузер).
    pub fn machine_uid_of(&self, rel: &str) -> Option<u64> {
        let key = graph_rel_key(rel);
        self.machine_paths
            .iter()
            .find(|(_, p)| **p == key)
            .map(|(uid, _)| *uid)
    }

    /// Машина по uid; не загружена — None.
    pub fn machine_asset(&self, uid: u64) -> Option<&crate::anim_machine::MachineAsset> {
        self.machines.get(&uid)
    }

    /// Этап H: применить режим и subtree-маску к слою машины. Дочерние
    /// машины используют настройки корневого слоя и этот helper не вызывают.
    fn configure_machine_layer(
        animator: &mut super::Animator,
        asset: &crate::anim_machine::MachineAsset,
        skin: Option<&graphon_render::mesh::SkinAsset>,
    ) {
        let layer = asset.layer as usize;
        if !animator.controller.ensure_layer(layer) {
            return;
        }
        if let Some(l) = animator.controller.layer_mut(layer) {
            l.mode = match asset.mode {
                crate::anim_machine::MachineLayerMode::Overwrite => {
                    graphon_render::anim::LayerMode::Overwrite
                }
                crate::anim_machine::MachineLayerMode::Additive => {
                    graphon_render::anim::LayerMode::Additive
                }
            };
            let requested = asset
                .start_bone
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty());
            match requested {
                None => l.start_bone = None,
                Some(bone)
                    if skin.is_some_and(|s| s.skeleton.names.iter().any(|name| name == bone)) =>
                {
                    l.start_bone = Some(bone.to_string());
                }
                // Опечатка при hot reload/preview не расширяет маску на весь
                // скелет: сохраняем прежнюю валидную настройку.
                Some(_) => {}
            }
        }
    }

    /// Назначить машину аниматору инстанса (индекс в `instances`): загружает
    /// ассет (уже загружен — тот же uid), досоздаёт слои до `asset.layer`
    /// (Этап D) и вешает привязку с рантайм-параметрами по дефолтам ассета
    /// (сброс current/params — повторное назначение тоже).
    pub fn set_machine(&mut self, instance: usize, rel: &str) -> Result<(), String> {
        let uid = match self.machine_uid_of(rel) {
            Some(uid) => uid,
            None => self.load_machine_asset(rel)?,
        };
        let Some(asset) = self.machines.get(&uid).cloned() else {
            return Err(format!("машина «{rel}»: ассет не загружен"));
        };
        let layer = asset.layer as usize;
        let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return Err(format!(
                "машина «{rel}»: у инстанса {instance} нет аниматора"
            ));
        };
        if !a.controller.ensure_layer(layer) {
            return Err(format!(
                "машина «{rel}»: слой {layer} недостижим (кап {} слоёв)",
                graphon_render::anim::MAX_ANIM_LAYERS
            ));
        }
        if let Some(bone) = asset
            .start_bone
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let known = self
                .meshes
                .skin_of(a.mesh)
                .is_some_and(|skin| skin.skeleton.names.iter().any(|name| name == bone));
            if !known {
                return Err(format!(
                    "машина «{rel}»: кости маски «{bone}» нет в скелете"
                ));
            }
        }
        Self::configure_machine_layer(a, &asset, self.meshes.skin_of(a.mesh));
        let mut pb = MachinePlayback::new(uid);
        for p in &asset.params {
            pb.params.insert(p.name.clone(), p.value);
        }
        a.machine = Some(pb);
        Ok(())
    }

    /// Снять машину с аниматора инстанса (стек клипов — как есть).
    pub fn clear_machine(&mut self, instance: usize) {
        if let Some(a) = self.animators.iter_mut().find(|a| a.instance == instance) {
            a.machine = None;
        }
    }

    /// Рекурсивно загрузить ссылки вложенных машин и отсечь циклы до того,
    /// как план перехода будет строиться по неизменяемому миру.
    fn prepare_machine_entry(
        &mut self,
        asset: &crate::anim_machine::MachineAsset,
        entry_name: &str,
        chain: &mut Vec<String>,
    ) -> bool {
        let Some(entry) = asset.entry(entry_name) else {
            log::warn!("behavior: машина «{entry_name}»: записи нет");
            return false;
        };
        let Some(sub) = &entry.submachine else {
            return true;
        };
        let key = graph_rel_key(&sub.asset);
        if key.is_empty() || chain.contains(&key) || chain.len() >= 8 {
            log::warn!(
                "behavior: вложенная машина «{}»: цикл или глубина > 8",
                sub.asset
            );
            return false;
        }
        let uid = match self.machine_uid_of(&sub.asset) {
            Some(uid) => uid,
            None => match self.load_machine_asset(&sub.asset) {
                Ok(uid) => uid,
                Err(e) => {
                    log::warn!("behavior: вложенная машина: {e}");
                    return false;
                }
            },
        };
        let Some(child) = self.machines.get(&uid).cloned() else {
            return false;
        };
        let child_entry = if sub.entry.trim().is_empty() {
            child
                .entries
                .first()
                .map(|e| e.name.clone())
                .unwrap_or_default()
        } else {
            sub.entry.trim().to_string()
        };
        chain.push(key);
        let ok = self.prepare_machine_entry(&child, &child_entry, chain);
        chain.pop();
        ok
    }

    /// «Машина: играть»: запись `entry_name` входит в стек СЛОЯ МАШИНЫ
    /// (`asset.layer`, 0 = база) по своей кривой fade_in; остальные активные
    /// клипы/спейсы слоя гаснут каждый по своей кривой fade_out (контент без
    /// записи — дефолт FOREIGN_FADE_OUT_SEC). Цель — id сущности; не
    /// резолвится запись/источник/аниматор — warn, no-op.
    pub fn play_machine_anim(&mut self, id: u64, entry_name: &str) {
        self.play_machine_node(id, &[], entry_name, None);
    }

    pub(crate) fn play_machine_node(
        &mut self,
        id: u64,
        path: &[u64],
        entry_name: &str,
        transition: Option<usize>,
    ) {
        let plan = {
            let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
                return;
            };
            let Some(animator) = self.animators.iter().find(|a| a.instance == idx) else {
                return;
            };
            let Some(root) = &animator.machine else {
                log::warn!("behavior: машина «{entry_name}»: цели {id} не назначена машина");
                return;
            };
            let target = if path.is_empty() {
                Some(root)
            } else {
                let mut cur = root;
                for uid in path {
                    let Some(child) = cur.child.as_deref().filter(|pb| pb.asset == *uid) else {
                        return;
                    };
                    cur = child;
                }
                Some(cur)
            };
            let Some(target) = target else {
                return;
            };
            let uid = target.asset;
            let Some(asset) = self.machines.get(&uid).cloned() else {
                log::warn!("behavior: машина «{entry_name}»: ассет {uid} не загружен");
                return;
            };
            if !self.prepare_machine_entry(
                &asset,
                entry_name,
                &mut vec![graph_rel_key(
                    self.machine_paths
                        .get(&uid)
                        .map(String::as_str)
                        .unwrap_or(""),
                )],
            ) {
                return;
            }
            self.machine_fade_plan(id, &asset, entry_name, Some(uid))
        };
        self.apply_machine_plan(id, path, plan, transition);
    }

    /// Превью записи из окна .geam (Этап A): тот же переход, но по
    /// черновику окна — машину назначать аниматору и сохранять файл не
    /// нужно. Чужой контент стека гаснет дефолтом FOREIGN_FADE_OUT_SEC.
    pub fn preview_machine_entry(
        &mut self,
        id: u64,
        asset: &crate::anim_machine::MachineAsset,
        entry_name: &str,
    ) {
        if let Some(idx) = self.instances.iter().position(|o| o.id == id) {
            if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) {
                Self::configure_machine_layer(animator, asset, self.meshes.skin_of(animator.mesh));
            }
        }
        if !self.prepare_machine_entry(asset, entry_name, &mut Vec::new()) {
            return;
        }
        let plan = self.machine_fade_plan(id, asset, entry_name, None);
        self.apply_machine_plan(id, &[], plan, None);
    }

    /// Применение плана перехода: фейды остальных, затем вход цели по
    /// своей кривой. `path` адресует runtime-узел после корня; состояния
    /// вложенных машин обновляются вместе с конечным источником.
    fn apply_machine_plan(
        &mut self,
        id: u64,
        path: &[u64],
        plan: Option<MachinePlan>,
        last_transition: Option<usize>,
    ) {
        let Some(plan) = plan else {
            return;
        };
        let scale = self.machine_fade_scale.max(0.0);
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        let Some(l) = animator.controller.layer_mut(plan.layer) else {
            return;
        };
        for fade in plan.fades {
            match fade {
                MachineFade::Clip(clip, dur, curve) => {
                    l.controller.stop_curved(clip, dur * scale, curve);
                }
                MachineFade::Space(space, dur, curve) => {
                    l.controller.stop_space_curved(space, dur * scale, curve);
                }
            }
        }
        match plan.source {
            super::AnimSource::Clip(clip_idx) => {
                l.controller.play_full(
                    clip_idx,
                    plan.entry.fade_in * scale,
                    plan.entry.fade_in_blend(),
                    plan.entry.looped,
                );
            }
            super::AnimSource::Space(space_idx) => {
                l.controller.play_space_full(
                    space_idx,
                    plan.entry.fade_in * scale,
                    plan.entry.fade_in_blend(),
                );
            }
        }
        if let Some(pb) = animator
            .machine
            .as_mut()
            .and_then(|root| machine_playback_at_mut(root, path))
        {
            apply_machine_states(
                pb,
                &plan.states,
                plan.source,
                &self.machines,
                last_transition,
            );
        }
    }

    /// Применение авто-перехода по концу (Этап B): отметка клипа в книжке
    /// playback (детект — раз на «включение») + вход в запись next, если
    /// есть. Вызывается после цикла аниматоров — play_machine_anim
    /// берёт `&mut self`.
    pub(crate) fn machine_apply_auto_next(&mut self, ended: &MachineEnded) {
        if let Some(pb) = self
            .animators
            .iter_mut()
            .find(|a| a.instance == ended.instance)
            .and_then(|a| a.machine.as_mut())
            .and_then(|root| machine_playback_at_mut(root, ended.path.get(1..).unwrap_or(&[])))
        {
            if !pb.auto_fired.contains(&ended.clip) {
                pb.auto_fired.push(ended.clip);
            }
            pb.last_transition = None;
        }
        if let Some(next) = &ended.next {
            let Some(entity) = self.instances.get(ended.instance).map(|o| o.id) else {
                return;
            };
            self.play_machine_node(entity, ended.path.get(1..).unwrap_or(&[]), next, None);
        }
    }

    /// «Машина: остановить»: запись гаснет весом →0 по своей кривой
    /// fade_out (остальные активные не трогаем; темп — machine_fade_scale).
    /// Клип-запись гасит клип, спейс-запись — спейс (Этап D).
    pub fn stop_machine_anim(&mut self, id: u64, entry_name: &str) {
        let Some((uid, asset)) = (|| {
            let idx = self.instances.iter().position(|o| o.id == id)?;
            let animator = self.animators.iter().find(|a| a.instance == idx)?;
            let pb = animator.machine.as_ref()?;
            Some((pb.asset, self.machines.get(&pb.asset)?.clone()))
        })() else {
            return;
        };
        if !self.prepare_machine_entry(&asset, entry_name, &mut Vec::new()) {
            return;
        }
        let Some(plan) = self.machine_fade_plan(id, &asset, entry_name, Some(uid)) else {
            return;
        };
        let dur = plan.entry.fade_out * self.machine_fade_scale.max(0.0);
        let curve = plan.entry.fade_out_blend();
        let layer = plan.layer;
        let source = plan.source;
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        if let Some(l) = animator.controller.layer_mut(layer) {
            match source {
                super::AnimSource::Clip(clip_idx) => {
                    l.controller.stop_curved(clip_idx, dur, curve);
                }
                super::AnimSource::Space(space_idx) => {
                    l.controller.stop_space_curved(space_idx, dur, curve);
                }
            }
        }
    }

    /// Нода «Машина: играть»: «запись» — имя записи .geam; цель 0 — сущность
    /// графа. Назначение машины — редактор (поле сцены animation_machine).
    pub(crate) fn bg_play_machine_anim(&mut self, id: u64, entry: &str) {
        let name = entry.trim();
        if name.is_empty() {
            return;
        }
        self.play_machine_anim(id, name);
    }

    /// Нода «Машина: остановить»: гасит запись по её кривой выхода.
    pub(crate) fn bg_stop_machine_anim(&mut self, id: u64, entry: &str) {
        let name = entry.trim();
        if name.is_empty() {
            return;
        }
        self.stop_machine_anim(id, name);
    }

    /// Нода «Машина: назначить»: привязка .geam к аниматору цели по
    /// rel-пути (пустой путь — снять). Битый/отсутствующий файл — warn,
    /// no-op. Как PlayNla: путь в теле ноды, загрузка при исполнении.
    pub(crate) fn bg_set_machine(&mut self, id: u64, path: &str) {
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let what = path.trim();
        if what.is_empty() {
            self.clear_machine(idx);
            return;
        }
        if let Err(e) = self.set_machine(idx, what) {
            log::warn!("behavior: машина «{what}»: {e}");
        }
    }

    /// План перехода «играть запись»: (индекс клипа цели, запись, фейды
    /// остальных активных клипов по ИХ fade_out). None — warn внутри, no-op.
    /// Ассет передаётся параметром: превью окна играет по черновику,
    /// не сохранённому в мир.
    /// Резолв строки записи в источник скина сущности (клип или спейс,
    /// Этап D). None — warn внутри, no-op наруже.
    fn machine_source_of(&self, id: u64, what: &str) -> Option<super::AnimSource> {
        let obj_idx = self.instances.iter().position(|o| o.id == id)?;
        let mesh = self.instances[obj_idx].instance.mesh;
        let skin = self.meshes.skin_of(mesh)?;
        let source = super::skin_source_resolved(skin, what);
        if source.is_none() && !what.trim().is_empty() {
            log::warn!(
                "behavior: источник «{}» не найден (клип/тег/спейс)",
                what.trim()
            );
        }
        source
    }

    /// Разрешить запись до конечного клипа/спейса, накапливая состояния
    /// вложенных машин. Ссылки уже загружены `prepare_machine_entry`.
    fn resolve_machine_leaf(
        &self,
        id: u64,
        asset: &crate::anim_machine::MachineAsset,
        entry_name: &str,
        asset_uid: Option<u64>,
        states: &mut Vec<MachineStateStep>,
        depth: usize,
    ) -> Option<(super::AnimSource, crate::anim_machine::MachineEntry)> {
        if depth >= 8 {
            log::warn!("behavior: вложенность машины «{entry_name}» глубже 8");
            return None;
        }
        let Some(entry) = asset.entry(entry_name) else {
            log::warn!("behavior: машина «{entry_name}»: записи нет");
            return None;
        };
        states.push(MachineStateStep {
            asset: asset_uid,
            entry: entry.name.clone(),
        });
        if let Some(sub) = &entry.submachine {
            let uid = self.machine_uid_of(&sub.asset)?;
            let child = self.machines.get(&uid)?;
            let child_entry = if sub.entry.trim().is_empty() {
                child.entries.first()?.name.clone()
            } else {
                sub.entry.trim().to_string()
            };
            return self.resolve_machine_leaf(
                id,
                child,
                &child_entry,
                Some(uid),
                states,
                depth + 1,
            );
        }
        let source = self.machine_source_of(id, &entry.clip)?;
        Some((source, entry.clone()))
    }

    /// План перехода «играть запись»: конечный источник, цепочка состояний,
    /// слой корня и фейды остальных активных источников по ИХ fade_out.
    fn machine_fade_plan(
        &self,
        id: u64,
        asset: &crate::anim_machine::MachineAsset,
        entry_name: &str,
        asset_uid: Option<u64>,
    ) -> Option<MachinePlan> {
        let idx = self.instances.iter().position(|o| o.id == id)?;
        let animator = self.animators.iter().find(|a| a.instance == idx)?;
        let mut states = Vec::new();
        let (source, entry) =
            self.resolve_machine_leaf(id, asset, entry_name, asset_uid, &mut states, 0)?;
        let layer = animator
            .machine
            .as_ref()
            .and_then(|pb| self.machines.get(&pb.asset))
            .map_or(asset.layer, |root| root.layer) as usize;
        let l = animator.controller.layers().get(layer)?;
        let skin = self.meshes.skin_of(animator.mesh);
        let fade_asset = animator
            .machine
            .as_ref()
            .map(machine_leaf)
            .and_then(|pb| self.machines.get(&pb.asset))
            .unwrap_or(asset);
        let from_name = animator
            .machine
            .as_ref()
            .and_then(|pb| machine_current_for_asset(pb, asset_uid))
            .unwrap_or("");
        let leaf_source = animator.machine.as_ref().and_then(|pb| {
            let leaf = machine_leaf(pb);
            let asset = self.machines.get(&leaf.asset)?;
            let entry = asset.entry(leaf.current.as_deref()?)?;
            skin.and_then(|s| super::skin_source_resolved(s, &entry.clip))
        });
        let mut fades: Vec<MachineFade> = Vec::new();
        for a in l.controller.active_clips() {
            if Some(a.clip) == source.clip_idx() {
                continue;
            }
            let name = skin
                .and_then(|s| s.clips.get(a.clip))
                .map(|c| c.name.as_str())
                .unwrap_or("");
            let (dur, curve) = self.source_fade_out(
                fade_asset,
                asset,
                skin,
                name,
                leaf_source,
                from_name,
                entry_name,
            );
            fades.push(MachineFade::Clip(a.clip, dur, curve));
        }
        for s in l.controller.active_spaces() {
            if Some(s.space) == source.space_idx() {
                continue;
            }
            let name = skin
                .and_then(|k| k.blend_spaces.get(s.space))
                .map(|b| b.name.as_str())
                .unwrap_or("");
            let (dur, curve) = self.source_fade_out(
                fade_asset,
                asset,
                skin,
                name,
                leaf_source,
                from_name,
                entry_name,
            );
            fades.push(MachineFade::Space(s.space, dur, curve));
        }
        Some(MachinePlan {
            source,
            entry,
            layer,
            fades,
            states,
        })
    }

    /// Фейд выхода источника стека (по его имени — клипа или спейса) при
    /// входе в запись `to_name`: оверрайд пары from→to (Этап C) поверх
    /// дефолта — СВОЕЙ записи машины (её fade_out; запись ищется по имени
    /// источника — клип или спейс), чужой контент — FOREIGN_FADE_OUT_SEC +
    /// Smoothstep.
    /// `own_asset` даёт наследуемый fade_out активного листа, а
    /// `override_asset` — ребро узла, инициировавшего переход. Это важно для
    /// записей-контейнеров: их имя не совпадает с именем конечной leaf-записи.
    fn source_fade_out(
        &self,
        own_asset: &crate::anim_machine::MachineAsset,
        override_asset: &crate::anim_machine::MachineAsset,
        skin: Option<&graphon_render::mesh::SkinAsset>,
        source_name: &str,
        leaf_source: Option<super::AnimSource>,
        from_name: &str,
        to_name: &str,
    ) -> (f32, BlendCurve) {
        let resolved = skin.and_then(|s| super::skin_source_resolved(s, source_name));
        let own = if source_name.is_empty() {
            None
        } else {
            own_asset.entries.iter().find(|e| {
                e.clip == source_name
                    || skin.is_some_and(|s| {
                        resolved.is_some_and(|source| {
                            super::skin_source_resolved(s, &e.clip) == Some(source)
                        })
                    })
            })
        };
        let Some(own) = own else {
            return (FOREIGN_FADE_OUT_SEC, BlendCurve::Smoothstep);
        };
        let (mut dur, mut curve) = (own.fade_out, own.fade_out_blend());
        let override_from = if resolved.is_some_and(|source| Some(source) == leaf_source) {
            from_name
        } else {
            own.name.as_str()
        };
        if let Some(t) = override_asset.transition(override_from, to_name) {
            dur = t.fade.unwrap_or(dur);
            if !t.curve.is_empty() {
                curve = t.blend();
            }
        }
        (dur, curve)
    }

    /// Записать параметр графа состояний (Этап D) — ноды behavior-графов.
    /// Нет инстанса/аниматора/машины — no-op.
    pub(crate) fn bg_set_machine_param_f32(&mut self, id: u64, param: &str, v: f32) {
        self.bg_set_machine_param(id, param, crate::anim_machine::MachineParamValue::F32(v));
    }

    /// Булев вариант [`World::bg_set_machine_param_f32`].
    pub(crate) fn bg_set_machine_param_bool(&mut self, id: u64, param: &str, v: bool) {
        self.bg_set_machine_param(id, param, crate::anim_machine::MachineParamValue::Bool(v));
    }

    fn bg_set_machine_param(
        &mut self,
        id: u64,
        param: &str,
        v: crate::anim_machine::MachineParamValue,
    ) {
        let name = param.trim();
        if name.is_empty() {
            return;
        }
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        if let Some(pb) = self
            .animators
            .iter_mut()
            .find(|a| a.instance == idx)
            .and_then(|a| a.machine.as_mut())
        {
            set_machine_param_recursive(pb, name, v);
        }
    }

    /// Прочитать параметр графа состояний как f32 (Этап D) — data-нода
    /// «Машина: параметр (значение)». Bool отдаёт 1.0/0.0; нет машины/
    /// инстанса/параметра — None.
    pub(crate) fn bg_machine_param_f32(&self, id: u64, param: &str) -> Option<f32> {
        let idx = self.instances.iter().position(|o| o.id == id)?;
        let pb = self
            .animators
            .iter()
            .find(|a| a.instance == idx)?
            .machine
            .as_ref()?;
        match pb.params.get(param)? {
            crate::anim_machine::MachineParamValue::F32(v) => Some(*v),
            crate::anim_machine::MachineParamValue::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Мини-мир: демо-инстанс с двухджойнтовым скином (idle/walk), машина
    /// с записями на оба клипа (разные кривые входа/выхода), назначена.
    pub(crate) fn world_with_machine() -> World {
        world_with_machine_impl(None)
    }

    /// Тот же мир; `sync_group` — общая группа обоих клипов (Этап C).
    fn world_with_machine_impl(sync_group: Option<&str>) -> World {
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let clip = |name: &str| graphon_render::anim::Clip {
            name: name.into(),
            root_motion: false,
            curves: Vec::new(),
            sync_group: sync_group.map(|g| g.into()),
            duration: 1.0,
            events: Vec::new(),
            channels: vec![graphon_render::anim::Channel {
                joint: 1,
                target: graphon_render::anim::ChannelTarget::Rotation,
                interp: graphon_render::anim::Interpolation::Linear,
                times: vec![0.0, 1.0],
                values: graphon_render::anim::ChannelValues::Quat(vec![
                    glam::Quat::IDENTITY,
                    glam::Quat::from_rotation_z(std::f32::consts::FRAC_PI_2),
                ]),
            }],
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
            clips: std::sync::Arc::new(vec![
                clip("idle"),
                clip("walk"),
                // Этап D (root-motion-флаг записи): движущийся корень.
                graphon_render::anim::Clip {
                    name: "move".into(),
                    root_motion: true,
                    curves: Vec::new(),
                    sync_group: sync_group.map(|g| g.into()),
                    duration: 1.0,
                    events: Vec::new(),
                    channels: vec![graphon_render::anim::Channel {
                        joint: 0,
                        target: graphon_render::anim::ChannelTarget::Translation,
                        interp: graphon_render::anim::Interpolation::Linear,
                        times: vec![0.0, 1.0],
                        values: graphon_render::anim::ChannelValues::Vec3(vec![
                            glam::Vec3::ZERO,
                            glam::vec3(2.0, 0.0, 0.0),
                        ]),
                    }],
                },
            ]),
            modifiers: Vec::new(),
            // Этап D (запись = спейс): 1D-спейс на обоих клипах.
            blend_spaces: vec![graphon_render::blend_space::BlendSpace {
                name: "loco".into(),
                axes: vec![graphon_render::blend_space::BlendAxis {
                    name: "x".into(),
                    min: 0.0,
                    max: 1.0,
                }],
                samples: vec![
                    graphon_render::blend_space::BlendSample {
                        clip: 0,
                        values: [0.0, 0.0],
                    },
                    graphon_render::blend_space::BlendSample {
                        clip: 1,
                        values: [1.0, 0.0],
                    },
                ],
                auto_speed: false,
                sync_group: None,
            }],
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;
        world.animators.clear();
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });

        let mut asset = crate::anim_machine::MachineAsset::new_empty();
        asset.entries.push(crate::anim_machine::MachineEntry {
            name: "idle".into(),
            clip: "idle".into(),
            looped: true,
            fade_in: 1.0,
            fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)], // линейный вход
            fade_out: 1.0,
            fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)], // линейный выход
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        });
        asset.entries.push(crate::anim_machine::MachineEntry {
            name: "walk".into(),
            clip: "walk".into(),
            looped: false, // не-луп: по концу держит последний кадр
            fade_in: 1.0,
            fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
            fade_out: 0.5,
            fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
            next: None,
            root_motion: true,
            submachine: None,
            markers: Vec::new(),
        });
        let uid = 4242;
        world.machines.insert(uid, asset);
        world.machine_paths.insert(uid, "anims/__test.geam".into());
        world.animators[0].machine = Some(MachinePlayback::new(uid));
        world
    }

    /// Полный тракт: «играть walk» гасит idle по ЕГО кривой (линейно за 1 c)
    /// и входит walk по своей; после выгорания idle остаётся один walk
    /// с полным весом; не-луп не снимается с конца.
    #[test]
    fn machine_play_crossfades_by_per_entry_curves() {
        let mut world = world_with_machine();
        let clips = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let clips = clips.clips.clone();
        let entity = world.instances[0].id;

        world.play_machine_anim(entity, "idle");
        world.update(0.0); // play сразу: веса без фейдов не тикают
        world.update(1.0); // догореть мгновенному входу
        world.play_machine_anim(entity, "walk");
        // Половина обоих фейдов (1 c линейно): idle ≈ 0.5, walk ≈ 0.5.
        world.update(0.5);
        let active = &world.animators[0].controller.layers()[0].controller;
        let w = |name: &str| {
            active
                .active_clips()
                .iter()
                .find(|a| clips[a.clip].name == name)
                .map(|a| a.weight)
        };
        assert!(
            (w("idle").unwrap() - 0.5).abs() < 1e-4,
            "idle по своей кривой"
        );
        assert!(
            (w("walk").unwrap() - 0.5).abs() < 1e-4,
            "walk по своей кривой"
        );
        // Догорели: idle выпал, walk держит последний кадр (не-луп,
        // конец клипа — 1 c, кламп времени, в стеке остаётся).
        world.update(0.6);
        world.update(1.0); // time walk → 1.1 → кламп на конце
        let active = &world.animators[0].controller.layers()[0].controller;
        let names: Vec<&str> = active
            .active_clips()
            .iter()
            .map(|a| clips[a.clip].name.as_str())
            .collect();
        assert_eq!(names, vec!["walk"], "idle догорел и выпал");
        let walk = &active.active_clips()[0];
        assert!((walk.weight - 1.0).abs() < 1e-4);
        assert!(!walk.looping, "не-луп записи");
        assert!(
            (walk.time - 1.0).abs() < 1e-4,
            "время клампится на конце — держит последний кадр"
        );
    }

    /// «Остановить» гасит только целевую запись по её fade_out (0.5 c),
    /// остальные активные не трогает.
    #[test]
    fn machine_stop_fades_only_target_entry() {
        let mut world = world_with_machine();
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0); // idle вошёл полностью
                           // Переход на walk: оба в стеке (idle гаснет 1 c, walk входит 1 c).
        world.play_machine_anim(entity, "walk");
        world.update(0.25);
        // Стоп walk посреди кроссфейда: walk разворачивается в 0 по СВОЕМУ
        // fade_out (0.5 c линейно, от текущего веса); idle продолжает свой
        // фейд как ни в чём не бывало.
        world.stop_machine_anim(entity, "walk");
        world.update(0.25);
        let active = &world.animators[0].controller.layers()[0].controller;
        let w = |name: &str| {
            active
                .active_clips()
                .iter()
                .find(|a| {
                    world
                        .meshes
                        .skin_of(world.instances[0].instance.mesh)
                        .unwrap()
                        .clips[a.clip]
                        .name
                        == name
                })
                .map(|a| a.weight)
        };
        // walk: 0.25 → 0 за 0.5 c; прошло 0.25 → осталось половина = 0.125.
        assert!(
            (w("walk").unwrap() - 0.125).abs() < 1e-4,
            "walk гаснет по своей кривой"
        );
        // idle: свой фейд продолжился независимо (1 c от 1.0; прошло 0.5).
        assert!(
            (w("idle").unwrap() - 0.5).abs() < 1e-4,
            "idle не тронут стопом walk"
        );
    }

    /// Машина не назначена — no-op без паники; неизвестная запись — no-op.
    #[test]
    fn machine_no_binding_no_panic() {
        let mut world = world_with_machine();
        world.clear_machine(0);
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle"); // warn, no-op
        world.play_machine_anim(entity, "ghost"); // warn, no-op
        let active = &world.animators[0].controller.layers()[0].controller;
        assert!(active.active_clips().is_empty());
    }

    /// Превью из окна играет по черновику БЕЗ назначения машины аниматору:
    /// та же семантика входа, что у play_machine_anim.
    #[test]
    fn machine_preview_without_binding() {
        let mut world = world_with_machine();
        world.clear_machine(0);
        let asset = world.machines.get(&4242).unwrap().clone();
        let entity = world.instances[0].id;
        world.preview_machine_entry(entity, &asset, "idle");
        world.update(1.0); // догореть мгновенному входу
        let active = &world.animators[0].controller.layers()[0].controller;
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let names: Vec<&str> = active
            .active_clips()
            .iter()
            .map(|a| skin.clips[a.clip].name.as_str())
            .collect();
        assert_eq!(names, vec!["idle"], "превью вошло в стек без привязки");
        // Неизвестная запись — no-op без паники.
        world.preview_machine_entry(entity, &asset, "ghost");
    }

    /// Этап B: не-луп с `next` доиграл → авто-переход на next (вход по её
    /// fade_in, выход по fade_out текущей); MachineFinished — одно на
    /// «включение», повторный вход в запись перевооружает детект.
    #[test]
    fn machine_auto_next_on_end() {
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.name == "walk")
            .unwrap()
            .next = Some("idle".into());
        let entity = world.instances[0].id;
        let finished_walk = |world: &World| {
            world
                .play_events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        crate::world::GameEvent::MachineFinished { entity: id, entry }
                            if *id == entity && entry == "walk"
                    )
                })
                .count()
        };
        let active_names = |world: &World| -> Vec<String> {
            let active = &world.animators[0].controller.layers()[0].controller;
            let skin = world
                .meshes
                .skin_of(world.instances[0].instance.mesh)
                .unwrap();
            active
                .active_clips()
                .iter()
                .map(|a| skin.clips[a.clip].name.clone())
                .collect()
        };

        world.play_machine_anim(entity, "idle");
        world.update(1.0); // idle полный вес
        world.play_machine_anim(entity, "walk");
        world.update(1.2); // walk доиграл (1 c) → детект → авто-вход idle
        assert_eq!(finished_walk(&world), 1, "событие «walk доиграл» одно");
        world.update(0.6); // walk догорел (0.5 c) и выпал, idle вошёл
        assert_eq!(
            active_names(&world),
            vec!["idle"],
            "авто-возврат на idle по next"
        );

        // Повторный вход в walk перевооружает детект: второй цикл — снова
        // ровно одно событие (не спам каждый кадр клампа).
        world.play_machine_anim(entity, "walk");
        world.update(1.2);
        assert_eq!(
            finished_walk(&world),
            2,
            "повторный цикл дал ещё одно событие"
        );
    }

    /// Этап B: `next` на саму запись игнорируется (play_full не ресетит
    /// время клипа в стеке — самопереход спамил бы каждый кадр), событие
    /// при этом шлётся.
    #[test]
    fn machine_self_next_fires_event_but_no_transition_spam() {
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.name == "walk")
            .unwrap()
            .next = Some("walk".into()); // самоссылка
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "walk");
        world.update(1.2); // walk доиграл
        world.update(0.6);
        // Перехода нет: walk остался единственным, отметка сожжена —
        // повторных срабатываний нет.
        let active = &world.animators[0].controller.layers()[0].controller;
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let names: Vec<&str> = active
            .active_clips()
            .iter()
            .map(|a| skin.clips[a.clip].name.as_str())
            .collect();
        assert_eq!(names, vec!["walk"], "самопереход не входит в себя же");
        assert_eq!(
            world
                .play_events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        crate::world::GameEvent::MachineFinished { entity: id, entry }
                            if *id == entity && entry == "walk"
                    )
                })
                .count(),
            1
        );
    }

    /// Этап C, sync-группы: клип несёт sync_group (sidecar .anim.yaml),
    /// часы группы глобальны — входящий клип машины снапится на бегущую
    /// фазу «шаг в шаг» с первого кадра кроссфейда.
    #[test]
    fn machine_sync_group_step_in_step() {
        let mut world = world_with_machine_impl(Some("loco"));
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(0.5); // часы «loco» идут: фаза ≈ 0.5 (цикл 1 c)
        let phase = world.sync_groups.phase_of("loco").unwrap();
        assert!((phase - 0.5).abs() < 1e-4, "часы группы идут: {phase}");
        world.play_machine_anim(entity, "walk");
        world.update(0.0); // walk входит и биндится на фазу
        let active = &world.animators[0].controller.layers()[0].controller;
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let walk = active
            .active_clips()
            .iter()
            .find(|a| skin.clips[a.clip].name == "walk")
            .expect("walk в стеке");
        assert!(
            (walk.time - 0.5).abs() < 1e-3,
            "вход на бегущие часы шаг в шаг: время {} vs фаза 0.5",
            walk.time
        );
    }

    /// Этап C, оверрайд пары A→B: walk→idle выходит 2 c линейно (пара),
    /// а не за fade_out walk 0.5 c — разные пары из одной записи держат
    /// разную форму.
    #[test]
    fn machine_transition_pair_override_shapes_exit() {
        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "walk".into(),
                to: "idle".into(),
                fade: Some(2.0),
                curve: vec![(0.0, 0.0), (1.0, 1.0)], // линейный выход 2 c
                conditions: Vec::new(),
                has_exit_time: false,
                exit_time: 1.0,
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0); // idle полный
        world.play_machine_anim(entity, "walk");
        world.update(1.2); // walk полный, idle выпал
        world.play_machine_anim(entity, "idle");
        world.update(0.5);
        // walk гаснет по оверрайду 2 c линейно (rising-ключи прогресса):
        // вес = 1 − ease(p), p = 0.25 → 0.75. Главное — walk ещё в стеке:
        // дефолтный fade_out 0.5 c давно бы его снял.
        let active = &world.animators[0].controller.layers()[0].controller;
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let w = active
            .active_clips()
            .iter()
            .find(|a| skin.clips[a.clip].name == "walk")
            .map(|a| a.weight)
            .expect("walk ещё в стеке (длинный оверрайд-фейд)");
        assert!(
            (w - 0.75).abs() < 1e-3,
            "оверрайд пары держит walk в стеке с весом кривой: {w}"
        );
    }

    /// Этап C, fade-множитель: machine_fade_scale растягивает длительности
    /// тех же кривых (slow-mo/хит-стоп); 0 — мгновенный срез.
    #[test]
    fn machine_fade_scale_slows_crossfades() {
        let mut world = world_with_machine();
        world.machine_fade_scale = 2.0;
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle"); // fade_in 1.0 × 2 = 2.0 c
        world.update(1.0);
        let active = &world.animators[0].controller.layers()[0].controller;
        let w = active.active_clips()[0].weight;
        assert!(
            (w - 0.5).abs() < 1e-3,
            "множитель 2.0 растянул линейный вход: {w} vs 0.5 (прошло 1 c из 2 c)"
        );
        // 0 — мгновенный срез: вес полный без тиков.
        world.machine_fade_scale = 0.0;
        world.play_machine_anim(entity, "walk");
        let active = &world.animators[0].controller.layers()[0].controller;
        let walk = active
            .active_clips()
            .iter()
            .find(|a| {
                world
                    .meshes
                    .skin_of(world.instances[0].instance.mesh)
                    .unwrap()
                    .clips[a.clip]
                    .name
                    == "walk"
            })
            .unwrap();
        assert!((walk.weight - 1.0).abs() < 1e-4, "множитель 0 — мгновенно");
    }

    /// Этап D: машина на слое 1 — set_machine досоздаёт слой, записи идут
    /// в стек слоя 1, базовый слой нетронут.
    #[test]
    fn machine_on_assigned_layer() {
        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().layer = 1;
        world.clear_machine(0);
        world.set_machine(0, "anims/__test.geam").unwrap();
        assert!(
            world.animators[0].controller.layers().len() >= 2,
            "слой 1 досоздан set_machine"
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        let base = &world.animators[0].controller.layers()[0].controller;
        assert!(base.active_clips().is_empty(), "базовый слой нетронут");
        let l1 = &world.animators[0].controller.layers()[1].controller;
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let names: Vec<&str> = l1
            .active_clips()
            .iter()
            .map(|a| skin.clips[a.clip].name.as_str())
            .collect();
        assert_eq!(names, vec!["idle"], "запись в стеке слоя 1");
    }

    /// Этап H: машина применяет additive-режим и subtree-маску к своему
    /// слою; превью черновика использует те же настройки.
    #[test]
    fn machine_additive_layer_and_bone_mask() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            asset.layer = 1;
            asset.mode = crate::anim_machine::MachineLayerMode::Additive;
            asset.start_bone = Some("кончик".into());
        }
        world.clear_machine(0);
        world.set_machine(0, "anims/__test.geam").unwrap();
        let layer = &world.animators[0].controller.layers()[1];
        assert_eq!(layer.mode, graphon_render::anim::LayerMode::Additive);
        assert_eq!(layer.start_bone.as_deref(), Some("кончик"));

        let mut draft = world.machines.get(&4242).unwrap().clone();
        draft.start_bone = Some("корень".into());
        let entity = world.instances[0].id;
        world.preview_machine_entry(entity, &draft, "idle");
        assert_eq!(
            world.animators[0].controller.layers()[1]
                .start_bone
                .as_deref(),
            Some("корень"),
            "preview применяет маску черновика"
        );

        draft.start_bone = Some("нет_такой_кости".into());
        world.preview_machine_entry(entity, &draft, "idle");
        assert_eq!(
            world.animators[0].controller.layers()[1]
                .start_bone
                .as_deref(),
            Some("корень"),
            "preview/hot-reload сохраняет прежнюю валидную маску"
        );
        world.machines.insert(4242, draft);
        assert!(world.set_machine(0, "anims/__test.geam").is_err());
    }

    /// Этап D: запись = бленд-спейс (по имени) — вход идёт в ActiveSpace
    /// слоя машины по кривой fade_in записи; клип-контент гаснет по своим
    /// fade_out.
    #[test]
    fn machine_space_entry_plays_blend_space() {
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                name: "loco".into(),
                clip: "loco".into(), // имя спейса из хелпера
                looped: true,
                fade_in: 1.0,
                fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                fade_out: 0.5,
                fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                next: None,
                root_motion: true,
                submachine: None,
                markers: Vec::new(),
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0); // idle полный
        world.play_machine_anim(entity, "loco");
        world.update(0.5);
        let l0 = &world.animators[0].controller.layers()[0].controller;
        let space = l0
            .active_spaces()
            .iter()
            .find(|s| s.space == 0)
            .expect("спейс записи в стеке слоя");
        assert!(
            (space.weight - 0.5).abs() < 1e-3,
            "вход спейса по кривой fade_in записи: {}",
            space.weight
        );
        // idle гаснет по своему fade_out (1 c линейно): осталось 0.5.
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let idle_w = l0
            .active_clips()
            .iter()
            .find(|a| skin.clips[a.clip].name == "idle")
            .map(|a| a.weight)
            .expect("idle в стеке");
        assert!((idle_w - 0.5).abs() < 1e-3, "клип гаснет по своей кривой");
    }

    /// Этап D: флаг root_motion записи глушит перенос корня: при false
    /// трансформ стоит, при true — едет по дельте клипа.
    #[test]
    fn machine_entry_root_motion_flag_gates_application() {
        let mut world = world_with_machine();
        world.start_play();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                name: "move".into(),
                clip: "move".into(), // клип с root-трансляцией из хелпера
                looped: true,
                fade_in: 0.0,
                fade_in_curve: Vec::new(),
                fade_out: 0.3,
                fade_out_curve: Vec::new(),
                next: None,
                root_motion: false, // ← глушим
                submachine: None,
                markers: Vec::new(),
            });
        let entity = world.instances[0].id;
        let before = world.instances[0].instance.transform.w_axis;
        world.play_machine_anim(entity, "move");
        world.update(0.5);
        let after = world.instances[0].instance.transform.w_axis;
        assert!(
            (after.x - before.x).abs() < 1e-4,
            "root_motion=false: корень стоит (dx = {})",
            after.x - before.x
        );
        // Включили флаг — корень поехал.
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.name == "move")
            .unwrap()
            .root_motion = true;
        world.update(0.5);
        let after2 = world.instances[0].instance.transform.w_axis;
        assert!(
            after2.x - after.x > 0.5,
            "root_motion=true: корень едет по клипу (dx = {})",
            after2.x - after.x
        );
    }

    /// Этап D: условные переходы графа состояний — параметр (сеттер нод)
    /// дёргает переход, current отслеживается, первое совпавшее условие
    /// побеждает, переход виден в том же update.
    #[test]
    fn machine_condition_transition_fires_by_param() {
        let mut world = world_with_machine();
        {
            let a = world.machines.get_mut(&4242).unwrap();
            a.params.push(crate::anim_machine::MachineParam {
                name: "speed".into(),
                value: crate::anim_machine::MachineParamValue::F32(0.0),
            });
            // Первая запись не горит (speed > 5), вторая — горит.
            a.transitions.push(crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                fade: None,
                curve: Vec::new(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "speed".into(),
                    op: crate::anim_machine::MachineCondOp::Greater,
                    value: crate::anim_machine::MachineParamValue::F32(5.0),
                }],
                has_exit_time: false,
                exit_time: 1.0,
            });
            a.transitions.push(crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                fade: None,
                curve: Vec::new(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "speed".into(),
                    op: crate::anim_machine::MachineCondOp::Greater,
                    value: crate::anim_machine::MachineParamValue::F32(0.5),
                }],
                has_exit_time: false,
                exit_time: 1.0,
            });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        // Хелпер вешает playback напрямую (без set_machine) — параметры
        // сидируем сеттером, как в рантайме нодами графа.
        world.bg_set_machine_param_f32(entity, "speed", 0.0);
        world.update(1.0);
        let names = |world: &World| -> Vec<String> {
            let l0 = &world.animators[0].controller.layers()[0].controller;
            let skin = world
                .meshes
                .skin_of(world.instances[0].instance.mesh)
                .unwrap();
            l0.active_clips()
                .iter()
                .map(|a| skin.clips[a.clip].name.clone())
                .collect()
        };
        assert_eq!(names(&world), vec!["idle"], "speed 0 — перехода нет");
        world.bg_set_machine_param_f32(entity, "speed", 1.0);
        world.update(0.0);
        assert_eq!(
            names(&world),
            vec!["idle", "walk"],
            "условие сработало в этом же update (idle гаснет 1 c)"
        );
        let current = world.animators[0].machine.as_ref().unwrap().current.clone();
        assert_eq!(current.as_deref(), Some("walk"), "current = walk");
        assert_eq!(
            world.animators[0].machine.as_ref().unwrap().last_transition,
            Some(1),
            "live-подсветка хранит именно второе подходящее ребро"
        );
        // Обратный переход по speed < 0.5.
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "walk".into(),
                to: "idle".into(),
                fade: None,
                curve: Vec::new(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "speed".into(),
                    op: crate::anim_machine::MachineCondOp::Less,
                    value: crate::anim_machine::MachineParamValue::F32(0.5),
                }],
                has_exit_time: false,
                exit_time: 1.0,
            },
        );
        world.update(1.0); // idle догорел
        assert_eq!(
            world.animators[0].machine.as_ref().unwrap().last_transition,
            None,
            "после входа на вес 1 подсветка перехода снята"
        );
        world.bg_set_machine_param_f32(entity, "speed", 0.0);
        world.update(0.0);
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("idle"),
            "обратный переход по условию"
        );
    }

    /// Этап D: условный переход побеждает авто-next Этапа B в кадре
    /// конфликта — авто-отметка в книжке playback НЕ ставится (конец
    /// «обработан» не авто-путём).
    #[test]
    fn machine_condition_transition_blocks_auto_next() {
        let mut world = world_with_machine();
        {
            let a = world.machines.get_mut(&4242).unwrap();
            a.entries
                .iter_mut()
                .find(|e| e.name == "walk")
                .unwrap()
                .next = Some("idle".into());
            a.params.push(crate::anim_machine::MachineParam {
                name: "speed".into(),
                value: crate::anim_machine::MachineParamValue::F32(1.0),
            });
            a.transitions.push(crate::anim_machine::MachineTransition {
                from: "walk".into(),
                to: "idle".into(),
                fade: None,
                curve: Vec::new(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "speed".into(),
                    op: crate::anim_machine::MachineCondOp::Less,
                    value: crate::anim_machine::MachineParamValue::F32(2.0),
                }],
                has_exit_time: false,
                exit_time: 1.0,
            });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.play_machine_anim(entity, "walk");
        // Параметр сидируем сеттером (playback в хелпере без set_machine —
        // дефолты ассета не подхвачены).
        world.bg_set_machine_param_f32(entity, "speed", 1.0);
        world.update(1.2); // walk доиграл; условие walk→idle true (1<2)
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("idle"),
            "условие увело в idle по концу walk"
        );
        let skin = world
            .meshes
            .skin_of(world.instances[0].instance.mesh)
            .unwrap();
        let walk_clip = skin.clip_index_by_name("walk").unwrap();
        assert!(
            !world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .auto_fired
                .contains(&walk_clip),
            "auto-next пропущен: отметка конца не сожжена"
        );
    }

    /// F5: безусловное exit-time-ребро ждёт пересечения нормированной
    /// фазы текущего источника; до порога состояние не меняется.
    #[test]
    fn machine_exit_time_fires_on_phase_crossing() {
        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                has_exit_time: true,
                exit_time: 0.5,
                ..Default::default()
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(0.25);
        world.update(0.2);
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("idle"),
            "до фазы 0.5 перехода нет"
        );
        world.update(0.1);
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk"),
            "кадр 0.45→0.55 пересёк exit-time"
        );
    }

    /// F5: условие, ставшее истинным после порога, срабатывает без ожидания
    /// следующего круга. Порог, пройденный до wrap, не срабатывает задним
    /// числом в начале следующего круга.
    #[test]
    fn machine_exit_time_late_condition_and_loop_wrap() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            asset.params.push(crate::anim_machine::MachineParam {
                name: "go".into(),
                value: crate::anim_machine::MachineParamValue::Bool(false),
            });
            asset
                .transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "idle".into(),
                    to: "walk".into(),
                    conditions: vec![crate::anim_machine::MachineCondition {
                        param: "go".into(),
                        op: crate::anim_machine::MachineCondOp::Eq,
                        value: crate::anim_machine::MachineParamValue::Bool(true),
                    }],
                    has_exit_time: true,
                    exit_time: 0.25,
                    ..Default::default()
                });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.75);
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk"),
            "условие уже истинно при пересечении порога"
        );

        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "go".into(),
                    op: crate::anim_machine::MachineCondOp::Eq,
                    value: crate::anim_machine::MachineParamValue::Bool(true),
                }],
                has_exit_time: true,
                exit_time: 0.25,
                ..Default::default()
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.bg_set_machine_param_bool(entity, "go", false);
        world.update(0.8); // порог 0.25 пройден с false
        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.3); // wrap: 0.8→0.1, до нового порога ещё не дошли
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("idle")
        );
        world.update(0.2); // 0.1→0.3 — новый проход порога
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk")
        );
    }

    /// F5: wrap проверяет оба участка интервала, а большой dt с несколькими
    /// циклами не может проскочить порог без срабатывания.
    #[test]
    fn machine_exit_time_wrap_start_and_multiple_cycles() {
        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "go".into(),
                    op: crate::anim_machine::MachineCondOp::Eq,
                    value: crate::anim_machine::MachineParamValue::Bool(true),
                }],
                has_exit_time: true,
                exit_time: 0.05,
                ..Default::default()
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.bg_set_machine_param_bool(entity, "go", false);
        world.update(0.9);
        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.2); // 0.9→0.1: порог 0.05 во втором участке wrap
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk")
        );

        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "idle".into(),
                to: "walk".into(),
                has_exit_time: true,
                exit_time: 0.5,
                ..Default::default()
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(2.2); // два полных цикла + 0.2
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk")
        );
    }

    /// F6: точное ребро имеет приоритет над Any State независимо от порядка
    /// в ассете. Wildcard не перезапускает текущее состояние каждый кадр.
    #[test]
    fn machine_any_state_exact_priority_and_no_self_spam() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            let mut move_entry = asset.entries[0].clone();
            move_entry.name = "move".into();
            move_entry.clip = "move".into();
            asset.entries.push(move_entry);
            let condition = crate::anim_machine::MachineCondition {
                param: "go".into(),
                op: crate::anim_machine::MachineCondOp::Eq,
                value: crate::anim_machine::MachineParamValue::Bool(true),
            };
            asset
                .transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "*".into(),
                    to: "move".into(),
                    conditions: vec![condition.clone()],
                    ..Default::default()
                });
            asset
                .transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "idle".into(),
                    to: "walk".into(),
                    conditions: vec![condition],
                    ..Default::default()
                });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.0);
        assert_eq!(
            world.animators[0]
                .machine
                .as_ref()
                .unwrap()
                .current
                .as_deref(),
            Some("walk"),
            "idle→walk победил *→move"
        );

        let mut world = world_with_machine();
        world.machines.get_mut(&4242).unwrap().transitions.push(
            crate::anim_machine::MachineTransition {
                from: "*".into(),
                to: "idle".into(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "go".into(),
                    op: crate::anim_machine::MachineCondOp::Eq,
                    value: crate::anim_machine::MachineParamValue::Bool(true),
                }],
                ..Default::default()
            },
        );
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.25);
        let pb = world.animators[0].machine.as_ref().unwrap();
        assert_eq!(pb.current.as_deref(), Some("idle"));
        assert_eq!(pb.previous, None, "self-transition не выполнялся");
    }

    /// G: прерывание A→B новой записью C не меняет позу и времена уже
    /// активных клипов в момент команды; новая цель начинается с нулевого веса.
    #[test]
    fn machine_interruption_preserves_pose_and_clip_times() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            let mut move_entry = asset.entries[0].clone();
            move_entry.name = "move".into();
            move_entry.clip = "move".into();
            asset.entries.push(move_entry);
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.play_machine_anim(entity, "walk");
        world.update(0.25);
        let pose = |world: &World| {
            let skin = world
                .meshes
                .skin_of(world.instances[0].instance.mesh)
                .unwrap();
            let mut out = vec![glam::Mat4::IDENTITY; 2];
            world.animators[0].controller.evaluate(
                &skin.clips,
                &skin.blend_spaces,
                &skin.skeleton,
                &mut out,
            );
            out
        };
        let before = pose(&world);
        let times: Vec<(usize, f32, f32)> = world.animators[0].controller.layers()[0]
            .controller
            .active_clips()
            .iter()
            .map(|a| (a.clip, a.time, a.weight))
            .collect();
        world.play_machine_anim(entity, "move");
        assert_eq!(pose(&world), before, "команда перехода не дёргает позу");
        let active = &world.animators[0].controller.layers()[0].controller;
        for (clip, time, weight) in times {
            let a = active
                .active_clips()
                .iter()
                .find(|a| a.clip == clip)
                .unwrap();
            assert_eq!(a.time, time, "время клипа {clip} не сброшено");
            assert_eq!(a.weight, weight, "вес клипа {clip} не скачет");
        }
        let move_clip = active.active_clips().iter().find(|a| a.clip == 2).unwrap();
        assert_eq!(move_clip.weight, 0.0, "новая запись входит с нуля");
    }

    /// G: обратное прерывание A→B→A разворачивает существующие фейды от
    /// текущих весов, не дублирует A и не сбрасывает его таймлайн.
    #[test]
    fn machine_interruption_reverses_existing_clip_without_restart() {
        let mut world = world_with_machine();
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.play_machine_anim(entity, "walk");
        world.update(0.25);
        let before = world.animators[0].controller.layers()[0]
            .controller
            .active_clips()
            .iter()
            .find(|a| a.clip == 0)
            .map(|a| (a.time, a.weight))
            .unwrap();
        world.play_machine_anim(entity, "idle");
        let active = &world.animators[0].controller.layers()[0].controller;
        let idle: Vec<_> = active
            .active_clips()
            .iter()
            .filter(|a| a.clip == 0)
            .collect();
        assert_eq!(idle.len(), 1);
        assert_eq!((idle[0].time, idle[0].weight), before);
        world.update(0.25);
        let active = &world.animators[0].controller.layers()[0].controller;
        let idle = active.active_clips().iter().find(|a| a.clip == 0).unwrap();
        assert!(
            idle.weight > before.1 && idle.weight < 1.0,
            "фейд развернулся от текущего веса: было {:?}, стало {}",
            before,
            idle.weight
        );
    }

    /// G: при A→B→C одновременно гаснут A и B по РАЗНЫМ оверрайдам;
    /// старый A не наследует параметры текущего B.
    #[test]
    fn machine_interruption_keeps_per_source_transition_overrides() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            let mut move_entry = asset.entries[0].clone();
            move_entry.name = "move".into();
            move_entry.clip = "move".into();
            asset.entries.push(move_entry);
            for (from, fade) in [("idle", 2.0), ("walk", 0.5)] {
                asset
                    .transitions
                    .push(crate::anim_machine::MachineTransition {
                        from: from.into(),
                        to: "move".into(),
                        fade: Some(fade),
                        curve: vec![(0.0, 0.0), (1.0, 1.0)],
                        ..Default::default()
                    });
            }
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.play_machine_anim(entity, "walk");
        world.update(0.25);
        world.play_machine_anim(entity, "move");
        world.update(0.25);
        let weight = |clip| {
            world.animators[0].controller.layers()[0]
                .controller
                .active_clips()
                .iter()
                .find(|a| a.clip == clip)
                .map(|a| a.weight)
                .unwrap()
        };
        assert!((weight(0) - 0.65625).abs() < 1e-4, "A: fade 2 c");
        assert!((weight(1) - 0.125).abs() < 1e-4, "B: fade 0.5 c");
    }

    /// G: внешний источник на слое машины всегда гаснет дефолтом и не
    /// наследует fade/curve текущего машинного перехода.
    #[test]
    fn machine_foreign_source_ignores_transition_override() {
        let mut world = world_with_machine();
        {
            let asset = world.machines.get_mut(&4242).unwrap();
            let mut move_entry = asset.entries[0].clone();
            move_entry.name = "move".into();
            move_entry.clip = "move".into();
            asset.entries.push(move_entry);
            asset
                .transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "idle".into(),
                    to: "move".into(),
                    fade: Some(2.0),
                    curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    ..Default::default()
                });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.animators[0]
            .controller
            .layer_mut(0)
            .unwrap()
            .controller
            .play_space_full(0, 0.0, graphon_render::anim::BlendCurve::Linear);
        world.play_machine_anim(entity, "move");
        world.update(0.15);
        let foreign = world.animators[0].controller.layers()[0]
            .controller
            .active_spaces()
            .iter()
            .find(|s| s.space == 0)
            .unwrap();
        assert!(
            (foreign.weight - 0.5).abs() < 1e-4,
            "foreign: 0.3 c Smoothstep, а не override 2 c: {}",
            foreign.weight
        );
    }

    /// Этап H: вложенная машина имеет собственные current/params и условные
    /// переходы; события несут путь состояния, выход родителя удаляет child.
    #[test]
    fn machine_nested_child_transitions_events_and_parent_exit() {
        let mut world = world_with_machine();
        let child_uid = 5252;
        let mut child = crate::anim_machine::MachineAsset::new_empty();
        let root_entries = world.machines.get(&4242).unwrap().entries.clone();
        let mut child_idle = root_entries[0].clone();
        child_idle.name = "child_idle".into();
        child_idle.clip = "walk".into();
        child_idle.fade_in = 0.0;
        child_idle.markers.push(crate::anim_machine::MachineMarker {
            name: "шаг".into(),
            at: 0.5,
        });
        let mut child_walk = root_entries[1].clone();
        child_walk.name = "child_walk".into();
        child_walk.clip = "move".into();
        child_walk.fade_in = 0.0;
        child.entries = vec![child_idle, child_walk];
        child.params.push(crate::anim_machine::MachineParam {
            name: "go".into(),
            value: crate::anim_machine::MachineParamValue::Bool(false),
        });
        child
            .transitions
            .push(crate::anim_machine::MachineTransition {
                from: "child_idle".into(),
                to: "child_walk".into(),
                conditions: vec![crate::anim_machine::MachineCondition {
                    param: "go".into(),
                    op: crate::anim_machine::MachineCondOp::Eq,
                    value: crate::anim_machine::MachineParamValue::Bool(true),
                }],
                ..Default::default()
            });
        world.machines.insert(child_uid, child);
        world
            .machine_paths
            .insert(child_uid, "anims/__child.geam".into());
        {
            let root = world.machines.get_mut(&4242).unwrap();
            let mut nested = root.entries[0].clone();
            nested.name = "nested".into();
            nested.clip.clear();
            nested.submachine = Some(crate::anim_machine::MachineSubmachine {
                asset: "anims/__child.geam".into(),
                entry: "child_idle".into(),
            });
            root.entries.push(nested);
            root.transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "idle".into(),
                    to: "nested".into(),
                    fade: Some(2.0),
                    curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    ..Default::default()
                });
            root.transitions
                .push(crate::anim_machine::MachineTransition {
                    from: "nested".into(),
                    to: "idle".into(),
                    fade: Some(2.0),
                    curve: vec![(0.0, 0.0), (1.0, 1.0)],
                    conditions: vec![crate::anim_machine::MachineCondition {
                        param: "leave".into(),
                        op: crate::anim_machine::MachineCondOp::Eq,
                        value: crate::anim_machine::MachineParamValue::Bool(true),
                    }],
                    ..Default::default()
                });
        }
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        world.play_machine_anim(entity, "nested");
        world.update(0.5);
        let idle_weight = world.animators[0].controller.layers()[0]
            .controller
            .active_clips()
            .iter()
            .find(|a| a.clip == 0)
            .map(|a| a.weight)
            .unwrap();
        assert!(
            (idle_weight - 0.75).abs() < 1e-4,
            "idle→nested использует оверрайд корня: {idle_weight}"
        );
        {
            let root = world.animators[0].machine.as_ref().unwrap();
            assert_eq!(root.current.as_deref(), Some("nested"));
            assert_eq!(
                root.child.as_deref().unwrap().current.as_deref(),
                Some("child_idle")
            );
        }
        assert!(world.play_events.iter().any(|e| matches!(
            e,
            crate::world::GameEvent::MachineMarker { entry, marker, .. }
                if entry == "nested/child_idle" && marker == "шаг"
        )));

        world.bg_set_machine_param_bool(entity, "go", true);
        world.update(0.0);
        let root = world.animators[0].machine.as_ref().unwrap();
        assert_eq!(
            root.child.as_deref().unwrap().current.as_deref(),
            Some("child_walk"),
            "параметр дошёл до дочернего условия"
        );
        world.bg_set_machine_param_bool(entity, "leave", true);
        world.update(0.0);
        let root = world.animators[0].machine.as_ref().unwrap();
        assert_eq!(root.current.as_deref(), Some("idle"));
        assert!(
            root.child.is_none(),
            "выход родителя снял вложенный runtime"
        );
        world.update(0.5);
        let move_weight = world.animators[0].controller.layers()[0]
            .controller
            .active_clips()
            .iter()
            .find(|a| a.clip == 2)
            .map(|a| a.weight)
            .unwrap();
        assert!(
            (move_weight - 0.75).abs() < 1e-4,
            "nested→idle использует оверрайд корня поверх fade_out листа: {move_weight}"
        );
    }

    /// Этап H: ссылка записи на собственный корневой ассет отклоняется как
    /// цикл, не создавая бесконечный playback.
    #[test]
    fn machine_nested_cycle_is_rejected() {
        let mut world = world_with_machine();
        let template = world.machines.get(&4242).unwrap().entries[0].clone();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                submachine: Some(crate::anim_machine::MachineSubmachine {
                    asset: "anims/__test.geam".into(),
                    entry: "cycle".into(),
                }),
                ..template
            });
        // Отдельно нормализуем имя после конструктора с struct update.
        let entry = world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .last_mut()
            .unwrap();
        entry.name = "cycle".into();
        entry.clip.clear();
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "cycle");
        assert!(world.animators[0]
            .machine
            .as_ref()
            .unwrap()
            .current
            .is_none());
    }

    /// Этап E: маркер записи стреляет по пересечению времени границей
    /// кадра — один раз на проход (не-луп на клампе конца не дублирует);
    /// у лупа — каждый круг, включая wrap. Первый кадр видения клипа:
    /// prev=0, маркер в (0, t] стреляет сразу.
    #[test]
    fn machine_marker_fires_on_crossing() {
        let mut world = world_with_machine();
        {
            let a = world.machines.get_mut(&4242).unwrap();
            a.entries
                .iter_mut()
                .find(|e| e.name == "walk")
                .unwrap()
                .markers
                .push(crate::anim_machine::MachineMarker {
                    name: "удар".into(),
                    at: 0.5,
                });
            a.entries
                .iter_mut()
                .find(|e| e.name == "idle")
                .unwrap()
                .markers
                .push(crate::anim_machine::MachineMarker {
                    name: "шаг".into(),
                    at: 0.5,
                });
        }
        let entity = world.instances[0].id;
        let markers_of = |world: &World, entry: &str| {
            world
                .play_events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        crate::world::GameEvent::MachineMarker { entity: id, entry: en, .. }
                            if *id == entity && en == entry
                    )
                })
                .count()
        };
        // Не-луп walk (1 c): маркер на 0.5 с.
        world.play_machine_anim(entity, "walk");
        world.update(0.4);
        assert_eq!(markers_of(&world, "walk"), 0, "0.4 c: маркер не достигнут");
        world.update(0.2); // 0.4 → 0.6: пересекли 0.5
        assert_eq!(
            markers_of(&world, "walk"),
            1,
            "пересечение 0.5 с — одно событие"
        );
        world.update(0.5); // кламп на конце: повторов нет
        assert_eq!(
            markers_of(&world, "walk"),
            1,
            "кламп конца не дублирует маркер"
        );
        // Луп idle (1 c): каждый круг. Вход с walk: walk гаснет 1 c, idle
        // входит 1 c — оба в стеке; детект идёт по активным, вес не важен.
        world.play_machine_anim(entity, "idle");
        world.update(0.5); // idle 0 → 0.5: первый круг (первый кадр видения)
        assert_eq!(markers_of(&world, "idle"), 1, "первый круг лупа");
        world.update(0.4); // 0.5 → 0.9: маркер позади
        assert_eq!(markers_of(&world, "idle"), 1, "0.9: повтора нет");
        world.update(0.7); // 0.9 → 0.6 (wrap): пересекли 0.5 по wrap
        assert_eq!(markers_of(&world, "idle"), 2, "второй круг лупа по wrap");
    }

    /// Этап E: повторный вход в запись перевооружает маркер: клип выпал
    /// из стека (книжка seen чистится до активных) — следующий вход
    /// стреляет по новой.
    #[test]
    fn machine_marker_reentry_refires() {
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .iter_mut()
            .find(|e| e.name == "walk")
            .unwrap()
            .markers
            .push(crate::anim_machine::MachineMarker {
                name: "удар".into(),
                at: 0.5,
            });
        let entity = world.instances[0].id;
        let markers = |world: &World| {
            world
                .play_events
                .iter()
                .filter(|e| {
                    matches!(
                        e,
                        crate::world::GameEvent::MachineMarker { entity: id, entry, .. }
                            if *id == entity && entry == "walk"
                    )
                })
                .count()
        };
        world.play_machine_anim(entity, "walk");
        world.update(0.6);
        assert_eq!(markers(&world), 1, "первый проход");
        // Ушли в idle: walk гаснет (0.5 c) и выпадает из стека.
        world.play_machine_anim(entity, "idle");
        world.update(1.0);
        // Снова walk: первый кадр видения — маркер стреляет по новой.
        world.play_machine_anim(entity, "walk");
        world.update(0.6);
        assert_eq!(markers(&world), 2, "повторный вход дал второе срабатывание");
    }

    /// Этап E: клип-событие (AnimEvent) с клипа записи дублируется в шину
    /// с именем записи — фильтр ноды по именам, а не индексу клипа. Простой
    /// GameEvent::Anim при этом тоже приходит (разные варианты — разные ноды).
    #[test]
    fn machine_clip_event_routes_record_name() {
        let mut world = world_with_machine();
        // walk — клип 1 по хелперу: вешаем событие на 0.5 с.
        let mesh = world.instances[0].instance.mesh;
        std::sync::Arc::make_mut(&mut world.meshes)
            .skin_clips_mut(mesh)
            .unwrap()[1]
            .events
            .push(graphon_render::anim::AnimEvent {
                name: "шаг".into(),
                t: 0.5,
                t_end: 0.5,
                custom: String::new(),
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "walk");
        world.update(0.4);
        assert!(
            world
                .play_events
                .iter()
                .all(|e| !matches!(e, crate::world::GameEvent::MachineAnimEvent { .. })),
            "0.4 c: событие клипа ещё не достигнуто"
        );
        world.update(0.2); // пересекли 0.5
        assert!(
            world.play_events.iter().any(|e| {
                matches!(
                    e,
                    crate::world::GameEvent::MachineAnimEvent { entity: id, entry, event }
                        if *id == entity && entry == "walk" && event == "шаг"
                )
            }),
            "событие клипа несёт имя записи: {:?}",
            world.play_events
        );
        // Дубль-доставка простым Anim (индекс клипа) тоже на месте.
        assert!(
            world.play_events.iter().any(|e| {
                matches!(
                    e,
                    crate::world::GameEvent::Anim { entity: id, clip, .. }
                        if *id == entity && *clip == 1
                )
            }),
            "простой Anim тоже пришёл"
        );
    }

    /// Этап F4: параметр машины драйвит оси активного спейса-записи по
    /// имени оси: solve(p) в тике контроллера берёт свежие anim_params.
    /// Запись «loco» — 1D-спейс хелпера (ось «x» 0..1, сэмплы idle@0 /
    /// walk@1): x=0 → только idle, x=1 → только walk, x=0.5 → пополам.
    #[test]
    fn machine_space_axis_driven_by_param() {
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                name: "loco".into(),
                clip: "loco".into(), // имя спейса из хелпера
                looped: true,
                fade_in: 1.0,
                fade_in_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                fade_out: 0.5,
                fade_out_curve: vec![(0.0, 0.0), (1.0, 1.0)],
                next: None,
                root_motion: true,
                submachine: None,
                markers: Vec::new(),
            });
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .params
            .push(crate::anim_machine::MachineParam {
                name: "x".into(),
                value: crate::anim_machine::MachineParamValue::F32(0.0),
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "idle");
        world.update(1.0); // idle полный
        world.play_machine_anim(entity, "loco");
        world.update(1.0); // спейс полный; ось «x» = 0 (дефолт параметра)
        let weights = |world: &World| {
            world.animators[0].controller.layers()[0]
                .controller
                .active_spaces()[0]
                .sample_weights
                .clone()
        };
        let w = weights(&world);
        assert!(
            (w[0] - 1.0).abs() < 1e-4 && w[1] < 1e-4,
            "x=0: сэмпл idle (0) с полным весом: {w:?}"
        );
        world.bg_set_machine_param_f32(entity, "x", 1.0);
        world.update(0.0); // sync до тика: solve пересчитает веса
        let w = weights(&world);
        assert!(
            w[0] < 1e-4 && (w[1] - 1.0).abs() < 1e-4,
            "x=1: сэмпл walk (1) с полным весом: {w:?}"
        );
        world.bg_set_machine_param_f32(entity, "x", 0.5);
        world.update(0.0);
        let w = weights(&world);
        assert!(
            (w[0] - 0.5).abs() < 1e-4 && (w[1] - 0.5).abs() < 1e-4,
            "x=0.5: обратная lerp посередине: {w:?}"
        );
    }

    /// Этап F4: оси двигают только f32-параметры (bool с именем оси
    /// игнорируется), и только спейсы-записи — чужой спейс слоя (играет
    /// не запись машины) параметры машины не трогают.
    #[test]
    fn machine_space_axis_bool_and_foreign_ignored() {
        // Фаза 1: bool-параметр «x» у спейса-записи — ось не двигается.
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .entries
            .push(crate::anim_machine::MachineEntry {
                name: "loco".into(),
                clip: "loco".into(),
                looped: true,
                fade_in: 0.0,
                fade_in_curve: Vec::new(),
                fade_out: 0.5,
                fade_out_curve: Vec::new(),
                next: None,
                root_motion: true,
                submachine: None,
                markers: Vec::new(),
            });
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .params
            .push(crate::anim_machine::MachineParam {
                name: "x".into(),
                value: crate::anim_machine::MachineParamValue::Bool(true),
            });
        let entity = world.instances[0].id;
        world.play_machine_anim(entity, "loco");
        world.update(0.0);
        let w = &world.animators[0].controller.layers()[0]
            .controller
            .active_spaces()[0]
            .sample_weights;
        assert!(
            (w[0] - 1.0).abs() < 1e-4 && w[1] < 1e-4,
            "bool-параметр ось не двигает: {w:?}"
        );
        // Фаза 2: f32-параметр «x», но спейс ЧУЖОЙ (играет напрямую из
        // контроллера, записи с источником «loco» нет) — ось не тронута.
        let mut world = world_with_machine();
        world
            .machines
            .get_mut(&4242)
            .unwrap()
            .params
            .push(crate::anim_machine::MachineParam {
                name: "x".into(),
                value: crate::anim_machine::MachineParamValue::F32(1.0),
            });
        world.animators[0].controller.play_space(0, 0, 0.0);
        world.update(0.0);
        let w = &world.animators[0].controller.layers()[0]
            .controller
            .active_spaces()[0]
            .sample_weights;
        assert!(
            (w[0] - 1.0).abs() < 1e-4 && w[1] < 1e-4,
            "чужой спейс: параметр машины до оси не дошёл: {w:?}"
        );
    }

    /// Персист назначенной машины (.geam): пикер инспектора назначает
    /// set_machine → author пишет animation_machine в объект сцены; снятие
    /// стирает. Файл + .meta убираем за собой.
    #[test]
    fn assigned_machine_persists_to_scene() {
        let mut world = World::from_scene_in(
            &crate::scene::SceneData::demo(),
            &crate::asset_ids::AssetRegistry::empty(),
        );
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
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
            clips: std::sync::Arc::new(vec![]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "мини".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        let cwd_asset = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .join("anims/__machine_persist.geam");
        std::fs::create_dir_all(cwd_asset.parent().unwrap()).unwrap();
        let text =
            serde_yaml_ng::to_string(&crate::anim_machine::MachineAsset::new_empty()).unwrap();
        std::fs::write(&cwd_asset, text).unwrap();
        let rel = "anims/__machine_persist.geam";
        let name = world.instances[0].name.clone();

        world.set_machine(0, rel).expect("назначение машины");
        let scene = crate::scene::SceneData::from_world(&world);
        let obj = scene.objects.iter().find(|o| o.name == name).unwrap();
        assert_eq!(
            obj.animation_machine.as_ref().map(|g| g.path.as_str()),
            Some(rel),
            "назначенная .geam пишется в объект сцены"
        );
        world.clear_machine(0);
        let scene = crate::scene::SceneData::from_world(&world);
        let obj = scene.objects.iter().find(|o| o.name == name).unwrap();
        assert!(
            obj.animation_machine.is_none(),
            "снятие стирает поле из объекта сцены"
        );
        let _ = std::fs::remove_file(&cwd_asset);
        let _ = std::fs::remove_file(crate::asset_ids::meta_path_of(&cwd_asset));
    }
}
