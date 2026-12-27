//! Capture immutable mesh-library ownership on the editor thread, not its vertices.
//! Expanding world-space LOD0 triangles belongs to the background job.
use super::*;
use crate::{scene::FogMediumMode, sequence::SeqTrack, world::World};
use graphon_render::mesh::{MeshId, MeshLibrary};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

#[derive(Debug, Clone)]
pub struct SourceInfo {
    pub id: u64,
    pub name: String,
    pub skipped: Option<String>,
    pub rule_indices: Vec<usize>,
}
struct Entry {
    id: u64,
    mesh: MeshId,
    generation: u64,
    tags: Vec<String>,
    transform: Mat4,
}
pub struct BakeSnapshot {
    library: Arc<MeshLibrary>,
    matrix: Mat4,
    dims: [u32; 3],
    format: FogBakeFormat,
    rules: Vec<FogBakeRule>,
    entries: Vec<Entry>,
}
impl BakeSnapshot {
    pub fn expand(&self) -> Result<BakeInput, String> {
        self.expand_with_cancel(&AtomicBool::new(false))
    }
    pub fn expand_with_cancel(&self, cancel: &AtomicBool) -> Result<BakeInput, String> {
        let mut sources = Vec::new();
        for e in &self.entries {
            check_cancel(cancel)?;
            let mesh = self
                .library
                .try_asset(e.mesh)
                .ok_or("Missing captured mesh")?;
            if !mesh.cpu.indices.len().is_multiple_of(3) {
                return Err(format!("Source {}: incomplete triangle stream", e.id));
            }
            let mut triangles = Vec::new();
            triangles
                .try_reserve_exact(mesh.cpu.indices.len() / 3)
                .map_err(|_| "Insufficient fog capture memory")?;
            for (i, t) in mesh.cpu.indices.chunks_exact(3).enumerate() {
                if i % 1024 == 0 {
                    check_cancel(cancel)?;
                }
                let mut tri = [[0.; 3]; 3];
                for (p, &index) in tri.iter_mut().zip(t) {
                    let v = mesh
                        .cpu
                        .vertices
                        .get(index as usize)
                        .ok_or("Fog source has an invalid index")?;
                    let p_world = e.transform.transform_point3(Vec3::new(v[0], v[1], v[2]));
                    if !p_world.is_finite() {
                        return Err(format!("Source {}: invalid world vertex", e.id));
                    }
                    *p = p_world.to_array();
                }
                triangles.push(tri);
            }
            sources.push(BakeSource {
                id: e.id,
                tags: e.tags.clone(),
                triangles,
            });
        }
        Ok(BakeInput {
            local_to_world: self.matrix,
            resolution: self.dims,
            format: self.format,
            rules: self.rules.clone(),
            sources,
        })
    }
    fn marker(&self) -> u64 {
        let mut h = signature::header(self.matrix, self.dims, self.format, &self.rules);
        for e in &self.entries {
            h.u64(e.id);
            h.u64(e.mesh.0 as u64);
            h.u64(e.generation);
            h.matrix(e.transform);
            h.tags(&e.tags);
        }
        h.finish()
    }
}
pub fn capture(world: &World, volume: u64) -> Result<BakeInput, String> {
    snapshot(world, volume)?.expand()
}
pub fn marker(world: &World, volume: u64) -> u64 {
    collect(world, volume, false)
        .map(|(snap, _)| snap.marker())
        .unwrap_or(0)
}
pub fn snapshot(world: &World, volume: u64) -> Result<BakeSnapshot, String> {
    collect(world, volume, false).map(|v| v.0)
}
pub fn source_info(world: &World, volume: u64) -> Result<Vec<SourceInfo>, String> {
    collect(world, volume, true).map(|v| v.1)
}
fn transformed_bounds(m: Mat4, lo: Vec3, hi: Vec3) -> (Vec3, Vec3) {
    let c = m.transform_point3((lo + hi) * 0.5);
    let r = (hi - lo) * 0.5;
    let h = m.x_axis.truncate().abs() * r.x
        + m.y_axis.truncate().abs() * r.y
        + m.z_axis.truncate().abs() * r.z;
    (c - h, c + h)
}
fn reachable(volume: (Vec3, Vec3), src: (Vec3, Vec3), r: &FogBakeRule) -> bool {
    let (a, b) = src;
    let d = r.offset + r.distance;
    let ext = match r.mode {
        FogRuleMode::AboveSurface => Vec3::Y * d,
        FogRuleMode::BelowSurface => -Vec3::Y * d,
        FogRuleMode::InsideMesh => Vec3::ZERO,
        FogRuleMode::AroundSurface => Vec3::splat(d),
    };
    let lo = if r.mode == FogRuleMode::AroundSurface {
        a - ext
    } else {
        a + ext.min(Vec3::ZERO)
    };
    let hi = b + ext.max(Vec3::ZERO);
    lo.cmple(volume.1).all() && hi.cmpge(volume.0).all()
}
fn dynamic_ids(w: &World) -> HashSet<u64> {
    let mut ids = HashSet::new();
    let mut children: HashMap<u64, Vec<u64>> = HashMap::new();
    for g in &w.groups {
        if !g.behavior_graph.is_empty() {
            ids.insert(g.id);
        }
        if let Some(p) = g.parent {
            children.entry(p).or_default().push(g.id);
        }
    }
    for o in &w.instances {
        if o.physics
            .as_ref()
            .is_some_and(|p| p.kind != graphon_physics::BodyKind::Static)
            || !o.behavior_graph.is_empty()
            || o.ragdoll
        {
            ids.insert(o.id);
        }
        if let Some(p) = o.parent {
            children.entry(p).or_default().push(o.id);
        }
    }
    for a in w
        .sequence_asset
        .iter()
        .chain(w.sequence_layers.iter().map(|l| &l.asset))
    {
        for t in a
            .tracks
            .iter()
            .chain(a.takes.iter().flat_map(|t| t.tracks.iter()))
        {
            if let SeqTrack::Transform { entity, keys } = t {
                if !keys.is_empty() {
                    ids.insert(*entity);
                }
            }
        }
    }
    let mut work: Vec<_> = ids.iter().copied().collect();
    while let Some(p) = work.pop() {
        for &c in children.get(&p).into_iter().flatten() {
            if ids.insert(c) {
                work.push(c);
            }
        }
    }
    ids
}
fn shader_deforms(w: &World, uid: u64) -> bool {
    if uid == 0 {
        return false;
    }
    match w.shader_graphs.get(&uid) {
        Some(g) => {
            g.has_vertex_deformation()
                || g.nodes.iter().any(|n| {
                    matches!(
                        &n.kind,
                        graphon_render::shader_graph::SgNodeKind::FreeVertexOutput
                    )
                })
        }
        // Raw code cannot establish an immutable authored LOD0 silhouette.
        None => true,
    }
}
fn material_deforms(w: &World, mat: &graphon_render::snapshot::MaterialSnapshot, uid: u64) -> bool {
    if uid == 0 {
        return mat.tess.is_some() || shader_deforms(w, mat.shader);
    }
    let Some(asset) = w.materials.get(&uid) else {
        return true;
    };
    let deforms_ref = |g: &crate::scene::GesRef| {
        let uid = if g.uid != 0
            && (w.shader_graphs.contains_key(&g.uid) || w.shader_codes.contains_key(&g.uid))
        {
            Some(g.uid)
        } else {
            w.shader_uid_of(&g.path)
                .or_else(|| w.shader_code_uid_of(&g.path))
        };
        uid.is_none_or(|uid| shader_deforms(w, uid))
    };
    asset.tess.is_some()
        || (asset.base_pass && asset.shader.as_ref().is_some_and(deforms_ref))
        || asset
            .passes
            .iter()
            .filter(|p| p.execution == crate::graphon_material::MaterialPassExecution::Geometry)
            .any(|p| p.shader.as_ref().is_some_and(deforms_ref))
}

fn collect(w: &World, id: u64, want_info: bool) -> Result<(BakeSnapshot, Vec<SourceInfo>), String> {
    let v = w
        .fog_volume_nodes
        .iter()
        .find(|f| f.id == id)
        .ok_or("Fog volume not found")?;
    if v.medium.mode != FogMediumMode::BakedVolume {
        return Err("Fog volume is not in Baked Volume mode".into());
    }
    if !v.half_extents.is_finite() || v.half_extents.min_element() <= 0. {
        return Err("Invalid fog volume half extents".into());
    }
    let matrix = v.transform * Mat4::from_scale(v.half_extents);
    let b = &v.medium.bake;
    size(matrix, b.resolution, b.format, &b.rules, 0, DEFAULT_BUDGET)?;
    let region = transformed_bounds(matrix, -Vec3::ONE, Vec3::ONE);
    let moving = dynamic_ids(w);
    let mut infos = Vec::new();
    let mut entries = Vec::new();
    let mut ntri = 0usize;
    for o in &w.instances {
        let mut rules: Vec<_> = b
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| matches(r, &o.tags))
            .map(|(i, _)| i)
            .collect();
        if rules.is_empty() {
            continue;
        }
        let mesh = w.meshes.try_asset(o.instance.mesh);
        let x = o.instance.transform;
        let reason = if !o.enabled {
            Some("Объект выключен")
        } else if moving.contains(&o.id) {
            Some("Динамический объект, анимация или скриптовый трансформ")
        } else if w
            .deformable_scene
            .get(&o.id)
            .is_some_and(|d| d.has_simulator() || d.animation.is_some())
        {
            Some("Деформируемая геометрия")
        } else if !x.is_finite() || !x.inverse().is_finite() {
            Some("Некорректный мировой трансформ")
        } else if let Some(m) = mesh {
            if m.skin.is_some() || m.morphs.is_some() {
                Some("Скелетная анимация или morph targets")
            } else if material_deforms(w, &o.instance.material, o.instance.material_asset)
                || o.instance
                    .surface_mats
                    .values()
                    .any(|sm| material_deforms(w, &sm.material, sm.material_asset))
            {
                Some("Vertex deformation, tessellation or unknown shader geometry")
            } else if m.cpu.indices.is_empty() {
                Some("Нет треугольников LOD0")
            } else {
                let bounds = transformed_bounds(
                    x,
                    Vec3::from_array(m.aabb_min),
                    Vec3::from_array(m.aabb_max),
                );
                let reachable_rules: Vec<_> = rules
                    .iter()
                    .copied()
                    .filter(|&i| reachable(region, bounds, &b.rules[i]))
                    .collect();
                if reachable_rules.is_empty() {
                    Some("Вне области действия правил")
                } else {
                    rules = reachable_rules;
                    ntri = ntri
                        .checked_add(m.cpu.indices.len() / 3)
                        .ok_or("Fog triangle count overflow")?;
                    entries.push(Entry {
                        id: o.id,
                        mesh: o.instance.mesh,
                        generation: m.generation,
                        tags: o.tags.clone(),
                        transform: x,
                    });
                    None
                }
            }
        } else {
            Some("Меш не загружен")
        };
        if want_info {
            infos.push(SourceInfo {
                id: o.id,
                name: o.name.clone(),
                skipped: reason.map(str::to_owned),
                rule_indices: rules,
            });
        }
    }
    size(
        matrix,
        b.resolution,
        b.format,
        &b.rules,
        ntri,
        DEFAULT_BUDGET,
    )?;
    entries.sort_by_key(|e| e.id);
    infos.sort_by_key(|e| e.id);
    Ok((
        BakeSnapshot {
            library: w.meshes.clone(),
            matrix,
            dims: b.resolution,
            format: b.format,
            rules: b.rules.clone(),
            entries,
        },
        infos,
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        scene::{FogRuleMode::AboveSurface, FogRuleOp::Add, SceneData},
        world::World,
    };
    #[test]
    fn capture_tracks_world_geometry_filters_dynamic_and_ignores_runtime_tint() {
        let mut w = World::from_scene(&SceneData::demo());
        assert!(!w.instances.is_empty());
        let o = &mut w.instances[0];
        o.tags = vec!["fog.fixture".into()];
        o.enabled = true;
        o.physics = None;
        o.behavior_graph.clear();
        o.nav_source = true;
        o.ragdoll = false;
        o.instance.mesh = MeshId::PLANE;
        o.instance.material = Default::default();
        o.instance.material_asset = 0;
        o.instance.surface_mats.clear();
        o.parent = None;
        o.local = Mat4::from_translation(Vec3::new(0., -0.5, 0.));
        o.instance.transform = o.local;
        let oid = o.id;
        let volume_id = 0xf02a;
        w.fog_volume_nodes.push(Default::default());
        let v = w.fog_volume_nodes.last_mut().unwrap();
        v.id = volume_id;
        v.medium.mode = FogMediumMode::BakedVolume;
        v.half_extents = Vec3::ONE;
        v.transform = Mat4::IDENTITY;
        v.medium.bake.resolution = [1; 3];
        v.medium.bake.rules = vec![FogBakeRule {
            tags: vec!["fog".into()],
            include_children: true,
            mode: AboveSurface,
            operation: Add,
            density: 1.,
            distance: 1.,
            ..Default::default()
        }];
        let bakepoint = |w: &World| {
            let input = capture(w, volume_id).unwrap();
            bake(&input, DEFAULT_BUDGET, &AtomicBool::new(false), |_, _| {}).unwrap()
        };
        let baseline = bakepoint(&w);
        assert_eq!(baseline.density, [0.5]);
        let marker0 = marker(&w, volume_id);
        let snapshot0 = snapshot(&w, volume_id).unwrap();
        w.fog_volume_nodes.last_mut().unwrap().tint = [0.1, 0.8, 0.3];
        w.fog_volume_nodes.last_mut().unwrap().density = 17.;
        assert_eq!(marker(&w, volume_id), marker0);
        w.instances[0].instance.transform = Mat4::from_translation(Vec3::new(0., -0.25, 0.));
        assert_ne!(marker(&w, volume_id), marker0);
        let fresh = bakepoint(&w);
        assert_eq!(fresh.density, [0.75]);
        assert_ne!(baseline.fingerprint, fresh.fingerprint);
        assert_eq!(
            fingerprint(&snapshot0.expand().unwrap()),
            baseline.fingerprint
        );
        // Ordinary fragment-only graphs remain candidates; a hot graph change
        // that introduces vertex deformation invalidates the captured input.
        w.instances[0].instance.material_asset = 0;
        w.instances[0].instance.surface_mats.clear();
        w.instances[0].instance.material.shader = 0xf02b;
        w.shader_graphs.insert(
            0xf02b,
            graphon_render::ShaderGraph::new_surface("fog static fixture"),
        );
        let graph_marker = marker(&w, volume_id);
        assert_eq!(capture(&w, volume_id).unwrap().sources.len(), 1);
        w.shader_graphs.get_mut(&0xf02b).unwrap().nodes.push(
            graphon_render::shader_graph::SgNode::new(
                0xf02c,
                [0., 0.],
                graphon_render::shader_graph::SgNodeKind::VertexOutput,
            ),
        );
        assert_ne!(marker(&w, volume_id), graph_marker);
        assert!(source_info(&w, volume_id)
            .unwrap()
            .iter()
            .any(|e| e.id == oid && e.skipped.is_some()));
        assert!(capture(&w, volume_id).unwrap().sources.is_empty());
        w.instances[0].instance.material.shader = 0;

        w.instances[0].behavior_graph.push(7);
        let info = source_info(&w, volume_id).unwrap();
        assert!(info.iter().any(|e| e.id == oid && e.skipped.is_some()));
        assert!(capture(&w, volume_id).unwrap().sources.is_empty());
        w.instances[0].behavior_graph.clear();
        w.instances[0].tags.clear();
        assert!(source_info(&w, volume_id).unwrap().is_empty());
    }
}
