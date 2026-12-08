//! Гизмо переноса/поворота/масштаба: хендлы, драг-машина,
//! математика (snap, плоскости, кольца), отрисовка (этапы 19, 25).
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

/// Режим Ctrl-привязки переноса (группа «Сетка» ленты «Вид»): по сетке
/// (шаг из соседней ячейки) или по точкам — вершина перетаскиваемого
/// объекта, ближайшая к курсору, к ближайшей вершине чужих инстансов
/// (Unity V-drag). Пишется в настройки вьюпорта, как шаг сетки.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum SnapMode {
    Grid,
    Points,
}

impl Default for SnapMode {
    fn default() -> Self {
        Self::Grid
    }
}

/// Ручка гизмо: мировые оси (глобальный режим — предсказуемо для
/// yaw-повёрнутых объектов) + квад XZ-плоскости для переноски по земле.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) enum GizmoHandle {
    AxisX,
    AxisY,
    AxisZ,
    /// Плоскостные ручки переноса (стиль Godot): маленькие квады между
    /// парами осей, сдвинутые от центра по диагонали и зеркаленные к
    /// камере — тянут объект в своей плоскости. XZ — прежний «квад по
    /// земле», теперь такой же, как остальные.
    PlaneYz,
    PlaneXz,
    PlaneXy,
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
    /// Ось (у Plane* — нормаль плоскости; у Rot* — ось кольца;
    /// ScaleCenter — заглушка, у него оси нет). Мировая константа —
    /// используется только группировкой фейда set_axis_fade.
    pub(crate) fn axis(self) -> Vec3 {
        match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => Vec3::X,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => Vec3::Y,
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => Vec3::Z,
            GizmoHandle::PlaneYz => Vec3::X,
            GizmoHandle::PlaneXz => Vec3::Y,
            GizmoHandle::PlaneXy => Vec3::Z,
            GizmoHandle::ScaleCenter => Vec3::Y,
        }
    }

    /// Пара индексов базиса, на которую натянут квад (Godot YZ/XZ/XY).
    /// Только у Plane*-ручек.
    pub(crate) fn plane_span(self) -> (usize, usize) {
        match self {
            GizmoHandle::PlaneYz => (1, 2),
            GizmoHandle::PlaneXz => (0, 2),
            _ => (0, 1),
        }
    }

    /// Индекс оси в базисе гизмо (40b): 0=X, 1=Y, 2=Z (у Plane* — индекс
    /// нормали; ScaleCenter — Y).
    pub(crate) fn axis_index(self) -> usize {
        match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX | GizmoHandle::PlaneYz => {
                0
            }
            GizmoHandle::AxisY
            | GizmoHandle::RotY
            | GizmoHandle::ScaleY
            | GizmoHandle::ScaleCenter
            | GizmoHandle::PlaneXz => 1,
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

    /// Переносящие ручки (оси и квады плоскостей) — точечная привязка
    /// действует только на них; поворот/масштаб по вершинам не снапятся.
    pub(crate) fn is_translate(self) -> bool {
        matches!(
            self,
            GizmoHandle::AxisX
                | GizmoHandle::AxisY
                | GizmoHandle::AxisZ
                | GizmoHandle::PlaneYz
                | GizmoHandle::PlaneXz
                | GizmoHandle::PlaneXy
        )
    }

    pub(crate) fn stroke(self, hovered: bool) -> egui::Stroke {
        let base = match self {
            GizmoHandle::AxisX | GizmoHandle::RotX | GizmoHandle::ScaleX => crate::theme::AXIS_X,
            GizmoHandle::AxisY | GizmoHandle::RotY | GizmoHandle::ScaleY => crate::theme::AXIS_Y,
            GizmoHandle::AxisZ | GizmoHandle::RotZ | GizmoHandle::ScaleZ => crate::theme::AXIS_Z,
            GizmoHandle::PlaneYz => crate::theme::AXIS_X,
            GizmoHandle::PlaneXz => crate::theme::AXIS_Y,
            GizmoHandle::PlaneXy => crate::theme::AXIS_Z,
            // Равномерный масштаб — белый, как центральная точка.
            GizmoHandle::ScaleCenter => crate::theme::SCALE_CENTER,
        };
        let brighten = |c: u8| c.saturating_add(if hovered { 40 } else { 0 });
        egui::Stroke::new(
            if hovered { 3.5 } else { 2.5 },
            egui::Color32::from_rgb(brighten(base.r()), brighten(base.g()), brighten(base.b())),
        )
    }
}

/// Режим гизмо (Q/W/E/R): какие группы ручек показаны и на ком. Combined —
/// прежнее поведение «все ручки на пивоте выделения», дефолт; повторное
/// нажатие активной клавиши возвращает сюда (см. EditorAction::Gizmo* в editor_hotkeys).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum GizmoMode {
    /// Все ручки: оси, квады, кольца, лучи масштаба — один гизмо на пивоте.
    #[default]
    Combined,
    /// Q — мультигизмо: гизмо на КАЖДОМ выделенном, драг индивидуальный
    /// (соседей пачки не двигает).
    Multi,
    /// W — стрелки и плоскостные квады.
    Move,
    /// E — только кольца поворота.
    Rotate,
    /// R — только лучи и центр масштаба.
    Scale,
}

impl GizmoMode {
    /// Какие группы ручек разрешены режимом (разрешения ТИПА сущности —
    /// scale_allowed/rot_allowed — сужают сверху: у света в режиме Scale
    /// лучей всё равно нет).
    pub(crate) fn gates(self) -> (bool, bool, bool) {
        match self {
            GizmoMode::Combined | GizmoMode::Multi => (true, true, true),
            GizmoMode::Move => (true, false, false),
            GizmoMode::Rotate => (false, true, false),
            GizmoMode::Scale => (false, false, true),
        }
    }

    pub fn name_ru(self) -> &'static str {
        match self {
            GizmoMode::Combined => "все ручки на пивоте",
            GizmoMode::Multi => "мультигизмо (на каждом выделенном)",
            GizmoMode::Move => "перенос",
            GizmoMode::Rotate => "поворот",
            GizmoMode::Scale => "масштаб",
        }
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
/// Полуразмер плоскостного квада и сдвиг его центра от origin (стиль
/// Godot: PLANE_SIZE 0.25 / PLANE_DST 0.2 — маленькие квады ВНЕ центра,
/// чтобы не закрывать оси и центр гизмо).
pub(crate) const GIZMO_PLANE_HALF: f32 = 0.125;
pub(crate) const GIZMO_PLANE_OFF: f32 = 0.325;
/// Хитбокс плоскостного квада раздувается от центроида на этот множитель
/// (Godot: effective_size × 1.5 — клик чуть мимо квада всё ещё попадает).
const PLANE_HIT_INFLATE: f32 = 1.5;
/// Длина лучей масштаба (этап 24b) — за стрелками переноса.
pub(crate) const GIZMO_SCALE_LEN: f32 = 2.1;
/// Гизмо занимает долю высоты экрана (40a): кольцо ≈ 8.5% высоты при любом
/// удалении — как в Blender/three.js. На дистанции 10 при fov 60° масштаб
/// ≈ 1.0, т.е. прежние мировые константы сохранялись на «типичном» виде.
pub(crate) const GIZMO_HEIGHT_FRACTION: f32 = 0.085;

/// Мировой масштаб ручек гизмо: столько мировых единиц в «единичной»
/// ручке, чтобы кольцо (RING_R=1) занимало [`GIZMO_HEIGHT_FRACTION`] высоты
/// экрана. Дистанция — до ПЛОСКОСТИ камеры ((origin−eye)·fwd, как
/// unproject-производная Godot): гизмо строго одного экранного размера в
/// любой точке кадра, а не только по центру (евклидова дистанция
/// завышала масштаб у края кадра на 1/cos угла). Чистая функция —
/// покрыта тестами.
pub(crate) fn gizmo_world_scale(cam_pos: Vec3, cam_fwd: Vec3, origin: Vec3, fov_deg: f32) -> f32 {
    let dist = (origin - cam_pos).dot(cam_fwd).abs().max(0.5);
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

/// Экранный порог точечной привязки (Ctrl, режим «точки»): вершина
/// чужого инстанса ближе 12 px к пивоту на экране тянет к себе перенос.
/// Мировой радиус поиска выводится из него же (метров на пиксель на
/// дистанции пивота) — порог честен и вблизи, и вдали.
pub(crate) const SNAP_VERTEX_PX: f32 = 12.0;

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

/// Цепочка предков сущности по id (v2 — предки любого типа через
/// parent_of_id). visited-проверка: данные-цикл не зацикливает (кап 64
/// снят).
pub(crate) fn ancestor_ids(world: &World, id: u64) -> Vec<u64> {
    let mut out = Vec::new();
    let mut cur = world.parent_of_id(id);
    while let Some(pid) = cur {
        if out.contains(&pid) {
            break;
        }
        out.push(pid);
        cur = world.parent_of_id(pid);
    }
    out
}

/// Набор соседей мульти-драга (этап 25c): все выделенные, кроме якоря-
/// гизмо; прыгун исключён (его матрицы пишет симуляция), сущности с
/// выделенным предком исключены — они едут с родителем (иначе двойное
/// смещение: родитель уже увёз ребёнка). Чистая функция — тестируется
/// без UI.
pub(crate) fn multi_drag_peers(
    world: &World,
    anchor_id: u64,
    extra: &[u64],
    locked: &std::collections::HashSet<u64>,
) -> Vec<GizmoDragPeer> {
    let mut peers = Vec::new();
    for id in extra {
        if *id == anchor_id || locked.contains(id) {
            continue;
        }
        let Some(slot) = EditorSession::entity_slot_of_id(world, *id) else {
            continue;
        };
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
            EntitySlot::FogVolume(i) => world.fog_volume_nodes.get(i).map(|v| v.transform),
            EntitySlot::ReflectionProbe(i) => {
                world.reflection_probe_nodes.get(i).map(|v| v.transform)
            }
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
                a.instance.transform != b.instance.transform || a.physics != b.physics
            }
            (EntityValue::Group(a), EntityValue::Group(b)) => {
                a.transform != b.transform || a.spline != b.spline
            },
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
            (EntityValue::FogVolume(a), EntityValue::FogVolume(b)) => a.local != b.local,
            _ => true,
        };
    if changed {
        session.push_entity_edit(world, slot, before, after);
    }
}

/// Список целей мультигизмо (режим Q): якорь + все extra_selected.
/// Дубли и неразрешимые id пропадают; порядок устойчив (якорь первым).
pub(crate) fn gizmo_multi_nodes(
    world: &World,
    anchor: GizmoNode,
    session: &EditorSession,
) -> Vec<GizmoNode> {
    let mut nodes = vec![anchor];
    for id in &session.extra_selected {
        if session.locked.contains(id) {
            continue;
        }
        if let Some(n) = EditorSession::entity_slot_of_id(world, *id).and_then(GizmoNode::from_slot)
        {
            if !nodes.contains(&n) {
                nodes.push(n);
            }
        }
    }
    nodes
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

/// Точечная привязка переноса (Unity V-drag): вершина перетаскиваемого
/// объекта, ближайшая к курсору на экране, тянется к ближайшей вершине
/// ЧУЖИХ инстансов (перетаскиваемые в `exclude`, выключенные не принимают
/// привязки — как в pick). Побеждает минимальное ЭКРАННОЕ расстояние
/// (порог `thresh_px`), мировой `r_world` — грубый отсев вокруг точки
/// привязки, чтобы не проецировать дальние меши. Возвращает мировую точку
/// вершины-цели.
pub(crate) fn snap_nearest_vertex(
    world: &World,
    exclude: &[usize],
    from: Vec3,
    view_proj: Mat4,
    win: (u32, u32),
    r_world: f32,
    thresh_px: f32,
) -> Option<Vec3> {
    let (w, h) = (win.0.max(1) as f32, win.1.max(1) as f32);
    let from_px = to_screen(view_proj, w, h, from)?;
    let r2 = r_world * r_world;
    let mut best: Option<(f32, Vec3)> = None;
    for (i, obj) in world.instances.iter().enumerate() {
        if !obj.enabled || exclude.contains(&i) {
            continue;
        }
        let asset = world.meshes.asset(obj.instance.mesh);
        let model = obj.instance.transform;
        // Отсев по сфере инстанса: дальше, чем её радиус + r_world, —
        // вершин точно нет.
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let radius = asset.bounds_radius * crate::probe::max_column_norm(model);
        if (center - from).length_squared() > (radius + r_world) * (radius + r_world) {
            continue;
        }
        for v in asset.cpu.vertices.iter() {
            let world_p = model.transform_point3(crate::probe::position(v));
            if (world_p - from).length_squared() > r2 {
                continue;
            }
            let d = match to_screen(view_proj, w, h, world_p) {
                Some(px) => (px - from_px).length(),
                None => f32::INFINITY,
            };
            if d <= thresh_px && best.is_none_or(|(bd, _)| d < bd) {
                best = Some((d, world_p));
            }
        }
    }
    best.map(|(_, p)| p)
}

/// Вершина перетаскиваемого объекта, ближайшая к курсору на экране
/// (Unity V-drag): её мировая позиция под кандидатным трансформом `m`
/// становится точкой привязки. Объект без меша (свет/камера/пустышка/
/// вольюм) даёт пивот — прежняя пивот-привязка.
fn grabbed_vertex_world(
    world: &World,
    slot: EntitySlot,
    m: Mat4,
    view_proj: Mat4,
    win: (u32, u32),
    pointer_px: egui::Pos2,
) -> Vec3 {
    let fallback = || m.transform_point3(Vec3::ZERO);
    let EntitySlot::Object(i) = slot else {
        return fallback();
    };
    let Some(obj) = world.instances.get(i) else {
        return fallback();
    };
    let asset = world.meshes.asset(obj.instance.mesh);
    let (w, h) = (win.0.max(1) as f32, win.1.max(1) as f32);
    let mut best: Option<(f32, Vec3)> = None;
    for v in asset.cpu.vertices.iter() {
        let wp = m.transform_point3(crate::probe::position(v));
        let d = match to_screen(view_proj, w, h, wp) {
            Some(px) => (px - pointer_px).length(),
            None => f32::INFINITY,
        };
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, wp));
        }
    }
    best.map(|(_, p)| p).unwrap_or_else(fallback)
}

/// Применение точечной привязки к результату драга (Unity V-drag):
/// вершина перетаскиваемого объекта, ближайшая к курсору, тянется к
/// ближайшей вершине чужих инстансов; при попадании вся пачка (якорь +
/// соседи) сдвигается на ту же дельту — связка остаётся жёсткой. Нет
/// попадания — трансформы возвращаются как есть.
fn snap_translate_to_vertex(
    world: &World,
    d: &GizmoDrag,
    m: Mat4,
    peer_ms: &mut [Mat4],
    win: (u32, u32),
    pointer_px: egui::Pos2,
) -> Mat4 {
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(win.0 as f32 / win.1.max(1) as f32, fov, near, far);
    let view_proj = proj * view;
    // Точка привязки — вершина перетаскиваемого под кандидатным
    // трансформом, ближайшая к курсору (у безмешевых сущностей — пивот).
    let grab = grabbed_vertex_world(world, d.slot, m, view_proj, win, pointer_px);
    let eye = world.camera_position();
    let dist = (grab - eye).length().max(0.5);
    // Метров на пиксель на дистанции точки привязки → мировой радиус поиска.
    let world_per_px = 2.0 * dist * (fov.to_radians() * 0.5).tan() / win.1.max(1) as f32;
    // Перетаскиваемые не принимают привязки (объекты — по индексу;
    // свет/камеры/пустышки в мире вершин нет — исключать нечего).
    let mut exclude: Vec<usize> = Vec::with_capacity(d.others.len() + 1);
    if let EntitySlot::Object(i) = d.slot {
        exclude.push(i);
    }
    for p in &d.others {
        if let EntitySlot::Object(i) = p.slot {
            exclude.push(i);
        }
    }
    match snap_nearest_vertex(
        world,
        &exclude,
        grab,
        view_proj,
        win,
        SNAP_VERTEX_PX * world_per_px,
        SNAP_VERTEX_PX,
    ) {
        Some(v) => {
            let shift = Mat4::from_translation(v - grab);
            for pm in peer_ms.iter_mut() {
                *pm = shift * *pm;
            }
            shift * m
        }
        None => m,
    }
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
    /// Туманный объём: перенос/поворот центра сферы (масштаба нет —
    /// радиус своим полем).
    FogVolume(usize),
    /// Reflection-проба: перенос/поворот точки захвата (масштаба нет —
    /// радиус своим полем).
    ReflectionProbe(usize),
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
            GizmoNode::FogVolume(i) => world.fog_volume_nodes.get(i).map(|v| v.transform),
            GizmoNode::ReflectionProbe(i) => {
                world.reflection_probe_nodes.get(i).map(|v| v.transform)
            }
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
            GizmoNode::FogVolume(i) => EntitySlot::FogVolume(i),
            GizmoNode::ReflectionProbe(i) => EntitySlot::ReflectionProbe(i),
        }
    }

    /// Обратное [`GizmoNode::slot`] — id из селекции в цель гизмо.
    pub(crate) fn from_slot(slot: EntitySlot) -> Option<GizmoNode> {
        match slot {
            EntitySlot::Object(i) => Some(GizmoNode::Object(i)),
            EntitySlot::Group(i) => Some(GizmoNode::Group(i)),
            EntitySlot::Camera(i) => Some(GizmoNode::Camera(i)),
            EntitySlot::Light(i) => Some(GizmoNode::Light(i)),
            EntitySlot::Emitter(i) => Some(GizmoNode::Emitter(i)),
            EntitySlot::Particles(i) => Some(GizmoNode::Particles(i)),
            EntitySlot::Decal(i) => Some(GizmoNode::Decal(i)),
            EntitySlot::PostVolume(i) => Some(GizmoNode::PostVolume(i)),
            EntitySlot::FogVolume(i) => Some(GizmoNode::FogVolume(i)),
            EntitySlot::ReflectionProbe(i) => Some(GizmoNode::ReflectionProbe(i)),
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
            GizmoNode::Decal(_)
            | GizmoNode::PostVolume(_)
            | GizmoNode::FogVolume(_)
            | GizmoNode::ReflectionProbe(_) => true,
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
    /// Квады плоскостных ручек (стиль Godot): YZ/XZ/XY — маленькие,
    /// сдвинутые по диагонали от центра и зеркаленные к камере. Квад с
    /// углом за камерой не попадает в список вовсе.
    pub(crate) planes: Vec<(GizmoHandle, [egui::Pos2; 4])>,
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
    /// Плоскостные квады трогаем только самой драгнутой ручкой: их фейд —
    /// про «квад с ребра», а не про вырожденную ось.
    pub(crate) fn set_axis_fade(&mut self, h: GizmoHandle, v: f32) {
        let axis = h.axis();
        for (k, f) in &mut self.fades {
            let is_plane = matches!(
                k,
                GizmoHandle::PlaneYz | GizmoHandle::PlaneXz | GizmoHandle::PlaneXy
            );
            if *k == h || (k.axis() == axis && !is_plane) {
                *f = v;
            }
        }
    }
}

/// Проекция всех ручек гизмо на экран (чистая, без egui-состояния).
/// `s` — мировой масштаб ручек ([`gizmo_world_scale`]), `view_dir` —
/// направление взгляда (фейд осей); `arrows_on` гейтит стрелки переноса и
/// плоскостные квады (режим Q/W/E/R), `scale_on` — лучи масштаба,
/// `rings_on` — кольца.
pub(crate) fn gizmo_screen_geometry(
    vp: glam::Mat4,
    w: f32,
    h: f32,
    origin: Vec3,
    arrows_on: bool,
    scale_on: bool,
    rings_on: bool,
    s: f32,
    view_dir: Vec3,
    basis: [Vec3; 3],
) -> GizmoScreen {
    let origin_px = to_screen(vp, w, h, origin);
    let ends = if !arrows_on {
        [
            (GizmoHandle::AxisX, None),
            (GizmoHandle::AxisY, None),
            (GizmoHandle::AxisZ, None),
        ]
    } else {
        [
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
        ]
    };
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
    // Плоскостные квады (стиль Godot): натянуты на пары базисных осей,
    // сдвинуты от центра по диагонали. Ось, смотрящая ОТ камеры,
    // разворачивается (зеркало) — квад всегда на ближней стороне,
    // виден и кликабелен с обеих сторон плоскости.
    let plane_handles = [
        (GizmoHandle::PlaneYz, 1usize, 2usize),
        (GizmoHandle::PlaneXz, 0, 2),
        (GizmoHandle::PlaneXy, 0, 1),
    ];
    let mut planes = Vec::with_capacity(3);
    if arrows_on {
        for (ph, ia, ib) in plane_handles {
            let mut u = basis[ia];
            let mut v = basis[ib];
            if u.dot(view_dir) > 1e-4 {
                u = -u;
            }
            if v.dot(view_dir) > 1e-4 {
                v = -v;
            }
            let center = origin + (u + v) * (GIZMO_PLANE_OFF * s);
            let half = GIZMO_PLANE_HALF * s;
            let corners = [
                center - u * half - v * half,
                center + u * half - v * half,
                center + u * half + v * half,
                center - u * half + v * half,
            ];
            let mut q = [egui::Pos2::ZERO; 4];
            let mut ok = true;
            for (i, c) in corners.iter().enumerate() {
                match to_screen(vp, w, h, *c) {
                    Some(p) => q[i] = p,
                    None => {
                        ok = false;
                        break;
                    }
                }
            }
            if ok {
                planes.push((ph, q));
            }
        }
    }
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
    // Фейд плоскостей: взгляд почти в плоскости квада (⟂ нормали) —
    // квад с ребра, тонкий в пикселях, скрывается.
    for h in [
        GizmoHandle::PlaneYz,
        GizmoHandle::PlaneXz,
        GizmoHandle::PlaneXy,
    ] {
        let f = if view_dir.dot(basis[h.axis_index()]).abs() < PLANE_HIDE_DOT {
            0.0
        } else {
            1.0
        };
        fades.push((h, f));
    }
    GizmoScreen {
        origin_px: origin_px.unwrap_or(egui::Pos2::ZERO),
        ends,
        scale_ends,
        planes,
        rings,
        fades,
    }
}

/// Хит-тест по экранным координатам (физические px): победившая ручка.
pub(crate) fn gizmo_hit_test(
    g: &GizmoScreen,
    p: egui::Pos2,
    scale_on: bool,
    rings_on: bool,
) -> Option<GizmoHandle> {
    gizmo_hit_pick(g, p, scale_on, rings_on).map(|(_, h)| h)
}

/// Хит-тест с ЦЕНОЙ (экранная дистанция до геометрии победителя) — нужен
/// мультигизмо (Q): выбор ручки среди НЕСКОЛЬКИХ гизмо по минимальной
/// цене. Пороги: оси/кольца/центр — [`GIZMO_HIT_PX`], наконечники
/// масштаба — шире на радиус кончика, квады — раздуты от центроида на
/// [`PLANE_HIT_INFLATE`], цена — дистанция до центроида.
pub(crate) fn gizmo_hit_pick(
    g: &GizmoScreen,
    p: egui::Pos2,
    scale_on: bool,
    rings_on: bool,
) -> Option<(f32, GizmoHandle)> {
    let mut best: Option<(f32, GizmoHandle)> = None;
    // Ранняя ручка при равной цене выигрывает (стабильный порядок:
    // наконечники → центр → оси → кольца → квады).
    let mut consider = |d: f32, h: GizmoHandle| {
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, h));
        }
    };
    for (h, end) in g.scale_ends.iter().copied() {
        if let Some(end) = end {
            if g.fade(h) <= 0.0 {
                continue;
            }
            let d = p.distance(end);
            if d <= GIZMO_HIT_PX + GIZMO_SCALE_TIP_PX {
                consider(d, h);
            }
        }
    }
    if scale_on {
        let d = p.distance(g.origin_px);
        if d <= GIZMO_HIT_PX {
            consider(d, GizmoHandle::ScaleCenter);
        }
    }
    for (h, end) in g.ends {
        if let Some(end) = end {
            if g.fade(h) <= 0.0 {
                continue;
            }
            let d = dist_to_segment(p, g.origin_px, end);
            if d <= GIZMO_HIT_PX {
                consider(d, h);
            }
        }
    }
    if rings_on {
        for (h, runs) in &g.rings {
            if g.fade(*h) <= 0.0 {
                continue;
            }
            for run in runs {
                for seg in run.windows(2) {
                    let d = dist_to_segment(p, seg[0], seg[1]);
                    if d <= GIZMO_HIT_PX {
                        consider(d, *h);
                    }
                }
            }
        }
    }
    for (h, q) in &g.planes {
        if g.fade(*h) <= 0.0 {
            continue;
        }
        if let Some(d) = plane_hit(p, q) {
            consider(d, *h);
        }
    }
    best
}

/// Попадание в плоскостной квад: точка внутри квада, раздутого от
/// центроида на [`PLANE_HIT_INFLATE`] (щедрый хитбокс Godot), цена —
/// дистанция до центроида.
fn plane_hit(p: egui::Pos2, q: &[egui::Pos2; 4]) -> Option<f32> {
    let cx = (q[0].x + q[1].x + q[2].x + q[3].x) * 0.25;
    let cy = (q[0].y + q[1].y + q[2].y + q[3].y) * 0.25;
    let big = q.map(|v| {
        egui::pos2(
            cx + (v.x - cx) * PLANE_HIT_INFLATE,
            cy + (v.y - cy) * PLANE_HIT_INFLATE,
        )
    });
    if point_in_quad(p, &big) {
        Some(p.distance(egui::pos2(cx, cy)))
    } else {
        None
    }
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
    // Плоскостные квады (стиль Godot): маленькие, полупрозрачные, цвет —
    // оси нормали; при ховере заливка ярче.
    for (h, q) in &g.planes {
        let f = g.fade(*h);
        if f <= 0.0 {
            continue;
        }
        let active = hovered == Some(*h);
        let col = h.stroke(active).color;
        let mut fill = egui::Color32::from_rgba_unmultiplied(
            col.r(),
            col.g(),
            col.b(),
            if active { 100 } else { 40 },
        );
        if f < 1.0 {
            fill = egui::Color32::from_rgba_unmultiplied(
                fill.r(),
                fill.g(),
                fill.b(),
                (fill.a() as f32 * f) as u8,
            );
        }
        let q_pts: Vec<egui::Pos2> = q.iter().map(|p| *p / ppp).collect();
        painter.add(egui::Shape::convex_polygon(
            q_pts,
            fill,
            faded(h.stroke(active), f),
        ));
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
    // Центр — ручка равномерного масштаба: растёт при ховере. Показывается
    // только когда лучи масштаба на экране (в режиме Move центра нет).
    if !g.scale_ends.is_empty() {
        let center_active = hovered == Some(GizmoHandle::ScaleCenter);
        painter.circle_filled(
            g.origin_px / ppp,
            if center_active { 5.0 } else { 3.0 },
            egui::Color32::WHITE,
        );
    }
}

/// Старт драга (drag_started в ловушке): снимок якоря и соседей мульти-драга.
/// `extra` — id соседей (extra_selected); мультигизмо передаёт пустой
/// список — его драг всегда одиночный.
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
    extra: &[u64],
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
    // Замкнутая сущность не драгается (могла быть замкнута уже после
    // выделения — гизмо у неё ещё висит).
    if session.is_locked_slot(world, slot) {
        return;
    }
    let Some(before) = world.get_entity(slot) else {
        return;
    };
    // Соседи мульти-драга (25c): остальные выделенные со снимками на старте.
    let others = multi_drag_peers(world, before.id(), extra, &session.locked);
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
        h @ (GizmoHandle::PlaneYz | GizmoHandle::PlaneXz | GizmoHandle::PlaneXy) => {
            let (ia, ib) = h.plane_span();
            let (du, dv) = pointer
                .map(ray_of)
                .and_then(|(ro, rd)| plane_delta(ro, rd, pivot, basis[ia], basis[ib]))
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
        h @ (GizmoHandle::PlaneYz | GizmoHandle::PlaneXz | GizmoHandle::PlaneXy) => {
            // Плоскость квада в базисе драга (40b): натянута на пару осей
            // из plane_span; в мировом режиме базис единичный, XZ-ветка —
            // прежнее поведение «по земле». Дельта ОТНОСИТЕЛЬНАЯ (40c): от
            // точки захвата, центр плоскости на результат не влияет.
            let (ia, ib) = h.plane_span();
            let (u, v) = (d.basis[ia], d.basis[ib]);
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

/// Общая математика кадра гизмо: проекция, геометрия ручек, честный
/// ховер (с гейтом по чужим окнам). Считается дважды за кадр — ранняя
/// отрисовка (gizmo_overlay_ui, до док-блока) и поздний интерактив
/// (gizmo_interact_ui, после док-блока: ловушка — Area, а Area до панелей
/// молча ломает следующую панель). Пересчёт дешёвый — проекция пары
/// десятков точек.
struct GizmoPrep {
    screen: egui::Rect,
    ppp: f32,
    w: f32,
    h: f32,
    geometry: GizmoScreen,
    hovered: Option<GizmoHandle>,
    pointer: Option<egui::Pos2>,
    ctrl: bool,
    origin: Vec3,
    euler: Vec3,
    scale: Vec3,
    transform: Mat4,
    origin_px: egui::Pos2,
    basis: [Vec3; 3],
    /// Гейты этого prep — нужны мультигизмо для глобального хит-пика.
    scale_on: bool,
    rings_on: bool,
}

fn gizmo_prep(
    ctx: &egui::Context,
    world: &World,
    node: GizmoNode,
    session: &EditorSession,
) -> Option<GizmoPrep> {
    let ppp = ctx.pixels_per_point();
    // egui 0.36: экранная область — Option в raw input (вьюпорт-модель).
    let screen = ctx.input(|i| i.raw.screen_rect)?;
    let w = screen.width() * ppp;
    let h = screen.height() * ppp;

    let transform = node.world_transform(world)?;
    let (origin, euler, scale) = decompose_trs(transform);
    // 40d: лучи масштаба и кольца разрешаются раздельно — у декали есть
    // поворот, у прожектора кольцо крутит ось конуса, точечный свет/
    // эмиттер/частицы — перенос только (этап 26). Режим Q/W/E/R сужает
    // сверху (gates).
    let (arrows_on, mode_rings, mode_scale) = session.gizmo_mode.gates();
    let scale_on = mode_scale && node.scale_allowed();
    let rings_on = mode_rings && node.rot_allowed(world);

    let (fov, near, far) = world.view_params();
    let (eye, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;

    // 40c: при мультиселекте гизмо рисуется от СРЕДНЕГО пачки (как в
    // Godot: центр = среднее текущих origin'ов выделения, пересчёт на
    // каждом apply_transform). Среднее ЖИВОЕ — из текущих позиций, поэтому
    // во время драга-переноса гизмо следует за объектом, а при вращении/
    // масштабе пачки оно само не едет: центроид инвариантен повороту
    // вокруг себя и разводке от пивота — кольца стоят под курсором.
    // Мультигизмо (Q) — исключение: у КАЖДОГО своё гизмо на своём объекте.
    let gizmo_origin = if session.gizmo_mode == GizmoMode::Multi
        || session.extra_selected.is_empty()
    {
        origin
    } else {
        match world.get_entity(node.slot()) {
            Some(before) => {
                let peers =
                    multi_drag_peers(world, before.id(), &session.extra_selected, &session.locked);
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
    // фейд осей, выродившихся в точку (взгляд вдоль оси). Дистанция — до
    // плоскости камеры (Godot): третья строка view-матрицы — мировое
    // направление НАЗАД от камеры.
    let cam_fwd = -view.row(2).truncate().normalize();
    let s = gizmo_world_scale(eye, cam_fwd, gizmo_origin, fov);
    let view_dir = (gizmo_origin - eye).normalize_or_zero();
    // 40b: базис осей — мировые или локальные (из композита); во время
    // драга показываем базис жеста, а не текущий (объект крутится). В
    // мультигизмо чужой драг не занимает базис соседних гизмо.
    let basis = match session.gizmo_drag.as_ref() {
        Some(d) if d.slot == node.slot() => d.basis,
        _ => gizmo_basis(session.gizmo_local, euler),
    };
    let dragging = session
        .gizmo_drag
        .as_ref()
        .filter(|d| d.slot == node.slot())
        .map(|d| d.handle);
    let mut geometry = gizmo_screen_geometry(
        vp,
        w,
        h,
        gizmo_origin,
        arrows_on,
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
    let origin_px = to_screen(vp, w, h, gizmo_origin)?;

    let pointer_pts = ctx.input(|i| i.pointer.hover_pos());
    let pointer = pointer_pts.map(|p| p * ppp);
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    // Хит-тест честный по окнам: курсор над ЧУЖОЙ интерактивной Area
    // (плавающее окно, меню) — свежий ховер не ловим, драг «сквозь» окно
    // невозможен. Начатый драг не рвём — egui держит захват за ловушкой.
    // Свою ловушку editor_gizmo_drag из проверки исключаем: она живёт
    // ровно пока hovered, иначе погасила бы ховер на следующем кадре.
    // В мультигизмо во время ЧУЖОГО драга ховер соседних глушится —
    // иначе подсветка прыгала бы на гизмо под курсором.
    let hovered = if session
        .gizmo_drag
        .as_ref()
        .is_some_and(|d| d.slot != node.slot())
    {
        None
    } else {
        dragging.or_else(|| {
            let foreign_window = pointer_pts.is_some_and(|p| {
                crate::editor::frame::pointer_over_egui_area_ex(
                    ctx,
                    p,
                    Some(egui::Id::new("editor_gizmo_drag")),
                )
            });
            if foreign_window {
                None
            } else {
                pointer.and_then(|p| gizmo_hit_test(&geometry, p, scale_on, rings_on))
            }
        })
    };

    Some(GizmoPrep {
        screen,
        ppp,
        w,
        h,
        geometry,
        hovered,
        pointer,
        ctrl,
        origin,
        euler,
        scale,
        transform,
        origin_px,
        basis,
        scale_on,
        rings_on,
    })
}

/// Кадр гизмо для UI-вызовов: список prep'ов (в мультигизмо — на каждый
/// выделенный) и глобальный ховер (индекс в списке + ручка). В одиночных
/// режимах ховер берётся из prep (там гейт чужого окна и начатый драг);
/// в мультигизмо — минимальная ЦЕНА хит-пика по всем гизмо сразу.
fn gizmo_frame(
    ctx: &egui::Context,
    world: &mut World,
    node: GizmoNode,
    session: &mut EditorSession,
) -> (Vec<(GizmoNode, GizmoPrep)>, Option<(usize, GizmoHandle)>) {
    let multi = session.gizmo_mode == GizmoMode::Multi;
    let nodes = if multi {
        gizmo_multi_nodes(world, node, session)
    } else {
        vec![node]
    };
    let mut list = Vec::with_capacity(nodes.len());
    for n in nodes {
        if let Some(prep) = gizmo_prep(ctx, world, n, session) {
            list.push((n, prep));
        }
    }
    let hover = if multi && session.gizmo_drag.is_none() {
        // Чужое окно глушит свежий ховер (тот же гейт, что в prep).
        let gated = list.first().is_some_and(|(_, p)| {
            p.pointer.is_some_and(|p| {
                crate::editor::frame::pointer_over_egui_area_ex(
                    ctx,
                    p,
                    Some(egui::Id::new("editor_gizmo_drag")),
                )
            })
        });
        if gated {
            None
        } else {
            let mut best: Option<(f32, usize, GizmoHandle)> = None;
            for (i, (_, p)) in list.iter().enumerate() {
                if let Some(pt) = p.pointer {
                    if let Some((d, h)) = gizmo_hit_pick(&p.geometry, pt, p.scale_on, p.rings_on) {
                        if best.is_none_or(|(bd, _, _)| d < bd) {
                            best = Some((d, i, h));
                        }
                    }
                }
            }
            best.map(|(_, i, h)| (i, h))
        }
    } else {
        // Одиночные режимы (и любой начатый драг): ховер уже в prep.
        list.iter()
            .enumerate()
            .find_map(|(i, (_, p))| p.hovered.map(|h| (i, h)))
    };
    (list, hover)
}

/// Ранняя отрисовка колец гизмо: первые шейпы КОРНЕВОГО слоя egui
/// (LayerId::background — тот же слой, в котором рисуются лента и
/// док-панели, но вызов раньше них) — панели накрывают кольца, окна
/// (Middle) накрывают панели. Отдельная Area принципиально не годится:
/// её слой всегда лежит над всем содержимым корневого. Без Area ввод
/// мыши не перехватывается (этап 30а); интерактив — gizmo_interact_ui.
pub(crate) fn gizmo_overlay_ui(
    ctx: &egui::Context,
    world: &mut World,
    node: GizmoNode,
    session: &mut EditorSession,
) {
    let (list, hover) = gizmo_frame(ctx, world, node, session);
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    for (i, (_, prep)) in list.iter().enumerate() {
        // Подсветка только у победившего по цене гизмо (в мультигизмо
        // пер-node ховер подсветил бы ручки на всех сразу).
        let hovered = hover.filter(|(j, _)| *j == i).map(|(_, h)| h);
        painter.set_clip_rect(prep.screen);
        gizmo_paint(
            &painter,
            &prep.geometry,
            prep.ppp,
            hovered,
            session.gizmo_local,
        );
    }
}

/// Поздний интерактив гизмо: ловушка драга — отдельная interactable-Area
/// 32×32 у курсора — egui держит взаимодействие за виджетом, пока зажата
/// кнопка, куда бы указатель ни уехал. Вызывается строго ПОСЛЕ док-блока.
/// В мультигизмо (Q) ловушка вешается на гизмо, ЧЬЯ ручка победила
/// глобальный хит-пик; драг индивидуальный — соседей пачки не двигает.
pub(crate) fn gizmo_interact_ui(
    ctx: &egui::Context,
    world: &mut World,
    node: GizmoNode,
    session: &mut EditorSession,
) {
    let (list, hover) = gizmo_frame(ctx, world, node, session);
    let Some((idx, hovered)) = hover else {
        return;
    };
    let Some((node, prep)) = list.into_iter().nth(idx) else {
        return;
    };
    let GizmoPrep {
        screen: _,
        ppp,
        w,
        h,
        geometry: _,
        hovered: _,
        pointer,
        ctrl,
        origin,
        euler,
        scale,
        transform,
        origin_px,
        basis,
        scale_on: _,
        rings_on: _,
    } = prep;
    // Мультигизмо: драг строго одиночный — соседей пачки не тянем.
    let extra: Vec<u64> = if session.gizmo_mode == GizmoMode::Multi {
        Vec::new()
    } else {
        session.extra_selected.clone()
    };
    let center = pointer.map_or(origin_px, |p| p) / ppp;
    let trap = egui::Rect::from_center_size(center, egui::vec2(32.0, 32.0));
    egui::Area::new(egui::Id::new("editor_gizmo_drag"))
        .order(egui::Order::Middle)
        .fixed_pos(trap.min)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
            if resp.drag_started() {
                // hovered — не Option: гизмо_frame вернул победителя.
                gizmo_start_drag(
                    session,
                    world,
                    node,
                    hovered,
                    pointer,
                    origin,
                    euler,
                    scale,
                    transform,
                    origin_px,
                    (w as u32, h as u32),
                    basis,
                    &extra,
                );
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
                        // Точечная привязка (Ctrl, режим «точки»): вершина
                        // перетаскиваемого ближайшая к курсору тянется к
                        // ближайшей вершине чужих инстансов (Unity V-drag);
                        // мимо вершины остаётся снап к сетке из математики драга.
                        let m = if ctrl
                            && session.snap_mode == SnapMode::Points
                            && d.handle.is_translate()
                        {
                            snap_translate_to_vertex(
                                world,
                                d,
                                m,
                                &mut peer_ms,
                                (w as u32, h as u32),
                                p,
                            )
                        } else {
                            m
                        };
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Визуальный смок гизмо (артефакты artifacts/gizmo/*.png):
    /// CPU-растеризация экранной геометрии всех режимов Q/W/E/R/Combined
    /// и мультигизмо — глазами проверяются стрелки/квады/кольца/лучи,
    /// их цвета и режимные составы. Чистый CPU, без GPU и egui-пейнтера:
    /// толстые линии/заливки поверх тёмного фона, цвета из stroke() —
    /// те же, что в gizmo_paint. Структурные ассерты страхуют состав
    /// режимов (сколько «цветных» пикселей должно быть).
    /// Запуск: cargo test -p graphon_app --lib gizmo_visual -- --nocapture
    /// Цвет egui → доли RGBA для CPU-растеризации смока.
    fn rgba(c: egui::Color32, a: f32) -> [f32; 4] {
        [
            c.r() as f32 / 255.0,
            c.g() as f32 / 255.0,
            c.b() as f32 / 255.0,
            a,
        ]
    }

    #[test]
    fn gizmo_visual_modes_png() {
        const W: u32 = 640;
        const H: u32 = 480;
        struct Canvas {
            px: Vec<u8>,
        }
        impl Canvas {
            fn new() -> Self {
                let mut px = vec![0u8; (W * H * 4) as usize];
                for chunk in px.chunks_exact_mut(4) {
                    chunk.copy_from_slice(&[38, 38, 42, 255]);
                }
                Self { px }
            }
            fn put(&mut self, x: i32, y: i32, c: [f32; 4]) {
                if x < 0 || y < 0 || x >= W as i32 || y >= H as i32 {
                    return;
                }
                let i = ((y as u32 * W + x as u32) * 4) as usize;
                let a = c[3];
                for k in 0..3 {
                    self.px[i + k] =
                        (self.px[i + k] as f32 * (1.0 - a) + c[k] * 255.0 * a).round() as u8;
                }
            }
            fn line(&mut self, a: egui::Pos2, b: egui::Pos2, width: f32, col: egui::Color32) {
                let half = width * 0.5 + 0.5;
                let (minx, maxx) = (a.x.min(b.x) - half, a.x.max(b.x) + half);
                let (miny, maxy) = (a.y.min(b.y) - half, a.y.max(b.y) + half);
                for y in (miny as i32)..=(maxy as i32) {
                    for x in (minx as i32)..=(maxx as i32) {
                        let d = dist_to_segment(egui::pos2(x as f32, y as f32), a, b);
                        if d <= half {
                            let cov = (half - d).clamp(0.0, 1.0);
                            self.put(x, y, rgba(col, cov));
                        }
                    }
                }
            }
            fn quad(&mut self, q: &[egui::Pos2; 4], col: egui::Color32, alpha: f32) {
                let minx = q.iter().map(|p| p.x).fold(f32::MAX, f32::min);
                let maxx = q.iter().map(|p| p.x).fold(f32::MIN, f32::max);
                let miny = q.iter().map(|p| p.y).fold(f32::MAX, f32::min);
                let maxy = q.iter().map(|p| p.y).fold(f32::MIN, f32::max);
                for y in (miny as i32)..=(maxy as i32) {
                    for x in (minx as i32)..=(maxx as i32) {
                        if point_in_quad(egui::pos2(x as f32, y as f32), q) {
                            self.put(x, y, rgba(col, alpha));
                        }
                    }
                }
            }
            fn disc(&mut self, c: egui::Pos2, r: f32, col: egui::Color32) {
                for y in (c.y - r) as i32..=((c.y + r) as i32) {
                    for x in (c.x - r) as i32..=((c.x + r) as i32) {
                        let d = (egui::pos2(x as f32, y as f32) - c).length();
                        if d <= r {
                            self.put(x, y, rgba(col, ((r - d) + 0.5).clamp(0.0, 1.0)));
                        }
                    }
                }
            }
        }
        // Тот же порядок слоёв, что в gizmo_paint: квады → кольца → лучи
        // масштаба → стрелки → центр.
        fn draw_gizmo(cv: &mut Canvas, g: &GizmoScreen, hovered: Option<GizmoHandle>) {
            for (h, q) in &g.planes {
                if g.fade(*h) <= 0.0 {
                    continue;
                }
                let active = hovered == Some(*h);
                cv.quad(q, h.stroke(active).color, if active { 0.45 } else { 0.22 });
            }
            for (h, runs) in &g.rings {
                if g.fade(*h) <= 0.0 {
                    continue;
                }
                for run in runs {
                    for seg in run.windows(2) {
                        cv.line(seg[0], seg[1], 2.5, h.stroke(hovered == Some(*h)).color);
                    }
                }
            }
            for (h, end) in &g.scale_ends {
                if let Some(end) = end {
                    let col = h.stroke(hovered == Some(*h)).color;
                    cv.line(g.origin_px, *end, 2.5, col);
                    let t = 3.5;
                    cv.quad(
                        &[
                            egui::pos2(end.x - t, end.y - t),
                            egui::pos2(end.x + t, end.y - t),
                            egui::pos2(end.x + t, end.y + t),
                            egui::pos2(end.x - t, end.y + t),
                        ],
                        col,
                        1.0,
                    );
                }
            }
            for (h, end) in &g.ends {
                if let Some(end) = end {
                    let col = h.stroke(hovered == Some(*h)).color;
                    cv.line(g.origin_px, *end, 2.5, col);
                    cv.disc(*end, 4.0, col);
                }
            }
            if !g.scale_ends.is_empty() {
                cv.disc(g.origin_px, 3.0, egui::Color32::WHITE);
            }
        }

        // Камера по диагонали сверху — все ручки повёрнуты лицом.
        let eye = vec3(9.0, 7.0, 9.0);
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::ZERO, Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            50f32.to_radians(),
            W as f32 / H as f32,
            0.1,
            500.0,
        );
        let vp = proj * view;
        let (w, h) = (W as f32, H as f32);
        let build = |origin: Vec3, arrows: bool, scale: bool, rings: bool| -> GizmoScreen {
            let fwd = (origin - eye).normalize();
            let s = gizmo_world_scale(eye, fwd, origin, 50.0);
            gizmo_screen_geometry(
                vp,
                w,
                h,
                origin,
                arrows,
                scale,
                rings,
                s,
                fwd,
                [Vec3::X, Vec3::Y, Vec3::Z],
            )
        };
        // Абсолютный путь от манифеста: chdir-тесты в общем прогоне
        // двигают CWD процесса — относительный artifacts/ умирает.
        let dir_out = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("artifacts/gizmo");
        std::fs::create_dir_all(&dir_out).expect("создать artifacts/gizmo");
        let save = |name: &str, cv: &Canvas| {
            let path = dir_out.join(format!("{name}.png"));
            let file = std::fs::File::create(&path).expect("создать png");
            let mut enc = png::Encoder::new(std::io::BufWriter::new(file), W, H);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut writer = enc.write_header().expect("png header");
            writer.write_image_data(&cv.px).expect("png данные");
            println!("визуальный смок гизмо: {}", path.display());
        };
        let colored = |cv: &Canvas| -> u32 {
            cv.px
                .chunks_exact(4)
                .filter(|p| {
                    (p[0].max(p[1]).max(p[2]) as i32 - p[0].min(p[1]).min(p[2]) as i32) > 40
                })
                .count() as u32
        };

        let mut counts = std::collections::BTreeMap::new();
        for (name, mode) in [
            ("combined", GizmoMode::Combined),
            ("move", GizmoMode::Move),
            ("rotate", GizmoMode::Rotate),
            ("scale", GizmoMode::Scale),
        ] {
            let (arrows, rings, scale) = mode.gates();
            let g = build(Vec3::ZERO, arrows, scale, rings);
            let mut cv = Canvas::new();
            draw_gizmo(&mut cv, &g, None);
            counts.insert(name, colored(&cv));
            save(name, &cv);
        }
        // Мультигизмо (Q): два гизмо, у второго ховер по ScaleY.
        let mut cv = Canvas::new();
        let (arrows, rings, scale) = GizmoMode::Multi.gates();
        let g0 = build(Vec3::ZERO, arrows, scale, rings);
        draw_gizmo(&mut cv, &g0, None);
        let origin2 = vec3(3.0, 0.0, -2.0);
        let g1 = build(origin2, arrows, scale, rings);
        draw_gizmo(&mut cv, &g1, Some(GizmoHandle::ScaleY));
        save("multi", &cv);
        let multi_count = colored(&cv);
        assert!(
            g0.origin_px.distance(g1.origin_px) > 120.0,
            "гизмо слиплись"
        );

        // Структурные ассерты по «цветным» пикселям: Combined ⊃ Move;
        // каждый режим даёт свою геометрию; мульти ≈ удвоенный.
        assert!(counts["combined"] > counts["move"], "combined беднее move");
        assert!(counts["move"] > 200, "move почти пуст");
        assert!(counts["rotate"] > 200, "rotate почти пуст");
        assert!(counts["scale"] > 100, "scale почти пуст");
        assert!(
            multi_count * 5 > counts["combined"] * 8,
            "мультигизмо не выглядит двойным: {multi_count} vs {}",
            counts["combined"]
        );
    }

    /// Страж порядка отрисовки (2026-10-24): сценические оверлеи (гизмо,
    /// значки/фрустумы/световые гизмо icons.rs, box-select, курсор кисти) —
    /// ПЕРВЫЕ шейпы корневого слоя egui: лента и док-панели («Параметры»,
    /// «Иерархия», браузер) рисуются позже в том же слое и накрывают их,
    /// окна (Middle) накрывают панели. Регресс 1: отдельная Area (любого
    /// Order) — её слой всегда над корневым, кольца лезли на панели и
    /// окна. Регресс 2: отрисовка после док-блока — поверх панелей.
    #[test]
    fn scene_overlay_below_panels_and_windows_headless() {
        let ctx = egui::Context::default();
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        // Демо-сцена обязана дать цель гизмо в кадре, иначе страж ничего
        // не сторожит.
        assert!(
            !world.instances.is_empty() || !world.lights.is_empty(),
            "в демо-сцене нет цели гизмо"
        );

        let frame = |world: &mut World, session: &mut EditorSession| -> egui::FullOutput {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                // 1) Ранняя отрисовка гизмо — как в начале run_ui.
                let node = if world.instances.is_empty() {
                    GizmoNode::Light(0)
                } else {
                    GizmoNode::Object(0)
                };
                gizmo_overlay_ui(ctx, world, node, session);
                // 2) Контент док-панели — корневой слой, позже гизмо.
                ctx.label("ДОК_ПАНЕЛЬ");
                // 3) Плавающее окно (Middle) — поверх всего.
                egui::Window::new("Окно")
                    .current_pos(egui::pos2(600.0, 300.0))
                    .show(ctx, |ui| {
                        ui.label("КОНТРОЛЬНАЯ_МЕТКА");
                    });
            });
            full.textures_delta.clear();
            full
        };
        // Прогрев: у окна первый кадр — sizing-пасс (ловушка egui 0.36);
        // проверяем второй.
        let _ = frame(&mut world, &mut session);
        let full = frame(&mut world, &mut session);

        let shape_text = |c: &egui::epaint::ClippedShape| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        };
        let find_text = |needle: &str| {
            full.shapes
                .iter()
                .position(|c| shape_text(c).is_some_and(|t| t.contains(needle)))
                .unwrap_or_else(|| panic!("текст «{needle}» не отрисован (страж недействителен)"))
        };
        let panel_idx = find_text("ДОК_ПАНЕЛЬ");
        let window_idx = find_text("КОНТРОЛЬНАЯ_МЕТКА");
        assert!(
            panel_idx < window_idx,
            "окно (Middle) обязано быть над контентом корневого слоя"
        );

        // Гизмо не создаёт Area вовсе (кроме интерактивной ловушки по
        // ховеру — здесь указателя нет). Возврат к Area любого порядка —
        // регресс: её слой всегда над корневым.
        assert!(
            egui::AreaState::load(&ctx, egui::Id::new("editor_gizmo")).is_none(),
            "гизмо снова рисуется отдельной Area — её слой лежит над док-панелями"
        );
        // Кольца/оси (Path/Circle/LineSegment) раньше контента док-панели.
        let gizmo_idx = full.shapes.iter().position(|c| {
            matches!(
                &c.shape,
                egui::epaint::Shape::Path(..)
                    | egui::epaint::Shape::Circle(..)
                    | egui::epaint::Shape::LineSegment { .. }
            )
        });
        assert!(
            gizmo_idx.is_some_and(|g| g < panel_idx),
            "шейпы гизмо легли позже контента док-панели — оверлей поверх панелей"
        );
    }

    /// Демо-мир с камерой на угол земли (квад ±0.5, масштаб 24 → углы
    /// мира (±12, 0, ±12)) и готовым view_proj.
    fn world_corner_vp() -> (World, Mat4) {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(14.0, 5.0, 14.0), vec3(12.0, 0.0, 12.0));
        let (fov, near, far) = world.view_params();
        let (_, view, proj) = world.camera(1280.0 / 720.0, fov, near, far);
        (world, proj * view)
    }

    /// Точечная привязка: пивот у угла земли тянется к вершине угла;
    /// исключённый/выключенный инстанс вершины не отдаёт; мировой порог
    /// режет дальние вершины.
    #[test]
    fn snap_nearest_vertex_finds_corner_and_respects_gates() {
        let (world, vp) = world_corner_vp();
        let ground = world.index_of_name("Пол").expect("пол в демо-сцене");
        let win = (1280u32, 720u32);
        // Пивот в ~2 px от угла (12,0,12) на экране: 12 px — порог.
        let pivot = vec3(11.99, 0.01, 11.99);
        let v = snap_nearest_vertex(&world, &[], pivot, vp, win, 0.15, SNAP_VERTEX_PX)
            .expect("угол земли в пределах порога");
        assert!(
            v.abs_diff_eq(vec3(12.0, 0.0, 12.0), 1e-3),
            "угол земли: {v:?}"
        );
        // Исключённый инстанс (сам перетаскиваемый) вершин не отдаёт.
        assert!(
            snap_nearest_vertex(&world, &[ground], pivot, vp, win, 0.15, SNAP_VERTEX_PX).is_none(),
            "исключённый пол не должен давать вершины"
        );
        // Мировой порог меньше расстояния до угла — промах.
        assert!(
            snap_nearest_vertex(&world, &[], pivot, vp, win, 0.005, SNAP_VERTEX_PX).is_none(),
            "r_world=0.005 — угол (≈0.017) дальше порога"
        );
        // Выключенный инстанс не принимает привязку (как в pick).
        let mut world = world;
        world.instances[ground].enabled = false;
        assert!(
            snap_nearest_vertex(&world, &[], pivot, vp, win, 0.15, SNAP_VERTEX_PX).is_none(),
            "выключенный пол не должен давать вершины"
        );
    }

    /// Unity V-drag: к курсору тянется вершина ПЕРЕТАСКИВАЕМОГО — указатель
    /// у угла земли на экране должен дать именно этот угол, а не пивот;
    /// у сущности без меши — пивот.
    #[test]
    fn grabbed_vertex_world_picks_cursor_nearest_vertex() {
        let (world, vp) = world_corner_vp();
        let ground = world.index_of_name("Пол").expect("пол в демо-сцене");
        let win = (1280u32, 720u32);
        let m = world.instances[ground].instance.transform;
        // Указатель в 3 px от проекции угла (12,0,12).
        let corner = vec3(12.0, 0.0, 12.0);
        let corner_px = to_screen(vp, win.0 as f32, win.1 as f32, corner).unwrap();
        let pointer = corner_px + egui::vec2(3.0, 2.0);
        let grab = grabbed_vertex_world(&world, EntitySlot::Object(ground), m, vp, win, pointer);
        assert!(
            grab.abs_diff_eq(corner, 1e-3),
            "вершина у курсора — угол земли: {grab:?}"
        );
        // Свет/камера/пустышка (нет меши) — пивот объекта.
        let grab = grabbed_vertex_world(&world, EntitySlot::Group(0), m, vp, win, pointer);
        assert!(
            grab.abs_diff_eq(m.transform_point3(Vec3::ZERO), 1e-5),
            "без меши — пивот: {grab:?}"
        );
    }
}
