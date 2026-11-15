//! Библиотека анимационных машин .geam в мире: ленивая загрузка по uid
//! (по образцу NLA, world/nla.rs) — назначение аниматору (поле сцены
//! `animation_machine`) и ноды «Машина: играть/остановить» догружают
//! ассет при первом обращении; повторный вызов перечитывает файл (сейв
//! окна, вотчер).
//!
//! Семантика перехода (пассивный список, логику дают скрипты): «играть
//! запись X» = цель входит в стек базового слоя по СВОЕЙ кривой fade_in,
//! остальные активные клипы гаснут каждый по СВОЕЙ кривой fade_out.
//! Клип без записи в машине гаснет дефолтом (FOREIGN_FADE_OUT_SEC,
//! Smoothstep — как нода «Играть клип»). Не-луп по концу держит последний
//! кадр. Методы двухфазные: план перехода собирается по &self, затем
//! применяется к аниматору по &mut — иначе borrowck не пускает резолв
//! клипа (нужен &self) под мутабельным аниматором.

use graphon_render::anim::BlendCurve;

use super::graph_rel_key;
use super::{MachinePlayback, World};

/// Фейд одного источника стека (клип или спейс) — элемент плана перехода.
pub(crate) enum MachineFade {
    Clip(usize, f32, BlendCurve),
    Space(usize, f32, BlendCurve),
}

/// Первая запись машины, чей источник — данный клип (спейсы не
/// совпадают: сравнивается только AnimSource::Clip). Общий резолв
/// детектов «клип → запись» (конец клипа, маркеры, события клипа).
fn entry_for_clip<'a>(
    asset: &'a crate::anim_machine::MachineAsset,
    skin: &graphon_render::mesh::SkinAsset,
    clip: usize,
) -> Option<&'a crate::anim_machine::MachineEntry> {
    asset
        .entries
        .iter()
        .find(|e| super::skin_source_resolved(skin, &e.clip) == Some(super::AnimSource::Clip(clip)))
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
) -> Vec<(usize, String, usize, Option<String>)> {
    let mut out = Vec::new();
    let Some(pb) = &animator.machine else {
        return out;
    };
    let Some(asset) = machines.get(&pb.asset) else {
        return out;
    };
    let Some(skin) = meshes.skin_of(animator.mesh) else {
        return out;
    };
    let Some(layer) = animator.controller.layers().get(asset.layer as usize) else {
        return out;
    };
    for a in layer.controller.active_clips() {
        if a.looping || pb.auto_fired.contains(&a.clip) {
            continue;
        }
        let Some(clip) = skin.clips.get(a.clip) else {
            continue;
        };
        // Не-луп держит время клампнутым на конце — без книжки auto_fired
        // условие было бы истинно каждый кадр.
        if clip.duration <= 0.0 || a.time < clip.duration - 1e-4 {
            continue;
        }
        // Первая запись, чей источник — этот клип (спейсы не доигрывают).
        let Some(entry) = entry_for_clip(asset, skin, a.clip) else {
            continue;
        };
        let next = entry.next.clone().filter(|n| {
            let same_clip = *n == entry.name
                || asset.entry(n).is_some_and(|ne| {
                    super::skin_source_resolved(skin, &ne.clip)
                        == Some(super::AnimSource::Clip(a.clip))
                });
            !same_clip
        });
        out.push((animator.instance, entry.name.clone(), a.clip, next));
    }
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
    // Фаза чтения: снапшот активных клипов слоя машины с маркерами записей.
    let snaps: Vec<(usize, f32, bool, String, Vec<(String, f32)>)> = {
        let Some(pb) = &animator.machine else {
            return Vec::new();
        };
        let Some(asset) = machines.get(&pb.asset) else {
            return Vec::new();
        };
        let Some(skin) = meshes.skin_of(animator.mesh) else {
            return Vec::new();
        };
        let Some(layer) = animator.controller.layers().get(asset.layer as usize) else {
            return Vec::new();
        };
        layer
            .controller
            .active_clips()
            .iter()
            .filter_map(|a| {
                let entry = entry_for_clip(asset, skin, a.clip)?;
                if entry.markers.is_empty() {
                    return None;
                }
                Some((
                    a.clip,
                    a.time,
                    a.looping,
                    entry.name.clone(),
                    entry
                        .markers
                        .iter()
                        .map(|m| (m.name.clone(), m.at))
                        .collect(),
                ))
            })
            .collect()
    };
    // Фаза записи: пересечения + книжка seen (только активные клипы).
    let mut out = Vec::new();
    let inst = animator.instance;
    let Some(pb) = animator.machine.as_mut() else {
        return out;
    };
    pb.marker_seen
        .retain(|clip, _| snaps.iter().any(|s| s.0 == *clip));
    for (clip, time, looping, entry_name, markers) in snaps {
        let prev = pb.marker_seen.get(&clip).copied().unwrap_or(0.0);
        for (name, at) in markers {
            if marker_crossed(prev, time, at, looping) {
                out.push((inst, entry_name.clone(), name));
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
        let Some(pb) = &animator.machine else {
            return;
        };
        let Some(asset) = machines.get(&pb.asset) else {
            return;
        };
        let Some(skin) = meshes.skin_of(animator.mesh) else {
            return;
        };
        let Some(layer) = animator.controller.layers().get(asset.layer as usize) else {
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
    let pb = animator.machine.as_ref()?;
    let asset = machines.get(&pb.asset)?;
    if fired.layer != asset.layer as usize {
        return None;
    }
    let skin = meshes.skin_of(animator.mesh)?;
    let layer = animator.controller.layers().get(asset.layer as usize)?;
    if !layer
        .controller
        .active_clips()
        .iter()
        .any(|a| a.clip == fired.clip)
    {
        return None;
    }
    entry_for_clip(asset, skin, fired.clip).map(|e| e.name.clone())
}

/// Условные переходы графа состояний (Этап D): для каждого аниматора с
/// машиной — первая transitions-запись с непустыми `conditions`, чей from
/// равен текущему состоянию и все условия истинны против рантайм-параметров
/// playback. Возвращает (инстанс, to). Свободная функция — тот borrow-
/// паттерн, что у machine_ended_clips.
pub(crate) fn machine_transition_requests(
    machines: &std::collections::HashMap<u64, crate::anim_machine::MachineAsset>,
    animators: &[super::Animator],
) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    for animator in animators {
        let Some(pb) = &animator.machine else {
            continue;
        };
        let Some(cur) = &pb.current else {
            continue;
        };
        let Some(asset) = machines.get(&pb.asset) else {
            continue;
        };
        let hit = asset.transitions.iter().find(|t| {
            !t.conditions.is_empty()
                && t.from == *cur
                && t.conditions.iter().all(|c| {
                    pb.params
                        .get(&c.param)
                        .is_some_and(|v| v.check(c.op, &c.value))
                })
        });
        if let Some(t) = hit {
            out.push((animator.instance, t.to.clone()));
        }
    }
    out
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

    /// Назначить машину аниматору инстанса (индекс в `instances`): загружает
    /// ассет (уже загружен — тот же uid), досоздаёт слои до `asset.layer`
    /// (Этап D) и вешает привязку с рантайм-параметрами по дефолтам ассета
    /// (сброс current/params — повторное назначение тоже).
    pub fn set_machine(&mut self, instance: usize, rel: &str) -> Result<(), String> {
        let uid = match self.machine_uid_of(rel) {
            Some(uid) => uid,
            None => self.load_machine_asset(rel)?,
        };
        let layer = self
            .machines
            .get(&uid)
            .map(|a| a.layer as usize)
            .unwrap_or(0);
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
        let mut pb = MachinePlayback::new(uid);
        if let Some(asset) = self.machines.get(&uid) {
            for p in &asset.params {
                pb.params.insert(p.name.clone(), p.value);
            }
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

    /// «Машина: играть»: запись `entry_name` входит в стек СЛОЯ МАШИНЫ
    /// (`asset.layer`, 0 = база) по своей кривой fade_in; остальные активные
    /// клипы/спейсы слоя гаснут каждый по своей кривой fade_out (контент без
    /// записи — дефолт FOREIGN_FADE_OUT_SEC). Цель — id сущности; не
    /// резолвится запись/источник/аниматор — warn, no-op.
    pub fn play_machine_anim(&mut self, id: u64, entry_name: &str) {
        let plan = {
            let Some(asset) = self.machine_asset_of(id, entry_name) else {
                return;
            };
            self.machine_fade_plan(id, asset, entry_name)
        };
        self.apply_machine_plan(id, plan);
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
        let plan = self.machine_fade_plan(id, asset, entry_name);
        self.apply_machine_plan(id, plan);
    }

    /// Применение плана перехода: фейды остальных, затем вход цели по
    /// своей кривой. План — владение, заём ассета закрыт до &mut. Записывает
    /// текущее состояние playback (граф состояний, Этап D).
    fn apply_machine_plan(
        &mut self,
        id: u64,
        plan: Option<(
            super::AnimSource,
            crate::anim_machine::MachineEntry,
            usize,
            Vec<MachineFade>,
        )>,
    ) {
        let Some((source, entry, layer, fades)) = plan else {
            return;
        };
        // Этап C: глобальный темп кроссфейдов (slow-mo/хит-стоп) — те же
        // кривые, длительности × множитель (0 — мгновенный срез).
        let scale = self.machine_fade_scale.max(0.0);
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        let Some(l) = animator.controller.layer_mut(layer) else {
            return;
        };
        for fade in fades {
            match fade {
                MachineFade::Clip(clip, dur, curve) => {
                    l.controller.stop_curved(clip, dur * scale, curve);
                }
                MachineFade::Space(space, dur, curve) => {
                    l.controller.stop_space_curved(space, dur * scale, curve);
                }
            }
        }
        match source {
            super::AnimSource::Clip(clip_idx) => {
                l.controller.play_full(
                    clip_idx,
                    entry.fade_in * scale,
                    entry.fade_in_blend(),
                    entry.looped,
                );
            }
            // Спейс-записи loop-only (решение Этапа D): кривая входа —
            // fade_in записи, луп — всегда.
            super::AnimSource::Space(space_idx) => {
                l.controller.play_space_full(
                    space_idx,
                    entry.fade_in * scale,
                    entry.fade_in_blend(),
                );
            }
        }
        // Этап B: повторный вход клипа перевооружает детект конца — иначе
        // старая отметка сожгла бы авто-переход навсегда (комбо-рестарт).
        // Этап D: текущее состояние — имя вошедшей записи.
        if let Some(pb) = &mut animator.machine {
            if let Some(clip_idx) = source.clip_idx() {
                pb.auto_fired.retain(|&c| c != clip_idx);
            }
            pb.current = Some(entry.name.clone());
        }
    }

    /// Применение авто-перехода по концу (Этап B): отметка клипа в книжке
    /// playback (детект — раз на «включение») + вход в запись next, если
    /// есть. Вызывается после цикла аниматоров — play_machine_anim
    /// берёт `&mut self`.
    pub(crate) fn machine_apply_auto_next(
        &mut self,
        instance: usize,
        clip: usize,
        next: &Option<String>,
    ) {
        if let Some(pb) = self
            .animators
            .iter_mut()
            .find(|a| a.instance == instance)
            .and_then(|a| a.machine.as_mut())
        {
            if !pb.auto_fired.contains(&clip) {
                pb.auto_fired.push(clip);
            }
        }
        if let Some(next) = next {
            let Some(entity) = self.instances.get(instance).map(|o| o.id) else {
                return;
            };
            self.play_machine_anim(entity, next);
        }
    }

    /// Привязанный ассет машины аниматора сущности. Нет привязки/ассета —
    /// warn (с именем записи для контекста), None.
    fn machine_asset_of(
        &self,
        id: u64,
        entry_name: &str,
    ) -> Option<&crate::anim_machine::MachineAsset> {
        let idx = self.instances.iter().position(|o| o.id == id)?;
        let Some(animator) = self.animators.iter().find(|a| a.instance == idx) else {
            return None;
        };
        let Some(playback) = &animator.machine else {
            log::warn!("behavior: машина «{entry_name}»: цели {id} не назначена машина");
            return None;
        };
        let Some(asset) = self.machines.get(&playback.asset) else {
            log::warn!(
                "behavior: машина «{entry_name}»: ассет {} не загружен",
                playback.asset
            );
            return None;
        };
        Some(asset)
    }

    /// «Машина: остановить»: запись гаснет весом →0 по своей кривой
    /// fade_out (остальные активные не трогаем; темп — machine_fade_scale).
    /// Клип-запись гасит клип, спейс-запись — спейс (Этап D).
    pub fn stop_machine_anim(&mut self, id: u64, entry_name: &str) {
        // Фаза чтения: резолв записи и её источника.
        let (source, dur, curve) = {
            let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
                return;
            };
            let Some(animator) = self.animators.iter().find(|a| a.instance == idx) else {
                return;
            };
            let Some(playback) = &animator.machine else {
                return;
            };
            let Some(asset) = self.machines.get(&playback.asset) else {
                return;
            };
            let Some(entry) = asset.entry(entry_name) else {
                log::warn!("behavior: машина «{entry_name}»: записи нет");
                return;
            };
            let Some(source) = self.machine_source_of(id, &entry.clip) else {
                return;
            };
            (
                source,
                entry.fade_out * self.machine_fade_scale.max(0.0),
                entry.fade_out_blend(),
            )
        };
        // Фаза записи: гасим в слое машины.
        let Some(idx) = self.instances.iter().position(|o| o.id == id) else {
            return;
        };
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == idx) else {
            return;
        };
        let layer = self
            .machines
            .get(&animator.machine.as_ref().map(|p| p.asset).unwrap_or(0))
            .map(|a| a.layer as usize)
            .unwrap_or(0);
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

    /// План перехода «играть запись»: (источник цели, запись, слой машины,
    /// фейды остальных активных клипов/спейсов слоя по ИХ fade_out, с
    /// оверрайдом пары from→цель, Этап C). None — warn внутри, no-op.
    /// Ассет передаётся параметром: превью окна играет по черновику,
    /// не сохранённому в мир.
    fn machine_fade_plan(
        &self,
        id: u64,
        asset: &crate::anim_machine::MachineAsset,
        entry_name: &str,
    ) -> Option<(
        super::AnimSource,
        crate::anim_machine::MachineEntry,
        usize,
        Vec<MachineFade>,
    )> {
        let idx = self.instances.iter().position(|o| o.id == id)?;
        let animator = self.animators.iter().find(|a| a.instance == idx)?;
        let Some(entry) = asset.entry(entry_name) else {
            log::warn!("behavior: машина «{entry_name}»: записи нет");
            return None;
        };
        let source = self.machine_source_of(id, &entry.clip)?;
        let layer = asset.layer as usize;
        let l = animator.controller.layers().get(layer)?;
        let skin = self.meshes.skin_of(animator.mesh);
        // Остальные активные источники слоя — каждый по своей кривой;
        // кривая/длительность выхода — оверрайдом пары (from→цель, Этап C),
        // иначе дефолтом записи from.
        let mut fades: Vec<MachineFade> = Vec::new();
        for a in l.controller.active_clips() {
            if Some(a.clip) == source.clip_idx() {
                continue;
            }
            let name = skin
                .and_then(|s| s.clips.get(a.clip))
                .map(|c| c.name.as_str())
                .unwrap_or("");
            let (dur, curve) = self.source_fade_out(asset, name, &entry.name);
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
            let (dur, curve) = self.source_fade_out(asset, name, &entry.name);
            fades.push(MachineFade::Space(s.space, dur, curve));
        }
        Some((source, entry.clone(), layer, fades))
    }

    /// Фейд выхода источника стека (по его имени — клипа или спейса) при
    /// входе в запись `to_name`: оверрайд пары from→to (Этап C) поверх
    /// дефолта — СВОЕЙ записи машины (её fade_out; запись ищется по имени
    /// источника — клип или спейс), чужой контент — FOREIGN_FADE_OUT_SEC +
    /// Smoothstep.
    fn source_fade_out(
        &self,
        asset: &crate::anim_machine::MachineAsset,
        source_name: &str,
        to_name: &str,
    ) -> (f32, BlendCurve) {
        let own = if source_name.is_empty() {
            None
        } else {
            asset.entries.iter().find(|e| e.clip == source_name)
        };
        match own {
            Some(e) => {
                let (mut dur, mut curve) = (e.fade_out, e.fade_out_blend());
                if let Some(t) = asset.transition(&e.name, to_name) {
                    dur = t.fade.unwrap_or(dur);
                    if !t.curve.is_empty() {
                        curve = t.blend();
                    }
                }
                (dur, curve)
            }
            None => (FOREIGN_FADE_OUT_SEC, BlendCurve::Smoothstep),
        }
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
            pb.params.insert(name.to_string(), v);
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
mod tests {
    use super::*;

    /// Мини-мир: демо-инстанс с двухджойнтовым скином (idle/walk), машина
    /// с записями на оба клипа (разные кривые входа/выхода), назначена.
    fn world_with_machine() -> World {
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
            },
        );
        world.update(1.0); // idle догорел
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
