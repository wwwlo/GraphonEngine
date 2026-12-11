//! Post-solver GPU vertex modifier shared by raster/shadows/RT/motion.
//!
//! The solver's final vertex bake is the *input* to this pass. The pass edits
//! the canonical raster vertex stream (also uploaded to the RT triangle arena),
//! and captures the post-modifier result as next frame's temporal history.
//! Independently bound WGSL resources are evaluated once in compute before
//! raster, motion, shadows and RT consume the canonical final vertex stream.
//! Resources must be registered explicitly for the deformable mesh; fragment
//! derivatives and other stage-dependent builtins remain invalid in compute.
use std::collections::HashMap;
use wgpu::*;

/// An owned GPU resource provided for a user-authored WGSL declaration.
#[derive(Clone)]
pub enum PostModifierResource {
    Buffer(Buffer),
    Texture(TextureView),
    Sampler(Sampler),
}

impl PostModifierResource {
    pub(crate) fn as_binding(&self) -> BindingResource<'_> {
        match self {
            Self::Buffer(value) => value.as_entire_binding(),
            Self::Texture(value) => BindingResource::TextureView(value),
            Self::Sampler(value) => BindingResource::Sampler(value),
        }
    }
}

/// Maps the original user @group/@binding slot to a concrete GPU resource.
/// `ty` describes the resource's wgpu layout; the pipeline validates this
/// against Naga's composed WGSL before it can dispatch.
#[derive(Clone)]
pub struct PostModifierBinding {
    pub group: u32,
    pub binding: u32,
    pub ty: BindingType,
    pub resource: PostModifierResource,
}

const HOST: &str = include_str!("../shaders/deformable_vertex_modifier.wgsl");

pub(crate) struct PostModifierRuntime {
    pub(crate) layout: BindGroupLayout,
    // Key by exact source: one validated/compiled variant per hot-reload
    // revision, without reparsing WGSL on every cloth render frame.
    pipelines: HashMap<(String, u64), (u64, ComputePipeline, Option<BindGroupLayout>)>,
}

impl PostModifierRuntime {
    pub(crate) fn new(device: &Device) -> Self {
        let entries: Vec<_> = (0..7)
            .map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::COMPUTE,
                ty: BindingType::Buffer {
                    ty: if binding == 3 || binding == 4 {
                        BufferBindingType::Uniform
                    } else {
                        BufferBindingType::Storage { read_only: false }
                    },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            })
            .collect();
        Self {
            layout: device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                label: Some("deformable shared post-modifier bindings"),
                entries: &entries,
            }),
            pipelines: HashMap::new(),
        }
    }

    pub(crate) fn composed(
        user: &str,
    ) -> Result<std::sync::Arc<crate::vertex_composition::VertexComposition>, String> {
        crate::vertex_composition::compose_vertex_wgsl_cached(
            HOST,
            user,
            crate::vertex_composition::VertexPass::RayGeometry,
            0x4745_5053_5456_4558,
        )
        .map_err(|error| format!("deformable post-modifier: {error}"))
    }

    /// Check the complete original-to-relocated binding map BEFORE the GPU
    /// bake writes any vertices. Missing or extraneous resources are errors.
    pub(crate) fn validate_bindings(
        user: &str,
        bindings: &[PostModifierBinding],
    ) -> Result<(), String> {
        let composed = Self::composed(user)?;
        if composed.extra_resources.len() != bindings.len() {
            return Err(format!(
                "deformable WGSL requires {} independent resources, but {} were supplied",
                composed.extra_resources.len(),
                bindings.len()
            ));
        }
        for extra in &composed.extra_resources {
            let count = bindings
                .iter()
                .filter(|binding| {
                    binding.group == extra.original_group
                        && binding.binding == extra.original_binding
                })
                .count();
            if count != 1 {
                return Err(format!(
                    "deformable WGSL @group({}) @binding({}) requires exactly one GPU binding (found {count})",
                    extra.original_group, extra.original_binding
                ));
            }
        }
        Self::validate_layout(&composed, bindings)?;
        Ok(())
    }

    /// Check WGSL resource classes and layouts before issuing the GPU bake.
    fn validate_layout(
        composed: &crate::vertex_composition::VertexComposition,
        bindings: &[PostModifierBinding],
    ) -> Result<(), String> {
        let module = naga::front::wgsl::parse_str(&composed.source)
            .map_err(|error| error.emit_to_string(&composed.source))?;
        for (_, global) in module.global_variables.iter() {
            let Some(slot) = &global.binding else {
                continue;
            };
            if slot.group != 1 {
                continue;
            }
            let extra = composed
                .extra_resources
                .iter()
                .find(|item| item.compute_binding == slot.binding)
                .ok_or("post-solver resource relocation mismatch")?;
            let supplied = bindings
                .iter()
                .find(|item| {
                    item.group == extra.original_group && item.binding == extra.original_binding
                })
                .ok_or("post-solver GPU binding missing")?;
            let valid = match (
                &global.space,
                &module.types[global.ty].inner,
                &supplied.ty,
                &supplied.resource,
            ) {
                (
                    naga::AddressSpace::Uniform,
                    _,
                    BindingType::Buffer {
                        ty: BufferBindingType::Uniform,
                        ..
                    },
                    PostModifierResource::Buffer(_),
                ) => true,
                (
                    naga::AddressSpace::Storage { access },
                    _,
                    BindingType::Buffer {
                        ty: BufferBindingType::Storage { read_only },
                        ..
                    },
                    PostModifierResource::Buffer(_),
                ) => *read_only == !access.contains(naga::StorageAccess::STORE),
                (
                    naga::AddressSpace::Handle,
                    naga::TypeInner::Sampler { comparison },
                    BindingType::Sampler(ty),
                    PostModifierResource::Sampler(_),
                ) => {
                    if *comparison {
                        *ty == SamplerBindingType::Comparison
                    } else {
                        matches!(
                            ty,
                            SamplerBindingType::Filtering | SamplerBindingType::NonFiltering
                        )
                    }
                }
                (
                    naga::AddressSpace::Handle,
                    naga::TypeInner::Image {
                        dim,
                        arrayed,
                        class,
                    },
                    ty,
                    PostModifierResource::Texture(_),
                ) => {
                    let dim_matches = match (dim, arrayed) {
                        (naga::ImageDimension::D1, false) => Some(TextureViewDimension::D1),
                        (naga::ImageDimension::D2, false) => Some(TextureViewDimension::D2),
                        (naga::ImageDimension::D2, true) => Some(TextureViewDimension::D2Array),
                        (naga::ImageDimension::D3, false) => Some(TextureViewDimension::D3),
                        (naga::ImageDimension::Cube, false) => Some(TextureViewDimension::Cube),
                        (naga::ImageDimension::Cube, true) => Some(TextureViewDimension::CubeArray),
                        _ => None,
                    };
                    match (class, ty) {
                        (
                            naga::ImageClass::Sampled { kind, multi },
                            BindingType::Texture {
                                sample_type,
                                view_dimension,
                                multisampled,
                            },
                        ) => {
                            let sample_matches = match (kind, sample_type) {
                                (naga::ScalarKind::Float, TextureSampleType::Float { .. }) => true,
                                (naga::ScalarKind::Sint, TextureSampleType::Sint) => true,
                                (naga::ScalarKind::Uint, TextureSampleType::Uint) => true,
                                _ => false,
                            };
                            sample_matches
                                && *multi == *multisampled
                                && dim_matches == Some(*view_dimension)
                        }
                        (
                            naga::ImageClass::Depth { multi },
                            BindingType::Texture {
                                sample_type: TextureSampleType::Depth,
                                view_dimension,
                                multisampled,
                            },
                        ) => *multi == *multisampled && dim_matches == Some(*view_dimension),
                        (
                            naga::ImageClass::Storage { format, access },
                            BindingType::StorageTexture {
                                access: actual,
                                format: actual_format,
                                view_dimension,
                            },
                        ) => {
                            let expected = match (
                                access.contains(naga::StorageAccess::LOAD),
                                access.contains(naga::StorageAccess::STORE),
                            ) {
                                (true, true) => StorageTextureAccess::ReadWrite,
                                (true, false) => StorageTextureAccess::ReadOnly,
                                (false, true) => StorageTextureAccess::WriteOnly,
                                (false, false) => {
                                    return Err("invalid storage texture access".into())
                                }
                            };
                            expected == *actual
                                && dim_matches == Some(*view_dimension)
                                && format!("{format:?}") == format!("{actual_format:?}")
                        }
                        _ => false,
                    }
                }
                _ => false,
            };
            if !valid {
                return Err(format!(
                    "WGSL @group({}) @binding({}) does not match the supplied GPU binding type",
                    extra.original_group, extra.original_binding
                ));
            }
        }
        Ok(())
    }

    pub(crate) fn prevalidate(&self, user: &str) -> Result<(), String> {
        Self::validate_bindings(user, &[])
    }

    fn layout_signature(bindings: &[PostModifierBinding]) -> u64 {
        // Hash *types*, not resource identities; texture reuploads can reuse
        // the compiled pipeline while still creating a fresh bind group.
        let mut layout = bindings
            .iter()
            .map(|b| (b.group, b.binding, format!("{:?}", b.ty)))
            .collect::<Vec<_>>();
        layout.sort();
        crate::hash::fnv1a(format!("{layout:?}").as_bytes())
    }

    pub(crate) fn pipeline_with_bindings<'a>(
        &'a mut self,
        device: &Device,
        user: &str,
        bindings: &[PostModifierBinding],
    ) -> Result<(u64, &'a ComputePipeline, Option<&'a BindGroupLayout>), String> {
        Self::validate_bindings(user, bindings)?;
        self.pipeline_with_validated_bindings(device, user, bindings)
    }

    /// The render bridge prevalidates the full frame before dispatch, and
    /// caches that verdict until module source or registered resources change.
    /// Avoid repeating WGSL composition and Naga validation on every frame.
    pub(crate) fn pipeline_with_validated_bindings<'a>(
        &'a mut self,
        device: &Device,
        user: &str,
        bindings: &[PostModifierBinding],
    ) -> Result<(u64, &'a ComputePipeline, Option<&'a BindGroupLayout>), String> {
        let cache_key = (user.to_owned(), Self::layout_signature(bindings));
        if !self.pipelines.contains_key(&cache_key) {
            let composed = Self::composed(user)?;
            let mut entries = Vec::new();
            for extra in &composed.extra_resources {
                let binding = bindings
                    .iter()
                    .find(|binding| {
                        binding.group == extra.original_group
                            && binding.binding == extra.original_binding
                    })
                    .expect("validated GPU binding");
                entries.push(BindGroupLayoutEntry {
                    binding: extra.compute_binding,
                    visibility: ShaderStages::COMPUTE,
                    ty: binding.ty.clone(),
                    count: None,
                });
            }
            let extra_layout = (!entries.is_empty()).then(|| {
                device.create_bind_group_layout(&BindGroupLayoutDescriptor {
                    label: Some("deformable user vertex WGSL resources"),
                    entries: &entries,
                })
            });
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("deformable post-solver vertex composition"),
                source: ShaderSource::Wgsl(composed.source.clone().into()),
            });
            let layouts = [Some(&self.layout), extra_layout.as_ref()];
            let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("deformable shared vertex composition layout"),
                bind_group_layouts: &layouts[..if extra_layout.is_some() { 2 } else { 1 }],
                immediate_size: 0,
            });
            let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
                label: Some("deformable post-solver vertex composition"),
                layout: Some(&pipe_layout),
                module: &shader,
                entry_point: Some("cs_main"),
                compilation_options: Default::default(),
                cache: None,
            });
            self.pipelines.insert(
                cache_key.clone(),
                (composed.variant_key, pipeline, extra_layout),
            );
        }
        let (key, pipeline, layout) = &self.pipelines[&cache_key];
        Ok((*key, pipeline, layout.as_ref()))
    }

    pub(crate) fn pipeline<'a>(
        &'a mut self,
        device: &Device,
        user: &str,
    ) -> Result<(u64, &'a ComputePipeline), String> {
        let (key, pipeline, _) = self.pipeline_with_bindings(device, user, &[])?;
        Ok((key, pipeline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::util::DeviceExt;

    fn block_on_test<F: std::future::Future>(future: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: std::sync::Arc<Self>) {
                self.0.unpark();
            }
            fn wake_by_ref(self: &std::sync::Arc<Self>) {
                self.0.unpark();
            }
        }
        let waker = std::task::Waker::from(std::sync::Arc::new(ThreadWake(std::thread::current())));
        let mut cx = std::task::Context::from_waker(&waker);
        let mut future = std::pin::pin!(future);
        loop {
            match future.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(result) => return result,
                std::task::Poll::Pending => std::thread::park(),
            }
        }
    }

    fn gpu_bytes<T>(values: &[T]) -> &[u8] {
        unsafe {
            std::slice::from_raw_parts(values.as_ptr().cast::<u8>(), std::mem::size_of_val(values))
        }
    }

    #[test]
    #[ignore = "requires GPU"]
    fn post_solver_gpu_vertex_and_previous_frame_are_shared() {
        let instance = Instance::new(InstanceDescriptor::new_without_display_handle_from_env());
        let adapter = block_on_test(instance.request_adapter(&RequestAdapterOptions::default()))
            .expect("GPU adapter");
        let (device, queue) = block_on_test(adapter.request_device(&DeviceDescriptor {
            label: Some("post-solver vertex composition GPU test"),
            required_features: Features::empty(),
            required_limits: adapter.limits(),
            ..Default::default()
        }))
        .expect("GPU device");
        let mut runtime = PostModifierRuntime::new(&device);
        let user = r#"
@group(4) @binding(1) var<uniform> amplitude: vec4f;
@group(4) @binding(2) var noise_map: texture_2d<f32>;
@group(4) @binding(3) var noise_sampler: sampler;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.y += amplitude.y + textureSampleLevel(noise_map, noise_sampler, v.uv, 0.0).r;
    return out;
}"#;
        let amplitude = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("postmod external uniform"),
            contents: gpu_bytes(&[0.0f32, 1.0, 0.0, 0.0]),
            usage: BufferUsages::UNIFORM,
        });
        let texture = device.create_texture(&TextureDescriptor {
            label: Some("postmod external texture"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
            view_formats: &[],
        });
        queue.write_texture(
            TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &[0u8, 0, 0, 255],
            TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(4),
                rows_per_image: Some(1),
            },
            Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
        );
        let view = texture.create_view(&TextureViewDescriptor::default());
        let sampler = device.create_sampler(&SamplerDescriptor::default());
        let bindings = [
            PostModifierBinding {
                group: 4,
                binding: 1,
                ty: BindingType::Buffer {
                    ty: BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                resource: PostModifierResource::Buffer(amplitude),
            },
            PostModifierBinding {
                group: 4,
                binding: 2,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: true },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                resource: PostModifierResource::Texture(view),
            },
            PostModifierBinding {
                group: 4,
                binding: 3,
                ty: BindingType::Sampler(SamplerBindingType::Filtering),
                resource: PostModifierResource::Sampler(sampler),
            },
        ];
        let layout = runtime.layout.clone();
        let (_, pipeline, resource_layout) = runtime
            .pipeline_with_bindings(&device, user, &bindings)
            .expect("resource-bound post-solver pipeline");
        let composed = PostModifierRuntime::composed(user).unwrap();
        let extra_entries = composed
            .extra_resources
            .iter()
            .map(|extra| {
                let item = bindings
                    .iter()
                    .find(|item| {
                        item.group == extra.original_group && item.binding == extra.original_binding
                    })
                    .unwrap();
                BindGroupEntry {
                    binding: extra.compute_binding,
                    resource: item.resource.as_binding(),
                }
            })
            .collect::<Vec<_>>();
        let extra_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("postmod external resource group"),
            layout: resource_layout.expect("user resource layout"),
            entries: &extra_entries,
        });

        let storage = BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST;
        let make_storage = |label, content: &[f32]| {
            device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some(label),
                contents: gpu_bytes(content),
                usage: storage,
            })
        };
        let mut vertex = [
            0.0f32, 2.0, 0.0, 0.0, // position.xyz, normal.x
            1.0, 0.0, 0.0, 0.0, // normal.yz, uv
            1.0, 0.0, 0.0, 1.0, // tangent xyz / sign
            1.0, 1.0, 1.0, 1.0, // color
        ];
        let draw = make_storage("postmod raster vertices", &vertex);
        let history = make_storage("postmod last rendered position", &[0.0f32; 4]);
        let previous = make_storage("postmod previous motion position", &[0.0f32; 4]);
        let normals = make_storage("postmod previous normals", &[0.0f32; 4]);
        let tangents = make_storage("postmod previous tangents", &[0.0f32; 4]);
        let identity: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0,
        ];
        let matrices: Vec<f32> = identity.repeat(4);
        let frame = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("postmod matrices"),
            contents: gpu_bytes(&matrices),
            usage: BufferUsages::UNIFORM,
        });
        let config = device.create_buffer(&BufferDescriptor {
            label: Some("postmod config"),
            size: 48,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let inputs = [
            &draw, &history, &previous, &frame, &config, &normals, &tangents,
        ];
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("postmod test group"),
            layout: &layout,
            entries: &inputs
                .iter()
                .enumerate()
                .map(|(i, buffer)| BindGroupEntry {
                    binding: i as u32,
                    resource: buffer.as_entire_binding(),
                })
                .collect::<Vec<_>>(),
        });

        let run = |cfg: [u32; 12]| {
            queue.write_buffer(&config, 0, gpu_bytes(&cfg));
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("postmod test readback"),
                size: 96,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("postmod test frame"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("postmod test dispatch"),
                    timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
                pass.set_bind_group(1, &extra_group, &[]);
                pass.dispatch_workgroups(1, 1, 1);
            }
            encoder.copy_buffer_to_buffer(&draw, 0, &readback, 0, 64);
            encoder.copy_buffer_to_buffer(&history, 0, &readback, 64, 16);
            encoder.copy_buffer_to_buffer(&previous, 0, &readback, 80, 16);
            queue.submit([encoder.finish()]);
            let slice = readback.slice(..);
            let (sender, receiver) = std::sync::mpsc::channel();
            slice.map_async(MapMode::Read, move |result| {
                sender.send(result).expect("map sender");
            });
            device.poll(PollType::wait_indefinitely()).unwrap();
            receiver.recv().expect("map callback").expect("map buffer");
            let view = slice.get_mapped_range().expect("mapped GPU readback");
            let at = |byte: usize| f32::from_le_bytes(view[byte..byte + 4].try_into().unwrap());
            let output = (at(4), at(68), at(84));
            drop(view);
            readback.unmap();
            output
        };
        let first = run([1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(first, (3.0, 3.0, 3.0), "reset: clip-prev=current");

        // Simulate the following frame's base solver bake: new input 2.5
        // and previous position from the *last rendered* postmod result.
        vertex[1] = 2.5;
        queue.write_buffer(&draw, 0, gpu_bytes(&vertex));
        queue.write_buffer(&previous, 0, gpu_bytes(&[0.0f32, 3.0, 0.0, 1.0]));
        let second = run([
            1,
            0,
            1,
            0,
            1.0f32.to_bits(),
            1.0f32.to_bits(),
            0,
            0,
            0,
            0,
            0,
            0,
        ]);
        assert_eq!(
            second,
            (3.5, 3.5, 3.0),
            "postmodifier history matches motion"
        );
    }

    #[test]
    fn post_solver_modifier_compiles_to_common_gpu_stream() {
        let user = r#"
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.y += sin(v.time + v.position.x);
    out.normal = normalize(out.normal);
    return out;
}
"#;
        let result = PostModifierRuntime::composed(user).unwrap();
        assert!(result.source.contains("@compute @workgroup_size(64)"));
        assert!(result.source.contains("graphon_previous[vi]"));
        assert!(result.source.contains("graphon_history[vi]"));
        assert!(result.source.contains("graphon_vertex_result ="));
        assert!(!result
            .source
            .contains(crate::vertex_composition::EVAL_MARKER));
    }

    #[test]
    fn independent_resources_are_relocated_and_require_exact_bindings() {
        let user = r#"
@group(3) @binding(10) var noise_map: texture_2d<f32>;
@group(7) @binding(2) var noise_sampler: sampler;
@group(0) @binding(0) var<uniform> amplitude: vec4f;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    var out = graphon_vertex_identity(v);
    out.position.y += textureSampleLevel(noise_map, noise_sampler, v.uv, 0.0).r * amplitude.y;
    return out;
}
"#;
        let composed =
            PostModifierRuntime::composed(user).expect("resource-bound post-solver WGSL");
        assert_eq!(composed.extra_resources.len(), 3);
        assert!(composed
            .extra_resources
            .iter()
            .all(|slot| slot.compute_binding < 3));
        assert!(composed.source.contains("@group(1)"), "{}", composed.source);
        let missing = PostModifierRuntime::validate_bindings(user, &[]).unwrap_err();
        assert!(
            missing.contains("requires 3 independent resources"),
            "{missing}"
        );
    }

    #[test]
    fn supports_raw_vertex_entry_adapter_in_compute() {
        let user = r#"
@vertex fn deform_custom(
    @location(0) position: vec3f,
    @location(1) normal: vec3f,
    @location(2) tangent: vec4f,
    @location(3) uv: vec2f,
    @location(4) previous: vec3f,
    @builtin(vertex_index) vertex_id: u32,
    @builtin(instance_index) instance_id: u32
) -> @builtin(position) vec4f {
    return vec4f(position + vec3f(0.0, uv.y, 0.0), 1.0);
}
"#;
        let result = PostModifierRuntime::composed(user).unwrap();
        assert!(result.source.contains("graphon_entry_now"));
        assert!(result.source.contains("graphon_history[vi]"));
    }
}
