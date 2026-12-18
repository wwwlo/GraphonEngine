//! Optional compute backend for independent per-pixel reference noise.
//! Spectral and void/cluster optimization deliberately stays on the CPU
//! until a parity-verified GPU solver is available.
pub(crate) type EditorGpu = std::sync::Arc<std::sync::OnceLock<(wgpu::Device, wgpu::Queue)>>;
use super::{Algorithm, Parameters, Texture};
use wgpu::util::DeviceExt;

const SOURCE: &str = r#"
struct Settings { size:u32, seed_lo:u32, seed_hi:u32, algorithm:u32 }
@group(0) @binding(0) var<uniform> settings:Settings;
@group(0) @binding(1) var<storage, read_write> samples:array<u32>;
fn hash64_lo(v:u32)->u32 {
    var x=v;
    x=x ^ (x>>16u);
    x=x*0x7feb352du;
    x=x ^ (x>>15u);
    x=x*0x846ca68bu;
    return x ^ (x>>16u);
}
@compute @workgroup_size(8,8,1)
fn main(@builtin(global_invocation_id) id:vec3u){
    if(id.x>=settings.size || id.y>=settings.size){return;}
    let index=id.y*settings.size+id.x;
    var value:u32;
    if(settings.algorithm==0u){
        let mask=settings.size*settings.size-1u;
        var x=(index ^ hash64_lo(settings.seed_lo)) & mask;
        x=x ^ (x>>5u);
        x=(x*(hash64_lo(settings.seed_hi)|1u)) & mask;
        x=x ^ (x>>7u);
        x=(x*(hash64_lo(settings.seed_lo ^ 0x9e3779b9u)|1u)) & mask;
        x=x ^ (x>>3u);
        // Exact round-to-nearest integer scaling without unavailable u64:
        // the 8-bit decomposition bounds every u32 intermediate.
        let high=(x>>8u)*65535u;
        value=(high/mask)*256u+
            (((high%mask)*256u+(x&255u)*65535u+mask/2u)/mask);
    }else{
        let phase=f32(hash64_lo(settings.seed_lo ^ settings.seed_hi)&65535u) /65536.0;
        let v=fract(52.9829189*fract(0.06711056*f32(id.x)+0.00583715*f32(id.y)+phase));
        value=u32(round(clamp(v,0.0,1.0)*65535.0));
    }
    samples[index]=value;
}
"#;

pub fn supported(algorithm: Algorithm) -> bool {
    matches!(algorithm, Algorithm::White | Algorithm::InterleavedGradient)
}

/// Execute a one-shot compute job using the renderer's existing Device/Queue.
/// Readback only happens after explicit generation, not every frame.
pub fn generate(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    parameters: &Parameters,
) -> Result<Texture, String> {
    parameters.validate()?;
    if !supported(parameters.algorithm) {
        return Err("The GPU reference path supports White and Interleaved Gradient Noise; use CPU spectral optimizer for blue-noise modes".into());
    }
    let n = parameters.size as u64;
    let uniforms = [
        parameters.size,
        parameters.seed as u32,
        (parameters.seed >> 32) as u32,
        u32::from(parameters.algorithm == Algorithm::InterleavedGradient),
    ];
    let raw: Vec<u8> = uniforms.iter().flat_map(|v| v.to_le_bytes()).collect();
    let uniform = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
        label: Some("noise generation parameters"),
        contents: &raw,
        usage: wgpu::BufferUsages::UNIFORM,
    });
    let byte_size = n * n * 4;
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("noise compute samples"),
        size: byte_size,
        usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_SRC,
        mapped_at_creation: false,
    });
    let readback = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("noise readback"),
        size: byte_size,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
        label: Some("blue noise compute layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
            wgpu::BindGroupLayoutEntry {
                binding: 1,
                visibility: wgpu::ShaderStages::COMPUTE,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Storage { read_only: false },
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            },
        ],
    });
    let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
        label: Some("noise compute bind group"),
        layout: &layout,
        entries: &[
            wgpu::BindGroupEntry {
                binding: 0,
                resource: uniform.as_entire_binding(),
            },
            wgpu::BindGroupEntry {
                binding: 1,
                resource: buffer.as_entire_binding(),
            },
        ],
    });
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("noise reference WGSL"),
        source: wgpu::ShaderSource::Wgsl(SOURCE.into()),
    });
    let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
        label: Some("noise compute pipeline layout"),
        bind_group_layouts: &[Some(&layout)],
        immediate_size: 0,
    });
    let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
        label: Some("noise reference pipeline"),
        layout: Some(&pipeline_layout),
        module: &module,
        entry_point: Some("main"),
        compilation_options: Default::default(),
        cache: None,
    });
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("noise reference encode"),
    });
    {
        let mut pass = encoder.begin_compute_pass(&wgpu::ComputePassDescriptor {
            label: Some("noise compute pass"),
            timestamp_writes: None,
        });
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &bind, &[]);
        pass.dispatch_workgroups(parameters.size.div_ceil(8), parameters.size.div_ceil(8), 1);
    }
    encoder.copy_buffer_to_buffer(&buffer, 0, &readback, 0, byte_size);
    queue.submit([encoder.finish()]);
    let slice = readback.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| format!("{e:?}"))?;
    rx.recv()
        .map_err(|e| e.to_string())?
        .map_err(|e| format!("{e:?}"))?;
    let mapped = slice.get_mapped_range().map_err(|e| format!("{e:?}"))?;
    let samples = mapped
        .chunks_exact(4)
        .map(|p| {
            let sample = u32::from_le_bytes([p[0], p[1], p[2], p[3]]) as u16;
            if parameters.bit_depth == super::BitDepth::R8 {
                (((sample as u32 * 255 + 32767) / 65535) * 257) as u16
            } else {
                sample
            }
        })
        .collect();
    drop(mapped);
    readback.unmap();
    Ok(Texture {
        parameters: parameters.clone(),
        pixels: samples,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{generate as generate_cpu, BitDepth};
    use super::*;
    #[test]
    #[ignore = "Requires an available hardware GPU; run separately"]
    fn white_and_ign_gpu_reference_parity() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            ..Default::default()
        }))
        .expect("GPU adapter unavailable");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("noise GPU reference parity test"),
            ..Default::default()
        }))
        .expect("GPU device unavailable");
        for algorithm in [Algorithm::White, Algorithm::InterleavedGradient] {
            for size in [16, 64, 128] {
                for bit_depth in [BitDepth::R8, BitDepth::R16] {
                    let p = Parameters {
                        algorithm,
                        size,
                        bit_depth,
                        seed: 0x1234_5678_9abc_def0,
                        ..Parameters::default()
                    };
                    let cpu = generate_cpu(&p, |_| {}, || false).unwrap();
                    let gpu = generate(&device, &queue, &p).unwrap();
                    assert_eq!(cpu.pixels.len(), gpu.pixels.len());
                    let max_diff = cpu
                        .pixels
                        .iter()
                        .zip(&gpu.pixels)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    if algorithm == Algorithm::White {
                        assert_eq!(max_diff, 0, "GPU White mismatch at {size} {bit_depth:?}");
                    } else {
                        // GPU f32 reassociation may move an IGN threshold by
                        // one R8 quantization level (257 in the u16 domain).
                        // R16 retains a much tighter absolute tolerance.
                        let allowed = if bit_depth == BitDepth::R8 { 257 } else { 64 };
                        assert!(
                            max_diff <= allowed,
                            "GPU IGN mismatch={max_diff} (limit={allowed}) at {size} {bit_depth:?}"
                        );
                    }
                }
            }
        }
    }
}
