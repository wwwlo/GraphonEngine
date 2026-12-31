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
        let live =
            super::super::object_material::inspector_graph_rows(&world, &mut session, 7, 0, uid);
        assert_eq!(live.len(), 2, "{live:?}");
        assert_eq!(live[1].name, "живой");
        // Реестр без панели — 1 параметр (регресс старого пути).
        let mut other = crate::editor::test_session();
        other.shader_panel.loaded = None;
        assert_eq!(
            super::super::object_material::inspector_graph_rows(&world, &mut other, 7, 0, uid)
                .len(),
            1
        );
        // Чужой uid — из реестра.
        assert_eq!(
            super::super::object_material::inspector_graph_rows(&world, &mut session, 7, 0, 12345)
                .len(),
            0
        );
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
            let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &obj);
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
            let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &obj);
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
            let mut edits = ObjectInspectorDraft::testing_draft(world.scene_serial, &obj);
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
    /// плавающее). Проверяем обычную сферу и форму Volume-графа.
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
        let run =
            |ctx: &egui::Context, world: &mut World, session: &mut EditorSession| -> Vec<String> {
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
        let ctx = egui::Context::default();
        let material_ctx = egui::Context::default();
        for docked in [true, false] {
            session.details.docked = docked;
            // Первое открытие окна требует кадра для расчёта размеров.
            world.fog_volume_nodes[0].shader = 0;
            let _ = run(&ctx, &mut world, &mut session);
            let texts = run(&ctx, &mut world, &mut session);
            for needle in [
                "Туманный объём",
                "Трансформ (центр сферы)",
                "Оптические свойства",
                "Радиус, м",
                "Плотность",
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "docked={docked}: «{needle}» пропал: {texts:?}"
                );
            }
            // Выбор формы доступен только при назначенном Volume-графе.
            assert!(!texts.iter().any(|t| t == "Сфера"));
            world.fog_volume_nodes[0].shader = 1;
            world.fog_volume_nodes[0].shadow_steps = 2;
            if !docked {
                // Нижние поля материала проверяем в развёрнутом окне.
                session.capture_float_rect(
                    crate::editor::WIN_DETAILS,
                    egui::Rect::from_min_size(egui::pos2(40., 40.), egui::vec2(400., 740.)),
                );
            }
            let _ = run(&material_ctx, &mut world, &mut session);
            let texts = run(&material_ctx, &mut world, &mut session);
            for needle in [
                "Объёмный материал",
                "Сфера",
                "Бокс",
                "Self-shadow distance, м",
            ] {
                assert!(
                    texts.iter().any(|t| t.trim() == needle),
                    "docked={docked}: «{needle}» пропал: {texts:?}"
                );
            }
        }
    }
}

#[cfg(test)]
mod scene_scatter_guard {
    use super::super::*;

    #[test]
    fn object_inspector_has_no_scatter_component() {
        for zoom in [1.0, 2.0] {
            for docked in [true, false] {
                let mut session = crate::editor::test_session();
                session.details.open = true;
                session.details.docked = docked;
                let mut world = World::from_scene(&crate::scene::SceneData::demo());
                session.select_entity_slot(&world, EntitySlot::Object(0));
                let ctx = egui::Context::default();
                ctx.set_zoom_factor(zoom);
                for legacy in [false, true] {
                    world.instances[0].grass = legacy.then(Default::default);
                    use crate::details::InspectorCategory as Cat;
                    for category in std::iter::once(Cat::All).chain(Cat::groups()) {
                        session.details.category = category;
                        let mut labels = Vec::new();
                        for _ in 0..4 {
                            let raw = egui::RawInput {
                                screen_rect: Some(egui::Rect::from_min_size(
                                    egui::Pos2::ZERO,
                                    egui::vec2(1600.0, 900.0),
                                )),
                                ..Default::default()
                            };
                            let mut out = ctx.run_ui(raw, |ui| {
                                egui::CentralPanel::default().show(ui, |ui| {
                                    if docked {
                                        crate::details::docked_ui(ui, &mut world, &mut session);
                                    } else {
                                        crate::details::float_ui(ui, &mut world, &mut session);
                                    }
                                });
                            });
                            out.textures_delta.clear();
                            labels = out
                                .shapes
                                .iter()
                                .filter_map(|s| match &s.shape {
                                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                                    _ => None,
                                })
                                .collect();
                        }
                        assert!(
                            category != Cat::Geometry || labels.iter().any(|t| t.contains("LOD")),
                            "{docked}/{zoom}: {labels:?}"
                        );
                        for obsolete in [
                            "Расселение",
                            "Добавить расселение",
                            "Удалить расселение",
                            "Кустов:",
                        ] {
                            assert!(
                                !labels.iter().any(|t| t.contains(obsolete)),
                                "{docked}/{zoom}, category={category:?}, legacy={legacy}: {obsolete}"
                            );
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod material_pass_section_guard {
    use super::super::*;

    type TextBox = (String, egui::Rect, egui::Rect);

    fn run_details(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
    ) -> Vec<TextBox> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1600.0),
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
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                    c.clip_rect,
                )),
                _ => None,
            })
            .collect()
    }

    fn assert_visible(texts: &[TextBox], needle: &str) {
        let Some((_, rect, clip)) = texts.iter().find(|(t, _, _)| t.contains(needle)) else {
            panic!("«{needle}» пропал: {texts:?}");
        };
        let visible = clip.intersect(*rect);
        assert!(
            (visible.width() - rect.width()).abs() < 0.5
                && (visible.height() - rect.height()).abs() < 0.5,
            "«{needle}» обрезан: text={rect:?}, clip={clip:?}"
        );
    }

    #[test]
    fn decal_override_inspector_visible_dock_and_float() {
        use graphon_render::shader_graph::{SgParam, SgParamValue, ShaderGraph};
        let uid = 0xDECA123;
        let path =
            std::env::temp_dir().join(format!("graphon_decal_guard_{}.gdm", std::process::id()));
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let _cleanup = Cleanup(path.clone());
        let mut mat = crate::graphon_material::DecalMaterial::new("guard");
        mat.shader = Some(crate::scene::GesRef {
            uid,
            path: "shader_graphs/decal_guard.gsg".into(),
        });
        mat.sg_params
            .insert("strength_guard".into(), SgParamValue::Scalar(0.7));
        std::fs::write(&path, mat.to_gdm_string().unwrap()).unwrap();
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut g = ShaderGraph::new_decal("guard");
            g.params.push(SgParam {
                name: "strength_guard".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                exposed: true,
                options: None,
                range: Some([0.0, 1.0]),
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            });
            world.shader_graphs.insert(uid, g);
            world
                .shader_graph_paths
                .insert(uid, "shader_graphs/decal_guard.gsg".into());
            world.decals[0].material = Some(crate::scene::GesRef {
                uid: 0,
                path: path.to_string_lossy().into_owned(),
            });
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = docked;
            session.select_entity_slot(&world, EntitySlot::Decal(0));
            if !docked {
                session.capture_float_rect(
                    crate::editor::WIN_DETAILS,
                    egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(320.0, 1600.0)),
                );
            }
            let _ = run_details(&ctx, &mut world, &mut session);
            let texts = run_details(&ctx, &mut world, &mut session);
            for needle in [
                "Параметры графа",
                "strength_guard",
                "сброс",
                "Металл ассета",
                "Текстуры ассета",
                "Albedo",
                "Normal",
                "Metallic / Roughness",
                "Tint",
                "Alpha ассета",
                "Плотность",
            ] {
                assert_visible(&texts, needle);
            }
        }
    }

    #[test]
    fn pbr_culling_visible_in_docked_and_floating_material_inspectors() {
        let uid = 0xF21E_0000_0000_C011;
        for zoom in [1.0, 2.0] {
            for docked in [true, false] {
                for asset in [false, true] {
                    let ctx = egui::Context::default();
                    ctx.set_zoom_factor(zoom);
                    let mut world = World::from_scene(&crate::scene::SceneData::demo());
                    world.materials.insert(
                        uid,
                        crate::graphon_material::GraphonMaterial::new("pbr_guard"),
                    );
                    world
                        .material_paths
                        .insert(uid, "materials/pbr_guard.gmat".into());
                    let sm = world.instances[0]
                        .instance
                        .surface_mats
                        .get_mut(&0)
                        .unwrap();
                    sm.material.shader = 0;
                    sm.transparent = false;
                    sm.material_asset = if asset { uid } else { 0 };
                    let mut session = crate::editor::test_session();
                    session.details.open = true;
                    session.details.docked = docked;
                    session.selected_surface = Some(0);
                    session.select_entity_slot(&world, EntitySlot::Object(0));
                    if !docked {
                        session.capture_float_rect(
                            crate::editor::WIN_DETAILS,
                            egui::Rect::from_min_size(
                                egui::pos2(20.0, 20.0),
                                egui::vec2(320.0, 1500.0),
                            ),
                        );
                    }
                    let _ = run_details(&ctx, &mut world, &mut session);
                    let _ = run_details(&ctx, &mut world, &mut session);
                    let texts = run_details(&ctx, &mut world, &mut session);
                    assert_visible(&texts, "Отсечение граней");
                    assert_visible(&texts, "Выключено");
                }
            }
        }
    }

    #[test]
    fn glass_depth_inspector_visible_inline_and_asset() {
        let uid = 0xF21E_0000_0000_0301;
        for zoom in [1.0, 2.0] {
            for docked in [true, false] {
                for asset in [false, true] {
                    let ctx = egui::Context::default();
                    ctx.set_zoom_factor(zoom);
                    let mut world = World::from_scene(&crate::scene::SceneData::demo());
                    let mut mat = crate::graphon_material::GraphonMaterial::new("glass_guard");
                    mat.transparent = true;
                    let shader_uid = uid + 1;
                    let shader_path = "shader_graphs/glass_guard.gsg";
                    let mut graph = graphon_render::ShaderGraph::new_surface("Glass guard");
                    graph.kind = graphon_render::SgKind::Glass;
                    graph.nodes[0].kind = graphon_render::shader_graph::SgNodeKind::GlassOutput;
                    world.shader_graphs.insert(shader_uid, graph);
                    world
                        .shader_graph_paths
                        .insert(shader_uid, shader_path.into());
                    mat.shader = Some(crate::scene::GesRef {
                        uid: shader_uid,
                        path: shader_path.into(),
                    });
                    world.materials.insert(uid, mat);
                    world
                        .material_paths
                        .insert(uid, "materials/glass_guard.gmat".into());
                    let sm = world.instances[0]
                        .instance
                        .surface_mats
                        .get_mut(&0)
                        .unwrap();
                    sm.transparent = true;
                    sm.material_asset = if asset { uid } else { 0 };
                    sm.material.shader = if asset { 0 } else { shader_uid };
                    let mut session = crate::editor::test_session();
                    session.reset_scenes("test.ges".into(), &crate::scene::SceneData::demo(), &world);
                    if asset {
                        world.set_planar_material_binding(uid, Some(77));
                    }
                    session.details.open = true;
                    session.details.docked = docked;
                    session.selected_surface = Some(0);
                    session.select_entity_slot(&world, EntitySlot::Object(0));
                    if !docked {
                        session.capture_float_rect(
                            crate::editor::WIN_DETAILS,
                            egui::Rect::from_min_size(
                                egui::pos2(20.0, 20.0),
                                egui::vec2(320.0, 1500.0),
                            ),
                        );
                    }
                    let _ = run_details(&ctx, &mut world, &mut session);
                    let _ = run_details(&ctx, &mut world, &mut session);
                    let texts = run_details(&ctx, &mut world, &mut session);
                    if asset {
                        assert_visible(&texts, "Плоскость отражения");
                        assert_visible(&texts, "Отсутствует: #77");
                    }
                    assert_visible(&texts, "Участие в Glass Depth");
                    assert_visible(&texts, "IOR");
                }
            }
        }
    }

    #[test]
    fn material_passes_section_visible_dock_and_float() {
        let uid = 0xF21E_0000_0000_0300;
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut mat = crate::graphon_material::GraphonMaterial::new("multi");
            mat.passes
                .push(crate::graphon_material::GraphonMaterialPass::new("overlay"));
            world.materials.insert(uid, mat);
            world
                .material_paths
                .insert(uid, "materials/material_pass_guard.gmat".into());
            let Some(sm) = world.instances[0].instance.surface_mats.get_mut(&0) else {
                panic!("демо-объект без секции 0");
            };
            sm.material_asset = uid;
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = docked;
            session.selected_surface = Some(0);
            session.select_entity_slot(&world, EntitySlot::Object(0));
            if !docked {
                session.capture_float_rect(
                    crate::editor::WIN_DETAILS,
                    egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(320.0, 1600.0)),
                );
            }
            let _ = run_details(&ctx, &mut world, &mut session);
            let texts = run_details(&ctx, &mut world, &mut session);
            for needle in [
                "Проходы материала",
                "＋ Проход",
                "Базовый проход",
                "Render Targets (локальные)",
                "Расширенные настройки прохода",
            ] {
                assert_visible(&texts, needle);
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
        session.details.category = crate::details::InspectorCategory::Animation;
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
        for needle in ["Анимация", "Контроллер анимации", "NLA:", "Аниматор:", "Скелет:"] {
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
        for needle in ["Анимация", "Контроллер анимации", "NLA:", "Аниматор:", "Скелет:"] {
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
    use super::*;

    /// Страж видимости секции «Игровой UI» (egui-layout-guard): канвас —
    /// объект в иерархии («＋Canvas», носитель SceneCanvas), секция рисуется
    /// в инспекторе выделенного в ОБЕИХ вариантах окна (док + плавающее).
    /// Опорные подписи — снизу сгиба секции (хинт биндингов и «+ биндинг»).
    /// У пустышки без канваса секции нет (гейт на Some).
    #[test]
    fn canvas_section_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        // Носитель: группа с канвасом + камера с канвасом (второй носитель).
        world.groups.push(crate::world::GroupNode {
            id: crate::scene::new_scene_id(),
            name: "меню-группа".into(),
            canvas: Some(crate::scene::SceneCanvas {
                view_model: String::new(),
                item_templates: Vec::new(),
                doc: "ui/demo.gui".into(),
                order: 0,
                bindings: vec![crate::scene::CanvasBinding {
                    var: "hp".into(),
                    path: "bar.progress_bar.value".into(),
                    ..Default::default()
                }],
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
            post_stack: Vec::new(),
            ortho_size: crate::scene::DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: Some(crate::scene::SceneCanvas {
                view_model: String::new(),
                item_templates: Vec::new(),
                doc: "ui/demo.gui".into(),
                order: 1,
                bindings: Vec::new(),
            }),
        });
        let ctx = egui::Context::default();
        let run = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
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

        // Носитель-группа: заголовок секции, пикер, блок биндингов
        // (нижняя опора «+ биндинг» — сгиб секции) и тип «Канвас».
        let gi = world.groups.len() - 1;
        session.select_entity_slot(&world, EntitySlot::Group(gi));
        for needle in [
            "Канвас",
            "Игровой UI",
            "канвас",
            "события и свойства канваса адресуют эту сущность",
            "биндинги: переменная графа → свойство",
            "bar.progress_bar.value",
            "+ биндинг",
            "ViewModel (.guivm)",
            "Шаблоны элементов (.guit)",
            "+ шаблон",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док (группа): «{needle}» пропал: {texts:?}"
            );
        }
        // Носитель-камера: та же секция.
        session.select_entity_slot(&world, EntitySlot::Camera(world.cameras.len() - 1));
        for needle in [
            "Игровой UI",
            "события и свойства канваса адресуют эту сущность",
        ] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док (камера): «{needle}» пропал: {texts:?}"
            );
        }
        // Пустышка без канваса: секции нет (гейт на Some).
        world.groups.push(crate::world::GroupNode {
            id: crate::scene::new_scene_id(),
            name: "обычная пустышка".into(),
            ..Default::default()
        });
        session.select_entity_slot(&world, EntitySlot::Group(world.groups.len() - 1));
        let texts = run(&mut world, &mut session);
        for needle in ["Игровой UI", "+ биндинг"] {
            assert!(
                !texts.iter().any(|t| t.contains(needle)),
                "док (пустышка): секция «{needle}» должна отсутствовать"
            );
        }
        // Плавающее окно: первый кадр — sizing-пасс (ловушка №3), проверяем
        // со второго. «+ биндинг» ниже валика скролла окна — опоры из
        // видимой части, полную длину хвоста проверяет док-вариант.
        session.select_entity_slot(&world, EntitySlot::Group(gi));
        session.details.docked = false;
        let _ = run(&mut world, &mut session);
        for needle in ["Игровой UI", "канвас", "bar.progress_bar.value"] {
            let texts = run(&mut world, &mut session);
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал: {texts:?}"
            );
        }
    }
}

#[cfg(test)]
mod asset_drop_target_headless {
    use super::super::*;
    use crate::content_browser::{AssetKind, DragAsset};

    fn input(events: Vec<egui::Event>) -> egui::RawInput {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 300.0),
        ));
        raw.events = events;
        raw
    }

    fn button(pos: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        }
    }

    /// Один кадр центральной панели; тело вызывается ровно один раз.
    fn frame<R>(
        ctx: &egui::Context,
        raw: egui::RawInput,
        body: impl FnOnce(&mut egui::Ui) -> R,
    ) -> R {
        let mut body = Some(body);
        let mut out: Option<R> = None;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::no_frame().show(ctx, |ui| {
                if let Some(body) = body.take() {
                    out = Some(body(ui));
                }
            });
        });
        full.textures_delta.clear();
        out.expect("центральная панель должна отработать кадр")
    }

    fn set_material(ui: &mut egui::Ui) {
        if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
            egui::DragAndDrop::set_payload(
                ui.ctx(),
                DragAsset {
                    key: "assets/materials/m.gmat".into(),
                    label: "m".into(),
                    kind: AssetKind::Material,
                    rel: "materials/m.gmat".into(),
                },
            );
        }
    }

    fn target_rect() -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(120.0, 40.0))
    }

    /// Валидный тип + accept: релиз под указателем возвращает owned-груз и
    /// очищает payload ещё внутри кадра (общий финализатор его не увидит).
    #[test]
    fn valid_kind_and_accept_returns_and_clears_on_release() {
        let ctx = egui::Context::default();
        let rect = target_rect();
        let _ = frame(&ctx, input(vec![]), |ui| set_material(ui));
        let _ = frame(
            &ctx,
            input(vec![
                egui::Event::PointerMoved(rect.center()),
                button(rect.center(), true),
            ]),
            |ui| {
                set_material(ui);
                assert!(
                    asset_drop_target(
                        ui,
                        rect,
                        &[AssetKind::Material],
                        |rel| !rel.is_empty(),
                        "Назначить ассет",
                    )
                    .is_none(),
                    "до релиза груз не отдаётся"
                );
            },
        );
        let (drag, alive) = frame(&ctx, input(vec![button(rect.center(), false)]), |ui| {
            set_material(ui);
            let drag = asset_drop_target(
                ui,
                rect,
                &[AssetKind::Material],
                |rel| !rel.is_empty(),
                "Назначить ассет",
            );
            let alive = egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx());
            (drag, alive)
        });
        let drag = drag.expect("валидный drop обязан вернуть груз");
        assert_eq!(drag.rel, "materials/m.gmat");
        assert_eq!(drag.kind, AssetKind::Material);
        assert!(!alive, "валидный drop очищает payload в том же кадре");
    }

    /// Чужой тип: цель остаётся невалидной, груз не забирается.
    #[test]
    fn invalid_kind_is_rejected_and_kept() {
        let ctx = egui::Context::default();
        let rect = target_rect();
        let start = |ui: &mut egui::Ui| {
            if !egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset {
                        key: "assets/sounds/s.wav".into(),
                        label: "s".into(),
                        kind: AssetKind::Sound,
                        rel: "sounds/s.wav".into(),
                    },
                );
            }
        };
        let _ = frame(&ctx, input(vec![]), |ui| start(ui));
        let _ = frame(
            &ctx,
            input(vec![
                egui::Event::PointerMoved(rect.center()),
                button(rect.center(), true),
            ]),
            |ui| start(ui),
        );
        let (drag, alive) = frame(&ctx, input(vec![button(rect.center(), false)]), |ui| {
            start(ui);
            let drag = asset_drop_target(
                ui,
                rect,
                &[AssetKind::Material],
                |_| true,
                "Назначить ассет",
            );
            let alive = egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx());
            (drag, alive)
        });
        assert!(drag.is_none(), "чужой тип не назначается");
        assert!(alive, "невалидный груз не съедается полем");
    }

    /// Тип подходит, но фильтр поля reject — тоже отказ без забора груза.
    #[test]
    fn accept_filter_rejection_keeps_payload() {
        let ctx = egui::Context::default();
        let rect = target_rect();
        let _ = frame(&ctx, input(vec![]), |ui| set_material(ui));
        let _ = frame(
            &ctx,
            input(vec![
                egui::Event::PointerMoved(rect.center()),
                button(rect.center(), true),
            ]),
            |ui| set_material(ui),
        );
        let (drag, alive) = frame(&ctx, input(vec![button(rect.center(), false)]), |ui| {
            set_material(ui);
            let drag = asset_drop_target(
                ui,
                rect,
                &[AssetKind::Material],
                |rel| rel.ends_with(".gsg"),
                "Назначить ассет",
            );
            let alive = egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx());
            (drag, alive)
        });
        assert!(drag.is_none(), "accept=false — поле не принимает файл");
        assert!(alive, "отказ фильтра не съедает груз");
    }

    /// Плавающее окно над полем перехватывает точку: скрытый ComboBox под ним
    /// не показывает preview и не потребляет drop.
    #[test]
    fn covered_target_does_not_consume_drop() {
        let ctx = egui::Context::default();
        let rect = target_rect();
        let run = |raw: egui::RawInput| {
            frame(&ctx, raw, |ui| {
                set_material(ui);
                let drag = asset_drop_target(
                    ui,
                    rect,
                    &[AssetKind::Material],
                    |_| true,
                    "Назначить ассет",
                );
                egui::Area::new(egui::Id::new("covering_window"))
                    .order(egui::Order::Middle)
                    .fixed_pos(rect.min)
                    .interactable(true)
                    .show(ui.ctx(), |ui| {
                        ui.allocate_exact_size(rect.size(), egui::Sense::click());
                    });
                drag
            })
        };
        let _ = run(input(vec![]));
        let _ = run(input(vec![
            egui::Event::PointerMoved(rect.center()),
            button(rect.center(), true),
        ]));
        let drag = run(input(vec![button(rect.center(), false)]));
        assert!(drag.is_none(), "закрытая окном цель не должна сработать");
    }

    /// Сквозная проверка пикера инспектора: дроп .gmat на ComboBox даёт
    /// существующий Assign(rel) — без записи на диск и без смены CWD
    /// (закрытый ComboBox не обходит assets/).
    #[test]
    fn picker_combo_drop_assigns_material() {
        let ctx = egui::Context::default();
        let rect = std::cell::Cell::new(egui::Rect::NOTHING);
        let run = |raw: egui::RawInput| {
            frame(&ctx, raw, |ui| {
                set_material(ui);
                let scope = ui.scope(|ui| {
                    asset_pick_ui_labeled_filtered(
                        ui,
                        egui::Id::new("dnd_pick_material"),
                        &[AssetKind::Material],
                        None,
                        None,
                        |_| true,
                    )
                });
                rect.set(scope.response.rect);
                let alive = egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx());
                (scope.inner, alive)
            })
        };
        let _ = run(input(vec![]));
        let center = rect.get().center();
        let _ = run(input(vec![
            egui::Event::PointerMoved(center),
            button(center, true),
        ]));
        let (change, alive) = run(input(vec![button(center, false)]));
        match change {
            PickChange::Assign(rel) => assert_eq!(rel, "materials/m.gmat"),
            _ => panic!("дроп на ComboBox обязан вернуть Assign"),
        }
        assert!(!alive, "пикер забирает валидный груз");
    }
}

#[cfg(test)]
mod particles_section_guard {
    use super::super::*;

    pub(super) type TextBox = (String, egui::Rect, egui::Rect);

    pub(super) fn run_details(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        docked: bool,
        events: Vec<egui::Event>,
    ) -> Vec<TextBox> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 1280.0),
        ));
        raw.events = events;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    crate::details::docked_ui(ui, world, session);
                } else {
                    crate::details::float_ui(ui, world, session);
                }
            });
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                    c.clip_rect,
                )),
                _ => None,
            })
            .collect()
    }

    pub(super) fn assert_fully_visible(texts: &[TextBox], needle: &str, docked: bool) {
        let Some((_, rect, clip)) = texts.iter().find(|(t, _, _)| t.contains(needle)) else {
            panic!("docked={docked}: «{needle}» пропал из кадра: {texts:?}");
        };
        let visible = clip.intersect(*rect);
        assert!(
            (visible.width() - rect.width()).abs() < 0.5
                && (visible.height() - rect.height()).abs() < 0.5,
            "docked={docked}: «{needle}» обрезан: text={rect:?}, clip={clip:?}"
        );
    }

    /// Все настройки выбранной системы видны в «Параметрах» после удаления
    /// отдельного окна «Частицы». Проверяются dock и floating при их дефолтной
    /// ширине; опоры — хвост «Рендера» и кнопки пикера (egui-layout-guard).
    #[test]
    fn particles_fields_visible_headless_both_variants() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut session = crate::editor::test_session();
            session.details.open = true;
            session.details.docked = docked;
            session.select_entity_slot(&world, EntitySlot::Particles(0));
            world.particles[0].params.blend = crate::particles::ParticleBlend::Distortion;
            world.particles[0].params.normal_texture = Some("textures/test_normal.png".into());
            world.particles[0].params.color_over_lifetime =
                Some(crate::particles::GradientParam::Asset {
                    asset: crate::scene::GesRef {
                        uid: 0,
                        path: String::new(),
                    },
                });
            if !docked {
                // Высота увеличена, чтобы проверить хвост без прокрутки; ширина
                // остаётся штатной (280), где раньше обрезались кнопки пикера.
                session.capture_float_rect(
                    crate::editor::WIN_DETAILS,
                    egui::Rect::from_min_size(egui::pos2(20.0, 20.0), egui::vec2(280.0, 1240.0)),
                );
            }
            let _ = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            let texts = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            for needle in [
                "Скорость",
                "Между min-макс",
                "Демпфирование",
                "По времени жизни",
                "Ассет .gecv",
                "Костёр",
                "✎",
                "⏏",
                "Атлас",
                "Сила нормали",
                "Маска искажения",
                "Сила искажения",
            ] {
                assert_fully_visible(&texts, needle, docked);
            }

            // Flow map — ветка Alpha ниже normal-полей. Проверяем обе
            // раскладки после смены контента, с прогревом кадра.
            world.particles[0].params.blend = crate::particles::ParticleBlend::Alpha;
            world.particles[0].params.flow_texture = Some("textures/test_flow.png".into());
            world.particles[0].params.depth_write = true;
            world.particles[0].params.cast_shadows = true;
            world.particles[0].params.motion_vectors = true;
            let _ = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            let texts = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            for needle in [
                "Flow map",
                "Сила потока",
                "Дизеринг альфы",
                "Запись глубины",
                "Отбрасывать тени",
                "Векторы движения",
                "Порог альфа-среза",
            ] {
                assert_fully_visible(&texts, needle, docked);
            }

            // Shader Graph и его диагностика не должны обрезать общий хвост
            // «Рендера» в узком доке и плавающем окне.
            world.particles[0].params.material = Some("materials/missing_particle.gmat".into());
            let _ = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            let texts = run_details(&ctx, &mut world, &mut session, docked, Vec::new());
            for needle in [
                "Shader Graph",
                "Материал",
                "не загружен или не найден",
                "Flow map",
                "Сила потока",
            ] {
                assert_fully_visible(&texts, needle, docked);
            }
        }
    }

    /// Правка params не сбрасывает поворот/масштаб local, полученные при
    /// reparent, и записывается обычной undo-командой инспектора.
    #[test]
    fn particle_params_edit_preserves_local_and_supports_undo() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.select_entity_slot(&world, EntitySlot::Particles(0));
        let local = glam::Mat4::from_scale_rotation_translation(
            glam::Vec3::new(2.0, 3.0, 4.0),
            glam::Quat::from_rotation_y(0.7),
            glam::Vec3::new(5.0, 6.0, 7.0),
        );
        world.particles[0].local = local;
        world.particles[0].transform = local;
        let looping = world.particles[0].params.looping;
        let _ = run_details(&ctx, &mut world, &mut session, true, Vec::new());
        let texts = run_details(&ctx, &mut world, &mut session, true, Vec::new());
        let click = texts
            .iter()
            .find(|(t, _, _)| t.contains("Цикл"))
            .map(|(_, r, _)| r.center())
            .expect("чекбокс «Цикл» виден");
        let _ = run_details(
            &ctx,
            &mut world,
            &mut session,
            true,
            vec![
                egui::Event::PointerMoved(click),
                egui::Event::PointerButton {
                    pos: click,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let _ = run_details(
            &ctx,
            &mut world,
            &mut session,
            true,
            vec![egui::Event::PointerButton {
                pos: click,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        assert_eq!(world.particles[0].params.looping, !looping);
        assert_eq!(world.particles[0].local, local);
        session.undo(&mut world);
        assert_eq!(world.particles[0].params.looping, looping);
        assert_eq!(world.particles[0].local, local);
    }
}

#[test]
fn decal_material_rebase_preserves_per_decal_color_and_alpha() {
    let mut previous = crate::graphon_material::DecalMaterial::new("decal");
    previous.tint = [0.5, 0.25, 1.0];
    previous.alpha = 0.25;
    let original_color = Vec3::new(0.8, 0.6, 0.4);
    let mut snapshot = graphon_render::snapshot::DecalSnapshot {
        id: 1,
        shader: 0,
        sg_identity_hash: 0,
        sg_params_key: 0,
        model: Mat4::IDENTITY,
        inv_model: Mat4::IDENTITY,
        color: original_color * Vec3::from_array(previous.tint),
        alpha: 0.6 * previous.alpha,
        roughness: 0.5,
        metal: 0.0,
        albedo_layer: 0,
        normal_layer: 0,
        mr_layer: 0,
        blend: 0,
    };
    decal_unapply_material(&mut snapshot, &previous);
    assert!((snapshot.color - original_color).length() < 1e-5);
    assert!((snapshot.alpha - 0.6).abs() < 1e-6);
}

#[path = "sky_selection_guard.rs"]
mod sky_selection_guard;

#[path = "time_of_day_guard.rs"]
mod time_of_day_guard;

#[test]
fn reflection_plane_inspector_controls_visible_in_narrow_panel() {
    let mut world = crate::world::World::from_scene(&crate::scene::SceneData::empty());
    let mut session = crate::editor::test_session();
    session.add_reflection_plane(&mut world, (10., 10.));
    let idx = session.selected_group.unwrap();
    let ctx = egui::Context::default();
    let mut visible = Vec::new();
    for frame in 0..3 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO, egui::vec2(320., 720.),
            )),
            time: Some(frame as f64 / 60.0),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| inspect_group(ui, &mut world, idx, &mut session));
        out.textures_delta.clear();
        visible = out.shapes.iter().filter_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t)
                if s.clip_rect.intersects(egui::Rect::from_min_size(t.pos, t.galley.size())) =>
            {
                Some(t.galley.job.text.clone())
            }
            _ => None,
        }).collect::<Vec<_>>();
    }
    for label in ["Планарное отражение", "Захват включён", "Ограничить область", "масштаб X и Z", "Масштаб захвата", "Тени в отражении"] {
        assert!(visible.iter().any(|s| s.contains(label)), "missing {label}: {visible:?}");
    }
}
