//! Exact cache of a single authored volume's per-pixel ray segment. The two
//! textures contain linear L/opacity and (depth bits, generation), not history
//! of the final image. No CPU readback or per-pixel CPU work.
use super::*;
use crate::snapshot::{FogVolumeSnapshot, RenderSnapshot, SgFrameGraph};
use std::sync::atomic::{AtomicBool, Ordering};

const SEGMENT_SHADER: &str = include_str!("../../../../../shaders/volume_segment.wgsl");
const BYTES_PER_PIXEL: u64 = 24;
const MAX_BYTES: u64 = 64 * 1024 * 1024;

pub(super) struct Pipelines {
    pub(crate) record: RenderPipeline,
    pub(crate) apply: RenderPipeline,
}
pub(crate) struct SegmentTextures {
    pub(crate) transport: TextureView,
    pub(crate) witness: TextureView,
    pub(crate) record_group: BindGroup,
    pub(crate) apply_group: BindGroup,
    pub(crate) recorded: AtomicBool,
    size: (u32, u32),
    diagnostic_textures: Option<(Texture, Texture)>,
}

pub(super) struct SegmentCache {
    record_layout: BindGroupLayout,
    apply_layout: BindGroupLayout,
    epoch_uniform: Buffer,
    pub(crate) images: Option<SegmentTextures>,
    previous: Vec<u32>,
    scratch: Vec<u32>,
    epoch: u32,
}

fn footprint(size: (u32, u32)) -> Option<u64> {
    let n = u64::from(size.0)
        .checked_mul(u64::from(size.1))?
        .checked_mul(BYTES_PER_PIXEL)?;
    (n > 0 && n <= MAX_BYTES).then_some(n)
}

// Certify the compiled medium function rather than guessing from SG node names.
// Unknown helpers, control flow, time/frame globals, implicit-LOD and derivatives
// deliberately use the normal path. In particular a raw function's name is not
// evidence that it is spatially or temporally invariant.
fn deterministic_medium(module: &naga::Module) -> bool {
    use naga::{Expression as E, SampleLevel as L, Statement as S};
    let Some((_, f)) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("volume_graph"))
    else {
        return false;
    };
    f.body
        .iter()
        .all(|s| matches!(s, S::Emit(_) | S::Return { .. } | S::Store { .. }))
        && f.expressions.iter().all(|(_, e)| match e {
            E::GlobalVariable(g) => module.global_variables[*g]
                .binding
                .as_ref()
                .is_some_and(|b| b.group == 1 && matches!(b.binding, 1 | 2 | 4)),
            E::Derivative { .. } | E::CallResult(_) => false,
            E::ImageSample { level, .. } => matches!(level, L::Exact(_) | L::Zero),
            _ => true,
        })
}

fn append_id(out: &mut Vec<u32>, id: u64) {
    out.extend([id as u32, (id >> 32) as u32]);
}
fn floats(out: &mut Vec<u32>, values: &[f32]) {
    out.extend(values.iter().map(|x| x.to_bits()));
}
fn key(
    out: &mut Vec<u32>,
    snapshot: &RenderSnapshot,
    graph: &SgFrameGraph,
    volume: &FogVolumeSnapshot,
    words: &[f32; 24],
    generation: u64,
    static_key: u64,
    size: (u32, u32),
    full_size: (u32, u32),
) {
    out.clear();
    for id in [
        snapshot.scene_serial,
        graph.uid,
        graph.identity_hash,
        generation,
        static_key,
    ] {
        append_id(out, id);
    }
    out.extend([
        size.0,
        size.1,
        full_size.0,
        full_size.1,
        volume.texture_layer.unwrap_or(u32::MAX),
        volume.atlas[0],
        volume.atlas[1],
    ]);
    floats(out, words);
    floats(out, &graph.params_page);
    let cam = &snapshot.camera;
    floats(out, &cam.position.to_array());
    floats(out, &cam.inv_view.to_cols_array());
    floats(out, &cam.proj.to_cols_array());
    floats(out, &[cam.near, cam.far]);
    floats(out, &snapshot.ambient_sky.to_array());
    floats(out, &snapshot.ambient_ground.to_array());
    out.push(snapshot.sun.is_some() as u32);
    if let Some(s) = snapshot.sun {
        floats(out, &s.dir_to_light.to_array());
        floats(out, &s.color.to_array());
        floats(out, &[s.intensity]);
    }
    out.push(snapshot.lights.len().min(MAX_POINT_LIGHTS) as u32);
    for light in snapshot.lights.iter().take(MAX_POINT_LIGHTS) {
        floats(out, &light.position.to_array());
        floats(out, &light.color.to_array());
        floats(out, &[light.radius]);
        out.push(light.spot.is_some() as u32);
        if let Some(s) = light.spot {
            floats(out, &s.dir.to_array());
            floats(out, &[s.angle_deg, s.softness]);
        }
    }
}

impl SegmentCache {
    pub(super) fn new(device: &Device) -> Option<Self> {
        if std::env::var("GRAPHON_VOLUME_TRANSPORT_REUSE").as_deref() != Ok("1")
            || device.limits().max_bind_groups < 3
            || device.limits().max_color_attachment_bytes_per_sample < 24
        {
            return None;
        }
        let params = BindGroupLayoutEntry {
            binding: 0,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        };
        let tex = |binding, sample_type| BindGroupLayoutEntry {
            binding,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type,
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let record_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("volume segment record"),
            entries: &[params],
        });
        let apply_layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("volume segment replay"),
            entries: &[
                params,
                tex(1, TextureSampleType::Float { filterable: false }),
                tex(2, TextureSampleType::Uint),
            ],
        });
        Some(Self {
            record_layout,
            apply_layout,
            epoch_uniform: uniform_buffer(device, "volume segment generation", 16),
            images: None,
            previous: Vec::new(),
            scratch: Vec::new(),
            epoch: 0,
        })
    }

    pub(super) fn pipelines(
        &self,
        device: &Device,
        frame: &BindGroupLayout,
        draw: &BindGroupLayout,
        source: &str,
        ir: &naga::Module,
        targets: &[Option<ColorTargetState>],
    ) -> Option<Pipelines> {
        if !deterministic_medium(ir) {
            return None;
        }
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("authored volume segment transport"),
            source: ShaderSource::Wgsl(
                format!("{}\n{}", resolve_imports(source), SEGMENT_SHADER).into(),
            ),
        });
        let make = |entry: &str, extra: &BindGroupLayout, targets: &[Option<ColorTargetState>]| {
            device.create_render_pipeline(&RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&super::super::frame_init::pipeline_layout(
                    device,
                    &[Some(frame), Some(draw), Some(extra)],
                )),
                vertex: super::super::frame_init::fullscreen_vertex_state(&module),
                fragment: Some(FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    targets,
                    compilation_options: Default::default(),
                }),
                primitive: PrimitiveState::default(),
                depth_stencil: None,
                multisample: MultisampleState::default(),
                multiview_mask: None,
                cache: None,
            })
        };
        let attachment = |format| {
            Some(ColorTargetState {
                format,
                blend: None,
                write_mask: ColorWrites::ALL,
            })
        };
        let record = make(
            "fs_segment_record",
            &self.record_layout,
            &[
                attachment(TextureFormat::Rgba32Float),
                attachment(TextureFormat::Rg32Uint),
            ],
        );
        let apply = make("fs_segment_apply", &self.apply_layout, targets);
        if let Some(e) = captured_validation_error(device, guard) {
            log::warn!("Authored volume segment cache unavailable: {e}");
            return None;
        }
        Some(Pipelines { record, apply })
    }

    pub(super) fn reset(&mut self) {
        self.previous.clear();
        self.images = None;
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn ready(
        &mut self,
        device: &Device,
        queue: &Queue,
        snap: &RenderSnapshot,
        graph: &SgFrameGraph,
        volume: &FogVolumeSnapshot,
        words: &[f32; 24],
        generation: u64,
        static_key: u64,
        size: (u32, u32),
        full_size: (u32, u32),
    ) -> bool {
        // Atlas content may change with geometry, skinning, particles, foliage
        // or draw order. Do not equate an unchanged light transform with unchanged visibility.
        if footprint(size).is_none()
            || (snap.shadows_enabled && snap.sun.is_some_and(|s| s.intensity > 0.0))
            || snap
                .lights
                .iter()
                .take(MAX_POINT_LIGHTS)
                .any(|l| l.cast_shadows)
        {
            self.reset();
            return false;
        }
        key(
            &mut self.scratch,
            snap,
            graph,
            volume,
            words,
            generation,
            static_key,
            size,
            full_size,
        );
        if snap.reset_history || self.previous != self.scratch {
            std::mem::swap(&mut self.previous, &mut self.scratch);
            self.epoch = self.epoch.wrapping_add(1);
            if self.epoch == 0 {
                self.images = None;
                self.epoch = 1;
            }
            if let Some(img) = &self.images {
                img.recorded.store(false, Ordering::Relaxed);
            }
            // Do not allocate or run an extra capture while a camera/light/medium is moving.
            return false;
        }
        if self.images.as_ref().is_none_or(|i| i.size != size) {
            self.images = Some(self.allocate(device, size));
        }
        if !self
            .images
            .as_ref()
            .unwrap()
            .recorded
            .load(Ordering::Relaxed)
        {
            queue.write_buffer(&self.epoch_uniform, 0, &self.epoch.to_ne_bytes());
        }
        true
    }

    fn allocate(&self, device: &Device, size: (u32, u32)) -> SegmentTextures {
        let diagnostics = std::env::var("GRAPHON_TRANSPORT_DIAGNOSTICS").as_deref() == Ok("1");
        let extra = if diagnostics {
            TextureUsages::COPY_SRC
        } else {
            TextureUsages::empty()
        };
        let image = |format, label| {
            device.create_texture(&TextureDescriptor {
                label: Some(label),
                size: Extent3d {
                    width: size.0,
                    height: size.1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format,
                usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::TEXTURE_BINDING | extra,
                view_formats: &[],
            })
        };
        let l = image(
            TextureFormat::Rgba32Float,
            "volume ray radiance and opacity",
        );
        let d = image(TextureFormat::Rg32Uint, "volume ray depth and epoch");
        let transport = l.create_view(&Default::default());
        let witness = d.create_view(&Default::default());
        let params = BindGroupEntry {
            binding: 0,
            resource: self.epoch_uniform.as_entire_binding(),
        };
        let record_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("volume segment record"),
            layout: &self.record_layout,
            entries: &[params.clone()],
        });
        let apply_group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("volume segment replay"),
            layout: &self.apply_layout,
            entries: &[
                params,
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::TextureView(&transport),
                },
                BindGroupEntry {
                    binding: 2,
                    resource: BindingResource::TextureView(&witness),
                },
            ],
        });
        SegmentTextures {
            transport,
            witness,
            record_group,
            apply_group,
            recorded: AtomicBool::new(false),
            size,
            diagnostic_textures: diagnostics.then_some((l, d)),
        }
    }
}

impl SegmentTextures {
    pub(super) fn readback(&self, label: &str) -> Option<(Texture, TextureFormat, (u32, u32))> {
        if !self.recorded.load(Ordering::Relaxed) {
            return None;
        }
        let (l, d) = self.diagnostic_textures.as_ref()?;
        let t = match label {
            "volume segment" => l,
            "volume witness" => d,
            _ => return None,
        };
        Some((t.clone(), t.format(), self.size))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn volume_segment_has_bounded_full_precision_footprint() {
        assert_eq!(footprint((1280, 720)), Some(22_118_400));
        assert_eq!(footprint((0, 720)), None);
        assert_eq!(footprint((3840, 2160)), None);
        assert_eq!(footprint((u32::MAX, u32::MAX)), None);
    }
    #[test]
    fn volume_segment_rejects_dynamic_shader_dependencies() {
        let ir = |body: &str| {
            naga::front::wgsl::parse_str(&format!(
                "@group(0) @binding(0) var<uniform> frame:vec4f;
            fn helper(x:f32)->f32 {{return x+frame.x;}} fn volume_graph(x:f32)->f32 {{{body}}}"
            ))
            .unwrap()
        };
        assert!(deterministic_medium(&ir("return exp(-max(x,0.0));")));
        for source in ["return x+frame.x;", "return dpdx(x);", "return helper(x);"] {
            assert!(!deterministic_medium(&ir(source)), "{source}");
        }
    }
    #[test]
    fn volume_segment_capture_replay_validate_with_real_graph_template() {
        let g = crate::shader_graph::ShaderGraph::new_volume("transport");
        let (template, _) =
            crate::shader_graph::template_for(crate::shader_graph::SgKind::Volume).unwrap();
        let source = crate::shader_graph::fragment_source(template, Some(&g)).unwrap();
        let ir =
            crate::shader_code::parse_and_validate(&format!("{source}\n{SEGMENT_SHADER}")).unwrap();
        assert!(deterministic_medium(&ir));
    }
}
