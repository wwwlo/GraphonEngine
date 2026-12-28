//! Persistent GPU material indirection for Shader Graph parameter blocks.
//!
//! The instance contains a stable MaterialId (not a parameter hash). One
//! material-table row points to the arena allocation; changing a value does
//! not require touching instances or draw buckets.

use std::collections::HashMap;
use std::ops::Range;

use super::{SgMaterialParameterKey, SgParameterBlock};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(C)]
pub struct SgGpuMaterialRecord {
    pub param_base: u32,
    pub param_count: u32,
    pub layout_id: u32,
    pub flags: u32,
}

impl SgGpuMaterialRecord {
    pub fn from_block(block: SgParameterBlock, flags: u32) -> Self {
        Self {
            param_base: block.allocation.base_row,
            param_count: block.allocation.row_count,
            // Shader variants compile their own offsets. The low 32 bits
            // are an optional GPU diagnostics fingerprint, not a lookup key.
            layout_id: block.layout_id.0 as u32,
            flags,
        }
    }

    pub fn into_bytes(self) -> [u8; 16] {
        let mut bytes = [0; 16];
        for (index, word) in [
            self.param_base,
            self.param_count,
            self.layout_id,
            self.flags,
        ]
        .iter()
        .enumerate()
        {
            bytes[index * 4..index * 4 + 4].copy_from_slice(&word.to_le_bytes());
        }
        bytes
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SgGpuMaterialHandle {
    pub index: u32,
    pub generation: u32,
}

/// A 32-bit MaterialId is encoded as f32 in Object.params5.w without
/// increasing the existing 336-byte Object stride. Positive values still
/// pass the legacy shadow-culling predicate (> 0.5); zero means non-SG.
/// IEEE-754 f32 represents every integer in this closed range exactly.
pub const SG_MAX_EXACT_OBJECT_MATERIAL_ID: u32 = 1 << 24;

impl SgGpuMaterialHandle {
    pub fn to_object_flag(self) -> Result<f32, String> {
        if self.index == 0 || self.index > SG_MAX_EXACT_OBJECT_MATERIAL_ID {
            return Err(format!(
                "Shader Graph MaterialId {} cannot be represented exactly in Object.params5.w",
                self.index
            ));
        }
        Ok(self.index as f32)
    }
}

/// Decoding is intentionally strict. The shader may use u32(value)
/// after the CPU validates it; arbitrary NaN, negative or fractional flags
/// must not enter the GPU Material Table indexing path.
pub fn sg_material_id_from_object_flag(flag: f32) -> Option<u32> {
    if !flag.is_finite() || !(1.0..=SG_MAX_EXACT_OBJECT_MATERIAL_ID as f32).contains(&flag) {
        return None;
    }
    let id = flag as u32;
    (id as f32 == flag).then_some(id)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SgGpuMaterialTableStats {
    pub material_count: usize,
    pub dirty_bytes: u64,
    pub upload_bytes: u64,
    pub reuses: u64,
    pub growths: u64,
}

#[derive(Clone, Copy)]
struct MaterialSlot {
    generation: u32,
}

/// Zero index is reserved for invalid/missing material. A material that is
/// shared by many instances owns exactly one material table slot.
pub struct SgGpuMaterialTable {
    rows: Vec<SgGpuMaterialRecord>,
    max_rows: u32,
    slots: HashMap<u32, MaterialSlot>,
    keys: HashMap<SgMaterialParameterKey, SgGpuMaterialHandle>,
    free_ids: Vec<(u32, u32)>,
    next_unused: u32,
    retired_ids: Vec<(u64, SgGpuMaterialHandle)>,
    dirty: Vec<Range<u32>>,
    stats: SgGpuMaterialTableStats,
}

impl SgGpuMaterialTable {
    pub fn new(initial_bytes: u64, max_storage_binding_bytes: u64) -> Result<Self, String> {
        let max_rows = (max_storage_binding_bytes / 16).min(u64::from(u32::MAX)) as u32;
        if max_rows < 2 {
            return Err("Shader Graph GPU material table requires at least two records".into());
        }
        let initial_rows = (initial_bytes.div_ceil(16)).max(2).min(u64::from(max_rows)) as u32;
        let mut rows = Vec::new();
        rows.try_reserve_exact(initial_rows as usize)
            .map_err(|error| format!("unable to reserve Shader Graph material table: {error}"))?;
        rows.resize(initial_rows as usize, SgGpuMaterialRecord::default());
        Ok(Self {
            rows,
            max_rows,
            slots: HashMap::new(),
            keys: HashMap::new(),
            free_ids: Vec::new(),
            next_unused: 1,
            retired_ids: Vec::new(),
            dirty: Vec::new(),
            stats: SgGpuMaterialTableStats::default(),
        })
    }

    pub fn records(&self) -> &[SgGpuMaterialRecord] {
        &self.rows
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.rows.len() as u64 * 16
    }

    pub fn stats(&self) -> SgGpuMaterialTableStats {
        self.stats.clone()
    }

    pub fn find(&self, key: SgMaterialParameterKey) -> Option<SgGpuMaterialHandle> {
        self.keys.get(&key).copied()
    }

    pub fn get(&self, handle: SgGpuMaterialHandle) -> Option<SgGpuMaterialRecord> {
        let slot = self.slots.get(&handle.index)?;
        (slot.generation == handle.generation).then(|| self.rows[handle.index as usize])
    }

    fn extend(&mut self, needed: u32) -> Result<(), String> {
        let current = u32::try_from(self.rows.len())
            .map_err(|_| "Shader Graph material table index overflow".to_string())?;
        let required = current
            .checked_add(needed)
            .ok_or_else(|| "Shader Graph material table index overflow".to_string())?;
        if required > self.max_rows {
            return Err(format!(
                "Shader Graph GPU material table exhausted: requested {} bytes, capacity {} bytes, GPU limit {} bytes",
                u64::from(needed) * 16,
                self.capacity_bytes(),
                u64::from(self.max_rows) * 16
            ));
        }
        let next = required.max(current.saturating_mul(2)).min(self.max_rows);
        self.rows
            .try_reserve_exact((next - current) as usize)
            .map_err(|error| format!("unable to grow Shader Graph material table: {error}"))?;
        self.rows
            .resize(next as usize, SgGpuMaterialRecord::default());
        self.stats.growths += 1;
        Ok(())
    }

    /// Reserve room first, before a caller publishes a forward reference in
    /// another table. A failed capacity check consumes no material ID.
    pub(super) fn reserve_for(&mut self, key: SgMaterialParameterKey) -> Result<(), String> {
        if !self.keys.contains_key(&key)
            && self.free_ids.is_empty()
            && self.next_unused >= self.rows.len() as u32
        {
            self.extend(1)?;
        }
        Ok(())
    }

    /// The caller must pass a stable material instance key, regardless of
    /// value hash. Existing MaterialId stays unchanged on any value update.
    pub fn ensure(
        &mut self,
        key: SgMaterialParameterKey,
        block: SgParameterBlock,
        flags: u32,
    ) -> Result<SgGpuMaterialHandle, String> {
        self.reserve_for(key)?;
        let record = SgGpuMaterialRecord::from_block(block, flags);
        if let Some(handle) = self.keys.get(&key).copied() {
            if self.rows[handle.index as usize] != record {
                self.rows[handle.index as usize] = record;
                self.dirty.push(handle.index..handle.index + 1);
            }
            return Ok(handle);
        }
        let handle = if let Some((index, generation)) = self.free_ids.pop() {
            self.stats.reuses += 1;
            SgGpuMaterialHandle { index, generation }
        } else {
            // Monotonic index allocation avoids O(n²) material registration
            // and never reuses a retired ID before its GPU submission completes.
            let index = self.next_unused;
            self.next_unused = index
                .checked_add(1)
                .ok_or_else(|| "Shader Graph GPU MaterialId space exhausted".to_string())?;
            SgGpuMaterialHandle {
                index,
                generation: 1,
            }
        };
        self.slots.insert(
            handle.index,
            MaterialSlot {
                generation: handle.generation,
            },
        );
        self.keys.insert(key, handle);
        self.rows[handle.index as usize] = record;
        self.dirty.push(handle.index..handle.index + 1);
        self.stats.material_count += 1;
        Ok(handle)
    }

    pub fn retire(&mut self, key: SgMaterialParameterKey, submission_serial: u64) {
        if let Some(handle) = self.keys.remove(&key) {
            self.slots.remove(&handle.index);
            self.retired_ids.push((submission_serial, handle));
            self.stats.material_count -= 1;
        }
    }

    pub fn collect_completed(&mut self, completed_submission_serial: u64) {
        let mut pending = Vec::new();
        for (serial, handle) in self.retired_ids.drain(..) {
            if serial <= completed_submission_serial {
                self.rows[handle.index as usize] = SgGpuMaterialRecord::default();
                self.dirty.push(handle.index..handle.index + 1);
                if let Some(generation) = handle.generation.checked_add(1) {
                    self.free_ids.push((handle.index, generation));
                }
            } else {
                pending.push((serial, handle));
            }
        }
        self.retired_ids = pending;
    }

    /// Dirty row groups are uploaded at most once per flush.
    pub fn take_dirty_ranges(&mut self) -> Vec<Range<u32>> {
        let mut ranges = std::mem::take(&mut self.dirty);
        ranges.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<Range<u32>> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut() {
                if range.start <= last.end {
                    last.end = last.end.max(range.end);
                    continue;
                }
            }
            merged.push(range);
        }
        self.stats.dirty_bytes = 0;
        merged
    }

    pub fn live_ranges(&self) -> Vec<Range<u32>> {
        let mut ranges: Vec<_> = self.slots.keys().map(|&index| index..index + 1).collect();
        ranges.sort_unstable_by_key(|r| r.start);
        let mut merged: Vec<Range<u32>> = Vec::new();
        for range in ranges {
            if let Some(last) = merged.last_mut() {
                if range.start <= last.end {
                    last.end = last.end.max(range.end);
                    continue;
                }
            }
            merged.push(range);
        }
        merged
    }

    pub fn note_uploaded(&mut self, bytes: u64) {
        self.stats.upload_bytes = bytes;
    }
}

pub struct SgGpuMaterialBuffer {
    buffer: wgpu::Buffer,
    capacity_bytes: u64,
    needs_full_upload: bool,
    async_shared: bool,
}

impl SgGpuMaterialBuffer {
    pub fn new(device: &wgpu::Device, table: &SgGpuMaterialTable, async_shared: bool) -> Self {
        let capacity_bytes = table.capacity_bytes();
        let buffer = graphon_gfx::create_buffer_with_sharing(
            device,
            &wgpu::BufferDescriptor {
                label: Some("Shader Graph GPU material table"),
                size: capacity_bytes,
                usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                mapped_at_creation: false,
            },
            async_shared,
        );
        Self {
            buffer,
            capacity_bytes,
            needs_full_upload: true,
            async_shared,
        }
    }

    pub fn buffer(&self) -> &wgpu::Buffer {
        &self.buffer
    }

    /// Call in the render upload phase, before making bind groups or encoding
    /// draws; on growth, the caller must rebuild bind groups for new backing.
    pub fn flush(
        &mut self,
        device: &wgpu::Device,
        table: &mut SgGpuMaterialTable,
        mut upload: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(u64, bool), String> {
        let bytes = table.capacity_bytes();
        let limits = device.limits();
        if bytes > limits.max_buffer_size
            || bytes > u64::from(limits.max_storage_buffer_binding_size)
        {
            return Err(format!(
                "Shader Graph GPU material table exceeds device limit: {} bytes, binding {} bytes, buffer {} bytes",
                bytes, limits.max_storage_buffer_binding_size, limits.max_buffer_size,
            ));
        }
        let reallocated = bytes != self.capacity_bytes;
        if reallocated {
            self.buffer = graphon_gfx::create_buffer_with_sharing(
                device,
                &wgpu::BufferDescriptor {
                    label: Some("Shader Graph grown GPU material table"),
                    size: bytes,
                    usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                },
                self.async_shared,
            );
            self.capacity_bytes = bytes;
        }
        let ranges = if self.needs_full_upload || reallocated {
            table.take_dirty_ranges();
            table.live_ranges()
        } else {
            table.take_dirty_ranges()
        };
        self.needs_full_upload = false;
        let mut uploaded = 0u64;
        for range in ranges {
            let bytes: Vec<u8> = table.records()[range.start as usize..range.end as usize]
                .iter()
                .flat_map(|row| row.into_bytes())
                .collect();
            upload(&self.buffer, u64::from(range.start) * 16, &bytes);
            uploaded += bytes.len() as u64;
        }
        table.note_uploaded(uploaded);
        Ok((uploaded, reallocated))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::{SgParameterAllocation, SgParameterHandle, SgParameterLayoutId};

    fn material(key: u64) -> SgMaterialParameterKey {
        SgMaterialParameterKey {
            graph_uid: 42,
            material_instance_uid: key,
        }
    }

    fn block(base_row: u32, layout: u64) -> SgParameterBlock {
        SgParameterBlock {
            layout_id: SgParameterLayoutId(layout),
            handle: SgParameterHandle {
                id: base_row,
                generation: 1,
            },
            allocation: SgParameterAllocation {
                base_row,
                row_count: 7,
                generation: 1,
            },
            value_hash: 0,
        }
    }

    #[test]
    fn object_material_id_preserves_shadow_flag_and_exact_integer() {
        for index in [1u32, 7, 255, 65_535, 16_777_216] {
            let handle = SgGpuMaterialHandle {
                index,
                generation: 1,
            };
            let encoded = handle.to_object_flag().unwrap();
            assert!(
                encoded > 0.5,
                "SG shadow culling must still recognize this object"
            );
            assert_eq!(sg_material_id_from_object_flag(encoded), Some(index));
        }
        assert!(
            SgGpuMaterialHandle {
                index: 0,
                generation: 1
            }
            .to_object_flag()
            .is_err()
        );
        assert!(
            SgGpuMaterialHandle {
                index: 16_777_217,
                generation: 1
            }
            .to_object_flag()
            .is_err()
        );
        for value in [0.0, -1.0, 0.75, f32::NAN, f32::INFINITY] {
            assert_eq!(sg_material_id_from_object_flag(value), None);
        }
    }

    #[test]
    fn stable_ids_on_dynamic_changes_and_no_dirty_upload_for_identical_values() {
        let mut table = SgGpuMaterialTable::new(32, 4096).unwrap();
        let first = table.ensure(material(1), block(17, 7), 5).unwrap();
        assert_ne!(first.index, 0);
        table.take_dirty_ranges();
        assert_eq!(table.ensure(material(1), block(17, 7), 5).unwrap(), first);
        assert!(table.take_dirty_ranges().is_empty());
        assert_eq!(table.ensure(material(1), block(21, 7), 5).unwrap(), first);
        assert_eq!(
            table.take_dirty_ranges(),
            vec![first.index..first.index + 1]
        );
        assert_eq!(table.get(first).unwrap().param_base, 21);
    }

    #[test]
    fn retired_ids_never_reuse_before_gpu_completion() {
        let mut table = SgGpuMaterialTable::new(32, 4096).unwrap();
        let a = table.ensure(material(1), block(0, 7), 0).unwrap();
        table.retire(material(1), 22);
        let b = table.ensure(material(2), block(1, 7), 0).unwrap();
        assert_ne!(a.index, b.index);
        table.collect_completed(21);
        assert!(table.get(a).is_none());
        table.collect_completed(22);
        let c = table.ensure(material(3), block(2, 7), 0).unwrap();
        assert_eq!(a.index, c.index);
        assert_ne!(a.generation, c.generation);
        assert!(table.get(a).is_none());
    }

    #[test]
    fn many_materials_with_one_layout_share_table_without_fixed_capacity() {
        let mut table = SgGpuMaterialTable::new(32, 16 * 1024).unwrap();
        for i in 0..1000 {
            let handle = table
                .ensure(material(i), block(i as u32 * 2, 7), 0)
                .unwrap();
            assert_eq!(table.get(handle).unwrap().param_base, i as u32 * 2);
        }
        assert_eq!(table.stats().material_count, 1000);
        assert!(table.stats().growths > 0);
        assert!(table.capacity_bytes() >= 16 * 1001);
        let ranges = table.take_dirty_ranges();
        assert_eq!(ranges, vec![1..1001]);
    }
}
