//! Fixed-size resource sets. Changing only camera blend weights never uploads textures.
use std::collections::HashMap;
use wgpu::TextureView;

pub(crate) const SLOTS: usize = crate::snapshot::MAX_LOCAL_POST_SAMPLES;

pub(crate) struct Samples<'a, T> {
    pub entries: [Option<(&'a T, f32)>; SLOTS],
}
impl<'a, T> Samples<'a, T> {
    pub(crate) fn from_pairs(input: impl IntoIterator<Item = (&'a T, f32)>) -> Self {
        let mut entries = [None; SLOTS];
        let mut left = 1.0f32;
        for (i, (asset, raw)) in input
            .into_iter()
            .filter(|(_, w)| w.is_finite() && *w > 0.0)
            .take(SLOTS)
            .enumerate()
        {
            if left <= 0.0 {
                break;
            }
            let w = raw.min(left);
            entries[i] = Some((asset, w));
            left -= w;
        }
        Self { entries }
    }
    pub fn first(&self) -> Option<&'a T> {
        self.entries[0].map(|(asset, _)| asset)
    }
    pub fn weights(&self) -> [f32; SLOTS] {
        self.entries.map(|s| s.map_or(0.0, |(_, w)| w))
    }
    pub fn keys(&self, key: impl Fn(&T) -> u64) -> [Option<u64>; SLOTS] {
        self.entries.map(|s| s.map(|(a, _)| key(a)))
    }
}

/// Keep only the current unique optical assets resident. Unused shader bindings
/// alias an actual current asset (with zero weight) instead of allocating four copies.
#[derive(Default)]
pub(crate) struct OpticalViews {
    views: HashMap<u64, TextureView>,
}
impl OpticalViews {
    pub(crate) fn bind<T>(
        &mut self,
        sources: &Samples<'_, T>,
        key: impl Fn(&T) -> u64,
        upload: impl Fn(&T) -> TextureView,
    ) -> [&TextureView; SLOTS] {
        let keys = sources.keys(&key);
        self.views.retain(|k, _| keys.contains(&Some(*k)));
        for (asset, _) in sources.entries.iter().flatten() {
            self.views
                .entry(key(asset))
                .or_insert_with(|| upload(asset));
        }
        let first = keys[0].expect("at least one active optical asset");
        keys.map(|k| &self.views[&k.unwrap_or(first)])
    }
}
