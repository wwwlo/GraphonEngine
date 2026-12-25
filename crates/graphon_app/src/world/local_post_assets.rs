//! Runtime residency for spatial post inputs. Only scene/asset edits read files;
//! camera motion in extract only borrows a decoded entry and clones an Arc.
use super::{
    PostVolumeNode, World,
    advanced_post::{read_cube, read_mask},
};
use crate::{
    asset_ids::{ASSETS_ROOT, AssetRegistry},
    scene::{GesRef, LocalPostInput},
};
use graphon_render::{LensDirtMask, lut3d::CubeLut};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
};

type Decoded<T> = BTreeMap<String, BTreeMap<u64, Result<Arc<T>, String>>>;
#[derive(Default, Debug)]
pub(crate) struct LocalPostAssets {
    luts: Decoded<CubeLut>,
    masks: Decoded<LensDirtMask>,
}

fn sync<T>(
    cache: &mut Decoded<T>,
    selected: BTreeSet<(String, u64)>,
    root: &Path,
    registry: &AssetRegistry,
    changed: Option<&str>,
    decode: impl Fn(&Path, &str, u64, &AssetRegistry) -> Result<T, String>,
) {
    cache.retain(|path, by_uid| {
        by_uid.retain(|uid, _| selected.contains(&(path.clone(), *uid)));
        !by_uid.is_empty()
    });
    for (path, uid) in selected {
        let authored = path.strip_prefix("assets/").unwrap_or(&path);
        let rel = if uid == 0 {
            authored
        } else {
            registry.path_of(uid).unwrap_or(authored)
        };
        let by_uid = cache.entry(path.clone()).or_default();
        if !by_uid.contains_key(&uid)
            || changed.is_some_and(|s| {
                s == "*" || s.eq_ignore_ascii_case(rel) || s.eq_ignore_ascii_case(authored)
            })
        {
            let result = decode(root, rel, uid, registry).map(Arc::new);
            if let Err(e) = &result {
                log::warn!("Local post asset «{rel}»: {e}");
            }
            by_uid.insert(uid, result);
        }
    }
}
fn cached<'a, T>(cache: &'a Decoded<T>, asset: &GesRef) -> Option<&'a Result<Arc<T>, String>> {
    cache.get(&asset.path)?.get(&asset.uid)
}

impl World {
    pub(crate) fn sync_local_post_inputs(&mut self) {
        self.sync_local_post_inputs_in(Path::new(ASSETS_ROOT), None);
    }
    pub(crate) fn sync_local_post_inputs_in(&mut self, root: &Path, changed: Option<&str>) {
        let mut luts = BTreeSet::new();
        let mut masks = BTreeSet::new();
        for volume in &self.post_volumes {
            let r = &volume.profile.resources;
            if let Some(a) = r.lut_asset.as_ref().and_then(LocalPostInput::asset) {
                luts.insert((a.path.clone(), a.uid));
            }
            if let Some(a) = r.dirt_mask.as_ref().and_then(LocalPostInput::asset) {
                masks.insert((a.path.clone(), a.uid));
            }
        }
        // A zone may independently activate an authored scene mask while Lens Dirt is off globally.
        if self.scene_dirt.mask.is_none()
            && self
                .post_volumes
                .iter()
                .any(|v| v.profile != Default::default())
        {
            if let Some(a) = &self.scene_dirt.selected {
                masks.insert((a.path.clone(), a.uid));
            }
        }
        sync(
            &mut self.local_post_assets.luts,
            luts,
            root,
            &self.assets,
            changed,
            read_cube,
        );
        sync(
            &mut self.local_post_assets.masks,
            masks,
            root,
            &self.assets,
            changed,
            read_mask,
        );
    }
    pub(crate) fn local_input_error(&self, asset: &GesRef, lut: bool) -> Option<&str> {
        if lut {
            cached(&self.local_post_assets.luts, asset)?
                .as_ref()
                .err()
                .map(String::as_str)
        } else {
            cached(&self.local_post_assets.masks, asset)?
                .as_ref()
                .err()
                .map(String::as_str)
        }
    }
}

// Express spatial interpolation in premultiplied effect intensity. This matters when an
// entering volume supplies BOTH the asset and the activation: 50% coverage is not 25%.
fn material_alpha(weight: f32, target: f32, after: f32) -> f32 {
    if after.is_finite() && after > 0.0 {
        (weight * target / after).clamp(0.0, 1.0)
    } else {
        weight
    }
}
fn apply_layer<T>(
    samples: &mut Vec<(Arc<T>, f32)>,
    next: Option<Arc<T>>,
    alpha: f32,
    key: impl Fn(&T) -> u64,
) {
    if !alpha.is_finite() || alpha <= 0.0 {
        return;
    }
    let a = alpha.min(1.0);
    for (_, w) in &mut *samples {
        *w *= 1.0 - a;
    }
    samples.retain(|(_, w)| *w > 0.0);
    if let Some(asset) = next {
        let w = samples
            .iter()
            .position(|(t, _)| key(t) == key(&asset))
            .map(|index| samples.remove(index).1)
            .unwrap_or(0.0);
        samples.push((asset, w + a));
    }
}
fn cap_samples<T>(samples: &mut Vec<(Arc<T>, f32)>) {
    let count = samples
        .len()
        .saturating_sub(graphon_render::snapshot::MAX_LOCAL_POST_SAMPLES);
    if count != 0 {
        samples.drain(..count);
    }
}

impl World {
    pub(super) fn resolve_spatial_post_frame(
        &self,
        active: &[(&PostVolumeNode, f32)],
    ) -> (
        graphon_render::snapshot::PostSettingsSnapshot,
        graphon_render::snapshot::LocalPostFrame,
    ) {
        let mut frame = graphon_render::snapshot::LocalPostFrame::default();
        let base_mask = self.scene_dirt.mask.as_ref().cloned().or_else(|| {
            let input = self.scene_dirt.selected.as_ref()?;
            cached(&self.local_post_assets.masks, input)?
                .as_ref()
                .ok()
                .cloned()
        });
        let mut post = self.resolve_local_post_observed(active, |v, w, level| {
            let r = &v.profile.resources;
            if let Some(input) = &r.lut_asset {
                let samples = frame.lut.get_or_insert_with(|| {
                    self.scene_lut
                        .table
                        .iter()
                        .cloned()
                        .map(|t| (t, 1.))
                        .collect()
                });
                let table = input
                    .asset()
                    .and_then(|a| cached(&self.local_post_assets.luts, a))
                    .and_then(|e| e.as_ref().ok())
                    .cloned();
                apply_layer(
                    samples,
                    table,
                    material_alpha(w, level.lut_target, level.lut_after),
                    CubeLut::key,
                );
            }
            if let Some(input) = &r.dirt_mask {
                let samples = frame.dirt.get_or_insert_with(|| {
                    let mask = base_mask.clone().or_else(|| {
                        self.scene_dirt
                            .selected
                            .is_none()
                            .then(LensDirtMask::builtin)
                    });
                    mask.into_iter().map(|t| (t, 1.)).collect()
                });
                let mask = match input {
                    LocalPostInput::Default(_) => Some(LensDirtMask::builtin()),
                    LocalPostInput::Asset(a) => cached(&self.local_post_assets.masks, a)
                        .and_then(|e| e.as_ref().ok())
                        .cloned(),
                };
                apply_layer(
                    samples,
                    mask,
                    material_alpha(w, level.dirt_target, level.dirt_after),
                    LensDirtMask::key,
                );
            }
        });
        if let Some(l) = &mut frame.lut {
            cap_samples(l);
        }
        if let Some(l) = &mut frame.dirt {
            cap_samples(l);
        } else if self.scene_dirt.selected.is_some() && self.scene_dirt.mask.is_none() {
            if let Some(mask) = base_mask {
                frame.dirt = Some(vec![(mask, 1.)]);
            } else {
                post.lens_dirt.enabled = false;
            }
        }
        (post, frame)
    }

    /// The local page budget is independent of scene and camera slots. In overflow, keep
    /// valid entries from the highest-priority zones first, preserving their authored order.
    pub(super) fn append_volume_post_graphs(
        &self,
        active: &[(&PostVolumeNode, f32)],
        out: &mut Vec<graphon_render::SgFrameGraph>,
        frame: &mut graphon_render::snapshot::LocalPostFrame,
    ) {
        use graphon_render::resources::MAX_POST_STACK_ENTRIES as LIMIT;
        let mut selected = Vec::new();
        for &(volume, w) in active.iter().rev() {
            let mut rows = Vec::new();
            for entry in volume.profile.resources.post_stack.iter().take(LIMIT) {
                if selected.len() + rows.len() == LIMIT {
                    break;
                }
                let Some((uid, params)) = self.post_slot_material(entry) else {
                    continue;
                };
                rows.push((uid, params, w));
            }
            // Reverse both times to keep original authoring order after selection.
            selected.extend(rows.into_iter().rev());
            if selected.len() == LIMIT {
                break;
            }
        }
        if selected.is_empty() {
            return;
        }
        let base_len = out.len();
        frame.graph_weights.resize(base_len, 1.);
        // All selected entries were resolved against this immutable World. They therefore
        // have a material page; packing the list in one call shares graph lookup caches.
        let wet = self.collect_frame_graphs(
            selected.into_iter().rev().map(|(uid, params, w)| {
                frame.graph_weights.push(w);
                (uid, params)
            }),
            false,
        );
        debug_assert_eq!(wet.len() + base_len, frame.graph_weights.len());
        out.extend(wet);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_post_optics_priority_and_premultiplication_are_continuous() {
        let a = Arc::new(1u64);
        let b = Arc::new(2u64);
        let c = Arc::new(3u64);
        let mut v = vec![(a.clone(), 1.)];
        apply_layer(&mut v, Some(b.clone()), 0.5, |a| *a);
        apply_layer(&mut v, Some(c), 0.25, |a| *a);
        assert_eq!(
            v.iter().map(|(a, w)| (**a, *w)).collect::<Vec<_>>(),
            [(1, 0.375), (2, 0.375), (3, 0.25)]
        );
        apply_layer(&mut v, Some(b), 0.5, |a| *a);
        assert_eq!(
            v.iter().map(|(a, w)| (**a, *w)).collect::<Vec<_>>(),
            [(1, 0.1875), (3, 0.125), (2, 0.6875)]
        );
        apply_layer(&mut v, None, 0.5, |a| *a);
        assert_eq!(v.iter().map(|p| p.1).sum::<f32>(), 0.5);
        // Local enable AND local custom asset with no global effect: half coverage is half effect.
        let alpha = material_alpha(0.5, 1.0, 0.5);
        assert_eq!(alpha, 1.0);
    }
    #[test]
    fn local_post_frame_weights_attach_to_effect_activation_and_highest_priority() {
        use crate::scene::{LocalDefault, LocalEffect};
        let text = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        let a = Arc::new(CubeLut::parse(text).unwrap());
        let b = Arc::new(CubeLut::parse(&text.replacen("0 0 0", "1 0 0", 1)).unwrap());
        let mut world = World::new();
        world.post.lut3d.enabled = false;
        world.post.lut3d.intensity = 1.;
        let mut volume = PostVolumeNode::default();
        volume.id = 1;
        volume.unbound = true;
        volume.profile.effects.insert(LocalEffect::Lut3d, true);
        volume.profile.resources.lut_asset = Some(LocalPostInput::Asset(GesRef {
            uid: 7,
            path: "a.cube".into(),
        }));
        world
            .local_post_assets
            .luts
            .entry("a.cube".into())
            .or_default()
            .insert(7, Ok(a.clone()));
        let mut high = volume.clone();
        high.id = 2;
        high.priority = 1.;
        high.profile.resources.lut_asset = Some(LocalPostInput::Asset(GesRef {
            uid: 9,
            path: "b.cube".into(),
        }));
        world
            .local_post_assets
            .luts
            .entry("b.cube".into())
            .or_default()
            .insert(9, Ok(b.clone()));
        let (p, f) = world.resolve_spatial_post_frame(&[(&volume, 0.5)]);
        assert!(p.lut3d.enabled);
        assert!((p.lut3d.intensity - 0.5).abs() < 1e-6);
        let sample = f.lut.unwrap();
        assert_eq!(sample.len(), 1);
        assert_eq!(sample[0].0.key(), a.key());
        assert_eq!(sample[0].1, 1.);
        let (p, f) = world.resolve_spatial_post_frame(&[(&volume, 0.5), (&high, 0.5)]);
        let sample = f.lut.unwrap();
        assert_eq!(sample.len(), 2);
        assert!((sample[0].1 * p.lut3d.intensity - 0.25).abs() < 1e-6);
        assert!((sample[1].1 * p.lut3d.intensity - 0.5).abs() < 1e-6);
        high.profile.resources.lut_asset = Some(LocalPostInput::Default(LocalDefault::Default));
        let (_, f) = world.resolve_spatial_post_frame(&[(&volume, 1.), (&high, 1.)]);
        assert!(
            f.lut.unwrap().is_empty(),
            "explicit identity is not inherit"
        );
    }
    #[test]
    fn local_post_graphs_keep_lower_and_camera_slots_and_skip_stale_uids() {
        use crate::scene::CameraPostEntry;
        let mut world = World::new();
        for uid in 1..=24 {
            let g = graphon_render::ShaderGraph::code_shell(graphon_render::SgKind::Post);
            world.shader_graphs.insert(uid, g);
        }
        let row = |uid| CameraPostEntry {
            graph: GesRef {
                uid,
                path: format!("qa/{uid}.gsg"),
            },
            params: Default::default(),
        };
        world.post_graph_uids = vec![22, 23];
        let mut lo = PostVolumeNode::default();
        lo.id = 1;
        lo.profile.resources.post_stack = (1..=16).map(row).collect();
        let mut hi = PostVolumeNode::default();
        hi.id = 2;
        hi.profile.resources.post_stack = [99, 19, 24].into_iter().map(row).collect();
        let mut frame = graphon_render::snapshot::LocalPostFrame::default();
        let mut entries = world.post_frame_entries(None);
        assert_eq!(entries.len(), 2);
        world.append_volume_post_graphs(&[(&lo, 0.25), (&hi, 0.75)], &mut entries, &mut frame);
        assert_eq!(
            entries.iter().map(|g| g.uid).collect::<Vec<_>>(),
            [22, 23]
                .into_iter()
                .chain(1..=14)
                .chain([19, 24])
                .collect::<Vec<_>>()
        );
        assert_eq!(&frame.graph_weights[..2], &[1., 1.]);
        assert_eq!(&frame.graph_weights[2..16], &[0.25; 14]);
        assert_eq!(&frame.graph_weights[16..], &[0.75; 2]);
    }
    #[test]
    fn local_post_cached_optics_redo_hot_replace_and_missing_uid() {
        let tmp = std::env::temp_dir().join(format!(
            "graphon-local-optic-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let kind = crate::asset_ids::MetaKind::ColorLut;
        let file = tmp.join("color.cube");
        let text = "LUT_3D_SIZE 2\n0 0 0\n1 0 0\n0 1 0\n1 1 0\n0 0 1\n1 0 1\n0 1 1\n1 1 1\n";
        std::fs::write(&file, text).unwrap();
        let uid = crate::asset_ids::ensure_uid(&file, kind).unwrap();
        let mut w = World::new();
        w.assets = AssetRegistry::scan(&tmp);
        let r = GesRef {
            uid,
            path: "color.cube".into(),
        };
        let mut v = PostVolumeNode::default();
        v.id = 1;
        v.unbound = true;
        v.profile.resources.lut_asset = Some(LocalPostInput::Asset(r.clone()));
        w.post_volumes.push(v.clone());
        w.sync_local_post_inputs_in(&tmp, None);
        let original = cached(&w.local_post_assets.luts, &r)
            .unwrap()
            .as_ref()
            .unwrap()
            .clone();
        std::fs::write(&file, text.replacen("0 0 0", "1 0 0", 1)).unwrap();
        w.sync_local_post_inputs_in(&tmp, Some("other.cube"));
        let previous = cached(&w.local_post_assets.luts, &r)
            .unwrap()
            .as_ref()
            .unwrap()
            .clone();
        assert!(Arc::ptr_eq(&original, &previous));
        w.reload_selected_lut_if_changed(&tmp, "color.cube");
        assert_ne!(
            original.key(),
            cached(&w.local_post_assets.luts, &r)
                .unwrap()
                .as_ref()
                .unwrap()
                .key()
        );
        std::fs::write(
            crate::asset_ids::meta_path_of(&file),
            "uid: 3\nkind: ColorLut",
        )
        .unwrap();
        w.sync_local_post_inputs_in(&tmp, Some("color.cube"));
        assert!(
            cached(&w.local_post_assets.luts, &r).unwrap().is_err(),
            "reused name must not override by path"
        );
        w.post_volumes.clear();
        w.sync_local_post_inputs_in(&tmp, None);
        assert!(w.local_post_assets.luts.is_empty());
        std::fs::remove_file(crate::asset_ids::meta_path_of(&file)).unwrap();
        std::fs::remove_file(file).unwrap();
        std::fs::remove_dir(&tmp).unwrap();
    }
}
