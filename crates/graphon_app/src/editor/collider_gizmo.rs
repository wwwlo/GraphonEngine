//! Визуальное редактирование физики: проволочный оверлей коллайдера и
//! drag-ручки авторского размера (`BodyParams.size`) у выделенного тела.
//! Те же значения правят числа во вкладке «Физика» («Сведения»).
//! Паттерн — gizmo.rs: ранняя отрисовка первыми шейпами корневого слоя
//! ([`collider_overlay_ui`], до ленты/док-блока), поздний интерактив
//! ловушкой-Area 32×32 у курсора ([`collider_interact_ui`], строго после
//! док-блока), жест целиком — одна undo-команда через push_drag_edit.
//!
//! Гейты, общие с гизмо переноса: Play и режим кисти скрывают оверлей,
//! захват камеры гасит ховер (рисование остаётся), только якорь выделения
//! (мультиселект — нет), mesh-коллайдер без ручек (размер из геометрии).

use super::*;
use graphon_physics::{BodyKind, BodyParams, ColliderKind};

/// Ручка размера: тянет одну компоненту `[f32; 3]` size вдоль оси базиса
/// формы. 0 — полу-X / радиус (sphere, capsule), 1 — полу-Y / полувысота
/// (capsule), 2 — полу-Z (box).
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct ColliderHandle(pub usize);

impl ColliderHandle {
    /// Мировая позиция ручки: на конце тянутой полуоси формы.
    fn world_pos(self, form: &ColliderForm) -> Vec3 {
        form.center + form.basis[self.0] * form.size[self.0]
    }

    /// Подпись для тултипа/лога.
    fn label(self, collider: ColliderKind) -> &'static str {
        match (collider, self.0) {
            (ColliderKind::Sphere, _) => "радиус",
            (ColliderKind::Capsule, 0) | (ColliderKind::Cylinder, 0) | (ColliderKind::Cone, 0) => {
                "радиус"
            }
            (ColliderKind::Capsule, _) | (ColliderKind::Cylinder, _) | (ColliderKind::Cone, _) => {
                "полувысота"
            }
            (_, 0) => "полуразмер X",
            (_, 1) => "полуразмер Y",
            (_, 2) => "полуразмер Z",
            // Страховка от будущих видов с >3 ручками.
            (_, _) => "размер",
        }
    }

    /// Ручки вида коллайдера (mesh/hull — пусто: размер из геометрии).
    fn handles_for(collider: ColliderKind) -> &'static [ColliderHandle] {
        const X: ColliderHandle = ColliderHandle(0);
        const Y: ColliderHandle = ColliderHandle(1);
        const Z: ColliderHandle = ColliderHandle(2);
        match collider {
            ColliderKind::Box => &[X, Y, Z],
            ColliderKind::Sphere => &[X],
            ColliderKind::Capsule | ColliderKind::Cylinder | ColliderKind::Cone => &[X, Y],
            ColliderKind::Mesh | ColliderKind::Hull => &[],
        }
    }

    fn axis_color(self) -> egui::Color32 {
        match self.0 {
            0 => crate::theme::AXIS_X,
            1 => crate::theme::AXIS_Y,
            _ => crate::theme::AXIS_Z,
        }
    }
}

/// Активный драг ручки коллайдера (состояние жеста, живёт в сессии).
pub(crate) struct ColliderDrag {
    /// Индекс объекта в world.instances (якорь выделения).
    pub(crate) idx: usize,
    pub(crate) handle: ColliderHandle,
    /// Снимок «до» — заготовка undo-команды (жест целиком один шаг).
    pub(crate) before: EntityValue,
    /// Материализованный размер на старте (Some(size) или выведенный).
    pub(crate) size0: [f32; 3],
    /// Центр формы и базис осей на старте (объект не двигаем — живые
    /// значения не читаем, жест стабилен).
    pub(crate) center: Vec3,
    pub(crate) basis: [Vec3; 3],
    /// Точка захвата на оси драга (паттерн 40c): дельта относительная —
    /// захват в любом месте ручки не телепортирует размер.
    pub(crate) hit0_axis: f32,
}

/// Мировая форма коллайдера для оверлея.
pub(crate) struct ColliderForm {
    pub(crate) center: Vec3,
    /// Ортонормированные оси формы (из мировой матрицы объекта; масштаб
    /// в форму не входит — выведенный размер его уже учёл, авторский
    /// оверрайд игнорирует, как ядро в `primitive_shape`).
    pub(crate) basis: [Vec3; 3],
    /// Эффективный размер (оверрайд или из масштаба — тот же хелпер,
    /// что у ядра и инспектора).
    pub(crate) size: [f32; 3],
}

/// Форма выделенного объекта с физикой; None — оверлей не рисуется
/// (нет выделения/физики, mesh-коллайдер, Play). Чистая часть prep'а —
/// покрыта тестами без UI.
fn collider_form(world: &World, idx: usize) -> Option<(ColliderKind, ColliderForm)> {
    let obj = world.instances.get(idx)?;
    let params = obj.physics?;
    if params.collider == ColliderKind::Mesh || params.collider == ColliderKind::Hull {
        return None;
    }
    let m = obj.instance.transform;
    let (_, _, scale) = decompose_trs(m);
    let size = params
        .size
        .unwrap_or_else(|| graphon_physics::derived_size(params.collider, scale));
    let basis = basis_of(m);
    Some((
        params.collider,
        ColliderForm {
            center: m.w_axis.truncate(),
            basis,
            size,
        },
    ))
}

/// Кольцо из 32 сегментов в плоскости ⟂ n через center (замкнутая
/// полилиния). Радиус не более 1e-4 — пусто (тот же флор, что у ядра).
fn ring_polyline(center: Vec3, n: Vec3, r: f32) -> Vec<Vec3> {
    if r <= 1e-4 {
        return Vec::new();
    }
    const SEG: usize = 32;
    let helper = if n.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
    let u = helper.cross(n).normalize_or_zero();
    let v = n.cross(u);
    let mut pts = Vec::with_capacity(SEG + 1);
    for i in 0..=SEG {
        let a = i as f32 * std::f32::consts::TAU / SEG as f32;
        pts.push(center + (u * a.cos() + v * a.sin()) * r);
    }
    pts
}

/// Кольцо в `out`, если радиус валиден (обёртка над [`ring_polyline`]).
fn push_ring(out: &mut Vec<Vec<Vec3>>, center: Vec3, n: Vec3, r: f32) {
    let ring = ring_polyline(center, n, r);
    if !ring.is_empty() {
        out.push(ring);
    }
}

/// Полилинии проволочной формы в МИРЕ (проекция — на краю, как у гизмо).
/// Box — 12 рёбер, sphere — 3 кольца, capsule — экватор, два торцевых
/// кольца и четыре образующие (как рёбра конуса у света). Чистая функция —
/// покрыта тестами.
fn form_polylines(collider: ColliderKind, form: &ColliderForm) -> Vec<Vec<Vec3>> {
    let mut out: Vec<Vec<Vec3>> = Vec::new();
    let [bx, by, bz] = form.basis;
    match collider {
        ColliderKind::Box => {
            let h = Vec3::from_array(form.size);
            // 8 углов: знаковые комбинации полуразмеров.
            let corner = |sx: f32, sy: f32, sz: f32| {
                form.center + bx * h.x * sx + by * h.y * sy + bz * h.z * sz
            };
            let c = [
                corner(-1.0, -1.0, -1.0),
                corner(1.0, -1.0, -1.0),
                corner(1.0, 1.0, -1.0),
                corner(-1.0, 1.0, -1.0),
                corner(-1.0, -1.0, 1.0),
                corner(1.0, -1.0, 1.0),
                corner(1.0, 1.0, 1.0),
                corner(-1.0, 1.0, 1.0),
            ];
            // Рёбра куба: нижняя грань, верхняя грань, четыре стойки.
            for face in [[0usize, 1, 2, 3], [4, 5, 6, 7]] {
                for k in 0..4 {
                    out.push(vec![c[face[k]], c[face[(k + 1) % 4]]]);
                }
            }
            for k in 0..4 {
                out.push(vec![c[k], c[k + 4]]);
            }
        }
        ColliderKind::Sphere => {
            let r = form.size[0];
            push_ring(&mut out, form.center, Vec3::X, r);
            push_ring(&mut out, form.center, Vec3::Y, r);
            push_ring(&mut out, form.center, Vec3::Z, r);
        }
        ColliderKind::Capsule => {
            let (r, hh) = (form.size[0], form.size[1]);
            let axis = by;
            push_ring(&mut out, form.center, axis, r);
            push_ring(&mut out, form.center + axis * hh, axis, r);
            push_ring(&mut out, form.center - axis * hh, axis, r);
            // Образующие: направления ⟂ оси (в плоскости экватора).
            let helper = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
            let u = helper.cross(axis).normalize_or_zero();
            let v = axis.cross(u);
            for d in [u, v, -u, -v] {
                out.push(vec![
                    form.center - axis * hh + d * r,
                    form.center + axis * hh + d * r,
                ]);
            }
        }
        ColliderKind::Cylinder => {
            // Как капсула без экватора: два торцевых кольца + образующие.
            let (r, hh) = (form.size[0], form.size[1]);
            let axis = by;
            push_ring(&mut out, form.center + axis * hh, axis, r);
            push_ring(&mut out, form.center - axis * hh, axis, r);
            let helper = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
            let u = helper.cross(axis).normalize_or_zero();
            let v = axis.cross(u);
            for d in [u, v, -u, -v] {
                out.push(vec![
                    form.center - axis * hh + d * r,
                    form.center + axis * hh + d * r,
                ]);
            }
        }
        ColliderKind::Cone => {
            // Базовое кольцо + четыре ребра к apex (вертекс в +полувысоте).
            let (r, hh) = (form.size[0], form.size[1]);
            let axis = by;
            let base_c = form.center - axis * hh;
            let apex = form.center + axis * hh;
            push_ring(&mut out, base_c, axis, r);
            let helper = if axis.y.abs() < 0.9 { Vec3::Y } else { Vec3::Z };
            let u = helper.cross(axis).normalize_or_zero();
            let v = axis.cross(u);
            for d in [u, v, -u, -v] {
                out.push(vec![base_c + d * r, apex]);
            }
        }
        ColliderKind::Mesh | ColliderKind::Hull => {}
    }
    out
}

/// Экранная геометрия оверлея: полилинии формы + позиции ручек (физ px).
struct ColliderScreen {
    lines: Vec<Vec<egui::Pos2>>,
    handles: Vec<(ColliderHandle, egui::Pos2)>,
}

fn collider_screen(
    collider: ColliderKind,
    form: &ColliderForm,
    vp: glam::Mat4,
    w: f32,
    h: f32,
) -> ColliderScreen {
    let mut lines = Vec::new();
    for poly in form_polylines(collider, form) {
        // Кольцо с точкой за камерой рвём целиком (тот же контракт, что у
        // wire_circle фрустумов): проецируем через Option-цепочку.
        let mut pts = Vec::with_capacity(poly.len());
        let mut ok = true;
        for p in poly {
            match to_screen(vp, w, h, p) {
                Some(s) => pts.push(s),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && pts.len() > 1 {
            lines.push(pts);
        }
    }
    let handles = ColliderHandle::handles_for(collider)
        .iter()
        .filter_map(|handle| to_screen(vp, w, h, handle.world_pos(form)).map(|p| (*handle, p)))
        .collect();
    ColliderScreen { lines, handles }
}

/// Хит-тест ручек: ближайшая в пределах порога (физ px).
fn collider_hit(screen: &ColliderScreen, p: egui::Pos2) -> Option<ColliderHandle> {
    let mut best: Option<(f32, ColliderHandle)> = None;
    for (handle, pos) in &screen.handles {
        let d = p.distance(*pos);
        if d <= GIZMO_HIT_PX + GIZMO_SCALE_TIP_PX && best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, *handle));
        }
    }
    best.map(|(_, handle)| handle)
}

/// Кадр оверлея: форма якоря + проекция + честный ховер (с гейтом чужого
/// окна, тот же что у гизмо переноса). Считается дважды за кадр (оверлей и
/// интерактив) — дёшево, десятки точек.
struct ColliderPrep {
    screen_rect: egui::Rect,
    ppp: f32,
    w: f32,
    h: f32,
    idx: usize,
    collider: ColliderKind,
    form: ColliderForm,
    geometry: ColliderScreen,
    hovered: Option<ColliderHandle>,
    pointer: Option<egui::Pos2>,
    ctrl: bool,
}

fn collider_prep(
    ctx: &egui::Context,
    world: &World,
    session: &EditorSession,
) -> Option<ColliderPrep> {
    // Те же гейты, что у гизмо переноса: в Play редактирования нет, в
    // режиме кисти ЛКМ красит (frame.rs дополнительно гейтит вызовы).
    if world.playing || session.tool == Tool::Brush {
        return None;
    }
    let idx = session.selected.filter(|i| *i < world.instances.len())?;
    let (collider, form) = collider_form(world, idx)?;
    let ppp = ctx.pixels_per_point();
    let screen_rect = ctx.input(|i| i.raw.screen_rect)?;
    let w = screen_rect.width() * ppp;
    let h = screen_rect.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let geometry = collider_screen(collider, &form, vp, w, h);
    let pointer = ctx.input(|i| i.pointer.hover_pos()).map(|p| p * ppp);
    let ctrl = ctx.input(|i| i.modifiers.ctrl);
    // Чужая интерактивная Area над курсором гасит свежий ховер; начатый
    // драг не рвём (его держит собственная ловушка). Своя ловушка
    // исключается — иначе гасила бы ховер сама.
    let dragging = session.collider_drag.as_ref().is_some_and(|d| d.idx == idx);
    let hovered = if dragging {
        session.collider_drag.as_ref().map(|d| d.handle)
    } else {
        let foreign_window = pointer.is_some_and(|p| {
            crate::editor::frame::pointer_over_egui_area_ex(
                ctx,
                p,
                Some(egui::Id::new("editor_collider_drag")),
            )
        });
        if foreign_window {
            None
        } else {
            pointer.and_then(|p| collider_hit(&geometry, p))
        }
    };
    Some(ColliderPrep {
        screen_rect,
        ppp,
        w,
        h,
        idx,
        collider,
        form,
        geometry,
        hovered,
        pointer,
        ctrl,
    })
}

/// Цвет проволочной формы: фирменный зелёный физики (как debug-draw ядер).
fn wire_color() -> egui::Color32 {
    egui::Color32::from_rgba_unmultiplied(
        crate::theme::STATUS_OK.r(),
        crate::theme::STATUS_OK.g(),
        crate::theme::STATUS_OK.b(),
        190,
    )
}

/// Цвета массового оверлея «все коллайдеры»: динамика — фирменный зелёный
/// (как wire_color), статика — серо-голубой, кинематика — янтарный; сенсор
/// любого вида — жёлтый «призрак» с пониженной альфой.
fn colliders_color(params: &BodyParams) -> egui::Color32 {
    let (r, g, b, a) = if params.sensor {
        (235, 220, 90, 140)
    } else {
        match params.kind {
            BodyKind::Dynamic => (
                crate::theme::STATUS_OK.r(),
                crate::theme::STATUS_OK.g(),
                crate::theme::STATUS_OK.b(),
                190,
            ),
            BodyKind::Static => (150, 170, 200, 190),
            BodyKind::Kinematic => (235, 165, 70, 190),
        }
    };
    egui::Color32::from_rgba_unmultiplied(r, g, b, a)
}

/// Каркас CpuMesh для оверлея: уникальные рёбра индексного буфера (дедуп
/// нормализованных пар), вершины — в мир через transform. Масштаб ноды ядро
/// запекает в геометрию формы, pose тела — rot/trans (insert,
/// jolt_world.rs:145); полная TRS-матрица инстанса даёт то же самое.
/// Битые индексы и вершины вне диапазона пропускаем — кадр не роняем.
fn mesh_wire_polylines(cpu: &graphon_render::mesh::CpuMesh, transform: Mat4) -> Vec<Vec<Vec3>> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    let point = |i: u32| {
        cpu.vertices
            .get(i as usize)
            .map(|v| transform.transform_point3(Vec3::new(v[0], v[1], v[2])))
    };
    for tri in cpu.indices.chunks_exact(3) {
        for k in 0..3 {
            let (a, b) = (tri[k], tri[(k + 1) % 3]);
            let key = if a < b { (a, b) } else { (b, a) };
            if !seen.insert(key) {
                continue;
            }
            if let (Some(pa), Some(pb)) = (point(a), point(b)) {
                out.push(vec![pa, pb]);
            }
        }
    }
    out
}

/// Проекция и отрисовка мировых полилиний: кольцо/отрезок с точкой за
/// камерой рвём целиком (тот же контракт, что у collider_screen), физ px
/// → points делением на ppp.
fn draw_world_polylines(
    painter: &egui::Painter,
    polylines: &[Vec<Vec3>],
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    stroke: egui::Stroke,
) {
    for poly in polylines {
        let mut pts = Vec::with_capacity(poly.len());
        let mut ok = true;
        for p in poly {
            match to_screen(vp, w, h, *p) {
                Some(s) => pts.push(s / ppp),
                None => {
                    ok = false;
                    break;
                }
            }
        }
        if ok && pts.len() > 1 {
            painter.add(egui::Shape::line(pts, stroke));
        }
    }
}

/// Грубейший LOD меша — тот же источник геометрии, что у физики
/// (play.rs:791/809): для коллизий точность высоких уровней избыточна.
fn coarsest_lod(asset: &graphon_render::mesh::MeshAsset) -> &graphon_render::mesh::CpuMesh {
    asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu)
}

/// Нормализованные оси мировой матрицы (базис формы; масштаб вне базиса).
fn basis_of(m: Mat4) -> [Vec3; 3] {
    [
        m.x_axis.truncate().normalize_or_zero(),
        m.y_axis.truncate().normalize_or_zero(),
        m.z_axis.truncate().normalize_or_zero(),
    ]
}

/// Массовый оверлей форм коллайдеров (тогл ленты «Вид» → «Оверлеи» →
/// «коллайдеры»): проволочные формы всех объектов с физикой, как debug-draw
/// физических движков. Только Edit (в Play сценические оверлеи не рисуются
/// — конвенция скелета/сетки/фрустумов); выделенный объект пропускается —
/// его форму с ручками размера ведёт collider_overlay_ui. Примитивы —
/// точные полилинии form_polylines; hull/mesh — каркас грубейшего LOD
/// (hull ядро строит из его вершин; у mesh с COLS каркас запечённых форм —
/// он и есть compound в физике).
pub(crate) fn colliders_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || !session.show_colliders {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let Some(screen_rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let w = screen_rect.width() * ppp;
    let h = screen_rect.height() * ppp;
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(screen_rect);
    for (idx, obj) in world.instances.iter().enumerate() {
        let Some(params) = obj.physics else { continue };
        // Скрытый объект вне симуляции (start_play), выделенный рисует
        // collider_overlay_ui — дублировать его линии не нужно.
        if !obj.enabled || session.selected == Some(idx) {
            continue;
        }
        let stroke = egui::Stroke::new(1.5 * ppp, colliders_color(&params));
        match params.collider {
            ColliderKind::Hull | ColliderKind::Mesh => {
                let Some(asset) = world.meshes.try_asset(obj.instance.mesh) else {
                    continue;
                };
                if params.collider == ColliderKind::Mesh && !asset.cols.is_empty() {
                    draw_cols_shapes(
                        &painter,
                        asset,
                        obj.instance.transform,
                        vp,
                        w,
                        h,
                        ppp,
                        stroke,
                    );
                } else {
                    let lines = mesh_wire_polylines(coarsest_lod(asset), obj.instance.transform);
                    draw_world_polylines(&painter, &lines, vp, w, h, ppp, stroke);
                }
            }
            _ => {
                let Some((kind, form)) = collider_form(world, idx) else {
                    continue;
                };
                let lines = form_polylines(kind, &form);
                draw_world_polylines(&painter, &lines, vp, w, h, ppp, stroke);
            }
        }
    }
}

/// Ветка mesh-коллайдера с запечёнными формами (COLS .gem): compound в
/// физике собирается из них с покомпонентным запеканием масштаба
/// (add_body_shapes, jolt_world.rs:251-298) — оверлей повторяет то же
/// преобразование. Боксы/сферы — каркасом, hull-прокси — крестиками в
/// точках (саму оболочку строит ядро, в данных её рёбер нет).
fn draw_cols_shapes(
    painter: &egui::Painter,
    asset: &graphon_render::mesh::MeshAsset,
    m: Mat4,
    vp: Mat4,
    w: f32,
    h: f32,
    ppp: f32,
    stroke: egui::Stroke,
) {
    let basis = basis_of(m);
    let scale = [
        m.x_axis.truncate().length(),
        m.y_axis.truncate().length(),
        m.z_axis.truncate().length(),
    ];
    for shape in &asset.cols {
        match shape {
            graphon_render::gem::CollisionShape::Box { center, half } => {
                let form = ColliderForm {
                    center: m.transform_point3(Vec3::from(*center)),
                    basis,
                    size: [half[0] * scale[0], half[1] * scale[1], half[2] * scale[2]],
                };
                let lines = form_polylines(ColliderKind::Box, &form);
                draw_world_polylines(painter, &lines, vp, w, h, ppp, stroke);
            }
            graphon_render::gem::CollisionShape::Sphere { center, radius } => {
                let c = m.transform_point3(Vec3::from(*center));
                let r = radius * scale[0];
                for n in [Vec3::X, Vec3::Y, Vec3::Z] {
                    let lines = [ring_polyline(c, n, r)];
                    draw_world_polylines(painter, &lines, vp, w, h, ppp, stroke);
                }
            }
            graphon_render::gem::CollisionShape::Hull(points) => {
                for p in points {
                    let Some(s) = to_screen(vp, w, h, m.transform_point3(Vec3::from(*p))) else {
                        continue;
                    };
                    let s = s / ppp;
                    let d = 3.0;
                    painter.line_segment([s - egui::vec2(d, 0.0), s + egui::vec2(d, 0.0)], stroke);
                    painter.line_segment([s - egui::vec2(0.0, d), s + egui::vec2(0.0, d)], stroke);
                }
            }
        }
    }
}

/// Ранняя отрисовка оверлея коллайдера: первые шейпы корневого слоя (до
/// ленты и док-блока) — панели накрывают, окна накрывают панели (тот же
/// контракт, что у gizmo_overlay_ui; Area не годится — см. ловушку 8
/// egui-layout-guard).
pub(crate) fn collider_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    let Some(prep) = collider_prep(ctx, world, session) else {
        return;
    };
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(prep.screen_rect);
    let ppp = prep.ppp;
    let stroke = egui::Stroke::new(1.5 * ppp, wire_color());
    for line in &prep.geometry.lines {
        let pts: Vec<egui::Pos2> = line.iter().map(|p| *p / ppp).collect();
        painter.add(egui::Shape::line(pts, stroke));
    }
    // Ручки: квадратные наконечники на концах полуосей (как лучи масштаба
    // у гизмо переноса); тянутая/ховерная — ярче и крупнее.
    let active = prep.hovered;
    for (handle, pos) in &prep.geometry.handles {
        let is_active = active == Some(*handle);
        let col = handle.axis_color();
        let c = if is_active {
            egui::Color32::from_rgb(
                col.r().saturating_add(40),
                col.g().saturating_add(40),
                col.b().saturating_add(40),
            )
        } else {
            col
        };
        let half = if is_active {
            GIZMO_SCALE_TIP_PX + 1.5
        } else {
            GIZMO_SCALE_TIP_PX
        };
        painter.rect_filled(
            egui::Rect::from_center_size(*pos / ppp, egui::vec2(half * 2.0, half * 2.0)),
            1.5,
            c,
        );
    }
}

/// Поздний интерактив ручек: ловушка драга Area 32×32 у курсора (как
/// gizmo_interact_ui) — строго после док-блока. Живой драг пишет
/// `physics.size` объекта; на отпускании жест целиком уходит в undo.
pub(crate) fn collider_interact_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
) {
    let Some(prep) = collider_prep(ctx, world, session) else {
        return;
    };
    let Some(hovered) = prep.hovered else {
        return;
    };
    let center = prep.pointer.unwrap_or(prep.geometry.handles[0].1) / prep.ppp;
    let trap = egui::Rect::from_center_size(center, egui::vec2(32.0, 32.0));
    let idx = prep.idx;
    let collider = prep.collider;
    let pointer = prep.pointer;
    let (w, h) = (prep.w, prep.h);
    let ctrl = prep.ctrl;
    egui::Area::new(egui::Id::new("editor_collider_drag"))
        .order(egui::Order::Middle)
        .fixed_pos(trap.min)
        .show(ctx, |ui| {
            let (_, resp) = ui.allocate_exact_size(egui::vec2(32.0, 32.0), egui::Sense::drag());
            if resp.drag_started() {
                collider_start_drag(world, session, idx, hovered, prep.form, pointer, (w, h));
            }
            if resp.dragged() {
                if let (Some(d), Some(p)) = (session.collider_drag.as_mut(), pointer) {
                    let (fov, near, far) = world.view_params();
                    let (ro, rd) =
                        world.screen_ray((p.x, p.y), (w as u32, h as u32), fov, near, far);
                    collider_drag_apply(d, ro, rd, ctrl, world);
                }
            }
            if resp.drag_stopped() {
                if let Some(d) = session.collider_drag.take() {
                    // Жест целиком — одна команда; клик без движения
                    // историю не засоряет (push_drag_edit сравнивает).
                    push_drag_edit(session, world, EntitySlot::Object(d.idx), d.before);
                }
            }
            // Тултип ручки — как подпись у гизмо; не драг, а ховер.
            if resp.hovered() && session.collider_drag.is_none() {
                resp.on_hover_text(format!(
                    "коллайдер: {} (Ctrl — шаг 0.1)",
                    hovered.label(collider)
                ));
            }
        });
}

/// Старт драга ручки: материализация размера (Some(derived) при первой
/// правке), снимок «до», захват точки на оси (относительные дельты).
fn collider_start_drag(
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    handle: ColliderHandle,
    form: ColliderForm,
    pointer: Option<egui::Pos2>,
    screen: (f32, f32),
) {
    // Копии полей (BodyParams — Copy): заём instances не держим через
    // мутацию ниже.
    let (id, params) = match world
        .instances
        .get(idx)
        .and_then(|o| o.physics.map(|p| (o.id, p)))
    {
        Some(v) => v,
        None => return,
    };
    let Some(before) = world.get_entity(EntitySlot::Object(idx)) else {
        return;
    };
    let axis = form.basis[handle.0];
    let (fov, near, far) = world.view_params();
    let hit0_axis = pointer
        .map(|p| {
            world.screen_ray(
                (p.x, p.y),
                (screen.0 as u32, screen.1 as u32),
                fov,
                near,
                far,
            )
        })
        .and_then(|(ro, rd)| axis_delta(ro, rd, form.center, axis))
        .unwrap_or(0.0);
    // Первая правка оверрайдом: None → текущий выведенный размер.
    if params.size.is_none() {
        let mut p = params;
        p.size = Some(form.size);
        world.instances[idx].physics = Some(p);
    }
    log::info!(
        "коллайдер: драг {} объекта #{id}",
        handle.label(params.collider)
    );
    session.collider_drag = Some(ColliderDrag {
        idx,
        handle,
        before,
        size0: form.size,
        center: form.center,
        basis: form.basis,
        hit0_axis,
    });
}

/// Кадр драга: смещение указателя вдоль оси ручки → новая компонента
/// size (флоор 1e-3, как клэмп ядра; Ctrl — шаг 0.1, как у масштаба).
fn collider_drag_apply(d: &mut ColliderDrag, ro: Vec3, rd: Vec3, ctrl: bool, world: &mut World) {
    let axis = d.basis[d.handle.0];
    let Some(hit) = axis_delta(ro, rd, d.center, axis) else {
        return;
    };
    let delta = snap(hit - d.hit0_axis, ctrl, GIZMO_SCALE_SNAP);
    let mut size = d.size0;
    size[d.handle.0] = (size[d.handle.0] + delta).max(1e-3);
    let Some(obj) = world.instances.get_mut(d.idx) else {
        return;
    };
    let Some(params) = obj.physics.as_mut() else {
        return;
    };
    if params.size != Some(size) {
        params.size = Some(size);
        world.touch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Форма выделенного тела: центр/базис/эффективный размер; без физики
    /// и у mesh — None.
    #[test]
    fn form_of_selected_body() {
        let mut world = World::new();
        // Спавн возвращает авторский id; индекс инстанса — длина до пуша.
        let idx = world.instances.len();
        world.spawn_gameplay_object(
            "Куб",
            "cube",
            trs(Vec3::new(1.0, 2.0, 3.0), Vec3::ZERO, Vec3::ONE),
            Some(graphon_physics::BodyParams::default()),
        );
        let (kind, form) = collider_form(&world, idx).expect("форма у тела с физикой");
        assert_eq!(kind, ColliderKind::Box);
        assert_eq!(form.center, Vec3::new(1.0, 2.0, 3.0));
        // Unit-масштаб: полуразмеры 0.5 по всем осям (выведенные).
        assert_eq!(form.size, [0.5, 0.5, 0.5]);
        assert!(form.basis[0].abs_diff_eq(Vec3::X, 1e-6));

        // Дефолтная сфера: каркас коллайдера совпадает с мешем радиуса 1.
        let sphere_idx = world.instances.len();
        let sphere_physics = graphon_physics::BodyParams {
            collider: ColliderKind::Sphere,
            ..Default::default()
        };
        world.spawn_gameplay_object("Сфера", "sphere", Mat4::IDENTITY, Some(sphere_physics));
        let (_, sphere_form) = collider_form(&world, sphere_idx).expect("форма сферы");
        let mesh_radius = graphon_render::mesh::sphere(8, 6)
            .vertices
            .iter()
            .map(|v| Vec3::from_slice(&v[..3]).length())
            .fold(0.0_f32, f32::max);
        assert!((sphere_form.size[0] - mesh_radius).abs() < 1e-6);

        // Без физики — нет формы.
        let bare = world.instances.len();
        world.spawn_gameplay_object("Пустой", "cube", Mat4::IDENTITY, None);
        assert!(collider_form(&world, bare).is_none());

        // Оверрайд масштаба не участвует: размер — из size.
        let mut sized = graphon_physics::BodyParams::default();
        sized.size = Some([0.7, 0.1, 2.0]);
        let idx2 = world.instances.len();
        world.spawn_gameplay_object(
            "Куб2",
            "cube",
            Mat4::from_scale(Vec3::new(4.0, 4.0, 4.0)),
            Some(sized),
        );
        let (_, form2) = collider_form(&world, idx2).expect("форма с size");
        assert_eq!(form2.size, [0.7, 0.1, 2.0], "оверрайд без масштаба");
        // Масштаб 4 без оверрайда — выведенные полуразмеры 2.0.
        let idx3 = world.instances.len();
        world.spawn_gameplay_object(
            "Куб3",
            "cube",
            Mat4::from_scale(Vec3::new(4.0, 4.0, 4.0)),
            Some(graphon_physics::BodyParams::default()),
        );
        let (_, form3) = collider_form(&world, idx3).expect("форма без size");
        assert_eq!(form3.size, [2.0, 2.0, 2.0], "выведенный размер с масштабом");
    }

    /// Проволочная форма: куб — 12 рёбер, сфера — 3 замкнутых кольца,
    /// капсула — 3 кольца и 4 образующие.
    #[test]
    fn polylines_cover_primitive_shapes() {
        let form = ColliderForm {
            center: Vec3::ZERO,
            basis: [Vec3::X, Vec3::Y, Vec3::Z],
            size: [1.0, 2.0, 3.0],
        };
        let box_lines = form_polylines(ColliderKind::Box, &form);
        assert_eq!(box_lines.len(), 12, "у куба 12 рёбер");
        for edge in &box_lines {
            assert_eq!(edge.len(), 2, "ребро — отрезок");
        }
        let sphere_lines = form_polylines(ColliderKind::Sphere, &form);
        assert_eq!(sphere_lines.len(), 3, "у сферы 3 кольца");
        for ring in &sphere_lines {
            assert_eq!(ring.len(), 33, "кольцо 32 сегмента + замыкание");
            for p in ring {
                assert!((p.length() - 1.0).abs() < 1e-4, "радиус кольца");
            }
        }
        let cap_lines = form_polylines(ColliderKind::Capsule, &form);
        assert_eq!(cap_lines.len(), 7, "капсула: 3 кольца + 4 образующие");
        // Образующие параллельны оси Y (индекс 1 — полувысота).
        for line in &cap_lines[4..] {
            let dir = (line[1] - line[0]).normalize();
            assert!(dir.abs_diff_eq(Vec3::Y, 1e-4), "образующая вдоль Y");
        }
        // Цилиндр: кольца на ±hh (радиус 1), образующие длиной 2·hh.
        let cyl_lines = form_polylines(ColliderKind::Cylinder, &form);
        assert_eq!(cyl_lines.len(), 6, "цилиндр: 2 кольца + 4 образующие");
        for ring_poly in &cyl_lines[..2] {
            for p in ring_poly {
                let r = (p.x * p.x + p.z * p.z).sqrt();
                assert!((r - 1.0).abs() < 1e-4, "радиус кольца цилиндра");
                assert!(p.y.abs() == 2.0, "кольцо на ±полувысоте");
            }
        }
        for line in &cyl_lines[2..] {
            let dir = (line[1] - line[0]).normalize();
            assert!(
                dir.abs_diff_eq(Vec3::Y, 1e-4),
                "образующая цилиндра вдоль Y"
            );
        }
        // Конус: базовое кольцо на −hh + 4 ребра к apex на +hh.
        let cone_lines = form_polylines(ColliderKind::Cone, &form);
        assert_eq!(cone_lines.len(), 5, "конус: кольцо + 4 ребра");
        for p in &cone_lines[0] {
            let r = (p.x * p.x + p.z * p.z).sqrt();
            assert!((r - 1.0).abs() < 1e-4 && p.y == -2.0, "базовое кольцо");
        }
        for line in &cone_lines[1..] {
            assert_eq!(line[1], Vec3::new(0.0, 2.0, 0.0), "ребро ведёт в apex");
        }
        // Hull/mesh — без каркаса и без ручек.
        assert!(form_polylines(ColliderKind::Hull, &form).is_empty());
        assert!(ColliderHandle::handles_for(ColliderKind::Hull).is_empty());
        assert!(ColliderHandle::handles_for(ColliderKind::Cylinder).len() == 2);
        assert_eq!(ColliderHandle(1).label(ColliderKind::Cone), "полувысота");
    }

    /// Хит-тест ручек: ближайшая в пределах порога, мимо — None.
    #[test]
    fn handle_hit_picks_nearest_in_threshold() {
        let screen = ColliderScreen {
            lines: Vec::new(),
            handles: vec![
                (ColliderHandle(0), egui::pos2(100.0, 100.0)),
                (ColliderHandle(1), egui::pos2(112.0, 100.0)),
            ],
        };
        assert_eq!(
            collider_hit(&screen, egui::pos2(102.0, 99.0)),
            Some(ColliderHandle(0))
        );
        assert_eq!(
            collider_hit(&screen, egui::pos2(108.0, 100.0)),
            Some(ColliderHandle(1)),
            "ближайшая из двух в пределах порога"
        );
        assert_eq!(collider_hit(&screen, egui::pos2(200.0, 100.0)), None);
    }

    /// Каркас меша для массового оверлея: дедуп рёбер (квадрат из двух
    /// треугольников — 5 уникальных рёбер, не 6), трансформ применён,
    /// масштаб запекается в вершины (тот же контракт, что у ядра).
    #[test]
    fn mesh_wire_dedups_edges_and_applies_transform() {
        let vert = |x: f32, y: f32, z: f32| {
            let mut v = [0.0f32; 16];
            v[0] = x;
            v[1] = y;
            v[2] = z;
            v
        };
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: vec![
                vert(0.0, 0.0, 0.0),
                vert(1.0, 0.0, 0.0),
                vert(1.0, 1.0, 0.0),
                vert(0.0, 1.0, 0.0),
            ],
            // Диагональ (0-2) общая у обоих треугольников.
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let lines = mesh_wire_polylines(&cpu, Mat4::from_translation(Vec3::new(10.0, 0.0, 0.0)));
        assert_eq!(
            lines.len(),
            5,
            "квадрат из 2 треугольников — 5 уникальных рёбер"
        );
        assert!(
            lines.iter().flatten().all(|p| (9.5..=11.0).contains(&p.x)),
            "трансформ сдвинул все точки: {lines:?}"
        );
        // Масштаб запекается в точки (как в ядре): при scale=2 самое длинное
        // ребро — диагональ квадрата 2·√2.
        let scaled = mesh_wire_polylines(&cpu, Mat4::from_scale(Vec3::new(2.0, 2.0, 2.0)));
        let longest = scaled
            .iter()
            .map(|l| (l[1] - l[0]).length())
            .fold(0.0f32, f32::max);
        assert!(
            (longest - 2.0 * std::f32::consts::SQRT_2).abs() < 1e-4,
            "масштаб в вершинах: {longest}"
        );
        // Битый индекс — рёбра с ним пропущены, паники нет.
        let mut bad = cpu.clone();
        bad.indices.extend_from_slice(&[0, 99, 1]);
        assert_eq!(mesh_wire_polylines(&bad, Mat4::IDENTITY).len(), 5);
    }

    /// Цвета массового оверлея: сенсор — жёлтый «призрак», виды тел — свои.
    #[test]
    fn colliders_color_by_kind_and_sensor() {
        let mut params = graphon_physics::BodyParams::default();
        params.kind = graphon_physics::BodyKind::Static;
        assert_eq!(colliders_color(&params).a(), 190, "статика — непрозрачная");
        params.kind = graphon_physics::BodyKind::Kinematic;
        assert_eq!(
            colliders_color(&params).a(),
            190,
            "кинематика — непрозрачная"
        );
        params.kind = graphon_physics::BodyKind::Dynamic;
        assert_eq!(
            colliders_color(&params),
            wire_color(),
            "динамика — тот же зелёный, что у оверлея выделенного"
        );
        params.sensor = true;
        assert!(
            colliders_color(&params).a() < 160,
            "сенсор — призрачнее обычных тел"
        );
    }
}

/// Selected deformable authoring controls, or all controls when the existing
/// Colliders overlay is enabled. No GPU readback or asset IO in the UI frame.
pub(crate) fn deformable_overlay_ui(ctx: &egui::Context, world: &World, session: &EditorSession) {
    if world.playing || world.deformable_scene.is_empty() {
        return;
    }
    let selected = session.anchor_id(world);
    if selected.is_none() && !session.show_colliders {
        return;
    }
    let Some(rect) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let ppp = ctx.pixels_per_point();
    let w = rect.width() * ppp;
    let h = rect.height() * ppp;
    if w <= 0.0 || h <= 0.0 {
        return;
    }
    let (fov, near, far) = world.view_params();
    let (_, view, proj) = world.camera(w / h, fov, near, far);
    let vp = proj * view;
    let mut painter = ctx.layer_painter(egui::LayerId::background());
    painter.set_clip_rect(rect);
    let transform = |id: u64| {
        world
            .instances
            .iter()
            .find(|o| o.id == id)
            .map(|o| o.instance.transform)
            .or_else(|| {
                world
                    .groups
                    .iter()
                    .find(|g| g.id == id)
                    .map(|g| g.transform)
            })
    };
    let draw = |lines: &[Vec<Vec3>], color: egui::Color32| {
        draw_world_polylines(
            &painter,
            lines,
            vp,
            w,
            h,
            ppp,
            egui::Stroke::new(1.5, color),
        );
    };
    let mark = |pos: Vec3, text: &str, color: egui::Color32| {
        if let Some(s) = to_screen(vp, w, h, pos) {
            let s = s / ppp;
            painter.circle_stroke(s, 5.0, egui::Stroke::new(1.5, color));
            painter.text(
                s + egui::vec2(8.0, -6.0),
                egui::Align2::LEFT_BOTTOM,
                text,
                egui::FontId::proportional(11.0),
                color,
            );
        }
    };
    let wind_color = egui::Color32::from_rgb(103, 201, 235);
    let sdf_color = egui::Color32::from_rgb(182, 140, 237);
    let pin_color = egui::Color32::from_rgb(255, 195, 82);
    for (&id, c) in &world.deformable_scene {
        let owner_selected = selected == Some(id);
        if !owner_selected
            && !session.show_colliders
            && !c
                .attachments
                .iter()
                .any(|a| selected == Some(a.target_entity))
        {
            continue;
        }
        let Some(model) = transform(id) else {
            continue;
        };
        let center = model.w_axis.truncate();
        if owner_selected || session.show_colliders {
            for wind in &c.wind_volumes {
                let form = ColliderForm {
                    center: Vec3::ZERO,
                    basis: [Vec3::X, Vec3::Y, Vec3::Z],
                    size: wind.half_extents,
                };
                let mut lines = form_polylines(ColliderKind::Box, &form);
                for line in &mut lines {
                    for p in line {
                        *p = model.transform_point3(*p);
                    }
                }
                let velocity = Vec3::from_array(wind.velocity);
                if velocity.length_squared() > 1.0e-8 {
                    let direction = velocity.normalize();
                    let tip = center + direction * velocity.length().min(4.0);
                    let helper = if direction.y.abs() < 0.9 {
                        Vec3::Y
                    } else {
                        Vec3::X
                    };
                    let side = direction.cross(helper).normalize_or_zero();
                    let tail = tip - direction * 0.2;
                    lines.push(vec![center, tip]);
                    lines.push(vec![tail + side * 0.1, tip, tail - side * 0.1]);
                }
                draw(&lines, wind_color);
                mark(center, "Wind Volume", wind_color);
            }
            for collider in &c.colliders {
                if !collider.enabled {
                    continue;
                }
                // The built-in analytic sphere has known local radius. Do not
                // fabricate a bounding shape for arbitrary external SDF data.
                if collider.sdf.uid == 0 && collider.sdf.path == "deformables/presets/sphere.gsdf" {
                    let mut lines = Vec::new();
                    for axis in [Vec3::X, Vec3::Y, Vec3::Z] {
                        lines.push(
                            ring_polyline(Vec3::ZERO, axis, 0.5)
                                .into_iter()
                                .map(|p| model.transform_point3(p))
                                .collect(),
                        );
                    }
                    draw(&lines, sdf_color);
                }
                mark(center, "SDF Collider", sdf_color);
            }
        }
        for a in &c.attachments {
            if !owner_selected && !session.show_colliders && selected != Some(a.target_entity) {
                continue;
            }
            if let Some(target) = transform(a.target_entity) {
                let point = target.transform_point3(Vec3::from_array(a.local_offset));
                draw(&[vec![center, point]], pin_color);
                mark(point, &format!("Pin {}", a.vertex), pin_color);
            }
        }
    }
}
