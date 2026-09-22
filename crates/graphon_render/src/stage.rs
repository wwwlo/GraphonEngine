//! Каркас кадра: упорядоченные стадии, CPU-подготовка uniform'ов и кодирование.
//!
//! Порядок пассов — фиксированный список (урок Bevy 0.19). CPU-часть кадра
//! (Frame-uniform, CSM, per-object буферы) собирается здесь до прогонов стадий;
//! сами стадии только кодируют GPU-команды.

use std::time::Instant;

use glam::{Mat4, Vec3, Vec4, vec3, vec4};
use wgpu::{CommandBuffer, CommandEncoder, Device, Queue, TextureView};

use crate::bvh::{self, Aabb};
use crate::csm::fit_cascades;
use crate::debug_view::DebugView;
use crate::mesh::{MeshId, MESH_INDEX_COUNTS};
use crate::resources::{CLUSTER_SLICES, CLUSTER_TILES, CULL_ARGS_BASE, CULL_ARGS_STRIDE, FrameResources};
use crate::snapshot::{MAX_INSTANCES, MAX_POINT_LIGHTS, InstanceSnapshot, RenderSnapshot};

/// Workgroup compute-куллинга (зеркалит shaders/cull.wgsl).
pub const CULL_WORKGROUP: u32 = 64;

/// Число кадров, для которых печатается построчный лог стадий.
const LOG_FIRST_FRAMES: u64 = 10;

/// Фиксированная экспозиция фазы 1 (адаптивная — фаза 2).
const EXPOSURE: f32 = 1.0;

/// Всё, что пассу может понадобиться в кадре.
pub struct FrameContext<'a> {
    pub encoder: &'a mut CommandEncoder,
    pub resources: &'a mut FrameResources,
    pub snapshot: &'a RenderSnapshot,
    /// Целевой view свопчейна/offscreen (пишет последняя стадия).
    pub target: &'a TextureView,
    pub target_size: (u32, u32),
    /// Масштаб внутреннего рендера (1.0 = натив; <1 — FSR-апскейл в blit).
    pub render_scale: f32,
    pub frame_index: u64,
}

/// Одна стадия конвейера: имя (для логов/профайла) и функция.
pub struct Stage {
    pub name: &'static str,
    pub run: fn(&mut FrameContext),
}

/// Целевой порядок стадий (спецификация — docs/RENDER_PIPELINE.md §4).
pub fn default_stages() -> Vec<Stage> {
    vec![
        Stage { name: "gpu_cull", run: crate::passes::cull::run },
        Stage { name: "shadow_csm", run: crate::passes::shadow::run },
        Stage { name: "depth_prepass", run: crate::passes::gbuffer::run_depth_prepass },
        Stage { name: "gbuffer", run: crate::passes::gbuffer::run },
        Stage { name: "decals", run: crate::passes::decals::run },
        Stage { name: "ssao", run: crate::passes::ssao::run },
        Stage { name: "shadow_taa", run: crate::passes::shadow_taa::run },
        Stage { name: "deferred_light", run: crate::passes::light::run },
        Stage { name: "sky", run: crate::passes::sky::run },
        Stage { name: "ssr", run: crate::passes::ssr::run },
        Stage { name: "gi_trace", run: crate::passes::gi::run_trace },
        Stage { name: "gi_apply", run: crate::passes::gi::run_apply },
        Stage { name: "volumetric_fog", run: crate::passes::volumetric_fog::run },
        Stage { name: "forward_transparent", run: crate::passes::forward::run },
        Stage { name: "taa", run: crate::passes::taa::run },
        Stage { name: "post_composite", run: crate::passes::post::run_composite },
        Stage { name: "cas_sharpen", run: crate::passes::post::run_cas },
        Stage { name: "blit_to_swapchain", run: crate::passes::blit::run },
    ]
}

/// Плотность тумана у земли и высотный спад (фаза 2b, глобальные настройки).
pub const FOG_DENSITY: f32 = 0.012;
pub const FOG_HEIGHT_FALLOFF: f32 = 0.15;

/// Собирает Frame-uniform в f32-массив (побайтно зеркалит Frame в shaders/*.wgsl;
/// 192 × f32 = 768 байт — см. resources::FRAME_UNIFORM_SIZE).
#[allow(clippy::too_many_arguments)]
fn build_frame_uniform(
    snapshot: &RenderSnapshot,
    csm: &[crate::csm::Cascade],
    num_lights: u32,
    aspect: f32,
    view_proj: &Mat4,
    inv_view_proj: &Mat4,
    prev_view_proj: &Mat4,
    taa_alpha: f32,
    internal_size: (u32, u32),
    output_size: (u32, u32),
    cas_enabled: bool,
    shadow_history: bool,
) -> Vec<f32> {
    let mut u = Vec::with_capacity(320);
    fn mat(u: &mut Vec<f32>, m: &Mat4) {
        u.extend_from_slice(&m.to_cols_array());
    }
    fn v4(u: &mut Vec<f32>, x: f32, y: f32, z: f32, w: f32) {
        u.extend_from_slice(&[x, y, z, w]);
    }

    let cam = &snapshot.camera;
    mat(&mut u, view_proj);
    mat(&mut u, inv_view_proj);
    mat(&mut u, &cam.view);
    mat(&mut u, &cam.inv_view);

    v4(&mut u, cam.position.x, cam.position.y, cam.position.z, 0.0);
    // params: time, debug_view, exposure, num_point_lights
    v4(
        &mut u,
        snapshot.time_s,
        debug_view_uniform_index(snapshot.debug_view),
        EXPOSURE,
        num_lights as f32,
    );
    let shadow_debug = if snapshot.shadow_debug { snapshot.shadow_debug_level } else { 0.0 };
    v4(&mut u, cam.near, cam.far, aspect, shadow_debug);

    let default_sun = crate::snapshot::DirectionalSnapshot {
        dir_to_light: vec3(0.0, 1.0, 0.0),
        color: Vec3::ONE,
        intensity: 0.0,
    };
    let sun = snapshot.sun.unwrap_or(default_sun);
    v4(&mut u, sun.dir_to_light.x, sun.dir_to_light.y, sun.dir_to_light.z, sun.intensity);
    v4(&mut u, sun.color.x, sun.color.y, sun.color.z, 0.0);
    v4(&mut u, snapshot.ambient_sky.x, snapshot.ambient_sky.y, snapshot.ambient_sky.z, 0.0);
    v4(&mut u, snapshot.ambient_ground.x, snapshot.ambient_ground.y, snapshot.ambient_ground.z, 0.0);

    // Каскады: split_far и радиусы — по одному vec4 на все четыре; без солнца —
    // нули (шейдер смотрит intensity).
    let split_far = |i: usize| csm.get(i).map(|c| c.split_far).unwrap_or(cam.far);
    v4(&mut u, split_far(0), split_far(1), split_far(2), split_far(3));
    let radius = |i: usize| csm.get(i).map(|c| c.radius).unwrap_or(0.0);
    v4(&mut u, radius(0), radius(1), radius(2), radius(3));
    for i in 0..4 {
        let identity = Mat4::IDENTITY;
        mat(&mut u, csm.get(i).map(|c| &c.view_proj).unwrap_or(&identity));
    }
    mat(&mut u, prev_view_proj);
    // taa: x = alpha; yz = масштаб EASU (фаза 5); w = вес истории теней.
    let scale_x = internal_size.0 as f32 / output_size.0.max(1) as f32;
    let scale_y = internal_size.1 as f32 / output_size.1.max(1) as f32;
    let shadow_alpha = if snapshot.taa_enabled && shadow_history { 0.15 } else { 1.0 };
    v4(&mut u, taa_alpha, scale_x, scale_y, shadow_alpha);
    // fog: плотность, высотный спад, tan(fov/2), render_scale.
    let tan_half_fov = 1.0 / cam.proj.to_cols_array()[5];
    let fog_density = if snapshot.fog_enabled { FOG_DENSITY } else { 0.0 };
    let render_scale = internal_size.0 as f32 / output_size.0.max(1) as f32;
    v4(&mut u, fog_density, FOG_HEIGHT_FALLOFF, tan_half_fov, render_scale);
    // post: CAS strength (натив), SSR, GI, RCAS sharpness (апскейл) в стопах.
    // При масштабе < 1 шарпит RCAS после EASU — CAS в ноль.
    let native = internal_size.0 >= output_size.0;
    let cas_strength = if cas_enabled && native { 0.6 } else { 0.0 };
    let ssr_on = if snapshot.ssr_enabled { 1.0 } else { 0.0 };
    let gi_on = if snapshot.gi_enabled { 1.0 } else { 0.0 };
    let rcas = if cas_enabled && !native { RCAS_SHARPNESS } else { 0.0 };
    v4(&mut u, cas_strength, ssr_on, gi_on, rcas);
    debug_assert_eq!(u.len() * 4, crate::resources::FRAME_UNIFORM_SIZE as usize);
    u
}

/// Резкость RCAS в «стопах» (0 = максимум; FsrRcasCon, фаза 5).
pub const RCAS_SHARPNESS: f32 = 0.2;

/// Гальтон-последовательность для субпиксельного джиттера TAA.
fn halton(mut index: u32, base: u32) -> f32 {
    let mut f = 1.0;
    let mut r = 0.0;
    while index > 0 {
        f /= base as f32;
        r += f * (index % base) as f32;
        index /= base;
    }
    r
}

/// Запись инстанса в storage-буфер (256 байт, зеркалит Object в cull/mesh
/// шейдерах): model, normal_mat, prev_model, albedo, params, bounds, info.
fn build_instance_record(instance: &InstanceSnapshot, mesh: MeshId) -> Vec<f32> {
    let mut normal = instance.model.inverse().transpose();
    if !normal.to_cols_array().iter().all(|v| v.is_finite()) {
        normal = Mat4::IDENTITY;
    }
    // Консервативная сфера границ для GPU-куллинга: центр из модели,
    // радиус = наибольшая ось × полудиагональ единичного меша × запас.
    let m = &instance.model;
    let scale = m
        .x_axis
        .length()
        .max(m.y_axis.length())
        .max(m.z_axis.length());
    let bound = match mesh {
        MeshId::Plane => std::f32::consts::FRAC_1_SQRT_2,
        MeshId::Cube => 0.75f32.sqrt(),
        MeshId::Sphere => 1.0,
    };
    let center = (*m * Vec4::W).truncate();

    let mut u = Vec::with_capacity(64);
    u.extend_from_slice(&m.to_cols_array());
    u.extend_from_slice(&normal.to_cols_array());
    u.extend_from_slice(&instance.prev_model.to_cols_array());
    u.extend_from_slice(&[
        instance.material.albedo.x,
        instance.material.albedo.y,
        instance.material.albedo.z,
        1.0,
    ]);
    u.extend_from_slice(&[
        instance.material.roughness,
        instance.material.metalness,
        instance.material.emissive_intensity,
        if instance.material.checker { 1.0 } else { 0.0 },
    ]);
    u.extend_from_slice(&[center.x, center.y, center.z, scale * bound * 1.05]);
    u.extend_from_slice(&[mesh_index(mesh) as f32, 0.0, 0.0, 0.0]);
    debug_assert_eq!(u.len() * 4, crate::resources::INSTANCE_RECORD_SIZE as usize);
    u
}

/// Сцена для GI-фолбэка (фаза 5): прокси + BVH в одном f32-плоском буфере.
/// Раскладка (vec4-слоты): [0] заголовок (ns, nb, num_nodes, 0); сферы по
/// 1 vec4; OBB по 4 vec4 (inv_model, column-major); узлы BVH — интерьер 2
/// vec4 `[min, left], [max, right]`, лист 4 vec4 `[min, -1], [max, count],
/// [id0..id3], [пад]`. id < ns → сфера, иначе OBB (id−ns). Земля — неявная
/// плоскость y=0 в шейдере. Раскладка зеркалится в shaders/gi_trace.wgsl.
pub(crate) fn build_gi_scene(snapshot: &RenderSnapshot) -> Vec<f32> {
    let mut spheres: Vec<[f32; 4]> = Vec::new();
    let mut boxes: Vec<[f32; 4]> = Vec::new();
    let mut aabbs: Vec<Aabb> = Vec::new();

    for inst in snapshot.instances.iter().take(MAX_INSTANCES) {
        match inst.mesh {
            MeshId::Sphere => {
                let c = (inst.model.w_axis).truncate();
                let r = inst.model.x_axis.length();
                spheres.push([c.x, c.y, c.z, r]);
                aabbs.push(Aabb {
                    min: [c.x - r, c.y - r, c.z - r],
                    max: [c.x + r, c.y + r, c.z + r],
                });
            }
            MeshId::Cube => {
                let inv = inst.model.inverse();
                let mut aabb = Aabb { min: [f32::MAX; 3], max: [f32::MIN; 3] };
                for x in [-0.5f32, 0.5] {
                    for y in [-0.5f32, 0.5] {
                        for z in [-0.5f32, 0.5] {
                            let p = inv * vec4(x, y, z, 1.0);
                            let p = p.truncate() / p.w;
                            for a in 0..3 {
                                aabb.min[a] = aabb.min[a].min(p[a]);
                                aabb.max[a] = aabb.max[a].max(p[a]);
                            }
                        }
                    }
                }
                boxes.extend_from_slice(&inv.to_cols_array_2d().map(|c| [c[0], c[1], c[2], c[3]]));
                aabbs.push(aabb);
            }
            MeshId::Plane => {}
        }
    }

    let tree = bvh::build(&aabbs);
    let mut v = Vec::with_capacity(4 + spheres.len() + boxes.len() + tree.nodes.len() * 4);
    v.push(spheres.len() as f32);
    v.push(boxes.len() as f32 / 4.0);
    v.push(tree.node_count() as f32);
    v.push(0.0);
    v.extend(spheres.iter().flat_map(|s| s.iter().copied()));
    v.extend(boxes.iter().flat_map(|b| b.iter().copied()));
    v.extend(tree.nodes.iter().flat_map(|n| n.iter().copied()));
    v
}

/// Сетка кластеров: bit j кластера = «огень №j светит сюда».
/// Консервативно: AABB проекции светящейся сферы × слайсы по дистанции.
fn build_light_clusters(
    snapshot: &RenderSnapshot,
    aspect: f32,
    tan_half_fov: f32,
) -> Vec<u32> {
    let mut clusters = vec![0u32; (CLUSTER_TILES * CLUSTER_TILES * CLUSTER_SLICES) as usize];
    let cam = &snapshot.camera;
    let near = cam.near;
    let far = cam.far;

    for (i, light) in snapshot.lights.iter().enumerate().take(MAX_POINT_LIGHTS) {
        let view = cam.view.transform_point3(light.position);
        let d = -view.z;
        let r = light.radius;
        // Огонь вне дальнего/ближнего диапазона целиком.
        if d + r < near || d - r > far {
            continue;
        }

        // Экранный AABB сферы (консервативно, через проекцию радиуса).
        let clip = cam.view_proj * vec4(light.position.x, light.position.y, light.position.z, 1.0);
        if clip.w <= 0.0 {
            continue; // за камерой
        }
        let ndc = clip.truncate() / clip.w;
        let radius_ndc_y = r / (d.max(0.1) * tan_half_fov);
        let radius_ndc_x = radius_ndc_y / aspect.max(0.1);
        let cu = ndc.x * 0.5 + 0.5;
        let cv = 0.5 - ndc.y * 0.5;
        let x0 = ((cu - radius_ndc_x * 0.5) * CLUSTER_TILES as f32).floor().clamp(0.0, 15.0) as u32;
        let x1 = ((cu + radius_ndc_x * 0.5) * CLUSTER_TILES as f32).ceil().clamp(0.0, 15.0) as u32;
        let y0 = ((cv - radius_ndc_y * 0.5) * CLUSTER_TILES as f32).floor().clamp(0.0, 15.0) as u32;
        let y1 = ((cv + radius_ndc_y * 0.5) * CLUSTER_TILES as f32).ceil().clamp(0.0, 15.0) as u32;

        // Слайсы по глубине: пересечение [d−r, d+r] с сеткой [near, far].
        let nd = (d - near) / (far - near);
        let nd_r = r / (far - near);
        let s0 = ((nd - nd_r) * CLUSTER_SLICES as f32).floor().clamp(0.0, 15.0) as u32;
        let s1 = ((nd + nd_r) * CLUSTER_SLICES as f32).ceil().clamp(0.0, 15.0) as u32;

        let bit = 1u32 << i;
        for s in s0..=s1 {
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let idx = ((s * CLUSTER_TILES + y) * CLUSTER_TILES + x) as usize;
                    clusters[idx] |= bit;
                }
            }
        }
    }
    clusters
}

/// Рендерер: стадии, ресурсы и CPU-подготовка кадра.
pub struct Renderer {
    stages: Vec<Stage>,
    resources: FrameResources,
    frame_index: u64,
    warned_instances: bool,
    /// Static-часть indirect-аргументов (indexCount) пишется один раз.
    args_initialized: bool,
    /// id мешей для фильтра vs_shadow пишутся один раз.
    shadow_mesh_ids_written: bool,
    /// view_proj прошлого кадра (с джиттером) для репроекции TAA.
    prev_view_proj: Option<Mat4>,
    /// Каскады прошлого кадра (репроекция теневого TAA, фаза 5b).
    prev_csm: Option<[Mat4; 4]>,
    /// Масштаб внутреннего рендера (фаза 3: апскейл; 1.0 = натив).
    render_scale: f32,
}

impl Renderer {
    pub fn new(
        device: &Device,
        target_format: wgpu::TextureFormat,
        size: (u32, u32),
        render_scale: f32,
    ) -> Self {
        let scale = render_scale.clamp(0.25, 1.0);
        let internal = (
            (size.0 as f32 * scale) as u32,
            (size.1 as f32 * scale) as u32,
        );
        Self {
            stages: default_stages(),
            resources: FrameResources::new(
                device,
                target_format,
                (internal.0.max(1), internal.1.max(1)),
                size,
            ),
            frame_index: 0,
            warned_instances: false,
            args_initialized: false,
            shadow_mesh_ids_written: false,
            prev_view_proj: None,
            prev_csm: None,
            render_scale: scale,
        }
    }

    /// Прогоняет все стадии и возвращает командный буфер кадра.
    /// Вызывающий делает submit и present.
    pub fn render(
        &mut self,
        device: &Device,
        queue: &Queue,
        snapshot: &RenderSnapshot,
        target: &TextureView,
        target_size: (u32, u32),
    ) -> CommandBuffer {
        // Внутренний размер кадра (апскейл, фаза 3): рендерим в scaled
        // таргетах, blit (фаза 5: FSR EASU+RCAS) растягивает в свопчейн.
        let internal_size = (
            ((target_size.0 as f32) * self.render_scale) as u32,
            ((target_size.1 as f32) * self.render_scale) as u32,
        );
        let internal_size = (internal_size.0.max(1), internal_size.1.max(1));
        self.resources.ensure_size(device, internal_size, target_size);

        let instance_count = snapshot.instances.len().min(MAX_INSTANCES);
        if snapshot.instances.len() > MAX_INSTANCES && !self.warned_instances {
            log::warn!(
                "инстансов {} > пула {MAX_INSTANCES}, лишние обрезаны",
                snapshot.instances.len()
            );
            self.warned_instances = true;
        }

        // --- CPU-подготовка uniform'ов -----------------------------------
        let t_frame = Instant::now();
        let cam = &snapshot.camera;
        let sun_dir = snapshot
            .sun
            .filter(|s| s.intensity > 0.0)
            .map(|s| s.dir_to_light)
            .unwrap_or_else(|| vec3(0.0, 1.0, 0.0));
        let csm = if snapshot.sun.map(|s| s.intensity > 0.0).unwrap_or(false) {
            let mut cascades = fit_cascades(cam.inv_view_proj, sun_dir, cam.near, cam.far);
            // Диагностика (level ≥ 3.5): каскад 0 = матрица камеры (изоляция бага
            // теневого пасса от CSM-математики).
            if snapshot.shadow_debug && snapshot.shadow_debug_level >= 3.5 {
                for cascade in cascades.iter_mut() {
                    cascade.view_proj = cam.view_proj;
                    cascade.split_far = cam.far;
                    cascade.radius = 20.0;
                }
            }
            cascades
        } else {
            Vec::new()
        };

        let num_lights = snapshot.lights.len().min(MAX_POINT_LIGHTS) as u32;
        let aspect = internal_size.0 as f32 / internal_size.1.max(1) as f32;

        // --- Джиттер TAA (Гальтон 2/3, 8 фаз) -----------------------------
        let jitter_index = (self.frame_index % 8) as u32 + 1;
        let jx = (halton(jitter_index, 2) - 0.5) * 2.0 / internal_size.0.max(1) as f32;
        let jy = (halton(jitter_index, 3) - 0.5) * 2.0 / internal_size.1.max(1) as f32;
        // Сдвиг NDC после перспективного деления: c3.x += jx * c3.w.
        let mut proj_cols = cam.proj.to_cols_array();
        proj_cols[12] += jx * proj_cols[15];
        proj_cols[13] += jy * proj_cols[15];
        let proj_jittered = Mat4::from_cols_array(&proj_cols);
        let view_proj = proj_jittered * cam.view;
        let inv_view_proj = view_proj.inverse();

        let prev_view_proj = self.prev_view_proj.unwrap_or(view_proj);
        // Первый кадр / выключенный TAA — alpha=1 (прозрачная история).
        let taa_alpha = if snapshot.taa_enabled && self.prev_view_proj.is_some() {
            0.1
        } else {
            1.0
        };

        let frame_uniform = build_frame_uniform(
            snapshot,
            &csm,
            num_lights,
            aspect,
            &view_proj,
            &inv_view_proj,
            &prev_view_proj,
            taa_alpha,
            internal_size,
            target_size,
            snapshot.cas_enabled,
            self.prev_csm.is_some(),
        );
        if self.frame_index == 0 {
            log::info!(
                "DBG uniform: misc={:?} sun={:?} len={}",
                &frame_uniform[72..80],
                &frame_uniform[76..80],
                frame_uniform.len()
            );
        }
        queue.write_buffer(&self.resources.frame_buffer, 0, frame_uniform_as_bytes(&frame_uniform));

        let mut lights_uniform = vec![0.0f32; MAX_POINT_LIGHTS * 8];
        for (i, light) in snapshot.lights.iter().take(MAX_POINT_LIGHTS).enumerate() {
            let base = i * 8;
            lights_uniform[base..base + 4].copy_from_slice(&[
                light.position.x, light.position.y, light.position.z, light.radius,
            ]);
            lights_uniform[base + 4..base + 8]
                .copy_from_slice(&[light.color.x, light.color.y, light.color.z, 0.0]);
        }
        queue.write_buffer(
            &self.resources.lights_buffer,
            0,
            frame_uniform_as_bytes(&lights_uniform),
        );

        // Кластерные битмаски света (фаза 3, приём Bevy).
        let clusters = build_light_clusters(snapshot, aspect, 1.0 / cam.proj.to_cols_array()[5]);
        queue.write_buffer(&self.resources.cluster_buffer, 0, cluster_bytes(&clusters));

        // Сцена для GI-фолбэка: прокси + BVH (фаза 5), буфер растёт при
        // необходимости.
        let gi_scene = build_gi_scene(snapshot);
        let gi_bytes = (gi_scene.len() * 4) as u64;
        self.resources.ensure_gi_proxy_capacity(device, gi_bytes);
        queue.write_buffer(&self.resources.gi_proxy_buffer, 0, f32_bytes(&gi_scene));

        // Инстансы (фаза 5): одна запись на объект в общий storage-буфер.
        let mut instance_data = Vec::with_capacity(instance_count * 64);
        for instance in snapshot.instances.iter().take(instance_count) {
            instance_data.extend_from_slice(&build_instance_record(instance, instance.mesh));
        }
        if !instance_data.is_empty() {
            queue.write_buffer(
                self.resources.instances_buffer(),
                0,
                frame_uniform_as_bytes(&instance_data),
            );
        }

        // Статика indirect-аргументов (indexCount мешей) — один раз.
        if !self.args_initialized {
            let mut args = vec![0u32; (CULL_ARGS_STRIDE * 3) as usize];
            for (m, count) in MESH_INDEX_COUNTS.iter().enumerate() {
                args[m * CULL_ARGS_STRIDE as usize] = *count;
            }
            queue.write_buffer(
                self.resources.cull_buffer(),
                CULL_ARGS_BASE * 4,
                cluster_bytes(&args),
            );
            self.args_initialized = true;
        }

        // id мешей для фильтра vs_shadow — один раз: слоты по 256 Б,
        // x = mesh_index (0 plane, 1 cube, 2 sphere).
        if !self.shadow_mesh_ids_written {
            let mut ids = vec![0u32; 4 * 64];
            for (m, slot) in ids.chunks_exact_mut(64).enumerate() {
                slot[0] = m as u32;
            }
            queue.write_buffer(self.resources.shadow_mesh_ids(), 0, cluster_bytes(&ids));
            self.shadow_mesh_ids_written = true;
        }

        for (i, decal) in snapshot.decals.iter().take(crate::snapshot::MAX_DECALS).enumerate() {
            let mut data = Vec::with_capacity(40);
            data.extend_from_slice(&decal.model.to_cols_array());
            data.extend_from_slice(&decal.inv_model.to_cols_array());
            data.extend_from_slice(&[decal.color.x, decal.color.y, decal.color.z, decal.alpha]);
            data.extend_from_slice(&[decal.roughness, 0.0, 0.0, 0.0]);
            queue.write_buffer(self.resources.decal_buffer(i), 0, frame_uniform_as_bytes(&data));
        }

        for cascade in 0..crate::draw_list::SHADOW_CASCADES {
            if let Some(c) = csm.get(cascade) {
                queue.write_buffer(
                    self.resources.shadow_vp(cascade).1,
                    0,
                    frame_uniform_as_bytes(&c.view_proj.to_cols_array()),
                );
            }
        }

        // --- Стадии --------------------------------------------------------
        let prep_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("graphon frame"),
        });

        {
            let mut ctx = FrameContext {
                encoder: &mut encoder,
                resources: &mut self.resources,
                snapshot,
                target,
                target_size: internal_size,
                render_scale: self.render_scale,
                frame_index: self.frame_index,
            };

            for stage in &self.stages {
                let started = Instant::now();
                (stage.run)(&mut ctx);
                if self.frame_index < LOG_FIRST_FRAMES {
                    log::info!(
                        "frame {}: stage {} — {:.3} ms",
                        self.frame_index,
                        stage.name,
                        started.elapsed().as_secs_f32() * 1000.0
                    );
                }
            }
        }

        // Периодический расклад кадра: CPU-подготовка (там write_buffer,
        // который может блокироваться на занятой очереди) против стадий.
        if self.frame_index % 120 == 0 {
            let total_ms = t_frame.elapsed().as_secs_f32() * 1000.0;
            log::info!(
                "frame {}: cpu-подготовка (write_buffer) {prep_ms:.2} ms, весь render() {total_ms:.2} ms",
                self.frame_index
            );
        }

        self.frame_index += 1;
        self.prev_view_proj = Some(view_proj);
        if csm.len() == crate::draw_list::SHADOW_CASCADES {
            let mats = [csm[0].view_proj, csm[1].view_proj, csm[2].view_proj, csm[3].view_proj];
            self.prev_csm = Some(mats);
        }
        encoder.finish()
    }

    /// Текущий номер кадра (для логов снаружи).
    pub fn frame_index(&self) -> u64 {
        self.frame_index
    }

    /// Теневой атлас (диагностика: дамп содержимого).
    pub fn shadow_atlas(&self) -> &wgpu::Texture {
        self.resources.shadow_atlas_texture()
    }


}

fn mesh_index(mesh: MeshId) -> u32 {
    match mesh {
        MeshId::Plane => 0,
        MeshId::Cube => 1,
        MeshId::Sphere => 2,
    }
}

/// &[f32] → &[u8] (plain f32, без зависимостей).
fn frame_uniform_as_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[u32] → &[u8] (битмаски кластеров).
fn cluster_bytes(data: &[u32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// &[f32] → &[u8] (прокси сцены).
fn f32_bytes(data: &[f32]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(data.as_ptr().cast::<u8>(), std::mem::size_of_val(data)) }
}

/// Итерация DebugView → uniform-индекс (для params.y).
fn debug_view_uniform_index(view: DebugView) -> f32 {
    match view {
        DebugView::Final => 0.0,
        DebugView::Unlit => 1.0,
        DebugView::Depth => 2.0,
        DebugView::Normals => 3.0,
        DebugView::LightBuffer => 4.0,
        DebugView::GBuffer0 => 5.0,
        DebugView::GBuffer1 => 6.0,
        DebugView::GBuffer2 => 7.0,
        DebugView::Ssao => 8.0,
        DebugView::Velocity => 9.0,
        DebugView::MaterialMask => 10.0,
        DebugView::Gi => 11.0,
    }
}
