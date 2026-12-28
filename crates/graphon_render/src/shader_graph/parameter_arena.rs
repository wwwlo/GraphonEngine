//! Persistent, densely packed Shader Graph parameter layouts and CPU-side arena.
//! Offsets are measured in 16-byte vec4 rows; GPU storage is a single buffer.
//! An allocation handle is generational, so retired blocks cannot be reused
//! through stale snapshot references.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use super::{SgParam, SgParamType, SgParamValue, ShaderGraph};

const ROW_BYTES: u64 = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SgParameterLayoutId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SgParameterLayoutEntry {
    pub name: String,
    pub offset: u32,
    pub rows: u32,
    pub ty: SgParamType,
    pub texture_transform_offset: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SgParameterLayout {
    pub id: SgParameterLayoutId,
    pub row_count: u32,
    pub entries: Vec<SgParameterLayoutEntry>,
    pub const_offset: u32,
    pub const_rows: u32,
}

// A collapsed editor group must not change the packed offsets: codegen sees
// the flattened graph. The common already-flat case needs no graph clone.
fn storage_constants(graph: &ShaderGraph) -> Vec<(u64, &'static str, [f32; 4])> {
    if graph.subgraphs.is_empty() {
        graph.buffered_consts()
    } else {
        super::flatten(graph).buffered_consts()
    }
}

impl SgParameterLayout {
    /// Compile from declarations, never from their values. Sorting the
    /// declarations here also covers unsaved graphs in the editor.
    pub fn compile(graph: &ShaderGraph) -> Result<Self, String> {
        let mut declarations: Vec<&SgParam> =
            graph.params.iter().filter(|p| !p.is_static).collect();
        declarations.sort_by(|a, b| a.name.cmp(&b.name));
        let mut layout_bytes = Vec::new();
        let mut entries = Vec::with_capacity(declarations.len());
        let mut offset = 0u32;
        let mut previous: Option<&str> = None;
        for param in declarations {
            if previous == Some(param.name.as_str()) {
                return Err(format!("duplicate Shader Graph parameter: {}", param.name));
            }
            previous = Some(&param.name);
            let count = u32::from(param.count.unwrap_or(1));
            if count == 0 {
                return Err(format!("parameter {} has zero elements", param.name));
            }
            if param.count.is_some() && param.default.ty() != SgParamType::Scalar {
                return Err(format!(
                    "only scalar parameter arrays are supported: {}",
                    param.name
                ));
            }
            let is_texture = param.default.ty() == SgParamType::Texture;
            let rows = count
                .checked_add(u32::from(is_texture))
                .ok_or_else(|| format!("parameter {} row count overflow", param.name))?;
            let next = offset
                .checked_add(rows)
                .ok_or_else(|| "Shader Graph parameter layout exceeds u32 offsets".to_string())?;
            layout_bytes.extend_from_slice(param.name.as_bytes());
            layout_bytes.push(0);
            layout_bytes.extend_from_slice(format!("{:?}", param.default.ty()).as_bytes());
            layout_bytes.push(0);
            layout_bytes.extend_from_slice(&count.to_le_bytes());
            entries.push(SgParameterLayoutEntry {
                name: param.name.clone(),
                offset,
                rows,
                ty: param.default.ty(),
                texture_transform_offset: is_texture.then_some(offset + 1),
            });
            offset = next;
        }
        let buffered_consts = storage_constants(graph);
        let const_rows = u32::try_from(buffered_consts.len())
            .map_err(|_| "too many Shader Graph buffered constants".to_string())?;
        for (id, suffix, _) in &buffered_consts {
            layout_bytes.extend_from_slice(&id.to_le_bytes());
            layout_bytes.extend_from_slice(suffix.as_bytes());
            layout_bytes.push(0);
        }
        let row_count = offset
            .checked_add(const_rows)
            .ok_or_else(|| "Shader Graph parameter layout exceeds u32 offsets".to_string())?;
        layout_bytes.extend_from_slice(&const_rows.to_le_bytes());
        Ok(Self {
            id: SgParameterLayoutId(crate::hash::fnv1a(&layout_bytes)),
            entries,
            row_count,
            const_offset: offset,
            const_rows,
        })
    }

    pub fn bytes(&self) -> u64 {
        u64::from(self.row_count) * ROW_BYTES
    }

    /// Pack values into contiguous GPU rows according to this layout.
    ///
    /// The graph's declaration order does not affect the resulting bytes.
    /// Static parameters are not allocated. Texture UV transforms follow
    /// their texture's descriptor row instead of a fixed transform region.
    pub fn pack_values(
        &self,
        graph: &ShaderGraph,
        overrides: &BTreeMap<String, SgParamValue>,
        resolve_texture: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
    ) -> Result<(Vec<[f32; 4]>, Vec<String>, u64), String> {
        self.pack_values_with_texture_identities(
            graph,
            overrides,
            resolve_texture,
            &mut |_, _, _| None,
        )
    }

    /// Pack native resource identities exactly as the production SG8 page does.
    pub fn pack_values_with_texture_identities(
        &self,
        graph: &ShaderGraph,
        overrides: &BTreeMap<String, SgParamValue>,
        resolve_texture: &mut dyn FnMut(&str) -> Option<(u32, bool)>,
        lookup: &mut dyn FnMut(u32, bool, bool) -> Option<u64>,
    ) -> Result<(Vec<[f32; 4]>, Vec<String>, u64), String> {
        let texture_params = super::params::typed_texture_parameters(graph);
        let expected = Self::compile(graph)?;
        if *self != expected {
            return Err("Shader Graph parameter layout changed during packing".into());
        }
        let mut rows = vec![[0.0; 4]; self.row_count as usize];
        let mut missing = Vec::new();
        for parameter in graph.params.iter().filter(|p| !p.is_static) {
            let entry = self.entry(&parameter.name).ok_or_else(|| {
                format!("parameter {} not found in compiled layout", parameter.name)
            })?;
            let start = entry.offset as usize;
            if let Some(count) = parameter.count {
                for index in 0..usize::try_from(count).unwrap_or(usize::MAX) {
                    let key = format!("{}[{}]", parameter.name, index);
                    let value = overrides
                        .get(&key)
                        .and_then(|v| match v {
                            SgParamValue::Scalar(v) => Some(*v),
                            _ => None,
                        })
                        .or_else(|| parameter.array_defaults.get(index).copied())
                        .unwrap_or(0.0);
                    rows[start + index][0] = value;
                }
                continue;
            }
            let value = overrides.get(&parameter.name).unwrap_or(&parameter.default);
            let row = &mut rows[start];
            match value {
                SgParamValue::Scalar(value) => row[0] = *value,
                SgParamValue::Int(value) => row[0] = value.0 as f32,
                SgParamValue::Bool(value) => row[0] = if *value { 1.0 } else { 0.0 },
                SgParamValue::Vec2(value) => row[..2].copy_from_slice(value),
                SgParamValue::Vec3(value) => row[..3].copy_from_slice(value),
                SgParamValue::Color(value) => *row = *value,
                SgParamValue::Texture(value) => {
                    super::params::write_texture_row(
                        row,
                        &parameter.name,
                        &value.path,
                        resolve_texture,
                        &texture_params,
                        lookup,
                        true,
                        &mut missing,
                    );
                    let offset = entry.texture_transform_offset.ok_or_else(|| {
                        format!("texture {} has no UV transform row", parameter.name)
                    })?;
                    rows[offset as usize] = [
                        value.tiling[0],
                        value.tiling[1],
                        value.offset[0],
                        value.offset[1],
                    ];
                }
            }
        }
        for (index, (_, _, values)) in storage_constants(graph).into_iter().enumerate() {
            rows[self.const_offset as usize + index] = values;
        }
        let bytes = rows
            .iter()
            .flat_map(|row| row.iter().flat_map(|v| v.to_bits().to_le_bytes()))
            .collect::<Vec<_>>();
        let value_hash = crate::hash::fnv1a(&bytes);
        Ok((rows, missing, value_hash))
    }

    pub fn entry(&self, name: &str) -> Option<&SgParameterLayoutEntry> {
        self.entries
            .binary_search_by(|entry| entry.name.as_str().cmp(name))
            .ok()
            .map(|index| &self.entries[index])
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SgParameterHandle {
    pub id: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SgParameterAllocation {
    pub base_row: u32,
    pub row_count: u32,
    pub generation: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct SgParameterBlock {
    pub layout_id: SgParameterLayoutId,
    pub handle: SgParameterHandle,
    pub allocation: SgParameterAllocation,
    pub value_hash: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SgParameterArenaStats {
    pub allocated_blocks: usize,
    pub used_rows: u32,
    pub capacity_rows: u32,
    pub growths: u64,
    pub reused_ranges: u64,
    pub allocated_handles: u64,
}

#[derive(Clone, Copy)]
struct Block {
    base: u32,
    rows: u32,
    generation: u32,
}

/// Backing store and allocator for a growable GPU storage buffer. The upload
/// consumer reads dirty byte intervals and recreates its buffer if the
/// capacity changes. This type does not allocate GPU resources per material.
pub struct SgParameterArena {
    rows: Vec<[f32; 4]>,
    max_rows: u32,
    free: BTreeMap<u32, u32>,
    blocks: HashMap<u32, Block>,
    retired_ids: Vec<(u32, u32)>,
    next_id: u32,
    dirty: Vec<Range<u32>>,
    stats: SgParameterArenaStats,
}

impl SgParameterArena {
    pub fn new(initial_bytes: u64, max_storage_binding_bytes: u64) -> Result<Self, String> {
        let max_rows = (max_storage_binding_bytes / ROW_BYTES).min(u64::from(u32::MAX)) as u32;
        if max_rows == 0 {
            return Err("Shader Graph GPU storage binding cannot hold a vec4".into());
        }
        let initial_rows = (initial_bytes.div_ceil(ROW_BYTES)).clamp(1, u64::from(max_rows)) as u32;
        let mut free = BTreeMap::new();
        free.insert(0, initial_rows);
        Ok(Self {
            rows: vec![[0.0; 4]; initial_rows as usize],
            max_rows,
            free,
            blocks: HashMap::new(),
            retired_ids: Vec::new(),
            next_id: 1,
            dirty: Vec::new(),
            stats: SgParameterArenaStats {
                capacity_rows: initial_rows,
                ..Default::default()
            },
        })
    }

    pub fn stats(&self) -> SgParameterArenaStats {
        self.stats
    }

    pub fn capacity_bytes(&self) -> u64 {
        self.rows.len() as u64 * ROW_BYTES
    }

    pub fn gpu_rows(&self) -> &[[f32; 4]] {
        &self.rows
    }

    /// The arena never silently truncates a block. Growth is geometrical
    /// and bounded by the actual storage buffer binding size.
    fn reserve(&mut self, requested_rows: u32) -> Result<(), String> {
        let current = self.stats.capacity_rows;
        // An existing free tail coalesces with the new rows; only grow by
        // the additional contiguous rows the allocation actually needs.
        let tail = self
            .free
            .last_key_value()
            .filter(|(base, length)| **base + **length == current)
            .map_or(0, |(_, length)| *length);
        let minimum = current
            .checked_add(requested_rows.saturating_sub(tail))
            .ok_or_else(|| "Shader Graph parameter arena offset overflow".to_string())?;
        if minimum > self.max_rows {
            return Err(format!(
                "Shader Graph parameter arena exhausted: requested {} bytes, capacity {} bytes, GPU limit {} bytes",
                u64::from(requested_rows) * ROW_BYTES,
                self.capacity_bytes(),
                u64::from(self.max_rows) * ROW_BYTES
            ));
        }
        let doubled = current.saturating_mul(2);
        let capacity = minimum.max(doubled).min(self.max_rows);
        self.rows.resize(capacity as usize, [0.0; 4]);
        self.insert_free(current, capacity - current);
        self.stats.capacity_rows = capacity;
        self.stats.growths += 1;
        Ok(())
    }

    fn insert_free(&mut self, base: u32, length: u32) {
        if length == 0 {
            return;
        }
        let mut start = base;
        let mut end = base + length;
        if let Some((&previous, &size)) = self.free.range(..=base).next_back() {
            if previous + size == base {
                start = previous;
                self.free.remove(&previous);
            }
        }
        if let Some((&next, &size)) = self.free.range(base..).next() {
            if next == end {
                end += size;
                self.free.remove(&next);
            }
        }
        self.free.insert(start, end - start);
    }

    pub fn allocate(&mut self, row_count: u32) -> Result<SgParameterHandle, String> {
        if row_count == 0 {
            return Err("cannot allocate an empty Shader Graph parameter block".into());
        }
        let candidate = self
            .free
            .iter()
            .find(|(_, length)| **length >= row_count)
            .map(|(&start, &length)| (start, length));
        if candidate.is_none() {
            self.reserve(row_count)?;
        }
        let (base, size) = self
            .free
            .iter()
            .find(|(_, length)| **length >= row_count)
            .map(|(&start, &length)| (start, length))
            .ok_or_else(|| "Shader Graph arena allocator failed after growth".to_string())?;
        self.free.remove(&base);
        if size > row_count {
            self.free.insert(base + row_count, size - row_count);
        }
        if candidate.is_some() {
            self.stats.reused_ranges += 1;
        }
        // Recycled storage must not leak the previous material's parameters.
        for row in &mut self.rows[base as usize..(base + row_count) as usize] {
            if row.iter().any(|value| value.to_bits() != 0) {
                *row = [0.0; 4];
                self.dirty.push(base..base + row_count);
            }
        }
        let handle = if let Some((id, generation)) = self.retired_ids.pop() {
            SgParameterHandle { id, generation }
        } else {
            let id = self.next_id;
            self.next_id = self
                .next_id
                .checked_add(1)
                .ok_or_else(|| "Shader Graph parameter handle space exhausted".to_string())?;
            SgParameterHandle { id, generation: 1 }
        };
        self.blocks.insert(
            handle.id,
            Block {
                base,
                rows: row_count,
                generation: handle.generation,
            },
        );
        self.stats.allocated_blocks += 1;
        self.stats.used_rows += row_count;
        self.stats.allocated_handles += 1;
        Ok(handle)
    }

    pub fn allocate_block(
        &mut self,
        layout: &SgParameterLayout,
        values: &[[f32; 4]],
        value_hash: u64,
    ) -> Result<SgParameterBlock, String> {
        if values.len() != layout.row_count as usize {
            return Err("Shader Graph parameter block layout size mismatch".into());
        }
        let handle = self.allocate(layout.row_count.max(1))?;
        if let Err(error) = self.write(handle, 0, values) {
            let _ = self.free(handle);
            return Err(error);
        }
        Ok(SgParameterBlock {
            layout_id: layout.id,
            handle,
            allocation: self.resolve(handle).expect("allocation is live"),
            value_hash,
        })
    }

    pub fn update_block(
        &mut self,
        block: &mut SgParameterBlock,
        layout: &SgParameterLayout,
        values: &[[f32; 4]],
        value_hash: u64,
    ) -> Result<(), String> {
        if block.layout_id != layout.id || values.len() != layout.row_count as usize {
            return Err(
                "Shader Graph parameter block needs reallocation after layout change".into(),
            );
        }
        self.write(block.handle, 0, values)?;
        block.value_hash = value_hash;
        Ok(())
    }

    pub fn resolve(&self, handle: SgParameterHandle) -> Option<SgParameterAllocation> {
        let block = self.blocks.get(&handle.id)?;
        if block.generation != handle.generation {
            return None;
        }
        Some(SgParameterAllocation {
            base_row: block.base,
            row_count: block.rows,
            generation: block.generation,
        })
    }

    pub fn free(&mut self, handle: SgParameterHandle) -> Result<(), String> {
        let allocation = self
            .resolve(handle)
            .ok_or_else(|| "stale Shader Graph parameter handle".to_string())?;
        self.blocks.remove(&handle.id);
        self.insert_free(allocation.base_row, allocation.row_count);
        if handle.generation < u32::MAX {
            self.retired_ids.push((handle.id, handle.generation + 1));
        }
        self.stats.used_rows -= allocation.row_count;
        self.stats.allocated_blocks -= 1;
        Ok(())
    }

    /// Update selected rows without copying the rest of the arena.
    /// Unchanged rows do not generate GPU upload traffic.
    pub fn write(
        &mut self,
        handle: SgParameterHandle,
        local_row: u32,
        values: &[[f32; 4]],
    ) -> Result<(), String> {
        let block = self
            .resolve(handle)
            .ok_or_else(|| "stale Shader Graph parameter handle".to_string())?;
        let len = u32::try_from(values.len())
            .map_err(|_| "Shader Graph parameter update exceeds address space".to_string())?;
        let end = local_row
            .checked_add(len)
            .ok_or_else(|| "Shader Graph parameter update offset overflow".to_string())?;
        if end > block.row_count {
            return Err(format!(
                "Shader Graph parameter update out of bounds: {end} > {}",
                block.row_count
            ));
        }
        for (i, value) in values.iter().enumerate() {
            let row = block.base_row as usize + local_row as usize + i;
            if self.rows[row]
                .iter()
                .zip(value)
                .any(|(a, b)| a.to_bits() != b.to_bits())
            {
                self.rows[row] = *value;
                self.dirty.push(row as u32..row as u32 + 1);
            }
        }
        Ok(())
    }

    /// Consecutive row intervals are merged, so one scalar edit uploads
    /// 16 bytes rather than the entire parameter store.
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
        merged
    }

    /// On GPU buffer recreation the new buffer requires a full transfer of
    /// all active allocations. Return a union of those live ranges.
    pub fn live_ranges(&self) -> Vec<Range<u32>> {
        let mut ranges: Vec<_> = self
            .blocks
            .values()
            .map(|b| b.base..b.base + b.rows)
            .collect();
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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SgMaterialParameterKey {
    pub graph_uid: u64,
    pub material_instance_uid: u64,
}

/// Persistent material-to-block registry. The key must be stable across value
/// edits (it must NOT be the value hash or the current draw-bucket key).
/// Retired blocks remain live until the renderer reports GPU completion.
pub struct SgParameterBlockCache {
    pub arena: SgParameterArena,
    live: HashMap<SgMaterialParameterKey, SgParameterBlock>,
    retired: Vec<(u64, SgParameterHandle)>,
}

impl SgParameterBlockCache {
    pub fn new(initial_bytes: u64, max_storage_binding_bytes: u64) -> Result<Self, String> {
        Ok(Self {
            arena: SgParameterArena::new(initial_bytes, max_storage_binding_bytes)?,
            live: HashMap::new(),
            retired: Vec::new(),
        })
    }

    pub fn get(&self, key: SgMaterialParameterKey) -> Option<SgParameterBlock> {
        self.live.get(&key).copied()
    }

    /// Keep a GPU handle across dynamic value changes. A structural layout
    /// change instead installs a new block and retires the old allocation.
    /// retirement_serial is a monotonically increasing submission sequence.
    pub fn sync(
        &mut self,
        key: SgMaterialParameterKey,
        layout: &SgParameterLayout,
        values: &[[f32; 4]],
        value_hash: u64,
        retirement_serial: u64,
    ) -> Result<SgParameterBlock, String> {
        if let Some(mut old) = self.live.get(&key).copied() {
            if old.layout_id == layout.id {
                if old.value_hash != value_hash {
                    self.arena
                        .update_block(&mut old, layout, values, value_hash)?;
                    self.live.insert(key, old);
                }
                return Ok(old);
            }
        }
        let block = self.arena.allocate_block(layout, values, value_hash)?;
        if let Some(old) = self.live.insert(key, block) {
            self.retired.push((retirement_serial, old.handle));
        }
        Ok(block)
    }

    /// Material or graph deletion retires its GPU block without freeing rows
    /// still reachable by in-flight render snapshots.
    pub fn remove(&mut self, key: SgMaterialParameterKey, retirement_serial: u64) {
        if let Some(old) = self.live.remove(&key) {
            self.retired.push((retirement_serial, old.handle));
        }
    }

    /// completed_serial must come from the actual GPU submission/fence
    /// completion, not the current CPU frame number.
    pub fn collect_completed(&mut self, completed_serial: u64) -> Result<u32, String> {
        let mut freed = 0u32;
        let mut keep = Vec::with_capacity(self.retired.len());
        for (serial, handle) in self.retired.drain(..) {
            if serial <= completed_serial {
                self.arena.free(handle)?;
                freed += 1;
            } else {
                keep.push((serial, handle));
            }
        }
        self.retired = keep;
        Ok(freed)
    }

    pub fn live_count(&self) -> usize {
        self.live.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shader_graph::SgParamValue;

    #[test]
    fn growth_reuses_free_tail_at_binding_limit() {
        let mut arena = SgParameterArena::new(4 * ROW_BYTES, 6 * ROW_BYTES).unwrap();
        let occupied = arena.allocate(1).unwrap();
        let grown = arena.allocate(5).unwrap();
        assert_eq!(arena.resolve(occupied).unwrap().base_row, 0);
        assert_eq!(arena.resolve(grown).unwrap().base_row, 1);
        assert_eq!(arena.capacity_bytes(), 6 * ROW_BYTES);
        assert!(arena.allocate(1).is_err());
    }

    #[test]
    fn allocates_reuses_and_rejects_stale_handles() {
        let mut arena = SgParameterArena::new(64, 4096).unwrap();
        let a = arena.allocate(3).unwrap();
        let base = arena.resolve(a).unwrap().base_row;
        arena.write(a, 0, &[[1.0, 0.0, 0.0, 0.0]]).unwrap();
        assert_eq!(arena.take_dirty_ranges(), vec![base..base + 1]);
        arena.free(a).unwrap();
        let b = arena.allocate(3).unwrap();
        assert_eq!(arena.resolve(b).unwrap().base_row, base);
        assert!(arena.resolve(a).is_none());
        assert_eq!(arena.stats().allocated_blocks, 1);
    }

    #[test]
    fn coalesces_dirty_rows_and_ignores_unchanged_writes() {
        let mut arena = SgParameterArena::new(64, 4096).unwrap();
        let a = arena.allocate(3).unwrap();
        arena.write(a, 0, &[[1.0, 0.0, 0.0, 0.0]; 3]).unwrap();
        assert_eq!(arena.take_dirty_ranges(), vec![0..3]);
        arena.write(a, 1, &[[1.0, 0.0, 0.0, 0.0]]).unwrap();
        assert!(arena.take_dirty_ranges().is_empty());
        arena.write(a, 1, &[[1.2, 0.0, 0.0, 0.0]]).unwrap();
        assert_eq!(arena.take_dirty_ranges(), vec![1..2]);
    }

    #[test]
    fn grows_with_explicit_gpu_limit_and_no_truncation() {
        let mut arena = SgParameterArena::new(16, 16 * 10).unwrap();
        let h = arena.allocate(9).unwrap();
        assert_eq!(arena.resolve(h).unwrap().row_count, 9);
        assert_eq!(arena.stats().growths, 1);
        assert!(arena.allocate(2).unwrap_err().contains("exhausted"));
    }

    #[test]
    fn rejects_out_of_bounds_writes() {
        let mut arena = SgParameterArena::new(256, 4096).unwrap();
        let h = arena.allocate(3).unwrap();
        assert!(arena.write(h, 3, &[[1.0; 4]]).is_err());
    }

    #[test]
    fn deterministic_layout_with_adjacent_texture_transform() {
        let mut graph = ShaderGraph::new_surface("parameter layout");
        graph.params = vec![
            SgParam {
                name: "texture".into(),
                default: SgParamValue::Texture(Default::default()),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "roughness".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                exposed: true,
                options: None,
                range: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            },
        ];
        let a = SgParameterLayout::compile(&graph).unwrap();
        graph.params.reverse();
        graph
            .params
            .iter_mut()
            .find(|p| p.name == "roughness")
            .unwrap()
            .default = SgParamValue::Scalar(0.8);
        let b = SgParameterLayout::compile(&graph).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.entry("roughness").unwrap().offset, 0);
        assert_eq!(
            a.entry("texture").unwrap().texture_transform_offset,
            Some(2)
        );
        assert_eq!(a.row_count, 3);
    }

    fn scalar_param(name: String) -> SgParam {
        SgParam {
            name,
            default: SgParamValue::Scalar(0.25),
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
    fn layout_and_packing_scale_past_16_rows() {
        for count in [17usize, 64, 256] {
            let mut graph = ShaderGraph::new_surface("many parameters");
            graph.params = (0..count)
                .rev()
                .map(|index| scalar_param(format!("value_{index:03}")))
                .collect();
            let layout = SgParameterLayout::compile(&graph).unwrap();
            assert_eq!(layout.row_count, count as u32);
            let mut overrides = BTreeMap::new();
            overrides.insert("value_255".into(), SgParamValue::Scalar(1.0));
            let (values, missing, hash) = layout
                .pack_values(&graph, &overrides, &mut |_| None)
                .unwrap();
            assert!(missing.is_empty());
            assert_eq!(values.len(), count);
            assert_eq!(values[0][0], 0.25);
            if count == 256 {
                assert_eq!(values[255][0], 1.0);
            }
            let mut arena = SgParameterArena::new(16, 1024 * 1024).unwrap();
            let block = arena.allocate_block(&layout, &values, hash).unwrap();
            assert_eq!(block.allocation.row_count, count as u32);
            assert_eq!(
                &arena.gpu_rows()[block.allocation.base_row as usize
                    ..(block.allocation.base_row + count as u32) as usize],
                values.as_slice()
            );
        }
    }

    #[test]
    fn scalar_array_override_and_single_dirty_row() {
        let mut graph = ShaderGraph::new_surface("parameter arrays");
        graph.params = vec![SgParam {
            count: Some(64),
            array_defaults: vec![0.5; 64],
            ..scalar_param("weights".into())
        }];
        let layout = SgParameterLayout::compile(&graph).unwrap();
        assert_eq!(layout.row_count, 64);
        let mut overrides = BTreeMap::new();
        let (values, _, hash) = layout
            .pack_values(&graph, &overrides, &mut |_| None)
            .unwrap();
        let mut arena = SgParameterArena::new(16, 1024 * 1024).unwrap();
        let mut block = arena.allocate_block(&layout, &values, hash).unwrap();
        arena.take_dirty_ranges();
        overrides.insert("weights[63]".into(), SgParamValue::Scalar(0.75));
        let (values, _, hash) = layout
            .pack_values(&graph, &overrides, &mut |_| None)
            .unwrap();
        arena
            .update_block(&mut block, &layout, &values, hash)
            .unwrap();
        assert_eq!(values[63][0], 0.75);
        assert_eq!(
            arena.take_dirty_ranges(),
            vec![block.allocation.base_row + 63..block.allocation.base_row + 64]
        );
        assert_eq!(arena.resolve(block.handle), Some(block.allocation));
    }

    #[test]
    fn texture_uv_transform_follows_its_descriptor_row() {
        let mut graph = ShaderGraph::new_surface("texture parameter");
        graph.params = vec![SgParam {
            name: "texture".into(),
            default: SgParamValue::Texture(crate::shader_graph::SgTexture {
                path: "textures/rust.png".into(),
                tiling: [2.0, 3.0],
                offset: [0.25, 0.5],
            }),
            ..scalar_param("ignored".into())
        }];
        let layout = SgParameterLayout::compile(&graph).unwrap();
        let (values, missing, _) = layout
            .pack_values(&graph, &BTreeMap::new(), &mut |_| Some((19, true)))
            .unwrap();
        assert!(missing.is_empty());
        assert_eq!(layout.row_count, 2);
        assert_eq!(values[0], [19.0, 1.0, 0.0, 0.0]);
        assert_eq!(values[1], [2.0, 3.0, 0.25, 0.5]);
    }

    #[test]
    fn stable_material_handle_across_value_edits_and_safe_hot_reload() {
        let key = SgMaterialParameterKey {
            graph_uid: 42,
            material_instance_uid: 7,
        };
        let mut graph = ShaderGraph::new_surface("persistent material");
        graph.params.push(scalar_param("roughness".into()));
        let mut layout = SgParameterLayout::compile(&graph).unwrap();
        let mut overrides = BTreeMap::new();
        let mut cache = SgParameterBlockCache::new(16, 1024 * 1024).unwrap();
        let (values, _, hash) = layout
            .pack_values(&graph, &overrides, &mut |_| None)
            .unwrap();
        let first = cache.sync(key, &layout, &values, hash, 5).unwrap();
        cache.arena.take_dirty_ranges();
        let same = cache.sync(key, &layout, &values, hash, 5).unwrap();
        assert_eq!(first.handle, same.handle);
        assert!(cache.arena.take_dirty_ranges().is_empty());

        overrides.insert("roughness".into(), SgParamValue::Scalar(0.75));
        let (values, _, hash) = layout
            .pack_values(&graph, &overrides, &mut |_| None)
            .unwrap();
        let updated = cache.sync(key, &layout, &values, hash, 5).unwrap();
        assert_eq!(updated.handle, first.handle);
        assert_eq!(
            cache.arena.take_dirty_ranges(),
            vec![first.allocation.base_row..first.allocation.base_row + 1]
        );

        graph.params.push(scalar_param("metallic".into()));
        layout = SgParameterLayout::compile(&graph).unwrap();
        let (values, _, hash) = layout
            .pack_values(&graph, &overrides, &mut |_| None)
            .unwrap();
        let replacement = cache.sync(key, &layout, &values, hash, 5).unwrap();
        assert_ne!(replacement.handle, first.handle);
        assert!(cache.arena.resolve(first.handle).is_some());
        assert_eq!(cache.collect_completed(4).unwrap(), 0);
        assert!(cache.arena.resolve(first.handle).is_some());
        assert_eq!(cache.collect_completed(5).unwrap(), 1);
        assert!(cache.arena.resolve(first.handle).is_none());
        assert!(cache.arena.resolve(replacement.handle).is_some());

        cache.remove(key, 9);
        assert_eq!(cache.live_count(), 0);
        assert_eq!(cache.collect_completed(8).unwrap(), 0);
        assert_eq!(cache.collect_completed(9).unwrap(), 1);
        assert!(cache.arena.resolve(replacement.handle).is_none());
    }
}
