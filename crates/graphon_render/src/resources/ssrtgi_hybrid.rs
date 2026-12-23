//! Inline Hybrid Trace for RGB/YCoCg. Pipeline errors fall back before a draw is
//! encoded. The clean path has no instrumentation buffers, readbacks or per-frame allocations.
use super::{frame_init, ray_material_source, resolve_ssrtgi_hybrid_source};
use crate::{bvh::ProxyBvhOptions, stage::sdf_clipmap::checked_gpu};
use graphon_sdf::clipmap::ClipmapBindings;
use std::sync::{Arc, OnceLock};
use wgpu::{util::DeviceExt, *};

#[derive(PartialEq, Eq)]
struct BindingKey {
    arena: Buffer,
    ambient: bool,
    cache: Option<(u64, Buffer, Buffer, Buffer, [TextureView; 3])>,
}

struct Program {
    pipe: RenderPipeline,
    ambient: Option<super::ambient_cube::hybrid::Program>,
    layout: BindGroupLayout,
}

#[derive(Default)]
struct CompileSlot {
    result: Arc<OnceLock<Result<Program, String>>>,
    scheduled: bool,
}
impl CompileSlot {
    fn schedule(
        &mut self,
        d: &Device,
        frame: &BindGroupLayout,
        screen: &BindGroupLayout,
        cache: bool,
        ambient: bool,
    ) {
        if self.scheduled {
            return;
        }
        self.scheduled = true;
        let result = Arc::clone(&self.result);
        let (device, frame, screen) = (d.clone(), frame.clone(), screen.clone());
        let spawn = std::thread::Builder::new()
            .name("ssrtgi-hybrid-pipeline".into())
            .spawn(move || {
                let start = std::time::Instant::now();
                let ready = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    create_program(&device, &frame, &screen, cache, ambient)
                }))
                .unwrap_or_else(|_| Err("Hybrid SSRTGI compiler worker failed".into()));
                log::info!(
                    "SSRTGI Hybrid cache={cache} ambient={ambient} pipeline ready={} build_ms={:.1} {:?}",
                    ready.is_ok(),
                    start.elapsed().as_secs_f64() * 1000.,
                    ready.as_ref().err()
                );
                let _ = result.set(ready);
            });
        if let Err(e) = spawn {
            let _ = self
                .result
                .set(Err(format!("Hybrid compiler unavailable: {e}")));
        }
    }
}

pub(crate) enum NotReady {
    Compiling,
    Unavailable(String),
}

#[derive(Default)]
pub(crate) struct GpuPass {
    programs: [CompileSlot; 4],
    bound: Option<(BindingKey, BindGroup)>,
    pub capture_requested: bool,
    pub capture: Option<Texture>,
}

pub(crate) struct Ready<'a> {
    pub pipeline: &'a RenderPipeline,
    pub group: &'a BindGroup,
    pub layout: &'a BindGroupLayout,
    pub cache: bool,
    pub arena: &'a Buffer,
    pub ambient: Option<&'a super::ambient_cube::hybrid::Program>,
}

impl GpuPass {
    pub fn ready(&self) -> Option<Ready<'_>> {
        let (key, group) = self.bound.as_ref()?;
        let p = self.programs[usize::from(key.cache.is_some()) + 2 * usize::from(key.ambient)]
            .result
            .get()?
            .as_ref()
            .ok()?;
        Some(Ready {
            pipeline: &p.pipe,
            arena: &key.arena,
            layout: &p.layout,
            cache: key.cache.is_some(),
            ambient: p.ambient.as_ref(),
            group,
        })
    }

    pub fn unbind(&mut self) {
        self.bound = None;
    }

    pub fn prewarm(
        &mut self,
        d: &Device,
        frame: &BindGroupLayout,
        screen: &BindGroupLayout,
        cache: bool,
        ambient: bool,
    ) {
        let offset = 2 * usize::from(ambient);
        self.programs[offset].schedule(d, frame, screen, false, ambient);
        if cache {
            self.programs[offset + 1].schedule(d, frame, screen, true, ambient);
        }
        // If a device cannot compile the optional cube shader it must still get
        // normal Hybrid SSRTGI, not a permanently pending legacy path.
        if ambient && matches!(self.programs[offset].result.get(), Some(Err(_))) {
            self.programs[0].schedule(d, frame, screen, false, false);
            if cache {
                self.programs[1].schedule(d, frame, screen, true, false);
            }
        }
    }

    /// Keep pipeline compilations per device, not per camera, frame, or SDF generation.
    /// Key bind groups by the actual immutable GPU handles, not just the tag digest.
    pub fn bind(
        &mut self,
        device: &Device,
        arena: &Buffer,
        cache: Option<ClipmapBindings<'_>>,
        source_key: u64,
        ambient: bool,
    ) -> Result<(bool, Option<String>), NotReady> {
        let mut failure = None;
        // A ready exact cube is preferable to a faster screen ray with no donors.
        // On a hot switch, a previously compiled opposite specialization is a
        // safe temporary path (the per-frame flags independently gate lookup).
        for cube in [ambient, !ambient] {
            for cached in [true, false] {
                if cached && cache.is_none() {
                    continue;
                }
                let fields = if cached { cache.as_ref() } else { None };
                match self.bind_one(device, arena, fields, source_key, cube) {
                    Ok(()) => return Ok((cached, failure)),
                    Err(NotReady::Unavailable(s)) => {
                        failure.get_or_insert(s);
                    }
                    Err(NotReady::Compiling) => {}
                }
            }
        }
        Err(failure.map_or(NotReady::Compiling, NotReady::Unavailable))
    }

    fn bind_one(
        &mut self,
        device: &Device,
        arena: &Buffer,
        cache: Option<&ClipmapBindings<'_>>,
        source_key: u64,
        ambient: bool,
    ) -> Result<(), NotReady> {
        let index = usize::from(cache.is_some()) + 2 * usize::from(ambient);
        let program = self.programs[index]
            .result
            .get()
            .ok_or(NotReady::Compiling)?
            .as_ref()
            .map_err(|s| NotReady::Unavailable(s.clone()))?;
        if let Some((key, _)) = &self.bound {
            let same = match (&key.cache, &cache) {
                (None, None) => true,
                (Some((k, p, t, e, f)), Some(c)) => {
                    *k == source_key
                        && p == c.params
                        && t == c.tags
                        && e == c.expected
                        && f.iter().zip(c.fields).all(|(a, b)| a == b)
                }
                _ => false,
            };
            if key.ambient == ambient && &key.arena == arena && same {
                return Ok(());
            }
        }
        let group = checked_gpu(device, || {
            let mut entries = vec![BindGroupEntry {
                binding: 6,
                resource: arena.as_entire_binding(),
            }];
            let control;
            if let Some(c) = &cache {
                let words = [source_key as u32, (source_key >> 32) as u32, 1, 0];
                control = device.create_buffer_init(&util::BufferInitDescriptor {
                    label: Some("SSRTGI Hybrid immutable source"),
                    usage: BufferUsages::UNIFORM,
                    contents: bytemuck::bytes_of(&words),
                });
                for (binding, b) in [(0, c.params), (1, c.tags), (2, c.expected), (7, &control)] {
                    entries.push(BindGroupEntry {
                        binding,
                        resource: b.as_entire_binding(),
                    });
                }
                for (i, t) in c.fields.iter().enumerate() {
                    entries.push(BindGroupEntry {
                        binding: 3 + i as u32,
                        resource: BindingResource::TextureView(t),
                    });
                }
            }
            Ok(device.create_bind_group(&BindGroupDescriptor {
                label: Some("SSRTGI Hybrid published geometry"),
                layout: &program.layout,
                entries: &entries,
            }))
        })
        .map_err(NotReady::Unavailable)?;
        let key = BindingKey {
            arena: arena.clone(),
            ambient,
            cache: cache.map(|c| {
                (
                    source_key,
                    c.params.clone(),
                    c.tags.clone(),
                    c.expected.clone(),
                    c.fields.map(Clone::clone),
                )
            }),
        };
        self.bound = Some((key, group));
        Ok(())
    }

    pub fn prepare_capture(&mut self, device: &Device, size: Extent3d) {
        if !self.capture_requested {
            self.capture = None;
            return;
        }
        if self.capture.as_ref().is_some_and(|t| t.size() == size) {
            return;
        }
        self.capture = Some(device.create_texture(&TextureDescriptor {
            label: Some("SSRTGI pre-temporal readback"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba16Float,
            usage: TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
            view_formats: &[],
        }));
    }
}

fn entry(binding: u32, ty: BindingType) -> BindGroupLayoutEntry {
    BindGroupLayoutEntry {
        binding,
        visibility: ShaderStages::FRAGMENT | ShaderStages::COMPUTE,
        ty,
        count: None,
    }
}
fn buffer(binding: u32, ty: BufferBindingType) -> BindGroupLayoutEntry {
    entry(
        binding,
        BindingType::Buffer {
            ty,
            has_dynamic_offset: false,
            min_binding_size: None,
        },
    )
}
fn create_program(
    d: &Device,
    frame: &BindGroupLayout,
    screen: &BindGroupLayout,
    cache: bool,
    ambient: bool,
) -> Result<Program, String> {
    checked_gpu(d, || {
        let label = Some(if cache {
            "SSRTGI Hybrid clipmap + exact"
        } else {
            "SSRTGI Hybrid exact"
        });
        let ro = BufferBindingType::Storage { read_only: true };
        let mut entries = vec![buffer(6, ro)];
        if cache {
            entries.extend([
                buffer(0, BufferBindingType::Uniform),
                buffer(1, ro),
                buffer(2, ro),
                buffer(7, BufferBindingType::Uniform),
            ]);
            for i in 3..6 {
                entries.push(entry(
                    i,
                    BindingType::Texture {
                        sample_type: TextureSampleType::Float { filterable: false },
                        view_dimension: TextureViewDimension::D3,
                        multisampled: false,
                    },
                ));
            }
        }
        let layout = d.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label,
            entries: &entries,
        });
        let pl = frame_init::pipeline_layout(d, &[Some(frame), Some(screen), Some(&layout)]);
        let source = ray_material_source(
            d,
            resolve_ssrtgi_hybrid_source(cache, ProxyBvhOptions::runtime()),
        );
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label,
            source: ShaderSource::Wgsl(source.into()),
        });
        let audit = graphon_runtime_config::Key::SsrtgiAudit.text();
        let page = match audit.as_ref() {
            "ambient-cube" => 9.,
            "ambient-hybrid-routes" => 13.,
            "hybrid-routes" => 10.,
            "hybrid-results" => 11.,
            "hybrid-work" => 12.,
            "paths" => 4.,
            "closest" => 3.,
            "shadow" => 5.,
            _ => 0.,
        };
        let pipe = d.create_render_pipeline(&RenderPipelineDescriptor {
            label,
            layout: Some(&pl),
            vertex: frame_init::fullscreen_vertex_state(&module),
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_gi_trace"),
                targets: &[Some(ColorTargetState {
                    format: super::gbuffer_spec::GI_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: PipelineCompilationOptions {
                    constants: &[
                        ("PT_AUDIT_PAGE", page),
                        ("GE_HYBRID_AMBIENT", if ambient { 1. } else { 0. }),
                    ],
                    ..Default::default()
                },
            }),
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            multiview_mask: None,
            cache: None,
        });
        let ambient = ambient.then(|| super::ambient_cube::hybrid::Program::new(d, &layout, cache));
        Ok(Program {
            pipe,
            layout,
            ambient,
        })
    })
}
