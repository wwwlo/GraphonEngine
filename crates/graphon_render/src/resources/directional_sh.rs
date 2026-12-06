//! Directional SH GI GPU resources (stage 2). Lazy: the RGB path does not
//! allocate these textures or execute any of these passes.
use super::frame_init::{fullscreen_vertex_state, pipeline_layout};
use super::*;

pub const GI_SH_FORMAT: TextureFormat = TextureFormat::Rgba16Float;
pub const GI_SH_COEFFICIENTS: usize = 4;
pub const GI_SH_BYTES_PER_TEXEL: u64 = 8;
const SH_SET_COUNT: usize = 3;

// Keep RGB and SH GI independent of internal/SSAA resolution.
pub(crate) fn gi_buffer_size(full: (u32, u32)) -> (u32, u32) {
    (full.0.max(4) / 4, full.1.max(4) / 4)
}

/// The three sets never alias. Each set has four MRT attachments in APV
/// order: L00, Y, Z, X. RGB = signed E coefficients; see gi_sh_mrt.wgsl.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(usize)]
pub enum DirectionalShSet {
    Current = 0,
    History = 1,
    Filtered = 2,
}

impl DirectionalShSet {
    pub const ALL: [Self; SH_SET_COUNT] = [Self::Current, Self::History, Self::Filtered];

    fn labels(self) -> [&'static str; GI_SH_COEFFICIENTS] {
        match self {
            Self::Current => ["gi_sh_0", "gi_sh_y", "gi_sh_z", "gi_sh_x"],
            Self::History => [
                "gi_sh_history_0",
                "gi_sh_history_y",
                "gi_sh_history_z",
                "gi_sh_history_x",
            ],
            Self::Filtered => [
                "gi_sh_filtered_0",
                "gi_sh_filtered_y",
                "gi_sh_filtered_z",
                "gi_sh_filtered_x",
            ],
        }
    }
}

pub struct ShCoefficientTargets {
    textures: [Texture; GI_SH_COEFFICIENTS],
    views: [TextureView; GI_SH_COEFFICIENTS],
}

impl ShCoefficientTargets {
    fn new(device: &Device, size: (u32, u32), set: DirectionalShSet) -> Self {
        let pairs = set.labels().map(|label| {
            rt_texture(
                device,
                label,
                GI_SH_FORMAT,
                size,
                TextureUsages::COPY_SRC | TextureUsages::COPY_DST,
            )
        });
        Self {
            textures: pairs.each_ref().map(|(tex, _)| tex.clone()),
            views: pairs.map(|(_, view)| view),
        }
    }

    pub fn textures(&self) -> &[Texture; GI_SH_COEFFICIENTS] {
        &self.textures
    }

    pub fn views(&self) -> &[TextureView; GI_SH_COEFFICIENTS] {
        &self.views
    }

    /// The invalid-history clear has alpha = 0, not opaque black.
    pub fn attachments(
        &self,
        load: wgpu::LoadOp<wgpu::Color>,
    ) -> [Option<wgpu::RenderPassColorAttachment<'_>>; GI_SH_COEFFICIENTS] {
        self.views.each_ref().map(|view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                resolve_target: None,
                depth_slice: None,
                ops: wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                },
            })
        })
    }
}

/// Shared MRT factory for trace/temporal/filter passes. Entry point must
/// return GiShMrt; no blending (signed coefficients and alpha metadata).
pub fn create_directional_sh_pipeline(
    device: &Device,
    label: &str,
    module: &wgpu::ShaderModule,
    entry: &str,
    layouts: &[Option<&BindGroupLayout>],
) -> RenderPipeline {
    create_sh_pipeline(device, label, module, entry, layouts, None)
}

pub(super) fn create_sh_pipeline(
    device: &Device,
    label: &str,
    module: &wgpu::ShaderModule,
    entry: &str,
    layouts: &[Option<&BindGroupLayout>],
    compatibility_format: Option<TextureFormat>,
) -> RenderPipeline {
    let target = |format| {
        Some(ColorTargetState {
            format,
            blend: None,
            write_mask: ColorWrites::ALL,
        })
    };
    let mut targets = vec![target(GI_SH_FORMAT); GI_SH_COEFFICIENTS];
    if let Some(format) = compatibility_format {
        targets.push(target(format));
    }
    device.create_render_pipeline(&RenderPipelineDescriptor {
        label: Some(label),
        layout: Some(&pipeline_layout(device, layouts)),
        vertex: fullscreen_vertex_state(module),
        fragment: Some(FragmentState {
            module,
            entry_point: Some(entry),
            targets: &targets,
            compilation_options: Default::default(),
        }),
        primitive: PrimitiveState::default(),
        depth_stencil: None,
        multisample: MultisampleState::default(),
        multiview_mask: None,
        cache: None,
    })
}

pub struct DirectionalShResources {
    size: (u32, u32),
    sets: [ShCoefficientTargets; SH_SET_COUNT],
    copy_groups: [BindGroup; SH_SET_COUNT],
    copy_pipeline: RenderPipeline,
    trace_pipeline: Option<RenderPipeline>,
    temporal: Option<super::directional_sh_temporal::ShTemporal>,
    apply: Option<super::directional_sh_apply::ShApply>,
}

impl DirectionalShResources {
    pub fn new(device: &Device, full: (u32, u32)) -> Result<Self, &'static str> {
        Self::new_sized(device, gi_buffer_size(full))
    }

    pub(super) fn new_sized(device: &Device, size: (u32, u32)) -> Result<Self, &'static str> {
        let limits = device.limits();
        if limits.max_color_attachments < GI_SH_COEFFICIENTS as u32
            || u64::from(limits.max_color_attachment_bytes_per_sample)
                < GI_SH_COEFFICIENTS as u64 * GI_SH_BYTES_PER_TEXEL
        {
            return Err("Directional SH GI requires four RGBA16Float color attachments");
        }
        let sets = DirectionalShSet::ALL.map(|set| ShCoefficientTargets::new(device, size, set));
        let layout_entries: [_; GI_SH_COEFFICIENTS] =
            std::array::from_fn(|i| BindGroupLayoutEntry {
                binding: i as u32,
                visibility: ShaderStages::FRAGMENT,
                ty: BindingType::Texture {
                    sample_type: TextureSampleType::Float { filterable: false },
                    view_dimension: TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            });
        let layout = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("directional SH input"),
            entries: &layout_entries,
        });
        let copy_groups = sets.each_ref().map(|set| {
            let entries: [_; GI_SH_COEFFICIENTS] = std::array::from_fn(|i| BindGroupEntry {
                binding: i as u32,
                resource: BindingResource::TextureView(&set.views()[i]),
            });
            device.create_bind_group(&BindGroupDescriptor {
                label: Some("directional SH source"),
                layout: &layout,
                entries: &entries,
            })
        });
        let module = shader(
            device,
            "gi_sh_copy.wgsl",
            include_str!("../../../../shaders/gi_sh_copy.wgsl"),
        );
        let copy_pipeline = create_directional_sh_pipeline(
            device,
            "directional SH identity",
            &module,
            "fs_gi_sh_copy",
            &[Some(&layout)],
        );
        Ok(Self {
            size,
            sets,
            copy_groups,
            copy_pipeline,
            trace_pipeline: None,
            temporal: None,
            apply: None,
        })
    }

    /// Trace writes four SH attachments and the existing RGB compatibility
    /// target in one draw. No extra ray and no separate resolve pass.
    pub(crate) fn ensure_trace_pipeline(
        &mut self,
        device: &Device,
        frame_layout: &BindGroupLayout,
        trace_layout: &BindGroupLayout,
        native_layout: Option<&BindGroupLayout>,
    ) -> Result<(), &'static str> {
        if self.trace_pipeline.is_some() {
            return Ok(());
        }
        let limits = device.limits();
        // Both supported LightBuffer formats fit a conservative 8-byte
        // attachment budget (including WebGPU's render-target byte accounting).
        if limits.max_color_attachments < 5 || limits.max_color_attachment_bytes_per_sample < 40 {
            return Err("Directional SH trace requires five MRT attachments / 40 bytes per sample");
        }
        let module = shader(
            device,
            "gi_trace directional",
            include_str!("../../../../shaders/gi_trace.wgsl"),
        );
        self.trace_pipeline = Some(create_sh_pipeline(
            device,
            "gi trace directional",
            &module,
            "fs_gi_trace_directional",
            &crate::raytracing::hardware::trace_layouts(frame_layout, trace_layout, native_layout),
            Some(gbuffer_spec::GI_FORMAT),
        ));
        Ok(())
    }

    pub(super) fn ensure_temporal(
        &mut self,
        device: &Device,
        frame_layout: &BindGroupLayout,
        surface_views: [&TextureView; 4],
    ) -> Result<(), &'static str> {
        if self.temporal.is_none() {
            self.temporal = Some(super::directional_sh_temporal::ShTemporal::new(
                device,
                self,
                frame_layout,
                surface_views,
            )?);
        }
        Ok(())
    }

    pub(super) fn ensure_apply(
        &mut self,
        device: &Device,
        frame_layout: &BindGroupLayout,
        apply_layout: &BindGroupLayout,
        sao: &TextureView,
        depth: &TextureView,
        probes: [&Buffer; 2],
    ) -> Result<(), &'static str> {
        if self.apply.is_none() {
            let geometry = self
                .temporal
                .as_ref()
                .expect("SH temporal initialized")
                .geometry_history()
                .create_view(&Default::default());
            self.apply = Some(super::directional_sh_apply::ShApply::new(
                device,
                self,
                &geometry,
                sao,
                depth,
                frame_layout,
                apply_layout,
                probes,
            )?);
        }
        Ok(())
    }

    pub(super) fn rebind_probes(&mut self, device: &Device, probes: [&Buffer; 2]) {
        if let Some(apply) = self.apply.as_mut() {
            apply.rebind_probes(device, probes);
        }
    }

    pub(crate) fn apply(&self) -> Option<&super::directional_sh_apply::ShApply> {
        self.apply.as_ref()
    }

    pub(crate) fn temporal(&self) -> Option<&super::directional_sh_temporal::ShTemporal> {
        self.temporal.as_ref()
    }

    pub(crate) fn trace_pipeline(&self) -> Option<&RenderPipeline> {
        self.trace_pipeline.as_ref()
    }

    pub(crate) fn readback_source(
        &self,
        label: &str,
    ) -> Option<(Texture, TextureFormat, (u32, u32))> {
        if label == "gi_sh_geometry_history" {
            return self.temporal.as_ref().map(|t| {
                (
                    t.geometry_history().clone(),
                    super::directional_sh_temporal::GEOMETRY_FORMAT,
                    self.size,
                )
            });
        }
        for set in DirectionalShSet::ALL {
            if let Some(index) = set.labels().iter().position(|name| *name == label) {
                return Some((
                    self.set(set).textures()[index].clone(),
                    GI_SH_FORMAT,
                    self.size,
                ));
            }
        }
        None
    }

    pub fn size(&self) -> (u32, u32) {
        self.size
    }

    /// Logical texture payload, excluding driver alignment/metadata.
    pub fn texture_bytes(&self) -> u64 {
        u64::from(self.size.0)
            * u64::from(self.size.1)
            * GI_SH_BYTES_PER_TEXEL
            * GI_SH_COEFFICIENTS as u64
            * SH_SET_COUNT as u64
            + if self.temporal.is_some() {
                u64::from(self.size.0) * u64::from(self.size.1) * 32
            } else {
                0
            }
    }

    pub fn set(&self, set: DirectionalShSet) -> &ShCoefficientTargets {
        &self.sets[set as usize]
    }

    pub fn clear(&self, encoder: &mut wgpu::CommandEncoder, set: DirectionalShSet) {
        let attachments = self
            .set(set)
            .attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("directional SH clear"),
            color_attachments: &attachments,
            ..Default::default()
        });
    }

    /// Identity resolve with all four outputs in one draw. No feedback loop.
    /// The caller decides when history is valid and when to clear it.
    pub fn copy(
        &self,
        encoder: &mut wgpu::CommandEncoder,
        source: DirectionalShSet,
        destination: DirectionalShSet,
    ) -> Result<(), &'static str> {
        if source == destination {
            return Err("Directional SH source and destination must be distinct");
        }
        let attachments = self
            .set(destination)
            .attachments(wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("directional SH identity"),
            color_attachments: &attachments,
            ..Default::default()
        });
        pass.set_pipeline(&self.copy_pipeline);
        pass.set_bind_group(0, &self.copy_groups[source as usize], &[]);
        pass.draw(0..3, 0..1);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directional_sh_size_and_order() {
        assert_eq!(gi_buffer_size((1920, 1080)), (480, 270));
        assert_eq!(gi_buffer_size((131, 69)), (32, 17));
        assert_eq!(gi_buffer_size((0, 1)), (1, 1));
        assert_eq!(
            DirectionalShSet::Current.labels(),
            ["gi_sh_0", "gi_sh_y", "gi_sh_z", "gi_sh_x"]
        );
        let labels: std::collections::HashSet<_> = DirectionalShSet::ALL
            .into_iter()
            .flat_map(DirectionalShSet::labels)
            .collect();
        assert_eq!(labels.len(), GI_SH_COEFFICIENTS * SH_SET_COUNT);
    }

    #[test]
    fn directional_sh_mrt_wgsl_validates() {
        let resolved = resolve_imports(include_str!("../../../../shaders/gi_sh_copy.wgsl"));
        let module = naga::front::wgsl::parse_str(&resolved)
            .unwrap_or_else(|e| panic!("{}", e.emit_to_string(&resolved)));
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .expect("directional SH MRT shader must validate");
    }
}
