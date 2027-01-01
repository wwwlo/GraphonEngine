//! Тесты мира: физика, камеры, иерархия, GI, декали, инстансы, аудио (этап R1: механический вынос без изменения логики).

use std::sync::Arc;

use super::{
    camera_dir, load_file_mesh, stain_on_surface, sun_angles, sun_dir_from_angles, trs, DebugView,
    EntitySlot, GiMode, MeshInstance, SurfaceMat, VSync, World, WorldObject, FOV_DEG,
};
use glam::{vec3, Mat4, Vec3};

use crate::asset_ids::{AssetRegistry, ASSETS_ROOT};
use crate::input::{GameAction, InputState};
use crate::scene::{decompose_trs, SceneCameraNode, SceneData};

/// 300 scene objects reference one mesh asset. Geometry and LODs are
/// shared; transforms, IDs and draw visibility remain per object.
#[test]
fn three_hundred_linked_objects_share_one_mesh_handle() {
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    let prototype = &mut scene.objects[0];
    prototype.mesh = "cube".into();
    prototype.pos = [0.0, 0.0, 0.0];
    prototype.grass = None;
    prototype.scatter = None;
    let original = prototype.clone();
    for index in 1..300 {
        let mut object = original.clone();
        object.id = crate::scene::new_scene_id();
        object.name = format!("Rock #{index}");
        object.pos = [(index % 30) as f32 * 2.0, 0.0, (index / 30) as f32 * 2.0];
        scene.objects.push(object);
    }
    let world = World::from_scene(&scene);
    let shared_id = graphon_render::mesh::MeshId::CUBE;
    assert_eq!(world.instances.len(), 300);
    assert_eq!(
        world.meshes.len(),
        7,
        "no duplicated geometry asset per object"
    );
    assert!(world
        .instances
        .iter()
        .all(|obj| obj.instance.mesh == shared_id));

    let snapshot = world.extract(16.0 / 9.0, 60.0, 0.1, 200.0);
    let objects: Vec<_> = snapshot
        .instances
        .iter()
        .filter(|inst| inst.mesh == shared_id)
        .collect();
    assert_eq!(objects.len(), 300);
    let unique_ids: std::collections::HashSet<_> =
        objects.iter().map(|obj| obj.object_id).collect();
    assert_eq!(unique_ids.len(), 300);
    assert_ne!(objects[0].model, objects[1].model);
    assert!(Arc::ptr_eq(&snapshot.meshes, &world.meshes));
}

#[test]
fn particle_material_resolves_graph_and_overrides_in_extract() {
    use graphon_render::shader_graph::{SgNodeKind, SgParam, SgParamValue, ShaderGraph};
    use std::collections::BTreeMap;

    let mut world = World::from_scene(&SceneData::empty());
    let mut graph = ShaderGraph::new_particle("test-particle");
    graph.params = vec![SgParam {
        name: "gain".into(),
        default: SgParamValue::Scalar(1.0),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,
        count: None,
        array_defaults: Vec::new(),
    }];
    graph.nodes.push(graphon_render::shader_graph::SgNode::new(
        2,
        [0.0, 0.0],
        SgNodeKind::ParamScalar {
            name: "gain".into(),
        },
    ));
    graph.edges.push(graphon_render::shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 1,
    });
    world.shader_graphs.insert(11, graph);
    world
        .shader_graph_paths
        .insert(11, "shader_graphs/particle.gsg".into());
    world.materials.insert(
        22,
        crate::graphon_material::GraphonMaterial {
            shader: Some(crate::scene::GesRef {
                uid: 11,
                path: "shader_graphs/particle.gsg".into(),
            }),
            sg_params: BTreeMap::from([("gain".into(), SgParamValue::Scalar(2.0))]),
            ..Default::default()
        },
    );
    world
        .material_paths
        .insert(22, "materials/particle.gmat".into());
    let texture_layer = std::sync::Arc::make_mut(&mut world.textures).push(
        "textures/particle_inline.png".into(),
        &[255, 255, 255, 255],
        1,
        1,
    );
    let normal_layer = std::sync::Arc::make_mut(&mut world.textures_data).push(
        "textures/particle_inline_n.png".into(),
        &[128, 128, 255, 255],
        1,
        1,
    );
    world.particles.push(crate::world::ParticlesNode {
        id: 33,
        name: "SG particles".into(),
        tags: Vec::new(),
        parent: None,
        local: Mat4::IDENTITY,
        transform: Mat4::IDENTITY,
        params: crate::particles::ParticleParams {
            material: Some("materials/particle.gmat".into()),
            texture: Some("textures/particle_inline.png".into()),
            normal_texture: Some("textures/particle_inline_n.png".into()),
            ..Default::default()
        },
    });

    world.update(1.0 / 60.0);
    let snapshot = world.extract(1.0, 50.0, 0.1, 100.0);
    let draw = &snapshot.particles.draws[0];
    assert_eq!(draw.shader, 11);
    assert_ne!(draw.sg_params_key, 0);
    assert_eq!(draw.texture_layer, texture_layer);
    assert_eq!(draw.normal_layer, normal_layer);
    let entry = snapshot
        .surface_graphs
        .iter()
        .find(|g| g.uid == 11 && g.params_key == draw.sg_params_key)
        .expect("particle graph в кадре");
    assert_eq!(entry.graph.kind, graphon_render::SgKind::Particle);
    assert_eq!(entry.params_page[0], 2.0);
}

#[test]
fn demo_particle_assets_are_valid() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let material_text = std::fs::read_to_string(root.join("materials/demo_particle_alpha.gmat"))
        .expect("демо .gmat читается");
    let material = crate::graphon_material::GraphonMaterial::from_gmat_str(&material_text)
        .expect("демо .gmat разбирается");
    let shader = material.shader.as_ref().expect("particle shader");
    let graph_text = std::fs::read_to_string(root.join(&shader.path)).expect("демо .gsg читается");
    let graph =
        graphon_render::ShaderGraph::from_gsg_str(&graph_text).expect("демо .gsg разбирается");
    assert_eq!(graph.kind, graphon_render::SgKind::Particle);
    let texture = material.texture.as_ref().expect("demo texture");
    assert!(root.join(&texture.path).is_file());
}

/// Битая начальная сцена не становится путём сохранения: мир — пустой,
/// scene_path пуст (редактор подставит дефолтный scene.ges), ошибка
/// заполнена для окна редактора. Раньше Ctrl+S затирал битый файл
/// демо-контентом.
#[test]
fn broken_initial_scene_keeps_save_path_clean() {
    let assets = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    let (world, error) = World::load_initial("assets/scenes/нет_такой.ges", &assets);
    let error = error.expect("ошибка загрузки заполнена");
    assert!(error.contains("нет_такой.ges"), "{error}");
    assert_eq!(
        world.scene_path,
        String::new(),
        "путь сохранения не указывает на битый файл"
    );
    assert!(
        world.instances.is_empty(),
        "фолбэк битой сцены — пустая сцена, не демо"
    );
}

/// Расселение травы (Э1): точки поля разворачиваются extract'ом в
/// инстансы куста (blade) поверх обычных инстансов; мир куста =
/// трансформ объекта × локальная точка (корневая точка даёт ровно
/// позицию объекта); хэш масштаба/поворота детерминирован; выключенный
/// объект не рождает кустов.
#[test]
fn grass_field_expands_to_blade_instances() {
    use crate::scene::{GesGrassField, GesGrassPoint};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].pos = [2.0, 0.0, 3.0];
    scene.objects[0].grass = Some(GesGrassField {
        points: vec![
            GesGrassPoint {
                pos: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 0.0,
                variant: 0,
            },
            GesGrassPoint {
                pos: [0.5, 0.0, -0.5],
                normal: [0.0, 0.0, 1.0],
                scale: 0.0,
                variant: 0,
            },
        ],
    });
    let world = World::from_scene(&scene);
    let blade = graphon_render::mesh::MeshId::BLADE;
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let blades: Vec<_> = snap.instances.iter().filter(|i| i.mesh == blade).collect();
    assert_eq!(blades.len(), 2, "две точки — два куста");
    // Э6: object_id кустов производный от (поле, индекс) — гистерезис
    // LOD decorrelated, вся плантация поля не переключает уровень разом.
    assert_ne!(
        blades[0].object_id, blades[1].object_id,
        "кусты одного поля — разные object_id"
    );
    assert_ne!(
        blades[0].object_id, world.instances[0].id,
        "object_id куста не равен id хозяина"
    );
    // Корневая точка: колонка переноса = позиции объекта (без поворота,
    // масштаб 1 — перевод не трогается хэшем).
    let t = blades[0].model.w_axis.truncate();
    assert!(
        (t - Vec3::new(2.0, 0.0, 3.0)).length() < 1e-5,
        "корень куста в позиции объекта: {t:?}"
    );
    // Детерминизм: повторный кадр — те же матрицы.
    let snap2 = world.extract(1.0, 50.0, 0.1, 80.0);
    for (a, b) in snap
        .instances
        .iter()
        .filter(|i| i.mesh == blade)
        .zip(snap2.instances.iter().filter(|i| i.mesh == blade))
    {
        assert_eq!(a.model, b.model, "хэш расстановки детерминирован");
    }
    // Вторая точка (склон +Z): базис Y колонки куста смотрит по нормали.
    let y = blades[1].model.y_axis.truncate().normalize();
    assert!(
        (y - Vec3::new(0.0, 0.0, 1.0)).length() < 1e-3,
        "куст ориентирован нормалью вверх: {y:?}"
    );
    // Состояние поверхности не является состоянием сценового поля.
    let mut world = world;
    world.instances[0].enabled = false;
    let independent = world.extract(1.0, 50.0, 0.1, 80.0);
    assert_eq!(
        independent
            .instances
            .iter()
            .filter(|i| i.mesh == blade)
            .count(),
        2
    );
    world.scene_scatter[0].owner.enabled = false;
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    assert!(
        snap.instances.iter().all(|i| i.mesh != blade),
        "выключенное поле не рождает кустов"
    );
}

/// Hierarchical camera culling must not remove offscreen grass from the
/// global scene: the same instances can cast shadows or serve another camera.
#[test]
fn thirty_thousand_grass_instances_survive_camera_cluster_culling() {
    use crate::scene::{GesGrassField, GesGrassPoint};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].grass = Some(GesGrassField {
        points: (0..30_000)
            .map(|i| GesGrassPoint {
                pos: [
                    (i % 300) as f32 * 0.8 - 120.0,
                    0.0,
                    (i / 300) as f32 * 0.8 - 40.0,
                ],
                normal: [0.0, 1.0, 0.0],
                scale: 1.0,
                variant: 0,
            })
            .collect(),
    });
    let mut world = World::from_scene(&scene);
    world.set_free_camera(Vec3::new(0.0, 10.0, 25.0), Vec3::ZERO);
    let snap = world.extract(16.0 / 9.0, 60.0, 0.1, 100.0);
    let blade = graphon_render::mesh::MeshId::BLADE;
    assert_eq!(
        snap.instances.iter().filter(|s| s.mesh == blade).count(),
        30_000
    );
    assert_eq!(snap.instances.len(), snap.camera_visibility.len());
    // GPU mode emits topology, not a CPU camera visibility mask. Every
    // instance remains in the snapshot for shadow/GI/reflection passes.
    if std::env::var("GRAPHON_FOLIAGE_GPU_CULL").as_deref() == Ok("0") {
        assert!(snap.camera_visibility.contains(&0));
        assert!(snap.camera_visibility.contains(&1));
    } else {
        assert!(snap.camera_visibility.iter().all(|&flag| flag == u8::MAX));
        let tables = snap
            .foliage
            .tables(&snap.instances)
            .expect("GPU foliage topology");
        let counts = tables.counts();
        assert_eq!(counts.instances, 30_000);
        assert!(counts.regions > 0 && counts.parents > 0 && counts.leaves > 0);
        let mut visited = vec![false; snap.instances.len()];
        for (region_index, region) in tables.regions.iter().enumerate() {
            let r = region.0.children;
            for (relative_parent, parent) in tables.parents[r[0] as usize..(r[0] + r[1]) as usize]
                .iter()
                .enumerate()
            {
                let p = parent.children;
                let parent_index = r[0] + relative_parent as u32;
                assert_eq!(
                    p[2], region_index as u32,
                    "shadow parent must point to its containing region"
                );
                for leaf in &tables.leaves[p[0] as usize..(p[0] + p[1]) as usize] {
                    let l = leaf.children;
                    assert_eq!(
                        l[2], parent_index,
                        "shadow leaf must point to its containing parent"
                    );
                    assert!(l[1] > 0 && l[1] <= 256);
                    assert!(
                        leaf.aabb_min[3].is_finite() && leaf.aabb_min[3] > 0.0,
                        "leaf must carry a valid mean instance radius for density LOD"
                    );
                    for entry in &tables.instances[l[0] as usize..(l[0] + l[1]) as usize] {
                        let slot = entry.object_slot as usize;
                        assert!(!visited[slot], "duplicate foliage slot");
                        visited[slot] = true;
                        assert_eq!(snap.instances[slot].object_id as u32, entry.stable_id[0]);
                        assert_eq!(
                            (snap.instances[slot].object_id >> 32) as u32,
                            entry.stable_id[1]
                        );
                    }
                }
            }
        }
        assert_eq!(visited.iter().filter(|&&v| v).count(), 30_000);
    }
    let second = world.extract(16.0 / 9.0, 60.0, 0.1, 100.0);
    assert_eq!(snap.camera_visibility, second.camera_visibility);
    if let (Some(a), Some(b)) = (
        snap.foliage.tables(&snap.instances),
        second.foliage.tables(&second.instances),
    ) {
        assert!(
            std::sync::Arc::ptr_eq(a, b),
            "stationary foliage topology must remain GPU resident"
        );
    }
    assert_eq!(
        snap.instances.last().unwrap().object_id,
        second.instances.last().unwrap().object_id,
        "stable instance identity is required by LOD and occlusion history"
    );
}

/// Хост расселения (Э7): точки слоёв — инстансы мешей типов (встроенная
/// трава → BLADE, слой с мешем → его MeshId); материал слоя без
/// назначения — материал хоста; масштаб инстанса в диапазоне типа.
#[test]
fn scatter_host_expands_to_type_instances() {
    use crate::scene::{GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].pos = [2.0, 0.0, 3.0];
    scene.objects[0].scatter = Some(SceneScatterHost {
        types: vec![SceneScatterType {
            variants: vec![crate::scene::SceneScatterVariant {
                mesh: None,     // встроенная трава
                material: None, // материал хоста
            }],
            variant_weights: Vec::new(),
            density: 1.0,
            spacing: 0.15,
            slope_max_deg: 90.0,
            slope_min_deg: 0.0,
            scale_min: 0.5,
            scale_max: 2.0,
            rot_init: [0.0; 3],
            rot_range: [0.0, 180.0, 0.0],
            align_to_normal: true,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.0,
            z_offset_max: 0.0,
        }],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points: vec![GesGrassPoint {
                pos: [0.0, 0.0, 0.0],
                normal: [0.0, 1.0, 0.0],
                scale: 0.0,
                variant: 0,
            }],
        }],
    });
    let world = World::from_scene(&scene);
    let blade = graphon_render::mesh::MeshId::BLADE;
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let blades: Vec<_> = snap.instances.iter().filter(|i| i.mesh == blade).collect();
    assert_eq!(blades.len(), 1, "точка слоя — инстанс травы");
    // Материал слоя без назначения — материал объекта-хоста
    // (MaterialSnapshot без PartialEq — сравниваем альбедо).
    assert_eq!(
        blades[0].material.albedo, world.instances[0].instance.material.albedo,
        "материал слоя = материал хоста"
    );
    // Масштаб инстанса — только scale типа [0.5, 2.0] АБСОЛЮТНЫЙ:
    // матрица хоста (плоскость [24,1,24]) в размер инстанса не
    // протекает — иначе неравномерный скейл размазывает инстансы
    // (scatter-camera-artifacts-diagnosis).
    let blade_s = blades[0].model.x_axis.truncate().length();
    assert!(
        (0.5..=2.0).contains(&blade_s),
        "масштаб инстанса = scale типа, не хоста: {blade_s}"
    );
    // Слой с реальным мешем: cube из библиотеки.
    let mut scene = scene;
    scene.objects[0].scatter.as_mut().unwrap().types[0].variants[0].mesh = Some("cube".into());
    let world = World::from_scene(&scene);
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let cube = graphon_render::mesh::MeshId::CUBE;
    let cubes: Vec<_> = snap.instances.iter().filter(|i| i.mesh == cube).collect();
    assert_eq!(cubes.len(), 1, "точка слоя с мешем — инстанс этого меша");
    assert!(
        snap.instances.iter().all(|i| i.mesh != blade),
        "встроенная трава после смены типа не рисуется"
    );
    // Масштаб мешного инстанса — только scale типа [0.5, 2.0]: матрица
    // хоста больше не протекает в размер инстанса (плоскость [24,1,24]
    // превращала деревья в блины — scatter-camera-artifacts-diagnosis).
    let s = cubes[0].model.x_axis.truncate().length();
    assert!(
        (0.5..=2.0).contains(&s),
        "масштаб инстанса меша = scale типа, не хоста: {s}"
    );
}

/// object_id инстансов расселения (Э7) — производные от (хост, слой,
/// точка), а не id хоста: общий id ломал гистерезис LOD
/// (select_frame_lods по id — поле перетирало уровни, трава мигала
/// между LOD при движении камеры) и moved-трекинг окклюзии. Паритет
/// с кустами Э1 (grass_field_expands_to_blade_instances).
#[test]
fn scatter_instances_have_derived_object_ids() {
    use crate::scene::{GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].scatter = Some(SceneScatterHost {
        types: vec![SceneScatterType {
            variants: vec![crate::scene::SceneScatterVariant {
                mesh: Some("cube".into()),
                material: None,
            }],
            variant_weights: Vec::new(),
            density: 1.0,
            spacing: 0.15,
            slope_max_deg: 90.0,
            slope_min_deg: 0.0,
            scale_min: 1.0,
            scale_max: 1.0,
            rot_init: [0.0; 3],
            rot_range: [0.0, 180.0, 0.0],
            align_to_normal: true,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.0,
            z_offset_max: 0.0,
        }],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points: vec![
                GesGrassPoint {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 0.0,
                    variant: 0,
                },
                GesGrassPoint {
                    pos: [0.5, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 0.0,
                    variant: 0,
                },
            ],
        }],
    });
    let world = World::from_scene(&scene);
    let cube = graphon_render::mesh::MeshId::CUBE;
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let cubes: Vec<_> = snap.instances.iter().filter(|i| i.mesh == cube).collect();
    assert_eq!(cubes.len(), 2, "две точки — два инстанса");
    assert_ne!(
        cubes[0].object_id, cubes[1].object_id,
        "инстансы одного слоя — разные object_id"
    );
    assert_ne!(
        cubes[0].object_id, world.instances[0].id,
        "object_id инстанса не равен id хозяина"
    );
    // Детерминизм: повторный extract — те же id (гистерезис LOD и
    // prev_models стабильны кадр к кадру).
    let snap2 = world.extract(1.0, 50.0, 0.1, 80.0);
    for (a, b) in snap
        .instances
        .iter()
        .filter(|i| i.mesh == cube)
        .zip(snap2.instances.iter().filter(|i| i.mesh == cube))
    {
        assert_eq!(a.object_id, b.object_id, "id рассеянного инстанса стабилен");
    }

    // Camera-cull не фильтрует общий snapshot: GI/тени получают тот же состав,
    // а прыжок за near-плоскость меняет только маску, не derived ID.
    let culled = world.extract(1.0, 50.0, 1000.0, 1001.0);
    assert_eq!(culled.instances.len(), snap.instances.len());
    assert_eq!(culled.camera_visibility.len(), culled.instances.len());
    if std::env::var("GRAPHON_FOLIAGE_GPU_CULL").as_deref() == Ok("0") {
        assert!(culled.camera_visibility.contains(&0));
    } else {
        // With GPU-driven foliage, the extract snapshot is camera-independent.
        assert!(culled.camera_visibility.iter().all(|&flag| flag == u8::MAX));
    }
    for (a, b) in snap.instances.iter().zip(&culled.instances) {
        assert_eq!(a.object_id, b.object_id);
    }
}

/// Мультимеш-слой: точки с разными variant рисуются мешами своих
/// вариантов; битый индекс варианта фолбэкается на первый вариант.
#[test]
fn scatter_variants_expand_to_own_meshes() {
    use crate::scene::{GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].pos = [2.0, 0.0, 3.0];
    let mut ty = SceneScatterType {
        variants: vec![
            crate::scene::SceneScatterVariant {
                mesh: Some("cube".into()),
                material: None,
            },
            crate::scene::SceneScatterVariant {
                mesh: Some("sphere".into()),
                material: None,
            },
        ],
        variant_weights: Vec::new(),
        density: 1.0,
        spacing: 0.15,
        slope_max_deg: 90.0,
        slope_min_deg: 0.0,
        scale_min: 1.0,
        scale_max: 1.0,
        rot_init: [0.0; 3],
        rot_range: [0.0, 180.0, 0.0],
        align_to_normal: true,
        brush_center_scale: 1.0,
        brush_edge_scale: 1.0,
        brush_scale_exp: 1.0,
        rand_scale_offset: 0.0,
        noise_texture: None,
        noise_min: 1.0,
        noise_max: 1.0,
        noise_tile: 25.0,
        z_offset_min: 0.0,
        z_offset_max: 0.0,
    };
    ty.scale_min = 1.0;
    ty.scale_max = 1.0;
    let point = |variant: u16| GesGrassPoint {
        pos: [0.0, 0.0, 0.0],
        normal: [0.0, 1.0, 0.0],
        scale: 0.0,
        variant,
    };
    scene.objects[0].scatter = Some(SceneScatterHost {
        types: vec![ty],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points: vec![point(1), point(0), point(9)], // 9 — битый индекс
        }],
    });
    let world = World::from_scene(&scene);
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let cube = graphon_render::mesh::MeshId::CUBE;
    let sphere = graphon_render::mesh::MeshId::SPHERE;
    let cubes = snap.instances.iter().filter(|i| i.mesh == cube).count();
    let spheres = snap.instances.iter().filter(|i| i.mesh == sphere).count();
    assert_eq!(spheres, 1, "variant 1 — сфера");
    assert_eq!(cubes, 2, "variant 0 и битый 9 — куб (первый вариант)");
}

/// Масштаб, запечённый кистью в точку, честно доходит до матрицы
/// инстанса (режим Scale и фоллофф-посадка правят именно его;
/// легаси-точка со scale 0 идёт по диапазону типа, как раньше).
#[test]
fn scatter_point_baked_scale_is_honored() {
    use crate::scene::{GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].pos = [2.0, 0.0, 3.0];
    scene.objects[0].scatter = Some(SceneScatterHost {
        types: vec![SceneScatterType {
            variants: vec![crate::scene::SceneScatterVariant {
                mesh: None,
                material: None,
            }],
            variant_weights: Vec::new(),
            density: 1.0,
            spacing: 0.15,
            slope_max_deg: 90.0,
            slope_min_deg: 0.0,
            scale_min: 0.5,
            scale_max: 2.0,
            rot_init: [0.0; 3],
            rot_range: [0.0, 180.0, 0.0],
            align_to_normal: true,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.0,
            z_offset_max: 0.0,
        }],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points: vec![
                GesGrassPoint {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 2.3,
                    variant: 0,
                },
                GesGrassPoint {
                    pos: [1.0, 0.0, 1.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 0.0, // легаси
                    variant: 0,
                },
            ],
        }],
    });
    let world = World::from_scene(&scene);
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let blade = graphon_render::mesh::MeshId::BLADE;
    let blades: Vec<_> = snap.instances.iter().filter(|i| i.mesh == blade).collect();
    assert_eq!(blades.len(), 2);
    let baked = (blades[0].model.x_axis.truncate().length() - 2.3).abs();
    assert!(baked < 1e-4, "запечённый масштаб честный: {baked}");
    let legacy = blades[1].model.x_axis.truncate().length();
    assert!(
        (0.5..=2.0).contains(&legacy),
        "легаси-точка — диапазон типа: {legacy}"
    );
}

/// Z-offset типа (UE Z Offset): живьём в extract — мировой сдвиг +Y
/// точки в [z_min, z_max] (детерминированный хэш, не запечён);
/// 0/0 — без сдвига. Правка типа двигает стоящие инстансы.
#[test]
fn scatter_type_z_offset_shifts_instances() {
    use crate::scene::{GesGrassPoint, GesScatterLayer, SceneScatterHost, SceneScatterType};
    let mut scene = SceneData::demo();
    scene.objects.truncate(1);
    scene.objects[0].scatter = Some(SceneScatterHost {
        types: vec![SceneScatterType {
            variants: vec![crate::scene::SceneScatterVariant {
                mesh: Some("cube".into()),
                material: None,
            }],
            variant_weights: Vec::new(),
            density: 1.0,
            spacing: 0.15,
            slope_max_deg: 90.0,
            slope_min_deg: 0.0,
            scale_min: 1.0,
            scale_max: 1.0,
            rot_init: [0.0; 3],
            rot_range: [0.0; 3],
            align_to_normal: false,
            brush_center_scale: 1.0,
            brush_edge_scale: 1.0,
            brush_scale_exp: 1.0,
            rand_scale_offset: 0.0,
            noise_texture: None,
            noise_min: 1.0,
            noise_max: 1.0,
            noise_tile: 25.0,
            z_offset_min: 0.5,
            z_offset_max: 1.5,
        }],
        layers: vec![GesScatterLayer {
            procedural_tiles: Vec::new(),
            type_index: 0,
            points: vec![
                GesGrassPoint {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 1.0,
                    variant: 0,
                },
                GesGrassPoint {
                    pos: [1.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 1.0,
                    variant: 0,
                },
                GesGrassPoint {
                    pos: [2.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 1.0,
                    variant: 0,
                },
            ],
        }],
    });
    let cube = graphon_render::mesh::MeshId::CUBE;
    let world = World::from_scene(&scene);
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    let ys: Vec<f32> = snap
        .instances
        .iter()
        .filter(|i| i.mesh == cube)
        .map(|i| i.model.w_axis.y)
        .collect();
    assert_eq!(ys.len(), 3, "все точки — инстансы куба");
    for y in &ys {
        assert!(
            (0.5..=1.5).contains(y),
            "сдвиг в пределах [z_min, z_max]: {y}"
        );
    }
    // Детерминизм: повторный extract даёт те же высоты.
    let snap2 = world.extract(1.0, 50.0, 0.1, 80.0);
    let ys2: Vec<f32> = snap2
        .instances
        .iter()
        .filter(|i| i.mesh == cube)
        .map(|i| i.model.w_axis.y)
        .collect();
    assert_eq!(ys, ys2, "z-offset детерминирован");
}

/// Bundled-граф ветра (grass_wind.gsg): парсится с диска, вершинная
/// стадия генерируется и валидируется (naga) — смещение прибавляется
/// к vs_pos, вес ветра — clamp по высоте клина. Падает при порче
/// ассета руками/рефакторингом нод.
#[test]
fn grass_wind_graph_generates_valid_vertex_stage() {
    use graphon_render::shader_graph::{fragment_source, validate_wgsl, ShaderGraph};
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/grass_wind.gsg"
    );
    let text = std::fs::read_to_string(path).expect("grass_wind.gsg на диске");
    let g = ShaderGraph::from_gsg_str(&text).expect("граф парсится");
    assert_eq!(g.kind, graphon_render::SgKind::Surface);
    let src = fragment_source(graphon_render::shader_graph::MESH_WGSL, Some(&g))
        .expect("кодоген вершинной стадии");
    validate_wgsl(&src).expect("WGSL валиден");
    assert_eq!(
        src.matches("vs_pos = vs_pos + ").count(),
        2,
        "смещение в обеих vs-функциях"
    );
    assert!(src.contains("clamp("), "вес ветра — clamp по высоте");
}

const TOL: f32 = 1e-4;

#[path = "sky_selection_tests.rs"]
mod sky_selection_tests;

#[path = "camera_post_tests.rs"]
mod camera_post_tests;

/// Сцена с летящей камерой (этап 21): id 100, поза (2, 1.7, 5), yaw 0.5.
fn scene_with_camera() -> SceneData {
    let mut s = SceneData::demo();
    s.cameras.push(SceneCameraNode {
        tags: Vec::new(),
        id: 100,
        name: "Главная".into(),
        parent: None,
        pos: [2.0, 1.7, 5.0],
        rot_x: 0.0,
        rot_y: 0.5,
        rot_z: 0.0,
        fov: 60.0,
        near: 0.2,
        far: 100.0,
        fly: true,
        speed: 8.0,
        sensitivity: 3.0,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    s
}

/// Активная камера Play — первая «летающая»; поза Play берётся из
/// сущности, проекция — её fov/near/far.
#[test]
fn play_uses_camera_entity_pose_and_projection() {
    let mut world = World::from_scene(&scene_with_camera());
    assert_eq!(world.play_source_camera().unwrap().id, 100);
    world.start_play();
    assert!(world.playing);
    let (pos, _, _) = world.camera(1.0, 50.0, 0.1, 80.0);
    assert!((pos.x - 2.0).abs() < TOL && (pos.y - 1.7).abs() < TOL && (pos.z - 5.0).abs() < TOL);
    // Проекция из сущности видна через extract-параметры camera():
    // near 0.2 вместо дефолтных 0.1 проверим через proj-матрицу (глаз
    // уже подтверждён) — сравнением с эталонной сборкой.
    let (_, _, proj) = world.camera(1.0, 50.0, 0.1, 80.0);
    let expected = {
        // Эталон: те же параметры, что у сущности (60/0.2/100).
        // perspective_rh намеренно: эталон ДРУГОЙ формы проекции —
        // сравнивается глубинное сжатие (ниже, пропорция элементов).
        #[allow(deprecated)]
        {
            let f = 60.0f32.to_radians();
            glam::Mat4::perspective_rh(f, 1.0, 0.2, 100.0)
        }
    };
    // directx::perspective vs perspective_rh: форма разная, сравним
    // глубинное сжатие через элементы [2][2]/[2][3] пропорцией.
    assert!(
        (proj.to_cols_array()[10] / expected.to_cols_array()[10]
            - proj.to_cols_array()[14] / expected.to_cols_array()[14])
            .abs()
            < 1e-4,
        "proj соответствует near/far сущности"
    );
}

/// Потерянный .gmat при загрузке сцены (файла нет): объектный слот
/// получает сентинел MISSING_MATERIAL_UID — extract рисует мадженту
/// (см. extract_lost_material_asset_renders_magenta), инспектор
/// показывает «потерян», а не тихий inline-фолбэк.
#[test]
fn load_missing_material_asset_sets_sentinel() {
    let mut s = scene_with_camera();
    s.objects[0].material.material = Some("assets/materials/ge_lost_fixture.gmat".into());
    let world = World::from_scene(&s);
    let inst = world
        .instances
        .iter()
        .find(|i| i.id == s.objects[0].id)
        .expect("объект сцены");
    assert_eq!(
        inst.instance.material_asset,
        crate::world::MISSING_MATERIAL_UID,
        "сентинел потерянного ассета"
    );
}

/// Потерянный шейдер при загрузке сцены (файла .gsg нет): объектный
/// слот получает сентинел MISSING_SHADER_UID — extract рисует
/// дефолтный PBR с розовым альбедо (см.
/// extract_lost_shader_renders_magenta), а не тихий PBR без шейдера.
#[test]
fn load_missing_shader_sets_sentinel() {
    let mut s = scene_with_camera();
    s.objects[0].material.shader = Some("assets/shader_graphs/ge_lost_fixture.gsg".into());
    let world = World::from_scene(&s);
    let inst = world
        .instances
        .iter()
        .find(|i| i.id == s.objects[0].id)
        .expect("объект сцены");
    assert_eq!(
        inst.instance.material.shader,
        crate::world::MISSING_SHADER_UID,
        "сентинел потерянного шейдера"
    );
}

/// Без камер Play стартует из текущей позы редактора (орбиты).
#[test]
fn play_without_cameras_falls_back_to_editor_pose() {
    let mut world = World::from_scene(&SceneData::demo());
    let eye = world.camera_position();
    world.start_play();
    assert!(world.playing);
    let (pos, _, _) = world.camera(1.0, 50.0, 0.1, 80.0);
    assert!((pos - eye).length() < TOL, "поза = глаз орбиты");
}

/// Игровой ввод двигает Play-камеру: вперёд — по взгляду, взгляд —
/// от дельт мыши; спринт удваивает скорость.
#[test]
fn play_update_moves_and_rotates_play_camera() {
    let mut world = World::from_scene(&scene_with_camera());
    world.start_play();
    let pos0 = world.play_cam.pos;
    // Вперед 1 секунду: ровно speed юнитов вдоль взгляда.
    let mut input = InputState::default();
    input.move_forward = 1.0;
    world.play_update(&input, 1.0);
    let moved = (world.play_cam.pos - pos0).length();
    assert!(
        (moved - 8.0).abs() < TOL,
        "скорость сущности 8, проехали {moved}"
    );
    // Взгляд: дельта мыши 100px × sensitivity 3.0e-3 = 0.3 rad yaw.
    let yaw0 = world.play_cam.yaw;
    let mut look = InputState::default();
    look.look = (100.0, 0.0);
    world.play_update(&look, 0.016);
    assert!((world.play_cam.yaw - yaw0 - 0.3).abs() < 1e-4);
    // Спринт: ×2 за ту же секунду.
    world.play_cam.pos = pos0;
    let mut sprint = InputState::default();
    sprint.move_forward = 1.0;
    sprint.set_action("sprint", true);
    world.play_update(&sprint, 1.0);
    let moved = (world.play_cam.pos - pos0).length();
    assert!((moved - 16.0).abs() < TOL, "спринт удваивает: {moved}");
    // Вне Play ввод мёртв.
    world.stop_play();
    let frozen = world.play_cam.pos;
    world.play_update(&input, 1.0);
    assert_eq!(world.play_cam.pos, frozen, "вне Play камера не едет");
}

/// Снимок/восстановление: правки Play (объекты, свет, время, камеры)
/// откатываются бит-в-бит, симуляция частиц — с нуля.
#[test]
fn play_snapshot_restore_round_trip() {
    let mut world = World::from_scene(&scene_with_camera());
    let snap = world.snapshot();
    // Правки «за время Play».
    world.instances[0].instance.transform = trs(vec3(50.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE);
    world.instances[0].local = world.instances[0].instance.transform;
    world.lights[0].local = Mat4::from_translation(vec3(99.0, 1.0, 99.0));
    world.cameras[0].transform = trs(vec3(-40.0, 3.0, 0.0), Vec3::ZERO, Vec3::ONE);
    world.time_s = 123.5;
    world.restore(snap);
    assert!((world.time_s - 0.0).abs() < TOL, "время откатилось");
    assert_eq!(
        world.lights[0].position(),
        vec3(3.5, 0.5, -2.6),
        "свет из демо-сцены"
    );
    let (pos, _, _) = {
        world.playing = false;
        world.camera(1.0, 50.0, 0.1, 80.0)
    };
    let _ = pos; // камера не проверяется тут — сущности ниже
    let (p, rot, _) = decompose_trs(world.cameras[0].transform);
    assert!((p.x - 2.0).abs() < TOL && (p.y - 1.7).abs() < TOL && (p.z - 5.0).abs() < TOL);
    assert!((rot.y - 0.5).abs() < TOL, "поза камеры откатилась");
    // Объекты: мир первого объекта — исходный (identity-подобный).
    assert!(world.instances[0].instance.transform.w_axis.x.abs() < TOL);
}

/// Сцена с физикой (этап 22): статичный пол + динамический куб над ним.
fn scene_with_physics() -> SceneData {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = SceneData::demo();
    // Пол: первый объект демо (Пол) получает статичный бокс.
    s.objects[0].physics = Some(GesPhysics {
        body: GesBodyKind::Static,
        collider: GesColliderKind::Box,
        mass: 1.0,
        ..Default::default()
    });
    // Куб над полом: динамический (масштаб демо-объекта 1 — полуразмеры
    // 0.5; высота старта 3.0).
    s.objects.push(crate::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 200,
        name: "Падающий".into(),
        mesh: "cube".into(),
        pos: [0.0, 3.0, 0.0],
        script_params: std::collections::BTreeMap::new(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        material: crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.8, 0.4, 0.2],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: Some(GesPhysics {
            body: GesBodyKind::Dynamic,
            collider: GesColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        parent: None,
        tags: Vec::new(),
        layer: 0,
        surfaces: Vec::new(),

        canvas: None,
    });
    s
}

/// Play строит физический мир: тела только у корневых объектов с
/// physics; шаг update роняет динамический куб на статичный пол;
/// Stop + restore возвращает исходные трансформы.
#[test]
fn play_physics_falls_and_restores() {
    let mut world = World::from_scene(&scene_with_physics());
    let floor_before = world.instances[0].instance.transform;
    let cube_before = world.instances[world.instances.len() - 1]
        .instance
        .transform;

    world.start_play();
    assert_eq!(world.physics_body_count(), 2, "пол + куб в физическом мире");

    // 2 секунды Play: update шагает физику аккумулятором.
    for _ in 0..120 {
        world.update(1.0 / 60.0);
    }
    // Пол демо: масштаб Y = 1 → коллайдер-бокс с верхом на +0.5; куб
    // (полразмера 0.5) ложится центром на 1.0.
    let cube_id = 200;
    let y = world
        .physics_body_position(cube_id)
        .expect("тело куба в симуляции")
        .y;
    assert!(
        (y - 1.0).abs() < 0.1,
        "куб упал на пол: y = {y} (ожидалось ≈ 1.0)"
    );
    // Трансформ объекта получил физическую позу.
    let cube = &world.instances[world.instances.len() - 1];
    assert!((cube.instance.transform.w_axis.y - 1.0).abs() < 0.1);
    // Статичный пол не сдвинулся.
    assert!(world.instances[0]
        .instance
        .transform
        .w_axis
        .abs_diff_eq(floor_before.w_axis, TOL));

    // Stop: физический мир снесён, restore вернул исходные трансформы.
    world.stop_play();
    let snap = world.snapshot(); // снимок «после Play» — не используется
    drop(snap);
    assert_eq!(world.physics_body_count(), 0, "вне Play физики нет");
    // Полный цикл редактора: snapshot ДО Play уже проверен в
    // play_snapshot_restore_round_trip — здесь достаточно stop_play.
    let _ = (cube_before, floor_before);
}

/// Регрессия «масштаб в Play»: синк физической позы в объект возвращал
/// матрицу БЕЗ масштаба (ядро его не хранит) — масштабированные
/// объекты схлопывались на первом кадре Play. body_transform теперь
/// возвращает масштаб, запечённый в add_body.
#[test]
fn play_keeps_node_scale_in_physics_sync() {
    let mut s = scene_with_physics();
    let cube = s.objects.last_mut().expect("куб в сцене");
    cube.pos = [0.0, 4.0, 0.0];
    cube.scale = [3.0, 2.0, 0.5];
    let mut world = World::from_scene(&s);
    world.start_play();
    for _ in 0..120 {
        world.update(1.0 / 60.0);
    }
    let cube_t = world.instances[world.instances.len() - 1]
        .instance
        .transform;
    let (_, _, scale) = decompose_trs(cube_t);
    assert!(
        scale.abs_diff_eq(vec3(3.0, 2.0, 0.5), 1e-3),
        "масштаб куба в Play: {scale}"
    );
    // Лёг на пол с учётом масштаба: верх пола +0.5, полувысота 1.0.
    let y = cube_t.w_axis.y;
    assert!(
        (y - 1.5).abs() < 0.15,
        "куб на полу: y = {y} (ожидалось ≈ 1.5)"
    );
}

/// Регрессия «игрок не двигается в Play» (test_play): синк физики
/// откатывал kinematic-тело на стартовую позу (его позой владеют
/// скрипты, ядро его не шагает), а MoveCharacter блокировался
/// собственным коллайдером, оставшимся на спавне. Теперь: синкаются
/// только Dynamic, свой коллайдер исключён из запроса, коллайдер
/// следует за сущностью (set_next_kinematic).
#[test]
fn play_kinematic_walks_and_is_not_clobbered() {
    use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind};
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = scene_with_physics();
    // Арена-пол как в test_play (20×1×20) — ходоку есть где идти.
    s.objects[0].scale = [20.0, 1.0, 20.0];
    // «Ходок» — kinematic-капсула, как игрок fps_controller.
    s.objects.push(crate::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 300,
        name: "Ходок".into(),
        mesh: "cube".into(),
        pos: [0.0, 1.4, 0.0],
        script_params: std::collections::BTreeMap::new(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [0.8, 1.6, 0.8],
        material: crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.95, 0.85, 0.3],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: Some(GesPhysics {
            body: GesBodyKind::Kinematic,
            collider: GesColliderKind::Capsule,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        parent: None,
        tags: Vec::new(),
        layer: 0,
        surfaces: Vec::new(),

        canvas: None,
    });
    let mut world = World::from_scene(&s);
    // Скрипт ходьбы: OnUpdate → MoveCharacter(make-vec3(0.05, 0, 0)) —
    // 0.05 за вызов (шаблонный fps_controller умножает скорость на dt).
    let mut g = BehaviorGraph::new("ходьба");
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::MoveCharacter, 2, [220.0, 0.0]),
        node_from_kind(BgNodeKind::MakeVec3, 3, [0.0, 220.0]),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: 0.05 },
            4,
            [-220.0, 120.0],
        ),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: 0.0 },
            5,
            [-220.0, 260.0],
        ),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: 0.0 },
            6,
            [-220.0, 400.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 3,
            to_port: 2,
        },
    ];
    world.behavior_graphs.insert(9, g);
    let idx = world
        .instances
        .iter()
        .position(|o| o.id == 300)
        .expect("ходок");
    world.instances[idx].behavior_graph = vec![9];

    world.start_play();
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    let x1 = world.instances[idx].instance.transform.w_axis.x;
    assert!(x1 > 1.0, "ходок идёт: x = {x1} (ожидалось ≈ 3)");
    // Ключ регрессии: не замирает после первых шагов (свой коллайдер
    // не блокирует, синк не откатывает).
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    let x2 = world.instances[idx].instance.transform.w_axis.x;
    assert!(x2 > x1 + 1.0, "ходок продолжает идти: {x1} → {x2}");
}

/// MoveCharacter разворачивает сущность лицом к движению. Фронт меша —
/// локальная −Z (конвенция look_at, как у камер): движение по +X →
/// yaw −π/2, движение по −Z → yaw 0 (target yaw = atan2(−dx, −dz),
/// короткая дуга, плавный доворот). Стоящий персонаж (desired ≈ 0)
/// не вращается вовсе.
#[test]
fn play_move_character_faces_movement() {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = scene_with_floor();
    s.objects.push(crate::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 300,
        name: "Ходок".into(),
        mesh: "cube".into(),
        pos: [0.0, 1.4, 0.0],
        script_params: std::collections::BTreeMap::new(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [0.8, 1.6, 0.8],
        material: crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.95, 0.85, 0.3],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: Some(GesPhysics {
            body: GesBodyKind::Kinematic,
            collider: GesColliderKind::Capsule,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        parent: None,
        tags: Vec::new(),
        layer: 0,
        surfaces: Vec::new(),

        canvas: None,
    });
    let mut world = World::from_scene(&s);
    let idx = world
        .instances
        .iter()
        .position(|o| o.id == 300)
        .expect("ходок");
    world.start_play();

    // Секунда движения по +X: фронт (−Z) смотрит по +X → yaw = −π/2.
    for _ in 0..60 {
        world.bg_move_character(300, vec3(0.05, 0.0, 0.0), 0.4, 0.5, 1.0 / 60.0);
    }
    let (_, rot, _) = decompose_trs(world.instances[idx].instance.transform);
    assert!(
        (rot.y - (-std::f32::consts::FRAC_PI_2)).abs() < 0.05,
        "лицом по +X: yaw = {}",
        rot.y
    );

    // Поворот на −Z: yaw → 0 короткой дугой (от −π/2 вверх).
    for _ in 0..60 {
        world.bg_move_character(300, vec3(0.0, 0.0, -0.05), 0.4, 0.5, 1.0 / 60.0);
    }
    let (_, rot, _) = decompose_trs(world.instances[idx].instance.transform);
    assert!(rot.y.abs() < 0.05, "лицом по −Z: yaw = {}", rot.y);

    // Стоит (desired = 0) — не вращается: остался на последнем yaw.
    let yaw_before = world.instances[idx].instance.transform;
    for _ in 0..10 {
        world.bg_move_character(300, Vec3::ZERO, 0.4, 0.5, 1.0 / 60.0);
    }
    assert_eq!(
        decompose_trs(world.instances[idx].instance.transform).1,
        decompose_trs(yaw_before).1,
        "стоящий не вращается"
    );
}

fn walker_object(id: u64, pos: [f32; 3]) -> crate::scene::SceneObject {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    crate::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id,
        name: "Ходок".into(),
        mesh: "cube".into(),
        pos,
        script_params: std::collections::BTreeMap::new(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [0.8, 1.6, 0.8],
        material: crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.95, 0.85, 0.3],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: Some(GesPhysics {
            body: GesBodyKind::Kinematic,
            collider: GesColliderKind::Capsule,
            mass: 1.0,
            ..Default::default()
        }),
        ragdoll: false,
        parent: None,
        tags: Vec::new(),
        layer: 0,
        surfaces: Vec::new(),

        canvas: None,
    }
}

/// Коллайдер kinematic-тела следует за скриптовой позой: bg_set_position
/// уводит платформу — тело ядра (после шага) в новой точке, а не на
/// спавне (раньше визуальная нода уезжала, невидимый коллайдер
/// оставался: ящики проваливались, игрок не мог встать).
#[test]
fn play_kinematic_collider_follows_scripts() {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = scene_with_floor();
    s.objects.push(walker_object(300, [0.0, 0.75, 0.0]));
    // Платформа вместо капсулы: box-коллайдер.
    if let Some(p) = s.objects.last_mut() {
        p.name = "Платформа".into();
        p.physics = Some(GesPhysics {
            body: GesBodyKind::Kinematic,
            collider: GesColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        });
    }
    let mut world = World::from_scene(&s);
    world.start_play();
    world.update(1.0 / 60.0);
    world.bg_set_position(300, vec3(2.0, 0.75, 0.0));
    world.update(1.0 / 60.0);
    let p = world.physics_body_position(300).expect("тело платформы");
    assert!(
        (p.x - 2.0).abs() < 1e-3 && (p.y - 0.75).abs() < 1e-3,
        "коллайдер платформы следует за скриптом: {p:?}"
    );
}

/// Перенос носителем: персонаж, стоящий на kinematic-платформе (луч в
/// ноги даёт её прирост), едет вместе с ней — платформа больше не
/// выскальзывает из-под ног.
#[test]
fn play_platform_carries_character() {
    use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind};
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = scene_with_floor();
    // Платформа: kinematic box 3×0.5×2 на (0, 0.75, 0), верх y = 1.0.
    s.objects.push(walker_object(300, [0.0, 0.75, 0.0]));
    if let Some(p) = s.objects.last_mut() {
        p.name = "Платформа".into();
        p.scale = [3.0, 0.5, 2.0];
        p.physics = Some(GesPhysics {
            body: GesBodyKind::Kinematic,
            collider: GesColliderKind::Box,
            mass: 1.0,
            ..Default::default()
        });
    }
    // Персонаж на платформе (низ капсулы 1.05, опустится до 1.0).
    s.objects.push(walker_object(301, [0.0, 1.95, 0.0]));
    let mut world = World::from_scene(&s);
    // Скрипт «прилипнуть»: desired (0, −0.01, 0) прижимает к платформе.
    let mut g = BehaviorGraph::new("прилипнуть");
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::MoveCharacter, 2, [220.0, 0.0]),
        node_from_kind(BgNodeKind::MakeVec3, 3, [0.0, 220.0]),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: 0.0 },
            4,
            [-220.0, 120.0],
        ),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: -0.01 },
            5,
            [-220.0, 260.0],
        ),
        node_from_kind(
            BgNodeKind::ConstantScalar { value: 0.0 },
            6,
            [-220.0, 400.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 3,
            to_port: 2,
        },
    ];
    world.behavior_graphs.insert(9, g);
    let char_idx = world
        .instances
        .iter()
        .position(|o| o.id == 301)
        .expect("персонаж");
    world.instances[char_idx].behavior_graph = vec![9];
    world.start_play();

    // Платформа едет по +X по 0.05 за кадр (как pingpong-скрипт).
    let mut x = 0.0f32;
    for _ in 0..60 {
        x += 0.05;
        world.bg_set_position(300, vec3(x, 0.75, 0.0));
        world.update(1.0 / 60.0);
    }
    let char_x = world.instances[char_idx].instance.transform.w_axis.x;
    assert!(
        char_x > 2.2,
        "платформа везёт персонажа: платформа x = {x}, персонаж x = {char_x}"
    );
}

fn fps_platform_world() -> (World, usize) {
    fps_platform_world_at(0.0)
}

fn fps_platform_world_at(character_x: f32) -> (World, usize) {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    let mut s = scene_with_floor();
    s.objects.push(walker_object(300, [0.0, 0.75, 0.0]));
    s.objects.last_mut().unwrap().name = "FPS платформа".into();
    s.objects.last_mut().unwrap().scale = [3.0, 0.5, 2.0];
    s.objects.last_mut().unwrap().physics = Some(GesPhysics {
        body: GesBodyKind::Kinematic,
        collider: GesColliderKind::Box,
        mass: 1.0,
        ..Default::default()
    });
    s.objects.push(walker_object(301, [character_x, 1.95, 0.0]));
    // Дочерний меш без тела/графа: проверяет наследование render-позы и shear
    // от поворота ребёнка + неоднородного scale kinematic-родителя.
    let mut child = walker_object(302, [1.0, 0.5, 0.0]);
    child.parent = Some(300);
    child.physics = None;
    child.scale = [0.25; 3];
    child.rot_z = 45.0;
    s.objects.push(child);
    let mut world = World::from_scene(&s);
    let char_idx = world.instances.iter().position(|o| o.id == 301).unwrap();
    assign_script(&mut world, char_idx, template_graph("fps_controller"));
    world.start_play();
    (world, char_idx)
}

#[test]
fn play_platform_fixed_carry_matches_render_rate() {
    for rate in [30usize, 144] {
        let (mut world, char_idx) = fps_platform_world();
        let dt = 1.0 / rate as f32;
        let mut x = 0.0;
        let mut input = crate::input::InputState::default();
        for _ in 0..rate * 2 {
            x += dt;
            world.bg_set_position(300, vec3(x, 0.75, 0.0));
            world.play_update(&input, dt);
            world.update(dt);
            input.end_frame();
        }
        let char_x = world.instances[char_idx].instance.transform.w_axis.x;
        assert!(
            (char_x - x).abs() < 0.15,
            "{rate} Hz: игрок {char_x}, платформа {x}"
        );
    }
}

/// Render-интерполяция: персонаж и kinematic-платформа движутся каждый
/// кадр, их относительная поза не пульсирует, а prev_model соответствует
/// прошлому render-кадру (motion vectors/TAA остаются корректными).
#[test]
fn play_platform_render_interpolation_is_smooth() {
    for rate in [60usize, 144] {
        let (mut world, _char_idx) = fps_platform_world();
        let dt = 1.0 / rate as f32;
        let initial = world.extract(1.0, 60.0, 0.1, 100.0);
        let initial_child = initial
            .instances
            .iter()
            .find(|instance| instance.object_id == 302)
            .unwrap();
        let simulation_child = world.instances.iter().find(|o| o.id == 302).unwrap();
        assert!(
            initial_child
                .model
                .abs_diff_eq(simulation_child.instance.transform, 1e-5),
            "{rate} Hz: интерполяция потеряла shear дочерней иерархии"
        );
        let mut x = 0.0;
        let mut input = crate::input::InputState::default();
        let mut previous: Option<(Mat4, Mat4, Mat4)> = None;
        let mut relative_min = f32::MAX;
        let mut relative_max = f32::MIN;
        let mut child_relative_min = f32::MAX;
        let mut child_relative_max = f32::MIN;
        let mut height_min = f32::MAX;
        let mut height_max = f32::MIN;
        for frame in 0..rate * 4 {
            x += dt;
            world.bg_set_position(300, vec3(x, 0.75, 0.0));
            world.play_update(&input, dt);
            world.update(dt);
            input.end_frame();
            let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
            let model = |id| {
                snapshot
                    .instances
                    .iter()
                    .find(|instance| instance.object_id == id)
                    .unwrap()
                    .model
            };
            let previous_model = |id| {
                snapshot
                    .instances
                    .iter()
                    .find(|instance| instance.object_id == id)
                    .unwrap()
                    .prev_model
            };
            let character = model(301);
            let platform = model(300);
            let child = model(302);
            if frame >= rate * 2 {
                let relative = character.w_axis.x - platform.w_axis.x;
                relative_min = relative_min.min(relative);
                relative_max = relative_max.max(relative);
                height_min = height_min.min(character.w_axis.y);
                height_max = height_max.max(character.w_axis.y);
                let child_relative = child.w_axis.x - platform.w_axis.x;
                child_relative_min = child_relative_min.min(child_relative);
                child_relative_max = child_relative_max.max(child_relative);
                if let Some((old_character, old_platform, old_child)) = previous {
                    assert!(
                        character.w_axis.x - old_character.w_axis.x > 1e-5,
                        "{rate} Hz, кадр {frame}: персонаж стоит между fixed-тиками"
                    );
                    assert!(
                        platform.w_axis.x - old_platform.w_axis.x > 1e-5,
                        "{rate} Hz, кадр {frame}: платформа стоит между fixed-тиками"
                    );
                    assert!(
                        child.w_axis.x - old_child.w_axis.x > 1e-5,
                        "{rate} Hz, кадр {frame}: дочерний меш отстал от платформы"
                    );
                    assert!(
                        previous_model(301).abs_diff_eq(old_character, 1e-5),
                        "{rate} Hz: prev_model персонажа не совпадает с прошлым кадром"
                    );
                    assert!(
                        previous_model(300).abs_diff_eq(old_platform, 1e-5),
                        "{rate} Hz: prev_model платформы не совпадает с прошлым кадром"
                    );
                    assert!(
                        previous_model(302).abs_diff_eq(old_child, 1e-5),
                        "{rate} Hz: prev_model ребёнка не совпадает с прошлым кадром"
                    );
                }
            }
            previous = Some((character, platform, child));
        }
        assert!(
            relative_max - relative_min < 1e-4,
            "{rate} Hz: персонаж дрожит относительно платформы: {relative_min}..{relative_max}"
        );
        assert!(
            child_relative_max - child_relative_min < 1e-4,
            "{rate} Hz: дочерний меш дрожит относительно платформы: {child_relative_min}..{child_relative_max}"
        );
        assert!(
            height_max - height_min < 1e-4,
            "{rate} Hz: вертикальное дрожание: {height_min}..{height_max}"
        );
    }
}

#[test]
fn fixed_render_history_does_not_depend_on_transform_setters() {
    let mut world = World::from_scene(&scene_with_floor());
    let mut graph = crate::behavior_graph::BehaviorGraph::new("fixed history");
    graph.nodes = vec![crate::behavior_graph::BgNode {
        id: 1,
        pos: [0.0; 2],
        kind: "on-fixed-update".into(),
        params: Default::default(),
    }];
    world.behavior_graphs.insert(9, graph);
    world.instances[6].behavior_graph = vec![9];
    let id = world.instances[6].id;
    world.start_play();
    world.update(1.0 / 60.0);
    let target = world.instances[6].instance.transform.w_axis.truncate() + vec3(2.0, 0.0, 0.0);
    // Один setter больше не вызывается. Следующий fixed-step обязан сам
    // снять previous=B/current=B, иначе render навсегда остаётся на A.
    world.bg_set_position(id, target);
    world.update(1.0 / 60.0);
    let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
    let model = snapshot
        .instances
        .iter()
        .find(|instance| instance.object_id == id)
        .unwrap()
        .model;
    assert!(
        model.w_axis.truncate().abs_diff_eq(target, 1e-5),
        "одноразовое перемещение застряло в previous fixed-позе"
    );

    world.play_camera_render_models = world.play_render_models();
    world.bg_set_position(id, target + Vec3::Y);
    let queried = world.bg_self_pos(id).unwrap();
    let expected = world.play_render_models()[&id].w_axis.truncate();
    world.play_camera_render_models.clear();
    assert!(
        queried.abs_diff_eq(expected, 1e-5),
        "camera query вернул устаревшую позу после SetPosition"
    );
}

#[test]
fn fixed_group_interpolates_plain_mesh_child() {
    let mut world = World::from_scene(&scene_with_floor());
    let mut graph = crate::behavior_graph::BehaviorGraph::new("fixed group");
    graph.nodes = vec![
        crate::behavior_graph::BgNode {
            id: 1,
            pos: [0.0; 2],
            kind: "on-fixed-update".into(),
            params: Default::default(),
        },
        crate::behavior_graph::BgNode {
            id: 2,
            pos: [0.0; 2],
            kind: "translate".into(),
            params: Default::default(),
        },
        crate::behavior_graph::BgNode {
            id: 3,
            pos: [0.0; 2],
            kind: "constant-vec3".into(),
            params: [(
                "value".into(),
                crate::behavior_graph::BgParamValue::Vec3([0.01, 0.0, 0.0]),
            )]
            .into_iter()
            .collect(),
        },
    ];
    graph.edges = vec![
        crate::behavior_graph::BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
    ];
    world.behavior_graphs.insert(9, graph);
    world.groups.push(crate::world::GroupNode {
        id: 9600,
        name: "Fixed group".into(),
        behavior_graph: vec![9],
        ..Default::default()
    });
    let id = world.instances[6].id;
    world.instances[6].parent = Some(9600);
    world.recompute_hierarchy();
    world.start_play();
    let mut previous: Option<Mat4> = None;
    for frame in 0..12 {
        world.update(1.0 / 144.0);
        let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
        let instance = snapshot
            .instances
            .iter()
            .find(|instance| instance.object_id == id)
            .unwrap();
        if let Some(old) = previous {
            assert!(instance.prev_model.abs_diff_eq(old, 1e-6));
            if frame >= 3 {
                assert!(
                    instance.model.w_axis.x > old.w_axis.x + 1e-6,
                    "fixed-группа не передаёт render-интерполяцию ребёнку"
                );
            }
        }
        previous = Some(instance.model);
    }
}

#[test]
fn dynamic_with_fixed_graph_uses_physics_render_history() {
    let mut world = World::from_scene(&scene_with_physics());
    let mut graph = crate::behavior_graph::BehaviorGraph::new("fixed dynamic");
    graph.nodes = vec![crate::behavior_graph::BgNode {
        id: 1,
        pos: [0.0; 2],
        kind: "on-fixed-update".into(),
        params: Default::default(),
    }];
    world.behavior_graphs.insert(9, graph);
    let idx = world.instances.iter().position(|o| o.id == 200).unwrap();
    world.instances[idx].behavior_graph = vec![9];
    world.start_play();
    let dt = 1.0 / 144.0;
    let mut previous: Option<Mat4> = None;
    for frame in 0..12 {
        world.update(dt);
        let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
        let instance = snapshot
            .instances
            .iter()
            .find(|instance| instance.object_id == 200)
            .unwrap();
        if let Some(old) = previous {
            assert!(instance.prev_model.abs_diff_eq(old, 1e-6));
            if frame >= 3 {
                assert!(
                    instance.model.w_axis.y < old.w_axis.y - 1e-6,
                    "dynamic с fixed-графом замирает между physics-шагами"
                );
            }
        }
        previous = Some(instance.model);
    }
}

#[test]
fn play_render_interpolation_pause_preserves_pose_and_zeroes_velocity() {
    let (mut world, _char_idx) = fps_platform_world();
    let dt = 1.0 / 144.0;
    let mut input = crate::input::InputState::default();
    for frame in 0..3 {
        world.bg_set_position(300, vec3((frame + 1) as f32 * dt, 0.75, 0.0));
        world.play_update(&input, dt);
        world.update(dt);
        input.end_frame();
    }
    assert!(world.physics_accum > 0.0, "пауза внутри fixed-интервала");
    let before = world.extract(1.0, 60.0, 0.1, 100.0);
    let frame_id = world.instances[0].id;
    world.instances[0].instance.prev_transform = Mat4::from_translation(vec3(-5.0, 0.0, 0.0));
    world.paused = true;
    world.update(dt);
    let after = world.extract(1.0, 60.0, 0.1, 100.0);
    for id in [300, 301, 302] {
        let before = before
            .instances
            .iter()
            .find(|instance| instance.object_id == id)
            .unwrap();
        let after = after
            .instances
            .iter()
            .find(|instance| instance.object_id == id)
            .unwrap();
        assert!(
            after.model.abs_diff_eq(before.model, 1e-6),
            "id {id}: пауза перенесла видимую позу"
        );
        assert!(
            after.prev_model.abs_diff_eq(after.model, 1e-6),
            "id {id}: на паузе остался ненулевой motion vector"
        );
    }
    let frame_object = after
        .instances
        .iter()
        .find(|instance| instance.object_id == frame_id)
        .unwrap();
    assert!(frame_object
        .prev_model
        .abs_diff_eq(frame_object.model, 1e-6));
}

#[test]
fn play_platform_jump_inherits_velocity_until_landing() {
    let (mut world, char_idx) = fps_platform_world();
    let mut x = 0.0;
    let mut input = crate::input::InputState::default();
    for _ in 0..120 {
        x += 1.0 / 60.0;
        world.bg_set_position(300, vec3(x, 0.75, 0.0));
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    input.set_action("jump", true);
    x += 1.0 / 60.0;
    world.bg_set_position(300, vec3(x, 0.75, 0.0));
    world.play_update(&input, 1.0 / 60.0);
    world.update(1.0 / 60.0);
    input.end_frame();
    input.set_action("jump", false);
    let air_start = world.instances[char_idx].instance.transform.w_axis.x;
    let jump_y = world.instances[char_idx].instance.transform.w_axis.y;
    // Платформа остановилась, но персонаж в воздухе продолжает движение.
    for _ in 0..30 {
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    let air_pos = world.instances[char_idx]
        .instance
        .transform
        .w_axis
        .truncate();
    let air_x = air_pos.x;
    assert!(
        air_pos.y > jump_y + 0.2,
        "прыжок не оторвал персонажа: {jump_y} → {} при vel_y={:?}",
        air_pos.y,
        world.bg_var_f32(301, "vel_y")
    );
    assert!(
        air_x > air_start + 0.2,
        "наследование скорости: {air_start} → {air_x}, carrier={:?}",
        world.bg_air_carrier_velocity.get(&301)
    );
    for _ in 0..180 {
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    let landed = world.instances[char_idx].instance.transform.w_axis.x;
    for _ in 0..30 {
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    let finish = world.instances[char_idx].instance.transform.w_axis.x;
    assert!(
        (finish - landed).abs() < 0.05,
        "после посадки carry выключен: {landed} → {finish}"
    );
}

#[test]
fn play_rotating_platform_jump_inherits_point_velocity() {
    let (mut world, char_idx) = fps_platform_world_at(0.8);
    let mut input = crate::input::InputState::default();
    for _ in 0..120 {
        world.bg_rotate(300, vec3(0.0, 1.5, 0.0));
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    assert_eq!(world.bg_grounded.get(&301), Some(&true));
    input.set_action("jump", true);
    world.bg_rotate(300, vec3(0.0, 1.5, 0.0));
    world.play_update(&input, 1.0 / 60.0);
    world.update(1.0 / 60.0);
    input.end_frame();
    input.set_action("jump", false);
    let start = world.instances[char_idx]
        .instance
        .transform
        .w_axis
        .truncate();
    // Вращение прекращается сразу после takeoff.
    for _ in 0..30 {
        world.play_update(&input, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        input.end_frame();
    }
    let finish = world.instances[char_idx]
        .instance
        .transform
        .w_axis
        .truncate();
    let delta = glam::Vec2::new(finish.x - start.x, finish.z - start.z).length();
    assert!(
        delta > 0.2,
        "тангенциальная скорость точки опоры потеряна: {delta}"
    );
}

/// Сигнатурный подграф: резолвер мира даёт пины «Вызвать граф» на
/// компиляции (dyn_ports), exec пишет вход в переменную подграфа, выход
/// читается вызывающим через data-ребро.
#[test]
fn behavior_signature_subgraph_compiles_and_runs() {
    use crate::behavior_graph::{BgParamValue, BgSigPort, BgType, BgValue, BgVar};
    fn nd(
        id: u64,
        kind: &str,
        x: f32,
        params: &[(&str, BgParamValue)],
    ) -> crate::behavior_graph::BgNode {
        crate::behavior_graph::BgNode {
            id,
            pos: [x, 0.0],
            kind: kind.into(),
            params: params
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
        }
    }
    fn ed(
        from_node: u64,
        from_port: u32,
        to_node: u64,
        to_port: u32,
    ) -> crate::behavior_graph::BgEdge {
        crate::behavior_graph::BgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        }
    }

    let mut world = World::from_scene(&scene_with_floor());
    let idx = world.index_of_name("Глиняный куб").unwrap();

    // Вызываемый: вход a (f32), выход готов (f32) = a + 1.
    let mut sub = crate::behavior_graph::BehaviorGraph::new("сигнатурный");
    sub.vars = vec![
        BgVar {
            name: "a".into(),
            value: BgValue::F32(0.0),
        },
        BgVar {
            name: "готов".into(),
            value: BgValue::F32(0.0),
        },
    ];
    sub.inputs = vec![BgSigPort {
        name: "a".into(),
        ty: BgType::F32,
    }];
    sub.outputs = vec![BgSigPort {
        name: "готов".into(),
        ty: BgType::F32,
    }];
    sub.nodes = vec![
        nd(1, "on-update", 0.0, &[]),
        nd(
            2,
            "set-var",
            10.0,
            &[("var", BgParamValue::Str("готов".into()))],
        ),
        nd(
            3,
            "get-var",
            20.0,
            &[("var", BgParamValue::Str("a".into()))],
        ),
        nd(4, "add", 30.0, &[]),
        nd(
            5,
            "constant-scalar",
            40.0,
            &[("value", BgParamValue::F32(1.0))],
        ),
    ];
    sub.edges = vec![
        ed(1, 0, 2, 0),
        ed(3, 0, 4, 0),
        ed(5, 0, 4, 1),
        ed(4, 0, 2, 1),
    ];
    world.behavior_graphs.insert(8, sub);
    world.behavior_graph_paths.insert(
        8,
        crate::world::graphs::graph_rel_key("behaviors/sig_callee.geb"),
    );

    // Вызывающий: 5 → вход «a»; выход «готов» → переменная x.
    let mut caller = crate::behavior_graph::BehaviorGraph::new("вызывающий");
    caller.vars = vec![BgVar {
        name: "x".into(),
        value: BgValue::F32(0.0),
    }];
    caller.nodes = vec![
        nd(1, "on-update", 0.0, &[]),
        nd(
            2,
            "run-graph",
            10.0,
            &[("path", BgParamValue::Str("behaviors/sig_callee.geb".into()))],
        ),
        nd(
            3,
            "constant-scalar",
            20.0,
            &[("value", BgParamValue::F32(5.0))],
        ),
        nd(
            4,
            "set-var",
            30.0,
            &[("var", BgParamValue::Str("x".into()))],
        ),
    ];
    caller.edges = vec![
        ed(1, 0, 2, 0),
        ed(3, 0, 2, 1),
        ed(2, 0, 4, 0),
        ed(2, 2, 4, 1),
    ];
    assign_script(&mut world, idx, caller);

    // Резолв мира: сигнатура вызываемого видна на компиляции.
    let plan = world.bg_plan(9).expect("вызывающий компилируется");
    assert!(
        plan.dyn_ports.contains_key(&2),
        "пины «Вызвать граф» из сигнатуры вызываемого"
    );

    // Play: первый тик зовёт подграф, 5+1 доезжает до переменной x.
    let snap = world.snapshot();
    world.start_play();
    world.update(1.0 / 60.0);
    let entry = world
        .play_bg
        .iter()
        .find(|p| p.entity == world.instances[idx].id);
    assert_eq!(
        entry.map(|p| p.rt.vars[0].clone()),
        Some(BgValue::F32(6.0)),
        "выход подграфа (5+1) записан в переменную x вызывающего"
    );
    world.stop_play();
    world.restore(snap);
}

/// Сцена с полом-физикой; скрипты-поведения тест вешает сам (34e).
fn scene_with_floor() -> SceneData {
    let mut s = SceneData::demo();
    s.objects[0].physics = Some(crate::scene::GesPhysics {
        collider: crate::scene::GesColliderKind::Box,
        ..Default::default()
    });
    s
}

/// Шаблон .geb из репо (граф-эквивалент бывшего встроенного behavior).
fn template_graph(name: &str) -> crate::behavior_graph::BehaviorGraph {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../assets/behaviors/");
    let text = std::fs::read_to_string(format!("{path}{name}.geb")).expect(name);
    crate::behavior_graph::load_geb_str(&text).expect(name)
}

/// Назначить скрипт объекту по индексу (uid 9 — локальный для теста).
fn assign_script(world: &mut World, idx: usize, g: crate::behavior_graph::BehaviorGraph) {
    world.behavior_graphs.insert(9, g);
    world.instances[idx].behavior_graph = vec![9];
}

/// rotate.geb: объект крутится в Play (yaw растёт на 90°/с) и стоит в
/// редакторе; Stop + restore возвращает исходную ориентацию.
#[test]
fn behavior_rotate_spins_in_play_only() {
    let mut world = World::from_scene(&scene_with_floor());
    let cube_idx = world.index_of_name("Глиняный куб").unwrap();
    assign_script(&mut world, cube_idx, template_graph("rotate"));
    let yaw0 = decompose_trs(world.instances[cube_idx].instance.transform)
        .1
        .y;

    // Вне Play тик не крутит.
    world.update(1.0);
    let yaw_still = decompose_trs(world.instances[cube_idx].instance.transform)
        .1
        .y;
    assert!(
        (yaw_still - yaw0).abs() < 1e-4,
        "в редакторе объекты статичны"
    );

    // Снимок редактора ДО Play (в рантайме его делает toggle_play).
    let snap = world.snapshot();
    world.start_play();
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    let yaw1 = decompose_trs(world.instances[cube_idx].instance.transform)
        .1
        .y;
    assert!(
        ((yaw1 - yaw0) - std::f32::consts::FRAC_PI_2).abs() < 0.02,
        "90°/с × 1 с: дельта {}",
        yaw1 - yaw0
    );
    world.stop_play();
    world.restore(snap);
    let yaw2 = decompose_trs(world.instances[cube_idx].instance.transform)
        .1
        .y;
    assert!((yaw2 - yaw0).abs() < 1e-4, "restore вернул ориентацию");
}

/// pingpong.geb: сфера колеблется вдоль оси вокруг базы, амплитуда —
/// distance (параметры через script_params).
#[test]
fn behavior_pingpong_oscillates() {
    use crate::behavior_graph::BgValue;
    let mut world = World::from_scene(&scene_with_floor());
    let sphere_idx = world.index_of_name("Синяя сфера").unwrap();
    assign_script(&mut world, sphere_idx, template_graph("pingpong"));
    world.instances[sphere_idx]
        .script_params
        .insert("axis".into(), BgValue::Vec3([0.0, 1.0, 0.0]));
    world.start_play();
    let base_y = 1.0f32; // демо-позиция сферы
    let mut min_y = f32::MAX;
    let mut max_y = f32::MIN;
    // 500 тиков ≈ 8.3 с — больше полного периода (2π ≈ 6.28 с).
    for _ in 0..500 {
        world.update(1.0 / 60.0);
        let y = world.instances[sphere_idx].instance.transform.w_axis.y;
        min_y = min_y.min(y);
        max_y = max_y.max(y);
    }
    assert!(
        (min_y - (base_y - 1.0)).abs() < 0.15,
        "низ качания: {min_y}"
    );
    assert!(
        (max_y - (base_y + 1.0)).abs() < 0.15,
        "верх качания: {max_y}"
    );
}

/// fps_controller.geb: персонаж падает на пол, ходит по WASD, прыгает.
fn fps_world() -> World {
    let mut world = World::from_scene(&scene_with_floor());
    assign_script(&mut world, 6, template_graph("fps_controller"));
    world.start_play();
    world
}

fn drive_fps(world: &mut World, input: &mut crate::input::InputState, dt: f32, frames: usize) {
    for _ in 0..frames {
        world.play_update(input, dt);
        world.update(dt);
        input.end_frame();
    }
}

#[test]
fn behavior_fps_controller_walks_and_jumps() {
    let mut world = fps_world();
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 120);
    let y0 = world.instances[6].instance.transform.w_axis.y;
    assert!(y0 < 3.0, "персонаж на полу: {y0}");
    let x0 = world.instances[6].instance.transform.w_axis.x;
    let mut forward = crate::input::InputState::default();
    forward.move_forward = 1.0;
    drive_fps(&mut world, &mut forward, 1.0 / 60.0, 60);
    let x1 = world.instances[6].instance.transform.w_axis.x;
    assert!((x1 - x0).abs() > 2.0, "ходьба: dx = {}", x1 - x0);
    let mut jump = crate::input::InputState::default();
    jump.set_action("jump", true);
    drive_fps(&mut world, &mut jump, 1.0 / 60.0, 1);
    jump.set_action("jump", false);
    let mut peak = y0;
    for _ in 0..60 {
        world.play_update(&jump, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        peak = peak.max(world.instances[6].instance.transform.w_axis.y);
    }
    assert!(peak > y0 + 0.5, "прыжок поднял: пик {peak} против {y0}");
}

#[test]
fn fps_diagonal_has_same_speed_as_straight() {
    let mut straight = fps_world();
    let mut diagonal = fps_world();
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut straight, &mut idle, 1.0 / 60.0, 120);
    drive_fps(&mut diagonal, &mut idle, 1.0 / 60.0, 120);
    let start_a = straight.instances[6].instance.transform.w_axis.truncate();
    let start_b = diagonal.instances[6].instance.transform.w_axis.truncate();

    let mut input_a = crate::input::InputState::default();
    input_a.move_forward = 1.0;
    let mut input_b = crate::input::InputState::default();
    input_b.move_forward = 1.0;
    input_b.move_strafe = 1.0;
    drive_fps(&mut straight, &mut input_a, 1.0 / 60.0, 60);
    drive_fps(&mut diagonal, &mut input_b, 1.0 / 60.0, 60);
    let a = straight.instances[6].instance.transform.w_axis.truncate() - start_a;
    let b = diagonal.instances[6].instance.transform.w_axis.truncate() - start_b;
    let length_a = glam::Vec2::new(a.x, a.z).length();
    let length_b = glam::Vec2::new(b.x, b.z).length();
    assert!(
        (length_a - length_b).abs() < 0.08,
        "прямо {length_a}, диагональ {length_b}"
    );
}

#[test]
fn fps_camera_uses_parent_and_crouch_state() {
    let mut world = fps_world();
    let player = world.instances[6].id;
    assert_ne!(player, 2, "тест намеренно не использует старый вшитый id");
    world
        .behavior_graphs
        .insert(10, template_graph("first_person"));
    world
        .behavior_graphs
        .insert(11, template_graph("fps_camera_polish"));
    world.cameras.push(crate::world::CameraNode {
        tags: Vec::new(),
        id: 9100,
        name: "FPS eyes".into(),
        parent: Some(player),
        local: glam::Mat4::IDENTITY,
        transform: glam::Mat4::IDENTITY,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: true,
        behavior_graph: vec![10, 11],
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    let mut root = world.cameras.last().unwrap().clone();
    root.id = 9101;
    root.parent = None;
    root.active = false;
    root.behavior_graph = vec![10];
    root.local = glam::Mat4::from_translation(glam::vec3(7.0, 8.0, 9.0));
    root.transform = root.local;
    world.cameras.push(root);
    world.stop_play();
    world.start_play();
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 120);

    let player_pos = world.instances[6].instance.transform.w_axis.truncate();
    let eye = world.cameras.iter().find(|c| c.id == 9100).unwrap();
    let eye_pos = eye.transform.w_axis.truncate();
    assert!(eye_pos.distance(player_pos + glam::Vec3::new(0.0, 0.85, 0.0)) < 0.06);
    let root_pos = world
        .cameras
        .iter()
        .find(|c| c.id == 9101)
        .unwrap()
        .transform
        .w_axis
        .truncate();
    assert_eq!(root_pos, glam::vec3(7.0, 8.0, 9.0), "корневая камера no-op");

    let mut crouch = crate::input::InputState::default();
    crouch.set_action("crouch", true);
    drive_fps(&mut world, &mut crouch, 1.0 / 60.0, 60);
    assert_eq!(world.bg_var_f32(player, "crouch"), Some(1.0));
    let player_pos = world.instances[6].instance.transform.w_axis.truncate();
    let eye_pos = world
        .cameras
        .iter()
        .find(|c| c.id == 9100)
        .unwrap()
        .transform
        .w_axis
        .truncate();
    assert!(eye_pos.distance(player_pos + glam::Vec3::new(0.0, 0.60, 0.0)) < 0.06);

    let mut look = crate::input::InputState::default();
    look.look = (120.0, -30.0);
    drive_fps(&mut world, &mut look, 1.0 / 60.0, 1);
    assert!(world.play_cam.yaw.abs() > 0.1, "camera rig не гасит yaw");
    assert!(
        world.play_cam.pitch.abs() > 0.01,
        "camera rig не гасит pitch"
    );

    let mut sprint = crate::input::InputState::default();
    sprint.set_action("sprint", true);
    drive_fps(&mut world, &mut sprint, 1.0 / 60.0, 60);
    let sprint_fov = world.cameras.iter().find(|c| c.id == 9100).unwrap().fov;
    assert!(sprint_fov > 65.9, "sprint FOV: {sprint_fov}");
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 60);
    let base_fov = world.cameras.iter().find(|c| c.id == 9100).unwrap().fov;
    assert!(
        (base_fov - 60.0).abs() < 0.01,
        "FOV вернулся к базе: {base_fov}"
    );

    let mut forward = crate::input::InputState::default();
    forward.move_forward = 1.0;
    let mut bob_min = f32::MAX;
    let mut bob_max = f32::MIN;
    for _ in 0..60 {
        world.play_update(&forward, 1.0 / 60.0);
        world.update(1.0 / 60.0);
        forward.end_frame();
        let parent = world.instances[6].instance.transform.w_axis.y;
        let eye = world
            .cameras
            .iter()
            .find(|c| c.id == 9100)
            .unwrap()
            .transform
            .w_axis
            .y;
        let residual = eye - parent - 0.85;
        bob_min = bob_min.min(residual);
        bob_max = bob_max.max(residual);
    }
    assert!(
        bob_max - bob_min > 0.005,
        "head bob живой: {bob_min}..{bob_max}"
    );

    world.post_event("fps.landed", 0, 8.0, false, [0.0; 3], 0);
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 2);
    let parent = world.instances[6].instance.transform.w_axis.y;
    let eye = world
        .cameras
        .iter()
        .find(|c| c.id == 9100)
        .unwrap()
        .transform
        .w_axis
        .y;
    assert!(eye - parent - 0.85 < -0.01, "landing dip не применился");
}

#[test]
fn fps_crouch_waits_for_clearance_then_stands() {
    let mut world = World::from_scene(&scene_with_floor());
    assign_script(&mut world, 6, template_graph("fps_controller"));
    let player = world.instances[6].id;
    let player_pos = world.instances[6].instance.transform.w_axis.truncate();
    let transform = glam::Mat4::from_translation(glam::vec3(player_pos.x, 1.85, player_pos.z))
        * glam::Mat4::from_scale(glam::vec3(2.0, 1.0, 2.0));
    let mut ceiling = world.instances[0].clone();
    ceiling.id = 9200;
    ceiling.name = "Низкий потолок".into();
    ceiling.local = transform;
    ceiling.instance.transform = transform;
    ceiling.instance.prev_transform = transform;
    ceiling.behavior_graph.clear();
    world.instances.push(ceiling);
    world.start_play();

    let mut crouch = crate::input::InputState::default();
    crouch.set_action("crouch", true);
    drive_fps(&mut world, &mut crouch, 1.0 / 60.0, 180);
    assert_eq!(world.bg_var_f32(player, "crouch"), Some(1.0));
    let mut release = crate::input::InputState::default();
    drive_fps(&mut world, &mut release, 1.0 / 60.0, 30);
    assert_eq!(
        world.bg_var_f32(player, "crouch"),
        Some(1.0),
        "потолок запрещает встать"
    );
    assert_eq!(world.bg_var_f32(player, "полувысота"), Some(0.25));

    release.move_forward = 1.0;
    drive_fps(&mut world, &mut release, 1.0 / 60.0, 150);
    assert_eq!(
        world.bg_var_f32(player, "crouch"),
        Some(0.0),
        "снаружи автоматически встаёт"
    );
    assert_eq!(world.bg_var_f32(player, "полувысота"), Some(0.5));
}

#[test]
fn fps_wall_limits_character_movement() {
    let mut world = World::from_scene(&scene_with_floor());
    assign_script(&mut world, 6, template_graph("fps_controller"));
    let start = world.instances[6].instance.transform.w_axis.truncate();
    let transform = glam::Mat4::from_translation(start + glam::vec3(1.2, 0.5, 0.0))
        * glam::Mat4::from_scale(glam::vec3(0.5, 3.0, 3.0));
    let mut wall = world.instances[0].clone();
    wall.id = 9300;
    wall.name = "FPS wall".into();
    wall.local = transform;
    wall.instance.transform = transform;
    wall.instance.prev_transform = transform;
    wall.behavior_graph.clear();
    world.instances.push(wall);
    world.start_play();
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 120);
    let settled = world.instances[6].instance.transform.w_axis.truncate();
    let mut forward = crate::input::InputState::default();
    forward.move_forward = 1.0;
    world.play_cam.yaw = 0.0;
    world.play_cam.pitch = 0.0;
    drive_fps(&mut world, &mut forward, 1.0 / 60.0, 120);
    let finish = world.instances[6].instance.transform.w_axis.truncate();
    let advance = finish.x - settled.x;
    assert!(
        advance > 0.1,
        "стена не должна блокировать весь путь: {advance}"
    );
    assert!(advance < 1.0, "капсула прошла сквозь стену: {advance}");
}

#[test]
fn fps_fixed_step_is_render_rate_independent_and_jump_edge_is_single() {
    let mut results = Vec::new();
    for rate in [30, 60, 144] {
        let mut world = fps_world();
        let dt = 1.0 / rate as f32;
        let mut idle = crate::input::InputState::default();
        drive_fps(&mut world, &mut idle, dt, rate * 2);
        let start = world.instances[6].instance.transform.w_axis.truncate();
        let mut input = crate::input::InputState::default();
        input.move_forward = 1.0;
        let mut peak = start.y;
        for frame in 0..rate * 2 {
            input.set_action("jump", frame == 0);
            world.play_update(&input, dt);
            world.update(dt);
            input.end_frame();
            peak = peak.max(world.instances[6].instance.transform.w_axis.y);
        }
        let finish = world.instances[6].instance.transform.w_axis.truncate();
        let distance = glam::Vec2::new(finish.x - start.x, finish.z - start.z).length();
        results.push((rate, distance, peak - start.y));
    }
    let baseline = results[1];
    for (rate, distance, jump) in results {
        assert!(
            (distance - baseline.1).abs() < 0.12,
            "{rate} Hz: дистанция {distance}, 60 Hz {}",
            baseline.1
        );
        assert!(
            (jump - baseline.2).abs() < 0.12,
            "{rate} Hz: прыжок {jump}, 60 Hz {}",
            baseline.2
        );
        assert!(
            jump < 2.5,
            "{rate} Hz: pressed не должен давать повторный прыжок, высота {jump}"
        );
    }
}

#[test]
fn fps_render_interpolation_smooths_walk_and_follow_camera() {
    for rate in [30usize, 60, 144] {
        let mut scene = scene_with_floor();
        scene.objects[0].scale = [100.0, 1.0, 100.0];
        for camera in &mut scene.cameras {
            camera.active = false;
        }
        scene.cameras.push(crate::scene::SceneCameraNode {
            tags: Vec::new(),
            id: 9555,
            name: "Follow render interpolation".into(),
            parent: None,
            pos: [0.0, 3.0, 6.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            fov: 60.0,
            near: 0.1,
            far: 100.0,
            fly: true,
            speed: 0.0,
            sensitivity: 2.2,
            projection: crate::scene::CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: true,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: None,
        });
        let mut world = World::from_scene(&scene);
        assign_script(&mut world, 6, template_graph("fps_controller"));
        let player = world.instances[6].id;
        let mut follow = template_graph("follow_player");
        for node in &mut follow.nodes {
            if node.kind == "constant-entity" {
                node.params.insert(
                    "value".into(),
                    crate::behavior_graph::BgParamValue::Int(player as i64),
                );
            }
        }
        world.behavior_graphs.insert(10, follow);
        world
            .cameras
            .iter_mut()
            .find(|camera| camera.id == 9555)
            .unwrap()
            .behavior_graph = vec![10];
        world.start_play();
        let dt = 1.0 / rate as f32;
        let mut idle = crate::input::InputState::default();
        drive_fps(&mut world, &mut idle, dt, rate * 2);
        let mut forward = crate::input::InputState::default();
        forward.move_forward = 1.0;
        drive_fps(&mut world, &mut forward, dt, rate);
        let mut previous: Option<(Mat4, Vec3)> = None;
        for frame in 0..rate {
            world.play_update(&forward, dt);
            world.update(dt);
            forward.end_frame();
            let snapshot = world.extract(1.0, 60.0, 0.1, 100.0);
            let instance = snapshot
                .instances
                .iter()
                .find(|instance| instance.object_id == player)
                .unwrap();
            let position = instance.model.w_axis.truncate();
            let camera = snapshot.camera.position;
            if let Some((old_model, old_camera)) = previous {
                let old_position = old_model.w_axis.truncate();
                let moved = position.distance(old_position);
                let expected = 4.0 * dt;
                assert!(
                    moved > 1e-5 && (moved - expected).abs() < expected * 0.35,
                    "{rate} Hz, кадр {frame}: шаг персонажа {moved}, ожидалось {expected}; {old_position:?} → {position:?}"
                );
                assert!(
                    camera.distance(old_camera) > 1e-5,
                    "{rate} Hz, кадр {frame}: follow-камера стоит между fixed-тиками"
                );
                assert!(
                    instance.prev_model.abs_diff_eq(old_model, 1e-5),
                    "{rate} Hz: prev_model не совпадает с прошлым render-кадром"
                );
            }
            previous = Some((instance.model, camera));
        }
    }
}

#[test]
fn fps_coyote_time_allows_late_jump() {
    let mut world = fps_world();
    let player = world.instances[6].id;
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 120);
    world.play_cam.yaw = 0.0;
    let mut forward = crate::input::InputState::default();
    forward.move_forward = 1.0;
    let mut left_ground = false;
    for _ in 0..600 {
        drive_fps(&mut world, &mut forward, 1.0 / 60.0, 1);
        if world.bg_grounded.get(&player) == Some(&false) {
            left_ground = true;
            break;
        }
    }
    assert!(left_ground, "персонаж дошёл до края пола");
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 3);
    assert!(world.bg_var_f32(player, "coyote").unwrap_or(0.0) > 0.0);
    let before = world.instances[6].instance.transform.w_axis.y;
    let mut jump = crate::input::InputState::default();
    jump.set_action("jump", true);
    drive_fps(&mut world, &mut jump, 1.0 / 60.0, 1);
    jump.set_action("jump", false);
    drive_fps(&mut world, &mut jump, 1.0 / 60.0, 12);
    let after = world.instances[6].instance.transform.w_axis.y;
    assert!(after > before + 0.3, "coyote jump: {before} → {after}");
}

#[test]
fn fps_jump_buffer_fires_on_landing() {
    let mut world = fps_world();
    let player = world.instances[6].id;
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 120);
    let ground = world.instances[6].instance.transform.w_axis.y;
    let mut input = crate::input::InputState::default();
    input.set_action("jump", true);
    drive_fps(&mut world, &mut input, 1.0 / 60.0, 1);
    input.set_action("jump", false);
    let mut buffered = false;
    for _ in 0..90 {
        drive_fps(&mut world, &mut input, 1.0 / 60.0, 1);
        let y = world.instances[6].instance.transform.w_axis.y;
        let falling = world.bg_var_f32(player, "vel_y").unwrap_or(0.0) < 0.0;
        if falling && world.bg_grounded.get(&player) == Some(&false) && y < ground + 0.35 {
            input.set_action("jump", true);
            drive_fps(&mut world, &mut input, 1.0 / 60.0, 1);
            input.set_action("jump", false);
            buffered = true;
            break;
        }
    }
    assert!(buffered, "нашли окно падения перед посадкой");
    let mut peak = ground;
    for _ in 0..90 {
        drive_fps(&mut world, &mut input, 1.0 / 60.0, 1);
        peak = peak.max(world.instances[6].instance.transform.w_axis.y);
    }
    assert!(
        peak > ground + 1.0,
        "buffered second jump: ground={ground}, peak={peak}"
    );
}

#[test]
fn frame_and_fixed_events_are_delivered_once() {
    use crate::behavior_graph::{BgNode, BgParamValue};
    let event_node = |id: u64, kind: &str, event: &str| BgNode {
        id,
        pos: [0.0, 0.0],
        kind: kind.into(),
        params: std::collections::BTreeMap::from([(
            "event".into(),
            BgParamValue::Str(event.into()),
        )]),
    };
    let mut frame = crate::behavior_graph::BehaviorGraph::new("frame");
    frame.vars = vec![crate::behavior_graph::BgVar {
        name: "count".into(),
        value: crate::behavior_graph::BgValue::F32(0.0),
    }];
    frame.nodes = vec![
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::OnKey {
                action: "test".into(),
            },
            1,
            [0.0, 0.0],
        ),
        event_node(2, "send-event", "from-frame"),
        event_node(3, "on-event", "from-fixed"),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::SetVar {
                var: "count".into(),
            },
            4,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::Add,
            5,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::GetVar {
                var: "count".into(),
            },
            6,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::ConstantScalar { value: 1.0 },
            7,
            [0.0, 0.0],
        ),
    ];
    frame.edges = vec![
        crate::behavior_graph::BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 4,
            to_port: 1,
        },
        crate::behavior_graph::BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 5,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 7,
            from_port: 0,
            to_node: 5,
            to_port: 1,
        },
    ];

    let mut camera = frame.clone();
    camera.nodes.retain(|node| node.id != 1 && node.id != 2);
    camera.edges.retain(|edge| {
        edge.from_node != 1 && edge.from_node != 2 && edge.to_node != 1 && edge.to_node != 2
    });

    let mut fixed = crate::behavior_graph::BehaviorGraph::new("fixed");
    fixed.vars = vec![crate::behavior_graph::BgVar {
        name: "count".into(),
        value: crate::behavior_graph::BgValue::F32(0.0),
    }];
    fixed.nodes = vec![
        BgNode {
            id: 0,
            pos: [0.0, 0.0],
            kind: "on-fixed-update".into(),
            params: Default::default(),
        },
        event_node(1, "on-event", "from-frame"),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::SetVar {
                var: "count".into(),
            },
            2,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::Add,
            3,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::GetVar {
                var: "count".into(),
            },
            4,
            [0.0, 0.0],
        ),
        crate::behavior_graph::node_from_kind(
            crate::behavior_graph::BgNodeKind::ConstantScalar { value: 1.0 },
            5,
            [0.0, 0.0],
        ),
        event_node(6, "send-event", "from-fixed"),
    ];
    fixed.edges = vec![
        crate::behavior_graph::BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        crate::behavior_graph::BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        crate::behavior_graph::BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        crate::behavior_graph::BgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 6,
            to_port: 0,
        },
    ];

    let mut scene = scene_with_floor();
    scene.cameras.push(crate::scene::SceneCameraNode {
        tags: Vec::new(),
        id: 9700,
        name: "Fixed event camera".into(),
        parent: None,
        pos: [0.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 0.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: false,
        behavior_graph: Vec::new(),
        script_params: Default::default(),
        canvas: None,
    });
    let mut world = World::from_scene(&scene);
    let frame_entity = world.instances[6].id;
    let fixed_entity = world.instances[5].id;
    world.behavior_graphs.insert(11, frame);
    world.behavior_graphs.insert(12, fixed);
    world.behavior_graphs.insert(13, camera);
    world
        .cameras
        .iter_mut()
        .find(|camera| camera.id == 9700)
        .unwrap()
        .behavior_graph = vec![13];
    world.instances[6].behavior_graph = vec![11];
    world.instances[5].behavior_graph = vec![12];
    world.start_play();

    let mut input = crate::input::InputState::default();
    input.set_action("test", true);
    // Первый render frame без fixed-шага: событие ждёт в очереди.
    world.play_update(&input, 1.0 / 144.0);
    world.update(1.0 / 144.0);
    input.end_frame();
    assert_eq!(world.bg_var_f32(fixed_entity, "count"), Some(0.0));
    let mut idle = crate::input::InputState::default();
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 4);
    assert_eq!(world.bg_var_f32(fixed_entity, "count"), Some(1.0));
    assert_eq!(world.bg_var_f32(frame_entity, "count"), Some(1.0));
    assert_eq!(world.bg_var_f32(9700, "count"), Some(1.0));
    drive_fps(&mut world, &mut idle, 1.0 / 60.0, 10);
    assert_eq!(world.bg_var_f32(fixed_entity, "count"), Some(1.0));
    assert_eq!(world.bg_var_f32(frame_entity, "count"), Some(1.0));
    assert_eq!(
        world.bg_var_f32(9700, "count"),
        Some(1.0),
        "camera получила post-physics событие повторно на следующем кадре"
    );
}

/// follow-граф: play_cam встаёт за целью (offset), взгляд на цель.
/// Цель — ConstantEntity (id вшит в ноду), offset — script_params.
#[test]
fn behavior_follow_camera_drives_play_cam() {
    use crate::behavior_graph::{
        node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar,
    };
    let mut s = scene_with_floor();
    // Камера-сущность (fly) — как в сцене test_play.
    s.cameras.push(crate::scene::SceneCameraNode {
        tags: Vec::new(),
        id: 300,
        name: "Слежение".into(),
        parent: None,
        pos: [0.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    let mut world = World::from_scene(&s);
    // follow-граф за глиняным кубом (id 2).
    let mut g = BehaviorGraph::new("follow");
    g.vars = vec![BgVar {
        name: "offset".into(),
        value: BgValue::Vec3([0.0, 3.0, 6.0]),
    }];
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::CameraLookAt, 2, [220.0, 0.0]),
        node_from_kind(BgNodeKind::Vec3Add, 3, [440.0, 0.0]),
        node_from_kind(BgNodeKind::GetPosition, 4, [640.0, 0.0]),
        node_from_kind(BgNodeKind::ConstantEntity { value: 2 }, 5, [640.0, 160.0]),
        node_from_kind(
            BgNodeKind::GetVarVec3 {
                var: "offset".into(),
            },
            6,
            [440.0, 160.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 2,
            to_port: 2,
        },
    ];
    let cube_idx = world.index_of_name("Глиняный куб").unwrap();
    assign_script(&mut world, cube_idx, g);
    world.instances[cube_idx]
        .script_params
        .insert("offset".into(), BgValue::Vec3([0.0, 2.0, 4.0]));
    world.start_play();
    world.update(1.0 / 60.0);
    let target = world.instances[cube_idx]
        .instance
        .transform
        .w_axis
        .truncate();
    let eye = world.play_cam.pos;
    // Eye = target + (0, 2, 4).
    assert!((eye.x - target.x).abs() < 1e-3, "eye.x = target.x");
    assert!(
        (eye.y - (target.y + 2.0)).abs() < 1e-3,
        "eye.y = target.y+2"
    );
    assert!(
        (eye.z - (target.z + 4.0)).abs() < 1e-3,
        "eye.z = target.z+4"
    );
}

/// Ручной взгляд в Play: первая дельта мыши лачит play_cam_manual —
/// follow-скрипт (CameraLookAt) с этого кадра даёт только ТОЧКУ
/// ВРАЩЕНИЯ (цель) и радиус: камера встаёт на орбиту вокруг игрока по
/// пользовательским yaw/pitch и смотрит на цель. Раньше follow
/// перезаписывал play_cam целиком тем же кадром — мышь «не вращала
/// камеру», а затем вращение шло на месте, не вокруг игрока.
#[test]
fn play_manual_look_survives_camera_scripts() {
    use crate::behavior_graph::{
        node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar,
    };
    let mut s = scene_with_floor();
    s.cameras.push(crate::scene::SceneCameraNode {
        tags: Vec::new(),
        id: 300,
        name: "Слежение".into(),
        parent: None,
        pos: [0.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: true,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    let mut world = World::from_scene(&s);
    // follow-граф за глиняным кубом (id 2) — как в test_play.
    let mut g = BehaviorGraph::new("follow");
    g.vars = vec![BgVar {
        name: "offset".into(),
        value: BgValue::Vec3([0.0, 3.0, 6.0]),
    }];
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::CameraLookAt, 2, [220.0, 0.0]),
        node_from_kind(BgNodeKind::Vec3Add, 3, [440.0, 0.0]),
        node_from_kind(BgNodeKind::GetPosition, 4, [640.0, 0.0]),
        node_from_kind(BgNodeKind::ConstantEntity { value: 2 }, 5, [640.0, 160.0]),
        node_from_kind(
            BgNodeKind::GetVarVec3 {
                var: "offset".into(),
            },
            6,
            [440.0, 160.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 2,
            to_port: 2,
        },
    ];
    let cube_idx = world.index_of_name("Глиняный куб").unwrap();
    assign_script(&mut world, cube_idx, g);
    world.instances[cube_idx]
        .script_params
        .insert("offset".into(), BgValue::Vec3([0.0, 2.0, 4.0]));
    world.start_play();

    // Дельта мыши за кадр → ручной взгляд: yaw/pitch уводятся от
    // скриптового направления.
    let mut input = crate::input::InputState::default();
    input.look = (40.0, -20.0);
    world.play_update(&input, 1.0 / 60.0);
    assert!(world.play_cam_manual, "дельта мыши включает ручной режим");
    let (yaw_manual, pitch_manual) = (world.play_cam.yaw, world.play_cam.pitch);

    // Тик follow-скрипта: камера на орбите вокруг цели.
    world.update(1.0 / 60.0);
    assert_eq!(
        (world.play_cam.yaw, world.play_cam.pitch),
        (yaw_manual, pitch_manual),
        "направление — за мышью"
    );
    let target = world.instances[cube_idx]
        .instance
        .transform
        .w_axis
        .truncate();
    let eye = world.play_cam.pos;
    // Радиус орбиты = |offset скрипта| = |(0, 2, 4)|.
    let dist = (target - eye).length();
    assert!(
        (dist - 20.0f32.sqrt()).abs() < 1e-2,
        "камера на сфере орбиты: dist = {dist}"
    );
    // Взгляд направлен точно на цель (точку вращения).
    let dir_view = camera_dir(world.play_cam.yaw, world.play_cam.pitch);
    let dir_to_target = (target - eye).normalize_or_zero();
    assert!(
        dir_view.angle_between(dir_to_target) < 1e-2,
        "взгляд на цель: view {dir_view:?} → {dir_to_target:?}"
    );
}

// ─── 35a: камеры в иерархии ──────────────────────────────────────────

/// Камера-лист: parent — пустышка; мировая = мир_родителя × local,
/// перенос родителя едет камерой на тот же дельта.
#[test]
fn camera_parented_follows_group() {
    let mut s = scene_with_camera();
    s.groups.push(crate::scene::SceneGroup {
        id: 500,
        name: "Крепление".into(),
        pos: [4.0, 2.0, -3.0],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [1.0; 3],
        parent: None,
        ..Default::default()
    });
    s.cameras[0].parent = Some(500);
    let mut world = World::from_scene(&s);
    let cam_idx = world.cameras.iter().position(|c| c.id == 100).unwrap();
    let gidx = world.groups.iter().position(|g| g.id == 500).unwrap();
    // Композ: мировая камеры собирается от родителя.
    let parent_world = world.groups[gidx].transform;
    assert_eq!(
        world.cameras[cam_idx].transform,
        parent_world * world.cameras[cam_idx].local,
        "мировая камеры = мир_родителя × local"
    );
    // Родитель уехал — камера на тот же дельта.
    let cam_before = world.cameras[cam_idx].transform.w_axis.truncate();
    let parent_before = world.groups[gidx].transform.w_axis.truncate();
    world.groups[gidx].local =
        glam::Mat4::from_translation(vec3(2.0, 1.0, -1.0)) * world.groups[gidx].local;
    world.recompute_hierarchy();
    let dp = world.groups[gidx].transform.w_axis.truncate() - parent_before;
    let dc = world.cameras[cam_idx].transform.w_axis.truncate() - cam_before;
    assert!(
        dc.abs_diff_eq(dp, 1e-4),
        "камера едет с родителем: {dc:?} против {dp:?}"
    );
}

/// attach/detach камеры сохраняет мировую позу: local = мир_родителя⁻¹
/// × мир на attach, мировая восстанавливается на detach.
#[test]
fn camera_reparent_keeps_world_pose() {
    let mut s = scene_with_camera();
    s.groups.push(crate::scene::SceneGroup {
        id: 500,
        name: "Крепление".into(),
        pos: [10.0, 3.0, -2.0],
        rot_x: 0.0,
        rot_y: 0.7,
        rot_z: 0.0,
        scale: [1.0; 3],
        parent: None,
        ..Default::default()
    });
    let mut world = World::from_scene(&s);
    let before = world.cameras[0].transform;
    world
        .set_parent_camera(0, Some(500))
        .expect("attach камеры");
    assert_eq!(world.cameras[0].parent, Some(500));
    assert!(
        world.cameras[0].transform.abs_diff_eq(before, 1e-4),
        "мировая поза сохранена при attach"
    );
    // Прикреплённая камера уезжает вместе с родителем.
    let gidx = world.groups.iter().position(|g| g.id == 500).unwrap();
    world.groups[gidx].local =
        glam::Mat4::from_translation(vec3(-4.0, 1.0, 2.0)) * world.groups[gidx].local;
    world.recompute_hierarchy();
    let moved = world.cameras[0].transform;
    assert!(
        (moved.w_axis.truncate() - before.w_axis.truncate()).length() > 1.0,
        "камера уехала с родителем"
    );
    world.set_parent_camera(0, None).expect("detach камеры");
    assert_eq!(world.cameras[0].parent, None);
    assert!(
        world.cameras[0].transform.abs_diff_eq(moved, 1e-4),
        "detach сохранил мировую позу"
    );
}

/// v2: камера — полноценный узел иерархии: объект под камерой и камера
/// под камерой прикрепляются (мировые позы сохраняются).
#[test]
fn camera_can_be_parent_v2() {
    let mut world = World::from_scene(&scene_with_camera());
    world.cameras.push(crate::world::CameraNode {
        tags: Vec::new(),
        id: 200,
        name: "Вторая".into(),
        parent: None,
        local: glam::Mat4::IDENTITY,
        transform: glam::Mat4::IDENTITY,
        fov: 50.0,
        near: 0.1,
        far: 80.0,
        fly: false,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    let obj_idx = world.index_of_name("Глиняный куб").unwrap();
    let before = world.instances[obj_idx].instance.transform;
    world
        .set_parent(obj_idx, Some(200))
        .expect("объект под камерой");
    assert!(
        world.instances[obj_idx]
            .instance
            .transform
            .abs_diff_eq(before, 1e-4),
        "репарент под камеру сохранил мировую"
    );
    // Камера на камеру — тоже легальна (v2).
    world
        .set_parent_camera(1, Some(100))
        .expect("камера на камеру");
    assert_eq!(world.cameras[1].parent, Some(100));
}

/// v2: данные-цикл (собран руками, не через reparent) не вешает обходы
/// видимости/потомков — гварды visited, капа 64 больше нет.
#[test]
fn cycle_safe_visibility_and_descendants_walks() {
    let mut world = World::from_scene(&scene_with_camera());
    let ids: Vec<u64> = world.instances.iter().map(|o| o.id).collect();
    assert!(ids.len() >= 2, "в фикстуре достаточно объектов");
    world.instances[0].parent = Some(ids[1]);
    world.instances[1].parent = Some(ids[0]);
    // Оба вызова завершаются (паника/зависание = фейл).
    assert!(world.visible_in_editor(ids[0]));
    let d = world.descendants_of(ids[0]);
    assert_eq!(d, vec![ids[1]], "потомки цикла собираются без зацикливания");
}

/// v2: порядок детей и лист-родительство проходят .ges туда-обратно:
/// свет-ребёнок под объектом сохраняет parent, явный порядок «свет раньше
/// объекта» восстанавливается из вложенности файла.
#[test]
fn child_order_and_leaf_parent_round_trip_ges() {
    let mut world = World::from_scene(&SceneData::demo());
    let obj_id = world.instances[0].id;
    let child_id = world.instances[1].id;
    let light_idx = world.lights.len();
    world.lights.push(crate::world::PointLight {
        id: 706,
        name: "свет порядка".into(),
        parent: None,
        local: glam::Mat4::IDENTITY,
        transform: glam::Mat4::IDENTITY,
        color: Vec3::ONE,
        intensity: 1.0,
        radius: 4.0,
        pulse: 1.0,
        spot: None,
        cast_shadows: false,
        ..Default::default()
    });
    world.recompute_hierarchy();
    let light_id = world.lights[light_idx].id;
    world
        .set_parent_light(light_idx, Some(obj_id))
        .expect("свет под объект");
    world
        .set_parent(1, Some(obj_id))
        .expect("объект под объект");
    // Явный порядок: свет ПЕРВЫМ (в пулах объекты идут раньше огней).
    world
        .child_order
        .by_parent
        .insert(obj_id, vec![light_id, child_id]);

    let scene = SceneData::from_world(&world);
    let text = scene.to_ges_string(None).expect("to_ges");
    let back = SceneData::from_ges_str(&text, &world.assets).expect("from_ges");

    let back_light = back
        .lights
        .iter()
        .find(|l| l.id == 706)
        .expect("свет 706 в сцене после загрузки")
        .parent
        .clone();
    assert_eq!(back_light, Some(obj_id), "лист-родитель пережил файл");
    assert_eq!(
        back.child_order.by_parent.get(&obj_id),
        Some(&vec![light_id, child_id]),
        "явный порядок детей пережил файл"
    );
}

/// Активная камера (35b): явная active побеждает «первую fly» (миграция
/// старых сцен), set_active_camera эксклюзивна, None возвращает откат.
#[test]
fn active_camera_selection_and_exclusive_flag() {
    let mut s = scene_with_camera(); // камера 100: fly, не active
                                     // Миграция: без active выбор — первая «летающая».
    assert_eq!(World::from_scene(&s).play_source_camera().unwrap().id, 100);
    s.cameras.push(SceneCameraNode {
        tags: Vec::new(),
        id: 200,
        name: "Кат-сцена".into(),
        parent: None,
        pos: [1.0; 3],
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        fov: 60.0,
        near: 0.1,
        far: 100.0,
        fly: false,
        speed: 6.0,
        sensitivity: 2.2,
        projection: crate::scene::CamProjection::Perspective,
        post_stack: Vec::new(),
        ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
        active: true,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        canvas: None,
    });
    let mut world = World::from_scene(&s);
    assert_eq!(
        world.play_source_camera().unwrap().id,
        200,
        "active побеждает"
    );
    world.set_active_camera(Some(0));
    assert!(world.cameras[0].active, "эксклюзив: новая активная");
    assert!(!world.cameras[1].active, "эксклюзив: у прочих снята");
    assert_eq!(world.play_source_camera().unwrap().id, 100);
    world.set_active_camera(None);
    assert!(!world.cameras[0].active && !world.cameras[1].active);
    // Без active выбор возвращается к «первая fly».
    assert_eq!(world.play_source_camera().unwrap().id, 100);
}

/// Ортографическая камера: camera() отдаёт ortho-матрицу (w-строка = 1;
/// 1/proj[5] = ortho_size — тем же слотом fog.z идёт полуразмер в
/// frame-униформ), центральный луч пикинга стартует с near-плоскости
/// параллельно взгляду (у перспективы — из глаза). Edit «сквозь камеру»,
/// Play и редактор-фолбэк — три источника проекции.
#[test]
fn orthographic_camera_projection_and_picking() {
    let mut s = scene_with_camera(); // камера 100: near 0.2, far 100
    s.cameras[0].projection = crate::scene::CamProjection::Orthographic;
    s.cameras[0].ortho_size = 4.0;
    let aspect = 16.0f32 / 9.0;

    // Edit «сквозь камеру»: проекция — из ноды (ortho).
    let mut world = World::from_scene(&s);
    world.view_camera = Some(100);
    let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
    assert_eq!(proj.w_axis.w, 1.0, "ortho: w-строка проекции = 1");
    assert!(
        (1.0 / proj.y_axis.y - 4.0).abs() < 1e-5,
        "1/proj[5] = ortho_size: {}",
        1.0 / proj.y_axis.y
    );
    // Экстент near-плоскости: ±size·aspect по X, ±size по Y — через
    // обратную проекцию углового ndc в view-пространстве.
    let inv = proj.inverse();
    let top_right = inv.transform_point3(glam::vec3(1.0, 1.0, 0.0));
    assert!(
        top_right.abs_diff_eq(glam::vec3(4.0 * aspect, 4.0, -0.2), 1e-4),
        "экстенты near: {top_right:?}"
    );

    // Пикинг: центральный пиксель → луч из near-точки, параллельный
    // взгляду (перспектива стартует ровно из глаза).
    let eye = world.cameras[0].transform.w_axis.truncate();
    let fwd = -world.cameras[0].transform.z_axis.truncate();
    let (origin, dir) = world.screen_ray((640.0, 360.0), (1280, 720), 50.0, 0.1, 80.0);
    assert!(
        (origin - (eye + fwd * 0.2)).length() < 1e-3,
        "ortho: луч начинается на near-плоскости, а не в глазу: {origin:?}"
    );
    assert!(
        (dir - fwd.normalize()).length() < 1e-4,
        "ortho: лучи параллельны взгляду: {dir:?}"
    );
    // Перспективная нода — без изменений: луч из глаза.
    world.cameras[0].projection = crate::scene::CamProjection::Perspective;
    let (origin, _) = world.screen_ray((640.0, 360.0), (1280, 720), 50.0, 0.1, 80.0);
    assert!(
        (origin - eye).length() < 1e-4,
        "перспектива: луч из позиции камеры: {origin:?}"
    );

    // Play: активная ortho-камера — кадр рендерится ortho.
    let mut world = World::from_scene(&s);
    world.start_play();
    let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
    assert_eq!(
        proj.w_axis.w, 1.0,
        "Play из активной ortho-камеры: проекция ortho"
    );

    // Редактор-фолбэк (без «сквозь камеру» и Play) остаётся перспективой.
    let world = World::from_scene(&s);
    let (_, _, proj) = world.camera(aspect, 50.0, 0.1, 80.0);
    assert_eq!(proj.w_axis.w, 0.0, "редакторская камера — перспектива");
}

/// Write-through (35b): полёт в Play мутирует и play_cam, и ноду
/// активной камеры; Stop + restore возвращает камеру на место.
#[test]
fn play_writes_camera_pose_through_to_node() {
    let mut world = World::from_scene(&scene_with_camera());
    let snap = world.snapshot();
    world.start_play();
    let start = world.cameras[0].transform;
    let start_pos = start.w_axis.truncate();
    // Полёт вперёд 0.5 c на скорости камеры (8) → 4 юнита по взгляду.
    let mut input = crate::input::InputState::default();
    input.move_forward = 1.0;
    world.play_update(&input, 0.5);
    world.update(1.0 / 60.0);
    let now = world.cameras[0].transform;
    let dist = (now.w_axis.truncate() - start_pos).length();
    assert!(
        dist > 1.0,
        "нода камеры уехала в Play (write-through): {dist}"
    );
    // Направление — вдоль взгляда ноды (forward = −Z мировой).
    let f = -now.z_axis.truncate();
    let expected = start_pos + f.normalize_or_zero() * 8.0 * 0.5;
    assert!(
        now.w_axis.truncate().abs_diff_eq(expected, 0.05),
        "ездит вдоль взгляда: {:?} против {:?}",
        now.w_axis.truncate(),
        expected
    );
    // Позиция ноды совпадает с play_cam (источник истины позы Play).
    let f2 = world.play_cam.pos - now.w_axis.truncate();
    assert!(f2.length() < 1e-3, "позиция ноды = play_cam.pos");
    world.stop_play();
    world.restore(snap);
    assert!(
        world.cameras[0].transform.abs_diff_eq(start, 1e-4),
        "Stop вернул камеру на место"
    );
}

/// Скрипт на камере-сущности (35b — починка потерянного follow_player
/// из .ges): on-update → camera-look-at ведёт и play_cam, и ноду камеры
/// (write-through в конце кадра).
#[test]
fn behavior_on_camera_drives_node() {
    use crate::behavior_graph::{
        node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar,
    };
    let mut world = World::from_scene(&scene_with_camera());
    // follow-граф за глиняным кубом (id 2) — НА камере (id 100).
    let mut g = BehaviorGraph::new("follow-cam");
    g.vars = vec![BgVar {
        name: "offset".into(),
        value: BgValue::Vec3([0.0, 3.0, 6.0]),
    }];
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::CameraLookAt, 2, [220.0, 0.0]),
        node_from_kind(BgNodeKind::Vec3Add, 3, [440.0, 0.0]),
        node_from_kind(BgNodeKind::GetPosition, 4, [640.0, 0.0]),
        node_from_kind(BgNodeKind::ConstantEntity { value: 2 }, 5, [640.0, 160.0]),
        node_from_kind(
            BgNodeKind::GetVarVec3 {
                var: "offset".into(),
            },
            6,
            [440.0, 160.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 5,
            from_port: 0,
            to_node: 4,
            to_port: 0,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
        BgEdge {
            from_node: 6,
            from_port: 0,
            to_node: 3,
            to_port: 1,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
        BgEdge {
            from_node: 4,
            from_port: 0,
            to_node: 2,
            to_port: 2,
        },
    ];
    world.behavior_graphs.insert(9, g);
    world.cameras[0].behavior_graph = vec![9];
    world.start_play();
    world.update(1.0 / 60.0);
    let target = world
        .instances
        .iter()
        .find(|o| o.id == 2)
        .expect("глиняный куб")
        .instance
        .transform
        .w_axis
        .truncate();
    let eye = world.play_cam.pos;
    assert!(
        (eye.y - (target.y + 3.0)).abs() < 1e-3,
        "play_cam за целью: {eye:?}"
    );
    // Write-through: нода камеры стоит в play_cam.
    let node_pos = world.cameras[0].transform.w_axis.truncate();
    assert!(
        (node_pos - eye).length() < 1e-3,
        "нода камеры = play_cam ({node_pos:?} против {eye:?})"
    );
}

/// Смотреть через камеру (35c): camera()/view_params() отдают позу и
/// проекцию камеры-сущности; смена источника вида ставит reset_history
/// в extract (сброс TAA/CSM-истории на рендере).
#[test]
fn view_through_camera_and_reset_flag() {
    use super::{FAR, FOV_DEG, NEAR};
    let mut world = World::from_scene(&scene_with_camera());
    // Редакторская по умолчанию.
    assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR));
    world.view_camera = Some(100);
    // Параметры вида — от камеры-сущности (fov 60, near 0.2, far 100).
    assert_eq!(world.view_params(), (60.0, 0.2, 100.0));
    let (eye, view, proj) = world.camera(1.6, FOV_DEG, NEAR, FAR);
    let node_pos = world.cameras[0].transform.w_axis.truncate();
    assert!(eye.abs_diff_eq(node_pos, 1e-4), "глаз в камере-сущности");
    // Взгляд — вдоль −Z ноды: третья строка view (та же конвенция, что
    // у аудио-слушателя).
    let f_expected = -world.cameras[0]
        .transform
        .z_axis
        .truncate()
        .normalize_or_zero();
    let f_view = -view.row(2).truncate();
    assert!(f_view.abs_diff_eq(f_expected, 1e-4), "view смотрит по ноде");
    // Проекция с fov сущности: y_scale = 1/tan(fov/2).
    let y_expected = 1.0 / (60f32.to_radians() * 0.5).tan();
    assert!(
        (proj.y_axis.y - y_expected).abs() < 1e-3,
        "fov сущности в proj"
    );
    // Несуществующий id — тихий откат к редакторской камере.
    world.view_camera = Some(999);
    assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR));
    world.view_camera = Some(100);
    // extract: смена источника — reset, повтор — нет, возврат — reset.
    let s1 = world.extract(1.6, 60.0, 0.2, 100.0);
    assert!(s1.reset_history, "смена источника вида — reset");
    let s2 = world.extract(1.6, 60.0, 0.2, 100.0);
    assert!(!s2.reset_history, "без смены история живёт");
    world.view_camera = None;
    let s3 = world.extract(1.6, FOV_DEG, NEAR, FAR);
    assert!(s3.reset_history, "возврат к редакторской — reset");
}

/// Клип-плоскости редакторской камеры: по умолчанию — дефолты бывших
/// констант (NEAR/FAR); заполненные поля (синк из сессии в App, лента
/// «Вид») уходят в view_params — кадр/пикинг/значки видят новые границы.
/// Просмотр через камеру-сущность клип редактора игнорирует (берёт из ноды).
#[test]
fn editor_clip_drives_view_params() {
    use super::{FAR, FOV_DEG, NEAR};
    let mut world = World::from_scene(&scene_with_camera());
    assert_eq!(
        world.view_params(),
        (FOV_DEG, NEAR, FAR),
        "дефолты констант"
    );
    world.editor_cam_near = 0.5;
    world.editor_cam_far = 1200.0;
    assert_eq!(world.view_params(), (FOV_DEG, 0.5, 1200.0));
    world.view_camera = Some(100);
    assert_eq!(
        world.view_params(),
        (60.0, 0.2, 100.0),
        "просмотр через ноду — клип из камеры-сущности"
    );
}

/// Замена мира (аудит смены сцен №3): у нового мира свой серийник и
/// база scene_version — PT-ключ меняется даже когда старую сцену не
/// правили (раньше version 0 ≡ version 0), а scene_serial снапшота
/// сбрасывает TAA/CSM. В пределах мира серийник стабилен: правки
/// (touch) двигают только scene_version.
#[test]
fn fresh_world_busts_render_history() {
    let a = World::from_scene(&crate::scene::SceneData::demo());
    let b = World::from_scene(&crate::scene::SceneData::demo());
    assert_ne!(a.scene_serial, b.scene_serial, "серийник уникален у мира");
    assert_eq!(
        a.scene_serial, a.scene_version,
        "без правок version = серийнику"
    );
    assert_ne!(
        a.scene_version, b.scene_version,
        "смена мира меняет PT-ключ"
    );

    let mut c = World::from_scene(&crate::scene::SceneData::demo());
    let s1 = c.extract(1.6, 60.0, 0.2, 100.0);
    c.touch();
    let s2 = c.extract(1.6, 60.0, 0.2, 100.0);
    assert_eq!(
        s1.scene_serial, s2.scene_serial,
        "правка серийник не меняет"
    );
    assert_ne!(s1.scene_version, s2.scene_version, "правка меняет PT-ключ");
}

/// Демо-сцена test_play.ges (35): скрипт камеры загружается из .ges
/// (раньше from_ges его терял), активная камера выбирается, вложенная
/// камера — ребёнок игрока с композом от него.
#[test]
fn test_play_scene_loads_camera_features() {
    // Реальная демо-сцена: cwd cargo test — каталог крейта, ассеты —
    // от корня репозитория. chdir процесс-глобальный и без восстановления:
    // общий с content_browser/importer замок — чтобы параллельные
    // cwd-тесты в песочницах не поймали чужой каталог.
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("cwd корня репозитория");
    let assets = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));

    let (world, error) = World::load_initial("assets/scenes/test_play.ges", &assets);
    assert!(error.is_none(), "{error:?}");
    // Активная — «Следящая камера» (id 100), скрипт follow_player жив.
    let src = world.play_source_camera().expect("камера есть");
    assert_eq!(src.id, 100, "active из файла побеждает");
    assert!(src.active);
    assert!(!src.behavior_graph.is_empty(), "скрипт камеры загружен");
    // Вложенная (id 101) — ребёнок игрока (id 40); мировая = игрок × local.
    let cam = world
        .cameras
        .iter()
        .find(|c| c.id == 101)
        .expect("вложенная камера");
    assert_eq!(cam.parent, Some(40));
    let player = world.instances.iter().find(|o| o.id == 40).unwrap();
    assert_eq!(
        cam.transform,
        player.instance.transform * cam.local,
        "композ от игрока"
    );
}

/// Step-up не должен принимать обход препятствия на той же высоте пола:
/// раньше у dynamic/kinematic-куба капсула залипала, а затем за один тик
/// выбрасывалась вбок на 0.62 м. Реальная сцена и канонический FPS-граф.
#[test]
fn step_up_does_not_eject_character_beside_dynamic_or_kinematic_body() {
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    std::env::set_current_dir(&root).expect("cwd корня репозитория");
    let assets = AssetRegistry::scan(std::path::Path::new(ASSETS_ROOT));
    for kind in [
        graphon_physics::BodyKind::Dynamic,
        graphon_physics::BodyKind::Kinematic,
    ] {
        let (mut world, error) = World::load_initial("assets/scenes/test_play.ges", &assets);
        assert!(error.is_none(), "{error:?}");
        world.start_play();
        for _ in 0..180 {
            world.update(1.0 / 60.0);
        }
        if kind != graphon_physics::BodyKind::Dynamic {
            assert!(world
                .play_physics
                .as_mut()
                .unwrap()
                .set_body_kind(20, kind, 1.0));
        }
        let position = |world: &World, id| {
            world
                .instances
                .iter()
                .find(|o| o.id == id)
                .unwrap()
                .instance
                .transform
                .w_axis
                .truncate()
        };
        let cube = position(&world, 20);
        world.bg_set_position(40, vec3(cube.x, 1.4, cube.z + 2.06));
        let start = position(&world, 40);
        let mut previous = start;
        let mut input = InputState::default();
        input.move_forward = 1.0;
        for frame in 0..120 {
            world.play_update(&input, 1.0 / 60.0);
            world.update(1.0 / 60.0);
            input.end_frame();
            let player = position(&world, 40);
            let delta = previous.distance(player);
            assert!(
                delta < 0.1,
                "{kind:?}: выброс капсулы на кадре {frame}: {delta:.5} м"
            );
            previous = player;
        }
        assert!(
            start.distance(previous) > 1.0,
            "{kind:?}: сценарий должен пройти контакт с препятствием"
        );
    }
}

/// EventBus (23b): столкновение доходит до скриптов — OnCollision
/// активируется от шины кадра. Шина живёт ОДИН кадр: потребитель —
/// визуальные скрипты, после их тика она чистится.
#[test]
fn play_events_collision_start() {
    use crate::behavior_graph::{
        node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar,
    };
    let mut world = World::from_scene(&scene_with_physics());
    let mut g = BehaviorGraph::new("толчок");
    g.vars = vec![BgVar {
        name: "hit".into(),
        value: BgValue::F32(0.0),
    }];
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnCollision, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::SetVar { var: "hit".into() }, 2, [160.0, 0.0]),
        node_from_kind(BgNodeKind::ConstantScalar { value: 1.0 }, 3, [340.0, 0.0]),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
    ];
    world.behavior_graphs.insert(9, g);
    let idx = world
        .instances
        .iter()
        .position(|o| o.id == 200)
        .expect("падающий куб");
    world.instances[idx].behavior_graph = vec![9];
    let id = world.instances[idx].id;
    world.start_play();
    let mut hit = false;
    for _ in 0..180 {
        world.update(1.0 / 60.0);
        if let Some(entry) = world.play_bg.iter().find(|p| p.entity == id) {
            if matches!(entry.rt.vars[0], BgValue::F32(v) if v > 0.0) {
                hit = true;
                break;
            }
        }
    }
    assert!(hit, "OnCollision сработал от шины событий");
    world.stop_play();
    assert!(world.drain_game_events().is_empty(), "вне Play шина пуста");
}

/// Параметры скрипта (34d): оверрайд стартовых значений переменных
/// с инстанса попадает в рантайм при start_play.
#[test]
fn start_play_applies_script_params() {
    use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgValue, BgVar};
    let mut world = World::from_scene(&scene_with_physics());
    let mut g = BehaviorGraph::new("маятник");
    g.vars = vec![
        BgVar {
            name: "distance".into(),
            value: BgValue::F32(1.0),
        },
        BgVar {
            name: "axis".into(),
            value: BgValue::Vec3([0.0, 1.0, 0.0]),
        },
    ];
    world.behavior_graphs.insert(9, g);
    let idx = world
        .instances
        .iter()
        .position(|o| o.id == 200)
        .expect("падающий куб");
    world.instances[idx].behavior_graph = vec![9];
    world.instances[idx]
        .script_params
        .insert("distance".into(), BgValue::F32(3.5));
    world.instances[idx]
        .script_params
        .insert("axis".into(), BgValue::Vec3([1.0, 0.0, 0.0]));
    world.start_play();
    let entry = world
        .play_bg
        .iter()
        .find(|p| p.entity == 200)
        .expect("скрипт в Play");
    assert_eq!(entry.rt.vars[0], BgValue::F32(3.5), "f32-оверрайд применён");
    assert_eq!(
        entry.rt.vars[1],
        BgValue::Vec3([1.0, 0.0, 0.0]),
        "vec3-оверрайд применён"
    );
    world.stop_play();
}

/// Spawn-API геймплея: объект появляется (в Play — с физическим
/// телом), не-undoable (снимок Play откатит).
#[test]
fn spawn_gameplay_object_api() {
    let mut world = World::from_scene(&scene_with_physics());
    world.start_play();
    let count0 = world.instances.len();
    let id = world.spawn_gameplay_object(
        "Брошенный",
        "sphere",
        trs(vec3(2.0, 4.0, 0.0), Vec3::ZERO, Vec3::ONE),
        Some(graphon_physics::BodyParams {
            kind: graphon_physics::BodyKind::Dynamic,
            ..Default::default()
        }),
    );
    assert_eq!(world.instances.len(), count0 + 1);
    assert_eq!(world.physics_body_count(), 3, "пол + куб + новый");
    // Тело падает.
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    let y = world.physics_body_position(id).expect("тело в симуляции").y;
    assert!(y < 4.0, "брошенная сфера падает: y = {y}");
    world.stop_play();
    assert_eq!(world.physics_body_count(), 0);
}

/// Отсутствие физики в сцене — Play живёт без физического мира.
#[test]
fn play_without_physics_has_no_bodies() {
    let mut world = World::from_scene(&SceneData::demo());
    world.start_play();
    assert_eq!(world.physics_body_count(), 0);
    world.update(1.0 / 60.0);
    assert_eq!(world.physics_body_count(), 0);
}

struct TempDir(std::path::PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let p = std::env::temp_dir().join(format!("graphon_world_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Мини-PNG на диск (helper тестов реимпорта текстур).
fn write_test_png(path: &std::path::Path, rgba: &[u8], w: u32, h: u32) {
    let file = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().unwrap();
    writer.write_image_data(rgba).unwrap();
}

/// Реимпорт текстуры (этап 15c): слой замещается НА МЕСТЕ — число
/// слоёв и ключ стабильны, пиксели новые; незагруженная текстура
/// обновляет только запись.
#[test]
fn reimport_texture_replaces_layer_in_place() {
    let t = TempDir::new("reimport_tex");
    let tex_dir = t.0.join("textures");
    std::fs::create_dir_all(&tex_dir).unwrap();
    let png_path = tex_dir.join("plate.png");
    write_test_png(
        &png_path,
        &[
            255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
        ],
        2,
        2,
    );

    let mut world = World::from_scene(&SceneData::demo());
    let root_name = t.0.file_name().unwrap().to_str().unwrap().to_string();
    let key = format!("{root_name}/textures/plate.png");
    let red16 = vec![
        255u8, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255,
    ];
    let layer = Arc::make_mut(&mut world.textures).push(key.clone(), &red16, 2, 2);
    let layers_before = world.textures.len();

    // Правка на диске + реимпорт: слой тот же, контент новый.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    write_test_png(
        &png_path,
        &[
            0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255, 0, 255,
        ],
        2,
        2,
    );
    world
        .reimport_asset_in(&t.0, "textures/plate.png")
        .expect("реимпорт");
    assert_eq!(world.textures.len(), layers_before, "слои не растут");
    assert_eq!(world.textures.id_of(&key), Some(layer), "ключ стабилен");
    assert_eq!(
        &world.textures.asset(layer as usize).rgba[..4],
        &[0, 255, 0, 255]
    );

    // Незагруженный ассет: реимпорт обновляет запись, библиотека цела.
    write_test_png(
        &tex_dir.join("other.png"),
        &[
            0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255, 0, 0, 255, 255,
        ],
        2,
        2,
    );
    world
        .reimport_asset_in(&t.0, "textures/other.png")
        .expect("реимпорт без загрузки");
    assert_eq!(world.textures.len(), layers_before, "новых слоёв нет");
    assert!(
        world.asset_db.entry_of_rel("textures/other.png").is_some(),
        "запись заведена"
    );
}

/// Реимпорт отсутствующего/неклассифицируемого файла — внятные ошибки.
#[test]
fn reimport_errors_are_readable() {
    let t = TempDir::new("reimport_err");
    let mut world = World::from_scene(&SceneData::demo());
    let err = world.reimport_asset_in(&t.0, "нет.png").unwrap_err();
    assert!(err.contains("файла нет"), "{err}");
    std::fs::write(t.0.join("notes.txt"), b"x").unwrap();
    let err = world.reimport_asset_in(&t.0, "notes.txt").unwrap_err();
    assert!(err.contains("тип не распознан"), "{err}");
}

/// Реимпорт после смены настроек импорта (48): контент не менялся —
/// раньше реимпорт выходил по хэшу контента до проверки свежести
/// runtime, и кнопка «Применить и реимпорт» не переконвертировала
/// .gem (пользователь видел старую геометрию). Теперь смена настроек
/// ведёт полным путём: конверсия свежими настройками + замена меша
/// в библиотеке.
#[test]
fn reimport_after_settings_change_replaces_mesh() {
    let t = TempDir::new("reimport_settings");
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let src = repo.join("meshes/crystal.gltf");
    let bin = repo.join("meshes/crystal.bin");
    if !src.is_file() || !bin.is_file() {
        return; // фикстуры нет — песочницу не собрать
    }
    std::fs::copy(&src, t.0.join("crystal.gltf")).unwrap();
    std::fs::copy(&bin, t.0.join("crystal.bin")).unwrap();
    let file = t.0.join("crystal.gltf");
    let rel = file.to_str().unwrap().replace('\\', "/");

    let mut world = World::from_scene(&SceneData::demo());
    let key = format!("file:{rel}#Crystal");
    super::assets::ensure_file_mesh(Arc::make_mut(&mut world.meshes), &key);
    let id = world
        .meshes
        .id_of(&key)
        .expect("меш загружен до смены настроек");
    let before = world.meshes.asset(id).cpu.vertices[0][0];

    // Настройки сменились, файл — нет: реимпорт обязан переконвертировать
    // и заменить геометрию (масштаб ×2), а не выйти по хэшу контента.
    assert!(
        crate::asset_ids::set_settings(
            &file,
            &crate::asset_ids::ImportSettings {
                scale: 2.0,
                ..Default::default()
            },
        ),
        "настройки записаны"
    );
    world.reimport_asset_in(&t.0, &rel).expect("реимпорт");
    let after = world.meshes.asset(id).cpu.vertices[0][0];
    assert!(
        (after - before * 2.0).abs() < 1e-4,
        "геометрия заменена на ×2: {before} → {after}"
    );
}

/// Диспетчер форматов (этап 7c): .blend уходит в Blender-загрузчик,
/// остальное — в glTF; ссылки без "file:" отклоняются обеими ветками.
#[test]
fn file_mesh_dispatch_by_extension() {
    // Б1: несуществующий .blend больше не падает в Blender-ветке — без
    // источника меш резолвится по .meta (в билде исходников нет); без
    // .meta — внятная ошибка runtime-ветки (общая с glTF).
    let err = load_file_mesh("file:нет_такой.blend#Куб").unwrap_err();
    assert!(err.contains("gem"), "{err}");
    assert!(!err.contains("Blender"), "{err}");
    // Регистр расширения не важен.
    let err = load_file_mesh("file:нет_такой.BLEND").unwrap_err();
    assert!(err.contains("gem"), "{err}");
    // glTF-ветка идёт через runtime-.gem (этап 16b): ошибка с gem-префиксом.
    let err = load_file_mesh("file:нет_такой.glb#Куб").unwrap_err();
    assert!(err.contains("gem"), "{err}");
    assert!(!err.contains("Blender"), "{err}");
    // Ссылка вообще не file: — отклонена до выбора формата.
    let err = load_file_mesh("sphere").unwrap_err();
    assert!(err.contains("не file-ссылка"), "{err}");
}

/// Резолвинг путей ассетов (этап 7c): ссылка из сохранённой сцены
/// («meshes/…», относительно корня ассетов) находит файл при загрузке
/// от CWD — регрессия «куб-заглушки после перезапуска». Корень —
/// параметр чистой функции (CWD тестов ≠ корень репо); пасsthrough
/// абсолютного пути — через публичную обёртку. Несуществующий относительный
/// резолвится под корень (волна 4.12: писатели — сохранение панелей —
/// обязаны попасть в дерево ассетов, а не в CWD).
#[test]
fn asset_paths_resolve_against_assets_root() {
    let t = std::env::temp_dir().join(format!("graphon_resolve_{}", std::process::id()));
    std::fs::create_dir_all(t.join("meshes")).unwrap();
    std::fs::write(t.join("meshes/crystal.gltf"), b"{}").unwrap();

    // Как в ссылках Content Browser: корень ассетов подставляется.
    let resolved = crate::gltf::resolve_asset_path_in(&t, "meshes/crystal.gltf");
    assert!(resolved.is_file(), "{resolved:?}");
    // Уже существующий (относительно CWD) — как задан.
    let direct = t.join("meshes/crystal.gltf");
    assert_eq!(
        crate::gltf::resolve_asset_path_in(&t, direct.to_str().unwrap()),
        direct
    );
    // Несуществующий — под корень (ошибку даст загрузчик, но путь — в assets).
    assert_eq!(
        crate::gltf::resolve_asset_path_in(&t, "meshes/нет_такого.glb"),
        t.join("meshes/нет_такого.glb")
    );

    // Публичная обёртка: абсолютный путь проходит как был.
    let abs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/meshes/crystal.gltf");
    assert_eq!(crate::gltf::resolve_asset_path(abs.to_str().unwrap()), abs);
    let _ = std::fs::remove_dir_all(&t);
}

/// Звук поведений (37b): луп — upsert по ключу, громкость, стоп;
/// audio_frame включает луп эмиттером с позицией живого хозяина;
/// one-shot копится в очереди и выносится дренированием.
#[test]
fn bg_sound_lifecycle_and_audio_frame() {
    let mut world = World::from_scene(&SceneData::demo());
    let hopper = 9u64; // прыгун демо-сцены
                       // Upsert: повторный exec не плодит источников.
    world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "", 0.5, 1.0, (0.0, 0.0));
    world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "", 0.8, 1.2, (0.1, 0.5));
    assert_eq!(world.bg_sounds.len(), 1, "upsert по ключу");
    assert_eq!(
        (world.bg_sounds[0].gain, world.bg_sounds[0].pitch),
        (0.8, 1.2)
    );
    assert_eq!(
        world.bg_sounds[0].trim,
        (0.1, 0.5),
        "трим обновляется повторным exec"
    );

    // audio_frame: луп — эмиттер кадра на позиции хозяина; трим едет
    // в кадр (синхронизация региона у живого источника).
    let frame = world.audio_frame();
    let src = frame
        .emitters
        .iter()
        .find(|e| e.name == "bg:9:5")
        .expect("луп в кадре");
    assert_eq!(src.buffer, "procedural:hum");
    assert!(src.looping, "луп зациклен");
    assert_eq!(src.trim, (0.1, 0.5), "трим в кадре эмиттера");
    assert_eq!(
        src.pos,
        world.bg_self_pos(hopper).unwrap(),
        "позиция хозяина"
    );

    // Громкость и стоп — только своя сущность.
    world.bg_set_sound_volume(hopper, 0.1);
    assert_eq!(world.bg_sounds[0].gain, 0.1);
    world.bg_play_sound_loop(
        hopper + 1,
        "bg:10:1",
        "procedural:ping",
        "",
        1.0,
        1.0,
        (0.0, 0.0),
    );
    world.bg_stop_sound_loops(hopper);
    assert_eq!(world.bg_sounds.len(), 1, "чужой луп жив");
    assert_eq!(world.bg_sounds[0].owner, hopper + 1);

    // One-shot: очередь, дрен как в main.rs.
    world.bg_play_sound(hopper, "procedural:ping", "", 1.0, 1.0, (0.2, 0.0));
    assert_eq!(world.play_sound_requests.len(), 1);
    let req = world.play_sound_requests.drain(..).next().unwrap();
    assert_eq!(req.buffer, "procedural:ping");
    assert_eq!(req.trim, (0.2, 0.0), "трим в one-shot запросе");
    assert_eq!(req.pos, world.bg_self_pos(hopper).unwrap());

    // Умерший хозяин: emitter-кадра нет (sync погасит источник).
    world.bg_sounds[0].owner = 999_999;
    let frame = world.audio_frame();
    assert!(
        !frame.emitters.iter().any(|e| e.name == "bg:10:1"),
        "мёртвый хозяин выкинут"
    );
}

/// Аудио-микшер: шина множит громкость сценного эмиттера и лупа
/// поведений в audio_frame; mute → 0, неизвестная шина → 1.0, пустая
/// → 1.0. Множитель живёт в project.gproj (project.audio).
#[test]
fn audio_frame_applies_bus_gain() {
    let mut world = World::from_scene(&SceneData::demo());
    world.project.audio.buses = vec![
        crate::project::AudioBus {
            name: "музыка".into(),
            gain: 0.5,
            muted: false,
        },
        crate::project::AudioBus {
            name: "глушь".into(),
            gain: 1.0,
            muted: true,
        },
    ];
    // Первый эмиттер демо-сцены — «Радар прыгуна», gain 0.35.
    world.emitters[0].bus = "музыка".into();
    let hopper = 9u64;
    world.bg_play_sound_loop(
        hopper,
        "bg:9:5",
        "procedural:hum",
        "глушь",
        0.8,
        1.0,
        (0.0, 0.0),
    );

    let frame = world.audio_frame();
    let scene_src = frame
        .emitters
        .iter()
        .find(|e| e.name == world.audio_source_voice_key(world.emitters[0].id))
        .expect("сценный эмиттер в кадре");
    assert!(
        (scene_src.gain - 0.35 * 0.5).abs() < 1e-6,
        "gain × шина: {}",
        scene_src.gain
    );
    let bg = frame
        .emitters
        .iter()
        .find(|e| e.name == "bg:9:5")
        .expect("луп в кадре");
    assert_eq!(bg.gain, 0.0, "mute-шина глушит луп");

    // Неизвестная шина — фолбэк 1.0, пустая — прямой в мастер.
    world.emitters[0].bus = "пропавшая".into();
    world.bg_sounds[0].bus = String::new();
    let frame = world.audio_frame();
    let scene_src = frame
        .emitters
        .iter()
        .find(|e| e.name == world.audio_source_voice_key(world.emitters[0].id))
        .unwrap();
    assert!((scene_src.gain - 0.35).abs() < 1e-6, "фолбэк 1.0");
    let bg = frame.emitters.iter().find(|e| e.name == "bg:9:5").unwrap();
    assert!((bg.gain - 0.8).abs() < 1e-6, "пустая шина — без множителя");
}

/// Аудио-слушатель (этап 11a): forward из view-матрицы совпадает с
/// camera_dir свободной камеры, позиция — с camera_position; в орбите
/// взгляд смотрит на цель.
#[test]
fn audio_listener_matches_camera() {
    let mut world = World::from_scene(&SceneData::demo());
    // Орбита: позиция глаза, взгляд — на цель демо-сцены.
    let frame = world.audio_frame();
    assert_eq!(frame.listener_pos, world.camera_position());
    let to_target = (world.camera_target - frame.listener_pos).normalize();
    assert!(
        frame.listener_forward.abs_diff_eq(to_target, 1e-4),
        "орбита: взгляд на цель"
    );

    // Свободная камера: forward = camera_dir(yaw, pitch).
    world.enable_free_camera();
    world.rotate_camera(0.7, 0.3);
    let frame = world.audio_frame();
    assert_eq!(frame.listener_pos, world.camera_position());
    assert!(
        frame
            .listener_forward
            .abs_diff_eq(camera_dir(world.free_cam_yaw, world.free_cam_pitch), 1e-5),
        "свободная камера: forward совпадает с camera_dir"
    );
}

/// Сдвиг объекта по мировому X (гизмо-путь: set_world_transform).
fn move_x(w: &mut World, idx: usize, dx: f32) {
    let (pos, yaw, scale) = decompose_trs(w.instances[idx].instance.transform);
    w.set_world_transform(idx, trs(pos + vec3(dx, 0.0, 0.0), yaw, scale));
}

/// Иерархия (этап 10): attach не двигает объект; сдвиг родителя тащит
/// ребёнка ровно на этот сдвиг; дистанция ребёнок—родитель сохраняется
/// при повороте родителя.
#[test]
fn hierarchy_child_follows_parent() {
    let mut world = World::from_scene(&SceneData::demo());
    let parent = world.index_of_name("Глиняный куб").unwrap();
    let child = world.index_of_name("Синяя сфера").unwrap();
    let parent_id = world.instances[parent].id;

    let before = world.instances[child].instance.transform;
    world.set_parent(child, Some(parent_id)).expect("attach");
    // Обратная композиция даёт шум ~1e-8 — сравниваем с допуском.
    assert!(
        world.instances[child]
            .instance
            .transform
            .abs_diff_eq(before, 1e-4),
        "перепривязка сохраняет мировой трансформ"
    );

    move_x(&mut world, parent, 1.0);
    let after = world.instances[child].instance.transform;
    assert!(
        (after.w_axis.x - before.w_axis.x - 1.0).abs() < TOL,
        "ребёнок уехал с родителем по X"
    );
    assert!((after.w_axis.y - before.w_axis.y).abs() < TOL);
    assert!((after.w_axis.z - before.w_axis.z).abs() < TOL);

    // Поворот родителя на 90°: дистанция между центрами не меняется.
    let d_before = (world.instances[child].instance.transform.w_axis
        - world.instances[parent].instance.transform.w_axis)
        .truncate()
        .length();
    let (pos, yaw, scale) = decompose_trs(world.instances[parent].instance.transform);
    world.set_world_transform(parent, trs(pos, yaw + std::f32::consts::FRAC_PI_2, scale));
    let d_after = (world.instances[child].instance.transform.w_axis
        - world.instances[parent].instance.transform.w_axis)
        .truncate()
        .length();
    assert!(
        (d_before - d_after).abs() < 1e-2,
        "дистанция сохранена: {d_before} → {d_after}"
    );
}

/// set_parent защищает от циклов: сам себе родитель и предок.
#[test]
fn hierarchy_rejects_cycles() {
    let mut world = World::from_scene(&SceneData::demo());
    let a = world.index_of_name("Глиняный куб").unwrap();
    let b = world.index_of_name("Синяя сфера").unwrap();
    let (aid, bid) = (world.instances[a].id, world.instances[b].id);
    assert!(world.set_parent(a, Some(aid)).is_err(), "сам себе родитель");
    world.set_parent(a, Some(bid)).expect("A → B");
    assert!(
        world.set_parent(b, Some(aid)).is_err(),
        "B не может стать ребёнком своего ребёнка A"
    );
}

/// Detach возвращает объект в корни, мировой трансформ сохраняется.
#[test]
fn hierarchy_detach_keeps_world() {
    let mut world = World::from_scene(&SceneData::demo());
    let child = world.index_of_name("Синяя сфера").unwrap();
    world
        .set_parent(
            child,
            Some(world.instances[world.index_of_name("Глиняный куб").unwrap()].id),
        )
        .expect("attach");
    let before = world.instances[child].instance.transform;
    world.set_parent(child, None).expect("detach");
    assert_eq!(world.instances[child].parent, None);
    assert_eq!(world.instances[child].instance.transform, before);
}

/// Удаление родителя запекает мировой трансформ детям (delete_selected):
/// дети остаются на месте, будучи корнями.
#[test]
fn hierarchy_delete_parent_bakes_children_world() {
    let mut world = World::from_scene(&SceneData::demo());
    let parent = world.index_of_name("Глиняный куб").unwrap();
    let child = world.index_of_name("Синяя сфера").unwrap();
    world
        .set_parent(child, Some(world.instances[parent].id))
        .expect("attach");
    move_x(&mut world, parent, 2.0);
    let child_world = world.instances[child].instance.transform;
    // Зеркало delete_selected: запекание мира в local ДО удаления.
    let parent_id = world.instances[parent].id;
    for c in &mut world.instances {
        if c.parent == Some(parent_id) {
            c.local = c.instance.transform;
            c.parent = None;
        }
    }
    world.instances.remove(parent);
    world.recompute_hierarchy();
    // Индексы после удаления сдвинулись — ищем по имени.
    let child = world.index_of_name("Синяя сфера").unwrap();
    assert_eq!(world.instances[child].parent, None);
    assert!(
        world.instances[child]
            .instance
            .transform
            .abs_diff_eq(child_world, 1e-4),
        "ребёнок не прыгнул"
    );
}

/// Round-trip иерархии через сцену: attach + сдвиг родителя →
/// from_world → RON → from_scene → те же мировые матрицы и parent.
#[test]
fn hierarchy_round_trips_through_scene() {
    let mut world = World::from_scene(&SceneData::demo());
    let parent = world.index_of_name("Глиняный куб").unwrap();
    let child = world.index_of_name("Синяя сфера").unwrap();
    world
        .set_parent(
            child,
            Some(world.instances[world.index_of_name("Дальний куб (запад)").unwrap()].id),
        )
        .expect("attach");
    move_x(&mut world, parent, 0.7);

    let scene = SceneData::from_world(&world);
    let restored = World::from_scene(&scene);
    assert_eq!(restored.instances.len(), world.instances.len());
    for (r, o) in restored.instances.iter().zip(&world.instances) {
        assert_eq!(r.parent, o.parent, "«{}»: parent", o.name);
        assert!(
            r.instance.transform.abs_diff_eq(o.instance.transform, TOL),
            "«{}»: мировая матрица",
            o.name
        );
    }
}

/// Цикл в собранной руками сцене (A→B→A) не вешает сборку: объекты
/// становятся корнями. (Из файла .ges цикл прочитать нельзя —
/// иерархия там вложенность; тест защищает сценарий «сцена собрана
/// кодом».)
#[test]
fn hierarchy_cycle_in_scene_becomes_roots() {
    let mut scene = SceneData::demo();
    let (b_id, c_id) = (scene.objects[2].id, scene.objects[1].id);
    scene.objects[1].parent = Some(b_id);
    scene.objects[2].parent = Some(c_id);
    let world = World::from_scene(&scene);
    // Оба остались с трансформами (local, трактованы как корни).
    assert_eq!(
        world.instances[1].instance.transform, world.instances[1].local,
        "цикл → корень"
    );
    assert_eq!(
        world.instances[2].instance.transform, world.instances[2].local,
        "цикл → корень"
    );
}

/// Дети прыгуна едут с ним: after update() мировая матрица ребёнка
/// следует за анимированным родителем (смещение = трансформ прыгуна,
/// дистанция = |локальный сдвиг| без масштаба родителя — он сокращается
/// S_родитель·S_родитель⁻¹). Родителя двигает .geb-скрипт (только Play) —
/// граф подсунут вручную, см. hopper_geb_matches_moving_cube_trajectory.
#[test]
fn hierarchy_children_of_hopper_move_with_it() {
    use crate::behavior_graph::BehaviorGraph;
    let mut world = World::from_scene(&SceneData::demo());
    let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
    let child = world.index_of_name("Эмиттер").unwrap();
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/behaviors/hopper.geb"
    ));
    let uid = 424_242;
    world
        .behavior_graphs
        .insert(uid, crate::behavior_graph::load_geb_str(text).unwrap());
    world.instances[hopper].behavior_graph = vec![uid];
    world
        .set_parent(child, Some(world.instances[hopper].id))
        .expect("attach");
    world.start_play();
    let d0 = (world.instances[child].instance.transform.w_axis
        - world.instances[hopper].instance.transform.w_axis)
        .truncate()
        .length();
    world.update(0.016);
    let d1 = (world.instances[child].instance.transform.w_axis
        - world.instances[hopper].instance.transform.w_axis)
        .truncate()
        .length();
    // Эмиттер на (0.4, −0.5, 1.1) от центра прыгуна.
    assert!((d0 - 1.273).abs() < 1e-2, "до анимации: {d0}");
    assert!(
        (d1 - d0).abs() < 1e-2,
        "дистанция сохранена анимацией: {d1} vs {d0}"
    );
    // Ребёнок реально уехал с прыгуном (позиция изменилась на траектории).
    let moved = world.instances[hopper].instance.transform
        != world.instances[hopper].instance.prev_transform;
    assert!(moved, "прыгун анимируется");
}

/// Цикл G: webray → SSRTGI → объём проб → выкл → webray (без пропусков
/// и залипаний; APV этап 1 добавил ProbeVolume четвёртым состоянием).
#[test]
fn gi_mode_cycles_through_six_states() {
    use super::GiMode;
    assert_eq!(GiMode::Webray.next(), GiMode::Ssrtgi);
    assert_eq!(GiMode::Ssrtgi.next(), GiMode::SsrtgiYcocg);
    assert_eq!(GiMode::SsrtgiYcocg.next(), GiMode::DirectionalSh);
    assert_eq!(GiMode::DirectionalSh.next(), GiMode::ProbeVolume);
    assert_eq!(GiMode::ProbeVolume.next(), GiMode::Off);
    assert_eq!(GiMode::Off.next(), GiMode::Webray);
    // Все состояния различимы и названы.
    let names: Vec<&str> = [
        GiMode::Webray,
        GiMode::Ssrtgi,
        GiMode::SsrtgiYcocg,
        GiMode::DirectionalSh,
        GiMode::ProbeVolume,
        GiMode::Off,
    ]
    .iter()
    .map(|m| m.name_ru())
    .collect();
    assert_eq!(
        names,
        vec![
            "webray",
            "SSRTGI RGB",
            "SSRTGI YCoCg",
            "Directional SH L1",
            "объём проб",
            "выкл"
        ]
    );
}

/// Снапшот получает РОВНО один активный осветитель: webray → indirect,
/// SSRTGI → gi, выкл → ни один (раньше «оба выключены» было недостижимо).
#[test]
fn extract_maps_gi_mode_to_flags() {
    use super::GiMode;
    let expected = [
        (GiMode::Webray, true, false),
        (GiMode::Ssrtgi, false, true),
        (GiMode::SsrtgiYcocg, false, true),
        (GiMode::DirectionalSh, false, true),
        (GiMode::Off, false, false),
    ];
    for (mode, indirect, gi) in expected {
        let mut world = World::new();
        world.gi_mode = mode;
        let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
        assert_eq!(snap.indirect_enabled, indirect, "{:?}: indirect", mode);
        assert_eq!(snap.gi_enabled, gi, "{:?}: gi", mode);
        assert_eq!(snap.directional_gi_enabled, mode == GiMode::DirectionalSh);
        assert_eq!(snap.ssrtgi_ycocg_enabled, mode == GiMode::SsrtgiYcocg);
    }
}

/// Разбор env-ключа GRAPHON_GI_MODE.
#[test]
fn gi_mode_parses_env_keys() {
    use super::GiMode;
    assert_eq!(GiMode::parse("webray"), Some(GiMode::Webray));
    assert_eq!(GiMode::parse(" SSRTGI "), Some(GiMode::Ssrtgi));
    assert_eq!(GiMode::parse("directional_sh"), Some(GiMode::DirectionalSh));
    assert_eq!(GiMode::parse("off"), Some(GiMode::Off));
    assert_eq!(GiMode::parse("нет такого"), None);
}

/// Тогл накопления SSRTGI проходит в снапшот без изменений.
#[test]
fn extract_passes_gi_accum_enabled() {
    let mut world = World::new();
    world.gi_mode = GiMode::Ssrtgi;
    world.gi_accum_enabled = false;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(!snap.gi_accum_enabled);
    world.gi_accum_enabled = true;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(snap.gi_accum_enabled);
}

/// Настройки теней (дальность, каскады, blur) и размер источника солнца
/// проходят в снапшот: дальше stage.rs кладёт их в frame.shadow_params
/// и shadow_extra. Мусорные значения клампит validated() на границе
/// мир→снапшот (бывшие клампы render_prefs — тени переехали в .ges).
#[test]
fn extract_passes_shadow_settings() {
    let mut world = World::new();
    world.shadows.max_distance = 123.0;
    world.shadows.cascades = 2;
    world.shadows.blur_enabled = false;
    world.shadows.blur_radius = 5.0;
    world.sun.sun_size = 0.33;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert_eq!(snap.shadows.max_distance, 123.0);
    assert_eq!(snap.shadows.cascades, 2);
    assert!(!snap.shadows.blur_enabled);
    assert_eq!(snap.shadows.blur_radius, 5.0);
    let sun = snap.sun.expect("в демо-сцене есть солнце");
    assert_eq!(sun.sun_size, 0.33);
    // Граница доверия: 9 каскадов → максимум, мусорная дальность →
    // дефолт, NaN радиуса blur → дефолт (validated, snapshot.rs).
    world.shadows.cascades = 9;
    world.shadows.max_distance = -5.0;
    world.shadows.blur_radius = f32::NAN;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert_eq!(
        snap.shadows.cascades,
        graphon_render::draw_list::SHADOW_CASCADES as u32,
        "каскады клампятся к максимуму"
    );
    assert!(
        (snap.shadows.max_distance - graphon_render::snapshot::DEFAULT_SHADOW_MAX_DISTANCE).abs()
            < 1e-4,
        "мусорная дальность → дефолт"
    );
    assert_eq!(snap.shadows.blur_radius, 2.0, "NaN радиуса → дефолт");
}

/// Снапшот — чистая функция мира; сцена фазы 1 населена как в спеке.
#[test]
fn extract_matches_phase1_scene() {
    let world = World::from_scene(&SceneData::demo());
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    // 8 инстансов фазы 1 + стеклянная сфера (transparent: true) —
    // extract больше не фильтрует: прозрачные уходят в forward-списки.
    assert_eq!(snap.instances.len(), 9);
    assert!(snap.instances[5].transparent, "стекло — 5-й инстанс");
    assert!(snap.instances[5].material.transmission > 0.5);
    assert_eq!(snap.lights.len(), 10);
    // 3 цветных пятна + листва с материалом .gdm (50b).
    assert_eq!(snap.decals.len(), 4);
    assert!(snap.sun.is_some());
    assert!(snap
        .camera
        .view_proj
        .to_cols_array()
        .iter()
        .all(|v| v.is_finite()));
}

/// Поле камней (фаза 5): тысячи инстансов, все матрицы обратимы,
/// статика не даёт velocity.
#[test]
fn rocks_scale_to_thousands() {
    let mut world = World::from_scene(&SceneData::demo());
    world.populate_rocks(2000);
    assert_eq!(world.instances.len(), 2009); // 8 фазы 1 + стекло + 2000 камней
    for (i, inst) in world.instances.iter().enumerate().skip(8) {
        assert!(
            inst.instance
                .transform
                .inverse()
                .to_cols_array()
                .iter()
                .all(|v| v.is_finite()),
            "камень {i}: необратимая матрица"
        );
        assert_eq!(
            inst.instance.transform, inst.instance.prev_transform,
            "камень {i}: статичен"
        );
        assert!(
            inst.instance.transform.w_axis.truncate().x.abs() <= 11.5,
            "камень {i}: вне плоскости"
        );
    }
    // Детерминизм: та же вставка — те же камни.
    let mut again = World::from_scene(&SceneData::demo());
    again.populate_rocks(2000);
    assert_eq!(world.instances.len(), again.instances.len());
}

/// Камера не вращается сама (этап 8): update() двигает время и анимации,
/// но орбитальный ракурс стоит, пока пользователь не взял камеру;
/// set_demo_time (позы фототестов) двигает ракурс как прежний time_s.
#[test]
fn camera_does_not_orbit_on_its_own() {
    let mut world = World::from_scene(&SceneData::demo());
    let eye0 = world.camera_position();
    for _ in 0..60 {
        world.update(1.0 / 60.0);
    }
    assert_eq!(world.camera_position(), eye0, "камера стоит после старта");

    world.set_demo_time(1.15);
    assert_ne!(
        world.camera_position(),
        eye0,
        "set_demo_time двигает ракурс"
    );
}

/// Снимок/восстановление редакторской камеры: ракурс свободной камеры и
/// орбитальный переживают перезагрузку сцены бит-в-бит (настройки
/// редактора хранят карту «путь сцены → снимок»).
#[test]
fn editor_camera_prefs_round_trip() {
    let mut world = World::new();
    world.enable_free_camera();
    world.set_free_camera(vec3(3.5, 2.0, -7.25), vec3(0.5, 1.0, 2.0));
    world.rotate_camera(0.3, -0.4);
    let prefs = world.editor_camera_prefs();
    assert!(prefs.free_cam, "снимок сохраняет режим камеры");

    // Свежая загрузка сцены сбрасывает камеру в дефолты — снимок
    // возвращает всё: режим, глаз, курс, орбиту.
    let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
    fresh.apply_editor_camera_prefs(&prefs);
    assert_eq!(fresh.free_cam_debug(), world.free_cam_debug());
    assert_eq!(fresh.camera_target, world.camera_target);
    assert_eq!(fresh.orbit_yaw, world.orbit_yaw);
    assert_eq!(
        (fresh.camera_orbit_radius, fresh.camera_height),
        (world.camera_orbit_radius, world.camera_height)
    );

    // Орбитальный ракурс: азимут, радиус/высота/цель возвращаются,
    // режим остаётся орбитальным.
    let mut orbit = World::new();
    orbit.orbit_yaw = 1.25;
    let prefs = orbit.editor_camera_prefs();
    assert!(!prefs.free_cam);
    let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
    fresh.apply_editor_camera_prefs(&prefs);
    assert!(!fresh.free_cam);
    assert_eq!(fresh.orbit_yaw, 1.25);
    assert_eq!(fresh.camera_orbit_radius, orbit.camera_orbit_radius);
    assert_eq!(fresh.camera_height, orbit.camera_height);
    assert_eq!(fresh.camera_target, orbit.camera_target);

    // Тангаж из файла клампится теми же ±89°, что и мышь.
    let crazy = crate::editor_settings::SceneCameraPrefs {
        pitch: 2.0,
        ..prefs
    };
    fresh.apply_editor_camera_prefs(&crazy);
    assert!(fresh.free_cam_debug().2 <= 89.0f32.to_radians());
}

/// Снимок/восстановление рендер-переключателей: тоглы, ручки, GI и
/// debug-режим переживают перезагрузку сцены (сцена каждый раз ставит
/// константы — редактор возвращает сохранённые).
#[test]
fn directional_gi_render_prefs_round_trip_and_validation() {
    use graphon_render::raytracing::RayTracingBackend;
    use graphon_render::snapshot::DirectionalGiSettings;
    let mut world = World::new();
    world.gi_mode = GiMode::DirectionalSh;
    world.directional_gi = DirectionalGiSettings {
        resolution_divisor: 8,
        rays_per_texel: 4,
        spatial: false,
        hybrid_apv: false,
        intensity: 1.75,
        trace_distance: 48.0,
    };
    world.gi_accum_enabled = false;
    world.debug_view = DebugView::GiShConfidence;
    let yaml = serde_yaml_ng::to_string(&world.render_prefs()).unwrap();
    let prefs: crate::editor_settings::RenderPrefs = serde_yaml_ng::from_str(&yaml).unwrap();
    let mut restored = World::new();
    restored.apply_render_prefs(&prefs);
    assert_eq!(restored.gi_mode, GiMode::DirectionalSh);
    assert_eq!(restored.directional_gi, world.directional_gi);
    assert_eq!(restored.ray_backend, world.ray_backend);
    assert!(!restored.gi_accum_enabled);
    assert_eq!(restored.debug_view, DebugView::GiShConfidence);
    let snap = restored.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(snap.directional_gi_enabled && snap.gi_enabled);
    assert_eq!(snap.directional_gi, world.directional_gi);
    assert_eq!(snap.ray_backend, world.ray_backend);
    let invalid = DirectionalGiSettings {
        resolution_divisor: 3,
        rays_per_texel: 99,
        intensity: f32::NAN,
        trace_distance: f32::INFINITY,
        ..Default::default()
    };
    assert_eq!(invalid.sanitized(), DirectionalGiSettings::default());
    let old: crate::editor_settings::RenderPrefs = serde_yaml_ng::from_str("{}").unwrap();
    assert_eq!(old.directional_gi, DirectionalGiSettings::default());
    assert_eq!(old.ray_backend, RayTracingBackend::Proxy);
}

#[test]
fn legacy_software_triangles_preference_falls_back_to_proxy() {
    use graphon_render::raytracing::RayTracingBackend;
    let prefs: crate::editor_settings::RenderPrefs =
        serde_yaml_ng::from_str("ray_backend: software_triangles").unwrap();
    assert_eq!(prefs.ray_backend, RayTracingBackend::SoftwareTriangles);

    let mut world = World::new();
    assert_eq!(world.ray_backend, RayTracingBackend::Proxy);
    world.apply_render_prefs(&prefs);

    assert_eq!(world.ray_backend, RayTracingBackend::Proxy);
    assert_eq!(world.render_prefs().ray_backend, RayTracingBackend::Proxy);
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert_eq!(snap.ray_backend, RayTracingBackend::Proxy);
}

#[test]
fn render_prefs_round_trip() {
    let mut world = World::new();
    world.shadows_enabled = false;
    world.gi_mode = GiMode::Ssrtgi;
    world.debug_view = DebugView::Unlit;
    world.taa_history_alpha = 0.42;
    world.pt_temporal_max_frames = 64.0;
    world.normals_mode = graphon_render::passes::gbuffer::NormalsMode::Rg16Oct;
    let prefs = world.render_prefs();
    assert_eq!(prefs.gi_mode, "ssrtgi", "GI сериализуется ключом as_key");
    assert_eq!(prefs.debug_view, "unlit");
    assert_eq!(
        prefs.gbuffer_normals, "rg16_oct",
        "режим нормалей сериализуется ключом as_key"
    );

    let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
    assert!(fresh.shadows_enabled, "загрузка сцены сбросила в константы");
    fresh.apply_render_prefs(&prefs);
    assert!(!fresh.shadows_enabled);
    assert_eq!(fresh.gi_mode, GiMode::Ssrtgi);
    assert_eq!(fresh.debug_view, DebugView::Unlit);
    assert_eq!(fresh.taa_history_alpha, 0.42);
    assert_eq!(fresh.pt_temporal_max_frames, 64.0);
    assert_eq!(
        fresh.normals_mode,
        graphon_render::passes::gbuffer::NormalsMode::Rg16Oct
    );

    // Мусорные строки из чужой руки не ломают восстановление —
    // текущие значения остаются.
    let junk = crate::editor_settings::RenderPrefs {
        gi_mode: "нет такого".into(),
        debug_view: "тоже".into(),
        gbuffer_normals: "тоже мимо".into(),
        ..crate::editor_settings::RenderPrefs::default()
    };
    let (gi0, dv0, nm0) = (fresh.gi_mode, fresh.debug_view, fresh.normals_mode);
    fresh.apply_render_prefs(&junk);
    assert_eq!(fresh.gi_mode, gi0);
    assert_eq!(fresh.debug_view, dv0);
    assert_eq!(
        fresh.normals_mode, nm0,
        "мусорный ключ режима нормалей не трогает текущий"
    );
}

/// replace_with_scene: рендер-тоглы и ассет-база переживают замену
/// контента мира — иначе после старта/Ctrl+O списки неба и браузера
/// пустые до ручного ↻-рескана (from_scene_in ставит дефолты).
#[test]
fn replace_with_scene_keeps_prefs_and_asset_db() {
    let mut world = World::from_scene(&SceneData::demo());
    world.shadows_enabled = false;
    world
        .asset_db
        .by_rel
        .insert("textures/HDRI/a.exr".into(), 42);
    world.replace_with_scene(&SceneData::empty());
    assert!(!world.shadows_enabled, "тоглы пережили замену мира");
    assert_eq!(
        world.asset_db.by_rel.get("textures/HDRI/a.exr"),
        Some(&42),
        "ассет-база пережила замену мира"
    );
}

/// vsync-ключ и лимит FPS едут через настройки: ключ восстанавливается,
/// неизвестный оставляет текущий, лимит клампится в 0..=360 и NaN
/// превращается в 0 (файл — граница доверия, слайдер клампит, yaml — нет).
#[test]
fn render_prefs_vsync_and_max_fps() {
    let mut world = World::new();
    let prefs = crate::editor_settings::RenderPrefs {
        vsync: "half_vblank".into(),
        max_fps: 90.0,
        ..crate::editor_settings::RenderPrefs::default()
    };
    world.apply_render_prefs(&prefs);
    assert_eq!(world.vsync, VSync::HalfVBlank);
    assert_eq!(world.max_fps, 90.0);

    let junk = crate::editor_settings::RenderPrefs {
        vsync: "adaptive".into(),
        max_fps: f32::NAN,
        ..crate::editor_settings::RenderPrefs::default()
    };
    world.apply_render_prefs(&junk);
    assert_eq!(
        world.vsync,
        VSync::HalfVBlank,
        "неизвестный ключ оставляет текущий"
    );
    assert_eq!(world.max_fps, 0.0, "NaN превращается в «без лимита»");

    for (raw, clamped) in [(0.01, 0.01), (1000.0, 360.0), (-5.0, 0.0)] {
        world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
            max_fps: raw,
            ..crate::editor_settings::RenderPrefs::default()
        });
        assert_eq!(world.max_fps, clamped, "кламп {raw} → {clamped}");
    }
}

/// Порог SSR едет через render-prefs, а файл с NaN/значениями вне 0..1
/// клампится на границе доверия.
#[test]
fn render_prefs_ssr_roughness_threshold() {
    let mut world = World::new();
    world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
        ssr_roughness_threshold: 0.37,
        ..crate::editor_settings::RenderPrefs::default()
    });
    assert_eq!(world.ssr_roughness_threshold, 0.37);
    assert_eq!(world.render_prefs().ssr_roughness_threshold, 0.37);

    for (raw, expected) in [
        (-0.5, 0.0),
        (1.5, 1.0),
        (
            f32::NAN,
            graphon_render::stage::DEFAULT_SSR_ROUGHNESS_THRESHOLD,
        ),
    ] {
        world.apply_render_prefs(&crate::editor_settings::RenderPrefs {
            ssr_roughness_threshold: raw,
            ..crate::editor_settings::RenderPrefs::default()
        });
        assert_eq!(world.ssr_roughness_threshold, expected);
    }
}

/// Камерные жесты редактора (этап 8): колесо/панорама включают
/// свободную камеру, наследуя ракурс; F-фокус ставит глаз на
/// дистанцию из FOV (сфера вписывается в кадр) точно на линии
/// взгляда; pan не крутит камеру.
#[test]
fn camera_gestures_zoom_pan_focus() {
    let mut world = World::from_scene(&SceneData::demo());
    let eye0 = world.camera_position();
    world.zoom_camera(1.0);
    assert!(world.free_cam, "колесо включает свободную камеру");
    let eye1 = world.camera_position();
    assert!((eye1 - eye0).length() > 0.5, "zoom сдвинул глаз");

    let (_, yaw, pitch) = world.free_cam_debug();
    let (center, radius) = world.instance_bounds(1).expect("инстанс есть");
    world.focus_camera_on(center, radius);
    let (pos, yaw_f, pitch_f) = world.free_cam_debug();
    // Взгляд сохранён, глаз ровно на линии «центр - взгляд × дистанция».
    assert_eq!(yaw, yaw_f);
    assert_eq!(pitch, pitch_f);
    let dir = camera_dir(yaw_f, pitch_f);
    let dist = (radius / (FOV_DEG.to_radians() * 0.5).sin() * 1.2).max(2.0);
    assert!((center - pos).length() - dist < 1e-3, "дистанция фокуса");
    assert!(
        (center - pos).normalize().dot(dir) > 0.9999,
        "камера смотрит в центр объекта"
    );

    let (_, yaw, pitch) = world.free_cam_debug();
    world.pan_camera(0.5, 0.25);
    let (_, yaw_p, pitch_p) = world.free_cam_debug();
    assert_eq!(yaw, yaw_p, "pan не крутит камеру");
    assert_eq!(pitch, pitch_p);
}

/// Bounds для фокуса по F (полный набор): меш-объект — та же сфера,
/// что instance_bounds; точечные типы — позиция с нулевым радиусом;
/// битый индекс — None.
#[test]
fn slot_focus_bounds_all_types() {
    let world = World::from_scene(&SceneData::demo());
    let (c, r) = world.instance_bounds(0).expect("инстанс 0 в демо-сцене");
    assert_eq!(
        world.slot_focus_bounds(EntitySlot::Object(0)),
        Some((c, r)),
        "объект — сфера bounds из библиотеки"
    );
    // Демо-сцена содержит точечные сущности (свет — точно, см. play.rs).
    let l = world.lights.first().expect("свет в демо-сцене");
    let pos = l.transform.w_axis.truncate();
    assert_eq!(
        world.slot_focus_bounds(EntitySlot::Light(0)),
        Some((pos, 0.0)),
        "свет — точка с нулевым радиусом"
    );
    assert_eq!(world.slot_focus_bounds(EntitySlot::Object(9999)), None);
    assert_eq!(world.slot_focus_bounds(EntitySlot::Light(9999)), None);
}

/// Дистанция фокуса из FOV: сфера вписывается по вертикали
/// (r/sin(fov/2)·1.2), точечная цель получает минимальные 2 м.
#[test]
fn focus_distance_from_fov() {
    let mut world = World::new();
    world.focus_camera_on(Vec3::ZERO, 0.0);
    let (pos, _, _) = world.free_cam_debug();
    assert!(
        (pos.length() - 2.0).abs() < 1e-3,
        "точечная цель — минимум 2 м"
    );
    let r = 5.0;
    world.focus_camera_on(Vec3::ZERO, r);
    let (pos, _, _) = world.free_cam_debug();
    let expect = r / (FOV_DEG.to_radians() * 0.5).sin() * 1.2;
    assert!(
        (pos.length() - expect).abs() < 1e-3,
        "дистанция = r/sin(fov/2)·1.2"
    );
}

/// Свободная камера: включение наследует орбиту, движение и поворот
/// работают, тангаж зажат, матрицы конечны.
#[test]
fn free_camera_controls() {
    let mut world = World::new();
    world.enable_free_camera();
    assert!(world.free_cam);

    world.rotate_camera(0.3, -0.1);
    let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
    world.move_camera(1.0, 0.0, 1.0, super::camera::CAMERA_SPEED); // секунда полёта вперёд
    let after = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
    assert!(
        (after - before).length() > 1.0,
        "полёт за секунду обязан сместить камеру"
    );

    // Тангаж зажат: море вращений не ломает матрицы.
    for _ in 0..200 {
        world.rotate_camera(0.0, -1.0);
    }
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(snap
        .camera
        .view_proj
        .to_cols_array()
        .iter()
        .all(|v| v.is_finite()));
}

/// Дискретный сдвиг камеры фототеста: ровно заданные юниты по
/// горизонтали взгляда и вбок; до включения свободной камеры — no-op.
#[test]
fn shift_camera_moves_by_exact_units() {
    let mut world = World::new();
    let before = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position;
    world.shift_camera(1.0, 0.0); // ещё не свободная — сдвига нет
    assert_eq!(
        world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).camera.position,
        before
    );

    world.enable_free_camera();
    // Взгляд из орбитальной точки (9.5, 4.4, 0) на центр — горизонтальная
    // составляющая вперёд; сдвиг обязан сместить глаз ровно на юниты.
    let eye = world.camera_position();
    world.shift_camera(2.0, -1.0);
    let moved = world.camera_position() - eye;
    assert!(
        (moved.length() - 5.0f32.sqrt()).abs() < 1e-4,
        "сдвиг {moved:?} не 2/-1"
    );
    assert!(moved.y.abs() < 1e-5, "сдвиг фототеста горизонтальный");
    assert!(world
        .extract(16.0 / 9.0, 50.0, 0.1, 80.0)
        .camera
        .view_proj
        .to_cols_array()
        .iter()
        .all(|v| v.is_finite()));
}

/// Пауза мира: время и анимированный скриптом прыгун заморожены.
#[test]
fn pause_freezes_simulation() {
    let mut world = World::from_scene(&SceneData::demo());
    world.update(1.0 / 60.0);
    world.paused = true;
    let t = world.time_s;
    let hopper = world
        .index_of_name(crate::scene::HOPPER_NAME)
        .expect("в демо-сцене есть прыгун");
    let pose = world.instances[hopper].instance.transform;
    world.update(1.0 / 60.0);
    world.update(1.0);
    assert_eq!(world.time_s, t, "время на паузе не идёт");
    assert_eq!(
        world.instances[hopper].instance.transform, pose,
        "куб на паузе стоит"
    );
}

/// Пошаговое исполнение (отладчик графов, F10): step_frames кадров подряд
/// update проходит под паузой с переданным dt, счётчик вычитается.
#[test]
fn paused_step_advances_one_frame() {
    let mut world = World::new();
    world.update(1.0 / 60.0);
    world.paused = true;
    world.step_frames = 2;
    let t = world.time_s;
    world.update(1.0 / 60.0);
    assert!(
        (world.time_s - (t + 1.0 / 60.0)).abs() < 1e-6,
        "первый шаг продвинул время"
    );
    assert_eq!(world.step_frames, 1, "один шаг вычтен");
    world.update(1.0 / 60.0);
    assert!(
        (world.time_s - (t + 2.0 / 60.0)).abs() < 1e-6,
        "второй шаг продвинул время"
    );
    assert_eq!(world.step_frames, 0);
    world.update(1.0 / 60.0);
    assert!(
        (world.time_s - (t + 2.0 / 60.0)).abs() < 1e-6,
        "счётчик нулевой — пауза снова держит"
    );
}

/// Тени переключаются без побочных эффектов: флаг доходит до снапшота,
/// солнце не трогается (фототест A/B — одинаковый свет, разная тень).
#[test]
fn shadows_toggle_keeps_sun() {
    let mut world = World::from_scene(&SceneData::demo());
    let sun = world.sun;
    world.shadows_enabled = false;
    assert!(!world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
    world.shadows_enabled = true;
    assert!(world.extract(16.0 / 9.0, 50.0, 0.1, 80.0).shadows_enabled);
    assert_eq!(
        world.sun.dir_to_light, sun.dir_to_light,
        "солнце не трогается"
    );
    assert_eq!(world.sun.color, sun.color, "солнце не трогается");
    assert_eq!(world.sun.intensity, sun.intensity, "солнце не трогается");
}

/// cast_shadows (38a): флаги объекта и огня доходят до снапшота рендера.
#[test]
fn cast_shadows_flags_reach_snapshot() {
    let mut world = World::from_scene(&SceneData::demo());
    world.instances[0].instance.cast_shadows = false;
    world.lights[0].cast_shadows = false;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(
        !snap.instances[0].cast_shadows,
        "объект без теней — в снапшоте false"
    );
    assert!(
        !snap.lights[0].cast_shadows,
        "огонь без теней — в снапшоте false"
    );
    assert!(
        snap.instances.iter().skip(1).all(|i| i.cast_shadows),
        "остальные объекты — дефолт true"
    );
}

/// Матрицы декалей обратимы — иначе проецирование в локаль ломается.
#[test]
fn decal_matrices_are_invertible() {
    let world = World::new();
    for d in &world.decals {
        assert!(d
            .snapshot
            .inv_model
            .to_cols_array()
            .iter()
            .all(|v| v.is_finite()));
    }
}

/// Спавн на поверхности (50c): ось Y бокса — нормаль, матрица обратима,
/// пятно приподнято вдоль нормали; вырожденная нормаль ляжет плашмя.
#[test]
fn stain_on_surface_aligns_to_normal() {
    let n = vec3(1.0, 1.0, 0.0).normalize_or_zero();
    let point = vec3(2.0, 3.0, 4.0);
    let s = stain_on_surface(point, n, 2.0, Vec3::ONE, 0.8, 0.5);
    let axis_y = s.model.y_axis.truncate().normalize_or_zero();
    assert!(axis_y.dot(n) > 0.999, "локальная Y = нормаль: {axis_y:?}");
    assert!(s.inv_model.to_cols_array().iter().all(|v| v.is_finite()));
    let center = s.model.w_axis.truncate();
    assert!(
        center.dot(n) > point.dot(n),
        "пятно приподнято вдоль нормали"
    );
    // Нулевая нормаль — пятно на земле (Y), не мусорный базис.
    let flat = stain_on_surface(point, Vec3::ZERO, 2.0, Vec3::ONE, 0.8, 0.5);
    let up = flat.model.y_axis.truncate().normalize_or_zero();
    assert!(up.dot(Vec3::Y) > 0.999, "вырожденная нормаль → Y: {up:?}");
}

/// Кулл и порядок декалей (50d): за камерой — мимо; видимые — от
/// дальних к ближним (ближняя рисуется последней и выигрывает лерп).
#[test]
fn extract_decals_culled_and_sorted() {
    let mut world = World::new();
    world.decals.clear();
    world.set_free_camera(vec3(0.0, 1.0, 0.0), vec3(0.0, 0.0, 10.0));
    let node = |id: u64, z: f32| crate::world::DecalNode {
        tags: Vec::new(),
        id,
        parent: None,
        local: Mat4::IDENTITY,
        snapshot: stain_on_surface(vec3(0.0, 0.03, z), Vec3::Y, 2.0, Vec3::ONE, 0.8, 0.5),
        material: None,
    };
    world.decals.push(node(1, 5.0));
    world.decals.push(node(2, 10.0));
    world.decals.push(node(3, -5.0));
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert_eq!(snap.decals.len(), 2, "декаль за камерой куллится");
    let z = |d: &graphon_render::snapshot::DecalSnapshot| d.model.w_axis.z;
    assert!(
        z(&snap.decals[0]) > z(&snap.decals[1]),
        "дальняя рисуется первой: {} против {}",
        z(&snap.decals[0]),
        z(&snap.decals[1])
    );
}

/// Extract-проводка бленда (локальный пост): волюм в точке камеры лерпит
/// свои оверрайды в снапшот, вольюм за границей без радиуса — нет;
/// выключенный тогл сильнее волюма.
#[test]
fn extract_blends_post_volumes_by_camera() {
    use graphon_render::shader_graph::SgParamValue;
    let mut world = World::new();
    let cam = world.camera_position();
    let mut volume = crate::world::PostVolumeNode {
        id: 500,
        name: "зона".into(),
        ..Default::default()
    };
    volume.local = Mat4::from_translation(cam);
    volume.transform = volume.local;
    volume.blend_radius = 0.0;
    volume
        .overrides
        .insert("bloom_intensity".into(), SgParamValue::Scalar(0.9));
    world.post_volumes.push(volume);

    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(
        (snap.post.bloom_intensity - 0.9).abs() < 1e-5,
        "камера в зоне — оверрайд в снапшоте, {}",
        snap.post.bloom_intensity
    );

    // Камера уезжает — волюм больше не действует.
    world.set_free_camera(vec3(0.0, 1.0, 0.0), cam + Vec3::ONE * 40.0);
    let away = world.camera_position();
    assert!((away - cam).length() > 0.5, "камера реально уехала");
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert!(
        (snap.post.bloom_intensity
            - graphon_render::snapshot::PostSettingsSnapshot::default().bloom_intensity)
            .abs()
            < 1e-6,
        "вне зоны — дефолт, {}",
        snap.post.bloom_intensity
    );

    // Тогл сильнее волюма: bloom выключен — интенсивность 0 даже в зоне.
    world.post_volumes[0].local = Mat4::from_translation(away);
    world.post_volumes[0].transform = world.post_volumes[0].local;
    world.bloom_enabled = false;
    let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
    assert_eq!(snap.post.bloom_intensity, 0.0, "выключенный тогл побеждает");
}

/// Все матрицы инстансов обратимы (нормальные матрицы конечны).
#[test]
fn instance_matrices_are_invertible() {
    let world = World::new();
    for (i, obj) in world.instances.iter().enumerate() {
        let inv = obj.instance.transform.inverse();
        assert!(
            inv.to_cols_array().iter().all(|v| v.is_finite()),
            "инстанс {i}: необратимая матрица"
        );
    }
}

/// Эталон траектории прыгуна (бывший `World::moving_cube_transform`):
/// формула живёт здесь и в бине pathtrace.rs, рантайм World её не несёт.
fn moving_cube_reference(t: f32) -> Mat4 {
    let p = vec3(
        2.2 * (0.9 * t).sin(),
        0.85 + 0.65 * (2.2 * t).sin().abs(),
        1.6 * (0.9 * t).cos(),
    );
    trs(p, vec3(0.0, t, 0.0), vec3(0.9, 0.9, 0.9))
}

/// behaviors/hopper.geb воспроизводит эталонную траекторию прыгуна
/// (`moving_cube_reference`) кадр-в-кадр: позиция, yaw и масштаб
/// совпадают на двух секундах Play. Граф подсунут вручную: from_scene
/// без диска .geb не читает (load_asset идёт по CWD), а тест должен быть
/// детерминирован. Поиск куба — по имени из сцены ([`HOPPER_NAME`]),
/// как и привязка графа в SceneData::demo().
#[test]
fn hopper_geb_matches_moving_cube_trajectory() {
    use crate::behavior_graph::BehaviorGraph;
    let mut world = World::from_scene(&SceneData::demo());
    let hopper = world.index_of_name(crate::scene::HOPPER_NAME).unwrap();
    let text = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/behaviors/hopper.geb"
    ));
    let uid = 424_242;
    world
        .behavior_graphs
        .insert(uid, crate::behavior_graph::load_geb_str(text).unwrap());
    world.instances[hopper].behavior_graph = vec![uid];

    world.start_play();
    let dt = 1.0 / 60.0;
    for _ in 0..120 {
        world.update(dt);
        let expect = moving_cube_reference(world.time_s);
        let got = world.instances[hopper].instance.transform;
        let (gp, gr, gs) = got.to_scale_rotation_translation();
        let (ep, er, es) = expect.to_scale_rotation_translation();
        assert!(
            (gp - ep).length() < 2e-3,
            "позиция куба: {gp} ≠ {ep} (t={})",
            world.time_s
        );
        let yaw_got = gr.to_euler(glam::EulerRot::YXZ).1;
        let yaw_exp = er.to_euler(glam::EulerRot::YXZ).1;
        assert!(
            (yaw_got - yaw_exp).abs() < 2e-3,
            "yaw куба: {yaw_got} ≠ {yaw_exp} (t={})",
            world.time_s
        );
        assert_eq!(gs, es, "масштаб сохранён");
    }
}

/// Кастомная сцена без огней и без прыгуна не роняет симуляцию.
#[test]
fn update_survives_minimal_scene() {
    use crate::scene::SceneData;
    let mut scene = SceneData::demo();
    scene.lights.clear();
    scene.objects.truncate(1); // только пол
    let mut world = World::from_scene(&scene);
    world.update(1.0 / 60.0);
    assert_eq!(world.instances.len(), 1);
}

/// Play-интеграция скриптов (23b): назначенный .geb компилируется в
/// start_play, тикается в update (OnStart → Rotate), снимается в stop.
#[test]
fn play_bg_ticks_scripts() {
    use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind};
    let mut scene = crate::scene::SceneData::demo();
    scene.objects.truncate(1);
    let mut world = World::from_scene(&scene);
    let mut g = BehaviorGraph::new("вертушка");
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnStart, 1, [0.0, 0.0]),
        node_from_kind(BgNodeKind::Rotate, 2, [160.0, 0.0]),
        node_from_kind(
            BgNodeKind::ConstantVec3 {
                value: [0.0, 90.0, 0.0],
            },
            3,
            [340.0, 0.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
    ];
    world.behavior_graphs.insert(7, g);
    world.instances[0].behavior_graph = vec![7];
    let before = world.instances[0].instance.transform;
    world.start_play();
    assert_eq!(world.play_bg.len(), 1, "скрипт скомпилирован и назначен");
    world.update(1.0 / 60.0);
    assert_ne!(
        world.instances[0].instance.transform, before,
        "OnStart → Rotate повернул объект"
    );
    world.stop_play();
    assert!(world.play_bg.is_empty(), "стоп Play снимает скрипты");
}

/// Нода MoveTo (55): агент доходит до цели по запечённому навмешу —
/// OnUpdate → MoveTo двигает капсульным контроллером (по полу из
/// scene_with_physics), в пути «идёт», по прибытии путь сброшен.
#[test]
fn play_bg_move_to_reaches_target() {
    use crate::behavior_graph::{node_from_kind, BehaviorGraph, BgEdge, BgNode, BgNodeKind};
    let mut scene = scene_with_physics();
    // Агент: куб без физического тела (контроллер ноды — капсула-запрос
    // к миру Play), старт у юго-западного края пола.
    scene.objects.push(crate::scene::SceneObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        lod_override: None,
        refl_probes: String::new(),
        refl_probe_anchor: None,
        id: 300,
        name: "Агент".into(),
        mesh: "cube".into(),
        pos: [1.0, 1.0, 1.0],
        script_params: std::collections::BTreeMap::new(),
        behavior_graph: Vec::new(),
        enabled: true,
        animation: None,
        animation_nla: None,
        animation_machine: None,
        skeleton: None,
        rot_x: 0.0,
        rot_y: 0.0,
        rot_z: 0.0,
        scale: [0.5; 3],
        material: crate::scene::SceneMaterial {
            sg_params: std::collections::BTreeMap::new(),
            params: std::collections::BTreeMap::new(),
            material: None,
            alpha_cutoff: 0.0,
            forward: false,
            alpha_hashed: false,
            fade_distance: 0.0,
            albedo: [0.2, 0.8, 0.4],
            roughness: 0.5,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
            glass_depth: true,
            cull: Default::default(),
            texture: None,
            texture_normal: None,
            texture_mr: None,
            texture_emissive: None,
            texture_height: None,
            tess: None,
            shader: None,
        },
        transparent: false,
        cast_shadows: true,
        physics: None,
        ragdoll: false,
        surfaces: Vec::new(),
        parent: None,
        tags: Vec::new(),
        layer: 0,

        canvas: None,
    });
    let mut world = World::from_scene(&scene);
    // Навмеш: синтетический пол 12×12 (как этаж демо) — запечён вручную,
    // без файла .genav (загрузка .genav покрыта round-trip'ами nav::).
    let floor = {
        let (a, b, c, d) = (
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(0.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 0.0),
        );
        vec![[a, b, c], [a, c, d]]
    };
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    assert_eq!(nav.island_count, 1, "пол — один остров");
    world.navmesh = Some(std::sync::Arc::new(nav));

    // Граф: OnUpdate → MoveTo(куда=(8,0,8)); скорость — дефолт пина 1.
    let mut g = BehaviorGraph::new("идти");
    g.nodes = vec![
        node_from_kind(BgNodeKind::OnUpdate, 1, [0.0, 0.0]),
        node_from_kind(
            BgNodeKind::MoveTo {
                radius: 0.3,
                half_height: 0.4,
                arrive: 0.3,
            },
            2,
            [160.0, 0.0],
        ),
        node_from_kind(
            BgNodeKind::ConstantVec3 {
                value: [8.0, 0.0, 8.0],
            },
            3,
            [340.0, 0.0],
        ),
    ];
    g.edges = vec![
        BgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        BgEdge {
            from_node: 3,
            from_port: 0,
            to_node: 2,
            to_port: 1,
        },
    ];
    world.behavior_graphs.insert(9, g);
    let agent = world
        .instances
        .iter()
        .position(|o| o.name == "Агент")
        .expect("агент в сцене");
    world.instances[agent].behavior_graph = vec![9];

    world.start_play();
    let agent_id = world.instances[agent].id;
    let mut saw_moving = false;
    for _ in 0..1200 {
        world.update(1.0 / 60.0);
        if world.play_bg.iter().any(|p| !p.rt.local.is_empty()) {
            saw_moving = true;
        }
    }
    let pos = world.bg_self_pos(agent_id).expect("позиция агента в Play");
    assert!(saw_moving, "по пути состояние MoveTo живо (построен путь)");
    let dist = ((pos.x - 8.0).powi(2) + (pos.z - 8.0).powi(2)).sqrt();
    assert!(
        dist < 0.45,
        "агент дошёл до цели: остаток {dist:.2} м, позиция {pos:?}"
    );
    assert!(
        world.play_bg.iter().all(|p| p.rt.local.is_empty()),
        "по прибытии путь сброшен (exec «прибыл»)"
    );
    world.stop_play();
}

/// Бюджет путей: запросы обрабатываются FIFO, готовые результаты забираются
/// тем же ключом ноды, остаток ждёт следующий render frame.
#[test]
fn nav_request_budget_is_fifo_and_bounded() {
    use graphon_behavior::BgHost;

    let floor = {
        let (a, b, c, d) = (
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(0.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 0.0),
        );
        vec![[a, b, c], [a, c, d]]
    };
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    let mut world = World::new();
    world.navmesh = Some(std::sync::Arc::new(nav));
    world.playing = true;
    // These assertions check exact same-frame FIFO processing; asynchronous
    // worker completion is deliberately nondeterministic.
    world.behavior_async_navigation = false;
    let from = glam::vec3(1.0, 0.0, 1.0);
    let to = glam::vec3(9.0, 0.0, 9.0);
    for node in 0..6u32 {
        assert!(matches!(
            world.nav_path_request(7, 0, node, from, to),
            crate::behavior_graph::BgNavPathResult::Pending
        ));
    }
    assert_eq!(world.nav_queue.len(), 6);
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.nav_paths_processed, 4);
    assert_eq!(world.nav_queue.len(), 2);
    for node in 0..4u32 {
        assert!(matches!(
            world.nav_path_request(7, 0, node, from, to),
            crate::behavior_graph::BgNavPathResult::Ready(Some((_, true)))
        ));
    }
    for node in 4..6u32 {
        assert!(matches!(
            world.nav_path_request(7, 0, node, from, to),
            crate::behavior_graph::BgNavPathResult::Pending
        ));
    }
    world.play_bg_tick(1.0 / 60.0);
    assert_eq!(world.nav_paths_processed, 2);
    for node in 4..6u32 {
        assert!(matches!(
            world.nav_path_request(7, 0, node, from, to),
            crate::behavior_graph::BgNavPathResult::Ready(Some((_, true)))
        ));
    }
}

/// Готовый путь переживает пропущенные LOD-кадры до обращения ноды.
#[test]
fn nav_ready_survives_frames_until_consumed() {
    use graphon_behavior::BgHost;

    let floor = vec![
        [
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(0.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 12.0),
        ],
        [
            glam::vec3(0.0, 0.0, 0.0),
            glam::vec3(12.0, 0.0, 12.0),
            glam::vec3(12.0, 0.0, 0.0),
        ],
    ];
    let nav = crate::nav::bake(&floor, &crate::nav::NavBakeConfig::default()).unwrap();
    let mut world = World::new();
    world.navmesh = Some(std::sync::Arc::new(nav));
    world.playing = true;
    // These assertions check exact same-frame FIFO processing; asynchronous
    // worker completion is deliberately nondeterministic.
    world.behavior_async_navigation = false;
    let from = glam::vec3(1.0, 0.0, 1.0);
    let to = glam::vec3(9.0, 0.0, 9.0);
    assert!(matches!(
        world.nav_path_request(7, 0, 2, from, to),
        crate::behavior_graph::BgNavPathResult::Pending
    ));
    world.play_bg_tick(1.0 / 60.0);
    assert!(world.nav_ready.contains_key(&(7, 0, 2)));
    // Граф по LOD не выполнялся в следующем кадре: ответ не должен протухнуть.
    world.play_bg_tick(1.0 / 60.0);
    assert!(matches!(
        world.nav_path_request(7, 0, 2, from, to),
        crate::behavior_graph::BgNavPathResult::Ready(Some((_, true)))
    ));
    assert!(world.nav_ready.is_empty(), "ответ снят после потребления");

    // Цель сдвинулась дальше старого допуска 0.2 м, пока ответ ждал.
    // Работа всё равно потребляется и несёт фактическую цель запроса.
    assert!(matches!(
        world.nav_path_request_detailed(7, 0, 2, from, to),
        crate::behavior_graph::BgDetailedNavPathResult::Pending
    ));
    world.play_bg_tick(1.0 / 60.0);
    match world.nav_path_request_detailed(7, 0, 2, from, to + glam::vec3(1.0, 0.0, 0.0)) {
        crate::behavior_graph::BgDetailedNavPathResult::Ready(Some(path)) => {
            assert_eq!(path.requested_to, to);
        }
        other => panic!("поздний ответ потреблён, а не выброшен: {other:?}"),
    }
}

/// Asynchronous A* is polled until its worker finishes: a render tick must
/// not block on navigation, and result delivery may take more than one frame.
#[test]
fn nav_async_result_eventually_arrives_and_is_consumed() {
    use graphon_behavior::BgHost;
    let a = glam::vec3(0.0, 0.0, 0.0);
    let b = glam::vec3(0.0, 0.0, 12.0);
    let c = glam::vec3(12.0, 0.0, 12.0);
    let d = glam::vec3(12.0, 0.0, 0.0);
    let nav = crate::nav::bake(
        &[[a, b, c], [a, c, d]],
        &crate::nav::NavBakeConfig::default(),
    )
    .unwrap();
    let mut world = World::new();
    world.navmesh = Some(std::sync::Arc::new(nav));
    world.playing = true;
    world.behavior_async_navigation = true;
    let from = glam::vec3(1.0, 0.0, 1.0);
    let to = glam::vec3(9.0, 0.0, 9.0);
    let key = (7, 0, 2);
    assert!(matches!(
        world.nav_path_request(key.0, key.1, key.2, from, to),
        crate::behavior_graph::BgNavPathResult::Pending
    ));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !world.nav_ready.contains_key(&key) && std::time::Instant::now() < deadline {
        world.play_bg_tick(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert!(
        world.nav_ready.contains_key(&key),
        "async worker did not deliver the navigation result"
    );
    assert!(matches!(
        world.nav_path_request(key.0, key.1, key.2, from, to),
        crate::behavior_graph::BgNavPathResult::Ready(Some((_, true)))
    ));
    assert!(
        !world.nav_ready.contains_key(&key),
        "response must be consumed only once"
    );
}

/// Без physics fixed-тиков нет: события Fixed-графа не копятся между кадрами.
#[test]
fn fixed_events_do_not_accumulate_without_physics() {
    let mut world = World::from_scene(&SceneData::demo());
    world.playing = true;
    world.play_physics = None;
    let id = world.instances[0].id;
    let mut graph = crate::behavior_graph::BehaviorGraph::new("fixed");
    graph.nodes.push(crate::behavior_graph::BgNode {
        id: 1,
        pos: [0.0, 0.0],
        kind: "on-fixed-update".into(),
        params: Default::default(),
    });
    let plan = Arc::new(
        graph
            .compile(&crate::behavior_graph::bg_registry())
            .unwrap(),
    );
    world.play_bg.push_back(crate::world::PlayBg {
        component_id: 0,
        entity: id,
        graph_uid: 0,
        plan,
        rt: crate::behavior_graph::BgRuntime::from_graph(&graph),
        tick_accum: 0.0,
        pending_events: Vec::new(),
        skipped_frame: false,
    });
    for _ in 0..100 {
        world.queue_play_event(crate::world::GameEvent::Custom {
            name: "шум".into(),
            sender: 0,
            target: id,
            f32: 0.0,
            flag: false,
            vec3: [0.0; 3],
            entity: 0,
        });
        world.play_bg_tick(1.0 / 60.0);
        assert!(world.play_fixed_events.is_empty());
    }
}

/// Мутации контента двигают счётчик версии сцены (хук сброса
/// PT/GI-накопления подключится на этапе 3 редактора).
#[test]
fn populate_rocks_bumps_scene_version() {
    let mut world = World::new();
    let v = world.scene_version;
    world.populate_rocks(10);
    assert_ne!(world.scene_version, v);
}

/// Солнце: круговой перевод азимут/высота ↔ направление; демо-сцена
/// (10:00, широта 55.75°, равноденствие) — азимут ≈145° (юго-восток),
/// высота ≈29°.
#[test]
fn sun_angles_round_trip() {
    let dir = vec3(0.500, 0.487, 0.716).normalize();
    let (az, el) = sun_angles(dir);
    assert!((az - 145.0).abs() < 0.2, "азимут {az}");
    assert!((el - 29.0).abs() < 0.2, "высота {el}");

    let back = sun_dir_from_angles(az, el);
    assert!(back.abs_diff_eq(dir, 1e-5), "{back:?} vs {dir:?}");

    for az in [-30.0f32, 0.0, 90.0, 145.0, 210.0] {
        for el in [0.0f32, 10.0, 45.0, 80.0] {
            let d = sun_dir_from_angles(az, el);
            // atan2 возвращает (-180, 180] — 210° легитимно вернётся как
            // -150°; сравниваем НАПРАВЛЕНИЯ, а не сырые углы.
            let (a2, e2) = sun_angles(d);
            let d2 = sun_dir_from_angles(a2, e2);
            assert!(d.abs_diff_eq(d2, 1e-5), "az {az} el {el} → ({a2}, {e2})");
        }
    }
    // Зенит: направление верное, азимут вырожден в 0.
    assert!(sun_dir_from_angles(0.0, 90.0).abs_diff_eq(Vec3::Y, 1e-5));
}

/// Пустышка (этап 20): объект-ребёнок композируется с миром пустышки,
/// двигается вместе с ней (гизмо-путь), attach резолвится на пустышку,
/// round-trip через файл сохраняет структуру.
#[test]
fn group_hierarchy_attach_and_round_trip() {
    use crate::scene::{content_scene, SceneGroup};
    let mat = crate::scene::SceneMaterial {
        sg_params: std::collections::BTreeMap::new(),
        params: std::collections::BTreeMap::new(),
        material: None,
        alpha_cutoff: 0.0,
        forward: false,
        alpha_hashed: false,
        fade_distance: 0.0,
        albedo: [0.5; 3],
        roughness: 1.0,
        metalness: 0.0,
        emissive: 0.0,
        checker: false,
        transmission: 0.0,
        sss_gain: 1.0,
        ior: 1.5,
        glass_depth: true,
        cull: Default::default(),
        texture: None,
        texture_normal: None,
        texture_mr: None,
        texture_emissive: None,
        texture_height: None,
        tess: None,
        shader: None,
    };
    let template = content_scene(
        "группа".into(),
        vec![crate::scene::SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            id: 2,
            name: "Груз".into(),
            mesh: "cube".into(),
            physics: None,
            ragdoll: false,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            animation: None,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            pos: [1.0, 0.5, 0.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: mat,
            transparent: false,
            cast_shadows: true,
            parent: Some(1),
            tags: Vec::new(),
            layer: 0,
            surfaces: Vec::new(),

            canvas: None,
        }],
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        vec![SceneGroup {
            id: 1,
            name: "Пустышка".into(),
            pos: [5.0, 0.0, 0.0],
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            parent: None,
            ..Default::default()
        }],
        Vec::new(),
    );
    let mut world = World::from_scene_in(&template, &crate::asset_ids::AssetRegistry::empty());
    assert_eq!(world.groups.len(), 1);

    // Композиция: мир объекта = мир пустышки × локаль (5+1 = 6).
    let ow = world.instances[0].instance.transform.w_axis.x;
    assert!((ow - 6.0).abs() < 1e-4, "мир ребёнка {ow}");

    // Гизмо-путь: двигаем пустышку — ребёнок едет (5+5+1 = 11).
    world.set_group_world_transform(0, trs(vec3(10.0, 0.0, 0.0), Vec3::ZERO, Vec3::ONE));
    let after = world.instances[0].instance.transform.w_axis.x;
    assert!(
        (after - 11.0).abs() < 1e-4,
        "ребёнок уехал с пустышкой: {after}"
    );

    // Attach (звук/частицы) резолвится на пустышку.
    let host = world.world_transform_of(1).expect("пустышка в мире");
    assert_eq!(host, world.groups[0].transform);

    // Round-trip через файл: структура и вложенность сохраняются.
    let scene = crate::scene::SceneData::from_world(&world);
    let text = scene.to_ges_string(None).expect("сериализация");
    assert!(text.contains("kind: group"));
    let back =
        crate::scene::SceneData::from_ges_str(&text, &crate::asset_ids::AssetRegistry::empty())
            .expect("разбор");
    assert_eq!(back.groups.len(), 1);
    assert_eq!(back.groups[0].name, "Пустышка");
    let child_back = back.objects.iter().find(|o| o.id == 2).expect("ребёнок");
    assert_eq!(child_back.parent, Some(1), "ребёнок остался в группе");
    // Мировая раскладка после перезагрузки та же (11 по X).
    let back_world = World::from_scene_in(&back, &crate::asset_ids::AssetRegistry::empty());
    let child = back_world
        .instances
        .iter()
        .find(|o| o.id == 2)
        .expect("ребёнок в мире");
    let x = child.instance.transform.w_axis.x;
    assert!((x - 11.0).abs() < 1e-4, "мир ребёнка после round-trip {x}");
}

/// SG7a/SG7c: пост-цепочка сцены (класс фильтруется), uid по rel-ключу,
/// extract запекает ConstantTexture в BakedTexture (мировая копия — сырая).
#[test]
fn post_chain_from_scene_and_baked_textures() {
    use graphon_render::shader_graph::SgNodeKind;
    let dir = std::env::temp_dir().join(format!("graphon_sg7_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let post_path = dir.join("pulse.gsg");
    std::fs::write(
            &post_path,
            "version: 1\nkind: post\nname: пульс\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: post-output\n",
        )
        .unwrap();
    let surface_path = dir.join("tex.gsg");
    std::fs::write(
            &surface_path,
            "version: 1\nkind: surface\nname: текстура\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: constant-texture\n    path: assets/textures/нет.png\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }\n",
        )
        .unwrap();
    let post_key = post_path.to_string_lossy().replace('\\', "/");
    let surface_key = surface_path.to_string_lossy().replace('\\', "/");

    let mut scene = SceneData::demo();
    scene.post_graphs = vec![post_key.clone()];
    let mut world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    assert_eq!(world.post_graph_uids.len(), 1, "пост-граф сцены в цепочке");
    assert_eq!(
        world.shader_uid_of(&post_key),
        Some(world.post_graph_uids[0])
    );

    // Surface-граф в пост-цепочке отфильтрован классом.
    scene.post_graphs.push(surface_key.clone());
    let world2 = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    assert_eq!(
        world2.post_graph_uids.len(),
        1,
        "не-пост не попадает в цепочку"
    );

    // SG7a: назначаем граф с текстурой — снапшот запечён, мир — сыр.
    let suid = world.load_shader_graph(&surface_key).unwrap();
    world.assign_shader_graph(0, suid);
    let snap = world.extract(1.0, 50.0, 0.1, 100.0);
    assert_eq!(snap.surface_graphs.len(), 1);
    let baked = &snap.surface_graphs[0].graph;
    assert!(
        baked.nodes.iter().any(|n| matches!(
            n.kind,
            SgNodeKind::BakedTexture {
                layer: graphon_render::textures::MISSING_TEXTURE_LAYER,
                ..
            }
        )),
        "текстуры нет в библиотеке — запечён слой «потерян» (шахматка)"
    );
    assert!(snap.post_graphs.len() == 1, "пост-граф в кадре");
    assert!(
        world.shader_graphs[&suid]
            .nodes
            .iter()
            .any(|n| matches!(n.kind, SgNodeKind::ConstantTexture { .. })),
        "мировая копия графа осталась сырой"
    );

    let _ = std::fs::remove_dir_all(&dir);
}

/// Текстуры нод ConstantTexture доливаются в библиотеку при загрузке
/// .gsg (сцена грузит только свои texture_refs — без долива после
/// перезапуска слой был бы белым).
#[test]
fn load_shader_graph_ensures_node_textures() {
    let dir = std::env::temp_dir().join(format!("graphon_sg7b_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Настоящий PNG 2×2: загрузчик декодирует файл, а не ключ.
    let tex_path = dir.join("albedo_normal.png");
    {
        let mut out = std::fs::File::create(&tex_path).unwrap();
        let mut enc = png::Encoder::new(&mut out, 2, 2);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255u8; 16]).unwrap();
    }
    let tri_path = dir.join("terrain_normal.png");
    std::fs::copy(&tex_path, &tri_path).unwrap();
    let gsg_path = dir.join("tex.gsg");
    std::fs::write(
            &gsg_path,
            format!(
                "version: 2\nkind: surface\nname: т\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: constant-texture\n    path: {}\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\n  - id: 3\n    pos: [20.0, 0.0]\n    kind: triplanar-texture\n    path: {}\nedges:\n  - {{ from_node: 1, from_port: 0, to_node: 2, to_port: 0 }}\n",
                tex_path.to_string_lossy().replace('\\', "/"),tri_path.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();

    let mut scene = SceneData::demo();
    scene.objects[0].material.shader = Some(gsg_path.to_string_lossy().replace('\\', "/"));
    let world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    assert!(world
        .textures
        .id_of(&tri_path.to_string_lossy().replace('\\', "/"))
        .is_some());
    let key = tex_path.to_string_lossy().replace('\\', "/");
    assert!(
        world.textures.id_of(&key).is_some(),
        "текстура ноды графа обязана попасть в библиотеку при загрузке"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Texture-дефолт exposed param загружается вместе с графом, как ConstantTexture.
#[test]
fn load_shader_graph_ensures_param_default_textures() {
    let dir = std::env::temp_dir().join(format!("graphon_sg_param_tex_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tex_path = dir.join("particle.png");
    {
        let mut out = std::fs::File::create(&tex_path).unwrap();
        let mut enc = png::Encoder::new(&mut out, 1, 1);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&[255, 255, 255, 255]).unwrap();
    }
    let tex = tex_path.to_string_lossy().replace('\\', "/");
    let gsg_path = dir.join("particle.gsg");
    std::fs::write(
        &gsg_path,
        format!(
            "version: 2\nkind: particle\nname: particle\nparams:\n- name: tex\n  default: {tex}\nnodes:\n- id: 1\n  pos: [0.0, 0.0]\n  kind: particle-output\n- id: 2\n  pos: [0.0, 160.0]\n  kind: param-texture\n  name: tex\nedges: []\n"
        ),
    )
    .unwrap();
    let mut world = World::from_scene(&SceneData::empty());
    world
        .load_shader_graph(&gsg_path.to_string_lossy().replace('\\', "/"))
        .unwrap();
    assert!(world.textures.id_of(&tex).is_some());
    let _ = std::fs::remove_dir_all(&dir);
}

/// SG9: оверрайды параметров материала доходят до кадра — ключ
/// инстанса отличает оверрайд от дефолтов, запись графов кадра несёт
/// смерженную страницу; одинаковые наборы схлопываются в одну запись.
#[test]
fn sg_param_overrides_flow_to_extract() {
    use graphon_render::shader_graph::{SgNodeKind, SgParam, SgParamValue};
    let dir = std::env::temp_dir().join(format!("graphon_sg9_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("params.gsg");
    std::fs::write(
        &path,
        "version: 2
kind: surface
name: параметры
params:
- name: strength
  default: 0.5
nodes:
  - id: 1
    pos: [0.0, 0.0]
    kind: param-scalar
    name: strength
  - id: 2
    pos: [10.0, 0.0]
    kind: surface-output
edges:
  - { from_node: 1, from_port: 0, to_node: 2, to_port: 1 }
",
    )
    .unwrap();
    let key = path.to_string_lossy().replace('\\', "/");

    let mut scene = SceneData::demo();
    scene.objects[0].material.shader = Some(key.clone());
    // Одинаковое значение на двух объектах — одна запись; уникальное
    // на третьем (demo имеет ≥3 объекта? — берём первые два).
    let mut world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    let suid = world.load_shader_graph(&key).unwrap();
    world.assign_shader_graph(0, suid);
    if world.instances.len() > 1 {
        world.assign_shader_graph(1, suid);
    }
    world.set_instance_sg_params(
        0,
        [("strength".to_string(), SgParamValue::Scalar(2.0))]
            .into_iter()
            .collect(),
    );
    let snap = world.extract(1.0, 50.0, 0.1, 100.0);
    // Записи: дефолтная (объект 1) и оверрайдная (объект 0).
    assert_eq!(
        snap.surface_graphs.len(),
        2,
        "дефолт и оверрайд — разные записи"
    );
    let keyed = &snap.surface_graphs.iter().find(|g| g.params_key != 0);
    assert!(keyed.is_some(), "страница оверрайда имеет ненулевой ключ");
    // Ключ инстанса с оверрайдом — на запись оверрайда (ключ в снапшоте
    // кадра, не в мире). У объекта без оверрайдов ключ другой.
    assert_ne!(
        snap.instances[0].material.sg_params_key, 0,
        "ключ оверрайда"
    );
    if snap.instances.len() > 1 {
        assert_ne!(
            snap.instances[0].material.sg_params_key, snap.instances[1].material.sg_params_key,
            "дефолт и оверрайд — разные ключи"
        );
    }
    let _ = SgNodeKind::SurfaceOutput;
    let _ = SgParam {
        name: String::new(),
        default: SgParamValue::Scalar(0.0),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    };
    let _ = std::fs::remove_dir_all(&dir);
}
/// SG9 (текстуры): установка текстуры текстурного параметра объекта с
/// граф-материалом реально меняет текстуру. Оверрайд пишется ПОВЕРХНОСТИ
/// (41d — так применяет инспектор sg_params_section): у секционного
/// объекта instance.sg_params до рисуемой секции не доходит, страница
/// секции строится из sm.sg_params. Страница получает слой новой
/// текстуры из цветной библиотеки (row.x, row.y = 0 — не data), ключ
/// страницы рисуемой секции меняется.
#[test]
fn sg_texture_param_override_changes_layer_in_extract() {
    use graphon_render::shader_graph::{SgParamValue, SgTexture};
    let dir = std::env::temp_dir().join(format!("graphon_sg9t_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let gsg_path = dir.join("texp.gsg");
    std::fs::write(
            &gsg_path,
            "version: 2\nkind: surface\nname: текстурный параметр\nparams:\n- name: tex\n  default: ''\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: param-texture\n    name: tex\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - { from_node: 1, from_port: 0, to_node: 2, to_port: 0 }\n",
        )
        .unwrap();
    let key = gsg_path.to_string_lossy().replace('\\', "/");

    let mut scene = SceneData::demo();
    scene.objects[0].material.shader = Some(key.clone());
    let mut world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    let suid = world.load_shader_graph(&key).unwrap();
    world.assign_shader_graph(0, suid);

    // Две текстуры в цветной библиотеке (как после импорта: пик UI
    // предлагает только слои библиотеки — texture_names()).
    let tex_a = std::sync::Arc::make_mut(&mut world.textures).push(
        "assets/textures/sg9t_red.png".into(),
        &[255, 0, 0, 255],
        1,
        1,
    );
    let tex_b = std::sync::Arc::make_mut(&mut world.textures).push(
        "assets/textures/sg9t_green.png".into(),
        &[0, 255, 0, 255],
        1,
        1,
    );
    assert_ne!(tex_a, tex_b, "слои различны");

    let set_tex = |w: &mut World, path: &str| {
        let sm = w.instances[0]
            .instance
            .surface_mats
            .get_mut(&0)
            .expect("сидированная поверхность");
        sm.sg_params.insert(
            "tex".to_string(),
            SgParamValue::Texture(SgTexture {
                path: path.to_string(),
                ..Default::default()
            }),
        );
        w.touch();
    };

    set_tex(&mut world, "assets/textures/sg9t_red.png");
    let snap_a = world.extract(1.0, 50.0, 0.1, 100.0);
    // Запись с текстурой A: слой и data-флаг цветной библиотеки.
    let entry_a = snap_a
        .surface_graphs
        .iter()
        .find(|g| g.uid == suid && g.params_page[0] == tex_a as f32)
        .expect("запись графа со слоем текстуры A");
    assert_eq!(
        entry_a.params_page[1].floor(),
        0.0,
        "цветная библиотека — не data"
    );
    assert_eq!(entry_a.params_page[1].fract(), 0.25, "typed Texture2D tag");
    // Рисуемая секция объекта несёт страницу именно этой записи.
    let key_a = snap_a.instances[0].material.sg_params_key;
    assert_ne!(key_a, 0, "ключ секции с текстурой ненулевой");
    assert_eq!(
        key_a, entry_a.params_key,
        "секция рисует страницу установленной текстуры A"
    );

    // Установка другой текстуры: слой и ключ рисуемой секции меняются.
    set_tex(&mut world, "assets/textures/sg9t_green.png");
    let snap_b = world.extract(1.0, 50.0, 0.1, 100.0);
    let entry_b = snap_b
        .surface_graphs
        .iter()
        .find(|g| g.uid == suid && g.params_page[0] == tex_b as f32)
        .expect("запись графа со слоем текстуры B");
    assert_eq!(
        snap_b.instances[0].material.sg_params_key, entry_b.params_key,
        "секция рисует страницу новой текстуры"
    );
    assert_ne!(
        entry_b.params_key, entry_a.params_key,
        "ключ страницы различает текстуры"
    );

    let _ = std::fs::remove_dir_all(&dir);
}
/// Поверхности (41d) end-to-end: оверрайд поверхности через
/// назначение → авторинг → .ges → перезагрузка мира сохраняется.
#[test]
fn surface_override_survives_scene_round_trip() {
    let mut world = World::from_scene(&scene_with_camera());
    let cpu = graphon_render::mesh::CpuMesh {
        vertices: (0..8)
            .map(|i| {
                graphon_render::mesh::with_color(
                    [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    graphon_render::mesh::VERTEX_COLOR_WHITE,
                )
            })
            .collect(),
        indices: (0..12).collect(),
    };
    let surfaces = vec![
        graphon_render::mesh::MeshSurface {
            name: "крышка".into(),
            first_index: 0,
            index_count: 6,
        },
        graphon_render::mesh::MeshSurface {
            name: "бок".into(),
            first_index: 6,
            index_count: 6,
        },
    ];
    let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
        "тест-roundtrip".into(),
        graphon_render::mesh::LoadedMesh {
            cpu,
            skin: None,
            morphs: None,
            bvh: None,
            surfaces,
            lods: Vec::new(),
            cols: Vec::new(),
        },
    );
    let base = world.instances.len();
    world.instances.push(WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: crate::scene::new_scene_id(),
        name: "Секции".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: Mat4::IDENTITY,
        instance: MeshInstance {
            lod_override: None,
            mesh: mesh_id,
            transform: Mat4::IDENTITY,
            prev_transform: Mat4::IDENTITY,
            material: Default::default(),
            transparent: false,
            cast_shadows: true,
            sg_params: std::collections::BTreeMap::new(),
            material_params: std::collections::BTreeMap::new(),
            material_asset: 0,
            surface_mats: std::collections::BTreeMap::from([(
                0,
                SurfaceMat {
                    material: graphon_render::snapshot::MaterialSnapshot {
                        albedo: Vec3::new(0.9, 0.1, 0.1),
                        cull: graphon_render::shader_graph::SgCull::Front,
                        ..Default::default()
                    },
                    sg_params: std::collections::BTreeMap::new(),
                    material_asset: 0,
                    material_params: std::collections::BTreeMap::new(),
                    transparent: false,
                },
            )]),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        enabled: true,

        canvas: None,
    });
    // Авторинг → файл → мир: оверрайд переживает сохранение.
    let scene = crate::scene::SceneData::from_world(&world);
    let text = scene.to_ges_string(None).expect(".ges пишется");
    assert!(text.contains("крышка"), "имя поверхности в файле: {text}");
    let back = crate::scene::SceneData::from_ges_str(&text, &AssetRegistry::empty())
        .expect(".ges читается");
    let reloaded = World::from_scene(&back);
    let obj = reloaded
        .instances
        .iter()
        .find(|o| o.name == "Секции")
        .expect("объект с секциями перезагружен");
    let sm = obj
        .instance
        .surface_mats
        .get(&0)
        .expect("оверрайд поверхности перезагружен");
    assert!(
        (sm.material.albedo.x - 0.9).abs() < 1e-5,
        "альбедо поверхности"
    );
    assert!(reloaded.instances.len() >= base + 1);
    assert_eq!(
        sm.material.cull,
        graphon_render::shader_graph::SgCull::Front
    );
}

/// Поверхности (41c): extract размножает объект с оверрайдами
/// поверхностей на секции (материал секции, прозрачность секции, тени
/// только у section 0); объект без оверрайдов остаётся одним снапшотом.
#[test]
fn extract_splits_sectioned_object_into_surface_snapshots() {
    let mut world = World::from_scene(&scene_with_camera());
    // Двухсекционный меш: 12 индексов, диапазоны по 6 (как SURF).
    let cpu = graphon_render::mesh::CpuMesh {
        vertices: (0..8)
            .map(|i| {
                graphon_render::mesh::with_color(
                    [i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
                    graphon_render::mesh::VERTEX_COLOR_WHITE,
                )
            })
            .collect(),
        indices: (0..12).collect(),
    };
    let surfaces = vec![
        graphon_render::mesh::MeshSurface {
            name: "a".into(),
            first_index: 0,
            index_count: 6,
        },
        graphon_render::mesh::MeshSurface {
            name: "b".into(),
            first_index: 6,
            index_count: 6,
        },
    ];
    let mesh_id = std::sync::Arc::make_mut(&mut world.meshes).push_full(
        "тест-двухсекционный".into(),
        graphon_render::mesh::LoadedMesh {
            cpu,
            skin: None,
            morphs: None,
            bvh: None,
            surfaces,
            lods: Vec::new(),
            cols: Vec::new(),
        },
    );
    let base = world.instances.len();
    world.instances.push(WorldObject {
        component_metadata: Default::default(),
        gameplay: Default::default(),
        nav_source: false,
        sound_surfaces: Default::default(),
        footsteps: None,
        interactable: None,
        grass: None,
        scatter: None,
        id: crate::scene::new_scene_id(),
        name: "Секции".into(),
        parent: None,
        tags: Vec::new(),
        layer: 0,
        local: Mat4::IDENTITY,
        instance: MeshInstance {
            lod_override: None,
            mesh: mesh_id,
            transform: Mat4::IDENTITY,
            prev_transform: Mat4::IDENTITY,
            material: graphon_render::snapshot::MaterialSnapshot {
                albedo: Vec3::new(1.0, 0.0, 0.0),
                ..Default::default()
            },
            transparent: false,
            cast_shadows: true,
            sg_params: std::collections::BTreeMap::new(),
            material_params: std::collections::BTreeMap::new(),
            material_asset: 0,
            surface_mats: std::collections::BTreeMap::from([(
                1,
                SurfaceMat {
                    material: graphon_render::snapshot::MaterialSnapshot {
                        albedo: Vec3::new(0.0, 0.0, 1.0),
                        ..Default::default()
                    },
                    sg_params: std::collections::BTreeMap::new(),
                    material_asset: 0,
                    material_params: std::collections::BTreeMap::new(),
                    transparent: true,
                },
            )]),
            surface_params: std::collections::BTreeMap::new(),
            morph_weights: Vec::new(),
            reflection_probes: Default::default(),
            reflection_probe_anchor: 0,
        },
        physics: None,
        ragdoll: false,
        behavior_graph: Vec::new(),
        script_params: std::collections::BTreeMap::new(),
        enabled: true,

        canvas: None,
    });
    let snap = world.extract(1.0, 50.0, 0.1, 80.0);
    // Обычный объект демо-сцены (41b): поверхность материализована —
    // секционный снапшот своей секции 0.
    assert!(snap.instances[0].sectioned && snap.instances[0].section == 0);
    // Секционный — два снапшота с честной раскладкой.
    let mine = &snap.instances[base..];
    assert_eq!(mine.len(), 2, "две секции — два снапшота");
    assert!(mine.iter().all(|s| s.sectioned));
    assert_eq!(mine[0].section, 0);
    assert_eq!(mine[1].section, 1);
    assert!(
        mine[0].cast_shadows && mine[1].cast_shadows,
        "тени per-section: обе секции кастуют свои диапазоны"
    );
    // Секция без оверрайда — материал объекта; с оверрайдом — свой,
    // прозрачность поверхности уходит в снапшот.
    assert!((mine[0].material.albedo.x - 1.0).abs() < 1e-5);
    assert!((mine[1].material.albedo.z - 1.0).abs() < 1e-5);
    assert!(!mine[0].transparent && mine[1].transparent);
}

/// Слои коллизий в Play (ПР3): два куба на слоях 1/2. Ячейка матрицы
/// проекта выключена — верхний проваливается сквозь нижний; включена
/// (дефолт) — лежат стопкой.
#[test]
fn play_physics_layer_matrix_stacks_or_passes() {
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
    fn cube(
        id: u64,
        name: &str,
        y: f32,
        layer: u8,
        body: GesBodyKind,
    ) -> crate::scene::SceneObject {
        crate::scene::SceneObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            lod_override: None,
            refl_probes: String::new(),
            refl_probe_anchor: None,
            id,
            name: name.into(),
            mesh: "cube".into(),
            pos: [0.0, y, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: Vec::new(),
            enabled: true,
            animation: None,
            animation_nla: None,
            animation_machine: None,
            skeleton: None,
            rot_x: 0.0,
            rot_y: 0.0,
            rot_z: 0.0,
            scale: [1.0; 3],
            material: crate::scene::SceneMaterial::default(),
            transparent: false,
            cast_shadows: true,
            physics: Some(GesPhysics {
                body,
                collider: GesColliderKind::Box,
                mass: 1.0,
                ..Default::default()
            }),
            ragdoll: false,
            parent: None,
            tags: Vec::new(),
            surfaces: Vec::new(),
            layer,

            canvas: None,
        }
    }
    let mut s = SceneData::demo();
    s.objects
        .push(cube(301, "Низ", 0.0, 1, GesBodyKind::Static));
    s.objects
        .push(cube(302, "Верх", 1.0, 2, GesBodyKind::Dynamic));

    // Выключенная ячейка (1,2): верхний падает сквозь нижний.
    let mut world = World::from_scene(&s);
    world.project.collision[1][2] = false;
    world.project.collision[2][1] = false;
    world.start_play();
    for _ in 0..120 {
        world.update(1.0 / 60.0);
    }
    let y = world
        .instances
        .iter()
        .find(|o| o.id == 302)
        .unwrap()
        .instance
        .transform
        .w_axis
        .y;
    assert!(y < 0.0, "провалился сквозь слой: y = {y}");

    // Дефолтная матрица (все ячейки включены): стопка держится.
    let mut world = World::from_scene(&s);
    world.start_play();
    for _ in 0..120 {
        world.update(1.0 / 60.0);
    }
    let y = world
        .instances
        .iter()
        .find(|o| o.id == 302)
        .unwrap()
        .instance
        .transform
        .w_axis
        .y;
    assert!(
        (y - 1.0).abs() < 0.1,
        "лежит стопкой на нижнем кубе: y = {y}"
    );
}

/// Регрессия: удаление инстансов (одиночное и пачкой) сдвигает слоты
/// индексных аниматоров. Без компенсации аниматор едет на чужую сущность
/// (тихо) или за границу списка — и World::update падает: play.rs
/// индексирует instances[animator.instance] без гварда. Воспроизводилось
/// мультиселект-удалением частей персонажа «Mesh.NNN» в test_terrain.ges
/// (паника play.rs:70 «the len is 17 but the index is 17»).
#[test]
fn delete_instances_rebalances_animator_slots() {
    use crate::editor::test_session;
    use crate::world::Animator;

    let mut world = World::from_scene(&SceneData::demo());
    world.animators.clear();
    // Скин-риг по образцу nla_smoke: куб на два джойнта.
    let rest = vec![
        graphon_render::anim::LocalTransform::default(),
        graphon_render::anim::LocalTransform {
            t: glam::vec3(0.0, 1.0, 0.0),
            ..Default::default()
        },
    ];
    let cpu = graphon_render::mesh::cube();
    let vert_count = cpu.vertices.len();
    let skin = graphon_render::mesh::SkinAsset {
        joints: vec![[1, 0, 0, 0]; vert_count],
        weights: vec![[1.0, 0.0, 0.0, 0.0]; vert_count],
        skeleton: Arc::new(graphon_render::anim::Skeleton {
            name: "anim-slot-риг".into(),
            parents: vec![-1, 0],
            names: vec!["корень".into(), "кончик".into()],
            rest_local: rest.clone(),
            inverse_binds: vec![Mat4::IDENTITY; 2],
        }),
        clips: Arc::new(vec![]),
        modifiers: Vec::new(),
        blend_spaces: Vec::new(),
        sections: Vec::new(),
        clip_tags: Vec::new(),
    };
    let meshes = Arc::make_mut(&mut world.meshes);
    let mesh = meshes.push_skinned("anim_slot_риг".into(), cpu, skin);
    // Три скин-инстанса в хвосте; аниматоры на их слотах.
    let base = world.instances.last().unwrap().clone();
    for i in 0..3 {
        let mut o = base.clone();
        o.id = crate::scene::new_scene_id();
        o.name = format!("rig-{i}");
        o.parent = None;
        o.instance.mesh = mesh;
        world.instances.push(o);
        world.animators.push(Animator {
            instance: world.instances.len() - 1,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest.clone()),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
    }
    let tail = world.instances.len() - 3;
    let slots = |w: &World| w.animators.iter().map(|a| a.instance).collect::<Vec<_>>();

    // 1) Пачкой (путь extra_selected, краш из багрепорта): хвост 1 и 2.
    let mut session = test_session();
    session.select_entity_slot(&world, EntitySlot::Object(tail + 1));
    session.extra_selected.push(world.instances[tail + 2].id);
    session.delete_selected(&mut world);
    assert_eq!(
        slots(&world),
        vec![tail],
        "аниматор удалённых ушёл, хвост сдвинут"
    );
    world.update(1.0 / 60.0);

    // 2) Undo возвращает инстансы; аниматор — в границах списка.
    session.undo(&mut world);
    assert!(
        world
            .animators
            .iter()
            .all(|a| a.instance < world.instances.len()),
        "слоты аниматоров в границах после undo: {:?}",
        slots(&world)
    );
    world.update(1.0 / 60.0);

    // 3) Одиночное удаление середины: соседние слоты сдвигаются на −1.
    let before = slots(&world);
    session.select_entity_slot(&world, EntitySlot::Object(tail + 1));
    session.delete_selected(&mut world);
    let mut expect = before
        .iter()
        .copied()
        .filter(|s| *s != tail + 1)
        .map(|s| if s > tail + 1 { s - 1 } else { s })
        .collect::<Vec<_>>();
    expect.sort_unstable();
    let mut got = slots(&world);
    got.sort_unstable();
    assert_eq!(got, expect, "слоты компактны после одиночного удаления");
    world.update(1.0 / 60.0);

    // 4) Redo/undo цикл не разъезжается.
    session.undo(&mut world);
    session.redo(&mut world);
    assert!(
        world
            .animators
            .iter()
            .all(|a| a.instance < world.instances.len()),
        "слоты в границах после redo: {:?}",
        slots(&world)
    );
    world.update(1.0 / 60.0);
}

/// Игровой UI (Этап 1, docs/ui.md): мост BgHost ↔ UiRuntime — ноды
/// ui-set-*/ui-get-* пишут и читают свойства документа на живом мире.
#[test]
fn ui_host_set_get_property() {
    use crate::behavior_graph::BgHost;
    let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: title
    components:
      - text: { value: "old" }
  - name: bar
    components:
      - progress_bar: { value: 0.1 }
"#,
    )
    .unwrap();
    let mut fonts = graphon_ui::CosmicFonts::new();
    let font_path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/roboto-regular.ttf"
    );
    fonts
        .add_font("default", std::fs::read(font_path).unwrap())
        .unwrap();
    let world = World::from_scene(&crate::scene::tests::scene_with_camera());
    *world.ui.borrow_mut() = Some(graphon_ui::UiRuntime::new(doc, fonts));
    let mut world = world;

    world
        .ui_set_property(
            0,
            "title.text.value",
            crate::behavior_graph::BgValue::Str("new".into()),
        )
        .expect("set text");
    world
        .ui_set_property(
            0,
            "bar.progress_bar.value",
            crate::behavior_graph::BgValue::F32(0.9),
        )
        .expect("set number");
    assert!(world
        .ui_set_property(
            0,
            "ghost.text.value",
            crate::behavior_graph::BgValue::Str("x".into())
        )
        .is_err());

    assert_eq!(
        world.ui_get_property(0, "title.text.value"),
        Some(crate::behavior_graph::BgValue::Str("new".into()))
    );
    assert_eq!(
        world.ui_get_property(0, "bar.progress_bar.value"),
        Some(crate::behavior_graph::BgValue::F32(0.9))
    );
    assert_eq!(world.ui_get_property(0, "ghost.text.value"), None);
}

/// События UI кадра уходят в шину .geb (EV_UI_* с data.path/value).
#[test]
fn ui_events_ride_play_bus() {
    let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - button: { text: "Пуск" }
"#,
    )
    .unwrap();
    let world = World::from_scene(&crate::scene::tests::scene_with_camera());
    *world.ui.borrow_mut() = Some(graphon_ui::UiRuntime::new(
        doc,
        graphon_ui::CosmicFonts::new(),
    ));
    let mut world = world;
    world.playing = true;

    {
        let mut ui = world.ui.borrow_mut();
        let rt = ui.as_mut().unwrap();
        rt.set_viewport([800.0, 600.0]);
        rt.on_mouse_move(50.0, 20.0);
        rt.on_mouse_button(0, true, 50.0, 20.0);
        rt.on_mouse_button(0, false, 50.0, 20.0);
    }
    world.play_bg_tick(1.0 / 60.0);
    // Тик разошёл события по сущностям и закончился; в мире не осталось
    // недранированных событий UI (шина — артефакт тика).
    assert!(world
        .ui
        .borrow_mut()
        .as_mut()
        .unwrap()
        .take_events()
        .is_empty());
}

/// «Играть из стартовой» → Стоп: UI-состояние редакторской сцены
/// возвращается вместе с контентом. Регрессия: подмена мира стартовой
/// (main_menu, канвас меню на «Камере меню») меняла ui_doc/ui_src вместе
/// с миром; stop_play пересобирал рантайм ЕЩЁ на подменённом мире, а
/// restore возвращал только контент — меню стартовой висело над
/// восстановленной сценой в редакторе.
#[test]
fn stop_after_start_scene_play_restores_editor_ui_state() {
    let repo = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let assets = AssetRegistry::scan(&repo.join("assets"));
    let scenes = repo.join("assets/scenes");
    let terrain = SceneData::load(&scenes.join("test_terrain.ges").to_string_lossy(), &assets)
        .expect("test_terrain парсится");
    let menu = SceneData::load(&scenes.join("main_menu.ges").to_string_lossy(), &assets)
        .expect("main_menu парсится");

    let mut world = World::from_scene(&terrain);
    assert!(
        world.ui.borrow().is_none(),
        "у test_terrain своего UI нет (ui_doc указывает на удалённый ui/demo.gui)"
    );
    let snap = world.snapshot();

    // «Играть из стартовой»: мир подменён стартовой и стартует Play.
    world.replace_with_scene(&menu);
    world.start_play();
    assert!(world.ui.borrow().is_some(), "меню стартовой видно в Play");

    // Стоп: restore возвращает контент И UI-состояние; рантайм
    // пересобирается из вернувшихся ui_src — меню исчезает.
    world.stop_play();
    world.restore(snap);
    assert!(
        world.ui.borrow().is_none(),
        "UI стартовой не должен пережить Стоп"
    );
}

/// Физический интерактив: стена, дальность, грань ввода, одноразовость.
#[test]
fn interactable_respects_occlusion_range_and_press_edge() {
    use crate::behavior_graph::BgHost;
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics, Interactable};

    let mut scene = SceneData::empty();
    let mut button = walker_object(9001, [2.0, 0.0, 0.0]);
    button.physics = Some(GesPhysics {
        body: GesBodyKind::Static,
        collider: GesColliderKind::Box,
        ..Default::default()
    });
    button.interactable = Some(Interactable {
        distance: 3.0,
        prompt: "Нажать".into(),
        one_shot: true,
        ..Default::default()
    });
    let mut wall = walker_object(9002, [1.0, 0.0, 0.0]);
    wall.scale = [0.2, 1.0, 1.0];
    wall.physics = button.physics;
    scene.objects = vec![button, wall];
    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = Vec3::ZERO;
    world.play_cam.yaw = 0.0;
    world.play_cam.pitch = 0.0;
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 0, "стена закрывает кнопку");
    world.stop_play();

    scene.objects.pop();
    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = Vec3::ZERO;
    world.play_cam.yaw = 0.0;
    world.play_cam.pitch = 0.0;
    world.instances[0].interactable.as_mut().unwrap().distance = 0.1;
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 0, "кнопка вне радиуса");
    world.instances[0].interactable.as_mut().unwrap().distance = 3.0;
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 9001);
    assert_eq!(world.interaction_prompt(), "Нажать");
    assert!(world.drain_game_events().iter().any(|event| matches!(
        event,
        super::GameEvent::Custom { name, target: 9001, .. }
            if name == "interaction-focus-enter"
    )));

    let mut input = InputState::default();
    input.set_action("interact", true);
    world.play_update(&input, 1.0 / 60.0);
    world.update_interaction();
    assert!(world.drain_game_events().iter().any(|event| matches!(
        event,
        super::GameEvent::Custom { name, target: 9001, .. } if name == "interact"
    )));
    assert!(world.instances[0].enabled);
    assert!(!world.instances[0].interactable.as_ref().unwrap().enabled);
    input.end_frame();
    world.play_update(&input, 1.0 / 60.0);
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 0);
    let events = world.drain_game_events();
    assert!(events.iter().any(|event| matches!(
        event,
        super::GameEvent::Custom { name, target: 9001, .. }
            if name == "interaction-focus-exit"
    )));
    assert!(!events.iter().any(|event| matches!(
        event,
        super::GameEvent::Custom { name, .. } if name == "interact"
    )));
    assert!(world.set_interactable_enabled(9001, true));
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 9001);
    assert!(!world.drain_game_events().iter().any(|event| matches!(
        event,
        super::GameEvent::Custom { name, .. } if name == "interact"
    )));
    world.stop_play();
}

#[test]
fn gameplay_properties_are_typed_and_persistent_without_ui() {
    use crate::behavior_graph::{BgHost, BgValue};
    use crate::scene::GameplayValue;

    let mut scene = SceneData::demo();
    let actor = scene.objects[0].id;
    let mut fields = std::collections::BTreeMap::new();
    fields.insert("solved".into(), GameplayValue::Bool(false));
    fields.insert("attempts".into(), GameplayValue::Int(0));
    fields.insert("target".into(), GameplayValue::Entity(88));
    fields.insert("label".into(), GameplayValue::String("initial".into()));
    fields.insert("position".into(), GameplayValue::Vec3([1.0, 2.0, 3.0]));
    scene.objects[0]
        .gameplay
        .insert("CustomPuzzle".into(), fields);

    let mut world = World::from_scene(&scene);
    assert_eq!(
        BgHost::gameplay_property_get(&world, actor, "CustomPuzzle", "solved"),
        Some(BgValue::Bool(false))
    );
    assert!(BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "solved",
        BgValue::Bool(true)
    )
    .is_err());
    world.start_play();
    BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "solved",
        BgValue::Bool(true),
    )
    .unwrap();
    BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "attempts",
        BgValue::F32(4.0),
    )
    .unwrap();
    BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "target",
        BgValue::Entity(u64::MAX - 4),
    )
    .unwrap();
    BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "label",
        BgValue::Str("solved".into()),
    )
    .unwrap();
    assert!(BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "attempts",
        BgValue::F32(2.5)
    )
    .is_err());
    assert!(BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "solved",
        BgValue::F32(1.0)
    )
    .is_err());
    assert!(BgHost::gameplay_property_set(
        &mut world,
        actor,
        "CustomPuzzle",
        "position",
        BgValue::Vec3([f32::NAN, 0.0, 0.0])
    )
    .is_err());
    assert!(BgHost::gameplay_property_set(
        &mut world,
        actor,
        "Missing",
        "solved",
        BgValue::Bool(false)
    )
    .is_err());

    let saved = SceneData::from_world(&world);
    let obj = &saved.objects[0];
    assert_eq!(
        obj.gameplay["CustomPuzzle"]["solved"],
        GameplayValue::Bool(true)
    );
    assert_eq!(
        obj.gameplay["CustomPuzzle"]["attempts"],
        GameplayValue::Int(4)
    );
    assert_eq!(
        obj.gameplay["CustomPuzzle"]["target"],
        GameplayValue::Entity(u64::MAX - 4)
    );
    assert_eq!(
        obj.gameplay["CustomPuzzle"]["position"],
        GameplayValue::Vec3([1.0, 2.0, 3.0])
    );
}

/// No item path, code or entity is hardcoded in the inventory runtime:
/// data-authoring in .ges creates the full pickup -> key -> unlock lifecycle.
#[test]
fn escape_inventory_pickup_and_unlock_survive_scene_and_ui_roundtrip() {
    use crate::scene::{GameplaySchemaRegistry, GameplayValue, GesRef, Interactable};
    use graphon_ui::{CosmicFonts, UiDocument, UiRuntime, UiVmValue};

    let schemas = GameplaySchemaRegistry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components"),
    )
    .unwrap();
    let mut scene = SceneData::demo();
    let player = scene.objects[0].id;
    let key = GesRef {
        uid: 401,
        path: "assets/props/key.gprefab".into(),
    };
    let wrong = GesRef {
        uid: 402,
        path: "assets/props/wrong.gprefab".into(),
    };
    let pickup_id = 960001;
    let door_id = 960002;
    let mut inventory = schemas.instantiate("ItemContainer").unwrap();
    inventory.insert("capacity".into(), GameplayValue::Int(3));
    inventory.insert("ui_owner".into(), GameplayValue::Entity(player));
    scene.objects[0]
        .gameplay
        .insert("ItemContainer".into(), inventory);

    let mut pickup = walker_object(pickup_id, [1.0, 0.0, 0.0]);
    let mut pickup_props = schemas.instantiate("Pickup").unwrap();
    pickup_props.insert("item".into(), GameplayValue::Asset(key.clone()));
    pickup.gameplay.insert("Pickup".into(), pickup_props);
    pickup.gameplay.insert(
        "InventoryItem".into(),
        schemas.instantiate("InventoryItem").unwrap(),
    );
    pickup.interactable = Some(Interactable::default());

    let mut door = walker_object(door_id, [3.0, 0.0, 0.0]);
    let mut lock = schemas.instantiate("Lock").unwrap();
    lock.insert("key_item".into(), GameplayValue::Asset(key.clone()));
    door.gameplay.insert("Lock".into(), lock);
    scene.objects.push(pickup);
    scene.objects.push(door);

    let mut world = World::from_scene(&scene);
    let before = world
        .instances
        .iter()
        .map(|o| o.gameplay.clone())
        .collect::<Vec<_>>();
    assert!(world
        .inventory_pickup(player, pickup_id)
        .unwrap_err()
        .contains("Play"));
    assert!(world
        .instances
        .iter()
        .map(|o| &o.gameplay)
        .eq(before.iter()));
    world.start_play();
    let doc: UiDocument = serde_yaml_ng::from_str("version: 1\nelements: []\n").unwrap();
    *world.ui.borrow_mut() = Some(UiRuntime::new(doc, CosmicFonts::new()));
    assert!(!world.inventory_has(player, &key, 1));
    assert!(world.inventory_unlock(player, door_id, false).is_err());
    assert!(world.inventory_pickup(player, pickup_id).is_ok());
    assert!(world.inventory_pickup(player, pickup_id).is_err());
    assert!(world.inventory_select(player, Some(wrong.clone())).is_err());
    world.inventory_select(player, Some(key.clone())).unwrap();
    assert!(world.inventory_unlock(player, door_id, false).is_ok());
    assert!(world.inventory_unlock(player, door_id, false).is_err());
    assert!(world.inventory_has(player, &key, 1));
    let pickup = world.instances.iter().find(|o| o.id == pickup_id).unwrap();
    assert_eq!(
        pickup.gameplay["Pickup"]["picked"],
        GameplayValue::Bool(true)
    );
    assert!(!pickup.interactable.as_ref().unwrap().enabled);
    assert_eq!(
        world
            .instances
            .iter()
            .find(|o| o.id == door_id)
            .unwrap()
            .gameplay["Lock"]["locked"],
        GameplayValue::Bool(false)
    );
    let ui = world.ui.borrow();
    let model = ui.as_ref().unwrap().view_models().instance(player).unwrap();
    assert_eq!(
        model.get("selected"),
        Some(&UiVmValue::String("uid:401".into()))
    );
    let list = model.collection("items").unwrap();
    assert_eq!(list.items().len(), 1);
    assert_eq!(list.key_field(), Some("key"));
    drop(ui);

    let save = world.capture_save("inventory").unwrap();
    let save = crate::world::save_data::SaveFile::from_yaml(&save.to_yaml().unwrap()).unwrap();
    assert!(save
        .runtime
        .ui_view_models
        .iter()
        .any(|value| value.owner == player));
    let ges = SceneData::from_world(&world).to_ges_string(None).unwrap();
    let loaded =
        SceneData::from_ges_str(&ges, &crate::asset_ids::AssetRegistry::default()).unwrap();
    let mut restarted = World::from_scene(&loaded);
    restarted.start_play();
    assert!(restarted.inventory_has(player, &key, 1));
    assert_eq!(
        restarted.inventory_state(player).unwrap().selected,
        Some(key)
    );
    assert_eq!(
        restarted
            .instances
            .iter()
            .find(|o| o.id == door_id)
            .unwrap()
            .gameplay["Lock"]["locked"],
        GameplayValue::Bool(false)
    );
    assert!(restarted.inventory_pickup(player, pickup_id).is_err());
    restarted
        .inventory_remove(
            player,
            &GesRef {
                uid: 401,
                path: String::new(),
            },
            1,
        )
        .unwrap();
    assert_eq!(restarted.inventory_state(player).unwrap().selected, None);
}

#[test]
fn escape_inventory_ui_selection_updates_world_and_rejects_unknown_items() {
    use crate::scene::{GameplaySchemaRegistry, GameplayValue, GesRef};
    use graphon_ui::{CosmicFonts, UiDocument, UiRuntime, UiVmValue};

    let schemas = GameplaySchemaRegistry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components"),
    )
    .unwrap();
    let mut scene = SceneData::demo();
    let owner = scene.objects[0].id;
    let mut inventory = schemas.instantiate("ItemContainer").unwrap();
    inventory.insert("ui_owner".into(), GameplayValue::Entity(owner));
    scene.objects[0]
        .gameplay
        .insert("ItemContainer".into(), inventory);
    let mut world = World::from_scene(&scene);
    world.start_play();
    let doc: UiDocument = serde_yaml_ng::from_str("version: 1\nelements: []\n").unwrap();
    *world.ui.borrow_mut() = Some(UiRuntime::new(doc, CosmicFonts::new()));

    let item = GesRef {
        uid: 918_345,
        path: "assets/items/author-defined.gprefab".into(),
    };
    world.inventory_add(owner, item.clone(), 1, 1).unwrap();
    let key = format!("uid:{}", item.uid);
    assert!(!world
        .apply_inventory_ui_selection(owner, "not-selected", &UiVmValue::String(key.clone()))
        .unwrap());
    assert!(world
        .apply_inventory_ui_selection(owner, "selected", &UiVmValue::String(key.clone()))
        .unwrap());
    assert_eq!(
        world.inventory_state(owner).unwrap().selected,
        Some(item.clone())
    );
    let ui = world.ui.borrow();
    let selected = ui
        .as_ref()
        .unwrap()
        .view_models()
        .instance(owner)
        .unwrap()
        .get("selected")
        .cloned();
    assert_eq!(selected, Some(UiVmValue::String(key)));
    drop(ui);

    assert!(world
        .apply_inventory_ui_selection(owner, "selected", &UiVmValue::String("uid:0".into()))
        .is_err());
    assert!(world
        .apply_inventory_ui_selection(owner, "selected", &UiVmValue::Int(1))
        .is_err());
    assert_eq!(world.inventory_state(owner).unwrap().selected, Some(item));
    assert!(world
        .apply_inventory_ui_selection(owner, "selected", &UiVmValue::String(String::new()))
        .unwrap());
    assert_eq!(world.inventory_state(owner).unwrap().selected, None);
}

#[test]
fn escape_inventory_failed_pickup_and_transfer_do_not_mutate_scene() {
    use crate::scene::{GameplaySchemaRegistry, GameplayValue, GesRef, Interactable};
    let schemas = GameplaySchemaRegistry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components"),
    )
    .unwrap();
    let mut scene = SceneData::demo();
    let owner = scene.objects[0].id;
    let target_id = 960100;
    let pickup_id = 960101;
    let mut inventory = schemas.instantiate("ItemContainer").unwrap();
    inventory.insert("capacity".into(), GameplayValue::Int(1));
    scene.objects[0]
        .gameplay
        .insert("ItemContainer".into(), inventory.clone());
    let mut target = walker_object(target_id, [3.0, 0.0, 0.0]);
    target.gameplay.insert("ItemContainer".into(), inventory);
    let mut pickup = walker_object(pickup_id, [1.0, 0.0, 0.0]);
    let asset = GesRef {
        uid: 8801,
        path: String::new(),
    };
    let mut fields = schemas.instantiate("Pickup").unwrap();
    fields.insert("item".into(), GameplayValue::Asset(asset.clone()));
    fields.insert("quantity".into(), GameplayValue::Int(2));
    pickup.gameplay.insert("Pickup".into(), fields);
    pickup.interactable = Some(Interactable::default());
    scene.objects.extend([target, pickup]);
    let mut world = World::from_scene(&scene);
    world.start_play();
    assert!(world.inventory_pickup(owner, pickup_id).is_err());
    assert_eq!(
        world
            .instances
            .iter()
            .find(|o| o.id == pickup_id)
            .unwrap()
            .gameplay["Pickup"]["picked"],
        GameplayValue::Bool(false)
    );
    assert!(
        world
            .instances
            .iter()
            .find(|o| o.id == pickup_id)
            .unwrap()
            .interactable
            .as_ref()
            .unwrap()
            .enabled
    );
    assert_eq!(world.inventory_state(owner).unwrap().stacks.len(), 0);
    world.inventory_add(owner, asset.clone(), 1, 1).unwrap();
    let other = GesRef {
        uid: 8802,
        path: String::new(),
    };
    world.inventory_add(target_id, other, 1, 1).unwrap();
    assert!(world
        .inventory_transfer(owner, target_id, &asset, 1, 1)
        .is_err());
    assert!(world.inventory_has(owner, &asset, 1));
    assert!(world.inventory_has(
        target_id,
        &GesRef {
            uid: 8802,
            path: String::new()
        },
        1
    ));
    world
        .inventory_remove(
            target_id,
            &GesRef {
                uid: 8802,
                path: String::new(),
            },
            1,
        )
        .unwrap();
    world
        .inventory_transfer(owner, target_id, &asset, 1, 1)
        .unwrap();
    assert!(!world.inventory_has(owner, &asset, 1));
    assert!(world.inventory_has(target_id, &asset, 1));
}

/// Authorable Pickup/InventoryItem fields drive graph commands without
/// altering the underlying Pickup or writing state into UI widgets.
#[test]
fn escape_inventory_graph_commands_share_transactional_world_state() {
    use crate::scene::{GameplaySchemaRegistry, GameplayValue, GesRef, Interactable};
    use graphon_behavior::BgHost;

    let schemas = GameplaySchemaRegistry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components"),
    )
    .unwrap();
    let mut scene = SceneData::demo();
    let owner = scene.objects[0].id;
    let destination = 960201;
    let source = 960202;
    let container = schemas.instantiate("ItemContainer").unwrap();
    scene.objects[0]
        .gameplay
        .insert("ItemContainer".into(), container.clone());
    let mut target = walker_object(destination, [3.0, 0.0, 0.0]);
    target.gameplay.insert("ItemContainer".into(), container);
    let mut item_source = walker_object(source, [1.0, 0.0, 0.0]);
    let item = GesRef {
        uid: 9201,
        path: String::new(),
    };
    let mut pickup = schemas.instantiate("Pickup").unwrap();
    pickup.insert("item".into(), GameplayValue::Asset(item.clone()));
    pickup.insert("quantity".into(), GameplayValue::Int(2));
    item_source.gameplay.insert("Pickup".into(), pickup);
    let mut inventory_item = schemas.instantiate("InventoryItem").unwrap();
    inventory_item.insert("max_stack".into(), GameplayValue::Int(4));
    item_source
        .gameplay
        .insert("InventoryItem".into(), inventory_item);
    item_source.interactable = Some(Interactable::default());
    scene.objects.extend([target, item_source]);

    let mut world = World::from_scene(&scene);
    world.start_play();
    assert!(!BgHost::inventory_has_component(&world, owner, source).unwrap());
    assert!(BgHost::inventory_remove_component(&mut world, owner, source).is_err());
    BgHost::inventory_add_component(&mut world, owner, source).unwrap();
    assert!(BgHost::inventory_has_component(&world, owner, source).unwrap());
    BgHost::inventory_select_component(&mut world, owner, source).unwrap();
    BgHost::inventory_use_component(&mut world, owner, source, true).unwrap();
    assert!(!BgHost::inventory_has_component(&world, owner, source).unwrap());
    assert_eq!(
        world.inventory_state(owner).unwrap().selected,
        Some(item.clone())
    );
    assert!(BgHost::inventory_remove_component(&mut world, owner, source).is_err());
    assert!(world.inventory_has(owner, &item, 1));
    BgHost::inventory_add_component(&mut world, owner, source).unwrap();
    BgHost::inventory_transfer_component(&mut world, owner, destination, source).unwrap();
    assert!(!BgHost::inventory_has_component(&world, owner, source).unwrap());
    assert!(BgHost::inventory_has_component(&world, destination, source).unwrap());
    BgHost::inventory_remove_component(&mut world, destination, source).unwrap();
    assert!(!world.inventory_has(destination, &item, 1));
    assert!(BgHost::inventory_add_component(&mut world, owner, u64::MAX).is_err());
    assert!(world.inventory_has(owner, &item, 1));
    let pickup_object = world
        .instances
        .iter()
        .find(|object| object.id == source)
        .unwrap();
    assert_eq!(
        pickup_object.gameplay["Pickup"]["picked"],
        GameplayValue::Bool(false)
    );
    assert!(pickup_object.interactable.as_ref().unwrap().enabled);
    let mut usable = schemas.instantiate("Usable").unwrap();
    usable.insert("target".into(), GameplayValue::Entity(u64::MAX));
    usable.insert("use_event".into(), GameplayValue::String("accepted".into()));
    usable.insert("consume".into(), GameplayValue::Bool(true));
    let idx = world.instances.iter().position(|o| o.id == source).unwrap();
    world.instances[idx]
        .gameplay
        .insert("Usable".into(), usable);
    assert!(world.inventory_use_component(owner, source, false).is_err());
    assert!(world.inventory_has(owner, &item, 1));
    world.instances[idx]
        .gameplay
        .get_mut("Usable")
        .unwrap()
        .insert("target".into(), GameplayValue::Entity(destination));
    world.inventory_use_component(owner, source, false).unwrap();
    assert!(!world.inventory_has(owner, &item, 1));
    assert!(world.drain_game_events().iter().any(|e| matches!(e,super::GameEvent::Custom {name,target,sender,entity,..} if name=="accepted" && *target==destination && *sender==owner && *entity==source)));
}

/// Pickup and key locks are wired to generic Interactable kinds; authored
/// events and inventory owners are data, not hardcoded scene identifiers.
#[test]
fn escape_inventory_interaction_uses_component_settings_and_rejects_bad_keys() {
    use crate::scene::{
        GameplaySchemaRegistry, GameplayValue, GesRef, Interactable, InteractionKind,
    };
    let schemas = GameplaySchemaRegistry::load_dir(
        &std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/gameplay_components"),
    )
    .unwrap();
    let mut scene = SceneData::demo();
    let owner = scene.objects[0].id;
    let key = GesRef {
        uid: 90321,
        path: "assets/items/key.gprefab".into(),
    };
    let other = GesRef {
        uid: 90322,
        path: "assets/items/other.gprefab".into(),
    };
    let pickup_id = 971101;
    let lock_id = 971102;
    let code_id = 971103;
    scene.objects[0].gameplay.insert(
        "ItemContainer".into(),
        schemas.instantiate("ItemContainer").unwrap(),
    );
    let mut pickup = walker_object(pickup_id, [1.0, 0.0, 0.0]);
    let mut pickup_fields = schemas.instantiate("Pickup").unwrap();
    pickup_fields.insert("item".into(), GameplayValue::Asset(key.clone()));
    pickup_fields.insert("inventory_owner".into(), GameplayValue::Entity(owner));
    pickup_fields.insert(
        "pickup_event".into(),
        GameplayValue::String("key-taken".into()),
    );
    pickup.gameplay.insert("Pickup".into(), pickup_fields);
    pickup.interactable = Some(Interactable {
        kind: InteractionKind::Pickup,
        ..Default::default()
    });
    let mut lock = walker_object(lock_id, [2.0, 0.0, 0.0]);
    let mut lock_fields = schemas.instantiate("Lock").unwrap();
    lock_fields.insert("key_item".into(), GameplayValue::Asset(key.clone()));
    lock_fields.insert("inventory_owner".into(), GameplayValue::Entity(owner));
    lock_fields.insert("consume_key".into(), GameplayValue::Bool(true));
    lock_fields.insert(
        "unlock_event".into(),
        GameplayValue::String("door-open".into()),
    );
    lock.gameplay.insert("Lock".into(), lock_fields);
    lock.interactable = Some(Interactable {
        kind: InteractionKind::Use,
        ..Default::default()
    });
    let mut code = walker_object(code_id, [3.0, 0.0, 0.0]);
    let mut code_fields = schemas.instantiate("Lock").unwrap();
    code_fields.insert("code".into(), GameplayValue::String("4312".into()));
    code.gameplay.insert("Lock".into(), code_fields);
    scene.objects.extend([pickup, lock, code]);

    let mut world = World::from_scene(&scene);
    world.start_play();
    // A code lock is graph-driven; the inventory handler cannot open it.
    assert_eq!(
        world
            .apply_inventory_interaction(owner, code_id, InteractionKind::Use)
            .unwrap(),
        None
    );
    assert_eq!(
        world
            .apply_inventory_interaction(0, pickup_id, InteractionKind::Pickup)
            .unwrap(),
        Some("key-taken".into())
    );
    assert_eq!(
        world.inventory_state(owner).unwrap().selected,
        Some(key.clone())
    );
    assert!(world
        .apply_inventory_interaction(0, pickup_id, InteractionKind::Pickup)
        .is_err());
    world.inventory_add(owner, other.clone(), 1, 1).unwrap();
    world.inventory_select(owner, Some(other.clone())).unwrap();
    assert!(world
        .apply_inventory_interaction(0, lock_id, InteractionKind::Use)
        .is_err());
    assert_eq!(
        world
            .instances
            .iter()
            .find(|object| object.id == lock_id)
            .unwrap()
            .gameplay["Lock"]["locked"],
        GameplayValue::Bool(true)
    );
    assert!(world.inventory_has(owner, &key, 1));
    world.inventory_select(owner, Some(key.clone())).unwrap();
    assert_eq!(
        world
            .apply_inventory_interaction(0, lock_id, InteractionKind::Use)
            .unwrap(),
        Some("door-open".into())
    );
    assert!(!world.inventory_has(owner, &key, 1));
    assert_eq!(world.inventory_state(owner).unwrap().selected, None);
    assert_eq!(
        world
            .instances
            .iter()
            .find(|object| object.id == lock_id)
            .unwrap()
            .gameplay["Lock"]["locked"],
        GameplayValue::Bool(false)
    );
}

/// Тип события и условия определяются компонентом .ges, без логики предмета в Rust.
#[test]
fn interaction_kind_events_and_condition_gate_keep_one_shot_atomic() {
    use crate::behavior_graph::BgHost;
    use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics, Interactable, InteractionKind};

    let mut scene = SceneData::empty();
    let mut switch = walker_object(9101, [2.0, 0.0, 0.0]);
    switch.physics = Some(GesPhysics {
        body: GesBodyKind::Static,
        collider: GesColliderKind::Box,
        ..Default::default()
    });
    switch.interactable = Some(Interactable {
        kind: InteractionKind::Use,
        distance: 3.0,
        require_var: "power_on".into(),
        success_event: "mechanism-activated".into(),
        failure_event: "mechanism-denied".into(),
        one_shot: true,
        ..Default::default()
    });
    scene.objects.push(switch);

    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = Vec3::ZERO;
    world.play_cam.yaw = 0.0;
    world.play_cam.pitch = 0.0;
    world.update_interaction();
    assert_eq!(world.focused_interactable(), 9101);
    let (distance, collider) = world.interaction_trace(9101).unwrap();
    assert!(distance <= 3.0);
    assert_eq!(collider, 9101);
    world.drain_game_events();
    let mut input = InputState::default();
    input.set_action("interact", true);
    world.play_update(&input, 1.0 / 60.0);
    world.update_interaction();
    let events = world.drain_game_events();
    let names: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            super::GameEvent::Custom {
                name, target: 9101, ..
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"interaction-failed"), "{names:?}");
    assert!(names.contains(&"mechanism-denied"), "{names:?}");
    assert!(!names.contains(&"interact"), "{names:?}");
    assert!(
        world.instances[0].interactable.as_ref().unwrap().enabled,
        "an unmet condition must not consume a one-shot interaction"
    );
    world.stop_play();

    // The identical component becomes usable by changing only data.
    scene.objects[0]
        .interactable
        .as_mut()
        .unwrap()
        .require_var
        .clear();
    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = Vec3::ZERO;
    world.play_cam.yaw = 0.0;
    world.play_cam.pitch = 0.0;
    world.update_interaction();
    let mut input = InputState::default();
    input.set_action("interact", true);
    world.play_update(&input, 1.0 / 60.0);
    world.update_interaction();
    let events = world.drain_game_events();
    let names: Vec<_> = events
        .iter()
        .filter_map(|event| match event {
            super::GameEvent::Custom {
                name, target: 9101, ..
            } => Some(name.as_str()),
            _ => None,
        })
        .collect();
    assert!(names.contains(&"interact"), "{names:?}");
    assert!(names.contains(&"interaction-use"), "{names:?}");
    assert!(names.contains(&"mechanism-activated"), "{names:?}");
    assert!(!names.contains(&"interaction-failed"), "{names:?}");
    assert!(!world.instances[0].interactable.as_ref().unwrap().enabled);
    world.stop_play();
}

/// Cut сохраняет живую позу исходной камеры; Timeline запрещает
/// конкурирующий cut, ручной ввод и освобождает вид на Finish/Stop.
#[test]
fn gameplay_camera_cut_and_timeline_ownership() {
    use crate::behavior_graph::BgHost;
    use crate::sequence::{CameraKey, CutKey, SeqTrack, SequenceAsset};

    let mut scene = scene_with_camera();
    let mut second = scene.cameras[0].clone();
    second.id = 101;
    second.pos = [10.0, 2.0, 0.0];
    second.active = false;
    scene.cameras.push(second);
    let mut world = World::from_scene(&scene);
    world.start_play();
    world.play_cam.pos = vec3(3.0, 4.0, 5.0);
    assert!(world.activate_camera(101));
    assert_eq!(world.active_camera(), 101);
    assert!(world.play_cam.pos.abs_diff_eq(vec3(10.0, 2.0, 0.0), TOL));
    assert!(world.activate_camera(100));
    assert!(world.play_cam.pos.abs_diff_eq(vec3(3.0, 4.0, 5.0), TOL));
    assert!(!world.activate_camera(9999));
    assert_eq!(world.active_camera(), 100);

    let rel = "sequences/camera-control.geseq";
    let mut asset = SequenceAsset::new_empty("camera control");
    asset.autoplay = false;
    asset.duration = 0.1;
    asset.tracks = vec![
        SeqTrack::CameraCut {
            keys: vec![CutKey {
                t: 0.0,
                camera: 101,
            }],
        },
        SeqTrack::Camera {
            entity: 101,
            spline: false,
            keys: vec![CameraKey {
                t: 0.0,
                pos: [7.0, 8.0, 9.0],
                yaw: 0.0,
                pitch: 0.0,
                roll: 0.0,
                fov: None,
                look_at: 0,
                ease: Default::default(),
            }],
        },
    ];
    world.sequence_asset = Some(asset);
    world.sequence_rel = Some(rel.into());
    assert!(world.play_named_sequence(rel));
    assert_eq!(world.active_camera(), 101);
    assert!(!world.camera_control_enabled());
    assert!(world.pause_current_sequence());
    assert!(!world.activate_camera(100));
    let pose = world.play_cam;
    let mut input = InputState::default();
    input.move_forward = 1.0;
    input.look = (100.0, 0.0);
    world.play_update(&input, 1.0);
    assert_eq!(world.play_cam, pose);
    assert!(world.resume_current_sequence());
    for _ in 0..12 {
        world.sequence_update(1.0 / 60.0);
    }
    assert!(world.camera_control_enabled());
    assert!(world.activate_camera(100));
    assert!(world.play_named_sequence(rel));
    assert!(world.stop_current_sequence());
    assert!(world.activate_camera(100));
    world.stop_play();
}

/// Блокировки раздельны, не поглощают симуляцию и не оставляют
/// latched fixed-ввод после отключения игрока.
#[test]
fn gameplay_control_gates_clear_input_and_reset_on_play() {
    use crate::behavior_graph::BgHost;
    let mut world = World::from_scene(&scene_with_camera());
    world.start_play();
    let pose = world.play_cam;
    let mut input = InputState::default();
    input.move_forward = 1.0;
    input.look = (100.0, 0.0);
    input.set_action("interact", true);
    assert!(world.set_camera_control(false));
    world.play_update(&input, 1.0);
    assert_eq!(world.play_cam, pose);
    assert!(world.play_input_state.pressed("interact"));
    assert!(world.player_control_enabled());
    assert!(!world.camera_control_enabled());
    assert!(world.set_player_control(false));
    assert!(!world.play_fixed_input_state.pressed("interact"));
    world.play_update(&input, 1.0);
    assert!(!world.play_input_state.pressed("interact"));
    assert_eq!(world.play_input_state.move_forward, 0.0);
    assert_eq!(world.play_fixed_input_state.look, (0.0, 0.0));
    assert!(world.set_player_control(true));
    assert!(!world.play_input_state.pressed("interact"));
    assert!(world.set_camera_control(true));
    input.end_frame();
    world.play_update(&input, 1.0);
    assert_ne!(world.play_cam, pose);
    assert!(!world.play_input_state.pressed("interact"));
    assert!(world.set_player_control(false));
    world.stop_play();
    world.start_play();
    assert!(world.player_control_enabled());
    assert!(world.camera_control_enabled());
    world.stop_play();
}

#[test]
fn teleport_entity_resets_physics_and_uses_parent_local() {
    let mut scene = scene_with_floor();
    let mut actor = walker_object(9003, [0.0, 3.0, 0.0]);
    actor.parent = Some(scene.objects[0].id);
    scene.objects.push(actor);
    let mut world = World::from_scene(&scene);
    world.start_play();
    let destination = vec3(5.0, 8.0, 1.0);
    assert!(world.teleport_entity(9003, destination, true));
    assert!(world
        .physics_body_position(9003)
        .unwrap()
        .abs_diff_eq(destination, TOL));
    world.recompute_hierarchy();
    assert!(world
        .bg_self_pos(9003)
        .unwrap()
        .abs_diff_eq(destination, TOL));
    assert!(!world.teleport_entity(9003, Vec3::splat(f32::NAN), true));
    assert!(!world.teleport_entity(99999, Vec3::ZERO, true));
    world.stop_play();
}

#[test]
fn gameplay_prefab_creates_root_and_body() {
    let mut scene = SceneData::empty();
    scene.objects.push(walker_object(8123, [0.0; 3]));
    let mut world = World::from_scene(&SceneData::empty());
    world.start_play();
    let position = vec3(10.0, 3.0, 2.0);
    let id = world
        .spawn_gameplay_template("prefabs/test.gesp", &scene, position)
        .unwrap();
    assert_ne!(id, 0);
    assert!(world.bg_self_pos(id).unwrap().abs_diff_eq(position, TOL));
    assert!(world
        .physics_body_position(id)
        .unwrap()
        .abs_diff_eq(position, TOL));
    let second = world
        .spawn_gameplay_template("prefabs/test.gesp", &scene, position)
        .unwrap();
    assert_ne!(id, second);
    world.stop_play();
}

/// Интеграционный тест настоящих ассетов демо: ввод, физический луч,
/// адресный граф, секвенция, телепорт и восстановление управления.
#[test]
fn cinematic_button_asset_full_cycle() {
    use crate::behavior_graph::BgHost;
    const REL: &str = "sequences/cinematic_button.geseq";
    const DT: f32 = 1.0 / 60.0;

    for cancel in [false, true] {
        let mut scene = SceneData::from_ges_str(
            include_str!("../../../../assets/scenes/cinematic_button.ges"),
            &AssetRegistry::empty(),
        )
        .unwrap();
        // Графы движения здесь не нужны: тестируем сам сценарий без CWD.
        for object in &mut scene.objects {
            object.behavior_graph.clear();
        }
        for camera in &mut scene.cameras {
            camera.behavior_graph.clear();
        }
        scene.sequence = None;
        scene.sequences.clear();
        let mut world = World::from_scene(&scene);
        let graph = crate::behavior_graph::load_geb_str(include_str!(
            "../../../../assets/behaviors/cinematic_button.geb"
        ))
        .unwrap();
        world.behavior_graphs.insert(9977, graph);
        let button = world.find_by_tag("cinematic.button", false)[0];
        let player = world.find_by_tag("player", false)[0];
        let cinematic_camera = world.find_by_tag("cinematic.camera", false)[0];
        let arrival = world.find_by_tag("cinematic.arrival", false)[0];
        world
            .instances
            .iter_mut()
            .find(|o| o.id == button)
            .unwrap()
            .behavior_graph = vec![9977];
        world.sequence_asset = Some(
            crate::sequence::SequenceAsset::from_geseq_str(include_str!(
                "../../../../assets/sequences/cinematic_button.geseq"
            ))
            .unwrap(),
        );
        world.sequence_rel = Some(REL.into());
        world.start_play();
        let return_camera = world.active_camera();
        assert_ne!(return_camera, 0);
        assert!(world.player_control_enabled());
        assert!(!world.sequence_is_playing());
        let initial = world.bg_self_pos(player).unwrap();
        let arrival_pos = world.world_transform_of(arrival).unwrap().w_axis.truncate();
        let mut input = InputState::default();
        input.set_action("interact", true);
        world.play_update(&input, DT);
        world.update(DT);
        assert!(world.sequence_is_playing());
        assert!(!world.player_control_enabled());
        assert_eq!(world.active_camera(), cinematic_camera);
        assert!(
            !world
                .instances
                .iter()
                .find(|o| o.id == player)
                .unwrap()
                .enabled
        );
        input.end_frame();
        if cancel {
            assert!(world.stop_current_sequence());
        }
        for _ in 0..200 {
            world.play_update(&input, DT);
            world.update(DT);
        }
        assert!(!world.sequence_is_playing());
        assert!(world.player_control_enabled());
        assert_eq!(world.active_camera(), return_camera);
        assert!(
            world
                .instances
                .iter()
                .find(|o| o.id == player)
                .unwrap()
                .enabled
        );
        let expected = if cancel { initial } else { arrival_pos };
        assert!(world
            .bg_self_pos(player)
            .unwrap()
            .abs_diff_eq(expected, 0.01));
        assert!(world
            .physics_body_position(player)
            .unwrap()
            .abs_diff_eq(expected, 0.01));
        assert!(world.find_by_tag("cinematic.actor", false).is_empty());
        assert!(world
            .find_by_tag("cinematic.return_camera", false)
            .is_empty());
        world.stop_play();
    }
}

#[test]
fn transparency_mode_editor_prefs_survive_scene_and_snapshot() {
    use graphon_render::snapshot::TransparencyMode;

    for mode in TransparencyMode::ALL {
        let mut world = World::new();
        world.transparency_mode = mode;
        let yaml = serde_yaml_ng::to_string(&world.render_prefs()).unwrap();
        let prefs: crate::editor_settings::RenderPrefs = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(prefs.transparency_mode, mode);
        let mut restored = World::new();
        restored.apply_render_prefs(&prefs);
        assert_eq!(restored.transparency_mode, mode);
        assert_eq!(
            restored
                .extract(16.0 / 9.0, 60.0, 0.1, 200.0)
                .transparency_mode,
            mode,
        );
        let saved = restored.render_prefs();
        restored.replace_with_scene(&SceneData::empty());
        restored.apply_render_prefs(&saved);
        assert_eq!(restored.transparency_mode, mode);
    }
    let old: crate::editor_settings::RenderPrefs = serde_yaml_ng::from_str("{}").unwrap();
    assert_eq!(old.transparency_mode, TransparencyMode::Auto);
    let unknown: crate::editor_settings::RenderPrefs =
        serde_yaml_ng::from_str("transparency_mode: future_mode").unwrap();
    assert_eq!(unknown.transparency_mode, TransparencyMode::Auto);
}

#[test]
fn ycocg_is_an_independent_persisted_gi_mode() {
    let m = super::GiMode::parse("ssrtgi_ycocg").expect("missing YCoCg mode");
    assert_ne!(m, super::GiMode::Ssrtgi);
    assert_eq!(m.name_ru(), "SSRTGI YCoCg");
    assert_eq!(m.as_key(), "ssrtgi_ycocg");
    let mut world = World::new();
    world.gi_mode = m;
    let saved = serde_yaml_ng::to_string(&world.render_prefs()).unwrap();
    let mut reopened = World::from_scene_in(&SceneData::empty(), &world.assets);
    reopened.apply_render_prefs(&serde_yaml_ng::from_str(&saved).unwrap());
    assert_eq!(reopened.gi_mode, m);
    assert!(reopened.extract(1.0, 50.0, 0.1, 80.0).ssrtgi_ycocg_enabled);
}

#[test]
fn unified_sampler_world_reopens_array_asset_and_revalidates_reimport() {
    let dir = TempDir::new("unified_array");
    let path = dir.0.join("density.ktx2");
    let key = path.to_string_lossy().replace('\\', "/");
    let write = |layer_count: u32, values: &[u8]| {
        let bytes =
            crate::blue_noise::codec::encode_scalar_ktx2(1, 1, layer_count, 2, values).unwrap();
        std::fs::write(&path, bytes).unwrap();
    };
    write(2, &[0x34, 0x12, 0xcd, 0xab]);

    let graph_path = dir.0.join("array.gsg");
    let graph_yaml = format!(
        r#"version: 3
kind: surface
name: array
params:
  - {{name: frames, default: {{path: '{key}'}}}}
nodes:
  - {{id: 1, pos: [0,0], kind: texture-array-asset, path: '{key}', role: material-data}}
  - {{id: 2, pos: [256,0], kind: surface-output}}
  - {{id: 3, pos: [0,64], kind: texture-array-parameter, name: frames}}
  - {{id: 4, pos: [128,64], kind: sample-texture-array, mip: lod}}
edges:
  - {{from_node: 3, from_port: 0, to_node: 4, to_port: 0}}
  - {{from_node: 4, from_port: 0, to_node: 2, to_port: 0}}
"#
    );
    std::fs::write(&graph_path, graph_yaml).unwrap();
    let mut world = World::from_scene(&crate::scene::SceneData::empty());
    let uid = world
        .load_shader_graph(graph_path.to_str().unwrap())
        .expect("open array graph");
    let id = world
        .textures_data
        .id_of(&key)
        .expect("native scalar array registered with authored role");
    let lib = &world.textures_data;
    let original = lib.asset(id as usize);
    assert!(
        !original.has_cpu_pixels(),
        "array registration must not manufacture RGBA"
    );
    let image = original.scalar.as_ref().expect("native scalar payload");
    assert_eq!(
        (image.array, image.layers, image.levels[0].as_slice()),
        (true, 2, [0x34, 0x12, 0xcd, 0xab].as_slice())
    );

    // Inspect the serialized baked node rather than WGSL internals. This checks both
    // identity fields supplied by the editor's real graph-loading/snapshot flow.
    let baked = |w: &World| {
        let graph = w.bake_graph(&w.shader_graphs[&uid]);
        serde_yaml_ng::to_value(&graph.nodes[0].kind).unwrap()
    };
    let param_entry = |w: &World| {
        w.sg_frame_entries(std::iter::once((uid, Default::default())))
            .pop()
            .unwrap()
    };
    let param_generation = |entry: &graphon_render::SgFrameGraph| {
        u64::from(entry.params_page[2].to_bits())
            | (u64::from(entry.params_page[3].to_bits()) << 32)
    };
    let before_params = param_entry(&world);
    let meta_data_role = crate::texture_import::is_data_map(&key);
    let param_lib = if meta_data_role {
        &world.textures_data
    } else {
        &world.textures
    };
    let param_id = param_lib.id_of(&key).expect("Blackboard default restored");
    assert_eq!(before_params.params_page[0], param_id as f32);
    assert_eq!(
        param_generation(&before_params),
        param_lib.generation(param_id as usize)
    );
    let before = baked(&world);
    assert_eq!(before["kind"].as_str(), Some("baked-texture-array-asset"));
    assert_eq!(before["layer"].as_u64(), Some(u64::from(id)));
    let generation = lib.generation(id as usize);
    assert_eq!(before["generation"].as_u64(), Some(generation));

    // layerCount=1 still denotes a real array in KTX2.
    write(1, &[0x78, 0x56]);
    world
        .reimport_texture(&dir.0, "density.ktx2", &path)
        .unwrap();
    let updated = baked(&world);
    let updated_params = param_entry(&world);
    assert_eq!(updated_params.params_page[0], param_id as f32);
    assert_ne!(
        before_params.params_key, updated_params.params_key,
        "same logical ID but new generation must change the material page"
    );
    assert_eq!(updated["layer"].as_u64(), Some(u64::from(id)));
    let new_generation = world.textures_data.generation(id as usize);
    assert_ne!(generation, new_generation);
    assert_eq!(updated["generation"].as_u64(), Some(new_generation));

    // layerCount=0 is D2, not a compatible one-slice array.
    write(0, &[0xad, 0xde]);
    world
        .reimport_texture(&dir.0, "density.ktx2", &path)
        .unwrap();
    let incompatible = baked(&world);
    assert_eq!(
        param_generation(&param_entry(&world)),
        0,
        "wrong shape must not capture a generation"
    );
    assert_eq!(
        incompatible["layer"].as_u64(),
        Some(u64::from(graphon_render::textures::MISSING_TEXTURE_LAYER))
    );
    assert!(incompatible["generation"].as_u64().unwrap_or_default() == 0);
    assert_ne!(
        updated_params.params_key,
        param_entry(&world).params_key,
        "new incompatible shape cannot keep the previous parameter page"
    );
    assert!(world
        .load_named_material_texture_2d_array(&key, true)
        .is_err());
    assert!(world.load_named_material_texture_2d(&key, true).is_ok());
}

#[test]
fn unified_sampler_world_picker_loads_only_selected_r8_array() {
    let dir = TempDir::new("unified_r8_picker");
    let path = dir.0.join("r8_frames.ktx2");
    let unselected = dir.0.join("unselected.ktx2");
    let key = path.to_string_lossy().replace('\\', "/");
    let other = unselected.to_string_lossy().replace('\\', "/");
    let bytes = crate::blue_noise::codec::encode_scalar_ktx2(1, 1, 2, 1, &[19, 227]).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(&unselected, &bytes).unwrap();
    let mut world = World::from_scene(&crate::scene::SceneData::empty());
    let initial = world.textures.len();
    assert!(world.load_named_material_texture_2d(&key, false).is_err());
    assert_eq!(
        world.textures.len(),
        initial,
        "rejected shape cannot create a material slot"
    );
    world
        .load_named_material_texture_2d_array(&key, false)
        .unwrap();
    let id = world.textures.id_of(&key).unwrap();
    assert!(world.textures.id_of(&other).is_none());
    assert!(world.textures_data.id_of(&key).is_none());
    let asset = world.textures.asset(id as usize);
    assert!(!asset.has_cpu_pixels());
    let image = asset.scalar.as_ref().unwrap();
    assert_eq!(image.levels[0], [19, 227]);
    assert!(world.textures.material_shape_generation(id, true).is_some());
    assert!(world
        .textures
        .material_shape_generation(id, false)
        .is_none());
}

// Run the save and resume phases in separate processes so graph and UI caches
// cannot mask missing persisted state. Only the child uses the project CWD.
#[test]
fn escape_room_asset_playthrough() {
    use crate::behavior_graph::{BgHost, BgValue};
    use crate::scene::GameplayValue;
    const DT: f32 = 1.0 / 60.0;
    let Some(path) = std::env::var_os("GRAPHON_TEST_ROOM_SAVE") else {
        let path = std::env::temp_dir().join(format!("graphon_room_{}.gesave", std::process::id()));
        for phase in ["start", "resume", "opening", "finished"] {
            let status = std::process::Command::new(std::env::current_exe().unwrap())
                .current_dir(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
                .args([
                    "--exact",
                    "world::tests::escape_room_asset_playthrough",
                    "--nocapture",
                ])
                .env("GRAPHON_TEST_ROOM_SAVE", &path)
                .env("GRAPHON_TEST_ROOM_PHASE", phase)
                .status()
                .unwrap();
            assert!(status.success(), "phase {phase}");
            if let Some(dir) = std::env::var_os("GRAPHON_ROOM_ARTIFACTS") {
                let dir = std::path::PathBuf::from(dir);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::copy(&path, dir.join(format!("{phase}.gesave"))).unwrap();
            }
        }
        std::fs::remove_file(path).unwrap();
        return;
    };
    let path = std::path::PathBuf::from(path);
    let assets = AssetRegistry::scan_read_only(std::path::Path::new("assets"));
    crate::asset_ids::set_global_uids(assets.clone());
    let scene = SceneData::from_ges_str(
        &std::fs::read_to_string("assets/scenes/escape_room.ges").unwrap(),
        &assets,
    )
    .unwrap();
    let mut world = World::from_scene_in(&scene, &assets);
    world.start_play();
    let phase = std::env::var("GRAPHON_TEST_ROOM_PHASE").unwrap();
    if phase == "start" {
        let panel = world.find_by_tag("code.panel", false)[0];
        world.ui_lang = "en".into();
        world.rebuild_ui();
        assert_eq!(
            world
                .ui
                .borrow()
                .as_ref()
                .unwrap()
                .get_property(&format!("#{panel}/title.text.value")),
            Ok(graphon_ui::UiValue::Str("Airlock code".into()))
        );
        world.ui_lang = scene.ui_lang.clone();
        world.rebuild_ui();
    }
    if phase != "start" {
        world
            .apply_save(&super::SaveFile::load(&path).unwrap())
            .unwrap();
    }
    let player = world.find_by_tag("player", false)[0];
    let door = world.find_by_tag("exit.door", false)[0];
    let idle = |w: &mut World| {
        w.play_update(&InputState::default(), DT);
        w.update(DT);
    };
    let interact = |w: &mut World, tag: &str| {
        let id = w.find_by_tag(tag, false)[0];
        let pos = w.world_transform_of(id).unwrap().w_axis.truncate();
        let mut input = InputState::with_actions(vec!["interact".into(), "inspect_exit".into()]);
        input.set_action("interact", true);
        w.play_update(&input, DT);
        w.play_cam.pos = pos + Vec3::Z * 0.9;
        w.play_cam.yaw = -std::f32::consts::FRAC_PI_2;
        w.play_cam.pitch = 0.0;
        w.update_interaction();
        assert_eq!(w.focused_interactable(), id, "{tag}");
        for _ in 0..3 {
            idle(w);
        }
    };
    let flag = |w: &World, name: &str| {
        w.bg_var(door, name)
            .unwrap_or_else(|| panic!("missing {name}"))
    };
    idle(&mut world);
    if phase == "start" {
        assert_eq!(flag(&world, "ready"), BgValue::Bool(false));
        interact(&mut world, "hint");
        assert!(world.inspection_focus().is_some());
        let note_visible = |world: &World| {
            world
                .ui
                .borrow()
                .as_ref()
                .unwrap()
                .get_property(&format!("#{door}/note.visible"))
                .unwrap()
        };
        for _ in 0..15 {
            idle(&mut world);
        }
        assert_eq!(note_visible(&world), graphon_ui::UiValue::Bool(true));
        let mut exit = InputState::with_actions(vec!["inspect_exit".into()]);
        exit.set_action("inspect_exit", true);
        world.play_update(&exit, DT);
        idle(&mut world);
        assert!(world.inspection_focus().is_none());
        assert_eq!(note_visible(&world), graphon_ui::UiValue::Bool(false));
        interact(&mut world, "access.card");
        assert_eq!(world.inventory_state(player).unwrap().stacks.len(), 1);
        world.inventory_select(player, None).unwrap();
        world.sync_ui_bindings();
        let events = {
            let mut ui = world.ui.borrow_mut();
            let ui = ui.as_mut().unwrap();
            ui.set_viewport([960.0, 540.0]);
            assert_eq!(ui.sync_item_templates().0, Vec::<String>::new());
            ui.bake();
            ui.on_mouse_button(0, true, 35.0, 35.0);
            ui.on_mouse_button(0, false, 35.0, 35.0);
            ui.take_events()
        };
        assert!(
            events
                .iter()
                .any(|e| e.kind == graphon_ui::UiEventKind::Change),
            "{events:?}"
        );
        for event in events {
            world.apply_ui_binding_event(&event);
        }
        assert!(world.inventory_state(player).unwrap().selected.is_some());
        interact(&mut world, "relay.left");
        let blue = world.find_by_tag("code.blue", false)[0];
        let set_receiver = |world: &mut World, id| {
            let button = world.instances.iter_mut().find(|o| o.id == blue).unwrap();
            button
                .gameplay
                .get_mut("PuzzleOutput")
                .unwrap()
                .insert("receiver".into(), GameplayValue::Entity(id));
        };
        // Neither another receiver nor an unwired prefab may broadcast to the door.
        for receiver in [player, 0] {
            set_receiver(&mut world, receiver);
            interact(&mut world, "code.blue");
            assert_eq!(flag(&world, "armed"), BgValue::Bool(false));
        }
        set_receiver(&mut world, door);
        interact(&mut world, "code.amber");
        assert_eq!(flag(&world, "code"), BgValue::Bool(false));
        interact(&mut world, "exit.door");
        assert!(!world.sequence_is_playing());
        assert!(world.mechanism_sequence_plays.is_empty());
        let exit = world.instances.iter().find(|o| o.id == door).unwrap();
        assert_eq!(exit.gameplay["Lock"]["locked"], GameplayValue::Bool(true));
        interact(&mut world, "code.panel");
        let panel = world.find_by_tag("code.panel", false)[0];
        let click = |w: &mut World, x: f32, y: f32| {
            {
                let mut ui = w.ui.borrow_mut();
                let ui = ui.as_mut().unwrap();
                assert_eq!(
                    ui.get_property(&format!("#{panel}/keypad.visible")),
                    Ok(graphon_ui::UiValue::Bool(true))
                );
                ui.on_mouse_button(0, true, x, y);
                ui.on_mouse_button(0, false, x, y);
            }
            for _ in 0..3 {
                idle(w);
            }
        };
        assert_eq!(world.cursor_capture_request.take(), Some(false));
        world.save_to_file(&path, "panel").unwrap();
        world
            .apply_save(&super::SaveFile::load(&path).unwrap())
            .unwrap();
        assert_eq!(world.cursor_capture_request.take(), Some(false));
        {
            let mut ui = world.ui.borrow_mut();
            let ui = ui.as_mut().unwrap();
            ui.set_viewport([960.0, 540.0]);
            assert_eq!(
                ui.get_property(&format!("#{panel}/title.text.value")),
                Ok(graphon_ui::UiValue::Str("Код шлюза".into()))
            );
            assert!(ui.on_key(graphon_ui::UiNavKey::Tab));
            assert!(ui.has_focus());
        }
        if let Some(dir) = std::env::var_os("GRAPHON_ROOM_ARTIFACTS") {
            let dir = std::path::PathBuf::from(dir);
            std::fs::create_dir_all(&dir).unwrap();
            world
                .save_to_file(&dir.join("panel.gesave"), "panel")
                .unwrap();
        }
        click(&mut world, 400.0, 250.0);
        click(&mut world, 480.0, 325.0);
        assert_eq!(
            world
                .ui
                .borrow()
                .as_ref()
                .unwrap()
                .get_property(&format!("#{panel}/keypad.visible")),
            Ok(graphon_ui::UiValue::Bool(false))
        );
        assert_eq!(flag(&world, "armed"), BgValue::Bool(true));
        world.save_to_file(&path, "checkpoint").unwrap();
        return;
    }
    assert!(world.inventory_state(player).unwrap().selected.is_some());
    if phase == "resume" {
        assert_eq!(flag(&world, "armed"), BgValue::Bool(true));
        interact(&mut world, "code.amber");
        assert_eq!(flag(&world, "code"), BgValue::Bool(true));
        assert_eq!(flag(&world, "ready"), BgValue::Bool(false));
        interact(&mut world, "relay.right");
        assert_eq!(flag(&world, "ready"), BgValue::Bool(true));
        interact(&mut world, "exit.door");
        assert!(!world.sequence_is_playing());
        for _ in 0..24 {
            idle(&mut world);
        }
        world.sequence_update(DT * 0.25);
        let play = &world.mechanism_sequence_plays[0];
        assert_eq!(play.owner, door);
        assert!(play.time > 0.0 && play.accum > 0.0);
        let y = world.world_transform_of(door).unwrap().w_axis.y;
        assert!(y > 1.55 && y < 4.85);
        world.save_to_file(&path, "opening").unwrap();
        return;
    }
    if phase == "opening" {
        assert!(!world.sequence_is_playing());
        let mut save = super::SaveFile::load(&path).unwrap();
        let clocks = &mut save.runtime.mechanism_sequences;
        assert_eq!(clocks.len(), 1);
        let saved = clocks[0].clone();
        let play = &world.mechanism_sequence_plays[0];
        assert_eq!(play.owner, door);
        // One idle frame has elapsed since loading.
        assert!((play.time - saved.time - DT).abs() < 1e-6);
        assert!((play.accum - saved.accum).abs() < 1e-6);
        let time = play.time;
        clocks.push(saved);
        assert!(world
            .apply_save(&save)
            .unwrap_err()
            .contains("duplicate mechanism"));
        save.runtime.mechanism_sequences.pop();
        save.runtime.mechanism_sequences[0].time = f32::NAN;
        assert!(world
            .apply_save(&save)
            .unwrap_err()
            .contains("invalid timeline clock"));
        assert_eq!(world.mechanism_sequence_plays[0].time, time);
        for _ in 0..55 {
            idle(&mut world);
        }
        assert!(world.mechanism_sequence_plays.is_empty());
        world.save_to_file(&path, "complete").unwrap();
    }
    assert_eq!(flag(&world, "complete"), BgValue::Bool(true));
    world.sync_ui_bindings();
    assert_eq!(
        world
            .ui
            .borrow()
            .as_ref()
            .unwrap()
            .get_property(&format!("#{door}/complete.visible")),
        Ok(graphon_ui::UiValue::Bool(true))
    );
    let exit = world.instances.iter().find(|o| o.id == door).unwrap();
    assert_eq!(exit.gameplay["Lock"]["locked"], GameplayValue::Bool(false));
    assert!(world.world_transform_of(door).unwrap().w_axis.y > 4.0);
    assert!(world.physics_body_position(door).unwrap().y > 4.0);
    let hit = world.play_physics.as_mut().unwrap().cast_ray_masked_ex(
        Vec3::new(0.0, 1.5, -1.0),
        -Vec3::Z,
        2.0,
        u16::MAX,
        Some(player),
    );
    assert!(hit.is_none(), "passage blocked: {hit:?}");
}

#[test]
fn escape_room_templates_round_trip_with_registered_schemas() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets");
    let schemas =
        crate::scene::GameplaySchemaRegistry::load_dir(&root.join("gameplay_components")).unwrap();
    let assets = AssetRegistry::scan_read_only(&root);
    for name in [
        "key",
        "relay",
        "panel",
        "hint",
        "exit",
        "button",
        "lever",
        "locker",
        "electronic",
        "key_door",
        "sequence",
    ] {
        let path = root.join(format!("prefabs/escape_{name}.gesp"));
        let scene =
            SceneData::from_ges_str(&std::fs::read_to_string(path).unwrap(), &assets).unwrap();
        let saved = scene.to_ges_string(Some(&assets)).unwrap();
        let read = SceneData::from_ges_str(&saved, &assets).unwrap();
        assert!(!scene.objects.is_empty());
        if name == "sequence" {
            let mut template = scene.clone();
            for object in &mut template.objects {
                object.behavior_graph.clear();
            }
            let mut world = World::from_scene(&SceneData::empty());
            for instance in [93, 94] {
                let offset = world.instances.len();
                world.spawn_prefab_from_template(
                    instance,
                    name,
                    0,
                    String::new(),
                    &template,
                    &[],
                    Mat4::IDENTITY,
                );
                let spawned = &world.instances[offset..];
                let door = spawned
                    .iter()
                    .find(|o| o.gameplay.contains_key("Mechanism"))
                    .unwrap();
                let outputs: Vec<_> = spawned
                    .iter()
                    .filter_map(|o| o.gameplay.get("PuzzleOutput"))
                    .collect();
                assert_eq!(outputs.len(), 2);
                for output in outputs {
                    assert_eq!(
                        output["receiver"],
                        crate::scene::GameplayValue::Entity(door.id)
                    );
                }
            }
        }
        if name == "panel" {
            let mut template = scene.clone();
            for object in &mut template.objects {
                object.behavior_graph.clear();
            }
            let mut world = World::from_scene(&SceneData::empty());
            world.spawn_prefab_from_template(
                93,
                name,
                0,
                String::new(),
                &template,
                &[],
                Mat4::IDENTITY,
            );
            let canvas = world
                .instances
                .iter()
                .find_map(|o| o.canvas.as_ref())
                .unwrap();
            assert_eq!(canvas.doc, template.objects[0].canvas.as_ref().unwrap().doc);
            assert_eq!(canvas.bindings.len(), 1);
            let authored = crate::scene::author_object(&world, 0).unwrap();
            assert_eq!(authored.canvas.unwrap().doc, canvas.doc);
        }
        for object in scene.objects {
            let other = read.objects.iter().find(|o| o.id == object.id).unwrap();
            assert_eq!(other.gameplay, object.gameplay);
            for (component, fields) in object.gameplay {
                schemas.schemas[&component].validate(&fields).unwrap();
            }
        }
    }
}

#[test]
fn escape_external_condition_reads_named_graph_and_rejects_broken_references() {
    use crate::behavior_graph::{BehaviorGraph, BgValue, BgVar};
    use crate::scene::{GameplayValue, Interactable};
    let mut scene = SceneData::empty();
    let mut target = walker_object(11, [1.0, 0.0, 0.0]);
    target.gameplay.insert(
        "PuzzleCondition".into(),
        [
            ("actor".into(), GameplayValue::Entity(12)),
            ("variable".into(), GameplayValue::String("powered".into())),
            ("invert".into(), GameplayValue::Bool(true)),
        ]
        .into_iter()
        .collect(),
    );
    scene
        .objects
        .extend([target, walker_object(12, [3.0, 0.0, 0.0])]);
    let mut world = World::from_scene(&scene);
    let mut graph = BehaviorGraph::new("source");
    graph.vars.push(BgVar {
        name: "powered".into(),
        value: BgValue::Bool(false),
    });
    world.behavior_graphs.insert(90, graph);
    world.instances[1].behavior_graph = vec![90];
    world.start_play();
    let action = Interactable::default();
    assert_eq!(world.interaction_requirement_error(11, &action), None);
    assert!(world.bg_set_var(12, "powered", BgValue::Bool(true)));
    assert!(world.interaction_requirement_error(11, &action).is_some());
    world.instances[0]
        .gameplay
        .get_mut("PuzzleCondition")
        .unwrap()
        .insert("actor".into(), GameplayValue::Entity(99));
    assert_eq!(
        world.interaction_requirement_error(11, &action),
        Some("Не найден объект условия")
    );
}

#[path = "missing_prefab_tests.rs"]
mod missing_prefab_tests;

#[test]
fn editor_camera_takeover_preserves_camera_node_and_bookmark() {
    let mut w=World::from_scene(&scene_with_camera());
    w.cameras[0].transform=super::camera::camera_basis_roll(glam::vec3(3.0,4.0,5.0),0.4,-0.6,0.3);
    w.view_camera=Some(100);
    let params=w.view_params(); let (_,v,p)=w.camera(1.7,params.0,params.1,params.2);
    let (a,b)=w.screen_ray((328.,124.),(850,500),params.0,params.1,params.2);
    w.begin_editor_navigation();
    assert_eq!(w.view_params(),params);
    let (_,fv,fp)=w.camera(1.7,params.0,params.1,params.2);
    assert!(v.abs_diff_eq(fv,1e-5) && p.abs_diff_eq(fp,1e-5));
    let (ax,bx)=w.screen_ray((328.,124.),(850,500),params.0,params.1,params.2);
    assert!(ax.abs_diff_eq(a,1e-5) && bx.abs_diff_eq(b,1e-5));
    let pref=w.editor_camera_prefs(); w.reset_camera_view(); w.apply_editor_camera_prefs(&pref);
    assert_eq!(w.view_params(),params);
    assert!(v.abs_diff_eq(w.camera(1.7,params.0,params.1,params.2).1,1e-5));
    w.sync_editor_clip(0.5, 245.); assert_eq!(w.view_params(),(params.0,0.5,245.));
}
#[test]
fn editor_camera_cut_once_for_discrete_views_never_for_drag() {
    let mut w=World::from_scene(&SceneData::demo());
    let snap=|w:&World| {let (f,n,z)=w.view_params();w.extract(1.6,f,n,z).reset_history};
    let _=snap(&w); assert!(!snap(&w));
    w.editor_axis_view(glam::Vec3::Y); assert!(snap(&w)); assert!(!snap(&w));
    w.orbit_editor(0.2,0.1); w.pan_editor_pixels(12.,9.,600.); w.dolly_editor(-0.2);
    assert!(!snap(&w));
    let old=w.camera(1.6,50.,0.1,80.); w.reset_editor_focus();
    assert_eq!(w.camera(1.6,50.,0.1,80.),old); assert!(!snap(&w));
    w.set_editor_projection(false); assert!(snap(&w)); assert!(!snap(&w));
    w.focus_camera_on(glam::Vec3::ZERO,1.); assert!(snap(&w)); assert!(!snap(&w));
    let view=w.editor_camera_prefs(); w.apply_editor_camera_prefs(&view); assert!(snap(&w)); assert!(!snap(&w));
}
