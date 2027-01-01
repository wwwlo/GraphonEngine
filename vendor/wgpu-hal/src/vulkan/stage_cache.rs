//! Per validated shader module, never shared across devices or reloads.
extern crate alloc;
use alloc::{string::String, sync::Arc, vec::Vec};
use core::sync::atomic::{AtomicUsize, Ordering};
use naga::{
    back::{spv::BindingMap, PipelineConstants},
    ShaderStage,
};

const MAX_ENTRIES: usize = 16;
const DEVICE_BYTE_LIMIT: usize = 16 << 20;

// The device's Naga options and all runtime checks/debug source are immutable
// for the owning ShaderModule. Compare all remaining SPIR-V inputs exactly.
#[derive(Debug)]
struct StageKey {
    stage: ShaderStage,
    entry: String,
    zero: bool,
    constants: Vec<(String, u64)>,
    bindings: BindingMap,
}

impl StageKey {
    fn new(
        stage: ShaderStage,
        entry: &str,
        zero: bool,
        constants: &PipelineConstants,
        bindings: &BindingMap,
    ) -> Self {
        let mut constants: Vec<_> = constants
            .iter()
            .map(|(k, v)| (k.clone(), v.to_bits()))
            .collect();
        constants.sort_unstable_by(|a, b| a.0.cmp(&b.0));
        Self {
            stage,
            entry: entry.into(),
            zero,
            constants,
            bindings: bindings.clone(),
        }
    }
    fn matches(
        &self,
        stage: ShaderStage,
        entry: &str,
        zero: bool,
        constants: &PipelineConstants,
        bindings: &BindingMap,
    ) -> bool {
        self.stage == stage
            && self.entry == entry
            && self.zero == zero
            && &self.bindings == bindings
            && self.constants.len() == constants.len()
            && self
                .constants
                .iter()
                .all(|(k, bits)| constants.get(k).is_some_and(|v| v.to_bits() == *bits))
    }
}

#[derive(Default, Debug)]
pub struct StageCache {
    entries: Vec<(StageKey, Arc<Vec<u32>>)>,
    bytes: usize,
}

impl StageCache {
    pub(crate) fn find(
        &self,
        stage: ShaderStage,
        entry: &str,
        zero: bool,
        constants: &PipelineConstants,
        bindings: &BindingMap,
    ) -> Option<Arc<Vec<u32>>> {
        self.entries
            .iter()
            .find(|(k, _)| k.matches(stage, entry, zero, constants, bindings))
            .map(|(_, v)| Arc::clone(v))
    }
    pub(crate) fn insert(
        &mut self,
        stage: ShaderStage,
        entry: &str,
        zero: bool,
        constants: &PipelineConstants,
        bindings: &BindingMap,
        words: Arc<Vec<u32>>,
        device_bytes: &AtomicUsize,
    ) {
        if self.entries.len() >= MAX_ENTRIES
            || self.find(stage, entry, zero, constants, bindings).is_some()
            || entry.len() > 256
            || constants.len() > 32
            || constants.keys().any(|k| k.len() > 256)
            || bindings.len() > 256
        {
            return;
        }
        // Include a conservative estimate for keys/Arc/Vec/BTreeMap overhead.
        // Eligibility limits above bound each addition even with hostile WGSL.
        let key_overhead = 256
            + entry.len()
            + bindings.len() * 96
            + constants.len() * 80
            + constants.keys().map(String::len).sum::<usize>();
        let bytes = words
            .capacity()
            .saturating_mul(4)
            .saturating_add(key_overhead);
        if bytes == 0
            || device_bytes
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    n.checked_add(bytes).filter(|v| *v <= DEVICE_BYTE_LIMIT)
                })
                .is_err()
        {
            return;
        }
        self.bytes += bytes;
        self.entries.push((
            StageKey::new(stage, entry, zero, constants, bindings),
            words,
        ));
    }
    pub(crate) fn release(&self, device_bytes: &AtomicUsize) {
        device_bytes.fetch_sub(self.bytes, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use naga::back::spv::{BindingInfo, BindingMap};
    #[test]
    fn exact_key_separates_signed_zero_constants_bindings_stage_entry_and_zero_init() {
        let map = BindingMap::default();
        let mut constants = naga::back::PipelineConstants::default();
        constants.insert("limit".into(), 0.0);
        let key = StageKey::new(naga::ShaderStage::Vertex, "vs", true, &constants, &map);
        assert!(key.matches(naga::ShaderStage::Vertex, "vs", true, &constants, &map));
        assert!(!key.matches(naga::ShaderStage::Vertex, "vs", false, &constants, &map));
        assert!(!key.matches(naga::ShaderStage::Fragment, "vs", true, &constants, &map));
        assert!(!key.matches(naga::ShaderStage::Vertex, "other", true, &constants, &map));
        constants.insert("limit".into(), -0.0);
        assert!(!key.matches(naga::ShaderStage::Vertex, "vs", true, &constants, &map));
        constants.insert("limit".into(), 0.0);
        let mut other = map.clone();
        other.insert(
            naga::ResourceBinding {
                group: 0,
                binding: 2,
            },
            BindingInfo::default(),
        );
        assert!(!key.matches(naga::ShaderStage::Vertex, "vs", true, &constants, &other));
    }
    #[test]
    fn bounded_and_local_to_the_owning_module() {
        let map = BindingMap::new();
        let constants = PipelineConstants::default();
        let before = DEVICE_BYTE_LIMIT - (8 + 256 + "cs".len());
        let budget = AtomicUsize::new(before);
        let mut a = StageCache::default();
        let mut b = StageCache::default();
        let entry = ShaderStage::Compute;
        let words = Arc::new(vec![100, 200]);
        a.insert(entry, "cs", true, &constants, &map, words.clone(), &budget);
        assert!(Arc::ptr_eq(
            &a.find(entry, "cs", true, &constants, &map).unwrap(),
            &words
        ));
        a.insert(
            entry,
            "cs",
            true,
            &constants,
            &map,
            Arc::new(vec![999]),
            &budget,
        );
        assert_eq!(a.find(entry, "cs", true, &constants, &map).unwrap()[0], 100);
        b.insert(entry, "cs", true, &constants, &map, words.clone(), &budget);
        assert!(b.find(entry, "cs", true, &constants, &map).is_none());
        assert_eq!(budget.load(Ordering::Relaxed), DEVICE_BYTE_LIMIT);
        a.release(&budget);
        b.insert(
            entry,
            "cs",
            true,
            &constants,
            &map,
            Arc::new(vec![300]),
            &budget,
        );
        assert_eq!(b.find(entry, "cs", true, &constants, &map).unwrap()[0], 300);
        b.release(&budget);
        assert_eq!(budget.load(Ordering::Relaxed), before);
    }
}
