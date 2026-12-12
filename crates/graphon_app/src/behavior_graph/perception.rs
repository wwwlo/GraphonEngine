//! Восприятие для ИИ: поиск цели по тегу с конусом зрения и прямой
//! видимостью. Домен app — поверх [`graphon_behavior::BgHost`]: трансформ
//! сущности (forward = −z_axis) и хитскан луча (стены/прозрачность).

use glam::Vec3;
use graphon_behavior::cx::{EvalCx, ExecCx};
use graphon_behavior::model::{
    data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType, BgPort,
    BgType, BgValue,
};
use graphon_behavior::registry::{BgNodeCategory, BgNodeDef};

// ─── Таблицы портов ─────────────────────────────────────────────────────

const FIND_TARGET_IN: &[BgPort] = &[exec_port("пуск")];
const FIND_TARGET_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("цель", BgType::Entity),
    data_out("дистанция", BgType::F32),
    data_out("видна", BgType::Bool),
    data_out("позиция", BgType::Vec3),
];

// ─── Состояние ноды (в BgRuntime::local по id ноды) ──────────────────────

/// Результат последнего поиска: data-выходы читают его до следующего
/// пуска (как у Raycast). Нет цели — нули. Цель помнится `memory_s` секунд
/// после потери видимости: target остаётся, visible=false, дистанция — до
/// последней увиденной точки.
#[derive(Clone, Copy, Debug, Default)]
struct FindTargetState {
    last_scan: Option<f32>,
    last_target: u64,
    last_known_pos: [f32; 3],
    /// Игровое время последнего «цель видна».
    last_seen: f32,
    dist: f32,
    visible: bool,
}

impl FindTargetState {
    /// Свежая видимая цель.
    fn visible(id: u64, pos: Vec3, dist: f32, now: f32) -> Self {
        Self {
            last_scan: None,
            last_target: id,
            last_known_pos: pos.to_array(),
            last_seen: now,
            dist,
            visible: true,
        }
    }
}

/// DTO сейва локального состояния (Э2): память цели переживает загрузку.
#[derive(serde::Serialize, serde::Deserialize)]
struct FindTargetSave {
    #[serde(default)]
    last_target: u64,
    #[serde(default)]
    last_known_pos: [f32; 3],
    #[serde(default)]
    last_seen: f32,
    #[serde(default)]
    dist: f32,
    #[serde(default)]
    visible: bool,
}

impl FindTargetSave {
    fn of(st: &FindTargetState) -> Self {
        Self {
            last_target: st.last_target,
            last_known_pos: st.last_known_pos,
            last_seen: st.last_seen,
            dist: st.dist,
            visible: st.visible,
        }
    }
    fn into_state(self) -> FindTargetState {
        FindTargetState {
            last_scan: None,
            last_target: self.last_target,
            last_known_pos: self.last_known_pos,
            last_seen: self.last_seen,
            dist: self.dist,
            visible: self.visible,
        }
    }
}

/// Кандидат поиска: id, позиция и горизонтальная дистанция.
#[derive(Clone, Copy)]
struct FindCandidate {
    id: u64,
    pos: Vec3,
    dist: f32,
}

/// Прямая видимость от «глаз» стрелка к «глазам» цели. Блокирует только
/// чужое попадание ближе цели: её тело может быть и не телом физики.
fn has_los(
    host: &mut dyn graphon_behavior::BgHost,
    eye: Vec3,
    target_eye: Vec3,
    self_id: u64,
    target_id: u64,
) -> bool {
    let delta = target_eye - eye;
    let eye_dist = delta.length();
    if eye_dist <= 1e-4 {
        return true;
    }
    match host.cast_ray(eye, delta / eye_dist, eye_dist, self_id) {
        Some(hit) => hit.target == target_id || hit.dist >= eye_dist - 0.05,
        None => true,
    }
}

/// Найти цель: ближайшая сущность с тегом в радиусе, внутри конуса зрения
/// (плоскость XZ) и с прямой видимостью (луч из «глаз» в «глаза»).
/// Кандидаты — `find_by_tag_cached`; своя сущность и недоступные
/// (`entity_targetable=false`) исключены.
///
/// Семантика:
/// * лучи LOS — кандидатам по возрастанию дистанции до первого видимого
///   (ближайший видимый побеждает; заблокированные дальше не проверяются);
/// * прежняя цель удерживается при потере LOS `memory_s` секунд
///   (visible=false), после истечения памяти target=0 и поиск заново;
/// * `switch_margin` (метры) — новая видимая цель перехватывает только
///   если она ближе текущей на этот запас (гистерезис против дёрганья
///   между почти равными целями).
pub struct FindTarget;

impl BgNodeDef for FindTarget {
    fn kind_id(&self) -> &'static str {
        "find-target"
    }
    fn title(&self) -> &'static str {
        "Найти цель"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        FIND_TARGET_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        FIND_TARGET_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::required_with_options(
                "target_tag",
                BgParamType::Str,
                BgParamOptions::SRC_TAGS,
            )
            .with_label("цель"),
            BgParamSpec::with_default(
                "include_children",
                BgParamType::Bool,
                BgParamDefault::Bool(false),
            )
            .with_label("и дочерние")
            .with_hint("матч по префиксу: «ai.enemy» захватывает «ai.enemy.ranged»"),
            BgParamSpec::with_default("range", BgParamType::F32, BgParamDefault::F32(20.0))
                .with_label("дальность")
                .with_range(0.0, 1000.0),
            BgParamSpec::with_default("fov_deg", BgParamType::F32, BgParamDefault::F32(120.0))
                .with_label("угол обзора")
                .with_range(0.0, 360.0)
                .with_hint("360 — без ограничения; без трансформа сущности конус не применяется"),
            BgParamSpec::with_default("eye_height", BgParamType::F32, BgParamDefault::F32(1.6))
                .with_label("высота глаз"),
            BgParamSpec::with_default("require_los", BgParamType::Bool, BgParamDefault::Bool(true))
                .with_label("прямая видимость"),
            BgParamSpec::with_default("memory_s", BgParamType::F32, BgParamDefault::F32(0.0))
                .with_label("память")
                .with_range(0.0, 60.0)
                .with_hint("секунд удерживать последнюю цель после потери видимости"),
            BgParamSpec::with_default("switch_margin", BgParamType::F32, BgParamDefault::F32(0.0))
                .with_label("запас смены")
                .with_range(0.0, 50.0)
                .with_hint("метры: новая цель перехватывает только если ближе текущей"),
        ];
        P
    }
    // Сейв-хуки (Э2): память цели (last_target/last_known_pos/last_seen)
    // переживает загрузку.
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn std::any::Any,
        _reg: &graphon_behavior::BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let st = local.downcast_ref::<FindTargetState>()?;
        serde_yaml_ng::to_value(FindTargetSave::of(st)).ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        let s: FindTargetSave = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(s.into_state()))
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        if !cx.host.perception_enabled(cx.self_id) {
            cx.rt.local_remove(node.id);
            cx.next();
            return;
        }
        let target_tag = node.param_str("target_tag");
        let include_children = node.param_bool("include_children", false);
        let range = node.param_f32("range", 20.0).max(0.0);
        let fov_deg = node.param_f32("fov_deg", 120.0).clamp(0.0, 360.0);
        let eye_height = node.param_f32("eye_height", 1.6);
        let require_los = node.param_bool("require_los", true);
        let memory_param = node.param_f32("memory_s", 0.0).max(0.0);
        // Frame-граф тикается реже памяти: минимум один фактический интервал
        // тика (включая дистанционный LOD), иначе память истекала бы между
        // тиками вслепую. Fixed тикает каждый кадр физики — там интервал
        // память не раздувает.
        let memory_s =
            if memory_param > 0.0 && cx.plan.schedule == graphon_behavior::BgSchedule::Frame {
                memory_param
                    .max(cx.plan.tick_interval.max(0.0))
                    .max(cx.frame.dt.max(0.0))
            } else {
                memory_param
            };
        let switch_margin = node.param_f32("switch_margin", 0.0).max(0.0);
        let now = cx.frame.play_time;
        let self_id = cx.self_id;
        let prev = cx
            .rt
            .local_ref::<FindTargetState>(node.id)
            .copied()
            .unwrap_or_default();

        let Some(self_pos) = cx.host.entity_position(self_id) else {
            cx.rt.local_set(node.id, FindTargetState::default());
            cx.next();
            return;
        };
        // Конус — в плоскости XZ: forward = −z_axis мирового трансформа.
        // Нет трансформа (старый хост) или forward вертикален — конус не
        // применяется: обратная совместимость важнее строгости.
        let forward_xz = cx.host.entity_transform(self_id).map(|t| {
            let f = -t.z_axis.truncate();
            glam::vec2(f.x, f.z)
        });
        let has_fov = fov_deg < 360.0 && forward_xz.is_some_and(|f| f.length_squared() > 1e-8);
        let half_fov = (fov_deg * 0.5).to_radians();
        let in_cone = |pos: Vec3| -> bool {
            if !has_fov {
                return true;
            }
            let Some(f) = forward_xz else {
                return true;
            };
            let to = glam::vec2(pos.x - self_pos.x, pos.z - self_pos.z);
            // Цель над/под по XZ (нулевое смещение) — в конусе.
            if to.length_squared() <= 1e-8 {
                return true;
            }
            let cos = f.normalize().dot(to.normalize()).clamp(-1.0, 1.0);
            cos.acos() <= half_fov
        };
        let eye_of = |pos: Vec3| pos + Vec3::Y * eye_height;
        let interval = cx.host.perception_scan_interval(self_id);
        let last_scan = cx
            .rt
            .local_ref::<FindTargetState>(node.id)
            .and_then(|state| state.last_scan);
        if interval.is_finite()
            && interval > 0.0
            && last_scan.is_some_and(|t| now >= t && now - t < interval)
        {
            // Revalidate the retained target every invocation: no stale positive
            // LOS, dead target or out-of-range target can authorize an action.
            let mut out = FindTargetState {
                last_scan,
                ..Default::default()
            };
            if prev.last_target != 0 && cx.host.entity_targetable(prev.last_target) {
                if let Some(pos) = cx.host.entity_position(prev.last_target) {
                    let dist = pos.distance(self_pos);
                    if dist <= range
                        && in_cone(pos)
                        && has_los(
                            cx.host,
                            eye_of(self_pos),
                            eye_of(pos),
                            self_id,
                            prev.last_target,
                        )
                    {
                        out = FindTargetState {
                            last_scan,
                            ..FindTargetState::visible(prev.last_target, pos, dist, now)
                        };
                    } else if memory_s > 0.0 && now - prev.last_seen <= memory_s {
                        out = FindTargetState {
                            last_scan,
                            visible: false,
                            dist: Vec3::from(prev.last_known_pos).distance(self_pos),
                            ..prev
                        };
                    }
                }
            }
            cx.rt.local_set(node.id, out);
            cx.next();
            return;
        }

        // Кандидаты в радиусе и конусе, по возрастанию дистанции: лучи LOS
        // идут в этом порядке до первого видимого.
        let mut candidates: Vec<FindCandidate> = Vec::new();
        for id in cx.host.find_by_tag_cached(target_tag, include_children) {
            if id == self_id || !cx.host.entity_targetable(id) {
                continue;
            }
            let Some(pos) = cx.host.entity_position(id) else {
                continue;
            };
            let dist = (pos - self_pos).length();
            if dist > range || !in_cone(pos) {
                continue;
            }
            candidates.push(FindCandidate { id, pos, dist });
        }
        candidates.sort_by(|a, b| {
            a.dist
                .partial_cmp(&b.dist)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.id.cmp(&b.id))
        });

        // Прежняя цель жива (существует и включена) — иначе память о ней
        // бессмысленна: удалённая сущность не возвращается как живая.
        let prev_alive = prev.last_target != 0
            && cx.host.entity_targetable(prev.last_target)
            && cx.host.entity_position(prev.last_target).is_some();

        let mut out = FindTargetState::default();
        if prev_alive {
            let prev_pos = cx
                .host
                .entity_position(prev.last_target)
                .unwrap_or(self_pos);
            let prev_dist = (prev_pos - self_pos).length();
            let prev_in_view = prev_dist <= range && in_cone(prev_pos);
            // require_los=false — дешёвый режим: кандидаты лучом не
            // фильтруются, «видна» честна для итоговой цели (один луч).
            let prev_visible = prev_in_view
                && (!require_los
                    || has_los(
                        cx.host,
                        eye_of(self_pos),
                        eye_of(prev_pos),
                        self_id,
                        prev.last_target,
                    ));
            if prev_visible {
                // Гистерезис: смена только на цель, которая ближе текущей
                // больше чем на switch_margin.
                let threshold = prev_dist - switch_margin;
                let mut switched = None;
                for c in candidates.iter() {
                    if c.id == prev.last_target || c.dist >= threshold {
                        continue;
                    }
                    if require_los
                        && !has_los(cx.host, eye_of(self_pos), eye_of(c.pos), self_id, c.id)
                    {
                        continue;
                    }
                    switched = Some(*c);
                    break;
                }
                out = match switched {
                    Some(c) => FindTargetState::visible(c.id, c.pos, c.dist, now),
                    None => FindTargetState {
                        last_scan: None,
                        last_target: prev.last_target,
                        last_known_pos: prev_pos.to_array(),
                        last_seen: now,
                        dist: prev_dist,
                        visible: true,
                    },
                };
            } else if memory_s > 0.0 && now - prev.last_seen <= memory_s + 1e-6 {
                // Память: держим цель без видимости; last_known_pos —
                // последняя увиденная точка, дистанция считается до неё.
                let known = Vec3::from(prev.last_known_pos);
                out = FindTargetState {
                    last_scan: None,
                    last_target: prev.last_target,
                    last_known_pos: prev.last_known_pos,
                    last_seen: prev.last_seen,
                    dist: (known - self_pos).length(),
                    visible: false,
                };
            }
            // Память истекла — поиск заново ниже.
        }
        if out.last_target == 0 {
            for c in &candidates {
                if require_los && !has_los(cx.host, eye_of(self_pos), eye_of(c.pos), self_id, c.id)
                {
                    continue;
                }
                out = FindTargetState::visible(c.id, c.pos, c.dist, now);
                break;
            }
        }
        // Дешёвый режим: «видна» — один луч по итоговой цели. Памятную
        // цель (visible=false) не пересчитываем: last_known_pos — не
        // текущая поза, LOS по ней превращал бы память в «видимость».
        if !require_los && out.last_target != 0 && out.visible {
            let pos = cx.host.entity_position(out.last_target).unwrap_or(self_pos);
            out.visible = has_los(
                cx.host,
                eye_of(self_pos),
                eye_of(pos),
                self_id,
                out.last_target,
            );
        }
        out.last_scan = Some(now);
        cx.rt.local_set(node.id, out);
        cx.next();
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порты 1..4: цель/дистанция/видна/последняя известная позиция;
        // нет цели — 0/0/false/нулевой Vec3.
        let hit = if cx.host.perception_enabled(cx.self_id) {
            cx.rt.local_ref::<FindTargetState>(node.id).copied()
        } else {
            None
        };
        Some(match (hit, port) {
            (Some(h), 1) => BgValue::Entity(h.last_target),
            (Some(h), 2) => BgValue::F32(h.dist),
            (Some(h), 3) => BgValue::Bool(h.visible),
            (Some(h), 4) => BgValue::Vec3(h.last_known_pos),
            _ => match port {
                1 => BgValue::Entity(0),
                3 => BgValue::Bool(false),
                4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::F32(0.0),
            },
        })
    }
}

/// Дефы восприятия.
pub fn perception_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![std::sync::Arc::new(FindTarget)]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::behavior_graph::{bg_registry, BehaviorGraph, BgParamValue, BgRuntime};
    use graphon_behavior::testutil::{e, n, out_of, tick_fake, FakeHost, IDLE};
    use graphon_behavior::{BgFrame, BgRayHit};

    const SELF: u64 = 7;

    fn find_plan(params: &[(&str, BgParamValue)]) -> graphon_behavior::BgPlan {
        let mut g = BehaviorGraph::new("восприятие");
        g.nodes = vec![
            n(1, "on-update", 0.0, 0.0, &[]),
            n(2, "find-target", 10.0, 0.0, params),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        g.compile(&bg_registry()).unwrap()
    }

    fn enemy_plan() -> graphon_behavior::BgPlan {
        find_plan(&[("target_tag", BgParamValue::Str("enemy".into()))])
    }

    /// Граф с tick_interval и явным расписанием (Frame/Fixed).
    fn timed_plan(
        params: &[(&str, BgParamValue)],
        interval: f32,
        fixed: bool,
    ) -> graphon_behavior::BgPlan {
        let mut g = BehaviorGraph::new("восприятие");
        g.tick_interval = interval;
        g.nodes = vec![
            n(
                1,
                if fixed {
                    "on-fixed-update"
                } else {
                    "on-update"
                },
                0.0,
                0.0,
                &[],
            ),
            n(2, "find-target", 10.0, 0.0, params),
        ];
        g.edges = vec![e(1, 0, 2, 0)];
        g.compile(&bg_registry()).unwrap()
    }

    fn run(host: &mut FakeHost, plan: &graphon_behavior::BgPlan) -> BgRuntime {
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(host, 0.0, &IDLE, plan, &mut rt);
        rt
    }

    fn tag(host: &mut FakeHost, id: u64, name: &str) {
        host.tags.entry(id).or_default().push(name.to_string());
    }

    #[test]
    fn detached_perception_masks_cached_outputs_and_performs_no_queries() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.perception_interval = 10.0;
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, Vec3::new(0., 0., -5.));
        tag(&mut host, 10, "enemy");
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
        let scans = host.perception_tag_queries;
        let rays = host.ray_calls;
        assert!(scans > 0 && rays > 0);
        host.perception_disabled = true;
        // Mask immediately even before the next sensor activation.
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));
        tick_fake(&mut host, 0.1, &IDLE, &plan, &mut rt);
        assert!(rt.local_ref::<FindTargetState>(2).is_none());
        assert_eq!(host.perception_tag_queries, scans);
        assert_eq!(host.ray_calls, rays);
        host.positions.insert(11, Vec3::new(0., 0., -2.));
        tag(&mut host, 11, "enemy");
        host.perception_disabled = false;
        tick_fake(&mut host, 0.2, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(11));
        assert_eq!(host.perception_tag_queries, scans + 1);
        assert!(host.ray_calls > rays);
    }
    #[test]
    fn reduced_perception_rescans_on_deadline_and_revalidates_los() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.perception_interval = 1.0;
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, Vec3::new(0., 0., -5.));
        tag(&mut host, 10, "enemy");
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        host.positions.insert(11, Vec3::new(0., 0., -2.));
        tag(&mut host, 11, "enemy");
        tick_fake(&mut host, 0.5, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.,
            point: Vec3::ZERO,
            normal: Vec3::Z,
        });
        tick_fake(&mut host, 0.75, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));
        host.ray = None;
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(11));
    }
    #[test]
    fn nearest_target_by_tag_wins() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -10.0));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -5.0));
        host.positions.insert(12, glam::vec3(6.0, 0.0, 6.0));
        for id in [10, 11, 12] {
            tag(&mut host, id, "enemy");
        }
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(11));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(5.0));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    }

    #[test]
    fn target_outside_fov_not_selected() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, 6.0)); // за спиной
        tag(&mut host, 10, "enemy");
        // Идентичность: forward = −Z. 180° от forward > 60° (120/2).
        host.transforms.insert(SELF, glam::Mat4::IDENTITY);
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));

        // 360° — конус не ограничивает.
        let plan360 = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("fov_deg", BgParamValue::F32(360.0)),
        ]);
        let mut rt = BgRuntime::from_graph(&plan360.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan360, &mut rt);
        assert_eq!(out_of(&plan360, &mut rt, &host, 2, 1), BgValue::Entity(10));
    }

    #[test]
    fn range_boundary_rejects_far_target() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("range", BgParamValue::F32(4.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(0),
            "цель за radius не выбирается"
        );

        host.positions.insert(10, glam::vec3(0.0, 0.0, -3.9));
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
    }

    #[test]
    fn target_inside_fov_selected() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        // ~11° влево от forward (−Z) — внутри конуса 120°.
        host.positions.insert(10, glam::vec3(1.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        host.transforms.insert(SELF, glam::Mat4::IDENTITY);
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
    }

    #[test]
    fn blocked_nearer_target_yields_to_farther_visible() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -8.0));
        for id in [10, 11] {
            tag(&mut host, id, "enemy");
        }
        host.transforms.insert(SELF, glam::Mat4::IDENTITY);
        // Ближняя 10 за стеной, дальняя 11 — чистая.
        host.ray_queue.push_back(Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        }));
        host.ray_queue.push_back(None);
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(11),
            "перекрытая ближняя не блокирует дальнюю"
        );
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 2), BgValue::F32(8.0));
    }

    #[test]
    fn include_children_matches_tag_prefix() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("ai.enemy".into())),
            ("include_children", BgParamValue::Bool(true)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "ai.enemy.ranged");
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
    }

    #[test]
    fn require_los_false_reports_visibility_without_filtering() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("require_los", BgParamValue::Bool(false)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        // Дешёвый режим не фильтрует по LOS, но «видна» честная.
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));

        host.ray = None;
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    }

    #[test]
    fn los_blocked_by_other_hit() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -10.0));
        tag(&mut host, 10, "enemy");
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));
    }

    #[test]
    fn los_transparent_cases() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -10.0));
        tag(&mut host, 10, "enemy");

        // Попадание в саму цель — видно (даже близко).
        host.ray = Some(BgRayHit {
            target: 10,
            dist: 2.0,
            point: glam::vec3(0.0, 1.6, -2.0),
            normal: Vec3::Z,
        });
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));

        // Чужое попадание на дистанции цели (в пределах 0.05) — не стена.
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 10.0,
            point: glam::vec3(0.0, 1.6, -10.0),
            normal: Vec3::Z,
        });
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));

        // Нет попадания — луч свободен.
        host.ray = None;
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    }

    #[test]
    fn self_is_excluded() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, SELF, "enemy");
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(10),
            "своя сущность не кандидат"
        );

        // Только своя с тегом — цели нет.
        host.tags.get_mut(&10).unwrap().clear();
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
    }

    #[test]
    fn missing_transform_disables_fov() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, 6.0)); // за спиной
        tag(&mut host, 10, "enemy");
        // Без transforms хост не отдаёт трансформ — конус не применяется.
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    }

    /// Память: после потери LOS цель удерживается memory_s секунд с
    /// visible=false (last_known_pos), после истечения target=0.
    #[test]
    fn memory_holds_target_after_los_loss() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(2.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = BgRuntime::from_graph(&plan.graph);
        tick_fake(&mut host, 0.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));

        // Стена на линии: LOS потеряна раньше памяти — цель помнится.
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        host.positions.insert(10, glam::vec3(0.0, 0.0, -6.0));
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));

        // Память истекла (последняя видимость t=0, memory=2): цели нет.
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tick_fake(&mut host, 3.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(0));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));
    }

    /// Гистерезис: почти равная цель не перехватывает текущую; ближе
    /// текущей на switch_margin и больше — перехватывает.
    #[test]
    fn switch_margin_keeps_nearly_equal_target() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("switch_margin", BgParamValue::F32(0.5)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -5.2));
        for id in [10, 11] {
            tag(&mut host, id, "enemy");
        }
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(10));

        // 11 стала чуть ближе (5.1 против 5.3) — меньше запаса: держим 10.
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.3));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -5.1));
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(10),
            "почти равная цель не перехватывает"
        );

        // 11 заметно ближе (4.6 < 5.3 − 0.5) — перехват.
        host.positions.insert(11, glam::vec3(0.0, 0.0, -4.6));
        tick_fake(&mut host, 2.0, &IDLE, &plan, &mut rt);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(11));
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));
    }

    /// LOS-лучи идут кандидатам по возрастанию дистанции и
    /// останавливаются на первом видимом.
    #[test]
    fn los_rays_stop_at_first_visible() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -8.0));
        host.positions.insert(12, glam::vec3(0.0, 0.0, -12.0));
        for id in [10, 11, 12] {
            tag(&mut host, id, "enemy");
        }
        // Две ближние за стенами, третья чистая.
        for _ in 0..2 {
            host.ray_queue.push_back(Some(BgRayHit {
                target: 99,
                dist: 1.0,
                point: glam::vec3(0.0, 1.6, -1.0),
                normal: Vec3::Z,
            }));
        }
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(12));
        assert_eq!(
            host.ray_calls, 3,
            "по лучу на 10 и 11, луч до 12 — последний (дальше не стреляем)"
        );
    }

    /// Недоступная как цель сущность (entity_targetable=false) не
    /// выбирается и не удерживается памятью.
    #[test]
    fn untargetable_entity_is_skipped() {
        let plan = enemy_plan();
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        host.positions.insert(11, glam::vec3(0.0, 0.0, -8.0));
        for id in [10, 11] {
            tag(&mut host, id, "enemy");
        }
        host.untargetable.insert(10);
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 1), BgValue::Entity(11));

        // Текущая цель стала недоступной — память её не удерживает.
        let plan_mem = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(10.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan_mem);
        assert_eq!(out_of(&plan_mem, &mut rt, &host, 2, 1), BgValue::Entity(10));
        host.untargetable.insert(10);
        tick_fake(&mut host, 1.0, &IDLE, &plan_mem, &mut rt);
        assert_eq!(out_of(&plan_mem, &mut rt, &host, 2, 1), BgValue::Entity(0));
    }

    /// require_los=false: памятная цель не должна «прозреть» от финального
    /// LOS-луча — out.visible остаётся false, цель удерживается.
    #[test]
    fn cheap_mode_does_not_reveal_remembered_target() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("require_los", BgParamValue::Bool(false)),
            ("memory_s", BgParamValue::F32(5.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(true));

        // Цель вышла из радиуса: память держит её без видимости. Свободный
        // луч (None) не должен превратить её в видимую.
        host.positions.insert(10, glam::vec3(0.0, 0.0, -25.0));
        host.ray = None;
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(10),
            "память удерживает цель"
        );
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 3),
            BgValue::Bool(false),
            "памятная цель не становится видимой"
        );
    }

    /// Frame: память не короче одного tick_interval; Fixed — не раздувается.
    #[test]
    fn memory_covers_tick_interval_for_frame_only() {
        let params = [
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(1.0)),
        ];
        let frame = timed_plan(&params, 3.0, false);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &frame);
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        // 2.5 с > memory_s, но < tick_interval: цель ещё помнится.
        tick_fake(&mut host, 2.5, &IDLE, &frame, &mut rt);
        assert_eq!(
            out_of(&frame, &mut rt, &host, 2, 1),
            BgValue::Entity(10),
            "Frame: память растянута до интервала тика"
        );
        // 3.5 с > интервала: память истекла, видимых целей нет.
        tick_fake(&mut host, 3.5, &IDLE, &frame, &mut rt);
        assert_eq!(out_of(&frame, &mut rt, &host, 2, 1), BgValue::Entity(0));

        // Fixed: тот же interval не растягивает память.
        let fixed = timed_plan(&params, 3.0, true);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &fixed);
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        tick_fake(&mut host, 2.5, &IDLE, &fixed, &mut rt);
        assert_eq!(
            out_of(&fixed, &mut rt, &host, 2, 1),
            BgValue::Entity(0),
            "Fixed: интервал память не раздувает"
        );
    }

    /// Дистанционный LOD передаёт накопленный dt: память покрывает фактический
    /// пропущенный интервал, а не только ручной tick_interval.
    #[test]
    fn memory_covers_accumulated_distance_lod_dt() {
        let params = [
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(1.0)),
        ];
        let plan = timed_plan(&params, 0.0, false);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        let frame = BgFrame {
            dt: 2.0,
            play_time: 2.0,
            root_plan_uid: plan.plan_uid,
            input: &IDLE,
            events: &[],
            trace: false,
            debug: None,
        };
        crate::behavior_graph::tick(&mut host, SELF, &plan, &mut rt, &frame);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(10),
            "первый дальний тик после потери LOS сохраняет цель"
        );
        assert_eq!(out_of(&plan, &mut rt, &host, 2, 3), BgValue::Bool(false));

        let frame = BgFrame {
            dt: 2.5,
            play_time: 4.5,
            ..frame
        };
        crate::behavior_graph::tick(&mut host, SELF, &plan, &mut rt, &frame);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 1),
            BgValue::Entity(0),
            "после следующего интервала прежняя память истекает"
        );
    }

    /// Порт «позиция» — last_known_pos: видимая цель и памятная точка.
    #[test]
    fn position_output_reports_last_known_pos() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(5.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(1.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 4),
            BgValue::Vec3([1.0, 0.0, -5.0])
        );

        // Потеря LOS: цель сместилась, но «позиция» — последняя увиденная.
        host.ray = Some(BgRayHit {
            target: 99,
            dist: 1.0,
            point: glam::vec3(0.0, 1.6, -1.0),
            normal: Vec3::Z,
        });
        host.positions.insert(10, glam::vec3(3.0, 0.0, -7.0));
        tick_fake(&mut host, 1.0, &IDLE, &plan, &mut rt);
        assert_eq!(
            out_of(&plan, &mut rt, &host, 2, 4),
            BgValue::Vec3([1.0, 0.0, -5.0]),
            "позиция — последняя известная, а не текущая"
        );
    }

    /// Память цели переживает сейв/загрузку через save_local/load_local
    /// без потери target/last_seen.
    #[test]
    fn find_target_state_save_load() {
        let plan = find_plan(&[
            ("target_tag", BgParamValue::Str("enemy".into())),
            ("memory_s", BgParamValue::F32(2.0)),
        ]);
        let mut host = FakeHost::default();
        host.positions.insert(SELF, Vec3::ZERO);
        host.positions.insert(10, glam::vec3(0.0, 0.0, -5.0));
        tag(&mut host, 10, "enemy");
        let mut rt = run(&mut host, &plan);
        let reg = bg_registry();
        let save = graphon_behavior::save_runtime(&rt, &plan.graph, &reg, "восприятие");
        assert_eq!(save.locals.len(), 1, "память find-target сохраняется");

        let mut rt2 = BgRuntime::from_graph(&plan.graph);
        graphon_behavior::apply_runtime_save(&mut rt2, &plan.graph, &reg, &mut host, &save, "тест");
        let st = rt2
            .local_ref::<FindTargetState>(2)
            .expect("локаль восстановлена");
        assert_eq!(st.last_target, 10);
        assert_eq!(st.last_seen, 0.0);
        assert_eq!(out_of(&plan, &mut rt2, &host, 2, 1), BgValue::Entity(10));
        assert_eq!(
            out_of(&plan, &mut rt2, &host, 2, 4),
            BgValue::Vec3([0.0, 0.0, -5.0]),
            "last_known_pos пережил загрузку"
        );
    }
}
