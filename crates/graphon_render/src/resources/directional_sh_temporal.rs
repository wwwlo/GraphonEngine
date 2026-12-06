//! Directional GI temporal resolve: current + previous -> scratch, then
//! copy to history. All reads and writes are on distinct textures.
use super::directional_sh::{create_sh_pipeline, DirectionalShResources, DirectionalShSet};
use super::*;

pub(super) const GEOMETRY_FORMAT: TextureFormat = TextureFormat::Rgba32Uint;

pub(crate) struct ShTemporal {
    pub(crate) params: Buffer,
    group: BindGroup,
    pipeline: RenderPipeline,
    geometry_current: Texture,
    geometry_current_view: TextureView,
    geometry_history: Texture,
    pub(crate) spatial: super::directional_sh_spatial::ShSpatial,
}

impl ShTemporal {
    pub(super) fn new(
        device: &Device,
        sh: &DirectionalShResources,
        frame_layout: &BindGroupLayout,
        surface_views: [&TextureView; 4],
    ) -> Result<Self, &'static str> {
        let limits = device.limits();
        if limits.max_color_attachments < 5
            || limits.max_color_attachment_bytes_per_sample < 48
            || limits.max_sampled_textures_per_shader_stage < 13
        {
            return Err(
                "Directional SH temporal requires 5 MRT, 48 bytes/sample, 13 sampled textures",
            );
        }
        let (geometry_current, geometry_current_view) = rt_texture(
            device,
            "gi_sh_geometry_current",
            GEOMETRY_FORMAT,
            sh.size(),
            TextureUsages::COPY_SRC,
        );
        let (geometry_history, geometry_history_view) = rt_texture(
            device,
            "gi_sh_geometry_history",
            GEOMETRY_FORMAT,
            sh.size(),
            TextureUsages::COPY_DST | TextureUsages::COPY_SRC,
        );
        let params = uniform_buffer(device, "directional SH temporal params", 16);
        let mut layout_entries: Vec<_> = (0..13)
            .map(|binding| BindGroupLayoutEntry {
                binding,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: match binding {
                        8 => TextureSampleType::Depth,
                        10 | 12 => TextureSampleType::Uint,
                        _ => TextureSampleType::Float { filterable: false },
                    },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            })
            .collect();
        layout_entries.push(BindGroupLayoutEntry {
            binding: 13,
            visibility: ShaderStages::FRAGMENT,
            ty: BindingType::Buffer {
                ty: BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: BufferSize::new(16),
            },
            count: None,
        });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("directional SH temporal inputs"),
            entries: &layout_entries,
        });
        let views = sh
            .set(DirectionalShSet::Current)
            .views()
            .iter()
            .chain(sh.set(DirectionalShSet::History).views())
            .chain(surface_views)
            .chain([&geometry_history_view]);
        let mut entries: Vec<_> = views
            .enumerate()
            .map(|(i, view)| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(view),
            })
            .collect();
        entries.push(BindGroupEntry {
            binding: 13,
            resource: params.as_entire_binding(),
        });
        let group = device.create_bind_group(&BindGroupDescriptor {
            label: Some("directional SH temporal group"),
            layout: &layout,
            entries: &entries,
        });
        let module = shader(
            device,
            "gi_sh_temporal.wgsl",
            include_str!("../../../../shaders/gi_sh_temporal.wgsl"),
        );
        let pipeline = create_sh_pipeline(
            device,
            "directional SH temporal",
            &module,
            "fs_gi_sh_temporal",
            &[Some(frame_layout), Some(&layout)],
            Some(GEOMETRY_FORMAT),
        );
        let spatial =
            super::directional_sh_spatial::ShSpatial::new(device, sh, &geometry_history_view);
        Ok(Self {
            params,
            group,
            pipeline,
            geometry_current,
            geometry_current_view,
            geometry_history,
            spatial,
        })
    }

    pub(crate) fn resolve(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        sh: &DirectionalShResources,
        frame_group: &BindGroup,
        stamp: Option<wgpu::RenderPassTimestampWrites<'_>>,
    ) {
        // Filtered is temporary scratch for this draw. Commit the unfiltered
        // result to History before spatial filtering overwrites Filtered.
        let [a, b, c, d] = sh
            .set(DirectionalShSet::Filtered)
            .attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let attachments = [
            a,
            b,
            c,
            d,
            Some(wgpu::RenderPassColorAttachment {
                view: &self.geometry_current_view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            }),
        ];
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("gi SH temporal"),
            color_attachments: &attachments,
            timestamp_writes: stamp,
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, frame_group, &[]);
        pass.set_bind_group(1, &self.group, &[]);
        pass.draw(0..3, 0..1);
    }

    pub(crate) fn commit_history(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        sh: &DirectionalShResources,
    ) {
        let (width, height) = sh.size();
        let extent = Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        };
        for (src, dst) in sh
            .set(DirectionalShSet::Filtered)
            .textures()
            .iter()
            .zip(sh.set(DirectionalShSet::History).textures())
            .chain([(&self.geometry_current, &self.geometry_history)])
        {
            encoder.copy_texture_to_texture(src.as_image_copy(), dst.as_image_copy(), extent);
        }
    }

    pub(super) fn geometry_history(&self) -> &Texture {
        &self.geometry_history
    }
}
