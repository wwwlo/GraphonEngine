//! Post-solver GPU vertex modifier shared by raster/shadows/RT/motion.
//!
//! The solver's final vertex bake is the *input* to this pass. The pass edits
//! the canonical raster vertex stream (also uploaded to the RT triangle arena),
//! and captures the post-modifier result as next frame's temporal history.
//! Only standalone WGSL modules without independent resource bindings are
//! supported here: the engine cannot claim RT/raster parity for a module that
//! reads render-pass-only textures, derivatives or resource layouts.
use std::collections::HashMap;
use wgpu::*;

const HOST: &str = include_str!("../shaders/deformable_vertex_modifier.wgsl");

pub(crate) struct PostModifierRuntime {
    pub(crate) layout: BindGroupLayout,
    // Key by exact source: one validated/compiled variant per hot-reload
    // revision, without reparsing WGSL on every cloth render frame.
    pipelines: HashMap<String, (u64, ComputePipeline)>,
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

    /// Reject user resources that cannot be bound identically in all draw
    /// families. A future generalized resource-layout bridge can lift this
    /// restriction without letting raster and BLAS silently disagree.
    fn validate_resources(user: &str) -> Result<(), String> {
        let source = format!(
            "{}\n{user}",
            crate::vertex_composition::VERTEX_CONTRACT_WGSL,
        );
        let source = crate::resources::try_resolve_imports(&source)
            .map_err(|error| format!("deformable modifier imports: {error}"))?;
        let module = naga::front::wgsl::parse_str(&source)
            .map_err(|error| error.emit_to_string(&source))?;
        let mut validator = naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        );
        validator.validate(&module)
            .map_err(|error| format!("deformable modifier: {error}"))?;
        if module.global_variables.iter().any(|(_, global)| global.binding.is_some()) {
            return Err(
                "deformable raw WGSL cannot use independent @group/@binding resources: \
                 GPU post-modification must be identical for raster, shadows, motion and BLAS"
                    .into(),
            );
        }
        Ok(())
    }

    pub(crate) fn composed(user: &str) -> Result<std::sync::Arc<crate::vertex_composition::VertexComposition>, String> {
        Self::validate_resources(user)?;
        crate::vertex_composition::compose_vertex_wgsl_cached(
            HOST,
            user,
            crate::vertex_composition::VertexPass::RayGeometry,
            0x4745_5053_5456_4558,
        )
        .map_err(|error| format!("deformable post-modifier: {error}"))
    }

    pub(crate) fn prevalidate(&self, user: &str) -> Result<(), String> {
        if self.pipelines.contains_key(user) {
            Ok(())
        } else {
            Self::composed(user).map(|_| ())
        }
    }

    pub(crate) fn pipeline<'a>(
        &'a mut self,
        device: &Device,
        user: &str,
    ) -> Result<(u64, &'a ComputePipeline), String> {
        if !self.pipelines.contains_key(user) {
            let composed = Self::composed(user)?;
            let key = composed.variant_key;
            let shader = device.create_shader_module(ShaderModuleDescriptor {
                label: Some("deformable post-solver vertex composition"),
                source: ShaderSource::Wgsl(composed.source.clone().into()),
            });
            let pipe_layout = device.create_pipeline_layout(&PipelineLayoutDescriptor {
                label: Some("deformable shared vertex composition layout"),
                bind_group_layouts: &[Some(&self.layout)],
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
            self.pipelines.insert(user.to_owned(), (key, pipeline));
        }
        let (key, pipeline) = &self.pipelines[user];
        Ok((*key, pipeline))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::util::DeviceExt;

    fn block_on_test<F: std::future::Future>(future: F) -> F::Output {
        struct ThreadWake(std::thread::Thread);
        impl std::task::Wake for ThreadWake {
            fn wake(self: std::sync::Arc<Self>) { self.0.unpark(); }
            fn wake_by_ref(self: &std::sync::Arc<Self>) { self.0.unpark(); }
        }
        let waker = std::task::Waker::from(
            std::sync::Arc::new(ThreadWake(std::thread::current()))
        );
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
            std::slice::from_raw_parts(
                values.as_ptr().cast::<u8>(),
                std::mem::size_of_val(values),
            )
        }
    }

    #[test]
    #[ignore = "requires GPU"]
    fn post_solver_gpu_vertex_and_previous_frame_are_shared() {
        let instance = Instance::new(
            InstanceDescriptor::new_without_display_handle_from_env()
        );
        let adapter = block_on_test(
            instance.request_adapter(&RequestAdapterOptions::default())
        ).expect("GPU adapter");
        let (device, queue) = block_on_test(
            adapter.request_device(&DeviceDescriptor {
                label: Some("post-solver vertex composition GPU test"),
                required_features: Features::empty(),
                required_limits: adapter.limits(),
                ..Default::default()
            })
        ).expect("GPU device");
        let mut runtime = PostModifierRuntime::new(&device);
        let user = "fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult { \
            var out = graphon_vertex_identity(v); \
            out.position.y += 1.0; return out; }";
        let layout = runtime.layout.clone();
        let (_, pipeline) = runtime.pipeline(&device, user).expect("compute pipeline");

        let storage = BufferUsages::STORAGE | BufferUsages::COPY_SRC | BufferUsages::COPY_DST;
        let make_storage = |label, content: &[f32]| {
            device.create_buffer_init(&util::BufferInitDescriptor {
                label: Some(label), contents: gpu_bytes(content), usage: storage,
            })
        };
        let mut vertex = [
            0.0f32, 2.0, 0.0, 0.0, // position.xyz, normal.x
            1.0, 0.0, 0.0, 0.0,    // normal.yz, uv
            1.0, 0.0, 0.0, 1.0,    // tangent xyz / sign
            1.0, 1.0, 1.0, 1.0,    // color
        ];
        let draw = make_storage("postmod raster vertices", &vertex);
        let history = make_storage("postmod last rendered position", &[0.0f32; 4]);
        let previous = make_storage("postmod previous motion position", &[0.0f32; 4]);
        let normals = make_storage("postmod previous normals", &[0.0f32; 4]);
        let tangents = make_storage("postmod previous tangents", &[0.0f32; 4]);
        let identity: [f32; 16] = [
            1.0, 0.0, 0.0, 0.0,
            0.0, 1.0, 0.0, 0.0,
            0.0, 0.0, 1.0, 0.0,
            0.0, 0.0, 0.0, 1.0,
        ];
        let matrices: Vec<f32> = identity.repeat(4);
        let frame = device.create_buffer_init(&util::BufferInitDescriptor {
            label: Some("postmod matrices"),
            contents: gpu_bytes(&matrices),
            usage: BufferUsages::UNIFORM,
        });
        let config = device.create_buffer(&BufferDescriptor {
            label: Some("postmod config"), size: 48,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let inputs = [&draw, &history, &previous, &frame, &config, &normals, &tangents];
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("postmod test group"), layout: &layout,
            entries: &inputs.iter().enumerate().map(|(i, buffer)| BindGroupEntry {
                binding: i as u32, resource: buffer.as_entire_binding(),
            }).collect::<Vec<_>>(),
        });

        let run = |cfg: [u32; 12]| {
            queue.write_buffer(&config, 0, gpu_bytes(&cfg));
            let readback = device.create_buffer(&BufferDescriptor {
                label: Some("postmod test readback"), size: 96,
                usage: BufferUsages::MAP_READ | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            });
            let mut encoder = device.create_command_encoder(&CommandEncoderDescriptor {
                label: Some("postmod test frame"),
            });
            {
                let mut pass = encoder.begin_compute_pass(&ComputePassDescriptor {
                    label: Some("postmod test dispatch"), timestamp_writes: None,
                });
                pass.set_pipeline(pipeline);
                pass.set_bind_group(0, &group, &[]);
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
            let at = |byte: usize| {
                f32::from_le_bytes(view[byte..byte + 4].try_into().unwrap())
            };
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
        let second = run([1, 0, 1, 0, 1.0f32.to_bits(), 1.0f32.to_bits(), 0, 0, 0, 0, 0, 0]);
        assert_eq!(second, (3.5, 3.5, 3.0), "postmodifier history matches motion");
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
        assert!(!result.source.contains(crate::vertex_composition::EVAL_MARKER));
    }

    #[test]
    fn forbids_render_pass_dependent_shader_resources() {
        let user = r#"
@group(1) @binding(10) var noise_map: texture_2d<f32>;
fn graphon_vertex_modify(v: GraphonVertexContext) -> GraphonVertexResult {
    return graphon_vertex_identity(v);
}
"#;
        let error = PostModifierRuntime::composed(user).unwrap_err();
        assert!(error.contains("independent @group/@binding"), "{error}");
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
