//! Structural draw candidates shared by the camera and shadow projections.
//!
//! Frame-varying visibility, transforms and LOD are not part of a bucket key.

use std::{collections::BTreeMap, sync::Arc};

use crate::snapshot::{InstanceChangeBatch, InstanceSnapshot};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum BucketPurpose {
    CaptureBase,
    Opaque,
    Forward,
    Glass,
    Shadow,
    MaterialGeometry,
    MaterialFullscreen,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub(super) struct BucketKey {
    pub purpose: BucketPurpose,
    pub variant: usize,
    pub mesh: u32,
    pub section: u32,
    pub params: u64,
    pub probe_base: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MembershipSchema {
    pub capture_base: bool,
    pub scene: u64,
    pub associations: u64,
    pub shaders: u64,
    pub custom_layout: u64,
    pub surface_slots: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct MembershipWork {
    pub checked: u32,
    pub changed_groups: u32,
    pub full: bool,
}

#[derive(Default)]
struct MemberSlot {
    depth_faded: bool,
    object_id: u64,
    keys: Vec<BucketKey>,
    /// A translation/rotation is not structural; a handedness change is.
    stock_variant: usize,
}

#[derive(Default)]
pub(super) struct BucketMembership {
    // Count only camera depth draws. Do not split or reorder shading buckets.
    depth_faded: BTreeMap<BucketKey, usize>,
    schema: Option<MembershipSchema>,
    revision: u64,
    slots: Vec<MemberSlot>,
    groups: BTreeMap<BucketKey, Arc<Vec<u32>>>,
}

impl BucketMembership {
    pub(super) fn sync(
        &mut self,
        schema: MembershipSchema,
        instances: &[InstanceSnapshot],
        changes: Option<&InstanceChangeBatch>,
        mut classify: impl FnMut(&InstanceSnapshot) -> Vec<BucketKey>,
    ) -> MembershipWork {
        let changes = changes.filter(|batch| batch.revision != 0);
        let same_schema = self.schema == Some(schema);
        if same_schema
            && changes.is_some_and(|batch| batch.revision == self.revision)
            && self.slots.len() == instances.len()
        {
            return MembershipWork::default();
        }
        let Some(changes) = changes.filter(|batch| {
            same_schema
                && self.revision != 0
                && batch.revision == self.revision.wrapping_add(1)
                && self.accepts_delta(instances, batch)
        }) else {
            return self.rebuild(
                schema,
                changes.map_or(0, |batch| batch.revision),
                instances,
                classify,
            );
        };
        use crate::snapshot::InstanceChange as Change;
        const STRUCTURAL: u8 = Change::CREATED
            | Change::REMOVED
            | Change::MESH
            | Change::MATERIAL
            | Change::VISIBILITY;
        let old_count = self.slots.len();
        self.slots
            .resize_with(old_count.max(instances.len()), MemberSlot::default);
        let mut delta: BTreeMap<BucketKey, Vec<(u32, usize)>> = BTreeMap::new();
        let mut checked = 0;
        for event in changes.events.iter() {
            if event.index < old_count
                && event.flags & STRUCTURAL == 0
                && self.slots[event.index].object_id == event.object_id
                && (event.flags & Change::TRANSFORM == 0
                    || instances.get(event.index).is_some_and(|instance| {
                        self.slots[event.index].stock_variant
                            == crate::resources::stock_pbr_variant(instance)
                    }))
            {
                continue;
            }
            let old = &mut self.slots[event.index];
            let keys = if let Some(instance) = instances.get(event.index) {
                checked += 1;
                old.object_id = instance.object_id;
                old.stock_variant = crate::resources::stock_pbr_variant(instance);
                classify(instance)
            } else {
                Vec::new()
            };
            // The input is a multiset: identical pass keys may still denote
            // more than one geometry occurrence. Keep their old draw count.
            let depth_faded = instances
                .get(event.index)
                .is_some_and(|instance| definitely_depth_faded(instance.material.fade_distance));
            if old.depth_faded != depth_faded || old.keys != keys {
                if old.depth_faded {
                    for key in depth_keys(&old.keys) {
                        let count = self.depth_faded.get_mut(key).expect("resident fade member");
                        *count -= 1;
                        if *count == 0 {
                            self.depth_faded.remove(key);
                        }
                    }
                }
                if depth_faded {
                    for &key in depth_keys(&keys) {
                        *self.depth_faded.entry(key).or_default() += 1;
                    }
                }
                old.depth_faded = depth_faded;
            }
            if old.keys != keys {
                let mut counts = BTreeMap::<BucketKey, (usize, usize)>::new();
                for &key in &old.keys {
                    counts.entry(key).or_default().0 += 1;
                }
                for &key in &keys {
                    counts.entry(key).or_default().1 += 1;
                }
                for (key, (previous, next)) in counts {
                    if previous != next {
                        delta
                            .entry(key)
                            .or_default()
                            .push((event.index as u32, next));
                    }
                }
                old.keys = keys;
            }
        }
        self.slots.truncate(instances.len());
        let changed_groups = delta.len() as u32;
        for (key, edits) in delta {
            // Patch only touched groups. Merge in index order instead of
            // shifting a large vector separately for each inserted member.
            let previous = self.groups.remove(&key).unwrap_or_default();
            let mut merged = Vec::with_capacity(previous.len().saturating_add(edits.len()));
            let mut remaining = previous.iter().copied().peekable();
            for (slot, count) in edits {
                while remaining.peek().is_some_and(|value| *value < slot) {
                    merged.push(remaining.next().expect("peeked member"));
                }
                while remaining.peek() == Some(&slot) {
                    remaining.next();
                }
                merged.extend(std::iter::repeat_n(slot, count));
            }
            merged.extend(remaining);
            if !merged.is_empty() {
                self.groups.insert(key, Arc::new(merged));
            }
        }
        self.revision = changes.revision;
        MembershipWork {
            checked,
            changed_groups,
            full: false,
        }
    }

    fn accepts_delta(&self, instances: &[InstanceSnapshot], changes: &InstanceChangeBatch) -> bool {
        use crate::snapshot::InstanceChange as Change;
        let old_count = self.slots.len();
        let new_count = instances.len();
        let mut tail_edits = 0;
        let mut previous = None;
        for event in changes.events.iter() {
            if previous.is_some_and(|index| index >= event.index) {
                return false;
            }
            previous = Some(event.index);
            if let Some(next) = instances.get(event.index) {
                if next.object_id != event.object_id {
                    return false;
                }
                if event.index >= old_count {
                    if event.flags & Change::CREATED == 0 {
                        return false;
                    }
                    tail_edits += 1;
                }
            } else if self.slots.get(event.index).is_some_and(|old| {
                old.object_id == event.object_id && event.flags & Change::REMOVED != 0
            }) {
                tail_edits += 1;
            } else {
                return false;
            }
        }
        tail_edits == old_count.abs_diff(new_count)
    }

    fn rebuild(
        &mut self,
        schema: MembershipSchema,
        revision: u64,
        instances: &[InstanceSnapshot],
        mut classify: impl FnMut(&InstanceSnapshot) -> Vec<BucketKey>,
    ) -> MembershipWork {
        self.groups.clear();
        self.depth_faded.clear();
        self.slots.clear();
        for (index, instance) in instances.iter().enumerate() {
            let keys = classify(instance);
            for &key in &keys {
                Arc::make_mut(self.groups.entry(key).or_default()).push(index as u32);
            }
            let depth_faded = definitely_depth_faded(instance.material.fade_distance);
            if depth_faded {
                for &key in depth_keys(&keys) {
                    *self.depth_faded.entry(key).or_default() += 1;
                }
            }
            self.slots.push(MemberSlot {
                depth_faded,
                object_id: instance.object_id,
                stock_variant: crate::resources::stock_pbr_variant(instance),
                keys,
            });
        }
        self.schema = Some(schema);
        self.revision = revision;
        MembershipWork {
            checked: instances.len() as u32,
            changed_groups: self.groups.len() as u32,
            full: true,
        }
    }

    pub(super) fn excludes_depth_draw(&self, key: BucketKey, engine_depth_shader: bool) -> bool {
        if !engine_depth_shader {
            return false;
        }
        self.depth_faded
            .get(&key)
            .is_some_and(|&n| self.groups.get(&key).is_some_and(|group| n == group.len()))
    }

    pub(super) fn groups(&self) -> impl Iterator<Item = (BucketKey, &Arc<Vec<u32>>)> {
        self.groups.iter().map(|(key, group)| (*key, group))
    }
}

// WGSL may flush subnormals to zero. A CPU-side proof must never claim a
// discard for a value that the GPU could compare as zero. Non-finite
// editor/import data is deliberately left to the original shader path.
fn definitely_depth_faded(distance: f32) -> bool {
    distance.is_finite() && distance >= f32::MIN_POSITIVE
}

fn depth_keys(keys: &[BucketKey]) -> impl Iterator<Item = &BucketKey> {
    keys.iter()
        .filter(|key| matches!(key.purpose, BucketPurpose::Opaque | BucketPurpose::Forward))
}

pub(super) type DrawBucket = (usize, u32, u32, u64, u8, Arc<Vec<u32>>);

#[derive(Default)]
pub(super) struct ProjectedBuckets {
    pub opaque: Vec<DrawBucket>,
    pub forward: Vec<DrawBucket>,
    pub glass: Vec<DrawBucket>,
    pub shadow: Vec<DrawBucket>,
    pub material: Vec<DrawBucket>,
    pub fullscreen: BTreeMap<usize, (u64, u32, u32, u8)>,
}

impl BucketKey {
    fn draw(self, lod: u8, members: Arc<Vec<u32>>) -> DrawBucket {
        (
            self.variant,
            self.mesh,
            self.section,
            self.params,
            lod,
            members,
        )
    }
}

/// Project the journal-owned topology onto the current draw path. Validated
/// camera compaction consumes unchanged source lists directly. Ordered passes
/// and other legacy consumers project only their existing candidates.
pub(super) fn project(
    membership: &BucketMembership,
    gpu_lod: bool,
    mut single_lod: impl FnMut(u32) -> bool,
    mut frame_lod: impl FnMut(u32) -> u8,
    mut camera_visible: Option<impl FnMut(u32) -> bool>,
) -> ProjectedBuckets {
    use BucketPurpose::*;
    let mut result = ProjectedBuckets::default();
    for (key, members) in membership.groups() {
        if key.purpose == CaptureBase {
            continue;
        }
        let shadow = key.purpose == Shadow;
        let filter = !shadow && camera_visible.is_some();
        let fixed_lod = (!shadow && gpu_lod) || single_lod(key.mesh);
        if key.purpose == MaterialFullscreen {
            if let Some(&slot) = members
                .iter()
                .find(|&&id| camera_visible.as_mut().is_none_or(|visible| visible(id)))
            {
                let representative = (
                    key.params,
                    slot,
                    key.mesh,
                    if fixed_lod { 0 } else { frame_lod(slot) },
                );
                let entry = result
                    .fullscreen
                    .entry(key.variant)
                    .or_insert(representative);
                if entry.1 > slot {
                    *entry = representative;
                }
            }
            continue;
        }
        let output = match key.purpose {
            Opaque => &mut result.opaque,
            Forward => &mut result.forward,
            Glass => &mut result.glass,
            Shadow => &mut result.shadow,
            MaterialGeometry => &mut result.material,
            MaterialFullscreen | CaptureBase => unreachable!(),
        };
        if fixed_lod {
            // The common case keeps both the source allocation and its order.
            let rejected = filter
                .then(|| {
                    let visible = camera_visible.as_mut().expect("camera filter selected");
                    members.iter().position(|&id| !visible(id))
                })
                .flatten();
            if let Some(first) = rejected {
                let visible = camera_visible.as_mut().expect("camera filter selected");
                let visible_members: Vec<_> = members[..first]
                    .iter()
                    .copied()
                    .chain(
                        members[first + 1..]
                            .iter()
                            .copied()
                            .filter(|&id| visible(id)),
                    )
                    .collect();
                if !visible_members.is_empty() {
                    output.push(key.draw(0, Arc::new(visible_members)));
                }
            } else {
                output.push(key.draw(0, Arc::clone(members)));
            }
        } else {
            // Legacy multi-LOD projection. It only splits dynamic draw
            // visibility, not membership or material identity.
            let mut buckets: [Vec<u32>; crate::resources::CULL_LOD_MAX as usize] =
                std::array::from_fn(|_| Vec::new());
            for &id in members.iter() {
                if filter && !camera_visible.as_mut().expect("camera filter selected")(id) {
                    continue;
                }
                buckets[frame_lod(id) as usize].push(id);
            }
            for (lod, visible_members) in buckets.into_iter().enumerate() {
                if !visible_members.is_empty() {
                    output.push(key.draw(lod as u8, Arc::new(visible_members)));
                }
            }
        }
    }

    // Preserve the previous first-visible-instance order, including ties in
    // the downstream ordered glass/MaterialPass sorts.
    for draws in [
        &mut result.opaque,
        &mut result.forward,
        &mut result.glass,
        &mut result.shadow,
        &mut result.material,
    ] {
        draws.sort_by_key(|entry| (entry.5[0], entry.0, entry.1, entry.2, entry.3));
    }
    result
}

fn uses_capture_base(instance: &InstanceSnapshot) -> bool {
    instance.material.shader == 0
        && !instance.sectioned
        && !instance.transparent
        && instance.material.base_pass
}

fn base_keys(
    keys: &mut Vec<BucketKey>,
    instance: &InstanceSnapshot,
    capture_only: bool,
    grouped_base: bool,
    variant: usize,
    sided_pbr: bool,
) {
    use BucketPurpose::*;
    let material = &instance.material;
    let shader_graph = material.shader != 0;
    let make = |purpose, variant, params| BucketKey {
        purpose,
        variant,
        mesh: instance.mesh.0,
        section: if sided_pbr && !instance.sectioned {
            crate::resources::WHOLE_MESH_SECTION
        } else {
            instance.section
        },
        params,
        probe_base: sided_pbr && !instance.sectioned,
    };

    if capture_only {
        keys.push(BucketKey {
            section: 0,
            ..make(CaptureBase, variant, 0)
        });
    }
    if grouped_base && material.base_pass {
        let params = if shader_graph {
            material.sg_params_key
        } else if sided_pbr {
            // Stock shaders source textures and material values from each Object.
            0
        } else {
            super::pbr_bucket_key(material)
        };
        let purpose = if instance.transparent {
            Glass
        } else if material.forward {
            Forward
        } else {
            Opaque
        };
        keys.push(make(purpose, variant, params));
        if (shader_graph || sided_pbr) && instance.cast_shadows {
            keys.push(make(Shadow, variant, params));
        }
    }
}

pub(super) fn classify(
    capture_base: bool,
    disable_sided_pbr: bool,
    instance: &InstanceSnapshot,
    snapshot: &crate::snapshot::RenderSnapshot,
    resources: &crate::resources::FrameResources,
    associations: &super::scene_asset_database::SceneAssetAssociations,
) -> Vec<BucketKey> {
    use BucketPurpose::*;
    let material = &instance.material;
    let shader_graph = material.shader != 0;
    let sided_pbr = !disable_sided_pbr && instance.uses_sided_pbr();
    let grouped_base = shader_graph || instance.sectioned || instance.transparent || sided_pbr;
    let pipeline = associations
        .material_pipeline_of
        .get(&material.material_asset)
        .copied();
    let capture_only = capture_base && uses_capture_base(instance);
    if !grouped_base && !capture_only && pipeline.is_none() {
        return Vec::new();
    }
    let variant = if shader_graph {
        let Some(&variant) = resources
            .surface_variant_of
            .get(&(material.shader, material.sg_statics_key))
        else {
            return Vec::new();
        };
        variant
    } else if sided_pbr {
        crate::resources::stock_pbr_variant(instance)
    } else {
        crate::resources::DEFAULT_PIPELINE_VARIANT
    };
    let mut keys = Vec::new();
    base_keys(
        &mut keys,
        instance,
        capture_only,
        grouped_base,
        variant,
        sided_pbr,
    );
    if let Some(index) = pipeline {
        for (pass_index, pass) in snapshot.material_pipelines[index].passes.iter().enumerate() {
            let Some(pass_variant) = associations
                .material_variant_keys
                .get(index)
                .and_then(|passes| passes.get(pass_index))
                .and_then(Option::as_ref)
                .and_then(|key| resources.material_pass_variant_of.get(key))
                .copied()
            else {
                continue;
            };
            let purpose =
                if pass.layout.execution == crate::material_pass::PassExecution::Fullscreen {
                    MaterialFullscreen
                } else {
                    MaterialGeometry
                };
            keys.push(BucketKey {
                purpose,
                variant: pass_variant,
                mesh: instance.mesh.0,
                section: instance.section,
                params: pass.params_key,
                probe_base: false,
            });
        }
    }
    keys
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        mesh::MeshId,
        snapshot::{InstanceChange, MaterialSnapshot},
    };

    fn item(id: u64, mesh: u32) -> InstanceSnapshot {
        InstanceSnapshot {
            mesh: MeshId(mesh),
            model: glam::Mat4::IDENTITY,
            prev_model: glam::Mat4::IDENTITY,
            material: MaterialSnapshot::default(),
            transparent: false,
            cast_shadows: true,
            skin_base: 0,
            section: u32::MAX,
            sectioned: false,
            object_id: id,
            lod_override: None,
            lod_fade: 0.,
            morph_weights: Vec::new(),
            refl_probe: 0,
        }
    }

    fn key(purpose: BucketPurpose, mesh: u32, params: u64) -> BucketKey {
        BucketKey {
            purpose,
            variant: 17,
            mesh,
            section: u32::MAX,
            params,
            probe_base: false,
        }
    }

    fn classify(i: &InstanceSnapshot) -> Vec<BucketKey> {
        let base = if i.transparent {
            BucketPurpose::Glass
        } else {
            BucketPurpose::Opaque
        };
        let mut keys = vec![key(base, i.mesh.0, i.material.sg_params_key)];
        if i.cast_shadows {
            keys.push(key(
                BucketPurpose::Shadow,
                i.mesh.0,
                i.material.sg_params_key,
            ));
        }
        if i.material.sg_params_key != 0 {
            keys.push(key(
                BucketPurpose::MaterialGeometry,
                i.mesh.0,
                i.material.sg_params_key,
            ));
            keys.push(key(
                BucketPurpose::MaterialFullscreen,
                i.mesh.0,
                i.material.sg_params_key,
            ));
        }
        keys
    }

    #[test]
    fn stock_sided_memberships_split_actual_cull_and_only_rebuild_on_parity_change() {
        use crate::resources::{stock_pbr_cull, stock_pbr_variant, WHOLE_MESH_SECTION};
        use crate::shader_graph::SgCull::{Back, Front, Off};
        let classify = |i: &InstanceSnapshot| {
            let mut keys = Vec::new();
            let sided = i.uses_sided_pbr();
            base_keys(
                &mut keys,
                i,
                false,
                sided || i.sectioned || i.transparent,
                stock_pbr_variant(i),
                sided,
            );
            keys
        };
        let mut items = vec![item(1, 0), item(2, 0), item(3, 0), item(4, 0)];
        for (i, cull) in items.iter_mut().zip([Back, Front, Off, Back]) {
            i.material.cull = cull;
            i.section = 0;
        }
        items[3].material.roughness = 0.11;
        let mut cache = BucketMembership::default();
        cache.sync(Default::default(), &items, Some(&batch(1, &[])), classify);
        assert!(classify(&items[2]).is_empty()); // owns canonical camera + shadow only
        assert_eq!(cache.groups().count(), 4); // shared Back with different parameters
        for (key, members) in cache.groups() {
            assert_eq!(key.section, WHOLE_MESH_SECTION);
            assert!(matches!(
                key.purpose,
                BucketPurpose::Opaque | BucketPurpose::Shadow
            ));
            if stock_pbr_cull(key.variant) == Some(Back) {
                assert_eq!(members.as_slice(), &[0, 3]);
            } else {
                assert_eq!(stock_pbr_cull(key.variant), Some(Front));
                assert_eq!(members.as_slice(), &[1]);
            }
        }
        items[0].model = glam::Mat4::from_translation(glam::Vec3::X);
        let work = cache.sync(
            Default::default(),
            &items,
            Some(&batch(2, &[(0, 1, InstanceChange::TRANSFORM)])),
            classify,
        );
        assert_eq!((work.checked, work.changed_groups), (0, 0));
        items[0].model = glam::Mat4::from_scale(glam::vec3(-1., 1., 1.));
        let work = cache.sync(
            Default::default(),
            &items,
            Some(&batch(3, &[(0, 1, InstanceChange::TRANSFORM)])),
            classify,
        );
        assert_eq!(work.checked, 1);
        assert_eq!(cache.groups().count(), 6);
        assert_ne!(stock_pbr_variant(&items[0]), stock_pbr_variant(&items[3]));
        assert_eq!(stock_pbr_cull(stock_pbr_variant(&items[0])), Some(Back));
        items[0].model = glam::Mat4::from_scale(glam::vec3(0., 1., 1.));
        assert_eq!(stock_pbr_cull(stock_pbr_variant(&items[0])), Some(Off));
        assert_eq!(classify(&items[0]).len(), 2); // grouped even for a singular matrix
        items[0].transparent = true;
        assert!(!items[0].uses_sided_pbr());
        let keys = classify(&items[0]);
        assert_eq!(keys.len(), 1);
        assert_eq!(keys[0].purpose, BucketPurpose::Glass);
    }

    #[test]
    fn stock_sphere_capture_membership_is_independent_of_camera_lod_and_cull() {
        use crate::resources::{stock_pbr_cull, stock_pbr_variant};
        use crate::shader_graph::SgCull::{Back, Front, Off};
        let classify = |i: &InstanceSnapshot| {
            let mut keys = Vec::new();
            let sided = i.uses_sided_pbr();
            base_keys(
                &mut keys,
                i,
                uses_capture_base(i),
                sided || i.sectioned,
                stock_pbr_variant(i),
                sided,
            );
            keys
        };
        let mut items = vec![
            item(1, MeshId::SPHERE.0),
            item(2, MeshId::SPHERE.0),
            item(3, MeshId::SPHERE.0),
            item(4, MeshId::SPHERE.0),
        ];
        for (i, cull) in items.iter_mut().zip([Back, Back, Front, Off]) {
            i.material.cull = cull;
        }
        items[1].model = glam::Mat4::from_scale(glam::vec3(-1., 1., 1.));
        items[2].sectioned = true;
        items[2].section = 0;
        let mut cache = BucketMembership::default();
        cache.sync(Default::default(), &items, Some(&batch(1, &[])), classify);
        let captures: Vec<_> = cache
            .groups()
            .filter(|(k, _)| k.purpose == BucketPurpose::CaptureBase)
            .collect();
        assert_eq!(captures.len(), 3);
        assert!(captures
            .iter()
            .any(|(k, ids)| stock_pbr_cull(k.variant) == Some(Back) && ids.as_slice() == [0]));
        assert!(captures
            .iter()
            .any(|(k, ids)| k.variant == stock_pbr_variant(&items[1]) && ids.as_slice() == [1]));
        assert!(captures
            .iter()
            .any(|(k, ids)| stock_pbr_cull(k.variant) == Some(Off) && ids.as_slice() == [3]));
        // Camera might select coarse LOD on these same spheres, or cull them
        // altogether; neither invalidates the immutable probe-base list.
        let camera = project(&cache, false, |_| false, |_| 1, Some(|id| id == 2));
        assert_eq!(camera.opaque.len(), 1);
        assert_eq!(camera.opaque[0].4, 1);
        assert_eq!(camera.opaque[0].5.as_slice(), &[2]);
        assert_eq!(
            cache
                .groups()
                .filter(|(k, _)| k.purpose == BucketPurpose::CaptureBase)
                .count(),
            3
        );
        assert!(cache
            .groups()
            .filter(|(k, _)| k.purpose == BucketPurpose::Opaque && k.probe_base)
            .all(|(_, ids)| ids.iter().all(|&id| id < 2)));
    }

    fn batch(revision: u64, events: &[(usize, u64, u8)]) -> InstanceChangeBatch {
        InstanceChangeBatch {
            revision,
            events: events
                .iter()
                .map(|&(index, object_id, flags)| InstanceChange {
                    index,
                    object_id,
                    flags,
                })
                .collect::<Vec<_>>()
                .into(),
        }
    }

    #[test]
    fn prepass_cpu_proof_is_conservative_for_non_normal_values() {
        for d in [0.0, -0.0, -1.0, f32::from_bits(1), f32::NAN, f32::INFINITY] {
            assert!(!definitely_depth_faded(d));
        }
        assert!(definitely_depth_faded(f32::MIN_POSITIVE));
        assert!(definitely_depth_faded(0.14));
    }

    #[test]
    fn prepass_fade_proof_follows_material_changes_without_regrouping() {
        let mut cache = BucketMembership::default();
        let k = key(BucketPurpose::Opaque, 1, 0);
        let schema = MembershipSchema::default();
        let mut items = vec![item(1, 1), item(2, 1)];
        cache.sync(schema, &items, Some(&batch(1, &[])), classify);
        let members = Arc::clone(cache.groups.get(&k).unwrap());
        items[0].material.fade_distance = 0.14;
        cache.sync(
            schema,
            &items,
            Some(&batch(2, &[(0, 1, InstanceChange::MATERIAL)])),
            classify,
        );
        assert!(!cache.excludes_depth_draw(k, true)); // mixed: never reject by the first member
        items[1].material.fade_distance = 0.14;
        cache.sync(
            schema,
            &items,
            Some(&batch(3, &[(1, 2, InstanceChange::MATERIAL)])),
            classify,
        );
        assert!(cache.excludes_depth_draw(k, true));
        // The raw WGSL vertex can change the object accessed by the depth
        // fragment, even when its source group is entirely faded.
        assert!(!cache.excludes_depth_draw(k, false));
        assert!(Arc::ptr_eq(&members, cache.groups.get(&k).unwrap()));
        items[0].material.fade_distance = f32::NAN; // WGSL NaN > 0 is false
        cache.sync(
            schema,
            &items,
            Some(&batch(4, &[(0, 1, InstanceChange::MATERIAL)])),
            classify,
        );
        assert!(!cache.excludes_depth_draw(k, true));
        items.clear();
        cache.sync(schema, &items, None, classify);
        assert!(!cache.excludes_depth_draw(k, true)); // missing/unknown groups fail open
    }

    #[test]
    fn stable_and_transform_only_frames_keep_the_same_member_storage() {
        let mut cache = BucketMembership::default();
        let mut items = vec![item(1, 1), item(2, 1), item(3, 0)];
        let schema = MembershipSchema {
            scene: 1,
            ..Default::default()
        };
        assert_eq!(
            cache
                .sync(schema, &items, Some(&batch(1, &[])), classify)
                .checked,
            3
        );
        let before = cache
            .groups()
            .map(|(k, v)| (k, Arc::clone(v)))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(
            cache.sync(schema, &items, Some(&batch(2, &[])), |_| panic!(
                "camera-only frame classified instances"
            )),
            MembershipWork::default()
        );
        items[0].model = glam::Mat4::from_translation(glam::Vec3::X);
        assert_eq!(
            cache.sync(
                schema,
                &items,
                Some(&batch(
                    3,
                    &[(0, 1, InstanceChange::TRANSFORM | InstanceChange::BOUNDS)]
                )),
                |_| panic!("transform altered membership")
            ),
            MembershipWork::default()
        );
        for (key, members) in cache.groups() {
            assert!(Arc::ptr_eq(members, &before[&key]));
        }
    }

    #[test]
    fn replacement_and_removal_patch_only_affected_groups() {
        let mut cache = BucketMembership::default();
        let schema = MembershipSchema {
            scene: 1,
            ..Default::default()
        };
        let mut items = vec![item(10, 0), item(20, 1), item(30, 2)];
        cache.sync(schema, &items, Some(&batch(1, &[])), classify);
        let unchanged_key = key(BucketPurpose::Opaque, 0, 0);
        let unaffected = cache
            .groups()
            .find(|(k, _)| *k == unchanged_key)
            .unwrap()
            .1
            .clone();

        items[1] = item(40, 4);
        items[1].transparent = true;
        items[1].cast_shadows = false;
        items[1].material.sg_params_key = 123;
        items.pop();
        let work = cache.sync(
            schema,
            &items,
            Some(&batch(
                2,
                &[
                    (
                        1,
                        40,
                        InstanceChange::CREATED
                            | InstanceChange::REMOVED
                            | InstanceChange::MATERIAL
                            | InstanceChange::VISIBILITY,
                    ),
                    (2, 30, InstanceChange::REMOVED),
                ],
            )),
            classify,
        );
        assert!(!work.full);
        assert_eq!(work.checked, 1);
        let groups = cache.groups().collect::<BTreeMap<_, _>>();
        assert!(Arc::ptr_eq(groups[&unchanged_key], &unaffected));
        assert_eq!(groups[&key(BucketPurpose::Glass, 4, 123)].as_slice(), [1]);
        assert_eq!(
            groups[&key(BucketPurpose::MaterialGeometry, 4, 123)].as_slice(),
            [1]
        );
        assert_eq!(
            groups[&key(BucketPurpose::MaterialFullscreen, 4, 123)].as_slice(),
            [1]
        );
        assert!(!groups
            .keys()
            .any(|k| matches!(k.mesh, 1 | 2) || k.mesh == 4 && k.purpose == BucketPurpose::Shadow));

        items.push(item(50, 0));
        let work = cache.sync(
            schema,
            &items,
            Some(&batch(3, &[(2, 50, InstanceChange::CREATED)])),
            classify,
        );
        assert!(!work.full);
        assert_eq!(work.checked, 1);
        assert_eq!(
            cache
                .groups()
                .find(|(k, _)| *k == unchanged_key)
                .unwrap()
                .1
                .as_slice(),
            [0, 2]
        );
    }

    #[test]
    fn camera_projection_cannot_remove_an_offscreen_shadow_caster() {
        let mut cache = BucketMembership::default();
        let mut a = item(1, 0);
        let mut b = item(2, 0);
        a.material.sg_params_key = 1;
        b.material.sg_params_key = 2;
        cache.sync(
            MembershipSchema::default(),
            &[a, b],
            Some(&batch(1, &[])),
            classify,
        );
        let frame = project(
            &cache,
            false,
            |_| false,
            |id| id as u8,
            Some(|slot| slot == 1),
        );
        assert_eq!(frame.opaque.len(), 1);
        assert_eq!(frame.opaque[0].5.as_slice(), [1]);
        assert_eq!(frame.shadow.len(), 2);
        assert_eq!(frame.shadow[0].4, 0);
        assert_eq!(frame.shadow[0].5.as_slice(), [0]);
        assert_eq!(frame.shadow[1].4, 1);
        assert_eq!(frame.shadow[1].5.as_slice(), [1]);
        assert_eq!(frame.fullscreen.len(), 1);
        assert_eq!(frame.fullscreen[&17], (2, 1, 0, 1));
    }

    #[test]
    fn journal_gap_and_binding_revision_resynchronize() {
        let mut cache = BucketMembership::default();
        let schema = MembershipSchema {
            scene: 1,
            ..Default::default()
        };
        let mut items = vec![item(1, 0), item(2, 1)];
        cache.sync(schema, &items, Some(&batch(1, &[])), classify);
        items.swap(0, 1);
        assert!(
            cache
                .sync(schema, &items, Some(&batch(3, &[])), classify)
                .full
        );
        let key_before = key(BucketPurpose::Opaque, 0, 0);
        assert_eq!(
            cache
                .groups()
                .find(|(k, _)| *k == key_before)
                .unwrap()
                .1
                .as_slice(),
            [1]
        );
        let changed = MembershipSchema {
            custom_layout: 2,
            ..schema
        };
        assert!(
            cache
                .sync(changed, &items, Some(&batch(4, &[])), classify)
                .full
        );
    }
}

// Cull arena source slots are resident until they are overwritten or the
// buffer is recreated. Inactive tails are never read by the indirect draws.
const WORDS_PER_SLOT: usize = crate::resources::GRAPH_SLOT_ENTRIES as usize;
#[cfg(test)]
const DRAW_SLOTS: usize = crate::resources::MAX_GRAPH_DRAWS
    + crate::resources::MAX_SHADOW_GRAPH_DRAWS
    + crate::resources::MAX_MATERIAL_PASS_DRAWS;

struct SharedChunk {
    source: std::sync::Weak<Vec<u32>>,
    start: usize,
    len: usize,
}

#[derive(Default)]
pub(super) struct ResidentBucketSources {
    layout: Option<(u64, u64)>,
    words: Vec<u32>,
    // Zero = unknown (new buffer or a GPU procedural writer).
    known_prefix: Vec<u16>,
    shared_chunks: Vec<Option<SharedChunk>>,
    pub compared_words: u64,
    dirty: Vec<std::ops::Range<usize>>,
}

impl ResidentBucketSources {
    #[cfg(test)]
    pub(super) fn begin(&mut self, layout: (u64, u64)) {
        self.begin_sized(layout, DRAW_SLOTS);
    }
    pub(super) fn begin_sized(&mut self, layout: (u64, u64), slots: usize) {
        self.dirty.clear();
        self.compared_words = 0;
        if self.layout != Some(layout) || self.known_prefix.len() != slots {
            self.known_prefix.resize(slots, 0);
            self.known_prefix.fill(0);
            self.shared_chunks.clear();
            self.shared_chunks.resize_with(slots, || None);
            self.layout = Some(layout);
        }
    }

    pub(super) fn stage_shared(
        &mut self,
        slot: usize,
        source: &Arc<Vec<u32>>,
        start: usize,
        len: usize,
    ) {
        // A retained Weak keeps this address from being reused by another
        // allocation. Arc::make_mut also detaches the Weak before mutation.
        // An unchanged structural chunk needs no linear prefix comparison.
        if self.shared_chunks[slot].as_ref().is_some_and(|chunk| {
            chunk.source.as_ptr() == Arc::as_ptr(source) && chunk.start == start && chunk.len >= len
        }) {
            return;
        }
        self.stage(slot, &source[start..start + len]);
        self.shared_chunks[slot] = Some(SharedChunk {
            source: Arc::downgrade(source),
            start,
            len,
        });
    }

    pub(super) fn stage(&mut self, slot: usize, source: &[u32]) {
        assert!(source.len() <= WORDS_PER_SLOT);
        if source.is_empty() {
            return;
        }
        let start = slot * WORDS_PER_SLOT;
        let end = start + source.len();
        self.shared_chunks[slot] = None;
        let known = self.known_prefix[slot] as usize;
        if known >= source.len() {
            self.compared_words += source.len() as u64;
            if &self.words[start..end] == source {
                return;
            }
        }
        self.words
            .resize(self.known_prefix.len() * WORDS_PER_SLOT, 0);
        self.words[start..end].copy_from_slice(source);
        self.known_prefix[slot] = known.max(source.len()) as u16;
        if let Some(last) = self.dirty.last_mut() {
            if last.end == start {
                last.end = end;
                return;
            }
        }
        self.dirty.push(start..end);
    }

    pub(super) fn mark_gpu(&mut self, slot: usize) {
        self.known_prefix[slot] = 0;
        self.shared_chunks[slot] = None;
    }

    pub(super) fn slot(&self, slot: usize, count: usize) -> &[u32] {
        assert!(count <= self.known_prefix[slot] as usize);
        let start = slot * WORDS_PER_SLOT;
        &self.words[start..start + count]
    }

    pub(super) fn force_full_upload(&mut self) {
        self.words
            .resize(self.known_prefix.len() * WORDS_PER_SLOT, 0);
        self.dirty.clear();
        self.dirty.push(0..self.words.len());
    }

    pub(super) fn dirty_regions(&self) -> impl Iterator<Item = (usize, &[u32])> {
        self.dirty
            .iter()
            .map(|range| (range.start, &self.words[range.clone()]))
    }
}

#[cfg(test)]
mod gpu_source_tests {
    use super::*;
    #[test]
    fn resident_slots_stage_only_new_or_changed_live_prefixes() {
        let mut arena = ResidentBucketSources::default();
        arena.begin((10, 1024));
        arena.stage(2, &[1, 4, 8]);
        arena.stage(3, &[2, 6]);
        assert_eq!(arena.dirty, [512..515, 768..770]);
        arena.begin((10, 1024));
        arena.stage(2, &[1, 4]);
        arena.stage(3, &[2, 7]);
        assert_eq!(arena.dirty, [768..770]);
        assert_eq!(arena.slot(3, 2), [2, 7]);
    }

    #[test]
    fn unchanged_shared_chunks_need_no_linear_comparison() {
        let mut arena = ResidentBucketSources::default();
        let mut source = Arc::new(vec![2, 4, 9]);
        arena.begin((1, 16));
        arena.stage_shared(0, &source, 1, 2);
        arena.begin((1, 16));
        arena.stage_shared(0, &source, 1, 2);
        assert!(arena.dirty.is_empty());
        assert_eq!(arena.compared_words, 0);
        Arc::make_mut(&mut source)[1] = 6;
        arena.stage_shared(0, &source, 1, 2);
        assert_eq!(arena.dirty, [0..2]);
        assert_eq!(arena.slot(0, 2), [6, 9]);
    }

    #[test]
    fn cull_resize_and_gpu_to_cpu_slot_reuse_force_upload() {
        let mut arena = ResidentBucketSources::default();
        arena.begin((10, 1024));
        arena.stage(0, &[5]);
        arena.begin((10, 1024));
        arena.mark_gpu(0);
        arena.begin((10, 1024));
        arena.stage(0, &[5]);
        assert_eq!(arena.dirty, [0..1]);
        arena.begin((11, 1024));
        arena.stage(0, &[5]);
        assert_eq!(arena.dirty, [0..1]);
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct EligibilitySchema {
    pub scene: u64,
    pub asset_associations: u64,
    pub mesh_sequence: u64,
    pub mesh_count: u64,
    pub instance_capacity: u64,
}

/// Static bounds eligibility is not the visibility result. The latter must
/// still be recomputed for the current view and depth history.
#[derive(Default)]
pub(super) struct ResidentCullEligibility {
    schema: Option<EligibilitySchema>,
    revision: u64,
    data: Vec<u32>,
    dirty: Vec<std::ops::Range<usize>>,
}

impl ResidentCullEligibility {
    pub(super) fn invalidate(&mut self) {
        self.schema = None;
        self.revision = 0;
    }

    pub(super) fn sync(
        &mut self,
        static_schema: Option<EligibilitySchema>,
        changes: Option<&InstanceChangeBatch>,
        count: usize,
        mut eligible: impl FnMut(usize) -> u32,
    ) -> u32 {
        self.dirty.clear();
        let same = static_schema.is_some()
            && self.schema == static_schema
            && self.data.len() == count
            && self.revision != 0;
        if same && changes.is_some_and(|batch| batch.revision == self.revision) {
            return 0;
        }
        let delta = changes.filter(|batch| {
            same && batch.revision == self.revision.wrapping_add(1)
                && batch.events.iter().all(|edit| edit.index < count)
                && batch
                    .events
                    .windows(2)
                    .all(|pair| pair[0].index < pair[1].index)
        });
        let Some(delta) = delta else {
            self.data.clear();
            self.data.extend((0..count).map(eligible));
            if count != 0 {
                self.dirty.push(0..count);
            }
            self.schema = static_schema;
            self.revision = changes.map_or(0, |batch| batch.revision);
            return count as u32;
        };
        for edit in delta.events.iter() {
            let at = edit.index;
            let value = eligible(at);
            if self.data[at] == value {
                continue;
            }
            self.data[at] = value;
            if let Some(last) = self.dirty.last_mut() {
                if last.end == at {
                    last.end += 1;
                    continue;
                }
            }
            self.dirty.push(at..at + 1);
        }
        self.revision = delta.revision;
        delta.events.len() as u32
    }

    pub(super) fn words(&self) -> &[u32] {
        &self.data
    }

    pub(super) fn dirty_regions(&self) -> impl Iterator<Item = (usize, &[u32])> {
        self.dirty
            .iter()
            .map(|range| (range.start, &self.data[range.clone()]))
    }
}

#[cfg(test)]
mod eligibility_tests {
    use super::*;
    use crate::snapshot::InstanceChange;
    fn batch(revision: u64, indices: &[usize]) -> InstanceChangeBatch {
        InstanceChangeBatch {
            revision,
            events: indices
                .iter()
                .map(|&index| InstanceChange {
                    index,
                    object_id: index as u64 + 1,
                    flags: InstanceChange::BOUNDS,
                })
                .collect::<Vec<_>>()
                .into(),
        }
    }

    #[test]
    fn stable_mask_has_no_cpu_walk_and_invalid_bounds_patch_only_one_gpu_word() {
        let mut mask = ResidentCullEligibility::default();
        let initial = Some(EligibilitySchema::default());
        let mut bounds = [1.0f32, 4.0, 3.0];
        let first = mask.sync(initial, Some(&batch(1, &[])), 3, |i| {
            u32::from(bounds[i].is_finite())
        });
        assert_eq!(first, 3);
        assert_eq!(mask.dirty, [0..3]);
        assert_eq!(
            mask.sync(initial, Some(&batch(2, &[])), 3, |_| panic!(
                "camera is not eligibility invalidation"
            )),
            0
        );
        assert!(mask.dirty.is_empty());
        bounds[1] = f32::INFINITY;
        assert_eq!(
            mask.sync(initial, Some(&batch(3, &[1])), 3, |i| u32::from(
                bounds[i].is_finite()
            )),
            1
        );
        assert_eq!(mask.data, [1, 0, 1]);
        assert_eq!(mask.dirty, [1..2]);
    }

    #[test]
    fn unknown_dynamic_runtime_mesh_change_and_gap_force_revalidation() {
        let mut mask = ResidentCullEligibility::default();
        let a = Some(EligibilitySchema::default());
        let b = Some(EligibilitySchema {
            mesh_sequence: 2,
            ..EligibilitySchema::default()
        });
        mask.sync(a, Some(&batch(1, &[])), 2, |_| 1);
        assert_eq!(mask.sync(None, Some(&batch(2, &[])), 2, |_| 0), 2);
        assert_eq!(mask.data, [0, 0]);
        assert_eq!(mask.sync(a, Some(&batch(3, &[])), 2, |_| 1), 2);
        assert_eq!(mask.sync(b, Some(&batch(4, &[])), 2, |i| i as u32), 2);
        assert_eq!(mask.sync(b, Some(&batch(6, &[])), 2, |_| 0), 2);
        assert_eq!(mask.dirty, [0..2]);
    }
}
