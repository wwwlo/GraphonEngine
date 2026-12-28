//! Persistent Shader Graph parameter runtime.
//!
//! Material IDs point at compact allocations in one GPU parameter arena.
//! This is an asset-revision-driven path: rendering or camera motion never
//! requires rebuilding parameter blocks. Only real value/layout edits call
//! sync_packed, with upload traffic proportional to changed rows.

use std::collections::BTreeMap;

use super::{
    SgGpuMaterialBuffer, SgGpuMaterialHandle, SgGpuMaterialTable, SgMaterialParameterKey,
    SgParamValue, SgParameterArenaStats, SgParameterBlockCache, SgParameterGpuArena,
    SgParameterLayout, SgParameterUploadStats, ShaderGraph,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SgParameterRuntimeStats {
    pub param_upload_bytes: u64,
    pub param_upload_ranges: u64,
    pub material_upload_bytes: u64,
    pub param_arena_growths: u64,
    pub material_table_growths: u64,
    pub material_count: usize,
    pub live_param_blocks: usize,
    pub param_capacity_bytes: u64,
    pub param_used_bytes: u64,
    pub recreated_param_buffer: bool,
    pub recreated_material_buffer: bool,
}

impl SgParameterRuntimeStats {
    pub fn uploads_bytes(&self) -> u64 {
        self.param_upload_bytes + self.material_upload_bytes
    }
}

/// One arena and one GPU Material Table for all Shader Graph classes.
/// The host renderer is responsible for submitting writes before consumers,
/// rebuilding affected bind groups on reallocation, and supplying a GPU
/// completion serial before releasing retired material blocks.
pub struct SgParameterRuntime {
    pub blocks: SgParameterBlockCache,
    pub materials: SgGpuMaterialTable,
    param_gpu: SgParameterGpuArena,
    material_gpu: SgGpuMaterialBuffer,
    stats: SgParameterRuntimeStats,
}

impl SgParameterRuntime {
    pub fn new(device: &wgpu::Device, initial_arena_bytes: u64) -> Result<Self, String> {
        let limits = device.limits();
        if limits.max_storage_buffers_per_shader_stage < 2 {
            return Err(format!(
                "Shader Graph requires 2 storage buffers per participating stage; GPU exposes {}",
                limits.max_storage_buffers_per_shader_stage
            ));
        }
        let max_storage_bytes =
            u64::from(limits.max_storage_buffer_binding_size).min(limits.max_buffer_size);
        let blocks = SgParameterBlockCache::new(initial_arena_bytes.max(16), max_storage_bytes)?;
        let materials =
            SgGpuMaterialTable::new((initial_arena_bytes / 4).max(32), max_storage_bytes)?;
        let param_gpu = SgParameterGpuArena::new(device, &blocks.arena, false);
        let material_gpu = SgGpuMaterialBuffer::new(device, &materials, false);
        Ok(Self {
            blocks,
            materials,
            param_gpu,
            material_gpu,
            stats: SgParameterRuntimeStats::default(),
        })
    }

    pub fn param_buffer(&self) -> &wgpu::Buffer {
        self.param_gpu.buffer()
    }

    pub fn material_buffer(&self) -> &wgpu::Buffer {
        self.material_gpu.buffer()
    }

    pub fn stats(&self) -> SgParameterRuntimeStats {
        self.stats
    }

    pub fn arena_stats(&self) -> SgParameterArenaStats {
        self.blocks.arena.stats()
    }

    pub fn material_id_of(&self, key: SgMaterialParameterKey) -> Option<SgGpuMaterialHandle> {
        self.materials.find(key)
    }

    /// May be called only on material value, descriptor or layout revisions.
    /// Identical packed values cause zero GPU updates; changed values update
    /// the existing MaterialId and parameter block in place.
    pub fn sync_packed(
        &mut self,
        key: SgMaterialParameterKey,
        layout: &SgParameterLayout,
        values: &[[f32; 4]],
        value_hash: u64,
        flags: u32,
        retirement_serial: u64,
    ) -> Result<SgGpuMaterialHandle, String> {
        // The parameter arena and the material table have separate budgets.
        // Do not publish a live parameter block if its material cannot be registered.
        self.materials.reserve_for(key)?;
        let block = self
            .blocks
            .sync(key, layout, values, value_hash, retirement_serial)?;
        self.materials.ensure(key, block, flags)
    }

    /// Convenience for asset-change events. Do not call during camera-only
    /// extraction: call sync_packed with a cached layout and packed values,
    /// or use the existing MaterialId obtained from material_id_of.
    pub fn sync_graph(
        &mut self,
        key: SgMaterialParameterKey,
        graph: &ShaderGraph,
        overrides: &BTreeMap<String, SgParamValue>,
        resolve_texture: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
        flags: u32,
        retirement_serial: u64,
    ) -> Result<(SgGpuMaterialHandle, Vec<String>), String> {
        let layout = SgParameterLayout::compile(graph)?;
        let (values, missing, hash) = layout.pack_values(graph, overrides, resolve_texture)?;
        let handle = self.sync_packed(key, &layout, &values, hash, flags, retirement_serial)?;
        Ok((handle, missing))
    }

    /// Accepts the already packed, immutable rows produced by World extract.
    /// The caller must pass a material-instance UID stable across value edits,
    /// not params_key, otherwise each override would allocate a new block.
    /// Raw and legacy-page graphs intentionally return None until their
    /// individual render passes are migrated to storage bindings.
    pub fn sync_frame_entry(
        &mut self,
        entry: &crate::snapshot::SgFrameGraph,
        material_instance_uid: u64,
        flags: u32,
        retirement_serial: u64,
    ) -> Result<Option<SgGpuMaterialHandle>, String> {
        let Some(rows) = entry.params_storage_rows.as_ref() else {
            return Ok(None);
        };
        let layout = SgParameterLayout::compile(&entry.graph)?;
        if rows.len() != layout.row_count as usize {
            return Err(format!(
                "Shader Graph {} snapshot layout mismatch: {} rows provided, {} expected",
                entry.uid,
                rows.len(),
                layout.row_count
            ));
        }
        let key = SgMaterialParameterKey {
            graph_uid: entry.uid,
            material_instance_uid,
        };
        self.sync_packed(
            key,
            &layout,
            rows,
            entry.params_key,
            flags,
            retirement_serial,
        )
        .map(Some)
    }

    pub fn retire_material(&mut self, key: SgMaterialParameterKey, retirement_serial: u64) {
        self.blocks.remove(key, retirement_serial);
        self.materials.retire(key, retirement_serial);
    }

    /// Only call after a real completed GPU submission, not after encoding
    /// or simply incrementing the frame number.
    pub fn collect_completed(&mut self, completed_submission_serial: u64) -> Result<(), String> {
        self.materials
            .collect_completed(completed_submission_serial);
        self.blocks.collect_completed(completed_submission_serial)?;
        Ok(())
    }

    /// Dirty-driven upload. Bind groups need recreation only when either
    /// recreated_*_buffer is true. No GPU allocations occur in a steady
    /// frame, and one scalar edit uploads one 16-byte row.
    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
    ) -> Result<SgParameterRuntimeStats, String> {
        let SgParameterUploadStats {
            bytes: param_upload_bytes,
            ranges: param_upload_ranges,
            buffer_recreated: recreated_param_buffer,
        } = self
            .param_gpu
            .flush(device, &mut self.blocks.arena, |buffer, offset, bytes| {
                queue.write_buffer(buffer, offset, bytes)
            })?;
        let (material_upload_bytes, recreated_material_buffer) =
            self.material_gpu
                .flush(device, &mut self.materials, |buffer, offset, bytes| {
                    queue.write_buffer(buffer, offset, bytes)
                })?;
        let arena = self.blocks.arena.stats();
        let table = self.materials.stats();
        self.stats = SgParameterRuntimeStats {
            param_upload_bytes,
            param_upload_ranges,
            material_upload_bytes,
            param_arena_growths: arena.growths,
            material_table_growths: table.growths,
            material_count: table.material_count,
            live_param_blocks: arena.allocated_blocks,
            param_capacity_bytes: self.blocks.arena.capacity_bytes(),
            param_used_bytes: u64::from(arena.used_rows) * 16,
            recreated_param_buffer,
            recreated_material_buffer,
        };
        Ok(self.stats)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::SgParam;

    fn scalar(name: &str) -> SgParam {
        SgParam {
            name: name.into(),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            exposed: true,
            options: None,
            range: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        }
    }

    #[test]
    #[ignore = "requires a hardware GPU"]
    fn gpu_runtime_material_lifecycle_and_dirty_uploads() {
        let instance = wgpu::Instance::default();
        let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: wgpu::PowerPreference::HighPerformance,
            compatible_surface: None,
            force_fallback_adapter: false,
            ..Default::default()
        }))
        .expect("hardware adapter");
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
            label: Some("Shader Graph GPU runtime smoke"),
            ..Default::default()
        }))
        .expect("GPU device");
        let mut runtime = SgParameterRuntime::new(&device, 256).unwrap();
        let mut graph = ShaderGraph::new_surface("runtime material");
        graph.params = (0..64).map(|i| scalar(&format!("value_{i:03}"))).collect();
        let key = SgMaterialParameterKey {
            graph_uid: 123,
            material_instance_uid: 555,
        };
        let empty = BTreeMap::new();
        let layout = SgParameterLayout::compile(&graph).unwrap();
        let (packed, missing, params_key) =
            layout.pack_values(&graph, &empty, &mut |_| None).unwrap();
        assert!(missing.is_empty());
        let frame = crate::snapshot::SgFrameGraph {
            uid: key.graph_uid,
            graph: graph.clone(),
            params_key,
            params_page: [0.0; crate::shader_graph::SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: Some(std::sync::Arc::from(packed)),
            statics: BTreeMap::new(),
            identity_hash: 0,
            code: None,
        };
        let handle = runtime
            .sync_frame_entry(&frame, key.material_instance_uid, 0, 1)
            .unwrap()
            .expect("oversized snapshot block is registered in the GPU table");
        assert_eq!(
            runtime
                .sync_frame_entry(&frame, key.material_instance_uid, 0, 1)
                .unwrap(),
            Some(handle)
        );
        assert_ne!(handle.index, 0);
        let first = runtime.flush(&device, &queue).unwrap();
        assert_eq!(first.param_upload_bytes, 64 * 16);
        assert_eq!(first.material_upload_bytes, 16);
        assert_eq!(first.material_count, 1);
        assert!(first.param_arena_growths > 0);
        assert_eq!(runtime.flush(&device, &queue).unwrap().uploads_bytes(), 0);

        // A camera-only frame does not invoke sync_graph and causes no work.
        for _ in 0..3 {
            assert_eq!(runtime.flush(&device, &queue).unwrap().uploads_bytes(), 0);
            assert_eq!(runtime.material_id_of(key), Some(handle));
        }

        let mut overrides = BTreeMap::new();
        overrides.insert("value_063".to_string(), SgParamValue::Scalar(0.91));
        let (same_id, _) = runtime
            .sync_graph(key, &graph, &overrides, &mut |_| None, 0, 2)
            .unwrap();
        assert_eq!(same_id, handle);
        let one = runtime.flush(&device, &queue).unwrap();
        assert_eq!(one.param_upload_bytes, 16);
        assert_eq!(one.material_upload_bytes, 0);

        // Change the graph's shape: material handle stays stable, while the
        // parameter block relocates and the table receives one 16B update.
        let old_base = runtime.materials.get(handle).unwrap().param_base;
        graph.params.push(scalar("value_064"));
        let (same_id, _) = runtime
            .sync_graph(key, &graph, &overrides, &mut |_| None, 0, 3)
            .unwrap();
        assert_eq!(same_id, handle);
        let new_base = runtime.materials.get(handle).unwrap().param_base;
        assert_ne!(old_base, new_base);
        let layout_changed = runtime.flush(&device, &queue).unwrap();
        assert_eq!(layout_changed.material_upload_bytes, 16);
        // Growth recreates the buffer: both still-live allocations must be
        // uploaded before the previous submission's GPU completion.
        assert!(layout_changed.recreated_param_buffer);
        assert_eq!(layout_changed.param_upload_bytes, (64 + 65) * 16);

        // No reclaim until the GPU has completed the writer submission.
        runtime.collect_completed(2).unwrap();
        assert_eq!(runtime.arena_stats().allocated_blocks, 2);
        runtime.collect_completed(3).unwrap();
        assert_eq!(runtime.arena_stats().allocated_blocks, 1);
        runtime.retire_material(key, 4);
        runtime.collect_completed(4).unwrap();
        assert_eq!(runtime.arena_stats().allocated_blocks, 0);
        assert_eq!(runtime.materials.stats().material_count, 0);

        // Only one non-null ID fits this table. Exhaustion cannot leave an
        // orphaned parameter block or disturb the first material.
        runtime.materials = SgGpuMaterialTable::new(32, 32).unwrap();
        let (first, _) = runtime
            .sync_graph(key, &graph, &empty, &mut |_| None, 0, 5)
            .unwrap();
        let rejected = SgMaterialParameterKey {
            material_instance_uid: 777,
            ..key
        };
        let before = runtime.blocks.arena.stats().used_rows;
        assert!(
            runtime
                .sync_graph(rejected, &graph, &empty, &mut |_| None, 0, 6)
                .is_err()
        );
        assert_eq!(runtime.blocks.arena.stats().used_rows, before);
        assert!(runtime.blocks.get(rejected).is_none());
        assert_eq!(runtime.material_id_of(key), Some(first));
    }
}
