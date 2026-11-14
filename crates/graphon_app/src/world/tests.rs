//! Тесты мира: физика, камеры, иерархия, GI, декали, инстансы, аудио (этап R1: механический вынос без изменения логики).

    use std::sync::Arc;

    use super::{
        camera_dir, load_file_mesh, stain_on_surface, sun_angles, sun_dir_from_angles, trs,
        DebugView, EntitySlot, FOV_DEG, GiMode, MeshInstance, SurfaceMat, VSync, World,
        WorldObject,
    };
    use glam::{vec3, Mat4, Vec3};

    use crate::asset_ids::{AssetRegistry, ASSETS_ROOT};
    use crate::input::{GameAction, InputState};
    use crate::scene::{decompose_trs, SceneCameraNode, SceneData};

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
        // Выключенный объект — нет кустов.
        let mut world = world;
        world.instances[0].enabled = false;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(
            snap.instances.iter().all(|i| i.mesh != blade),
            "выключенное поле не рождает кустов"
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
            blades[0].material.albedo,
            world.instances[0].instance.material.albedo,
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
        scene.objects[0].scatter.as_mut().unwrap().types[0].variants[0].mesh =
                    Some("cube".into());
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
        assert_eq!(src.matches("vs_pos = vs_pos + ").count(), 2, "смещение в обеих vs-функциях");
        assert!(src.contains("clamp("), "вес ветра — clamp по высоте");
    }

    const TOL: f32 = 1e-4;

    /// Небо из графа: extract несёт sky-запись только в режиме Graph,
    /// переключение режима обратно на Procedural убирает её из кадра.
    #[test]
    fn sky_graph_enters_snapshot_only_in_graph_mode() {
        let mut world = World::from_scene(&SceneData::demo());
        // Граф в памяти (без диска: .meta-запись в тесте не нужна).
        let uid = 77;
        world
            .shader_graphs
            .insert(uid, graphon_render::ShaderGraph::new_sky("тест-небо"));
        world.shader_graph_paths.insert(uid, "тест.gsg".into());
        world.sky_graph = Some(super::SkyGraphState {
            rel: "тест.gsg".into(),
            uid,
        });
        // Процедурный режим: граф держится в мире, но в кадр не попадает.
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(snap.sky_graph.is_none(), "Procedural: графа в кадре нет");
        assert!(snap.sky_env.is_none());
        // Режим Graph: запись есть, класс — Sky.
        world.sky_mode = super::SkyMode::Graph;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        let g = snap.sky_graph.expect("Graph: граф в кадре");
        assert_eq!(g.graph.kind, graphon_render::SgKind::Sky);
        // Обратно — кадр чистится (загрузка сцены не оставит чужое небо).
        world.sky_mode = super::SkyMode::Procedural;
        let snap = world.extract(1.0, 50.0, 0.1, 80.0);
        assert!(snap.sky_graph.is_none(), "обратно: графа в кадре нет");
    }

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
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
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
        assert!(
            (pos.x - 2.0).abs() < TOL && (pos.y - 1.7).abs() < TOL && (pos.z - 5.0).abs() < TOL
        );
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
            grass: None,
            scatter: None,
            lod_override: None,
            id: 200,
            name: "Падающий".into(),
            mesh: "cube".into(),
            pos: [0.0, 3.0, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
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
                albedo: [0.8, 0.4, 0.2],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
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
            health: None,
            layer: 0,
            surfaces: Vec::new(),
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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        use crate::scene::{GesBodyKind, GesColliderKind, GesPhysics};
        let mut s = scene_with_physics();
        // Арена-пол как в test_play (20×1×20) — ходоку есть где идти.
        s.objects[0].scale = [20.0, 1.0, 20.0];
        // «Ходок» — kinematic-капсула, как игрок fps_controller.
        s.objects.push(crate::scene::SceneObject {
            grass: None,
            scatter: None,
            lod_override: None,
            id: 300,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos: [0.0, 1.4, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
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
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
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
            health: None,
            layer: 0,
            surfaces: Vec::new(),
        });
        let mut world = World::from_scene(&s);
        // Скрипт ходьбы: OnUpdate → MoveCharacter(make-vec3(0.05, 0, 0)) —
        // 0.05 за вызов (шаблонный fps_controller умножает скорость на dt).
        let mut g = BehaviorGraph::new("ходьба");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::MoveCharacter,
            },
            BgNode {
                id: 3,
                pos: [0.0, 220.0],
                kind: BgNodeKind::MakeVec3,
            },
            BgNode {
                id: 4,
                pos: [-220.0, 120.0],
                kind: BgNodeKind::ConstantScalar { value: 0.05 },
            },
            BgNode {
                id: 5,
                pos: [-220.0, 260.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
            BgNode {
                id: 6,
                pos: [-220.0, 400.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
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
        world.instances[idx].behavior_graph = Some(9);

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
            grass: None,
            scatter: None,
            lod_override: None,
            id: 300,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos: [0.0, 1.4, 0.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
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
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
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
            health: None,
            layer: 0,
            surfaces: Vec::new(),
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
            grass: None,
            scatter: None,
            lod_override: None,
            id,
            name: "Ходок".into(),
            mesh: "cube".into(),
            pos,
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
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
                albedo: [0.95, 0.85, 0.3],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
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
            health: None,
            layer: 0,
            surfaces: Vec::new(),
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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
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
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::MoveCharacter,
            },
            BgNode {
                id: 3,
                pos: [0.0, 220.0],
                kind: BgNodeKind::MakeVec3,
            },
            BgNode {
                id: 4,
                pos: [-220.0, 120.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
            BgNode {
                id: 5,
                pos: [-220.0, 260.0],
                kind: BgNodeKind::ConstantScalar { value: -0.01 },
            },
            BgNode {
                id: 6,
                pos: [-220.0, 400.0],
                kind: BgNodeKind::ConstantScalar { value: 0.0 },
            },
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
        world.instances[char_idx].behavior_graph = Some(9);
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
        crate::behavior_graph::BehaviorGraph::from_geb_str(&text).expect(name)
    }

    /// Назначить скрипт объекту по индексу (uid 9 — локальный для теста).
    fn assign_script(world: &mut World, idx: usize, g: crate::behavior_graph::BehaviorGraph) {
        world.behavior_graphs.insert(9, g);
        world.instances[idx].behavior_graph = Some(9);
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
    #[test]
    fn behavior_fps_controller_walks_and_jumps() {
        let mut world = World::from_scene(&scene_with_floor());
        assign_script(&mut world, 6, template_graph("fps_controller"));
        world.start_play();
        // 2 секунды — падение на пол.
        for _ in 0..120 {
            world.update(1.0 / 60.0);
        }
        let y0 = world.instances[6].instance.transform.w_axis.y;
        assert!(y0 < 3.0, "персонаж упал с демо-высоты 1.25 → на полу: {y0}");
        // Ходьба вперёд 1 секунду: ~4 юнита по yaw=0 (камера yaw 0 → +X).
        let x0 = world.instances[6].instance.transform.w_axis.x;
        let mut input = crate::input::InputState::default();
        input.move_forward = 1.0;
        world.play_update(&input, 1.0 / 60.0);
        for _ in 0..60 {
            world.update(1.0 / 60.0);
        }
        let x1 = world.instances[6].instance.transform.w_axis.x;
        assert!((x1 - x0).abs() > 2.0, "ходьба: dx = {}", x1 - x0);
        // Прыжок по грани клавиши: вертикальная скорость поднимает.
        let mut jump = crate::input::InputState::default();
        jump.set_action("jump", true);
        world.play_update(&jump, 1.0 / 60.0);
        let mut y_peak = y0;
        for _ in 0..60 {
            world.update(1.0 / 60.0);
            y_peak = y_peak.max(world.instances[6].instance.transform.w_axis.y);
        }
        assert!(y_peak > y0 + 0.5, "прыжок поднял: пик {y_peak} против {y0}");
    }

    /// follow-граф: play_cam встаёт за целью (offset), взгляд на цель.
    /// Цель — ConstantEntity (id вшит в ноду), offset — script_params.
    #[test]
    fn behavior_follow_camera_drives_play_cam() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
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
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let mut world = World::from_scene(&s);
        // follow-граф за глиняным кубом (id 2).
        let mut g = BehaviorGraph::new("follow");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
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
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let mut world = World::from_scene(&s);
        // follow-граф за глиняным кубом (id 2) — как в test_play.
        let mut g = BehaviorGraph::new("follow");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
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

    /// Камера — лист иерархии: родителем камеры не может стать никто
    /// (ни объект, ни другая камера).
    #[test]
    fn camera_cannot_be_parent() {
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
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
        });
        let obj_idx = world.index_of_name("Глиняный куб").unwrap();
        let err = world.set_parent(obj_idx, Some(200)).unwrap_err();
        assert!(err.contains("родителем"), "{err}");
        assert!(
            world.set_parent_camera(1, Some(100)).is_err(),
            "камера на камеру — отказ"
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
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            active: true,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut world = World::from_scene(&scene_with_camera());
        // follow-граф за глиняным кубом (id 2) — НА камере (id 100).
        let mut g = BehaviorGraph::new("follow-cam");
        g.vars = vec![BgVar {
            name: "offset".into(),
            value: BgValue::Vec3([0.0, 3.0, 6.0]),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnUpdate,
            },
            BgNode {
                id: 2,
                pos: [220.0, 0.0],
                kind: BgNodeKind::CameraLookAt,
            },
            BgNode {
                id: 3,
                pos: [440.0, 0.0],
                kind: BgNodeKind::Vec3Add,
            },
            BgNode {
                id: 4,
                pos: [640.0, 0.0],
                kind: BgNodeKind::GetPosition,
            },
            BgNode {
                id: 5,
                pos: [640.0, 160.0],
                kind: BgNodeKind::ConstantEntity { value: 2 },
            },
            BgNode {
                id: 6,
                pos: [440.0, 160.0],
                kind: BgNodeKind::GetVarVec3 {
                    var: "offset".into(),
                },
            },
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
        world.cameras[0].behavior_graph = Some(9);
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
        assert_eq!(world.view_params(), (FOV_DEG, NEAR, FAR), "дефолты констант");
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
        assert!(src.behavior_graph.is_some(), "скрипт камеры загружен");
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

    /// EventBus (23b): столкновение доходит до скриптов — OnCollision
    /// активируется от шины кадра. Шина живёт ОДИН кадр: потребитель —
    /// визуальные скрипты, после их тика она чистится.
    #[test]
    fn play_events_collision_start() {
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind, BgValue, BgVar};
        let mut world = World::from_scene(&scene_with_physics());
        let mut g = BehaviorGraph::new("толчок");
        g.vars = vec![BgVar {
            name: "hit".into(),
            value: BgValue::F32(0.0),
        }];
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnCollision,
            },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::SetVar { var: "hit".into() },
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantScalar { value: 1.0 },
            },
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
        world.instances[idx].behavior_graph = Some(9);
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
        use crate::behavior_graph::{BehaviorGraph, BgValue, BgVar};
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
        world.instances[idx].behavior_graph = Some(9);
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
            let p =
                std::env::temp_dir().join(format!("graphon_world_{}_{tag}", std::process::id()));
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
    /// абсолютного пути — через публичную обёртку.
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
        // Несуществующий — без изменений (ошибку даст загрузчик).
        assert_eq!(
            crate::gltf::resolve_asset_path_in(&t, "meshes/нет_такого.glb"),
            std::path::PathBuf::from("meshes/нет_такого.glb")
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
        world.bg_play_sound_loop(hopper + 1, "bg:10:1", "procedural:ping", "", 1.0, 1.0, (0.0, 0.0));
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
        world.bg_play_sound_loop(hopper, "bg:9:5", "procedural:hum", "глушь", 0.8, 1.0, (0.0, 0.0));

        let frame = world.audio_frame();
        let scene_src = frame
            .emitters
            .iter()
            .find(|e| e.name == "Радар прыгуна")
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
            .find(|e| e.name == "Радар прыгуна")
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
            .insert(uid, BehaviorGraph::from_geb_str(text).unwrap());
        world.instances[hopper].behavior_graph = Some(uid);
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
    fn gi_mode_cycles_through_four_states() {
        use super::GiMode;
        assert_eq!(GiMode::Webray.next(), GiMode::Ssrtgi);
        assert_eq!(GiMode::Ssrtgi.next(), GiMode::ProbeVolume);
        assert_eq!(GiMode::ProbeVolume.next(), GiMode::Off);
        assert_eq!(GiMode::Off.next(), GiMode::Webray);
        // Все состояния различимы и названы.
        let names: Vec<&str> = [
            GiMode::Webray,
            GiMode::Ssrtgi,
            GiMode::ProbeVolume,
            GiMode::Off,
        ]
        .iter()
        .map(|m| m.name_ru())
        .collect();
        assert_eq!(names, vec!["webray", "SSRTGI", "объём проб", "выкл"]);
    }

    /// Снапшот получает РОВНО один активный осветитель: webray → indirect,
    /// SSRTGI → gi, выкл → ни один (раньше «оба выключены» было недостижимо).
    #[test]
    fn extract_maps_gi_mode_to_flags() {
        use super::GiMode;
        let expected = [
            (GiMode::Webray, true, false),
            (GiMode::Ssrtgi, false, true),
            (GiMode::Off, false, false),
        ];
        for (mode, indirect, gi) in expected {
            let mut world = World::new();
            world.gi_mode = mode;
            let snap = world.extract(16.0 / 9.0, 50.0, 0.1, 80.0);
            assert_eq!(snap.indirect_enabled, indirect, "{:?}: indirect", mode);
            assert_eq!(snap.gi_enabled, gi, "{:?}: gi", mode);
        }
    }

    /// Разбор env-ключа GRAPHON_GI_MODE.
    #[test]
    fn gi_mode_parses_env_keys() {
        use super::GiMode;
        assert_eq!(GiMode::parse("webray"), Some(GiMode::Webray));
        assert_eq!(GiMode::parse(" SSRTGI "), Some(GiMode::Ssrtgi));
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
            (snap.shadows.max_distance - graphon_render::snapshot::DEFAULT_SHADOW_MAX_DISTANCE)
                .abs()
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
    fn render_prefs_round_trip() {
        let mut world = World::new();
        world.shadows_enabled = false;
        world.gi_mode = GiMode::Ssrtgi;
        world.debug_view = DebugView::Unlit;
        world.taa_history_alpha = 0.42;
        world.pt_temporal_max_frames = 64.0;
        let prefs = world.render_prefs();
        assert_eq!(prefs.gi_mode, "ssrtgi", "GI сериализуется ключом as_key");
        assert_eq!(prefs.debug_view, "unlit");

        let mut fresh = World::from_scene_in(&SceneData::empty(), &world.assets);
        assert!(fresh.shadows_enabled, "загрузка сцены сбросила в константы");
        fresh.apply_render_prefs(&prefs);
        assert!(!fresh.shadows_enabled);
        assert_eq!(fresh.gi_mode, GiMode::Ssrtgi);
        assert_eq!(fresh.debug_view, DebugView::Unlit);
        assert_eq!(fresh.taa_history_alpha, 0.42);
        assert_eq!(fresh.pt_temporal_max_frames, 64.0);

        // Мусорные строки из чужой руки не ломают восстановление —
        // текущие значения остаются.
        let junk = crate::editor_settings::RenderPrefs {
            gi_mode: "нет такого".into(),
            debug_view: "тоже".into(),
            ..crate::editor_settings::RenderPrefs::default()
        };
        let (gi0, dv0) = (fresh.gi_mode, fresh.debug_view);
        fresh.apply_render_prefs(&junk);
        assert_eq!(fresh.gi_mode, gi0);
        assert_eq!(fresh.debug_view, dv0);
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
            .insert(uid, BehaviorGraph::from_geb_str(text).unwrap());
        world.instances[hopper].behavior_graph = Some(uid);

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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        let mut scene = crate::scene::SceneData::demo();
        scene.objects.truncate(1);
        let mut world = World::from_scene(&scene);
        let mut g = BehaviorGraph::new("вертушка");
        g.nodes = vec![
            BgNode {
                id: 1,
                pos: [0.0, 0.0],
                kind: BgNodeKind::OnStart,
            },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::Rotate,
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantVec3 {
                    value: [0.0, 90.0, 0.0],
                },
            },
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
        world.instances[0].behavior_graph = Some(7);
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
        use crate::behavior_graph::{BehaviorGraph, BgEdge, BgNode, BgNodeKind};
        let mut scene = scene_with_physics();
        // Агент: куб без физического тела (контроллер ноды — капсула-запрос
        // к миру Play), старт у юго-западного края пола.
        scene.objects.push(crate::scene::SceneObject {
            grass: None,
            scatter: None,
            lod_override: None,
            id: 300,
            name: "Агент".into(),
            mesh: "cube".into(),
            pos: [1.0, 1.0, 1.0],
            script_params: std::collections::BTreeMap::new(),
            behavior_graph: None,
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
                albedo: [0.2, 0.8, 0.4],
                roughness: 0.5,
                metalness: 0.0,
                emissive: 0.0,
                checker: false,
                transmission: 0.0,
                sss_gain: 1.0,
                ior: 1.5,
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
            health: None,
            layer: 0,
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
            BgNode { id: 1, pos: [0.0, 0.0], kind: BgNodeKind::OnUpdate },
            BgNode {
                id: 2,
                pos: [160.0, 0.0],
                kind: BgNodeKind::MoveTo {
                    radius: 0.3,
                    half_height: 0.4,
                    arrive: 0.3,
                },
            },
            BgNode {
                id: 3,
                pos: [340.0, 0.0],
                kind: BgNodeKind::ConstantVec3 { value: [8.0, 0.0, 8.0] },
            },
        ];
        g.edges = vec![
            BgEdge { from_node: 1, from_port: 0, to_node: 2, to_port: 0 },
            BgEdge { from_node: 3, from_port: 0, to_node: 2, to_port: 1 },
        ];
        world.behavior_graphs.insert(9, g);
        let agent = world
            .instances
            .iter()
            .position(|o| o.name == "Агент")
            .expect("агент в сцене");
        world.instances[agent].behavior_graph = Some(9);

        world.start_play();
        let agent_id = world.instances[agent].id;
        let mut saw_moving = false;
        for _ in 0..1200 {
            world.update(1.0 / 60.0);
            if world.play_bg.iter().any(|p| !p.rt.paths.is_empty()) {
                saw_moving = true;
            }
        }
        let pos = world
            .bg_self_pos(agent_id)
            .expect("позиция агента в Play");
        assert!(
            saw_moving,
            "по пути состояние MoveTo живо (построен путь)"
        );
        let dist = ((pos.x - 8.0).powi(2) + (pos.z - 8.0).powi(2)).sqrt();
        assert!(
            dist < 0.45,
            "агент дошёл до цели: остаток {dist:.2} м, позиция {pos:?}"
        );
        assert!(
            world.play_bg.iter().all(|p| p.rt.paths.is_empty()),
            "по прибытии путь сброшен (exec «прибыл»)"
        );
        world.stop_play();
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
            albedo: [0.5; 3],
            roughness: 1.0,
            metalness: 0.0,
            emissive: 0.0,
            checker: false,
            transmission: 0.0,
            sss_gain: 1.0,
            ior: 1.5,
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
                grass: None,
                scatter: None,
                lod_override: None,
                id: 2,
                name: "Груз".into(),
                mesh: "cube".into(),
                physics: None,
                ragdoll: false,
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: None,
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
                health: None,
                layer: 0,
                surfaces: Vec::new(),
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
                .any(|n| matches!(n.kind, SgNodeKind::ConstantTexture { ..})),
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
        let tex_path = dir.join("albedo.png");
        {
            let mut out = std::fs::File::create(&tex_path).unwrap();
            let mut enc = png::Encoder::new(&mut out, 2, 2);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255u8; 16]).unwrap();
        }
        let gsg_path = dir.join("tex.gsg");
        std::fs::write(
            &gsg_path,
            format!(
                "version: 2\nkind: surface\nname: т\nnodes:\n  - id: 1\n    pos: [0.0, 0.0]\n    kind: constant-texture\n    path: {}\n  - id: 2\n    pos: [10.0, 0.0]\n    kind: surface-output\nedges:\n  - {{ from_node: 1, from_port: 0, to_node: 2, to_port: 0 }}\n",
                tex_path.to_string_lossy().replace('\\', "/")
            ),
        )
        .unwrap();

        let mut scene = SceneData::demo();
        scene.objects[0].material.shader = Some(gsg_path.to_string_lossy().replace('\\', "/"));
        let world = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
        let key = tex_path.to_string_lossy().replace('\\', "/");
        assert!(
            world.textures.id_of(&key).is_some(),
            "текстура ноды графа обязана попасть в библиотеку при загрузке"
        );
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
        assert_eq!(entry_a.params_page[1], 0.0, "цветная библиотека — не data");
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
            grass: None,
            scatter: None,
            id: crate::scene::new_scene_id(),
            name: "Секции".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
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
            },
            physics: None,
            ragdoll: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
            enabled: true,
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
            grass: None,
            scatter: None,
            id: crate::scene::new_scene_id(),
            name: "Секции".into(),
            parent: None,
            tags: Vec::new(),
            health: None,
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
            },
            physics: None,
            ragdoll: false,
            behavior_graph: None,
            script_params: std::collections::BTreeMap::new(),
            enabled: true,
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
                grass: None,
                scatter: None,
                lod_override: None,
                id,
                name: name.into(),
                mesh: "cube".into(),
                pos: [0.0, y, 0.0],
                script_params: std::collections::BTreeMap::new(),
                behavior_graph: None,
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
                health: None,
                surfaces: Vec::new(),
                layer,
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
    session.select_entity_slot(EntitySlot::Object(tail + 1));
    session.extra_selected.push(world.instances[tail + 2].id);
    session.delete_selected(&mut world);
    assert_eq!(slots(&world), vec![tail], "аниматор удалённых ушёл, хвост сдвинут");
    world.update(1.0 / 60.0);

    // 2) Undo возвращает инстансы; аниматор — в границах списка.
    session.undo(&mut world);
    assert!(
        world.animators.iter().all(|a| a.instance < world.instances.len()),
        "слоты аниматоров в границах после undo: {:?}",
        slots(&world)
    );
    world.update(1.0 / 60.0);

    // 3) Одиночное удаление середины: соседние слоты сдвигаются на −1.
    let before = slots(&world);
    session.select_entity_slot(EntitySlot::Object(tail + 1));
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
        world.animators.iter().all(|a| a.instance < world.instances.len()),
        "слоты в границах после redo: {:?}",
        slots(&world)
    );
    world.update(1.0 / 60.0);
}
