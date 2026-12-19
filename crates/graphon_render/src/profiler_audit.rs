//! Optional WebRay audit. The fused trace writes exact integer-valued float
//! counters into its image prefix. No pixel readback, waits or resources on
//! the normal path. Each delayed result carries its originating frame.
use std::{
    num::NonZeroU64,
    sync::{
        atomic::{AtomicU8, Ordering},
        Arc, Mutex,
    },
};
use wgpu::{self as w, BufferUsages as B};

const SHADER: &str = include_str!("../../../shaders/webray_audit_reduce.wgsl");
const BYTES: u64 = 10 * 8;
const SLOTS: usize = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuditCounters {
    Work {
        covered: u64,
        depths: [u64; 5],
        tlas_or_proxy_nodes: u64,
        blas_nodes: u64,
        primitive_tests: u64,
    },
    Rays {
        closest_hits: u64,
        closest_misses: u64,
        shadow_queries: u64,
        native_reported_candidates: u64,
    },
}

#[derive(Clone, Copy, Debug)]
pub struct ResolvedProfilerAudit {
    pub stream_id: u64,
    pub frame_index: u64,
    pub pixels: u64,
    /// False on an invalid source count or failed async map. Do not export the counters then.
    pub valid: bool,
    pub counters: AuditCounters,
}

struct Slot {
    readback: w::Buffer,
    signal: Arc<AtomicU8>,      // 0 pending, 1 ready, 2 mapping error
    source: Option<(u64, u64)>, // frame, pixels
}

pub(crate) struct AuditReducer {
    work: bool,
    pipe: w::ComputePipeline,
    totals: w::Buffer,
    slots: Mutex<[Slot; SLOTS]>,
}

impl AuditReducer {
    pub(crate) fn new(device: &w::Device, page: &str) -> Option<Self> {
        let work = match page {
            "work" => true,
            "rays" => false,
            _ => return None,
        };
        let module = device.create_shader_module(w::ShaderModuleDescriptor {
            label: Some("WebRay audit totals"),
            source: w::ShaderSource::Wgsl(SHADER.into()),
        });
        let pipe = device.create_compute_pipeline(&w::ComputePipelineDescriptor {
            label: Some("WebRay audit totals"),
            layout: None,
            module: &module,
            entry_point: Some("reduce"),
            compilation_options: w::PipelineCompilationOptions {
                constants: &[("WORK_PAGE", if work { 1. } else { 0. })],
                ..Default::default()
            },
            cache: None,
        });
        let buffer = |label, usage| {
            device.create_buffer(&w::BufferDescriptor {
                label: Some(label),
                size: BYTES,
                usage,
                mapped_at_creation: false,
            })
        };
        Some(Self {
            work,
            pipe,
            totals: buffer("WebRay audit sums", B::STORAGE | B::COPY_DST | B::COPY_SRC),
            slots: Mutex::new(std::array::from_fn(|_| Slot {
                readback: buffer("WebRay audit readback", B::MAP_READ | B::COPY_DST),
                signal: Default::default(),
                source: None,
            })),
        })
    }

    pub(crate) fn encode(
        &self,
        device: &w::Device,
        encoder: &mut w::CommandEncoder,
        raw: &w::Buffer,
        size: (u32, u32),
        frame: u64,
    ) -> &'static str {
        let pixels = u64::from(size.0) * u64::from(size.1);
        let Some(bytes) = pixels.checked_mul(16).and_then(NonZeroU64::new) else {
            return "invalid_range";
        };
        if bytes.get() > raw.size()
            || bytes.get() > u64::from(device.limits().max_storage_buffer_binding_size)
        {
            return "invalid_range";
        }
        let mut slots = self.slots.lock().expect("WebRay audit slots");
        // A failed mapping can leave the backend map state unusable. Retire
        // that slot rather than reusing it for the next frame.
        let Some(slot) = slots
            .iter_mut()
            .find(|s| s.source.is_none() && s.signal.load(Ordering::Acquire) != 2)
        else {
            return "ring_full";
        };
        // Restrict the binding itself so arrayLength cannot include private cache data.
        let group = device.create_bind_group(&w::BindGroupDescriptor {
            label: Some("WebRay audit sample prefix"),
            layout: &self.pipe.get_bind_group_layout(0),
            entries: &[
                w::BindGroupEntry {
                    binding: 0,
                    resource: w::BindingResource::Buffer(w::BufferBinding {
                        buffer: raw,
                        offset: 0,
                        size: Some(bytes),
                    }),
                },
                w::BindGroupEntry {
                    binding: 1,
                    resource: self.totals.as_entire_binding(),
                },
            ],
        });
        encoder.clear_buffer(&self.totals, 0, None);
        {
            let mut pass = encoder.begin_compute_pass(&w::ComputePassDescriptor {
                label: Some("WebRay diagnostic counter reduction"),
                timestamp_writes: None,
            });
            pass.set_pipeline(&self.pipe);
            pass.set_bind_group(0, &group, &[]);
            pass.dispatch_workgroups(pixels.div_ceil(64).min(64) as u32, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&self.totals, 0, &slot.readback, 0, BYTES);
        slot.source = Some((frame, pixels));
        let signal = Arc::clone(&slot.signal);
        signal.store(0, Ordering::Relaxed);
        encoder.map_buffer_on_submit(&slot.readback, w::MapMode::Read, .., move |result| {
            signal.store(if result.is_ok() { 1 } else { 2 }, Ordering::Release);
        });
        "pending"
    }

    pub(crate) fn take(&self, stream_id: u64) -> Option<ResolvedProfilerAudit> {
        let mut slots = self.slots.lock().expect("WebRay audit slots");
        let slot = slots
            .iter_mut()
            .filter(|s| s.source.is_some() && s.signal.load(Ordering::Acquire) != 0)
            .min_by_key(|s| s.source)?;
        let (frame_index, pixels) = slot.source.take()?;
        let mut sums = [0; 10];
        let mut mapped = slot.signal.load(Ordering::Acquire) == 1;
        if mapped {
            match slot.readback.slice(..).get_mapped_range() {
                Ok(view) => {
                    for (sum, bytes) in sums.iter_mut().zip(view.chunks_exact(8)) {
                        *sum = u64::from_le_bytes(bytes.try_into().expect("word pair"));
                    }
                }
                Err(_) => mapped = false,
            }
            slot.readback.unmap();
        }
        Some(decode(
            self.work,
            stream_id,
            frame_index,
            pixels,
            sums,
            mapped,
        ))
    }
}

fn decode(
    work: bool,
    stream_id: u64,
    frame_index: u64,
    pixels: u64,
    n: [u64; 10],
    mapped: bool,
) -> ResolvedProfilerAudit {
    let counters = if work {
        AuditCounters::Work {
            covered: n[0],
            depths: [n[1], n[2], n[3], n[4], n[5]],
            tlas_or_proxy_nodes: n[6],
            blas_nodes: n[7],
            primitive_tests: n[8],
        }
    } else {
        AuditCounters::Rays {
            closest_hits: n[0],
            closest_misses: n[1],
            shadow_queries: n[2],
            native_reported_candidates: n[3],
        }
    };
    ResolvedProfilerAudit {
        stream_id,
        frame_index,
        pixels,
        valid: mapped && n[9] == 0,
        counters,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "requires a hardware Vulkan adapter"]
    fn webray_audit_gpu_carry_prefix_backpressure_and_invalid() {
        let mut desc = w::InstanceDescriptor::new_without_display_handle();
        desc.backends = w::Backends::VULKAN;
        let instance = w::Instance::new(desc);
        let adapter = pollster::block_on(instance.request_adapter(&w::RequestAdapterOptions {
            power_preference: w::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .unwrap();
        assert_ne!(adapter.get_info().device_type, w::DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let pixels = 8193u32;
        let raw = device.create_buffer(&w::BufferDescriptor {
            label: Some("audit synthetic prefix and tail"),
            size: 16 * (u64::from(pixels) + 1),
            usage: B::STORAGE | B::COPY_DST,
            mapped_at_creation: false,
        });
        let mut rows = vec![[0x12341 as f32, 16_777_215., 0., 3.]; pixels as usize + 1];
        rows[pixels as usize] = [f32::NAN; 4]; // must not enter the reduction
        queue.write_buffer(
            &raw,
            0,
            &rows
                .into_iter()
                .flatten()
                .flat_map(f32::to_le_bytes)
                .collect::<Vec<_>>(),
        );
        let capture = AuditReducer::new(&device, "work").unwrap();
        let mut enc = device.create_command_encoder(&Default::default());
        for frame in 9..12 {
            assert_eq!(
                capture.encode(&device, &mut enc, &raw, (pixels, 1), frame),
                "pending"
            );
        }
        assert_eq!(
            capture.encode(&device, &mut enc, &raw, (pixels, 1), 12),
            "ring_full"
        );
        assert!(capture.take(71).is_none());
        queue.submit([enc.finish()]);
        device.poll(w::PollType::wait_indefinitely()).unwrap();
        let n = u64::from(pixels);
        for frame in 9..12 {
            let got = capture.take(71).unwrap();
            assert!(got.valid);
            assert_eq!((got.stream_id, got.frame_index, got.pixels), (71, frame, n));
            assert_eq!(
                got.counters,
                AuditCounters::Work {
                    covered: n,
                    depths: [n, 4 * n, 3 * n, 2 * n, n],
                    tlas_or_proxy_nodes: 16_777_215 * n,
                    blas_nodes: 0,
                    primitive_tests: 3 * n
                }
            );
        }
        let rays = AuditReducer::new(&device, "rays").unwrap();
        for (frame, x, valid) in [
            (12, 5., true),
            (13, -1., false),
            (14, 0.5, false),
            (15, 16_777_216., false),
            (16, f32::NAN, false),
        ] {
            queue.write_buffer(
                &raw,
                0,
                &[x, 2.0f32, 3., 4.]
                    .into_iter()
                    .flat_map(f32::to_le_bytes)
                    .collect::<Vec<_>>(),
            );
            let mut enc = device.create_command_encoder(&Default::default());
            assert_eq!(
                rays.encode(&device, &mut enc, &raw, (1, 1), frame),
                "pending"
            );
            queue.submit([enc.finish()]);
            device.poll(w::PollType::wait_indefinitely()).unwrap();
            let got = rays.take(71).unwrap();
            assert_eq!(got.valid, valid);
            if valid {
                assert_eq!(
                    got.counters,
                    AuditCounters::Rays {
                        closest_hits: 5,
                        closest_misses: 2,
                        shadow_queries: 3,
                        native_reported_candidates: 4
                    }
                );
            }
        }
    }

    #[test]
    fn webray_audit_payload_keeps_u64_origin_and_page() {
        let high = u64::from(u32::MAX) + 77;
        let n = [3, 4, 5, 6, 7, 8, high, 10, 11, 0];
        let s = decode(true, 19, 27, 24, n, true);
        assert!(s.valid);
        assert_eq!((s.stream_id, s.frame_index, s.pixels), (19, 27, 24));
        assert_eq!(
            s.counters,
            AuditCounters::Work {
                covered: 3,
                depths: [4, 5, 6, 7, 8],
                tlas_or_proxy_nodes: high,
                blas_nodes: 10,
                primitive_tests: 11
            }
        );
        assert_eq!(
            decode(false, 19, 27, 24, n, true).counters,
            AuditCounters::Rays {
                closest_hits: 3,
                closest_misses: 4,
                shadow_queries: 5,
                native_reported_candidates: 6
            }
        );
        let mut bad = n;
        bad[9] = 1;
        assert!(!decode(true, 19, 27, 24, bad, true).valid);
        assert!(!decode(false, 19, 27, 24, n, false).valid);
    }
}
