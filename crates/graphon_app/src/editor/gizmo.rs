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

    /// Компонента масштаба для Scale*-ручек (0=X, 1=Y, 2=Z).
    pub(crate) fn scale_index(self) -> usize {
        match self {
            GizmoHandle::ScaleX | GizmoHandle::AxisX => 0,
            GizmoHandle::ScaleY | GizmoHandle::AxisY => 1,
            _ => 2,
        }
    }

    pub(crate) fn is_rot(self) -> bool {
        matches!(self, GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ)
    }

    pub(crate) fn is_scale(self) -> bool {
        matches!(
            self,
            GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ | GizmoHandle::ScaleCenter
        )
    }

    pub(crate) fn stroke(self, hovered: bool) -> egui::Stroke {
        let (r, g, b) = match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => (215, 60, 50),
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => (70, 200, 90),
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => (70, 120, 235),
            GizmoHandle::PlaneXz => (235, 200, 70),
            // Равномерный масштаб — белый, как центральная точка.
            GizmoHandle::ScaleCenter => (240, 240, 240),
        };
        let brighten = |c: u8| c.saturating_add(if hovered { 40 } else { 0 });
        egui::Stroke::new(
            if hovered { 3.5 } else { 2.5 },
            egui::Color32::from_rgb(brighten(r), brighten(g), brighten(b)),
        )
    }
}

/// Длина стрелок и полуразмер квада — в мировых единицах.
pub(crate) const GIZMO_AXIS_LEN: f32 = 1.4;
pub(crate) const GIZMO_PLANE_HALF: f32 = 0.42;
/// Длина лучей масштаба (этап 24b) — за стрелками переноса.
pub(crate) const GIZMO_SCALE_LEN: f32 = 2.1;
/// Полуширина квадратного наконечника масштаба, физические px.
pub(crate) const GIZMO_SCALE_TIP_PX: f32 = 4.0;
/// Порог попадания в ось (физические пиксели).
pub(crate) const GIZMO_HIT_PX: f32 = 10.0;
/// Шаг снапа масштаба по Ctrl (фиксированный, как в Unity — у масштаба
/// свой инкремент, не шаг сетки).
pub(crate) const GIZMO_SCALE_SNAP: f32 = 0.1;
/// Шаг снапа по умолчанию (мировых единиц) — настройка `grid_step`
/// (этап 24a), константа осталась дефолтом тестов.
pub(crate) const GIZMO_SNAP: f32 = 0.25;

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
        .or_else(|| world.groups.iter().find(|g| g.id == id).and_then(|g| g.parent));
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
            .or_else(|| world.groups.iter().find(|g| g.id == pid).and_then(|g| g.parent));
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
            _ => None,
        };
        let Some(world0) = transform else { continue };
        let (origin0, euler, scale) = decompose_trs(world0);
        let Some(before) = world.get_entity(slot) else { continue };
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
    let Some(after) = world.get_entity(slot) else { return };
    let changed = before.id() != after.id()
        || match (&before, &after) {
            (EntityValue::Object(a), EntityValue::Object(b)) => {
                a.instance.transform != b.instance.transform
            }
            (EntityValue::Group(a), EntityValue::Group(b)) => a.transform != b.transform,
            (EntityValue::Camera(a), EntityValue::Camera(b)) => a.transform != b.transform,
            // Move-only типы (этап 26): правка — только позиция.
            (EntityValue::Light(a), EntityValue::Light(b)) => a.position != b.position,
            (EntityValue::Emitter(a), EntityValue::Emitter(b)) => a.pos != b.pos,
            (EntityValue::Particles(a), EntityValue::Particles(b)) => a.pos != b.pos,
            (EntityValue::Decal(a, _), EntityValue::Decal(b, _)) => a.model != b.model,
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
pub(crate) fn plane_angle(ro: Vec3, rd: Vec3, origin: Vec3, axis: Vec3) -> Option<(Vec3, Vec3, f32)> {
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
    let t = if len2 < 1e-6 { 0.0 } else { ((p - a).dot(ab) / len2).clamp(0.0, 1.0) };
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
}

impl GizmoNode {
    pub(crate) fn world_transform(&self, world: &World) -> Option<Mat4> {
        match *self {
            GizmoNode::Object(i) => world.instances.get(i).map(|o| o.instance.transform),
            GizmoNode::Group(i) => world.groups.get(i).map(|g| g.transform),
            GizmoNode::Camera(i) => world.cameras.get(i).map(|c| c.transform),
            // Не-мешевые сущности: чистый перенос (позиция — весь их
            // трансформ), декаль — модель с поворотом/масштабом пятна.
            GizmoNode::Light(i) => world
                .lights
                .get(i)
                .map(|l| Mat4::from_translation(l.position)),
            GizmoNode::Emitter(i) => world.emitters.get(i).and_then(|e| {
                e.attach.is_none().then(|| Mat4::from_translation(e.pos))
            }),
            GizmoNode::Particles(i) => world.particles.get(i).and_then(|p| {
                p.attach.is_none().then(|| Mat4::from_translation(p.pos))
            }),
            GizmoNode::Decal(i) => world.decals.get(i).map(|d| d.model),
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
        }
    }

    /// Только перенос (этап 26): кольца поворота и лучи масштаба скрыты —
    /// у света/эмиттера/частиц/декали нет ни того, ни другого.
    pub(crate) fn move_only(&self) -> bool {
        matches!(
            *self,
            GizmoNode::Light(_) | GizmoNode::Emitter(_) | GizmoNode::Particles(_) | GizmoNode::Decal(_)
        )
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
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else { return; };
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;

    let Some(transform) = node.world_transform(world) else { return };
    let (origin, euler, scale) = decompose_trs(transform);
    // Move-only типы (этап 26): только стрелки переноса и квад XZ.
    let move_only = node.move_only();

    let (_, view, proj) = world.camera(w / h, FOV_DEG, NEAR, FAR);
    let vp = proj * view;

    // Экранная геометрия ручек (физические пиксели).
    let Some(origin_px) = to_screen(vp, w, h, origin) else { return };
    let ends = [
        (GizmoHandle::AxisX, to_screen(vp, w, h, origin + Vec3::X * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisY, to_screen(vp, w, h, origin + Vec3::Y * GIZMO_AXIS_LEN)),
        (GizmoHandle::AxisZ, to_screen(vp, w, h, origin + Vec3::Z * GIZMO_AXIS_LEN)),
    ];
    // Лучи масштаба (этап 24b) — продолжения осей за стрелками; у move-only
    // типов их нет.
    let scale_ends: Vec<(GizmoHandle, Option<egui::Pos2>)> = if move_only {
        Vec::new()
    } else {
        vec![
            (GizmoHandle::ScaleX, to_screen(vp, w, h, origin + Vec3::X * GIZMO_SCALE_LEN)),
            (GizmoHandle::ScaleY, to_screen(vp, w, h, origin + Vec3::Y * GIZMO_SCALE_LEN)),
            (GizmoHandle::ScaleZ, to_screen(vp, w, h, origin + Vec3::Z * GIZMO_SCALE_LEN)),
        ]
    };
    let plane_quad: Option<[egui::Pos2; 4]> = (|| {
        let s = GIZMO_PLANE_HALF;
        let corners = [
            origin + Vec3::new(-s, 0.0, -s),
            origin + Vec3::new(s, 0.0, -s),
            origin + Vec3::new(s, 0.0, s),
            origin + Vec3::new(-s, 0.0, s),
        ];
        let mut q = [egui::Pos2::ZERO; 4];
        for (i, c) in corners.iter().enumerate() {
            q[i] = to_screen(vp, w, h, *c)?;
        }
        Some(q)
    })();

    // Кольца поворота: полилинии в экранных px, точки за камерой рвут линию.
    let ring_handles = [
        (GizmoHandle::RotX, Vec3::X),
        (GizmoHandle::RotY, Vec3::Y),
        (GizmoHandle::RotZ, Vec3::Z),
    ];
    let ring_screen = |axis: Vec3| -> Vec<Vec<egui::Pos2>> {
        let (u, v) = plane_basis(axis);
        let mut runs: Vec<Vec<egui::Pos2>> = Vec::new();
        let mut current: Vec<egui::Pos2> = Vec::new();
        for i in 0..=GIZMO_RING_SEG {
            let a = (i as f32 / GIZMO_RING_SEG as f32) * std::f32::consts::TAU;
            let p = origin + (u * a.cos() + v * a.sin()) * GIZMO_RING_R;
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
    let rings: Vec<(GizmoHandle, Vec<Vec<egui::Pos2>>)> = if move_only {
        Vec::new()
    } else {
        ring_handles
            .iter()
            .map(|(h, axis)| (*h, ring_screen(*axis)))
            .collect()
    };

    let pointer = ctx.input(|i| i.pointer.hover_pos().map(|p| p * ppp));
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    let dragging = session.gizmo_drag.as_ref().map(|d| d.handle);

    // Хит-тест: ручки масштаба (наконечники и центр) приоритетнее —
    // они дальше от origin и поверх стрелок переноса; активный драг
    // всегда подсвечен.
    let hovered = pointer.and_then(|p| {
        let mut best: Option<(f32, GizmoHandle)> = None;
        for (h, end) in scale_ends.iter().copied() {
            if let Some(end) = end {
                let d = p.distance(end);
                if d <= GIZMO_HIT_PX + GIZMO_SCALE_TIP_PX && best.is_none_or(|(bd, _)| d < bd) {
                    best = Some((d, h));
                }
            }
        }
        if !move_only && best.is_none() {
            let d = p.distance(origin_px);
            if d <= GIZMO_HIT_PX {
                best = Some((d, GizmoHandle::ScaleCenter));
            }
        }
        if best.is_none() {
            for (h, end) in ends {
                if let Some(end) = end {
                    let d = dist_to_segment(p, origin_px, end);
                    if d <= GIZMO_HIT_PX && best.is_none_or(|(bd, _)| d < bd) {
                        best = Some((d, h));
                    }
                }
            }
        }
        if best.is_none() {
            'rings: for (h, runs) in &rings {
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
            if let Some(q) = &plane_quad {
                if point_in_quad(p, q) {
                    best = Some((GIZMO_HIT_PX, GizmoHandle::PlaneXz));
                }
            }
        }
        best.map(|(_, h)| h)
    });
    let hovered = hovered.or(dragging);

    // Painter-область сквозная: interactable=false исключает её из
    // layer_id_at, иначе bounding ручек глотает весь ввод мыши над
    // вьюпортом (этап 30а — «мышь мертва после выделения объекта»).
    // Интерактив — только в мини-ловушке editor_gizmo_drag ниже.
    egui::Area::new(egui::Id::new("editor_gizmo"))
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            let painter = ui.painter_at(screen);
            // Квад XZ — полупрозрачный, при ховере ярче.
            if let Some(q) = &plane_quad {
                let q_pts: Vec<egui::Pos2> = q.iter().map(|p| *p / ppp).collect();
                let active = hovered == Some(GizmoHandle::PlaneXz);
                let fill = if active {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 80)
                } else {
                    egui::Color32::from_rgba_unmultiplied(235, 200, 70, 36)
                };
                painter.add(egui::Shape::convex_polygon(q_pts, fill, GizmoHandle::PlaneXz.stroke(active)));
            }
            // Кольца поворота.
            for (h, runs) in &rings {
                let active = hovered == Some(*h);
                let stroke = h.stroke(active);
                for run in runs {
                    let pts: Vec<egui::Pos2> = run.iter().map(|q| *q / ppp).collect();
                    painter.add(egui::Shape::line(pts, stroke));
                }
            }
            // Лучи масштаба: продолжения осей с квадратными наконечниками
            // (этап 24b) — под стрелками переноса.
            for (h, end) in scale_ends.iter().copied() {
                if let Some(end) = end {
                    let active = hovered == Some(h);
                    let stroke = h.stroke(active);
                    painter.line_segment([origin_px / ppp, end / ppp], stroke);
                    painter.rect_filled(
                        egui::Rect::from_center_size(
                            end / ppp,
                            egui::vec2(
                                GIZMO_SCALE_TIP_PX * 2.0,
                                GIZMO_SCALE_TIP_PX * 2.0,
                            ),
                        ),
                        1.5,
                        stroke.color,
                    );
                }
            }
            // Оси-стрелки.
            for (h, end) in ends {
                if let Some(end) = end {
                    let active = hovered == Some(h);
                    let stroke = h.stroke(active);
                    painter.line_segment([origin_px / ppp, end / ppp], stroke);
                    painter.circle_filled(end / ppp, if active { 5.0 } else { 4.0 }, stroke.color);
                }
            }
            // Центр — ручка равномерного масштаба: растёт при ховере.
            let center_active = hovered == Some(GizmoHandle::ScaleCenter);
            painter.circle_filled(
                origin_px / ppp,
                if center_active { 5.0 } else { 3.0 },
                egui::Color32::WHITE,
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
                let (_, resp) =
                    ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
                if resp.drag_started() {
                    if let Some(handle) = hovered {
                        // Для кольца нужен стартовый угол указателя в базисе
                        // плоскости; луч мимо плоскости — драг не начинается.
                        let start = pointer.and_then(|p| {
                            let (ro, rd) = world.screen_ray(
                                (p.x, p.y),
                                (w as u32, h as u32),
                                FOV_DEG,
                                NEAR,
                                FAR,
                            );
                            plane_angle(ro, rd, origin, handle.axis())
                        });
                        if !handle.is_rot() || start.is_some() {
                            let slot = node.slot();
                            let Some(before) = world.get_entity(slot) else { return };
                            // Соседи мульти-драга (25c): остальные выделенные
                            // со снимками на старте.
                            let others = multi_drag_peers(world, before.id(), &session.extra_selected);
                            session.gizmo_drag = Some(GizmoDrag {
                                handle,
                                origin0: origin,
                                euler,
                                scale,
                                world0: transform,
                                plane_u: start
                                    .map_or_else(|| plane_basis(handle.axis()).0, |(u, _, _)| u),
                                plane_v: start
                                    .map_or_else(|| plane_basis(handle.axis()).1, |(_, v, _)| v),
                                angle_last: start.map_or(0.0, |(_, _, a)| a),
                                angle_total: 0.0,
                                dist0: pointer
                                    .map_or(1.0, |p| p.distance(origin_px).max(4.0)),
                                slot,
                                before,
                                others,
                            });
                        }
                    }
                }
                if resp.dragged() {
                    if let (Some(d), Some(p)) =
                        (session.gizmo_drag.as_mut(), pointer)
                    {
                        let (ro, rd) =
                            world.screen_ray((p.x, p.y), (w as u32, h as u32), FOV_DEG, NEAR, FAR);
                        // Те же параметры жеста соседям (25c): перенос — та
                        // же дельта, поворот — тот же мировой кватернион,
                        // масштаб — те же приращения компонент; каждый
                        // вокруг своего origin — TRS остаётся TRS.
                        let mut peer_ms: Vec<Mat4> = Vec::with_capacity(d.others.len());
                        let new_transform = match d.handle {
                            GizmoHandle::PlaneXz => plane_xz_delta(ro, rd, d.origin0).map(|(dx, dz)| {
                                let (dx, dz) = (
                                    snap(dx, ctrl, session.grid_step),
                                    snap(dz, ctrl, session.grid_step),
                                );
                                for peer in &d.others {
                                    peer_ms.push(trs(
                                        vec3(peer.origin0.x + dx, peer.origin0.y, peer.origin0.z + dz),
                                        peer.euler,
                                        peer.scale,
                                    ));
                                }
                                trs(
                                    Vec3::new(d.origin0.x + dx, d.origin0.y, d.origin0.z + dz),
                                    d.euler,
                                    d.scale,
                                )
                            }),
                            h @ (GizmoHandle::AxisX | GizmoHandle::AxisY | GizmoHandle::AxisZ) => {
                                axis_delta(ro, rd, d.origin0, h.axis()).map(|delta| {
                                    let delta = snap(delta, ctrl, session.grid_step);
                                    for peer in &d.others {
                                        peer_ms.push(trs(
                                            peer.origin0 + h.axis() * delta,
                                            peer.euler,
                                            peer.scale,
                                        ));
                                    }
                                    trs(
                                        d.origin0 + h.axis() * delta,
                                        d.euler,
                                        d.scale,
                                    )
                                })
                            }
                            h @ (GizmoHandle::ScaleX | GizmoHandle::ScaleY | GizmoHandle::ScaleZ) => {
                                // Приращение компоненты масштаба = дельта по
                                // оси в мировых единицах; Ctrl — инкремент 0.1.
                                axis_delta(ro, rd, d.origin0, h.axis()).map(|delta| {
                                    let delta = snap(delta, ctrl, GIZMO_SCALE_SNAP);
                                    for peer in &d.others {
                                        peer_ms.push(trs(
                                            peer.origin0,
                                            peer.euler,
                                            scale_axis(peer.scale, h.scale_index(), delta),
                                        ));
                                    }
                                    trs(d.origin0, d.euler, scale_axis(d.scale, h.scale_index(), delta))
                                })
                            }
                            GizmoHandle::ScaleCenter => {
                                // Равномерный масштаб: фактор = экранный
                                // радиус указателя / стартовый.
                                let dist = pointer.map_or(d.dist0, |p| p.distance(origin_px));
                                for peer in &d.others {
                                    peer_ms.push(trs(
                                        peer.origin0,
                                        peer.euler,
                                        scale_uniform(peer.scale, d.dist0, dist),
                                    ));
                                }
                                Some(trs(d.origin0, d.euler, scale_uniform(d.scale, d.dist0, dist)))
                            }
                            h @ (GizmoHandle::RotX | GizmoHandle::RotY | GizmoHandle::RotZ) => {
                                let axis = h.axis();
                                let denom = rd.dot(axis);
                                let t = if denom.abs() < 1e-5 {
                                    -1.0
                                } else {
                                    (d.origin0 - ro).dot(axis) / denom
                                };
                                if t > 0.0 {
                                    let p = ro + rd * t - d.origin0;
                                    let angle = p.dot(d.plane_v).atan2(p.dot(d.plane_u));
                                    // Накопление коротких дельт: переход через
                                    // ±π не разворачивает жест.
                                    d.angle_total += wrap_pi(angle - d.angle_last);
                                    d.angle_last = angle;
                                    let total = snap_angle(d.angle_total, ctrl);
                                    // Поворот вокруг МИРОВОЙ оси через СВОЙ
                                    // origin каждого: линейная часть = R·L,
                                    // перенос на месте.
                                    let rot =
                                        Mat4::from_quat(glam::Quat::from_axis_angle(axis, total));
                                    for peer in &d.others {
                                        let mut m = rot * peer.world0;
                                        m.w_axis = peer.world0.w_axis;
                                        peer_ms.push(m);
                                    }
                                    let mut m = rot * d.world0;
                                    m.w_axis = d.world0.w_axis;
                                    Some(m)
                                } else {
                                    None
                                }
                            }
                        };
                        if let Some(m) = new_transform {
                            // Пачка (25c): якорь + соседи одной записью —
                            // один recompute_hierarchy на всех; дети едут
                            // вместе с узлами. Мировой трансформ конвертируется
                            // в локальную систему (родитель мог быть повёрнут).
                            let mut items: Vec<(EntitySlot, Mat4)> =
                                Vec::with_capacity(peer_ms.len() + 1);
                            items.push((node.slot(), m));
                            for (peer, m) in d.others.iter().zip(peer_ms) {
                                items.push((peer.slot, m));
                            }
                            world.set_world_transform_batch(&items);
                            world.touch();
                        }
                    }
                }
                    if resp.drag_stopped() {
                        // Драг целиком — одна undo-команда (Batch при
                        // мульти-драге, 25c). Правки идут через обычный
                        // push_entity_edit (коалесинг цепочек и живые патчи
                        // префабов живут там), затем дрейнуются из истории
                        // в одну пачку.
                        if let Some(d) = session.gizmo_drag.take() {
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
                }
            });
    }
}

