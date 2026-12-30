//! Combined decal domain pipeline. One invalid asset falls back to the fixed
//! path without removing other decal graphs from the frame.
use super::*;

pub(crate) fn create_pipeline(
    device: &Device,
    bgl_frame: &BindGroupLayout,
    bgl_decal: &BindGroupLayout,
    decal_shader: &wgpu::ShaderModule,
    normals_mode: gbuffer_spec::NormalsMode,
) -> RenderPipeline {
    use super::frame_init::pipeline_layout;
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some("decals"),
        layout: Some(&pipeline_layout(
            device,
            &[Some(bgl_frame), Some(bgl_decal)],
        )),
        vertex: VertexState {
            module: decal_shader,
            entry_point: Some("vs_decal"),
            buffers: &[],
            compilation_options: Default::default(),
        },
        fragment: Some(FragmentState {
            module: decal_shader,
            entry_point: Some("fs_decal"),
            targets: &[
                // OIT is not running yet. Its independently cleared RGBA16F
                // accumulation attachment holds the per-channel decal coefficients.
                Some(ColorTargetState {
                    format: TextureFormat::Rgba16Float,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: gbuffer_spec::gbuffer_formats(normals_mode)[0],
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                // gbuffer1: нормали + roughness — кодировка по режиму
                // normals_mode (в RG16/RGB10A2 rough живёт в g0.a).
                Some(ColorTargetState {
                    format: gbuffer_spec::gbuffer_formats(normals_mode)[1],
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                // gbuffer2: металличность (R) — флагом; остальное из копии.
                Some(ColorTargetState {
                    format: gbuffer_spec::gbuffer_formats(normals_mode)[2],
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                Some(ColorTargetState {
                    format: gbuffer_spec::VELOCITY_FORMAT,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
                // Material Mask: исходные биты сохраняются, добавляется бит декали.
                Some(ColorTargetState {
                    format: TextureFormat::R32Uint,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                }),
            ],
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

impl FrameResources {
    pub(crate) fn ensure_decal_graph_pipeline(
        &mut self,
        device: &Device,
        snapshot: &crate::snapshot::RenderSnapshot,
    ) {
        use crate::shader_graph::{decal_graph_function, decal_shader_source, validate_wgsl};
        let pages = crate::passes::decals::frame_graphs(snapshot);
        let graphs = crate::passes::decals::frame_variants(&pages);
        let key: Vec<_> = graphs.iter().map(|g| (g.uid, g.identity_hash)).collect();
        if key == self.decal_graph_key {
            return;
        }
        self.decal_graph_key = key;
        self.decal_graph_pipeline = None;
        if graphs.is_empty() {
            return;
        }
        let base = include_str!("../../../../shaders/decal.wgsl");
        let fns = crate::snapshot::FrameFnSource(&snapshot.fn_graphs);
        let mut functions = Vec::new();
        for (i, graph) in graphs.iter().enumerate() {
            let id = (i + 1) as u32;
            match decal_graph_function(&graph.graph, &graph.statics, &fns, id, false)
                .map_err(|e| e.to_string())
                .and_then(|source| {
                    validate_wgsl(&decal_shader_source(base, &[(id, source.clone())]))?;
                    Ok(source)
                }) {
                Ok(source) => functions.push((id, source)),
                Err(e) => log::warn!("Decal graph {}: {e}", graph.uid),
            }
        }
        if functions.is_empty() {
            return;
        }
        let source = decal_shader_source(base, &functions);
        if let Err(e) = validate_wgsl(&source) {
            log::warn!("Combined Decal graphs: {e}");
            return;
        }
        let guard = device.push_error_scope(wgpu::ErrorFilter::Validation);
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("combined decal graphs"),
            source: ShaderSource::Wgsl(resolve_imports(&source).into()),
        });
        let pipeline = create_pipeline(
            device,
            &self.bgl_frame,
            &self.bgl_decal,
            &module,
            self.normals_mode,
        );
        if let Some(e) = captured_validation_error(device, guard) {
            log::warn!("Combined Decal pipeline: {e}");
        } else {
            self.decal_graph_pipeline = Some(pipeline);
        }
    }
}
