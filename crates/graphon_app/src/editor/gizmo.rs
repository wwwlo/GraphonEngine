//! Гизмо переноса/поворота/масштаба: хендлы, драг-машина,
//! математика (snap, плоскости, кольца), отрисовка (этапы 19, 25).
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

/// Ручка гизмо: мировые оси (глобальный режим — предсказуемо для
/// yaw-повёрнутых объектов) + квад XZ-плоскости для переноски по земле.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum GizmoHandle {
    AxisX,
    AxisY,
    AxisZ,
    PlaneXz,
    /// Кольца поворота вокруг МИРОВЫХ осей (этап 19).
    RotX,
    RotY,
    RotZ,
    /// Ручки масштаба (этап 24b): квадратные наконечники на продолжениях
    /// осей — тянут компоненту масштаба; ScaleCenter — центр (равномерно).
    ScaleX,
    ScaleY,
    ScaleZ,
    ScaleCenter,
}

impl GizmoHandle {
    /// Ось (у PlaneXz — нормаль плоскости; у Rot* — ось кольца;
    /// ScaleCenter — заглушка, у него оси нет).
    pub(crate) fn axis(self) -> Vec3 {
        match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => Vec3::X,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => Vec3::Y,
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => Vec3::Z,
            GizmoHandle::PlaneXz | GizmoHandle::ScaleCenter => Vec3::Y,
        }
    }

    /// Индекс оси в базисе гизмо (40b): 0=X, 1=Y, 2=Z (ScaleCenter — Y).
    pub(crate) fn axis_index(self) -> usize {
        match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => 0,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => 1,
            _ => 2,
        }
    }

    /// Компонента масштаба для Scale*-ручек (0=X, 1=Y, 2=Z).
    pub(crate) fn scale_index(self) -> usize {
        match self {
            GizmoHandle::ScaleX | GizmoHandle::AxisX => 0,
            GizmoHandle::ScaleY | GizmoHandle::AxisY => 1,
            _ => 2,
        }
    }

    pub(crate) fn is_rot(self) -> bool {
        matches!(
            self,
            GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ
        )
    }

    pub(crate) fn stroke(self, hovered: bool) -> egui::Stroke {
        let base = match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => crate::theme::AXIS_X,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => crate::theme::AXIS_Y,
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => crate::theme::AXIS_Z,
            GizmoHandle::PlaneXz => crate::theme::PLANE_XZ,
            // Равномерный масштаб — белый, как центральная точка.
            GizmoHandle::ScaleCenter => crate::theme::SCALE_CENTER,
        };
        let brighten = |c: u8| c.saturating_add(if hovered { 40 } else { 0 });
        egui::Stroke::new(
            if hovered { 3.5 } else { 2.5 },
            egui::Color32::from_rgb(
                brighten(base.r()),
                brighten(base.g()),
                brighten(base.b()),
            ),
        )
    }
}

/// Базис осей гизмо (40b): мировые или локальные — столбцы матрицы
/// поворота ЭЙЛЕРА КОМПОЗИТА (у привязанного листа локаль родителя ≠
/// локаль объекта, а гизмо живёт в мире). Порядок YXZ совпадает с trs().
pub(crate) fn gizmo_basis(local: bool, euler: Vec3) -> [Vec3; 3] {
    if !local {
        return [Vec3::X, Vec3::Y, Vec3::Z];
    }
    let m = glam::Mat3::from_euler(glam::EulerRot::YXZ, euler.y, euler.x, euler.z);
    [m.x_axis, m.y_axis, m.z_axis]
}

/// Длина стрелок и полуразмер квада — в мировых единицах, умноженных на
/// масштаб [`gizmo_world_scale`] (40a: константный экранный размер).
pub(crate) const GIZMO_AXIS_LEN: f32 = 1.4;
pub(crate) const GIZMO_PLANE_HALF: f32 = 0.42;
/// Длина лучей масштаба (этап 24b) — за стрелками переноса.
pub(crate) const GIZMO_SCALE_LEN: f32 = 2.1;
/// Гизмо занимает долю высоты экрана (40a): кольцо ≈ 8.5% высоты при любом
/// удалении — как в Blender/three.js. На дистанции 10 при fov 60° масштаб
/// ≈ 1.0, т.е. прежние мировые константы сохранялись на «типичном» виде.
pub(crate) const GIZMO_HEIGHT_FRACTION: f32 = 0.085;

/// Мировой масштаб ручек гизмо: столько мировых единиц в «единичной»
/// ручке, чтобы кольцо (RING_R=1) занимало [`GIZMO_HEIGHT_FRACTION`] высоты
/// экрана на данной дистанции. Чистая функция — покрыта тестами.
pub(crate) fn gizmo_world_scale(cam_pos: Vec3, origin: Vec3, fov_deg: f32) -> f32 {
    let dist = (origin - cam_pos).length().max(0.5);
    dist * (fov_deg * 0.5).to_radians().tan() * (2.0 * GIZMO_HEIGHT_FRACTION)
}

/// Ось, смотрящая почти вдоль взгляда (|dot| больше этого), вырождается в
/// точку — скрывается целиком (40a; пороги как у three.js 0.99).
const AXIS_HIDE_DOT: f32 = 0.99;
/// Ниже этого порога — начинается затухание (альфа ×0.35, как idot у
/// Blender).
const AXIS_FADE_DOT: f32 = 0.88;
/// Квад XZ прячется с ребра: взгляд почти в плоскости (⟂ нормали Y).
const PLANE_HIDE_DOT: f32 = 0.2;

/// Альфа-множитель оси из направления взгляда: 1.0 / 0.35 / 0 (скрыта).
fn axis_fade_of(view_dir: Vec3, axis: Vec3) -> f32 {
    let d = view_dir.dot(axis).abs();
    if d > AXIS_HIDE_DOT {
        0.0
    } else if d > AXIS_FADE_DOT {
        0.35
    } else {
        1.0
    }
}
/// Полуширина квадратного наконечника масштаба, физические px.
pub(crate) const GIZMO_SCALE_TIP_PX: f32 = 4.0;
/// Порог попадания в ось (физические пиксели).
pub(crate) const GIZMO_HIT_PX: f32 = 10.0;
/// Шаг снапа масштаба по Ctrl (фиксированный, как в Unity — у масштаба
/// свой инкремент, не шаг сетки).
pub(crate) const GIZMO_SCALE_SNAP: f32 = 0.1;

/// Активный драг: состояние на весь жест. `before` — снимок объекта на
/// старте: при отпускании пара (before, стало) становится undo-командой
/// (этап 5) — драг целиком одна команда, а не поток микрособытий.
pub(crate) struct GizmoDrag {
    pub(crate) handle: GizmoHandle,
    /// Позиция объекта на старте драга — точка отсчёта всех дельт.
    pub(crate) origin0: Vec3,
    /// Эйлеров поворот объекта на старте (ручки переноса его сохраняют).
    pub(crate) euler: Vec3,
    pub(crate) scale: Vec3,
    /// Мировой трансформ на старте (ручки поворота: R_delta ∘ world0).
    pub(crate) world0: Mat4,
    /// Базис плоскости кольца (⟂ оси, зафиксирован на старте драга).
    pub(crate) plane_u: Vec3,
    pub(crate) plane_v: Vec3,
    /// Последний угол указателя в базисе (дельты накапливаются через
    /// wrap_pi — переход через ±π не разворачивает жест).
    pub(crate) angle_last: f32,
    pub(crate) angle_total: f32,
    /// Стартовый экранный радиус «указатель — origin» (равномерный
    /// масштаб: фактор = текущий радиус / стартовый).
    pub(crate) dist0: f32,
    /// Снимок «до» — слот + значение (объект или пустышка); при отпускании
    /// пара уходит в push_entity_edit (свободные и префаб-сущности).
    pub(crate) slot: EntitySlot,
    pub(crate) before: EntityValue,
    /// Соседи мульти-драга (этап 25c): остальные выделенные со снимками на
    /// старте жеста. Та же дельта применяется каждому вокруг его origin.
    /// Пусто — драг только якоря.
    pub(crate) others: Vec<GizmoDragPeer>,
    /// Базис осей гизмо, зафиксированный на СТАРТЕ драга (40b): в локальном
    /// режиме объект крутится, а оси жеста остаются на месте — иначе драг
    /// «убегает». Снимок, не живая ссылка.
    pub(crate) basis: [Vec3; 3],
    /// Пивот мультиселекта (40c): среднее origin0 якоря и соседей; при
    /// одиночном драге совпадает с origin0. Вокруг него крутится и
    /// масштабируется пачка; в нём же рисуется гизмо.
    pub(crate) pivot: Vec3,
    /// Хит-точка захвата на оси (40c): дельта драга = (хит − хит0), а не
    /// проекция на ось от origin0 — захват в любом месте ручки не
    /// телепортирует объект под курсор (как pointStart/pointEnd в
    /// three.js). 0.0, если старт мимо плоскости.
    pub(crate) hit0_axis: f32,
    /// Хит-точка захвата на плоскости квада (40c), в базисе (u, v).
    pub(crate) hit0_du: f32,
    pub(crate) hit0_dv: f32,
    /// Мировая ось конуса прожектора на старте драга (40d): Some — кольцо
    /// крутит ось спота (yaw/pitch), композит света не трогается.
    pub(crate) axis0: Option<Vec3>,
    /// Последний поворот кольца (ось, накопленный угол) — 40d читает его
    /// для патча оси спота после применения пачки.
    pub(crate) last_rot: Option<(Vec3, f32)>,
}

/// Сосед мульти-драга (этап 25c): снимок сущности на старте жеста —
/// тот же набор полей, что у якоря ([`GizmoDrag`]).
pub(crate) struct GizmoDragPeer {
    pub(crate) slot: EntitySlot,
    pub(crate) before: EntityValue,
    pub(crate) origin0: Vec3,
    pub(crate) euler: Vec3,
    pub(crate) scale: Vec3,
    pub(crate) world0: Mat4,
}

/// Цепочка предков сущности по id (объекты и пустышки; камеры — корни).
/// Циклы в иерархии уже разрезает recompute_hierarchy — здесь просто стоп.
pub(crate) fn ancestor_ids(world: &World, id: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut cur = world
        .instances
        .iter()
        .find(|o| o.id == id)
        .and_then(|o| o.parent)
        .or_else(|| {
            world
                .groups
                .iter()
                .find(|g| g.id == id)
                .and_then(|g| g.parent)
        });
    while let Some(pid) = cur {
        if out.contains(&pid) || out.len() > 64 {
            break;
        }
        out.push(pid);
        cur = world
            .instances
            .iter()
            .find(|o| o.id == pid)
            .and_then(|o| o.parent)
            .or_else(|| {
                world
                    .groups
                    .iter()
                    .find(|g| g.id == pid)
                    .and_then(|g| g.parent)
            });
    }
    out
}

/// Набор соседей мульти-драга (этап 25c): все выделенные, кроме якоря-
/// гизмо; прыгун исключён (его матрицы пишет симуляция), сущности с
/// выделенным предком исключены — они едут с родителем (иначе двойное
/// смещение: родитель уже увёз ребёнка). Чистая функция — тестируется
/// без UI.
pub(crate) fn multi_drag_peers(world: &World, anchor_id: u64, extra: &[u64]) -> Vec<GizmoDragPeer> {
    let mut peers = Vec::new();
    for id in extra {
        if *id == anchor_id {
            continue;
        }
        let Some(slot) = EditorSession::entity_slot_of_id(world, *id) else {
            continue;
        };
        if matches!(slot, EntitySlot::Object(i) if world.hopper_index == Some(i)) {
            continue;
        }
        if ancestor_ids(world, *id)
            .iter()
            .any(|a| *a == anchor_id || extra.contains(a))
        {
            continue;
        }
        let transform = match slot {
            EntitySlot::Object(i) => world.instances.get(i).map(|o| o.instance.transform),
            EntitySlot::Group(i) => world.groups.get(i).map(|g| g.transform),
            EntitySlot::Camera(i) => world.cameras.get(i).map(|c| c.transform),
            EntitySlot::PostVolume(i) => world.post_volumes.get(i).map(|v| v.transform),
            _ => None,
        };
        let Some(world0) = transform else { continue };
        let (origin0, euler, scale) = decompose_trs(world0);
        let Some(before) = world.get_entity(slot) else {
            continue;
        };
        peers.push(GizmoDragPeer {
            slot,
            before,
            origin0,
            euler,
            scale,
            world0,
        });
    }
    peers
}

/// Правка драга одной сущности: сравнение трансформа «было/стало» — клик
/// без движения историю не засоряет. Мульти-драг (25c) зовёт её для
/// якоря и каждого соседа; пачка потом схлопывается в один Batch.
pub(crate) fn push_drag_edit(
    session: &mut EditorSession,
    world: &mut World,
    slot: EntitySlot,
    before: EntityValue,
) {
    let Some(after) = world.get_entity(slot) else {
        return;
    };
    let changed = before.id() != after.id()
        || match (&before, &after) {
            (EntityValue::Object(a), EntityValue::Object(b)) => {
                a.instance.transform != b.instance.transform
            }
            (EntityValue::Group(a), EntityValue::Group(b)) => a.transform != b.transform,
            (EntityValue::Camera(a), EntityValue::Camera(b)) => a.transform != b.transform,
            // Листья (26/39): правка — локальный трансформ (гизмо двигает
            // мир, set_world_transform_batch переводит в local); у спота —
            // ещё и ось конуса (40d: кольцо крутит yaw/pitch, local нет).
            (EntityValue::Light(a), EntityValue::Light(b)) => {
                a.local != b.local || a.spot != b.spot
            }
            (EntityValue::Emitter(a), EntityValue::Emitter(b)) => a.local != b.local,
            (EntityValue::Particles(a), EntityValue::Particles(b)) => a.local != b.local,
            (EntityValue::Decal(a), EntityValue::Decal(b)) => a.local != b.local,
            (EntityValue::PostVolume(a), EntityValue::PostVolume(b)) => a.local != b.local,
            _ => true,
        };
    if changed {
        session.push_entity_edit(world, slot, before, after);
    }
}

/// Дельта вдоль оси из луча указателя: луч пересекает плоскость драга,
/// смещение точки пересечения проецируется на ось. Нормаль плоскости —
/// компонент направления камеры, ПОПЕРЕЧНЫЙ оси: плоскость содержит ось
/// и развёрнута лицом к камере. (Плоскость «ось + камера» не годится —
/// камера лежит в ней, и луч указателя не пересекает её вовсе.)
/// None — вырожденный луч.
pub(crate) fn axis_delta(ro: Vec3, rd: Vec3, origin0: Vec3, axis: Vec3) -> Option<f32> {
    let view_dir = (ro - origin0).normalize_or_zero();
    let n = (view_dir - view_dir.dot(axis) * axis).normalize_or_zero();
    if n.length_squared() < 1e-6 {
        return None;
    }
    let denom = rd.dot(n);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin0 - ro).dot(n) / denom;
    if t <= 0.0 {
        return None; // плоскость за камерой
    }
    let p = ro + rd * t;
    Some((p - origin0).dot(axis))
}

/// Дельта (du, dv) для квада в базисе (u, v) — 40b: пересечение луча с
/// плоскостью через origin0, натянутой на u и v (нормаль u×v). При
/// (u, v) = (X, Z) совпадает с [`plane_xz_delta`].
pub(crate) fn plane_delta(
    ro: Vec3,
    rd: Vec3,
    origin0: Vec3,
    u: Vec3,
    v: Vec3,
) -> Option<(f32, f32)> {
    let n = u.cross(v);
    let denom = rd.dot(n);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin0 - ro).dot(n) / denom;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t - origin0;
    Some((p.dot(u), p.dot(v)))
}

/// Дельта (dx, dz) для квада XZ: пересечение луча с горизонтальной
/// плоскостью y = origin0.y (перенос по земле без изменения высоты).
pub(crate) fn plane_xz_delta(ro: Vec3, rd: Vec3, origin0: Vec3) -> Option<(f32, f32)> {
    if rd.y.abs() < 1e-5 {
        return None;
    }
    let t = (origin0.y - ro.y) / rd.y;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t;
    Some((p.x - origin0.x, p.z - origin0.z))
}

/// Снап дельты к сетке при зажатом Ctrl. Шаг — настройка редактора
/// (этап 24a), совпадает с шагом сетки.
pub(crate) fn snap(v: f32, enabled: bool, step: f32) -> f32 {
    if enabled {
        let step = step.max(1e-3);
        (v / step).round() * step
    } else {
        v
    }
}

/// Новый масштаб по оси (этап 24b): приращение по оси драга, компонента
/// зажата снизу 0.01 — нулевая/отрицательная ось вырождает трансформ.
pub(crate) fn scale_axis(scale0: Vec3, idx: usize, delta: f32) -> Vec3 {
    let mut s = scale0;
    s[idx] = (s[idx] + delta).max(0.01);
    s
}

/// Равномерный масштаб (ручка в центре): фактор = отношение экранных
/// радиусов «указатель — origin»; минимум 0.01 по всем компонентам.
pub(crate) fn scale_uniform(scale0: Vec3, dist0: f32, dist: f32) -> Vec3 {
    (scale0 * (dist / dist0.max(4.0))).max(Vec3::splat(0.01))
}

/// Устойчивый ортонормированный базис (u, v) плоскости с нормалью axis.
pub(crate) fn plane_basis(axis: Vec3) -> (Vec3, Vec3) {
    let helper = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
    let u = helper.cross(axis).normalize();
    let v = axis.cross(u);
    (u, v)
}

/// Угол луча на плоскости кольца (нормаль axis через origin) в базисе
/// (u, v). None — луч параллелен плоскости или та за камерой.
pub(crate) fn plane_angle(
    ro: Vec3,
    rd: Vec3,
    origin: Vec3,
    axis: Vec3,
) -> Option<(Vec3, Vec3, f32)> {
    let denom = rd.dot(axis);
    if denom.abs() < 1e-5 {
        return None;
    }
    let t = (origin - ro).dot(axis) / denom;
    if t <= 0.0 {
        return None;
    }
    let p = ro + rd * t - origin;
    let (u, v) = plane_basis(axis);
    Some((u, v, p.dot(v).atan2(p.dot(u))))
}

/// Нормализация угла в (−π, π].
pub(crate) fn wrap_pi(a: f32) -> f32 {
    let mut a = a;
    while a > std::f32::consts::PI {
        a -= std::f32::consts::TAU;
    }
    while a < -std::f32::consts::PI {
        a += std::f32::consts::TAU;
    }
    a
}

/// Кольцо поворота и его снап при зажатом Ctrl.
pub(crate) const GIZMO_ROT_SNAP_DEG: f32 = 15.0;
pub(crate) const GIZMO_RING_R: f32 = 1.0;
pub(crate) const GIZMO_RING_SEG: usize = 48;

pub(crate) fn snap_angle(a: f32, enabled: bool) -> f32 {
    if enabled {
        let step = GIZMO_ROT_SNAP_DEG.to_radians();
        (a / step).round() * step
    } else {
        a
    }
}

/// Мир → физические пиксели окна (None — точка за камерой). Та же развёртка
/// Y, что в probe (экранный Y вниз, NDC — вверх). Используется гизмо и
/// значками сущностей (icons.rs).
pub(crate) fn to_screen(vp: glam::Mat4, w: f32, h: f32, p: Vec3) -> Option<egui::Pos2> {
    let c = vp * p.extend(1.0);
    if c.w <= 1e-4 {
        return None;
    }
    let ndc = c.truncate() / c.w;
    Some(egui::pos2((ndc.x + 1.0) * 0.5 * w, (1.0 - ndc.y) * 0.5 * h))
}

/// Расстояние от точки до отрезка (px) — хит-тест оси.
pub(crate) fn dist_to_segment(p: egui::Pos2, a: egui::Pos2, b: egui::Pos2) -> f32 {
    let ab = b - a;
    let len2 = ab.length_sq();
    let t = if len2 < 1e-6 {
        0.0
    } else {
        ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
    };
    (p - (a + ab * t)).length()
}

/// Точка внутри выпуклого квада (кроссы всех рёбер одного знака).
pub(crate) fn point_in_quad(p: egui::Pos2, quad: &[egui::Pos2; 4]) -> bool {
    let mut sign = 0.0f32;
    for i in 0..4 {
        let a = quad[i];
        let b = quad[(i + 1) % 4];
        let cross = (b - a).x * (p - a).y - (b - a).y * (p - a).x;
        if cross.abs() < 1e-9 {
            continue;
        }
        let s = cross.signum();
        if sign == 0.0 {
            sign = s;
        } else if s != sign {
            return false;
        }
    }
    true
}

/// Гизмо переноса: рисование и интеракция в egui-слое. Хит-тест — в
/// экранных координатах (порог [`GIZMO_HIT_PX`]), драг — ray-plane
/// пересечение (луч через [`World::screen_ray`], тот же, что у пробы).
/// egui работает в points, вся гизмо-математика — в физических пикселях:
/// на границе умножаем/делим на pixels_per_point.
/// Цель гизмо: объект или пустышка (этап 20).
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum GizmoNode {
    Object(usize),
    Group(usize),
    /// Камера (этап 21): двигается гизмо как пустышка (корневая сущность).
    Camera(usize),
    /// Точечный свет (этап 26): только перенос.
    Light(usize),
    /// Свободный эмиттер звука (этап 26); привязанный наследует позицию
    /// хозяина — гизмо не рисуется.
    Emitter(usize),
    /// Свободная партикл-система (этап 26); та же семантика attach.
    Particles(usize),
    /// Декаль (этап 26): перенос двигает центр (модель декали).
    Decal(usize),
    /// Пост-вольюм (локальный пост): перенос/поворот/масштаб зоны.
    PostVolume(usize),
}

impl GizmoNode {
    pub(crate) fn world_transform(&self, world: &World) -> Option<Mat4> {
        match *self {
            GizmoNode::Object(i) => world.instances.get(i).map(|o| o.instance.transform),
            GizmoNode::Group(i) => world.groups.get(i).map(|g| g.transform),
            GizmoNode::Camera(i) => world.cameras.get(i).map(|c| c.transform),
            // Листья (26/39): композит целиком (у света — локальная поза +
            // поворот родителя; у декали — модель пятна с поворотом).
            GizmoNode::Light(i) => world.lights.get(i).map(|l| l.transform),
            GizmoNode::Emitter(i) => world.emitters.get(i).map(|e| e.transform),
            GizmoNode::Particles(i) => world.particles.get(i).map(|p| p.transform),
            GizmoNode::Decal(i) => world.decals.get(i).map(|d| d.snapshot.model),
            GizmoNode::PostVolume(i) => world.post_volumes.get(i).map(|v| v.transform),
        }
    }

    pub(crate) fn slot(&self) -> EntitySlot {
        match *self {
            GizmoNode::Object(i) => EntitySlot::Object(i),
            GizmoNode::Group(i) => EntitySlot::Group(i),
            GizmoNode::Camera(i) => EntitySlot::Camera(i),
            GizmoNode::Light(i) => EntitySlot::Light(i),
            GizmoNode::Emitter(i) => EntitySlot::Emitter(i),
            GizmoNode::Particles(i) => EntitySlot::Particles(i),
            GizmoNode::Decal(i) => EntitySlot::Decal(i),
            GizmoNode::PostVolume(i) => EntitySlot::PostVolume(i),
        }
    }

    /// Лучи масштаба (24b): только у структурных сущностей — у листьев
    /// масштаба нет.
    pub(crate) fn scale_allowed(&self) -> bool {
        matches!(
            *self,
            GizmoNode::Object(_)
                | GizmoNode::Group(_)
                | GizmoNode::Camera(_)
                | GizmoNode::PostVolume(_)
        )
    }

    /// Кольца поворота (40d): у объектов/пустышек/камер — всегда; у декали
    /// — да (rot в локальной позе, формат .ges 39b); у света — только у
    /// ПРОЖЕКТОРА (кольцо крутит ось конуса); эмиттер/частицы/точечный
    /// свет — перенос только.
    pub(crate) fn rot_allowed(&self, world: &World) -> bool {
        match *self {
            GizmoNode::Object(_) | GizmoNode::Group(_) | GizmoNode::Camera(_) => true,
            GizmoNode::Decal(_) | GizmoNode::PostVolume(_) => true,
            GizmoNode::Light(i) => world.lights.get(i).is_some_and(|l| l.spot.is_some()),
            GizmoNode::Emitter(_) | GizmoNode::Particles(_) => false,
        }
    }
}

/// Экранная геометрия гизмо (в физических пикселях): проекция ручек кадра.
/// Чистая функция от матрицы камеры — покрыта тестами через to_screen.
pub(crate) struct GizmoScreen {
    pub(crate) origin_px: egui::Pos2,
    /// Оси-стрелки переноса.
    pub(crate) ends: [(GizmoHandle, Option<egui::Pos2>); 3],
    /// Лучи масштаба (этап 24b) — продолжения осей; у move-only типов нет.
    pub(crate) scale_ends: Vec<(GizmoHandle, Option<egui::Pos2>)>,
    /// Квад плоскости XZ.
    pub(crate) plane_quad: Option<[egui::Pos2; 4]>,
    /// Кольца поворота: полилинии в экранных px, точки за камерой рвут линию.
    pub(crate) rings: Vec<(GizmoHandle, Vec<Vec<egui::Pos2>>)>,
    /// Альфа ручек (40a): 0 — скрыта (ось вдоль взгляда), 0.35 — затухает,
    /// 1.0 — обычная. Хит-тест пропускает скрытые.
    pub(crate) fades: Vec<(GizmoHandle, f32)>,
}

impl GizmoScreen {
    /// Альфа ручки (нет записи — ручка без затухания, 1.0).
    pub(crate) fn fade(&self, h: GizmoHandle) -> f32 {
        self.fades
            .iter()
            .find(|(k, _)| *k == h)
            .map_or(1.0, |(_, f)| *f)
    }

    /// Вернуть видимость всем ручкам оси `h` (40a: начатый драг не рвём —
    /// ось, вдоль которой смотрит камера, остаётся видимой до отпускания).
    pub(crate) fn set_axis_fade(&mut self, h: GizmoHandle, v: f32) {
        let axis = h.axis();
        for (k, f) in &mut self.fades {
            if k.axis() == axis {
                *f = v;
            }
        }
    }
}

/// Проекция всех ручек гизмо на экран (чистая, без egui-состояния).
/// `s` — мировой масштаб ручек ([`gizmo_world_scale`]), `view_dir` —
/// направление взгляда (фейд осей).
pub(crate) fn gizmo_screen_geometry(
    vp: glam::Mat4,
    w: f32,
    h: f32,
    origin: Vec3,
    scale_on: bool,
    rings_on: bool,
    s: f32,
    view_dir: Vec3,
    basis: [Vec3; 3],
) -> GizmoScreen {
    let origin_px = to_screen(vp, w, h, origin);
    let ends = [
        (
            GizmoHandle::AxisX,
            to_screen(vp, w, h, origin + basis[0] * (GIZMO_AXIS_LEN * s)),
        ),
        (
            GizmoHandle::AxisY,
            to_screen(vp, w, h, origin + basis[1] * (GIZMO_AXIS_LEN * s)),
        ),
        (
            GizmoHandle::AxisZ,
            to_screen(vp, w, h, origin + basis[2] * (GIZMO_AXIS_LEN * s)),
        ),
    ];
    let scale_ends: Vec<(GizmoHandle, Option<egui::Pos2>)> = if !scale_on {
        Vec::new()
    } else {
        vec![
            (
                GizmoHandle::ScaleX,
                to_screen(vp, w, h, origin + basis[0] * (GIZMO_SCALE_LEN * s)),
            ),
            (
                GizmoHandle::ScaleY,
                to_screen(vp, w, h, origin + basis[1] * (GIZMO_SCALE_LEN * s)),
            ),
            (
                GizmoHandle::ScaleZ,
                to_screen(vp, w, h, origin + basis[2] * (GIZMO_SCALE_LEN * s)),
            ),
        ]
    };
    // Квад XZ — в базисе гизмо (40b): углы из локальных X и Z.
    let plane_quad: Option<[egui::Pos2; 4]> = (|| {
        let ps = GIZMO_PLANE_HALF * s;
        let corners = [
            origin - basis[0] * ps - basis[2] * ps,
            origin + basis[0] * ps - basis[2] * ps,
            origin + basis[0] * ps + basis[2] * ps,
            origin - basis[0] * ps + basis[2] * ps,
        ];
        let mut q = [egui::Pos2::ZERO; 4];
        for (i, c) in corners.iter().enumerate() {
            q[i] = to_screen(vp, w, h, *c)?;
        }
        Some(q)
    })();
    let ring_handles = [
        (GizmoHandle::RotX, basis[0]),
        (GizmoHandle::RotY, basis[1]),
        (GizmoHandle::RotZ, basis[2]),
    ];
    let ring_screen = |axis: Vec3| -> Vec<Vec<egui::Pos2>> {
        let (u, v) = plane_basis(axis);
        let r = GIZMO_RING_R * s;
        let mut runs: Vec<Vec<egui::Pos2>> = Vec::new();
        let mut current: Vec<egui::Pos2> = Vec::new();
        for i in 0..=GIZMO_RING_SEG {
            let a = (i as f32 / GIZMO_RING_SEG as f32) * std::f32::consts::TAU;
            let p = origin + (u * a.cos() + v * a.sin()) * r;
            match to_screen(vp, w, h, p) {
                Some(s) => current.push(s),
                None => {
                    if current.len() > 1 {
                        runs.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
            }
        }
        if current.len() > 1 {
            runs.push(current);
        }
        runs
    };
    let rings: Vec<(GizmoHandle, Vec<Vec<egui::Pos2>>)> = if !rings_on {
        Vec::new()
    } else {
        ring_handles
            .iter()
            .map(|(h, axis)| (*h, ring_screen(*axis)))
            .collect()
    };
    // Фейд осей (40a): |dot(взгляд, ось)| — вырожденные в точку оси
    // скрываются, близкие к вырождению затухают; квад — с ребра.
    let axis_handles = [
        GizmoHandle::AxisX,
        GizmoHandle::AxisY,
        GizmoHandle::AxisZ,
        GizmoHandle::RotX,
        GizmoHandle::RotY,
        GizmoHandle::RotZ,
        GizmoHandle::ScaleX,
        GizmoHandle::ScaleY,
        GizmoHandle::ScaleZ,
    ];
    let mut fades: Vec<(GizmoHandle, f32)> = axis_handles
        .into_iter()
        .map(|h| (h, axis_fade_of(view_dir, basis[h.axis_index()])))
        .collect();
    let plane_fade = if view_dir.dot(basis[1]).abs() < PLANE_HIDE_DOT {
        0.0
    } else {
        1.0
    };
    fades.push((GizmoHandle::PlaneXz, plane_fade));
    GizmoScreen {
        origin_px: origin_px.unwrap_or(egui::Pos2::ZERO),
        ends,
        scale_ends,
        plane_quad,
        rings,
        fades,
    }
}

/// Хит-тест по экранным координатам (физические px). Приоритет: ручки
/// масштаба (наконечники и центр) — они дальше от origin и поверх стрелок
/// переноса; затем оси, кольца, квад XZ.
pub(crate) fn gizmo_hit_test(
    g: &GizmoScreen,
    p: egui::Pos2,
    scale_on: bool,
    rings_on: bool,
) -> Option<GizmoHandle> {
    let mut best: Option<(f32, GizmoHandle)> = None;
    for (h, end) in g.scale_ends.iter().copied() {
        if let Some(end) = end {
            if g.fade(h) <= 0.0 {
                continue;
            }
            let d = p.distance(end);
            if d <= GIZMO_HIT_PX + GIZMO_SCALE_TIP_PX && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, h));
            }
        }
    }
    if scale_on && best.is_none() {
        let d = p.distance(g.origin_px);
        if d <= GIZMO_HIT_PX {
            best = Some((d, GizmoHandle::ScaleCenter));
        }
    }
    if best.is_none() {
        for (h, end) in g.ends {
            if let Some(end) = end {
                if g.fade(h) <= 0.0 {
                    continue;
                }
                let d = dist_to_segment(p, g.origin_px, end);
                if d <= GIZMO_HIT_PX && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, h));
                }
            }
        }
    }
    if best.is_none() && rings_on {
        'rings: for (h, runs) in &g.rings {
            if g.fade(*h) <= 0.0 {
                continue;
            }
            for run in runs {
                for seg in run.windows(2) {
                    if dist_to_segment(p, seg[0], seg[1]) <= GIZMO_HIT_PX {
                        best = Some((GIZMO_HIT_PX, *h));
                        break 'rings;
                    }
                }
            }
        }
    }
    if best.is_none() {
        if let Some(q) = &g.plane_quad {
            if g.fade(GizmoHandle::PlaneXz) > 0.0 && point_in_quad(p, q) {
                best = Some((GIZMO_HIT_PX, GizmoHandle::PlaneXz));
            }
        }
    }
    best.map(|(_, h)| h)
}

/// Отрисовка гизмо. Экранные px (физические) делятся на ppp — egui-пейнтер
/// работает в points. Затухающие ручки (40a) рисуются полупрозрачно,
/// скрытые (альфа 0) — не рисуются вовсе.
fn gizmo_paint(
    painter: &egui::Painter,
    g: &GizmoScreen,
    ppp: f32,
    hovered: Option<GizmoHandle>,
    local: bool,
) {
    // Цвет с альфой затухания: непрозрачный from_rgb превращается в
    // from_rgba_unmultiplied с долей альфы.
    fn faded(stroke: egui::Stroke, f: f32) -> egui::Stroke {
        if f >= 1.0 {
            return stroke;
        }
        let c = stroke.color;
        egui::Stroke::new(
            stroke.width,
            egui::Color32::from_rgba_unmultiplied(c.r(), c.g(), c.b(), (c.a() as f32 * f) as u8),
        )
    }
    // Квад XZ — полупрозрачный, при ховере ярче.
    if let Some(q) = &g.plane_quad {
        let f = g.fade(GizmoHandle::PlaneXz);
        if f > 0.0 {
            let q_pts: Vec<egui::Pos2> = q.iter().map(|p| *p / ppp).collect();
            let active = hovered == Some(GizmoHandle::PlaneXz);
            let mut fill = if active {
                egui::Color32::from_rgba_unmultiplied(235, 200, 70, 80)
            } else {
                egui::Color32::from_rgba_unmultiplied(235, 200, 70, 36)
            };
            if f < 1.0 {
                fill = egui::Color32::from_rgba_unmultiplied(
                    fill.r(),
                    fill.g(),
                    fill.b(),
                    (fill.a() as f32 * f) as u8,
                );
            }
            painter.add(egui::Shape::convex_polygon(
                q_pts,
                fill,
                faded(GizmoHandle::PlaneXz.stroke(active), f),
            ));
        }
    }
    // Кольца поворота.
    for (h, runs) in &g.rings {
        let f = g.fade(*h);
        if f <= 0.0 {
            continue;
        }
        let active = hovered == Some(*h);
        let stroke = faded(h.stroke(active), f);
        for run in runs {
            let pts: Vec<egui::Pos2> = run.iter().map(|q| *q / ppp).collect();
            painter.add(egui::Shape::line(pts, stroke));
        }
    }
    // Лучи масштаба: продолжения осей с квадратными наконечниками
    // (этап 24b) — под стрелками переноса.
    for (h, end) in g.scale_ends.iter().copied() {
        if let Some(end) = end {
            let f = g.fade(h);
            if f <= 0.0 {
                continue;
            }
            let active = hovered == Some(h);
            let stroke = faded(h.stroke(active), f);
            painter.line_segment([g.origin_px / ppp, end / ppp], stroke);
            painter.rect_filled(
                egui::Rect::from_center_size(
                    end / ppp,
                    egui::vec2(GIZMO_SCALE_TIP_PX * 2.0, GIZMO_SCALE_TIP_PX * 2.0),
                ),
                1.5,
                stroke.color,
            );
        }
    }
    // Оси-стрелки.
    for (h, end) in g.ends {
        if let Some(end) = end {
            let f = g.fade(h);
            if f <= 0.0 {
                continue;
            }
            let active = hovered == Some(h);
            let stroke = faded(h.stroke(active), f);
            painter.line_segment([g.origin_px / ppp, end / ppp], stroke);
            painter.circle_filled(end / ppp, if active { 5.0 } else { 4.0 }, stroke.color);
        }
    }
    // Бейдж режима осей (40b): W/L у основания гизмо — как подпись
    // ориентации в Unity.
    painter.text(
        (g.origin_px + egui::vec2(14.0, 14.0)) / ppp,
        egui::Align2::LEFT_TOP,
        if local { "L" } else { "W" },
        egui::FontId::proportional(11.0),
        egui::Color32::from_rgb(165, 165, 165),
    );
    // Центр — ручка равномерного масштаба: растёт при ховере.
    let center_active = hovered == Some(GizmoHandle::ScaleCenter);
    painter.circle_filled(
        g.origin_px / ppp,
        if center_active { 5.0 } else { 3.0 },
        egui::Color32::WHITE,
    );
}

/// Старт драга (drag_started в ловушке): снимок якоря и соседей мульти-драга.
#[allow(clippy::too_many_arguments)]
fn gizmo_start_drag(
    session: &mut EditorSession,
    world: &mut World,
    node: GizmoNode,
    handle: GizmoHandle,
    pointer: Option<egui::Pos2>,
    origin: Vec3,
    euler: Vec3,
    scale: Vec3,
    transform: glam::Mat4,
    origin_px: egui::Pos2,
    screen: (u32, u32),
    basis: [Vec3; 3],
) {
    // Для кольца нужен стартовый угол указателя в базисе плоскости;
    // луч мимо плоскости — драг не начинается. Ось — из базиса гизмо (40b).
    let (fov, near, far) = world.view_params();
    let ray_of = |p: egui::Pos2| world.screen_ray((p.x, p.y), screen, fov, near, far);
    let start = pointer
        .map(ray_of)
        .and_then(|(ro, rd)| plane_angle(ro, rd, origin, basis[handle.axis_index()]));
    if handle.is_rot() && start.is_none() {
        return;
    }
    let slot = node.slot();
    let Some(before) = world.get_entity(slot) else {
        return;
    };
    // Соседи мульти-драга (25c): остальные выделенные со снимками на старте.
    let others = multi_drag_peers(world, before.id(), &session.extra_selected);
    // Пивот (40c): среднее позиций пачки — вокруг него крутят и масштаб.
    let pivot = if others.is_empty() {
        origin
    } else {
        let sum: Vec3 = others.iter().map(|p| p.origin0).sum();
        (origin + sum) / (others.len() + 1) as f32
    };
    // Хит-точка захвата (40c): относительные дельты — объект едет на
    // СМЕЩЕНИЕ курсора, а не телепортируется в него.
    let (hit0_axis, hit0_du, hit0_dv) = match handle {
        GizmoHandle::AxisX | GizmoHandle::AxisY | GizmoHandle::AxisZ => (
            pointer
                .map(ray_of)
                .and_then(|(ro, rd)| axis_delta(ro, rd, pivot, basis[handle.axis_index()]))
                .unwrap_or(0.0),
            0.0,
            0.0,
        ),
        GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ => (
            pointer
                .map(ray_of)
                .and_then(|(ro, rd)| axis_delta(ro, rd, pivot, basis[handle.axis_index()]))
                .unwrap_or(0.0),
            0.0,
            0.0,
        ),
        GizmoHandle::PlaneXz => {
            let (du, dv) = pointer
                .map(ray_of)
                .and_then(|(ro, rd)| plane_delta(ro, rd, pivot, basis[0], basis[2]))
                .unwrap_or((0.0, 0.0));
            (0.0, du, dv)
        }
        GizmoHandle::ScaleCenter => (0.0, 0.0, 0.0),
        // У колец стартовый угол уже захвачен в start (angle_last).
        GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ => (0.0, 0.0, 0.0),
    };
    session.gizmo_drag = Some(GizmoDrag {
        handle,
        origin0: origin,
        euler,
        scale,
        world0: transform,
        basis,
        pivot,
        hit0_axis,
        hit0_du,
        hit0_dv,
        axis0: match (&before, node) {
            (EntityValue::Light(l), GizmoNode::Light(_)) => l
                .spot
                .map(|s| transform.transform_vector3(s.dir()).normalize_or_zero()),
            _ => None,
        },
        last_rot: None,
        plane_u: start.map_or_else(|| plane_basis(basis[handle.axis_index()]).0, |(u, _, _)| u),
        plane_v: start.map_or_else(|| plane_basis(basis[handle.axis_index()]).1, |(_, v, _)| v),
        angle_last: start.map_or(0.0, |(_, _, a)| a),
        angle_total: 0.0,
        dist0: pointer.map_or(1.0, |p| p.distance(origin_px).max(4.0)),
        slot,
        before,
        others,
    });
}

/// Параметры кадра драга: луч курсора, модификаторы и экранный радиус
/// указателя (для равномерного масштаба).
pub(crate) struct DragFrame {
    pub(crate) ro: Vec3,
    pub(crate) rd: Vec3,
    pub(crate) ctrl: bool,
    pub(crate) grid_step: f32,
    pub(crate) pointer_dist: f32,
}

/// Обновление драга (dragged): новая матрица якоря и матрицы соседей
/// (те же параметры жеста, каждый вокруг своего origin — TRS остаётся TRS).
pub(crate) fn gizmo_drag_transforms(
    d: &mut GizmoDrag,
    frame: &DragFrame,
    peers: &mut Vec<Mat4>,
) -> Option<Mat4> {
    match d.handle {
        GizmoHandle::PlaneXz => {
            // Плоскость квада в базисе драга (40b): натянута на локальные
            // X и Z; в мировом режиме базис единичный — прежнее поведение.
            // Дельта ОТНОСИТЕЛЬНАЯ (40c): от точки захвата, центр плоскости
            // на результат не влияет.
            let (u, v) = (d.basis[0], d.basis[2]);
            plane_delta(frame.ro, frame.rd, d.pivot, u, v)
                .map(|(du, dv)| (du - d.hit0_du, dv - d.hit0_dv))
                .map(|(du, dv)| {
                    let (du, dv) = (
                        snap(du, frame.ctrl, frame.grid_step),
                        snap(dv, frame.ctrl, frame.grid_step),
                    );
                    let delta = u * du + v * dv;
                    for peer in &d.others {
                        peers.push(trs(peer.origin0 + delta, peer.euler, peer.scale));
                    }
                    trs(d.origin0 + delta, d.euler, d.scale)
                })
        }
        h @ (GizmoHandle::AxisX | GizmoHandle::AxisY | GizmoHandle::AxisZ) => {
            let axis = d.basis[h.axis_index()];
            axis_delta(frame.ro, frame.rd, d.pivot, axis)
                .map(|hit| hit - d.hit0_axis)
                .map(|delta| {
                    let delta = snap(delta, frame.ctrl, frame.grid_step);
                    for peer in &d.others {
                        peers.push(trs(peer.origin0 + axis * delta, peer.euler, peer.scale));
                    }
                    trs(d.origin0 + axis * delta, d.euler, d.scale)
                })
        }
        h @ (GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ) => {
            // Приращение компоненты масштаба = СМЕЩЕНИЕ курсора по оси
            // драга (в локальном режиме — честно по локальной оси, 40b);
            // Ctrl — инкремент 0.1.
            let axis = d.basis[h.axis_index()];
            axis_delta(frame.ro, frame.rd, d.pivot, axis)
                .map(|hit| hit - d.hit0_axis)
                .map(|delta| {
                    let delta = snap(delta, frame.ctrl, GIZMO_SCALE_SNAP);
                    for peer in &d.others {
                        peers.push(trs(
                            peer.origin0,
                            peer.euler,
                            scale_axis(peer.scale, h.scale_index(), delta),
                        ));
                    }
                    trs(
                        d.origin0,
                        d.euler,
                        scale_axis(d.scale, h.scale_index(), delta),
                    )
                })
        }
        GizmoHandle::ScaleCenter => {
            // Равномерный масштаб: фактор = экранный радиус указателя /
            // стартовый. Мультиселект (40c): пачка расходится от пивота —
            // позиции разъезжаются пропорционально, масштаб у каждого свой.
            let dist = frame.pointer_dist;
            if d.others.is_empty() {
                Some(trs(
                    d.origin0,
                    d.euler,
                    scale_uniform(d.scale, d.dist0, dist),
                ))
            } else {
                let f = dist / d.dist0.max(4.0);
                for peer in &d.others {
                    peers.push(trs(
                        d.pivot + (peer.origin0 - d.pivot) * f,
                        peer.euler,
                        scale_uniform(peer.scale, d.dist0, dist),
                    ));
                }
                Some(trs(
                    d.pivot + (d.origin0 - d.pivot) * f,
                    d.euler,
                    scale_uniform(d.scale, d.dist0, dist),
                ))
            }
        }
        h @ (GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ) => {
            let axis = d.basis[h.axis_index()];
            let denom = frame.rd.dot(axis);
            let t = if denom.abs() < 1e-5 {
                -1.0
            } else {
                (d.pivot - frame.ro).dot(axis) / denom
            };
            if t <= 0.0 {
                return None;
            }
            let p = frame.ro + frame.rd * t - d.pivot;
            let angle = p.dot(d.plane_v).atan2(p.dot(d.plane_u));
            // Накопление коротких дельт: переход через ±π не разворачивает
            // жест.
            d.angle_total += wrap_pi(angle - d.angle_last);
            d.angle_last = angle;
            let total = snap_angle(d.angle_total, frame.ctrl);
            d.last_rot = Some((axis, total));
            let rot = Mat4::from_quat(glam::Quat::from_axis_angle(axis, total));
            if d.others.is_empty() {
                // Одиночный: поворот вокруг МИРОВОЙ оси через свой origin —
                // линейная часть = R·L, перенос на месте.
                let mut m = rot * d.world0;
                m.w_axis = d.world0.w_axis;
                Some(m)
            } else {
                // Пачка (40c): все вокруг ОБЩЕГО пивота — позиции едут по
                // дуге (w' = pivot + R·(w0 − pivot)), линейная = R·L.
                let orbit =
                    Mat4::from_translation(d.pivot) * rot * Mat4::from_translation(-d.pivot);
                for peer in &d.others {
                    peers.push(orbit * peer.world0);
                }
                Some(orbit * d.world0)
            }
        }
    }
}

/// Патч оси прожектора под мировое направление (40d): yaw/pitch спота —
/// ЛОКАЛЬНЫЕ углы (extract домножает на композит), поэтому мировой вектор
/// переводится в локаль обратным поворотом transform.
pub(crate) fn patch_spot_axis(world: &mut World, slot: EntitySlot, w_new: Vec3) {
    let EntitySlot::Light(i) = slot else { return };
    let Some(l) = world.lights.get_mut(i) else {
        return;
    };
    let Some(s) = l.spot.as_mut() else { return };
    let lin = glam::Mat3::from_mat4(l.transform);
    let local_dir = lin.transpose() * w_new;
    let (yaw, pitch) = crate::world::sun_angles(local_dir);
    s.yaw = yaw;
    s.pitch = pitch;
}

/// Завершение драга (drag_stopped): драг целиком — одна undo-команда
/// (Batch при мульти-драге, 25c). Правки идут через обычный
/// push_entity_edit (коалесинг цепочек и живые патчи префабов живут там),
/// затем дрейфуются из истории в одну пачку.
fn gizmo_finish_drag(session: &mut EditorSession, world: &mut World, d: GizmoDrag) {
    let hist = session.undo.len();
    push_drag_edit(session, world, d.slot, d.before);
    for peer in d.others {
        push_drag_edit(session, world, peer.slot, peer.before);
    }
    let pushed = session.undo.len() - hist;
    if pushed > 1 {
        let cmds: Vec<Command> = session.undo.drain(hist..).collect();
        session.push(Command::Batch { cmds });
        log::info!("мульти-драг: {pushed} сущностей одной командой");
    }
}

pub(crate) fn gizmo_ui(
    ctx: &egui::Context,
    world: &mut World,
    node: GizmoNode,
    session: &mut EditorSession,
) {
    let ppp = ctx.pixels_per_point();
    // egui 0.36: экранная область — Option в raw input (вьюпорт-модель).
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;

    let Some(transform) = node.world_transform(world) else {
        return;
    };
    let (origin, euler, scale) = decompose_trs(transform);
    // 40d: лучи масштаба и кольца разрешаются раздельно — у декали есть
    // поворот, у прожектора кольцо крутит ось конуса, точечный свет/
    // эмиттер/частицы — перенос только (этап 26).
    let scale_on = node.scale_allowed();
    let rings_on = node.rot_allowed(world);

    let (fov, near, far) = world.view_params();
    let (eye, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;

    // 40c: при мультиселекте гизмо рисуется от ПИВОТА (медиана пачки, как
    // в Blender); во время драга — пивот жеста, зафиксированный на старте.
    let gizmo_origin = if let Some(d) = session.gizmo_drag.as_ref() {
        d.pivot
    } else if session.extra_selected.is_empty() {
        origin
    } else {
        match world.get_entity(node.slot()) {
            Some(before) => {
                let peers = multi_drag_peers(world, before.id(), &session.extra_selected);
                if peers.is_empty() {
                    origin
                } else {
                    let sum: Vec3 = peers.iter().map(|p| p.origin0).sum();
                    (origin + sum) / (peers.len() + 1) as f32
                }
            }
            None => origin,
        }
    };

    // 40a: константный экранный размер (масштаб ручек по дистанции) и
    // фейд осей, выродившихся в точку (взгляд вдоль оси).
    let s = gizmo_world_scale(eye, gizmo_origin, fov);
    let view_dir = (gizmo_origin - eye).normalize_or_zero();
    // 40b: базис осей — мировые или локальные (из композита); во время
    // драга показываем базис жеста, а не текущий (объект крутится).
    let basis = match session.gizmo_drag.as_ref() {
        Some(d) => d.basis,
        None => gizmo_basis(session.gizmo_local, euler),
    };
    let dragging = session.gizmo_drag.as_ref().map(|d| d.handle);
    let mut geometry = gizmo_screen_geometry(
        vp,
        w,
        h,
        gizmo_origin,
        scale_on,
        rings_on,
        s,
        view_dir,
        basis,
    );
    if let Some(dh) = dragging {
        // Начатый драг не рвём: ось жеста видна, даже если камера смотрит
        // вдоль неё (кольцо вырождено, но состояние драга живо).
        geometry.set_axis_fade(dh, 1.0);
    }
    let Some(origin_px) = to_screen(vp, w, h, gizmo_origin) else {
        return;
    };

    let pointer = ctx.input(|i| i.pointer.hover_pos().map(|p| p * ppp));
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    let hovered = pointer
        .and_then(|p| gizmo_hit_test(&geometry, p, scale_on, rings_on))
        .or(dragging);

    // Painter-область сквозная: interactable=false исключает её из
    // layer_id_at, иначе bounding ручек глотает весь ввод мыши над
    // вьюпортом (этап 30а — «мышь мертва после выделения объекта»).
    // Интерактив — только в мини-ловушке editor_gizmo_drag ниже.
    egui::Area::new(egui::Id::new("editor_gizmo"))
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            gizmo_paint(
                &ui.painter_at(screen),
                &geometry,
                ppp,
                hovered,
                session.gizmo_local,
            );
        });

    // Ловушка драга: отдельная interactable-Area 32×32 у курсора — egui
    // держит взаимодействие за виджетом, пока зажата кнопка, куда бы
    // указатель ни уехал. Painter-область editor_gizmo сквозная
    // (interactable=false выше), поэтому хит-виджет живёт в своей Area.
    if hovered.is_some() {
        let center = pointer.map_or(origin_px, |p| p) / ppp;
        let trap = egui::Rect::from_center_size(center, egui::vec2(32.0, 32.0));
        egui::Area::new(egui::Id::new("editor_gizmo_drag"))
            .order(egui::Order::Middle)
            .fixed_pos(trap.min)
            .show(ctx, |ui| {
                let (_, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
                if resp.drag_started() {
                    if let Some(handle) = hovered {
                        gizmo_start_drag(
                            session,
                            world,
                            node,
                            handle,
                            pointer,
                            origin,
                            euler,
                            scale,
                            transform,
                            origin_px,
                            (w as u32, h as u32),
                            basis,
                        );
                    }
                }
                if resp.dragged() {
                    if let (Some(d), Some(p)) = (session.gizmo_drag.as_mut(), pointer) {
                        let (fov, near, far) = world.view_params();
                        let (ro, rd) =
                            world.screen_ray((p.x, p.y), (w as u32, h as u32), fov, near, far);
                        let frame = DragFrame {
                            ro,
                            rd,
                            ctrl,
                            grid_step: session.grid_step,
                            pointer_dist: p.distance(origin_px),
                        };
                        let mut peer_ms: Vec<Mat4> = Vec::with_capacity(d.others.len());
                        if let Some(m) = gizmo_drag_transforms(d, &frame, &mut peer_ms) {
                            // Пачка (25c): якорь + соседи одной записью —
                            // один recompute_hierarchy на всех; дети едут
                            // вместе с узлами. Мировой трансформ
                            // конвертируется в локальную систему (родитель
                            // мог быть повёрнут).
                            // 40d: кольцо у ПРОЖЕКТОРА матрицу не пишет —
                            // поворот ушёл бы в локаль, которой нет в .ges
                            // (потеря при сохранении) и задвоился бы с осью
                            // extract (transform · spot.dir). Вместо этого
                            // ниже крутится ось конуса (yaw/pitch спота).
                            let spot_rot = d.handle.is_rot() && d.axis0.is_some();
                            let mut items: Vec<(EntitySlot, Mat4)> =
                                Vec::with_capacity(peer_ms.len() + 1);
                            if !spot_rot {
                                items.push((node.slot(), m));
                            }
                            for (peer, m) in d.others.iter().zip(peer_ms) {
                                let peer_spot = matches!(
                                    &peer.before,
                                    EntityValue::Light(lv) if lv.spot.is_some()
                                );
                                if !(spot_rot && peer_spot) {
                                    items.push((peer.slot, m));
                                }
                            }
                            if !items.is_empty() {
                                world.set_world_transform_batch(&items);
                            }
                            world.touch();
                            if spot_rot {
                                let (raxis, total) = d.last_rot.expect("кольцо писало поворот");
                                let w = glam::Quat::from_axis_angle(raxis, total)
                                    * d.axis0.expect("ось спота на старте");
                                patch_spot_axis(world, node.slot(), w);
                                for peer in &d.others {
                                    if matches!(
                                        &peer.before,
                                        EntityValue::Light(lv) if lv.spot.is_some()
                                    ) {
                                        patch_spot_axis(world, peer.slot, w);
                                    }
                                }
                            }
                        }
                    }
                }
                if resp.drag_stopped() {
                    if let Some(d) = session.gizmo_drag.take() {
                        gizmo_finish_drag(session, world, d);
                    }
                }
            });
    }
}
