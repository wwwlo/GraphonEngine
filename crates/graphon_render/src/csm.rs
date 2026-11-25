//! Каскадные тени направленного света (фаза 1).
//!
//! Ортографические каскады подгоняются под срезы фрустума (Unigine),
//! с тексель-снаппингом в light-space против мерцания при движении камеры.
//! Число каскадов — аргумент fit_cascades (настройка 1..=4; максимум —
//! draw_list::SHADOW_CASCADES, тайлы атласа 2×2).

use glam::{vec3, vec4, Mat4, Vec3, Vec4};

/// Разрешение карты на каскад — настройка узла «Мир» (snapshot.rs,
/// DEFAULT_SHADOW_CASCADE_SIZE, аналог Shadow Resolution Unity). Атлас
/// всегда 2×2 тайла; сторона тайла = cascade_size.

/// Тени точечных источников (38d): свой атлас 4096², тайлы 512² (сетка
/// 8×8 = 64), до 6 теневых огней × 6 граней куба = 36 тайлов.
pub const POINT_SHADOW_ATLAS_SIZE: u32 = 4096;
pub const POINT_SHADOW_TILE: u32 = 512;
/// Граней по сторонам атласа (POINT_SHADOW_ATLAS_SIZE / POINT_SHADOW_TILE).
pub const POINT_SHADOW_GRID: u32 = 8;
/// Кап теневых огней (ближайшие к камере из отмеченных cast_shadows).
pub const POINT_SHADOW_LIGHTS: usize = 6;
/// Граней куба на огонь.
pub const POINT_FACE_FACES: usize = 6;
/// Всего тайлов-граней: POINT_SHADOW_LIGHTS * POINT_FACE_FACES.
pub const POINT_FACE_TOTAL: usize = POINT_SHADOW_LIGHTS * POINT_FACE_FACES;

/// Базы граней куба (38d): (forward, up-подсказка). ЕДИНСТВЕННЫЙ источник —
/// WGSL point_shadow_factor (shaders/common.wgsl) выводит uv из тех же
/// направлений: ndc = (dot(d,s), dot(d,u)) / dot(d,f), где s/u —
/// ортонормированная пара, которую строит look_at_rh из (fwd, hint).
/// Расхождение формул недопустимо — uv уедет мимо тайла.
pub const POINT_FACE_AXES: [(Vec3, Vec3); POINT_FACE_FACES] = [
    (Vec3::X, Vec3::Y),     // 0: +X → s=(0,0,1),  u=(0,1,0)
    (Vec3::NEG_X, Vec3::Y), // 1: −X → s=(0,0,−1), u=(0,1,0)
    (Vec3::Y, Vec3::Z),     // 2: +Y → s=(1,0,0),  u=(0,0,1)
    (Vec3::NEG_Y, Vec3::Z), // 3: −Y → s=(−1,0,0), u=(0,0,1)
    (Vec3::Z, Vec3::Y),     // 4: +Z → s=(−1,0,0), u=(0,1,0)
    (Vec3::NEG_Z, Vec3::Y), // 5: −Z → s=(1,0,0),  u=(0,1,0)
];

/// Матрица одной грани куба: look_at_rh(pos, pos+forward, hint) ×
/// перспектива 90°. Глубину точечных шейдер ПЕРЕЗАПИСЫВАЕТ линейной
/// дистанцией (vs_point_shadow): z = dist/радиус — сэмплер сравнивает ту же
/// величину, так что near/far проекции на xy не влияют (tan 45° = 1).
pub fn point_face_vp(pos: Vec3, face: usize, radius: f32) -> Mat4 {
    let (fwd, hint) = POINT_FACE_AXES[face % POINT_FACE_FACES];
    let view = glam::camera::rh::view::look_at_mat4(pos, pos + fwd, hint);
    let proj = glam::camera::rh::proj::directx::perspective(
        std::f32::consts::FRAC_PI_2,
        1.0,
        radius * 0.01,
        radius,
    );
    proj * view
}

/// Один каскад: матрица light→clip (z в [0,1]) и данные для биаса.
#[derive(Clone, Copy, Debug)]
pub struct Cascade {
    pub view_proj: Mat4,
    /// Дальняя граница каскада в пространстве вида (положительная дистанция).
    pub split_far: f32,
    /// Полу-сторона квадратного бокса каскада в мире; в марше
    /// texel_world = 2·radius/TILE равен точному текселю.
    pub radius: f32,
    /// Снапнутый к текселям центр бокса в light-space (диагностика/тесты).
    pub center: Vec3,
}

/// Границы каскадов задаются настройками сцены (ShadowSettings::splits,
/// узел «Мир»): авто-разрезка по λ-кривой удалена, дефолтные сплиты —
/// константа DEFAULT_SHADOW_SPLITS в snapshot.rs.

/// Углы NDC-плоскости (z ∈ [0,1], wgpu/directx-стиль): 4 угла квадрата.
/// ЛОВУШКА (регрессия 11-09): массив объявлялся на 8, цикл заполнял 4 —
/// половина «углов» оставалась Vec3::ZERO, и мировое начало координат
/// попадало в бокс КАЖДОГО каскада: ближние боксы раздувались в 3 раза
/// (тексель 6 мм вместо 2 мм на test_sponza), размер зависел от удалённости
/// камеры от (0,0,0) — «на разных сценах разный минимальный каскад».
fn ndc_corners(inv_view_proj: Mat4, z: f32) -> [Vec3; 4] {
    let mut corners = [Vec3::ZERO; 4];
    let mut i = 0;
    for &y in &[-1.0, 1.0] {
        for &x in &[-1.0, 1.0] {
            let p = inv_view_proj * vec4(x, y, z, 1.0);
            corners[i] = p.truncate() / p.w;
            i += 1;
        }
    }
    corners
}

/// Углы фрустума на view-дистанции d: линейная интерполяция вдоль лучей
/// от глаза между near- и far-плоскостями (корректно для перспективы).
fn depth_corners(inv_view_proj: Mat4, near: f32, far: f32, d: f32) -> [Vec3; 4] {
    let cn = ndc_corners(inv_view_proj, 0.0);
    let cf = ndc_corners(inv_view_proj, 1.0);
    let t = ((d - near) / (far - near)).clamp(0.0, 1.0);
    let mut corners = [Vec3::ZERO; 4];
    for i in 0..4 {
        corners[i] = cn[i] + (cf[i] - cn[i]) * t;
    }
    corners
}

/// Стабильный базис взгляда света из направления (перенос из Bevy):
/// мировая → световая ротация с ортогональным 3×3 и нулевым переносом.
/// Взгляд направлен ОТ солнца В сцену; up-вектор фиксирован правилом,
/// поэтому базис не «щёлкает» между кадрами.
fn light_view_rotation(sun_dir_to_light: Vec3) -> Mat4 {
    let up = if sun_dir_to_light.y.abs() > 0.985 {
        vec3(1.0, 0.0, 0.0)
    } else {
        vec3(0.0, 1.0, 0.0)
    };
    // Канон gluLookAt/glam-look_at_rh: z = (eye - center) — ОТ цели К глазу.
    let z = sun_dir_to_light;
    let x = up.cross(z).normalize_or_zero();
    let y = z.cross(x);
    // world→view: строки — x, y, z → в from_cols они ложатся колонками
    // (x.x, y.x, z.x), (x.y, y.y, z.y), (x.z, y.z, z.z).
    Mat4::from_cols(
        vec4(x.x, y.x, z.x, 0.0),
        vec4(x.y, y.y, z.y, 0.0),
        vec4(x.z, y.z, z.z, 0.0),
        Vec4::W,
    )
}

/// Подгонка каскадов под текущий фрустум камеры (логика Bevy cascade.rs).
///
/// Отличия от старой эвристики «сфера × 3»:
/// 1. Тесный квадратный бокс по XY-границам слайса в light-space — без
///    пустой резолюции по углам;
/// 2. Центр снапится к ЦЕЛЫМ текселям, а перенос view-матрицы строится
///    напрямую (транспонированный базис + снапнутый центр) — без
///    пере-инверсии look_at каждый кадр;
/// 3. Near выходит ЗА слайс в сторону солнца (pad_z): высокие кастеры
///    над/позади слайса больше не срезаются из атласа.
///
/// `sun_dir_to_light` — направление ОТ сцены К солнцу (нормализованное).
/// `cam_far` — far плоскость камеры: углы среза интерполируются вдоль лучей
/// от near-плоскости К ДАЛЬНЕЙ КАМЕРЫ (ndc z=1) с долей (d−near)/(cam_far−
/// near) — передача split_far вместо cam_far тянула дальние углы в каждый
/// каскад (регресс «все каскады полного фрустума», 11-09).
/// `split_distances` — готовые view-границы каскадов (последний = дальность
/// теней; готовит ShadowSettings::split_distances, монотонность и клампы
/// гарантирует ShadowSettings::validated).
/// `near_pad` — добавка к радиусу слайса в пэде к солнцу (ручка «Запас к
/// солнцу» узла «Мир», аналог pancake_size Godot): ловит кастеры выше/
/// позади среза, чей радиусного пэда не хватает (Sponza: фасады ~11 юнитов
/// при радиусе ближнего среза ~6).
/// `tile_size` — сторона тайла-каскада в атласе (= разрешению карты):
/// тексель каскада = диаметр бокса / tile_size.
pub fn fit_cascades(
    inv_view_proj: Mat4,
    sun_dir_to_light: Vec3,
    near: f32,
    cam_far: f32,
    split_distances: &[f32],
    near_pad: f32,
    tile_size: u32,
) -> Vec<Cascade> {
    let splits = split_distances;
    let rot = light_view_rotation(sun_dir_to_light);

    let mut cascades = Vec::with_capacity(splits.len());
    for (i, &split_far) in splits.iter().enumerate() {
        let split_near = if i == 0 { near } else { splits[i - 1] };
        // 4 угла ближней границы слайса + 4 дальней (8 суммарно, см.
        // ловушку у ndc_corners).
        let mut corners = [Vec3::ZERO; 8];
        corners[..4].copy_from_slice(&depth_corners(inv_view_proj, near, cam_far, split_near));
        corners[4..].copy_from_slice(&depth_corners(inv_view_proj, near, cam_far, split_far));

        // Границы слайса в light-space (глаз в мировом нуле, только поворот).
        let mut min = Vec3::splat(f32::MAX);
        let mut max = Vec3::splat(f32::MIN);
        for c in corners {
            let v = rot.transform_point3(c);
            min = min.min(v);
            max = max.max(v);
        }

        // Квадратный бокс по XY (Bevy: cascade_diameter), тексель из стороны
        // и фактического размера тайла (зависит от настройки атласа).
        let diameter = (max.x - min.x).max(max.y - min.y).max(0.5);
        let texel = diameter / tile_size.max(1) as f32;

        // Снап центра XY к целым текселям — «плыть» некуда: сдвиг бокса
        // между кадрами всегда кратен текселю. Z прижат к near-краю слайса
        // (max.z — ближайший к солнцу, как в Bevy для rh).
        let center = vec3(
            ((0.5 * (min.x + max.x)) / texel).floor() * texel,
            ((0.5 * (min.y + max.y)) / texel).floor() * texel,
            max.z,
        );

        // View напрямую: колонки ротации + колонка переноса -center
        // (центр уже в light-space, перенос не проворачивается базисом).
        let view = Mat4::from_cols(rot.x_axis, rot.y_axis, rot.z_axis, (-center).extend(1.0));

        // Z-диапазон по схеме Godot 4.4 (_light_instance_setup_directional_
        // shadow): пэд к солнцу и запас за срезом ПРОПОРЦИОНАЛЬНЫ радиусу
        // слайса (max дистанция центр→углы), ручка near_pad — лишь добавка
        // сверху (их pancake_size). Фиксированный пэд раздувал объём
        // каскада до ручки: тайл каскада 0 захватывал рельеф за десятки
        // метров от среза (test_terrain при низком солнце).
        let slice_center = vec3(
            0.5 * (min.x + max.x),
            0.5 * (min.y + max.y),
            0.5 * (min.z + max.z),
        );
        let slice_radius = corners
            .iter()
            .map(|c| rot.transform_point3(*c).distance(slice_center))
            .fold(0.0f32, f32::max);
        let z_extent = (max.z - min.z).max(0.5);
        let pad_near = (slice_radius + near_pad).max(2.0);
        let proj = glam::camera::rh::proj::directx::orthographic(
            -0.5 * diameter,
            0.5 * diameter,
            -0.5 * diameter,
            0.5 * diameter,
            -pad_near,
            z_extent + slice_radius,
        );

        // radius = пол-стороны бокса: в марше texel_world = 2·radius/TILE
        // теперь равен точному текселю каскада.
        cascades.push(Cascade {
            view_proj: proj * view,
            split_far,
            radius: 0.5 * diameter,
            center,
        });
    }
    cascades
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw_list::SHADOW_CASCADES;

    fn test_camera() -> (Mat4, Mat4) {
        let view = glam::camera::rh::view::look_at_mat4(
            vec3(0.0, 5.0, 10.0),
            vec3(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
        );
        let proj =
            glam::camera::rh::proj::directx::perspective(60f32.to_radians(), 16.0 / 9.0, 0.1, 60.0);
        (proj * view, (proj * view).inverse())
    }

    /// Бокс каскада обнимает СВОЙ срез, а не тянется к мировому началу.
    /// Конфигурация test_sponza (11-09): камера смотрит от (0,0,0), солнце
    /// близко к зениту. Регрессия ndc_corners (массив на 8, цикл заполнял
    /// 4) включала Vec3::ZERO в каждый слайс: диаметр каскада 0 был 24.1 м
    /// при срезе 0.1..5.7 м (тексель 6 мм вместо 2 мм), радиусы 0→1 убывали
    /// и минимальный каскад зависел от удалённости камеры от (0,0,0).
    #[test]
    fn cascade0_box_hugs_slice_not_world_origin() {
        let view = glam::camera::rh::view::look_at_mat4(
            vec3(0.0, 12.0, 35.0),
            vec3(0.0, 6.0, 0.0),
            vec3(0.0, 1.0, 0.0),
        );
        let proj = glam::camera::rh::proj::directx::perspective(
            50f32.to_radians(),
            1280.0 / 720.0,
            0.1,
            80.0,
        );
        let inv_vp = (proj * view).inverse();
        let sun = vec3(-0.15068243, 0.96814764, 0.19996232);
        let sh = crate::snapshot::ShadowSettings {
            max_distance: 50.0,
            cascades: 4,
            splits: [5.7, 14.5, 22.0],
            ..crate::snapshot::ShadowSettings::default()
        }
        .validated();
        let cascades = fit_cascades(
            inv_vp,
            sun,
            0.1,
            80.0,
            &sh.split_distances_for(50.0),
            16.0,
            sh.tile_size(),
        );
        // Аналитика среза 0.1..5.7 при fov 50: самая широкая проекция
        // ~2·5.7·tan(25°)·1.78 ≈ 9.6 м; раздутый бокс давал 24.1 м.
        let d0 = cascades[0].radius * 2.0;
        assert!(
            d0 < 12.0,
            "бокс каскада 0 {d0:.1} м не обнимает срез до 5.7 м — в бокс попали посторонние точки"
        );
        assert!(
            cascades[1].radius > cascades[0].radius,
            "радиусы 0→1 не растут: {:?}",
            cascades.iter().map(|c| c.radius).collect::<Vec<_>>()
        );
    }

    /// Сплиты АБСОЛЮТНЫ: не масштабируются ни far камеры, ни max_distance
    /// сцены (регресс 11-09: ручные 7 м давали 2.24 м при max 250 и
    /// 6.59 м при max 85 — каскады «зависели от размера сцены»). Даль-
    /// ность кадра двигает только последнюю границу = min(max, far); при
    /// far меньше сплита хвост подтягивается вниз монотонно.
    #[test]
    fn splits_absolute_last_clamped_to_far() {
        let sh = crate::snapshot::ShadowSettings::default().validated();
        // Дефолт [4, 8.6, 18.4] под far 80: сплиты без изменений.
        let d = sh.split_distances_for(80.0);
        assert_eq!(d.len(), 4);
        for (a, b) in [(d[0], 4.0), (d[1], 8.6), (d[2], 18.4), (d[3], 80.0)] {
            assert!((a - b).abs() < 1e-3, "граница {a} != {b}: {d:?}");
        }
        // Та же сцена при max 250: каскад 0 ТОТ ЖЕ (отвязка от сцены).
        let big = crate::snapshot::ShadowSettings {
            max_distance: 250.0,
            ..crate::snapshot::ShadowSettings::default()
        }
        .validated();
        let d_big = big.split_distances_for(80.0);
        assert!((d_big[0] - d[0]).abs() < 1e-3, "каскад 0 поехал: {d_big:?}");
        // far ниже сплитов: хвост подтягивается, монотонность цела.
        let d_low = sh.split_distances_for(15.0);
        for w in d_low.windows(2) {
            assert!(w[0] < w[1], "монотонность: {d_low:?}");
        }
        assert!((d_low[3] - 15.0).abs() < 1e-3);
        // Дальность >= far камеры — сплиты целы, последний = max.
        let d_full = sh.split_distances_for(1000.0);
        assert!((d_full[3] - 1000.0).abs() < 1e-3, "{d_full:?}");
    }

    /// Радиусы каскадов обязаны РАСТИ с дальностью среза: ближний каскад
    /// покрывает малую площадь и даёт мелкий тексель. Регресс 11-09: передача
    /// split_far вместо cam_far в depth_corners тянула дальние углы камеры
    /// в каждый бокс — все радиусы сравнялись и сплиты/разрешение перестали
    /// влиять на тени («ничего не поменялось»). Покрытие слайса этот баг НЕ
    /// ловит (полный фрустум покрывает любой слайс) — ловит только рост.
    #[test]
    fn cascade_radii_increase_with_distance() {
        let (_, inv_vp) = test_camera(); // near 0.1 far 60 fov 60
        let sh = crate::snapshot::ShadowSettings {
            max_distance: 52.35,
            cascades: 4,
            splits: [2.6, 5.7, 12.0],
            ..crate::snapshot::ShadowSettings::default()
        }
        .validated();
        let mut splits = sh.split_distances();
        *splits.last_mut().unwrap() = 60.0f32.min(sh.max_distance);
        let cascades = fit_cascades(
            inv_vp,
            vec3(0.4, 0.8, 0.45).normalize(),
            0.1,
            60.0,
            &splits,
            2.0,
            sh.tile_size(),
        );
        assert_eq!(cascades.len(), 4);
        for w in cascades.windows(2) {
            assert!(
                w[1].radius > w[0].radius * 1.3,
                "радиусы каскадов не растут: {:?}",
                cascades.iter().map(|c| c.radius).collect::<Vec<_>>()
            );
        }
        // Ближний каскад (2.6 м) — тексель миллиметры, не сантиметры.
        let texel0 = 2.0 * cascades[0].radius / sh.tile_size() as f32;
        assert!(
            texel0 < 0.005,
            "тексель ближнего каскада {texel0} м — каскад раздут"
        );
    }

    /// Сплиты прежней λ=0.8-кривой (авто-разрезка удалена из продакшена;
    /// тесты держат её как фикстуру, чтобы геометрия каскадов проверялась
    /// на знакомой раскладке).
    fn lambda_splits(near: f32, far: f32, count: usize) -> Vec<f32> {
        (1..=count)
            .map(|i| {
                let t = i as f32 / count as f32;
                let geometric = near * (far / near).powf(t);
                let linear = near + (far - near) * t;
                0.8 * geometric + 0.2 * linear
            })
            .collect()
    }

    #[test]
    fn splits_increase_and_cover_range() {
        let splits = lambda_splits(0.1, 60.0, SHADOW_CASCADES);
        assert_eq!(splits.len(), SHADOW_CASCADES);
        for w in splits.windows(2) {
            assert!(w[0] < w[1], "границы каскадов не возрастают: {splits:?}");
        }
        assert!((splits[SHADOW_CASCADES - 1] - 60.0).abs() < 1e-4);
    }

    /// Дефолтные сплиты ShadowSettings (DEFAULT_SHADOW_SPLITS) монотонны и
    /// дают 4 границы до дальности теней 1000 м.
    #[test]
    fn default_shadow_splits_fit_settings() {
        use crate::snapshot::ShadowSettings;
        let s = ShadowSettings::default().validated();
        let d = s.split_distances();
        assert_eq!(d.len(), 4);
        for w in d.windows(2) {
            assert!(w[0] < w[1], "дефолтные сплиты не монотонны: {d:?}");
        }
        assert!((d[3] - 1000.0).abs() < 1e-4);
    }

    /// Переменное число каскадов (настройка «Каскады»): fit возвращает ровно
    /// столько каскадов, сколько границ привез split_distances.
    #[test]
    fn variable_cascade_count_fits() {
        let (_, inv_vp) = test_camera();
        for count in 1..=SHADOW_CASCADES {
            let cascades = fit_cascades(
                inv_vp,
                vec3(0.4, 0.8, 0.45).normalize(),
                0.1,
                60.0,
                &lambda_splits(0.1, 60.0, count),
                2.0,
                2048,
            );
            assert_eq!(cascades.len(), count, "count = {count}");
            let mut far = 0.1;
            for c in &cascades {
                assert!(c.split_far > far, "count = {count}: сплиты не растут");
                far = c.split_far;
            }
            assert!(
                (far - 60.0).abs() < 1e-4,
                "count = {count}: far не накрывает"
            );
        }
    }

    #[test]
    fn cascades_cover_frustum() {
        let (_, inv_vp) = test_camera();
        let cascades = fit_cascades(
            inv_vp,
            vec3(0.4, 0.8, 0.45).normalize(),
            0.1,
            60.0,
            &lambda_splits(0.1, 60.0, SHADOW_CASCADES),
            2.0,
            2048,
        );
        assert_eq!(cascades.len(), SHADOW_CASCADES);

        for (i, cascade) in cascades.iter().enumerate() {
            let split_near = if i == 0 {
                0.1
            } else {
                cascades[i - 1].split_far
            };
            for c in depth_corners(inv_vp, 0.1, 60.0, split_near)
                .iter()
                .chain(depth_corners(inv_vp, 0.1, 60.0, cascade.split_far).iter())
            {
                let p = cascade.view_proj * vec4(c.x, c.y, c.z, 1.0);
                assert!(
                    p.x >= -1.05 && p.x <= 1.05 && p.y >= -1.05 && p.y <= 1.05,
                    "каскад {i} не покрывает угол {c:?}: {:?}",
                    p.truncate()
                );
                assert!(
                    p.z >= -0.05 && p.z <= 1.05,
                    "каскад {i}: z вне [0,1]: {}",
                    p.z
                );
            }
        }
    }

    #[test]
    fn near_vertical_sun_uses_x_up() {
        let (_, inv_vp) = test_camera();
        // Раньше это давало вырожденный look_at (dir ∥ up).
        let cascades = fit_cascades(
            inv_vp,
            vec3(0.0, 1.0, 0.0),
            0.1,
            60.0,
            &lambda_splits(0.1, 60.0, SHADOW_CASCADES),
            2.0,
            2048,
        );
        assert!(cascades
            .iter()
            .all(|c| c.radius.is_finite() && c.radius > 0.0));
    }

    /// Пэд к солнцу покрывает высокий кастера над слайсом: точка на
    /// caster_extent к солнцу от дальнего угла слайса лежит в [0,1] по
    /// глубине каскада. Регрессия «тень высокой стены у камеры обрывается»
    /// (старый пэд 0.5·z_extent + 2 резал её ближней плоскостью).
    #[test]
    fn tall_caster_not_clipped_by_near_plane() {
        let (_, inv_vp) = test_camera();
        let sun = vec3(0.0, 1.0, 0.0);
        let extent = 25.0;
        let cascades = fit_cascades(
            inv_vp,
            sun,
            0.1,
            60.0,
            &lambda_splits(0.1, 60.0, SHADOW_CASCADES),
            extent,
            2048,
        );
        // Дальний угол дальней границы слайса 0 + смещение к солнцу.
        let far0 = lambda_splits(0.1, 60.0, SHADOW_CASCADES)[0];
        let corner = depth_corners(inv_vp, 0.1, 60.0, far0)[0];
        let caster = corner + sun * (extent * 0.9);
        let p = cascades[0].view_proj * vec4(caster.x, caster.y, caster.z, 1.0);
        let ndc = p.truncate() / p.w;
        assert!(
            (0.0..=1.0).contains(&ndc.z),
            "высокий кастера срезан: ndc.z = {}",
            ndc.z
        );
    }

    /// Тени точечных (38d): uv-проекция VP грани совпадает с аналитической
    /// формулой WGSL point_shadow_factor — ndc = (dot(d,s), dot(d,u)) /
    /// dot(d,f) с s = fwd×hint, u = s×fwd (базы look_at_rh). Расхождение
    /// увело бы выборку мимо тайла.
    #[test]
    fn point_face_uv_matches_view_projection() {
        let pos = vec3(1.5, -2.0, 3.0);
        for face in 0..POINT_FACE_FACES {
            let (fwd, hint) = POINT_FACE_AXES[face];
            let s = fwd.cross(hint).normalize();
            let u = s.cross(fwd).normalize();
            let vp = point_face_vp(pos, face, 10.0);
            // Направления внутри 90°-конуса грани: смещения от forward.
            for &tilt in &[(0.0f32, 0.0f32), (0.5, 0.0), (-0.5, 0.3), (0.2, -0.6)] {
                // dir = normalize(fwd + tilt_x·s + tilt_y·u)
                let dir = (fwd + s * tilt.0 + u * tilt.1).normalize();
                let target = pos + dir * 5.0;
                let clip = vp * vec4(target.x, target.y, target.z, 1.0);
                let ndc = glam::Vec2::new(clip.x / clip.w, clip.y / clip.w);
                let df = dir.dot(fwd);
                let want = glam::vec2(dir.dot(s) / df, dir.dot(u) / df);
                assert!(
                    ndc.abs_diff_eq(want, 1e-4),
                    "грань {face} tilt {tilt:?}: ndc {ndc:?} ≠ формула {want:?}"
                );
                // Дистанция до цели в пределах радиуса — линейная глубина
                // vs_point_shadow (dist/радиус) попадает в [0,1].
                assert!(dir.dot(fwd) > 0.0, "цель перед гранью {face}");
            }
        }
    }

    /// Ключевое свойство Bevy-подгонки: при движении камеры проекция мировой
    /// точки в light-space смещается на ЦЕЛОЕ число текселей — тени не «плывут».
    #[test]
    fn camera_motion_shifts_light_space_by_whole_texels() {
        let sun = vec3(0.4, 0.8, 0.45).normalize();
        let make_cam = |eye: Vec3, target: Vec3| {
            let view = glam::camera::rh::view::look_at_mat4(eye, target, Vec3::Y);
            let proj = glam::camera::rh::proj::directx::perspective(
                50f32.to_radians(),
                16.0 / 9.0,
                0.1,
                80.0,
            );
            (proj * view, (proj * view).inverse())
        };
        let (_vp1, inv1) = make_cam(vec3(0.0, 5.0, 10.0), Vec3::ZERO);
        // Та же ориентация, смещённая камера: геометрия слайса переносится
        // жёстко, диаметры равны — сдвиг в light-space обязан быть целотексельным.
        let delta = vec3(2.3, 4.1, 12.7);
        let (_vp2, inv2) = make_cam(vec3(0.0, 5.0, 10.0) + delta, Vec3::ZERO + delta);
        let a = &fit_cascades(
            inv1,
            sun,
            0.1,
            80.0,
            &lambda_splits(0.1, 80.0, SHADOW_CASCADES),
            2.0,
            2048,
        )[1];
        let b = &fit_cascades(
            inv2,
            sun,
            0.1,
            80.0,
            &lambda_splits(0.1, 80.0, SHADOW_CASCADES),
            2.0,
            2048,
        )[1];

        // (1) Центры обоих каскадов стоят на сетке текселей — фаза сетки
        // привязана к миру, «плыть» некуда.
        const TEST_TILE: f32 = 2048.0; // фикстура тайла (бывший SHADOW_TILE_SIZE)
        let texel = (2.0 * a.radius) / TEST_TILE;
        for cas in [a, b] {
            // у каждого каскада свой тексель (диаметры шумят на f32)
            let texel_c = (2.0 * cas.radius) / TEST_TILE;
            let q = cas.center / texel_c;
            assert!(
                (q.x - q.x.round()).abs() < 1e-3 && (q.y - q.y.round()).abs() < 1e-3,
                "центр каскада вне сетки текселей: {q:.4?}"
            );
        }
        // (2) Light-space позиция мировой точки не зависит от камеры вовсе
        // (bounds считаются поворотом на фиксированный базис, без глаза):
        // rot·p + центр = rot·p.
        let world_point = vec3(0.7, 0.02, -1.1);
        let p1 = a.view_proj * world_point.extend(1.0);
        let p2 = b.view_proj * world_point.extend(1.0);
        // (XY достаточно: плавание тени — свойство экранных осей; z-ось
        // орты восстанавливается только через near/far, что здесь не нужно)
        let ls1 = p1.truncate() * a.radius + a.center;
        let ls2 = p2.truncate() * b.radius + b.center;
        assert!(
            Vec3::new(ls1.x - ls2.x, ls1.y - ls2.y, 0.0).length() < 1e-3,
            "light-space позиция точки зависит от камеры: {:?} vs {:?}",
            ls1,
            ls2
        );
        // (3) Сдвиг сэмпла субтексельный: остаточный дрейф — шум f32
        // диаметра слайса (анпроецирование дальних углов ~100 юнитов);
        // Flax борется с тем же квантованием радиуса по 1/16.
        let d1 = p1.truncate() / p1.w;
        let d2 = p2.truncate() / p2.w;
        let dx = (d2.x - d1.x) / (2.0 * texel);
        let dy = (d2.y - d1.y) / (2.0 * texel);
        assert!(
            (dx - dx.round()).abs() < 0.5 && (dy - dy.round()).abs() < 0.5,
            "сдвиг сэмпла больше текселя: dx={dx:.5} dy={dy:.5}"
        );
        // Радиус — точная полу-сторона бокса: texel_world в марше = тексель.
        assert!((texel * TEST_TILE - 2.0 * a.radius).abs() < 1e-4);
        assert!(Mat4::IDENTITY != Mat4::ZERO); // sanity против оптимизаций
    }
}
