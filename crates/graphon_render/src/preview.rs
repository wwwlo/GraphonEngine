//! Оффскрин-превью меша для Content Browser (этап 9c): рендер одного меша
//! в цель 128² с орбит-камерой, выгрузка кадра в RGBA8.
//!
//! Владелец — [`crate::Renderer`] (рендер-поток): превью считывается
//! синхронно (map + poll), поэтому вызывается не чаще пары раз за кадр —
//! очередь запросов исчерпывается за несколько кадров и не рвёт темп.
//! Формат цели Rgba8UnormSrgb: байты readback — готовые sRGB-пиксели egui.

use glam::Vec3;
use wgpu::{
    Buffer, BufferDescriptor, BufferUsages, Color, ColorTargetState, ColorWrites, CompareFunction,
    DepthStencilState, Device, Extent3d, FragmentState, LoadOp, MultisampleState, Operations,
    Queue, RenderPassColorAttachment, RenderPassDepthStencilAttachment, RenderPassDescriptor,
    RenderPipeline, RenderPipelineDescriptor, ShaderSource, StoreOp, TexelCopyBufferInfo,
    TexelCopyTextureInfo, Texture, TextureAspect, TextureFormat, TextureUsages, TextureView,
    VertexState,
};

use crate::mesh::{vertex_layout, GpuMesh};

/// Сторона превью — согласована с тайлом сетки браузера (128² RGBA).
pub const PREVIEW_SIZE: u32 = 128;

/// Неблокирующий readback превью: staging-буфер copy_texture_to_buffer и
/// приёмник статуса map_async. Copy уходит в очередь сразу после рендера
/// превью, map_async — после submit; блокирующий poll(wait_indefinitely)
/// живому кадровому циклу не нужен — результат подбирает
/// [`Self::try_take`] на последующих кадрах (вызывающий предварительно
/// гоняет колбэки одним `device.poll(PollType::Poll)`). Ошибка map/маппинга
/// отдаётся как Err: вызывающий очищает слот, зависания нет.
pub struct PreviewReadback {
    buffer: Buffer,
    rx: std::sync::mpsc::Receiver<Result<(), wgpu::BufferAsyncError>>,
    row_bytes: usize,
    size: [u32; 2],
}

impl PreviewReadback {
    /// Копия квадратной текстуры в staging, submit и map_async (без ожидания).
    pub fn start(device: &Device, queue: &Queue, texture: &Texture, size: u32) -> Self {
        Self::start_rect(device, queue, texture, (size, size))
    }

    /// Прямоугольный вариант для фото: строка copy выравнивается на 256 Б,
    /// фактический шаг возвращает [`Self::row_bytes`].
    pub fn start_rect(device: &Device, queue: &Queue, texture: &Texture, size: (u32, u32)) -> Self {
        let row_bytes = ((size.0 as usize * 4) + 255) / 256 * 256;
        let buffer = device.create_buffer(&BufferDescriptor {
            label: Some("preview readback"),
            size: (row_bytes * size.1 as usize) as u64,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: TextureAspect::All,
            },
            TexelCopyBufferInfo {
                buffer: &buffer,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row_bytes as u32),
                    rows_per_image: None,
                },
            },
            Extent3d {
                width: size.0,
                height: size.1,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([encoder.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buffer
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |result| {
                let _ = tx.send(result);
            });
        Self {
            buffer,
            rx,
            row_bytes,
            size: [size.0, size.1],
        }
    }

    pub fn row_bytes(&self) -> usize {
        self.row_bytes
    }

    /// Размер готового кадра (RGBA8, `[w, h]`).
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// Неблокирующий подбор готового маппинга. `None` — ещё в полёте;
    /// `Some(Err)` — map/маппинг отказал (вызывающий очищает слот).
    /// Колбэки map_async поднимает `device.poll(PollType::Poll)` у
    /// вызывающего — на все in-flight слоты кадра хватает одного poll'а.
    pub fn try_take(&mut self) -> Option<Result<Vec<u8>, String>> {
        match self.rx.try_recv() {
            Ok(Ok(())) => Some(self.take_mapped()),
            Ok(Err(error)) => Some(Err(format!("превью: map: {error}"))),
            Err(std::sync::mpsc::TryRecvError::Empty) => None,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                Some(Err("превью: map-колбэк отключён".into()))
            }
        }
    }

    /// Блокирующий вариант для прежних синхронных callers (smoke/зонд):
    /// poll(wait_indefinitely) + ожидание колбэка.
    pub fn wait(mut self, device: &Device) -> Result<Vec<u8>, String> {
        device
            .poll(wgpu::PollType::wait_indefinitely())
            .map_err(|e| format!("превью: poll: {e}"))?;
        match self.rx.recv() {
            Ok(Ok(())) => self.take_mapped(),
            Ok(Err(error)) => Err(format!("превью: map: {error}")),
            Err(_) => Err("превью: map-колбэк отключён".into()),
        }
    }

    /// Копия замапленных байт и unmap; строки уже выровнены.
    fn take_mapped(&mut self) -> Result<Vec<u8>, String> {
        let data = self
            .buffer
            .slice(..)
            .get_mapped_range()
            .map_err(|e| format!("превью: view: {e}"))?;
        let bytes = data.to_vec();
        drop(data);
        self.buffer.unmap();
        let expected = self.row_bytes * self.size[1] as usize;
        if bytes.len() < expected {
            return Err(format!(
                "превью: readback {} Б вместо {expected}",
                bytes.len()
            ));
        }
        Ok(bytes)
    }
}

/// Пайплайн + цели превью. Создаётся лениво при первом запросе.
pub struct Preview {
    pipeline: RenderPipeline,
    uniform: Buffer,
    bind_group: wgpu::BindGroup,
    color: (Texture, TextureView),
    depth_view: TextureView,
}

impl Preview {
    pub fn new(device: &Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("preview"),
            source: ShaderSource::Wgsl(std::borrow::Cow::Borrowed(include_str!(
                "../../../shaders/preview.wgsl"
            ))),
        });
        let bgl = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("preview bgl"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::VERTEX,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: wgpu::BufferSize::new(64),
                },
                count: None,
            }],
        });
        let layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("preview layout"),
            bind_group_layouts: &[Some(&bgl)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&RenderPipelineDescriptor {
            label: Some("preview"),
            layout: Some(&layout),
            vertex: VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                // Движок оборачивает лейауты в Some (wgpu 30).
                buffers: &[Some(vertex_layout())],
                compilation_options: Default::default(),
            },
            fragment: Some(FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(ColorTargetState {
                    format: TextureFormat::Rgba8UnormSrgb,
                    blend: None,
                    write_mask: ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            // Без cull-режима: превью не зависит от winding файлов glTF.
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: Some(DepthStencilState {
                format: TextureFormat::Depth24Plus,
                depth_write_enabled: Some(true),
                depth_compare: Some(CompareFunction::Less),
                stencil: Default::default(),
                bias: Default::default(),
            }),
            multisample: MultisampleState::default(),
            multiview_mask: None,
            cache: None,
        });

        let uniform = device.create_buffer(&BufferDescriptor {
            label: Some("preview uniforms"),
            size: 64,
            usage: BufferUsages::UNIFORM | BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let bind_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("preview bind group"),
            layout: &bgl,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            }],
        });

        let color = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview color"),
            size: Extent3d {
                width: PREVIEW_SIZE,
                height: PREVIEW_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            // sRGB-цель: readback даёт гамма-кодированные байты для egui.
            format: TextureFormat::Rgba8UnormSrgb,
            usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let color_view = color.create_view(&Default::default());
        let depth = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("preview depth"),
            size: Extent3d {
                width: PREVIEW_SIZE,
                height: PREVIEW_SIZE,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TextureFormat::Depth24Plus,
            usage: TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        });
        let depth_view = depth.create_view(&Default::default());
        Self {
            pipeline,
            uniform,
            bind_group,
            color: (color, color_view),
            depth_view,
        }
    }

    /// Рендер меша и выгрузка кадра (RGBA8, PREVIEW_SIZE²). Блокирует
    /// вызывающий поток на readback — вызывать с ограничением на кадр.
    /// Живой рендер-поток использует [`Self::render_async`].
    pub fn render(
        &self,
        device: &Device,
        queue: &Queue,
        mesh: &GpuMesh,
        center: [f32; 3],
        radius: f32,
    ) -> Vec<u8> {
        self.render_async(device, queue, mesh, center, radius)
            .wait(device)
            .expect("readback превью")
    }

    /// Рендер меша в цель превью и запуск неблокирующего readback: copy
    /// уходит в очередь сразу после рендера, map_async — после submit;
    /// результат подбирается [`PreviewReadback::try_take`] следующими кадрами.
    pub fn render_async(
        &self,
        device: &Device,
        queue: &Queue,
        mesh: &GpuMesh,
        center: [f32; 3],
        radius: f32,
    ) -> PreviewReadback {
        self.render_orbit_async(
            device,
            queue,
            mesh,
            center,
            radius,
            40f32.to_radians(),
            28f32.to_radians(),
            2.6,
        )
    }

    /// Camera-controlled offscreen preview, used by the interactive asset
    /// inspector. Angles are in radians; distance is measured in mesh radii.
    /// Input clamps keep the camera away from poles and geometry, even when
    /// a serialized/UI request contains invalid values.
    pub fn render_orbit_async(
        &self,
        device: &Device,
        queue: &Queue,
        mesh: &GpuMesh,
        center: [f32; 3],
        radius: f32,
        yaw: f32,
        pitch: f32,
        distance: f32,
    ) -> PreviewReadback {
        let radius = radius.max(1e-3);
        let yaw = if yaw.is_finite() {
            yaw
        } else {
            40f32.to_radians()
        };
        let pitch = if pitch.is_finite() {
            pitch.clamp(-1.35, 1.35)
        } else {
            28f32.to_radians()
        };
        let distance = if distance.is_finite() {
            distance.clamp(1.7, 8.0)
        } else {
            2.6
        };
        let dist = radius * distance;
        let dir = Vec3::new(
            pitch.cos() * yaw.sin(),
            pitch.sin(),
            pitch.cos() * yaw.cos(),
        );
        let eye = Vec3::from(center) + dir * dist;
        let view = glam::camera::rh::view::look_at_mat4(eye, Vec3::from(center), Vec3::Y);
        let proj = glam::camera::rh::proj::directx::perspective(
            45f32.to_radians(),
            1.0,
            radius * 0.05,
            dist * 4.0,
        );
        let view_proj = proj * view;
        let bytes: Vec<u8> = view_proj
            .to_cols_array()
            .iter()
            .flat_map(|f| f.to_ne_bytes())
            .collect();
        queue.write_buffer(&self.uniform, 0, &bytes);

        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("mesh preview"),
        });
        {
            let mut rpass = encoder.begin_render_pass(&RenderPassDescriptor {
                label: Some("mesh preview"),
                color_attachments: &[Some(RenderPassColorAttachment {
                    view: &self.color.1,
                    resolve_target: None,
                    ops: Operations {
                        load: LoadOp::Clear(Color {
                            r: 0.13,
                            g: 0.14,
                            b: 0.16,
                            a: 1.0,
                        }),
                        store: StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                depth_stencil_attachment: Some(RenderPassDepthStencilAttachment {
                    view: &self.depth_view,
                    depth_ops: Some(Operations {
                        load: LoadOp::Clear(1.0),
                        store: StoreOp::Discard,
                    }),
                    stencil_ops: None,
                }),
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            rpass.set_pipeline(&self.pipeline);
            rpass.set_bind_group(0, &self.bind_group, &[]);
            rpass.set_vertex_buffer(0, mesh.vertex_buffer.slice(..));
            rpass.set_index_buffer(mesh.index_buffer.slice(..), wgpu::IndexFormat::Uint32);
            rpass.draw_indexed(0..mesh.index_count, 0, 0..1);
        }
        queue.submit([encoder.finish()]);

        // Readback неблокирующий: copy сразу после рендера превью,
        // map_async после submit, подбор — следующими кадрами.
        PreviewReadback::start(device, queue, &self.color.0, PREVIEW_SIZE)
    }
}

/// Actual RGBA readback, not a comparison of the camera matrices. Check that
/// queued preview requests cannot cross-contaminate their shared render target.
#[cfg(test)]
mod orbit_tests {
    use super::*;

    #[test]
    #[ignore = "requires a hardware Vulkan adapter"]
    fn content_browser_orbit_gpu_keeps_fixed_thumbnails_and_readback_order() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            backends: wgpu::Backends::VULKAN,
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("hardware Vulkan adapter");
        let info = adapter.get_info();
        assert_ne!(info.device_type, wgpu::DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();

        let preview = Preview::new(&device);
        let mesh = crate::mesh::cube().build(&device, "content browser orbit guard");
        let fixed = || preview.render_async(&device, &queue, &mesh, [0.0; 3], 1.0);
        let orbit = |yaw, pitch, distance| {
            preview.render_orbit_async(&device, &queue, &mesh, [0.0; 3], 1.0, yaw, pitch, distance)
        };
        let reference = fixed();
        let same = orbit(40f32.to_radians(), 28f32.to_radians(), 2.6);
        let rotated = orbit(1.7, -0.5, 3.8);
        let restored = fixed();
        let invalid = orbit(f32::NAN, f32::INFINITY, f32::NEG_INFINITY);
        let reference = reference.wait(&device).unwrap();
        assert_eq!(
            reference.len(),
            PREVIEW_SIZE as usize * PREVIEW_SIZE as usize * 4
        );
        assert!(
            reference.chunks_exact(4).any(|p| p != &reference[0..4]),
            "nonempty model"
        );
        assert_eq!(
            reference,
            same.wait(&device).unwrap(),
            "fixed camera default"
        );
        let rotated = rotated.wait(&device).unwrap();
        let changed = reference
            .chunks_exact(4)
            .zip(rotated.chunks_exact(4))
            .filter(|(a, b)| a != b)
            .count();
        assert!(
            changed > (PREVIEW_SIZE * PREVIEW_SIZE / 100) as usize,
            "camera had no effect"
        );
        assert_eq!(
            reference,
            restored.wait(&device).unwrap(),
            "previous orbit leaked"
        );
        assert_eq!(
            reference,
            invalid.wait(&device).unwrap(),
            "non-finite orbit fallback"
        );
        eprintln!(
            "{} {:?}: {changed}/{} changed pixels (fixed/default/restored identical)",
            info.name,
            info.backend,
            PREVIEW_SIZE * PREVIEW_SIZE
        );
    }
}
