//! Каскадные тени направленного света (фаза 1).
//!
//! 4 ортографических каскада подгоняются под срезы фрустума (Unigine),
//! с тексель-снаппингом в light-space против мерцания при движении камеры.

use glam::{Mat4, Vec3, vec3, vec4};

use crate::draw_list::SHADOW_CASCADES;

/// Размер атласа теней (2×2 тайла по 2048; фаза 5b: выше разрешение —
/// точнее поле дистанций для рей-марча полутеней).
pub const SHADOW_ATLAS_SIZE: u32 = 4096;
/// Размер одного тайла-каскада в атласе.
pub const SHADOW_TILE_SIZE: u32 = SHADOW_ATLAS_SIZE / 2;

/// Один каскад: матрица light→clip (z в [0,1]) и данные для биаса.
#[derive(Clone, Copy, Debug)]
pub struct Cascade {
    pub view_proj: Mat4,
    /// Дальняя граница каскада в пространстве вида (положительная дистанция).
    pub split_far: f32,
    /// Радиус описанной сферы каскада в мире (для normal-offset биаса).
    pub radius: f32,
}

/// Практическая схема разрезки фрустума (ближе к геометрической).
fn split_distances(near: f32, far: f32, count: usize) -> Vec<f32> {
    let lambda = 0.8;
    (1..=count)
        .map(|i| {
            let t = i as f32 / count as f32;
            let geometric = near * (far / near).powf(t);
            let linear = near + (far - near) * t;
            let d = lambda * geometric + (1.0 - lambda) * linear;
            d.clamp(near, far)
        })
        .collect()
}

/// Углы NDC-плоскости (z ∈ [0,1], wgpu/directx-стиль).
fn ndc_corners(inv_view_proj: Mat4, z: f32) -> [Vec3; 8] {
    let mut corners = [Vec3::ZERO; 8];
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
fn depth_corners(inv_view_proj: Mat4, near: f32, far: f32, d: f32) -> [Vec3; 8] {
    let cn = ndc_corners(inv_view_proj, 0.0);
    let cf = ndc_corners(inv_view_proj, 1.0);
    let t = ((d - near) / (far - near)).clamp(0.0, 1.0);
    let mut corners = [Vec3::ZERO; 8];
    for i in 0..8 {
        corners[i] = cn[i] + (cf[i] - cn[i]) * t;
    }
    corners
}

/// Подгонка каскадов под текущий фрустум камеры.
///
/// `sun_dir_to_light` — направление ОТ сцены К солнцу (нормализованное).
pub fn fit_cascades(
    inv_view_proj: Mat4,
    sun_dir_to_light: Vec3,
    near: f32,
    far: f32,
) -> Vec<Cascade> {
    let splits = split_distances(near, far, SHADOW_CASCADES);
    // Up-вектор: при почти вертикальном солнце берём X, иначе Y.
    let up = if sun_dir_to_light.y.abs() > 0.985 {
        vec3(1.0, 0.0, 0.0)
    } else {
        vec3(0.0, 1.0, 0.0)
    };

    let mut cascades = Vec::with_capacity(SHADOW_CASCADES);
    for (i, &split_far) in splits.iter().enumerate() {
        let split_near = if i == 0 { near } else { splits[i - 1] };
        let mut corners = [Vec3::ZERO; 16];
        corners[..8].copy_from_slice(&depth_corners(inv_view_proj, near, far, split_near));
        corners[8..].copy_from_slice(&depth_corners(inv_view_proj, near, far, split_far));
        let center = corners.iter().sum::<Vec3>() / 16.0;
        let radius = corners
            .iter()
            .map(|c| (*c - center).length())
            .fold(0.0f32, f32::max)
            .max(0.5);

        let dist = radius * 3.0;
        let mut view = glam::camera::rh::view::look_at_mat4(center + sun_dir_to_light * dist, center, up);
        let proj = glam::camera::rh::proj::directx::orthographic(
            -radius, radius, -radius, radius, dist - radius * 1.1, dist + radius * 1.1,
        );

        // Тексель-снаппинг: центрируем каскад по сетке текселей в light-space,
        // чтобы при движении камеры тексели не «плыли».
        let texel = (radius * 2.0) / SHADOW_TILE_SIZE as f32;
        let c_ls = view.transform_point3(center);
        let snapped = (c_ls.x / texel).round() * texel;
        let snapped_y = (c_ls.y / texel).round() * texel;
        let delta_ls = vec3(snapped - c_ls.x, snapped_y - c_ls.y, 0.0);
        if delta_ls.length_squared() > 1e-9 {
            let delta_world = view.inverse().transform_vector3(delta_ls);
            let fixed_center = center + delta_world;
            view = glam::camera::rh::view::look_at_mat4(
                fixed_center + sun_dir_to_light * dist,
                fixed_center,
                up,
            );
        }

        cascades.push(Cascade { view_proj: proj * view, split_far, radius });
    }
    cascades
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_camera() -> (Mat4, Mat4) {
        let view = glam::camera::rh::view::look_at_mat4(
            vec3(0.0, 5.0, 10.0),
            vec3(0.0, 0.0, 0.0),
            vec3(0.0, 1.0, 0.0),
        );
        let proj = glam::camera::rh::proj::directx::perspective(
            60f32.to_radians(),
            16.0 / 9.0,
            0.1,
            60.0,
        );
        (proj * view, (proj * view).inverse())
    }

    #[test]
    fn splits_increase_and_cover_range() {
        let splits = split_distances(0.1, 60.0, SHADOW_CASCADES);
        assert_eq!(splits.len(), SHADOW_CASCADES);
        for w in splits.windows(2) {
            assert!(w[0] < w[1], "границы каскадов не возрастают: {splits:?}");
        }
        assert!((splits[SHADOW_CASCADES - 1] - 60.0).abs() < 1e-4);
    }

    #[test]
    fn cascades_cover_frustum() {
        let (_, inv_vp) = test_camera();
        let cascades = fit_cascades(inv_vp, vec3(0.4, 0.8, 0.45).normalize(), 0.1, 60.0);
        assert_eq!(cascades.len(), SHADOW_CASCADES);

        // Каждый срез фрустума должен попадать в [-1..1] xy своего каскада,
        // z — в [0..1] (орто, directx-стиль).
        for (i, cascade) in cascades.iter().enumerate() {
            let split_near = if i == 0 { 0.1 } else { cascades[i - 1].split_far };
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
                assert!(p.z >= -0.05 && p.z <= 1.05, "каскад {i}: z вне [0,1]: {}", p.z);
            }
        }
    }

    #[test]
    fn near_vertical_sun_uses_x_up() {
        let (_, inv_vp) = test_camera();
        // Раньше это давало вырожденный look_at (dir ∥ up).
        let cascades = fit_cascades(inv_vp, vec3(0.0, 1.0, 0.0), 0.1, 60.0);
        assert!(cascades.iter().all(|c| c.radius.is_finite() && c.radius > 0.0));
    }
}
