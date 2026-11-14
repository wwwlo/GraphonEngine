//! Рукава exec_node: действия по группам нод (этап R12: механический
//! вынос из exec.rs без изменения логики). Диспетчер — `exec_node`.
use super::*;

/// Контекст исполнения exec-ноды: ссылки, общие для всех рукавов
/// (мир, план, рантайм, контекст кадра). Заменяет парад из 6+ аргументов.
pub(crate) struct ExecCx<'a> {
    pub world: &'a mut World,
    pub self_id: u64,
    pub plan: &'a BgPlan,
    pub rt: &'a mut BgRuntime,
    pub ctx: &'a BgCtx<'a>,
    pub other: u64,
}

impl ExecCx<'_> {
    /// Продолжение действия (exec-выход «далее», порт 0).
    fn next(&mut self, node_id: u64) {
        walk(
            self.world, self.self_id, self.plan, self.rt, self.ctx, self.other, node_id, 0,
        );
    }
}

/// Поток: Branch, Sequence, Delay.
pub(crate) fn exec_flow(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::Branch => {
            let cond = eval_in_bool(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            walk(
                cx.world,
                cx.self_id,
                cx.plan,
                cx.rt,
                cx.ctx,
                cx.other,
                node_id,
                if cond { 0 } else { 1 },
            );
        }
        BgNodeKind::Sequence => {
            cx.next(node_id);
            cx.next_at(node_id, 1);
        }
        // Latent: продолжение (порт 0) созреет через seconds игрового времени.
        BgNodeKind::Delay { seconds } => {
            let wait = seconds.max(0.0);
            cx.rt.pending.push((cx.ctx.play_time + wait, node_id));
            if cx.ctx.trace {
                cx.rt
                    .trace
                    .push(cx.ctx.play_time, node_id, BgTraceEventKind::DelaySchedule(wait));
            }
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Трансформы и позиционирование: Translate, Rotate, SetEnabled,
/// SetPosition, CameraLookAt, MoveCharacter.
pub(crate) fn exec_transform(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::Translate => {
            let d = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_translate(cx.self_id, glam::vec3(d[0], d[1], d[2]));
            cx.next(node_id);
        }
        BgNodeKind::Rotate => {
            let d = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_rotate(cx.self_id, glam::vec3(d[0], d[1], d[2]));
            cx.next(node_id);
        }
        BgNodeKind::SetEnabled => {
            let value = eval_in_bool(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world
                .bg_set_enabled(if target == 0 { cx.self_id } else { target }, value);
            cx.next(node_id);
        }
        BgNodeKind::SetPosition => {
            let pos = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world.bg_set_position(
                if target == 0 { cx.self_id } else { target },
                glam::vec3(pos[0], pos[1], pos[2]),
            );
            cx.next(node_id);
        }
        BgNodeKind::CameraLookAt => {
            let eye = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let at = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world.bg_camera_look_at(
                glam::vec3(eye[0], eye[1], eye[2]),
                glam::vec3(at[0], at[1], at[2]),
            );
            cx.next(node_id);
        }
        BgNodeKind::MoveCharacter => {
            let desired = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let radius = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let half_height = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let grounded = cx.world.bg_move_character(
                cx.self_id,
                glam::vec3(desired[0], desired[1], desired[2]),
                radius.max(1e-3),
                half_height.max(1e-3),
                cx.ctx.dt,
            );
            cx.rt.last_grounded = grounded.unwrap_or(false);
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Спавн: SpawnObject, SpawnLight. Позиция без входа — позиция сущности.
pub(crate) fn exec_spawn(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::SpawnObject {
            mesh,
            script,
            params,
            collider,
        } => {
            let pos = if cx.plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(
                    cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
                );
                glam::vec3(p[0], p[1], p[2])
            } else {
                cx.world.bg_self_pos(cx.self_id).unwrap_or(glam::Vec3::ZERO)
            };
            // Коллайдер (47): кинематическая капсула по масштабу ноды —
            // хитскан пуль в спавненного попадает, chase двигает её синком.
            let physics = if *collider {
                Some(graphon_physics::BodyParams {
                    kind: graphon_physics::BodyKind::Kinematic,
                    collider: graphon_physics::ColliderKind::Capsule,
                    mass: 1.0,
                    ..Default::default()
                })
            } else {
                None
            };
            let spawned = cx.world.spawn_gameplay_object(
                &format!("Скрипт: {mesh}"),
                mesh,
                crate::world::trs(pos, glam::Vec3::ZERO, glam::Vec3::ONE),
                physics,
            );
            if spawned != 0 {
                if let Some(path) = script {
                    if let Err(e) = cx.world.attach_behavior(spawned, path) {
                        cx.rt.warn_once("spawn-script", format!("спавн скрипта: {e}"));
                    }
                }
                // Стартовые значения переменных графа (боевой слой на
                // переменных: «hp» и прочие) — после назначения скрипта.
                if !params.is_empty() {
                    if script.is_none() {
                        cx.rt
                            .warn_once("spawn-params", "params без скрипта: нечего переопределять");
                    }
                    cx.world.bg_set_spawn_params(spawned, params);
                }
            }
            cx.next(node_id);
        }
        // Спавн света (анимация огней скриптом): позиция без входа —
        // позиция сущности (как у SpawnObject); id — в last_spawned,
        // выход «свет» читает его весь тик.
        BgNodeKind::SpawnLight => {
            let pos = if cx.plan.incoming_data.contains_key(&(node_id, 1)) {
                let p = eval_in_vec3(
                    cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
                );
                glam::vec3(p[0], p[1], p[2])
            } else {
                cx.world.bg_self_pos(cx.self_id).unwrap_or(glam::Vec3::ZERO)
            };
            let color = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let intensity = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let radius = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 4,
            );
            cx.rt.last_spawned = cx.world.spawn_gameplay_light(
                pos,
                glam::vec3(color[0], color[1], color[2]),
                intensity,
                radius,
            );
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Преследование (47): ближайший с тегом; дальше радиуса — идём
/// (капсула, фейсинг в bg_move_character), в радиусе — удар с
/// кулдауном attack_rate.
pub(crate) fn exec_chase(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::Chase {
        target_tag,
        include_children,
        speed,
        attack_range,
        attack_damage,
        attack_rate,
        radius,
        half_height,
        var,
    } = &node.kind
    else {
        unreachable!("фильтр диспетчера");
    };
    // Снимок ближайшей цели ДО &mut-действий (borrow). Кэшированный
    // запрос: Chase тикает каждый кадр, rescan сцены на агента дорог.
    let target = cx.world.bg_self_pos(cx.self_id).and_then(|from| {
        let mut best: Option<(u64, f32)> = None;
        for id in cx.world.find_by_tag_cached(target_tag, *include_children) {
            if let Some(p) = cx.world.bg_self_pos(id) {
                let d = (p - from).length();
                if best.map_or(true, |(_, bd)| d < bd) {
                    best = Some((id, d));
                }
            }
        }
        best
    });
    if let (Some(from), Some((target_id, dist))) = (cx.world.bg_self_pos(cx.self_id), target) {
        if dist > *attack_range {
            let to = cx
                .world
                .bg_self_pos(target_id)
                .map_or(glam::Vec3::ZERO, |p| p - from)
                .normalize_or_zero()
                * (*speed * cx.ctx.dt);
            cx.world
                .bg_move_character(cx.self_id, to, *radius, *half_height, cx.ctx.dt);
        } else {
            let cd = cx
                .rt
                .chase_cooldowns
                .get(&node_id)
                .copied()
                .unwrap_or(f32::NEG_INFINITY);
            if cx.ctx.play_time >= cd {
                bg_deal_damage(cx.world, target_id, *attack_damage, cx.self_id, var);
                cx.rt.chase_cooldowns
                    .insert(node_id, cx.ctx.play_time + (*attack_rate).max(0.01));
            }
        }
    }
    cx.next(node_id);
}

/// Навигация (55): идти к точке по навмешу. Первый пуск (или
/// сдвиг цели >0.2 м) строит путь; каждая активация — шаг
/// капсульным контроллером к текущей точке. Дошёл — exec
/// «прибыл» (порт 0), пути нет — «не удалось» (порт 1).
pub(crate) fn exec_move_to(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::MoveTo {
        radius,
        half_height,
        arrive,
    } = &node.kind
    else {
        unreachable!("фильтр диспетчера");
    };
    let t = eval_in_vec3(
        cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
    );
    let target = glam::vec3(t[0], t[1], t[2]);
    let speed = eval_in_f32(
        cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
    )
    .max(0.0);
    let pos = cx.world.bg_self_pos(cx.self_id).unwrap_or(glam::Vec3::ZERO);
    let stale = match cx.rt.paths.get(&node_id) {
        None => true,
        Some(st) => (st.target - target).length_squared() > 0.04,
    };
    if stale {
        match cx.world.nav_find_path(pos, target) {
            Some(wps) if !wps.is_empty() => {
                cx.rt.paths.insert(
                    node_id,
                    MoveToPathState {
                        target,
                        waypoints: wps,
                        idx: 0,
                    },
                );
            }
            _ => {
                cx.rt.paths.remove(&node_id);
                cx.next_at(node_id, 1);
                return;
            }
        }
    }
    let mut arrived = false;
    if let Some(st) = cx.rt.paths.get_mut(&node_id) {
        let wp = st.waypoints[st.idx];
        let dx = wp.x - pos.x;
        let dz = wp.z - pos.z;
        let d = (dx * dx + dz * dz).sqrt();
        if d <= (*arrive).max(0.05) {
            if st.idx + 1 == st.waypoints.len() {
                arrived = true;
            } else {
                st.idx += 1;
            }
        } else if d > 1e-6 {
            // Горизонтальный шаг; вертикаль — за контроллером
            // (гравитация/склоны/ступеньки в bg_move_character).
            let step = glam::vec3(dx / d, 0.0, dz / d) * (speed * cx.ctx.dt);
            cx.world
                .bg_move_character(cx.self_id, step, *radius, *half_height, cx.ctx.dt);
        }
    }
    if arrived {
        cx.rt.paths.remove(&node_id);
        cx.next(node_id);
    }
}

/// Ragdoll (В2-15): включить/выключить физ-куклу цели (флаг в теле
/// ноды; «цель» 0 = себя). Кукла строится в start_play только для нод
/// сцены с флагом ragdoll; 0 тел — нет физики/куклы → «не удалось».
pub(crate) fn exec_ragdoll(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::Ragdoll { active } = &node.kind else {
        unreachable!("фильтр диспетчера");
    };
    let target = eval_in_entity(
        cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
    );
    let n = cx
        .world
        .set_ragdoll_active(if target == 0 { cx.self_id } else { target }, *active);
    if n == 0 {
        cx.rt
            .warn_once("ragdoll", "ragdoll: у цели нет куклы (флаг ragdoll у ноды сцены?)");
        cx.next_at(node_id, 1);
        return;
    }
    cx.next(node_id);
}

/// Динамические теги: AddTag/RemoveTag — цель с входа «цель» (0 — себя),
/// тег — параметр ноды. Изменения сразу видны find_by_tag (World бампит
/// tag_version — кэш запросов инвалидируется).
pub(crate) fn exec_tag(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let (tag, add) = match &node.kind {
        BgNodeKind::AddTag { tag } => (tag, true),
        BgNodeKind::RemoveTag { tag } => (tag, false),
        _ => unreachable!("фильтр диспетчера"),
    };
    let target = eval_in_entity(
        cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
    );
    let who = if target == 0 { cx.self_id } else { target };
    if add {
        cx.world.add_tag(who, tag);
    } else {
        cx.world.remove_tag(who, tag);
    }
    cx.next(node_id);
}

/// Переменные и сервис: Destroy, SetVar, SetVarVec3, Log.
pub(crate) fn exec_vars(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::Destroy => {
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            // Отложенно до конца тика (play_remove): свой OnDeath и хвосты
            // веток доживают кадр, удаление сразу их оборвало бы.
            cx.world
                .play_remove
                .push(if target == 0 { cx.self_id } else { target });
            // Продолжение легально: действия по уничтоженной цели — мимо.
            cx.next(node_id);
        }
        BgNodeKind::SetVar { var } => {
            let value = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.rt.set_var(cx.plan, var, BgValue::F32(value));
            cx.next(node_id);
        }
        BgNodeKind::SetVarVec3 { var } => {
            let value = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.rt.set_var(cx.plan, var, BgValue::Vec3(value));
            cx.next(node_id);
        }
        BgNodeKind::Log { text } => {
            log::info!("[скрипт] {text}");
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Анимация: PlayAnim, StopAnim, PlayMachineAnim, StopMachineAnim,
/// PlayNla, StopNla, PlaySection, JumpSection, PlayBlendSpace,
/// StopBlendSpace, SetAnimParam, SetLayerWeight, SetRootMotion.
pub(crate) fn exec_anim(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::PlayAnim { clip } => {
            let layer = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let fade = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            cx.world.bg_play_anim_str(
                if target == 0 { cx.self_id } else { target },
                clip,
                layer,
                fade,
            );
            cx.next(node_id);
        }
        BgNodeKind::StopAnim { clip } => {
            let fade = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world
                .bg_stop_anim_str(if target == 0 { cx.self_id } else { target }, clip, fade);
            cx.next(node_id);
        }
        // Машина: переход по кривым записи (.geam, назначена аниматору
        // цели). Фейды не портами — кривыми fade_in/fade_out записей.
        BgNodeKind::PlayMachineAnim { entry } => {
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_play_machine_anim(if target == 0 { cx.self_id } else { target }, entry);
            cx.next(node_id);
        }
        BgNodeKind::StopMachineAnim { entry } => {
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_stop_machine_anim(if target == 0 { cx.self_id } else { target }, entry);
            cx.next(node_id);
        }
        // Машина: назначить/снять привязку .geam по rel-пути (пустой путь —
        // снять). Битый/отсутствующий файл — warn, exec продолжается.
        BgNodeKind::SetMachine { path } => {
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_set_machine(if target == 0 { cx.self_id } else { target }, path);
            cx.next(node_id);
        }
        // Этап C: глобальный темп кроссфейдов машин (slow-mo/хит-стоп) —
        // те же кривые, длительности × множитель.
        BgNodeKind::SetMachineFade { scale } => {
            cx.world.machine_fade_scale = (*scale).max(0.0);
            cx.next(node_id);
        }
        // Этап D: параметры графа состояний — видны условиям переходов в
        // том же кадре (машина тикает до behavior-графов).
        BgNodeKind::SetMachineParamF32 { param } => {
            let value = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world.bg_set_machine_param_f32(
                if target == 0 { cx.self_id } else { target },
                param,
                value,
            );
            cx.next(node_id);
        }
        BgNodeKind::SetMachineParamBool { param } => {
            let value = eval_in_bool(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world.bg_set_machine_param_bool(
                if target == 0 { cx.self_id } else { target },
                param,
                value,
            );
            cx.next(node_id);
        }
        BgNodeKind::PlayNla { nla } => {
            let speed = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let id = if target == 0 { cx.self_id } else { target };
            cx.world.bg_play_nla(id, nla);
            if speed > 0.0 {
                if let Some(idx) = cx.world.instances.iter().position(|o| o.id == id) {
                    if let Some(pb) = cx
                        .world
                        .animators
                        .iter_mut()
                        .find(|a| a.instance == idx)
                        .and_then(|a| a.nla.as_mut())
                    {
                        pb.speed = speed;
                    }
                }
            }
            cx.next(node_id);
        }
        BgNodeKind::StopNla => {
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world
                .bg_stop_nla(if target == 0 { cx.self_id } else { target });
            cx.next(node_id);
        }
        BgNodeKind::PlaySection => {
            let section = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let layer = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            )
            .max(0.0) as usize;
            let fade = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 4,
            );
            cx.world.bg_play_section(
                if target == 0 { cx.self_id } else { target },
                section,
                layer,
                fade,
            );
            cx.next(node_id);
        }
        BgNodeKind::JumpSection => {
            let section = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let layer = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            )
            .max(0.0) as usize;
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            cx.world.bg_jump_section(
                if target == 0 { cx.self_id } else { target },
                section,
                layer,
            );
            cx.next(node_id);
        }
        BgNodeKind::PlayBlendSpace => {
            let space = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let layer = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            )
            .max(0.0) as usize;
            let fade = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 4,
            );
            cx.world.bg_play_blend_space(
                if target == 0 { cx.self_id } else { target },
                space,
                layer,
                fade,
            );
            cx.next(node_id);
        }
        BgNodeKind::StopBlendSpace => {
            let space = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let fade = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            cx.world.bg_stop_blend_space(
                if target == 0 { cx.self_id } else { target },
                space,
                fade,
            );
            cx.next(node_id);
        }
        BgNodeKind::SetAnimParam => {
            let axis = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let value = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            cx.world
                .bg_set_anim_param(if target == 0 { cx.self_id } else { target }, axis, value);
            cx.next(node_id);
        }
        BgNodeKind::SetLayerWeight => {
            let layer = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )
            .max(0.0) as usize;
            let weight = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            cx.world.bg_set_anim_layer_weight(
                if target == 0 { cx.self_id } else { target },
                layer,
                weight,
            );
            cx.next(node_id);
        }
        BgNodeKind::SetRootMotion => {
            let on = eval_in_bool(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world
                .bg_set_root_motion(if target == 0 { cx.self_id } else { target }, on);
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Цели наведения: SetAimTarget, SetLookTarget, SetIkTarget. Цель — у
/// своей сущности; 0 или «вкл»=false — сброс (плавный отвод).
pub(crate) fn exec_targets(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let (on, at) = (
        eval_in_bool(
            cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
        ),
        eval_in_entity(
            cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
        ),
    );
    let target = if on && at != 0 { Some(at) } else { None };
    match &node.kind {
        BgNodeKind::SetAimTarget => cx.world.bg_set_aim_target_entity(cx.self_id, target),
        BgNodeKind::SetLookTarget => cx.world.bg_set_look_target_entity(cx.self_id, target),
        BgNodeKind::SetIkTarget => cx.world.bg_set_ik_target_entity(cx.self_id, target),
        BgNodeKind::SetNlaIkTarget { strip } => {
            cx.world.bg_set_nla_ik_target(cx.self_id, strip, target)
        }
        _ => unreachable!("фильтр диспетчера"),
    }
    cx.next(node_id);
}

/// Звук: PlaySound, PlaySoundLoop, StopSound, SetVolume.
pub(crate) fn exec_audio(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::PlaySound {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let pitch = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            cx.world.bg_play_sound(
                cx.self_id,
                buffer,
                bus,
                gain,
                pitch,
                (*trim_start, *trim_end),
            );
            cx.next(node_id);
        }
        BgNodeKind::PlaySoundLoop {
            buffer,
            bus,
            trim_start,
            trim_end,
        } => {
            let gain = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let pitch = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            // Ключ источника стабилен: (сущность, нода) — повторный exec
            // обновляет громкость/питч, не плодя источников.
            let key = format!("bg:{}:{node_id}", cx.self_id);
            cx.world.bg_play_sound_loop(
                cx.self_id,
                &key,
                buffer,
                bus,
                gain,
                pitch,
                (*trim_start, *trim_end),
            );
            cx.next(node_id);
        }
        BgNodeKind::StopSound => {
            cx.world.bg_stop_sound_loops(cx.self_id);
            cx.next(node_id);
        }
        BgNodeKind::SetVolume => {
            let gain = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            cx.world.bg_set_sound_volume(cx.self_id, gain);
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Боевой слой на переменных графа (перенос с HP-пула мира): урон —
/// вычитание из f32-переменной `var` цели; лечение — прибавка; прямая
/// запись — SetHealth. Публикация событий шины — здесь, в одном месте:
/// Damage при каждом попадании, Death при переходе через 0 (OnDeath и
/// OnDamageTaken цели срабатывают в кадре смерти). Возвращает true, если
/// цель умерла. Цель без графа/переменной — вне боевой системы, no-op.
fn bg_deal_damage(world: &mut World, target: u64, amount: f32, killer: u64, var: &str) -> bool {
    if amount <= 0.0 || target == 0 {
        return false;
    }
    let Some(cur) = world.bg_var_f32(target, var) else {
        return false;
    };
    if cur <= 0.0 {
        return false;
    }
    let left = (cur - amount).max(0.0);
    if !world.bg_set_var_f32(target, var, left) {
        return false;
    }
    world.play_events.push(crate::world::GameEvent::Damage {
        target,
        killer,
        amount,
    });
    if left > 0.0 {
        return false;
    }
    world.play_events.push(crate::world::GameEvent::Death {
        entity: target,
        killer,
    });
    true
}

/// Боевой слой: Damage, Heal, SetHealth, Raycast. Урон: цель без входа —
/// своя сущность; переменная здоровья цели — в теле ноды (обычно «hp»).
/// Raycast: результат пишется в last_ray — data-выходы (цель/дистанция/
/// точка/нормаль) читают его до следующего пуска.
pub(crate) fn exec_combat(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    match &node.kind {
        BgNodeKind::Damage { var } => {
            let amount = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            bg_deal_damage(
                cx.world,
                if target == 0 { cx.self_id } else { target },
                amount,
                cx.self_id,
                var,
            );
            cx.next(node_id);
        }
        BgNodeKind::Heal { var } => {
            let amount = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let who = if target == 0 { cx.self_id } else { target };
            // Прибавка к текущей переменной; событий шины нет (это не урон).
            if let Some(cur) = cx.world.bg_var_f32(who, var) {
                let healed = cur + amount.max(0.0);
                cx.world.bg_set_var_f32(who, var, healed);
            }
            cx.next(node_id);
        }
        BgNodeKind::SetHealth { var } => {
            let value = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let target = eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let who = if target == 0 { cx.self_id } else { target };
            if let Some(cur) = cx.world.bg_var_f32(who, var) {
                let new = value.max(0.0);
                cx.world.bg_set_var_f32(who, var, new);
                // Переход через 0 вниз — смерть (вверх — воскрешение
                // без событий; Death публикует только урон).
                if cur > 0.0 && new <= 0.0 {
                    cx.world.play_events.push(crate::world::GameEvent::Death {
                        entity: who,
                        killer: 0,
                    });
                }
            }
            cx.next(node_id);
        }
        BgNodeKind::Raycast => {
            let o = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let d = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let max = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let origin = glam::vec3(o[0], o[1], o[2]);
            let dir = glam::Vec3::from_array(d).normalize_or_zero();
            cx.rt.last_ray = cx
                .world
                .cast_ray_layered(origin, dir, max.max(0.0), cx.self_id)
                .map(|(id, t, n)| (id, t, origin + dir * t, n));
            cx.next(node_id);
        }
        _ => unreachable!("фильтр диспетчера"),
    }
}

/// Пользовательские события (связь .geb): SendEvent кладёт именованное
/// событие с payload в шину кадра; OnEvent ловит (активация/eval — в
/// exec.rs). Публикующий тикает раньше читающего — порядок записей PlayBg.
pub(crate) fn exec_events(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::SendEvent { event } = &node.kind else {
        unreachable!("фильтр диспетчера");
    };
    let f32 = eval_in_f32(cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1);
    let flag = eval_in_bool(cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2);
    let vec = eval_in_vec3(cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3);
    let entity = eval_in_entity(cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 4);
    let target = eval_in_entity(cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 5);
    cx.world.play_events.push(crate::world::GameEvent::Custom {
        name: event.clone(),
        sender: cx.self_id,
        target,
        f32,
        flag,
        vec3: vec,
        entity,
    });
    cx.next(node_id);
}

/// Вызов подграфа (связь .geb): немедленное исполнение указанного .geb в
/// контексте ТЕКУЩЕЙ сущности и текущего кадра. Значения data-слотов пишутся
/// в переменные вызываемого графа (имена в теле ноды). Результат наружу —
/// через «Отправить событие» из подграфа или мутации мира; сам рантайм
/// вызова выбрасывается — отложенные ноды (Delay/MoveTo/Weapon) в подграфе
/// не завершатся (warn раз на сессию тика).
pub(crate) fn exec_run_graph(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::RunGraph {
        path,
        f32_var,
        bool_var,
        vec3_var,
        entity_var,
    } = &node.kind
    else {
        unreachable!("фильтр диспетчера");
    };
    let fail = |cx: &mut ExecCx| {
        cx.rt.warn_once("run-graph", format!("«Вызвать граф»: {path} не загрузился/не компилируется"));
        walk(
            cx.world,
            cx.self_id,
            cx.plan,
            cx.rt,
            cx.ctx,
            cx.other,
            node_id,
            1,
        );
    };
    let Ok(uid) = cx.world.load_behavior_graph(path) else {
        return fail(cx);
    };
    // План — из кеша (компиляция раз на граф); граф нужен только чтобы
    // собрать рантайм с биндингами — обе точки до &mut-захвата мира тиком.
    let Some(plan) = cx.world.bg_plan(uid) else {
        return fail(cx);
    };
    let mut params: std::collections::BTreeMap<String, BgValue> = Default::default();
    if !f32_var.is_empty() {
        params.insert(
            f32_var.clone(),
            BgValue::F32(eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            )),
        );
    }
    if !bool_var.is_empty() {
        params.insert(
            bool_var.clone(),
            BgValue::Bool(eval_in_bool(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            )),
        );
    }
    if !vec3_var.is_empty() {
        params.insert(
            vec3_var.clone(),
            BgValue::Vec3(eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            )),
        );
    }
    if !entity_var.is_empty() {
        params.insert(
            entity_var.clone(),
            BgValue::Entity(eval_in_entity(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 4,
            )),
        );
    }
    let mut rt = {
        let Some(g) = cx.world.behavior_graphs.get(&uid) else {
            return fail(cx);
        };
        if g.nodes.iter().any(|n| {
            matches!(
                n.kind,
                BgNodeKind::Delay { .. } | BgNodeKind::MoveTo { .. } | BgNodeKind::Weapon { .. }
            )
        }) {
            cx.rt.warn_once(
                "run-graph-latent",
                format!("«Вызвать граф» {path}: отложенные ноды в подграфе не завершатся"),
            );
        }
        BgRuntime::from_graph_with(g, &params)
    };
    tick(cx.world, cx.self_id, &plan, &mut rt, cx.ctx);
    // Рантайм вызова — в слот data-выходов (выходы ← переменные подграфа);
    // дальше он выбрасывается — отложенные ноды подграфа не завершатся.
    cx.rt.last_run = Some((plan, Box::new(rt)));
    cx.next(node_id);
}

/// Оружие (46): кулдаун → перезарядка (сам стартует на пустом
/// магазине; завершение ленивое — следующим exec) → выстрел с
/// разбросом. Без выстрела «выстрел»=false, цель 0; магазин/запас
/// честные всегда; у тега «player» они уходят в HUD.
pub(crate) fn exec_weapon(cx: &mut ExecCx, node: &BgNode) {
    let node_id = node.id;
    let BgNodeKind::Weapon {
        damage,
        rpm,
        magazine,
        reserve,
        reload_time,
        spread_deg,
        tracer,
        fx,
        var,
    } = &node.kind
    else {
        unreachable!("фильтр диспетчера");
    };
    let mut fired = false;
    let mut hit = None;
    // Правки st — в узком скоупе: eval'ы выстрела требуют &mut rt
    // целиком (заём st.weapons конфликтует).
    {
        let st = cx.rt.weapons.entry(node_id).or_insert(WeaponState {
            in_mag: (*magazine).max(0.0),
            reserve: (*reserve).max(0.0),
            last_shot: f32::NEG_INFINITY,
            reload_until: f32::NEG_INFINITY,
        });
        let busy = cx.ctx.play_time < st.reload_until;
        let cooldown = 60.0 / (*rpm).max(1e-3);
        if !busy && cx.ctx.play_time - st.last_shot >= cooldown {
            // Ленивое завершение перезарядки: докидываем магазин из запаса.
            if st.reload_until > f32::NEG_INFINITY
                && cx.ctx.play_time >= st.reload_until
                && st.in_mag < *magazine
                && st.reserve > 0.0
            {
                let need = (*magazine - st.in_mag).min(st.reserve);
                st.in_mag += need;
                st.reserve -= need;
                st.reload_until = f32::NEG_INFINITY;
            }
            if st.in_mag <= 0.0 {
                if st.reserve > 0.0 {
                    // Пустой магазин и есть чем — перезарядка сама.
                    st.reload_until = cx.ctx.play_time + (*reload_time).max(0.0);
                }
            } else {
                st.in_mag -= 1.0;
                st.last_shot = cx.ctx.play_time;
                fired = true;
            }
        }
        if fired {
            let o = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 1,
            );
            let d = eval_in_vec3(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 2,
            );
            let max = eval_in_f32(
                cx.plan, cx.rt, cx.ctx, cx.world, cx.self_id, cx.other, node_id, 3,
            );
            let origin = glam::vec3(o[0], o[1], o[2]);
            let mut dir = glam::Vec3::from_array(d);
            if dir.length_squared() < 1e-8 {
                dir = glam::Vec3::NEG_Z;
            }
            let dir = crate::world::spread_dir(
                dir.normalize_or_zero(),
                *spread_deg,
                cx.ctx.play_time,
            );
            hit = cx
                .world
                .cast_ray_layered(origin, dir, max.max(0.0), cx.self_id)
                .map(|(id, t, n)| (id, t, origin + dir * t, n));
            if *tracer {
                // Трейсер от «дула» (чуть правее-ниже глаза) к точке
                // попадания; мимо — на максимальную дистанцию.
                let right = glam::Vec3::Y.cross(dir).normalize_or_zero() * fx.muzzle_right;
                let muzzle = origin + right - glam::Vec3::Y * fx.muzzle_down;
                let end = hit
                    .as_ref()
                    .map_or(origin + dir * max.max(0.0), |(_, _, p, _)| *p);
                let m = crate::world::segment_trs(muzzle, end, fx.tracer_thickness);
                cx.world.spawn_fx_object(
                    &fx.tracer_name,
                    &fx.tracer_mesh,
                    m,
                    fx.tracer_lifetime,
                );
                let flash = glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::splat(0.06),
                    glam::Quat::IDENTITY,
                    muzzle,
                );
                cx.world.spawn_fx_object(
                    &fx.flash_name,
                    &fx.tracer_mesh,
                    flash,
                    fx.flash_lifetime,
                );
            }
            if let Some((target, _, point, normal)) = hit {
                cx.world.spawn_hit_decal(point, normal);
                bg_deal_damage(cx.world, target, *damage, cx.self_id, var);
            }
        }
    }
    // Результат выстрела — в слот луча: data-выходы цели/точки
    // читают его; «выстрел» — собственный порт.
    cx.rt.last_ray = hit;
    cx.rt.weapon_fired = fired;
    cx.next(node_id);
}

/// Перезарядить (46): старт перезарядки первой ноды Weapon графа.
pub(crate) fn exec_reload(cx: &mut ExecCx, node: &BgNode) {
    let weapon = cx
        .plan
        .graph
        .nodes
        .iter()
        .find(|n| matches!(n.kind, BgNodeKind::Weapon { .. }));
    if let Some(w) = weapon {
        let (magazine, reload_time) = match &w.kind {
            BgNodeKind::Weapon {
                magazine,
                reload_time,
                ..
            } => (*magazine, *reload_time),
            _ => unreachable!("фильтр выше"),
        };
        let st = cx.rt.weapons.entry(w.id).or_insert(WeaponState {
            in_mag: magazine.max(0.0),
            reserve: 0.0,
            last_shot: f32::NEG_INFINITY,
            reload_until: f32::NEG_INFINITY,
        });
        // Повторный exec во время перезарядки её не продлевает.
        if cx.ctx.play_time >= st.reload_until && st.in_mag < magazine && st.reserve > 0.0 {
            st.reload_until = cx.ctx.play_time + reload_time.max(0.0);
        }
    }
    cx.next(node.id);
}

impl ExecCx<'_> {
    /// Продолжение по произвольному exec-порту (MoveTo ходит портами 0/1).
    fn next_at(&mut self, node_id: u64, port: u32) {
        walk(
            self.world, self.self_id, self.plan, self.rt, self.ctx, self.other, node_id, port,
        );
    }
}
