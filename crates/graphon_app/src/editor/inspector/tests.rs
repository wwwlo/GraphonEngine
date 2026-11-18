//! Тесты инспектора (sg22h и др.) (этап R10: механический вынос без изменения логики).
use super::*;

#[cfg(test)]
mod sg22h_live_params {
    use super::super::*;

    /// SG22h: панель с открытым графом объекта — параметры берутся из
    /// рабочей копии (новый параметр виден до Ctrl+S); чужой граф/инстанс-
    /// режим — из реестра мира.
    #[test]
    fn live_params_prefer_open_panel_copy() {
        let rel = "shader_graphs/live_t.gsg";
        let mut world = crate::world::World::new();
        let mut g = graphon_render::ShaderGraph::new_surface("живой");
        g.params.push(graphon_render::shader_graph::SgParam {
            name: "сохранённый".into(),
            default: graphon_render::shader_graph::SgParamValue::Scalar(1.0),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        });
        let uid: u64 = 0xF22_0000_0000_0001;
        world.shader_graphs.insert(uid, g);
        world.shader_graph_paths.insert(uid, rel.to_string());

        let mut session = crate::editor::test_session();
        session.shader_panel.loaded = Some(rel.to_string());
        // Рабочая копия: +1 параметр, ещё не сохранён.
        session
            .shader_panel
            .params
            .push(graphon_render::shader_graph::SgParam {
                name: "живой".into(),
                default: graphon_render::shader_graph::SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            });

        // Тот же граф: живой список (2 параметра).
        let live = object_graph_params_live(&world, &session, uid);
        assert_eq!(live.len(), 2, "{live:?}");
        assert_eq!(live[1].name, "живой");
        // Реестр без панели — 1 параметр (регресс старого пути).
        let mut other = crate::editor::test_session();
        other.shader_panel.loaded = None;
        assert_eq!(object_graph_params_live(&world, &other, uid).len(), 1);
        // Инстанс-режим панели не подменяет список.
        let mut inst = crate::editor::test_session();
        inst.shader_panel.loaded = Some(rel.to_string());
        inst.shader_panel.instance_loaded = Some("shader_graphs/x.gsm".into());
        assert_eq!(object_graph_params_live(&world, &inst, uid).len(), 1);
        // Чужой uid — из реестра.
        assert_eq!(object_graph_params_live(&world, &session, 12345).len(), 0);
    }
}

#[cfg(test)]
mod joints_section_logic {
    use super::super::*;

    /// 52e: тег комбобокса → вид связи. Revolute сохраняет ось/лимиты
    /// прежнего revolute; переход от fixed/spherical — ось Z без лимитов.
    #[test]
    fn joint_kind_tag_mapping() {
        use graphon_physics::JointKind;
        assert_eq!(
            joint_kind_from_tag("Жёсткая", JointKind::Spherical),
            JointKind::Fixed
        );
        let rev = JointKind::Revolute {
            axis: Vec3::X,
            limits: Some((-2.0, 2.0)),
        };
        assert_eq!(
            joint_kind_from_tag("Шарнирная", rev),
            rev,
            "ось/лимиты сохранены"
        );
        assert_eq!(
            joint_kind_from_tag("Шарнирная", JointKind::Fixed),
            JointKind::Revolute {
                axis: Vec3::Z,
                limits: None
            },
            "новый revolute — ось Z без лимитов"
        );
        assert_eq!(joint_kind_tag(rev), "Шарнирная");
        assert_eq!(joint_kind_tag(JointKind::Spherical), "Шаровая");
    }
}

#[cfg(test)]
mod negative_scale {
    use super::super::*;

    /// Репорт: отрицательный масштаб в «Параметрах» — объект исчезает,
    /// поля уходят в мусор (-inf/NaN), сброс не работает. Механика: ввод
    /// «-0.5» egui парсит ПО промежуточное «-0» — нулевая ось делает
    /// матрицу вырожденной, декомпозиция даёт NaN-поворот, и он навсегда
    /// едет в каждый следующий apply. trs зажимает модуль масштаба, поэтому
    /// весь цикл (ввод через 0 → зеркало −0.5 → сброс ⟳) остаётся конечным.
    #[test]
    fn inspector_cycle_keeps_negative_scale_finite() {
        let mut session = crate::editor::test_session();
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        world.update(1.0 / 60.0);
        assert!(world.instances.len() > 1);
        let idx = 1;
        session.selected = Some(idx);

        // Кадр 1: промежуточный парс «-0» — нулевой масштаб по X.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = vec3(0.0, 1.0, 1.0);
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);

        // Кадр 2: поля, снятые с объекта, конечны (без зажима здесь был бы
        // NaN-поворот, который дальше ехал бы в каждый apply).
        let (p1, r1, s1) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            p1.is_finite() && r1.is_finite() && s1.is_finite(),
            "после нулевого масштаба поля не конечны: pos={p1:?} rot={r1:?} scale={s1:?}"
        );

        // Кадр 2 (продолжение): пользователь дописал «.5» — зеркало −0.5.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = vec3(-0.5, 1.0, 1.0);
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);
        let (_, _, s2) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            (s2.x + 0.5).abs() < 1e-6,
            "зеркало потерялось: scale={s2:?}"
        );

        // Кадр 3: сброс ⟳ «Масштаб» — объект обязан вернуться к единичному.
        {
            let obj = world.instances[idx].clone();
            let mut edits = ObjectEdits::snapshot(&obj, None);
            edits.scale = Vec3::ONE;
            edits.dirty_transform = true;
            edits.apply(&mut world, idx, &mut session);
        }
        world.update(1.0 / 60.0);
        let (_, r3, s3) = decompose_trs(world.instances[idx].instance.transform);
        assert!(
            r3.is_finite() && s3.abs_diff_eq(Vec3::ONE, 1e-6),
            "после сброса мусор: rot={r3:?} scale={s3:?}"
        );
    }

    /// decompose_trs на вырожденной матрице (чужой путь мог записать ноль)
    /// обязан дать конечные поля, а не NaN.
    #[test]
    fn decompose_singular_matrix_is_finite() {
        let m = trs(vec3(1.0, 2.0, 3.0), Vec3::ZERO, vec3(0.0, 1.0, 1.0));
        let (p, r, s) = decompose_trs(m);
        assert!(
            p.is_finite() && r.is_finite() && s.is_finite(),
            "{p:?} {r:?} {s:?}"
        );
    }
}

#[cfg(test)]
mod fog_volume_guard {
    use super::super::*;

    /// Страж видимости инспектора туманного объёма (egui-layout-guard):
    /// нода-лист рисуется панелью «Параметры» в ОБЕИХ вариантах окна (док +
    /// плавающее). Опорные подписи — снизу сгиба («Сфера»/«Плотность»).
    #[test]
    fn fog_volume_inspector_visible_headless() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Демо-сцена несёт три «аномалии» — якорь на первой.
        assert!(
            !world.fog_volume_nodes.is_empty(),
            "в демо нет туманных объёмов"
        );
        session.select_entity_slot(&world, EntitySlot::FogVolume(0));
        let ctx = egui::Context::default();
        let mut run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Док-панель: трансформ + сфера (низ секций — «Плотность»).
        for needle in [
            "Туманный объём",
            "Трансформ (центр сферы)",
            "Сфера",
            "Плотность",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго; хвост видимой части — «Радиус, м»/«Плотность».
        session.details.docked = false;
        let _ = run(&mut world, &mut session);
        for needle in ["Сфера", "Плотность"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
    }
}

#[cfg(test)]
mod grass_section_guard {
    use super::super::*;

    /// Страж видимости секции «Расселение» (Э1, egui-layout-guard): объект
    /// с полем кустов рисуется панелью «Параметры» в ОБЕИХ вариантах окна
    /// (док + плавающее). Опорные подписи — снизу сгиба (последние строки
    /// секции: счётчик кустов и хинт кисти).
    #[test]
    fn grass_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Объект 0 (земля) несёт поле из двух кустов.
        world.instances[0].grass = Some(crate::scene::GesGrassField {
            points: vec![
                crate::scene::GesGrassPoint {
                    pos: [0.0, 0.0, 0.0],
                    normal: [0.0, 1.0, 0.0],
                    scale: 0.0,
                    variant: 0,
                },
                crate::scene::GesGrassPoint {
                    pos: [0.5, 0.0, 0.5],
                    normal: [0.0, 1.0, 0.0],
                    scale: 0.0,
                    variant: 0,
                },
            ],
        });
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let mut run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .expect("корневой вьюпорт")
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Док-панель: секция с заголовком и нижней строкой (хинт кисти).
        for needle in ["Расселение", "Кустов: 2", "Кисть G сажает кусты"]
        {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго; опорные подписи — те же снизу секции.
        session.details.docked = false;
        let _ = run(&mut world, &mut session);
        for needle in ["Кустов: 2", "Кисть G сажает кусты"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
    }
}

#[cfg(test)]
mod canvas_section_guard {
    use super::super::*;

    /// Страж видимости секции «Игровой UI» (Этап 3, egui-layout-guard):
    /// объект с компонентом Canvas рисуется панелью «Параметры» в ОБЕИХ
    /// вариантах окна (док + плавающее). Опорные подписи — заголовок секции
    /// и нижняя строка хинта (снизу сгиба секции).
    #[test]
    fn canvas_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        world.instances[0].canvas = Some(crate::scene::SceneCanvas {
            doc: "ui/demo.gui".into(),
            order: 0,
            bindings: Vec::new(),
            space: Default::default(),
            world_size: Default::default(),
        });
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let mut run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            // Экран высокий: секция «Игровой UI» — в хвосте инспектора,
            // при 900 px она под валиком скролла (обрезка норма, скилл
            // egui-layout-guard: полную длину показывает высокий док).
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .expect("корневой вьюпорт")
                .native_pixels_per_point = Some(1.0);
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Док-панель: заголовок секции + строка пикера + хинт + блок
        // биндингов (Этап 4.2: «+ биндинг» — нижняя опора секции).
        for needle in [
            "Игровой UI",
            "канвас",
            "события и свойства канваса адресуют эту сущность",
            "биндинги: переменная графа → свойство",
            "+ биндинг",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Этап 4.10: мировой канвас — чекбокс «В мире» + габариты «Размер, м»
        // (две новые строки секции; опора снизу сгиба).
        world.instances[0].canvas.as_mut().unwrap().space =
            crate::scene::CanvasSpace::World;
        for needle in ["В мире", "Размер, м"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док (world, 4.10): «{needle}» пропал: {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго. Под хвост секции окно даём высокое (saved_rect — тот
        // же источник, что у пользовательского перетаскивания угла).
        session.details.docked = false;
        session.capture_float_rect(
            crate::editor::WIN_DETAILS,
            egui::Rect::from_min_size(egui::pos2(80.0, 40.0), egui::vec2(420.0, 1300.0)),
        );
        let _ = run(&mut world, &mut session);
        for needle in ["канвас", "события и свойства канваса адресуют эту сущность"]
        {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }

        // Этап 4: та же секция у пустышки и камеры (canvas — на всех типах
        // сущностей; опоры — заголовок и нижний хинт при назначенном канвасе).
        world.groups.push(crate::world::GroupNode {
            id: crate::scene::new_scene_id(),
            name: "меню-группа".into(),
            canvas: Some(crate::scene::SceneCanvas {
                doc: "ui/demo.gui".into(),
                order: 0,
                bindings: Vec::new(),
                space: Default::default(),
                world_size: Default::default(),
            }),
            ..Default::default()
        });
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id: crate::scene::new_scene_id(),
            name: "HUD-камера".into(),
            parent: None,
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            fov: 50.0,
            near: 0.1,
            far: 80.0,
            projection: crate::scene::CamProjection::Perspective,
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: Some(crate::scene::SceneCanvas {
                doc: "ui/demo.gui".into(),
                order: 1,
                bindings: Vec::new(),
                space: Default::default(),
                world_size: Default::default(),
            }),
        });
        for (slot, label) in [
            (EntitySlot::Group(0), "пустышка"),
            (EntitySlot::Camera(0), "камера"),
        ] {
            session.details.docked = true;
            session.select_entity_slot(&world, slot);
            let texts = run(&mut world, &mut session);
            for needle in [
                "Игровой UI",
                "события и свойства канваса адресуют эту сущность",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "{label} (док): «{needle}» пропал: {texts:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod nla_section_guard {
    use super::super::*;

    /// Страж видимости секции «Анимация» (пикер NLA-композиции,
    /// egui-layout-guard): скин-объект рисуется панелью «Параметры» в
    /// ОБЕИХ вариантах окна (док + плавающее). Опорные подписи — заголовок
    /// секции и строка пикера «NLA:» (секция вверху инспектора, у сгиба
    /// скролла опор нет).
    #[test]
    fn nla_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Скин на первом объекте: секция видна только у скин-нод.
        let rest = vec![graphon_render::anim::LocalTransform::default(); 2];
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: rest.clone(),
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(vec![]),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let mesh = std::sync::Arc::make_mut(&mut world.meshes).push_skinned(
            "мини".into(),
            graphon_render::mesh::cube(),
            skin,
        );
        world.instances[0].instance.mesh = mesh;
        world.animators.push(crate::world::Animator {
            instance: 0,
            mesh,
            controller: graphon_render::anim::LayeredAnimator::new(rest),
            nla: None,
            machine: None,
            skeleton_asset: None,
        });
        session.select_entity_slot(&world, EntitySlot::Object(0));
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let float = !session.details.docked;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if float {
                        crate::details::float_ui(ui, world, session);
                    } else {
                        crate::details::docked_ui(ui, world, session);
                    }
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        for needle in ["Анимация", "NLA:", "Аниматор:", "Скелет:"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал: {texts:?}"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго.
        session.details.docked = false;
        let _ = run(&mut world, &mut session);
        for needle in ["Анимация", "NLA:", "Аниматор:", "Скелет:"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
    }
}
