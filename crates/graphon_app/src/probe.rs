//! Дебаг-проба координат (клавиша `C`): точка под курсором (или в центре
//! экрана при захваченной камере) во всех пространствах конвейера —
//! `world`, `absolute world`, `object`, `screen`, `clip`.
//!
//! Проба — CPU-рейкаст по треугольникам процедурных мешей (`mesh::cpu_mesh`),
//! то есть по той же геометрии, что рисует opaque-пасс: world-точка пробы
//! обязана совпасть с картинкой. Parenting (в т.ч. v2 — лист-родители)
//! уже композиится в recompute_hierarchy, но absolute world пока равна
//! world — поле разойдётся с появлением camera-relative rendering.

use glam::{vec2, vec3, Vec3};
use graphon_render::tri_bvh::TriHit;

use super::world::{EntitySlot, World};

/// Результат пробы: одна точка во всех пространствах рендер-конвейера.
pub struct CoordProbe {
    /// Есть попадание в геометрию (мимо — точки не определены, см. `screen`).
    pub hit: bool,
    /// Индекс инстанса в `World::instances` (тот же порядок, что в extract).
    pub object_index: usize,
    /// Мировая позиция точки попадания.
    pub world: Vec3,
    /// Абсолютно-мировая позиция: parenting уже в иерархии, совпадает с
    /// `world` до появления origin-shift (camera-relative rendering) —
    /// поля обязаны разъехаться одновременно с ним.
    pub absolute_world: Vec3,
    /// Точка в локальном пространстве объекта (`inv_model × world`).
    pub object: Vec3,
    /// Пиксель экрана, куда проецируется точка: физические пиксели, Y вниз.
    /// Обратная проверка трансформов: совпадает с пикселем запроса.
    pub screen: (f32, f32),
    /// NDC после clip-деления: x, y ∈ [-1,1], z ∈ [0,1] (WebGPU).
    pub clip: Vec3,
}

impl World {
    /// Луч из камеры через пиксель (физические пиксели, Y вниз):
    /// (origin, dir) с нормализованным направлением. Общая математика
    /// пробы координат и гизмо редактора — камера та же, что в extract.
    /// Ортокамера: origin — near-точка пикселя (лучи параллельны, из глаза
    /// бить бессмысленно — мимо колонны под курсором); перспектива — глаз.
    pub fn screen_ray(
        &self,
        pixel: (f32, f32),
        size: (u32, u32),
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> (Vec3, Vec3) {
        let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let (origin, view, proj) = self.camera(w / h, fov_deg, near, far);
        pixel_ray(w, h, proj * view, pixel, origin, proj.w_axis.w != 0.0)
    }

    /// Ближайшее пересечение луча с геометрией: (точка, нормаль к лучу).
    /// Спавн декалей по поверхности (50c); мимо — None.
    pub fn pick_surface(&self, origin: Vec3, dir: Vec3) -> Option<(Vec3, Vec3)> {
        let (t, _, normal) = self.pick(origin, dir)?;
        Some((origin + dir * t, normal))
    }

    /// Как [`World::pick_surface`], плюс индекс попавшего инстанса —
    /// фильтры поверхностей кисти расселения (класс объекта решает,
    /// можно ли красить; 50c-вариант без индекса остаётся для декалей).
    pub fn pick_surface_ex(&self, origin: Vec3, dir: Vec3) -> Option<(Vec3, Vec3, usize)> {
        let (t, index, normal) = self.pick(origin, dir)?;
        Some((origin + dir * t, normal, index))
    }

    /// Проба координат: луч из камеры через пиксель `pixel` (физические
    /// пиксели окна, Y вниз) → ближайшее пересечение с инстансами.
    /// Камера строится тем же кодом, что и в [`World::extract`].
    pub fn probe(
        &self,
        pixel: (f32, f32),
        size: (u32, u32),
        fov_deg: f32,
        near: f32,
        far: f32,
    ) -> CoordProbe {
        let (w, h) = (size.0.max(1) as f32, size.1.max(1) as f32);
        let (eye, view, proj) = self.camera(w / h, fov_deg, near, far);
        let view_proj = proj * view;
        let (origin, dir) = pixel_ray(w, h, view_proj, pixel, eye, proj.w_axis.w != 0.0);

        let miss = CoordProbe {
            hit: false,
            object_index: usize::MAX,
            world: Vec3::ZERO,
            absolute_world: Vec3::ZERO,
            object: Vec3::ZERO,
            screen: (pixel.0, pixel.1),
            clip: Vec3::ZERO,
        };
        let Some((t, object_index, _normal)) = self.pick(origin, dir) else {
            return miss;
        };

        let world = origin + dir * t;
        let clip4 = view_proj * world.extend(1.0);
        let clip = vec3(clip4.x / clip4.w, clip4.y / clip4.w, clip4.z / clip4.w);
        CoordProbe {
            hit: true,
            object_index,
            world,
            absolute_world: world,
            object: self.instances[object_index]
                .instance
                .transform
                .inverse()
                .transform_point3(world),
            screen: ((clip.x + 1.0) * 0.5 * w, (1.0 - clip.y) * 0.5 * h),
            clip,
        }
    }

    /// Ближайшее пересечение луча с ЛИСТЬЯМИ иерархии (40e): свет,
    /// эмиттер звука, партиклы, декаль — сфера по композит-центру.
    /// Радиус константный НА ЭКРАНЕ (как значок 15pt + slop 3px): мировой
    /// радиус растёт с дистанцией попадания — r = 36·d·tan(fov/2)/h.
    /// Возвращает (t вдоль луча, слот) — t сравним с [`World::pick`].
    pub fn pick_leaf(
        &self,
        origin: Vec3,
        dir: Vec3,
        screen_h: f32,
        fov_deg: f32,
    ) -> Option<(f32, EntitySlot)> {
        let tan_half = (fov_deg * 0.5).to_radians().tan();
        let px_to_world = |d: f32| 36.0 * d.max(0.1) * tan_half / screen_h.max(1.0);
        let mut best: Option<(f32, EntitySlot)> = None;
        let test = |center: Vec3, slot: EntitySlot, best: &mut Option<(f32, EntitySlot)>| {
            let oc = center - origin;
            let proj = oc.dot(dir);
            if proj <= 0.0 {
                return; // лист за спиной
            }
            let r = px_to_world(proj);
            let perp2 = oc.length_squared() - proj * proj;
            if perp2 > r * r {
                return;
            }
            let t = proj - (r * r - perp2).max(0.0).sqrt();
            if best.is_none_or(|(bt, _)| t < bt) {
                *best = Some((t, slot));
            }
        };
        for (i, l) in self.lights.iter().enumerate() {
            test(
                l.transform.w_axis.truncate(),
                EntitySlot::Light(i),
                &mut best,
            );
        }
        for (i, e) in self.emitters.iter().enumerate() {
            test(
                e.transform.w_axis.truncate(),
                EntitySlot::Emitter(i),
                &mut best,
            );
        }
        for (i, p) in self.particles.iter().enumerate() {
            test(
                p.transform.w_axis.truncate(),
                EntitySlot::Particles(i),
                &mut best,
            );
        }
        for (i, d) in self.decals.iter().enumerate() {
            test(
                d.snapshot.model.w_axis.truncate(),
                EntitySlot::Decal(i),
                &mut best,
            );
        }
        best
    }

    /// Ближайшее пересечение луча с инстансами: bounding-сфера отсекает
    /// дальние объекты, треугольники (Мёллер–Трумбор) уточняют.
    /// Возвращает (t вдоль луча, индекс инстанса, нормаль треугольника —
    /// мировая, развернута к лучу).
    fn pick(&self, origin: Vec3, dir: Vec3) -> Option<(f32, usize, Vec3)> {
        let mut best: Option<(f32, usize, Vec3)> = None;
        for (index, _) in self.instances.iter().enumerate() {
            if let Some((t, n_world)) = self.hit_instance(index, origin, dir) {
                if best.is_none_or(|(best_t, ..)| t < best_t) {
                    best = Some((t, index, n_world));
                }
            }
        }
        best
    }

    /// Пересечение луча с ОДНИМ инстансом (индекс в `instances`):
    /// bounding-сфера → треугольники (TriBvh/брутфорс), нормаль мировая
    /// к лучу. Выключенный инстанс не пересекается (extract его не рендерит).
    /// Для Attraction кисти расселения: зонд бьёт строго по хосту.
    pub fn pick_on_object(&self, origin: Vec3, dir: Vec3, index: usize) -> Option<(f32, Vec3)> {
        self.hit_instance(index, origin, dir)
    }

    /// Тело пересечения луча с инстансом: общее для `pick` и
    /// `pick_on_object`. Выключенный объект невидим (ни пикинг, ни дропы).
    fn hit_instance(&self, index: usize, origin: Vec3, dir: Vec3) -> Option<(f32, Vec3)> {
        let obj = self.instances.get(index)?;
        // Выключенный или редакторски скрытый объект невидим
        // (ни пикинг, ни дропы).
        if !self.visible_in_editor(obj.id) || obj.nav_source {
            return None;
        }
        // Границы меша — из библиотеки (этап 7): центр описывающей
        // сферы в локальных координатах + радиус.
        let asset = self.meshes.asset(obj.instance.mesh);
        let model = obj.instance.transform;
        let center = model.transform_point3(Vec3::from(asset.bounds_center));
        let radius = asset.bounds_radius * max_column_norm(model);
        // Дискриминант луч-сферы < 0 — луч гарантированно мимо.
        let oc = origin - center;
        let b = oc.dot(dir);
        let c = oc.length_squared() - radius * radius;
        if b * b < c {
            return None;
        }
        // Луч в локаль без нормализации направления — t остаётся в
        // мировых единицах и сравним между инстансами.
        let inv = model.inverse();
        let local_o = inv.transform_point3(origin);
        let local_d = inv.transform_vector3(dir);
        let mesh = &asset.cpu;
        // Уточнение: запечённый TriBvh меша (O(log n)) — без него
        // (процедурные примитивы) — брутфорс по треугольникам.
        let hit = asset
            .bvh
            .as_ref()
            .and_then(|bvh| bvh.raycast(mesh, local_o, local_d))
            .or_else(|| {
                let mut best: Option<TriHit> = None;
                for (k, t3) in mesh.indices.chunks_exact(3).enumerate() {
                    let a = position(&mesh.vertices[t3[0] as usize]);
                    let b = position(&mesh.vertices[t3[1] as usize]);
                    let c = position(&mesh.vertices[t3[2] as usize]);
                    if let Some((t, bary)) = ray_triangle(local_o, local_d, a, b, c) {
                        if best.is_none_or(|h| t < h.t) {
                            best = Some(TriHit {
                                t,
                                tri: k as u32,
                                bary,
                            });
                        }
                    }
                }
                best
            })?;
        let t = hit.t;
        // Нормаль треугольника: локаль → мир (матрица
        // нормалей — транспонированная обратная), к лучу.
        let i = hit.tri as usize * 3;
        let a = position(&mesh.vertices[mesh.indices[i] as usize]);
        let v1 = position(&mesh.vertices[mesh.indices[i + 1] as usize]);
        let v2 = position(&mesh.vertices[mesh.indices[i + 2] as usize]);
        let n_local = (v1 - a).cross(v2 - a);
        let mut n_world = (model.inverse().transpose() * n_local.extend(0.0)).truncate();
        if n_world.dot(dir) > 0.0 {
            n_world = -n_world;
        }
        Some((t, n_world.normalize_or_zero()))
    }
}

/// Пиксель → луч (origin, dir), dir нормализовано. Экранный Y растёт вниз,
/// NDC — вверх; точки луча — на near/far-плоскостях (z: 0 и 1). Деление
/// на w вручную: glam::transform_point3 не делит (и требует аффинную
/// матрицу, которой inv_view_proj не является). Ортокамера (ortho = w-строка
/// proj ≠ 0): лучи параллельны — origin с near-плоскости под пикселем,
/// иначе тени/декали по клику разъедутся с картинкой; перспектива — глаз.
fn pixel_ray(
    w: f32,
    h: f32,
    view_proj: glam::Mat4,
    pixel: (f32, f32),
    eye: Vec3,
    ortho: bool,
) -> (Vec3, Vec3) {
    let ndc = vec2(pixel.0 / w * 2.0 - 1.0, 1.0 - pixel.1 / h * 2.0);
    let inv = view_proj.inverse();
    let p_near = unproject(inv, ndc.extend(0.0));
    let p_far = unproject(inv, ndc.extend(1.0));
    let dir = (p_far - p_near).normalize_or_zero();
    (if ortho { p_near } else { eye }, dir)
}

pub(crate) fn position(vertex: &[f32; 16]) -> Vec3 {
    vec3(vertex[0], vertex[1], vertex[2])
}

/// Обратное проецирование точки NDC в мир: полное 4D-умножение + деление на w.
fn unproject(m: glam::Mat4, ndc: Vec3) -> Vec3 {
    let p = m * ndc.extend(1.0);
    p.truncate() / p.w
}

/// Консервативный масштаб единичной сферы модель-матрицей — норма самой
/// «растягивающей» колонны 3×3 (оценка сверху макс. сингулярного числа).
pub(crate) fn max_column_norm(model: glam::Mat4) -> f32 {
    model
        .x_axis
        .truncate()
        .length()
        .max(model.y_axis.truncate().length())
        .max(model.z_axis.truncate().length())
}

/// Мёллер–Трумбор, двусторонний. `dir` может быть ненормализован —
/// t считается в единицах его длины.
fn ray_triangle(o: Vec3, d: Vec3, a: Vec3, b: Vec3, c: Vec3) -> Option<(f32, [f32; 3])> {
    let e1 = b - a;
    let e2 = c - a;
    let p = d.cross(e2);
    let det = e1.dot(p);
    if det.abs() < 1e-9 {
        return None; // луч параллелен плоскости треугольника
    }
    let inv_det = 1.0 / det;
    let s = o - a;
    let u = s.dot(p) * inv_det;
    if !(0.0..=1.0).contains(&u) {
        return None;
    }
    let q = s.cross(e1);
    let v = d.dot(q) * inv_det;
    if v < 0.0 || u + v > 1.0 {
        return None;
    }
    let t = e2.dot(q) * inv_det;
    (t > 1e-4).then_some((t, [1.0 - u - v, u, v]))
}

#[cfg(test)]
mod tests {
    use super::CoordProbe;
    use crate::world::World;
    use glam::vec3;

    const FOV: f32 = 50.0;
    const NEAR: f32 = 0.1;
    const FAR: f32 = 80.0;
    const SIZE: (u32, u32) = (1280, 720);
    const CENTER: (f32, f32) = (640.0, 360.0);

    fn probe_at(world: &World, pixel: (f32, f32)) -> CoordProbe {
        world.probe(pixel, SIZE, FOV, NEAR, FAR)
    }

    /// Луч в центр сцены: попадание в землю (прыгающий куб заранее уведён
    /// установкой времени), world в плоскости y=0, absolute = world,
    /// screen возвращается в пиксель запроса, clip в границах NDC.
    #[test]
    fn center_ray_hits_ground() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15; // прыгающий куб уходит из центра кадра
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(4.0, 5.0, 8.0), vec3(4.0, 0.0, 2.0));

        let probe = probe_at(&world, CENTER);
        assert!(probe.hit, "луч в центр сцены обязан попасть в землю");
        assert_eq!(probe.object_index, 0, "первым на пути — земля");
        assert!(
            probe.world.y.abs() < 1e-4,
            "world на плоскости: {:?}",
            probe.world
        );
        assert_eq!(
            probe.absolute_world, probe.world,
            "иерархии нет — abs = world"
        );
        // Локаль земли: квад ±0.5, растянутый на 24 по XZ.
        assert!(probe.object.x.abs() <= 0.5 && probe.object.z.abs() <= 0.5);
        assert!(probe.object.y.abs() < 1e-5, "локальный Y земли — 0");
        assert!(
            (probe.screen.0 - CENTER.0).abs() < 0.5 && (probe.screen.1 - CENTER.1).abs() < 0.5,
            "кругосветка world→screen обязана вернуть пиксель запроса: {:?}",
            probe.screen
        );
        assert!((-1.0..=1.0).contains(&probe.clip.x));
        assert!((-1.0..=1.0).contains(&probe.clip.y));
        assert!((0.0..=1.0).contains(&probe.clip.z), "WebGPU: z ∈ [0,1]");
    }

    /// Точка на кубе: локальные координаты лежат на грани (одна компонента
    /// = ±0.5), остальные внутри.
    #[test]
    fn cube_hit_is_on_local_face() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        // Прыгун вне Play статичен в стартовой позе (0, 0.85, 1.6) — стоит
        // на линии этого луча; из мира теста он не нужен.
        if let Some(i) = world.index_of_name(crate::scene::HOPPER_NAME) {
            world.instances.remove(i);
        }
        // Взгляд по -Z ровно на куб (инстанс 1) в его центре по Y.
        // Пришлось поднять камеру: со вставкой стеклянной сферы (инстанс 5,
        // y-центр 0.85) луч по y=0.8 пересекал её треугольники раньше куба —
        // сфера-меш крупнее прокси-сферы и ловит луч в полграни выше.
        world.set_free_camera(vec3(0.0, 0.85, 5.0), vec3(0.0, 0.85, 0.0));

        let probe = probe_at(&world, CENTER);
        assert_eq!(probe.object_index, 1, "глиняный куб в центре кадра");
        let l = probe.object;
        assert!(
            ((l.abs().max_element()) - 0.5).abs() < 1e-3,
            "точка обязана лежать на грани: {l:?}"
        );
        assert!(l.abs().max_element() <= 0.5 + 1e-3, "внутри куба: {l:?}");
    }

    /// Произвольный пиксель: world→screen замыкается в тот же пиксель.
    #[test]
    fn screen_roundtrip_any_pixel() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        world.set_free_camera(vec3(4.0, 5.0, 8.0), vec3(4.0, 0.0, 2.0));

        for pixel in [(400.0, 250.0), (900.0, 500.0), (1279.0, 719.0)] {
            let probe = probe_at(&world, pixel);
            assert!(
                probe.hit,
                "пиксель {pixel:?}: земля занимает весь низ кадра"
            );
            assert!(
                (probe.screen.0 - pixel.0).abs() < 0.5 && (probe.screen.1 - pixel.1).abs() < 0.5,
                "пиксель {pixel:?} → screen {:?}",
                probe.screen
            );
        }
    }

    /// Луч в небо: попадания нет, все точки не определены, screen = запрос.
    #[test]
    fn sky_ray_misses() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        // Строго вверх look_at'у нельзя (dir ∥ up → вырожденная матрица),
        // поэтому почти вертикальный луч; стартуем выше куба (его верх 1.6).
        world.set_free_camera(vec3(0.0, 2.5, 0.0), vec3(0.1, 30.0, 0.0));

        let probe = probe_at(&world, CENTER);
        assert!(!probe.hit);
        assert_eq!(probe.screen, CENTER);
    }

    /// Ближайшее пересечение побеждает: луч сквозь эмиттер к земле —
    /// Hit по эмиттеру (инстанс 4), а не по земле за ним.
    #[test]
    fn nearest_hit_wins() {
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.time_s = 1.15;
        world.update(1.0 / 60.0);
        // Эмиттер в (0.4, 0.35, 2.7): взгляд на него сверху-спереди
        // (строго вниз нельзя — dir ∥ up вырождает look_at).
        world.set_free_camera(vec3(0.4, 2.5, 3.3), vec3(0.4, 0.35, 2.7));

        let probe = probe_at(&world, CENTER);
        assert!(probe.hit);
        assert_eq!(probe.object_index, 4, "эмиттер ближе земли");
        assert!(
            probe.world.y > 0.4,
            "точка на сфере, не на земле: {:?}",
            probe.world
        );
    }
}
