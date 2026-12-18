//! GPU global Fourier projection. Sampling, sparse swaps, rank redistribution and
//! STBN per-slice regularization remain the same CPU algorithm.
use super::analysis::Complex;
use wgpu::util::DeviceExt;

pub(super) struct Projection<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    pipe: wgpu::ComputePipeline,
    groups: Vec<(wgpu::BindGroup, u32)>,
    field: wgpu::Buffer,
    read: wgpu::Buffer,
    host: Vec<u8>,
    size: u64,
}
impl<'a> Projection<'a> {
    pub fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        side: usize,
        layers: usize,
        target: &[f64],
        sum: f64,
    ) -> Result<Self, String> {
        let count = side * side * layers;
        let size = (count * 8) as u64;
        if size > device.limits().max_storage_buffer_binding_size as u64
            || size > device.limits().max_buffer_size
        {
            return Err("GPU FFT exceeds storage binding limit; use CPU".into());
        }
        let field = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("noise FFT field"),
            size,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let read = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("noise FFT readback"),
            size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let amplitude: Vec<u8> = target
            .iter()
            .flat_map(|x| ((x / sum).sqrt() as f32).to_le_bytes())
            .collect();
        let amp = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("noise FFT normalized target amplitude"),
            contents: &amplitude,
            usage: wgpu::BufferUsages::STORAGE,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("blue-noise FFT"),
            source: wgpu::ShaderSource::Wgsl(include_str!("project.wgsl").into()),
        });
        let pipe = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("blue-noise spectral projection"),
            layout: None,
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let layout = pipe.get_bind_group_layout(0);
        let mut stages = vec![(0u32, 0u32), (1, 0)];
        if layers > 1 {
            stages.push((2, 0));
        }
        stages.push((3, 0));
        if layers > 1 {
            stages.push((2, 1));
        }
        stages.extend([(1, 1), (0, 1)]);
        let mut groups = Vec::new();
        for (axis, inv) in stages {
            let words = [side as u32, layers as u32, axis, inv];
            let data: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
            let u = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("noise FFT axis"),
                contents: &data,
                usage: wgpu::BufferUsages::UNIFORM,
            });
            let b = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("noise FFT stage"),
                layout: &layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: u.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: field.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 2,
                        resource: amp.as_entire_binding(),
                    },
                ],
            });
            let lines = match axis {
                2 => side * side,
                3 => count.div_ceil(64),
                _ => side * layers,
            };
            groups.push((b, lines as u32));
        }
        Ok(Self {
            device,
            queue,
            pipe,
            groups,
            field,
            read,
            host: vec![0; size as usize],
            size,
        })
    }
    pub fn apply(&mut self, values: &mut [Complex]) -> Result<(), String> {
        let mut norm = 0.0;
        for (v, b) in values.iter().zip(self.host.chunks_exact_mut(8)) {
            b[..4].copy_from_slice(&(v.re as f32).to_le_bytes());
            b[4..].copy_from_slice(&(v.im as f32).to_le_bytes());
            norm += v.norm2();
        }
        let scale = (values.len() as f64 * norm).sqrt(); // Parseval, common amplitude of the target
        self.queue.write_buffer(&self.field, 0, &self.host);
        let mut encoder = self.device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&self.pipe);
            for (b, lines) in &self.groups {
                pass.set_bind_group(0, b, &[]);
                pass.dispatch_workgroups((*lines).min(32768), lines.div_ceil(32768), 1);
            }
        }
        encoder.copy_buffer_to_buffer(&self.field, 0, &self.read, 0, self.size);
        let submitted = self.queue.submit([encoder.finish()]);
        let slice = self.read.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |r| {
            let _ = tx.send(r);
        });
        self.device
            .poll(wgpu::PollType::Wait {
                submission_index: Some(submitted),
                timeout: None,
            })
            .map_err(|e| format!("{e:?}"))?;
        rx.recv()
            .map_err(|e| e.to_string())?
            .map_err(|e| e.to_string())?;
        {
            let mapped = slice.get_mapped_range().map_err(|e| format!("{e:?}"))?;
            for (v, b) in values.iter_mut().zip(mapped.chunks_exact(8)) {
                v.re = f32::from_le_bytes(b[..4].try_into().unwrap()) as f64 * scale;
                v.im = f32::from_le_bytes(b[4..].try_into().unwrap()) as f64 * scale;
            }
        }
        self.read.unmap();
        Ok(())
    }
}
