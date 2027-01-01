//! Volumetric cloud pass (`cloud_trace`) and one-shot seeded noise textures.
//! Trace outputs feed the stage-2 air/fog composition in `fog_apply`.

use super::cloud_thickness::{Consumer, GpuMap, Variant};
use crate::atmosphere::CloudMode;
use crate::passes::atmosphere::Atmosphere;
use crate::snapshot::RenderSnapshot;
use crate::stage::FrameContext;
use glam::Vec3;
use wgpu::*;

pub(crate) const MAX_CLOUD_DIST_M: f32 = 150_000.0;
const SHAPE_SIZE: u32 = 64;
const COV_SIZE: u32 = 256;
const WORKGROUP_SIZE: u32 = 8;

pub(crate) fn volumetric_active(s: &RenderSnapshot) -> bool {
    s.sky_source.atmosphere().is_some_and(|a| {
        (a.clouds.mode == CloudMode::Volumetric
            && a.clouds.coverage > 0.0
            && a.clouds.density > 0.0)
            || a.parameters(s)[8][3] == 2.
    })
}

#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct CloudTraceUniform {
    pub shape0: [f32; 4],
    pub shape1: [f32; 4],
    pub params2: [f32; 4],
    pub camera_pos: [f32; 4],
    pub aspect_ortho: [f32; 4],
    pub sun_dir: [f32; 4],
    pub sun_col: [f32; 4],
    pub jitter: [f32; 4],
    pub dims: [u32; 4],
    pub steps: [u32; 4],
    pub inv_view: [[f32; 4]; 4],
}

const _: () = assert!(std::mem::size_of::<CloudTraceUniform>() == 224);

#[allow(clippy::too_many_arguments)]
pub(crate) fn make_trace_uniform(
    s: &RenderSnapshot,
    full_size: (u32, u32),
    trace_size: (u32, u32),
    steps_override: Option<(u32, u32)>,
    jitter_px: [f32; 2],
    in_step_jitter: bool,
    phase: f32,
    particle_flag: bool,
) -> CloudTraceUniform {
    let a = s.sky_source.atmosphere().unwrap_or_default();
    let c = a.clouds;
    let cam = &s.camera;
    let pcols = cam.proj.to_cols_array();
    let tan_y = 1.0 / pcols[5];
    let aspect = pcols[5] / pcols[0];
    let ortho = cam.proj.w_axis.w != 0.0;
    let (sun_dir, sun_col, intensity, sun_size) =
        s.sun.map_or((Vec3::Y, Vec3::ZERO, 0.0, 0.0), |l| {
            let dir = l.dir_to_light.normalize_or(Vec3::Y);
            (dir, l.color, l.intensity.max(0.0), l.sun_size)
        });
    let height_km = (cam.position.y - a.sea_level_m).max(0.0) * 0.001;
    let horizon = -(height_km * (12720.0 + height_km)).sqrt() / (6360.0 + height_km);
    let mu = if sun_dir.y < horizon && sun_dir.y + sun_size > horizon {
        horizon + 1e-6
    } else {
        sun_dir.y
    };
    let col = if s.sky_source.atmosphere().is_some() {
        sun_col * a.transmittance(height_km, mu)
    } else {
        sun_col
    };
    let spec = c.profile.spec();
    let (view_steps, light_steps) = steps_override.unwrap_or((spec.view_steps, spec.light_steps));
    let wind_t = if matches!(c.mode, CloudMode::Dynamic2D | CloudMode::Volumetric) {
        s.time_s
    } else {
        0.0
    };
    let travel = c
        .weather_offset
        .filter(|_| c.mode != CloudMode::Static)
        .unwrap_or_else(|| c.wind_mps.map(|v| wind_t * v));
    let (base, thickness, limit) = a.volume();
    let inputs = a.parameters(s);
    let aurora = inputs[8][3] == 2.;
    CloudTraceUniform {
        shape0: [c.coverage, c.density, base, thickness],
        shape1: if aurora {
            [inputs[8][0], inputs[8][1], inputs[8][2], inputs[9][3]]
        } else {
            [
                c.scale_m,
                (c.seed & 0x00FF_FFFF) as f32,
                travel[0],
                travel[1],
            ]
        },
        params2: [a.sea_level_m, limit, cam.near, cam.far],
        camera_pos: [cam.position.x, cam.position.y, cam.position.z, tan_y],
        aspect_ortho: [
            aspect,
            if ortho { 1.0 } else { 0.0 },
            u32::from(aurora) as f32,
            inputs[7][3],
        ],
        sun_dir: [sun_dir.x, sun_dir.y, sun_dir.z, intensity],
        sun_col: [col.x, col.y, col.z, 0.0],
        jitter: [
            jitter_px[0],
            jitter_px[1],
            phase,
            if in_step_jitter { 1.0 } else { 0.0 },
        ],
        dims: [full_size.0, full_size.1, trace_size.0, trace_size.1],
        steps: [
            view_steps,
            light_steps,
            if particle_flag { 1 } else { 0 },
            u32::from(volumetric_active(s)),
        ],
        inv_view: cam.inv_view.to_cols_array_2d(),
    }
}

fn storage_tex(
    d: &Device,
    label: &str,
    size: [u32; 3],
    format: TextureFormat,
    volume: bool,
) -> Texture {
    d.create_texture(&TextureDescriptor {
        label: Some(label),
        size: Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: size[2],
        },
        dimension: if volume {
            TextureDimension::D3
        } else {
            TextureDimension::D2
        },
        mip_level_count: 1,
        sample_count: 1,
        format,
        usage: TextureUsages::STORAGE_BINDING
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

#[path = "cloud_refresh.rs"]
mod refresh;
#[path = "cloud_resolve.rs"]
mod resolve;
#[path = "cloud_shadow_cache.rs"]
mod shadow_cache;
use shadow_cache::SHADOW_SIDE;

#[derive(Clone, Copy, PartialEq)]
struct CaptureKey {
    uniform: CloudTraceUniform,
    // Both the optical and directional sky LUTs are sampled by the trace.
    air: [[f32; 4]; 4],
    seed: u32,
    scene: u64,
    mask: Option<(u64, u32, u32)>,
}

fn compute(d: &Device, name: &str, source: &str) -> ComputePipeline {
    let module = d.create_shader_module(ShaderModuleDescriptor {
        label: Some(name),
        source: ShaderSource::Wgsl(crate::resources::resolve_imports(source).into()),
    });
    d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: Some(name),
        layout: None,
        module: &module,
        entry_point: Some(name),
        compilation_options: Default::default(),
        cache: None,
    })
}
fn uniform_buffer<T>(d: &Device, label: &str) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: Some(label),
        size: std::mem::size_of::<T>() as u64,
        usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
        mapped_at_creation: false,
    })
}
fn bind(d: &Device, pipe: &ComputePipeline, resources: &[BindingResource]) -> BindGroup {
    let entries = resources
        .iter()
        .enumerate()
        .map(|(i, res)| BindGroupEntry {
            binding: i as u32,
            resource: res.clone(),
        })
        .collect::<Vec<_>>();
    d.create_bind_group(&BindGroupDescriptor {
        label: Some("cloud inputs"),
        layout: &pipe.get_bind_group_layout(0),
        entries: &entries,
    })
}
pub(crate) struct Clouds {
    pub(crate) resolve: resolve::Resolve,
    capture: [(Buffer, BindGroup); 2],
    wanted_capture: Option<[CaptureKey; 2]>,
    resident_capture: Option<[CaptureKey; 2]>,
    pub(crate) size: (u32, u32),
    shape_view: TextureView,
    cov_view: TextureView,
    trace_uniform: Buffer,
    noise_uniform: Buffer,
    repeat_sampler: Sampler,
    noise_group: BindGroup,
    noise_pipelines: [ComputePipeline; 2],
    trace_pipeline: ComputePipeline,
    thickness_variant: Variant,
    pub(crate) trace_group: BindGroup,
    pub(crate) pending_uniform: CloudTraceUniform,
    committed_uniform: Option<CloudTraceUniform>,
    pub(crate) pending_seed: u32,
    pub(crate) committed_seed: Option<u32>,
}

impl Clouds {
    pub(crate) fn new(
        d: &Device,
        atmo: &Atmosphere,
        g_depth_view: &TextureView,
        particle_depth_view: &TextureView,
        size: (u32, u32),
        full: (u32, u32),
    ) -> Self {
        let shape_view = storage_tex(
            d,
            "cloud shape 3d noise",
            [SHAPE_SIZE, SHAPE_SIZE, SHAPE_SIZE],
            TextureFormat::Rgba8Unorm,
            true,
        )
        .create_view(&Default::default());
        let cov_view = storage_tex(
            d,
            "cloud coverage 2d noise",
            [COV_SIZE, COV_SIZE, 1],
            TextureFormat::Rgba8Unorm,
            false,
        )
        .create_view(&Default::default());

        let noise_bgl = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("cloud noise gen bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: BufferSize::new(16),
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: StorageTextureAccess::WriteOnly,
                        format: TextureFormat::Rgba8Unorm,
                        view_dimension: TextureViewDimension::D3,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 2,
                    visibility: ShaderStages::COMPUTE,
                    ty: BindingType::StorageTexture {
                        access: StorageTextureAccess::WriteOnly,
                        format: TextureFormat::Rgba8Unorm,
                        view_dimension: TextureViewDimension::D2,
                    },
                    count: None,
                },
            ],
        });
        let noise_module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some("cloud noise gen"),
            source: ShaderSource::Wgsl(
                include_str!("../../../../shaders/cloud_noise_gen.wgsl").into(),
            ),
        });
        let noise_layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some("cloud noise layout"),
            bind_group_layouts: &[Some(&noise_bgl)],
            immediate_size: 0,
        });
        let make_noise = |name: &str| {
            d.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(name),
                layout: Some(&noise_layout),
                module: &noise_module,
                entry_point: Some(name),
                compilation_options: Default::default(),
                cache: None,
            })
        };
        let noise_pipelines = [make_noise("cs_cloud_shape3d"), make_noise("cs_cloud_cov2d")];

        let trace_uniform = d.create_buffer(&BufferDescriptor {
            label: Some("cloud trace uniform"),
            size: std::mem::size_of::<CloudTraceUniform>() as u64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let noise_uniform = d.create_buffer(&BufferDescriptor {
            label: Some("cloud noise seed uniform"),
            size: 16,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let noise_group = d.create_bind_group(&BindGroupDescriptor {
            label: Some("cloud noise gen group"),
            layout: &noise_bgl,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: noise_uniform.as_entire_binding(),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&shape_view),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&cov_view),
                },
            ],
        });

        let repeat_sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("cloud repeat sampler"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            address_mode_w: AddressMode::Repeat,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let clamp_sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("cloud clamp sampler"),
            address_mode_u: AddressMode::ClampToEdge,
            address_mode_v: AddressMode::ClampToEdge,
            address_mode_w: AddressMode::ClampToEdge,
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });

        let (trace_pipeline, thickness_variant) = Variant::new(d, Consumer::Trace);
        let target = |format| {
            storage_tex(d, "cloud trace", [size.0, size.1, 1], format, false)
                .create_view(&Default::default())
        };
        let scatter = target(TextureFormat::Rgba16Float);
        let depth = target(TextureFormat::R32Float);
        let make_group = |trace_uniform: &Buffer, scatter: &TextureView, depth: &TextureView| {
            bind(
                d,
                &trace_pipeline,
                &[
                    trace_uniform.as_entire_binding(),
                    BindingResource::TextureView(&shape_view),
                    BindingResource::TextureView(&cov_view),
                    BindingResource::Sampler(&repeat_sampler),
                    BindingResource::Sampler(&clamp_sampler),
                    BindingResource::TextureView(&atmo.optical),
                    BindingResource::TextureView(&atmo.sky_lut),
                    BindingResource::TextureView(g_depth_view),
                    BindingResource::TextureView(particle_depth_view),
                    BindingResource::TextureView(scatter),
                    BindingResource::TextureView(depth),
                ],
            )
        };

        let trace_group = make_group(&trace_uniform, &scatter, &depth);
        let unused = storage_tex(
            d,
            "capture distances",
            [512, 256, 1],
            TextureFormat::R32Float,
            false,
        )
        .create_view(&Default::default());
        let capture = std::array::from_fn(|i| {
            let uniform = uniform_buffer::<CloudTraceUniform>(d, "cloud sky");
            let group = make_group(&uniform, &atmo.cover[i], &unused);
            (uniform, group)
        });
        let resolve = resolve::Resolve::new(
            d,
            full,
            &scatter,
            &depth,
            g_depth_view,
            particle_depth_view,
            &clamp_sampler,
        );
        Self {
            size,
            resolve,
            capture,
            shape_view,
            cov_view,
            trace_uniform,
            noise_uniform,
            repeat_sampler,
            noise_group,
            noise_pipelines,
            trace_pipeline,
            thickness_variant,
            trace_group,
            pending_uniform: bytemuck::Zeroable::zeroed(),
            committed_uniform: None,
            pending_seed: 0,
            wanted_capture: None,
            resident_capture: None,
            committed_seed: None,
        }
    }

    pub(crate) fn prepare_thickness(&mut self, device: &Device, map: Option<&GpuMap>) {
        self.thickness_variant.prepare(device, map);
    }

    pub(super) fn panorama_updates(&self) -> usize {
        self.wanted_capture.map_or(0, |keys| {
            (0..2)
                .filter(|&i| self.resident_capture.is_none_or(|old| old[i] != keys[i]))
                .count()
        })
    }

    pub(super) fn panorama(
        &self,
        encoder: &mut CommandEncoder,
        map: Option<&GpuMap>,
        timestamp_writes: Option<ComputePassTimestampWrites<'_>>,
    ) {
        let Some(keys) = self.wanted_capture else {
            return;
        };
        let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
            timestamp_writes,
            ..Default::default()
        });
        self.thickness_variant
            .bind(&mut pass, &self.trace_pipeline, map);
        for (i, (_, group)) in self.capture.iter().enumerate() {
            if self.resident_capture.is_some_and(|old| old[i] == keys[i]) {
                continue;
            }
            pass.set_bind_group(0, group, &[]);
            pass.dispatch_workgroups(64, 32, 1);
        }
    }

    pub(crate) fn commit_panorama(&mut self) {
        self.resident_capture = self.wanted_capture;
    }

    pub(crate) fn prepare(
        &mut self,
        q: &Queue,
        u: CloudTraceUniform,
        seed: u32,
        inputs: crate::passes::atmosphere::Inputs,
        wind: [f32; 2],
        scene: u64,
        mask: Option<(u64, u32, u32)>,
    ) {
        // Symmetric shutter around the 4 Hz sky sample. No camera depth or history.
        let wanted = [-0.125, 0.125].map(|dt| {
            let mut capture = u;
            // Equirectangular rays don't use screen projection, depth or camera rotation.
            capture.inv_view = glam::Mat4::IDENTITY.to_cols_array_2d();
            capture.camera_pos[3] = 1.;
            capture.params2[2..].copy_from_slice(&[0.1, 1000.]);
            capture.aspect_ortho[..2].copy_from_slice(&[1., 0.]);
            capture.dims = [512, 256, 512, 256];
            capture.steps = [24, 4, 0, 2];
            capture.jitter = [0.5, 0.5, 0., 0.];
            if inputs[8][3] == 2. {
                capture.shape1[3] = inputs[9][3];
                capture.jitter[2] = dt;
            } else {
                capture.shape1[2] = inputs[7][1] + wind[0] * dt;
                capture.shape1[3] = inputs[7][2] + wind[1] * dt;
            }
            CaptureKey {
                uniform: capture,
                air: [inputs[0], inputs[1], inputs[2], inputs[3]],
                seed,
                scene,
                mask,
            }
        });
        let wanted = refresh::shutter_lanes(wanted, self.resident_capture.as_ref());
        for (i, (uniform, _)) in self.capture.iter().enumerate() {
            if self
                .wanted_capture
                .is_none_or(|old| old[i].uniform != wanted[i].uniform)
            {
                q.write_buffer(uniform, 0, bytemuck::bytes_of(&wanted[i].uniform));
            }
        }
        self.wanted_capture = Some(wanted);
        self.pending_uniform = u;
        self.pending_seed = seed;
        if self.committed_uniform != Some(u) {
            q.write_buffer(&self.trace_uniform, 0, bytemuck::bytes_of(&u));
        }
        if u.aspect_ortho[2] == 0. && self.committed_seed != Some(seed) {
            let noise_data = [seed, 0u32, 0u32, 0u32];
            q.write_buffer(&self.noise_uniform, 0, bytemuck::bytes_of(&noise_data));
        }
    }

    pub(crate) fn commit_trace(&mut self) {
        self.resolve.commit();
        self.committed_uniform = Some(self.pending_uniform);
        // Emissive traces skip the shadow stage and its noise generation.
        if self.pending_uniform.aspect_ortho[2] == 0. {
            self.committed_seed = Some(self.pending_seed);
        }
    }

    pub(crate) fn invalidate(&mut self) {
        self.resolve.invalidate();
        self.committed_uniform = None;
        self.committed_seed = None;
        self.resident_capture = None;
        self.wanted_capture = None;
    }
}

pub(crate) fn shadow_texture(d: &Device) -> TextureView {
    graphon_gfx::create_texture_with_sharing(d, &TextureDescriptor {
        label: Some("cloud solar transmission"),
        size: Extent3d {
            width: SHADOW_SIDE,
            height: SHADOW_SIDE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba16Float,
        // The global frame group can be read on a compute-only queue before
        // the first shadow dispatch. Start with full transmission on graphics.
        usage: TextureUsages::STORAGE_BINDING
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC
            | TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    }, graphon_gfx::device_has_async_compute(d))
    .create_view(&Default::default())
}
pub(crate) struct Shadow {
    pipe: ComputePipeline,
    variant: Variant,
    group: BindGroup,
    uniform: Buffer,
    source: Option<TextureView>,
    queued_projection: Option<[u32; 4]>,
    pending: Option<shadow_cache::ShadowKey>,
    resident: Option<shadow_cache::ShadowKey>,
}
impl Shadow {
    pub fn prepare(
        slot: &mut Option<Self>,
        d: &Device,
        q: &Queue,
        s: &RenderSnapshot,
        clouds: Option<&Clouds>,
        map: Option<&GpuMap>,
        target: &TextureView,
        lights: &Buffer,
    ) {
        let Some((key, center)) = shadow_cache::ShadowKey::plan(s) else {
            if let Some(shadow) = slot {
                shadow.pending = None;
                shadow.resident = None;
                shadow.write_projection(q, lights, [0.; 4]);
            }
            return;
        };
        if slot
            .as_ref()
            .is_none_or(|v| v.source.as_ref() != clouds.map(|c| &c.shape_view))
        {
            let (pipe, variant) = Variant::new(d, Consumer::Shadow);
            let uniform = uniform_buffer::<[[f32; 4]; 5]>(d, "cloud shadow");
            let placeholder = |volume| {
                storage_tex(
                    d,
                    "unused cloud noise",
                    [1; 3],
                    TextureFormat::Rgba8Unorm,
                    volume,
                )
                .create_view(&Default::default())
            };
            let (shape, cov, sampler) = clouds.map_or_else(
                || {
                    (
                        placeholder(true),
                        placeholder(false),
                        d.create_sampler(&Default::default()),
                    )
                },
                |c| {
                    (
                        c.shape_view.clone(),
                        c.cov_view.clone(),
                        c.repeat_sampler.clone(),
                    )
                },
            );
            let group = bind(
                d,
                &pipe,
                &[
                    uniform.as_entire_binding(),
                    BindingResource::TextureView(&shape),
                    BindingResource::TextureView(&cov),
                    BindingResource::Sampler(&sampler),
                    BindingResource::TextureView(target),
                ],
            );
            *slot = Some(Self {
                pipe,
                variant,
                group,
                uniform,
                source: clouds.map(|_| shape),
                queued_projection: None,
                pending: None,
                resident: None,
            });
        }
        let shadow = slot.as_mut().unwrap();
        shadow.variant.prepare(d, map);
        shadow.write_projection(q, lights, [center[0], center[1], 0., 1.]);
        if shadow.pending != Some(key) {
            q.write_buffer(&shadow.uniform, 0, bytemuck::bytes_of(&key.uniform));
        }
        shadow.pending = Some(key);
    }
    fn write_projection(&mut self, q: &Queue, lights: &Buffer, grid: [f32; 4]) {
        let bits = grid.map(f32::to_bits);
        if self.queued_projection != Some(bits) {
            q.write_buffer(
                lights,
                crate::resources::LIGHTS_UNIFORM_SIZE,
                bytemuck::bytes_of(&grid),
            );
            self.queued_projection = Some(bits);
        }
    }
    pub(crate) fn commit(&mut self) {
        self.resident = self.pending;
    }
    pub(crate) fn invalidate(&mut self) {
        self.pending = None;
        self.resident = None;
        self.queued_projection = None;
    }
}
pub fn run_shadow(ctx: &mut FrameContext) {
    let Some(shadow) = ctx
        .resources
        .cloud_shadow
        .as_ref()
        .filter(|s| s.pending.is_some())
    else {
        ctx.note_skip("no cloud cover");
        return;
    };
    if let Some(c) = ctx.resources.clouds.as_ref() {
        if c.committed_seed != Some(c.pending_seed) {
            let stamp = ctx.gpu_stamp_compute("cloud noise gen");
            let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("cloud noise generation"),
                timestamp_writes: stamp,
            });
            pass.set_bind_group(0, &c.noise_group, &[]);
            pass.set_pipeline(&c.noise_pipelines[0]);
            pass.dispatch_workgroups(
                SHAPE_SIZE.div_ceil(WORKGROUP_SIZE),
                SHAPE_SIZE.div_ceil(WORKGROUP_SIZE),
                SHAPE_SIZE,
            );
            pass.set_pipeline(&c.noise_pipelines[1]);
            pass.dispatch_workgroups(
                COV_SIZE.div_ceil(WORKGROUP_SIZE),
                COV_SIZE.div_ceil(WORKGROUP_SIZE),
                1,
            );
            drop(pass);
        }
    }
    if shadow.resident == shadow.pending {
        ctx.note_skip("cloud shadow map unchanged");
        return;
    }
    ctx.side_effects.cloud_shadow_ran = true;
    let timestamp_writes = ctx.gpu_stamp_compute("cloud shadow");
    let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("cloud shadow"),
        timestamp_writes,
    });
    shadow.variant.bind(
        &mut pass,
        &shadow.pipe,
        ctx.resources.cloud_thickness.as_ref(),
    );
    pass.set_bind_group(0, &shadow.group, &[]);
    pass.dispatch_workgroups(
        SHADOW_SIDE.div_ceil(WORKGROUP_SIZE),
        SHADOW_SIDE.div_ceil(WORKGROUP_SIZE),
        1,
    );
}

pub fn run_trace(ctx: &mut FrameContext) {
    if !volumetric_active(ctx.snapshot) {
        ctx.note_skip("volumetric clouds inactive");
        return;
    }
    let Some(c) = ctx.resources.clouds.as_ref() else {
        ctx.note_skip("cloud resources not prepared");
        return;
    };

    let stamp = ctx.gpu_stamp_compute("cloud trace");
    let mut pass = ctx.encoder.begin_compute_pass(&ComputePassDescriptor {
        label: Some("cloud trace"),
        timestamp_writes: stamp,
    });
    c.thickness_variant.bind(
        &mut pass,
        &c.trace_pipeline,
        ctx.resources.cloud_thickness.as_ref(),
    );
    pass.set_bind_group(0, &c.trace_group, &[]);
    pass.dispatch_workgroups(
        c.size.0.div_ceil(WORKGROUP_SIZE),
        c.size.1.div_ceil(WORKGROUP_SIZE),
        1,
    );
    drop(pass);
    c.resolve.run(ctx);
    ctx.side_effects.cloud_trace_ran = true;
}
