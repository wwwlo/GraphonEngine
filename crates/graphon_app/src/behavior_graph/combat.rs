//! Домен боя поверх [`graphon_behavior::host::BgHost`]: боевой слой на
//! переменных графа (урон/лечение/здоровье), хитскан, оружие, перезарядка,
//! преследование, ragdoll. Домен живёт в app — ядро (graphon_behavior)
//! знает только форму: реестр + BgHost + generic-ноды. Публикация
//! Damage/Death — через `host.post_event`; состояние оружия — в
//! `BgRuntime::local` ноды.

use glam::Vec3;
use graphon_behavior::cx::{own_or, EvalCx, ExecCx};
use graphon_behavior::host::{BgEvent, EV_DAMAGE, EV_DEATH};
use graphon_behavior::model::{
    data_in, data_out, exec_port, BgNode, BgParamDefault, BgParamOptions, BgParamSpec, BgParamType,
    BgPort, BgType, BgValue, NEXT_OUT,
};
use graphon_behavior::registry::{BgNodeCategory, BgNodeDef};
use graphon_behavior::runtime::BgRayHit;
use std::any::Any;

// ─── Таблицы портов (паритет ports.rs graphon_app) ───────────────────────

const DAMAGE_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("сила", BgValue::F32(1.0)),
    data_in("цель", BgValue::Entity(0)),
];
const RAY_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("откуда", BgValue::Vec3([0.0; 3])),
    data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
    data_in("даль", BgValue::F32(100.0)),
];
const WEAPON_IN: &[BgPort] = &[
    exec_port("пуск"),
    data_in("откуда", BgValue::Vec3([0.0; 3])),
    data_in("взгляд", BgValue::Vec3([0.0, 0.0, -1.0])),
    data_in("даль", BgValue::F32(100.0)),
];
const RELOAD_IN: &[BgPort] = &[exec_port("пуск")];
const CHASE_IN: &[BgPort] = &[exec_port("пуск")];
const RAGDOLL_IN: &[BgPort] = &[exec_port("пуск"), data_in("цель", BgValue::Entity(0))];
// Луч: exec-продолжение + результат пуска (мимо — цель 0, дистанция 0,
// точка/нормаль нулевые).
const RAY_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("цель", BgType::Entity),
    data_out("дистанция", BgType::F32),
    data_out("точка", BgType::Vec3),
    data_out("нормаль", BgType::Vec3),
];
// Ragdoll: «не удалось» (порт 1) — нет физики/куклы у цели (забыт флаг
// ragdoll на ноде сцены?).
const RAGDOLL_OUT: &[BgPort] = &[exec_port("далее"), exec_port("не удалось")];
// Оружие: exec + выстрел/цель/дистанция/точка/нормаль/магазин/запас.
const WEAPON_OUT: &[BgPort] = &[
    exec_port("далее"),
    data_out("выстрел", BgType::Bool),
    data_out("цель", BgType::Entity),
    data_out("дистанция", BgType::F32),
    data_out("точка", BgType::Vec3),
    data_out("нормаль", BgType::Vec3),
    data_out("магазин", BgType::F32),
    data_out("запас", BgType::F32),
];

// ─── Боевой слой на переменных графа ─────────────────────────────────────

/// Урон по цели: вычитание из f32-переменной `var` (обычно «hp»).
/// Публикация событий шины — здесь, в одном месте: Damage при каждом
/// попадании, Death при переходе через 0 (OnDeath и OnDamageTaken цели
/// срабатывают в кадре смерти). Возвращает true, если цель умерла. Цель
/// без графа/переменной — вне боевой системы, no-op.
pub fn deal_damage(
    host: &mut dyn graphon_behavior::host::BgHost,
    target: u64,
    amount: f32,
    killer: u64,
    var: &str,
) -> bool {
    if amount <= 0.0 || target == 0 {
        return false;
    }
    let Some(cur) = host.entity_var_f32(target, var) else {
        return false;
    };
    if cur <= 0.0 {
        return false;
    }
    let left = (cur - amount).max(0.0);
    if !host.set_entity_var_f32(target, var, left) {
        return false;
    }
    host.post_event(BgEvent::new(
        EV_DAMAGE,
        killer,
        target,
        [("amount", BgValue::F32(amount))],
    ));
    if left > 0.0 {
        return false;
    }
    host.post_event(BgEvent::new(EV_DEATH, killer, target, []));
    true
}

// ─── Чистая математика выстрела (из world.rs graphon_app) ────────────────

fn frac(x: f32) -> f32 {
    x - x.floor()
}

/// Направление с конусным разбросом: отклонение от `dir` на угол до
/// `spread_deg` в псевдослучайной (детерминированной по времени) стороне.
pub fn spread_dir(dir: Vec3, spread_deg: f32, time: f32) -> Vec3 {
    let spread = spread_deg.to_radians();
    if spread <= 0.0 {
        return dir;
    }
    // Детерминированный джиттер из времени (как Rng::unit — без состояния).
    let a = frac((time * 7919.0).sin() * 43758.5453) * std::f32::consts::TAU;
    let r = frac((time * 104729.0).sin() * 24634.1234);
    let off = r * spread;
    let right = Vec3::Y.cross(dir).normalize_or_zero();
    let up = dir.cross(right);
    dir + (right * a.cos() + up * a.sin()) * off.tan()
}

/// TRS отрезка: тонкий бокс от `from` до `to` (фронт −Z — конвенция
/// look_at), толщина — поперечный масштаб. Трейсеры выстрелов.
pub fn segment_trs(from: Vec3, to: Vec3, thickness: f32) -> glam::Mat4 {
    let d = to - from;
    let len = d.length();
    if len < 1e-4 {
        return glam::Mat4::from_translation(from);
    }
    let dir = d / len;
    let z = -dir;
    let hint = if z.y.abs() > 0.95 { Vec3::X } else { Vec3::Y };
    let x = hint.cross(z).normalize_or_zero();
    let y = z.cross(x);
    glam::Mat4::from_cols(
        (x * thickness).extend(0.0),
        (y * thickness).extend(0.0),
        (z * len).extend(0.0),
        from.extend(1.0),
    )
}

// ─── Состояние ноды Weapon (в BgRuntime::local по id ноды) ───────────────

/// Состояние ноды Weapon: боезапас и таймеры. Заводится лениво от
/// параметров ноды — граф может менять резерв только через перезарядку.
#[derive(Clone, Copy, Debug)]
pub struct WeaponState {
    pub in_mag: f32,
    pub reserve: f32,
    /// Игровое время последнего выстрела.
    pub last_shot: f32,
    /// Оружие перезаряжается до этого времени (включительно — ещё занято).
    pub reload_until: f32,
    /// Результат луча последнего выстрела (data-выходы 2..5 читают до
    /// следующего пуска); None — ещё не стреляли/мимо.
    pub hit: Option<BgRayHit>,
}

/// DTO [`WeaponState`] для сейвов (Э2): glam-типы → массивы, абсолютные
/// тайминги игрового времени — как есть (мир восстанавливает play_time_s).
#[derive(serde::Serialize, serde::Deserialize)]
struct WeaponStateSave {
    in_mag: f32,
    reserve: f32,
    last_shot: f32,
    reload_until: f32,
    hit: Option<HitSave>,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct HitSave {
    target: u64,
    dist: f32,
    point: [f32; 3],
    normal: [f32; 3],
}

impl WeaponStateSave {
    fn of(st: &WeaponState) -> Self {
        Self {
            in_mag: st.in_mag,
            reserve: st.reserve,
            last_shot: st.last_shot,
            reload_until: st.reload_until,
            hit: st.hit.as_ref().map(|h| HitSave {
                target: h.target,
                dist: h.dist,
                point: h.point.to_array(),
                normal: h.normal.to_array(),
            }),
        }
    }
    fn into_state(self) -> WeaponState {
        WeaponState {
            in_mag: self.in_mag,
            reserve: self.reserve,
            last_shot: self.last_shot,
            reload_until: self.reload_until,
            hit: self.hit.map(|h| BgRayHit {
                target: h.target,
                dist: h.dist,
                point: Vec3::from_array(h.point),
                normal: Vec3::from_array(h.normal),
            }),
        }
    }
}

// ─── Дефы ────────────────────────────────────────────────────────────────

/// Урон по цели (цель без входа — своя сущность; переменная здоровья —
/// в теле ноды, обычно «hp»).
pub struct Damage;

impl BgNodeDef for Damage {
    fn kind_id(&self) -> &'static str {
        "damage"
    }
    fn title(&self) -> &'static str {
        "Урон"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        DAMAGE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("var", BgParamType::Str, BgParamDefault::Str("hp"))
                    .with_label("переменная")
                    .with_hint("hp"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let amount = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        let who = own_or(cx.self_id, target);
        deal_damage(
            cx.host,
            who,
            amount,
            cx.self_id,
            node.param_str_or("var", "hp"),
        );
        cx.next();
    }
}

/// Лечение: прибавка к текущей переменной; событий шины нет (это не урон).
pub struct Heal;

impl BgNodeDef for Heal {
    fn kind_id(&self) -> &'static str {
        "heal"
    }
    fn title(&self) -> &'static str {
        "Лечение"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        DAMAGE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("var", BgParamType::Str, BgParamDefault::Str("hp"))
                    .with_label("переменная")
                    .with_hint("hp"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let amount = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        let who = own_or(cx.self_id, target);
        let var = node.param_str_or("var", "hp");
        if let Some(cur) = cx.host.entity_var_f32(who, var) {
            cx.host.set_entity_var_f32(who, var, cur + amount.max(0.0));
        }
        cx.next();
    }
}

/// Прямая запись здоровья. Переход через 0 вниз — смерть (вверх —
/// воскрешение без событий; Death публикует только урон).
pub struct SetHealth;

impl BgNodeDef for SetHealth {
    fn kind_id(&self) -> &'static str {
        "set-health"
    }
    fn title(&self) -> &'static str {
        "Задать здоровье"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        DAMAGE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("var", BgParamType::Str, BgParamDefault::Str("hp"))
                    .with_label("переменная")
                    .with_hint("hp"),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let value = cx.eval_in_f32(1);
        let target = cx.eval_in_entity(2);
        let who = own_or(cx.self_id, target);
        let var = node.param_str_or("var", "hp");
        if let Some(cur) = cx.host.entity_var_f32(who, var) {
            let new = value.max(0.0);
            cx.host.set_entity_var_f32(who, var, new);
            if cur > 0.0 && new <= 0.0 {
                cx.host.post_event(BgEvent::new(EV_DEATH, 0, who, []));
            }
        }
        cx.next();
    }
}

/// Хитскан: результат пишется в local ноды — data-выходы (цель/дистанция/
/// точка/нормаль) читают его до следующего пуска; две ноды Raycast в графе
/// не перекрываются.
pub struct Raycast;

impl BgNodeDef for Raycast {
    fn kind_id(&self) -> &'static str {
        "raycast"
    }
    fn title(&self) -> &'static str {
        "Пустить луч"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        RAY_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        RAY_OUT
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let o = cx.eval_in_vec3(1);
        let d = cx.eval_in_vec3(2);
        let max = cx.eval_in_f32(3);
        let origin = glam::vec3(o[0], o[1], o[2]);
        let dir = glam::Vec3::from_array(d).normalize_or_zero();
        let hit = cx.host.cast_ray(origin, dir, max.max(0.0), cx.self_id);
        cx.rt.local_set(node.id, hit);
        cx.next();
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порты 1..4: цель/дистанция/точка/нормаль; мимо — цель 0,
        // дистанция 0.
        let ray = cx
            .rt
            .local_ref::<Option<BgRayHit>>(node.id)
            .copied()
            .flatten();
        Some(match (ray, port) {
            (Some(hit), 1) => BgValue::Entity(hit.target),
            (Some(hit), 2) => BgValue::F32(hit.dist),
            (Some(hit), 3) => BgValue::Vec3(hit.point.to_array()),
            (Some(hit), 4) => BgValue::Vec3(hit.normal.to_array()),
            _ => match port {
                1 => BgValue::Entity(0),
                3 | 4 => BgValue::Vec3([0.0; 3]),
                _ => BgValue::F32(0.0),
            },
        })
    }
}

/// Оружие: кулдаун → перезарядка (сам стартует на пустом магазине;
/// завершение ленивое — следующим exec) → выстрел с разбросом. Без
/// выстрела «выстрел»=false, цель 0; магазин/запас честные всегда.
/// Состояние — в BgRuntime::local на ноду.
pub struct Weapon;

/// Трейсер/вспышка — спавн эффектов через хост (дефолты fx.* — паритет
/// serde-полей WeaponFx; каноника v2 опущенные не пишет).
const FX_TRACER_NAME: &str = "Трейсер";
const FX_FLASH_NAME: &str = "Вспышка";
const FX_TRACER_MESH: &str = "procedural:cube";
const FX_TRACER_THICKNESS: f32 = 0.012;
const FX_TRACER_LIFETIME: f32 = 0.05;
const FX_FLASH_LIFETIME: f32 = 0.03;
const FX_MUZZLE_RIGHT: f32 = 0.12;
const FX_MUZZLE_DOWN: f32 = 0.08;

/// Кеш числовых параметров оружия (раз на компиляцию; строки — var и
/// fx.* — заимствуются из node без аллокаций, не кешируются).
#[derive(Clone, Copy)]
struct WeaponBaked {
    damage: f32,
    rpm: f32,
    magazine: f32,
    reserve: f32,
    reload_time: f32,
    spread_deg: f32,
    tracer: bool,
}

impl WeaponBaked {
    fn of(node: &BgNode) -> Self {
        Self {
            damage: node.param_f32("damage", 0.0),
            rpm: node.param_f32("rpm", 0.0),
            magazine: node.param_f32("magazine", 0.0),
            reserve: node.param_f32("reserve", 0.0),
            reload_time: node.param_f32("reload_time", 0.0),
            spread_deg: node.param_f32("spread_deg", 0.0),
            tracer: node.param_bool("tracer", false),
        }
    }
}

/// Кеш числовых параметров преследования (строки — target_tag/var — не
/// кешируются).
#[derive(Clone, Copy)]
struct ChaseBaked {
    speed: f32,
    attack_range: f32,
    attack_damage: f32,
    attack_rate: f32,
    radius: f32,
    half_height: f32,
}

impl ChaseBaked {
    fn of(node: &BgNode) -> Self {
        Self {
            speed: node.param_f32("speed", 0.0),
            attack_range: node.param_f32("attack_range", 0.0),
            attack_damage: node.param_f32("attack_damage", 0.0),
            attack_rate: node.param_f32("attack_rate", 0.0),
            radius: node.param_f32("radius", 0.0),
            half_height: node.param_f32("half_height", 0.0),
        }
    }
}

impl BgNodeDef for Weapon {
    fn kind_id(&self) -> &'static str {
        "weapon"
    }
    fn title(&self) -> &'static str {
        "Оружие"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn is_latent(&self) -> bool {
        true
    }
    fn inputs(&self) -> &'static [BgPort] {
        WEAPON_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        WEAPON_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] = &[
            BgParamSpec::required("damage", BgParamType::F32),
            BgParamSpec::required("rpm", BgParamType::F32),
            BgParamSpec::required("magazine", BgParamType::F32),
            BgParamSpec::required("reserve", BgParamType::F32),
            BgParamSpec::required("reload_time", BgParamType::F32),
            BgParamSpec::required("spread_deg", BgParamType::F32),
            BgParamSpec::required("tracer", BgParamType::Bool),
            BgParamSpec::with_default(
                "fx.tracer_name",
                BgParamType::Str,
                BgParamDefault::Str(FX_TRACER_NAME),
            ),
            BgParamSpec::with_default(
                "fx.flash_name",
                BgParamType::Str,
                BgParamDefault::Str(FX_FLASH_NAME),
            ),
            BgParamSpec::with_default(
                "fx.tracer_mesh",
                BgParamType::Str,
                BgParamDefault::Str(FX_TRACER_MESH),
            ),
            BgParamSpec::with_default(
                "fx.tracer_thickness",
                BgParamType::F32,
                BgParamDefault::F32(FX_TRACER_THICKNESS),
            ),
            BgParamSpec::with_default(
                "fx.tracer_lifetime",
                BgParamType::F32,
                BgParamDefault::F32(FX_TRACER_LIFETIME),
            ),
            BgParamSpec::with_default(
                "fx.flash_lifetime",
                BgParamType::F32,
                BgParamDefault::F32(FX_FLASH_LIFETIME),
            ),
            BgParamSpec::with_default(
                "fx.muzzle_right",
                BgParamType::F32,
                BgParamDefault::F32(FX_MUZZLE_RIGHT),
            ),
            BgParamSpec::with_default(
                "fx.muzzle_down",
                BgParamType::F32,
                BgParamDefault::F32(FX_MUZZLE_DOWN),
            ),
            BgParamSpec::with_default("var", BgParamType::Str, BgParamDefault::Str("hp")),
        ];
        P
    }
    fn bake(&self, node: &BgNode) -> Result<Option<std::sync::Arc<dyn Any + Send + Sync>>, String> {
        Ok(Some(std::sync::Arc::new(WeaponBaked::of(node))))
    }
    // Сейв-хуки (Э2): боезапас и тайминги переживают загрузку; результат
    // последнего выстрела — тоже (data-выходы читают его до следующего пуска).
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn Any,
        _reg: &graphon_behavior::BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let st = local.downcast_ref::<WeaponState>()?;
        serde_yaml_ng::to_value(WeaponStateSave::of(st)).ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn Any + Send>> {
        let s: WeaponStateSave = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(s.into_state()))
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let b = cx
            .baked::<WeaponBaked>()
            .copied()
            .unwrap_or_else(|| WeaponBaked::of(node));
        let (damage, rpm, magazine, reserve, reload_time, spread_deg, tracer) = (
            b.damage,
            b.rpm,
            b.magazine,
            b.reserve,
            b.reload_time,
            b.spread_deg,
            b.tracer,
        );
        let var = node.param_str_or("var", "hp");

        let mut fired = false;
        let mut hit: Option<BgRayHit> = None;
        // Правки st — в узком скоупе: eval'ы выстрела требуют &mut rt
        // целиком (заём st конфликтует).
        {
            let st = cx.rt.local_entry::<WeaponState>(node.id, || WeaponState {
                in_mag: magazine.max(0.0),
                reserve: reserve.max(0.0),
                last_shot: f32::NEG_INFINITY,
                reload_until: f32::NEG_INFINITY,
                hit: None,
            });
            let busy = cx.frame.play_time < st.reload_until;
            let cooldown = 60.0 / rpm.max(1e-3);
            if !busy && cx.frame.play_time - st.last_shot >= cooldown {
                // Ленивое завершение перезарядки: докидываем магазин из запаса.
                if st.reload_until > f32::NEG_INFINITY
                    && cx.frame.play_time >= st.reload_until
                    && st.in_mag < magazine
                    && st.reserve > 0.0
                {
                    let need = (magazine - st.in_mag).min(st.reserve);
                    st.in_mag += need;
                    st.reserve -= need;
                    st.reload_until = f32::NEG_INFINITY;
                }
                if st.in_mag <= 0.0 {
                    if st.reserve > 0.0 {
                        // Пустой магазин и есть чем — перезарядка сама.
                        st.reload_until = cx.frame.play_time + reload_time.max(0.0);
                    }
                } else {
                    st.in_mag -= 1.0;
                    st.last_shot = cx.frame.play_time;
                    fired = true;
                }
            }
        }
        if fired {
            let o = cx.eval_in_vec3(1);
            let d = cx.eval_in_vec3(2);
            let max = cx.eval_in_f32(3);
            let origin = glam::vec3(o[0], o[1], o[2]);
            let mut dir = glam::Vec3::from_array(d);
            if dir.length_squared() < 1e-8 {
                dir = glam::Vec3::NEG_Z;
            }
            let dir = spread_dir(dir.normalize_or_zero(), spread_deg, cx.frame.play_time);
            hit = cx.host.cast_ray(origin, dir, max.max(0.0), cx.self_id);
            if tracer {
                // Трейсер от «дула» (чуть правее-ниже глаза) к точке
                // попадания; мимо — на максимальную дистанцию.
                let tracer_mesh = node.param_str_or("fx.tracer_mesh", FX_TRACER_MESH);
                let tracer_name = node.param_str_or("fx.tracer_name", FX_TRACER_NAME);
                let flash_name = node.param_str_or("fx.flash_name", FX_FLASH_NAME);
                let muzzle_right = node.param_f32("fx.muzzle_right", FX_MUZZLE_RIGHT);
                let muzzle_down = node.param_f32("fx.muzzle_down", FX_MUZZLE_DOWN);
                let right = glam::Vec3::Y.cross(dir).normalize_or_zero() * muzzle_right;
                let muzzle = origin + right - glam::Vec3::Y * muzzle_down;
                let end = hit
                    .as_ref()
                    .map_or(origin + dir * max.max(0.0), |h| h.point);
                let m = segment_trs(
                    muzzle,
                    end,
                    node.param_f32("fx.tracer_thickness", FX_TRACER_THICKNESS),
                );
                cx.host.spawn_fx(
                    tracer_name,
                    tracer_mesh,
                    m,
                    node.param_f32("fx.tracer_lifetime", FX_TRACER_LIFETIME),
                );
                let flash = glam::Mat4::from_scale_rotation_translation(
                    glam::Vec3::splat(0.06),
                    glam::Quat::IDENTITY,
                    muzzle,
                );
                cx.host.spawn_fx(
                    flash_name,
                    tracer_mesh,
                    flash,
                    node.param_f32("fx.flash_lifetime", FX_FLASH_LIFETIME),
                );
            }
            if let Some(h) = hit {
                let (target, point, normal) = (h.target, h.point, h.normal);
                cx.host.spawn_hit_decal(point, normal);
                deal_damage(cx.host, target, damage, cx.self_id, var);
            }
        }
        // Результат выстрела — в состояние ноды: data-выходы цели/точки
        // читают его; «выстрел» — payload этой ноды кадра.
        if let Some(st) = cx.rt.local_mut::<WeaponState>(node.id) {
            st.hit = hit;
        }
        cx.set_payload(fired);
        cx.next();
    }
    fn eval_out(&self, node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        // Порт 1 «выстрел» (payload), 2..5 — результат луча выстрела
        // (состояние ноды), 6/7 — боезапас ноды (нет состояния — параметры).
        let magazine = node.param_f32("magazine", 0.0);
        let reserve = node.param_f32("reserve", 0.0);
        let ray = cx
            .rt
            .local_ref::<WeaponState>(node.id)
            .and_then(|st| st.hit);
        Some(match port {
            1 => BgValue::Bool(cx.payload::<bool>().copied().unwrap_or(false)),
            2 => BgValue::Entity(ray.map_or(0, |h| h.target)),
            3 => BgValue::F32(ray.map_or(0.0, |h| h.dist)),
            4 => BgValue::Vec3(ray.map_or([0.0; 3], |h| h.point.to_array())),
            5 => BgValue::Vec3(ray.map_or([0.0; 3], |h| h.normal.to_array())),
            _ => BgValue::F32(cx.rt.local_ref::<WeaponState>(node.id).map_or(
                if port == 6 { magazine } else { reserve },
                |st| {
                    if port == 6 {
                        st.in_mag
                    } else {
                        st.reserve
                    }
                },
            )),
        })
    }
}

/// Перезарядить: старт перезарядки первой ноды Weapon графа.
pub struct Reload;

impl BgNodeDef for Reload {
    fn kind_id(&self) -> &'static str {
        "reload"
    }
    fn title(&self) -> &'static str {
        "Перезарядить"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        RELOAD_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
    }
    fn exec(&self, _node: &BgNode, cx: &mut ExecCx) {
        let weapon = cx.plan.graph.nodes.iter().find(|n| n.kind == "weapon");
        if let Some(w) = weapon {
            let magazine = w.param_f32("magazine", 0.0);
            let reload_time = w.param_f32("reload_time", 0.0);
            let st = cx.rt.local_entry::<WeaponState>(w.id, || WeaponState {
                in_mag: magazine.max(0.0),
                reserve: 0.0,
                last_shot: f32::NEG_INFINITY,
                reload_until: f32::NEG_INFINITY,
                hit: None,
            });
            // Повторный exec во время перезарядки её не продлевает.
            if cx.frame.play_time >= st.reload_until && st.in_mag < magazine && st.reserve > 0.0 {
                st.reload_until = cx.frame.play_time + reload_time.max(0.0);
            }
        }
        cx.next();
    }
}

/// Преследование: ближайший с тегом; дальше радиуса — идём (капсула,
/// фейсинг в move_character хоста), в радиусе — удар с кулдауном
/// attack_rate.
pub struct Chase;

impl BgNodeDef for Chase {
    fn kind_id(&self) -> &'static str {
        "chase"
    }
    fn title(&self) -> &'static str {
        "Преследовать и атаковать"
    }
    fn title_of(&self, node: &BgNode) -> String {
        format!(
            "Преследовать «{}»{}",
            node.param_str_or("target_tag", ""),
            if node.param_bool("include_children", false) {
                "+"
            } else {
                ""
            }
        )
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        CHASE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        NEXT_OUT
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
            BgParamSpec::required("speed", BgParamType::F32),
            BgParamSpec::required("attack_range", BgParamType::F32),
            BgParamSpec::required("attack_damage", BgParamType::F32),
            BgParamSpec::required("attack_rate", BgParamType::F32),
            BgParamSpec::required("radius", BgParamType::F32),
            BgParamSpec::required("half_height", BgParamType::F32),
            BgParamSpec::with_default("var", BgParamType::Str, BgParamDefault::Str("hp")),
        ];
        P
    }
    fn bake(&self, node: &BgNode) -> Result<Option<std::sync::Arc<dyn Any + Send + Sync>>, String> {
        Ok(Some(std::sync::Arc::new(ChaseBaked::of(node))))
    }
    // Сейв-хуки (Э2): кулдаун удара — абсолютное игровое время (f32 в local).
    fn save_local(
        &self,
        _node: &BgNode,
        local: &dyn Any,
        _reg: &graphon_behavior::BgNodeRegistry,
    ) -> Option<serde_yaml_ng::Value> {
        let cd = local.downcast_ref::<f32>()?;
        serde_yaml_ng::to_value(*cd).ok()
    }
    fn load_local(
        &self,
        _node: &BgNode,
        value: serde_yaml_ng::Value,
        _reg: &graphon_behavior::BgNodeRegistry,
        _host: &mut dyn graphon_behavior::BgHost,
    ) -> Option<Box<dyn Any + Send>> {
        let cd: f64 = serde_yaml_ng::from_value(value).ok()?;
        Some(Box::new(cd as f32))
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let target_tag = node.param_str("target_tag");
        let include_children = node.param_bool("include_children", false);
        let b = cx
            .baked::<ChaseBaked>()
            .copied()
            .unwrap_or_else(|| ChaseBaked::of(node));
        let (speed, attack_range, attack_damage, attack_rate, radius, half_height) = (
            b.speed,
            b.attack_range,
            b.attack_damage,
            b.attack_rate,
            b.radius,
            b.half_height,
        );
        let var = node.param_str_or("var", "hp");
        let dt = cx.frame.dt;
        let self_id = cx.self_id;
        // Снимок ближайшей цели ДО &mut-действий (borrow). Кэшированный
        // запрос: Chase тикает каждый кадр, rescan сцены на агента дорог.
        let from = cx.host.entity_position(self_id);
        let target = from.and_then(|from| {
            let mut best: Option<(u64, f32)> = None;
            for id in cx.host.find_by_tag_cached(target_tag, include_children) {
                if let Some(p) = cx.host.entity_position(id) {
                    let d = (p - from).length();
                    if best.map_or(true, |(_, bd)| d < bd) {
                        best = Some((id, d));
                    }
                }
            }
            best
        });
        if let (Some(from), Some((target_id, dist))) = (from, target) {
            if dist > attack_range {
                let to = cx
                    .host
                    .entity_position(target_id)
                    .map_or(glam::Vec3::ZERO, |p| p - from)
                    .normalize_or_zero()
                    * (speed * dt);
                cx.host
                    .move_character(self_id, to, radius.max(1e-3), half_height.max(1e-3), dt);
            } else {
                let cd = cx
                    .rt
                    .local_ref::<f32>(node.id)
                    .copied()
                    .unwrap_or(f32::NEG_INFINITY);
                if cx.frame.play_time >= cd {
                    deal_damage(cx.host, target_id, attack_damage, self_id, var);
                    *cx.rt.local_entry::<f32>(node.id, || f32::NEG_INFINITY) =
                        cx.frame.play_time + attack_rate.max(0.01);
                }
            }
        }
        cx.next();
    }
}

/// Ragdoll: включить/выключить физ-куклу цели (флаг в теле ноды; «цель»
/// 0 = себя). Кукла строится в start_play только для нод сцены с флагом
/// ragdoll; 0 тел — нет физики/куклы → «не удалось».
pub struct Ragdoll;

impl BgNodeDef for Ragdoll {
    fn kind_id(&self) -> &'static str {
        "ragdoll"
    }
    fn title(&self) -> &'static str {
        "Ragdoll"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Combat
    }
    fn inputs(&self) -> &'static [BgPort] {
        RAGDOLL_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        RAGDOLL_OUT
    }
    fn params(&self) -> &'static [BgParamSpec] {
        const P: &[BgParamSpec] =
            &[
                BgParamSpec::with_default("active", BgParamType::Bool, BgParamDefault::Bool(true))
                    .with_label("активен")
                    .with_hint(
                        "вкл: кукла ведётся физикой; выкл: тела kinematic, позы из аниматора",
                    ),
            ];
        P
    }
    fn exec(&self, node: &BgNode, cx: &mut ExecCx) {
        let active = node.param_bool("active", true);
        let target = cx.eval_in_entity(1);
        let n = cx
            .host
            .set_ragdoll_active(own_or(cx.self_id, target), active);
        if n == 0 {
            cx.rt.warn_once(
                "ragdoll",
                "ragdoll: у цели нет куклы (флаг ragdoll у ноды сцены?)",
            );
            cx.walk_to(1);
            return;
        }
        cx.next();
    }
}

/// Дефы боя.
pub fn combat_defs() -> Vec<std::sync::Arc<dyn BgNodeDef>> {
    vec![
        std::sync::Arc::new(Damage),
        std::sync::Arc::new(Heal),
        std::sync::Arc::new(SetHealth),
        std::sync::Arc::new(Raycast),
        std::sync::Arc::new(Weapon),
        std::sync::Arc::new(Reload),
        std::sync::Arc::new(Chase),
        std::sync::Arc::new(Ragdoll),
    ]
}
