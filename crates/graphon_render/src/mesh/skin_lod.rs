//! Separate skinned streams share the base animator and surface bindings.
//! Each stream remains a normal single-level GEM with its own vertex weights.
use super::{MeshAsset, MeshId, MeshLibrary, LOD_SCREEN_THRESHOLDS};

const THRESHOLDS: [f32; 4] = [
    LOD_SCREEN_THRESHOLDS[1],
    LOD_SCREEN_THRESHOLDS[2],
    LOD_SCREEN_THRESHOLDS[3],
    0.025,
];
pub const SKIN_LOD_COUNT: usize = THRESHOLDS.len() + 1;

fn compatible(base: &MeshAsset, other: &MeshAsset) -> bool {
    let (Some(a), Some(b)) = (&base.skin, &other.skin) else {
        return false;
    };
    base.morphs.is_none()
        && other.morphs.is_none()
        && base.lods.is_empty()
        && other.lods.is_empty()
        && a.skeleton.names == b.skeleton.names
        && a.skeleton.parents == b.skeleton.parents
        && a.skeleton.inverse_binds == b.skeleton.inverse_binds
        && base
            .surfaces
            .iter()
            .map(|s| &s.name)
            .eq(other.surfaces.iter().map(|s| &s.name))
}

impl MeshLibrary {
    pub(super) fn refresh_skin_lods(&mut self, changed: MeshId) {
        let Some((prefix, level)) = self.name_of(changed).rsplit_once("_SLOD") else {
            return;
        };
        if level.len() != 1 || !level.parse::<usize>().is_ok_and(|i| i < SKIN_LOD_COUNT) {
            return;
        }
        let Some(base) = self.id_of(&format!("{prefix}_SLOD0")) else {
            return;
        };
        let mut group = vec![base];
        for i in 1..SKIN_LOD_COUNT {
            let Some(id) = self.id_of(&format!("{prefix}_SLOD{i}")) else {
                break;
            };
            if !compatible(self.asset(base), self.asset(id)) {
                log::warn!("incompatible skinned LOD: {prefix}_SLOD{i}");
                break;
            }
            group.push(id);
        }
        if group.len() > 1 {
            self.skin_lods.insert(base, group);
        } else {
            self.skin_lods.remove(&base);
        }
    }

    pub fn skinned_draw_mesh(
        &self,
        base: MeshId,
        pinned: Option<u8>,
        screen_radius: impl FnOnce(&MeshAsset) -> f32,
        bias: f32,
    ) -> MeshId {
        let Some(group) = self.skin_lods.get(&base) else {
            return base;
        };
        let index = pinned
            .map(usize::from)
            .unwrap_or_else(|| level(screen_radius(self.asset(base)) * bias.exp2(), 0));
        group[index.min(group.len() - 1)]
    }
}

fn level(radius: f32, previous: usize) -> usize {
    let desired = THRESHOLDS
        .iter()
        .take_while(|&&limit| radius < limit)
        .count();
    if desired < previous && radius < THRESHOLDS[previous - 1] * super::LOD_HYSTERESIS {
        previous
    } else {
        desired
    }
}

const FADE_SECONDS: f32 = 0.18;

struct Transition {
    generation: u64,
    target: usize,
    source: usize,
    progress: f32,
    time: f32,
    seen: bool,
}

/// View-local history, keyed by actor rather than by a shared mesh or section.
#[derive(Default)]
pub struct SkinLodHistory(std::collections::HashMap<u64, Transition>);

impl SkinLodHistory {
    pub fn begin_frame(&mut self, reset: bool) {
        if reset {
            self.0.clear();
        }
        self.0.retain(|_, entry| std::mem::take(&mut entry.seen));
    }

    /// The second draw is the outgoing stream plus the incoming coverage.
    pub fn select(
        &mut self,
        meshes: &MeshLibrary,
        actor: u64,
        base: MeshId,
        pinned: Option<u8>,
        time: f32,
        projected_radius: impl FnOnce(&MeshAsset) -> f32,
    ) -> (MeshId, Option<(MeshId, f32)>) {
        let Some(group) = meshes.skin_lods.get(&base) else {
            return (base, None);
        };
        if let Some(k) = pinned {
            self.0.remove(&actor);
            return (group[usize::from(k).min(group.len() - 1)], None);
        }
        let asset = meshes.asset(base);
        let radius = projected_radius(asset);
        let initial = || {
            let target = level(radius, 0).min(group.len() - 1);
            Transition {
                generation: asset.generation,
                target,
                source: target,
                progress: 1.,
                time,
                seen: true,
            }
        };
        let entry = self.0.entry(actor).or_insert_with(initial);
        if entry.generation != asset.generation
            || entry.target >= group.len()
            || entry.source >= group.len()
            || time < entry.time
        {
            *entry = initial();
        }
        entry.seen = true;
        let dt = time - entry.time;
        entry.time = time;
        let next = level(radius, entry.target).min(group.len() - 1);
        if next != entry.target {
            if next == entry.source && entry.progress < 1. {
                std::mem::swap(&mut entry.source, &mut entry.target);
                entry.progress = 1. - entry.progress;
            } else {
                entry.source = entry.target;
                entry.target = next;
                // Discontinuous seeks without a simulation tick are still images.
                entry.progress = if dt == 0. { 1. } else { 0. };
            }
        }
        entry.progress = (entry.progress + dt / FADE_SECONDS).min(1.);
        let t = entry.progress;
        let previous = (t < 1.).then(|| (group[entry.source], t * t * (3. - 2. * t)));
        (group[entry.target], previous)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::anim::Skeleton;
    use crate::mesh::{cube, LoadedMesh, SkinAsset};
    use std::sync::Arc;

    fn stream(joint: &str) -> LoadedMesh {
        let cpu = cube();
        let n = cpu.vertices.len();
        let skeleton = Arc::new(Skeleton {
            name: "shared".into(),
            parents: vec![-1],
            names: vec![joint.into()],
            rest_local: vec![Default::default()],
            inverse_binds: vec![glam::Mat4::IDENTITY],
        });
        LoadedMesh {
            cpu,
            skin: Some(SkinAsset {
                joints: vec![[0; 4]; n],
                weights: vec![[1., 0., 0., 0.]; n],
                skeleton,
                clips: Default::default(),
                modifiers: vec![],
                blend_spaces: vec![],
                sections: vec![],
                clip_tags: vec![],
            }),
            surfaces: vec![],
            lods: vec![],
            cols: vec![],
            morphs: None,
            bvh: None,
        }
    }

    #[test]
    fn skin_lod_hysteresis_fade_reversal_and_pin() {
        let mut lib = MeshLibrary::procedural();
        let base = lib.push_full("Actor_SLOD0".into(), stream("Root"));
        let far = lib.push_full("Actor_SLOD1".into(), stream("Root"));
        let mut history = SkinLodHistory::default();
        let mut sample = |actor, time, r, pin| history.select(&lib, actor, base, pin, time, |_| r);
        assert_eq!(sample(1, 0., 0.36, None), (base, None));
        let half = sample(1, 0.09, 0.349, None);
        assert_eq!(half, (far, Some((base, 0.5))));
        assert_eq!(sample(1, 0.09, 0.351, None), half);
        assert_eq!(sample(2, 0.09, 0.351, None), (base, None));
        assert_eq!(sample(1, 0.09, 0.41, None), (base, Some((far, 0.5))));
        assert_eq!(sample(1, 0.3, 0.41, None), (base, None));
        assert_eq!(sample(1, 0.31, 0.36, Some(1)), (far, None));
        assert_eq!(sample(1, 0.32, 0.36, None), (base, None));
        history.begin_frame(false);
        history.begin_frame(false);
        assert!(history.0.is_empty());
    }

    #[test]
    fn skin_lod_selection_retirement_and_reimport() {
        let mut lib = MeshLibrary::procedural();
        let ids: Vec<_> = (0..5)
            .map(|i| lib.push_full(format!("Actor_SLOD{i}"), stream("Root")))
            .collect();
        let root = ids[0];
        lib.retire_unused(&[root.0].into(), &Default::default());
        for (i, r) in [0.4, 0.2, 0.1, 0.05, 0.01].into_iter().enumerate() {
            assert_eq!(lib.skinned_draw_mesh(root, None, |_| r, 0.), ids[i]);
        }
        assert_eq!(lib.skinned_draw_mesh(root, None, |_| 0.2, 1.), root);
        assert_eq!(
            lib.skinned_draw_mesh(root, Some(3), |_| panic!(), 0.),
            ids[3]
        );
        assert_eq!(
            lib.skinned_draw_mesh(ids[1], None, |_| panic!(), 0.),
            ids[1]
        );
        let bad = stream("Incompatible");
        lib.replace(ids[2], bad.cpu, bad.skin);
        assert_eq!(lib.skinned_draw_mesh(root, None, |_| 0., 0.), ids[1]);
        lib.retire_unused(&Default::default(), &Default::default());
        assert!(lib.try_asset(root).is_none());
        assert!(lib.skin_lods.is_empty());
    }
}
