//! Reference path tracer (фаза 4, методология Tiny Glade): CPU-эталон той же
//! тест-сцены для валидации реалтайм-GI. «Прежде чем тюнить свет — узнай,
//! чините вы его или ломаете». Сравнивать с artifacts/phase1_final.png
//! (время суток зафиксировано тем же t = 1.16).
//!
//! Запуск: cargo run -p graphon_app --bin pathtrace [-- release]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use glam::{vec3, Mat4, Vec3};

const WIDTH: u32 = 640;
const HEIGHT: u32 = 360;
const SPP: u32 = 16;
const TIME: f32 = 1.16;
// webray 对齐：玻璃占用了 2 次弹射（入射 + 出射）+ Schlick 反射。
const MAX_BOUNCES: u32 = 4;

// --- Сцена (зеркало world.rs) -------------------------------------------------

/// Эталон траектории прыгуна — копия формулы из parity-теста
/// `hopper_geb_matches_moving_cube_trajectory` (graphon_app, world.rs).
/// Синхронизировать при изменении теста.
fn moving_cube_reference(t: f32) -> Mat4 {
    let p = vec3(
        2.2 * (0.9 * t).sin(),
        0.85 + 0.65 * (2.2 * t).sin().abs(),
        1.6 * (0.9 * t).cos(),
    );
    trs_mat(p, vec3(0.0, t, 0.0), vec3(0.9, 0.9, 0.9))
}

#[derive(Clone, Copy)]
struct Material {
    albedo: Vec3,
    emissive: Vec3,
    /// metal=1 → 镜面反射（模糊：反射 + roughness·random_unit，webray）；否则为 Lambert 模型。
    metal: f32,
    /// transmission=1 → 介电体（Snell + TIR + Schlick，webray）。
    transmission: f32,
    /// 镜面模糊（webray KMetalMat.roughness）。
    roughness: f32,
    /// 折射率（webray KDielectricMat.ior）。
    ior: f32,
}

struct Sphere {
    center: Vec3,
    radius: f32,
    material: Material,
}

struct Box {
    model: Mat4,
    inv_model: Mat4,
    material: Material,
}

struct Scene {
    spheres: Vec<Sphere>,
    boxes: Vec<Box>,
}

fn clay() -> Material {
    Material {
        albedo: vec3(0.78, 0.36, 0.20),
        emissive: Vec3::ZERO,
        metal: 0.0,
        transmission: 0.0,
        roughness: 1.0,
        ior: 1.5,
    }
}

fn rough_blue() -> Material {
    Material {
        albedo: vec3(0.18, 0.42, 0.85),
        emissive: Vec3::ZERO,
        metal: 0.0,
        transmission: 0.0,
        roughness: 1.0,
        ior: 1.5,
    }
}

fn metal_mat() -> Material {
    Material {
        albedo: vec3(0.95, 0.93, 0.90),
        emissive: Vec3::ZERO,
        metal: 1.0,
        transmission: 0.0,
        roughness: 0.22,
        ior: 1.5,
    }
}

fn glass() -> Material {
    // webray KDielectricMat: только ior; аттенюация белая.
    Material {
        albedo: Vec3::ONE,
        emissive: Vec3::ZERO,
        metal: 0.0,
        transmission: 1.0,
        roughness: 0.05,
        ior: 1.5,
    }
}

fn scene() -> Scene {
    let glowing = Material {
        albedo: vec3(1.0, 0.45, 0.10),
        emissive: vec3(1.0, 0.45, 0.10) * 6.0,
        metal: 0.0,
        transmission: 0.0,
        roughness: 1.0,
        ior: 1.5,
    };
    // Земля-шахматка — особый случай пересечения с плоскостью y=0.
    let mut spheres = vec![];
    let mut boxes = vec![
        // Глиняный куб (центральный).
        Box {
            model: trs_mat(
                vec3(0.0, 0.8, 0.0),
                vec3(0.0, 0.6, 0.0),
                vec3(1.6, 1.6, 1.6),
            ),
            inv_model: Mat4::IDENTITY,
            material: clay(),
        },
        // Дальняя стена.
        Box {
            model: trs_mat(
                vec3(-7.0, 1.25, -6.5),
                vec3(0.0, 0.25, 0.0),
                vec3(2.5, 2.5, 2.5),
            ),
            inv_model: Mat4::IDENTITY,
            material: clay(),
        },
        Box {
            model: trs_mat(
                vec3(6.5, 1.0, -7.5),
                vec3(0.0, -0.4, 0.0),
                vec3(2.0, 2.0, 2.0),
            ),
            inv_model: Mat4::IDENTITY,
            material: rough_blue(),
        },
        // Прыгающий куб (та же траектория, что в рендере).
        Box {
            model: moving_cube_reference(TIME),
            inv_model: Mat4::IDENTITY,
            material: clay(),
        },
    ];
    for b in &mut boxes {
        b.inv_model = b.model.inverse();
    }
    spheres.push(Sphere {
        center: vec3(2.3, 1.0, 1.4),
        radius: 1.0,
        material: rough_blue(),
    });
    spheres.push(Sphere {
        center: vec3(-2.4, 1.0, 0.9),
        radius: 1.0,
        material: metal_mat(),
    });
    spheres.push(Sphere {
        center: vec3(0.4, 0.35, 2.7),
        radius: 0.28,
        material: glowing,
    });
    // Стеклянная сфера (webray-диэлектрик) — зеркало world.rs.
    spheres.push(Sphere {
        center: vec3(-1.2, 0.85, 3.2),
        radius: 0.85,
        material: glass(),
    });

    Scene { spheres, boxes }
}

fn trs_mat(translation: Vec3, rotation: Vec3, scale: Vec3) -> Mat4 {
    // Зеркало world::trs (T · Ry·Rx·Rz · S, порядок YXZ) — бин вне крейта.
    Mat4::from_translation(translation)
        * Mat4::from_rotation_y(rotation.y)
        * Mat4::from_rotation_x(rotation.x)
        * Mat4::from_rotation_z(rotation.z)
        * Mat4::from_scale(scale)
}

// --- Пересечения --------------------------------------------------------------

struct Hit {
    t: f32,
    pos: Vec3,
    normal: Vec3,
    material: Material,
}

fn hit_sphere(sphere: &Sphere, ro: Vec3, rd: Vec3, t_max: f32) -> Option<Hit> {
    let oc = ro - sphere.center;
    let b = oc.dot(rd);
    let c = oc.length_squared() - sphere.radius * sphere.radius;
    let disc = b * b - c;
    if disc < 0.0 {
        return None;
    }
    // Изнутри (стекло) луч бьёт в дальний корень — иначе луч никогда
    // не выйдет из сферы.
    let sqrt_disc = disc.sqrt();
    let t = (-b - sqrt_disc).max(-b + sqrt_disc);
    if t < 1e-4 || t > t_max {
        return None;
    }
    let pos = ro + rd * t;
    let n = (pos - sphere.center) / sphere.radius;
    Some(Hit {
        t,
        pos,
        normal: n,
        material: sphere.material,
    })
}

fn hit_box(b: &Box, ro: Vec3, rd: Vec3, t_max: f32) -> Option<Hit> {
    // Луч в локаль бокса (полуразмеры 0.5), слэб-тест.
    let local_ro = b.inv_model.transform_point3(ro);
    // Направление — вектор: только верхняя 3×3.
    let local_rd = b.model.inverse().transform_vector3(rd);

    let mut t_min = -f32::INFINITY;
    let mut t_max_local = f32::INFINITY;
    let mut axis = 0u32;
    let mut sign = 1.0f32;
    for a in 0..3 {
        let (o, d, half) = (local_ro[a], local_rd[a], 0.5);
        if d.abs() < 1e-8 {
            if o.abs() > half {
                return None;
            }
            continue;
        }
        let t0 = (-half - o) / d;
        let t1 = (half - o) / d;
        let (near, far, s) = if t0 < t1 {
            (t0, t1, -1.0)
        } else {
            (t1, t0, 1.0)
        };
        if near > t_min {
            t_min = near;
            axis = a as u32;
            sign = s;
        }
        t_max_local = t_max_local.min(far);
        if t_min > t_max_local {
            return None;
        }
    }
    if t_min < 1e-4 || t_min > t_max {
        return None;
    }
    let pos = ro + rd * t_min;
    let mut normal_local = Vec3::ZERO;
    normal_local[axis as usize] = sign;
    let normal = b.model.transform_vector3(normal_local).normalize();
    Some(Hit {
        t: t_min,
        pos,
        normal,
        material: b.material,
    })
}

fn hit_scene(scene: &Scene, ro: Vec3, rd: Vec3, t_max: f32) -> Option<Hit> {
    let mut best: Option<Hit> = None;
    let mut closest = t_max;

    // Земля: плоскость y=0, шахматка 1.5 (как в mesh.wgsl).
    if rd.y.abs() > 1e-6 {
        let t = -ro.y / rd.y;
        if t > 1e-4 && t < closest {
            let pos = ro + rd * t;
            let c = (pos.x * 1.5).floor() + (pos.z * 1.5).floor();
            let k = if (c * 0.5).fract() < 0.5 { 0.85 } else { 0.32 };
            best = Some(Hit {
                t,
                pos,
                normal: vec3(0.0, 1.0, 0.0),
                material: Material {
                    albedo: vec3(k, k, k),
                    emissive: Vec3::ZERO,
                    metal: 0.0,
                    transmission: 0.0,
                    roughness: 1.0,
                    ior: 1.5,
                },
            });
            closest = t;
        }
    }
    for s in &scene.spheres {
        if let Some(h) = hit_sphere(s, ro, rd, closest) {
            closest = h.t;
            best = Some(h);
        }
    }
    for b in &scene.boxes {
        if let Some(h) = hit_box(b, ro, rd, closest) {
            closest = h.t;
            best = Some(h);
        }
    }
    best
}

// --- Свет (зеркало world.rs на момент TIME) -----------------------------------

struct PointLight {
    position: Vec3,
    color: Vec3,
    radius: f32,
}

fn lights() -> Vec<PointLight> {
    let mut l = vec![
        PointLight {
            position: vec3(3.5, 0.5, -2.6),
            color: vec3(0.10, 0.55, 0.85) * 7.0,
            radius: 7.0,
        },
        // Тёплый орбитальный — позиция на момент TIME.
        PointLight {
            position: vec3(TIME.cos() * 3.4, 1.6 + TIME.sin() * 0.5, TIME.sin() * 3.4),
            color: vec3(1.0, 0.55, 0.18) * 8.0,
            radius: 8.0,
        },
        PointLight {
            position: vec3(3.4, 0.4, 2.6),
            color: vec3(0.05, 0.75, 0.62) * 6.0,
            radius: 4.5,
        },
        PointLight {
            position: vec3(-3.8, 0.4, 3.1),
            color: vec3(0.75, 0.28, 0.06) * 6.0,
            radius: 4.5,
        },
        PointLight {
            position: vec3(0.2, 0.4, -4.4),
            color: vec3(0.45, 0.12, 0.65) * 6.0,
            radius: 4.5,
        },
        PointLight {
            position: vec3(-6.0, 0.5, 5.5),
            color: vec3(0.10, 0.55, 0.85) * 5.0,
            radius: 5.0,
        },
        PointLight {
            position: vec3(6.8, 0.5, 4.8),
            color: vec3(0.85, 0.12, 0.30) * 5.0,
            radius: 5.0,
        },
        PointLight {
            position: vec3(-5.5, 0.6, -3.0),
            color: vec3(0.55, 0.75, 0.10) * 5.0,
            radius: 5.0,
        },
        PointLight {
            position: vec3(7.5, 0.6, -3.5),
            color: vec3(0.80, 0.60, 0.10) * 5.0,
            radius: 5.0,
        },
        PointLight {
            position: vec3(0.0, 0.5, -8.0),
            color: vec3(0.55, 0.10, 0.80) * 5.0,
            radius: 5.0,
        },
    ];
    // Пульс трёх аномалий (как world.update на TIME).
    for (i, base) in [(2usize, 6.0f32), (3, 6.0), (4, 6.0)] {
        let c = l[i].color;
        l[i].color = c.normalize() * base * (0.8 + 0.2 * (TIME * 2.0 + i as f32).sin());
    }
    // Зеркало world.rs: огни приглушены против солнца 8.0 (POINT_LIGHT_GAIN).
    for light in &mut l {
        light.color *= graphon_app::world::POINT_LIGHT_GAIN;
        light.radius *= graphon_app::world::POINT_LIGHT_RADIUS_GAIN;
    }
    l
}

fn sun() -> (Vec3, Vec3, f32) {
    // Как в world.rs: утреннее солнце 10:00, высота ≈29°, юго-восток,
    // интенсивность 8 — явный контраст тень/свет.
    (
        vec3(0.500, 0.487, 0.716).normalize(),
        vec3(1.0, 0.94, 0.86),
        8.0,
    )
}

fn sky_radiance(dir: Vec3) -> Vec3 {
    let sun_dir = sun().0;
    let t = (dir.y * 0.5 + 0.5).clamp(0.0, 1.0);
    // Зеркало common.wgsl sky_radiance: градиент приглушён вдвое.
    let mut color = mix3(vec3(0.36, 0.40, 0.45), vec3(0.08, 0.18, 0.36), t.powf(0.65));
    let ca = dir.dot(sun_dir).max(0.0);
    let (_, sun_color, intensity) = sun();
    color += sun_color * (ca.powf(420.0) * 24.0 + ca.powf(10.0) * 0.06) * intensity * 0.2;
    color
}

fn mix3(a: Vec3, b: Vec3, t: f32) -> Vec3 {
    a * (1.0 - t) + b * t
}

// --- Интегратор ---------------------------------------------------------------

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    fn next_f32(&mut self) -> f32 {
        // xorshift64*
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        let v = self.0.wrapping_mul(0x2545F4914F6CDD1D);
        ((v >> 40) as f32) / (1u64 << 24) as f32 * 0.5
    }
    fn cosine_hemisphere(&mut self, n: Vec3) -> Vec3 {
        let r1 = self.next_f32() * std::f32::consts::TAU;
        let r2 = self.next_f32();
        let r = r2.sqrt();
        let up = if n.y.abs() > 0.9 {
            vec3(1.0, 0.0, 0.0)
        } else {
            vec3(0.0, 1.0, 0.0)
        };
        let tangent = up.cross(n).normalize();
        let bitangent = n.cross(tangent);
        (tangent * (r1.cos() * r) + bitangent * (r1.sin() * r) + n * (1.0 - r2).sqrt()).normalize()
    }

    /// Случайный единичный вектор (fuzz металла webray).
    fn random_unit_vector(&mut self) -> Vec3 {
        let z = self.next_f32() * 2.0 - 1.0;
        let phi = self.next_f32() * std::f32::consts::TAU;
        let r = (1.0 - z * z).max(0.0).sqrt();
        vec3(r * phi.cos(), r * phi.sin(), z)
    }
}

fn visible(scene: &Scene, from: Vec3, dir: Vec3, max_t: f32) -> bool {
    hit_scene(scene, from, dir, max_t).is_none()
}

fn trace(scene: &Scene, lights: &[PointLight], mut ro: Vec3, mut rd: Vec3, rng: &mut Rng) -> Vec3 {
    let (sun_dir, sun_color, sun_intensity) = sun();
    let mut throughput = Vec3::ONE;
    let mut radiance = Vec3::ZERO;

    for _bounce in 0..=MAX_BOUNCES {
        let hit = match hit_scene(scene, ro, rd, f32::INFINITY) {
            Some(h) => h,
            None => {
                radiance += throughput * sky_radiance(rd);
                break;
            }
        };

        // Диэлектрик (webray): луч проходит насквозь, без NEE; η = 1/ior
        // при входе, ior при выходе (фронт по знаку dot(rd, n)); TIR или
        // Шлик → зеркало, иначе преломление. Самопересечение отсекает
        // t > 1e-4 в hit_* (аналог Interval(0.001) webray).
        if hit.material.transmission > 0.5 {
            let unit_rd = rd.normalize();
            let eta = if unit_rd.dot(hit.normal) > 0.0 {
                hit.material.ior
            } else {
                1.0 / hit.material.ior
            };
            let cos_theta = (-unit_rd).dot(hit.normal).min(1.0);
            let sin_theta = (1.0 - cos_theta * cos_theta).max(0.0).sqrt();
            let cannot_refract = eta * sin_theta > 1.0;
            let refl_prob = schlick_reflectance(cos_theta, eta);
            if cannot_refract || refl_prob > rng.next_f32() {
                rd = (unit_rd - 2.0 * unit_rd.dot(hit.normal) * hit.normal).normalize();
            } else {
                rd = dielectric_refract(unit_rd, hit.normal, eta);
            }
            ro = hit.pos;
            continue;
        }

        // Emissive.
        radiance += throughput * hit.material.emissive;

        let n = hit.normal;
        let n = if rd.dot(n) > 0.0 { -n } else { n };
        let albedo = hit.material.albedo;

        // Солнце (NEE с теневым лучом).
        let shadow_origin = hit.pos + n * 0.01;
        if visible(scene, shadow_origin, sun_dir, f32::INFINITY) {
            let ndotl = n.dot(sun_dir).max(0.0);
            radiance +=
                throughput * (albedo / std::f32::consts::PI) * sun_color * sun_intensity * ndotl;
        }

        // Точечные света (NEE, квадратичное затухание — как light.wgsl).
        for light in lights {
            let to_light = light.position - hit.pos;
            let dist = to_light.length();
            let r = light.radius;
            if dist >= r {
                continue;
            }
            let l = to_light / dist;
            let ndotl = n.dot(l).max(0.0);
            if ndotl <= 0.0 {
                continue;
            }
            if !visible(scene, shadow_origin, l, dist) {
                continue;
            }
            let x = 1.0 - (dist / r).powi(2);
            radiance +=
                throughput * (albedo / std::f32::consts::PI) * ndotl * light.color * (x * x);
        }

        // Полусферный ambient (в рендере — через SSAO; эталон без AO).
        // Константы зеркалят world.rs (ambient_sky/ambient_ground).
        let hemi = mix3(
            vec3(0.32, 0.26, 0.20) * 0.08,
            vec3(0.34, 0.46, 0.66) * 0.12,
            n.y * 0.5 + 0.5,
        );
        radiance += throughput * hemi * albedo;

        // Бонс: металлы отражают с fuzz (webray), диффуз — косинус.
        if hit.material.metal > 0.5 {
            throughput *= albedo;
            let reflected = (rd - 2.0 * rd.dot(n) * n).normalize();
            rd = (reflected + hit.material.roughness * rng.random_unit_vector()).normalize();
            ro = hit.pos + n * 0.01;
        } else {
            throughput *= albedo;
            rd = rng.cosine_hemisphere(n);
            ro = hit.pos + n * 0.01;
        }
        if throughput.max_element() < 0.01 {
            break;
        }
    }
    radiance
}

/// Снелл (webray.wgsl refract): uv — единичный падающий, n — против луча.
fn dielectric_refract(uv: Vec3, n: Vec3, etai_over_etat: f32) -> Vec3 {
    let cos_theta = (-uv).dot(n).min(1.0);
    let r_out_perp = etai_over_etat * (uv + cos_theta * n);
    let r_out_para = -(1.0 - r_out_perp.length_squared()).abs().sqrt() * n;
    r_out_perp + r_out_para
}

/// Schlick reflectance (webray.wgsl).
fn schlick_reflectance(cosine: f32, refraction_ratio: f32) -> f32 {
    let mut r0 = (1.0 - refraction_ratio) / (1.0 + refraction_ratio);
    r0 = r0 * r0;
    r0 + (1.0 - r0) * (1.0 - cosine).powf(5.0)
}

// --- Тонмаппинг (те же матрицы ACES-fit, что в composite.wgsl) -----------------

fn aces(color: Vec3) -> Vec3 {
    // Строки = GLSL-столбцы Hill (сумма столбцов = 1 — серое нейтрально);
    // зеркалит ACES_IN/ACES_OUT из composite.wgsl.
    let aces_in = Mat3Rows([
        [0.59719, 0.35458, 0.04823],
        [0.07600, 0.90834, 0.01566],
        [0.02840, 0.13383, 0.83777],
    ]);
    let aces_out = Mat3Rows([
        [1.60475, -0.53108, -0.07367],
        [-0.10208, 1.10813, -0.00605],
        [-0.00327, -0.07276, 1.07602],
    ]);
    let c = aces_in.mul_vec3(color);
    let a = c * (c + 0.0245786) - 0.000090537;
    let b = c * (0.983729 * c + 0.432951) + 0.238081;
    (aces_out.mul_vec3(a / b)).clamp(Vec3::ZERO, Vec3::ONE)
}

struct Mat3Rows([[f32; 3]; 3]);

impl Mat3Rows {
    fn mul_vec3(&self, v: Vec3) -> Vec3 {
        vec3(
            self.0[0][0] * v.x + self.0[0][1] * v.y + self.0[0][2] * v.z,
            self.0[1][0] * v.x + self.0[1][1] * v.y + self.0[1][2] * v.z,
            self.0[2][0] * v.x + self.0[2][1] * v.y + self.0[2][2] * v.z,
        )
    }
}

fn srgb_encode(x: f32) -> f32 {
    if x <= 0.0031308 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let scene = Arc::new(scene());
    let lights = Arc::new(lights());
    let aspect = WIDTH as f32 / HEIGHT as f32;
    let fov = 50f32.to_radians();
    let cam_pos = vec3(TIME.cos() * 9.5, 4.4, TIME.sin() * 9.5);
    let cam_target = vec3(0.0, 0.9, 0.0);
    let forward = (cam_target - cam_pos).normalize();
    let right = forward.cross(vec3(0.0, 1.0, 0.0)).normalize();
    let up = right.cross(forward);
    let half_h = fov.tan();
    let half_w = half_h * aspect;

    let radiance_buffer = Arc::new(AtomicUsize::new(0));
    let workers = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let mut worker_buffers: Vec<Vec<Vec3>> = (0..workers)
        .map(|_| vec![Vec3::ZERO; (WIDTH * HEIGHT) as usize])
        .collect();

    log::info!("path tracing {WIDTH}×{HEIGHT}, {SPP} spp, {workers} потоков");
    let started = std::time::Instant::now();

    std::thread::scope(|scope| {
        for (worker, buffer) in worker_buffers.iter_mut().enumerate() {
            let scene = &scene;
            let lights = &lights;
            let row = &radiance_buffer;
            scope.spawn(move || {
                let mut rng = Rng::new(0x9E3779B97F4A7C15 ^ (worker as u64 * 7919));
                loop {
                    let y = row.fetch_add(1, Ordering::Relaxed);
                    if y as u32 >= HEIGHT {
                        break;
                    }
                    for x in 0..WIDTH as usize {
                        let mut sum = Vec3::ZERO;
                        for _ in 0..SPP {
                            let u = ((x as f32 + rng.next_f32()) / WIDTH as f32) * 2.0 - 1.0;
                            let v = 1.0 - ((y as f32 + rng.next_f32()) / HEIGHT as f32) * 2.0;
                            let rd =
                                (forward + right * (u * half_w) + up * (v * half_h)).normalize();
                            sum += trace(scene, lights, cam_pos, rd, &mut rng);
                        }
                        buffer[y * WIDTH as usize + x] = sum / SPP as f32;
                    }
                }
            });
        }
    });

    log::info!(
        "трассировка заняла {:.1} с",
        started.elapsed().as_secs_f32()
    );

    // Склейка: строки распределялись динамически — каждый пиксель записан
    // ровно одним воркером, остальные хранят нули, поэтому просто суммируем.
    let mut pixels = vec![Vec3::ZERO; (WIDTH * HEIGHT) as usize];
    for buffer in &worker_buffers {
        for (dst, src) in pixels.iter_mut().zip(buffer.iter()) {
            *dst += *src;
        }
    }

    // Тонмаппинг: экспозиция 1 → ACES → виньетка → sRGB (как composite.wgsl).
    let mut rgba = vec![0u8; (WIDTH * HEIGHT * 4) as usize];
    for (i, px) in rgba.chunks_exact_mut(4).enumerate() {
        let x = (i as u32 % WIDTH) as f32 / WIDTH as f32;
        let y = (i as u32 / WIDTH) as f32 / HEIGHT as f32;
        let hdr = pixels[i];
        let mut c = aces(hdr);
        let r = ((vec2(x, y) - vec2(0.5, 0.5)) * vec2(1.0, 0.85)).length();
        c *= 1.0 - 0.22 * r * r;
        px[0] = (srgb_encode(c.x) * 255.0) as u8;
        px[1] = (srgb_encode(c.y) * 255.0) as u8;
        px[2] = (srgb_encode(c.z) * 255.0) as u8;
        px[3] = 255;
    }

    std::fs::create_dir_all("artifacts").expect("artifacts/");
    let path = std::path::Path::new("artifacts/reference.png");
    let file = std::fs::File::create(path).expect("создать файл");
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), WIDTH, HEIGHT);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder
        .write_header()
        .expect("png header")
        .write_image_data(&rgba)
        .expect("png данные");
    log::info!("saved {}", path.display());
}

fn vec2(x: f32, y: f32) -> Vec2 {
    Vec2::new(x, y)
}

type Vec2 = glam::Vec2;
