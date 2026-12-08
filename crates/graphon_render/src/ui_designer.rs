//! GPU-бейк канваса дизайнера `.gui` (нативная текстура egui, волна 4.13):
//! панельный [`graphon_ui::UiRuntime`] печатается в `Rgba8Unorm`-текстуру ТЕМ
//! ЖЕ `ui.wgsl`, что и игровой UI (премультиплай в fs, бленд
//! ONE/ONE_MINUS_SRC_ALPHA), — egui-wgpu требует `Rgba8Unorm` для
//! пользовательских текстур, а шейдер не делает гамма-математики: байты
//! премультиплай-gamma совпадают с тем, что рисовал CPU-растр
//! (`graphon_ui::rasterize`). Вид — scale+offset из панели
//! (out_px = design_px * zoom + offset, паритет rasterize).
//!
//! Текстура растёт амортизированно (удвоение) — пан/зум не дергают
//! аллокации; используемый кусок чистится `clear_texture` (load-clear
//! игнорирует сциссор и гнал бы очистку всей текстуры). Атлас панели —
//! ОТДЕЛЬНАЯ текстура от игрового `ui_atlas_tex`: у дизайнера свой
//! `UiRuntime` и своя раскладка слотов; дельты копятся сюда с тем же
//! инвариантом «дельта раньше использования слота» (white pixel — первая
//! дельта свежего атласа, поэтому смена документа безопасна).

use wgpu::{
    BindGroup, BindGroupLayout, Buffer, BufferSize, ColorTargetState, ColorWrites, Device,
    Extent3d, FilterMode, LoadOp, Operations, Queue, RenderPassDescriptor, RenderPipeline, StoreOp,
    Texture, TextureAspect, TextureFormat, TextureView,
};

/// Ёмкость VB/IB (паритет пасса игрового UI — дизайн-документы мелкие).
const VERT_CAP: usize = 65536;
const IDX_CAP: usize = 131072;
/// Стартовая и предельная ёмкость выходной текстуры, px. Размер запроса ≈
/// rect канваса (видимый кусок в зуме), не весь дизайн·зум — 8192 с запасом.
const START_SIDE: u32 = 1024;
const MAX_SIDE: u32 = 8192;

pub struct UiDesignerBaker {
    texture: Option<Texture>,
    view: Option<TextureView>,
    capacity: [u32; 2],
    atlas_tex: Texture,
    preview_scene: Texture,
    vb: Buffer,
    ib: Buffer,
    upload_belt: wgpu::util::StagingBelt,
    pipeline: RenderPipeline,
    bind_group: BindGroup,
}

impl UiDesignerBaker {
    pub fn new(device: &Device) -> Self {
        let atlas_tex = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui designer atlas"),
            size: Extent3d {
                width: crate::passes::ui::ATLAS_TEX_SIZE,
                height: crate::passes::ui::ATLAS_TEX_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let atlas_view = atlas_tex.create_view(&Default::default());
        // Neutral fallback when no actual 3D scene is available in designer.
        let preview_scene = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("ui designer glass preview"),
            size: Extent3d {
                width: 1,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        let preview_view = preview_scene.create_view(&Default::default());
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("ui designer atlas"),
            mag_filter: FilterMode::Linear,
            min_filter: FilterMode::Linear,
            ..Default::default()
        });
        let bgl: BindGroupLayout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("ui designer bake"),
                entries: &[
                    wgpu::BindGroupLayoutEntry {
                        binding: 0,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 1,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                        count: None,
                    },
                    wgpu::BindGroupLayoutEntry {
                        binding: 2,
                        visibility: wgpu::ShaderStages::FRAGMENT,
                        ty: wgpu::BindingType::Texture {
                            sample_type: wgpu::TextureSampleType::Float { filterable: true },
                            view_dimension: wgpu::TextureViewDimension::D2,
                            multisampled: false,
                        },
                        count: None,
                    },
                ],
            });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("ui designer bake"),
            layout: &bgl,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&atlas_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: wgpu::BindingResource::TextureView(&preview_view),
                },
            ],
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("ui.wgsl"),
            source: wgpu::ShaderSource::Wgsl(include_str!("../../../shaders/ui.wgsl").into()),
        });
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("ui designer bake"),
            bind_group_layouts: &[Some(&bgl)],
            ..Default::default()
        });
        // Тот же ui.wgsl, но таргет Rgba8Unorm: байты шейдера пишутся как
        // есть (без sRGB-энкода хранилища) — паритет CPU-растра, который
        // egui сэмплит через Rgba8Unorm-пользовательскую текстуру.
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("ui designer bake"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs_ui"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 56,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &[
                        wgpu::VertexAttribute {
                            offset: 0,
                            shader_location: 0,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 8,
                            shader_location: 1,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 16,
                            shader_location: 2,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                        // extra: (msdf-флаг, screen px_range) — волна 3 MSDF.
                        wgpu::VertexAttribute {
                            offset: 32,
                            shader_location: 3,
                            format: wgpu::VertexFormat::Float32x2,
                        },
                        wgpu::VertexAttribute {
                            offset: 40,
                            shader_location: 4,
                            format: wgpu::VertexFormat::Float32x4,
                        },
                    ],
                })],
            },
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs_ui"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                        alpha: wgpu::BlendComponent {
                            src_factor: wgpu::BlendFactor::One,
                            dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
                            operation: wgpu::BlendOperation::Add,
                        },
                    }),
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });
        let vb = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui designer vb"),
            size: (VERT_CAP * 56) as u64,
            usage: wgpu::BufferUsages::VERTEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let ib = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("ui designer ib"),
            size: (IDX_CAP * 4) as u64,
            usage: wgpu::BufferUsages::INDEX
                | wgpu::BufferUsages::COPY_DST
                | wgpu::BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        Self {
            texture: None,
            view: None,
            capacity: [0, 0],
            atlas_tex,
            preview_scene,
            vb,
            ib,
            upload_belt: wgpu::util::StagingBelt::new(
                device.clone(),
                crate::stage::UPLOAD_BELT_CHUNK_BYTES,
            ),
            pipeline,
            bind_group,
        }
    }

    /// Ёмкость выходной текстуры (для UV-вычисления панели).
    pub fn capacity(&self) -> [u32; 2] {
        self.capacity
    }

    /// Выходная текстура (readback в смоуках/тестах).
    pub fn texture(&self) -> Option<&Texture> {
        self.texture.as_ref()
    }

    /// GPU-атлас панели (readback в смоуках/тестах).
    pub fn texture_atlas(&self) -> &Texture {
        &self.atlas_tex
    }

    /// Напечатать кадр в выходную текстуру. `size` — используемый кусок
    /// (≤ ёмкости; текстура растёт удвоением), `view` — [zoom, off_x,
    /// off_y] (out_px = design_px * zoom + offset). Возвращает (view,
    /// recreated): recreated=true — текстура пересоздана (рост), биндинг
    /// в egui надо обновить. None — кадр не влез в ёмкость буферов или
    /// запрос больше предельной текстуры.
    pub fn bake(
        &mut self,
        device: &Device,
        queue: &Queue,
        frame: &graphon_ui::RenderFrame,
        size: [u32; 2],
        view: [f32; 4],
    ) -> Option<(&TextureView, bool)> {
        let (w, h) = (size[0], size[1]);
        if w == 0 || h == 0 {
            return None;
        }
        if frame.verts.len() > VERT_CAP || frame.indices.len() > IDX_CAP {
            log::warn!(
                "ui designer: кадр не влез ({} verts / {} idx)",
                frame.verts.len(),
                frame.indices.len()
            );
            return None;
        }
        if w > MAX_SIDE || h > MAX_SIDE {
            log::warn!("ui designer: запрос {w}x{h} больше предела {MAX_SIDE}");
            return None;
        }
        // Ёмкость: удвоение до покрытия запроса.
        let mut recreated = false;
        if self.texture.is_none() {
            self.capacity = [START_SIDE, START_SIDE];
        }
        while self.capacity[0] < w || self.capacity[1] < h {
            self.capacity[0] *= 2;
            self.capacity[1] *= 2;
            recreated = true;
        }
        if recreated || self.texture.is_none() {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("ui designer canvas"),
                size: Extent3d {
                    width: self.capacity[0],
                    height: self.capacity[1],
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: TextureFormat::Rgba8Unorm,
                usage: wgpu::TextureUsages::TEXTURE_BINDING
                    | wgpu::TextureUsages::RENDER_ATTACHMENT
                    | wgpu::TextureUsages::COPY_DST
                    | wgpu::TextureUsages::COPY_SRC,
                view_formats: &[],
            });
            self.view = Some(texture.create_view(&Default::default()));
            self.texture = Some(texture);
        }

        // Preview is an independent 1x1 neutral scene. Sampling the
        // destination canvas within its own render pass would be invalid.
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &self.preview_scene,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            &[96, 116, 140, 255],
            wgpu::TexelCopyBufferLayout {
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
        // Дельты атласа панели — в её же GPU-атлас (инвариант: дельта раньше
        // использования слота; white pixel первая у свежего атласа).
        for d in &frame.deltas {
            queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &self.atlas_tex,
                    mip_level: 0,
                    origin: wgpu::Origin3d {
                        x: d.rect[0],
                        y: d.rect[1],
                        z: 0,
                    },
                    aspect: TextureAspect::All,
                },
                &d.rgba,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(d.rect[2] * 4),
                    rows_per_image: Some(d.rect[3]),
                },
                Extent3d {
                    width: d.rect[2],
                    height: d.rect[3],
                    depth_or_array_layers: 1,
                },
            );
        }

        // px → (view) → NDC по ЁМКОСТИ текстуры (не по используемому
        // куску!): вьюпорт пасса — весь аттачмент, контент панель потом
        // сэмплит uv [0..used/cap] — при делении на used дизайн растянулся
        // бы на всю текстуру и сэмплился бы пустым углом (ловилось нулями).
        let (cw, ch) = (self.capacity[0] as f32, self.capacity[1] as f32);
        let (zoom, ox, oy) = (view[0], view[1], view[2]);
        // 14 f32 на вершину (stride 56: pos2/uv2/color4/extra2/effect4).
        let mut verts = vec![0.0f32; frame.verts.len() * 14];
        for (i, v) in frame.verts.iter().enumerate() {
            let o = i * 14;
            let x = v.pos[0] * zoom + ox;
            let y = v.pos[1] * zoom + oy;
            verts[o] = (x / cw) * 2.0 - 1.0;
            verts[o + 1] = 1.0 - (y / ch) * 2.0;
            verts[o + 2] = v.uv[0];
            verts[o + 3] = v.uv[1];
            verts[o + 4..o + 8].copy_from_slice(&v.color);
            verts[o + 8] = v.extra[0];
            verts[o + 9] = v.extra[1];
            verts[o + 10..o + 14].copy_from_slice(&v.effect);
            if v.extra[0] > 1.5 {
                // Screen-pixel radii scale with zoom.
                verts[o + 10] *= zoom;
                verts[o + 11] *= zoom;
                verts[o + 12] *= zoom;
                verts[o + 9] *= zoom;
            }
        }
        let bytes =
            unsafe { std::slice::from_raw_parts(verts.as_ptr().cast::<u8>(), verts.len() * 4) };
        let idx_bytes = unsafe {
            std::slice::from_raw_parts(frame.indices.as_ptr().cast::<u8>(), frame.indices.len() * 4)
        };
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("ui designer bake"),
        });
        if !bytes.is_empty() {
            let size = BufferSize::new(bytes.len() as u64).expect("непустой UI VB");
            self.upload_belt
                .write_buffer(&mut encoder, &self.vb, 0, size)
                .copy_from_slice(bytes);
        }
        if !idx_bytes.is_empty() {
            let size = BufferSize::new(idx_bytes.len() as u64).expect("непустой UI IB");
            self.upload_belt
                .write_buffer(&mut encoder, &self.ib, 0, size)
                .copy_from_slice(idx_bytes);
        }

        let view_out = self.view.as_ref().expect("создана с текстурой");
        {
            let mut pass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("ui designer bake"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: view_out,
                    resolve_target: None,
                    // Очистка всякой перезаписи: ранний кадр мог нарисовать
                    // кусок больше нынешнего, и его «фон» остался бы вне
                    // квадов. LoadOp чистит весь аттачмент (сциссор clear
                    // не уважает) — дёшево на типичной ёмкости 2048².
                    ops: Operations {
                        load: LoadOp::Clear(wgpu::Color::TRANSPARENT),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &self.bind_group, &[]);
            pass.set_vertex_buffer(0, self.vb.slice(..));
            pass.set_index_buffer(self.ib.slice(..), wgpu::IndexFormat::Uint32);
            for b in &frame.batches {
                // Scissor кадра — в design-пикселях; переводим в out,
                // паритет rasterize (round + зажим в таргет).
                let (sx, sy, sw, sh) = match b.scissor {
                    Some([sx, sy, sw, sh]) => {
                        let x0 = (sx as f32 * zoom + ox).round().clamp(0.0, w as f32) as u32;
                        let y0 = (sy as f32 * zoom + oy).round().clamp(0.0, h as f32) as u32;
                        let x1 = ((sx + sw) as f32 * zoom + ox).round().clamp(0.0, w as f32) as u32;
                        let y1 = ((sy + sh) as f32 * zoom + oy).round().clamp(0.0, h as f32) as u32;
                        (x0, y0, x1.saturating_sub(x0), y1.saturating_sub(y0))
                    }
                    None => (0, 0, w, h),
                };
                if sw == 0 || sh == 0 {
                    continue;
                }
                pass.set_scissor_rect(sx, sy, sw.min(w - sx), sh.min(h - sy));
                pass.draw_indexed(b.start..b.start + b.count, 0, 0..1);
            }
        }
        // Копии VB/IB и отрисовка находятся в одном CB. Закрыть belt нужно до
        // finish; обязательный submit ниже возвращает chunks через map-callback.
        self.upload_belt.finish_and_recall_on_submit(&encoder);
        queue.submit(Some(encoder.finish()));
        Some((self.view.as_ref().expect("создана с текстурой"), recreated))
    }
}
