//! Offline .ges migration (tools can save SceneData without constructing a World).
//! Only the render defaults relevant to scatter are copied. Script/physics and
//! transform ownership stay with the original surface. Prefabs remain templates.
use super::*;

pub(super) fn detach(doc: &mut GesDocument) -> Result<(), String> {
    fn has_scatter(n: &GesNode) -> bool {
        n.mesh
            .as_ref()
            .is_some_and(|m| m.grass.is_some() || m.scatter.is_some())
            || n.children.iter().any(has_scatter)
    }
    if !doc.nodes.iter().any(has_scatter) {
        return Ok(());
    }
    fn reserve(nodes: &[GesNode], used: &mut HashSet<u64>) {
        for n in nodes {
            used.insert(n.id);
            reserve(&n.children, used);
        }
    }
    let mut used: HashSet<_> = doc.scatter_fields.iter().map(|f| f.owner.id).collect();
    reserve(&doc.nodes, &mut used);
    fn visit(
        nodes: &mut [GesNode],
        parent: Option<Mat4>,
        fields: &mut Vec<GesSceneScatterField>,
        used: &mut HashSet<u64>,
    ) -> Result<(), String> {
        for n in nodes {
            let t = n.transform;
            let local = trs(
                Vec3::from_array(t.pos),
                Vec3::new(t.rot_x, t.rot_y, t.rot_z),
                Vec3::from_array(t.scale),
            );
            let world = parent.map_or(local, |p| p * local);
            if let Some(m) = n
                .mesh
                .as_mut()
                .filter(|m| m.grass.is_some() || m.scatter.is_some())
            {
                if n.kind != GesKind::Mesh || n.id == 0 {
                    return Err("миграция расселения: отсутствует постоянный ID меш-ноды".into());
                }
                let mut id = derived_id(n.id, 0x474549);
                while id == 0 || !used.insert(id) {
                    id = id.wrapping_add(1);
                }
                let mut owner = GesNode::bare(id, &n.name, GesKind::Mesh, GesTransform::default());
                owner.enabled = n.enabled;
                owner.layer = n.layer;
                owner.mesh = Some(GesMesh {
                    material: m.material.clone(),
                    transparent: m.transparent,
                    cast_shadows: m.cast_shadows,
                    lod_override: m.lod_override,
                    refl_probes: m.refl_probes.clone(),
                    refl_probe_anchor: m.refl_probe_anchor,
                    grass: m.grass.take(),
                    scatter: m.scatter.take(),
                    ..GesMesh::default()
                });
                fields.push(GesSceneScatterField {
                    owner,
                    basis: world.to_cols_array(),
                    seed_id: n.id,
                });
            }
            visit(&mut n.children, Some(world), fields, used)?;
        }
        Ok(())
    }
    visit(&mut doc.nodes, None, &mut doc.scatter_fields, &mut used)
}
