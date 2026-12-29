//! GPU global Fourier projection and batched, per-slice STBN spatial regularization.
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
    side: usize,
    module: wgpu::ShaderModule,
    spatial: Option<Spatial>,
}

struct Spatial {
    field: wgpu::Buffer,
    scale: wgpu::Buffer,
    bytes: u64,
    stages: Vec<(wgpu::ComputePipeline, wgpu::BindGroup, u32)>,
}

/// Includes the full field upload as transient staging, but not opaque
/// driver allocations or memory already consumed by the running editor.
const MAX_JOB_PAYLOAD_BYTES: u64 = 1024 * 1024 * 1024;

#[derive(Debug)]
struct Footprint {
    field: u64,
    readback: u64,
    peak: u64,
}

fn footprint(
    side: usize,
    layers: usize,
    spatial_frames: Option<usize>,
) -> Result<Footprint, String> {
    if !side.is_power_of_two()
        || !(16..=512).contains(&side)
        || !layers.is_power_of_two()
        || layers > 128
        || spatial_frames
            .is_some_and(|count| !count.is_power_of_two() || count < 2 || count > layers)
    {
        return Err("Unsupported GPU FFT dimensions; use CPU".into());
    }
    let frames = spatial_frames.unwrap_or(layers) as u64;
    let plane = (side * side) as u64;
    let field = plane * layers as u64 * 8;
    let readback = plane * frames * 8;
    let spatial = if spatial_frames.is_some() {
        readback + plane * 4 + frames * 4 + 4 + 7 * 16
    } else {
        0
    };
    // Two complex fields (storage + transient upload), scalar target and
    // readback. 5 stages in 2D; 7 stages with a temporal axis.
    let peak =
        2 * field + field / 2 + readback + spatial + if layers > 1 { 7 * 16 } else { 5 * 16 };
    Ok(Footprint {
        field,
        readback,
        peak,
    })
}

pub(super) fn check_limits(
    limits: &wgpu::Limits,
    side: usize,
    layers: usize,
    frames: Option<usize>,
) -> Result<(), String> {
    let m = footprint(side, layers, frames)?;
    let spatial = frames.is_some();
    let max_groups = (side * side * layers)
        .div_ceil(64)
        .max(if layers > 1 { side * side } else { side })
        .max(side * layers);
    if m.peak > MAX_JOB_PAYLOAD_BYTES
        || m.field > limits.max_buffer_size
        || m.field > u64::from(limits.max_storage_buffer_binding_size)
        || limits.max_storage_buffers_per_shader_stage < if spatial { 3 } else { 2 }
        || limits.max_uniform_buffers_per_shader_stage < if spatial { 2 } else { 1 }
        || limits.max_bindings_per_bind_group < if spatial { 6 } else { 3 }
        || limits.max_compute_workgroup_storage_size < 4096
        || limits.max_compute_workgroup_size_x < 64
        || limits.max_compute_invocations_per_workgroup < 64
        || (limits.max_compute_workgroups_per_dimension as usize) < max_groups.min(32768)
    {
        return Err(format!("GPU FFT exceeds resource limits (largest binding {} bytes, peak payload {} bytes); use CPU", m.field, m.peak));
    }
    Ok(())
}

impl<'a> Projection<'a> {
    #[cfg(test)]
    pub fn new(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        side: usize,
        layers: usize,
        target: &[f64],
        sum: f64,
    ) -> Result<Self, String> {
        Self::new_regularized(device, queue, side, layers, target, sum, None)
    }

    pub fn new_regularized(
        device: &'a wgpu::Device,
        queue: &'a wgpu::Queue,
        side: usize,
        layers: usize,
        target: &[f64],
        sum: f64,
        spatial: Option<(usize, &[f64], f64)>,
    ) -> Result<Self, String> {
        let frames = spatial.map(|s| s.0);
        check_limits(&device.limits(), side, layers, frames)?;
        let footprint = footprint(side, layers, frames)?;
        let count = side * side * layers;
        let size = footprint.field;
        if target.len() != count || spatial.is_some_and(|(_, t, _)| t.len() != side * side) {
            return Err("GPU FFT target extent mismatch".into());
        }
        let oom = device.push_error_scope(wgpu::ErrorFilter::OutOfMemory);
        let invalid = device.push_error_scope(wgpu::ErrorFilter::Validation);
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
            size: footprint.readback,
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
        let mut plan = Self {
            device,
            queue,
            pipe,
            groups,
            field,
            read,
            host: vec![0; size as usize],
            size,
            side,
            module,
            spatial: None,
        };
        if let Some((frames, target, sum)) = spatial {
            plan.enable_spatial(frames, target, sum);
        }
        let errors = [
            pollster::block_on(invalid.pop()),
            pollster::block_on(oom.pop()),
        ];
        if let Some(e) = errors.into_iter().flatten().next() {
            return Err(format!("GPU FFT setup failed: {e}; use CPU"));
        }
        Ok(plan)
    }
    /// A second in-place FFT workspace on the same queue. Only the real frames
    /// take part in the spatial pass, never the reflected temporal extension.
    fn enable_spatial(&mut self, frames: usize, target: &[f64], sum: f64) {
        let plane = self.side * self.side;
        let bytes = (plane * frames * 8) as u64;
        debug_assert!(bytes <= self.size && frames > 1 && target.len() == plane);
        let field = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("STBN batched spatial field"),
            size: bytes,
            usage: wgpu::BufferUsages::STORAGE
                | wgpu::BufferUsages::COPY_SRC
                | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let energy = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("STBN per-slice energy"),
            size: (frames * 4) as u64,
            usage: wgpu::BufferUsages::STORAGE,
            mapped_at_creation: false,
        });
        let scale = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("STBN global normalization"),
            size: 4,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let amplitude: Vec<u8> = target
            .iter()
            .flat_map(|x| ((x / sum).sqrt() as f32).to_le_bytes())
            .collect();
        let amp = self
            .device
            .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                label: Some("STBN spatial target amplitude"),
                contents: &amplitude,
                usage: wgpu::BufferUsages::STORAGE,
            });
        let make_pipe = |name| {
            self.device
                .create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                    label: Some(name),
                    layout: None,
                    module: &self.module,
                    entry_point: Some(name),
                    compilation_options: Default::default(),
                    cache: None,
                })
        };
        let fft_lines = (self.side * frames) as u32;
        let pixel_groups = (plane * frames).div_ceil(64) as u32;
        let mut stages = Vec::new();
        // Resources are explicit per entry point; no read/write alias between
        // the independent global and spatial fields even in the final blend.
        for (pipe, axis, inverse, groups, slots) in [
            (self.pipe.clone(), 0u32, 0u32, fft_lines, &[0u32, 1, 2][..]),
            (self.pipe.clone(), 1, 0, fft_lines, &[0, 1, 2]),
            (make_pipe("spatial_energy"), 0, 0, frames as u32, &[0, 1, 3]),
            (
                make_pipe("spatial_project"),
                0,
                0,
                pixel_groups,
                &[0, 1, 2, 3, 5],
            ),
            (self.pipe.clone(), 1, 1, fft_lines, &[0, 1, 2]),
            (self.pipe.clone(), 0, 1, fft_lines, &[0, 1, 2]),
            (make_pipe("spatial_blend"), 0, 0, pixel_groups, &[0, 1, 4]),
        ] {
            let words = [self.side as u32, frames as u32, axis, inverse];
            let data: Vec<_> = words.into_iter().flat_map(u32::to_le_bytes).collect();
            let params = self
                .device
                .create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some("STBN spatial stage parameters"),
                    contents: &data,
                    usage: wgpu::BufferUsages::UNIFORM,
                });
            let buffers = [&params, &field, &amp, &energy, &self.field, &scale];
            let entries: Vec<_> = slots
                .iter()
                .map(|&binding| wgpu::BindGroupEntry {
                    binding,
                    resource: buffers[binding as usize].as_entire_binding(),
                })
                .collect();
            let group = self.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("STBN spatial stage"),
                layout: &pipe.get_bind_group_layout(0),
                entries: &entries,
            });
            stages.push((pipe, group, groups));
        }
        self.spatial = Some(Spatial {
            field,
            scale,
            bytes,
            stages,
        });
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
        let bytes = if let Some(spatial) = &self.spatial {
            self.queue
                .write_buffer(&spatial.scale, 0, &(scale as f32).to_le_bytes());
            encoder.copy_buffer_to_buffer(&self.field, 0, &spatial.field, 0, spatial.bytes);
            {
                let mut pass = encoder.begin_compute_pass(&Default::default());
                for (pipe, group, lines) in &spatial.stages {
                    pass.set_pipeline(pipe);
                    pass.set_bind_group(0, group, &[]);
                    pass.dispatch_workgroups((*lines).min(32768), lines.div_ceil(32768), 1);
                }
            }
            encoder.copy_buffer_to_buffer(&spatial.field, 0, &self.read, 0, spatial.bytes);
            spatial.bytes
        } else {
            encoder.copy_buffer_to_buffer(&self.field, 0, &self.read, 0, self.size);
            self.size
        };
        let submitted = self.queue.submit([encoder.finish()]);
        let slice = self.read.slice(..bytes);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blue_noise::{acceptance, spectral, Rng};

    #[test]
    fn stbn_peak_payload_and_binding_limits_are_checked_before_allocation() {
        const MIB: u64 = 1024 * 1024;
        let looping = footprint(512, 64, Some(64)).unwrap();
        let reflected = footprint(512, 128, Some(64)).unwrap();
        assert_eq!((looping.field, looping.readback), (128 * MIB, 128 * MIB));
        assert_eq!(
            (reflected.field, reflected.readback),
            (256 * MIB, 128 * MIB)
        );
        assert_eq!(looping.peak, 577 * MIB + 484);
        assert_eq!(reflected.peak, 897 * MIB + 484);
        assert!(reflected.peak <= MAX_JOB_PAYLOAD_BYTES);
        let mut limits = wgpu::Limits::default();
        limits.max_buffer_size = 512 * MIB;
        limits.max_storage_buffer_binding_size = 128 * MIB;
        assert!(check_limits(&limits, 512, 64, Some(64)).is_ok());
        assert!(check_limits(&limits, 512, 128, Some(64))
            .unwrap_err()
            .contains("use CPU"));
        limits.max_storage_buffer_binding_size = 256 * MIB;
        assert!(check_limits(&limits, 512, 128, Some(64)).is_ok());
    }

    #[test]
    fn preflight_skips_cpu_rank_and_zero_iteration_recipes_but_checks_nonlooping_stbn() {
        use crate::blue_noise::{Algorithm, Parameters};
        let limits = wgpu::Limits {
            max_storage_buffer_binding_size: 128 << 20,
            ..Default::default()
        };
        let mut p = Parameters {
            size: 512,
            layers: 64,
            temporal_tileable: false,
            algorithm: Algorithm::Spatiotemporal,
            ..Default::default()
        };
        p.spectrum.optimization_iterations = 256;
        assert!(spectral::check_gpu_recipe(&p, &limits)
            .unwrap_err()
            .contains("use CPU"));
        p.temporal_tileable = true;
        assert!(spectral::check_gpu_recipe(&p, &limits).is_ok());
        p.temporal_tileable = false;
        p.spectrum.optimization_iterations = 0;
        assert!(spectral::check_gpu_recipe(&p, &limits).is_ok());
        p.spectrum.optimization_iterations = 256;
        for algorithm in [
            Algorithm::White,
            Algorithm::InterleavedGradient,
            Algorithm::Classic,
            Algorithm::VoidAndCluster,
        ] {
            p.algorithm = algorithm;
            assert!(spectral::check_gpu_recipe(&p, &limits).is_ok());
        }
    }

    #[test]
    #[ignore = "hardware oracle for GPU global + independently normalized batched STBN projection"]
    fn blue_noise_gpu_stbn_batched_spatial_oracle() {
        let (device, queue) = acceptance::hardware();
        let side = 32usize;
        let frames = 8usize;
        let plane = side * side;
        for period in [frames, frames * 2] {
            let count = plane * period;
            let global_target: Vec<f64> = (0..count).map(|i| (1 + i % 19) as f64).collect();
            let spatial_target: Vec<f64> = (0..plane).map(|i| (i % 23) as f64).collect();
            let mut plan = Projection::new_regularized(
                &device,
                &queue,
                side,
                period,
                &global_target,
                global_target.iter().sum(),
                Some((frames, &spatial_target, spatial_target.iter().sum())),
            )
            .unwrap();
            // The identical GPU resources serve multiple inputs; the extra
            // half in non-looping mode is only temporal FFT padding.
            for seed in [11, 37] {
                let mut rng = Rng::new(seed);
                let mut input: Vec<Complex> = (0..plane * frames)
                    .map(|i| {
                        let scale = (1 + i / plane) as f64;
                        Complex {
                            re: scale * ((rng.next() >> 40) as f64 / 16777216.0 - 0.5),
                            im: 0.0,
                        }
                    })
                    .collect();
                if period > frames {
                    for t in (0..frames).rev() {
                        input.extend_from_within(t * plane..(t + 1) * plane);
                    }
                }
                let mut cpu = input.clone();
                spectral::reference_field(&mut cpu, side, period, &global_target);
                let mut max = 0.0f64;
                plan.apply(&mut input).unwrap();
                for (global, got) in cpu[..frames * plane]
                    .chunks_exact(plane)
                    .zip(input.chunks_exact(plane))
                {
                    let mut spatial = global.to_vec();
                    spectral::reference_field(&mut spatial, side, 1, &spatial_target);
                    for ((a, b), c) in global.iter().zip(spatial).zip(got) {
                        let re = a.re * 0.65 + b.re * 0.35;
                        let im = a.im * 0.65 + b.im * 0.35;
                        max = max.max((re - c.re).hypot(im - c.im));
                    }
                }
                println!("Batched STBN 32x32x8 period={period} seed={seed} max abs complex error={max:.8}");
                assert!(
                    max < 0.00005,
                    "incorrect per-frame normalization or blend: {max}"
                );
            }
        }
    }

    #[test]
    #[ignore = "matched hardware benchmark of old/new STBN projection stage only"]
    fn blue_noise_gpu_stbn_batched_spatial_bench() {
        use std::time::Instant;
        let (device, queue) = acceptance::hardware();
        for (side, frames) in [(64usize, 16usize), (128, 64)] {
            let plane = side * side;
            let count = plane * frames;
            let mut rng = Rng::new(37);
            let input: Vec<Complex> = (0..count)
                .map(|_| Complex {
                    re: (rng.next() >> 40) as f64 / 16777216.0 - 0.5,
                    im: 0.0,
                })
                .collect();
            let global_target: Vec<f64> = (0..count).map(|i| (1 + i % 19) as f64).collect();
            let spatial_target: Vec<f64> = (0..plane).map(|i| (i % 23) as f64).collect();
            let spatial_sum = spatial_target.iter().sum();
            let global_sum = global_target.iter().sum();
            let mut legacy =
                Projection::new(&device, &queue, side, frames, &global_target, global_sum).unwrap();
            let mut batched = Projection::new_regularized(
                &device,
                &queue,
                side,
                frames,
                &global_target,
                global_sum,
                Some((frames, &spatial_target, spatial_sum)),
            )
            .unwrap();
            let mut values_a = input.clone();
            let mut values_b = input.clone();
            let mut spatial = vec![Complex::default(); plane];
            let mut scratch = vec![Complex::default(); side];
            let mut measurements = [Vec::new(), Vec::new()];
            let mut worst = 0.0f64;
            // Each path gets one unmeasured warmup, then five paired measurements
            // in alternating order. No allocation, sampling, rank sorting or analysis
            // in the timed area. The legacy blend is evaluated once per sample
            // rather than repeatedly inside the sort comparator (a conservative A).
            for run in 0..=5 {
                values_a.copy_from_slice(&input);
                values_b.copy_from_slice(&input);
                let mut elapsed = [0.0; 2];
                for which in if run % 2 == 0 { [0, 1] } else { [1, 0] } {
                    let started = Instant::now();
                    if which == 0 {
                        legacy.apply(&mut values_a).unwrap();
                        for slice in values_a.chunks_exact_mut(plane) {
                            spatial.copy_from_slice(slice);
                            spectral::reference_field_scratch(
                                &mut spatial,
                                side,
                                1,
                                &spatial_target,
                                spatial_sum,
                                &mut scratch,
                            );
                            for (v, s) in slice.iter_mut().zip(&spatial) {
                                v.re = 0.65 * v.re + 0.35 * s.re;
                                v.im = 0.65 * v.im + 0.35 * s.im;
                            }
                        }
                    } else {
                        batched.apply(&mut values_b).unwrap();
                    }
                    elapsed[which] = started.elapsed().as_secs_f64() * 1000.0;
                }
                let err = values_a
                    .iter()
                    .zip(&values_b)
                    .map(|(a, b)| (a.re - b.re).hypot(a.im - b.im))
                    .fold(0.0, f64::max);
                worst = worst.max(err);
                assert!(err < 0.00005, "before-rank projection mismatch: {err}");
                if run != 0 {
                    for (dst, time) in measurements.iter_mut().zip(elapsed) {
                        dst.push(time);
                    }
                    println!(
                        "stbn_spatial_pair,{side},{frames},{run},{:.6},{:.6},{err:.8}",
                        elapsed[0], elapsed[1]
                    );
                }
            }
            for timings in &mut measurements {
                timings.sort_by(f64::total_cmp);
            }
            println!("stbn_spatial_summary,side={side},frames={frames},old_p50_ms={:.6},old_p95_ms={:.6},new_p50_ms={:.6},new_p95_ms={:.6},pairs=5,max_error={worst:.8}",
                measurements[0][2],measurements[0][4],measurements[1][2],measurements[1][4]);
        }
    }
}
