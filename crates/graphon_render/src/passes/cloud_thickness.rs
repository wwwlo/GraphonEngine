//! Optional R8 mask shared by cloud consumers; the neutral pipeline has no group 1.
use crate::atmosphere::{AuroraMode, CloudMode};
use crate::snapshot::{FogNoiseSnapshot, RenderSnapshot};
use wgpu::*;

type Key = (u64, u32, u32);

fn active(s: &RenderSnapshot) -> Option<&FogNoiseSnapshot> {
    let m = s.cloud_thickness_map.as_ref()?;
    let a = s.sky_source.atmosphere()?;
    if a.clouds.mode == CloudMode::Off
        || a.clouds.coverage <= 0.
        || a.clouds.density <= 0.
        || a.aurora.mode == AuroraMode::Volumetric
    {
        return None;
    }
    (m.key != 0
        && m.width > 0
        && m.height > 0
        && m.width <= 4096
        && m.height <= 4096
        && u64::from(m.width) * u64::from(m.height) == m.gray8.len() as u64)
        .then_some(m)
}

pub(crate) fn identity(s: &RenderSnapshot) -> Option<Key> {
    active(s).map(|m| (m.key, m.width, m.height))
}

pub(crate) struct GpuMap {
    key: Key,
    layout: BindGroupLayout,
    group: BindGroup,
}

impl GpuMap {
    pub fn prepare(slot: &mut Option<Self>, d: &Device, q: &Queue, s: &RenderSnapshot) {
        let Some(m) = active(s) else {
            *slot = None;
            return;
        };
        let key = (m.key, m.width, m.height);
        if slot.as_ref().is_some_and(|v| v.key == key) {
            return;
        }
        let tex = crate::resources::upload_r8_map(d, q, "cloud thickness (linear R8)", m);
        let view = tex.create_view(&Default::default());
        let sampler = d.create_sampler(&SamplerDescriptor {
            label: Some("cloud thickness repeat"),
            address_mode_u: AddressMode::Repeat,
            address_mode_v: AddressMode::Repeat,
            min_filter: FilterMode::Linear,
            mag_filter: FilterMode::Linear,
            ..Default::default()
        });
        let layout = layout(d, &[(0, sampled(TextureViewDimension::D2)), (1, FILTERING)]);
        let group = d.create_bind_group(&BindGroupDescriptor {
            label: Some("cloud thickness map"),
            layout: &layout,
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(&view),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: BindingResource::Sampler(&sampler),
                },
            ],
        });
        *slot = Some(Self { key, layout, group });
    }
}

const FILTERING: BindingType = BindingType::Sampler(SamplerBindingType::Filtering);
const UNIFORM: BindingType = BindingType::Buffer {
    ty: BufferBindingType::Uniform,
    has_dynamic_offset: false,
    min_binding_size: None,
};
fn sampled(view_dimension: TextureViewDimension) -> BindingType {
    BindingType::Texture {
        sample_type: TextureSampleType::Float { filterable: true },
        view_dimension,
        multisampled: false,
    }
}
fn output(format: TextureFormat) -> BindingType {
    BindingType::StorageTexture {
        access: StorageTextureAccess::WriteOnly,
        format,
        view_dimension: TextureViewDimension::D2,
    }
}
fn layout(d: &Device, bindings: &[(u32, BindingType)]) -> BindGroupLayout {
    let entries: Vec<_> = bindings
        .iter()
        .map(|&(binding, ty)| BindGroupLayoutEntry {
            binding,
            ty,
            count: None,
            visibility: ShaderStages::COMPUTE,
        })
        .collect();
    d.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("cloud compute inputs"),
        entries: &entries,
    })
}

#[derive(Clone, Copy)]
pub(super) enum Consumer {
    Panorama,
    Trace,
    Shadow,
}

impl Consumer {
    fn spec(self, d: &Device) -> (&'static str, &'static str, BindGroupLayout) {
        let image = sampled(TextureViewDimension::D2);
        let volume = sampled(TextureViewDimension::D3);
        let hdr = output(TextureFormat::Rgba16Float);
        let depth = BindingType::Texture {
            view_dimension: TextureViewDimension::D2,
            multisampled: false,
            sample_type: TextureSampleType::Depth,
        };
        match self {
            Self::Panorama => (
                "panorama",
                super::atmosphere::SOURCE,
                layout(
                    d,
                    &[
                        (0, UNIFORM),
                        (1, hdr),
                        (2, FILTERING),
                        (3, image),
                        (5, image),
                        (8, image),
                        (9, image),
                    ],
                ),
            ),
            Self::Trace => (
                "cs_cloud_trace",
                include_str!("../../../../shaders/cloud_trace.wgsl"),
                layout(
                    d,
                    &[
                        (0, UNIFORM),
                        (1, volume),
                        (2, image),
                        (3, FILTERING),
                        (4, FILTERING),
                        (5, image),
                        (6, image),
                        (7, depth),
                        (8, depth),
                        (9, hdr),
                        (10, output(TextureFormat::R32Float)),
                    ],
                ),
            ),
            Self::Shadow => (
                "cs_cloud_shadow",
                include_str!("../../../../shaders/cloud_shadow.wgsl"),
                layout(
                    d,
                    &[
                        (0, UNIFORM),
                        (1, volume),
                        (2, image),
                        (3, FILTERING),
                        (4, hdr),
                    ],
                ),
            ),
        }
    }
}

pub(crate) fn shader(source: &str, mapped: bool) -> String {
    let helper = if mapped {
        include_str!("../../../../shaders/cloud_thickness_map.wgsl")
    } else {
        include_str!("../../../../shaders/cloud_thickness_neutral.wgsl")
    };
    format!("{helper}\n{}", crate::resources::resolve_imports(source))
}

/// Both kernels share the explicit pass layout. Toggling a map never rebuilds
/// noise, LUTs, resolve history textures, capture targets or ordinary bind groups.
pub(super) struct Variant {
    entry: &'static str,
    source: &'static str,
    pass_layout: BindGroupLayout,
    mapped: Option<ComputePipeline>,
}
impl Variant {
    pub fn new(d: &Device, consumer: Consumer) -> (ComputePipeline, Self) {
        let (entry, source, pass_layout) = consumer.spec(d);
        let var = Self {
            entry,
            source,
            pass_layout,
            mapped: None,
        };
        (var.build(d, None), var)
    }
    fn build(&self, d: &Device, map: Option<&GpuMap>) -> ComputePipeline {
        let layouts = [Some(&self.pass_layout), map.map(|m| &m.layout)];
        let layout = d.create_pipeline_layout(&PipelineLayoutDescriptor {
            label: Some(self.entry),
            bind_group_layouts: &layouts[..1 + usize::from(map.is_some())],
            immediate_size: 0,
        });
        let module = d.create_shader_module(ShaderModuleDescriptor {
            label: Some(self.entry),
            source: ShaderSource::Wgsl(shader(self.source, map.is_some()).into()),
        });
        d.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some(self.entry),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(self.entry),
            compilation_options: Default::default(),
            cache: None,
        })
    }
    pub fn prepare(&mut self, d: &Device, map: Option<&GpuMap>) {
        if let Some(m) = map.filter(|_| self.mapped.is_none()) {
            self.mapped = Some(self.build(d, Some(m)));
        }
    }
    pub fn bind(
        &self,
        pass: &mut ComputePass<'_>,
        neutral: &ComputePipeline,
        map: Option<&GpuMap>,
    ) {
        if let Some(m) = map {
            pass.set_pipeline(self.mapped.as_ref().expect("thickness pipeline prepared"));
            pass.set_bind_group(1, &m.group, &[]);
        } else {
            pass.set_pipeline(neutral);
        }
    }
}
