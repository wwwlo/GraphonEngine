//! Запекание объёма световых проб (APV этап 3, адаптивные брики):
//! планировщик кирпичей (`bricks.rs`) строит базовую сетку + вставки
//! уточнения в плотной геометрии; для каждого кирпича — GPU-трассировка
//! (`shaders/probe_bake.wgsl`) по мировому BVH статики + валидация/сдвиг
//! проб и dilation на CPU (тот же TriBvh). Данные сцены для бейка —
//! мировой треугольный суп с альбедо/эмиссивом (`collect_render_triangles`
//! у мира), свет — солнце и точечные из мира. Каждый кирпич — запись
//! uniform-таблицы meta рантайма (сэмплинг с кроссфейдом — probes.wgsl).
//!
//! Редактор передаёт фоновому потоку свой device и неизменяемый источник
//! неба после успешной отправки выбранного кадра; смоуки передают device явно.

use glam::Vec3;
use graphon_render::mesh::CpuMesh;
use graphon_render::probe::{ProbeVolumeData, SH_FLOATS_PER_PROBE};
use graphon_render::raytracing::{
    pack_bake_blas, wide_bvh_width, GpuBlasBuilder, GpuBlasRefit, WideBuilder, WidePlan, WideTree,
};
use graphon_render::tri_bvh::TriBvh;

use crate::scene::SceneProbeVolume;

use super::bricks::plan_bricks;

/// WGSL запекания (include_str! — как шейдеры рендер-крейта).
const SHADER_SRC: &str = concat!(
    include_str!("../../../../shaders/triangle_intersect.wgsl"),
    "\n",
    include_str!("../../../../shaders/triangle_wide_query.wgsl"),
    "\n",
    include_str!("../../../../shaders/celestial_model.wgsl"),
    "\n",
    include_str!("../../../../shaders/sky_radiance.wgsl"),
    "\n",
    include_str!("../../../../shaders/probe_bake.wgsl")
);

/// Кап проб на запекание (суммарно по всем кирпичам; 40³ = 64000 проб ×
/// 27 f32 ≈ 6,9 МБ SH — потолок v1, брики расходуют его экономнее).
pub const MAX_PROBES: usize = 65536;

/// Прогресс бейка (этап 4): потокобезопасные счётчики. Бейк идёт в
/// отдельном потоке (probe_panel), UI читает раз в кадр; total ставит
/// bake() после планирования, done — после readback каждого кирпича.
#[derive(Default, Clone)]
pub struct BakeProgress {
    pub done: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    pub total: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

/// Активный бейк в потоке (этап 4): прогресс + ячейка результата.
/// Секция «Объём проб» на каждом кадре проверяет result и забирает его
/// (пишет .gepv, привязывает к вольюму). Параметры, которыми пекли, —
/// в job: конфиг вольюма за время бейка могут изменить.
pub struct ProbeBakeJob {
    /// The frame carrying this request may not be coalesced away.
    pub(crate) sky_request: Option<ProbeSkyReply>,
    pub(crate) scene_serial: u64,
    pub(crate) registry_generation: u64,
    /// Имя вольюма (ключ probe_last_bake, имя файла .gepv).
    pub name: String,
    /// Индекс вольюма на момент старта (в списке его могли удалить —
    /// тогда пишем только файл и результат).
    pub index: usize,
    pub rays_per_probe: u32,
    pub bounce: bool,
    pub progress: BakeProgress,
    pub result: std::sync::Arc<
        std::sync::Mutex<Option<Result<(Vec<ProbeVolumeData>, ProbeBakeStats), String>>>,
    >,
}

/// Минимальная дистанция пробы до геометрии (м): ближе — сдвиг/невалидность.
const PROBE_MIN_DIST: f32 = 0.1;

/// Параметры бейка: настройка ноды «Мир», сериализуется в .ges
/// (GesSettings.probe_bake, skip-default).
#[derive(Clone, Copy, PartialEq, Debug, serde::Serialize, serde::Deserialize)]
pub struct ProbeBakeConfig {
    /// Косинус-лучей на пробу (32..=512).
    pub rays_per_probe: u32,
    /// 1 отскок непрямого света (цветовая подсветка интерьеров).
    pub bounce: bool,
    /// Адаптивные брики (этап 3): базовая сетка + вставки spacing/2 (/4 в
    /// ядрах) в плотной геометрии. false — равномерная базовая сетка.
    #[serde(default = "default_adaptive")]
    pub adaptive: bool,
}

fn default_adaptive() -> bool {
    true
}

impl ProbeBakeConfig {
    /// Дефолтные параметры не пишутся в .ges (как SsaoSettings::is_default).
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl Default for ProbeBakeConfig {
    fn default() -> Self {
        Self {
            rays_per_probe: 128,
            bounce: true,
            adaptive: true,
        }
    }
}

/// Статистика последнего бейка (окно показывает под кнопкой).
#[derive(Clone, Debug)]
pub struct ProbeBakeStats {
    pub probes: usize,
    pub valid: usize,
    pub tris: usize,
    pub millis: u64,
    /// Число кирпичей (этап 3): 1 — равномерная сетка, иначе база + вставки.
    pub bricks: usize,
}

/// Точечный свет для бейка (позиция — мировая).
#[derive(Clone, Copy, Debug)]
pub struct BakeLight {
    pub pos: [f32; 3],
    pub radius: f32,
    /// rgb × интенсивность.
    pub color: [f32; 3],
}

/// Immutable view from the exact submitted frame requested by the editor.
pub struct ProbeSkyFrame {
    pub override_sun: bool,
    pub optics: [[f32; 4]; 16],
    pub sun: Option<([f32; 3], [f32; 3])>,
    pub device: wgpu::Device,
    pub queue: wgpu::Queue,
    pub sampled: Option<(wgpu::Texture, f32)>,
}
pub type ProbeSkyReply = std::sync::mpsc::Sender<Result<ProbeSkyFrame, String>>;

/// Frozen environment and explicit lights. None is procedural diffuse sky
/// without an analytic disk: direct sunlight is already sampled by NEE.
#[derive(Clone, Debug, Default)]
pub struct BakeEnv {
    pub sky_optics: [[f32; 4]; 16],
    /// Rgba16Float equirect and linear gain; the texture belongs to the bake device.
    pub sampled_sky: Option<(wgpu::Texture, f32)>,
    /// Направление к солнцу (нормированное) и цвет × интенсивность.
    pub sun: Option<([f32; 3], [f32; 3])>,
    pub lights: Vec<BakeLight>,
}

/// Запекание (этап 3, адаптивные брики): план кирпичей (базовая сетка +
/// вставки уточнения в плотной геометрии), для каждого — трейс на GPU (SH),
/// валидация/сдвиг + dilation на CPU. Сцена (BVH/свет/пайплайн) готовится
/// один раз, диспатчей — по числу кирпичей.
/// `tris/albedos/emissives` параллельные списки мирового супа статики.
/// `density`/`boxes` — этап 4: множитель плотности и ручные боксы
/// (adjustment/exclusion), вход планировщика кирпичей.
/// Возвращает список кирпичей ([0] — базовая сетка).
pub fn bake(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    tris: &[[Vec3; 3]],
    albedos: &[[f32; 3]],
    emissives: &[[f32; 3]],
    env: &BakeEnv,
    volume: &SceneProbeVolume,
    config: &ProbeBakeConfig,
    density: f32,
    boxes: &[crate::scene::ProbeDensityBox],
    progress: Option<&BakeProgress>,
) -> Result<(Vec<ProbeVolumeData>, ProbeBakeStats), String> {
    let started = std::time::Instant::now();
    if tris.is_empty() {
        return Err("статика для запекания пуста (нет ни одного треугольника)".to_string());
    }
    let plan = plan_bricks(tris, volume, config.adaptive, density, boxes);
    let total: usize = plan
        .iter()
        .map(|b| b.dims[0] as usize * b.dims[1] as usize * b.dims[2] as usize)
        .sum();
    if total > MAX_PROBES {
        // Разбивка, чтобы было ясно, чем раздут план: базовая сетка —
        // разрешением, вставки — плотностью/боксами.
        let base: usize = {
            let b = &plan[0];
            b.dims[0] as usize * b.dims[1] as usize * b.dims[2] as usize
        };
        return Err(format!(
            "план бриков = {total} проб > капа {MAX_PROBES} \
             (базовая сетка {base} + {} вставок на {} проб; \
             уменьшите разрешение/плотность или закройте exclusion-боксами)",
            plan.len() - 1,
            total - base
        ));
    }
    if let Some(p) = &progress {
        p.total
            .store(plan.len(), std::sync::atomic::Ordering::SeqCst);
        p.done.store(0, std::sync::atomic::Ordering::SeqCst);
    }

    // Мировой BVH статики: CpuMesh из супа (позиции + пустые атрибуты) —
    // тот же TriBvh, что в .gem; рейкаст CPU для валидации.
    let mut cpu = CpuMesh {
        vertices: Vec::with_capacity(tris.len() * 3),
        indices: Vec::with_capacity(tris.len() * 3),
    };
    for tri in tris {
        for v in tri {
            let mut vtx = [0.0f32; 16];
            vtx[0] = v.x;
            vtx[1] = v.y;
            vtx[2] = v.z;
            cpu.vertices.push(vtx);
        }
    }
    for i in 0..tris.len() as u32 {
        cpu.indices
            .extend_from_slice(&[i * 3, i * 3 + 1, i * 3 + 2]);
    }
    let bvh = TriBvh::build(&cpu);

    // GPU-пакеты: узлы BVH (12 f32) и треугольники с материалом (20 f32).
    let limits = device.limits();
    let max_bytes = u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
    let (mut arena, job) = pack_bake_blas(&cpu, &bvh, max_bytes).ok_or_else(|| {
        "APV triangle BLAS exceeds device limits or contains invalid geometry".to_string()
    })?;
    let binary_slots = arena.len() as u32;
    let wide_plan = WidePlan::new(
        wide_bvh_width(),
        binary_slots,
        &[WideTree {
            root: job.scene[1],
            nodes: job.nodes,
        }],
        (max_bytes / 16).saturating_sub(u64::from(binary_slots)),
    );
    if let Some(plan) = &wide_plan {
        let size = arena.len() + plan.slots() as usize;
        arena.extend_from_slice(plan.header());
        arena.resize(size, [0.0; 4]);
    }
    let node_f32 = arena.as_flattened();
    let mut tri_f32 = Vec::with_capacity(tris.len() * 20);
    for (i, tri) in tris.iter().enumerate() {
        for v in tri {
            tri_f32.extend_from_slice(&[v.x, v.y, v.z, 0.0]);
        }
        tri_f32.extend_from_slice(&[albedos[i][0], albedos[i][1], albedos[i][2], 0.0]);
        tri_f32.extend_from_slice(&[emissives[i][0], emissives[i][1], emissives[i][2], 0.0]);
    }

    let mut light_f32 = Vec::with_capacity(env.lights.len() * 8);
    for l in &env.lights {
        light_f32.extend_from_slice(&[l.pos[0], l.pos[1], l.pos[2], l.radius]);
        light_f32.extend_from_slice(&[l.color[0], l.color[1], l.color[2], 0.0]);
    }
    if light_f32.is_empty() {
        light_f32.resize(8, 0.0); // storage-буфер пустым не бывает
    }

    let buf = |label: &str, contents: &[f32], usage: wgpu::BufferUsages| {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some(label),
            size: (contents.len() * 4) as wgpu::BufferAddress,
            usage: usage | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    };
    let lights_buf = buf("probe bake lights", &light_f32, wgpu::BufferUsages::STORAGE);
    let nodes_buf = buf(
        "probe bake bvh nodes",
        node_f32,
        wgpu::BufferUsages::STORAGE,
    );
    let tris_buf = buf("probe bake bvh tris", &tri_f32, wgpu::BufferUsages::STORAGE);
    queue.write_buffer(&lights_buf, 0, &f32_bytes(&light_f32));
    queue.write_buffer(&nodes_buf, 0, &f32_bytes(node_f32));
    queue.write_buffer(&tris_buf, 0, &f32_bytes(&tri_f32));
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("APV shared GPU BLAS build"),
    });
    let built = GpuBlasBuilder::new(device).encode(device, &mut encoder, &nodes_buf, &[job]);
    GpuBlasRefit::new(device).encode(device, &mut encoder, &nodes_buf, &built);
    if let Some(plan) = &wide_plan {
        WideBuilder::new(device).encode(device, &mut encoder, &nodes_buf, 0, plan);
    }
    queue.submit([encoder.finish()]);

    // A valid binding is required even for the analytic branch. The dummy
    // texel is never sampled and wgpu guarantees zero initial contents.
    let dummy;
    let (sky_texture, sky_gain) = match &env.sampled_sky {
        Some((tex, gain)) => (tex, gain.max(0.0)),
        None => {
            dummy = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("APV analytic sky placeholder"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: wgpu::TextureFormat::Rgba16Float,
                usage: wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            (&dummy, -1.0)
        }
    };
    let sky_view = sky_texture.create_view(&Default::default());
    let sky_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
        label: Some("APV sky equirect"),
        address_mode_u: wgpu::AddressMode::Repeat,
        mag_filter: wgpu::FilterMode::Linear,
        min_filter: wgpu::FilterMode::Linear,
        ..Default::default()
    });
    let optics: Vec<f32> = env.sky_optics.iter().flatten().copied().collect();
    let optics_buf = buf(
        "APV frozen celestial optics",
        &optics,
        wgpu::BufferUsages::UNIFORM,
    );
    queue.write_buffer(&optics_buf, 0, &f32_bytes(&optics));
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("probe bake bgl"),
        entries: &[
            uniform_entry(0),
            uniform_entry(96),
            storage_entry(1, true),
            storage_entry(2, true),
            storage_entry(3, true),
            storage_entry(4, false),
            wgpu::BindGroupLayoutEntry {
                binding: 5,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 6,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                count: None,
            },
        ],
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("probe bake pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("probe_bake.wgsl"),
        source: wgpu::ShaderSource::Wgsl(if wide_plan.is_some() {
            SHADER_SRC.into()
        } else {
            SHADER_SRC
                .replace(
                    "const RT_WIDE_ENABLED: bool = true;",
                    "const RT_WIDE_ENABLED: bool = false;",
                )
                .into()
        }),
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("probe bake pipeline"),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("cs_bake"),
        compilation_options: wgpu::PipelineCompilationOptions::default(),
        cache: None,
    });

    let (sun_dir, sun_color) = env
        .sun
        .map(|(d, c)| (Vec3::from_array(d).normalize_or_zero().to_array(), c))
        .unwrap_or(([0.0; 3], [0.0; 3]));
    let sun_flag = if env.sun.is_some() { 1.0 } else { 0.0 };

    // Диспатч на кирпич: параметры и выходной буфер свои, сцена общая.
    let mut bricks = Vec::with_capacity(plan.len());
    let mut total_valid = 0usize;
    for (bi, grid) in plan.iter().enumerate() {
        let dims = grid.dims;
        let origin = Vec3::from_array(grid.origin);
        let spacing = Vec3::from_array(grid.spacing);
        let count = dims[0] as usize * dims[1] as usize * dims[2] as usize;
        // BakeParams: 4×u32 + 6×vec4 = 28 f32 (112 Б, alignment uniform ок).
        let mut params = Vec::with_capacity(28);
        params.extend_from_slice(&[
            count as f32,
            config.rays_per_probe as f32,
            if config.bounce { 1.0 } else { 0.0 },
            tris.len() as f32,
        ]);
        params.extend_from_slice(&[dims[0] as f32, dims[1] as f32, dims[2] as f32, 0.0]);
        params.extend_from_slice(&[origin.x, origin.y, origin.z, 0.0]);
        params.extend_from_slice(&[spacing.x, spacing.y, spacing.z, 0.0]);
        params.extend_from_slice(&[sun_dir[0], sun_dir[1], sun_dir[2], sun_flag]);
        params.extend_from_slice(&[sun_color[0], sun_color[1], sun_color[2], 0.0]);
        params.extend_from_slice(&[
            env.lights.len() as f32,
            f32::from_bits(job.scene[1]),
            f32::from_bits(if wide_plan.is_some() { binary_slots } else { 0 }),
            sky_gain,
        ]);

        let params_buf = buf("probe bake params", &params, wgpu::BufferUsages::UNIFORM);
        let sh_len = count * SH_FLOATS_PER_PROBE;
        let out_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe bake out sh"),
            size: (sh_len * 4) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("probe bake readback"),
            size: (sh_len * 4) as wgpu::BufferAddress,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        queue.write_buffer(&params_buf, 0, &f32_bytes(&params));

        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("probe bake group"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: params_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: lights_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: nodes_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 3,
                    resource: tris_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 4,
                    resource: out_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 96,
                    resource: optics_buf.as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 5,
                    resource: wgpu::BindingResource::TextureView(&sky_view),
                },
                wgpu::BindGroupEntry {
                    binding: 6,
                    resource: wgpu::BindingResource::Sampler(&sky_sampler),
                },
            ],
        });

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("probe bake encoder"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
                label: Some("probe bake pass"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups((count as u32 + 63) / 64, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&out_buf, 0, &readback, 0, (sh_len * 4) as u64);
        let brick_submission = queue.submit([encoder.finish()]);

        let (tx, rx) = std::sync::mpsc::channel();
        readback.slice(..).map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(brick_submission),
                timeout: None,
            })
            .map_err(|e| format!("бейк проб: poll: {e}"))?;
        rx.recv()
            .expect("map callback")
            .map_err(|e| format!("бейк проб: map: {e}"))?;
        let sh: Vec<f32> = {
            let data = readback
                .slice(..)
                .get_mapped_range()
                .map_err(|e| format!("бейк проб: mapped range: {e}"))?;
            data.chunks_exact(4)
                .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
                .collect()
        };
        // Прогресс (этап 4): кирпич готов целиком (GPU + readback) — тикаем
        // счётчик и пишем в консоль, чтобы минутный бейк не выглядел висюком.
        if let Some(p) = &progress {
            let done = p.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            log::info!("бейк проб: кирпич {done}/{}", plan.len());
        } else {
            log::info!("бейк проб: кирпич {}/{}", bi + 1, plan.len());
        }

        // Валидация/сдвиг + dilation (CPU, тот же BVH).
        let (pos, valid) = validate_and_relocate(&bvh, &cpu, dims, origin, spacing);
        let mut data = ProbeVolumeData {
            dims,
            origin: origin.to_array(),
            spacing: spacing.to_array(),
            sh,
            pos,
            valid,
        };
        dilate(&mut data);
        total_valid += data.valid.iter().filter(|&&v| v).count();
        bricks.push(data);
    }
    Ok((
        bricks,
        ProbeBakeStats {
            probes: total,
            valid: total_valid,
            tris: tris.len(),
            millis: started.elapsed().as_millis() as u64,
            bricks: plan.len(),
        },
    ))
}

fn f32_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn uniform_entry(binding: u32) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Uniform,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

fn storage_entry(binding: u32, read_only: bool) -> wgpu::BindGroupLayoutEntry {
    wgpu::BindGroupLayoutEntry {
        binding,
        visibility: wgpu::ShaderStages::COMPUTE,
        ty: wgpu::BindingType::Buffer {
            ty: wgpu::BufferBindingType::Storage { read_only },
            has_dynamic_offset: false,
            min_binding_size: None,
        },
        count: None,
    }
}

/// Валидация и сдвиг проб: ближний хит (< PROBE_MIN_DIST) в 6 осевых
/// направлениях — сдвиг вдоль нормали хита наружу; кандидат тоже в геометрии
/// (или хитов много со всех сторон — проба внутри массива) — невалидна.
fn validate_and_relocate(
    bvh: &TriBvh,
    cpu: &CpuMesh,
    dims: [u32; 3],
    origin: Vec3,
    spacing: Vec3,
) -> (Vec<[f32; 3]>, Vec<bool>) {
    const DIRS: [Vec3; 6] = [
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(-1.0, 0.0, 0.0),
        Vec3::new(0.0, 1.0, 0.0),
        Vec3::new(0.0, -1.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        Vec3::new(0.0, 0.0, -1.0),
    ];
    let count = dims[0] as usize * dims[1] as usize * dims[2] as usize;
    let mut pos = Vec::with_capacity(count);
    let mut valid = Vec::with_capacity(count);

    let nearest_hit = |p: Vec3| -> Option<(f32, Vec3, Vec3)> {
        // (t, dir, normal-facing-origin) ближайшего хита в пределах eps.
        let mut best: Option<(f32, Vec3, Vec3)> = None;
        for dir in DIRS {
            if let Some(hit) = bvh.raycast(cpu, p, dir) {
                if hit.t < PROBE_MIN_DIST && best.is_none_or(|(t, _, _)| hit.t < t) {
                    let tri = hit.tri as usize * 3;
                    let a = cpu.vertices[cpu.indices[tri] as usize];
                    let b = cpu.vertices[cpu.indices[tri + 1] as usize];
                    let c = cpu.vertices[cpu.indices[tri + 2] as usize];
                    let va = Vec3::new(a[0], a[1], a[2]);
                    let vb = Vec3::new(b[0], b[1], b[2]);
                    let vc = Vec3::new(c[0], c[1], c[2]);
                    let mut n = (vb - va).cross(vc - va).normalize_or_zero();
                    if n.dot(dir) > 0.0 {
                        n = -n; // нормаль к точке запуска (двусторонне)
                    }
                    best = Some((hit.t, dir, n));
                }
            }
        }
        best
    };

    let is_free = |p: Vec3| -> bool {
        DIRS.iter().all(|&d| match bvh.raycast(cpu, p, d) {
            Some(hit) => hit.t >= PROBE_MIN_DIST * 0.5,
            None => true,
        })
    };

    for z in 0..dims[2] {
        for y in 0..dims[1] {
            for x in 0..dims[0] {
                let p = origin + spacing * Vec3::new(x as f32, y as f32, z as f32);
                match nearest_hit(p) {
                    None => {
                        pos.push(p.to_array());
                        valid.push(true);
                    }
                    Some((t, dir, n)) => {
                        let hit_point = p + dir * t;
                        let candidate = hit_point + n * PROBE_MIN_DIST;
                        if is_free(candidate) {
                            pos.push(candidate.to_array());
                            valid.push(true);
                        } else {
                            // Проба внутри массива/толще eps — dilation.
                            pos.push(p.to_array());
                            valid.push(false);
                        }
                    }
                }
            }
        }
    }
    (pos, valid)
}

/// Dilation: SH невалидных проб заполняется усреднением валидных
/// 6-соседей по сетке (порядка dims.max/2 проходов хватает, кап — 16).
/// Флаг `valid` в данных не трогаем: починенные отличаются от исходно
/// валидных (оверлей показывает красным именно непочиненные).
fn dilate(data: &mut ProbeVolumeData) {
    let [nx, ny, nz] = data.dims.map(|d| d as usize);
    let floats = SH_FLOATS_PER_PROBE;
    let passes = (nx.max(ny).max(nz) / 2).clamp(1, 16);
    let idx = |x: usize, y: usize, z: usize| -> usize { x + y * nx + z * nx * ny };

    let mut valid = data.valid.clone();
    for _ in 0..passes {
        if valid.iter().all(|&v| v) {
            break;
        }
        // Один проход: каждая невалидная проба усредняет валидных соседей
        // (снимок valid на входе прохода — без каскада внутри прохода).
        let prev = valid.clone();
        let mut sh_next = data.sh.clone();
        for z in 0..nz {
            for y in 0..ny {
                for x in 0..nx {
                    let i = idx(x, y, z);
                    if prev[i] {
                        continue;
                    }
                    let mut acc = vec![0.0f32; floats];
                    let mut n = 0usize;
                    let mut visit = |x: usize, y: usize, z: usize| {
                        let j = idx(x, y, z);
                        if !prev[j] {
                            return;
                        }
                        for k in 0..floats {
                            acc[k] += data.sh[j * floats + k];
                        }
                        n += 1;
                    };
                    if x > 0 {
                        visit(x - 1, y, z);
                    }
                    if x + 1 < nx {
                        visit(x + 1, y, z);
                    }
                    if y > 0 {
                        visit(x, y - 1, z);
                    }
                    if y + 1 < ny {
                        visit(x, y + 1, z);
                    }
                    if z > 0 {
                        visit(x, y, z - 1);
                    }
                    if z + 1 < nz {
                        visit(x, y, z + 1);
                    }
                    if n > 0 {
                        for k in 0..floats {
                            sh_next[i * floats + k] = acc[k] / n as f32;
                        }
                        valid[i] = true; // починена — участвует дальше
                    }
                }
            }
        }
        data.sh = sh_next;
    }
}

/// Standalone device for headless probe tools. The editor uses its rendering device.
pub fn bake_device() -> Result<(&'static wgpu::Device, &'static wgpu::Queue), String> {
    use std::sync::OnceLock;
    static DEVICE: OnceLock<Result<(wgpu::Device, wgpu::Queue), String>> = OnceLock::new();
    DEVICE
        .get_or_init(|| {
            let instance =
                wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
            let adapter =
                pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::HighPerformance,
                    ..Default::default()
                }))
                .map_err(|e| format!("бейк проб: нет GPU-адаптера: {e}"))?;
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                label: Some("probe bake device"),
                required_features: wgpu::Features::empty(),
                required_limits: graphon_gfx::desktop_limits(&adapter),
                ..Default::default()
            }))
            .map_err(|e| format!("бейк проб: нет устройства: {e}"))
        })
        .as_ref()
        .map(|(d, q)| (d, q))
        .map_err(|e| e.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    const PI: f32 = std::f32::consts::PI;

    /// CPU-реплика проекции бейка + выборки common.wgsl: константное поле
    /// L даёт иррадианс π·L на любой нормали; наклонное (cos относительно
    /// оси z) — сходимость к аналитике с ростом числа направлений.
    fn project(sh: &mut [f32; 27], n_rays: usize, field: impl Fn(Vec3) -> f32) {
        // Косинусное ядро по полосам (Ramamoorthi), тот же порядок, что в
        // probe_bake.wgsl sh2_kernel: l0 → π, l1 → 2π/3, l2 → π/4.
        let kernel = [
            PI,
            2.0 * PI / 3.0,
            2.0 * PI / 3.0,
            2.0 * PI / 3.0,
            PI / 4.0,
            PI / 4.0,
            PI / 4.0,
            PI / 4.0,
            PI / 4.0,
        ];
        let basis = |i: usize, d: Vec3| -> f32 {
            match i {
                0 => 0.282095,
                1 => 0.488603 * d.y,
                2 => 0.488603 * d.z,
                3 => 0.488603 * d.x,
                4 => 1.092548 * d.x * d.y,
                5 => 1.092548 * d.y * d.z,
                6 => 0.315392 * (3.0 * d.z * d.z - 1.0),
                7 => 1.092548 * d.x * d.z,
                _ => 0.546274 * (d.x * d.x - d.y * d.y),
            }
        };
        for k in 0..n_rays {
            let y = 1.0 - 2.0 * (k as f32 + 0.5) / n_rays as f32;
            let r = (1.0 - y * y).max(0.0).sqrt();
            let th = 2.3999632 * k as f32;
            let d = Vec3::new(r * th.cos(), y, r * th.sin());
            let l = field(d);
            for i in 0..9 {
                sh[i] += l * basis(i, d) * kernel[i] / n_rays as f32;
            }
        }
    }

    /// Выборка иррадианса: E(n) = 4π·Σ c_i·Y_i(n) — 4π компенсирует
    /// дискретную проекцию (1/N)·Σ против интеграла по сфере; ядро
    /// свёртки свёрнуто в коэффициенты бейка. Конвенция общая с
    /// probe_irradiance в common.wgsl (правка там — синхронно).
    fn eval(sh: &[f32; 27], n: Vec3) -> f32 {
        let basis = |i: usize| -> f32 {
            match i {
                0 => 0.282095,
                1 => 0.488603 * n.y,
                2 => 0.488603 * n.z,
                3 => 0.488603 * n.x,
                4 => 1.092548 * n.x * n.y,
                5 => 1.092548 * n.y * n.z,
                6 => 0.315392 * (3.0 * n.z * n.z - 1.0),
                7 => 1.092548 * n.x * n.z,
                _ => 0.546274 * (n.x * n.x - n.y * n.y),
            }
        };
        4.0 * PI * (0..9).map(|i| sh[i] * basis(i)).sum::<f32>()
    }

    #[test]
    fn sh_constant_field_gives_pi_l() {
        let mut sh = [0.0f32; 27];
        project(&mut sh, 4096, |_| 2.0);
        let e = eval(&sh, Vec3::new(0.0, 1.0, 0.0));
        // Иррадианс равномерного поля L = π·L = 2π ≈ 6.283 (допуск MC).
        assert!(
            (e - std::f32::consts::TAU).abs() < 0.06,
            "E={e}, ожидалось ≈ {}",
            std::f32::consts::TAU
        );
    }

    #[test]
    fn sh_cosine_field_matches_analytic() {
        // Поле cos(n·d)⁺ относительно оси z: иррадианс при n=z — π/4·...
        // Аналитика: E(z) = ∫ cos² dΩ по полусфере = 2π/3.
        let mut sh = [0.0f32; 27];
        project(&mut sh, 8192, |d| d.z.max(0.0));
        let e = eval(&sh, Vec3::new(0.0, 0.0, 1.0));
        let want = 2.0 * std::f32::consts::PI / 3.0;
        assert!((e - want).abs() < 0.03, "E={e}, ожидалось ≈ {want}");
    }

    #[test]
    fn dilation_repairs_invalid_from_neighbors() {
        let dims = [3, 3, 1];
        let count = 9;
        let floats = SH_FLOATS_PER_PROBE;
        let mut data = ProbeVolumeData {
            dims,
            origin: [0.0; 3],
            spacing: [1.0; 3],
            sh: vec![0.0; count * floats],
            pos: vec![[0.0; 3]; count],
            valid: vec![true; count],
        };
        // Центральная проба (1,1,0) невалидна; четыре валидных соседа
        // (0,1)=1, (2,1)=3, (1,0)=5, (1,2)=7 → среднее 4.0.
        data.valid[4] = false;
        data.sh[3 * floats] = 1.0;
        data.sh[5 * floats] = 3.0;
        data.sh[1 * floats] = 5.0;
        data.sh[7 * floats] = 7.0;
        dilate(&mut data);
        // SH починен усреднением соседей; исходный флаг валидности
        // сохранён (оверлей отличает «починенную» от «валидной с бейка»).
        assert_eq!(data.sh[4 * floats], 4.0);
        assert!(!data.valid[4]);
        assert_eq!(data.sh[3 * floats], 1.0);
    }
}

#[cfg(test)]
#[path = "bake_sky_tests.rs"]
mod bake_sky_tests;
