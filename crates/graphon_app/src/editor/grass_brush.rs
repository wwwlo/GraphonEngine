//! Режим «Расселение» (Э1+Э7): кисть расстановки травы и слоёв scatter-хоста.
//!
//! ЛКМ сажает экземпляры активной сцены по попаданию в разрешённую
//! геометрию. Выделение объекта не требуется: поверхность даёт только
//! позицию и нормаль, она не становится владельцем экземпляров.
//!
//! Механика кисти — по Unreal Foliage Tool: мазок ДОсчитывает до целевой
//! плотности (`шт/м² × площадь диска × краска кисти` минус уже стоящие в
//! круге точки), а не штампует пачку; кандидаты отсекаются фильтром
//! наклона (нормаль к +Y) и спейсингом (мин. дистанция в метрах);
//! стирание ПРОРЕЖИВАЕТ до доли «силы стирания», выбирая жертвы
//! детерминированным хэшем. Кандидаты даба — диск Фибоначчи в плоскости
//! касания, репроецируются на реальную геометрию лучом вдоль −нормали.
//!
//! Цель мазка — [`BrushTarget`]: легаси-поле травы (`grass:`) или слой
//! scatter-хоста (`scatter:`, Э7). Undo — одна команда [`Command`]
//! (`GrassStroke`/`ScatterStroke`) на жест, значения (не индексы):
//! снимки терпят перестановки списка точек.

use egui::Context;
use glam::Vec3;

use super::brush::brush_world_radius;
use super::*;
use crate::scene::{trim_zero3, GesGrassPoint};

/// Режим кисти расселения (Э1): посадка, вырывание, масштаб, притяжение.
/// Scale/Attraction (порт ObjectPainterWindow_v2) правят стоящие точки
/// слоя хоста — для легаси-поля травы недоступны (окно показывает подсказку).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GrassMode {
    /// Сажать инстансы в радиусе даба.
    Paint,
    /// Один экземпляр в точке клика, без мазка при движении.
    Single,
    /// Вырвать инстансы в радиусе даба.
    Erase,
    /// Умножить масштаб стоящих инстансов на множитель кисти.
    Scale,
    /// Прилипить стоящие инстансы к поверхности хоста под ними (XZ те же).
    Attract,
}

/// Настройки кисти расселения. Session-only. Числа типа (плотность,
/// спейсинг, наклон, масштаб, повороты, маска) — на слое, не здесь
/// (окно «Расселение»).
#[derive(Clone, Copy, Debug)]
pub struct GrassSettings {
    /// Радиус кисти в пикселях экрана (мир — через дистанцию попадания,
    /// как у вершинной кисти).
    pub radius_px: f32,
    /// Использовать фиксированный радиус в мировых метрах.
    pub radius_in_meters: bool,
    pub radius_m: f32,
    /// Режим: сажать / вырывать / масштаб / притяжение.
    pub mode: GrassMode,
    /// Плотность кисти 0..1 (UE Paint Density): доля целевой плотности
    /// типа, которую набирает мазок.
    pub paint: f32,
    /// Сила стирания 0..1 (UE Erase Density): доля точек в радиусе даба,
    /// которую выкидывает мазок; 1 — вычистить всё, 0 — ничего.
    pub erase: f32,
    /// Множитель масштаба режима Scale (порт scaleMultiplier): >1 —
    /// укрупнять, <1 — уменьшать.
    pub scale_mul: f32,
    /// Учитывать соседние слои при проверке расстояний.
    pub keep_apart_layers: bool,
    /// Прекращать посадку после достижения заданной плотности.
    pub stop_at_density: bool,
    /// Мягкость края кисти по вероятности размещения (0..1).
    pub soft_edge: f32,
    /// Применять текстуру шума также к вероятности размещения.
    pub mask_controls_density: bool,
    /// Seed для повторной заливки с другим распределением.
    pub fill_seed: u64,
    /// Настраиваемый максимум точек за одну заливку.
    pub fill_limit: usize,
    /// Фильтры поверхностей (UE Foliage «Фильтры»): какими классами
    /// объектов можно красить. Ближайший хит отфильтрованного класса —
    /// мазка нет (без проскока луча). Session-only.
    pub filter_static: bool,
    /// «Растительность»: объекты-хосты (grass/scatter) как поверхность.
    pub filter_foliage: bool,
    /// «Прозрачный»: объекты с прозрачным материалом как поверхность.
    pub filter_transparent: bool,
}

impl Default for GrassSettings {
    fn default() -> Self {
        Self {
            radius_px: 90.0,
            radius_in_meters: false,
            radius_m: 1.0,
            mode: GrassMode::Paint,
            paint: 1.0,
            erase: 1.0,
            scale_mul: 1.1,
            keep_apart_layers: false,
            stop_at_density: true,
            soft_edge: 0.0,
            mask_controls_density: false,
            fill_seed: 0,
            fill_limit: 12_000,
            filter_static: true,
            filter_foliage: true,
            filter_transparent: false,
        }
    }
}

/// Цели мазка (Э7): легаси-поле травы или слои scatter-хоста. Индексы
/// виртуального списка слоёв окна: [«Трава» если есть grass:] ++ слои хоста.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BrushTarget {
    Grass,
    Layer(usize),
}

/// Активные цели кисти для объекта idx: выделенные `session.scatter_selected`
/// проецируются на [grass?] ++ слои хоста (мультивыбор — красятся ВСЕ,
/// паритет UE Foliage); пусто/вне диапазона — fallback на индекс 0
/// (пресс создаст хост с типом «трава», если компонентов нет).
pub(crate) fn brush_targets(
    world: &World,
    session: &EditorSession,
    idx: usize,
) -> Vec<BrushTarget> {
    let Some(o) = world.scatter_carrier(idx) else {
        return vec![BrushTarget::Layer(0)];
    };
    let grass_slot = usize::from(o.grass.is_some());
    let host_layers = o.scatter.as_ref().map(|h| h.layers.len()).unwrap_or(0);
    let total = grass_slot + host_layers;
    if total == 0 {
        return vec![BrushTarget::Layer(0)];
    }
    let project = |i: usize| {
        if i < grass_slot {
            BrushTarget::Grass
        } else {
            BrushTarget::Layer(i - grass_slot)
        }
    };
    // BTreeSet: сортировка + дедуп бесплатно (окно держит инвариант сам,
    // здесь — страховка от ручных правок состояния).
    let picked: std::collections::BTreeSet<usize> = session
        .scatter_selected
        .iter()
        .copied()
        .filter(|&i| i < total)
        .collect();
    if picked.is_empty() {
        vec![project(0)]
    } else {
        picked.into_iter().map(project).collect()
    }
}

/// Класс поверхности для фильтров кисти (UE Foliage «Фильтры»): чем
/// является попавший объект как поверхность для посадки.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SurfaceKind {
    /// «Статичные сетки»: обычная геометрия.
    Static,
    /// «Растительность»: объект-хост (легаси-поле или scatter-хост).
    Foliage,
    /// «Прозрачный»: прозрачный материал (флаг инстанса, как в extract).
    Transparent,
}

/// Класс поверхности объекта `index` для фильтров кисти: хост расселения
/// → «Растительность», прозрачный инстанс → «Прозрачный», иначе статика.
pub(crate) fn surface_kind(world: &World, index: usize) -> SurfaceKind {
    let Some(o) = world.instances.get(index) else {
        return SurfaceKind::Static;
    };
    if o.grass.is_some() || o.scatter.is_some() {
        return SurfaceKind::Foliage;
    }
    if o.instance.transparent {
        return SurfaceKind::Transparent;
    }
    SurfaceKind::Static
}

/// Проходит ли поверхность класса `kind` фильтры кисти.
pub(crate) fn surface_allowed(settings: &GrassSettings, kind: SurfaceKind) -> bool {
    match kind {
        SurfaceKind::Static => settings.filter_static,
        SurfaceKind::Foliage => settings.filter_foliage,
        SurfaceKind::Transparent => settings.filter_transparent,
    }
}

/// Числа типа активной цели: для легаси-травы — дефолтный «встроенная
/// трава»; для слоя — его тип (нет типа — тоже дефолт).
fn target_type(world: &World, idx: usize, target: BrushTarget) -> crate::world::ScatterType {
    match target {
        BrushTarget::Grass => crate::world::default_grass_type(),
        BrushTarget::Layer(k) => world
            .scatter_carrier(idx)
            .and_then(|o| o.scatter.as_ref())
            .and_then(|h| {
                h.layers
                    .get(k)
                    .and_then(|l| h.types.get(l.type_index))
                    .cloned()
            })
            .unwrap_or_default(),
    }
}

/// Срез точек активной цели (только чтение: спейсинг/подсчёт в круге).
fn target_points(world: &World, idx: usize, target: BrushTarget) -> &[GesGrassPoint] {
    let Some(o) = world.scatter_carrier(idx) else {
        return &[];
    };
    match target {
        BrushTarget::Grass => o.grass.as_ref().map(|g| g.points.as_slice()).unwrap_or(&[]),
        BrushTarget::Layer(k) => o
            .scatter
            .as_ref()
            .and_then(|h| h.layers.get(k))
            .map(|l| l.points.as_slice())
            .unwrap_or(&[]),
    }
}

/// Взвешенная палитра 1..N вариантов: невалидные/отрицательные веса
/// игнорируются, пустой массив означает равные доли (совместимость сцен).
/// Если все веса нулевые, размещение блокируется.
fn weighted_scatter_variant(ty: &crate::world::ScatterType, unit: f32) -> Option<u16> {
    let count = ty.variants.len();
    if count == 0 {
        return None;
    }
    let weight = |i: usize| {
        let w = ty.variant_weights.get(i).copied().unwrap_or(1.0);
        if w.is_finite() {
            w.max(0.0)
        } else {
            0.0
        }
    };
    let total: f32 = (0..count).map(weight).sum();
    if total <= 0.0 {
        return None;
    }
    let sample = unit.clamp(0.0, 0.999_999_94) * total;
    let mut cumulative = 0.0;
    for i in 0..count {
        cumulative += weight(i);
        if sample < cumulative {
            return Some(i.min(u16::MAX as usize) as u16);
        }
    }
    (0..count)
        .rev()
        .find(|&i| weight(i) > 0.0)
        .map(|i| i.min(u16::MAX as usize) as u16)
}

/// Spatial hash с cell >= max spacing: локальная проверка только 27 ячеек.
struct ScatterSpacingGrid {
    inv_cell: f32,
    cells: std::collections::HashMap<(i32, i32, i32), Vec<(Vec3, f32)>>,
}

impl ScatterSpacingGrid {
    fn new(max_spacing: f32) -> Self {
        Self {
            inv_cell: 1.0 / max_spacing.max(0.02),
            cells: std::collections::HashMap::new(),
        }
    }

    fn key(&self, p: Vec3) -> (i32, i32, i32) {
        let q = p * self.inv_cell;
        (q.x.floor() as i32, q.y.floor() as i32, q.z.floor() as i32)
    }

    fn insert(&mut self, p: Vec3, spacing: f32) {
        let key = self.key(p);
        self.cells
            .entry(key)
            .or_default()
            .push((p, spacing.max(0.02)));
    }

    fn conflicts(&self, p: Vec3, spacing: f32) -> bool {
        let (x, y, z) = self.key(p);
        for dx in -1..=1 {
            for dy in -1..=1 {
                for dz in -1..=1 {
                    if let Some(points) = self.cells.get(&(x + dx, y + dy, z + dz)) {
                        if points
                            .iter()
                            .any(|(q, other)| p.distance_squared(*q) < spacing.max(*other).powi(2))
                        {
                            return true;
                        }
                    }
                }
            }
        }
        false
    }
}

/// Индекс текущего слоя и опционально других слоёв того же хоста.
/// include_target=false при Fill: старые точки целевого слоя заменяются.
fn scatter_spacing_grid(
    world: &World,
    idx: usize,
    target: BrushTarget,
    cross_layer: bool,
    include_target: bool,
) -> ScatterSpacingGrid {
    let spacing = target_type(world, idx, target).spacing.max(0.02);
    let Some(o) = world.scatter_carrier(idx) else {
        return ScatterSpacingGrid::new(spacing);
    };
    let mut sources: Vec<(&[GesGrassPoint], f32, BrushTarget)> = Vec::new();
    if let Some(grass) = &o.grass {
        if (target == BrushTarget::Grass && include_target)
            || (cross_layer && target != BrushTarget::Grass)
        {
            sources.push((
                &grass.points,
                crate::world::default_grass_type().spacing.max(0.02),
                BrushTarget::Grass,
            ));
        }
    }
    if let Some(host) = &o.scatter {
        for (i, layer) in host.layers.iter().enumerate() {
            if (target == BrushTarget::Layer(i) && include_target)
                || (cross_layer && target != BrushTarget::Layer(i))
            {
                let s = host
                    .types
                    .get(layer.type_index)
                    .map(|t| t.spacing)
                    .unwrap_or(spacing)
                    .max(0.02);
                sources.push((&layer.points, s, BrushTarget::Layer(i)));
            }
        }
    }
    let cell = sources.iter().fold(spacing, |max, (_, s, _)| max.max(*s));
    let mut grid = ScatterSpacingGrid::new(cell);
    for (points, s, target) in sources {
        let basis = PaintFrame::new(o.instance.transform, target).points;
        for p in points {
            grid.insert(basis.transform_point3(Vec3::from_array(p.pos)), s);
        }
    }
    grid
}

/// Посадка точки в цель: компонент (поле/хост/слой) создаётся на месте.
fn push_point(world: &mut World, idx: usize, target: BrushTarget, p: GesGrassPoint) {
    let o = world.scatter_carrier_mut(idx).expect("live scatter field");
    match target {
        BrushTarget::Grass => {
            o.grass.get_or_insert_with(Default::default).points.push(p);
        }
        BrushTarget::Layer(k) => {
            let host = o.scatter.get_or_insert_with(Default::default);
            if host.layers.len() <= k {
                host.layers.resize_with(k + 1, Default::default);
            }
            host.layers[k].points.push(p);
        }
    }
}

/// Детерминированный приоритет жертвы стирания: хэш координат точки —
/// у одного и того же даба один и тот же исход (без зависимости rand).
fn point_hash(p: &GesGrassPoint) -> u64 {
    let mix = crate::scene::splitmix64;
    let mut h = 0x9E37_79B9_7F4A_7C15;
    for f in p.pos.iter().chain(p.normal.iter()) {
        h = mix(h ^ (*f as u64).wrapping_mul(0x2545_F491_4F6C_DD1D));
    }
    mix(h)
}

/// Активный мазок рассеивания: от ЛКМ-пресса до отпускания. Цель и
/// режим зафиксированы прессом — переключение выделения mid-stroke мазок
/// не меняет.
pub struct GrassDrag {
    /// Жест: undo сливает мазки одного жеста в одну команду.
    pub gesture: u64,
    /// Ключ поля активной сцены, независимый от индексов геометрии.
    pub field_index: usize,
    pub surface_index: usize,
    /// Цель мазка: легаси-поле травы или слой scatter-хоста (Э7).
    pub target: BrushTarget,
    /// Компонент цели создан этим жестом (до пресса его не было): пустой
    /// жест откатывает создание, undo снимает компонент целиком.
    pub created_component: bool,
    /// Накопленные точки жеста: при Paint — посаженные, при Erase —
    /// вырванные (для undo/redo значениями).
    pub points: Vec<GesGrassPoint>,
    /// Правки стоящих точек жестом Scale/Attraction: (индекс в слое,
    /// исходная точка, текущая точка). Индекс стабилен — жесты Scale/
    /// Attraction не вставляют/не удаляют точки; значения — для undo
    /// [`Command::ScatterModify`] значениями (терпит перестановки).
    pub mods: Vec<(usize, GesGrassPoint, GesGrassPoint)>,
    /// Последнее мировое попадание: отрезок между ним и новым разбивается
    /// на дабы с шагом полрадиуса — мазок не рвётся при быстрой мыши.
    pub last_hit: Option<Vec3>,
    /// Мировая нормаль последнего попадания: плоскость кандидатов даба.
    pub last_normal: Vec3,
}

/// Кандидаты даба на плоскости касания: диск Фибоначчи (золотой угол) —
/// равномерное покрытие без RNG; порядок детерминирован.
const GOLDEN_ANGLE: f32 = 2.399_963_2;

/// The editable coordinates of a field are not necessarily the ground object's
/// coordinates. In particular old mesh layers retained a rotation pivot in
/// their render formula (world::extract::scatter_point_model). Invert that
/// exact mapping when painting new points into migrated layers. New fields
/// have an identity basis and use world coordinates directly.
#[derive(Clone, Copy)]
struct PaintFrame {
    points: glam::Mat4,
    to_local: glam::Mat4,
    normals_to_local: glam::Mat4,
}
impl PaintFrame {
    fn new(basis: glam::Mat4, target: BrushTarget) -> Self {
        if matches!(target, BrushTarget::Grass) {
            let inv = basis.inverse();
            return Self {
                points: basis,
                to_local: inv,
                normals_to_local: inv,
            };
        }
        let (pivot, rot, _) = basis.to_scale_rotation_translation();
        let rotation = glam::Mat4::from_quat(rot);
        let points = glam::Mat4::from_translation(pivot)
            * rotation
            * glam::Mat4::from_translation(-pivot)
            * basis;
        Self {
            points,
            to_local: points.inverse(),
            normals_to_local: rotation.transpose(),
        }
    }
    fn of(world: &World, drag: &GrassDrag) -> Self {
        Self::new(
            world
                .scatter_carrier(drag.field_index)
                .expect("live scatter field")
                .instance
                .transform,
            drag.target,
        )
    }
    fn localize(self, world: Vec3, normal: Vec3, scale: f32, variant: u16) -> GesGrassPoint {
        let n = self
            .normals_to_local
            .transform_vector3(normal)
            .try_normalize()
            .unwrap_or(Vec3::Y);
        GesGrassPoint {
            pos: trim_zero3(self.to_local.transform_point3(world).to_array()),
            normal: trim_zero3(n.to_array()),
            scale,
            variant,
        }
    }
}

/// Один даб посадки (Э1+Э7, механика UE Foliage Tool + порт
/// ObjectPainterWindow_v2): недобор до целевой плотности закрывается
/// кандидатами диска Фибоначчи в плоскости касания; кандидаты репроецируются
/// на реальную геометрию лучом вдоль −нормали, отсекаются наклоном (min/max,
/// порт minPaintAngle/maxPaintAngle), спейсингом (метры) и маской шума.
/// Масштаб запекается в точку: базовый рандом диапазона типа × радиальный
/// фоллофф кисти (lerp center→edge по (d/R)^exp, порт brushScale*) ±
/// rand_scale_offset (хэш кандидата, не RNG) × множитель маски шума.
/// Вариант меша выбирается хэшем кандидата (мультимеш-слой).
fn paint_dab(
    world: &mut World,
    drag: &mut GrassDrag,
    settings: GrassSettings,
    center: Vec3,
    noise: Option<&crate::scatter_noise::NoiseMask>,
) {
    let radius = dab_radius(world, settings, center);
    let ty = target_type(world, drag.field_index, drag.target);
    let frame = PaintFrame::of(world, drag);
    let field = frame.points;
    let n = drag.last_normal.normalize_or_zero();
    let n = if n.length_squared() > 1e-8 {
        n
    } else {
        Vec3::Y
    };
    let tangent = n.any_orthonormal_vector();
    let bitangent = n.cross(tangent);
    let spacing = ty.spacing.max(0.02);
    let target_f = std::f32::consts::PI
        * radius
        * radius
        * ty.density.max(0.0)
        * settings.paint.clamp(0.0, 1.0);
    // Уже посаженные при этом жесте точки содержатся в target_points,
    // поэтому отдельно drag.points здесь считать нельзя.
    let existing = target_points(world, drag.field_index, drag.target)
        .iter()
        .filter(|q| {
            field
                .transform_point3(Vec3::from_array(q.pos))
                .distance_squared(center)
                < radius * radius
        })
        .count();
    let budget = target_f.round() as usize;
    let deficit = if settings.stop_at_density {
        budget.saturating_sub(existing)
    } else {
        budget
    };
    if deficit == 0 {
        return;
    }
    let mut grid = scatter_spacing_grid(
        world,
        drag.field_index,
        drag.target,
        settings.keep_apart_layers,
        true,
    );
    let count =
        ((std::f32::consts::PI * radius * radius / (spacing * spacing)).ceil() as usize).max(1);
    let mut added = 0usize;
    for k in 0..count {
        if added >= deficit {
            break;
        }
        let frac = (k as f32 + 0.5) / count as f32;
        let r = radius * frac.sqrt();
        // При выключенной остановке плотности следующий жест поворачивает
        // кандидатов и может досеять свободные промежутки.
        let phase = if settings.stop_at_density {
            0.0
        } else {
            (drag.gesture as f32 * GOLDEN_ANGLE).rem_euclid(std::f32::consts::TAU)
        };
        let a = k as f32 * GOLDEN_ANGLE + phase;
        let off = tangent * (r * a.cos()) + bitangent * (r * a.sin());
        let probe_origin = center + off + n * radius.max(0.25);
        let Some((hit, hit_n)) = world.pick_surface(probe_origin, -n) else {
            continue;
        };
        if hit.distance(center + off) > radius * 2.0 {
            continue;
        }
        let hit_n = hit_n.normalize_or_zero();
        let slope_deg = hit_n.dot(Vec3::Y).clamp(-1.0, 1.0).acos().to_degrees();
        if slope_deg > ty.slope_max_deg || slope_deg < ty.slope_min_deg {
            continue;
        }
        if grid.conflicts(hit, spacing) {
            continue;
        }
        let kh = crate::scene::splitmix64(drag.gesture ^ (k as u64).wrapping_mul(0x9E37_79B9));
        let d_frac = (r / radius).clamp(0.0, 1.0);
        let edge = (1.0 - d_frac * d_frac).clamp(0.0, 1.0);
        let smooth_edge = edge * edge * (3.0 - 2.0 * edge);
        let acceptance = 1.0 - settings.soft_edge.clamp(0.0, 1.0) * (1.0 - smooth_edge);
        let random01 = ((kh >> 48) & 0xFFFF) as f32 / 65535.0;
        if random01 > acceptance {
            continue;
        }
        let mask_factor = noise
            .map(|m| m.factor(hit, hit_n, ty.noise_min, ty.noise_max, ty.noise_tile))
            .unwrap_or(1.0);
        if settings.mask_controls_density && random01 > mask_factor.clamp(0.0, 1.0) {
            continue;
        }
        let t = d_frac.powf(ty.brush_scale_exp.max(1e-3));
        let mut scale = ty.brush_center_scale + (ty.brush_edge_scale - ty.brush_center_scale) * t;
        if ty.rand_scale_offset > 0.0 {
            let j01 = (kh & 0xFF) as f32 / 255.0;
            scale += (j01 * 2.0 - 1.0) * ty.rand_scale_offset;
        }
        scale *= mask_factor;
        let b01 = ((kh >> 8) & 0xFF) as f32 / 255.0;
        scale *= ty.scale_min + (ty.scale_max - ty.scale_min) * b01;
        let Some(variant) =
            weighted_scatter_variant(&ty, ((kh >> 16) & 0xFF_FFFF) as f32 / 16_777_216.0)
        else {
            continue;
        };
        let p = frame.localize(hit, hit_n, scale.max(0.05), variant);
        push_point(world, drag.field_index, drag.target, p);
        drag.points.push(p);
        grid.insert(hit, spacing);
        added += 1;
    }
}

/// Режим Single размещает один экземпляр по клику в центре курсора.
fn single_dab(
    world: &mut World,
    drag: &mut GrassDrag,
    settings: GrassSettings,
    center: Vec3,
    noise: Option<&crate::scatter_noise::NoiseMask>,
) {
    let ty = target_type(world, drag.field_index, drag.target);
    let n = drag.last_normal.normalize_or_zero();
    if n.length_squared() < 1e-8 {
        return;
    }
    let slope_deg = n.dot(Vec3::Y).clamp(-1.0, 1.0).acos().to_degrees();
    if !(ty.slope_min_deg..=ty.slope_max_deg).contains(&slope_deg) {
        return;
    }
    let spacing = ty.spacing.max(0.02);
    if scatter_spacing_grid(
        world,
        drag.field_index,
        drag.target,
        settings.keep_apart_layers,
        true,
    )
    .conflicts(center, spacing)
    {
        return;
    }
    let kh = crate::scene::splitmix64(
        drag.gesture ^ center.x.to_bits() as u64 ^ ((center.z.to_bits() as u64) << 32),
    );
    let factor = noise
        .map(|m| m.factor(center, n, ty.noise_min, ty.noise_max, ty.noise_tile))
        .unwrap_or(1.0);
    if settings.mask_controls_density && ((kh >> 48) as f32 / 65535.0) > factor.clamp(0.0, 1.0) {
        return;
    }
    let u = (kh & 0xFFFF) as f32 / 65535.0;
    let scale = ((ty.scale_min + (ty.scale_max - ty.scale_min) * u) * factor).max(0.05);
    let Some(variant) =
        weighted_scatter_variant(&ty, ((kh >> 16) & 0xFF_FFFF) as f32 / 16_777_216.0)
    else {
        return;
    };
    let p = PaintFrame::of(world, drag).localize(center, n, scale, variant);
    push_point(world, drag.field_index, drag.target, p);
    drag.points.push(p);
}

/// Потолок/пол масштаба инстанса (порт MAX/MIN_OBJECT_SCALE референса):
/// кламп режима Scale; нижняя граница же держит «0 = легаси-хэш» пригодным
/// как маркер запечённого масштаба.
pub(crate) const SCALE_MIN: f32 = 0.05;
pub(crate) const SCALE_MAX: f32 = 10.0;

/// Один даб вырывания (Э1+Э7, механика UE Erase Density): прореживание —
/// выкидывается доля «силы стирания» из точек в радиусе даба, жертвы
/// выбираются детерминированным хэшем координат.
fn erase_dab(world: &mut World, drag: &mut GrassDrag, settings: GrassSettings, center: Vec3) {
    let radius = dab_radius(world, settings, center);
    let field = PaintFrame::of(world, drag).points;
    let r2 = radius * radius;
    // Индексы точек цели в радиусе даба (мировая дистанция).
    let in_brush: Vec<usize> = target_points(world, drag.field_index, drag.target)
        .iter()
        .enumerate()
        .filter(|(_, q)| {
            field
                .transform_point3(Vec3::from_array(q.pos))
                .distance_squared(center)
                < r2
        })
        .map(|(i, _)| i)
        .collect();
    if in_brush.is_empty() {
        return;
    }
    // Выжившие — первые после сортировки по убыванию хэша; жертвы — хвост.
    let survivors =
        ((in_brush.len() as f32) * (1.0 - settings.erase.clamp(0.0, 1.0))).round() as usize;
    let mut order: Vec<(u64, usize)> = in_brush
        .iter()
        .map(|&i| {
            (
                point_hash(&target_points(world, drag.field_index, drag.target)[i]),
                i,
            )
        })
        .collect();
    order.sort_by_key(|(h, _)| std::cmp::Reverse(*h));
    let victims: std::collections::HashSet<usize> = order[survivors.min(order.len())..]
        .iter()
        .map(|&(_, i)| i)
        .collect();
    if victims.is_empty() {
        return;
    }
    let mut removed = Vec::with_capacity(victims.len());
    {
        let pts: &mut Vec<GesGrassPoint> = match drag.target {
            BrushTarget::Grass => {
                let Some(g) = world
                    .scatter_carrier_mut(drag.field_index)
                    .expect("live scatter field")
                    .grass
                    .as_mut()
                else {
                    return;
                };
                &mut g.points
            }
            BrushTarget::Layer(k) => {
                let Some(l) = world
                    .scatter_carrier_mut(drag.field_index)
                    .expect("live scatter field")
                    .scatter
                    .as_mut()
                    .and_then(|h| h.layers.get_mut(k))
                else {
                    return;
                };
                &mut l.points
            }
        };
        let mut i = 0usize;
        pts.retain(|p| {
            let victim = victims.contains(&i);
            i += 1;
            if victim {
                removed.push(*p);
                false
            } else {
                true
            }
        });
    }
    drag.points.extend(removed);
}

/// Запись правки точки в журнал жеста (Scale/Attraction): у точки с таким
/// ИНДЕКСОМ обновляется «текущая» запись, исходная сохраняется первой.
/// Индекс стабилен — жесты Scale/Attract не меняют длину слоя.
fn record_mod(drag: &mut GrassDrag, index: usize, orig: GesGrassPoint, current: GesGrassPoint) {
    if let Some(e) = drag.mods.iter_mut().find(|(i, _, _)| *i == index) {
        e.2 = current;
    } else {
        drag.mods.push((index, orig, current));
    }
}

/// Базовый масштаб точки: запечённый или легаси-хэш диапазона типа
/// (тот же хэш, что в extract — [`crate::world::extract`] — правки Scale
/// видят ту же опору, что рендер).
fn point_base_scale(
    object_id: u64,
    layer: usize,
    index: usize,
    p: &GesGrassPoint,
    ty: &crate::world::ScatterType,
) -> f32 {
    if p.scale > 0.0 {
        return p.scale;
    }
    let h = crate::scene::splitmix64(
        object_id ^ crate::scene::splitmix64(((layer as u64) << 32) ^ (index as u64)),
    );
    let frac = (h & 0xFF) as f32 / 255.0;
    ty.scale_min + (ty.scale_max - ty.scale_min) * frac
}

/// Один даб режима Scale (порт HandleScaling референса): инстансы в
/// 3D-радиусе кисти умножают масштаб на множитель, кламп [SCALE_MIN, MAX].
/// Только слои хоста (легаси-поле не зовётся — пресс режет раньше).
fn scale_dab(world: &mut World, drag: &mut GrassDrag, settings: GrassSettings, center: Vec3) {
    let BrushTarget::Layer(layer) = drag.target else {
        return;
    };
    let radius = dab_radius(world, settings, center);
    let r2 = radius * radius;
    let mult = settings.scale_mul.clamp(0.05, 20.0);
    let ty = target_type(world, drag.field_index, drag.target);
    let object_id = world.scatter_seed(drag.field_index);
    let field = PaintFrame::of(world, drag).points;
    let Some(host) = world
        .scatter_carrier_mut(drag.field_index)
        .expect("live scatter field")
        .scatter
        .as_mut()
    else {
        return;
    };
    let Some(points) = host.layers.get_mut(layer).map(|l| &mut l.points) else {
        return;
    };
    for (i, p) in points.iter_mut().enumerate() {
        let w = field.transform_point3(Vec3::from_array(p.pos));
        if w.distance_squared(center) >= r2 {
            continue;
        }
        let base = point_base_scale(object_id, layer, i, p, &ty);
        let orig = *p;
        p.scale = (base * mult).clamp(SCALE_MIN, SCALE_MAX);
        record_mod(drag, i, orig, *p);
    }
}

/// Дальность вертикального зонда притяжения, м (порт MAX_RAYCAST_DISTANCE).
const ATTRACT_REACH: f32 = 20.0;

/// Один даб режима Attraction (порт HandlePrimitivization референса):
/// инстансы в XZ-радиусе кисти прилипают к поверхности хоста под ними —
/// луч вниз от точки выше объекта, ближайший хит ≤ pos.y принимает её
/// (иначе ближайший выше — «выкапывание» зависшего). XZ сохраняются.
fn attract_dab(world: &mut World, drag: &mut GrassDrag, settings: GrassSettings, center: Vec3) {
    let BrushTarget::Layer(layer) = drag.target else {
        return;
    };
    let radius = dab_radius(world, settings, center);
    let r2 = radius * radius;
    let frame = PaintFrame::of(world, drag);
    let field = frame.points;
    // Фаза 1 (мир неизменен): зонд по хосту и сбор правок. Зонд бьёт
    // строго по инстансу хоста — чужие объекты над ним не мешают.
    let mut edits: Vec<(usize, GesGrassPoint)> = Vec::new();
    {
        let Some(points) = world
            .scatter_carrier(drag.field_index)
            .expect("live scatter field")
            .scatter
            .as_ref()
            .and_then(|h| h.layers.get(layer))
            .map(|l| &l.points)
        else {
            return;
        };
        for (i, p) in points.iter().enumerate() {
            let w = field.transform_point3(Vec3::from_array(p.pos));
            let dx = w.x - center.x;
            let dz = w.z - center.z;
            if dx * dx + dz * dz >= r2 {
                continue;
            }
            let probe_origin = w + Vec3::Y * ATTRACT_REACH;
            let Some((t, hit_n)) = world.pick_on_object(probe_origin, -Vec3::Y, drag.surface_index)
            else {
                continue;
            };
            let hit_y = probe_origin.y - t;
            // Хит в пределах досягаемости по вертикали (промах — пропуск).
            if (hit_y - w.y).abs() > ATTRACT_REACH {
                continue;
            }
            let new_world = Vec3::new(w.x, hit_y, w.z);
            let current = frame.localize(new_world, hit_n, p.scale, p.variant);
            edits.push((i, current));
        }
    }
    if edits.is_empty() {
        return;
    }
    // Фаза 2: применение правок к слою.
    let Some(points) = world
        .scatter_carrier_mut(drag.field_index)
        .expect("live scatter field")
        .scatter
        .as_mut()
        .and_then(|h| h.layers.get_mut(layer))
        .map(|l| &mut l.points)
    else {
        return;
    };
    for (i, current) in edits {
        let orig = points[i];
        points[i] = current;
        record_mod(drag, i, orig, current);
    }
}

/// Даб по режиму кисти: посадка/стирание работают с любой целью,
/// Scale/Attraction — только со слоями хоста (пресс режет раньше).
fn dab(
    world: &mut World,
    drag: &mut GrassDrag,
    settings: GrassSettings,
    center: Vec3,
    noise: Option<&crate::scatter_noise::NoiseMask>,
) {
    match settings.mode {
        GrassMode::Paint => paint_dab(world, drag, settings, center, noise),
        GrassMode::Single => single_dab(world, drag, settings, center, noise),
        GrassMode::Erase => erase_dab(world, drag, settings, center),
        GrassMode::Scale => scale_dab(world, drag, settings, center),
        GrassMode::Attract => attract_dab(world, drag, settings, center),
    }
}

/// Заменяет точки слоя сцены по поверхности выделенного меша. Выбор
/// треугольников учитывает мировую площадь, спейсинг и фильтр наклона.
/// Повтор с тем же seed даёт те же точки без новой undo-команды.
pub(crate) fn fill_layer(
    session: &mut EditorSession,
    world: &mut World,
    idx: usize,
    layer: usize,
) -> bool {
    let ty = target_type(world, idx, BrushTarget::Layer(layer));
    let noise = session.scatter_noise(world, idx, BrushTarget::Layer(layer));
    let Some(o) = world.scatter_carrier(idx) else {
        return false;
    };
    let object_id = world.scatter_seed(idx);
    let Some(surface) = session
        .selected
        .and_then(|i| world.instances.get(i))
        .or_else(|| world.instances.get(idx))
    else {
        return false;
    };
    let field = surface.instance.transform;
    let frame = PaintFrame::new(o.instance.transform, BrushTarget::Layer(layer));
    let mesh_id = surface.instance.mesh;
    let before = o
        .scatter
        .as_ref()
        .and_then(|h| h.layers.get(layer))
        .map(|l| l.points.clone())
        .unwrap_or_default();
    let asset = world.meshes.asset(mesh_id);
    let pos = |v: &[f32; 16]| Vec3::new(v[0], v[1], v[2]);
    // Распределение по мировой площади: масштаб хоста не должен менять
    // фактическую плотность в экземплярах/м².
    let mut cum = Vec::with_capacity(asset.cpu.indices.len() / 3 + 1);
    cum.push(0.0f32);
    for tri in asset.cpu.indices.chunks_exact(3) {
        let a = field.transform_point3(pos(&asset.cpu.vertices[tri[0] as usize]));
        let b = field.transform_point3(pos(&asset.cpu.vertices[tri[1] as usize]));
        let c = field.transform_point3(pos(&asset.cpu.vertices[tri[2] as usize]));
        cum.push(cum.last().copied().unwrap_or(0.0) + (b - a).cross(c - a).length() * 0.5);
    }
    let total_area = cum.last().copied().unwrap_or(0.0);
    if total_area <= 0.0 || !total_area.is_finite() {
        return false;
    }
    let want = (total_area * ty.density.max(0.0)).round() as usize;
    let count = want.min(session.grass.fill_limit);
    if count == 0 {
        return false;
    }
    let mut grid = scatter_spacing_grid(
        world,
        idx,
        BrushTarget::Layer(layer),
        session.grass.keep_apart_layers,
        false,
    );
    let spacing = ty.spacing.max(0.02);
    let mut state = crate::scene::splitmix64(
        object_id ^ ((layer as u64) << 32) ^ session.grass.fill_seed ^ 0x5CA7_7E12,
    );
    let mut f01 = || {
        state = crate::scene::splitmix64(state);
        (state >> 40) as f32 * (1.0 / 16_777_216.0)
    };
    let mut accepted: Vec<GesGrassPoint> = Vec::with_capacity(count);
    for _ in 0..count.saturating_mul(4) {
        if accepted.len() >= count {
            break;
        }
        let r = f01() * total_area;
        let ti = cum
            .partition_point(|&area| area < r)
            .max(1)
            .min(cum.len() - 1);
        let tri = &asset.cpu.indices[(ti - 1) * 3..ti * 3];
        let a = pos(&asset.cpu.vertices[tri[0] as usize]);
        let b = pos(&asset.cpu.vertices[tri[1] as usize]);
        let c = pos(&asset.cpu.vertices[tri[2] as usize]);
        let local_normal = (b - a).cross(c - a).normalize_or_zero();
        if local_normal.length_squared() < 1e-8 {
            continue;
        }
        let wa = field.transform_point3(a);
        let wb = field.transform_point3(b);
        let wc = field.transform_point3(c);
        let world_normal = (wb - wa).cross(wc - wa).normalize_or_zero();
        let slope = world_normal
            .dot(Vec3::Y)
            .clamp(-1.0, 1.0)
            .acos()
            .to_degrees();
        if slope < ty.slope_min_deg || slope > ty.slope_max_deg {
            continue;
        }
        let mut u = f01();
        let mut v = f01();
        if u + v > 1.0 {
            u = 1.0 - u;
            v = 1.0 - v;
        }
        let p = a * (1.0 - u - v) + b * u + c * v;
        let hit = field.transform_point3(p);
        if grid.conflicts(hit, spacing) {
            continue;
        }
        let factor = noise
            .as_deref()
            .map(|m| m.factor(hit, world_normal, ty.noise_min, ty.noise_max, ty.noise_tile))
            .unwrap_or(1.0);
        if session.grass.mask_controls_density && f01() > factor.clamp(0.0, 1.0) {
            continue;
        }
        let mut scale = ty.scale_min + (ty.scale_max - ty.scale_min) * f01();
        if ty.rand_scale_offset > 0.0 {
            scale += (f01() * 2.0 - 1.0) * ty.rand_scale_offset;
        }
        scale = (scale * factor).max(0.05);
        let Some(variant) = weighted_scatter_variant(&ty, f01()) else {
            continue;
        };
        accepted.push(frame.localize(hit, world_normal, scale, variant));
        grid.insert(hit, spacing);
    }
    if accepted == before {
        return true; // Детерминированный повтор без лишней Undo-команды.
    }
    let after = accepted.clone();
    if let Some(target) = world
        .scatter_carrier_mut(idx)
        .expect("live scatter field")
        .scatter
        .as_mut()
        .and_then(|h| h.layers.get_mut(layer))
    {
        target.points = accepted;
    } else {
        return false;
    }
    session.push_scatter_fill(idx, layer, before, after);
    session.stage_first_scatter_paint(world);
    world.touch();
    true
}

/// Мировой радиус кисти рассеивания: как у вершинной кисти — константа
/// на экране, миру растёт с дистанцией попадания.
fn dab_radius(world: &World, settings: GrassSettings, center: Vec3) -> f32 {
    if settings.radius_in_meters {
        return settings.radius_m.max(0.02);
    }
    let (fov, _, _) = world.view_params();
    brush_world_radius(
        settings.radius_px,
        world.camera_position().distance(center),
        fov,
        VIEWPORT_H,
    )
}

/// Высота вьюпорта в px для мирового радиуса (значение как у панелей,
/// точный размер окна на дабы не влияет — константа достаточна).
const VIEWPORT_H: f32 = 1080.0;

impl EditorSession {
    /// Only the active scene supplies the brush palette. The raycast surface is
    /// chosen separately, so selecting or deleting geometry cannot move instances.
    pub(crate) fn active_scatter_key(&self, world: &World) -> Option<usize> {
        let eligible = |f: &&crate::world::WorldScatterField| {
            self.scenes.is_empty() || self.scene_of_entity(f.owner.id) == Some(self.active_scene)
        };
        world
            .scene_scatter
            .iter()
            .enumerate()
            .filter(|(_, f)| eligible(f))
            .find(|(_, f)| Some(f.owner.id) == self.selected_scatter_field)
            .or_else(|| {
                world
                    .scene_scatter
                    .iter()
                    .enumerate()
                    .find(|(_, f)| eligible(f))
            })
            .map(|(i, _)| crate::world::scatter_field_key(i))
    }
    pub(crate) fn ensure_active_scatter_key(&mut self, world: &mut World) -> usize {
        if let Some(key) = self.active_scatter_key(world) {
            return key;
        }
        let key = world.new_scatter_field();
        let id = world.scatter_carrier(key).unwrap().id;
        self.selected_scatter_field = Some(id);
        self.register_scene_entities(&[id]);
        key
    }
    /// Provisional, unreferenced sidecars are created on the first successful
    /// stroke of each mesh, not on palette open or on every mouse move.
    pub(crate) fn stage_first_scatter_paint(&mut self, world: &World) {
        if self.scene_path.is_empty() || self.scenes.is_empty() {
            return;
        }
        let mut keys = Vec::new();
        for f in &world.scene_scatter {
            if self.scene_of_entity(f.owner.id) != Some(self.active_scene) {
                continue;
            }
            if f.owner.grass.as_ref().is_some_and(|g| !g.points.is_empty()) {
                keys.push((
                    self.scene_path.clone(),
                    f.owner.id,
                    graphon_render::mesh::MeshId::BLADE.0 as u32,
                ));
            }
            if let Some(host) = &f.owner.scatter {
                for layer in &host.layers {
                    if layer.points.is_empty() {
                        continue;
                    }
                    if let Some(t) = host.types.get(layer.type_index) {
                        // A multi-mesh layer can paint its second variant on a later
                        // stroke. Only cache meshes actually present in this layer.
                        for (index, variant) in t.variants.iter().enumerate() {
                            let key = (self.scene_path.clone(), f.owner.id, variant.mesh.0 as u32);
                            if !self.scatter_staged_meshes.contains(&key)
                                && layer.points.iter().any(|p| {
                                    let raw = usize::from(p.variant);
                                    (if raw < t.variants.len() { raw } else { 0 }) == index
                                })
                            {
                                keys.push(key);
                            }
                        }
                    }
                }
            }
        }
        if keys.iter().all(|k| self.scatter_staged_meshes.contains(k)) {
            return;
        }
        let mut fields = crate::scene::SceneData::authored_scatter_fields(world);
        fields.retain(|f| self.scene_of_entity(f.owner.id) == Some(self.active_scene));
        match crate::scene::gei::stage_first_paint(&self.scene_path, &fields, &world.assets) {
            Ok(()) => self.scatter_staged_meshes.extend(keys),
            Err(e) => self.add_toast(
                crate::toast::Kind::Error,
                format!("Не удалось записать .gei: {e}"),
            ),
        }
    }

    /// Жест начинается при попадании в разрешённую геометрию, даже
    /// без выделенного объекта. Цели — ВСЕ выделенные слои (мультивыбор): на каждый
    /// свой мазок [`GrassDrag`] со своим типом и маской шума; компонент
    /// цели (легаси-поле или scatter-хост с типом «трава») создаётся
    /// на месте (пустой жест откатывает создание). Scale/Attraction
    /// работают только с существующими слоями хоста — компонент не
    /// создают, легаси-цель отсекают. Всегда съедает ЛКМ.
    pub fn grass_press(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        self.grass_gesture += 1;
        let (fov, near, far) = world.view_params();
        let (ro, rd) = world.screen_ray(click, size, fov, near, far);
        // Фильтры поверхностей (UE Foliage «Фильтры»): ближайший хит
        // отфильтрованного класса — мазка нет (без проскока луча).
        let Some((hit, normal, hit_idx)) = world.pick_surface_ex(ro, rd) else {
            return;
        };
        let settings = self.grass;
        if !surface_allowed(&settings, surface_kind(world, hit_idx)) {
            return;
        }
        let key = self.active_scatter_key(world);
        let field_index = match key {
            Some(k) => k,
            None if matches!(settings.mode, GrassMode::Paint | GrassMode::Single) => {
                self.ensure_active_scatter_key(world)
            }
            None => return,
        };
        if !world
            .scatter_carrier(field_index)
            .is_some_and(|o| o.enabled)
        {
            return;
        }
        let mut targets = brush_targets(world, self, field_index);
        // Scale/Attraction (порт референса) — только слои хоста с точками;
        // легаси-поле и отсутствующий хост не создаём (нечего править).
        if matches!(settings.mode, GrassMode::Scale | GrassMode::Attract) {
            targets.retain(|t| {
                matches!(t, BrushTarget::Layer(_))
                    && world
                        .scatter_carrier(field_index)
                        .expect("live scatter field")
                        .scatter
                        .is_some()
            });
            if targets.is_empty() {
                return;
            }
        }
        let mut drags = Vec::with_capacity(targets.len());
        for target in targets {
            let created_component = match target {
                BrushTarget::Grass => world
                    .scatter_carrier(field_index)
                    .expect("live scatter field")
                    .grass
                    .is_none(),
                BrushTarget::Layer(_) => world
                    .scatter_carrier(field_index)
                    .expect("live scatter field")
                    .scatter
                    .is_none(),
            };
            match target {
                BrushTarget::Grass => {
                    if created_component {
                        world
                            .scatter_carrier_mut(field_index)
                            .expect("live scatter field")
                            .grass = Some(Default::default());
                    }
                }
                // Свежий хост — с дефолтным типом «встроенная трава» на слое 0
                // (undo жеста-создателя снимает его целиком, redo восстанавливает).
                BrushTarget::Layer(_) => {
                    if created_component {
                        world
                            .scatter_carrier_mut(field_index)
                            .expect("live scatter field")
                            .scatter = Some(crate::world::ScatterHost {
                            types: vec![crate::world::default_grass_type()],
                            layers: vec![Default::default()],
                        });
                    }
                }
            }
            let mut drag = GrassDrag {
                gesture: self.grass_gesture,
                field_index,
                surface_index: self
                    .selected
                    .filter(|i| *i < world.instances.len())
                    .unwrap_or(hit_idx),
                target,
                created_component,
                points: Vec::new(),
                mods: Vec::new(),
                last_hit: Some(hit),
                last_normal: normal,
            };
            // Маска шума посадки — своя на цель (типы слоёв различаются).
            let noise = if matches!(settings.mode, GrassMode::Paint | GrassMode::Single) {
                self.scatter_noise(world, field_index, target)
            } else {
                None
            };
            dab(world, &mut drag, settings, hit, noise.as_deref());
            drags.push(drag);
        }
        self.grass_drags = drags;
    }

    /// Движение курсора при активном мазке рассеивания: дабы по мировому
    /// отрезку от прошлого попадания (шаг полрадиуса) — по каждой цели
    /// жеста. Промах или отфильтрованная поверхность молча приостанавливает
    /// мазок.
    pub fn grass_move(&mut self, world: &mut World, click: (f32, f32), size: (u32, u32)) {
        if self.grass_drags.is_empty() {
            return;
        }
        if self.grass.mode == GrassMode::Single {
            return;
        }
        let (fov, near, far) = world.view_params();
        let (ro, rd) = world.screen_ray(click, size, fov, near, far);
        let settings = self.grass;
        let picked = world
            .pick_surface_ex(ro, rd)
            .filter(|&(_, _, idx)| surface_allowed(&settings, surface_kind(world, idx)));
        let Some((hit, normal, _)) = picked else {
            for d in self.grass_drags.iter_mut() {
                d.last_hit = None;
            }
            return;
        };
        // Маски шума посадки — до заема drags (self мутируется в кэше);
        // своя маска на цель.
        let paint = matches!(settings.mode, GrassMode::Paint | GrassMode::Single);
        let targets: Vec<(usize, BrushTarget)> = self
            .grass_drags
            .iter()
            .map(|d| (d.field_index, d.target))
            .collect();
        let mut noises = Vec::with_capacity(targets.len());
        for (fi, tgt) in targets {
            noises.push(if paint {
                self.scatter_noise(world, fi, tgt)
            } else {
                None
            });
        }
        for (drag, noise) in self.grass_drags.iter_mut().zip(noises) {
            drag.last_normal = normal;
            let Some(last) = drag.last_hit else {
                drag.last_hit = Some(hit);
                continue;
            };
            let radius = dab_radius(world, settings, hit);
            let seg = hit - last;
            let step = (radius * 0.5).max(1e-3);
            let n = ((seg.length() / step) as usize).max(1);
            for k in 1..=n {
                let c = last + seg * (k as f32 / n as f32);
                dab(world, drag, settings, c, noise.as_deref());
            }
            drag.last_hit = Some(hit);
        }
    }

    /// Отпускание ЛКМ рассеивания: по одной undo-команде на цель жеста
    /// (слияние по id жеста). Пустой жест (промах с созданием компонента)
    /// откатывает создание. true — были точки/правки.
    pub fn grass_release(&mut self, world: &mut World) -> bool {
        if self.grass_drags.is_empty() {
            return false;
        }
        let drags = std::mem::take(&mut self.grass_drags);
        let mut any = false;
        for drag in drags {
            if drag.points.is_empty() && drag.mods.is_empty() {
                if drag.created_component {
                    match drag.target {
                        BrushTarget::Grass => {
                            world
                                .scatter_carrier_mut(drag.field_index)
                                .expect("live scatter field")
                                .grass = None
                        }
                        BrushTarget::Layer(_) => {
                            world
                                .scatter_carrier_mut(drag.field_index)
                                .expect("live scatter field")
                                .scatter = None
                        }
                    }
                }
                continue;
            }
            match self.grass.mode {
                GrassMode::Scale | GrassMode::Attract => {
                    // Правки стоящих точек — одна команда на жест (значениями).
                    let BrushTarget::Layer(k) = drag.target else {
                        continue;
                    };
                    let before: Vec<_> = drag.mods.iter().map(|(_, o, _)| *o).collect();
                    let after: Vec<_> = drag.mods.iter().map(|(_, _, c)| *c).collect();
                    self.push_scatter_modify(drag.field_index, k, drag.gesture, before, after);
                }
                mode => {
                    let paint = matches!(mode, GrassMode::Paint | GrassMode::Single);
                    match drag.target {
                        BrushTarget::Grass => self.push_grass_stroke(
                            drag.field_index,
                            drag.gesture,
                            paint,
                            drag.created_component,
                            drag.points,
                        ),
                        BrushTarget::Layer(k) => self.push_scatter_stroke(
                            drag.field_index,
                            k,
                            drag.gesture,
                            paint,
                            drag.created_component,
                            drag.points,
                        ),
                    }
                }
            }
            any = true;
        }
        if any {
            self.stage_first_scatter_paint(world);
            world.touch();
        }
        any
    }

    /// Маска шума активного слоя (порт textureForScaling): путь из типа
    /// слоя, декод — один раз на сессию (кэш по пути; ошибка кэшируется
    /// как None, чтобы не спамить в лог каждым дабом). Промах декода —
    /// множитель 1 (паритет null-текстуры референса).
    pub(crate) fn scatter_noise(
        &mut self,
        world: &World,
        idx: usize,
        target: BrushTarget,
    ) -> Option<std::sync::Arc<crate::scatter_noise::NoiseMask>> {
        let path = target_type(world, idx, target).noise_texture.clone()?;
        if let Some(hit) = self.scatter_noise_cache.get(&path) {
            return hit.clone();
        }
        let loaded = crate::scatter_noise::load_noise_mask(std::path::Path::new(&path))
            .map(std::sync::Arc::new);
        if let Err(e) = &loaded {
            log::warn!("маска шума расселения «{path}»: {e}");
        }
        let value = loaded.ok();
        self.scatter_noise_cache.insert(path, value.clone());
        value
    }
}

/// Прицел кисти рассеивания: окружность мирового радиуса в точке
/// попадания (как у вершинной кисти) + маркер «нет поля». Сквозной слой.
/// Мутирует сессию: пишет мировой радиус кадра для readout «≈ N м» окна.
pub(crate) fn cursor_ui(
    ctx: &Context,
    world: &World,
    session: &mut EditorSession,
    size_px: (u32, u32),
) {
    let Some(pos_pts) = ctx.input(|i| i.pointer.latest_pos()) else {
        return;
    };
    if session.ui_rects.iter().any(|r| r.contains(pos_pts)) {
        return;
    }
    let ppp = ctx.pixels_per_point();
    let click = (pos_pts.x * ppp, pos_pts.y * ppp);
    let (fov, near, far) = world.view_params();
    let (ro, rd) = world.screen_ray(click, size_px, fov, near, far);
    // Отфильтрованная поверхность — прицел не рисуем (сигнал «красить нельзя»).
    let Some((hit, normal, hit_idx)) = world.pick_surface_ex(ro, rd) else {
        return;
    };
    if !surface_allowed(&session.grass, surface_kind(world, hit_idx)) {
        return;
    }
    let radius = if session.grass.radius_in_meters {
        session.grass.radius_m.max(0.02)
    } else {
        brush_world_radius(
            session.grass.radius_px,
            ro.distance(hit),
            fov,
            size_px.1.max(1) as f32,
        )
    };
    session.grass_world_radius_m = radius;
    let Some(screen) = ctx.input(|i| i.raw.screen_rect) else {
        return;
    };
    let mut p = ctx.layer_painter(egui::LayerId::background());
    p.set_clip_rect(screen);
    let p = &p;
    let (_, view, proj) = world.camera(
        size_px.0.max(1) as f32 / size_px.1.max(1) as f32,
        fov,
        near,
        far,
    );
    let view_proj = proj * view;
    let n = normal.normalize_or_zero();
    let tangent = n.any_orthonormal_vector();
    let bitangent = n.cross(tangent);
    const SEGMENTS: usize = 32;
    let mut points = Vec::with_capacity(SEGMENTS + 1);
    for k in 0..=SEGMENTS {
        let a = (k as f32 / SEGMENTS as f32) * std::f32::consts::TAU;
        let world_p = hit + (tangent * a.cos() + bitangent * a.sin()) * radius;
        let clip4 = view_proj * world_p.extend(1.0);
        points.push(egui::pos2(
            ((clip4.x / clip4.w + 1.0) * 0.5 * size_px.0.max(1) as f32) / ppp,
            ((1.0 - clip4.y / clip4.w) * 0.5 * size_px.1.max(1) as f32) / ppp,
        ));
    }
    let color = match session.grass.mode {
        GrassMode::Paint | GrassMode::Single => crate::theme::ACCENT,
        GrassMode::Erase => crate::theme::STATUS_WARN,
        GrassMode::Scale => crate::theme::HIGHLIGHT,
        GrassMode::Attract => crate::theme::STOP_FILL,
    };
    p.add(egui::Shape::line(points, egui::Stroke::new(1.5, color)));
}

#[cfg(test)]
mod tests {
    use super::super::{test_session, Command};
    use super::*;
    use glam::vec3;

    const SIZE: (u32, u32) = (1280, 720);
    const CENTER: (f32, f32) = (640.0, 360.0);

    fn add_test_field(world: &mut World) {
        let basis = world.instances[0].instance.transform;
        let key = world.new_scatter_field();
        let owner = world.scatter_carrier_mut(key).unwrap();
        owner.local = basis;
        owner.instance.transform = basis;
        owner.instance.prev_transform = basis;
    }
    fn brush_session(world: &World) -> EditorSession {
        let mut s = test_session();
        s.reset_scenes(String::new(), &crate::scene::SceneData::empty(), world);
        s
    }
    fn demo_world() -> crate::world::World {
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));
        add_test_field(&mut world);
        world
    }

    /// First stroke is scene-owned and produces a provisional binary immediately.
    /// Discard/new-open reads only the previously published scene manifest.
    #[test]
    fn first_unselected_stroke_stages_gei_without_committing_the_scene() {
        let root = std::env::temp_dir().join(format!(
            "graphon-gei-editor-{}",
            crate::scene::new_scene_id()
        ));
        let path = root.join("assets/scenes/Поляна.ges");
        let p = path.to_str().unwrap();
        let mut world = demo_world();
        world.scene_scatter.clear();
        let old = crate::scene::SceneData::from_world(&world);
        old.save_ges(p, Some(&world.assets)).unwrap();
        let yaml = std::fs::read(&path).unwrap();
        let mut session = brush_session(&world);
        session.reset_scenes(p.into(), &old, &world);
        session.selected = None;
        session.grass.mode = GrassMode::Single;
        session.grass_press(&mut world, CENTER, SIZE);
        assert!(
            session.grass_release(&mut world),
            "actual ray hit generated an instance"
        );
        assert_eq!(world.scene_scatter.len(), 1);
        assert!(world
            .instances
            .iter()
            .all(|o| o.scatter.is_none() && o.grass.is_none()));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            yaml,
            "unpublished paint must not change .ges"
        );
        let dir = root.join("assets/instance/Поляна");
        let files = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|e| e.path().extension().is_some_and(|x| x == "gei"))
            .count();
        assert_eq!(files, 1);
        let reopened = crate::scene::SceneData::load(p, &world.assets).unwrap();
        assert!(reopened.scatter_fields.is_empty());
        session.save_scene(&world);
        assert!(!session.is_dirty());
        let published = crate::scene::SceneData::load(p, &world.assets).unwrap();
        let f = &published.scatter_fields[0];
        assert_eq!(f.owner.scatter.as_ref().unwrap().layers[0].points.len(), 1);
        assert_eq!(f.seed_id, world.scene_scatter[0].seed_id);
        let body = std::fs::read_to_string(path).unwrap();
        assert!(
            !body.contains("points:"),
            "points must not be duplicated in YAML"
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn additive_scene_paint_does_not_bleed_into_other_scene() {
        let root = std::env::temp_dir().join(format!(
            "graphon-gei-additive-{}",
            crate::scene::new_scene_id()
        ));
        let mut a = crate::scene::SceneData::demo();
        a.objects.truncate(1);
        let mut b = a.clone();
        b.name = "other".into();
        let ap = root.join("assets/scenes/A.ges");
        let bp = root.join("assets/scenes/B.ges");
        let (ap, bp) = (ap.to_str().unwrap(), bp.to_str().unwrap());
        a.save_ges(ap, None).unwrap();
        b.save_ges(bp, None).unwrap();
        let mut world = World::from_scene(&a);
        let mut session = test_session();
        session.reset_scenes(ap.into(), &a, &world);
        session.load_scene_additive(&mut world, bp);
        let handle_a = session.active_scene;
        let handle_b = session.scenes[1].handle;
        for (h, x) in [(handle_a, 1.), (handle_b, 2.)] {
            session.set_active_scene(&mut world, h);
            let k = session.ensure_active_scatter_key(&mut world);
            world.scatter_carrier_mut(k).unwrap().grass = Some(crate::scene::GesGrassField {
                points: vec![GesGrassPoint {
                    pos: [x, 0., 0.],
                    normal: [0., 1., 0.],
                    scale: 1.,
                    variant: 0,
                }],
            });
        }
        session.save_scene(&world); // Ctrl+S on B
        assert!(session.save_scene_by_handle(&mut world, handle_a));
        for (p, x) in [(ap, 1.), (bp, 2.)] {
            let re = crate::scene::SceneData::load(p, &world.assets).unwrap();
            assert_eq!(re.objects.len(), 1);
            assert_eq!(re.scatter_fields.len(), 1);
            assert_eq!(
                re.scatter_fields[0].owner.grass.as_ref().unwrap().points[0].pos[0],
                x
            );
        }
        session.close_scene_now(&mut world, handle_a);
        assert_eq!(world.scene_scatter.len(), 1);
        assert_eq!(
            world.scene_scatter[0].owner.grass.as_ref().unwrap().points[0].pos[0],
            2.
        );
        session.new_scene_now(&mut world);
        assert!(session.scene_path.is_empty());
        assert!(world.scene_scatter.is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn new_stroke_on_migrated_rotated_field_lands_under_cursor() {
        let mut world = demo_world();
        let basis = glam::Mat4::from_scale_rotation_translation(
            vec3(2., 0.8, 3.),
            glam::Quat::from_rotation_z(0.7),
            vec3(3., 1., -2.),
        );
        let f = &mut world.scene_scatter[0];
        f.owner.instance.transform = basis;
        f.owner.local = basis;
        let mut t = crate::world::default_grass_type();
        t.rot_range = [0.; 3];
        t.scale_min = 1.;
        t.scale_max = 1.;
        f.owner.scatter = Some(crate::world::ScatterHost {
            types: vec![t],
            layers: vec![Default::default()],
        });
        let (fov, near, far) = world.view_params();
        let (ro, rd) = world.screen_ray(CENTER, SIZE, fov, near, far);
        let (expected, normal, _) = world.pick_surface_ex(ro, rd).unwrap();
        let mut session = brush_session(&world);
        session.grass.mode = GrassMode::Single;
        session.grass_press(&mut world, CENTER, SIZE);
        assert!(session.grass_release(&mut world));
        let snap = world.extract(1., fov, near, far);
        let blade = snap
            .instances
            .iter()
            .find(|i| i.mesh == graphon_render::mesh::MeshId::BLADE)
            .unwrap();
        assert!(
            blade.model.w_axis.truncate().distance(expected) < 2e-5,
            "world-space stroke shifted: {:?} vs {:?}",
            blade.model.w_axis,
            expected
        );
        assert!(blade.model.y_axis.truncate().normalize().dot(normal) > 0.99999);
    }

    /// Полный жест посадки: клик по кубу сажает инстансы в цель
    /// выделенного объекта; undo выкидывает посаженные, redo возвращает;
    /// компонент, созданный жестом, снимается undo целиком.
    #[test]
    fn grass_stroke_plants_and_undo_restores() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.grass.paint = 1.0;

        // Поле — объект 0 (земля-плоскость); сажаем по кубу (объект 1).
        // Легаси-поле предсоздано (как у старой сцены) — цель Grass.
        world.scene_scatter[0].owner.grass = Some(Default::default());
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        assert!(
            !session.grass_drags.is_empty(),
            "попадание в куб — мазок начат"
        );
        assert!(
            world.scene_scatter[0].owner.grass.is_some(),
            "легаси-поле создано жестом на объекте 0"
        );
        let planted = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(planted > 0, "даб посадил кусты: {planted}");

        session.grass_release(&mut world);
        assert_eq!(session.undo.len(), 1, "жест — одна undo-команда");
        let before = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);

        // Undo: посаженные точки выкидываются (поле предсоздано — само
        // поле остаётся, created=false).
        let cmd = session.undo[0].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo посадки");
        assert!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len())
                == Some(0),
            "undo выкинул посаженные точки, поле осталось"
        );
        // Redo: точки возвращаются.
        crate::editor::undo::apply_command(&mut world, &cmd, false).expect("redo посадки");
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len()),
            Some(before),
            "redo вернул те же точки"
        );

        // Вырывание: второй жест в Erase прореживает, undo возвращает.
        session.grass.mode = GrassMode::Erase;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let after_erase = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(
            after_erase < before,
            "Erase проредил: {before} → {after_erase}"
        );
        assert_eq!(session.undo.len(), 2, "второй жест — вторая команда");
        let cmd = session.undo[1].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo вырывания");
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len()),
            Some(before),
            "undo вырывания вернул точки"
        );
    }

    /// Слияние жеста: два даба одного жеста (press → move) — одна команда,
    /// точки накопились; другой жест — отдельная.
    #[test]
    fn grass_stroke_merges_gesture() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 256.0;
        world.scene_scatter[0].owner.grass = Some(Default::default());
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_move(&mut world, (CENTER.0 + 40.0, CENTER.1), SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            session.undo.len(),
            1,
            "два даба одного жеста — одна команда"
        );
        if let Command::GrassStroke { points, .. } = &session.undo[0] {
            assert!(
                points.len() > 1,
                "команда накопила точки обоих дабов: {}",
                points.len()
            );
        } else {
            panic!("вершина истории — GrassStroke");
        }
    }

    /// Density-driven кисть (UE Paint Density): повторный мазок по тому же
    /// месту НЕ переуплотняет — цель уже набрана, недобор ноль.
    #[test]
    fn paint_density_target_is_idempotent() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        // Легаси-поле предсоздано — цель Grass (виртуальный индекс 0).
        world.scene_scatter[0].owner.grass = Some(Default::default());
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let first = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(first > 0, "первый мазок посадил: {first}");
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let second = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert_eq!(
            first, second,
            "второй мазок по месту не добавил (цель набрана)"
        );
    }

    /// Фильтр наклона (UE Ground Slope Angle): порог ниже угла нормали
    /// поверхности — ни один кандидат не принимается; выше — сажает.
    /// Цель — слой scatter-хоста: порог задаётся на типе слоя. Камера
    /// смотрит в землю в стороне от куба — нормаль поверхности +Y (0°).
    #[test]
    fn slope_filter_rejects_steep_surface() {
        let make = |slope: f32| {
            let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
            add_test_field(&mut world);
            world.time_s = 1.15;
            world.update(1.0 / 60.0);
            // Строго вниз нельзя: up +Y против forward −Y — вырожденный
            // базис look_at (нулевой луч). Лёгкий наклон, нормаль земли +Y.
            world.set_free_camera(vec3(4.0, 4.0, 5.0), vec3(4.0, 0.0, 4.0));
            let mut ty = crate::world::default_grass_type();
            ty.slope_max_deg = slope;
            world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
                types: vec![ty],
                layers: vec![Default::default()],
            });
            world
        };
        // Порог заведомо ниже угла нормали: 0° > −1° — все кандидаты
        // отвергаются.
        let mut world = make(-1.0);
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len(),
            0,
            "порог ниже угла нормали — посадки нет"
        );
        // Порог выше угла — сажает.
        let mut world = make(90.0);
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len()
                > 0,
            "порог выше угла нормали — сажает"
        );
    }

    /// Сила стирания (UE Erase Density): 0.5 прореживает примерно вдвое
    /// (детерминированно), 1.0 вычищает всё, undo возвращает.
    #[test]
    fn erase_density_thins() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        world.scene_scatter[0].owner.grass = Some(Default::default());
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let full = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(full > 2, "есть что прореживать: {full}");
        // Половина.
        session.grass.mode = GrassMode::Erase;
        session.grass.erase = 0.5;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let half = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert!(half < full && half > 0, "прореживание 0.5: {full} → {half}");
        // Всё — радиус вчетверо больше: кандидаты, репроецированные за
        // радиус даба посадки (до 2R от центра), достаются широким дабом.
        session.grass.erase = 1.0;
        session.grass.radius_px = 2048.0;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let empty = world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .map(|g| g.points.len())
            .unwrap_or(0);
        assert_eq!(empty, 0, "сила 1.0 вычистила круг");
        // Undo обоих стираний вернул полный состав.
        for _ in 0..2 {
            let cmd = session.undo.pop().expect("команда стирания");
            crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo стирания");
        }
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len()),
            Some(full),
            "undo вернул точки обоих стираний"
        );
    }

    /// Заливка слоя (Э7, провайдер filled): undo возвращает пустой слой,
    /// redo восстанавливает; повторная заливка детерминирована — те же
    /// точки (детерминированный сид).
    #[test]
    fn fill_layer_is_deterministic_and_undoable() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.selected = Some(0);
        // Хост с одним типом «трава» на объекте 0 (плоскость).
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![crate::world::default_grass_type()],
            layers: vec![Default::default()],
        });
        assert!(
            fill_layer(
                &mut session,
                &mut world,
                crate::world::scatter_field_key(0),
                0
            ),
            "заливка плоскости что-то насадила"
        );
        let first = world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points
            .clone();
        assert!(!first.is_empty(), "заливка дала точки");
        // Undo — пустой слой; redo — состав вернулся.
        let cmd = session.undo.last().cloned().expect("undo заливки");
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo заливки");
        assert!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .is_empty(),
            "undo заливки опустошил слой"
        );
        crate::editor::undo::apply_command(&mut world, &cmd, false).expect("redo заливки");
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points,
            first,
            "redo вернул состав заливки"
        );
        // Повтор — те же точки (детерминированный сид).
        assert!(fill_layer(
            &mut session,
            &mut world,
            crate::world::scatter_field_key(0),
            0
        ));
        let second = world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points
            .clone();
        assert_eq!(first, second, "повторная заливка — те же точки");
    }

    /// Слой scatter-хоста: мазок пишет в слой (не в легаси-поле), команда
    /// ScatterStroke разворачивается значениями.
    #[test]
    fn scatter_layer_stroke_and_undo() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        // Хост создан заранее (как после «Добавить слой») — цель слой 0.
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![crate::world::default_grass_type()],
            layers: vec![Default::default()],
        });
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert!(
            world.scene_scatter[0].owner.grass.is_none(),
            "легаси-поле не тронуто — мазок шёл в слой"
        );
        let planted = world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points
            .len();
        assert!(planted > 0, "слой получил точки: {planted}");
        assert!(
            matches!(session.undo[0], Command::ScatterStroke { .. }),
            "вершина истории — ScatterStroke"
        );
        let cmd = session.undo[0].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo слоя");
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len(),
            0,
            "undo выкинул точки слоя"
        );
        crate::editor::undo::apply_command(&mut world, &cmd, false).expect("redo слоя");
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len(),
            planted,
            "redo вернул точки слоя"
        );
    }

    /// Посадка печёт масштаб (фоллофф × базовый рандом) и вариант меша
    /// (порт brushScale*/prefab-pick): scale>0, в пределах диапазона
    /// [edge×scale_min, center×scale_max]; оба варианта представлены.
    #[test]
    fn paint_bakes_scale_and_variant() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.grass.paint = 1.0;
        let mut ty = crate::world::default_grass_type();
        ty.variants.push(crate::world::ScatterVariant {
            mesh: graphon_render::mesh::MeshId::CUBE,
            material: None,
            material_asset: 0,
        });
        ty.brush_center_scale = 2.0;
        ty.brush_edge_scale = 0.5;
        ty.scale_min = 0.75;
        ty.scale_max = 1.25;
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![ty],
            layers: vec![Default::default()],
        });
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let points = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert!(points.len() >= 8, "даб посадил пачку: {}", points.len());
        for p in points {
            assert!(p.scale > 0.0, "масштаб запечён в точку");
            assert!(
                (0.5 * 0.75 - 1e-3..=2.0 * 1.25 + 1e-3).contains(&p.scale),
                "масштаб в пределах фоллофф×диапазон: {}",
                p.scale
            );
            assert!(p.variant < 2, "вариант из списка типа");
        }
        let v0 = points.iter().filter(|p| p.variant == 0).count();
        let v1 = points.iter().filter(|p| p.variant == 1).count();
        assert!(v0 > 0 && v1 > 0, "оба варианта представлены: {v0}/{v1}");
    }

    /// Нижний порог наклона (порт minPaintAngle): плоская земля (0°) не
    /// проходит порог 45° — посадки нет; порог 0 — сажает как раньше.
    #[test]
    fn slope_min_rejects_flat_ground() {
        let make = |slope_min: f32| {
            let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
            add_test_field(&mut world);
            world.time_s = 1.15;
            world.update(1.0 / 60.0);
            world.set_free_camera(vec3(4.0, 4.0, 5.0), vec3(4.0, 0.0, 4.0));
            let mut ty = crate::world::default_grass_type();
            ty.slope_min_deg = slope_min;
            world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
                types: vec![ty],
                layers: vec![Default::default()],
            });
            world
        };
        let mut world = make(45.0);
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len(),
            0,
            "мин.наклон 45° отсёк плоскую землю"
        );
        let mut world = make(0.0);
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert!(
            world.scene_scatter[0]
                .owner
                .scatter
                .as_ref()
                .unwrap()
                .layers[0]
                .points
                .len()
                > 0,
            "мин.наклон 0° — сажает"
        );
    }

    /// Режим Scale (порт HandleScaling): точки в радиусе умножают масштаб,
    /// кламп [SCALE_MIN, SCALE_MAX]; легаси-точка (scale 0) берёт базу из
    /// хэша; undo ScatterModify возвращает исходные значения.
    #[test]
    fn scale_mode_multiplies_and_undo() {
        let mut world = demo_world();
        let mut ty = crate::world::default_grass_type();
        ty.scale_min = 1.0;
        ty.scale_max = 1.0; // легаси-база ровно 1.0
                            // Демо-плоскость имеет скейл [24,1,24]: мир (0, 0.85, 2.05) —
                            // это локаль (0, 0.85, ~0.085), рядом с гранью куба (z≈2.05).
        let mut layer = crate::scene::GesScatterLayer::default();
        layer.points = vec![
            crate::scene::GesGrassPoint {
                pos: [0.0, 0.85, 0.085],
                normal: [0.0, 1.0, 0.0],
                scale: 0.0, // легаси-хэш → база 1.0 (диапазон выше)
                variant: 0,
            },
            crate::scene::GesGrassPoint {
                pos: [0.01, 0.85, 0.085],
                normal: [0.0, 1.0, 0.0],
                scale: 2.0,
                variant: 0,
            },
        ];
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![ty],
            layers: vec![layer],
        });
        let mut session = brush_session(&world);
        session.grass.radius_px = 2048.0;
        session.grass.mode = GrassMode::Scale;
        session.grass.scale_mul = 1.5;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        assert!(!session.grass_drags.is_empty(), "мазок Scale начат");
        session.grass_release(&mut world);
        let points = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert!(
            (points[0].scale - 1.5).abs() < 1e-4,
            "легаси-точка: база 1.0 × 1.5 = {}",
            points[0].scale
        );
        assert!(
            (points[1].scale - 3.0).abs() < 1e-4,
            "запечённая: 2.0 × 1.5 = {}",
            points[1].scale
        );
        let cmd = session.undo[0].clone();
        assert!(
            matches!(cmd, Command::ScatterModify { .. }),
            "Scale — ScatterModify в истории"
        );
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo Scale");
        let points = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert_eq!(points[0].scale, 0.0, "undo вернул легаси-масштаб");
        assert_eq!(points[1].scale, 2.0, "undo вернул запечённый масштаб");
    }

    /// Режим Attraction (порт HandlePrimitivization): парящая точка
    /// прилипает к поверхности хоста под ней (XZ сохраняются), точка вне
    /// XZ-радиуса не тронута; undo возвращает высоту.
    #[test]
    fn attract_mode_snaps_floating_point() {
        let mut world = demo_world();
        // Хост — плоскость земли (объект 0, y=0). Точка парит на y=1.0,
        // вторая — далеко за пределами XZ-радиуса кисти.
        // Мир (0, 1.0, 2.05) — локаль (0, 1.0, ~0.085) демо-плоскости
        // (скейл [24,1,24]): парит на метр над плоскостью под курсором;
        // вторая — за пределами XZ-радиуса кисти.
        let mut layer = crate::scene::GesScatterLayer::default();
        layer.points = vec![
            crate::scene::GesGrassPoint {
                pos: [0.0, 1.0, 0.085],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            },
            crate::scene::GesGrassPoint {
                pos: [5.0, 3.0, 5.0],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            },
        ];
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![crate::world::default_grass_type()],
            layers: vec![layer],
        });
        let mut session = brush_session(&world);
        session.grass.radius_px = 1024.0;
        session.grass.mode = GrassMode::Attract;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let points = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert!(
            points[0].pos[1].abs() < 1e-3,
            "точка прилипла к плоскости: y={}",
            points[0].pos[1]
        );
        assert!(
            points[0].pos[0].abs() < 1e-6 && (points[0].pos[2] - 0.085).abs() < 1e-3,
            "XZ сохранились: {:?}",
            points[0].pos
        );
        assert!(
            (points[1].pos[1] - 3.0).abs() < 1e-6,
            "точка вне радиуса не тронута"
        );
        let cmd = session.undo[0].clone();
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo Attract");
        let points = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert!(
            (points[0].pos[1] - 1.0).abs() < 1e-6,
            "undo вернул высоту точки"
        );
    }

    /// Мультивыбор слоёв (паритет UE Foliage): мазок с выделенными слоями
    /// 0 и 1 сажает ОБА — каждый со своим типом (плотность различается);
    /// undo откатывает оба слоя (по команде на цель жеста).
    #[test]
    fn multi_selection_paints_all_selected_layers() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.selected = Some(0);
        // Хост с двумя слоями: редкий и плотный — каждый со своим типом.
        let mut sparse = crate::world::default_grass_type();
        sparse.density = 1.0;
        let mut dense = crate::world::default_grass_type();
        dense.density = 50.0;
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![sparse, dense],
            layers: vec![
                Default::default(),
                crate::scene::GesScatterLayer {
                    procedural_tiles: Vec::new(),
                    type_index: 1,
                    points: Vec::new(),
                },
            ],
        });
        session.scatter_selected = vec![0, 1];
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        let host = world.scene_scatter[0].owner.scatter.as_ref().unwrap();
        let n0 = host.layers[0].points.len();
        let n1 = host.layers[1].points.len();
        assert!(n0 > 0 && n1 > 0, "оба слоя посажены: {n0}/{n1}");
        assert!(n1 > n0, "плотный слой получил больше: {n0} vs {n1}");
        // По undo-команде на цель жеста (слияние по id жеста, слой в ключе).
        assert_eq!(session.undo.len(), 2, "по команде на цель жеста");
        for _ in 0..2 {
            let cmd = session.undo.pop().expect("команда жеста");
            crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo");
        }
        let host = world.scene_scatter[0].owner.scatter.as_ref().unwrap();
        assert!(
            host.layers[0].points.is_empty() && host.layers[1].points.is_empty(),
            "undo откатил оба слоя"
        );
    }

    #[test]
    fn weighted_palette_respects_zero_and_missing_weights() {
        let mut ty = crate::world::default_grass_type();
        ty.variants.push(crate::world::ScatterVariant {
            mesh: graphon_render::mesh::MeshId::CUBE,
            material: None,
            material_asset: 0,
        });
        // Пустой список — обратно совместимая равномерная вероятность.
        assert_eq!(weighted_scatter_variant(&ty, 0.1), Some(0));
        assert_eq!(weighted_scatter_variant(&ty, 0.9), Some(1));
        ty.variant_weights = vec![0.0, 10.0];
        assert_eq!(weighted_scatter_variant(&ty, 0.0), Some(1));
        assert_eq!(weighted_scatter_variant(&ty, 0.5), Some(1));
        ty.variant_weights = vec![10.0, 0.0];
        assert_eq!(weighted_scatter_variant(&ty, 0.9), Some(0));
        ty.variant_weights = vec![0.0, 0.0];
        assert_eq!(weighted_scatter_variant(&ty, 0.5), None);
        ty.variant_weights = vec![f32::NAN, 1.0];
        assert_eq!(weighted_scatter_variant(&ty, 0.5), Some(1));
    }

    #[test]
    fn spacing_grid_uses_larger_radius_and_neighbouring_cells() {
        let mut grid = ScatterSpacingGrid::new(1.0);
        grid.insert(vec3(0.9, 0.0, 0.0), 0.8);
        assert!(grid.conflicts(vec3(1.2, 0.0, 0.0), 0.1));
        assert!(grid.conflicts(vec3(0.2, 0.0, 0.0), 0.1));
        assert!(!grid.conflicts(vec3(1.8, 0.0, 0.0), 0.1));
    }

    #[test]
    fn fill_samples_all_variants_and_reseed_changes_positions() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.selected = Some(0);
        let mut ty = crate::world::default_grass_type();
        ty.variants.push(crate::world::ScatterVariant {
            mesh: graphon_render::mesh::MeshId::CUBE,
            material: None,
            material_asset: 0,
        });
        ty.density = 80.0;
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![ty],
            layers: vec![Default::default()],
        });
        assert!(fill_layer(
            &mut session,
            &mut world,
            crate::world::scatter_field_key(0),
            0
        ));
        let a = world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points
            .clone();
        assert!(a.len() > 5);
        assert!(a.iter().all(|p| p.scale > 0.0 && p.variant < 2));
        assert!(a.iter().any(|p| p.variant == 0));
        assert!(a.iter().any(|p| p.variant == 1));
        session.grass.fill_seed += 1;
        assert!(fill_layer(
            &mut session,
            &mut world,
            crate::world::scatter_field_key(0),
            0
        ));
        let b = &world.scene_scatter[0]
            .owner
            .scatter
            .as_ref()
            .unwrap()
            .layers[0]
            .points;
        assert_ne!(&a, b);
    }

    #[test]
    fn keep_apart_rejects_points_from_other_layers() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.selected = Some(0);
        session.grass.keep_apart_layers = true;
        // Leave room for both layers: a saturated first layer can legitimately
        // reject every point of the second, regardless of spacing correctness.
        session.grass.fill_limit = 16;
        let mut ty = crate::world::default_grass_type();
        ty.density = 30.0;
        ty.spacing = 2.0;
        world.scene_scatter[0].owner.scatter = Some(crate::world::ScatterHost {
            types: vec![ty.clone(), ty],
            layers: vec![
                Default::default(),
                crate::scene::GesScatterLayer {
                    procedural_tiles: Vec::new(),
                    type_index: 1,
                    points: Vec::new(),
                },
            ],
        });
        assert!(fill_layer(
            &mut session,
            &mut world,
            crate::world::scatter_field_key(0),
            0
        ));
        // Тот же хост, но второй слой не должен насаживаться поверх первого.
        let _ = fill_layer(
            &mut session,
            &mut world,
            crate::world::scatter_field_key(0),
            1,
        );
        let host = world.scene_scatter[0].owner.scatter.as_ref().unwrap();
        assert!(
            !host.layers[0].points.is_empty() && !host.layers[1].points.is_empty(),
            "Keep Apart: оба слоя должны содержать точки"
        );
        // Точки scatter сохраняются в локальной системе хоста, а spacing
        // проверяется в мировых метрах (см. scatter_spacing_grid/fill_layer).
        let field = world.scene_scatter[0].owner.instance.transform;
        for p in &host.layers[0].points {
            for q in &host.layers[1].points {
                let p_world = field.transform_point3(Vec3::from_array(p.pos));
                let q_world = field.transform_point3(Vec3::from_array(q.pos));
                let distance = p_world.distance(q_world);
                assert!(
                    distance >= 2.0 - 1e-4,
                    "проверка Keep Apart между слоями: {distance} м"
                );
            }
        }
    }

    #[test]
    fn single_places_exactly_one_and_undo_removes_it() {
        let mut world = demo_world();
        let mut session = brush_session(&world);
        session.selected = Some(0);
        session.grass.mode = GrassMode::Single;
        world.scene_scatter[0].owner.grass = Some(Default::default());
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_move(&mut world, (CENTER.0 + 80.0, CENTER.1), SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .unwrap()
                .points
                .len(),
            1
        );
        let cmd = session.undo.last().cloned().expect("Single undo");
        crate::editor::undo::apply_command(&mut world, &cmd, true).expect("undo");
        assert!(world.scene_scatter[0]
            .owner
            .grass
            .as_ref()
            .unwrap()
            .points
            .is_empty());
    }

    /// Фильтры поверхностей (UE Foliage «Фильтры»): «Прозрачный» выкл —
    /// мазок по прозрачному объекту не сажает, включён — сажает;
    /// «Растительность» выкл — мазок по хосту не сажает (без проскока луча).
    #[test]
    fn surface_filters_block_paint() {
        // Кейс 1: прозрачный объект под курсором — выкл фильтр блокирует
        // мазок. Луч центра бьёт в прыгающий куб (инстанс 8, z≈2.05),
        // не в глиняный куб (1) — тот дальше по лучу.
        let mut world = demo_world();
        world.instances[8].instance.transparent = true;
        world.scene_scatter[0].owner.grass = Some(Default::default());
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.grass.filter_transparent = false;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len()),
            Some(0),
            "прозрачный куб отфильтрован — посадки нет"
        );
        session.grass.filter_transparent = true;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len())
                .unwrap_or(0)
                > 0,
            "фильтр включён — сажает по прозрачному"
        );

        // Кейс 2: «Растительность» выкл — хост под курсором (инстанс 8)
        // отфильтрован.
        let mut world = demo_world();
        world.instances[8].scatter = Some(crate::world::ScatterHost {
            types: vec![crate::world::default_grass_type()],
            layers: vec![Default::default()],
        });
        world.scene_scatter[0].owner.grass = Some(Default::default());
        let mut session = brush_session(&world);
        session.grass.radius_px = 512.0;
        session.grass.filter_foliage = false;
        session.selected = Some(0);
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert_eq!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len()),
            Some(0),
            "хост отфильтрован — посадки нет"
        );
        session.grass.filter_foliage = true;
        session.grass_press(&mut world, CENTER, SIZE);
        session.grass_release(&mut world);
        assert!(
            world.scene_scatter[0]
                .owner
                .grass
                .as_ref()
                .map(|g| g.points.len())
                .unwrap_or(0)
                > 0,
            "фильтр включён — сажает по хосту"
        );
    }
}
