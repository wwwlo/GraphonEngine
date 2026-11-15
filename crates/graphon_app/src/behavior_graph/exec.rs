//! Доменные ноды: диспетчеры exec/eval для обёрток реестра ([`EnumDef`])
//! и чтение ассета. Яровые виды сюда не доходят — их дефы в
//! graphon_behavior; мир адресуется через downcast `World` из BgHost
//! (мост переходного периода — доменные рукава ещё не разложены на
//! методы хоста).
use super::*;

/// Чтение .geb с диска: uid из .meta (создаёт при необходимости) + граф
/// (v2 или v1 с авто-миграцией). Общая точка для загрузчика мира и
/// from_scene (конструктор без self).
pub fn load_asset(path: &str) -> Result<(u64, BehaviorGraph), String> {
    let resolved = crate::gltf::resolve_asset_path(path);
    let uid = crate::asset_ids::ensure_uid(&resolved, crate::asset_ids::MetaKind::BehaviorGraph)
        .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
    let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
    let graph = load_geb_str(&text).map_err(|e| format!("{path}: {e}"))?;
    Ok((uid, graph))
}

/// Исполнение доменной exec-ноды: рукава по группам; возвращает порт
/// продолжения (None — не пошла: латентная/шагает/провал без выхода).
/// Мир — `&mut World` (downcast из BgHost); входы вычисляются через
/// ядро-цепочку (мир на время вычисления — shared-reborrow).
pub(crate) fn exec_kind(
    kind: &BgNodeKind,
    node_id: u64,
    world: &mut World,
    plan: &BgPlan,
    rt: &mut BgRuntime,
    frame: &BgFrame,
    self_id: u64,
    other: u64,
) -> Option<u32> {
    let mut cx = exec_nodes::ArmCx {
        world,
        plan,
        rt,
        frame,
        self_id,
        other,
        node_id,
    };
    match kind {
        BgNodeKind::Translate
        | BgNodeKind::Rotate
        | BgNodeKind::SetEnabled
        | BgNodeKind::SetPosition
        | BgNodeKind::CameraLookAt
        | BgNodeKind::MoveCharacter => exec_nodes::exec_transform(&mut cx, kind),
        BgNodeKind::SpawnObject { .. } | BgNodeKind::SpawnLight => {
            exec_nodes::exec_spawn(&mut cx, kind)
        }
        BgNodeKind::Chase { .. } => exec_nodes::exec_chase(&mut cx, kind),
        BgNodeKind::MoveTo { .. } => exec_nodes::exec_move_to(&mut cx, kind),
        BgNodeKind::Ragdoll { .. } => exec_nodes::exec_ragdoll(&mut cx, kind),
        BgNodeKind::Destroy => exec_nodes::exec_destroy(&mut cx),
        BgNodeKind::AddTag { .. } | BgNodeKind::RemoveTag { .. } => {
            exec_nodes::exec_tag(&mut cx, kind)
        }
        BgNodeKind::PlayAnim { .. }
        | BgNodeKind::StopAnim { .. }
        | BgNodeKind::PlayMachineAnim { .. }
        | BgNodeKind::StopMachineAnim { .. }
        | BgNodeKind::SetMachine { .. }
        | BgNodeKind::SetMachineFade { .. }
        | BgNodeKind::SetMachineParamF32 { .. }
        | BgNodeKind::SetMachineParamBool { .. }
        | BgNodeKind::PlayNla { .. }
        | BgNodeKind::StopNla
        | BgNodeKind::PlaySection
        | BgNodeKind::JumpSection
        | BgNodeKind::PlayBlendSpace
        | BgNodeKind::StopBlendSpace
        | BgNodeKind::SetAnimParam
        | BgNodeKind::SetLayerWeight
        | BgNodeKind::SetRootMotion => exec_nodes::exec_anim(&mut cx, kind),
        BgNodeKind::SetAimTarget
        | BgNodeKind::SetLookTarget
        | BgNodeKind::SetIkTarget
        | BgNodeKind::SetNlaIkTarget { .. } => exec_nodes::exec_targets(&mut cx, kind),
        BgNodeKind::PlaySound { .. }
        | BgNodeKind::PlaySoundLoop { .. }
        | BgNodeKind::StopSound
        | BgNodeKind::SetVolume => exec_nodes::exec_audio(&mut cx, kind),
        BgNodeKind::Damage { .. }
        | BgNodeKind::Heal { .. }
        | BgNodeKind::SetHealth { .. }
        | BgNodeKind::Raycast => exec_nodes::exec_combat(&mut cx, kind),
        BgNodeKind::Weapon { .. } => exec_nodes::exec_weapon(&mut cx, kind),
        BgNodeKind::Reload => exec_nodes::exec_reload(&mut cx),
        BgNodeKind::RunGraph { .. } => exec_nodes::exec_run_graph(&mut cx, kind),
        // Яровые виды исполняются дефами graphon_behavior.
        _ => None,
    }
}

/// Вычисление data-выхода доменной ноды. Контекст — [`EvalCx`] ядра: мир
/// (read-only) достаётся downcast'ом host, входы — через свободные
/// eval-функции ядра (мутации не требуются).
pub(crate) fn eval_kind(
    kind: &BgNodeKind,
    node_id: u64,
    port: u32,
    cx: &mut EvalCx,
) -> Option<BgValue> {
    let host = cx.host;
    let world = host
        .as_any()
        .downcast_ref::<World>()
        .expect("BgHost — это World");
    let plan = cx.plan;
    let frame = cx.frame;
    let self_id = cx.self_id;
    let other = cx.other;
    let rt = &mut *cx.rt;
    let f32_in = |p: u32, rt: &mut BgRuntime| {
        eval_in_f32(plan, rt, frame, world, self_id, other, node_id, p)
    };
    let vec3_in = |p: u32, rt: &mut BgRuntime| {
        eval_in_vec3(plan, rt, frame, world, self_id, other, node_id, p)
    };
    let entity_in = |p: u32, rt: &mut BgRuntime| {
        eval_in_entity(plan, rt, frame, world, self_id, other, node_id, p)
    };
    let value = match kind {
        // Позиция сущности в мире (вход 0 — своя; read-нода).
        BgNodeKind::GetPosition => {
            let who = entity_in(0, rt);
            let id = if who == 0 { self_id } else { who };
            match world.bg_self_pos(id) {
                Some(p) => BgValue::Vec3(p.to_array()),
                None => {
                    rt.warn_once("pos-read", format!("позиция: сущность {id} не найдена"));
                    BgValue::Vec3([0.0; 3])
                }
            }
        }
        BgNodeKind::GetCameraYaw => BgValue::F32(world.play_cam.yaw),
        BgNodeKind::GetGravityY => BgValue::F32(world.physics_gravity.y),
        // Текущее здоровье: своя сущность — из собственного рантайма (warn,
        // если переменной нет); чужая — через мир (тихий None → 0).
        BgNodeKind::GetHealth { var } => {
            let who = entity_in(0, rt);
            let v = if who == 0 {
                rt.get_var(plan, var)
            } else {
                world.bg_var_f32(who, var).unwrap_or(0.0)
            };
            BgValue::F32(v)
        }
        // Параметр графа состояний машины как число; bool-параметры — 1/0.
        BgNodeKind::GetMachineParam { param } => {
            let who = entity_in(0, rt);
            BgValue::F32(
                world
                    .bg_machine_param_f32(if who == 0 { self_id } else { who }, param)
                    .unwrap_or(0.0),
            )
        }
        BgNodeKind::HasTag {
            tag,
            include_children,
        } => {
            let who = entity_in(0, rt);
            BgValue::Bool(world.has_tag(
                if who == 0 { self_id } else { who },
                tag,
                *include_children,
            ))
        }
        BgNodeKind::FindByTag {
            tag,
            include_children,
        } => BgValue::Entity(
            world
                .find_by_tag(tag, *include_children)
                .first()
                .copied()
                .unwrap_or(0),
        ),
        // Луч из игровой камеры: откуда + взгляд — пара для Raycast.
        BgNodeKind::CameraRay => {
            let dir = crate::world::camera_dir(world.play_cam.yaw, world.play_cam.pitch);
            BgValue::Vec3(match port {
                0 => world.play_cam.pos.to_array(),
                _ => dir.to_array(),
            })
        }
        // Боевой слой (45): результат последнего Raycast — порт 1 цель,
        // 2 дистанция, 3 точка, 4 нормаль; мимо — цель 0, дистанция 0.
        BgNodeKind::Raycast => match (rt.last_ray, port) {
            (Some(hit), 1) => BgValue::Entity(hit.target),
            (Some(hit), 2) => BgValue::F32(hit.dist),
            (Some(hit), 3) => BgValue::Vec3(hit.point.to_array()),
            (Some(hit), 4) => BgValue::Vec3(hit.normal.to_array()),
            _ => match port {
                1 => BgValue::Entity(0),
                3 | 4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::F32(0.0),
            },
        },
        // Спавн света: порт 1 — id заспавненного (last_spawned; 0 — спавна
        // не было).
        BgNodeKind::SpawnLight => match port {
            1 => BgValue::Entity(rt.last_spawned),
            _ => BgValue::Entity(0),
        },
        // Оружие (46): порт 1 «выстрел», 2..5 — результат луча выстрела
        // (last_ray), 6/7 — боезапас ноды.
        BgNodeKind::Weapon {
            magazine, reserve, ..
        } => match port {
            1 => BgValue::Bool(rt.weapon_fired),
            2 => BgValue::Entity(rt.last_ray.map_or(0, |h| h.target)),
            3 => BgValue::F32(rt.last_ray.map_or(0.0, |h| h.dist)),
            4 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |h| h.point.to_array())),
            5 => BgValue::Vec3(rt.last_ray.map_or([0.0; 3], |h| h.normal.to_array())),
            _ => BgValue::F32(rt.local_ref::<WeaponState>(node_id).map_or(
                if port == 6 { *magazine } else { *reserve },
                |st| {
                    if port == 6 {
                        st.in_mag
                    } else {
                        st.reserve
                    }
                },
            )),
        },
        // Навигация (55): порт 2 «идёт» — путь в работе.
        BgNodeKind::MoveTo { .. } => {
            BgValue::Bool(rt.local_ref::<MoveToPathState>(node_id).is_some())
        }
        // Вызов подграфа — функция: выходы читают переменные вызванного
        // графа после исполнения (имена — те же, что для входов).
        BgNodeKind::RunGraph {
            f32_var,
            bool_var,
            vec3_var,
            entity_var,
            ..
        } => {
            let run = rt.last_run.as_ref();
            let read = |name: &str, default: BgValue| {
                let Some((plan, callee_rt)) = run else {
                    return default;
                };
                let Some(i) = BgRuntime::var_index(plan, name) else {
                    return default;
                };
                callee_rt.vars.get(i).copied().unwrap_or(default)
            };
            match port {
                2 => {
                    if f32_var.is_empty() {
                        BgValue::F32(0.0)
                    } else {
                        read(f32_var, BgValue::F32(0.0))
                    }
                }
                3 => {
                    if bool_var.is_empty() {
                        BgValue::Bool(false)
                    } else {
                        read(bool_var, BgValue::Bool(false))
                    }
                }
                4 => {
                    if vec3_var.is_empty() {
                        BgValue::Vec3([0.0; 3])
                    } else {
                        read(vec3_var, BgValue::Vec3([0.0; 3]))
                    }
                }
                _ => {
                    if entity_var.is_empty() {
                        BgValue::Entity(0)
                    } else {
                        read(entity_var, BgValue::Entity(0))
                    }
                }
            }
        }
        _ => return None,
    };
    Some(value)
}
