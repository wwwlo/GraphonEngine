//! Автономное превью compute-графа (П.2): dispatch свободного compute-графа
//! в storage-цель 256², блит линейных значений в sRGB-цель и синхронный
//! readback RGBA — по образцу preview.rs (материал-шар SG7d), только вместо
//! render-пайплайна — compute-dispatch по entry_workgroup.
//!
//! Движковые ресурсы (frame/огни/G-*) в мини-кадре не живут — честный отказ
//! с именем ресурса; пользовательские текстуры берутся из библиотек снапшота
//! (хвост SG24e), chain_in резолвится как user-слот (белая заглушка),
//! chain_out — сама цель превью.

use wgpu::{
    BindGroup, BindGroupDescriptor, BindGroupEntry, BindGroupLayout, BindGroupLayoutDescriptor,
    BindGroupLayoutEntry, BindingResource, Buffer, BufferBinding, BufferDescriptor, BufferSize,
    BufferUsages, ColorTargetState, ColorWrites, ComputePassDescriptor, ComputePipelineDescriptor,
    Device, Extent3d, FragmentState, LoadOp, MultisampleState, Operations, PrimitiveState, Queue,
    RenderPassColorAttachment, RenderPassDescriptor, RenderPipeline, RenderPipelineDescriptor,
    ShaderSource, StoreOp, TexelCopyBufferInfo, TexelCopyTextureInfo, Texture, TextureAspect,
    TextureFormat, TextureUsages, TextureView, TextureViewDescriptor, VertexState,
};

use crate::resources::FrameResources;
use crate::sg_runtime::{ResolvedResource, SgResourceSource};
use crate::shader_graph::ShaderGraph;

/// Сторона превью compute-графа.
pub const COMPUTE_PREVIEW_SIZE: u32 = 256;

/// Блит линейных значений цели превью в sRGB: запись в Rgba8UnormSrgb
/// делает конверсию гаммы сама — readback даёт готовые байты egui.
const BLIT_WGSL: &str = r#"
struct VsOut { @builtin(position) pos: vec4f, @location(0) uv: vec2f };

@vertex
fn vs_main(@builtin(vertex_index) vi: u32) -> VsOut {
    // Полноэкранный треугольник: (−1,−1) (3,−1) (−1,3), uv в [0,1].
    let xy = vec2f(f32((vi << 1u) & 2u), f32(vi & 2u));
    let uv = xy;
    return VsOut(vec4f(xy * 2.0 - 1.0, 0.0, 1.0), uv);
}

@group(0) @binding(0) var chain: texture_2d<f32>;
@group(0) @binding(1) var linear_sampler: sampler;

@fragment
fn fs_main(v: VsOut) -> @location(0) vec4f {
    return textureSample(chain, linear_sampler, v.uv);
}
"#;

/// Кэшируемая часть превью: блит-пайплайн (формат целей фиксирован).
/// Текстуры создаются на вызов — запрос превью дедуплицируется по хэшу
/// графа и рендерится один раз.
pub struct ComputePreview {
    blit: RenderPipeline,
}

impl ComputePreview {
    pub fn new(device: &Device) -> Self {
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compute preview blit"),
            source: ShaderSource::Wgsl(std::borrow::Cow::Borrowed(BLIT_WGSL)),
        });
        let bgl = device.create_bind_group_layout(&BindGroupLayoutDescriptor {
            label: Some("compute preview blit bgl"),
            entries: &[
                BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compute preview blit layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let blit = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("compute preview blit"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &module,
                entry_point: Some("vs_main"),
                buffers: &[],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &module,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: PrimitiveState::default(),
            depth_stencil: None,
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        Self { blit }
    }

    /// Dispatch графа → sRGB-цель → readback (RGBA8, 256²). Блокирует
    /// вызывающий поток — как материал-шар, не чаще пары вызовов за кадр.
    pub fn render(
        &self,
        device: &Device,
        queue: &Queue,
        graph: &ShaderGraph,
        frame: &mut FrameResources,
        textures: &std::sync::Arc<crate::textures::TextureLibrary>,
        textures_data: &std::sync::Arc<crate::textures::TextureLibrary>,
    ) -> Result<Vec<u8>, String> {
        let resolved = resolve_preview_resources(graph)?;
        let src = crate::shader_graph_universal::free_source(graph, &[])?;
        if graph.entry_workgroup[0] == 0 {
            return Err("превью: граф не compute (entry_workgroup не задан)".into());
        }
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("compute preview"),
            source: ShaderSource::Wgsl(std::borrow::Cow::Owned(src)),
        });
        let group1 = bgl_group1(device, &resolved)?;
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("compute preview layout"),
            bind_group_layouts: &[None, Some(&group1)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: Some("compute preview"),
            layout: Some(&layout),
            module: &module,
            entry_point: Some(&graph.entry),
            compilation_options: Default::default(),
            cache: None,
        });

        // Цель записи (chain_out) — та же форма, что у стека сцены.
        let chain = storage_target(device);
        let chain_view = chain.create_view(&TextureViewDescriptor::default());
        // Пользовательские storage-цели (1b): та же сторона превью, формат
        // из decl; блит требует TEXTURE_BINDING.
        let user_storage: Vec<(String, Texture, TextureView, TextureFormat)> = resolved
            .iter()
            .filter(|r| r.source == SgResourceSource::UserStorageTexture)
            .map(|r| {
                let fmt = crate::sg_runtime::parse_storage_texture(&r.resource.ty)
                    .map(|(f, _)| f)
                    .unwrap_or(TextureFormat::Rgba8Unorm);
                let tex = device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(&format!("compute preview storage {}", r.resource.name)),
                    size: Extent3d {
                        width: COMPUTE_PREVIEW_SIZE,
                        height: COMPUTE_PREVIEW_SIZE,
                        depth_or_array_layers: 1,
                    },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: fmt,
                    usage: TextureUsages::STORAGE_BINDING | TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                let view = tex.create_view(&TextureViewDescriptor::default());
                (r.resource.name.clone(), tex, view, fmt)
            })
            .collect();
        // Что блитим: chain_out, без него — первая пользовательская цель
        // (по порядку таблицы); нет обеих — цепь (граф пишет только буферы).
        let has_chain = resolved
            .iter()
            .any(|r| r.source == SgResourceSource::SgChainOut);
        let blit_view: &TextureView = if has_chain {
            &chain_view
        } else if let Some((_, _, view, fmt)) = user_storage.first() {
            // Блит сэмплингом float-фильтруемую текстуру: нефильтруемый
            // формат (r32float/rgba32float/r32uint) — честный отказ,
            // валидация bind-группы блита кричала бы криптикой.
            if !matches!(fmt, TextureFormat::Rgba8Unorm | TextureFormat::Rgba16Float) {
                return Err(format!(
                    "превью: цель записи {fmt:?} не фильтруемая — блит превью её не выражает; \
                     запусти граф на сцене (стек compute-графов)"
                ));
            }
            view
        } else {
            &chain_view
        };
        let srgb = blit_target(device);
        let srgb_view = srgb.create_view(&TextureViewDescriptor::default());
        let bind = bind_group1(
            device,
            &group1,
            &resolved,
            &chain_view,
            &user_storage,
            frame,
            queue,
            textures,
            textures_data,
        );

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("compute preview"),
        });
        {
            let mut cpass = encoder.begin_compute_pass(&ComputePassDescriptor {
                label: Some("compute preview"),
                timestamp_writes: None,
            });
            cpass.set_pipeline(&pipeline);
            cpass.set_bind_group(1, &bind, &[]);
            let wg = graph.entry_workgroup;
            let groups = [
                (COMPUTE_PREVIEW_SIZE + wg[0] - 1) / wg[0],
                (COMPUTE_PREVIEW_SIZE + wg[1] - 1) / wg[1],
                (1 + wg[2] - 1) / wg[2],
            ];
            cpass.dispatch_workgroups(groups[0], groups[1], groups[2]);
        }
        {
            let mut rpass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("compute preview blit"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &srgb_view,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color::BLACK),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&self.blit);
            let blit_layout = self.blit.get_bind_group_layout(0);
            rpass.set_bind_group(
                0,
                &device.create_bind_group(&BindGroupDescriptor {
                    label: Some("compute preview blit group"),
                    layout: &blit_layout,
                    entries: &[
                        BindGroupEntry {
                            binding: 0,
                            resource: BindingResource::TextureView(blit_view),
                        },
                        BindGroupEntry {
                            binding: 1,
                            resource: BindingResource::Sampler(&frame.linear_sampler),
                        },
                    ],
                }),
                &[],
            );
            rpass.draw(0..3, 0..1);
        }
        queue.submit([encoder.finish()]);
        readback_srgb(device, queue, &srgb)
    }
}

/// Реестр превью: только то, что мини-кадр может подставить сам.
/// Движковый слот (frame/огни/G-*/сэмплеры теней) — честный отказ.
fn resolve_preview_resources(graph: &ShaderGraph) -> Result<Vec<ResolvedResource>, String> {
    let resolved = crate::sg_runtime::resolve_resources(&graph.resources)?;
    // Импортированные ресурсы группы 0 (frame/post из common.wgsl) шейдер
    // декларирует, но не обязан использовать: авто-лейаут (None на слот 0)
    // выводит слот только из реально использованных биндингов, поэтому
    // превью, как и до учёта #import в таблице, биндит лишь группу 1.
    // Реально использующие frame графы превью и раньше не собирались
    // (диспетч без bind group 0) — поведение сохранено.
    let resolved: Vec<_> = resolved
        .into_iter()
        .filter(|r| !(r.resource.imported && r.resource.group == 0))
        .collect();
    for r in &resolved {
        let supported = matches!(
            r.source,
            SgResourceSource::UserTexture
                | SgResourceSource::UserSampler
                | SgResourceSource::UserComparisonSampler
                | SgResourceSource::GraphOwned
                | SgResourceSource::SgChainOut
                // 1b: пользовательская storage-цель — превью создаёт 256² сам.
                | SgResourceSource::UserStorageTexture
        );
        if !supported {
            return Err(format!(
                "превью: ресурс «{}» — движковый, мини-кадр его не подставляет; \
                 запусти граф на сцене (стек compute-графов)",
                r.resource.name
            ));
        }
    }
    Ok(resolved)
}

/// BGL группы 1 (там живут все подставляемые слоты; группа 0 у свободного
/// compute-графа бывает только движковой — она отсечена отказом выше).
fn bgl_group1(device: &Device, resolved: &[ResolvedResource]) -> Result<BindGroupLayout, String> {
    let entries: Vec<BindGroupLayoutEntry> = resolved
        .iter()
        .filter(|r| r.resource.group == 1)
        .map(|r| crate::sg_runtime::entry_of(&r.resource, wgpu::ShaderStages::COMPUTE))
        .collect();
    if entries.len() != resolved.len() {
        return Err("превью: ресурс вне группы 1 — движковый слот группы 0".into());
    }
    Ok(device.create_bind_group_layout(&BindGroupLayoutDescriptor {
        label: Some("compute preview bgl"),
        entries: &entries,
    }))
}

/// Бинд-группа 1: пользовательские текстуры (назначение или заглушка),
/// линейный сэмплер, собственные буферы, цель записи.
fn bind_group1(
    device: &Device,
    layout: &BindGroupLayout,
    resolved: &[ResolvedResource],
    chain_view: &TextureView,
    user_storage: &[(String, Texture, TextureView, TextureFormat)],
    frame: &mut FrameResources,
    queue: &Queue,
    library: &std::sync::Arc<crate::textures::TextureLibrary>,
    data_library: &std::sync::Arc<crate::textures::TextureLibrary>,
) -> BindGroup {
    // Пользовательские текстуры (SG24e/П.3a): полная карта по именам
    // ресурсов — view назначения или заглушка нужной размерности.
    let user_views = frame.sg_user_views(device, queue, resolved, library, data_library);
    // Буферы создаются до entries: BindingResource заимствует их, а не
    // создаёт внутри замыкания (время жизни до create_bind_group).
    let owned: Vec<(String, Buffer)> = resolved
        .iter()
        .filter(|r| r.resource.group == 1 && r.source == SgResourceSource::GraphOwned)
        .map(|r| {
            (
                r.resource.name.clone(),
                owned_buffer(device, queue, &r.resource),
            )
        })
        .collect();
    let entries: Vec<BindGroupEntry> = resolved
        .iter()
        .filter(|r| r.resource.group == 1)
        .map(|r| {
            let resource = match r.source {
                SgResourceSource::SgChainOut => BindingResource::TextureView(chain_view),
                SgResourceSource::UserStorageTexture => {
                    let (_, _, view, _) = user_storage
                        .iter()
                        .find(|(n, ..)| *n == r.resource.name)
                        .expect("пользовательская storage-цель создана выше");
                    BindingResource::TextureView(view)
                }
                SgResourceSource::GraphOwned => {
                    let (_, buffer) = owned
                        .iter()
                        .find(|(n, _)| *n == r.resource.name)
                        .expect("собственный буфер создан выше");
                    BindingResource::Buffer(BufferBinding {
                        buffer,
                        offset: 0,
                        size: BufferSize::new(r.resource.min_size.max(4)),
                    })
                }
                SgResourceSource::UserTexture => BindingResource::TextureView(
                    user_views.get(&r.resource.name).expect("карта полная"),
                ),
                SgResourceSource::UserSampler => BindingResource::Sampler(&frame.linear_sampler),
                SgResourceSource::UserComparisonSampler => {
                    BindingResource::Sampler(&frame.comparison_sampler)
                }
                _ => unreachable!("движковые слоты отсечены resolve_preview_resources"),
            };
            BindGroupEntry {
                binding: r.resource.binding,
                resource,
            }
        })
        .collect();
    device.create_bind_group(&BindGroupDescriptor {
        label: Some("compute preview group"),
        layout,
        entries: &entries,
    })
}

/// Собственный буфер графа: значения (f32 LE), хвост — нули.
fn owned_buffer(
    device: &Device,
    queue: &Queue,
    resource: &crate::shader_graph::SgResource,
) -> Buffer {
    use crate::shader_graph::SgResourceClass;
    let size = resource.min_size.max(4);
    let mut bytes = vec![0u8; size as usize];
    for (i, v) in resource.values.iter().enumerate() {
        let o = i * 4;
        if o + 4 <= bytes.len() {
            bytes[o..o + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
    let usage = match resource.class {
        SgResourceClass::Uniform => BufferUsages::UNIFORM,
        _ => BufferUsages::STORAGE,
    } | BufferUsages::COPY_DST;
    let buffer = device.create_buffer(&BufferDescriptor {
        label: Some("compute preview owned"),
        size,
        usage,
        mapped_at_creation: false,
    });
    queue.write_buffer(&buffer, 0, &bytes);
    buffer
}

/// Storage-цель chain_out (запись графа).
fn storage_target(device: &Device) -> Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("compute preview chain"),
        size: Extent3d {
            width: COMPUTE_PREVIEW_SIZE,
            height: COMPUTE_PREVIEW_SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::STORAGE_BINDING
            | TextureUsages::TEXTURE_BINDING
            | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// sRGB-цель блита (гамма-конверсия на записи).
fn blit_target(device: &Device) -> Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some("compute preview srgb"),
        size: Extent3d {
            width: COMPUTE_PREVIEW_SIZE,
            height: COMPUTE_PREVIEW_SIZE,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: TextureFormat::Rgba8UnormSrgb,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    })
}

/// Синхронный readback sRGB-цели (как в preview.rs: map + poll).
fn readback_srgb(device: &Device, queue: &Queue, source: &Texture) -> Result<Vec<u8>, String> {
    let row = (COMPUTE_PREVIEW_SIZE * 4) as usize;
    let readback = device.create_buffer(&BufferDescriptor {
        label: Some("compute preview readback"),
        size: (row * COMPUTE_PREVIEW_SIZE as usize) as u64,
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        TexelCopyTextureInfo {
            texture: source,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: TextureAspect::All,
        },
        TexelCopyBufferInfo {
            buffer: &readback,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row as u32),
                rows_per_image: None,
            },
        },
        Extent3d {
            width: COMPUTE_PREVIEW_SIZE,
            height: COMPUTE_PREVIEW_SIZE,
            depth_or_array_layers: 1,
        },
    );
    queue.submit([encoder.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    readback
        .slice(..)
        .map_async(wgpu::MapMode::Read, move |result| {
            tx.send(result).expect("приёмник жив");
        });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("превью: poll: {e}"))?;
    rx.recv()
        .expect("map callback")
        .map_err(|e| format!("превью: map: {e}"))?;
    let data = readback.slice(..).get_mapped_range().expect("map failed");
    Ok(data.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::{SgResource, SgResourceClass};

    fn graph_with(resources: Vec<SgResource>) -> ShaderGraph {
        let mut g = ShaderGraph::code_shell(crate::shader_graph::SgKind::Free);
        g.entry = "cs_main".into();
        g.entry_workgroup = [8, 8, 1];
        g.resources = resources;
        g
    }

    fn res(name: &str, class: SgResourceClass, ty: &str) -> SgResource {
        SgResource {
            name: name.into(),
            class,
            ty: ty.into(),
            group: 1,
            binding: 0,
            min_size: 0,
            values: Vec::new(),
            texture: String::new(),
            imported: false,
        }
    }

    /// Превью подставляет только user-слоты/собственные буферы/chain_out;
    /// движковый ресурс — отказ с именем, а не молчаливая заглушка.
    #[test]
    fn engine_resources_are_refused_by_name() {
        let user = graph_with(vec![res(
            "noise",
            SgResourceClass::SampledTexture,
            "texture_2d<f32>",
        )]);
        assert!(resolve_preview_resources(&user).is_ok());

        let owned = graph_with(vec![res("params", SgResourceClass::Uniform, "Params")]);
        assert!(resolve_preview_resources(&owned).is_ok());

        // 1b: пользовательская storage-цель — превью создаёт её сам.
        let target = graph_with(vec![res(
            "my_target",
            SgResourceClass::StorageTexture,
            "texture_storage_2d<rgba8unorm, write>",
        )]);
        let resolved = resolve_preview_resources(&target).expect("storage — user-цель превью");
        assert_eq!(resolved[0].source, SgResourceSource::UserStorageTexture);

        let engine = graph_with(vec![res(
            "g_depth",
            SgResourceClass::DepthTexture,
            "texture_depth_2d",
        )]);
        let err = resolve_preview_resources(&engine).unwrap_err();
        assert!(err.contains("g_depth"), "{err}");
        assert!(err.contains("движковый"), "{err}");
    }
}
