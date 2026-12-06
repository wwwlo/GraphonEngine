//! One low-resolution cross-bilateral pass over the unfiltered SH history.
//! Uses the temporal geometry snapshot, so no full-resolution reads/targets.
use super::directional_sh::{
    create_directional_sh_pipeline, DirectionalShResources, DirectionalShSet, GI_SH_COEFFICIENTS,
};
use super::*;

/// Spatial filter for one SH allocation. Bindings are rebuilt with that
/// allocation; History is read-only and Filtered is always the destination.
pub struct ShSpatial {
    group: BindGroup,
    pipeline: RenderPipeline,
}

impl ShSpatial {
    pub fn new(device: &Device, sh: &DirectionalShResources, geometry: &TextureView) -> Self {
        let entries: [_; GI_SH_COEFFICIENTS + 1] = std::array::from_fn(|i| BindGroupLayoutEntry {
            binding: i as u32,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Texture {
                sample_type: if i == GI_SH_COEFFICIENTS {
                    TextureSampleType::Uint
                } else {
                    TextureSampleType::Float { filterable: false }
                },
                view_dimension: TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("directional SH spatial inputs"),
            entries: &entries,
        });
        let views = sh.set(DirectionalShSet::History).views();
        let entries: [_; GI_SH_COEFFICIENTS + 1] = std::array::from_fn(|i| BindGroupEntry {
            binding: i as u32,
            resource: BindingResource::TextureView(if i == GI_SH_COEFFICIENTS {
                geometry
            } else {
                &views[i]
            }),
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("directional SH spatial group"),
            layout: &layout,
            entries: &entries,
        });
        let module = shader(
            device,
            "gi_sh_spatial.wgsl",
            include_str!("../../../../shaders/gi_sh_spatial.wgsl"),
        );
        // common.wgsl supplies oct decoding and fullscreen vertex only;
        // the pass has no frame uniform dependency.
        let pipeline = create_directional_sh_pipeline(
            device,
            "directional SH spatial",
            &module,
            "fs_gi_sh_spatial",
            &[None, Some(&layout)],
        );
        Self { group, pipeline }
    }

    pub fn resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        sh: &DirectionalShResources,
        stamp: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        let attachments = sh
            .set(DirectionalShSet::Filtered)
            .attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gi SH spatial"),
            color_attachments: &attachments,
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(1, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }
}
