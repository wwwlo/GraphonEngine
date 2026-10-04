//! CPU-реплей формулы GTAO (gtao.wgsl) на синтетической сцене: пол y=−1
//! (камера смотрит вертикально вниз) + куб 0.5 м на полу в 1 м перед
//! контрольной точкой. Печатает видимость в нескольких точках — сверка с
//! физикой (у контакта с кубом AO должно быть заметно, на открытом полу ≈ 1).

use glam::{vec3, FloatExt, Vec2, Vec3};

const TANY: f32 = 0.41421356; // fov 45° → tan(22.5°)
const ASPECT: f32 = 16.0 / 9.0;
const SLICES: f32 = 9.0;
const STEPS: f32 = 3.0;
const RADIUS: f32 = 0.5;
const RADIUS_MULT: f32 = 1.457;
const POWER: f32 = 2.0;
const FALLOFF_RANGE: f32 = 0.615;

fn ray_view(uv: Vec2) -> Vec3 {
    vec3(
        (uv.x * 2.0 - 1.0) * ASPECT * TANY,
        (1.0 - uv.y * 2.0) * TANY,
        -1.0,
    )
}

fn project(p: Vec3) -> Vec2 {
    let z = -p.z;
    Vec2::new(
        p.x / (z * ASPECT * TANY) * 0.5 + 0.5,
        0.5 - p.y / (z * TANY) * 0.5,
    )
}

/// Первый хит камеры-луча через uv: пол y=−1 или куб (центр (0,−0.75,−6), half 0.25).
fn scene_hit(uv: Vec2) -> Option<Vec3> {
    let d = ray_view(uv).normalize();
    let mut best: Option<Vec3> = None;
    if d.y < -1e-6 {
        let t = -1.0 / d.y;
        best = Some(d * t);
    }
    // slab-тест AABB из начала координат (камеры).
    let (mn, mx) = (vec3(-0.25, -1.0, -6.25), vec3(0.25, -0.5, -5.75));
    let inv = 1.0 / d;
    let mut t0 = 0.0f32;
    let mut t1 = f32::INFINITY;
    for i in 0..3 {
        let a = (mn[i] * inv[i]).min(mx[i] * inv[i]);
        let b = (mn[i] * inv[i]).max(mx[i] * inv[i]);
        t0 = t0.max(a);
        t1 = t1.min(b);
    }
    if t0 <= t1 && t0 > 0.0 {
        let hit = d * t0;
        if best.map_or(true, |b| hit.z > b.z) {
            best = Some(hit);
        }
    }
    best
}

fn scene_ray_miss(p: Vec3, dir: Vec3) -> bool {
    // Луч из p вдоль dir (уже нормализован): true = ничего не попало.
    if dir.y < -1e-6 {
        let t = (-1.0 - p.y) / dir.y;
        if t > 1e-4 {
            let hit = p + dir * t;
            // попал в пол — не окклюдер (сам пол); окклюдер только куб
            let inside = hit.x >= -0.25 && hit.x <= 0.25 && hit.z >= -6.25 && hit.z <= -5.75;
            if !inside {
                return true; // чистый пол — открыто
            }
            return false; // пол в пределах куба — но там стоит куб, проверим куб
        }
    }
    // куб slab-тест
    let (mn, mx) = (vec3(-0.25, -1.0, -6.25), vec3(0.25, -0.5, -5.75));
    let inv = 1.0 / dir;
    let mut t0 = 1e-4f32;
    let mut t1 = f32::INFINITY;
    for i in 0..3 {
        let a = ((mn[i] - p[i]) * inv[i]).min((mx[i] - p[i]) * inv[i]);
        let b = ((mn[i] - p[i]) * inv[i]).max((mx[i] - p[i]) * inv[i]);
        t0 = t0.max(a);
        t1 = t1.min(b);
    }
    !(t0 <= t1)
}

/// Численная истина: косинус-взвешенный сэмплинг полусферы вокруг нормали.
fn ground_truth(p: Vec3, n: Vec3) -> f32 {
    let tangent = if n.x.abs() > 0.9 { Vec3::Z } else { Vec3::X };
    let t1 = n.cross(tangent).normalize();
    let t2 = n.cross(t1).normalize();
    let mut vis = 0.0;
    let mut wsum = 0.0;
    let n_d = 128;
    for i in 0..n_d {
        for j in 0..n_d {
            // равномерная сетка по азимуту+наклону с косинус-весом
            let u = (i as f32 + 0.5) / n_d as f32 * std::f32::consts::TAU;
            let v = (j as f32 + 0.5) / n_d as f32 * std::f32::consts::FRAC_PI_2;
            let dir = (t1 * u.cos() + t2 * u.sin()) * v.sin() + n * v.cos();
            let w = v.cos();
            if scene_ray_miss(p, dir) {
                vis += w;
            }
            wsum += w;
        }
    }
    vis / wsum
}

/// Бумажный GTAO в кадре ОТ КАСАТЕЛЬНОЙ: h каждого сэмпла = угол от нормали
/// в плоскости среза (кламп ±π/2), интеграл cos²(h), нормировка π/2.
fn gtao_tangent(p: Vec3, n: Vec3, debug: bool) -> f32 {
    let view_vec = (-p).normalize();
    let falloff_mul = -1.0 / (FALLOFF_RANGE * RADIUS * RADIUS_MULT);
    let falloff_from = RADIUS * RADIUS_MULT * (1.0 - FALLOFF_RANGE);
    let falloff_add = falloff_from / (FALLOFF_RANGE * RADIUS * RADIUS_MULT) + 1.0;
    let half_pi = std::f32::consts::FRAC_PI_2;
    let mut visibility = 0.0;
    let mut weight_sum = 0.0;
    for k in 0..9 {
        let phi = (k as f32) * std::f32::consts::PI / SLICES;
        let direction_vec = vec3(phi.cos(), 0.0, phi.sin());
        let ortho_dir = direction_vec - view_vec * direction_vec.dot(view_vec);
        let ortho_len = ortho_dir.length();
        if ortho_len < 1e-5 {
            continue;
        }
        let ortho_dir = ortho_dir / ortho_len;
        let axis_vec = ortho_dir.cross(view_vec).normalize();
        let norm_proj = n - axis_vec * n.dot(axis_vec);
        let proj_len = norm_proj.length();
        if proj_len < 1e-4 {
            continue;
        }
        let norm_proj = norm_proj / proj_len;
        // угол нормали в 2D-кадре среза (ortho=X, view=Y) — только чтобы
        // считать h сэмплов относительно нормали
        let theta_n = norm_proj.y.atan2(norm_proj.x);
        // Окклюдеры тянут горизонт ВНИЗ от касательной: h1 ← min(+π/2, …),
        // h0 ← max(−π/2, …); пустая дуга [−π/2, π/2] = полностью открыто.
        let mut h1 = half_pi;
        let mut h0 = -half_pi;
        for j in 0..3 {
            let t = RADIUS * RADIUS_MULT * ((j as f32 + 0.5) / STEPS).powf(POWER);
            for side in [-1.0f32, 1.0] {
                let sample = p + direction_vec * (t * side);
                let uv = project(sample);
                let Some(q) = scene_hit(uv) else { continue };
                let delta = q - p;
                let dist = delta.length();
                if dist < 1e-4 {
                    continue;
                }
                let a = delta.dot(ortho_dir);
                let b = delta.dot(view_vec);
                let mut h = b.atan2(a) - theta_n;
                if h > std::f32::consts::PI {
                    h -= std::f32::consts::TAU;
                }
                if h < -std::f32::consts::PI {
                    h += std::f32::consts::TAU;
                }
                let h = h.clamp(-half_pi, half_pi);
                let weight = (dist * falloff_mul + falloff_add).clamp(0.0, 1.0);
                // Маршрутизация по знаку h (угол от нормали), а не по экранной
                // стороне: при theta_n > 90° они противоположны.
                if h >= 0.0 {
                    h1 = h1.min(h.lerp(half_pi, 1.0 - weight));
                } else {
                    h0 = h0.max(h.lerp(-half_pi, 1.0 - weight));
                }
            }
        }
        // интеграл cos²(h) по видимой дуге, нормировка π/2
        let arc = (h1 - h0) * 0.5 + ((2.0 * h1).sin() - (2.0 * h0).sin()) / 4.0;
        let v_slice = (arc / half_pi).clamp(0.0, 1.0);
        if debug {
            println!(
                "  slice {k}: h0={:.2} h1={:.2} v_slice={v_slice:.3} proj={proj_len:.3}",
                h0, h1
            );
        }
        visibility += proj_len * v_slice;
        weight_sum += proj_len;
    }
    if weight_sum > 1e-4 {
        (visibility / weight_sum).powf(2.2).max(0.03)
    } else {
        1.0
    }
}

/// Сцена "как в движке": камера (0, 4.4, 0), цель (0, 0.9, -9.5) (наклон
/// ~20 град, как орбита демо-сцены), пол y=0, сфера r=0.5 в (0, 0.5, -10).
/// Топ-даун не вскрывает вырождение тангент-кадра на скользящих камерах.
mod grazing {
    use super::*;
    use glam::{vec3 as v3, Mat3, Vec3};

    const GTANY: f32 = 0.46630766; // fov 50
    const GASPECT: f32 = 16.0 / 9.0;

    fn basis() -> (Vec3, Vec3, Vec3, Vec3) {
        let pos = v3(0.0, 4.4, 0.0);
        let target = v3(0.0, 0.9, -9.5);
        let fwd = (target - pos).normalize();
        let right = fwd.cross(Vec3::Y).normalize();
        let up = right.cross(fwd).normalize();
        (pos, fwd, right, up)
    }

    /// Первый хит луча камеры через uv: пол y=0 или сфера (0,0.5,-10) r=0.5.
    fn scene_hit(uv: Vec2) -> Option<Vec3> {
        let (pos, _, _, _) = basis();
        let fwd = (v3(0.0, 0.9, -9.5) - pos).normalize();
        let right = fwd.cross(Vec3::Y).normalize();
        let up = right.cross(fwd);
        let d = (fwd
            + right * ((uv.x * 2.0 - 1.0) * GTANY * GASPECT)
            + up * ((1.0 - uv.y * 2.0) * GTANY))
            .normalize();
        let mut best: Option<Vec3> = None;
        if d.y < -1e-6 {
            let t = -pos.y / d.y;
            best = Some(pos + d * t);
        }
        let oc = pos - v3(0.0, 0.5, -10.0);
        let b = oc.dot(d);
        let disc = b * b - (oc.dot(oc) - 0.25);
        if disc > 0.0 {
            let t = b - disc.sqrt();
            if t > 0.0 {
                let hit = pos + d * t;
                if best.map_or(true, |bp| (hit - pos).length() < (bp - pos).length()) {
                    best = Some(hit);
                }
            }
        }
        best
    }

    pub fn ground_truth(p: Vec3) -> f32 {
        // косинус-взвешенная полусфера: видимость = доля лучей мимо сферы
        let n = Vec3::Y;
        let tangent = Vec3::Z;
        let t1 = n.cross(tangent).normalize();
        let t2 = n.cross(t1).normalize();
        let mut vis = 0.0;
        let mut wsum = 0.0;
        let n_d = 96;
        let c = v3(0.0, 0.5, -10.0);
        for i in 0..n_d {
            for j in 0..n_d {
                let u = (i as f32 + 0.5) / n_d as f32 * std::f32::consts::TAU;
                let vv = (j as f32 + 0.5) / n_d as f32 * std::f32::consts::FRAC_PI_2;
                let dir = (t1 * u.cos() + t2 * vv.sin()) * vv.sin() + n * vv.cos();
                let oc = c - p;
                let b = oc.dot(dir);
                let disc = b * b - (oc.dot(oc) - 0.25);
                let hit = disc > 0.0 && (b - disc.sqrt()) > 1e-3;
                if !hit {
                    vis += vv.cos();
                }
                wsum += vv.cos();
            }
        }
        vis / wsum
    }

    /// Точная копия cs_main gtao.wgsl (шум опущен: step_noise = 0.5).
    pub fn gtao_engine(p: Vec3, pixel_world: f32, debug: bool) -> f32 {
        let (pos, fwd, _, _) = basis();
        let right = fwd.cross(Vec3::Y).normalize();
        let up = right.cross(fwd);
        let rot = Mat3::from_cols(right, up, -fwd);
        let pv = rot * (p - pos);
        let nv = rot * Vec3::Y;
        let view_vec = (-pv).normalize();

        let effect_radius = RADIUS * RADIUS_MULT;
        let falloff_range = 0.615 * effect_radius;
        let falloff_mul = -1.0 / falloff_range;
        let falloff_from = effect_radius - falloff_range;
        let falloff_add = falloff_from / falloff_range + 1.0;
        let t_min = 1.3 * pixel_world;
        let half_pi = std::f32::consts::FRAC_PI_2;
        let mut visibility = 0.0;
        let mut weight_sum = 0.0;
        for k in 0..9 {
            let phi = (k as f32 + 0.5) * std::f32::consts::PI / SLICES;
            let direction_vec = v3(phi.cos(), phi.sin(), 0.0);
            let ortho_dir = direction_vec - view_vec * direction_vec.dot(view_vec);
            let ortho_len = ortho_dir.length();
            if ortho_len < 1e-5 {
                continue;
            }
            let ortho_unit = ortho_dir / ortho_len;
            let axis_vec = ortho_unit.cross(view_vec).normalize();
            let norm_proj = nv - axis_vec * nv.dot(axis_vec);
            let proj_len = norm_proj.length();
            if proj_len < 1e-4 {
                continue;
            }
            let norm_dir = norm_proj / proj_len;
            let theta_n = norm_dir.dot(view_vec).atan2(norm_dir.dot(ortho_unit));
            let mut h1 = half_pi;
            let mut h0 = -half_pi;
            for j in 0..3 {
                let t = (effect_radius * ((j as f32 + 0.5) / STEPS).powf(POWER)).max(t_min);
                for side in [-1.0f32, 1.0] {
                    let sp = pv + direction_vec * (t * side);
                    let zc = -sp.z;
                    let uv = Vec2::new(
                        (sp.x / (zc * GTANY * GASPECT)) * 0.5 + 0.5,
                        0.5 - (sp.y / (zc * GTANY)) * 0.5,
                    );
                    let Some(qw) = scene_hit(uv) else { continue };
                    let qv = rot * (qw - pos);
                    let delta = qv - pv;
                    let dist = delta.length();
                    if dist < 1e-4 {
                        continue;
                    }
                    let mut h = delta.dot(view_vec).atan2(delta.dot(ortho_unit)) - theta_n;
                    if h > std::f32::consts::PI {
                        h -= std::f32::consts::TAU;
                    }
                    if h < -std::f32::consts::PI {
                        h += std::f32::consts::TAU;
                    }
                    let h = h.clamp(-half_pi, half_pi);
                    let weight = (dist * falloff_mul + falloff_add).clamp(0.0, 1.0);
                    if h >= 0.0 {
                        h1 = h1.min(h.lerp(half_pi, 1.0 - weight));
                    } else {
                        h0 = h0.max(h.lerp(-half_pi, 1.0 - weight));
                    }
                }
            }
            let arc = (h1 - h0) * 0.5 + ((2.0 * h1).sin() - (2.0 * h0).sin()) / 4.0;
            let v_slice = (arc / half_pi).clamp(0.0, 1.0);
            if debug {
                println!(
                    "    slice {k}: theta_n={:.0} h0={:.2} h1={:.2} v={v_slice:.3} proj={proj_len:.3}",
                    theta_n.to_degrees(),
                    h0,
                    h1
                );
            }
            let arc_len = proj_len.lerp(1.0, 0.05);
            visibility += arc_len * v_slice;
            weight_sum += arc_len;
        }
        if weight_sum > 1e-4 {
            visibility / weight_sum
        } else {
            1.0
        }
    }

    /// Порт XeGTAO.hlsli 1:1: горизонты-косинусы от оси взгляда, signNorm,
    /// lowHorizon-блендинг веса, интеграл iarc0+iarc1 (углы от оси взгляда).
    pub fn gtao_xegtao(p: Vec3, pixel_world: f32, debug: bool) -> f32 {
        let (pos, fwd, _, _) = basis();
        let right = fwd.cross(Vec3::Y).normalize();
        let up = right.cross(fwd);
        let rot = Mat3::from_cols(right, up, -fwd);
        let pv = rot * (p - pos);
        let nv = rot * Vec3::Y;
        let view_vec = (-pv).normalize();
        let half_pi = std::f32::consts::FRAC_PI_2;

        let effect_radius = RADIUS * RADIUS_MULT;
        let falloff_range = 0.615 * effect_radius;
        let falloff_mul = -1.0 / falloff_range;
        let falloff_from = effect_radius - falloff_range;
        let falloff_add = falloff_from / falloff_range + 1.0;
        let t_min = 1.3 * pixel_world;

        let mut visibility = 0.0;
        for k in 0..9 {
            let phi = (k as f32 + 0.5) * std::f32::consts::PI / SLICES;
            let direction_vec = v3(phi.cos(), phi.sin(), 0.0);
            let ortho_dir = direction_vec - view_vec * direction_vec.dot(view_vec);
            let ortho_len = ortho_dir.length();
            if ortho_len < 1e-5 {
                continue;
            }
            let ortho_unit = ortho_dir / ortho_len;
            let axis_vec = ortho_unit.cross(view_vec).normalize();
            let norm_proj = nv - axis_vec * nv.dot(axis_vec);
            let mut proj_len = norm_proj.length();
            if proj_len < 1e-4 {
                continue;
            }
            let sign_norm = ortho_unit.dot(norm_proj).signum();
            let cos_norm = (norm_proj.dot(view_vec) / proj_len).clamp(0.0, 1.0);
            let n = sign_norm * cos_norm.acos();
            let low_horizon_cos0 = (n + half_pi).cos();
            let low_horizon_cos1 = (n - half_pi).cos();
            let mut horizon_cos0 = low_horizon_cos0;
            let mut horizon_cos1 = low_horizon_cos1;
            for j in 0..3 {
                let t = (effect_radius * ((j as f32 + 0.5) / STEPS).powf(POWER)).max(t_min);
                for side in [-1.0f32, 1.0] {
                    let sp = pv + direction_vec * (t * side);
                    let zc = -sp.z;
                    let uv = Vec2::new(
                        (sp.x / (zc * GTANY * GASPECT)) * 0.5 + 0.5,
                        0.5 - (sp.y / (zc * GTANY)) * 0.5,
                    );
                    let Some(qw) = scene_hit(uv) else { continue };
                    let qv = rot * (qw - pos);
                    let delta = qv - pv;
                    let dist = delta.length();
                    if dist < 1e-4 {
                        continue;
                    }
                    let horizon_vec = delta / dist;
                    let weight = (dist * falloff_mul + falloff_add).clamp(0.0, 1.0);
                    // дельта в плоскости среза: скользящие по полу сэмплы
                    // уходят из плоскости и завышают горизонт
                    let delta_plane = delta - axis_vec * delta.dot(axis_vec);
                    let shc = (delta_plane / (delta_plane.length() + 1e-5)).dot(view_vec);
                    // сторона: shc против low_horizon — сторона 0 = +t
                    if side > 0.0 {
                        let shc = low_horizon_cos0.lerp(shc, weight);
                        horizon_cos0 = horizon_cos0.max(shc);
                    } else {
                        let shc = low_horizon_cos1.lerp(shc, weight);
                        horizon_cos1 = horizon_cos1.max(shc);
                    }
                }
            }
            proj_len = proj_len.lerp(1.0, 0.05);
            let h0 = -((horizon_cos1).clamp(-1.0, 1.0)).acos();
            let h1 = ((horizon_cos0).clamp(-1.0, 1.0)).acos();
            let iarc0 = (cos_norm + 2.0 * h0 * n.sin() - (2.0 * h0 - n).cos()) / 4.0;
            let iarc1 = (cos_norm + 2.0 * h1 * n.sin() - (2.0 * h1 - n).cos()) / 4.0;
            let local = proj_len * (iarc0 + iarc1);
            if debug {
                println!(
                    "    slice {k}: n={:.0} h0={:.0} h1={:.0} v={local:.3}",
                    n.to_degrees(),
                    h0.to_degrees(),
                    h1.to_degrees()
                );
            }
            visibility += local;
        }
        (visibility / SLICES).clamp(0.0, 1.0)
    }

    pub fn run() {
        let view_z = 9.9;
        let pw = 2.0 * view_z * GTANY / 1280.0;
        println!("=== гразинг (камера 20 град вниз, сфера r0.5) ===");
        println!("pixel_world = {:.4} м", pw);
        let p = v3(0.0, 0.0, -9.35); // пол в 0.35 м от точки контакта
        println!("контакт: GT = {:.3}", ground_truth(p));
        println!(
            "движок-формула = {:.3} (по срезам):",
            gtao_engine(p, pw, true)
        );
        println!("XeGTAO-порт   = {:.3}:", gtao_xegtao(p, pw, true));
        let p2 = v3(0.0, 0.0, -10.8);
        println!(
            "за сферой: GT = {:.3}, формула = {:.3}, порт = {:.3}",
            ground_truth(p2),
            gtao_engine(p2, pw, false),
            gtao_xegtao(p2, pw, false)
        );
        let p3 = v3(3.0, 0.0, -9.0);
        println!(
            "открытый пол: GT = {:.3}, формула = {:.3}, порт = {:.3}",
            ground_truth(p3),
            gtao_engine(p3, pw, false),
            gtao_xegtao(p3, pw, true)
        );
    }
}

fn main() {
    grazing::run();
    println!("=== численная истина (брутфорс полусферы) ===");
    println!(
        "A  (0,-1,-5)  в 1м перед кубом: GT = {:.3}",
        ground_truth(vec3(0.0, -1.0, -5.0), Vec3::Y)
    );
    println!(
        "B  (0,-1,-5.4) у грани куба:     GT = {:.3}",
        ground_truth(vec3(0.0, -1.0, -5.4), Vec3::Y)
    );
    println!(
        "C  (0,-1,-7)  за кубом:          GT = {:.3}",
        ground_truth(vec3(0.0, -1.0, -7.0), Vec3::Y)
    );
    println!(
        "D  (0,-1,-50) открытый пол:      GT = {:.3}",
        ground_truth(vec3(0.0, -1.0, -50.0), Vec3::Y)
    );
    println!(
        "E  (0.6,-1,-5) сбоку от куба:    GT = {:.3}",
        ground_truth(vec3(0.6, -1.0, -5.0), Vec3::Y)
    );
    println!("=== тангент-кадр (бумажная формула) ===");
    println!(
        "A: vis = {:.3}",
        gtao_tangent(vec3(0.0, -1.0, -5.0), Vec3::Y, false)
    );
    println!(
        "B: vis = {:.3}",
        gtao_tangent(vec3(0.0, -1.0, -5.4), Vec3::Y, false)
    );
    println!(
        "C: vis = {:.3} (по срезам ниже)",
        gtao_tangent(vec3(0.0, -1.0, -7.0), Vec3::Y, true)
    );
    println!(
        "D: vis = {:.3}",
        gtao_tangent(vec3(0.0, -1.0, -50.0), Vec3::Y, false)
    );
    println!(
        "E: vis = {:.3}",
        gtao_tangent(vec3(0.6, -1.0, -5.0), Vec3::Y, false)
    );
}
