//! Тесты конверсии glTF→.gem: сайдкар, LOD-группы, gskel, покраска (этап R1: механический вынос без изменения логики).

    use super::*;
    use std::path::Path;

    /// Корень репозитория (CWD тестов = crates/graphon_app).
    fn repo_path(rel: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .join(rel)
    }

    /// Конверсия + повторная загрузка: первый проход пишет .gem/.gesk и
    /// отпечаток, второй читает из .gem (Blender/gltf-парс не нужен).
    /// Sidecar `.anim.yaml` вшивает события в клипы по имени (этап 31b).
    #[test]
    fn sidecar_events_merge_into_clips() {
        let dir = std::env::temp_dir().join(format!("ge_sidecar_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "clips:\n  Run:\n    - { name: шаг, t: 0.25, t_end: 0.4, custom: foot.wav }\n    - { name: прыжок, t: 1.0 }\n  Idle:\n    - { name: blink, t: 2.0, custom: eye.wav }\n",
        )
        .unwrap();

        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let mut clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let empty_skeleton = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mods = apply_event_sidecar(&source, &empty_skeleton, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].events.len(), 2);
        assert_eq!(clips[0].events[0].name, "шаг");
        assert_eq!(clips[0].events[0].custom, "foot.wav");
        assert!((clips[0].events[0].t_end - 0.4).abs() < 1e-6);
        // t_end отсутствует → равен t.
        assert!((clips[1].events[0].t_end - 2.0).abs() < 1e-6);

        // Нет sidecar — no-op (клипы не тронуты).
        let other = dir.join("other.glb");
        std::fs::write(&other, b"stub").unwrap();
        let mut bare = vec![mk("Run", 3.0)];
        apply_event_sidecar(&other, &empty_skeleton, &mut bare);
        assert!(bare[0].events.is_empty());

        // Секция aim: имена джойнтов резолвятся по скелету; неизвестные
        // warned-ом пропускаются.
        let with_aim = dir.join("aimer.glb");
        std::fs::write(&with_aim, b"stub").unwrap();
        std::fs::write(
            dir.join("aimer.anim.yaml"),
            "aim:\n  chain: [spine, head, nope]\n  forward: [0, 0, -1]\n  fade_in: 2.5\n",
        )
        .unwrap();
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![-1, 0],
            names: vec!["spine".into(), "head".into()],
            rest_local: vec![Default::default(); 2],
            inverse_binds: vec![glam::Mat4::IDENTITY; 2],
        };
        let mut c = vec![mk("Run", 3.0)];
        let mods = apply_event_sidecar(&with_aim, &skel, &mut c);
        assert_eq!(mods.len(), 1);
        assert_eq!(mods[0].chain(), &[0u16, 1][..]); // «nope» отброшен
        assert!(matches!(
            mods[0],
            graphon_render::pose_mod::PoseModifier::Aim(_)
        ));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Секции ik/feet_lock: цепочки резолвятся по скелету, поля читаются
    /// (32b).
    #[test]
    fn sidecar_ik_and_feet_lock_parse() {
        let dir = std::env::temp_dir().join(format!("ge_ik_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("walker.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("walker.anim.yaml"),
            "ik:\n  - chain: [hand_a, hand_b, nope]\n    pole: [0, 1, 0]\nfeet_lock:\n  - chain: [leg_a, leg_b]\n    contact: \"шаг\"\n    floor_offset: 0.09\n",
        )
        .unwrap();
        let skel = graphon_render::anim::Skeleton {
            name: "walker".into(),
            parents: vec![-1, 0, 1, 2],
            names: vec![
                "hand_a".into(),
                "hand_b".into(),
                "leg_a".into(),
                "leg_b".into(),
            ],
            rest_local: vec![Default::default(); 4],
            inverse_binds: vec![glam::Mat4::IDENTITY; 4],
        };
        let mut clips = vec![];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert_eq!(mods.len(), 2);
        assert!(matches!(
            &mods[0],
            graphon_render::pose_mod::PoseModifier::TwoBoneIk(k)
                if k.chain == vec![0, 1] && k.pole_world == Some(glam::Vec3::Y)
        ));
        assert!(matches!(
            &mods[1],
            graphon_render::pose_mod::PoseModifier::FeetLock(f)
                if f.chain == vec![2, 3]
                    && f.contact_event == "шаг"
                    && (f.floor_offset - 0.09).abs() < 1e-6
        ));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Секции-монтажи из sidecar (51a): резолв клипов/next по именам,
    /// дефолт конца — длительность клипа, битые записи пропускаются с
    /// сохранением индексов реестра.
    #[test]
    fn sidecar_sections_resolve_names_and_defaults() {
        let dir = std::env::temp_dir().join(format!("ge_sect_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "sections:\n  - { name: вход, clip: Attack, start: 0.0, end: 0.6, next: удар }\n  - { name: удар, clip: Attack, start: 0.8 }\n  - { name: битый, clip: Может vanish, start: 0.0 }\n  - { name: вывернуто, clip: Attack, start: 2.0, end: 1.0, next: вход }\n  - { name: луп, clip: Attack, start: 0.2, end: 0.5, next: нет таковой }\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let clips = vec![mk("Attack", 2.0)];
        let sections = load_sections_sidecar(&source, &clips);
        // Битое имя/вывернутое окно/битый next-имя: выходят из реестра, но
        // слоты их съедаются — индексы живых не разъехались.
        assert_eq!(sections.len(), 3, "{sections:?}");
        assert_eq!(sections[0].name, "вход");
        assert_eq!(sections[0].clip, 0);
        assert!((sections[0].start - 0.0).abs() < 1e-6);
        assert!((sections[0].end - 0.6).abs() < 1e-6);
        assert_eq!(sections[0].next, Some(1), "next по имени → «удар»");
        // «удар»: нет end — дефолт до конца клипа (2.0).
        assert_eq!(sections[1].name, "удар");
        assert!((sections[1].end - 2.0).abs() < 1e-6);
        assert_eq!(sections[1].next, None);
        // «луп»: битая цепочка next отсечена.
        assert_eq!(sections[2].name, "луп");
        assert_eq!(sections[2].next, None);

        // Нет секций в sidecar — пусто.
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Attack]\n").unwrap();
        assert!(load_sections_sidecar(&source, &clips).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Теги клипов из sidecar (51b): резолв клипов по именам (регистр не
    /// важен), битые записи пропускаются, пусто — размер по клипам.
    #[test]
    fn sidecar_tags_resolve_names() {
        let dir = std::env::temp_dir().join(format!("ge_tags_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "tags:\n  run: [run, rifle]\n  ЗАСЕХ: []\n  никогда: [нельзя]\n  Idle:\n    - покой\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let tags = load_tags_sidecar(&source, &clips);
        assert_eq!(tags.len(), 2, "выровнен по клипам: {tags:?}");
        assert_eq!(tags[0].len(), 2);
        assert_eq!(tags[0][1], "rifle");
        assert_eq!(tags[1], vec!["покой".to_string()], "сценарный список");

        // Нет тегов в sidecar — пусто (размер пустой, не по клипам).
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Run]\n").unwrap();
        assert!(load_tags_sidecar(&source, &clips).is_empty());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Список root_motion: флаги ставятся только названным клипам (32c).
    #[test]
    fn sidecar_root_motion_flag() {
        let dir = std::env::temp_dir().join(format!("ge_rm_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(dir.join("hero.anim.yaml"), "root_motion: [Run]\n").unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Run", 3.0), mk("Idle", 2.0)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert!(clips[0].root_motion);
        assert!(!clips[1].root_motion);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.bspace.yaml`: оси/сэмплы/имена клипов по индексам, битые
    /// имена пропускаются (32d).
    #[test]
    fn sidecar_bspace_parse() {
        let dir = std::env::temp_dir().join(format!("ge_bs_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.bspace.yaml"),
            "auto_speed: true\naxes:\n  - { name: Speed, min: 0, max: 600 }\nsamples:\n  - { clip: Idle, values: [0] }\n  - { clip: НетТакого, values: [300] }\n  - { clip: Run, values: [400] }\n",
        )
        .unwrap();
        let clips = vec![
            graphon_render::anim::Clip {
                name: "Idle".into(),
                duration: 2.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
            graphon_render::anim::Clip {
                name: "Run".into(),
                duration: 1.0,
                channels: vec![],
                events: vec![],
                root_motion: false,
                curves: Vec::new(),
                sync_group: None,
            },
        ];
        let space = load_bspace_sidecar(&source, &clips).expect("спейс прочитан");
        assert_eq!(space.name, "hero"); // имя по умолчанию — stem источника
        assert!(space.auto_speed);
        assert_eq!(space.axes[0].name, "Speed");
        // «НетТакого» отброшен, индексы — по списку клипов.
        assert_eq!(space.samples.len(), 2);
        assert_eq!(space.samples[0].clip, 0);
        assert_eq!(space.samples[1].clip, 1);
        assert!((space.samples[1].values[0] - 400.0).abs() < 1e-6);

        // Нет файла — None.
        assert!(load_bspace_sidecar(&dir.join("other.glb"), &clips).is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.anim.yaml`: sync-группы (51f) — клип → имя часов мира;
    /// клип вне списка остаётся без группы.
    #[test]
    fn sidecar_sync_groups_mapping() {
        let dir = std::env::temp_dir().join(format!("ge_sg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "sync_groups:\n  Run: локомоция\n  Walk: локомоция\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: Vec::new(),
            sync_group: None,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Run", 1.0), mk("Idle", 2.0), mk("Walk", 0.5)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].sync_group.as_deref(), Some("локомоция"));
        assert_eq!(clips[1].sync_group, None, "Idle вне списка — без часов");
        assert_eq!(clips[2].sync_group.as_deref(), Some("локомоция"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.bspace.yaml`: sync_group спейса (51f) — опционально.
    #[test]
    fn sidecar_bspace_sync_group() {
        let dir = std::env::temp_dir().join(format!("ge_bsg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.bspace.yaml"),
            "sync_group: локомоция\naxes:\n  - { name: Speed, min: 0, max: 600 }\nsamples:\n  - { clip: Run, values: [400] }\n",
        )
        .unwrap();
        let clips = vec![graphon_render::anim::Clip {
            name: "Run".into(),
            duration: 1.0,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: vec![],
            sync_group: None,
        }];
        let space = load_bspace_sidecar(&source, &clips).expect("спейс прочитан");
        assert_eq!(space.sync_group.as_deref(), Some("локомоция"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar `.anim.yaml`: кривые параметров (51g) — клип → {имя →
    /// ключи (t, v)}; треки значений попадают в клип для шины anim_curves.
    #[test]
    fn sidecar_curves_parse() {
        let dir = std::env::temp_dir().join(format!("ge_cv_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        std::fs::write(
            dir.join("hero.anim.yaml"),
            "curves:\n  Attack:\n    хитбокс:\n      - { t: 0.0, v: 0.0 }\n      - { t: 1.4, v: 1.0 }\n      - { t: 2.0, v: 0.0 }\n",
        )
        .unwrap();
        let mk = |name: &str, duration: f32| graphon_render::anim::Clip {
            name: name.into(),
            duration,
            channels: vec![],
            events: vec![],
            root_motion: false,
            curves: vec![],
            sync_group: None,
        };
        let skel = graphon_render::anim::Skeleton {
            name: "hero".into(),
            parents: vec![],
            names: vec![],
            rest_local: vec![],
            inverse_binds: vec![],
        };
        let mut clips = vec![mk("Attack", 2.0), mk("Idle", 1.0)];
        let mods = apply_event_sidecar(&source, &skel, &mut clips);
        assert!(mods.is_empty());
        assert_eq!(clips[0].curves.len(), 1);
        let c = &clips[0].curves[0];
        assert_eq!(c.name, "хитбокс");
        assert_eq!(c.times, vec![0.0, 1.4, 2.0]);
        assert_eq!(c.values, vec![0.0, 1.0, 0.0]);
        assert!(clips[1].curves.is_empty(), "Idle без кривых");
        // Сэмпла клипа: пик в 1.4 — линейная интерполяция сэмплера.
        assert!((clips[0].curve_at("хитбокс", 1.4) - 1.0).abs() < 1e-6);
        assert!(
            (clips[0].curve_at("хитбокс", 0.7) - 0.5).abs() < 1e-6,
            "полувыход"
        );
        assert!(
            (clips[0].curve_at("нет такой", 0.5) - 0.0).abs() < 1e-6,
            "нет кривой — 0"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Метрика 32e: fox .gesk — квантование ротаций (и +30 Гц) против f32.
    #[test]
    fn gesk_quantization_shrinks_fox() {
        let source = repo_path("assets/meshes/fox.glb");
        if !source.is_file() {
            return;
        }
        let (_, skin, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();
        if skin.clips.is_empty() {
            return;
        }
        let raw =
            graphon_render::gem::write_skeleton_bytes_raw(&skin.skeleton, &skin.clips).unwrap();
        let quant = graphon_render::gem::write_skeleton_bytes(&skin.skeleton, &skin.clips).unwrap();
        let reduced: Vec<_> = skin.clips.iter().map(|c| c.resampled(30.0)).collect();
        let both = graphon_render::gem::write_skeleton_bytes(&skin.skeleton, &reduced).unwrap();
        let (pq, pb) = (
            quant.len() as f64 / raw.len() as f64,
            both.len() as f64 / raw.len() as f64,
        );
        eprintln!(
            "метрика 32e fox .gesk: f32 {} Б → окт16 {} Б ({:.1}%), +30 Гц {} Б ({:.1}%)",
            raw.len(),
            quant.len(),
            pq * 100.0,
            both.len(),
            pb * 100.0
        );
        assert!(pq < 0.70, "квантование дало {pq:.2} — ждали хотя бы −30 %");
        assert!(pb < 0.75, "квантование+редукция дали {pb:.2}");
    }

    #[test]
    fn fox_load_via_gem_round_trip() {
        let source = repo_path("assets/meshes/fox.glb");
        if !source.is_file() {
            return;
        }
        // Эталон — прямой glTF-импорт.
        let (cpu_ref, skin_ref, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();

        let lm = load_via_gem(&source, &source, Some("fox1")).expect("конверсия");
        assert_eq!(lm.cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        let skin = lm.skin.expect("скин в runtime-.gem");
        assert_eq!(skin.skeleton.num_joints(), skin_ref.skeleton.num_joints());
        assert_eq!(skin.clips.len(), skin_ref.clips.len());

        // Свежий gem больше не конвертирует: файл читается напрямую.
        let gem_path =
            fresh_gem_path(&source, &source, "fox1").expect("gem свежий после конверсии");
        assert!(gem_path.is_file());
        let lm2 = load_gem_full(&gem_path).expect("gem читается");
        assert_eq!(lm2.cpu.vertices.len(), cpu_ref.vertices.len());
        assert_eq!(lm2.skin.expect("скин").clips.len(), 3);

        // Диспетчер world.rs даёт тот же контент по обычной ссылке.
        let r#ref = format!("file:{}#fox1", source.display());
        let (name, loaded) = crate::world::load_file_mesh_full(&r#ref).expect("диспетчер");
        assert_eq!(name, r#ref);
        assert_eq!(loaded.cpu.indices, cpu_ref.indices);
        assert_eq!(loaded.skin.expect("скин").skeleton.num_joints(), 24);
    }

    /// Статичный glTF тоже идёт через .gem (без .gesk — скина нет).
    #[test]
    fn crystal_load_via_gem_static() {
        let source = repo_path("assets/meshes/crystal.gltf");
        if !source.is_file() {
            return;
        }
        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert!(lm.skin.is_none(), "у кристалла нет скина");
        let (cpu_ref, _, _) = crate::gltf::load_gltf_mesh(source.to_str().unwrap(), None).unwrap();
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some());
    }

    /// Настройки импорта (18a): смена настроек устаревает runtime-.gem и
    /// конверсия применяется заново (масштаб вершин, переворот V).
    /// k-OBB (прокси GI/PT): .blend дерева проходит полный путь диспетчера
    /// (тот же, что дроп в сцену) и replace_full выводит коробки из
    /// запечённого TriBvh: 10277 треуг. → кап MAX_K_OBB. Регрессия цепочки
    /// source → runtime-.gem → bvh → obb_k на реальном ассете репозитория.
    #[test]
    fn tree_blend_loads_with_k_obb_proxies() {
        let source = repo_path("assets/test_opasity/tree.blend");
        if !source.is_file() {
            return;
        }
        let (_, lm) = crate::world::load_file_mesh_full(&format!(
            "file:{}#Anomaly_tree_01_LOD0",
            source.display()
        ))
        .expect("загрузка дерева");
        assert!(lm.bvh.is_some(), "BVH из runtime-.gem обязан приехать");
        let mut lib = graphon_render::mesh::MeshLibrary::procedural();
        let id = lib.push("tree".into(), lm.cpu.clone());
        assert!(lib.replace_full(
            id,
            lm.cpu,
            lm.skin,
            lm.morphs,
            lm.bvh,
            lm.surfaces,
            lm.lods,
            lm.cols,
        ));
        assert_eq!(
            lib.asset(id).obb_k.len(),
            graphon_render::mesh::MAX_K_OBB,
            "10277 треуг. → кап 8 коробок"
        );
    }

    #[test]
    fn settings_change_triggers_reconvert() {
        // Копия в песочницу: тест не трогает .meta репозитория.
        let dir = std::env::temp_dir().join(format!("ge_gem_settings_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = repo_path("assets/meshes/crystal.gltf");
        let bin = repo_path("assets/meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return;
        }
        std::fs::copy(&src, dir.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, dir.join("crystal.bin")).unwrap();
        let source = dir.join("crystal.gltf");

        let (cpu_ref, _, _) = crate::gltf::load_gltf_mesh(source.to_str().unwrap(), None).unwrap();
        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert_eq!(lm.cpu.indices, cpu_ref.indices, "дефолт: без изменений");
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "runtime свежий"
        );

        // Масштаб ×2: старый runtime больше не свеж, переконверсия применяет.
        assert!(asset_ids::set_settings(
            &source,
            &asset_ids::ImportSettings {
                scale: 2.0,
                flip_uv_v: false,
                smooth_normals: false
            }
        ));
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_none(),
            "настройки устарели"
        );
        let scaled = load_via_gem(&source, &source, None).expect("переконверсия");
        assert_eq!(scaled.cpu.vertices.len(), cpu_ref.vertices.len());
        for (a, b) in scaled.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[0] - b[0] * 2.0).abs() < 1e-5, "{a:?} vs {b:?}");
            assert!((a[7] - b[7]).abs() < 1e-6, "V не тронут без flip");
        }
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "снова свежий"
        );

        // Переворот V: v' = 1 − v, без переконверсии геометрии позиций.
        assert!(asset_ids::set_settings(
            &source,
            &asset_ids::ImportSettings {
                scale: 2.0,
                flip_uv_v: true,
                smooth_normals: false
            }
        ));
        let flipped = load_via_gem(&source, &source, None).expect("переконверсия 2");
        for (a, b) in flipped.cpu.vertices.iter().zip(&cpu_ref.vertices) {
            assert!((a[7] - (1.0 - b[7])).abs() < 1e-6, "{a:?} vs {b:?}");
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Отсутствующий source без runtime (uids.map-записи и .gem) — внятная
    /// ошибка, а не паника. Б1: сам source в билге может отсутствовать —
    /// тогда нужны uids.map + runtime-.gem (см. runtime_only_gem_loads_without_source).
    #[test]
    fn missing_source_is_error() {
        let err = load_via_gem(
            Path::new("нет_такого.gltf"),
            Path::new("нет_такого.gltf"),
            None,
        )
        .unwrap_err();
        assert!(err.contains("источника"), "{err}");
        assert!(err.contains("uids.map"), "{err}");
    }

    /// П2: mtime/размер разъехались (переписали тем же контентом позже) —
    /// конверсия остаётся свежей по хэшу контента, переконверсии нет.
    #[test]
    fn fresh_survives_mtime_drift_with_same_content() {
        let dir = std::env::temp_dir().join(format!("ge_gem_drift_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = repo_path("assets/meshes/crystal.gltf");
        let bin = repo_path("assets/meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return;
        }
        std::fs::copy(&src, dir.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, dir.join("crystal.bin")).unwrap();
        let source = dir.join("crystal.gltf");
        load_via_gem(&source, &source, None).expect("конверсия");
        assert!(fresh_gem_path(&source, &source, "Crystal").is_some());

        // Тот же контент, новый mtime: быстрый путь mtime+size промахнулся
        // бы — хэш оставляет runtime свежим.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        let bytes = std::fs::read(&source).unwrap();
        std::fs::write(&source, &bytes).unwrap();
        assert!(
            fresh_gem_path(&source, &source, "Crystal").is_some(),
            "хэш контента спас свежесть"
        );

        // А реальная правка свежесть роняет, как и раньше.
        std::thread::sleep(std::time::Duration::from_millis(1100));
        std::fs::write(&source, b"broken glTF").unwrap();
        assert!(fresh_gem_path(&source, &source, "Crystal").is_none());

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Sidecar-покраска в конверсии (П5а): без sidecar — белый фон;
    /// появление `.paint` роняет свежесть и перекрашивает runtime;
    /// удаление sidecar возвращает белый. Правка пользовательских данных
    /// переживает реимппорт source — в этом смысл sidecar.
    #[test]
    fn paint_sidecar_recolors_runtime() {
        let dir = std::env::temp_dir().join(format!("ge_gem_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let src = repo_path("assets/meshes/crystal.gltf");
        let bin = repo_path("assets/meshes/crystal.bin");
        if !src.is_file() || !bin.is_file() {
            return;
        }
        std::fs::copy(&src, dir.join("crystal.gltf")).unwrap();
        std::fs::copy(&bin, dir.join("crystal.bin")).unwrap();
        let source = dir.join("crystal.gltf");

        let lm = load_via_gem(&source, &source, None).expect("конверсия");
        assert_eq!(
            lm.cpu.vertices[0][12..16],
            graphon_render::mesh::VERTEX_COLOR_WHITE
        );
        let count = lm.cpu.vertices.len();

        // Появление sidecar: свежесть роняется до перекраски, потом
        // конверсия с покраской — бит-в-бит цвета на всех вершинах.
        let color = [1.0f32, 0.0, 0.25, 1.0];
        let mut set = PaintSet::new();
        set.set_levels("Crystal", vec![vec![color; count]]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();
        assert!(fresh_gem_path(&source, &source, "Crystal").is_none());
        let painted = load_via_gem(&source, &source, None).expect("перекраска");
        for v in &painted.cpu.vertices {
            assert_eq!(v[12..16], color, "sidecar поверх COLOR_0");
        }

        // Удаление sidecar: runtime снова белый (исчезновение покраски —
        // тоже изменение sidecar).
        std::fs::remove_file(paint::paint_sidecar_path(&source)).unwrap();
        let lm3 = load_via_gem(&source, &source, None).expect("возврат");
        assert_eq!(
            lm3.cpu.vertices[0][12..16],
            graphon_render::mesh::VERTEX_COLOR_WHITE
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Покраска на РОДНОМ .gem (П5c): sidecar `<gem>.paint` ложится на
    /// чтение (ключ — имя header'а), рестарт перекрашивает; без sidecar —
    /// чистый файл; данные чужой геометрии — warn и белый.
    #[test]
    fn paint_sidecar_applies_on_native_gem_load() {
        use graphon_render::mesh::{CpuMesh, VERTEX_COLOR_WHITE};
        use graphon_render::{gem, paint as gp};

        let dir = std::env::temp_dir().join(format!("ge_gem_native_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let cpu = CpuMesh {
            vertices: (0..4usize)
                .map(|i| {
                    let mut v = [0.0f32; 16];
                    v[..11].copy_from_slice(&[
                        i as f32, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
                    ]);
                    v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
                    v
                })
                .collect(),
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let path = dir.join("статик.gem");
        gem::write_mesh(&path, "Потолочная_плита", &cpu, &[], None, None).expect("write");

        // Без sidecar — белый.
        let lm = load_gem_full(&path).expect("load");
        assert_eq!(lm.cpu.vertices[0][12..16], VERTEX_COLOR_WHITE);

        // Sidecar с полной историей (кисть пишет всю вершину целиком):
        // перекрашен при загрузке — рестарт не теряет покраску.
        let color = [0.9f32, 0.1, 0.5, 1.0];
        let mut set = gp::PaintSet::new();
        set.set_level("Потолочная_плита", 0, vec![color; 4]);
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();
        let lm2 = load_gem_full(&path).expect("load painted");
        for v in &lm2.cpu.vertices {
            assert_eq!(v[12..16], color, "sidecar на чтении .gem");
        }

        // Sidecar от другой геометрии (2 цвета на 4 вершины): warn, файл
        // остаётся непокрашенным — загрузка не роняется.
        let mut junk = gp::PaintSet::new();
        junk.set_level("Потолочная_плита", 0, vec![color; 2]);
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &junk).unwrap();
        let lm3 = load_gem_full(&path).expect("load mismatch");
        assert_eq!(lm3.cpu.vertices[0][12..16], VERTEX_COLOR_WHITE);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// П5d: родной `.gem` с LOD-блоками — sidecar-уровень 0 красит cpu,
    /// уровни 1.. красят LOD-блоки файла; разбивка уровней (indices КОЛИЧ.)
    /// честно сохраняется — покраска вершинного цвета не меняет
    /// геометрию/индексы/LOD-диапазоны.
    #[test]
    fn paint_sidecar_lod_levels_on_native_gem_load() {
        use graphon_render::mesh::{CpuMesh, MeshSurface, VERTEX_COLOR_WHITE};
        use graphon_render::{gem, paint as gp};

        let dir = std::env::temp_dir().join(format!("ge_gem_lod_paint_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let vertex = |x: f32| {
            let mut v = [0.0f32; 16];
            v[0] = x;
            v[..11].copy_from_slice(&[x, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
            v[12..16].copy_from_slice(&VERTEX_COLOR_WHITE);
            v
        };
        let cpu = CpuMesh {
            vertices: vec![vertex(0.0), vertex(1.0), vertex(2.0), vertex(3.0)],
            indices: vec![0, 1, 2, 0, 2, 3],
        };
        let lod1 = CpuMesh {
            vertices: vec![vertex(0.0), vertex(1.5), vertex(3.0)],
            indices: vec![0, 1, 2],
        };
        let path = dir.join("мост.gem");
        let lod_src = gem::GemLodSource {
            cpu: &lod1,
            surfaces: &[MeshSurface {
                name: "плита".into(),
                first_index: 0,
                index_count: 3,
            }],
        };
        gem::write_mesh_full(&path, "Мост", &cpu, &[], &[lod_src], None, None, &[])
            .expect("write с LOD");

        // Sidecar: уровень 0 (4 цвета) + уровень 1 (3 цвета), подряд.
        let base_color = [1.0f32, 0.0, 0.0, 1.0];
        let lod_color = [0.0f32, 0.2, 1.0, 1.0];
        let mut set = gp::PaintSet::new();
        assert!(set.set_level("Мост", 0, vec![base_color; 4]));
        assert!(set.set_level("Мост", 1, vec![lod_color; 3]));
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();

        let lm = load_gem_full(&path).expect("load");
        assert_eq!(lm.lods.len(), 1, "LOD-блок файла загружен");
        for v in &lm.cpu.vertices {
            assert_eq!(v[12..16], base_color, "level 0 → cpu");
        }
        for v in &lm.lods[0].cpu.vertices {
            assert_eq!(v[12..16], lod_color, "level 1 → LOD-блок");
        }
        // Разбивка уровней не сломана покраской.
        assert_eq!(lm.cpu.indices.len(), 6);
        assert_eq!(lm.lods[0].cpu.indices.len(), 3);

        // Уровень 2 в sidecar при одном LOD-блоке файла — лишний уровень
        // хранится, но loading не заводит несуществующего уровня геометрии.
        assert!(set.set_level("Мост", 2, vec![lod_color; 3]));
        gp::write_paint_sidecar(&gp::paint_sidecar_path(&path), &set).unwrap();
        let lm2 = load_gem_full(&path).expect("load второй раз");
        assert_eq!(lm2.lods.len(), 1, "лишнего уровня не заводится");
        for v in &lm2.cpu.vertices {
            assert_eq!(v[12..16], base_color);
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Экспорт в первоклассные ассеты (16c): fox из временной папки →
    /// fox.gem + fox.gesk рядом; загрузка даёт тот же скин, повторный
    /// экспорт перезаписывает канонические имена без мусора.
    #[test]
    fn export_source_gems_fox() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gem_export_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        assert_eq!(items.len(), 1, "один меш — один .gem");
        assert_eq!(items[0].path, dir.join("fox.gem"));
        assert!(dir.join("fox.gesk").is_file(), "скелет рядом");

        // Загруженный первоклассный .gem эквивалентен прямому glTF-импорту.
        let lm = load_gem_full(&items[0].path).expect("чтение");
        let (cpu_ref, skin_ref, _, _) =
            crate::gltf::load_gltf_skin(source.to_str().unwrap(), Some("fox1")).unwrap();
        assert_eq!(lm.cpu.indices, cpu_ref.indices);
        let skin = lm.skin.expect("скин на месте");
        assert_eq!(skin.skeleton.num_joints(), skin_ref.skeleton.num_joints());
        assert_eq!(skin.clips.len(), 3);

        // Повторный экспорт: те же имена, ничего лишнего (перезапись).
        let before: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        export_source_gems(&source, &source).expect("повторный экспорт");
        let after: Vec<_> = std::fs::read_dir(&dir).unwrap().collect();
        assert_eq!(before.len(), after.len(), "реэкспорт не плодит файлов");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Владелец (.blend) ≠ читаемый source (runtime-GLB): первоклассные
    /// файлы пишутся рядом с ВЛАДЕЛЬЦЕМ, а не в кэш (BL6 — автоэкспорт
    /// .blend: иначе ассеты прятались бы в `.runtimes/` под именем-uid).
    #[test]
    fn export_owner_anchor_writes_next_to_owner() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gem_owner_{}", std::process::id()));
        let cache = dir.join(".runtimes/00");
        std::fs::create_dir_all(&cache).unwrap();
        let source = cache.join("0123abcd.glb"); // условный runtime-GLB
        std::fs::copy(&src, &source).unwrap();
        let owner = dir.join("hero.blend"); // stub-владелец (нужен только путь)
        std::fs::write(&owner, b"").unwrap();

        let items = export_source_gems(&source, &owner).expect("экспорт");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].path, dir.join("hero.gem"), ".gem рядом с .blend");
        assert!(dir.join("hero.gesk").is_file(), "скелет рядом с .blend");
        assert!(!cache.join("0123abcd.gem").exists(), "в кэш не пишем");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Отдельные ассеты клипов (AN2): экспорт кладёт по
    /// `<stem>_<клип>.gean` на клип рядом с source; merge (AN1) заменяет
    /// inline-клипы содержимым файлов без дублей, правка файла клипа видна
    /// в скине (файл первичнее inline), новый набор дописывает клип.
    #[test]
    fn export_writes_per_clip_gean() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gean_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        let mut skin = load_gem_full(&items[0].path)
            .expect(".gem")
            .skin
            .expect("скин на месте");
        let inline = skin.clips.len();
        assert!(inline >= 1, "у fox есть клипы");

        // Каждый клип — отдельный файл рядом с source.
        let geans: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gean"))
            .collect();
        assert_eq!(geans.len(), inline, "клип — отдельный файл");

        // merge: те же имена клипов — замена, число не растёт.
        merge_anim_clip_sets(&mut skin, &dir);
        assert_eq!(skin.clips.len(), inline, "замена без дублей");

        // Файл первичнее inline: правка длительности в .gean доезжает
        // до скина.
        let path = &geans[0];
        let mut set = graphon_render::gem::read_anim_clip(path).expect("чтение .gean");
        assert_eq!(set.clips.len(), 1, "один клип на файл");
        set.clips[0].duration = 1.234;
        graphon_render::gem::write_anim_clip(
            path,
            &set.name,
            &set.skeleton_name,
            set.joint_count,
            &set.clips,
            &set.sections,
            &set.clip_tags,
        )
        .expect("перезапись .gean");
        merge_anim_clip_sets(&mut skin, &dir);
        let patched = skin
            .clips
            .iter()
            .find(|c| c.name == set.clips[0].name)
            .expect("клип на месте");
        assert!(
            (patched.duration - 1.234).abs() < 1e-5,
            "файл первичнее inline"
        );

        // Новый набор с новым именем клипа дописывает клип в книгу скина.
        let mut extra = set.clips[0].clone();
        extra.name = "gean_extra".to_string();
        graphon_render::gem::write_anim_clip(
            &dir.join("fox_extra.gean"),
            "extra",
            &set.skeleton_name,
            set.joint_count,
            std::slice::from_ref(&extra),
            &[],
            &[],
        )
        .expect("запись extra");
        merge_anim_clip_sets(&mut skin, &dir);
        assert_eq!(skin.clips.len(), inline + 1, "новый клип дописан");
        assert!(skin.clips.iter().any(|c| c.name == "gean_extra"));

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Ассет скелета (52a): write_skeleton_asset пишет
    /// `<stem>_<скелет>.gskel`, read_skeleton читает его обратно
    /// (только SKEL, клипов нет), повторная запись ПЕРЕЗАПИСЫВАЕТ файл.
    #[test]
    fn skeleton_asset_round_trip_and_reimport() {
        let dir = std::env::temp_dir().join(format!("ge_gskel_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let skel = graphon_render::anim::Skeleton {
            name: "mix_test".to_string(),
            parents: vec![-1, 0, 0],
            names: vec!["root".into(), "spine".into(), "head".into()],
            rest_local: vec![Default::default(); 3],
            inverse_binds: vec![glam::Mat4::IDENTITY; 3],
        };
        write_skeleton_asset(&dir, "fox", "mix_test", &skel);
        let path = dir.join("fox_mix_test.gskel");
        assert!(path.is_file(), "файл .gskel записан");

        let (back, clips) = graphon_render::gem::read_skeleton(&path).expect("чтение .gskel");
        assert_eq!(back.name, "mix_test");
        assert_eq!(back.parents, skel.parents);
        assert_eq!(back.names, skel.names);
        assert_eq!(back.num_joints(), 3);
        assert!(clips.is_empty(), "клипы не едут в .gskel");

        // Реимпорт перезаписывает: новая rest-поза доезжает до файла.
        let mut changed = skel.clone();
        changed.rest_local[1].t = glam::Vec3::new(0.0, 2.0, 0.0);
        write_skeleton_asset(&dir, "fox", "mix_test", &changed);
        let (back2, _) = graphon_render::gem::read_skeleton(&path).expect("перечтение");
        assert!(
            (back2.rest_local[1].t.y - 2.0).abs() < 1e-5,
            "перезапись .gskel"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Экспорт источника со скином кладёт .gskel рядом с source (52a):
    /// скелет в файле совпадает со скином .gem по имени и числу джойнтов,
    /// повторный экспорт перезаписывает каноническое имя, файлов не плодит.
    #[test]
    fn export_writes_gskel_next_to_source() {
        let src = repo_path("assets/meshes/fox.glb");
        if !src.is_file() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("ge_gskel_exp_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("fox.glb");
        std::fs::copy(&src, &source).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        let skin = load_gem_full(&items[0].path)
            .expect(".gem")
            .skin
            .expect("скин на месте");
        let base = if skin.skeleton.name.is_empty() {
            "skeleton".to_string()
        } else {
            skin.skeleton.name.clone()
        };
        let expected = dir.join(format!("fox_{}.gskel", sanitize_file_part(&base)));
        assert!(expected.is_file(), ".gskel рядом с source: {:?}", expected);

        let (back, clips) = graphon_render::gem::read_skeleton(&expected).expect("чтение .gskel");
        assert_eq!(back.num_joints(), skin.skeleton.num_joints());
        assert_eq!(back.name, skin.skeleton.name);
        assert!(clips.is_empty(), "клипы остаются в .gesk/.gean");

        // Повторный экспорт — то же каноническое имя, без дублей.
        export_source_gems(&source, &source).expect("реэкспорт");
        let gskels: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gskel"))
            .collect();
        assert_eq!(gskels.len(), 1, "реэкспорт не плодит .gskel");

        // Диспетчер загрузки (52b/52c): .gem рядом со своим .gskel
        // резолвится на ассетный скелет; повторная загрузка — тот же Arc.
        let gem_ref = format!("file:{}", items[0].path.display());
        let (_, a) = crate::world::load_file_mesh_full(&gem_ref).expect("диспетчер");
        let (_, b) = crate::world::load_file_mesh_full(&gem_ref).expect("диспетчер");
        let sa = a.skin.expect("скин на месте");
        let sb = b.skin.expect("скин на месте");
        assert!(
            std::sync::Arc::ptr_eq(&sa.skeleton, &sb.skeleton),
            "оба меша на одном Arc ассетного скелета"
        );
        assert_eq!(sa.skeleton.name, skin.skeleton.name);

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Resolve .gskel (52b): встроенный порядок джойнтов (head, spine,
    /// root) отличается от ассетного (root, spine, head) — вершины, каналы
    /// клипов и цепочка модификатора ремапятся по именам; второй скин на
    /// той же папке получает тот же Arc ассета (дедуп).
    #[test]
    fn gskel_resolves_and_remaps_joints() {
        let dir = std::env::temp_dir().join(format!("ge_gskel_res_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();

        let asset = graphon_render::anim::Skeleton {
            name: "sk".into(),
            parents: vec![-1, 0, 1],
            names: vec!["root".into(), "spine".into(), "head".into()],
            rest_local: vec![Default::default(); 3],
            inverse_binds: vec![glam::Mat4::IDENTITY; 3],
        };
        write_skeleton_asset(&dir, "mesh", "sk", &asset);

        let mk_skin = || graphon_render::mesh::SkinAsset {
            joints: vec![[0, 1, 2, 0], [2, 2, 2, 2]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]; 2],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["head".into(), "spine".into(), "root".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![glam::Mat4::IDENTITY; 3],
            }),
            clips: std::sync::Arc::new(vec![graphon_render::anim::Clip {
                name: "Run".into(),
                duration: 1.0,
                channels: vec![graphon_render::anim::Channel {
                    joint: 1, // spine во встроенной нумерации
                    target: graphon_render::anim::ChannelTarget::Translation,
                    interp: graphon_render::anim::Interpolation::Linear,
                    times: vec![],
                    values: Default::default(),
                }],
                events: vec![],
                root_motion: false,
                sync_group: None,
                curves: vec![],
            }]),
            modifiers: vec![graphon_render::pose_mod::PoseModifier::Aim(
                graphon_render::pose_mod::AimModifier::new(vec![0, 2], glam::Vec3::NEG_Z),
            )],
            blend_spaces: vec![],
            sections: vec![],
            clip_tags: vec![],
        };

        let mut skin = mk_skin();
        resolve_skeleton_asset(&mut skin, &dir);
        // head 0→2, spine 1→1, root 2→0.
        assert_eq!(skin.joints[0], [2, 1, 0, 2]);
        assert_eq!(skin.joints[1], [0, 0, 0, 0]);
        assert_eq!(
            skin.clips[0].channels[0].joint, 1,
            "канал spine → 1 в ассете"
        );
        assert_eq!(
            pose_mod_chain(&skin.modifiers[0]),
            &[2, 0],
            "цепочка head,root → 2,0 в ассете"
        );
        assert_eq!(skin.skeleton.names, asset.names);

        // Второй скин на той же папке — тот же Arc ассетного скелета.
        let mut skin2 = mk_skin();
        resolve_skeleton_asset(&mut skin2, &dir);
        assert!(
            std::sync::Arc::ptr_eq(&skin.skeleton, &skin2.skeleton),
            "дедуп Arc через реестр"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Resolve с несовместимым ассетом (52b): нет пары по имени — фолбэк
    /// на встроенный скелет без изменений; inverse-bind парного джойнта
    /// разошёлся — тот же фолбэк.
    #[test]
    fn gskel_incompatible_falls_back() {
        let mk_skin = |ibm_spine: glam::Mat4| graphon_render::mesh::SkinAsset {
            joints: vec![[0, 1, 2, 0]],
            weights: vec![[1.0, 0.0, 0.0, 0.0]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["head".into(), "spine".into(), "root".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![glam::Mat4::IDENTITY, ibm_spine, glam::Mat4::IDENTITY],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: vec![],
            blend_spaces: vec![],
            sections: vec![],
            clip_tags: vec![],
        };

        // 1) В ассете нет «head».
        let dir1 = std::env::temp_dir().join(format!("ge_gskel_fb1_{}", std::process::id()));
        std::fs::create_dir_all(&dir1).unwrap();
        write_skeleton_asset(
            &dir1,
            "mesh",
            "sk",
            &graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0],
                names: vec!["root".into(), "spine".into()],
                rest_local: vec![Default::default(); 2],
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            },
        );
        let mut skin = mk_skin(glam::Mat4::IDENTITY);
        resolve_skeleton_asset(&mut skin, &dir1);
        assert_eq!(skin.skeleton.names[0], "head", "встроенный не заменён");
        assert_eq!(skin.joints[0], [0, 1, 2, 0], "ремапа нет");

        // 2) IBM «spine» разошёлся с ассетом.
        let dir2 = std::env::temp_dir().join(format!("ge_gskel_fb2_{}", std::process::id()));
        std::fs::create_dir_all(&dir2).unwrap();
        write_skeleton_asset(
            &dir2,
            "mesh",
            "sk",
            &graphon_render::anim::Skeleton {
                name: "sk".into(),
                parents: vec![-1, 0, 1],
                names: vec!["root".into(), "spine".into(), "head".into()],
                rest_local: vec![Default::default(); 3],
                inverse_binds: vec![
                    glam::Mat4::IDENTITY,
                    glam::Mat4::from_translation(glam::Vec3::new(0.0, 5.0, 0.0)),
                    glam::Mat4::IDENTITY,
                ],
            },
        );
        let mut skin2 = mk_skin(glam::Mat4::IDENTITY);
        resolve_skeleton_asset(&mut skin2, &dir2);
        assert_eq!(skin2.skeleton.names[0], "head", "встроенный не заменён");
        assert_eq!(skin2.joints[0], [0, 1, 2, 0], "ремапа нет");

        std::fs::remove_dir_all(&dir1).ok();
        std::fs::remove_dir_all(&dir2).ok();
    }

    // ------------------------------------------------------------------
    // LOD-группы (49b) → один .gem: конверсия печёт уровни 1..n в файл
    // LOD0 блоками LODS/LODV/LODI; члены группы отдельно не пишутся.
    // ------------------------------------------------------------------

    /// Запись меша LOD-фикстуры: имя, число секций-примитивов, X-смещение
    /// вершин (уровни различимы), поворот ноды вокруг Z (град.) и масштаб
    /// ноды. Каждая секция — квад в XZ.
    #[derive(Clone)]
    struct LodFixMesh {
        name: &'static str,
        prims: usize,
        x_off: f32,
        rot_z_deg: f32,
        scale: f32,
    }

    /// Пишет tree.gltf/tree.bin: по квад(у/ам) на меш, ноды именуются
    /// именами мешей (поворот/масштаб — на ноде, как у автора сцены).
    fn write_lod_fixture(dir: &Path, meshes: &[LodFixMesh]) -> PathBuf {
        let mut bin: Vec<u8> = Vec::new();
        let mut views = String::new();
        let mut accessors = String::new();
        let mut mesh_json = String::new();
        let mut node_json = String::new();
        let mut acc = 0usize; // индекс первого аксессора примитива
        for (mi, m) in meshes.iter().enumerate() {
            let mut prims = String::new();
            for p in 0..m.prims {
                let x0 = m.x_off + p as f32 * 4.0;
                let pos_off = bin.len() as u32;
                for v in [
                    [x0 - 1.0, 0.0, -1.0],
                    [x0 + 1.0, 0.0, -1.0],
                    [x0 + 1.0, 0.0, 1.0],
                    [x0 - 1.0, 0.0, 1.0],
                ] {
                    for c in v {
                        bin.extend_from_slice(&c.to_le_bytes());
                    }
                }
                let nrm_off = bin.len() as u32;
                for _ in 0..4 {
                    for c in [0.0f32, 1.0, 0.0] {
                        bin.extend_from_slice(&c.to_le_bytes());
                    }
                }
                let idx_off = bin.len() as u32;
                for i in [0u32, 1, 2, 0, 2, 3] {
                    bin.extend_from_slice(&i.to_le_bytes());
                }
                views.push_str(&format!(
                    r#"{{"buffer":0,"byteOffset":{pos_off},"byteLength":48}},{{"buffer":0,"byteOffset":{nrm_off},"byteLength":48}},{{"buffer":0,"byteOffset":{idx_off},"byteLength":24}},"#
                ));
                accessors.push_str(&format!(
                    r#"{{"bufferView":{a},"componentType":5126,"count":4,"type":"VEC3","min":[{min:.1},0.0,-1.0],"max":[{max:.1},0.0,1.0]}},{{"bufferView":{b},"componentType":5126,"count":4,"type":"VEC3"}},{{"bufferView":{c},"componentType":5125,"count":6,"type":"SCALAR"}},"#,
                    a = acc * 3,
                    b = acc * 3 + 1,
                    c = acc * 3 + 2,
                    min = x0 - 1.0,
                    max = x0 + 1.0,
                ));
                prims.push_str(&format!(
                    r#"{{"attributes":{{"POSITION":{a},"NORMAL":{b}}},"indices":{c},"mode":4}},"#,
                    a = acc * 3,
                    b = acc * 3 + 1,
                    c = acc * 3 + 2,
                ));
                acc += 1;
            }
            prims.pop();
            mesh_json.push_str(&format!(
                r#"{{"name":"{name}","primitives":[{prims}]}},"#,
                name = m.name
            ));
            let mut node = format!(r#"{{"mesh":{mi},"name":"{name}""#, name = m.name);
            if m.rot_z_deg != 0.0 {
                let (s, c) = (m.rot_z_deg.to_radians() * 0.5).sin_cos();
                node.push_str(&format!(r#","rotation":[0.0,0.0,{s:.9},{c:.9}]"#));
            }
            if m.scale != 1.0 {
                node.push_str(&format!(r#","scale":[{s},{s},{s}]"#, s = m.scale));
            }
            node.push('}');
            node_json.push_str(&node);
            node_json.push(',');
        }
        mesh_json.pop();
        node_json.pop();
        views.pop();
        accessors.pop();
        let scene_nodes: String = (0..meshes.len())
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0", "generator": "graphon lod fixture"}},
  "scene": 0,
  "scenes": [{{"nodes": [{scene_nodes}]}}],
  "nodes": [{node_json}],
  "meshes": [{mesh_json}],
  "buffers": [{{"uri": "tree.bin", "byteLength": {}}}],
  "bufferViews": [{views}],
  "accessors": [{accessors}]
}}"#,
            bin.len(),
        );
        std::fs::write(dir.join("tree.gltf"), json).unwrap();
        std::fs::write(dir.join("tree.bin"), &bin).unwrap();
        dir.join("tree.gltf")
    }

    /// Эталон уровня k: то, что делает конверсия группы с геометрией
    /// уровня, — прямое извлечение без скина, настройки (дефолт — no-op),
    /// sidecar-покраска уровня (ключ — имя субмеши, уровень 0 её записи),
    /// бейк rot/scale узла (BL2).
    fn lod_reference(source: &Path, member: &str, paint: Option<&PaintSet>) -> CpuMesh {
        let src = crate::gltf::open_gltf_source(source).expect("source открывается");
        let (mut cpu, _, mut morphs) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some(member))
                .expect("уровень извлекается");
        crate::gltf::apply_import_settings(&mut cpu, &mut morphs, &Default::default());
        apply_gem_paint_level(paint, member, 0, &mut cpu.vertices);
        if let Some(m) =
            crate::gltf::node_rot_scale_of_ref(&format!("file:{}#{member}", source.display()))
        {
            crate::gltf::bake_world_matrix(&mut cpu, &m);
        }
        cpu
    }

    fn lod_fixture_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ge_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Конверсия группы: Tree_LOD0/1/2 → один .gem; уровни бит-в-бит с
    /// эталоном, sidecar-покраска члена доезжает в LODV, отдельные .gem
    /// членов не пишутся, LOD0 в памяти — без бейка (матрицу компонует мир).
    #[test]
    fn lod_group_bakes_into_single_gem() {
        let dir = lod_fixture_dir("lod_group");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 90.0,
                    scale: 2.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );

        // Sidecar-покраска уровня: ключ — авторское имя субмеши (П5d).
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let mut set = PaintSet::new();
        set.set_level("Tree_LOD1", 0, vec![green; 4]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();

        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия группы");
        assert_eq!(lm.lods.len(), 2, "уровни 1..n собраны");
        assert_eq!(lm.lods[0].name, "Tree_LOD1");
        assert_eq!(lm.lods[1].name, "Tree_LOD2");

        // Один .gem на группу — файл LOD0; члены отдельно не пишутся.
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        let gems: Vec<_> = std::fs::read_dir(runtime_dir(&source, uid))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("gem"))
            .collect();
        assert_eq!(gems, vec![runtime_gem_path(&source, uid, "Tree_LOD0")]);
        assert!(!runtime_gem_path(&source, uid, "Tree_LOD1").exists());
        assert!(!runtime_gem_path(&source, uid, "Tree_LOD2").exists());

        // Свежий файл читается напрямую: уровни бит-в-бит, COLV уровней —
        // из sidecar.
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение группы");
        assert_eq!(read.lods.len(), 2);
        let paint_set = paint::read_paint_sidecar(&source);
        for (k, member) in ["Tree_LOD1", "Tree_LOD2"].iter().enumerate() {
            let reference = lod_reference(&source, member, paint_set.as_ref());
            assert_eq!(
                read.lods[k].cpu.vertices,
                reference.vertices,
                "уровень {} бит-в-бит",
                k + 1
            );
            assert_eq!(read.lods[k].cpu.indices, reference.indices);
        }
        assert!(
            read.lods[0].cpu.vertices.iter().all(|v| v[12..16] == green),
            "покраска члена Tree_LOD1 в LODV уровня 1"
        );
        assert!(
            read.lods[1]
                .cpu
                .vertices
                .iter()
                .all(|v| v[12..16] == graphon_render::mesh::VERTEX_COLOR_WHITE),
            "уровень 2 без покраски — белый"
        );

        // LOD0 в памяти (stale-ветка) = прямое извлечение: бейка нет,
        // поворот/масштаб узла компонует мир по ссылке сцены.
        let src = crate::gltf::open_gltf_source(&source).unwrap();
        let (cpu0, _, _) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some("Tree_LOD0"))
                .unwrap();
        assert_eq!(lm.cpu.indices, cpu0.indices);
        assert_eq!(lm.cpu.vertices, cpu0.vertices, "LOD0 не запечён");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Паритет ссылок: `#base`, `#base_LOD0` и `#base_LODk` дают один
    /// ассет под каноническим ключом `#base`; в библиотеке суффиксные
    /// ссылки регистрируются алиасами (один id); пин уровня из ссылки —
    /// отдельно, геометрию не меняет. Stale-ветка (кэш удалён) даёт тот
    /// же ключ и уровни.
    #[test]
    fn lod_group_refs_resolve_to_same_asset() {
        let dir = lod_fixture_dir("lod_refs");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let ref_base = format!("file:{}#Tree", source.display());
        let ref_lod0 = format!("file:{}#Tree_LOD0", source.display());
        let ref_lod2 = format!("file:{}#Tree_LOD2", source.display());
        for r in [&ref_base, &ref_lod0, &ref_lod2] {
            let (name, lm) = crate::world::load_file_mesh_full(r).expect(r);
            assert_eq!(name, ref_base, "{r}: ключ группы");
            assert_eq!(lm.lods.len(), 2, "{r}: уровни из файла LOD0");
        }
        let (_, a) = crate::world::load_file_mesh_full(&ref_base).expect("#base");
        let (_, b) = crate::world::load_file_mesh_full(&ref_lod2).expect("#base_LOD2");
        assert_eq!(a.cpu.indices, b.cpu.indices);
        assert_eq!(a.lods[0].cpu.indices, b.lods[0].cpu.indices);
        assert_eq!(a.lods[1].cpu.indices, b.lods[1].cpu.indices);
        assert_eq!(crate::world::lod_pin_of_ref(&ref_base), None);
        assert_eq!(crate::world::lod_pin_of_ref(&ref_lod0), Some(0));
        assert_eq!(crate::world::lod_pin_of_ref(&ref_lod2), Some(2));

        // Регистрация в библиотеке (как ensure_file_mesh спавна): ключ —
        // `#base`, суффиксные ссылки — алиасы на тот же id.
        let mut lib = graphon_render::mesh::MeshLibrary::procedural();
        crate::world::ensure_file_mesh(&mut lib, &ref_lod2);
        let id_base = lib.id_of(&ref_base).expect("base зарегистрирован");
        assert_eq!(
            lib.id_of(&ref_lod2),
            Some(id_base),
            "#base_LOD2 — алиас base-ассета"
        );
        crate::world::ensure_file_mesh(&mut lib, &ref_lod0);
        assert_eq!(
            lib.id_of(&ref_lod0),
            Some(id_base),
            "#base_LOD0 — тот же id"
        );
        assert_eq!(
            lib.len(),
            graphon_render::mesh::MeshLibrary::procedural().len() + 1
        );

        // Stale-ветка: кэш удалён — загрузка по члену переконвертирует
        // группу в тот же ключ с теми же уровнями.
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        std::fs::remove_file(runtime_gem_path(&source, uid, "Tree_LOD0")).unwrap();
        let (name, lm) = crate::world::load_file_mesh_full(&ref_lod2).expect("stale #base_LOD2");
        assert_eq!(name, ref_base, "stale: тот же ключ группы");
        assert_eq!(lm.lods.len(), 2, "stale: уровни собраны заново");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Канонизация пути: запрос члена `#base_LODk` при СВЕЖЕМ кэше читает
    /// файл LOD0, а не переконвертирует (отдельных файлов членов нет —
    /// без канонизации load_via_gem ушёл бы в convert_all и упал бы на
    /// записи readonly-файла).
    #[test]
    fn lod_group_member_ref_skips_reconvert() {
        let dir = lod_fixture_dir("lod_fresh");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("кэш свеж");
        // Readonly: переконверсия (запись) теперь невозможна — Ok значит,
        // что загрузка пошла по свежему файлу LOD0.
        let mut perm = std::fs::metadata(&gem_path).unwrap().permissions();
        perm.set_readonly(true);
        std::fs::set_permissions(&gem_path, perm).unwrap();
        let lm =
            load_via_gem(&source, &source, Some("Tree_LOD1")).expect("член → свежий файл LOD0");
        assert_eq!(lm.lods.len(), 1, "уровень из файла LOD0");
        let mut perm = std::fs::metadata(&gem_path).unwrap().permissions();
        perm.set_readonly(false);
        std::fs::set_permissions(&gem_path, perm).unwrap();
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Дыра в нумерации (Tree_LOD0 + Tree_LOD2): уровни перенумеровываются
    /// плотно, геометрия уровня 1 — именно Tree_LOD2.
    #[test]
    fn lod_group_hole_renumbered_dense() {
        let dir = lod_fixture_dir("lod_hole");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1);
        assert_eq!(lm.lods[0].name, "Tree_LOD2");
        let reference = lod_reference(&source, "Tree_LOD2", None);
        assert_eq!(lm.lods[0].cpu.vertices, reference.vertices);
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Кап MAX_MESH_LODS: LOD0..LOD4 — четвёртый дополнительный уровень
    /// отброшен с warn, файлом не становится (в файле 3 уровня + LOD0).
    #[test]
    fn lod_group_cap_drops_extra_levels() {
        let dir = lod_fixture_dir("lod_cap");
        let mut meshes = vec![LodFixMesh {
            name: "Tree_LOD0",
            prims: 1,
            x_off: 0.0,
            rot_z_deg: 0.0,
            scale: 1.0,
        }];
        for k in 1..=4 {
            meshes.push(LodFixMesh {
                name: match k {
                    1 => "Tree_LOD1",
                    2 => "Tree_LOD2",
                    3 => "Tree_LOD3",
                    _ => "Tree_LOD4",
                },
                prims: 1,
                x_off: k as f32 * 10.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            });
        }
        let source = write_lod_fixture(&dir, &meshes);
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 3, "уровней 4 с LOD0 — кап MAX_MESH_LODS");
        assert_eq!(lm.lods[2].name, "Tree_LOD3");
        let uid = asset_ids::read_meta(&source).unwrap().uid;
        assert!(
            !runtime_gem_path(&source, uid, "Tree_LOD4").exists(),
            "LOD4 за капом файлом не стал"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Чужое число секций: у LOD1 секций меньше, чем у LOD0, — уровень
    /// отброшен (материалы секций перестали соответствовать), файл
    /// одноуровневый.
    #[test]
    fn lod_group_foreign_surface_count_dropped() {
        let dir = lod_fixture_dir("lod_surf");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 2,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert!(lm.lods.is_empty(), "чужое число секций — уровень отброшен");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert!(read.lods.is_empty(), "файл одноуровневый");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Скин/морфы у LOD0: файл одноуровневый (уровни не собираются),
    /// морфы LOD0 при этом живы.
    #[test]
    fn lod_group_morph_lod0_only() {
        let dir = lod_fixture_dir("lod_morph");
        // Morpher_LOD0 — квад с морф-таргетом (+1 Y), Morpher_LOD1 — plain.
        let mut bin: Vec<u8> = Vec::new();
        let pos_off = bin.len() as u32;
        for v in [
            [-1.0f32, 0.0, -1.0],
            [1.0, 0.0, -1.0],
            [1.0, 0.0, 1.0],
            [-1.0, 0.0, 1.0],
        ] {
            for c in v {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let nrm_off = bin.len() as u32;
        for _ in 0..4 {
            for c in [0.0f32, 1.0, 0.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let idx_off = bin.len() as u32;
        for i in [0u32, 1, 2, 0, 2, 3] {
            bin.extend_from_slice(&i.to_le_bytes());
        }
        let tgt_off = bin.len() as u32;
        for _ in 0..4 {
            for c in [0.0f32, 1.0, 0.0] {
                bin.extend_from_slice(&c.to_le_bytes());
            }
        }
        let json = format!(
            r#"{{
  "asset": {{"version": "2.0", "generator": "graphon lod morph fixture"}},
  "scene": 0,
  "scenes": [{{"nodes": [0, 1]}}],
  "nodes": [
    {{"mesh": 0, "name": "Morpher_LOD0"}},
    {{"mesh": 1, "name": "Morpher_LOD1", "translation": [10, 0, 0]}}
  ],
  "meshes": [
    {{"name": "Morpher_LOD0", "primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2, "mode": 4, "targets": [{{"POSITION": 3}}]}}]}},
    {{"name": "Morpher_LOD1", "primitives": [{{"attributes": {{"POSITION": 0, "NORMAL": 1}}, "indices": 2, "mode": 4}}]}}
  ],
  "buffers": [{{"uri": "morph.bin", "byteLength": {}}}],
  "bufferViews": [
    {{"buffer": 0, "byteOffset": {pos_off}, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": {nrm_off}, "byteLength": 48}},
    {{"buffer": 0, "byteOffset": {idx_off}, "byteLength": 24}},
    {{"buffer": 0, "byteOffset": {tgt_off}, "byteLength": 48}}
  ],
  "accessors": [
    {{"bufferView": 0, "componentType": 5126, "count": 4, "type": "VEC3", "min": [-1.0, 0.0, -1.0], "max": [1.0, 0.0, 1.0]}},
    {{"bufferView": 1, "componentType": 5126, "count": 4, "type": "VEC3"}},
    {{"bufferView": 2, "componentType": 5125, "count": 6, "type": "SCALAR"}},
    {{"bufferView": 3, "componentType": 5126, "count": 4, "type": "VEC3"}}
  ]
}}"#,
            bin.len(),
        );
        let source = dir.join("morpher.gltf");
        std::fs::write(&source, json).unwrap();
        std::fs::write(dir.join("morph.bin"), &bin).unwrap();

        let lm = load_via_gem(&source, &source, Some("Morpher_LOD0")).expect("конверсия");
        assert!(lm.morphs.is_some(), "морфы LOD0 на месте");
        assert!(lm.lods.is_empty(), "морфы у LOD0 — уровни не собираются");
        let gem_path = fresh_gem_path(&source, &source, "Morpher_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert!(read.morphs.is_some(), "морфы в файле");
        assert!(read.lods.is_empty(), "файл одноуровневый");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Добавление LOD2 к source переконвертирует группу: свежий файл несёт
    /// уже три уровня.
    #[test]
    fn lod_group_reconvert_on_added_level() {
        let dir = lod_fixture_dir("lod_reconv");
        let two = [
            LodFixMesh {
                name: "Tree_LOD0",
                prims: 1,
                x_off: 0.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            },
            LodFixMesh {
                name: "Tree_LOD1",
                prims: 1,
                x_off: 10.0,
                rot_z_deg: 0.0,
                scale: 1.0,
            },
        ];
        let source = write_lod_fixture(&dir, &two);
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1);

        // Автор добавил LOD2: контент source изменился — runtime устарел.
        let mut three = two.to_vec();
        three.push(LodFixMesh {
            name: "Tree_LOD2",
            prims: 1,
            x_off: 20.0,
            rot_z_deg: 0.0,
            scale: 1.0,
        });
        let source = write_lod_fixture(&dir, &three);
        let lm2 = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("переконверсия");
        assert_eq!(lm2.lods.len(), 2, "LOD2 доехал после переконверсии");
        assert_eq!(lm2.lods[1].name, "Tree_LOD2");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Этап 4 (покраска П5d): кисть по уровням runtime-группы → sync
    /// sidecar пишет записи ПО ИМЕНАМ ЧЛЕНОВ (те же ключи читает конверсия)
    /// → переконверсия подхватывает покраску уровней без потерь.
    #[test]
    fn lod_group_paint_sidecar_roundtrip() {
        let dir = lod_fixture_dir("lod_paint_rt");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let loaded = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(loaded.lods.len(), 2);
        let mut world = crate::world::World::new();
        let id = std::sync::Arc::make_mut(&mut world.meshes)
            .push_full(format!("file:{}#Tree", source.display()), loaded);

        // Кисть: уровень 0 вершина 0 — синий, уровень 1 вершина 0 — красный.
        let blue = [0.0f32, 0.0, 1.0, 1.0];
        let red = [1.0f32, 0.0, 0.0, 1.0];
        let mut levels = std::collections::BTreeMap::new();
        let lvl0: Vec<(u32, [f32; 4])> = vec![(0, blue)];
        let lvl1: Vec<(u32, [f32; 4])> = vec![(0, red)];
        levels.insert(0_usize, lvl0.as_slice());
        levels.insert(1_usize, lvl1.as_slice());
        assert!(std::sync::Arc::make_mut(&mut world.meshes).paint_levels(id, &levels));
        world.sync_paint_sidecar(id).expect("синк");

        // Записи — по именам членов группы (ключи чтения конверсии).
        let set = paint::read_paint_sidecar(&source).expect("sidecar");
        let c0 = set.levels_of("Tree_LOD0").expect("запись LOD0")[0].clone();
        let c1 = set.levels_of("Tree_LOD1").expect("запись уровня 1")[0].clone();
        let c2 = set.levels_of("Tree_LOD2").expect("запись уровня 2")[0].clone();
        assert_eq!(c0[0], blue, "LOD0 под именем субмеши LOD0");
        assert_eq!(c1[0], red, "уровень 1 под именем субмеши LOD1");
        assert!(
            c2.iter()
                .all(|c| *c == graphon_render::mesh::VERTEX_COLOR_WHITE),
            "уровень 2 не тронут — белый"
        );

        // Круг: sidecar устарел конверсию — переконверсия читает те же ключи.
        assert!(
            fresh_gem_path(&source, &source, "Tree_LOD0").is_none(),
            "покраска устарела кэш"
        );
        let re = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("переконверсия");
        assert_eq!(re.cpu.vertices[0][12..16], blue, "LOD0 перекрашен");
        assert_eq!(
            re.lods[0].cpu.vertices[0][12..16],
            red,
            "уровень 1 перекрашен после переконверсии"
        );
        assert_eq!(
            re.lods[1].cpu.vertices[0][12..16],
            graphon_render::mesh::VERTEX_COLOR_WHITE,
            "уровень 2 без покраски"
        );

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Первоклассный экспорт (16c) группы LOD: Tree_LOD0/1/2 → один
    /// `tree_Tree_LOD0.gem` с уровнями бит-в-бит (тот же тракт, что у
    /// runtime: покраска уровня по имени субмеши, BL2-бейк узла), COLS от
    /// LOD0 в файле, мусор прежней пофайловой схемы удаляется, повторный
    /// экспорт перезаписывает каноническое имя без плодинга файлов.
    #[test]
    fn lod_group_export_single_gem() {
        let dir = lod_fixture_dir("lod_export");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "UCX_Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 0.5,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 90.0,
                    scale: 2.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        // Мусор прежней схемы: пофайловый экспорт члена.
        std::fs::write(dir.join("tree_Tree_LOD1.gem"), b"stale").unwrap();

        // Покраска уровня: ключ — авторское имя субмеши (П5d).
        let green = [0.0f32, 1.0, 0.0, 1.0];
        let mut set = PaintSet::new();
        set.set_level("Tree_LOD1", 0, vec![green; 4]);
        paint::write_paint_sidecar(&paint::paint_sidecar_path(&source), &set).unwrap();

        let items = export_source_gems(&source, &source).expect("экспорт");
        assert_eq!(items.len(), 1, "группа → один ExportedMesh");
        let item = &items[0];
        assert_eq!(
            item.path,
            dir.join("tree_Tree_LOD0.gem"),
            "каноническое имя — файл LOD0"
        );
        assert_eq!(item.name, "Tree_LOD0");
        assert_eq!(item.lods.len(), 2, "уровни в контенте для библиотеки");
        assert_eq!(item.lods[0].name, "Tree_LOD1");
        assert_eq!(item.lods[1].name, "Tree_LOD2");
        assert!(
            !dir.join("tree_Tree_LOD1.gem").exists(),
            "мусор прежней схемы удалён"
        );
        assert!(
            !dir.join("tree_Tree_LOD2.gem").exists(),
            "файл члена не пишется"
        );

        // Файл читается: уровни бит-в-бит с эталоном, COLV уровней из
        // sidecar, COLS от LOD0.
        let read = load_gem_full(&item.path).expect("чтение");
        assert_eq!(read.lods.len(), 2);
        let paint_set = paint::read_paint_sidecar(&source);
        for (k, member) in ["Tree_LOD1", "Tree_LOD2"].iter().enumerate() {
            let reference = lod_reference(&source, member, paint_set.as_ref());
            assert_eq!(
                read.lods[k].cpu.vertices,
                reference.vertices,
                "уровень {} бит-в-бит",
                k + 1
            );
            assert_eq!(read.lods[k].cpu.indices, reference.indices);
        }
        assert!(
            read.lods[0].cpu.vertices.iter().all(|v| v[12..16] == green),
            "покраска члена Tree_LOD1 в LODV уровня 1"
        );
        assert!(!read.cols.is_empty(), "COLS от LOD0 (UCX_-прокси)");

        // LOD0 экспорта без трансформа узла совпадает с прямым извлечением
        // (BL2-бейк при identity — no-op).
        let src = crate::gltf::open_gltf_source(&source).unwrap();
        let (cpu0, _, _) =
            crate::gltf::extract_mesh_from(&src, source.to_str().unwrap(), Some("Tree_LOD0"))
                .unwrap();
        assert_eq!(item.cpu.vertices, cpu0.vertices, "LOD0 экспорта");

        // Повторный экспорт: каноническое имя перезаписано, файлов не прибавилось.
        let count_gems = || {
            std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().and_then(|e| e.to_str()) == Some("gem"))
                .count()
        };
        let before = count_gems();
        export_source_gems(&source, &source).expect("реэкспорт");
        assert_eq!(count_gems(), before, "реэкспорт не плодит файлы");

        std::fs::remove_dir_all(&dir).ok();
    }

    /// Миграция: мусор старой схемы (отдельный .gem на члена группы,
    /// имя детерминировано fnv1a) удаляется при конверсии группы.
    #[test]
    fn lod_group_removes_stale_member_gems() {
        let dir = lod_fixture_dir("lod_migr");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "Tree_LOD2",
                    prims: 1,
                    x_off: 20.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let uid = asset_ids::refresh_meta(&source, MetaKind::Mesh)
            .expect("meta")
            .record
            .uid;
        for member in ["Tree_LOD1", "Tree_LOD2"] {
            let stale = runtime_gem_path(&source, uid, member);
            std::fs::create_dir_all(stale.parent().unwrap()).unwrap();
            std::fs::write(&stale, b"stale").unwrap();
        }
        load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        for member in ["Tree_LOD1", "Tree_LOD2"] {
            assert!(
                !runtime_gem_path(&source, uid, member).exists(),
                "мусор старой схемы {member} удалён"
            );
        }
        assert!(runtime_gem_path(&source, uid, "Tree_LOD0").is_file());
        std::fs::remove_dir_all(&dir).ok();
    }

    /// COLS группы — в локальном пространстве LOD0: прокси UCX_ того же
    /// base, формы переживают файл неизменными.
    #[test]
    fn lod_group_cols_stay_in_lod0_local() {
        let dir = lod_fixture_dir("lod_cols");
        let source = write_lod_fixture(
            &dir,
            &[
                LodFixMesh {
                    name: "Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
                LodFixMesh {
                    name: "UCX_Tree_LOD0",
                    prims: 1,
                    x_off: 0.0,
                    rot_z_deg: 0.0,
                    scale: 0.5,
                },
                LodFixMesh {
                    name: "Tree_LOD1",
                    prims: 1,
                    x_off: 10.0,
                    rot_z_deg: 0.0,
                    scale: 1.0,
                },
            ],
        );
        let lm = load_via_gem(&source, &source, Some("Tree_LOD0")).expect("конверсия");
        assert_eq!(lm.lods.len(), 1, "прокси в группу не входит");
        let reference = {
            let src = crate::gltf::open_gltf_source(&source).unwrap();
            let mut cols =
                crate::gltf::collision_shapes_from(&src, source.to_str().unwrap(), "Tree_LOD0");
            crate::gltf::apply_import_settings_cols(
                &mut cols,
                &crate::asset_ids::ImportSettings::default(),
            );
            cols
        };
        assert_eq!(lm.cols, reference, "COLS в локале LOD0");
        let gem_path = fresh_gem_path(&source, &source, "Tree_LOD0").expect("gem свежий");
        let read = load_gem_full(&gem_path).expect("чтение");
        assert_eq!(read.cols, reference, "COLS пережили файл");
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Б1 (билд): source в data/ отсутствует — меш читается из runtime-.gem
    /// по .meta-сайдкару; LOD-ссылки канонизируются к LOD0-файлу.
    #[test]
    fn runtime_only_gem_loads_without_source() {
        let dir = std::env::temp_dir().join(format!("ge_rtonly_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let source = dir.join("hero.glb");
        std::fs::write(&source, b"stub").unwrap();
        let uid = asset_ids::refresh_meta(&source, MetaKind::Mesh)
            .expect("meta")
            .record
            .uid;
        let cpu = graphon_render::mesh::CpuMesh {
            vertices: vec![[0.0; 16]; 3],
            indices: vec![0, 1, 2],
        };
        let gem_path = runtime_gem_path(&source, uid, "Hero");
        std::fs::create_dir_all(gem_path.parent().unwrap()).unwrap();
        graphon_render::gem::write_mesh(&gem_path, "Hero", &cpu, &[], None, None).expect("gem");

        // Билд: источник не копируется — остаются .meta и .runtimes.
        std::fs::remove_file(&source).unwrap();

        let lm = load_via_gem(&source, &source, Some("Hero")).expect("по имени");
        assert_eq!(lm.cpu.indices.len(), 3);
        let lod = load_via_gem(&source, &source, Some("Hero_LOD2")).expect("LOD-канон");
        assert_eq!(lod.cpu.indices.len(), 3);
        let first = load_via_gem(&source, &source, None).expect("первый из папки");
        assert_eq!(first.cpu.vertices.len(), 3);

        // Без uids.map-записи — понятная ошибка (битая сборка).
        let orphan = dir.join("orphan.glb");
        std::fs::write(&orphan, b"stub").unwrap();
        std::fs::remove_file(&orphan).unwrap();
        let err = load_via_gem(&orphan, &orphan, Some("X")).unwrap_err();
        assert!(err.contains("uids.map"), "{err}");
        std::fs::remove_dir_all(&dir).ok();
    }
