//! Каскадные тени направленного света (фаза 1).
//!
//! Ортографические каскады подгоняются под срезы фрустума (Unigine),
//! с тексель-снаппингом в light-space против мерцания при движении камеры.
//! Число каскадов — аргумент fit_cascades (настройка 1..=4; максимум —
//! draw_list::SHADOW_CASCADES, тайлы атласа 2×2).

use glam::{dvec4, vec3, vec4, DMat4, DVec3, Mat4, Vec3, Vec4};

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
#[cfg(test)]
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
#[cfg(test)]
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

const CASCADE_BLEND_START: f64 = 0.85;

/// Intersect the lateral frustum planes with z = -depth in camera space.
/// This uses only the clean projection, not inverse(P*V) or far-plane division.
fn view_slice_corners(proj: DMat4, depth: f64) -> [DVec3; 4] {
    let z = -depth;
    let clip_w = proj.row(3);
    std::array::from_fn(|i| {
        let nx = if i & 1 == 0 { -1.0 } else { 1.0 };
        let ny = if i & 2 == 0 { -1.0 } else { 1.0 };
        let x = proj.row(0) - nx * clip_w;
        let y = proj.row(1) - ny * clip_w;
        let rhs_x = -(x.z * z + x.w);
        let rhs_y = -(y.z * z + y.w);
        let inv_det = (x.x * y.y - x.y * y.x).recip();
        DVec3::new(
            (rhs_x * y.y - rhs_y * x.y) * inv_det,
            (x.x * rhs_y - y.x * rhs_x) * inv_det,
            z,
        )
    })
}

/// Minimum axial sphere for symmetric perspective/ortho, with actual corner
/// distances used for the radius so off-axis projections stay conservative.
fn view_slice_sphere(proj: DMat4, near: f64, far: f64) -> (DVec3, f64) {
    let a = view_slice_corners(proj, near);
    let b = view_slice_corners(proj, far);
    let center = |plane: &[DVec3; 4]| plane.iter().copied().sum::<DVec3>() * 0.25;
    let span_sq = |plane: &[DVec3; 4], c| {
        plane
            .iter()
            .map(|p| p.distance_squared(c))
            .fold(0.0, f64::max)
    };
    let ca = center(&a);
    let cb = center(&b);
    let length_sq = ca.distance_squared(cb);
    let t = if length_sq > 1e-20 {
        (0.5 * (1.0 + (span_sq(&b, cb) - span_sq(&a, ca)) / length_sq)).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let center = ca.lerp(cb, t);
    let radius = span_sq(&a, center).max(span_sq(&b, center)).sqrt();
    (center, radius)
}

/// Fit directional cascades to a fixed-size sphere per view slice. Translation
/// and camera rotation do not change the shadow texel size. Use the clean
/// camera projection and fit every cascade on the same world-anchored lattice.
pub fn fit_cascades(
    camera: &crate::snapshot::CameraSnapshot,
    sun_dir_to_light: Vec3,
    split_distances: &[f32],
    near_pad: f32,
    tile_size: u32,
) -> Vec<Cascade> {
    let view_to_world = camera.inv_view.as_dmat4();
    let proj = camera.proj.as_dmat4();
    let world_to_light = light_view_rotation(sun_dir_to_light).as_dmat4();
    let eye = camera.position.as_dvec3();
    let tile = f64::from(tile_size.max(4));
    let first_near = f64::from(camera.near);

    let mut cascades = Vec::with_capacity(split_distances.len());
    let mut prev_near = first_near;
    let mut near = first_near;
    for &split_far in split_distances {
        let far = f64::from(split_far);
        // The previous cascade blends into this tile before their nominal
        // split. Fit that overlap too; shaders still see the original splits.
        let overlap_near = prev_near + (near - prev_near) * CASCADE_BLEND_START;
        let (local_center, receiver_radius) = view_slice_sphere(proj, overlap_near, far);
        let light_center =
            world_to_light.transform_vector3(eye + view_to_world.transform_vector3(local_center));
        // Reserve one texel on each side for nearest-center snap (<= half a
        // texel per axis) and the bilinear PCF taps at the receiver boundary.
        let radius = f64::from((receiver_radius.max(0.25) * tile / (tile - 2.0)) as f32);
        let texel = 2.0 * radius / tile;
        let center = (light_center / texel).round() * texel;

        // The old AABB-centered caster pad radius was bounded by sqrt(3)
        // times the receiver sphere radius (each AABB half extent <= radius).
        // Keep that coverage with a fixed-depth slab and snap its Z origin too.
        let pad = receiver_radius * 3.0_f64.sqrt();
        let depth_radius = receiver_radius + texel;
        let z_near = depth_radius + (pad + f64::from(near_pad)).max(2.0);
        let z_far = depth_radius + pad;
        let inv_depth = (z_near + z_far).recip();
        let clip = DMat4::from_cols(
            dvec4(radius.recip(), 0.0, 0.0, 0.0),
            dvec4(0.0, radius.recip(), 0.0, 0.0),
            dvec4(0.0, 0.0, -inv_depth, 0.0),
            dvec4(0.0, 0.0, z_near * inv_depth, 1.0),
        );
        let mut light_view = world_to_light;
        light_view.w_axis = (-center).extend(1.0);
        cascades.push(Cascade {
            view_proj: (clip * light_view).as_mat4(),
            split_far,
            radius: radius as f32,
            center: center.as_vec3(),
        });
        prev_near = near;
        near = far;
    }
    cascades
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::draw_list::SHADOW_CASCADES;

    #[test]
    #[ignore = "requires a physical GPU"]
    fn grazing_receiver_preserves_plane_and_close_blockers() {
        use wgpu::*;
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
            power_preference: PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("rendering adapter");
        assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&DeviceDescriptor::default()))
                .expect("rendering device");
        let mut source =
            crate::resources::resolve_imports(include_str!("../../../shaders/csm_visibility.wgsl"));
        source.push_str(
            r#"
@group(0) @binding(0) var<storage, read_write> classified: array<u32, 4>;
@compute @workgroup_size(4)
fn cs_test(@builtin(global_invocation_id) id: vec3u) {
    // At |N.L|=.018, a tap .96 projected texels down the ramp. The normal
    // bias is .7 texels, one texel is 2.5 mm, depth is in metres.
    let tap_delta = -0.96 * 0.0025;
    let normal_offset = 0.7 * 0.0025;
    let raw_same_plane = -(tap_delta + normal_offset) / 0.018;
    let g = CsmGrazing(CSM_GRAZING_COS / CSM_LEGACY_PLANE_COS,
                       CSM_GRAZING_COS / 0.018, normal_offset / 0.018);
    let delta = tap_delta / CSM_GRAZING_COS;
    let genuine_gap = array<f32, 4>(0.0, 0.001, 0.005, 0.015)[id.x];
    let threshold = csm_grazing_threshold(g, delta, 0.0002);
    classified[id.x] = u32(raw_same_plane + genuine_gap + threshold > 0.0003);
}
"#,
        );
        let shader = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("CSM grazing receiver test"),
            source: ShaderSource::Wgsl(source.into()),
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            entry_point: Some("cs_test"),
            module: &shader,
            layout: None,
            compilation_options: Default::default(),
            label: None,
            cache: None,
        });
        let make_buffer = |usage| {
            device.create_buffer(&BufferDescriptor {
                label: None,
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        let out = make_buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
        let mapped = make_buffer(BufferUsages::MAP_READ | BufferUsages::COPY_DST);
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[BindGroupEntry {
                binding: 0,
                resource: out.as_entire_binding(),
            }],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out, 0, &mapped, 0, 16);
        queue.submit([encoder.finish()]);
        let slice = mapped.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let data = slice.get_mapped_range().unwrap();
        let classified: Vec<u32> = data
            .chunks_exact(4)
            .map(|p| u32::from_le_bytes(p.try_into().unwrap()))
            .collect();
        assert_eq!(classified, [0, 1, 1, 1]);
    }

    fn make_camera(view: Mat4, proj: Mat4, near: f32, far: f32) -> crate::snapshot::CameraSnapshot {
        let inv_view = view.inverse();
        let view_proj = proj * view;
        crate::snapshot::CameraSnapshot {
            position: inv_view.w_axis.truncate(),
            view,
            inv_view,
            proj,
            view_proj,
            inv_view_proj: view_proj.inverse(),
            near,
            far,
        }
    }

    fn test_camera() -> crate::snapshot::CameraSnapshot {
        let view = glam::camera::rh::view::look_at_mat4(
            vec3(0.0, 5.0, 10.0),
            vec3(0.0, 0.0, 0.0),
            Vec3::Y,
        );
        let proj =
            glam::camera::rh::proj::directx::perspective(60f32.to_radians(), 16.0 / 9.0, 0.1, 60.0);
        make_camera(view, proj, 0.1, 60.0)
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
        let camera = make_camera(view, proj, 0.1, 80.0);
        let sun = vec3(-0.15068243, 0.96814764, 0.19996232);
        let sh = crate::snapshot::ShadowSettings {
            max_distance: 50.0,
            cascades: 4,
            splits: [5.7, 14.5, 22.0],
            ..crate::snapshot::ShadowSettings::default()
        }
        .validated();
        let cascades = fit_cascades(
            &camera,
            sun,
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
        let camera = test_camera(); // near 0.1 far 60 fov 60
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
            &camera,
            vec3(0.4, 0.8, 0.45).normalize(),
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
        let camera = test_camera();
        for count in 1..=SHADOW_CASCADES {
            let cascades = fit_cascades(
                &camera,
                vec3(0.4, 0.8, 0.45).normalize(),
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
        let camera = test_camera();
        let cascades = fit_cascades(
            &camera,
            vec3(0.4, 0.8, 0.45).normalize(),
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
            for c in depth_corners(camera.inv_view_proj, 0.1, 60.0, split_near)
                .iter()
                .chain(depth_corners(camera.inv_view_proj, 0.1, 60.0, cascade.split_far).iter())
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
        let camera = test_camera();
        // Раньше это давало вырожденный look_at (dir ∥ up).
        let cascades = fit_cascades(
            &camera,
            vec3(0.0, 1.0, 0.0),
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
        let camera = test_camera();
        let sun = vec3(0.0, 1.0, 0.0);
        let extent = 25.0;
        let cascades = fit_cascades(
            &camera,
            sun,
            &lambda_splits(0.1, 60.0, SHADOW_CASCADES),
            extent,
            2048,
        );
        // Дальний угол дальней границы слайса 0 + смещение к солнцу.
        let far0 = lambda_splits(0.1, 60.0, SHADOW_CASCADES)[0];
        let corner = depth_corners(camera.inv_view_proj, 0.1, 60.0, far0)[0];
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

    #[test]
    fn motion_and_rotation_keep_the_same_texel_lattice() {
        let sun = vec3(0.253132, 0.573576, 0.779060).normalize();
        let tile = 4096;
        let eye = vec3(107.4487, 1.4854, -21.28318);
        let point = vec3(107.65, 1.1, -22.6);
        let splits = [6.2, 18.0, 30.0, 45.0];
        let projs = [
            glam::camera::rh::proj::directx::perspective(
                50f32.to_radians(),
                16.0 / 9.0,
                0.1,
                500.0,
            ),
            glam::camera::rh::proj::directx::orthographic(-8.0, 8.0, -4.5, 4.5, 0.1, 500.0),
        ];
        for proj in projs {
            let at = |i| {
                let t = i as f32 / 120.0;
                let here = eye + Vec3::Y.cross(sun).normalize() * (t * 0.003) + sun * (t * 0.012);
                let heading = (t * 2.0).to_radians();
                let forward = vec3(heading.sin(), -0.3, -heading.cos());
                let view = glam::camera::rh::view::look_at_mat4(here, here + forward, Vec3::Y);
                let camera = make_camera(view, proj, 0.1, 500.0);
                fit_cascades(&camera, sun, &splits, 256.0, tile)
            };
            let baseline = at(0);
            let mut last = baseline.clone();
            for i in 1..=120 {
                let now = at(i);
                for ((a, before), after) in baseline.iter().zip(&last).zip(&now) {
                    assert_eq!(a.radius.to_bits(), after.radius.to_bits());
                    for j in 0..3 {
                        assert_eq!(a.view_proj.col(j), after.view_proj.col(j), "scale drift");
                    }
                    let shift = after.view_proj.project_point3(point)
                        - before.view_proj.project_point3(point);
                    let texel = 2.0 * after.radius / tile as f32;
                    let z_scale = after.view_proj.row(2).truncate().length();
                    let steps = vec3(
                        shift.x * tile as f32 * 0.5,
                        shift.y * tile as f32 * 0.5,
                        shift.z / (z_scale * texel),
                    );
                    let error = (steps - steps.round()).abs();
                    assert!(error.max_element() < 0.015, "subtexel drift {error:?}");
                }
                last = now;
            }
        }
    }

    #[test]
    fn cascade_bounds_cover_overlap_and_conservative_caster_pad() {
        let sun = vec3(0.4, 0.8, 0.45).normalize();
        let proj =
            glam::camera::rh::proj::directx::perspective(65f32.to_radians(), 16.0 / 9.0, 0.1, 60.0);
        let mut off_axis = proj;
        off_axis.z_axis.x = 0.2;
        off_axis.z_axis.y = -0.1;
        let tiles = [128, 4096];
        let splits = [5.0, 12.0, 29.0, 56.0];
        for tile in tiles {
            for yaw in [0.0f32, 0.7, 1.26, 3.11, 5.3] {
                let eye = vec3(107.0, 8.0, -81.0);
                let look = vec3(yaw.sin(), -0.19, yaw.cos());
                let view = glam::camera::rh::view::look_at_mat4(eye, eye + look, Vec3::Y);
                let cam = make_camera(view, off_axis, 0.1, 60.0);
                let cas = fit_cascades(&cam, sun, &splits, 32.0, tile);
                let mut prev_near = cam.near as f64;
                let mut near = prev_near;
                for c in cas {
                    let overlap = prev_near + (near - prev_near) * CASCADE_BLEND_START;
                    let proj = cam.proj.as_dmat4();
                    let view_to_world = cam.inv_view.as_dmat4();
                    let far = c.split_far as f64;
                    let nominal = view_slice_corners(proj, near)
                        .into_iter()
                        .chain(view_slice_corners(proj, far));
                    let rot = light_view_rotation(sun).as_dmat4();
                    let points: Vec<_> = nominal
                        .map(|p| rot.transform_point3(view_to_world.transform_point3(p)))
                        .collect();
                    let lo = points
                        .iter()
                        .fold(DVec3::splat(f64::INFINITY), |a, v| a.min(*v));
                    let hi = points
                        .iter()
                        .fold(DVec3::splat(f64::NEG_INFINITY), |a, v| a.max(*v));
                    let old_pad = points
                        .iter()
                        .map(|p| p.distance((lo + hi) * 0.5))
                        .fold(0.0, f64::max);
                    let coverage = view_slice_corners(proj, overlap)
                        .into_iter()
                        .chain(view_slice_corners(proj, far));
                    for col in coverage {
                        let corner = view_to_world.transform_point3(col).as_vec3();
                        for amount in [0.0, old_pad as f32 + 32.0, -(old_pad as f32)] {
                            let p = c.view_proj.project_point3(corner + sun * amount);
                            assert!(
                                p.x.abs() <= 1.0 && p.y.abs() <= 1.0,
                                "missing tile coverage: {p:?}"
                            );
                            assert!((0.0..=1.0).contains(&p.z), "missing caster depth: {p:?}");
                        }
                    }
                    prev_near = near;
                    near = far;
                }
            }
        }
    }

    #[test]
    fn cascade_blend_start_matches_shader() {
        let source = include_str!("../../../shaders/csm_visibility.wgsl");
        assert!(source.contains(&format!(
            "const CSM_BLEND_START: f32 = {CASCADE_BLEND_START};"
        )));
    }
}
