use super::*;
use graphon_render::mesh::{LoadedMesh, MeshLod, MeshSurface};

fn building_fixture() -> (World, u64) {
    let mut node = SceneData::demo().objects.remove(0);
    node.id = 41;
    node.parent = None;
    node.mesh = "cube".into();
    node.physics = None;
    node.nav_source = false;
    node.material = Default::default();
    node.surfaces.clear();
    let mut template = crate::scene::content_scene(
        "modular hall".into(),
        vec![node],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
        vec![],
    );
    template.prefab_packed = true;
    let mut world = World::from_scene(&SceneData::empty());
    let id = crate::scene::derived_id(100, 41);
    world.spawn_prefab_from_template(
        100,
        "building",
        1,
        "building.gesp".into(),
        &template,
        &[],
        Mat4::IDENTITY,
    );
    let lib = Arc::make_mut(&mut world.meshes);
    let cpu = lib.asset(MeshId::CUBE).cpu.clone();
    let n = cpu.indices.len() as u32;
    let make_sections = || {
        (0..2)
            .map(|i| MeshSurface {
                name: format!("wall {i}"),
                first_index: i * n / 2,
                index_count: n / 2,
            })
            .collect()
    };
    let mut coarse = cpu.clone();
    for v in &mut coarse.vertices {
        v[0] *= 0.6;
    }
    let mesh = lib.push_full(
        "packed fixture".into(),
        LoadedMesh {
            cpu,
            skin: None,
            morphs: None,
            bvh: None,
            surfaces: make_sections(),
            lods: vec![MeshLod {
                name: "L1".into(),
                cpu: coarse,
                surfaces: make_sections(),
            }],
            cols: vec![],
        },
    );
    let idx = world.index_of_id(id).unwrap();
    let instance = &mut world.instances[idx].instance;
    instance.mesh = mesh;
    instance.lod_override = Some(1);
    // Mirrored node transform and chosen LOD must reach the exact same instance row.
    instance.transform = Mat4::from_scale(glam::vec3(-1., 2., 1.));
    instance.prev_transform = instance.transform;
    for section in 0..2 {
        instance.surface_mats.insert(
            section,
            SurfaceMat {
                material: instance.material,
                sg_params: Default::default(),
                material_asset: 0,
                material_params: Default::default(),
                transparent: false,
            },
        );
    }
    (world, id)
}

#[test]
fn packed_prefab_consolidates_equal_sections_without_losing_id_or_lod() {
    let (mut world, id) = building_fixture();
    world.prefab_instances[0].template.prefab_packed = false;
    let legacy = world.extract(1.0, 60., 0.1, 1000.);
    let legacy: Vec<_> = legacy
        .instances
        .iter()
        .filter(|i| i.object_id == id)
        .cloned()
        .collect();
    assert_eq!(legacy.len(), 2);
    world.prefab_instances[0].template.prefab_packed = true;
    let snap = world.extract(1.0, 60., 0.1, 1000.);
    let packed: Vec<_> = snap
        .instances
        .iter()
        .filter(|i| i.object_id == id)
        .collect();
    assert_eq!(packed.len(),1,"a packed building must submit only one whole-mesh resident row, not one row per identical section");
    let mut expected = legacy[0].clone();
    expected.sectioned = false;
    assert_eq!(packed[0], &expected);
    assert_eq!(packed[0].lod_override, Some(1));
}

#[test]
fn packed_prefab_falls_back_on_material_difference_deformation_or_bad_indices() {
    for case in 0..3 {
        let (mut world, id) = building_fixture();
        let idx = world.index_of_id(id).unwrap();
        let i = &mut world.instances[idx].instance;
        match case {
            0 => i.surface_mats.get_mut(&1).unwrap().material.roughness = 0.123,
            1 => i.morph_weights.push(0.7),
            _ => {
                let mesh = Arc::make_mut(&mut world.meshes);
                let mut asset = mesh.asset(i.mesh).clone();
                asset.lods[0].surfaces[1].first_index = 0;
                mesh.replace_full(
                    i.mesh,
                    asset.cpu,
                    None,
                    None,
                    None,
                    asset.surfaces,
                    asset.lods,
                    vec![],
                );
            }
        }
        let snap = world.extract(1., 60., 0.1, 1000.);
        assert_eq!(
            snap.instances
                .iter()
                .filter(|i| i.object_id == id && i.sectioned)
                .count(),
            2,
            "unsafe packing {case}"
        );
    }
}

#[path = "packed_gpu_tests.rs"]
mod gpu;

#[test]
fn packed_prefab_cache_never_uses_a_stale_object_slot() {
    let (mut w, id) = building_fixture();
    let t = w.prefab_instances[0].template.clone();
    w.spawn_prefab_from_template(
        101,
        "neighbour",
        1,
        "building.gesp".into(),
        &t,
        &[],
        Mat4::IDENTITY,
    );
    let next = crate::scene::derived_id(101, 41);
    // The sibling has a different runtime material and must not be packed.
    let a = w.index_of_id(id).unwrap();
    let b = w.index_of_id(next).unwrap();
    w.instances[b].instance = w.instances[a].instance.clone();
    w.instances[b]
        .instance
        .surface_mats
        .get_mut(&1)
        .unwrap()
        .material
        .roughness = 0.37;
    assert_eq!(
        w.packed_prefab_sections(),
        std::collections::HashSet::from([id])
    );
    w.instances.swap(a, b);
    assert_eq!(
        w.packed_prefab_sections(),
        std::collections::HashSet::from([id])
    );
    let i = w.index_of_id(id).unwrap();
    w.instances[i]
        .instance
        .surface_mats
        .get_mut(&1)
        .unwrap()
        .material
        .roughness = 0.25;
    assert!(
        w.packed_prefab_sections().is_empty(),
        "a value-only material edit invalidates packing without any topology change"
    );
}
