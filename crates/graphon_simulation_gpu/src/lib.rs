//! Bounded, non-authoritative GPU batch work on the existing render owner.
//! Logical simulation never waits for GPU completion or depends on its result.
use graphon_simulation::SimulationTick;
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};

mod candidates;
pub use candidates::*;

pub const MIN_GPU_BATCH: usize = 1024;
pub const MAX_GPU_BATCH: usize = 1_000_000;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SpatialBandSample {
    pub tick: SimulationTick,
    pub counts: [u32; 4],
    pub gpu: bool,
}
pub struct SpatialBatch {
    pub tick: SimulationTick,
    pub eye: [f32; 3],
    pub distances: [f32; 3],
    pub positions: Vec<[f32; 3]>,
    pub reply: Sender<Result<SpatialBandSample, String>>,
}
impl SpatialBatch {
    pub fn cpu(&self) -> SpatialBandSample {
        let mut counts = [0u32; 4];
        let thresholds = self.distances.map(|d| d * d);
        for p in &self.positions {
            let d = (0..3).map(|i| (p[i] - self.eye[i]).powi(2)).sum::<f32>();
            let i = thresholds.iter().position(|t| d <= *t).unwrap_or(3);
            counts[i] += 1;
        }
        SpatialBandSample {
            tick: self.tick,
            counts,
            gpu: false,
        }
    }
}
const SHADER: &str = r#"
@group(0) @binding(0) var<storage, read> data:array<vec4<f32>>;
@group(0) @binding(1) var<storage, read_write> bins:array<atomic<u32>,4>;
@compute @workgroup_size(64)
fn classify(@builtin(global_invocation_id) id:vec3<u32>){
    let i=id.x+2u;
    if i>=arrayLength(&data){return;}
    let delta=data[i].xyz-data[0].xyz;
    let d=dot(delta,delta);
    var band=3u;
    if d<=data[1].z{band=2u;}
    if d<=data[1].y{band=1u;}
    if d<=data[1].x{band=0u;}
    atomicAdd(&bins[band],1u);
}
"#;
struct Pending {
    tick: SimulationTick,
    count: usize,
    reply: Sender<Result<SpatialBandSample, String>>,
    mapped: Receiver<Result<(), wgpu::BufferAsyncError>>,
}
pub struct SpatialGpuExecutor {
    pipeline: wgpu::ComputePipeline,
    input: Option<wgpu::Buffer>,
    capacity: u64,
    output: wgpu::Buffer,
    readback: wgpu::Buffer,
    bytes: Vec<u8>,
    pending: Option<Pending>,
}
impl SpatialGpuExecutor {
    pub fn new(device: &wgpu::Device) -> Self {
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Simulation spatial bands"),
            source: wgpu::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("Simulation spatial batch"),
            layout: None,
            module: &shader,
            entry_point: Some("classify"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |label, usage| {
            device.create_buffer(&wgpu::BufferDescriptor {
                label: Some(label),
                size: 16,
                usage,
                mapped_at_creation: false,
            })
        };
        Self {
            pipeline,
            input: None,
            capacity: 0,
            output: buffer(
                "Simulation bins",
                wgpu::BufferUsages::STORAGE
                    | wgpu::BufferUsages::COPY_SRC
                    | wgpu::BufferUsages::COPY_DST,
            ),
            readback: buffer(
                "Simulation bins readback",
                wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            ),
            bytes: Vec::new(),
            pending: None,
        }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn submit(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, job: SpatialBatch) {
        let count = job.positions.len();
        if self.busy()
            || count < MIN_GPU_BATCH
            || count > MAX_GPU_BATCH
            || count.div_ceil(64) > device.limits().max_compute_workgroups_per_dimension as usize
        {
            let _ = job.reply.send(Ok(job.cpu()));
            return;
        }
        let size = ((count + 2) * 16) as u64;
        if size > u64::from(device.limits().max_storage_buffer_binding_size)
            || size > device.limits().max_buffer_size
        {
            let _ = job.reply.send(Ok(job.cpu()));
            return;
        }
        if self.capacity < size {
            self.capacity = size
                .next_power_of_two()
                .min(device.limits().max_buffer_size);
            self.input = Some(device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("Simulation spatial input"),
                size: self.capacity,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            }));
        }
        self.bytes.clear();
        let mut put = |row: [f32; 4]| {
            for f in row {
                self.bytes.extend_from_slice(&f.to_le_bytes());
            }
        };
        put([job.eye[0], job.eye[1], job.eye[2], 0.]);
        put([
            job.distances[0].powi(2),
            job.distances[1].powi(2),
            job.distances[2].powi(2),
            0.,
        ]);
        for p in &job.positions {
            put([p[0], p[1], p[2], 0.]);
        }
        let input = self.input.as_ref().unwrap();
        queue.write_buffer(input, 0, &self.bytes);
        queue.write_buffer(&self.output, 0, &[0; 16]);
        let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("Simulation spatial batch"),
            layout: &self.pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::Buffer(wgpu::BufferBinding {
                        buffer: input,
                        offset: 0,
                        size: std::num::NonZeroU64::new(size),
                    }),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: self.output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
            label: Some("Simulation spatial batch"),
        });
        {
            let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
            pass.set_pipeline(&self.pipeline);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups((count as u32).div_ceil(64), 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.output, 0, &self.readback, 0, 16);
        queue.submit([encoder.finish()]);
        let (tx, mapped) = mpsc::channel();
        self.readback
            .slice(..)
            .map_async(wgpu::MapMode::Read, move |r| {
                let _ = tx.send(r);
            });
        self.pending = Some(Pending {
            tick: job.tick,
            count,
            reply: job.reply,
            mapped,
        });
    }
    /// Nonblocking. Called on the render thread; only that owner maps buffers.
    pub fn poll(&mut self) {
        let Some(p) = self.pending.as_ref() else {
            return;
        };
        let result = match p.mapped.try_recv() {
            Ok(Ok(())) => {
                let data = self
                    .readback
                    .slice(..)
                    .get_mapped_range()
                    .expect("completed map");
                let counts = std::array::from_fn(|i| {
                    u32::from_le_bytes(data[i * 4..i * 4 + 4].try_into().unwrap())
                });
                drop(data);
                self.readback.unmap();
                if counts.iter().map(|n| *n as u64).sum::<u64>() != p.count as u64 {
                    Err("invalid GPU band count".into())
                } else {
                    Ok(SpatialBandSample {
                        tick: p.tick,
                        counts,
                        gpu: true,
                    })
                }
            }
            Ok(Err(e)) => Err(format!("GPU map: {e}")),
            Err(TryRecvError::Disconnected) => Err("GPU map disconnected".into()),
            Err(TryRecvError::Empty) => return,
        };
        let p = self.pending.take().unwrap();
        let _ = p.reply.send(result);
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn spatial_reference_respects_boundaries() {
        let (reply, _) = mpsc::channel();
        let b = SpatialBatch {
            tick: SimulationTick::new(1),
            eye: [0.; 3],
            distances: [1., 2., 3.],
            positions: vec![[1., 0., 0.], [2., 0., 0.], [3., 0., 0.], [4., 0., 0.]],
            reply,
        };
        assert_eq!(b.cpu().counts, [1, 1, 1, 1]);
    }
}

#[cfg(test)]
mod gpu_smoke {
    use super::*;
    #[test]
    #[ignore = "requires a physical GPU; run explicitly"]
    fn spatial_gpu_matches_cpu_and_reuses_buffers() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("GPU adapter");
        let info = adapter.get_info();
        println!(
            "adapter: {} {:?} {:?}",
            info.name, info.device_type, info.backend
        );
        assert_ne!(
            info.device_type,
            wgpu::DeviceType::Cpu,
            "physical GPU required"
        );
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let mut executor = SpatialGpuExecutor::new(&device);
        for count in [4096, 100_000, 1024, 65_539] {
            let (reply, rx) = mpsc::channel();
            let positions = (0..count)
                .map(|i| [((i % 100) as f32) * 0.25, 0., 0.])
                .collect();
            let job = SpatialBatch {
                tick: SimulationTick::new(count as u64),
                eye: [0.; 3],
                distances: [5., 10., 20.],
                positions,
                reply,
            };
            let expected = job.cpu();
            executor.submit(&device, &queue, job);
            let start = std::time::Instant::now();
            let actual = loop {
                device.poll(wgpu::PollType::Poll).unwrap();
                executor.poll();
                match rx.try_recv() {
                    Ok(result) => break result.unwrap(),
                    Err(TryRecvError::Disconnected) => panic!("GPU disconnected"),
                    Err(TryRecvError::Empty) => {}
                }
                assert!(
                    start.elapsed() < std::time::Duration::from_secs(10),
                    "GPU timeout"
                );
                std::thread::sleep(std::time::Duration::from_millis(1));
            };
            assert!(actual.gpu);
            assert_eq!(actual.tick, expected.tick);
            assert_eq!(actual.counts, expected.counts);
            println!(
                "{count}: {:?}, readback {:?}",
                actual.counts,
                start.elapsed()
            );
        }
    }
}
