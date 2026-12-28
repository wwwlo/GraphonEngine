//! Device-local trace shader and pipeline variants. Compile only on demand.
use super::{ray_cache::PersistentRayCache, *};
use graphon_runtime_config::Key as RuntimeKey;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, OnceLock,
};

// Match the exact bound arena, not the user preference or a pending CPU bake.
fn ray_variant(triangles: bool, terrain: bool) -> usize {
    usize::from(triangles) | (usize::from(terrain) << 1)
}

#[derive(Clone)]
pub(crate) struct RayShader(Arc<RayShaderInner>);

struct RayShaderInner {
    device: Device,
    label: &'static str,
    source: String,
    modules: [OnceLock<CompiledShader>; 4],
}

struct CompiledShader {
    module: wgpu::ShaderModule,
    hash: u64,
    cache: OnceLock<Option<PersistentRayCache>>,
}

impl RayShader {
    pub(crate) fn new(device: &Device, label: &'static str, source: &str) -> Self {
        Self(Arc::new(RayShaderInner {
            device: device.clone(),
            label,
            source: source.to_owned(),
            modules: Default::default(),
        }))
    }

    fn compiled(&self, triangles: bool, terrain: bool) -> &CompiledShader {
        self.0.modules[ray_variant(triangles, terrain)].get_or_init(|| {
            let start = std::time::Instant::now();
            let source = resolve_ray_source_for(&self.0.source, triangles, terrain);
            let source = if triangles && crate::raytracing::hardware::available(&self.0.device) {
                native_ray_source(source)
            } else {
                source
            };
            let source = ray_material_source(&self.0.device, source);
            let hash = crate::hash::fnv1a(source.as_bytes());
            let module = self.0.device.create_shader_module(ShaderModuleDescriptor {
                label: Some(self.0.label),
                source: ShaderSource::Wgsl(source.into()),
            });
            log::info!(
                "RT shader {} triangles={triangles} terrain={terrain} hash={hash:016x}: {:.2} ms",
                self.0.label,
                start.elapsed().as_secs_f64() * 1000.0
            );
            CompiledShader {
                module,
                hash,
                cache: OnceLock::new(),
            }
        })
    }

    /// Eager callers are strictly screen-space filtering/resolve, never ray traversal.
    pub(crate) fn filter_module(&self) -> &wgpu::ShaderModule {
        &self.compiled(false, false).module
    }

    fn cache(&self, triangles: bool, terrain: bool) -> Option<&PersistentRayCache> {
        let compiled = self.compiled(triangles, terrain);
        compiled
            .cache
            .get_or_init(|| PersistentRayCache::open(&self.0.device, compiled.hash))
            .as_ref()
    }
}

/// A pipeline is compiled once per mode, even when parallel stage encoders
/// encounter it simultaneously. Handles live with FrameResources, not targets.
pub struct RayPipeline<P>(Arc<RayPipelineInner<P>>);

struct RayPipelineInner<P> {
    variants: [OnceLock<P>; 4],
    queued: [AtomicBool; 4],
    create: Box<dyn Fn(bool, bool) -> P + Send + Sync>,
    label: &'static str,
}

impl<P> Clone for RayPipeline<P> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<P> RayPipeline<P> {
    fn new(label: &'static str, create: impl Fn(bool, bool) -> P + Send + Sync + 'static) -> Self {
        Self(Arc::new(RayPipelineInner {
            variants: Default::default(),
            queued: Default::default(),
            create: Box::new(create),
            label,
        }))
    }

    pub fn get(&self, triangles: bool) -> &P {
        self.get_for(triangles, true)
    }

    pub(crate) fn get_for(&self, triangles: bool, terrain: bool) -> &P {
        let slot = &self.0.variants[ray_variant(triangles, terrain)];
        if let Some(pipeline) = slot.get() {
            return pipeline;
        }
        slot.get_or_init(|| {
            let start = std::time::Instant::now();
            let pipeline = (self.0.create)(triangles, terrain);
            log::info!(
                "RT pipeline {} triangles={triangles} terrain={terrain}: {:.2} ms",
                self.0.label,
                start.elapsed().as_secs_f64() * 1000.0
            );
            pipeline
        })
    }

    pub fn is_ready(&self, triangles: bool, terrain: bool) -> bool {
        self.0.variants[ray_variant(triangles, terrain)]
            .get()
            .is_some()
    }
}

impl<P: Send + Sync + 'static> RayPipeline<P> {
    /// Queue a single worker per variant. First use joins the same OnceLock;
    /// never render with a lower-quality fallback just because compilation is pending.
    pub(crate) fn prewarm(
        &self,
        triangles: bool,
        terrain: bool,
    ) -> Option<std::thread::JoinHandle<()>> {
        let index = ray_variant(triangles, terrain);
        if self.is_ready(triangles, terrain) || self.0.queued[index].swap(true, Ordering::AcqRel) {
            return None;
        }
        let pipeline = self.clone();
        match std::thread::Builder::new()
            .name(format!("rt-{}", self.0.label))
            .spawn(move || {
                pipeline.get_for(triangles, terrain);
                pipeline.0.queued[index].store(false, Ordering::Release);
            }) {
            Ok(worker) => Some(worker),
            Err(error) => {
                self.0.queued[index].store(false, Ordering::Release);
                log::warn!("RT prewarm worker unavailable: {error}");
                None
            }
        }
    }
}

impl RayPipeline<ComputePipeline> {
    pub(crate) fn compute(
        device: &Device,
        label: &'static str,
        shader: RayShader,
        layout: wgpu::PipelineLayout,
        entry: &'static str,
    ) -> Self {
        let device = device.clone();
        // Freeze the specialization at renderer setup, just like profiler context.
        let page: &[(&str, f64)] = match (entry, crate::profiler_export::audit_page_from_env()) {
            ("cs_trace", "work") => &[("PT_AUDIT_PAGE", 1.0)],
            ("cs_trace", "rays") => &[("PT_AUDIT_PAGE", 2.0)],
            ("cs_trace", "proxy") => &[("PT_AUDIT_PAGE", 3.0)],
            _ => &[],
        };
        Self::new(label, move |triangles, terrain| {
            let module = &shader.compiled(triangles, terrain).module;
            let cache = shader.cache(triangles, terrain);
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                module,
                entry_point: Some(entry),
                compilation_options: wgpu::PipelineCompilationOptions {
                    constants: page,
                    ..Default::default()
                },
                cache: cache.map(|c| &c.cache),
            });
            if let Some(cache) = cache {
                cache.save();
            }
            pipeline
        })
    }
}

impl RayPipeline<RenderPipeline> {
    pub(crate) fn fullscreen(
        device: &Device,
        label: &'static str,
        shader: RayShader,
        layout: wgpu::PipelineLayout,
        entry: &'static str,
        formats: &[TextureFormat],
    ) -> Self {
        Self::fullscreen_with_vertex(
            device,
            label,
            shader,
            layout,
            entry,
            "vs_fullscreen",
            formats,
        )
    }

    pub(crate) fn fullscreen_with_vertex(
        device: &Device,
        label: &'static str,
        shader: RayShader,
        layout: wgpu::PipelineLayout,
        entry: &'static str,
        vertex_entry: &'static str,
        formats: &[TextureFormat],
    ) -> Self {
        let device = device.clone();
        // SSRTGI work instrumentation is opt-in and only in the RGB trace pass.
        let audit = RuntimeKey::SsrtgiAudit.text();
        let page: &[(&str, f64)] = match (entry, audit.as_ref()) {
            ("fs_gi_trace", "ambient-hybrid-routes") => &[("PT_AUDIT_PAGE", 13.0)],
            ("fs_gi_trace", "hybrid-routes") => &[("PT_AUDIT_PAGE", 10.0)],
            ("fs_gi_trace", "hybrid-results") => &[("PT_AUDIT_PAGE", 11.0)],
            ("fs_gi_trace", "hybrid-work") => &[("PT_AUDIT_PAGE", 12.0)],
            ("fs_gi_trace", "ambient-cube") => &[("PT_AUDIT_PAGE", 9.0)],
            ("fs_gi_trace", "cascade-verify") => &[("PT_AUDIT_PAGE", 8.0)],
            ("fs_gi_trace", "cascade-coverage") => &[("PT_AUDIT_PAGE", 7.0)],
            ("fs_gi_trace", "cascade") => &[("PT_AUDIT_PAGE", 6.0)],
            ("fs_gi_trace", "paths") => &[("PT_AUDIT_PAGE", 4.0)],
            ("fs_gi_trace", "closest") => &[("PT_AUDIT_PAGE", 3.0)],
            ("fs_gi_trace", "shadow") => &[("PT_AUDIT_PAGE", 5.0)],
            _ => &[],
        };
        let mut specializations = page.to_vec();
        if label == "gi trace world cascade" {
            specializations.push(("GI_WORLD_CASCADE", 1.0));
        }
        let targets = formats
            .iter()
            .map(|&format| {
                Some(ColorTargetState {
                    format,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })
            })
            .collect::<Vec<_>>();
        Self::new(label, move |triangles, terrain| {
            let module = &shader.compiled(triangles, terrain).module;
            let cache = shader.cache(triangles, terrain);
            let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&layout),
                vertex: VertexState {
                    entry_point: Some(vertex_entry),
                    ..frame_init::fullscreen_vertex_state(module)
                },
                fragment: Some(FragmentState {
                    module,
                    entry_point: Some(entry),
                    targets: &targets,
                    compilation_options: wgpu::PipelineCompilationOptions {
                        constants: &specializations,
                        ..Default::default()
                    },
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: cache.map(|c| &c.cache),
            });
            if let Some(cache) = cache {
                cache.save();
            }
            pipeline
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn rt_pipeline_lazy_prewarm_and_first_use_share_one_compilation() {
        let calls = Arc::new(AtomicUsize::new(0));
        let counter = calls.clone();
        let variants = RayPipeline::new("test", move |triangles, terrain| {
            counter.fetch_add(1, Ordering::Relaxed);
            ray_variant(triangles, terrain)
        });
        assert!(!variants.is_ready(false, false) && !variants.is_ready(true, false));
        let worker = variants.prewarm(true, false).unwrap();
        assert_eq!(*variants.get_for(true, false), 1);
        worker.join().unwrap();
        assert!(variants.prewarm(true, false).is_none());
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        assert!(!variants.is_ready(false, false));
        assert_eq!(*variants.get_for(false, false), 0);
        assert_eq!(*variants.get_for(false, false), 0);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        // Same backend with a real, resident terrain field must never see the legacy program.
        assert!(!variants.is_ready(false, true));
        assert_eq!(*variants.get_for(false, true), 2);
        assert_eq!(*variants.get_for(true, true), 3);
        assert_eq!(*variants.get_for(false, false), 0);
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn ssr_dispatch_entries_validate_with_proxy_software_and_native_shaders() {
        let source = include_str!("../../../../shaders/ssr_fallback.wgsl");
        let proxy = resolve_ray_source(source, false);
        let software = resolve_ray_source(source, true);
        let native = native_ray_source(software.clone());
        assert_ne!(native, software);
        for (name, source) in [("proxy", proxy), ("software", software), ("native", native)] {
            let module = naga::front::wgsl::parse_str(&source)
                .unwrap_or_else(|error| panic!("{name}: {}", error.emit_to_string(&source)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .unwrap_or_else(|error| panic!("{name}: {error:?}"));
            for (name, size) in [
                ("cs_fallback", [64, 1, 1]),
                ("cs_fallback_direct", [8, 8, 1]),
            ] {
                let entry = module
                    .entry_points
                    .iter()
                    .find(|entry| entry.name == name)
                    .unwrap();
                assert_eq!(entry.workgroup_size, size);
            }
        }
    }

    #[test]
    #[ignore = "requires a Vulkan hardware adapter with native ray queries"]
    fn ssr_hardware_direct_and_indirect_use_all_ray_binding_layouts() {
        let mut desc = wgpu::InstanceDescriptor::new_without_display_handle();
        desc.backends = wgpu::Backends::VULKAN;
        let instance = wgpu::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("Vulkan adapter");
        let info = adapter.get_info();
        assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
        let native_feature = crate::raytracing::hardware::FEATURE;
        assert!(adapter.features().contains(native_feature), "{info:?}");
        let supported = adapter.features()
            & (wgpu::Features::TEXTURE_BINDING_ARRAY
                | wgpu::Features::SAMPLED_TEXTURE_AND_STORAGE_BUFFER_ARRAY_NON_UNIFORM_INDEXING
                | wgpu::Features::TEXTURE_COMPRESSION_BC
                | wgpu::Features::TEXTURE_FORMAT_16BIT_NORM
                | wgpu::Features::SHADER_F16);
        let source = include_str!("../../../../shaders/ssr_fallback.wgsl");
        for native in [false, true] {
            let experimental_features = if native {
                // Same explicit opt-in as the application's native RT tier.
                unsafe { wgpu::ExperimentalFeatures::enabled() }
            } else {
                Default::default()
            };
            let (device, _) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
                experimental_features,
                required_limits: graphon_gfx::desktop_limits(&adapter),
                required_features: supported
                    | if native {
                        native_feature
                    } else {
                        wgpu::Features::empty()
                    },
                ..Default::default()
            }))
            .expect("headless Vulkan device");
            let layouts = FrameResources::create_layouts(&device);
            assert_eq!(native, layouts.bgl_native_rt.is_some());
            let shader = RayShader::new(&device, "SSR dispatch binding acceptance", source);
            for entry in ["cs_fallback", "cs_fallback_direct"] {
                let layout = super::super::frame_init::pipeline_layout(
                    &device,
                    &crate::raytracing::hardware::trace_layouts(
                        &layouts.bgl_frame_compute,
                        &layouts.bgl_ssr_fallback,
                        layouts.bgl_native_rt.as_ref(),
                    ),
                );
                let pipeline = RayPipeline::compute(
                    &device,
                    "ssr layout acceptance",
                    shader.clone(),
                    layout,
                    entry,
                );
                for &triangles in if native {
                    &[true][..]
                } else {
                    &[false, true][..]
                } {
                    for terrain in [false, true] {
                        let _built = pipeline.get_for(triangles, terrain);
                    }
                    println!("{entry}: native={native} triangles={triangles} {info:?}");
                }
            }
        }
    }

    #[test]
    fn terrain_sdf_shader_program_follows_resident_geometry() {
        let modules = [
            include_str!("../../../../shaders/gi_trace.wgsl"),
            include_str!("../../../../shaders/ssr_fallback.wgsl"),
            include_str!("../../../../shaders/gtao.wgsl"),
            include_str!("../../../../shaders/pathtrace.wgsl"),
            include_str!("../../../../shaders/ambient_cube_update.wgsl"),
            include_str!("../../../../shaders/world_cascade_update.wgsl"),
        ];
        for module in modules {
            for terrain in [false, true] {
                let src = resolve_ray_source_for(module, false, terrain);
                let parsed = naga::front::wgsl::parse_str(&src)
                    .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&src)));
                naga::valid::Validator::new(
                    naga::valid::ValidationFlags::all(),
                    naga::valid::Capabilities::all(),
                )
                .validate(&parsed)
                .expect("terrain program validates");
                let field_code = parsed
                    .functions
                    .iter()
                    .any(|(_, f)| f.name.as_deref() == Some("terrain_header_valid"));
                assert_eq!(
                    field_code, terrain,
                    "an empty arena must not even compile field traversal"
                );
                assert!(src.contains(if terrain {
                    "GE_TERRAIN_PROGRAM: bool = true"
                } else {
                    "GE_TERRAIN_PROGRAM: bool = false"
                }));
            }
        }
    }

    #[test]
    fn rt_pipeline_proxy_sources_validate_without_triangle_evaluator() {
        for source in [
            include_str!("../../../../shaders/gi_trace.wgsl"),
            include_str!("../../../../shaders/ssr_fallback.wgsl"),
            include_str!("../../../../shaders/gtao.wgsl"),
            include_str!("../../../../shaders/pathtrace.wgsl"),
        ] {
            let proxy = resolve_ray_source(source, false);
            let full = resolve_ray_source(source, true);
            assert!(!proxy.contains("RT_GRAPH_REGS"));
            assert!(!proxy.contains("//%RT_NATIVE_MODULE%"));
            assert!(full.contains("RT_GRAPH_REGS"));
            assert_ne!(
                crate::hash::fnv1a(proxy.as_bytes()),
                crate::hash::fnv1a(full.as_bytes())
            );
            let module = naga::front::wgsl::parse_str(&proxy)
                .unwrap_or_else(|error| panic!("{}", error.emit_to_string(&proxy)));
            naga::valid::Validator::new(
                naga::valid::ValidationFlags::all(),
                naga::valid::Capabilities::all(),
            )
            .validate(&module)
            .expect("proxy shader validation");
        }
    }
}
