//! Persistent wgpu storage for the Shader Graph dynamic parameter arena.
//!
//! The CPU arena owns allocation lifetimes and dirty ranges. One storage
//! buffer is shared across all graph materials; bind groups are rebuilt only
//! when geometric growth reallocates the GPU backing buffer.

use super::SgParameterArena;
use wgpu::{Buffer, BufferDescriptor, BufferUsages, Device};

/// WGSL storage access contract shared by render, shadow, and compute variants.
/// The caller provides a stable MaterialId (index into the GPU table).
/// Both storage bindings are read-only and use static, non-dynamic offsets.
pub fn sg_storage_parameter_decls(group: u32, arena_binding: u32, material_binding: u32) -> String {
    assert_ne!(
        arena_binding, material_binding,
        "storage bindings must differ"
    );
    format!(
        "struct SgGpuMaterialRecord {{\n\
         param_base: u32,\n\
         param_count: u32,\n\
         layout_id: u32,\n\
         flags: u32,\n\
         }}\n\
         @group({group}) @binding({arena_binding}) var<storage, read> sg_param_arena: array<vec4f>;\n\
         @group({group}) @binding({material_binding}) var<storage, read> sg_material_table: array<SgGpuMaterialRecord>;\n\
         fn sg_dynamic_param(material_id: u32, row: u32) -> vec4f {{\n\
         if (material_id == 0u || material_id >= arrayLength(&sg_material_table)) {{ return vec4f(0.0); }}\n\
         let record = sg_material_table[material_id];\n\
         let capacity = arrayLength(&sg_param_arena);\n\
         if (record.param_base >= capacity || record.param_count > capacity - record.param_base || row >= record.param_count) {{ return vec4f(0.0); }}\n\
         return sg_param_arena[record.param_base + row];\n\
         }}\n"
    )
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SgParameterUploadStats {
    pub bytes: u64,
    pub ranges: u64,
    pub buffer_recreated: bool,
}

/// The GPU mirror itself does not decide when an allocation can be freed.
/// The caller must retire material blocks after GPU completion and invoke
/// flush after CPU updates but before the submission that consumes them.
pub struct SgParameterGpuArena {
    buffer: Buffer,
    capacity_bytes: u64,
    async_shared: bool,
    needs_full_upload: bool,
}

impl SgParameterGpuArena {
    pub fn new(device: &Device, arena: &SgParameterArena, async_shared: bool) -> Self {
        let capacity_bytes = arena.capacity_bytes();
        let buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &BufferDescriptor {
                label: Some("Shader Graph persistent parameter arena"),
                size: capacity_bytes,
                usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
            async_shared,
        );
        Self {
            buffer,
            capacity_bytes,
            async_shared,
            needs_full_upload: true,
        }
    }

    pub fn buffer(&self) -> &Buffer {
        &self.buffer
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.capacity_bytes
    }

    /// The caller must create the CPU arena using the minimum of the
    /// adapter's max_storage_buffer_binding_size and max_buffer_size.
    /// Validation also happens here to catch accidental limit mismatches.
    pub fn flush(
        &mut self,
        device: &Device,
        arena: &mut SgParameterArena,
        mut upload: impl FnMut(&Buffer, u64, &[u8]),
    ) -> Result<SgParameterUploadStats, String> {
        let limits = device.limits();
        let max_storage = u64::from(limits.max_storage_buffer_binding_size);
        let max_buffer = limits.max_buffer_size;
        let actual_capacity = arena.capacity_bytes();
        if limits.max_storage_buffers_per_shader_stage == 0
            || actual_capacity > max_storage
            || actual_capacity > max_buffer
        {
            return Err(format!(
                "Shader Graph parameter arena exceeds device limits: capacity {} bytes, binding limit {} bytes, buffer limit {} bytes, storage bindings per stage {}",
                actual_capacity,
                max_storage,
                max_buffer,
                limits.max_storage_buffers_per_shader_stage
            ));
        }
        let resized = actual_capacity != self.capacity_bytes;
        if resized {
            self.buffer = graphon_gfx::create_buffer_with_sharing(
                device,
                &BufferDescriptor {
                    label: Some("Shader Graph grown parameter arena"),
                    size: actual_capacity,
                    usage: BufferUsages::STORAGE | BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
                self.async_shared,
            );
            self.capacity_bytes = actual_capacity;
        }
        let ranges = if resized || self.needs_full_upload {
            arena.take_dirty_ranges();
            arena.live_ranges()
        } else {
            arena.take_dirty_ranges()
        };
        self.needs_full_upload = false;
        let mut stats = SgParameterUploadStats {
            buffer_recreated: resized,
            ..Default::default()
        };
        let rows = arena.gpu_rows();
        for range in ranges {
            let bytes: Vec<u8> = rows[range.start as usize..range.end as usize]
                .iter()
                .flat_map(|row| row.iter().flat_map(|value| value.to_ne_bytes()))
                .collect();
            if bytes.is_empty() {
                continue;
            }
            upload(&self.buffer, u64::from(range.start) * 16, &bytes);
            stats.bytes += bytes.len() as u64;
            stats.ranges += 1;
        }
        Ok(stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::{
        SgGpuMaterialBuffer, SgGpuMaterialTable, SgMaterialParameterKey, SgParameterBlock,
        SgParameterLayoutId,
    };

    #[test]
    fn storage_parameter_wgsl_declarations_validate_with_naga() {
        let wgsl = format!(
            r#"{}
@group(0) @binding(2) var<storage, read_write> output: array<vec4f>;
@compute @workgroup_size(1)
fn main(@builtin(global_invocation_id) id: vec3u) {{
    output[id.x] = sg_dynamic_param(id.x + 1u, 256u);
}}
"#,
            sg_storage_parameter_decls(0, 0, 1)
        );
        let module = naga::front::wgsl::parse_str(&wgsl).unwrap();
        naga::valid::Validator::new(
            naga::valid::ValidationFlags::all(),
            naga::valid::Capabilities::all(),
        )
        .validate(&module)
        .unwrap();
    }

    /// Hardware acceptance smoke: 1000 distinct material blocks read by
    /// ONE GPU pipeline through MaterialId -> ParameterArena indirection.
    #[test]
    #[ignore = "requires a hardware GPU"]
    fn material_table_reads_1000_parameter_blocks_with_one_gpu_pipeline() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware adapter for shader parameter test");
        assert_ne!(
            adapter.get_info().device_type,
            wgpu::DeviceType::Cpu,
            "hardware GPU required for Shader Graph parameter smoke"
        );
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Shader Graph GPU parameter arena smoke"),
            ..Default::default()
        }))
        .expect("GPU device");

        let storage_limit = u64::from(device.limits().max_storage_buffer_binding_size)
            .min(device.limits().max_buffer_size);
        let mut arena = SgParameterArena::new(16, storage_limit).unwrap();
        let mut gpu = SgParameterGpuArena::new(&device, &arena, false);
        let mut handles = Vec::new();
        for index in 0..1000 {
            let handle = arena.allocate(1).unwrap();
            arena
                .write(handle, 0, &[[index as f32 / 1000.0, 0.0, 0.0, 0.0]])
                .unwrap();
            handles.push(handle);
        }
        let upload = gpu
            .flush(&device, &mut arena, |buffer, at, bytes| {
                queue.write_buffer(buffer, at, bytes)
            })
            .unwrap();
        assert!(upload.buffer_recreated);
        assert_eq!(upload.bytes, 1000 * 16);
        assert_eq!(upload.ranges, 1);

        let clean = gpu
            .flush(&device, &mut arena, |buffer, at, bytes| {
                queue.write_buffer(buffer, at, bytes)
            })
            .unwrap();
        assert_eq!(clean.bytes, 0);
        assert_eq!(clean.ranges, 0);

        arena
            .write(handles[527], 0, &[[0.99, 0.0, 0.0, 0.0]])
            .unwrap();
        let changed = gpu
            .flush(&device, &mut arena, |buffer, at, bytes| {
                queue.write_buffer(buffer, at, bytes)
            })
            .unwrap();
        assert_eq!(changed.bytes, 16);
        assert_eq!(changed.ranges, 1);
        assert!(!changed.buffer_recreated);

        let mut table = SgGpuMaterialTable::new(32, storage_limit).unwrap();
        let mut table_gpu = SgGpuMaterialBuffer::new(&device, &table, false);
        for (index, &handle) in handles.iter().enumerate() {
            let block = SgParameterBlock {
                layout_id: SgParameterLayoutId(1),
                handle,
                allocation: arena.resolve(handle).unwrap(),
                value_hash: 0,
            };
            let key = SgMaterialParameterKey {
                graph_uid: 1,
                material_instance_uid: index as u64,
            };
            let material = table.ensure(key, block, 0).unwrap();
            assert_eq!(
                material.index,
                index as u32 + 1,
                "zero is the null material"
            );
        }
        let (table_bytes, grew) = table_gpu
            .flush(&device, &mut table, |buffer, at, bytes| {
                queue.write_buffer(buffer, at, bytes)
            })
            .unwrap();
        assert!(grew);
        assert_eq!(table_bytes, 1000 * 16);
        // An explicitly corrupt record must never index a different block, even if
        // base+row wraps to a valid, nonzero row. Borrow the unused final slot.
        let corrupt_id = table.records().len() as u32 - 1;
        assert!(corrupt_id > 1000);
        let invalid = crate::shader_graph::SgGpuMaterialRecord {
            param_base: u32::MAX,
            param_count: 7,
            layout_id: 0,
            flags: 0,
        };
        queue.write_buffer(
            table_gpu.buffer(),
            u64::from(corrupt_id) * 16,
            &invalid.into_bytes(),
        );
        const RESULT_COUNT: u64 = 1004;
        let result = device.create_buffer(&BufferDescriptor {
            label: Some("SG parameter lookup results"),
            size: RESULT_COUNT * 4,
            usage: BufferUsages::STORAGE | BufferUsages::COPY_SRC,
            mapped_at_creation: false,
        });
        let readback = device.create_buffer(&BufferDescriptor {
            label: Some("SG parameter lookup readback"),
            size: RESULT_COUNT * 4,
            usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Shader Graph parameter lookup smoke"),
            source: wgpu::ShaderSource::Wgsl(
                format!(
                    r#"{}
@group(0) @binding(2) var<storage, read_write> sg_lookup_results: array<f32>;
@compute @workgroup_size(64)
fn main(@builtin(global_invocation_id) id: vec3u) {{
    if (id.x >= {RESULT_COUNT}u) {{ return; }}
    var material_id = id.x + 1u;
    var row = 0u;
    switch id.x {{
        case 1000u: {{ material_id = 0u; }}
        case 1001u: {{ material_id = 0xffffffffu; }}
        case 1002u: {{ material_id = 528u; row = 1u; }}
        case 1003u: {{ material_id = {corrupt_id}u; row = 2u; }}
        default: {{}}
    }}
    sg_lookup_results[id.x] = sg_dynamic_param(material_id, row).x;
}}
"#,
                    sg_storage_parameter_decls(0, 0, 1)
                )
                .into(),
            ),
        });
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("SG hardware parameter lookup layout"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::COMPUTE,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Storage { read_only: true },
                        has_dynamic_offset: false,
                        min_binding_size: None,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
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
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("SG parameter smoke pipeline layout"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
            label: Some("SG single-pipeline material parameter lookup"),
            layout: Some(&pipeline_layout),
            module: &module,
            entry_point: Some("main"),
            compilation_options: Default::default(),
            cache: None,
        });
        let bindings = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("SG parameter smoke bindings"),
            layout: &layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: gpu.buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: table_gpu.buffer().as_entire_binding(),
                },
                wgpu::BindGroupEntry {
                    binding: 2,
                    resource: result.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bindings, &[]);
            pass.dispatch_workgroups(16, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&result, 0, &readback, 0, RESULT_COUNT * 4);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        let (tx, rx) = std::sync::mpsc::channel();
        slice.map_async(wgpu::MapMode::Read, move |result| tx.send(result).unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        rx.recv().unwrap().unwrap();
        let mapped = slice.get_mapped_range().expect("readback map range");
        let observed: Vec<f32> = mapped
            .chunks_exact(4)
            .map(|bytes| f32::from_ne_bytes(bytes.try_into().unwrap()))
            .collect();
        for (index, &value) in observed.iter().enumerate() {
            let expected = if index >= 1000 {
                0.0
            } else if index == 527 {
                0.99
            } else {
                index as f32 / 1000.0
            };
            assert_eq!(value.to_bits(), expected.to_bits(), "material {index}");
        }
        drop(mapped);
        readback.unmap();
    }
}
