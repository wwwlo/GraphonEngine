//! Смоук-тесты раскладки панели (этап R9: механический вынос без изменения логики).
use super::*;

use super::*;

/// Страж растягивания окна текстурным параметром (регресс 2026-10-29):
/// строка «текстура» в Blackboard показывала ComboBox с ПОЛНЫМ путём
/// (~370 px) + подпись «нет в библиотеке» (~130 px) — шире колонки 300,
/// вертикальная ScrollArea тянется за контентом, а холст каждый кадр
/// доедает available — окно росло (+150 px/кадр) на
/// example_foliage_surface.gsg. Подпись кнопки — имя файла с эллипсисом.
#[test]
fn texture_param_window_does_not_grow() {
    // The guard covers the original long-path Blackboard case even after
    // project assets have been migrated in place.
    let text = include_str!(
        "../../../graphon_render/src/shader_graph/tests/fixtures/p1/example_foliage_surface.gsg"
    );
    let g = shader_graph::ShaderGraph::from_gsg_str(text).expect("читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/examples/example_foliage_surface.gsg");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    session.shader_panel.palette_open = true;
    session.shader_panel.wgsl_open = true;
    session.shader_panel.minimap_on = true;
    session.shader_panel.mat_preview_on = true;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut widths: Vec<f32> = Vec::new();
    for _ in 0..8 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                if let Some(rect) = out.shown {
                    widths.push(rect.width().round());
                }
            });
        });
        full.textures_delta.clear();
    }
    let (first, last) = (widths[0], widths[widths.len() - 1]);
    assert!(
        last <= first + 1.0,
        "окно растёт по кадрам на foliage: {widths:?}"
    );
}

/// Страж тела ноды SamplerState (настройки на канвасе, вынесены из
/// «Деталей»): метки «Фильтр»/«Адрес»/«Анизо» идут друг под другом на
/// теле ноды; у «Образца текстуры» на теле — «Мип». Ничего не выделено —
/// колонка «Детали» этих меток не содержит.
#[test]
fn sampler_state_body_rows_stack_on_canvas() {
    let mut g = shader_graph::ShaderGraph::new_surface("сэмплер на канвасе");
    g.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::SamplerState {
            filter: Default::default(),
            wrap: Default::default(),
            aniso: Default::default(),
        },
    ));
    g.nodes.push(SgNode::new(
        2,
        [340.0, 40.0],
        SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_sampler_body.gsg");
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    assert!(!changed, "рендер не должен мутировать состояние");
    let at = |needle: &str| -> egui::Pos2 {
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == needle {
                    return t.pos;
                }
            }
        }
        let all: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        panic!("нет метки «{needle}» в кадре; тексты: {all:?}")
    };
    let filter = at("Фильтр");
    let wrap = at("Адрес");
    let aniso = at("Анизо");
    if !(wrap.y > filter.y + 8.0) {
        let interesting: Vec<(String, egui::Pos2)> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t)
                    if [
                        "Фильтр",
                        "Адрес",
                        "Анизо",
                        "Мип",
                        "Linear",
                        "Repeat",
                        "Выкл",
                        "Авто (Standard)",
                    ]
                    .contains(&t.galley.job.text.as_str()) =>
                {
                    Some((t.galley.job.text.clone(), t.pos))
                }
                _ => None,
            })
            .collect();
        panic!("раскладка тел нод: {interesting:?}");
    }
    assert!(
        aniso.y > wrap.y + 8.0,
        "«Анизо» под «Адресом»: wrap={wrap:?} aniso={aniso:?}"
    );
    // «Мип» — тело соседней ноды «Образец текстуры» (правая колонка
    // канваса), примерно на одной высоте с первой строкой сэмплера.
    let mip = at("Мип");
    assert!(
        mip.x > filter.x + 100.0 && (mip.y - filter.y).abs() < 60.0,
        "«Мип» на теле образца текстуры правее сэмплера: filter={filter:?} mip={mip:?}"
    );
}

/// Страж строк «Деталей» ноды SamplerState (по образцу Unity Sampler
/// State): метки «Фильтр»/«Адрес UV»/«Анизотропия» идут друг под
/// другом в колонке «Детали» (не в одну строку, выравнивание по левому
/// краю) — регресс-защита добавленных виджетов настроек сэмплера.
/// Колонка гоняется напрямую (body_ui выделение пересобирает из
/// snarl-стейта — здесь это не предмет стража).
#[test]
fn sampler_state_details_rows_stack_in_window() {
    let mut g = shader_graph::ShaderGraph::new_surface("сэмплер");
    g.nodes.push(SgNode::new(
        1,
        [120.0, 80.0],
        SgNodeKind::SamplerState {
            filter: Default::default(),
            wrap: Default::default(),
            aniso: Default::default(),
        },
    ));
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/sampler_state_details_guard.gsg");
    let sel = session
        .shader_panel
        .snarl
        .node_ids()
        .find(|(_, n)| matches!(n.kind, SgNodeKind::SamplerState { .. }))
        .map(|(nid, _)| nid.0)
        .expect("нода в графе");
    session.shader_panel.selected = vec![sel];
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.set_width(crate::sg_details::DETAILS_WIDTH);
            crate::sg_details::details_ui(ui, &mut world, &mut session.shader_panel, &mut changed);
        });
    });
    full.textures_delta.clear();
    assert!(!changed, "рендер не должен мутировать состояние");
    let at = |needle: &str| -> egui::Pos2 {
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == needle {
                    return t.pos;
                }
            }
        }
        let all: Vec<String> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        panic!("нет метки «{needle}» в кадре; тексты: {all:?}")
    };
    let filter = at("Фильтр");
    let wrap = at("Адрес UV");
    let aniso = at("Анизотропия");
    assert!(
        wrap.y > filter.y + 10.0,
        "«Адрес UV» под «Фильтром»: filter={filter:?} wrap={wrap:?}"
    );
    assert!(
        aniso.y > wrap.y + 10.0,
        "«Анизотропия» под «Адресом UV»: wrap={wrap:?} aniso={aniso:?}"
    );
    assert!(
        (filter.x - wrap.x).abs() < 2.0 && (wrap.x - aniso.x).abs() < 2.0,
        "строки выровнены по левому краю: filter={filter:?} wrap={wrap:?} aniso={aniso:?}"
    );
}

/// Страж растягивания окна на реальном примере (регресс SG24):
/// открытие example_water_surface.wgsl («Импорт как граф») растягивало
/// окно по горизонтали бесконечно (+52 px/кадр): строки констант vec3 в
/// Blackboard были шире колонки — ScrollArea раздувался под контент, а
/// холст каждый кадр съедал остаток «available». Двухстрочная компоновка
/// строк Blackboard удерживает колонку в ширине 300 px.
#[test]
fn water_example_window_does_not_grow() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_water_surface.gsg"
    ))
    .expect("пример из examples на месте");
    let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    // Палитра закрыта: с ней контент шире окна 920 — её поведение
    // проверяет palette_window_settles_without_growth ниже.
    session.shader_panel.palette_open = false;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut widths: Vec<f32> = Vec::new();
    for _ in 0..8 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                if let Some(rect) = out.shown {
                    widths.push(rect.width());
                }
            });
        });
        full.textures_delta.clear();
    }
    assert!(
        widths[widths.len() - 1] <= widths[0] + 1.0,
        "окно растёт по кадрам: {widths:?}"
    );
}

/// Рерут (точка перенаправления, капсула Unity-стиля) не ломает холст: нода
/// с рамкой-капсулой рисуется несколькими кадрами (новые пути отрисовки
/// пинов/шапок), переживает пересборку модели из snarl и round-trip .gsg.
#[test]
fn reroute_node_draws_and_roundtrips() {
    let mut g = shader_graph::ShaderGraph::new_surface("рерут");
    g.nodes
        .push(SgNode::new(3, [120.0, 80.0], SgNodeKind::ObjectAlbedo));
    g.nodes
        .push(SgNode::new(2, [260.0, 90.0], SgNodeKind::Reroute));
    g.edges.push(shader_graph::SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    g.edges.push(shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let s = g.to_gsg_string().unwrap();
    let g2 = ShaderGraph::from_gsg_str(&s).unwrap();
    assert!(g2
        .nodes
        .iter()
        .any(|nd| matches!(nd.kind, SgNodeKind::Reroute)));

    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g2, "shader_graphs/test_reroute.gsg");
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut dot_centers: Vec<egui::Pos2> = Vec::new();
    for _frame in 0..4 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        // Пины рерута — кольца r≈3.2 (в координатах графа) на КОНЦАХ
        // капсулы: разнос 10px по X (= шаг пин-колонок), Y совпадает.
        // Обычные пины — r=5 (наведение растянуло бы до 6, но в headless
        // курсора нет). Цвет не проверяем: snarl на малом зуме гасит пины
        // целиком (RGB и альфа). Центры — в координатах графа (холст
        // headless-окна стартует с зумом 0.5).
        let Some((t, _)) = session.shader_panel.canvas_view else {
            return;
        };
        let to_local = |p: egui::Pos2| (p - t.translation) / t.scaling;
        let mut rings: Vec<egui::Pos2> = Vec::new();
        let mut frame_dots: Vec<egui::Pos2> = Vec::new();
        for clipped in &full.shapes {
            if let egui::Shape::Circle(c) = &clipped.shape {
                let local_r = c.radius / t.scaling;
                if local_r > 3.0 && local_r < 3.4 {
                    rings.push(to_local(c.center));
                } else if local_r > 1.0 && local_r < 1.2 {
                    frame_dots.push(to_local(c.center));
                }
            }
        }
        if !rings.is_empty() {
            assert_eq!(frame_dots.len(), 2, "точка в каждом кольце: {frame_dots:?}");
            for dot in &frame_dots {
                assert!(
                    rings.iter().any(|c| c.distance(*dot) < 0.5),
                    "точка не в кольце: {dot:?} ∉ {rings:?}"
                );
            }
            dot_centers = rings;
        }
        full.textures_delta.clear();
    }
    assert_eq!(
        dot_centers.len(),
        2,
        "капсула = два кольца-пина: {dot_centers:?}"
    );
    assert!(
        ((dot_centers[0].x - dot_centers[1].x).abs() - 10.0).abs() < 0.5
            && (dot_centers[0].y - dot_centers[1].y).abs() < 0.5,
        "кольца не на концах капсулы (разнос 10px): {dot_centers:?}"
    );
    // Пересборка модели из snarl сохраняет ноду и оба ребра.
    let m = session.shader_panel.model();
    assert!(m
        .nodes
        .iter()
        .any(|nd| matches!(nd.kind, SgNodeKind::Reroute)));
    assert!(m
        .edges
        .iter()
        .any(|ed| ed.from_node == 3 && ed.to_node == 2 && ed.to_port == 0));
    assert!(m
        .edges
        .iter()
        .any(|ed| ed.from_node == 2 && ed.to_node == 1 && ed.to_port == 0));
}

/// Страж независимых сворачиваний (Unreal): гейты has_body — шеврон
/// шапки прячет тело целиком, «▲» на превью — только миниатюру (тело с
/// инлайн-редактором живо, у превью-ноды остаётся строка возврата);
/// флаги едут в model() (→ .gsg, см. render-тест
/// node_collapse_flags_yaml_roundtrip). Отрисовка превью покрыта
/// node_previews_toggle_and_size; тесселяцию в headless не проверяем —
/// раскладка snarl в голом CentralPanel не устоялась (поймано пробой).
#[test]
fn node_collapse_body_and_preview_independent() {
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(
        shader_graph::ShaderGraph::new_surface("сворачивание"),
        "shader_graphs/test_collapse.gsg",
    );
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 20.0),
        SgNode::new(3, [20.0, 20.0], SgNodeKind::Uv),
    );
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 320.0),
        SgNode::new(2, [20.0, 320.0], SgNodeKind::ConstantScalar { value: 0.75 }),
    );
    let node = |s: &crate::editor::EditorSession, id: u64| {
        s.shader_panel
            .snarl
            .node_ids()
            .find(|(_, n)| n.id == id)
            .map(|(nid, _)| nid)
            .unwrap()
    };
    let mut previews = Default::default();
    let mut viewer = GraphViewer {
        mip_stages: Default::default(),
        events: &mut Events::default(),
        kind: SgKind::Surface,
        textures: &[],
        params: &[],
        custom: Vec::new(),
        custom_material: Vec::new(),
        fns: &[],
        favorites: &[],
        transform: egui::emath::TSTransform::IDENTITY,
        snarl_id: egui::Id::new("shader_graph_test"),
        viewport_shift: egui::Vec2::ZERO,
        next_id: 4,
        selected: Vec::new(),
        read_only: false,
        pending_zoom: None,
        previews: &mut previews,
        previews_on: true,
        pending_pan: egui::Vec2::ZERO,
        pin_pos: HashMap::new(),
        node_rects: HashMap::new(),
    };
    let (nid3, nid2) = (node(&session, 3), node(&session, 2));
    let uv = session.shader_panel.snarl[nid3].clone();
    let cst = session.shader_panel.snarl[nid2].clone();
    // Развёрнуты: тело есть у обеих (превью / редактор + превью).
    assert!(viewer.has_body(&uv), "Uv — превью-нода, тело есть");
    assert!(viewer.has_body(&cst), "константа — редактор + превью");
    // «▲» на превью: у константы тело живо (редактор + строка возврата),
    // у превью-ноды — строка возврата.
    let mut cst_hp = cst.clone();
    cst_hp.preview_hidden = Some(true);
    assert!(
        viewer.has_body(&cst_hp),
        "скрытие превью не прячет редактор"
    );
    let mut uv_hp = uv.clone();
    uv_hp.preview_hidden = Some(true);
    assert!(viewer.has_body(&uv_hp), "строка возврата держит тело");
    // Шеврон шапки: тело целиком скрыто у обеих.
    let mut uv_c = uv.clone();
    uv_c.collapsed = true;
    assert!(!viewer.has_body(&uv_c), "шеврон прячет тело превью-ноды");
    let mut cst_c = cst.clone();
    cst_c.collapsed = true;
    assert!(
        !viewer.has_body(&cst_c),
        "шеврон прячет и редактор, и скрытое превью"
    );
    // collapsed главнее preview_hidden (восстановление только через шеврон).
    let mut cst_both = cst.clone();
    cst_both.collapsed = true;
    cst_both.preview_hidden = Some(true);
    assert!(!viewer.has_body(&cst_both));
    // Глобальный тумблер «Превью» выкл: превью-нода без тела,
    // константа — только редактор.
    viewer.previews_on = false;
    assert!(!viewer.has_body(&uv_hp), "превью выкл — Uv без тела");
    assert!(
        viewer.has_body(&cst_hp),
        "редактор константы не зависит от превью"
    );
    // Флаги едут в модель (→ .gsg).
    session
        .shader_panel
        .snarl
        .get_node_mut(nid3)
        .unwrap()
        .collapsed = true;
    session
        .shader_panel
        .snarl
        .get_node_mut(nid2)
        .unwrap()
        .preview_hidden = Some(true);
    let m = session.shader_panel.model();
    assert!(m.nodes.iter().find(|n| n.id == 3).unwrap().collapsed);
    let c = m.nodes.iter().find(|n| n.id == 2).unwrap();
    assert!(c.preview_hidden == Some(true) && !c.collapsed);
}

/// Регресс «СКМ на ноду не панорамирует» (2026-10-26): СКМ перехватывается
/// до egui (frame.rs), панель считает пан сама (mmb_down/mmb_last) — драг
/// с ноды двигает канвас, нода стоит на месте; ЛКМ-двиг нод не тронут.
/// Перехват-ветка frame.rs требует живого окна — здесь симулируется её
/// эффект (mmb_down + позиции), механика пана проверена целиком.
#[test]
fn middle_mouse_pans_canvas_over_node() {
    let mut g = shader_graph::ShaderGraph::new_surface("скм");
    g.nodes.push(SgNode::new(3, [20.0, 20.0], SgNodeKind::Uv));
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_mmb.gsg");
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut frame = |session: &mut crate::editor::EditorSession, pos: Option<egui::Pos2>| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        if let Some(p) = pos {
            raw.events.push(egui::Event::PointerMoved(p));
        }
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        full.textures_delta.clear();
    };
    for _ in 0..4 {
        frame(&mut session, None);
    }
    // Экранная позиция ноды — центр её шапки: СКМ-драг начинается НА ноде.
    let (t0, rect) = session.shader_panel.canvas_view.expect("холст прогрет");
    let node_screen = t0 * egui::pos2(20.0, 20.0);
    assert!(
        rect.contains(node_screen),
        "нода в кадре: {node_screen:?} ∉ {rect:?}"
    );
    // Зажали СКМ на ноде (эффект ветки frame.rs) и повели на +30px.
    session.shader_panel.mmb_down = true;
    session.shader_panel.mmb_last = Some(node_screen);
    frame(&mut session, Some(node_screen));
    frame(&mut session, Some(node_screen + egui::vec2(30.0, 0.0)));
    let (t1, _) = session.shader_panel.canvas_view.expect("холст жив");
    let dx = t1.translation.x - t0.translation.x;
    assert!((25.0..=35.0).contains(&dx), "канвас уехал за мышью: +{dx}");
    // Нода не двигалась (ЛКМ-двиг — отдельный канал).
    let uv_pos = session
        .shader_panel
        .model()
        .nodes
        .iter()
        .find(|n| n.id == 3)
        .map(|n| n.pos);
    assert_eq!(uv_pos, Some([20.0, 20.0]), "СКМ не двигает ноду");
    // Отпускание: пан замолкает (эффект Release-ветки frame.rs).
    session.shader_panel.mmb_down = false;
    session.shader_panel.mmb_last = None;
    let before = session.shader_panel.canvas_view.unwrap().0.translation;
    frame(&mut session, Some(node_screen + egui::vec2(60.0, 0.0)));
    let after = session.shader_panel.canvas_view.unwrap().0.translation;
    assert!(
        (after.x - before.x).abs() < 0.5,
        "после отпускания канвас стоит: {:?} → {:?}",
        before,
        after
    );
    assert!(session.shader_panel.mmb_last.is_none());
}

/// Юнит авто-подключения брошенного провода (входная сторона): bool-
/// источник → Select совместим только с cond (порт 2, Bool); vec3-
/// источник — с первым Scalar-входом (Scalar принимает любой float-тип).
#[test]
fn dropped_wire_first_compatible_input() {
    let mut snarl = Snarl::new();
    let src_bool = snarl.insert_node(
        egui::pos2(0.0, 0.0),
        SgNode::new(1, [0.0, 0.0], SgNodeKind::IsNaN),
    );
    let sel = snarl.insert_node(
        egui::pos2(200.0, 0.0),
        SgNode::new(2, [200.0, 0.0], SgNodeKind::Select),
    );
    let bool_out = egui_snarl::OutPinId {
        node: src_bool,
        output: 0,
    };
    assert_eq!(
        first_compatible_input(&snarl, sel, bool_out),
        Some(2),
        "bool проходит только в cond"
    );
    let src_vec3 = snarl.insert_node(
        egui::pos2(0.0, 100.0),
        SgNode::new(
            3,
            [0.0, 100.0],
            SgNodeKind::ConstantColor {
                value: [1.0, 0.0, 0.0],
            },
        ),
    );
    let vec3_out = egui_snarl::OutPinId {
        node: src_vec3,
        output: 0,
    };
    assert_eq!(
        first_compatible_input(&snarl, sel, vec3_out),
        Some(0),
        "vec3 — в первый Scalar-вход"
    );
}

/// Юнит авто-подключения брошенного провода (выходная сторона): у
/// SampleTexture (rgb vec3 + alpha scalar) в bool-вход (And) не идёт
/// ничего, в Scalar-вход — первый порт (rgb).
#[test]
fn dropped_wire_first_compatible_output() {
    let mut snarl = Snarl::new();
    let tex = snarl.insert_node(
        egui::pos2(0.0, 0.0),
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::SampleTexture {
                mip: Default::default(),
                ty: Default::default(),
                space: Default::default(),
            },
        ),
    );
    let andn = snarl.insert_node(
        egui::pos2(200.0, 0.0),
        SgNode::new(2, [200.0, 0.0], SgNodeKind::And),
    );
    let bool_in = egui_snarl::InPinId {
        node: andn,
        input: 0,
    };
    assert_eq!(
        first_compatible_output(&snarl, tex, bool_in),
        None,
        "float-выходы в bool-вход не идут"
    );
    let sel = snarl.insert_node(
        egui::pos2(200.0, 100.0),
        SgNode::new(3, [200.0, 100.0], SgNodeKind::Select),
    );
    let scalar_in = egui_snarl::InPinId {
        node: sel,
        input: 0,
    };
    assert_eq!(
        first_compatible_output(&snarl, tex, scalar_in),
        Some(0),
        "Scalar-вход принимает любой float-тип — первый порт"
    );
}

/// Юнит копипаста нод: выделение → буфер → вставка со свежими id,
/// смещением и внутренними рёбрами; дубль не трогает буфер; Delete
/// удаляет выделенное.
#[test]
fn clipboard_copy_paste_duplicate_delete() {
    let mut panel = PanelState::default();
    let a = panel.snarl.insert_node(
        egui::pos2(0.0, 0.0),
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::ConstantColor {
                value: [1.0, 0.0, 0.0],
            },
        ),
    );
    let b = panel.snarl.insert_node(
        egui::pos2(100.0, 0.0),
        SgNode::new(2, [100.0, 0.0], SgNodeKind::Add),
    );
    assert!(panel.snarl.connect(
        egui_snarl::OutPinId { node: a, output: 0 },
        egui_snarl::InPinId { node: b, input: 0 }
    ));
    panel.selected = vec![a.0, b.0];
    panel.copy_selection();
    let cb = panel.clipboard.as_ref().expect("буфер наполнен");
    assert_eq!(cb.nodes.len(), 2);
    assert_eq!(cb.edges.len(), 1, "внутреннее ребро в буфере");
    assert_eq!(cb.kind, panel.kind);
    // Вставка: +2 ноды, +1 ребро, позиции смещены на +40, id свежие.
    panel.paste_selection();
    assert_eq!(panel.snarl.nodes().count(), 4);
    assert_eq!(panel.snarl.wires().count(), 2);
    let fresh: Vec<u64> = panel.snarl.nodes().map(|n| n.id).collect();
    assert!(
        fresh.contains(&3) && fresh.contains(&4),
        "свежие id: {fresh:?}"
    );
    let moved = panel
        .snarl
        .nodes()
        .find(|n| n.id == 3)
        .map(|n| n.pos)
        .expect("вставленная нода на месте");
    assert_eq!(moved, [40.0, 40.0], "смещение первой вставки");
    // Вторая вставка — смещение +80 (накопительно), выделено новое.
    panel.paste_selection();
    assert_eq!(panel.snarl.nodes().count(), 6);
    let twice = panel
        .snarl
        .nodes()
        .find(|n| n.id == 5)
        .map(|n| n.pos)
        .expect("вторая вставка на месте");
    assert_eq!(twice, [80.0, 80.0], "смещение второй вставки");
    assert_eq!(panel.selected.len(), 2, "выделение на вставленном");
    // Дубль: буфер не перезаписывается (paste_count прежний), ноды +2.
    let before = panel.paste_count;
    panel.duplicate_selection();
    assert_eq!(panel.snarl.nodes().count(), 8);
    assert_eq!(panel.paste_count, before, "дубль буфер не трогает");
    // Delete: выделенные (дубль) удалены — снова 6; повтор — no-op.
    panel.delete_selection();
    assert_eq!(panel.snarl.nodes().count(), 6);
    panel.delete_selection();
    assert_eq!(panel.snarl.nodes().count(), 6, "пустое выделение — no-op");
    assert_eq!(panel.snarl.wires().count(), 3, "рёбра дублей сняты");
}

/// Repeat создаётся только парой; копия одной половины автоматически берёт
/// обе, вставка переназначает zone, удаление любой половины убирает зону.
#[test]
fn repeat_pair_spawn_clipboard_duplicate_delete() {
    let mut panel = PanelState::default();
    let pair = insert_node_kind(
        &mut panel.snarl,
        10,
        egui::pos2(20.0, 40.0),
        SgNodeKind::RepeatInput {
            zone: 0,
            accs: 2,
            breakable: true,
        },
    );
    assert_eq!(pair.len(), 2);
    assert_eq!(panel.snarl.nodes().count(), 2);
    assert!(panel
        .snarl
        .nodes()
        .all(|node| { node.kind.repeat_shape() == Some((10, 2, true)) }));

    // Выделен только Input — буфер всё равно содержит всю пару.
    panel.selected = vec![pair[0].0];
    panel.copy_selection();
    assert_eq!(panel.clipboard.as_ref().unwrap().nodes.len(), 2);
    panel.paste_selection();
    assert_eq!(panel.snarl.nodes().count(), 4);
    assert!(panel.snarl.nodes().all(|node| {
        matches!(
            node.kind.repeat_shape(),
            Some((10, 2, true)) | Some((12, 2, true))
        )
    }));
    assert_eq!(
        panel
            .snarl
            .nodes()
            .filter(|node| node.kind.repeat_zone() == Some(12))
            .count(),
        2
    );

    // Вставленная пара выделена и удаляется целиком.
    panel.delete_selection();
    assert_eq!(panel.snarl.nodes().count(), 2);
    // Дубль по одному Output тоже создаёт полную новую зону.
    panel.selected = vec![pair[1].0];
    let cursor = egui::pos2(-221.5, 87.0);
    assert!(panel.duplicate_selection_at(cursor));
    assert!(panel
        .snarl
        .nodes_pos()
        .any(|(pos, node)| matches!(node.kind, SgNodeKind::RepeatOutput { .. }) && pos == cursor));
    assert_eq!(panel.snarl.nodes().count(), 4);
    assert_eq!(
        panel
            .snarl
            .nodes()
            .filter(|node| node.kind.repeat_zone() == Some(12))
            .count(),
        2
    );
    panel.delete_selection();
    assert_eq!(panel.snarl.nodes().count(), 2);
    panel.selected = vec![pair[0].0];
    panel.delete_selection();
    assert_eq!(panel.snarl.nodes().count(), 0);
}

/// Рамка Repeat охватывает Input → тело → Output, но не источники Initial и
/// внешние ноды: членство определяется рёбрами, а не координатами.
#[test]
fn repeat_zone_rect_follows_wires_not_initial_sources() {
    let mut snarl = Snarl::new();
    let pair = insert_node_kind(
        &mut snarl,
        10,
        egui::pos2(100.0, 100.0),
        SgNodeKind::RepeatInput {
            zone: 0,
            accs: 1,
            breakable: false,
        },
    );
    let body = snarl.insert_node(
        egui::pos2(260.0, 600.0),
        SgNode::new(20, [260.0, 600.0], SgNodeKind::Add),
    );
    let initial = snarl.insert_node(
        egui::pos2(-400.0, 100.0),
        SgNode::new(
            30,
            [-400.0, 100.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ),
    );
    let outside = snarl.insert_node(
        egui::pos2(900.0, 100.0),
        SgNode::new(
            31,
            [900.0, 100.0],
            SgNodeKind::ConstantScalar { value: 2.0 },
        ),
    );
    assert!(snarl.connect(
        OutPinId {
            node: initial,
            output: 0
        },
        InPinId {
            node: pair[0],
            input: 1
        },
    ));
    assert!(snarl.connect(
        OutPinId {
            node: pair[0],
            output: 1
        },
        InPinId {
            node: body,
            input: 0
        },
    ));
    assert!(snarl.connect(
        OutPinId {
            node: body,
            output: 0
        },
        InPinId {
            node: pair[1],
            input: 0
        },
    ));
    assert!(snarl.connect(
        OutPinId {
            node: initial,
            output: 0
        },
        InPinId {
            node: body,
            input: 1
        },
    ));
    let rects = repeat_zone_rects(&snarl, &egui::Context::default(), egui::Id::new("test"));
    assert_eq!(rects.len(), 1);
    let rect = rects[0];
    for node in [pair[0], pair[1], body] {
        assert!(rect.contains(snarl.get_node_info(node).unwrap().pos));
    }
    for node in [initial, outside] {
        assert!(!rect.contains(snarl.get_node_info(node).unwrap().pos));
    }
}

#[test]
fn clipboard_skips_unique_outputs_and_their_wires() {
    let mut panel = PanelState::default();
    panel.ensure_blank();
    panel.selected = vec![0];
    assert!(!panel.duplicate_selection());
    assert!(!panel.duplicate_selection_at(egui::Pos2::ZERO));
    assert!(!panel.paste_selection());
    assert!(!panel.dirty);
    let add = panel
        .snarl
        .insert_node(egui::Pos2::ZERO, SgNode::new(2, [0.0; 2], SgNodeKind::Add));
    panel.snarl.connect(
        OutPinId {
            node: add,
            output: 0,
        },
        InPinId {
            node: egui_snarl::NodeId(0),
            input: 0,
        },
    );
    panel.selected.push(add.0);
    let cb = panel.extract_selection().unwrap();
    assert_eq!(cb.nodes.len(), 1);
    assert_eq!(cb.nodes[0].id, 2);
    assert!(cb.edges.is_empty());
    let cursor = egui::pos2(-140.5, 85.25);
    assert!(panel.duplicate_selection_at(cursor));
    assert_eq!(panel.selected.len(), 1);
    let cloned = egui_snarl::NodeId(panel.selected[0]);
    assert_eq!(panel.snarl.get_node_info(cloned).unwrap().pos, cursor);
    assert_eq!(panel.snarl.wires().count(), 1);
    assert!(panel.delete_selection());
    panel.selected = vec![0, add.0];
    assert!(panel.cut_selection());
    assert_eq!(panel.snarl.nodes().count(), 1);
    assert!(matches!(
        panel.snarl[egui_snarl::NodeId(0)].kind,
        SgNodeKind::SurfaceOutput
    ));
    panel.selected = vec![0];
    panel.dirty = false;
    assert!(!panel.cut_selection());
    assert!(!panel.dirty);
    assert_eq!(panel.clipboard.as_ref().unwrap().nodes[0].id, 2);
    assert!(panel.paste_selection());
    assert_eq!(panel.selected.len(), 1);
    assert!(panel.delete_selection());
    assert_eq!(panel.snarl.nodes().count(), 1);
}

/// Вставка буфера в граф другого класса отклоняется (как фильтр палитры).
#[test]
fn clipboard_kind_mismatch_rejected() {
    let mut panel = PanelState::default();
    let a = panel.snarl.insert_node(
        egui::pos2(0.0, 0.0),
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::ConstantColor {
                value: [1.0, 0.0, 0.0],
            },
        ),
    );
    panel.selected = vec![a.0];
    panel.copy_selection();
    let mut cb = panel.clipboard.clone().expect("буфер есть");
    cb.kind = SgKind::Post;
    panel.clipboard = Some(cb);
    assert!(!panel.paste_selection());
    assert_eq!(panel.paste_count, 0);
    assert!(!panel.dirty);
    assert_eq!(panel.snarl.nodes().count(), 1, "чужой класс не вставлен");
}

/// Юнит выравнивания/распределения: края — min/max набора, центр —
/// среднее, распределение — равные промежутки (крайние неподвижны),
/// одиночный набор не двигается.
#[test]
fn align_positions_edges_center_distribute() {
    let nodes = [
        (1u64, egui::pos2(0.0, 10.0)),
        (2u64, egui::pos2(50.0, 30.0)),
        (3u64, egui::pos2(100.0, 20.0)),
    ];
    let left = align_positions(&nodes, AlignOp::Left);
    assert!(left.iter().all(|(_, p)| p.x == 0.0), "левый край: {left:?}");
    let bottom = align_positions(&nodes, AlignOp::Bottom);
    assert!(
        bottom.iter().all(|(_, p)| p.y == 30.0),
        "нижний край: {bottom:?}"
    );
    let center_h = align_positions(&nodes, AlignOp::CenterH);
    assert!(
        center_h.iter().all(|(_, p)| (p.x - 50.0).abs() < 1e-6),
        "центр по горизонтали: {center_h:?}"
    );
    // Распределение: x = 0, 50, 100 уже равномерны — не меняются;
    // сжатый набор растягивается на полный спан.
    let spread = align_positions(&nodes, AlignOp::DistributeH);
    let xs: Vec<f32> = spread.iter().map(|(_, p)| p.x).collect();
    assert_eq!(xs, vec![0.0, 50.0, 100.0], "равномерно — без правок");
    let packed = [
        (1u64, egui::pos2(10.0, 0.0)),
        (2u64, egui::pos2(11.0, 0.0)),
        (3u64, egui::pos2(30.0, 0.0)),
    ];
    let dist = align_positions(&packed, AlignOp::DistributeH);
    let xs: Vec<f32> = dist.iter().map(|(_, p)| p.x).collect();
    assert!(
        (xs[0] - 10.0).abs() < 1e-6 && (xs[1] - 20.0).abs() < 1e-6 && (xs[2] - 30.0).abs() < 1e-6,
        "спан 10..30 шаг 10: {xs:?}"
    );
    let single = [(7u64, egui::pos2(5.0, 5.0))];
    let one = align_positions(&single, AlignOp::DistributeV);
    assert_eq!(one[0].1, egui::pos2(5.0, 5.0), "одиночный — no-op");
}

fn arrange_fixture(positions: &[[f32; 2]], edges: &[(u64, u64)]) -> PanelState {
    let mut graph = ShaderGraph::new_surface("раскладка");
    graph.nodes = positions
        .iter()
        .enumerate()
        .map(|(i, &pos)| SgNode::new(i as u64 + 1, pos, SgNodeKind::ConstantScalar { value: 0.0 }))
        .collect();
    graph.edges = edges
        .iter()
        .map(|&(from_node, to_node)| shader_graph::SgEdge {
            from_node,
            from_port: 0,
            to_node,
            to_port: 0,
        })
        .collect();
    let mut panel = PanelState::default();
    panel.load_from(graph, "");
    panel
}

fn arrange_sizes(panel: &PanelState) -> Vec<graphon_behavior::arrange::ArrangeNode> {
    panel
        .snarl
        .nodes_pos_ids()
        .map(|_| graphon_behavior::arrange::ArrangeNode {
            width: 150.0,
            height: 60.0,
        })
        .collect()
}

fn arrange_edges(panel: &PanelState) -> Vec<graphon_behavior::arrange::ArrangeEdge> {
    let ids: Vec<_> = panel.snarl.nodes_pos_ids().map(|(id, _, _)| id).collect();
    let mut wires: Vec<_> = panel.snarl.wires().collect();
    wires.sort_by_key(|(from, to)| (from.node.0, from.output, to.node.0, to.input));
    wires
        .into_iter()
        .filter_map(|(from, to)| {
            Some(graphon_behavior::arrange::ArrangeEdge {
                from: ids.iter().position(|&id| id == from.node)? as u32,
                to: ids.iter().position(|&id| id == to.node)? as u32,
                shift: 0.0,
            })
        })
        .collect()
}

fn arrange_positions(panel: &PanelState) -> Vec<(egui_snarl::NodeId, egui::Pos2)> {
    panel
        .snarl
        .nodes_pos_ids()
        .map(|(id, pos, _)| (id, pos))
        .collect()
}

fn arrange_pos(panel: &PanelState, id: egui_snarl::NodeId) -> egui::Pos2 {
    panel.snarl.get_node_info(id).expect("нода есть").pos
}

/// «Упорядочить» использует общее behavior-ядро: слои слева направо, центр
/// масс сохраняется, повторный запуск и порядок проводов не меняют результат.
#[test]
fn arrange_reorders_scattered_nodes_deterministically() {
    let scattered = [[900.0, 500.0], [-400.0, 300.0], [50.0, -800.0]];
    let mut panel = arrange_fixture(&scattered, &[(1, 2), (2, 3)]);
    let before = arrange_positions(&panel);
    let mean = |points: &[(egui_snarl::NodeId, egui::Pos2)]| {
        let sum = points
            .iter()
            .fold(egui::Vec2::ZERO, |sum, (_, pos)| sum + pos.to_vec2());
        sum / points.len() as f32
    };
    let old_center = mean(&before);
    let sizes = arrange_sizes(&panel);
    let edges = arrange_edges(&panel);
    assert!(apply_arrange(&mut panel, &sizes, &edges, None));
    let after = arrange_positions(&panel);
    assert!(after[0].1.x < after[1].1.x && after[1].1.x < after[2].1.x);
    let new_center = mean(&after);
    assert!((old_center - new_center).length() < 1e-3);
    assert!(
        !apply_arrange(&mut panel, &sizes, &edges, None),
        "повтор стабильной раскладки — no-op"
    );
    assert_eq!(after, arrange_positions(&panel));

    let mut reordered = arrange_fixture(&scattered, &[(2, 3), (1, 2)]);
    let reordered_sizes = arrange_sizes(&reordered);
    let reordered_edges = arrange_edges(&reordered);
    assert!(apply_arrange(
        &mut reordered,
        &reordered_sizes,
        &reordered_edges,
        None
    ));
    assert_eq!(after, arrange_positions(&reordered));
}

/// После удаления NodeId разрежены: subset и write-back обязаны использовать
/// настоящие идентификаторы, а не enumerate по живым нодам.
#[test]
fn arrange_selected_subset_supports_sparse_node_ids() {
    let mut panel = arrange_fixture(
        &[[0.0, 0.0], [500.0, 400.0], [-300.0, 200.0], [700.0, -500.0]],
        &[(1, 2), (2, 3), (3, 4)],
    );
    panel.snarl.remove_node(egui_snarl::NodeId(1));
    panel.snarl.connect(
        egui_snarl::OutPinId {
            node: egui_snarl::NodeId(0),
            output: 0,
        },
        egui_snarl::InPinId {
            node: egui_snarl::NodeId(2),
            input: 0,
        },
    );
    let untouched = arrange_pos(&panel, egui_snarl::NodeId(3));
    let sizes = arrange_sizes(&panel);
    let edges = arrange_edges(&panel);
    let subset = [egui_snarl::NodeId(0), egui_snarl::NodeId(2)];
    assert!(apply_arrange(&mut panel, &sizes, &edges, Some(&subset)));
    assert_eq!(untouched, arrange_pos(&panel, egui_snarl::NodeId(3)));
    assert!(
        arrange_pos(&panel, egui_snarl::NodeId(0)).x < arrange_pos(&panel, egui_snarl::NodeId(2)).x
    );
}

/// Раскладка внутри записи меняет только её ноды; основной список остаётся
/// в base без изменений и возвращается при выходе.
#[test]
fn arrange_changes_only_open_subgraph() {
    let mut graph = ShaderGraph::new_surface("подграфы");
    graph.subgraphs.push(shader_graph::SgSubgraph {
        id: 77,
        name: "запись".into(),
        nodes: vec![
            SgNode::new(
                11,
                [900.0, 500.0],
                SgNodeKind::ConstantScalar { value: 0.0 },
            ),
            SgNode::new(
                12,
                [-400.0, 300.0],
                SgNodeKind::ConstantScalar { value: 0.0 },
            ),
            SgNode::new(
                13,
                [50.0, -800.0],
                SgNodeKind::ConstantScalar { value: 0.0 },
            ),
        ],
        edges: vec![
            shader_graph::SgEdge {
                from_node: 11,
                from_port: 0,
                to_node: 12,
                to_port: 0,
            },
            shader_graph::SgEdge {
                from_node: 12,
                from_port: 0,
                to_node: 13,
                to_port: 0,
            },
        ],
    });
    let base_nodes = graph.nodes.clone();
    let mut panel = PanelState::default();
    panel.load_from(graph, "");
    panel.enter_subgraph(77);
    let before = arrange_positions(&panel);
    let sizes = arrange_sizes(&panel);
    let edges = arrange_edges(&panel);
    assert!(apply_arrange(&mut panel, &sizes, &edges, None));
    let model = panel.model();
    assert_eq!(model.nodes.len(), base_nodes.len());
    assert!(
        model
            .nodes
            .iter()
            .zip(&base_nodes)
            .all(|(after, before)| after.id == before.id && after.pos == before.pos),
        "основной список не должен двигаться"
    );
    let record = model.subgraphs.iter().find(|rec| rec.id == 77).unwrap();
    assert!(record.nodes[0].pos[0] < record.nodes[1].pos[0]);
    assert!(record.nodes[1].pos[0] < record.nodes[2].pos[0]);
    assert_ne!(
        before,
        arrange_positions(&panel),
        "внутренности записи переставлены"
    );
}

/// Пустая Repeat-зона не имеет проводов Input → … → Output: служебное ребро
/// всё равно ставит границы слева направо и на одной строке. Повтор — no-op.
#[test]
fn arrange_repeat_empty_pair_stays_ordered_and_aligned() {
    let mut panel = PanelState::default();
    let pair = insert_node_kind(
        &mut panel.snarl,
        10,
        egui::pos2(900.0, 500.0),
        SgNodeKind::RepeatInput {
            zone: 0,
            accs: 1,
            breakable: false,
        },
    );
    panel.snarl.get_node_info_mut(pair[1]).unwrap().pos = egui::pos2(-400.0, -300.0);
    let ctx = egui::Context::default();
    let mut first = false;
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        first = arrange_panel(&mut panel, ui, None);
    });
    full.textures_delta.clear();
    assert!(first);
    let input = arrange_pos(&panel, pair[0]);
    let output = arrange_pos(&panel, pair[1]);
    assert!(input.x < output.x, "Input должен быть левее Output");
    assert!(
        (input.y - output.y).abs() < 1e-3,
        "границы зоны на одной строке"
    );
    let after = arrange_positions(&panel);
    let mut second = true;
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        second = arrange_panel(&mut panel, ui, None);
    });
    full.textures_delta.clear();
    assert!(!second);
    assert_eq!(after, arrange_positions(&panel));
}

/// Тело Repeat ранжируется обычными проводами между Input и Output; внешняя
/// нода остаётся в графе и получает конечные координаты.
#[test]
fn arrange_repeat_body_between_boundaries() {
    let mut panel = PanelState::default();
    let pair = insert_node_kind(
        &mut panel.snarl,
        10,
        egui::pos2(900.0, 500.0),
        SgNodeKind::RepeatInput {
            zone: 0,
            accs: 1,
            breakable: false,
        },
    );
    panel.snarl.get_node_info_mut(pair[1]).unwrap().pos = egui::pos2(-400.0, -300.0);
    let body = panel.snarl.insert_node(
        egui::pos2(50.0, -800.0),
        SgNode::new(20, [50.0, -800.0], SgNodeKind::Add),
    );
    let outside = panel.snarl.insert_node(
        egui::pos2(1200.0, 700.0),
        SgNode::new(
            30,
            [1200.0, 700.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ),
    );
    assert!(panel.snarl.connect(
        OutPinId {
            node: pair[0],
            output: 1,
        },
        InPinId {
            node: body,
            input: 0,
        },
    ));
    assert!(panel.snarl.connect(
        OutPinId {
            node: body,
            output: 0,
        },
        InPinId {
            node: pair[1],
            input: 0,
        },
    ));
    let sizes = arrange_sizes(&panel);
    let edges = arrange_edges(&panel);
    assert!(apply_arrange(&mut panel, &sizes, &edges, None));
    let input_x = arrange_pos(&panel, pair[0]).x;
    let body_x = arrange_pos(&panel, body).x;
    let output_x = arrange_pos(&panel, pair[1]).x;
    assert!(input_x < body_x && body_x < output_x);
    assert!(arrange_pos(&panel, outside).is_finite());
    assert_eq!(panel.snarl.nodes().count(), 4);
}

/// Выделена только Repeat Input: arrange_panel достаёт Output через zone и
/// двигает пару как единицу, не трогая невыделенную ноду.
#[test]
fn arrange_repeat_selection_includes_output() {
    let mut panel = PanelState::default();
    let pair = insert_node_kind(
        &mut panel.snarl,
        10,
        egui::pos2(900.0, 500.0),
        SgNodeKind::RepeatInput {
            zone: 0,
            accs: 1,
            breakable: false,
        },
    );
    panel.snarl.get_node_info_mut(pair[1]).unwrap().pos = egui::pos2(-400.0, -300.0);
    let outside = panel.snarl.insert_node(
        egui::pos2(1200.0, 700.0),
        SgNode::new(
            30,
            [1200.0, 700.0],
            SgNodeKind::ConstantScalar { value: 1.0 },
        ),
    );
    let before_input = arrange_pos(&panel, pair[0]);
    let before_output = arrange_pos(&panel, pair[1]);
    let before_outside = arrange_pos(&panel, outside);
    let ctx = egui::Context::default();
    let mut changed = false;
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        changed = arrange_panel(&mut panel, ui, Some(std::slice::from_ref(&pair[0])));
    });
    full.textures_delta.clear();
    assert!(changed);
    assert_ne!(before_input, arrange_pos(&panel, pair[0]));
    assert_ne!(before_output, arrange_pos(&panel, pair[1]));
    assert_eq!(before_outside, arrange_pos(&panel, outside));
    assert!(arrange_pos(&panel, pair[0]).x < arrange_pos(&panel, pair[1]).x);
}

/// Раскладка — отдельная undo-команда, а открытая панель и World реально
/// перечитываются. Тот же путь проверяется для drill-down .gsf.
#[test]
fn arrange_undo_redo_refreshes_graph_and_function() {
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let root = std::env::temp_dir().join(format!("ge_sg_arrange_undo_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("assets/shader_graphs/functions")).unwrap();
    let previous_cwd = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    struct Restore(std::path::PathBuf, std::path::PathBuf);
    impl Drop for Restore {
        fn drop(&mut self) {
            std::env::set_current_dir(&self.0).unwrap();
            let _ = std::fs::remove_dir_all(&self.1);
        }
    }
    let _restore = Restore(previous_cwd, root.clone());

    let rel = "shader_graphs/arrange_undo.gsg";
    let original = arrange_fixture(&[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0]], &[(1, 2), (2, 3)]);
    let original_text = original.model().to_gsg_string().unwrap();
    std::fs::write(root.join("assets").join(rel), &original_text).unwrap();
    let mut session = crate::editor::test_session();
    session.shader_panel = arrange_fixture(
        &[[900.0, 500.0], [-400.0, 300.0], [50.0, -800.0]],
        &[(1, 2), (2, 3)],
    );
    session.shader_panel.loaded = Some(rel.into());
    session.shader_editing = Some(rel.into());
    let before_text = session.shader_panel.model().to_gsg_string().unwrap();
    session.push_shader_graph(rel.into(), original_text.clone(), before_text.clone());
    let sizes = arrange_sizes(&session.shader_panel);
    let edges = arrange_edges(&session.shader_panel);
    assert!(apply_arrange(
        &mut session.shader_panel,
        &sizes,
        &edges,
        None
    ));
    let after_text = session.shader_panel.model().to_gsg_string().unwrap();
    session.push_shader_graph_step(rel.into(), before_text.clone(), after_text.clone());
    let mut world = crate::world::World::new();

    session.undo(&mut world);
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        before_text,
        "первый Ctrl+Z отменяет только раскладку"
    );
    session.undo(&mut world);
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        original_text,
        "второй Ctrl+Z отменяет предыдущую правку"
    );
    session.redo(&mut world);
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        before_text
    );
    session.redo(&mut world);
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        after_text
    );

    // Внешняя правка при dirty → конфликт. Undo не должен принять новый
    // mtime и снять защиту от перезаписи чужой версии.
    session.shader_panel.loaded_mtime = Some(std::time::SystemTime::UNIX_EPOCH);
    session.shader_panel.dirty = true;
    std::fs::write(root.join("assets").join(rel), &original_text).unwrap();
    session.shader_panel.check_external();
    assert!(session.shader_panel.conflict);
    let external_stamp = session.shader_panel.loaded_mtime;
    session.undo(&mut world);
    assert!(session.shader_panel.conflict);
    assert_eq!(session.shader_panel.loaded_mtime, external_stamp);
    session.redo(&mut world);

    let function_rel = "shader_graphs/functions/arrange_undo.gsf";
    session.shader_panel.load_from(
        ShaderGraph::new_surface("вызывающий"),
        "shader_graphs/caller.gsg",
    );
    let mut function = ShaderGraph::new_function("arrange_undo");
    function.nodes = vec![
        SgNode::new(1, [900.0, 500.0], SgNodeKind::ConstantScalar { value: 0.0 }),
        SgNode::new(
            2,
            [-400.0, 300.0],
            SgNodeKind::ConstantScalar { value: 0.0 },
        ),
        SgNode::new(3, [50.0, -800.0], SgNodeKind::ConstantScalar { value: 0.0 }),
    ];
    function.edges = vec![
        shader_graph::SgEdge {
            from_node: 1,
            from_port: 0,
            to_node: 2,
            to_port: 0,
        },
        shader_graph::SgEdge {
            from_node: 2,
            from_port: 0,
            to_node: 3,
            to_port: 0,
        },
    ];
    session.shader_panel.enter_function(function, function_rel);
    let function_before = session.shader_panel.model().to_gsg_string().unwrap();
    std::fs::write(root.join("assets").join(function_rel), &function_before).unwrap();
    let sizes = arrange_sizes(&session.shader_panel);
    let edges = arrange_edges(&session.shader_panel);
    assert!(apply_arrange(
        &mut session.shader_panel,
        &sizes,
        &edges,
        None
    ));
    let function_after = session.shader_panel.model().to_gsg_string().unwrap();
    session.shader_panel.dirty = true;
    session.push_shader_graph_step(
        function_rel.into(),
        function_before.clone(),
        function_after.clone(),
    );
    // Выход кэширует after. Undo уже на вызывающем уровне обязан обновить
    // этот кэш, иначе повторный вход вернёт отменённую раскладку.
    assert!(session.shader_panel.exit_function());
    assert!(session.shader_panel.fn_reentry.contains_key(function_rel));
    session.undo(&mut world);
    assert_eq!(
        session.shader_panel.fn_reentry[function_rel]
            .0
            .to_gsg_string()
            .unwrap(),
        function_before
    );
    session
        .shader_panel
        .enter_function(ShaderGraph::new_function("arrange_undo"), function_rel);
    assert_eq!(session.shader_panel.fn_drill.len(), 1);
    assert_eq!(session.shader_panel.loaded.as_deref(), Some(function_rel));
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        function_before
    );
    let uid = world.shader_function_uid_of(function_rel);
    assert_ne!(uid, 0, "undo обновил реестр функций");
    assert_eq!(
        world.shader_functions[&uid].graph.to_gsg_string().unwrap(),
        function_before
    );
    session.redo(&mut world);
    assert_eq!(
        session.shader_panel.model().to_gsg_string().unwrap(),
        function_after
    );
    assert_eq!(
        world.shader_functions[&uid].graph.to_gsg_string().unwrap(),
        function_after
    );

    // Обратный случай: команда корневого .gsg отменяется, пока открыта
    // функция. Снапшот вызывающего кадра обновляется до exit_function.
    let caller_rel = "shader_graphs/caller.gsg";
    let mut caller_session = crate::editor::test_session();
    caller_session.shader_panel =
        arrange_fixture(&[[0.0, 0.0], [100.0, 0.0], [200.0, 0.0]], &[(1, 2), (2, 3)]);
    caller_session.shader_panel.loaded = Some(caller_rel.into());
    let caller_before = caller_session.shader_panel.model().to_gsg_string().unwrap();
    std::fs::write(root.join("assets").join(caller_rel), &caller_before).unwrap();
    let sizes = arrange_sizes(&caller_session.shader_panel);
    let edges = arrange_edges(&caller_session.shader_panel);
    assert!(apply_arrange(
        &mut caller_session.shader_panel,
        &sizes,
        &edges,
        None
    ));
    let caller_after = caller_session.shader_panel.model().to_gsg_string().unwrap();
    caller_session.shader_panel.dirty = true;
    caller_session.push_shader_graph_step(caller_rel.into(), caller_before.clone(), caller_after);
    caller_session.shader_panel.enter_function(
        ShaderGraph::new_function("nested"),
        "shader_graphs/functions/nested.gsf",
    );
    caller_session.undo(&mut world);
    assert_eq!(
        caller_session.shader_panel.fn_drill[0]
            .graph
            .to_gsg_string()
            .unwrap(),
        caller_before
    );
    assert!(caller_session.shader_panel.exit_function());
    assert_eq!(
        caller_session.shader_panel.model().to_gsg_string().unwrap(),
        caller_before
    );
}

/// Ctrl+Shift+A срабатывает на верхнем Shader Graph-холсте по физической
/// клавише; указатель и ModifiersChanged передаются как в egui-winit.
#[test]
fn arrange_hotkey_ctrl_shift_a() {
    let mut session = crate::editor::test_session();
    session.shader_editor_open = true;
    session.shader_editor_docked = true;
    session.shader_editing = Some(String::new());
    session.shader_panel = arrange_fixture(
        &[[900.0, 500.0], [-400.0, 300.0], [50.0, -800.0]],
        &[(1, 2), (2, 3)],
    );
    session.shader_panel.loaded = Some(String::new());
    let before = arrange_positions(&session.shader_panel);
    let mut world = crate::world::World::new();
    let previews = crate::content_browser::PreviewStore::default();
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|style| style.animation_time = 0.0);
    for pass in 0..3 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let pointer = session
            .shader_panel
            .canvas_view
            .map(|(_, rect)| rect.center())
            .unwrap_or(egui::pos2(800.0, 700.0));
        raw.events.push(egui::Event::PointerMoved(pointer));
        if pass == 2 {
            raw.events
                .push(egui::Event::ModifiersChanged(egui::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                }));
            raw.events.push(egui::Event::Key {
                key: egui::Key::A,
                physical_key: Some(egui::Key::A),
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Default::default()
                },
            });
        }
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::docked_ui(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
    }
    let after = arrange_positions(&session.shader_panel);
    assert_ne!(before, after, "Ctrl+Shift+A не применил раскладку");
    assert!(after[0].1.x < after[1].1.x && after[1].1.x < after[2].1.x);
}

/// Страж тулбара (egui-layout-guard): новая кнопка и последний контрол ряда
/// видимы в доке и плавающем окне, не только присутствуют в коде.
#[test]
fn arrange_button_visible_both_containers() {
    for docked in [true, false] {
        for screen in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            let mut session = crate::editor::test_session();
            session.shader_editor_open = true;
            session.shader_editor_docked = docked;
            session.shader_editing = Some(String::new());
            session
                .shader_panel
                .load_from(ShaderGraph::new_surface("страж"), "");
            let mut world = crate::world::World::new();
            let previews = crate::content_browser::PreviewStore::default();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &previews);
                        } else {
                            super::show(ui, &mut world, &mut session, &previews);
                        }
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|clip| match &clip.shape {
                        egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            for needle in [
                "Показать в браузере",
                "Копировать",
                "Вставить",
                "Дублировать",
                "Упорядочить",
                "Экспорт в .wgsl",
            ] {
                assert!(
                    texts.iter().any(|text| text.contains(needle)),
                    "«{needle}» не виден (docked={docked}, screen={screen:?}): {texts:?}"
                );
            }
        }
    }
}

fn clipboard_canvas_session(
    docked: bool,
) -> (EditorSession, egui_snarl::NodeId, egui_snarl::NodeId) {
    use egui::pos2;
    let mut session = crate::editor::test_session();
    session.shader_editor_open = true;
    session.shader_editor_docked = docked;
    session.shader_editing = Some(String::new());
    let panel = &mut session.shader_panel;
    panel.load_from(ShaderGraph::new_surface("Буфер"), "");
    panel.details_open = false;
    panel.blackboard_open = false;
    panel.palette_open = false;
    panel.previews_on = false;
    panel.minimap_on = false;
    panel.mat_preview_on = false;
    // Координаты после перетаскивания отличаются от сохранённых в .gsg.
    let a = panel.snarl.insert_node(
        pos2(-180.0, 100.0),
        SgNode::new(2, [0.0; 2], SgNodeKind::Add),
    );
    let b = panel
        .snarl
        .insert_node(pos2(80.0, 100.0), SgNode::new(3, [0.0; 2], SgNodeKind::Add));
    assert!(panel.snarl.connect(
        OutPinId { node: a, output: 0 },
        InPinId { node: b, input: 0 }
    ));

    (session, a, b)
}

fn shader_graph_test_frame(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
    events: Vec<egui::Event>,
) -> Vec<egui::epaint::ClippedShape> {
    use egui::vec2;
    let docked = session.shader_editor_docked;
    let raw = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            vec2(1280.0, 720.0),
        )),
        events,
        ..Default::default()
    };
    let mut full = ctx.run_ui(raw, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            if docked {
                super::docked_ui(ui, world, session, previews);
            } else {
                super::show(ui, world, session, previews);
            }
        });
    });
    full.textures_delta.clear();
    full.shapes
}

#[test]
fn clipboard_shift_d_places_selection_under_pointer_in_both_containers() {
    use crate::editor_hotkeys::{match_action, Chord};
    use egui::{pos2, vec2, Event, Modifiers, PointerButton};
    use winit::keyboard::KeyCode;

    for docked in [true, false] {
        let (mut session, a, b) = clipboard_canvas_session(docked);
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let previews = crate::content_browser::PreviewStore::default();
        let mut world = World::new();
        let mut frame = |session: &mut EditorSession, events| {
            shader_graph_test_frame(&ctx, &mut world, session, &previews, events)
        };
        let queue = |session: &mut EditorSession, shift: bool| {
            let chord = Chord::key(KeyCode::KeyD, !shift, shift, false);
            queue_node_shortcut(session, &ctx, chord, match_action(chord, None, false))
        };
        for _ in 0..3 {
            frame(&mut session, vec![]);
        }
        assert!(!queue(&mut session, true), "no pointer");
        let (initial, rect) = session.shader_panel.canvas_view.unwrap();
        for (x, modifiers) in [(-120.0, Modifiers::NONE), (140.0, Modifiers::SHIFT)] {
            let pos = initial * pos2(x, 112.0);
            let click = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            };
            frame(
                &mut session,
                vec![
                    Event::ModifiersChanged(modifiers),
                    Event::PointerMoved(pos),
                    click(true),
                ],
            );
            frame(&mut session, vec![click(false)]);
        }
        assert_eq!(session.shader_panel.selected, [a.0, b.0]);
        session.shader_panel.minimap_pan = Some(vec2(19.0, -13.0));
        let cursor = rect.center() + vec2(37.0, -21.0);
        frame(
            &mut session,
            vec![
                Event::ModifiersChanged(Modifiers::NONE),
                Event::PointerMoved(cursor),
                Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, 100.0),
                    phase: egui::TouchPhase::Move,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let (view, _) = session.shader_panel.canvas_view.unwrap();
        assert_ne!(view.scaling, initial.scaling);
        assert_ne!(view.translation, initial.translation);
        assert!(queue(&mut session, true), "Shift+D, docked={docked}");
        frame(&mut session, vec![]);
        let panel = &session.shader_panel;
        assert_eq!(panel.snarl.nodes().count(), 5);
        assert_eq!(panel.snarl.wires().count(), 2);
        let view = panel.canvas_view.unwrap().0;
        let pos = |idx| {
            panel
                .snarl
                .get_node_info(egui_snarl::NodeId(idx))
                .unwrap()
                .pos
        };
        let first = pos(panel.selected[0]);
        assert!((view * first - cursor).length() < 0.01, "docked={docked}");
        assert!((pos(panel.selected[1]) - first - (pos(b.0) - pos(a.0))).length() < 0.01);
        assert!(panel.clipboard.is_none());
        assert!(queue(&mut session, false), "Ctrl+D still duplicates nearby");
        frame(&mut session, vec![]);
        let panel = &session.shader_panel;
        assert_eq!(
            panel
                .snarl
                .get_node_info(egui_snarl::NodeId(panel.selected[0]))
                .unwrap()
                .pos,
            first + vec2(40.0, 40.0)
        );
        let outside = pos2(rect.min.x + 5.0, rect.min.y - 5.0);
        frame(&mut session, vec![Event::PointerMoved(outside)]);
        assert!(!queue(&mut session, true), "toolbar");
        let shapes = frame(&mut session, vec![]);
        let name = shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == "Буфер" => {
                    Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                }
                _ => None,
            })
            .expect("visible graph name field");
        let click = |pressed| Event::PointerButton {
            pos: name,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        frame(&mut session, vec![Event::PointerMoved(name), click(true)]);
        frame(
            &mut session,
            vec![click(false), Event::PointerMoved(cursor)],
        );
        assert!(ctx.egui_wants_keyboard_input());
        assert!(!queue(&mut session, true), "text input");
        assert_eq!(session.shader_panel.snarl.nodes().count(), 7);
    }
}

#[test]
fn clipboard_buttons_edit_canvas_selection_both_containers() {
    use egui::{pos2, Event, Modifiers, PointerButton};

    for docked in [true, false] {
        let (mut session, a, b) = clipboard_canvas_session(docked);
        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|style| style.animation_time = 0.0);
        let mut frame = |session: &mut EditorSession, events| {
            shader_graph_test_frame(&ctx, &mut world, session, &previews, events)
        };
        for _ in 0..3 {
            frame(&mut session, vec![]);
        }
        let mut click = |session: &mut EditorSession, pos, modifiers| {
            let button = |pressed| Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers,
            };
            frame(
                session,
                vec![
                    Event::ModifiersChanged(modifiers),
                    Event::PointerMoved(pos),
                    button(true),
                ],
            );
            frame(session, vec![button(false)]);
            frame(session, vec![])
        };
        let transform = session.shader_panel.canvas_view.unwrap().0;
        click(
            &mut session,
            transform * pos2(-120.0, 112.0),
            Modifiers::NONE,
        );
        let mut shapes = click(
            &mut session,
            transform * pos2(140.0, 112.0),
            Modifiers::SHIFT,
        );
        assert_eq!(session.shader_panel.selected, [a.0, b.0], "docked={docked}");
        for (label, count) in [("Копировать", 3), ("Вставить (2)", 5), ("Дублировать", 7)]
        {
            let pos = shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                        Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center())
                    }
                    _ => None,
                })
                .unwrap_or_else(|| panic!("нет кнопки {label}, docked={docked}"));
            shapes = click(&mut session, pos, Modifiers::NONE);
            let panel = &session.shader_panel;
            assert_eq!(
                panel.snarl.nodes().count(),
                count,
                "{label}, docked={docked}"
            );
            assert_eq!(panel.snarl.wires().count(), (count - 1) / 2);
            assert_eq!(panel.dirty, count > 3);
            assert_eq!(panel.selected, [count - 2, count - 1]);
            assert_eq!(
                panel.clipboard.as_ref().unwrap().nodes[0].pos,
                [-180.0, 100.0]
            );
        }
        let last = session
            .shader_panel
            .snarl
            .get_node(egui_snarl::NodeId(5))
            .unwrap();
        assert_eq!(last.pos, [-100.0, 180.0]);

        // Хоткей вне холста не срабатывает ни сразу, ни при возврате курсора.
        use crate::editor_hotkeys::{match_action, Chord};
        use winit::keyboard::KeyCode;
        let queue = |session: &mut EditorSession, key, ctrl| {
            let chord = Chord::key(key, ctrl, false, false);
            queue_node_shortcut(session, &ctx, chord, match_action(chord, None, false))
        };
        assert!(!queue(&mut session, KeyCode::KeyD, true));
        assert!(!queue(&mut session, KeyCode::KeyX, false));
        assert!(!queue(&mut session, KeyCode::Delete, false));
        frame(&mut session, vec![]);
        let center = session.shader_panel.canvas_view.unwrap().1.center();
        frame(&mut session, vec![Event::PointerMoved(center)]);
        assert_eq!(session.shader_panel.snarl.nodes().count(), 7);
        for key in [KeyCode::KeyC, KeyCode::KeyV, KeyCode::KeyD] {
            assert!(queue(&mut session, key, true), "{key:?}, docked={docked}");
            frame(&mut session, vec![]);
        }
        assert_eq!(session.shader_panel.snarl.nodes().count(), 11);
        assert_eq!(
            session.shader_panel.clipboard.as_ref().unwrap().nodes[0].pos,
            [-100.0, 180.0]
        );
        for ctrl in [false, true] {
            assert!(queue(&mut session, KeyCode::KeyX, ctrl));
            frame(&mut session, vec![]);
            let panel = &session.shader_panel;
            assert!(panel.selected.is_empty());
            assert_eq!(panel.snarl.nodes().count(), 9);
            assert_eq!(panel.snarl.wires().count(), 4);
            assert_eq!(panel.clipboard.as_ref().unwrap().edges.len(), 1);
            assert_eq!(panel.paste_count, 0);
            assert!(queue(&mut session, KeyCode::KeyV, true));
            frame(&mut session, vec![]);
            assert_eq!(session.shader_panel.selected.len(), 2);
            assert_eq!(session.shader_panel.snarl.wires().count(), 5);
        }
        let copied = session.shader_panel.clipboard.as_ref().unwrap().nodes[0].id;
        assert!(queue(&mut session, KeyCode::Delete, false));
        frame(&mut session, vec![]);
        frame(&mut session, vec![]);
        assert!(session.shader_panel.selected.is_empty());
        assert_eq!(session.shader_panel.snarl.nodes().count(), 9);
        assert_eq!(
            session.shader_panel.clipboard.as_ref().unwrap().nodes[0].id,
            copied
        );
        session.undo(&mut world);
        assert_eq!(session.shader_panel.snarl.nodes().count(), 11);
        session.undo(&mut world);
        assert_eq!(session.shader_panel.snarl.nodes().count(), 9);
        session.undo(&mut world);
        assert_eq!(session.shader_panel.snarl.nodes().count(), 11);
    }
}

/// Repeat-зона и подписи нижнего Next видимы в доке и плавающем окне на
/// малым и большом экране (egui-layout-guard).
#[test]
fn repeat_zone_visible_both_containers() {
    for docked in [true, false] {
        for screen in [egui::vec2(1280.0, 720.0), egui::vec2(3840.0, 2160.0)] {
            let mut session = crate::editor::test_session();
            session.shader_editor_open = true;
            session.shader_editor_docked = docked;
            session.shader_editing = Some(String::new());
            session
                .shader_panel
                .load_from(ShaderGraph::new_surface("Repeat-страж"), "");
            session.shader_panel.details_open = false;
            session.shader_panel.blackboard_open = false;
            let pair = insert_node_kind(
                &mut session.shader_panel.snarl,
                10,
                egui::pos2(30.0, 40.0),
                SgNodeKind::RepeatInput {
                    zone: 0,
                    accs: 1,
                    breakable: true,
                },
            );
            let body = session.shader_panel.snarl.insert_node(
                egui::pos2(250.0, 160.0),
                SgNode::new(20, [250.0, 160.0], SgNodeKind::Add),
            );
            assert!(session.shader_panel.snarl.connect(
                OutPinId {
                    node: pair[0],
                    output: 1
                },
                InPinId {
                    node: body,
                    input: 0
                },
            ));
            assert!(session.shader_panel.snarl.connect(
                OutPinId {
                    node: body,
                    output: 0
                },
                InPinId {
                    node: pair[1],
                    input: 0
                },
            ));
            let mut world = crate::world::World::new();
            let previews = crate::content_browser::PreviewStore::default();
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|style| style.animation_time = 0.0);
            let mut texts = Vec::new();
            for _ in 0..3 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, &mut world, &mut session, &previews);
                        } else {
                            super::show(ui, &mut world, &mut session, &previews);
                        }
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|clip| match &clip.shape {
                        egui::epaint::Shape::Text(text) => Some(text.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            assert!(
                texts.iter().any(|text| text == "Repeat"),
                "рамка зоны не видна (docked={docked}, screen={screen:?}): {texts:?}"
            );
            for needle in ["Repeat Input", "Repeat Output", "Next", "Continue"] {
                assert!(
                    texts.iter().any(|text| text.contains(needle)),
                    "«{needle}» не виден (docked={docked}, screen={screen:?}): {texts:?}"
                );
            }
        }
    }
}

/// Юнит раскладки миникарты: масштаб равномерный, содержимое целиком
/// внутри рамки (с воздухом), центр содержимого совпадает с центром
/// рамки по обеим осям.
#[test]
fn minimap_fit_centers_content() {
    let bounds = egui::Rect::from_min_size(egui::pos2(100.0, -50.0), egui::vec2(1000.0, 800.0));
    let mm = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(180.0, 120.0));
    let fit = minimap_fit(bounds, mm, 6.0);
    let inner = mm.shrink(6.0);
    let content = bounds.expand(30.0);
    // Углы содержимого (с воздухом) внутри рамки.
    for corner in [content.min, content.max] {
        let p = fit.to_mm(corner);
        assert!(inner.contains(p), "угол {corner:?} → {p:?} вне {inner:?}");
    }
    // Центр содержимого в центре рамки (равномерный scale, центровка).
    let c = fit.to_mm(content.center());
    assert!(
        (c.x - inner.center().x).abs() < 1.0 && (c.y - inner.center().y).abs() < 1.0,
        "центр содержимого {c:?} ≠ центру рамки {:?}",
        inner.center()
    );
}

/// Страж пана от миникарты: minimap_pan применяется к трансформу холста
/// тем же кадром и расходуется (второй кадр без пана — стоит на месте).
#[test]
fn minimap_pan_applies_once() {
    let g = shader_graph::ShaderGraph::new_surface("миникарта");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_minimap.gsg");
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut frame = |session: &mut crate::editor::EditorSession| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        // Headless: TexturesDelta паникует в Drop, если не применены.
        full.textures_delta.clear();
        session.shader_panel.canvas_view.unwrap().0.translation
    };
    session.shader_panel.minimap_on = true;
    let t0 = frame(&mut session);
    session.shader_panel.minimap_pan = Some(egui::vec2(25.0, -10.0));
    let t1 = frame(&mut session);
    let d = t1 - t0;
    assert!(
        (d.x - 25.0).abs() < 0.5 && (d.y + 10.0).abs() < 0.5,
        "пан миникарты применён: {d:?}"
    );
    let t2 = frame(&mut session);
    assert!(
        (t2 - t1).length() < 0.5,
        "пан расходуется за кадр: {:?}",
        t2 - t1
    );
}

/// Страж главного превью материала (SG27e): тогл включён → запрос
/// уходит в рендер-очередь с мешем и ключом-счётчиком; смена меша —
/// новый ключ; оверлей раскладку не двигает (canvas_view жив).
#[test]
fn mat_preview_requests_with_mesh_choice() {
    let mut world = crate::world::World::new();
    let g = shader_graph::ShaderGraph::new_surface("превью");
    let uid = 7777u64;
    world.shader_graphs.insert(uid, g);
    world
        .shader_graph_paths
        .insert(uid, "shader_graphs/test_preview.gsg".into());
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(
        world.shader_graphs[&uid].clone(),
        "shader_graphs/test_preview.gsg",
    );
    let ctx = egui::Context::default();
    let mut frame = |session: &mut crate::editor::EditorSession| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        full.textures_delta.clear();
        session.shader_panel.canvas_view.map(|v| v.0)
    };
    session.shader_panel.mat_preview_on = true;
    assert!(frame(&mut session).is_some(), "холст жив с превью");
    let keys: Vec<String> = session
        .browser
        .sg_preview_requests
        .iter()
        .map(|r| r.key.clone())
        .collect();
    assert!(
        keys.iter().any(|k| k == "sgpreview:7777:edit:2:0"),
        "запрос сферы в очереди: {keys:?}"
    );
    assert!(
        session
            .browser
            .sg_preview_requests
            .iter()
            .all(|r| r.mesh == graphon_render::mesh::MeshId::SPHERE),
        "меш сфера у всех запросов"
    );
    // Смена меша — другой ключ → второй запрос.
    session.shader_panel.preview_mesh = graphon_render::mesh::MeshId::PLANE;
    frame(&mut session);
    let keys: Vec<String> = session
        .browser
        .sg_preview_requests
        .iter()
        .map(|r| r.key.clone())
        .collect();
    assert!(
        keys.iter().any(|k| k == "sgpreview:7777:edit:0:0"),
        "запрос плоскости в очереди: {keys:?}"
    );
}

/// Юнит «вставить перенаправление в провод»: рёбра перенаправляются
/// через новую ноду-рерут, прямой провод исчезает; дистанция до
/// отрезка — концы/середина/мимо.
#[test]
fn reroute_insert_and_segment_distance() {
    let mut snarl = Snarl::new();
    let n_out = snarl.insert_node(
        egui::pos2(0.0, 0.0),
        SgNode::new(3, [0.0, 0.0], SgNodeKind::Uv),
    );
    let n_in = snarl.insert_node(
        egui::pos2(200.0, 0.0),
        SgNode::new(2, [200.0, 0.0], SgNodeKind::Add),
    );
    let out = egui_snarl::OutPinId {
        node: n_out,
        output: 0,
    };
    let inp = egui_snarl::InPinId {
        node: n_in,
        input: 0,
    };
    assert!(snarl.connect(out, inp));
    assert_eq!(snarl.wires().count(), 1);
    let id = insert_reroute_in_wire(&mut snarl, 7, out, inp, egui::pos2(100.0, 0.0))
        .expect("провод был — вставка прошла");
    // Провод разорван и сшит через рерут: 3→rr, rr→2.
    let wires: Vec<_> = snarl.wires().collect();
    assert_eq!(wires.len(), 2, "прямой провод исчез: {wires:?}");
    let id_of = |nid: egui_snarl::NodeId| snarl.get_node(nid).unwrap().id;
    let edges: Vec<(u64, u64)> = snarl
        .wires()
        .map(|(o, i)| (id_of(o.node), id_of(i.node)))
        .collect();
    assert!(edges.contains(&(3, id)), "источник → рерут: {edges:?}");
    assert!(edges.contains(&(id, 2)), "рерут → приёмник: {edges:?}");
    // Несуществующий провод — отказ без правок.
    let fake = egui_snarl::InPinId {
        node: n_in,
        input: 1,
    };
    assert!(insert_reroute_in_wire(&mut snarl, 8, out, fake, egui::pos2(0.0, 0.0)).is_none());
    // Дистанция до отрезка.
    let (a, b) = (egui::pos2(0.0, 0.0), egui::pos2(100.0, 0.0));
    assert_eq!(dist_to_segment(egui::pos2(50.0, 0.0), a, b), 0.0);
    assert_eq!(dist_to_segment(egui::pos2(50.0, 8.0), a, b), 8.0);
    // Проекция мимо отрезка — до ближнего конца.
    assert!((dist_to_segment(egui::pos2(-30.0, 4.0), a, b) - 30.265).abs() < 0.01);
    assert_eq!(dist_to_segment(egui::pos2(130.0, 0.0), a, b), 30.0);
}

/// Рерут Unity-стиля: ЛКМ-драг за точку двигает рерут, соседняя нода
/// стоит (пины рерута больше не перехватывают драг центра).
#[test]
fn reroute_drag_by_center_moves_node() {
    let mut g = shader_graph::ShaderGraph::new_surface("рерут-драг");
    g.nodes
        .push(SgNode::new(3, [120.0, 80.0], SgNodeKind::ObjectAlbedo));
    g.nodes
        .push(SgNode::new(2, [260.0, 90.0], SgNodeKind::Reroute));
    g.edges.push(shader_graph::SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    g.edges.push(shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_rr_drag.gsg");
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut frame = |session: &mut crate::editor::EditorSession, events: Vec<egui::Event>| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = events;
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        full.textures_delta.clear();
    };
    for _ in 0..4 {
        frame(&mut session, Vec::new());
    }
    // Экранная позиция точки рерута.
    let (t0, rect) = session.shader_panel.canvas_view.expect("холст прогрет");
    let rr_pos = session
        .shader_panel
        .snarl
        .node_ids()
        .find(|(_, n)| matches!(n.kind, SgNodeKind::Reroute))
        .and_then(|(nid, _)| session.shader_panel.snarl.get_node_info(nid).map(|n| n.pos))
        .expect("рерут в графе");
    let c0 = t0 * (rr_pos + egui::vec2(9.0, 9.0));
    assert!(rect.contains(c0), "точка в кадре: {c0:?} ∉ {rect:?}");
    // Зажали ЛКМ в центре точки и повели на +24px.
    frame(
        &mut session,
        vec![
            egui::Event::PointerMoved(c0),
            egui::Event::PointerButton {
                pos: c0,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: Default::default(),
            },
        ],
    );
    frame(
        &mut session,
        vec![egui::Event::PointerMoved(c0 + egui::vec2(24.0, 0.0))],
    );
    let (t1, _) = session.shader_panel.canvas_view.unwrap();
    let rr_pos1 = session
        .shader_panel
        .snarl
        .node_ids()
        .find(|(_, n)| matches!(n.kind, SgNodeKind::Reroute))
        .and_then(|(nid, _)| session.shader_panel.snarl.get_node_info(nid).map(|n| n.pos))
        .unwrap();
    let c1 = t1 * (rr_pos1 + egui::vec2(9.0, 9.0));
    assert!(
        (18.0..=30.0).contains(&(c1.x - c0.x)),
        "точка уехала за мышью: {:?} → {:?}",
        c0,
        c1
    );
    // Соседняя нода не двигалась.
    let albedo_pos = session
        .shader_panel
        .model()
        .nodes
        .iter()
        .find(|n| n.id == 3)
        .map(|n| n.pos);
    assert_eq!(
        albedo_pos,
        Some([120.0, 80.0]),
        "ЛКМ по реруту не трогает соседей"
    );
}

/// Страж превью нод (Unreal/Unity): при включённом тумблере вычислимые
/// ноды получают миниатюру 64×64 в кэше панели, при выключенном кэш
/// пуст. Интерпретатор покрыт юнит-тестами sg_node_preview — здесь
/// проводка панель→кэш→тумблер.
#[test]
fn node_previews_toggle_and_size() {
    let mut g = shader_graph::ShaderGraph::new_surface("превью");
    g.nodes.push(SgNode::new(3, [120.0, 80.0], SgNodeKind::Uv));
    let mut mul = SgNode::new(2, [260.0, 90.0], SgNodeKind::Multiply);
    mul.defaults.insert("b".into(), "0.5".into());
    g.nodes.push(mul);
    g.edges.push(shader_graph::SgEdge {
        from_node: 3,
        from_port: 0,
        to_node: 2,
        to_port: 0,
    });
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_preview.gsg");
    assert!(
        session.shader_panel.previews_on,
        "превью включены по умолчанию"
    );
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    for _frame in 0..4 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        full.textures_delta.clear();
    }
    let previews = &session.shader_panel.node_previews;
    assert!(previews.images.contains_key(&3), "Uv — вычислимая нода");
    assert!(
        previews.images.contains_key(&2),
        "Multiply — вычислимая нода"
    );
    for tex in previews.images.values() {
        assert_eq!(tex.size(), [64, 64], "сторона миниатюры = PREVIEW_PX");
    }
    // Выключение тумблера гасит кэш на следующем кадре.
    session.shader_panel.previews_on = false;
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            body_ui(
                ui,
                &mut world,
                &mut session.shader_panel,
                &mut session.browser,
                &Default::default(),
                &mut changed,
                &mut save,
            );
        });
    });
    full.textures_delta.clear();
    assert!(
        session.shader_panel.node_previews.images.is_empty(),
        "тумблер выключен — кэш пуст"
    );
    // Регресс «нода бесконечной ширины»: строка-возврат «▼» брала
    // available_width() — в snarl это ширина ноды прошлого кадра, и
    // каждая рамка добавляла отступы (петля роста, +несколько px/кадр).
    // Инвариант как у смока петли SG24: последние два кадра стабильны.
    session.shader_panel.previews_on = true;
    let nid = session
        .shader_panel
        .snarl
        .node_ids()
        .find(|(_, n)| n.id == 3)
        .map(|(id, _)| id)
        .unwrap();
    session
        .shader_panel
        .snarl
        .get_node_mut(nid)
        .unwrap()
        .preview_hidden = Some(true);
    let mut widths = Vec::new();
    for _ in 0..4 {
        let mut full = ctx.run_ui(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                body_ui(
                    ui,
                    &mut world,
                    &mut session.shader_panel,
                    &mut session.browser,
                    &Default::default(),
                    &mut changed,
                    &mut save,
                );
            });
        });
        let widest = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Rect(r) => Some(r.rect.width()),
                _ => None,
            })
            .fold(0.0_f32, f32::max);
        widths.push(widest);
        full.textures_delta.clear();
    }
    let (a, b) = (widths[widths.len() - 2], widths[widths.len() - 1]);
    assert!(
        (a - b).abs() < 0.5,
        "нода растёт каждый кадр: ширины {widths:?}"
    );
}

/// Страж растягивания с палитрой «Ноды» (все три колонки открыты):
/// контент шире окна 920 — окно дорастает до устойчивого размера за
/// кадр-два и обязано остановиться (петля SG24 растягивала бы каждый
/// кадр). Инвариант: последние два кадра стабильны — однократное
/// разовое расширение легально.
#[test]
fn palette_window_settles_without_growth() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_water_surface.gsg"
    ))
    .expect("пример из examples на месте");
    let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    session.shader_panel.palette_open = true;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut widths: Vec<f32> = Vec::new();
    for _ in 0..8 {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                if let Some(rect) = out.shown {
                    widths.push(rect.width());
                }
            });
        });
        full.textures_delta.clear();
    }
    assert!(
        widths[widths.len() - 1] <= widths[widths.len() - 2] + 1.0,
        "окно растёт каждый кадр: {widths:?}"
    );
}

/// Страж «ноды едут с окном» (SG-хвост): трансформ снarla хранится в
/// экранных координатах — при переносе плавающего окна ноды оставались
/// бы на месте экрана («отрывались» от окна). Эмулируем драг заголовка
/// окна и требуем, чтобы заголовок ноды «Время» поехал вместе с окном.
/// Компенсация — по дельте clip-прямоугольника тела окна (см.
/// [`snarl_viewport_shift`]): смена раскладки колонок её не включает.
#[test]
fn nodes_follow_snarl_viewport_shift() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_water_surface.gsg"
    ))
    .expect("пример из examples на месте");
    let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/examples/example_water_surface.gsg");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut frame = |events: Vec<egui::Event>| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = events;
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Окно в фиксированной точке (saved_rect), чтобы драг
                // заголовка был воспроизводим.
                crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    Some([100.0, 100.0, 920.0, 640.0]),
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
            });
        });
        full.textures_delta.clear();
        full
    };
    let find_time = |full: &egui::FullOutput| {
        let mut v: Vec<(String, egui::Pos2)> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t)
                    if t.galley.job.text == "Время" || t.galley.job.text == "out" =>
                {
                    Some((t.galley.job.text.clone(), t.pos))
                }
                _ => None,
            })
            .collect();
        v.sort_by(|a, b| a.1.x.total_cmp(&b.1.x).then(a.1.y.total_cmp(&b.1.y)));
        v
    };
    // Прогрев: sizing pass первого кадра и стабильная раскладка второго.
    frame(vec![]);
    let before = find_time(&frame(vec![]));
    // Перенос окна за заголовок: press (110,110) → тяга (−50, −30) →
    // release. Ноды обязаны поехать вместе с окном.
    let press = egui::Event::PointerButton {
        pos: egui::pos2(110.0, 110.0),
        button: egui::PointerButton::Primary,
        pressed: true,
        modifiers: egui::Modifiers::default(),
    };
    frame(vec![
        egui::Event::PointerMoved(egui::pos2(110.0, 110.0)),
        press,
    ]);
    eprintln!(
        "[dbg] mid={:?}",
        find_time(&frame(vec![egui::Event::PointerMoved(egui::pos2(
            60.0, 80.0
        ))]))
    );
    let release = egui::Event::PointerButton {
        pos: egui::pos2(60.0, 80.0),
        button: egui::PointerButton::Primary,
        pressed: false,
        modifiers: egui::Modifiers::default(),
    };
    eprintln!("[dbg] rel={:?}", find_time(&frame(vec![release])));
    let after = find_time(&frame(vec![]));
    // Окно уехало на (−50, −30) — тексты нод обязаны последовать.
    let find = |v: &[(String, egui::Pos2)], text: &str| {
        v.iter()
            .find(|(t, _)| t == text)
            .map(|(_, p)| *p)
            .unwrap_or(egui::pos2(f32::NAN, f32::NAN))
    };
    let (b_time, a_time) = (find(&before, "Время"), find(&after, "Время"));
    eprintln!(
        "[dbg] Время {b_time:?} -> {a_time:?}; out до {:?} после {:?}",
        find(&before, "out"),
        find(&after, "out")
    );
    assert!(
        (a_time.x - (b_time.x - 50.0)).abs() <= 2.0 && (a_time.y - (b_time.y - 30.0)).abs() <= 2.0,
        "ноды не поехали с окном: до {b_time:?}, после {a_time:?} (ожидался сдвиг (−50, −30))"
    );
}

/// Страж падения браузера (регресс SG21e): двойной клик по
/// examples/example_depth_fade_compute.gsg вешал движок — рендер ноды
/// FreeStore звал kind.title() и попадал в unreachable!() статики.
/// Открытие примера в теле панели обязано проходить без паники.
#[test]
fn free_example_opens_in_panel() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/shader_graphs/examples/example_depth_fade_compute.gsg"
    ))
    .expect("пример из examples на месте");
    let g = shader_graph::ShaderGraph::from_gsg_str(&text).expect("пример читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "examples/example_depth_fade_compute.gsg");
    session.shader_panel.details_open = true;
    // SG22b: колонки сжимают холст — регресс SG21e про рендер свободных
    // нод, колонки закрываем (заголовок FreeStore обязан попасть в клип).
    session.shader_panel.blackboard_open = false;
    session.shader_panel.palette_open = false;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                // Фикс-прямоугольник: окно авто-сайзится по тулбару, авто-фит
                // зума snarl цепляется за его ширину — видимость chain_out
                // (x=1840) не должна зависеть от кнопок тулбара.
                // [x_min, y_min, x_max, y_max]
                Some([8.0, 30.0, 1584.0, 870.0]),
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    // Кадр обязан содержать заголовки свободных нод (рендер дошёл до
    // snarl, а не упал на первой же ноде).
    let texts: Vec<&str> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("Запись chain_out")),
        "заголовок FreeStore не в кадре: {texts:?}"
    );
}

/// Страж раскладки колонки «Детали» (регресс: ScrollArea внутри
/// horizontal_top наследует горизонтальную раскладку — весь столбец
/// ложится в одну строку, поймано смоуком). Позиции текстов кадра.
#[test]
fn details_column_stacks_vertically_in_window() {
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    session.shader_panel.details_open = true;
    let mut world = crate::world::World::new();
    let previews: crate::content_browser::PreviewStore =
        std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new()));
    let _ = previews; // body_ui превью не читает
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    assert!(!changed, "рендер не должен мутировать состояние");

    // (текст, позиция) — для пары опорных меток.
    let at = |needle: &str| -> egui::Pos2 {
        for clipped in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &clipped.shape {
                if t.galley.job.text == needle {
                    return t.pos;
                }
            }
        }
        panic!("нет метки «{needle}» в кадре");
    };
    // «Детали» есть и в тулбаре — заголовок колонки ниже (последнее вхождение).
    let mut heading: Option<egui::Pos2> = None;
    for clipped in &full.shapes {
        if let egui::epaint::Shape::Text(t) = &clipped.shape {
            if t.galley.job.text == "Детали" {
                match heading {
                    Some(first) if t.pos.y > first.y => heading = Some(t.pos),
                    None => heading = Some(t.pos),
                    _ => {}
                }
            }
        }
    }
    let heading = heading.expect("нет метки «Детали»");
    // «Имя» встречается в тулбаре и сетке — берём второе (сетка ниже).
    let mut name_row: Option<egui::Pos2> = None;
    for clipped in &full.shapes {
        if let egui::epaint::Shape::Text(t) = &clipped.shape {
            if t.galley.job.text == "Имя" {
                match name_row {
                    Some(first) if t.pos.y > first.y => name_row = Some(t.pos),
                    None => name_row = Some(t.pos),
                    _ => {}
                }
            }
        }
    }
    let name = name_row.expect("нет метки «Имя»");
    let hint = at("Параметры графа — колонка «Параметры» (Blackboard) справа.");
    // SG22b: блок «Параметры (N)» над холстом заменён колонкой
    // Blackboard — заголовок колонки праве «Деталей».
    let params = at("Blackboard");

    assert!(
        name.y > heading.y + 10.0,
        "сетка должна быть ПОД заголовком: heading={heading:?} name={name:?}"
    );
    assert!(
        hint.y > name.y,
        "подсказки — под сеткой: name={name:?} hint={hint:?}"
    );
    assert!(
        params.x > heading.x + 300.0,
        "правая колонка — праве колонки «Детали»: heading={heading:?} params={params:?}"
    );
}

/// Страж колонки «Blackboard» (SG22b): заголовок и строки параметров
/// в кадре, колонка справа от «Деталей» (и не сжата в строку).
#[test]
fn blackboard_column_shows_params_right_of_details() {
    use graphon_render::shader_graph::{SgParam, SgParamValue};
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    // Параметры всех редакторских веток: скаляр со слайдером, флаг.
    session.shader_panel.params = vec![
        SgParam {
            name: "сила".into(),
            default: SgParamValue::Scalar(0.5),
            is_static: false,
            range: Some([0.0, 1.0]),
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
        SgParam {
            name: "вкл".into(),
            default: SgParamValue::Bool(true),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        },
    ];
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    let texts: Vec<&str> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.as_str()),
            _ => None,
        })
        .collect();
    for needle in [
        "Blackboard",
        "Properties",
        "сила",
        "вкл",
        "Keywords / Static Parameters",
    ] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}» в кадре: {texts:?}"
        );
    }
    // Заголовок колонки — праве «Деталей» (не сжат в строку над холстом).
    let mut blackboard: Option<egui::Pos2> = None;
    let mut heading: Option<egui::Pos2> = None;
    for clipped in &full.shapes {
        if let egui::epaint::Shape::Text(t) = &clipped.shape {
            if t.galley.job.text == "Blackboard" {
                blackboard = Some(t.pos);
            }
            if t.galley.job.text == "Детали" && heading.is_none_or(|p| t.pos.y > p.y) {
                heading = Some(t.pos);
            }
        }
    }
    let (bb, heading) = (
        blackboard.expect("нет заголовка Blackboard"),
        heading.expect("нет заголовка «Детали»"),
    );
    assert!(
        bb.x > heading.x + 300.0,
        "Blackboard праве «Деталей»: bb={bb:?} heading={heading:?}"
    );
}

/// Страж растягивания окна вправо (SG22b): раскладка с колонками
/// стабильна по кадрам — контент не становится шире окна (иначе окно
/// дорастает на пару пикселей каждый кадр: снarl поглощает «доступную
/// ширину», она растёт вместе с окном — петля).
#[test]
fn window_does_not_grow_right_across_frames() {
    for (det, bb) in [(true, true), (true, false), (false, true), (false, false)] {
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.details_open = det;
        session.shader_panel.blackboard_open = bb;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut widths: Vec<f32> = Vec::new();
        for _ in 0..8 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let out = crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                    if let Some(rect) = out.shown {
                        widths.push(rect.width());
                    }
                });
            });
            full.textures_delta.clear();
        }
        let (first, last) = (widths[0], widths[widths.len() - 1]);
        assert!(
            last <= first + 1.0,
            "det={det} bb={bb}: окно растёт по кадрам {widths:?}"
        );
    }
}

/// Страж ряда сэмплера (SG28): у Texture-параметра чекбокс «сэмплер»,
/// имя пресета и предупреждение о невалидной комбинации в кадре; ряд
/// не раздувает плавающее окно (док и плавающее окно).
#[test]
fn sg28_property_details_sampler_row_visible_both_variants() {
    use graphon_render::shader_graph::{
        SgParam, SgParamValue, SgSamplerHint, SgSmpAniso, SgSmpFilter, SgSmpWrap, SgTexture,
    };
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    session.shader_panel.params = vec![
        SgParam {
            name: "текс".into(),
            default: SgParamValue::Texture(SgTexture {
                path: "a.png".into(),
                ..Default::default()
            }),
            is_static: false,
            count: None,
            array_defaults: Vec::new(),
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: Some(SgSamplerHint {
                filter: SgSmpFilter::Point,
                wrap: SgSmpWrap::Clamp,
                aniso: SgSmpAniso::None,
            }),
        },
        SgParam {
            name: "плохой".into(),
            default: SgParamValue::Texture(SgTexture {
                path: "b.png".into(),
                ..Default::default()
            }),
            is_static: false,
            count: None,
            array_defaults: Vec::new(),
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: Some(SgSamplerHint {
                filter: SgSmpFilter::Point,
                wrap: SgSmpWrap::Clamp,
                aniso: SgSmpAniso::A4,
            }),
        },
    ];
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut run = |floating: bool, selected: usize| -> (Vec<String>, Option<f32>) {
        session.shader_panel.blackboard.select_for_test(selected);
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut width = None;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if floating {
                    let out = crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                    width = out.shown.map(|r| r.width().round());
                } else {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                }
            });
        });
        full.textures_delta.clear();
        let texts = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                _ => None,
            })
            .collect();
        (texts, width)
    };
    for (variant, floating) in [("док", false), ("окно", true)] {
        let (valid, _) = run(floating, 0);
        let (invalid, _) = run(floating, 1);
        let mut texts = valid;
        texts.extend(invalid);
        for needle in ["сэмплер", "sg_smp_point_clamp", "вне таблицы пресетов"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: нет «{needle}» в кадре: {texts:?}"
            );
        }
    }
    // Плавающее окно: несколько кадров — ширина не растёт.
    let mut widths = Vec::new();
    for _ in 0..4 {
        let (_, w) = run(true, 0);
        if let Some(w) = w {
            widths.push(w);
        }
    }
    let (first, last) = (widths[0], widths[widths.len() - 1]);
    assert!(last <= first + 1.0, "окно растёт по кадрам: {widths:?}");
}

/// Страж секции «Проба экрана» (SG50): в glass-графе «Детали» показывают
/// чекбокс «Свои значения» и ряды шагов/дистанции пробы (док и плавающее
/// окно; у surface-графа секции нет).
#[test]
fn sg50_probe_settings_visible_both_variants() {
    let mut session = crate::editor::test_session();
    let g = shader_graph::ShaderGraph::from_gsg_str(
            "version: 2\nkind: glass\nname: проба\nnodes:\n  - id: 1\n    pos: [40, 40]\n    kind: glass-output\n",
        )
        .expect("минимальный glass-граф читается");
    session.shader_panel.load_from(g, "");
    session.shader_panel.details_open = true;
    // Ряды шагов видны при включённой «своей настройке».
    session.shader_panel.probe = Some(shader_graph::SgProbe::default());
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut run = |floating: bool| -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if floating {
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                } else {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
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
    for (variant, floating) in [("док", false), ("окно", true)] {
        let texts = run(floating);
        for needle in ["Проба экрана", "Свои значения", "Шагов", "Дистанция"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: нет «{needle}» в кадре"
            );
        }
    }
    // Surface-граф — секции пробы не показывает.
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    session.shader_panel.details_open = true;
    let mut world = crate::world::World::new();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let (mut changed, mut save) = (false, false);
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            body_ui(
                ui,
                &mut world,
                &mut session.shader_panel,
                &mut session.browser,
                &Default::default(),
                &mut changed,
                &mut save,
            );
        });
    });
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    full.textures_delta.clear();
    assert!(
        !texts.iter().any(|t| t.contains("Проба экрана")),
        "surface: секция «Проба экрана» не должна рисоваться"
    );
}

#[test]
fn sg22e_blackboard_hides_consts_without_dropping_the_legacy_shader_declaration() {
    use graphon_render::shader_graph::{SgConst, SgParamValue};
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    session.shader_panel.blackboard_open = true;
    session.shader_panel.consts = vec![SgConst {
        name: "BOOST".into(),
        value: SgParamValue::Scalar(1.5),
        ty: SgParamType::Scalar,
    }];
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in ["Константы", "BOOST", "1.5"] {
        assert!(
            !texts.iter().any(|t| t.contains(needle)),
            "скрытый раздел или его значение «{needle}» попало в Blackboard: {texts:?}"
        );
    }
    // Модель несёт константу — кодоген панели даст объявление.
    let g = session.shader_panel.model();
    assert_eq!(g.consts.len(), 1);
    let (src, err) = session.shader_panel.generated();
    assert!(err.is_none(), "{err:?}");
    assert!(src.contains("const BOOST: f32 = 1.5;"), "{src}");
}

/// Регресс SG22e: сохранение модели free-графа из панели не стирает
/// ресурсы/entry/структуры (model мержит их из загруженного ассета),
/// и правки констант протаскиваются в модель.
#[test]
fn sg22e_free_model_keeps_resources_entry_structs() {
    use graphon_render::shader_graph::{SgConst, SgParamValue};
    let mut g = ShaderGraph::code_shell(SgKind::Free);
    g.name = "свободный".into();
    g.resources.push(shader_graph::SgResource {
        name: "opts".into(),
        class: shader_graph::SgResourceClass::Uniform,
        ty: "Flat".into(),
        group: 1,
        binding: 0,
        min_size: 0,
        values: vec![0.5],
        texture: String::new(),
        imported: false,
    });
    g.entry = "cs_main".into();
    g.entry_param_ty = String::new();
    g.entry_result_ty = String::new();
    g.imports = vec!["common.wgsl".into()];
    g.structs = vec!["struct Flat { level: f32 }".into()];
    g.consts.push(SgConst {
        name: "LEVEL".into(),
        value: SgParamValue::Scalar(0.5),
        ty: SgParamType::Scalar,
    });
    let mut panel = PanelState::default();
    panel.load_from(g, "shader_graphs/free_test.gsg");
    // Правка константы в редакторе (как из секции Blackboard).
    panel.consts[0].value = SgParamValue::Scalar(0.8);
    let m = panel.model();
    assert_eq!(m.consts[0].value, SgParamValue::Scalar(0.8), "правка едет");
    assert_eq!(m.resources.len(), 1, "ресурсы сохранены");
    assert_eq!(m.entry, "cs_main", "entry сохранён");
    assert_eq!(m.structs.len(), 1, "структуры сохранены");
    assert_eq!(m.imports, vec!["common.wgsl".to_string()]);
    // Канонический .gsg содержит все свободные поля.
    let text = m.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text).unwrap();
    assert_eq!(back.resources.len(), 1);
    assert_eq!(back.entry, "cs_main");
    assert_eq!(back.consts.len(), 1);
}

/// SG22g: секции стадий в Blackboard — выходы с состоянием подключения
/// (✓/—) и вершинные выходы. Фиксированные входы шаблонного surface —
/// НЕ секции (см. антиподы ниже и sg22g_free_file_inputs_and_vertex_entry).
/// blackboard_ui зовётся напрямую (без плавающего окна): его колонка
/// живёт внутри ScrollArea окна фиксированного размера — длинный
/// контент клипается, а секции обязаны рендериться целиком.
#[test]
fn sg22g_separate_graph_interface_stage_sections() {
    let mut g = ShaderGraph::new_surface("стадии");
    g.nodes.push(SgNode::new(2, [40.0, 40.0], SgNodeKind::Time));
    g.edges.push(shader_graph::SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0, // base_color
    });
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(g, "");
    session.shader_panel.blackboard_open = false;
    session.shader_panel.stage_io_open = true;
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 2200.0),
    ));
    let mut changed = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::sg_blackboard::graph_interface_ui(ui, &mut session.shader_panel, &mut changed);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in [
        "Фрагментные выходы",
        "base_color",
        "sg_albedo",
        "✓",
        "—",
        "Вершинные выходы",
        "vertex-стадия не активна",
    ] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}» в кадре: {texts:?}"
        );
    }
    // У шаблонного surface-графа фиксированные входы движка — их
    // секций в Blackboard быть не должно (канают в палитре «Входы»).
    for absent in ["Вершинный вход", "Фрагментные входы"] {
        assert!(
            !texts.iter().any(|t| t.contains(absent)),
            "«{absent}» не должно быть у surface-графа: {texts:?}"
        );
    }
    // VertexOutput отсутствует → пинов нет; спавним (как клик по кнопке)
    // — пины смещений появляются с состоянием.
    session.shader_panel.snarl.insert_node(
        egui::Pos2::ZERO,
        SgNode::new(3, [0.0, 0.0], SgNodeKind::VertexOutput),
    );
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 2200.0),
    ));
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::sg_blackboard::graph_interface_ui(ui, &mut session.shader_panel, &mut changed);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in ["position", "normal", "tangent", "vs_pos/vs_nrm/vs_tan"] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}» после спавна VertexOutput: {texts:?}"
        );
    }
}

/// SG22g: свободный граф — «Вершинный вход» и «Фрагментные входы»
/// показываются только здесь и только из файла: поля структуры
/// параметра entry (+ builtin-аргументы compute). Оба пути рендера:
/// blackboard_ui напрямую (док) и body_ui в плавающем окне.
#[test]
fn sg22g_free_file_inputs_and_vertex_entry() {
    let mut g = ShaderGraph::code_shell(SgKind::Free);
    g.name = "free_io".into();
    g.entry = "fs_main".into();
    g.entry_param_ty = "VsOut".into();
    g.structs = vec![
        "struct VsOut {\n    @location(0) uv: vec2f,\n    @location(1) world: vec3f,\n}".into(),
    ];
    g.nodes
        .push(SgNode::new(9, [0.0, 0.0], SgNodeKind::FreeVertexOutput));
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(g, "");
    session.shader_panel.blackboard_open = false;
    session.shader_panel.stage_io_open = true;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let needles = [
        "Вершинный вход",
        "@location(0) pos: vec3f",
        "Фрагментные входы",
        "in.uv",
        "@location(0)",
        "vec2f",
        "in.world",
    ];
    // Вариант 1: blackboard_ui напрямую (док-панель).
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 2200.0),
    ));
    let mut changed = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::sg_blackboard::graph_interface_ui(ui, &mut session.shader_panel, &mut changed);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in needles {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}» в кадре (док): {texts:?}"
        );
    }
    // Вариант 2: полный путь через плавающее окно панели.
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 2200.0),
    ));
    let mut save = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for needle in needles {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}» в кадре (плавающее окно): {texts:?}"
        );
    }
}

/// SG22g: свободный граф БЕЗ импортированного файла (нет entry и
/// вершинной стадии) — секций «Вершинный вход» и «Фрагментные входы»
/// в Blackboard нет.
#[test]
fn sg22g_free_without_file_hides_input_sections() {
    let g = ShaderGraph::code_shell(SgKind::Free);
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(g, "");
    session.shader_panel.blackboard_open = false;
    session.shader_panel.stage_io_open = true;
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 2200.0),
    ));
    let mut changed = false;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::sg_blackboard::graph_interface_ui(ui, &mut session.shader_panel, &mut changed);
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    for absent in ["Вершинный вход", "Фрагментные входы"] {
        assert!(
            !texts.iter().any(|t| t.contains(absent)),
            "«{absent}» не должно быть у free-графа без файла: {texts:?}"
        );
    }
}

/// SG22g: свободный граф — предупреждение о непокрытом контракте
/// surface и кнопка спавна FreeOutput при его отсутствии.
#[test]
fn sg22g_free_output_contract_warning_and_spawn() {
    let g = ShaderGraph::code_shell(SgKind::Free);
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(g, "");
    session.shader_panel.blackboard_open = false;
    session.shader_panel.stage_io_open = true;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut changed = false;
    let mut save = false;
    // Кадр 1: FreeOutput нет — кнопка «＋ Выход».
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts.iter().any(|t| t.contains("＋ Выход")),
        "нет кнопки спавна FreeOutput: {texts:?}"
    );
    // Спавн вручную (как клик) — предупреждение о контракте.
    session.shader_panel.snarl.insert_node(
        egui::Pos2::ZERO,
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FreeOutput {
                outputs: Vec::new(),
            },
        ),
    );
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 900.0),
    ));
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            crate::editor::floating_window_ui(
                &SHADER_SPEC,
                ui,
                true,
                false,
                "Шейдер-граф",
                None,
                |ui| {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    )
                },
            );
        });
    });
    full.textures_delta.clear();
    let texts: Vec<String> = full
        .shapes
        .iter()
        .filter_map(|c| match &c.shape {
            egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
            _ => None,
        })
        .collect();
    assert!(
        texts
            .iter()
            .any(|t| t.contains("контракту не хватает") && t.contains("sg_albedo")),
        "нет предупреждения контракта: {texts:?}"
    );
}

/// Регресс SG22e: .gsf грузится в панель — kind Function, ноды на
/// месте (формат не сломан полями consts/base).
#[test]
fn sg22e_gsf_function_opens_in_panel() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../assets/shader_graphs/functions/grid_factor.gsf");
    let text = std::fs::read_to_string(&path).expect("gsf на месте");
    let g = ShaderGraph::from_gsg_str(&text).expect("gsf читается");
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/functions/grid_factor.gsf");
    assert_eq!(session.shader_panel.kind, SgKind::Function);
    assert!(
        session.shader_panel.snarl.nodes().count() > 5,
        "ноды загружены"
    );
    // Модель туда-обратно — констант нет, ноды целы.
    let m = session.shader_panel.model();
    assert_eq!(m.kind, SgKind::Function);
    assert_eq!(m.consts.len(), 0);
    assert_eq!(m.nodes.len(), session.shader_panel.snarl.nodes().count());
    let text2 = m.to_gsg_string().unwrap();
    let back = ShaderGraph::from_gsg_str(&text2).unwrap();
    assert_eq!(back.nodes.len(), m.nodes.len());
    // SG24a: WGSL-операции над функцией — понятная ошибка, не паника
    // template_for (своего WGSL у функции нет: тело встраивается
    // вызывающим графом через FunctionCall).
    let (fn_src, fn_err) = session.shader_panel.generated();
    assert!(fn_src.is_empty());
    assert!(fn_err.is_some(), "ожидалась ошибка «у функции нет WGSL»");
    let (ex_src, ex_err) = session.shader_panel.export_source();
    assert!(ex_src.is_empty());
    assert!(ex_err.is_some(), "экспорт функции в .wgsl — ошибка");
}

/// SG19b/волна .gsf: сохранение несохранённой функции пишет .gsf
/// (расширение по классу, а не всегда .gsg) и грузит её дорожкой
/// load_shader_function.
#[test]
fn gsf_save_of_unsaved_function_uses_gsf_extension() {
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("ge_gsf_save_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _keep = T(root.clone());
    std::fs::create_dir_all(root.join("assets/shader_graphs")).unwrap();
    let prev = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();

    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(ShaderGraph::new_function("gsave_fn"), "");
    let mut world = crate::world::World::new();
    let rel = session
        .shader_panel
        .save(&mut world)
        .expect("функция сохраняется");
    assert_eq!(rel, "shader_graphs/gsave_fn.gsf", "расширение по классу");
    assert!(root.join("assets").join(&rel).exists(), "файл в дереве");
    assert_ne!(
        world.shader_function_uid_of(&rel),
        0,
        "функция прогружена в мир"
    );
    std::env::set_current_dir(prev).unwrap();
}

/// Волна .gsf-2: drill-down функции — стек кадров, возврат с правками
/// вызывающего, кеш повторного входа для несохранённой функции.
#[test]
fn gsf_drill_stack_roundtrip_preserves_edits() {
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(
        ShaderGraph::new_surface("вызывающий"),
        "shader_graphs/a.gsg",
    );
    // Правка вызывающего: нода UV поверх выходной.
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 20.0),
        SgNode::new(9, [20.0, 20.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    // Вход в тело функции.
    let fg = ShaderGraph::new_function("fn_drill_t");
    session
        .shader_panel
        .enter_function(fg, "shader_graphs/functions/fn_drill_t.gsf");
    assert_eq!(session.shader_panel.kind, SgKind::Function);
    assert_eq!(session.shader_panel.fn_drill.len(), 1);
    assert_eq!(session.shader_panel.fn_drill[0].name, "вызывающий");
    assert!(!session.shader_panel.dirty, "тело стартует чистым");
    // Правка функции: нода UV в теле.
    let next = session.shader_panel.next_node_id();
    session.shader_panel.snarl.insert_node(
        egui::pos2(40.0, 40.0),
        SgNode::new(next, [40.0, 40.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    // Выход — вызывающий восстановлен с правками и dirty.
    assert!(session.shader_panel.exit_function());
    assert_eq!(session.shader_panel.kind, SgKind::Surface);
    assert_eq!(session.shader_panel.name, "вызывающий");
    assert!(session.shader_panel.dirty, "dirty вызывающего сохранён");
    assert!(
        session
            .shader_panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "ноды вызывающего на месте"
    );
    // Повторный вход — правки функции из кеша повторного входа.
    let fg2 = ShaderGraph::new_function("fn_drill_t");
    session
        .shader_panel
        .enter_function(fg2, "shader_graphs/functions/fn_drill_t.gsf");
    assert!(
        session
            .shader_panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "правки функции восстановлены из кеша"
    );
    assert!(session.shader_panel.dirty);
    // Крошка «0» — выход в исходный граф целиком.
    session.shader_panel.exit_function_to(0);
    assert!(session.shader_panel.fn_drill.is_empty());
    assert_eq!(session.shader_panel.kind, SgKind::Surface);
    assert_eq!(session.shader_panel.name, "вызывающий");
}

/// Хвосты волны «забытое»: drill-down сохраняет вид подграфа (SG10c) —
/// выход из тела возвращает в запись; внешний файл-кеш повторного
/// входа инвалидируется (тест ниже, на диске).
#[test]
fn gsf_drill_preserves_subgraph_view() {
    let mut session = crate::editor::test_session();
    let mut caller = ShaderGraph::new_surface("вызывающий");
    caller.subgraphs.push(shader_graph::SgSubgraph {
        id: 77,
        name: "запись".into(),
        nodes: vec![SgNode::new(5, [0.0, 0.0], SgNodeKind::Uv)],
        edges: vec![],
    });
    session
        .shader_panel
        .load_from(caller, "shader_graphs/b.gsg");
    session.shader_panel.enter_subgraph(77);
    session.shader_panel.enter_function(
        ShaderGraph::new_function("fn_x"),
        "shader_graphs/functions/fn_x.gsf",
    );
    session.shader_panel.exit_function();
    assert_eq!(
        session.shader_panel.open_subgraph,
        Some(77),
        "вид подграфа восстановлен после drill-out"
    );
    assert_eq!(session.shader_panel.name, "вызывающий");
}

/// Хвосты волны «забытое»: fn_reentry-кеш живёт, пока файл не менялся
/// снаружи; внешняя правка .gsf (mtime разошёлся) — дисковая версия
/// главнее несохранённых правок кеша.
#[test]
fn gsf_reentry_cache_drops_on_external_change() {
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("ge_gsf_reentry_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _keep = T(root.clone());
    std::fs::create_dir_all(root.join("assets/shader_graphs/functions")).unwrap();
    let rel = "shader_graphs/functions/cache_fn.gsf";
    let path = root.join("assets").join(rel);
    std::fs::write(
        &path,
        ShaderGraph::new_function("cache_fn")
            .to_gsg_string()
            .unwrap(),
    )
    .unwrap();
    let prev = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let mut panel = PanelState::default();
    panel.enter_function(ShaderGraph::new_function("cache_fn"), rel);
    // Несохранённая правка в теле.
    panel.snarl.insert_node(
        egui::pos2(40.0, 40.0),
        SgNode::new(9, [40.0, 40.0], SgNodeKind::Uv),
    );
    panel.dirty = true;
    assert!(panel.exit_function(), "drill-out сработал");
    // Внешняя правка .gsf (mtime разойдётся).
    std::thread::sleep(std::time::Duration::from_millis(60));
    std::fs::write(
        &path,
        ShaderGraph::new_function("cache_fn")
            .to_gsg_string()
            .unwrap(),
    )
    .unwrap();
    // Повторный вход: мир дал дисковую версию — кеш отброшен.
    panel.enter_function(ShaderGraph::new_function("cache_fn"), rel);
    assert!(!panel.dirty, "правки кеша отброшены вместе с ним");
    assert!(
        !panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "версия с диска, а не из кеша"
    );
    std::env::set_current_dir(prev).unwrap();
}

/// Страж (волна .gsf-2): крошки drill-down над холстом и секция
/// «Сигнатура» во «Входы/выходы» — в кадре в обоих вариантах (док +
/// плавающее окно). Опорные подписи — с обеих сторон предполагаемого
/// сгиба: крошки сверху тела, «＋ выход» — хвост секции сигнатуры.
#[test]
fn gsf_drill_crumbs_and_signature_visible_both_variants() {
    let mut session = crate::editor::test_session();
    session.shader_panel.load_from(
        ShaderGraph::new_surface("вызывающий"),
        "shader_graphs/a.gsg",
    );
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = false;
    session.shader_panel.stage_io_open = true;
    session.shader_panel.palette_open = true;
    // Drill-in: панель показывает тело функции, крошка — исходный граф.
    // Вход с непустым дефолтом: игла «0.5» держит видимость редактора
    // дефолта в «Сигнатуре» (правка 11-21 — дефолт переехал на свою
    // строку под именем/типом: перелив строки входа давал петлю роста
    // окна).
    let mut fg = ShaderGraph::new_function("fn_guard");
    fg.nodes.push(SgNode::new(
        2,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "u".into(),
            ty: "vec2f".into(),
            default: "0.5".into(),
        },
    ));
    session
        .shader_panel
        .enter_function(fg, "shader_graphs/functions/fn_guard.gsf");
    assert_eq!(session.shader_panel.kind, SgKind::Function);
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut run = |floating: bool| -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if floating {
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                } else {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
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
    for (variant, floating) in [("док", false), ("окно", true)] {
        // Плавающее окно: первый прогон — sizing-пасс (пусто).
        let texts = run(floating);
        let texts = if floating { run(floating) } else { texts };
        for needle in [
            "вызывающий",
            "— тело функции",
            "Сигнатура",
            "＋ вход",
            "＋ выход",
            "0.5",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: нет «{needle}» в кадре: {texts:?}"
            );
        }
    }
}

/// Мульти-выход Custom WGSL: имена выходных пинов на холсте и секция
/// «Custom WGSL» в «Детали» видны в обоих вариантах окна (док/плавающее)
/// (правило egui-layout-guard: опорные подписи — снизу сгиба секции).
/// Выделение снarla — приватный temp egui-snarl, снаружи не задать
/// (body_ui перетирает panel.selected из него каждый кадр), поэтому
/// секция «Детали» проверяется прямым рендером details_ui в узкой
/// колонке — обе формы окна.
#[test]
fn gsf_custom_outputs_visible_both_variants() {
    use graphon_render::shader_graph::{SgFnPin, SgNode, SgNodeKind};
    let mut session = crate::editor::test_session();
    let mut fg = ShaderGraph::new_function("cust_guard");
    fg.nodes.push(SgNode::new(
        2,
        [200.0, 40.0],
        SgNodeKind::CustomExpr {
            code: "let {h} = {a};".into(),
            inputs: vec![SgFnPin {
                name: "a".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
            outputs: vec![
                SgFnPin {
                    name: "height".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "slope".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
            out_ty: String::new(),
        },
    ));
    session
        .shader_panel
        .load_from(fg, "shader_graphs/functions/cust_guard.gsf");
    session.shader_panel.details_open = true;
    let custom = session
        .shader_panel
        .snarl
        .nodes_pos_ids()
        .find(|(_, _, n)| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
        .map(|(idx, _, _)| idx)
        .unwrap();
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    // 1) Холст (body_ui) в обоих вариантах: имена выходных пинов ноды.
    let mut run_body = |floating: bool| -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if floating {
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        },
                    );
                } else {
                    body_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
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
    for (variant, floating) in [("док", false), ("окно", true)] {
        // Плавающее окно: первый прогон — sizing-пасс (пусто).
        let texts = run_body(floating);
        let texts = if floating { run_body(floating) } else { texts };
        for needle in ["Custom WGSL", "height", "slope"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: нет «{needle}» на холсте: {texts:?}"
            );
        }
    }
    // 2) Секция «Custom WGSL» в «Детали»: details_ui напрямую, узкая
    // колонка (как в окне графа), обе формы окна.
    session.shader_panel.selected = vec![custom.0];
    let mut run_details = |floating: bool| -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let mut details = |ui: &mut egui::Ui| {
                    crate::sg_details::details_ui(
                        ui,
                        &mut world,
                        &mut session.shader_panel,
                        &mut changed,
                    );
                };
                if floating {
                    crate::editor::floating_window_ui(
                        &SHADER_SPEC,
                        ui,
                        true,
                        false,
                        "Шейдер-граф",
                        None,
                        |ui| {
                            egui::Panel::left("sg_details_col_guard")
                                .frame(egui::Frame::NONE)
                                .resizable(false)
                                .exact_size(320.0)
                                .show(ui, |ui| details(ui));
                        },
                    );
                } else {
                    egui::Panel::left("sg_details_col_guard")
                        .frame(egui::Frame::NONE)
                        .resizable(false)
                        .exact_size(320.0)
                        .show(ui, |ui| details(ui));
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
    for (variant, floating) in [("док", false), ("окно", true)] {
        let texts = run_details(floating);
        let texts = if floating {
            run_details(floating)
        } else {
            texts
        };
        for needle in [
            "Custom WGSL",
            "Код (WGSL",
            "Выходы:",
            "slope",
            "+ выход",
            "Входы:",
            "+ вход",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "{variant}: нет «{needle}» в «Детали»: {texts:?}"
            );
        }
    }
}

/// Страж растягивания окна секцией «Custom WGSL» (регресс 11-21:
/// «бесконечное растягивание окна по горизонтали» при выделенной ноде
/// Custom WGSL — строки входов/выходов в колонке «Детали»). Выделение
/// задаётся panel.selected перед КАЖДЫМ кадром: details_ui читает его
/// до snarl.show, который перетирает selected из приватного temp
/// egui-snarl после показа холста.
#[test]
fn custom_wgsl_details_window_does_not_grow() {
    use graphon_render::shader_graph::{SgFnPin, SgNode, SgNodeKind};
    let mut session = crate::editor::test_session();
    let mut fg = ShaderGraph::new_function("cust_grow");
    // САМЫЙ длинный тип комбо (ловушка 2а: длинный selected_text) +
    // длинные имена пинов — как в живом сеансе при DPI 2×.
    let long_ty = "texture_2d_array<f32>";
    fg.nodes.push(SgNode::new(
        2,
        [200.0, 40.0],
        SgNodeKind::CustomExpr {
            code: "let {h} = {a};".into(),
            inputs: vec![SgFnPin {
                name: "ambient_factor".into(),
                ty: long_ty.into(),
                default: String::new(),
            }],
            outputs: vec![
                SgFnPin {
                    name: "height_output".into(),
                    ty: long_ty.into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "slope_output".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
            out_ty: String::new(),
        },
    ));
    session
        .shader_panel
        .load_from(fg, "shader_graphs/functions/cust_grow.gsf");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    session.shader_panel.palette_open = true;
    session.shader_panel.wgsl_open = true;
    session.shader_panel.minimap_on = true;
    session.shader_panel.mat_preview_on = true;
    let custom = session
        .shader_panel
        .snarl
        .nodes_pos_ids()
        .find(|(_, _, n)| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
        .map(|(idx, _, _)| idx)
        .unwrap();
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    // Живой сеанс идёт при масштабе ОС (2560×1397 → 2×): rounding
    // галлей при ppp>1 — классический источник +1px/кадр.
    ctx.set_pixels_per_point(2.0);
    let mut widths: Vec<f32> = Vec::new();
    let mut saw_section = false;
    for _ in 0..10 {
        session.shader_panel.selected = vec![custom.0];
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                if let Some(rect) = out.shown {
                    widths.push(rect.width().round());
                }
            });
        });
        saw_section |= full.shapes.iter().any(|c| {
            matches!(&c.shape, egui::epaint::Shape::Text(t)
                    if t.galley.job.text.contains("Выходы:"))
        });
        full.textures_delta.clear();
    }
    assert!(widths.len() >= 3, "окно не показалось: {widths:?}");
    assert!(
        saw_section,
        "страж пустой: секция «Custom WGSL» не отрисовалась (выделение не подхватилось)"
    );
    let (first, last) = (widths[0], widths[widths.len() - 1]);
    assert!(
        last <= first + 1.0,
        "окно растёт по кадрам с выделенным Custom WGSL: {widths:?}"
    );
}

/// Тело функции live_multi (демо мульти-выхода; у входа непустой
/// дефолт — стражу роста нужна видимая игла редактора дефолта): вход c
/// → Custom WGSL (2 выхода) → FunctionOutput с двумя пинами.
fn live_multi_body_graph() -> ShaderGraph {
    use graphon_render::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind};
    let mut fg = ShaderGraph::new_function("live_multi");
    fg.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "c".into(),
            ty: "vec3f".into(),
            default: "0.5".into(),
        },
    ));
    fg.nodes.push(SgNode::new(
        2,
        [320.0, 40.0],
        SgNodeKind::CustomExpr {
            code: "let t = {c} * 2.0; let {h} = t; let {n} = t.x;".into(),
            inputs: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
            outputs: vec![
                SgFnPin {
                    name: "h".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "n".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
            out_ty: String::new(),
        },
    ));
    fg.nodes.push(SgNode::new(
        3,
        [680.0, 40.0],
        SgNodeKind::FunctionOutput {
            outputs: vec![
                SgFnPin {
                    name: "h".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "n".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
        },
    ));
    for (f, t, fp, tp) in [(1, 2, 0, 0), (2, 3, 0, 0), (2, 3, 1, 1)] {
        fg.edges.push(SgEdge {
            from_node: f,
            from_port: fp,
            to_node: t,
            to_port: tp,
        });
    }
    fg
}

/// Страж роста окна в DRILL-виде тела функции (двойной клик по .gsf —
/// путь пользователя 11-21): крошки над холстом, «Сигнатура» Blackboard
/// (2 выхода), выделенная нода Custom WGSL в «Детали».
#[test]
fn gsf_drill_body_window_does_not_grow() {
    use graphon_render::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind};
    let mut session = crate::editor::test_session();
    let fg = live_multi_body_graph();
    // Вызывающий граф с FunctionCall (как реальный путь drill-down).
    let mut g = ShaderGraph::new_surface("вызывающий");
    g.nodes.push(SgNode::new(
        10,
        [40.0, 200.0],
        SgNodeKind::ConstantColor {
            value: [0.9, 0.6, 0.3],
        },
    ));
    g.nodes.push(SgNode::new(
        11,
        [260.0, 200.0],
        SgNodeKind::FunctionCall {
            name: "live_multi".into(),
            uid: 95,
            path: "shader_graphs/functions/live_multi.gsf".into(),
            args: vec![SgFnPin {
                name: "c".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
            rets: vec![
                SgFnPin {
                    name: "h".into(),
                    ty: "vec3f".into(),
                    default: String::new(),
                },
                SgFnPin {
                    name: "n".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
        },
    ));
    let out_id = g.nodes[0].id;
    g.edges.push(SgEdge {
        from_node: 10,
        from_port: 0,
        to_node: 11,
        to_port: 0,
    });
    g.edges.push(SgEdge {
        from_node: 11,
        from_port: 0,
        to_node: out_id,
        to_port: 0,
    });
    session
        .shader_panel
        .load_from(g, "shader_graphs/caller.gsg");
    session.shader_panel.details_open = true;
    session.shader_panel.blackboard_open = true;
    session.shader_panel.palette_open = true;
    // Drill-down в тело функции.
    session
        .shader_panel
        .enter_function(fg, "shader_graphs/functions/live_multi.gsf");
    assert_eq!(session.shader_panel.kind, SgKind::Function);
    let custom = session
        .shader_panel
        .snarl
        .nodes_pos_ids()
        .find(|(_, _, n)| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
        .map(|(idx, _, _)| idx)
        .unwrap();
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let mut widths: Vec<f32> = Vec::new();
    let mut saw_section = false;
    for _ in 0..10 {
        session.shader_panel.selected = vec![custom.0];
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                if let Some(rect) = out.shown {
                    widths.push(rect.width().round());
                }
            });
        });
        saw_section |= full.shapes.iter().any(|c| {
            matches!(&c.shape, egui::epaint::Shape::Text(t)
                    if t.galley.job.text.contains("Выходы:"))
        });
        full.textures_delta.clear();
    }
    assert!(widths.len() >= 3, "окно не показалось: {widths:?}");
    assert!(saw_section, "секция «Custom WGSL» не отрисовалась");
    let (first, last) = (widths[0], widths[widths.len() - 1]);
    assert!(
        last <= first + 1.0,
        "окно растёт по кадрам в drill-виде: {widths:?}"
    );
}

/// Страж роста окна при ПРЯМОМ открытии функции .gsf (двойной клик по
/// тайлу: load_from тела без вызывающего графа — путь пользователя из
/// репорта 11-21 «бесконечное растягивание окна по горизонтали»).
/// Перебор комбинаций колонок: петля роста живёт на стыке «холст ↔
/// available» (2026-10-29), открытие колонок меняет раскладку.
#[test]
fn gsf_fn_open_window_does_not_grow() {
    use graphon_render::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind};
    // Варианты-бисекты: что именно в теле функции запускает петлю.
    let variants: Vec<(&str, ShaderGraph, Option<usize>)> = vec![
        ("полное тело", live_multi_body_graph(), None),
        (
            "без FunctionInput",
            {
                let mut g = live_multi_body_graph();
                g.nodes
                    .retain(|n| !matches!(n.kind, SgNodeKind::FunctionInput { .. }));
                g.edges.retain(|e| e.from_node != 1 && e.to_node != 1);
                g
            },
            None,
        ),
        (
            "выход с одним пином",
            {
                let mut g = live_multi_body_graph();
                for n in &mut g.nodes {
                    if let SgNodeKind::FunctionOutput { outputs } = &mut n.kind {
                        outputs.truncate(1);
                    }
                }
                g
            },
            None,
        ),
        (
            "полное тело + выделение custom",
            live_multi_body_graph(),
            Some(1), // snarl-индекс CustomExpr (после FunctionInput)
        ),
    ];
    let mut growers = Vec::new();
    for (name, g, select) in &variants {
        for (details, blackboard, palette) in [(true, true, true), (true, false, false)] {
            let mut session = crate::editor::test_session();
            session
                .shader_panel
                .load_from(g.clone(), "shader_graphs/functions/live_multi.gsf");
            session.shader_panel.details_open = details;
            session.shader_panel.blackboard_open = blackboard;
            session.shader_panel.palette_open = palette;
            let custom = session
                .shader_panel
                .snarl
                .nodes_pos_ids()
                .find(|(_, _, n)| matches!(n.kind, SgNodeKind::CustomExpr { .. }))
                .map(|(idx, _, _)| idx)
                .unwrap();
            let mut world = crate::world::World::new();
            let ctx = egui::Context::default();
            ctx.set_pixels_per_point(2.0);
            let mut widths: Vec<f32> = Vec::new();
            for _ in 0..12 {
                if let Some(sel) = select {
                    session.shader_panel.selected = vec![custom.0];
                }
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut changed = false;
                let mut save = false;
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        let out = crate::editor::floating_window_ui(
                            &SHADER_SPEC,
                            ui,
                            true,
                            false,
                            "Шейдер-граф",
                            None,
                            |ui| {
                                body_ui(
                                    ui,
                                    &mut world,
                                    &mut session.shader_panel,
                                    &mut session.browser,
                                    &Default::default(),
                                    &mut changed,
                                    &mut save,
                                )
                            },
                        );
                        if let Some(rect) = out.shown {
                            widths.push(rect.width().round());
                        }
                    });
                });
                full.textures_delta.clear();
            }
            if widths.len() >= 3 {
                let (first, last) = (widths[0], widths[widths.len() - 1]);
                if last > first + 1.0 {
                    growers.push(format!(
                        "{name} (детали/{blackboard}/{palette}): {} → {} за {} кадров",
                        widths[0],
                        widths[widths.len() - 1],
                        widths.len()
                    ));
                }
            }
        }
    }
    assert!(
        growers.is_empty(),
        "петля роста воспроизводится в: {growers:?}"
    );
}

/// Волна .gsf-4: загрузка .gsg сама тянет .gsf-тела вызовов (в т.ч.
/// вложенные .gsf→.gsf). Это плеерский путь без env
/// GRAPHON_SHADER_FUNCTIONS: тот же World + resolve_asset_path от
/// корня (у плеера CWD = data/ билда).
#[test]
fn gsf_autoload_deps_on_graph_load() {
    use graphon_render::shader_graph::{SgEdge, SgFnPin, SgNode, SgNodeKind};
    let _serial = crate::content_browser::sg22i_material_files::CWD_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = std::env::temp_dir().join(format!("ge_gsf_autoload_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _keep = T(root.clone());
    std::fs::create_dir_all(root.join("assets/shader_graphs/functions")).unwrap();
    let inner = ShaderGraph::new_function("inner");
    let mut outer = ShaderGraph::new_function("outer");
    outer.nodes.push(SgNode::new(
        2,
        [40.0, 40.0],
        SgNodeKind::FunctionCall {
            name: "inner".into(),
            uid: 0,
            path: "shader_graphs/functions/inner.gsf".into(),
            args: vec![],
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    outer.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    let mut consumer = ShaderGraph::new_surface("consumer");
    consumer.nodes.push(SgNode::new(
        2,
        [40.0, 40.0],
        SgNodeKind::FunctionCall {
            name: "outer".into(),
            uid: 0,
            path: "shader_graphs/functions/outer.gsf".into(),
            args: vec![],
            rets: vec![SgFnPin {
                name: "out".into(),
                ty: "vec3f".into(),
                default: String::new(),
            }],
        },
    ));
    consumer.edges.push(SgEdge {
        from_node: 2,
        from_port: 0,
        to_node: 1,
        to_port: 0,
    });
    std::fs::write(
        root.join("assets/shader_graphs/functions/inner.gsf"),
        inner.to_gsg_string().unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join("assets/shader_graphs/functions/outer.gsf"),
        outer.to_gsg_string().unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.join("assets/shader_graphs/consumer.gsg"),
        consumer.to_gsg_string().unwrap(),
    )
    .unwrap();
    let prev = std::env::current_dir().unwrap();
    std::env::set_current_dir(&root).unwrap();
    let mut world = crate::world::World::new();
    world
        .load_shader_graph("shader_graphs/consumer.gsg")
        .expect("потребитель грузится");
    assert_ne!(
        world.shader_function_uid_of("shader_graphs/functions/outer.gsf"),
        0,
        "тело вызова подтянулось"
    );
    assert_ne!(
        world.shader_function_uid_of("shader_graphs/functions/inner.gsf"),
        0,
        "вложенное тело подтянулось рекурсивно"
    );
    std::env::set_current_dir(prev).unwrap();
}

/// Волна .gsf-3: соединения ресурсных пинов — SamplerState строго к
/// сэмплер-портам (в полиморфную арифметику нельзя), mat4 — в mat4-пин
/// вызова да, в текстурные/векторные порты нет.
#[test]
fn gsf_resource_pin_port_match() {
    let mut snarl = Snarl::new();
    let put = |snarl: &mut Snarl<SgNode>, id: u64, kind: SgNodeKind| {
        snarl.insert_node(
            egui::pos2(40.0 * id as f32, 0.0),
            SgNode::new(id, [0.0, 0.0], kind),
        );
    };
    put(
        &mut snarl,
        1,
        SgNodeKind::SamplerState {
            filter: SgSmpFilter::Point,
            wrap: SgSmpWrap::Clamp,
            aniso: SgSmpAniso::None,
        },
    );
    put(&mut snarl, 2, SgNodeKind::Multiply);
    put(
        &mut snarl,
        3,
        SgNodeKind::FunctionCall {
            name: "f".into(),
            uid: 0,
            path: "fn:f".into(),
            args: vec![
                shader_graph::SgFnPin {
                    name: "v".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                },
                shader_graph::SgFnPin {
                    name: "s".into(),
                    ty: "sampler".into(),
                    default: String::new(),
                },
                shader_graph::SgFnPin {
                    name: "m".into(),
                    ty: "mat4x4f".into(),
                    default: String::new(),
                },
            ],
            rets: vec![shader_graph::SgFnPin {
                name: "col".into(),
                ty: "vec4f".into(),
                default: String::new(),
            }],
        },
    );
    put(
        &mut snarl,
        4,
        SgNodeKind::FunctionInput {
            name: "m".into(),
            ty: "mat4x4f".into(),
            default: String::new(),
        },
    );
    put(
        &mut snarl,
        5,
        SgNodeKind::SampleTextureLayer {
            mip: Default::default(),
        },
    );
    let out = |node: usize, output: usize| {
        snarl.out_pin(OutPinId {
            node: egui_snarl::NodeId(node),
            output,
        })
    };
    let inp = |node: usize, input: usize| {
        snarl.in_pin(InPinId {
            node: egui_snarl::NodeId(node),
            input,
        })
    };
    // Сэмплер: в сэмплер-порты вызова и текстурной ноды — да, в
    // полиморфную арифметику — нет.
    assert!(
        port_match(&snarl, &out(0, 0), &inp(2, 1)),
        "сэмплер → arg сэмплера"
    );
    assert!(
        port_match(&snarl, &out(0, 0), &inp(4, 2)),
        "сэмплер → порт сэмплера SampleTextureLayer"
    );
    assert!(
        !port_match(&snarl, &out(0, 0), &inp(1, 0)),
        "сэмплер → полиморфный вход запрещён"
    );
    // Матрица: в mat4-пин вызова — да; в uv текстуры — нет.
    assert!(
        port_match(&snarl, &out(3, 0), &inp(2, 2)),
        "mat4 → arg mat4x4f"
    );
    assert!(
        !port_match(&snarl, &out(3, 0), &inp(4, 0)),
        "mat4 → uv текстурной ноды запрещён"
    );
}

/// Волна .gsf-2: проблемы сигнатуры до сохранения — дубли имён, не
/// идентификатор WGSL; чистая функция проблем не даёт.
#[test]
fn gsf_signature_problems_collect() {
    let mut g = ShaderGraph::new_function("sig");
    g.nodes.push(SgNode::new(
        2,
        [20.0, 40.0],
        SgNodeKind::FunctionInput {
            name: "uv".into(),
            ty: "vec2f".into(),
            default: String::new(),
        },
    ));
    g.nodes.push(SgNode::new(
        3,
        [20.0, 140.0],
        SgNodeKind::FunctionInput {
            name: "uv".into(),
            ty: "f32".into(),
            default: String::new(),
        },
    ));
    let probs = fn_signature_problems(&g);
    assert!(
        probs.iter().any(|p| p.contains("дубль имени аргумента")),
        "{probs:?}"
    );
    // Не-идентификатор.
    g.nodes.pop();
    g.nodes.push(SgNode::new(
        3,
        [20.0, 140.0],
        SgNodeKind::FunctionInput {
            name: "2bad".into(),
            ty: "f32".into(),
            default: String::new(),
        },
    ));
    let probs = fn_signature_problems(&g);
    assert!(
        probs.iter().any(|p| p.contains("не идентификатор")),
        "{probs:?}"
    );
    // Дубль выходов.
    let mut g2 = ShaderGraph::new_function("sig2");
    if let Some(n) = g2
        .nodes
        .iter_mut()
        .find(|n| matches!(n.kind, SgNodeKind::FunctionOutput { .. }))
    {
        n.kind = SgNodeKind::FunctionOutput {
            outputs: vec![
                shader_graph::SgFnPin {
                    name: "out".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
                shader_graph::SgFnPin {
                    name: "out".into(),
                    ty: "f32".into(),
                    default: String::new(),
                },
            ],
        };
    }
    assert!(
        fn_signature_problems(&g2)
            .iter()
            .any(|p| p.contains("дубль имени выхода")),
        "{:?}",
        fn_signature_problems(&g2)
    );
    // Чистая функция (один вход-выход) — проблем нет.
    assert!(fn_signature_problems(&ShaderGraph::new_function("ok")).is_empty());
}

/// SG24a: «Экспорт в .wgsl» свободного графа больше не паникует —
/// источник собирает free_source, он валиден и реимпортируется
/// обратно в free-граф (круг .wgsl ↔ граф замкнут).
#[test]
fn sg24a_free_export_roundtrip() {
    let src_in = r#"
struct VsOut {
    @location(0) uv: vec2f,
}

@fragment
fn fs_free(in: VsOut) -> @location(0) vec4f {
    let t = in.uv.x * 2.0;
    return vec4f(t, in.uv.y, 0.0, 1.0);
}
"#;
    let (g, fns) = graphon_render::shader_graph_universal::wgsl_to_free_graph(src_in, "free_exp")
        .expect("импорт free");
    let mut panel = PanelState::default();
    panel.load_from(g, "shader_graphs/free_exp.gsg");
    let (src, err) = panel.export_source_with(&fns);
    assert!(err.is_none(), "{err:?}");
    assert!(
        src.contains("@fragment") && src.contains("fn fs_free"),
        "{src}"
    );
    graphon_render::shader_graph::validate_wgsl(&src).expect("экспорт валиден");
    // Реимпорт экспорта — тот же класс, круг замкнут.
    let (g2, _) = graphon_render::shader_graph_universal::wgsl_to_free_graph(&src, "free_exp")
        .expect("реимпорт экспорта");
    assert_eq!(g2.kind, SgKind::Free);
}

#[test]
fn surface_save_resolves_oren_nayar_function_before_validation() {
    let root = std::env::temp_dir().join(format!("ge_sg_oren_{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    struct TempDir(std::path::PathBuf);
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _temp = TempDir(root.clone());
    let assets =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/shader_graphs");
    let file = root.join("oren.gsg");
    let rel = file.to_string_lossy().replace('\\', "/");
    let function = root.join("oren.gsf");
    let path = function.to_string_lossy().replace('\\', "/");
    let original = std::fs::read_to_string(assets.join("oren_nayar_cook_torrance.gsg"))
        .unwrap()
        .replace(
            "shader_graphs/functions/oren_nayar_cook_torrance.gsf",
            &path,
        );
    std::fs::write(&file, &original).unwrap();
    let mut panel = PanelState::default();
    panel.ensure_loaded(&rel);
    let mut graph = panel.model();
    let output = graph
        .nodes
        .iter_mut()
        .find(|n| matches!(n.kind, SgNodeKind::SurfaceOutput))
        .unwrap();
    output
        .defaults
        .insert("custom_lighting".into(), "1.0".into());
    panel.load_from(graph, &rel);
    let mut world = World::new();
    let error = panel.save(&mut world).unwrap_err();
    assert!(error.contains("oren.gsf"), "{error}");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), original);

    std::fs::copy(
        assets.join("functions/oren_nayar_cook_torrance.gsf"),
        function,
    )
    .unwrap();
    panel.save(&mut world).unwrap();
    panel.reload();
    let saved = panel.model();
    assert!(saved.nodes.iter().any(|n| n
        .defaults
        .get("custom_lighting")
        .is_some_and(|v| v == "1.0")));
    assert_eq!(world.shader_functions.len(), 1);
    let (src, err) = PanelState::source_in_world(&saved, &world, SourceMode::Preview);
    assert!(err.is_none(), "{err:?}");
    assert!(src.contains("let sg_shading_model = 1.0;"));
    let mut export_world = World::new();
    export_wgsl(&panel, &mut export_world).unwrap();
    let exported = std::fs::read_to_string(file.with_extension("wgsl")).unwrap();
    assert!(exported.contains("fn sg_fn_"));
    shader_graph::validate_wgsl(&exported).unwrap();
    // Exercise Save on the editor's migrated copy. Oren samples a Blackboard
    // texture in its light loop, where a texture reference is not a WGSL value.
    let mut migrated = saved;
    migrated.migrate_legacy_texture_properties();
    panel.load_from(migrated, &rel);
    panel
        .save(&mut world)
        .expect("save after Texture2D migration");
    panel.reload();
    let reloaded = panel.model();
    assert!(reloaded
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::TextureAssetParameter { .. })));
    let (_, err) = PanelState::source_in_world(&reloaded, &world, SourceMode::Preview);
    assert!(err.is_none(), "{err:?}");
}

/// SG24a: «Сохранить» не пишет граф, который не генерируется в валидный
/// WGSL — до записи возвращается Err с причиной.
#[test]
fn sg24a_save_refuses_broken_graph() {
    // Поверхность без выходной ноды — кодоген даст OutputCount.
    let g = ShaderGraph::code_shell(SgKind::Surface);
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/sg24a_broken.gsg");
    let mut world = crate::world::World::new();
    let res = session.shader_panel.save(&mut world);
    let err = res.expect_err("битый граф не сохраняется");
    assert!(err.contains("не генерируется"), "{err}");
}

/// SG24c: внешняя смена .gsg — при несохранённых правках панели это
/// конфликт (версия панели не тронута, снимается сохранением), без
/// правок — тихая перечитка с диска. Абсолютный rel: resolve_asset_path
/// пропускает существующий путь как есть — CWD процесса не трогается
/// (параллельные CWD-тесты импортёра не ломаются).
#[test]
fn sg24c_external_change_conflict_reload_save() {
    let root = std::env::temp_dir().join(format!("ge_sg24c_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _t = T(root.clone());
    let file = root.join("assets").join("shader_graphs").join("sg24c.gsg");
    let rel = file.to_string_lossy().replace('\\', "/");
    let write_graph = |name: &str| {
        std::fs::write(
            &file,
            ShaderGraph::new_surface(name).to_gsg_string().unwrap(),
        )
        .unwrap();
    };
    write_graph("мой");

    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_loaded(&rel);
    assert_eq!(session.shader_panel.name, "мой");
    assert!(session.shader_panel.loaded_mtime.is_some(), "точка отсчёта");

    // Правка панели + внешняя смена → конфликт, версия панели цела.
    session.shader_panel.dirty = true;
    std::thread::sleep(std::time::Duration::from_millis(30));
    write_graph("чужой");
    session.shader_panel.check_external();
    assert!(session.shader_panel.conflict, "правки + смена = конфликт");
    assert_eq!(session.shader_panel.name, "мой", "версия панели не тронута");
    check_external_is_sticky(&mut session.shader_panel);

    // «Оставить своё»: сохранение (путь UI — save_open_graph) снимает
    // конфликт и переставляет точку отсчёта внешних смен.
    let mut world = crate::world::World::new();
    let previews = crate::content_browser::PreviewStore::default();
    save_open_graph(&mut session, &previews, &mut world);
    assert!(!session.shader_panel.conflict);
    assert!(!session.shader_panel.dirty);
    assert!(session.shader_panel.loaded_mtime.is_some());

    // Внешняя смена при чистом snarl — тихая перечитка.
    std::thread::sleep(std::time::Duration::from_millis(30));
    write_graph("чужой2");
    session.shader_panel.check_external();
    assert!(!session.shader_panel.conflict);
    assert_eq!(
        session.shader_panel.name, "чужой2",
        "чистый snarl перечитан"
    );
}

/// Страж закрытия панели: чистый граф закрывается сразу, dirty —
/// окно держится открытым до решения модалки (pending). Тоггл рельсы
/// и Ctrl+G идут через один метод.
#[test]
fn sg_close_guard_dirty_defers_clean_closes() {
    let mut session = crate::editor::test_session();
    session.shader_editor_open = true;
    session.shader_editing = Some(String::new());
    session.shader_panel.ensure_blank();
    // Чистый граф — закрытие сразу, без модалки.
    session.request_shader_panel_close();
    assert!(!session.shader_editor_open);
    assert!(!session.shader_close_pending);
    // Открыть снова, поднять dirty — тоггл: окно держится, модалка.
    session.toggle_shader_panel();
    assert!(session.shader_editor_open, "тоггл открыл окно");
    session.shader_panel.dirty = true;
    session.toggle_shader_panel();
    assert!(
        session.shader_editor_open,
        "окно держится открытым до решения стража"
    );
    assert!(session.shader_close_pending, "модалка стража ждёт");
}

/// Страж закрытия, «Не сохранять» (discard_changes): дисковая версия
/// главнее — правки отброшены, dirty снят, rel сохранён. Абсолютный
/// rel: resolve_asset_path пропускает существующий путь как есть —
/// CWD процесса не трогается (см. sg24c).
#[test]
fn sg_close_guard_discard_reloads_from_disk() {
    let root = std::env::temp_dir().join(format!("ge_sg_close_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _t = T(root.clone());
    let file = root
        .join("assets")
        .join("shader_graphs")
        .join("sg_close.gsg");
    let rel = file.to_string_lossy().replace('\\', "/");
    std::fs::write(
        &file,
        ShaderGraph::new_surface("с диска").to_gsg_string().unwrap(),
    )
    .unwrap();

    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_loaded(&rel);
    let next = session.shader_panel.next_node_id();
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 20.0),
        SgNode::new(next, [20.0, 20.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    // «Не сохранять»: граф перечитан с диска.
    session.shader_panel.discard_changes();
    assert!(!session.shader_panel.dirty);
    assert_eq!(session.shader_panel.name, "с диска");
    assert!(
        !session
            .shader_panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "правка отброшена — версия с диска"
    );
}

/// «Не сохранять» несохранённого графа (rel пуст): сброс в свежий
/// пустой — данные уже отброшены решением пользователя.
#[test]
fn sg_close_guard_discard_blank_resets() {
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    let next = session.shader_panel.next_node_id();
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 20.0),
        SgNode::new(next, [20.0, 20.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    session.shader_panel.discard_changes();
    assert!(!session.shader_panel.dirty);
    assert_eq!(session.shader_panel.name, "Новый граф");
    assert!(
        !session
            .shader_panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "правка отброшена вместе с графом"
    );
}

/// «Не сохранять» в drill-down: дисковая версия КОРНЕВОГО графа
/// восстанавливается, стек кадров и кеш повторного входа сброшены —
/// правки ни одного уровня не переживают решение.
#[test]
fn sg_close_guard_discard_in_drill_restores_root() {
    let root = std::env::temp_dir().join(format!("ge_sg_close_drill_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(root.join("assets").join("shader_graphs")).unwrap();
    struct T(std::path::PathBuf);
    impl Drop for T {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _t = T(root.clone());
    let file = root
        .join("assets")
        .join("shader_graphs")
        .join("sg_root.gsg");
    let rel = file.to_string_lossy().replace('\\', "/");
    std::fs::write(
        &file,
        ShaderGraph::new_surface("корень").to_gsg_string().unwrap(),
    )
    .unwrap();

    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_loaded(&rel);
    let next = session.shader_panel.next_node_id();
    session.shader_panel.snarl.insert_node(
        egui::pos2(20.0, 20.0),
        SgNode::new(next, [20.0, 20.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    // Вход в тело функции + правка тела.
    session.shader_panel.enter_function(
        ShaderGraph::new_function("fn_close"),
        "shader_graphs/functions/fn_close.gsf",
    );
    let next = session.shader_panel.next_node_id();
    session.shader_panel.snarl.insert_node(
        egui::pos2(40.0, 40.0),
        SgNode::new(next, [40.0, 40.0], SgNodeKind::Uv),
    );
    session.shader_panel.dirty = true;
    // «Не сохранять» из тела функции: корень с диска, стек пуст.
    session.shader_panel.discard_changes();
    assert!(!session.shader_panel.dirty);
    assert!(session.shader_panel.fn_drill.is_empty(), "стек сброшен");
    assert!(session.shader_panel.fn_reentry.is_empty(), "кеш сброшен");
    assert_eq!(session.shader_panel.name, "корень");
    assert!(
        !session
            .shader_panel
            .snarl
            .nodes()
            .any(|n| matches!(n.kind, SgNodeKind::Uv)),
        "правки обоих уровней отброшены — корень с диска"
    );
}

/// Конфликт не сбрасывается повторными check_external до решения.
fn check_external_is_sticky(panel: &mut PanelState) {
    panel.check_external();
    assert!(panel.conflict, "конфликт обязан держаться до решения");
}

/// SG22i: material-core (.gmat) — шапка с шейдером, «Открыть граф»,
/// параметры графа, PBR-строки. Материал регистрируется в мире
/// напрямую (ядро читает мир по rel).
#[test]
fn sg22i_material_core_renders() {
    // Замок соседнего модуля приватен — свой статический (та же роль:
    // World::new внутри читает assets от cwd процесса).
    static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _serial = CWD_LOCK.lock().unwrap();
    let gsg_rel = "shader_graphs/matcore.gsg";
    let mut g = ShaderGraph::new_surface("matcore");
    g.params.push(shader_graph::SgParam {
        name: "тинт".into(),
        default: shader_graph::SgParamValue::Scalar(0.5),
        is_static: false,
        range: None,
        exposed: true,
        options: None,
        desc: None,
        sampler: None,

        count: None,
        array_defaults: Vec::new(),
    });
    let mut session = crate::editor::test_session();
    session.shader_editing = Some("shader_graphs/matcore.gmat".into());
    session.shader_editor_open = true;
    let mut world = crate::world::World::new();
    // Граф в мире напрямую (без диска: загрузчик пишет .meta в assets
    // относительно cwd — тестовый cwd не корень репозитория).
    let gsg_uid: u64 = 0xF3A8_0000_0000_0001;
    world.shader_graphs.insert(gsg_uid, g);
    world
        .shader_graph_paths
        .insert(gsg_uid, gsg_rel.to_string());
    // Материал в мире напрямую (без диска): ядро читает по rel из
    // material_paths.
    world
        .material_paths
        .insert(0xF3A7_0000_0000_0001, "shader_graphs/matcore.gmat".into());
    let mut mat = crate::graphon_material::GraphonMaterial::new("Ржавый");
    mat.shader = Some(crate::scene::GesRef {
        uid: gsg_uid,
        path: gsg_rel.into(),
    });
    world.materials.insert(0xF3A7_0000_0000_0001, mat);

    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 1200.0),
    ));
    let previews = crate::content_browser::PreviewStore::default();
    // show() сам строит плавающее окно (show_core) — не заворачивать
    // в ещё одну floating_window_ui: окно в окне egui не красит тело.
    // ДВА кадра: контент egui-окна красится со второго (устаканивание).
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            show(ui, &mut world, &mut session, &previews);
        });
    });
    full.textures_delta.clear();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(1600.0, 1200.0),
    ));
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            show(ui, &mut world, &mut session, &previews);
        });
    });
    full.textures_delta.clear();
    // Тексты могут лежать во вложенных Shape::Vec — обход рекурсией.
    fn collect_texts(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
        match shape {
            egui::epaint::Shape::Text(t) => out.push(t.galley.job.text.clone()),
            egui::epaint::Shape::Vec(v) => {
                for s in v.iter() {
                    collect_texts(s, out);
                }
            }
            _ => {}
        }
    }
    let mut texts: Vec<String> = Vec::new();
    for c in &full.shapes {
        collect_texts(&c.shape, &mut texts);
    }
    for needle in [
        // Пикер шейдера: метка + выбранный rel в кнопке комбо (путь
        // короче клипа 42 — показывается целиком).
        "Шейдер:",
        "shader_graphs/matcore.gsg",
        "Открыть граф",
        "Параметры графа",
        "тинт",
        // Опции поверхности живы и при графе; PBR-строк у граф-материала
        // нет (гейт мёртвых строк, как в инспекторе).
        "Тип",
        "Срез альфы",
        "Тесселяция недоступна: назначен шейдер-граф",
    ] {
        assert!(
            texts.iter().any(|t| t.contains(needle)),
            "нет «{needle}»: {texts:?}"
        );
    }
    // Мёртвые у граф-материала строки не рисуются вовсе.
    for ghost in ["Albedo", "Шероховатость", "Карта альбедо:"] {
        assert!(
            !texts.iter().any(|t| t.contains(ghost)),
            "мёртвая строка «{ghost}» у граф-материала: {texts:?}"
        );
    }
}

/// SG10c: панельный цикл подграфа — свернуть, войти, править внутри,
/// выйти; модель маршрутизирует ноды в запись, основной список цел,
/// кодоген с записью = исходный.
#[test]
fn sg10c_subgraph_panel_cycle() {
    use shader_graph::{SgEdge, SgNodeKind};
    let n = |id: u64, kind: SgNodeKind| SgNode::new(id, [id as f32 * 100.0, 40.0], kind);
    let e = |from_node: u64, from_port: u32, to_node: u64, to_port: u32| SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    };
    let g0 = ShaderGraph {
        version: shader_graph::SG_VERSION,
        kind: SgKind::Surface,
        name: "панель-подграф".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, SgNodeKind::ObjectAlbedo),
            n(2, SgNodeKind::Multiply),
            n(3, SgNodeKind::Time),
            n(9, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 2, 0), e(3, 0, 2, 1), e(2, 0, 9, 0)],
        subgraphs: Vec::new(),
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        post_stage: Default::default(),
        render_state: graphon_render::shader_graph::SgRenderState::default(),
        probe: None,
    };
    let src0 = {
        let (src, err) = {
            let mut panel = PanelState::default();
            panel.load_from(g0.clone(), "shader_graphs/sg10c.gsg");
            panel.generated()
        };
        assert!(err.is_none(), "{err:?}");
        src
    };

    let mut panel = PanelState::default();
    panel.load_from(g0.clone(), "shader_graphs/sg10c.gsg");
    // Свернуть Multiply и Time (model → collapse → replace_model — тот же
    // путь, что у отложенного действия в snarl_ui).
    let mut g = panel.model();
    let sub = shader_graph::collapse(&mut g, &[2, 3], "Подграф 1").expect("сворачивание");
    panel.replace_model(g);
    let m = panel.model();
    assert_eq!(m.subgraphs.len(), 1);
    assert!(m
        .nodes
        .iter()
        .any(|nd| matches!(nd.kind, SgNodeKind::Subgraph { sub: s, .. } if s == sub)));
    let (src, err) = panel.generated();
    assert!(err.is_none(), "{err:?}");
    assert_eq!(src, src0, "кодоген с записью = исходный WGSL");

    // Войти: правки внутри записи маршрутизируются в неё, основной
    // список не трогается.
    panel.enter_subgraph(sub);
    let nid = panel.next_node_id();
    panel.snarl.insert_node(
        egui::Pos2::new(600.0, 60.0),
        SgNode::new(nid, [600.0, 60.0], SgNodeKind::Time),
    );
    let m = panel.model();
    assert_eq!(
        m.nodes.len(),
        g0.nodes.len() - 2 + 1,
        "основной список: исходные минус свёрнутые плюс нода-подграф"
    );
    assert_eq!(
        m.subgraphs[0].nodes.len(),
        5,
        "2 ноды + SubIn + SubOut + новая"
    );

    // Выйти: основной список с нодой-подграфом, правка осталась в записи.
    panel.exit_subgraph();
    let m = panel.model();
    assert!(m
        .nodes
        .iter()
        .any(|nd| matches!(nd.kind, SgNodeKind::Subgraph { .. })));
    assert_eq!(
        m.subgraphs[0].nodes.len(),
        5,
        "правка внутри записи сохранилась"
    );

    // Расформировать: исходное множество нод, кодоген исходный.
    let mut g = panel.model();
    shader_graph::dissolve(&mut g, sub).expect("расформировать");
    panel.replace_model(g);
    let m = panel.model();
    assert!(m.subgraphs.is_empty());
    assert_eq!(m.nodes.len(), g0.nodes.len() + 1, "+ нода Time из записи");
    let (_, err) = panel.generated();
    assert!(err.is_none(), "{err:?}");
}

/// DnD текстуры из браузера на холст: живой груз DragAsset + релиз над
/// холстом в том же кадре — нода ConstantTexture в точке дропа.
/// Регрессия SG26: браузерный drop_payload гасил груз безусловным
/// clear_payload на входе, до проверки sg_canvas_surface — нода не
/// появлялась никогда. Живучесть груза стражует
/// drop_payload_payload_lifetime_over_sg_canvas в тестах браузера.
#[test]
fn retired_texture_drop_creates_typed_pair() {
    check_texture_drop(false, false);
}

#[test]
fn sample_texture_asset_alt_drop_creates_typed_reference() {
    check_texture_drop(true, false);
}

#[test]
fn retired_texture_drop_stbn_creates_typed_array_pair() {
    check_texture_drop(false, true);
}

#[test]
fn unified_mip_editor_alt_drop_stbn_creates_array_not_single_texture() {
    check_texture_drop(true, true);
}

fn check_texture_drop(alt: bool, array: bool) {
    let relative = if array {
        "textures/blue_noise_stbn.ktx2"
    } else {
        "textures/blue_noise_classic.png"
    };
    let key = format!("assets/{relative}");
    let modifiers = egui::Modifiers {
        alt,
        ..Default::default()
    };
    let mut session = crate::editor::test_session();
    session.shader_panel.ensure_blank();
    // Только холст: боковые колонки и превью не съедают площадь.
    session.shader_panel.details_open = false;
    session.shader_panel.blackboard_open = false;
    session.shader_panel.palette_open = false;
    session.shader_panel.minimap_on = false;
    session.shader_panel.mat_preview_on = false;
    session.shader_panel.wgsl_open = false;
    let mut world = crate::world::World::new();
    let ctx = egui::Context::default();
    let win_rect = std::cell::Cell::new(egui::Rect::EVERYTHING);
    let alive_after_body = std::cell::Cell::new(false);
    let mut run = |session: &mut crate::editor::EditorSession,
                   world: &mut crate::world::World,
                   events: Vec<egui::Event>,
                   arm_payload: bool| {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = Vec::with_capacity(events.len() + 1);
        raw.events.push(egui::Event::ModifiersChanged(modifiers));
        raw.events.extend(events);
        let mut changed = false;
        let mut save = false;
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                // Груз ставим в этом же кадре ДО тела окна: так его
                // видит snarl_ui (браузер в этом кадре над холстом его
                // не съел — ветка drop_payload с ранним return).
                if arm_payload {
                    egui::DragAndDrop::set_payload(
                        ui.ctx(),
                        crate::content_browser::DragAsset {
                            key: key.clone(),
                            label: "drop_guard".into(),
                            kind: crate::content_browser::AssetKind::Texture,
                            rel: relative.into(),
                        },
                    );
                }
                let out = crate::editor::floating_window_ui(
                    &SHADER_SPEC,
                    ui,
                    true,
                    false,
                    "Шейдер-граф",
                    None,
                    |ui| {
                        body_ui(
                            ui,
                            world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        )
                    },
                );
                alive_after_body.set(egui::DragAndDrop::has_payload_of_type::<
                    crate::content_browser::DragAsset,
                >(ui.ctx()));
                if let Some(rect) = out.shown {
                    win_rect.set(rect);
                }
            });
        });
        full.textures_delta.clear();
    };
    // Прогрев: sizing pass первого кадра, стабильная раскладка второго.
    run(&mut session, &mut world, vec![], false);
    run(&mut session, &mut world, vec![], false);
    // Релиз СНАРУЖИ холста: SG не должен гасить груз до общего финализатора.
    let outside = egui::pos2(4.0, 4.0);
    run(
        &mut session,
        &mut world,
        vec![
            egui::Event::PointerMoved(outside),
            egui::Event::PointerButton {
                pos: outside,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ],
        true,
    );
    assert!(
        alive_after_body.get(),
        "SG съел payload снаружи холста до финализатора"
    );
    // Кадр релиза: груз + курсор в центре окна + отпускание кнопки.
    let drop_pos = win_rect.get().center();
    run(
        &mut session,
        &mut world,
        vec![
            egui::Event::PointerMoved(drop_pos),
            egui::Event::PointerButton {
                pos: drop_pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers,
            },
        ],
        true,
    );
    let found = session
        .shader_panel
        .snarl
        .nodes_pos_ids()
        .any(|(_, _, n)| match &n.kind {
            SgNodeKind::TextureArrayAsset { path, .. } if array => path == &key,
            SgNodeKind::TextureAsset2D { path, .. } if !array => path == &key,
            _ => false,
        });
    assert!(found, "релиз текстуры над холстом с Alt={alt}");
    let model = session.shader_panel.model();
    assert!(!model
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ConstantTexture { .. })));
    let source = model.nodes.iter().find(|n| matches!(&n.kind,
        SgNodeKind::TextureAsset2D { path, .. } | SgNodeKind::TextureArrayAsset { path, .. } if path == &key
    )).unwrap();
    let sample = model.nodes.iter().find(|n| {
        matches!(
            n.kind,
            SgNodeKind::SampleTexture { .. } | SgNodeKind::SampleTextureArray { .. }
        )
    });
    if alt {
        assert!(sample.is_none(), "Alt-drop creates a resource handle only");
    } else {
        let sample = sample.expect("ordinary drop preserves the direct sampling convenience");
        assert_eq!(
            matches!(sample.kind, SgNodeKind::SampleTextureArray { .. }),
            array
        );
        let texture = sample
            .kind
            .inputs()
            .iter()
            .position(|p| p.name == "texture")
            .unwrap() as u32;
        assert!(model.edges.iter().any(|wire| wire.from_node == source.id
            && wire.from_port == 0
            && wire.to_node == sample.id
            && wire.to_port == texture));
    }
    if alt {
        assert!(
            !world.texture_registered(&key),
            "до подтверждённой очереди Alt-drop не загружает GPU-ресурс"
        );
    }
}

#[test]
fn sample_texture_asset_canvas_mip_combo_keeps_wire() {
    assert_texture_canvas_mip_combo(
        SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
        2,
    );
}

#[test]
fn triplanar_texture_asset_canvas_pin_visible_and_mip_combo_keeps_wire() {
    assert_texture_canvas_mip_combo(
        SgNodeKind::TriplanarTexture {
            path: String::new(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
        },
        5,
    );
}

#[test]
fn unified_mip_editor_normal_canvas_exposes_controls_without_previews() {
    let kind = SgNodeKind::NormalFromHeight {
        mip: Default::default(),
    };
    let texture = kind.texture_asset_input().expect("typed height input");
    assert_texture_canvas_mip_combo(kind, texture);
}

fn assert_texture_canvas_mip_combo(kind: SgNodeKind, initial_port: usize) {
    for zoom in [1.0, 2.0] {
        assert_texture_canvas_mip_combo_at_zoom(kind.clone(), initial_port, zoom);
    }
}

fn assert_texture_canvas_mip_combo_at_zoom(kind: SgNodeKind, initial_port: usize, zoom: f32) {
    use crate::texture_picker::tests::Harness;
    use graphon_render::shader_graph::SgMipMode;
    let mut snarl = egui_snarl::Snarl::new();
    let asset = snarl.insert_node(
        egui::Pos2::ZERO,
        SgNode::new(
            1,
            [0.; 2],
            SgNodeKind::TextureAsset2D {
                path: "textures/source.ktx2".into(),
                role: Default::default(),
            },
        ),
    );
    let triplanar = matches!(kind, SgNodeKind::TriplanarTexture { .. });
    let sample = snarl.insert_node(egui::Pos2::ZERO, SgNode::new(2, [0.; 2], kind));
    let output = egui_snarl::OutPinId {
        node: asset,
        output: 0,
    };
    let input = egui_snarl::InPinId {
        node: sample,
        input: initial_port,
    };
    assert!(port_match(
        &snarl,
        &snarl.out_pin(output),
        &snarl.in_pin(input)
    ));
    snarl.connect(output, input);
    let mut previews = Default::default();
    let mut events = Events::default();
    let mut viewer = GraphViewer {
        mip_stages: Default::default(),
        events: &mut events,
        kind: SgKind::Surface,
        textures: &[],
        params: &[],
        custom: Vec::new(),
        custom_material: Vec::new(),
        fns: &[],
        favorites: &[],
        transform: egui::emath::TSTransform::IDENTITY,
        snarl_id: egui::Id::new("canvas_mip_combo"),
        viewport_shift: egui::Vec2::ZERO,
        next_id: 3,
        selected: Vec::new(),
        read_only: false,
        pending_zoom: None,
        previews: &mut previews,
        previews_on: false,
        pending_pan: egui::Vec2::ZERO,
        pin_pos: HashMap::new(),
        node_rects: HashMap::new(),
    };
    assert!(
        viewer.has_body(&snarl[sample]),
        "mip controls do not depend on previews"
    );
    let h = Harness::new();
    h.0.set_zoom_factor(zoom);
    let mut draw = |ui: &mut egui::Ui| {
        let pin_i = snarl[sample].kind.texture_asset_input().unwrap();
        let pin = snarl.in_pin(egui_snarl::InPinId {
            node: sample,
            input: pin_i,
        });
        let _ = viewer.show_input(&pin, ui, &mut snarl);
        viewer.show_body(sample, &[], &[], ui, &mut snarl);
    };
    h.frame(vec![], &mut draw);
    let initial = h.frame(vec![], &mut draw);
    let label = if triplanar {
        "Текстура"
    } else {
        "texture"
    };
    assert!(Harness::text(&initial, label).is_some());
    let standard =
        Harness::text(&initial, SgMipMode::Standard.label()).expect("visible mip selector");
    let popup = h.click(standard, &mut draw);
    let gradient =
        Harness::text(&popup, SgMipMode::Gradient.label()).expect("visible gradient option");
    h.click(gradient, &mut draw);
    assert_eq!(snarl[sample].kind.mip_mode(), SgMipMode::Gradient);
    assert_eq!(
        snarl[sample].kind.texture_asset_input(),
        Some(initial_port + 2),
        "legacy serialized 2D port indices are stable for Gradient"
    );
    assert_eq!(
        snarl.wires().collect::<Vec<_>>(),
        vec![(
            output,
            egui_snarl::InPinId {
                node: sample,
                input: snarl[sample].kind.texture_asset_input().unwrap()
            }
        )],
    );
}

/// Страж тела текстурных нод на канвасе (оба варианта: док + плавающее
/// окно): контролы «Текстуры (путь)» и «Образца текстуры» идут
/// СТОЛБИКОМ, а не одной строкой (тело ноды в snarl — left_to_right;
/// регресс раздутой строки путь/мип/тип/пространство). Опорные подписи —
/// снизу сгиба тела: «Авто (Standard)» (мип-комбо ноды пути) выше
/// «Типа», «Тип» выше «Пространства»; у образца — «Мип» выше «Типа».
/// Заодно: шесть подписей выходов текстурника (rgb/a/rgba/r/g/b) есть
/// в кадре (рисует pin_label, см. pin_label_stays_inside_column).
#[test]
fn texture_node_body_controls_stack_vertically() {
    let mut g = shader_graph::ShaderGraph::new_surface("текстурники столбиком");
    g.nodes.push(SgNode::new(
        1,
        [40.0, 40.0],
        SgNodeKind::ConstantTexture {
            path: "assets/textures/drop_guard.png".into(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    g.nodes.push(SgNode::new(
        2,
        [420.0, 40.0],
        SgNodeKind::SampleTexture {
            mip: Default::default(),
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(g, "shader_graphs/test_tex_body_stack.gsg");
    // (плавающее окно?, тёплых кадров) → тексты последнего кадра:
    // (текст, позиция, правый край текста, правый край клипа).
    let render = |session: &mut crate::editor::EditorSession,
                  floating: bool,
                  warm: usize|
     -> Vec<(String, egui::Pos2, f32, f32, f32)> {
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut texts = Vec::new();
        for _ in 0..warm {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if floating {
                        crate::editor::floating_window_ui(
                            &SHADER_SPEC,
                            ui,
                            true,
                            false,
                            "Шейдер-граф",
                            None,
                            |ui| {
                                body_ui(
                                    ui,
                                    &mut world,
                                    &mut session.shader_panel,
                                    &mut session.browser,
                                    &Default::default(),
                                    &mut changed,
                                    &mut save,
                                )
                            },
                        );
                    } else {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        );
                    }
                });
            });
            full.textures_delta.clear();
            texts = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.job.text.clone(),
                        t.pos,
                        t.pos.x + t.galley.rect.right(),
                        c.clip_rect.right(),
                        t.galley.rect.right(),
                    )),
                    _ => None,
                })
                .collect();
        }
        texts
    };
    // Плавающему окну тоже нужен прогрев: в первом кадре свежего
    // egui::Context метрики шрифтов вырожденные (галереи элизятся в
    // точки) — позиции/ширины текстов не отражают реальную раскладку.
    for (floating, warm, variant) in [(true, 3, "плавающее"), (false, 4, "док")] {
        let texts = render(&mut session, floating, warm);
        let all_at = |needle: &str| -> Vec<(egui::Pos2, f32, f32, f32)> {
            texts
                .iter()
                .filter(|(t, ..)| t == needle)
                .map(|(_, p, r, c, g)| (*p, *r, *c, *g))
                .collect()
        };
        // Нода «Текстура (путь)» рисуется первой — её «Тип»/«Пространство»
        // первые в порядке форм; у образца — последние.
        let asset_pin = all_at("texture");
        assert!(
            asset_pin
                .iter()
                .any(|(_, right, clip, text)| *text > 1.0 && *right <= *clip + 0.5),
            "{variant}: новый порт texture отсутствует или обрезан"
        );
        let auto = all_at("Авто (Standard)");
        let ty = all_at("Тип");
        let sp = all_at("Пространство");
        let mip = all_at("Мип");
        assert!(
            auto.len() == 2 && ty.len() == 2 && sp.len() == 2 && mip.len() == 1,
            "{variant}: метки текстурников: auto={} ty={} sp={} mip={}",
            auto.len(),
            ty.len(),
            sp.len(),
            mip.len()
        );
        // Шаг рядов в теле ноды ~8 px (компактные комбо) — порог 4 px
        // отсекает регресс-строку (дельта y = 0) без флакинга.
        assert!(
            ty[0].0.y > auto[0].0.y + 4.0 && sp[0].0.y > ty[0].0.y + 4.0,
            "{variant}: «Текстура (путь)» столбиком: auto={:?} ty={:?} sp={:?}",
            auto[0].0,
            ty[0].0,
            sp[0].0
        );
        assert!(
            ty[1].0.y > mip[0].0.y + 4.0 && sp[1].0.y > ty[1].0.y + 4.0,
            "{variant}: «Образец текстуры» столбиком: mip={:?} ty={:?} sp={:?}",
            mip[0].0,
            ty[1].0,
            sp[1].0
        );
        // Подписи выходов не только есть, но и не обрезаются: правый край
        // текста обязан остаться внутри клипа ноды (регресс: max_rect
        // строки пина в snarl шире фрейма ноды, подпись рисовалась за
        // клипом — «rgba» вылетала на ~25 px; поймали бы здесь). Порог
        // осознанно НЕ «минус диаметр пина»: в зуме (плавающее окно
        // фитит канвас) галереи в физпикселях, отступ под пин — инвариант
        // компоновки, он закрыт юнит-тестом pin_label_stays_inside_column.
        for pin in ["rgb", "a", "rgba", "r", "g", "b"] {
            let hits = all_at(pin);
            assert!(
                !hits.is_empty(),
                "{variant}: подпись выхода «{pin}» в кадре"
            );
            for (_, right, clip_right, _) in &hits {
                assert!(
                    *right <= *clip_right + 0.5,
                    "{variant}: подпись «{pin}» правым краем за клипом: \
                         right={right} clip_right={clip_right}"
                );
            }
        }
    }
}

/// Страж подписи выходного пина (регресс обрезки за правым ребром ноды):
/// pin_label рисует текст ВНУТРИ колонки выходов с отступом под пин.
/// Обычный ui.label в right_to_left-строке упирался правым краем в ребро
/// и обрезался («ou» вместо «out») — правый край текста обязан остаться
/// левее края колонки минус диаметр пина.
#[test]
fn pin_label_stays_inside_column() {
    let ctx = egui::Context::default();
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(400.0, 300.0),
    ));
    let mut col_right = 0.0f32;
    let mut full = ctx.run_ui(raw, |ctx| {
        egui::CentralPanel::default().show(ctx, |ui| {
            // Колонка выходов ноды: right_to_left, как в egui-snarl.
            ui.allocate_ui_with_layout(
                egui::vec2(120.0, 0.0),
                egui::Layout::right_to_left(egui::Align::Center),
                |ui| {
                    col_right = ui.max_rect().right();
                    pin_label(ui, "rgba");
                },
            );
        });
    });
    full.textures_delta.clear();
    let ok = full.shapes.iter().any(|c| match &c.shape {
        egui::epaint::Shape::Text(t) => {
            t.galley.job.text == "rgba"
                && t.pos.x + t.galley.rect.right() <= col_right - crate::theme::SNARL_PIN_SIZE + 0.5
        }
        _ => false,
    });
    assert!(
        ok,
        "подпись «rgba» правым краем в пределах колонки (col_right={col_right})"
    );
}

/// GE: выделение как в Unity/Unreal (вендор-патч egui-snarl, метки «GE:» в
/// vendor/egui-snarl/src/ui.rs): обычный клик выделяет ноду эксклюзивно,
/// клик по пустому холсту снимает выделение, shift+клик добавляет, драг с
/// уже выделенной ноды сохраняет группу (групповой перенос всех выделенных).
#[test]
fn unity_style_click_selection_in_snarl() {
    use egui::{emath::TSTransform, Modifiers, PointerButton, Pos2};

    struct N;
    struct V;
    thread_local! {
        static TO_GLOBAL: std::cell::Cell<TSTransform> =
            const { std::cell::Cell::new(TSTransform::IDENTITY) };
    }
    impl SnarlViewer<N> for V {
        fn title(&mut self, _: &N) -> String {
            "n".into()
        }
        fn inputs(&mut self, _: &N) -> usize {
            0
        }
        fn show_input(
            &mut self,
            _: &egui_snarl::InPin,
            _: &mut egui::Ui,
            _: &mut egui_snarl::Snarl<N>,
        ) -> impl SnarlPin + 'static {
            PinInfo::default()
        }
        fn outputs(&mut self, _: &N) -> usize {
            0
        }
        fn show_output(
            &mut self,
            _: &egui_snarl::OutPin,
            _: &mut egui::Ui,
            _: &mut egui_snarl::Snarl<N>,
        ) -> impl SnarlPin + 'static {
            PinInfo::default()
        }
        fn current_transform(&mut self, to_global: &mut TSTransform, _: &mut egui_snarl::Snarl<N>) {
            TO_GLOBAL.with(|t| t.set(*to_global));
        }
    }
    let to_screen = |p: Pos2| TO_GLOBAL.with(|t| t.get().mul_pos(p));

    let ctx = egui::Context::default();
    let mut snarl = egui_snarl::Snarl::new();
    let a = snarl.insert_node(Pos2::new(0.0, 0.0), N);
    let b = snarl.insert_node(Pos2::new(300.0, 0.0), N);
    let style = SnarlStyle::default();
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(1200.0, 800.0));

    // Рект'ы read_response — в ЛОКАЛЬНЫХ (графовых) координатах слоя snarl
    // (хит-тест переводит курсор в слой), клики шлём в экранных: позиция =
    // to_screen(графовая). Стили — как в snarl_ui приложения: подписи не
    // выделяются и не перехватывают клик (иначе title-лейбл съедает press).
    let frame = |snarl: &mut egui_snarl::Snarl<N>,
                 events: Vec<egui::Event>|
     -> (egui::Id, Option<(egui::Rect, egui::Rect)>) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen);
        raw.events = events;
        let mut out = (egui::Id::new("?"), None);
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                ui.style_mut().interaction.selectable_labels = false;
                ui.style_mut().interaction.multi_widget_text_select = false;
                let id = ui.make_persistent_id("test_snarl_unity_sel");
                snarl.show(&mut V, &style, "test_snarl_unity_sel", ui);
                let fr = |n: egui_snarl::NodeId| {
                    ui.ctx()
                        .read_response(id.with(("snarl-node", n)).with("frame"))
                        .map(|r| r.rect)
                };
                out = (
                    id,
                    match (fr(a), fr(b)) {
                        (Some(ra), Some(rb)) => Some((ra, rb)),
                        _ => None,
                    },
                );
            });
        });
        full.textures_delta.clear();
        out
    };

    // Раскладка: первый кадр — initial transform со discard (egui выкидывает
    // проход), второй — ректы; третий пустой — оседание реестра виджетов
    // после discard (без него первый же клик не резолвится).
    frame(&mut snarl, vec![]);
    let (id, rects) = frame(&mut snarl, vec![]);
    frame(&mut snarl, vec![]);
    let (ra, rb) = rects.expect("ноды отрисованы");

    let press = |pos: Pos2, pressed: bool| egui::Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::default(),
    };
    // press и release — РАЗНЫЕ кадры: egui резолвит клик по реестру
    // виджетов предыдущего кадра; однокадровый tap не клик. Модификаторы
    // живут в Event::ModifiersChanged (поле modifiers у PointerButton egui
    // в глобальное состояние НЕ применяет): жест открываем им, release-кадр
    // наследует, следующий жест перезаписывает.
    let click = |snarl: &mut egui_snarl::Snarl<N>, graph_pos: Pos2, shift: bool| {
        let pos = to_screen(graph_pos);
        let mods = if shift {
            Modifiers {
                shift: true,
                ..Default::default()
            }
        } else {
            Modifiers::default()
        };
        frame(
            snarl,
            vec![egui::Event::ModifiersChanged(mods), press(pos, true)],
        );
        frame(snarl, vec![press(pos, false)]);
    };
    let sel = || egui_snarl::ui::get_selected_nodes(id, &ctx);

    // Обычный клик по ноде A — эксклюзивное выделение.
    click(&mut snarl, ra.center(), false);
    assert_eq!(sel(), vec![a], "plain click выделяет ноду");

    // Shift+клик по B — добавление.
    click(&mut snarl, rb.center(), true);
    assert_eq!(sel(), vec![a, b], "shift+клик добавляет");

    // Обычный клик по ноде из группы — схлопывание до неё одной.
    click(&mut snarl, ra.center(), false);
    assert_eq!(sel(), vec![a], "plain click схлопывает группу");

    // Драг с уже выделенной ноды сохраняет группу (групповой перенос).
    click(&mut snarl, rb.center(), true);
    assert_eq!(sel(), vec![a, b]);
    let pos_of = |snarl: &egui_snarl::Snarl<N>, n: egui_snarl::NodeId| {
        snarl
            .nodes_pos_ids()
            .find(|(id, _, _)| *id == n)
            .map(|(_, p, _)| p)
            .unwrap()
    };
    let (pa0, pb0) = (pos_of(&snarl, a), pos_of(&snarl, b));
    let start = to_screen(ra.center());
    frame(
        &mut snarl,
        vec![
            egui::Event::ModifiersChanged(Modifiers::default()),
            press(start, true),
        ],
    );
    frame(
        &mut snarl,
        vec![egui::Event::PointerMoved(start + egui::vec2(40.0, 0.0))],
    );
    frame(
        &mut snarl,
        vec![egui::Event::PointerMoved(start + egui::vec2(80.0, 0.0))],
    );
    frame(
        &mut snarl,
        vec![press(start + egui::vec2(80.0, 0.0), false)],
    );
    assert_eq!(sel(), vec![a, b], "драг сохраняет выделение (группа)");
    let (da, db) = (pos_of(&snarl, a) - pa0, pos_of(&snarl, b) - pb0);
    assert!(da.x > 1.0, "нода A двигается: {da:?}");
    assert!(
        (da - db).length() < 0.5,
        "группа едет вместе: {da:?} vs {db:?}"
    );

    // Обычный клик по пустому холсту — снятие выделения.
    let bg = screen.min + egui::vec2(8.0, 8.0);
    let (sa, sb) = (to_screen(ra.center()), to_screen(rb.center()));
    assert!(
        (bg - sa).length() > 40.0 && (bg - sb).length() > 40.0,
        "угол свободен"
    );
    frame(
        &mut snarl,
        vec![
            egui::Event::ModifiersChanged(Modifiers::default()),
            press(bg, true),
        ],
    );
    frame(&mut snarl, vec![press(bg, false)]);
    assert!(sel().is_empty(), "клик по фону снимает выделение");
}

/// Страж .gmat-режима панели графа (egui-layout-guard): ряд «Рендер-путь» с
/// комбо и чекбокс «Hashed-альфа» рисуются в окне материала (SG22i) при
/// включённом срезе альфы — раньше там жили только «Тип поверхности» и
/// «Срез альфы», хотя forward-пасс поддерживает SG-материалы, а hashed-срез
/// (params6.y) честает и графовые варианты mesh.wgsl/sg_shadow. Оба варианта:
/// док + плавающее окно. Фикстура — прямая инъекция в мир (без диска,
/// паттерн sg22i_material_core_renders).
#[cfg(test)]
mod mat_hashed_guard {
    #[test]
    fn material_window_render_path_visible_both_variants() {
        let rel = "shader_graphs/mathashed.gmat";
        let mut session = crate::editor::test_session();
        session.shader_editing = Some(rel.into());
        session.shader_editor_open = true;
        let mut world = crate::world::World::new();
        let uid: u64 = 0xF3A9_0000_0000_0001;
        world.material_paths.insert(uid, rel.into());
        let mut mat = crate::graphon_material::GraphonMaterial::new("H");
        mat.alpha_cutoff = 0.5;
        world.materials.insert(uid, mat);

        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        // show() — плавающий вариант, docked_ui() — док; контент красится
        // со второго кадра (устаканивание, как у sg22i).
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   docked: bool,
                   screen: egui::Vec2|
         -> Vec<String> {
            session.shader_editor_open = true;
            session.shader_editor_docked = docked;
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, screen));
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(1.0);
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::super::docked_ui(ui, world, session, &previews);
                        } else {
                            super::super::show(ui, world, session, &previews);
                        }
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            texts
        };
        // Док-панель.
        let texts = run(&mut world, &mut session, true, egui::vec2(1600.0, 1400.0));
        for needle in ["Срез альфы", "Рендер-путь", "Hashed-альфа", "Mesh blend"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал в окне материала: {texts:?}"
            );
        }
        // Плавающее окно.
        let texts = run(&mut world, &mut session, false, egui::vec2(1600.0, 3000.0));
        for needle in ["Hashed-альфа", "Mesh blend"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропал в окне материала: {texts:?}"
            );
        }
    }

    /// Keywords в окне материала (аналог [Toggle] у Unity): секция списка
    /// под параметрами графа, чип заданного keyword'а и тег «keyword» у
    /// строки стат-bool (редактор значения заблокирован). Обе вариации
    /// окна (док + плавающее).
    #[test]
    fn material_window_keywords_visible_both_variants() {
        let rel = "shader_graphs/kw.gmat";
        let gsg_rel = "shader_graphs/kw.gsg";
        let mut session = crate::editor::test_session();
        session.shader_editing = Some(rel.into());
        session.shader_editor_open = true;
        let mut world = crate::world::World::new();
        let uid: u64 = 0xF3A9_0000_0000_0011;
        world.material_paths.insert(uid, rel.into());
        let g_uid: u64 = 0xF3A9_0000_0000_0012;
        let mut g = graphon_render::ShaderGraph::new_surface("kw");
        g.params.push(graphon_render::shader_graph::SgParam {
            name: "use_detail".into(),
            default: graphon_render::shader_graph::SgParamValue::Bool(false),
            is_static: true,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,
            count: None,
            array_defaults: Vec::new(),
        });
        world.shader_graphs.insert(g_uid, g);
        world.shader_graph_paths.insert(g_uid, gsg_rel.to_string());
        let mut mat = crate::graphon_material::GraphonMaterial::new("KW");
        mat.shader = Some(crate::scene::GesRef {
            uid: g_uid,
            path: gsg_rel.into(),
        });
        mat.keywords.insert("use_detail".to_string());
        world.materials.insert(uid, mat);

        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession,
                   docked: bool|
         -> Vec<String> {
            session.shader_editor_open = true;
            session.shader_editor_docked = docked;
            let mut texts = Vec::new();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1400.0),
                ));
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(1.0);
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::super::docked_ui(ui, world, session, &previews);
                        } else {
                            super::super::show(ui, world, session, &previews);
                        }
                    });
                });
                full.textures_delta.clear();
                texts = full
                    .shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect();
            }
            texts
        };
        // Док-панель: секция, чип и тег keyword-строки.
        let texts = run(&mut world, &mut session, true);
        for needle in ["Keywords", "«use_detail»", "keyword"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал в окне материала: {texts:?}"
            );
        }
        // Плавающее окно: секция списка присутствует.
        let texts = run(&mut world, &mut session, false);
        assert!(
            texts.iter().any(|t| t.contains("Keywords")),
            "плавающее окно: «Keywords» пропал в окне материала: {texts:?}"
        );
    }
}

/// Стражи палитры «Ноды» (отдельный модуль: у mat_hashed_guard свои импорты).
#[cfg(test)]
mod palette_guard {
    use super::*;

    /// Страж секций палитры «Ноды»: «★ Избранное» сверху (спавнимые виды
    /// из favorite_nodes, сталые отфильтрованы), поиск и категории в кадре;
    /// окно не растёт (док и плавающее окно).
    #[test]
    fn palette_favorites_and_rows_visible_both_variants() {
        use graphon_render::shader_graph::SgNodeKind;
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.palette_open = true;
        // Спавнимый вид + сталый (функции нет): секция покажет только первый.
        session
            .browser
            .settings
            .favorite_nodes
            .push(SgNodeKind::Multiply);
        session
            .browser
            .settings
            .favorite_nodes
            .push(SgNodeKind::FunctionCall {
                name: "нет".into(),
                uid: 0,
                path: "gone.gsf".into(),
                args: Vec::new(),
                rets: Vec::new(),
            });
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();
        let mut run = |floating: bool| -> (Vec<String>, Option<f32>) {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut changed = false;
            let mut save = false;
            let mut width = None;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if floating {
                        let out = crate::editor::floating_window_ui(
                            &SHADER_SPEC,
                            ui,
                            true,
                            false,
                            "Шейдер-граф",
                            None,
                            |ui| {
                                body_ui(
                                    ui,
                                    &mut world,
                                    &mut session.shader_panel,
                                    &mut session.browser,
                                    &Default::default(),
                                    &mut changed,
                                    &mut save,
                                )
                            },
                        );
                        width = out.shown.map(|r| r.width().round());
                    } else {
                        body_ui(
                            ui,
                            &mut world,
                            &mut session.shader_panel,
                            &mut session.browser,
                            &Default::default(),
                            &mut changed,
                            &mut save,
                        );
                    }
                });
            });
            full.textures_delta.clear();
            let texts = full
                .shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            (texts, width)
        };
        for (variant, floating) in [("док", false), ("окно", true)] {
            let (texts, _) = run(floating);
            // Колонка скроллится: категории ниже валика в shapes не обязаны
            // быть — опорные подписи из видимой верхней части (избранное +
            // поиск + первые категории).
            for needle in ["поиск…", "★ Избранное", "Умножить", "Компоновка"]
            {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "{variant}: «{needle}» пропал из палитры: {texts:?}"
                );
            }
            assert!(
                !texts.iter().any(|t| t.contains("ƒ нет")),
                "{variant}: сталая функция в избранном не показывается"
            );
        }
        // Плавающее окно: несколько кадров — ширина не растёт.
        let mut widths = Vec::new();
        for _ in 0..4 {
            let (_, w) = run(true);
            if let Some(w) = w {
                widths.push(w);
            }
        }
        let (first, last) = (widths[0], widths[widths.len() - 1]);
        assert!(last <= first + 1.0, "окно растёт по кадрам: {widths:?}");
    }

    #[test]
    fn retired_texture_palette_and_canvas_menu_visibility_guard() {
        texture_palette_and_canvas_menu_visibility_guard(SgKind::Surface);
    }

    #[test]
    fn glass_texture_palette_and_canvas_menu_visibility_guard() {
        texture_palette_and_canvas_menu_visibility_guard(SgKind::Glass);
    }

    fn texture_palette_and_canvas_menu_visibility_guard(host: SgKind) {
        use egui::{pos2, Event, Modifiers, PointerButton};
        use graphon_render::shader_graph::SgTextureObj;
        let legacy = SgNodeKind::ConstantTexture {
            path: String::new(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        };
        let typed = SgNodeKind::TextureAsset2D {
            path: String::new(),
            role: SgTextureObj::MaterialColor,
        };
        let visible_row = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    clipped
                        .clip_rect
                        .expand(0.5)
                        .contains_rect(rect)
                        .then_some(rect.center())
                }
                _ => None,
            })
        };
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };
        for docked in [true, false] {
            for zoom in [1.0, 2.0] {
                let mut session = crate::editor::test_session();
                session.shader_editor_open = true;
                session.shader_editor_docked = docked;
                session.shader_editing = Some(String::new());
                let mut graph = ShaderGraph::new_surface("Texture nodes");
                if host == SgKind::Glass {
                    graph.kind = host;
                    graph.nodes[0].kind = SgNodeKind::GlassOutput;
                }
                session.shader_panel.load_from(graph.clone(), "");
                session.shader_panel.details_open = false;
                session.shader_panel.blackboard_open = false;
                session.shader_panel.minimap_on = false;
                session.shader_panel.mat_preview_on = false;
                session.shader_panel.previews_on = false;
                session.shader_panel.palette_open = true;
                session.browser.settings.favorite_nodes = vec![legacy.clone(), typed.clone()];
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|style| style.animation_time = 0.0);
                ctx.set_zoom_factor(zoom);
                let mut world = World::new();
                let previews = crate::content_browser::PreviewStore::default();
                let mut frame = |session: &mut EditorSession, events| {
                    shader_graph_test_frame(&ctx, &mut world, session, &previews, events)
                };
                for _ in 0..3 {
                    frame(&mut session, vec![]);
                }
                let shapes = frame(&mut session, vec![]);
                assert!(
                    visible_row(&shapes, typed.title().as_ref()).is_some(),
                    "typed favorite docked={docked} zoom={zoom}"
                );
                assert!(
                    visible_row(&shapes, legacy.title().as_ref()).is_some()
                        == (host == SgKind::Glass),
                    "legacy favorite host={host:?} docked={docked} zoom={zoom}"
                );
                // A substring keeps the search TextEdit shape distinct from the
                // node button label; the hit probe must never click the TextEdit.
                session.shader_panel.palette_search = "2D (ассет)".into();
                for _ in 0..3 {
                    frame(&mut session, vec![]);
                }
                let shapes = frame(&mut session, vec![]);
                let row = visible_row(&shapes, typed.title().as_ref())
                    .expect("typed search result visible");
                let shapes = frame(&mut session, vec![Event::PointerMoved(row)]);
                let row = visible_row(&shapes, typed.title().as_ref())
                    .expect("typed search result stable after hover");
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(row),
                        button(row, PointerButton::Primary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(row, PointerButton::Primary, false)],
                );
                assert!(
                    session.shader_panel.snarl.nodes().any(|n| n.kind == typed),
                    "palette/context click: docked={docked} zoom={zoom} row={row:?}"
                );
                // Fresh canvas: prove the right-click menu's favorite/search path
                // does not expose a stale favorite and creates the replacement.
                session.shader_panel.load_from(graph, "");
                session.shader_panel.palette_open = false;
                for _ in 0..3 {
                    frame(&mut session, vec![]);
                }
                let rect = session.shader_panel.canvas_view.unwrap().1;
                let bg = pos2(
                    rect.min.x + 0.20 * rect.width(),
                    rect.min.y + 0.16 * rect.height(),
                );
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(bg),
                        button(bg, PointerButton::Secondary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(bg, PointerButton::Secondary, false)],
                );
                let shapes = frame(&mut session, vec![]);
                assert!(
                    visible_row(&shapes, typed.title().as_ref()).is_some(),
                    "typed context favorite"
                );
                assert!(
                    visible_row(&shapes, legacy.title().as_ref()).is_some()
                        == (host == SgKind::Glass),
                    "legacy context favorite host={host:?}"
                );
                frame(&mut session, vec![Event::Text("2D (ассет)".into())]);
                let shapes = frame(&mut session, vec![]);
                let row = visible_row(&shapes, typed.title().as_ref())
                    .expect("typed context search result visible");
                let shapes = frame(&mut session, vec![Event::PointerMoved(row)]);
                let row = visible_row(&shapes, typed.title().as_ref())
                    .expect("typed context result stable after hover");
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(row),
                        button(row, PointerButton::Primary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(row, PointerButton::Primary, false)],
                );
                assert!(
                    session.shader_panel.snarl.nodes().any(|n| n.kind == typed),
                    "palette/context click: docked={docked} zoom={zoom} row={row:?}"
                );
            }
        }
    }

    #[test]
    fn one_minus_is_findable_in_palette_and_canvas_menu() {
        use egui::{pos2, Event, Modifiers, PointerButton};
        use shader_graph::SgKind;

        const TITLE: &str = "Инвертировать (1 − x)";
        let visible_row = |shapes: &[egui::epaint::ClippedShape], label: &str| {
            shapes.iter().find_map(|clipped| match &clipped.shape {
                egui::epaint::Shape::Text(t) if t.galley.job.text == label => {
                    let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                    clipped
                        .clip_rect
                        .expand(0.5)
                        .contains_rect(rect)
                        .then_some(rect.center())
                }
                _ => None,
            })
        };
        let button = |pos, button, pressed| Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: Modifiers::NONE,
        };

        for docked in [true, false] {
            for (kind, query) in [
                (SgKind::Surface, "инвертировать"),
                (SgKind::Glass, "1-x"),
                (SgKind::Function, "One Minus"),
            ] {
                let mut session = crate::editor::test_session();
                session.shader_editor_open = true;
                session.shader_editor_docked = docked;
                session.shader_editing = Some(String::new());
                let graph = match kind {
                    SgKind::Glass => {
                        let mut graph = ShaderGraph::new_surface("Стекло");
                        graph.kind = kind;
                        graph.nodes[0].kind = SgNodeKind::GlassOutput;
                        graph
                    }
                    SgKind::Function => ShaderGraph::new_function("Функция"),
                    _ => ShaderGraph::new_surface("Граф"),
                };
                session.shader_panel.load_from(graph.clone(), "");
                session.shader_panel.details_open = false;
                session.shader_panel.blackboard_open = false;
                session.shader_panel.minimap_on = false;
                session.shader_panel.mat_preview_on = false;
                session.shader_panel.previews_on = false;
                session.shader_panel.palette_open = true;
                session.shader_panel.palette_search = query.to_string();
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|style| style.animation_time = 0.0);
                let mut world = World::new();
                let previews = crate::content_browser::PreviewStore::default();
                let mut frame = |session: &mut EditorSession, events| {
                    shader_graph_test_frame(&ctx, &mut world, session, &previews, events)
                };
                for _ in 0..3 {
                    frame(&mut session, vec![]);
                }
                let shapes = frame(&mut session, vec![]);
                assert!(
                    visible_row(&shapes, "Инверсия цвета").is_none(),
                    "поиск {query:?} не должен подменять OneMinus инверсией цвета"
                );
                let row = visible_row(&shapes, TITLE)
                    .unwrap_or_else(|| panic!("палитра: {query:?}, {kind:?}, docked={docked}"));
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(row),
                        button(row, PointerButton::Primary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(row, PointerButton::Primary, false)],
                );
                assert_eq!(
                    session
                        .shader_panel
                        .snarl
                        .nodes()
                        .filter(|n| n.kind == SgNodeKind::OneMinus)
                        .count(),
                    1
                );

                // Новый холст: одноимённая нода из палитры не может быть
                // принята за результат поиска в ПКМ-меню.
                session.shader_panel.load_from(graph, "");
                session.shader_panel.palette_open = false;
                for _ in 0..2 {
                    frame(&mut session, vec![]);
                }
                let rect = session.shader_panel.canvas_view.unwrap().1;
                let bg = pos2(
                    rect.min.x + 0.20 * rect.width(),
                    rect.min.y + 0.16 * rect.height(),
                );
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(bg),
                        button(bg, PointerButton::Secondary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(bg, PointerButton::Secondary, false)],
                );
                frame(&mut session, vec![]);
                frame(&mut session, vec![Event::Text(query.to_string())]);
                let shapes = frame(&mut session, vec![]);
                let row = visible_row(&shapes, TITLE)
                    .unwrap_or_else(|| panic!("ПКМ: {query:?}, {kind:?}, docked={docked}"));
                frame(
                    &mut session,
                    vec![
                        Event::PointerMoved(row),
                        button(row, PointerButton::Primary, true),
                    ],
                );
                frame(
                    &mut session,
                    vec![button(row, PointerButton::Primary, false)],
                );
                assert_eq!(
                    session
                        .shader_panel
                        .snarl
                        .nodes()
                        .filter(|n| n.kind == SgNodeKind::OneMinus)
                        .count(),
                    1,
                    "создание из ПКМ: {query:?}, {kind:?}, docked={docked}"
                );
            }
        }
    }

    /// Страж интерактивности меню добавления ноды: ПКМ по фону открывает
    /// меню, поиск в фокусе сразу (клик в поле закрыл бы попап — дефолт
    /// egui CloseOnClick), ввод фильтрует, клик по совпадению спавнит ноду
    /// и закрывает меню, переоткрытие сбрасывает поиск прошлого открытия.
    #[test]
    fn spawn_menu_search_focus_filter_and_reset() {
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.details_open = false;
        session.shader_panel.blackboard_open = false;
        session.shader_panel.palette_open = false;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();

        let frame = |session: &mut crate::editor::EditorSession,
                     world: &mut crate::world::World,
                     events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.events = events;
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect()
        };

        // Прогрев: egui выкидывает первый проход, реестр виджетов —
        // со второго (клик резолвится по виджетам прошлого кадра).
        frame(&mut session, &mut world, vec![]);
        frame(&mut session, &mut world, vec![]);

        let rmb = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        // ПКМ по фону холста — дальше от ноды выхода у начала координат.
        let bg = egui::pos2(1200.0, 700.0);
        frame(
            &mut session,
            &mut world,
            vec![
                egui::Event::ModifiersChanged(egui::Modifiers::default()),
                rmb(bg, true),
            ],
        );
        frame(&mut session, &mut world, vec![rmb(bg, false)]);
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            texts.iter().any(|(t, _)| t.contains("поиск…")),
            "ПКМ открыла меню с поиском: {texts:?}"
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("Математика")),
            "категории в меню: {texts:?}"
        );

        // Печать сразу после открытия: фокус в поиске без клика.
        frame(
            &mut session,
            &mut world,
            vec![egui::Event::Text("умно".into())],
        );
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            texts.iter().any(|(t, _)| t.contains("Умножить")),
            "фильтр нашёл «Умножить»: {texts:?}"
        );
        assert!(
            !texts.iter().any(|(t, _)| t.contains("Нормаль")),
            "чужие виды отфильтрованы: {texts:?}"
        );
        assert!(
            !texts.iter().any(|(t, _)| t.contains("Оформление")),
            "категории без совпадений в поиске скрыты: {texts:?}"
        );

        // Спавн кликом по совпадению (press/release — разные кадры).
        let nodes_before = session.shader_panel.snarl.node_ids().count();
        let Some((_, row)) = texts.iter().find(|(t, _)| t.contains("Умножить")) else {
            panic!("строка «Умножить» в кадре");
        };
        let c = row.center();
        let lmb = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        frame(&mut session, &mut world, vec![lmb(c, true)]);
        frame(&mut session, &mut world, vec![lmb(c, false)]);
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            !texts.iter().any(|(t, _)| t.contains("поиск…")),
            "меню закрылось после спавна: {texts:?}"
        );
        assert_eq!(
            session.shader_panel.snarl.node_ids().count(),
            nodes_before + 1,
            "нода заспавнилась из поиска"
        );

        // Переоткрытие: поиск прошлого открытия сброшен — режим категорий
        // (в shapes видны только заголовки категорий, ноды — в подменю).
        frame(
            &mut session,
            &mut world,
            vec![
                egui::Event::ModifiersChanged(egui::Modifiers::default()),
                rmb(bg, true),
            ],
        );
        frame(&mut session, &mut world, vec![rmb(bg, false)]);
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            texts.iter().any(|(t, _)| t.contains("поиск…")),
            "поиск пуст после переоткрытия: {texts:?}"
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("Оформление")),
            "фильтр сброшен — все категории: {texts:?}"
        );
    }

    /// Страж GE-патча vendor/egui-snarl и экранных node_rects: открытое меню
    /// добавления НЕ пропадает, когда курсор оказывается над нодой (попап
    /// рисуется поверх холста; апстрим гейтил рендер за has_graph_menu(pos)
    /// каждый кадр — меню «мигало» и закрывалось кликом в ноду). Заодно:
    /// пропуск кадра не срабатывает как «свежее открытие» — поиск живёт.
    /// И обратная сторона: ПКМ по пустому холсту открывает меню даже там,
    /// где экранная точка численно попадает в ГРАФОВЫЙ rect ноды (rect'ы
    /// final_node_rect — графовые, без перевода в экранные гейт срабатывал
    /// в зависимости от pan/zoom — меню «иногда» не открывалось/пропадало).
    #[test]
    fn spawn_menu_stays_open_when_pointer_over_node() {
        let mut session = crate::editor::test_session();
        session.shader_panel.ensure_blank();
        session.shader_panel.details_open = false;
        session.shader_panel.blackboard_open = false;
        session.shader_panel.palette_open = false;
        let mut world = crate::world::World::new();
        let ctx = egui::Context::default();

        let frame = |session: &mut crate::editor::EditorSession,
                     world: &mut crate::world::World,
                     events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            raw.events = events;
            let mut changed = false;
            let mut save = false;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    body_ui(
                        ui,
                        world,
                        &mut session.shader_panel,
                        &mut session.browser,
                        &Default::default(),
                        &mut changed,
                        &mut save,
                    );
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    )),
                    _ => None,
                })
                .collect()
        };

        // Прогрев: реестр виджетов — со второго кадра.
        frame(&mut session, &mut world, vec![]);
        frame(&mut session, &mut world, vec![]);

        let rmb = |pos: egui::Pos2, pressed: bool| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Secondary,
            pressed,
            modifiers: egui::Modifiers::default(),
        };
        // ПКМ по фону — меню открыто; печать фильтрует список.
        let bg = egui::pos2(1200.0, 700.0);
        frame(
            &mut session,
            &mut world,
            vec![
                egui::Event::ModifiersChanged(egui::Modifiers::default()),
                rmb(bg, true),
            ],
        );
        frame(&mut session, &mut world, vec![rmb(bg, false)]);
        frame(
            &mut session,
            &mut world,
            vec![egui::Event::Text("умно".into())],
        );
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            texts.iter().any(|(t, _)| t.contains("Умножить")),
            "поиск отфильтровал «Умножить»: {texts:?}"
        );

        // Курсор — на ноду выхода (её заголовок виден в кадре): меню обязано
        // остаться (патч), поиск — не сброситься (нет пропущенных кадров).
        let Some((_, node_title)) = texts.iter().find(|(t, _)| t.contains("Поверхность"))
        else {
            panic!("нода выхода в кадре: {texts:?}");
        };
        let over_node = node_title.center();
        let texts = frame(
            &mut session,
            &mut world,
            vec![egui::Event::PointerMoved(over_node)],
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("Добавить ноду")),
            "меню не пропало с курсором над нодой: {texts:?}"
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("Умножить")),
            "поиск не сброшен при курсоре над нодой: {texts:?}"
        );

        // Курсор обратно на фон — меню по-прежнему открыто с тем же поиском.
        let texts = frame(
            &mut session,
            &mut world,
            vec![egui::Event::PointerMoved(bg)],
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("Умножить")),
            "меню живо после возврата курсора на фон: {texts:?}"
        );

        // Escape закрывает меню (попап рендерится каждый кадр — закрытие
        // по клавише работает).
        frame(
            &mut session,
            &mut world,
            vec![egui::Event::Key {
                key: egui::Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::default(),
            }],
        );
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            !texts.iter().any(|(t, _)| t.contains("Добавить ноду")),
            "Escape закрыл меню: {texts:?}"
        );

        // ПКМ по пустому холсту в точке (441,220): экранный rect ноды —
        // ~[[798 459]-[1126 705]] (transform scaling=2, translation=(80,141)),
        // так что точка — фон. Но численно она внутри ГРАФОВОГО rect'а ноды
        // [[359 159]-[523 282]]: без перевода rect'ов в экранные гейт
        // has_graph_menu считал бы, что курсор «над нодой», и меню не
        // открылось.
        let trap = egui::pos2(441.0, 220.0);
        frame(
            &mut session,
            &mut world,
            vec![
                egui::Event::ModifiersChanged(egui::Modifiers::default()),
                rmb(trap, true),
            ],
        );
        frame(&mut session, &mut world, vec![rmb(trap, false)]);
        let texts = frame(&mut session, &mut world, vec![]);
        assert!(
            texts.iter().any(|(t, _)| t.contains("Добавить ноду")),
            "ПКМ по пустому холсту внутри графового rect'а ноды открыла меню: {texts:?}"
        );
        assert!(
            texts.iter().any(|(t, _)| t.contains("поиск…")),
            "свежее открытие — поиск пуст: {texts:?}"
        );
    }
}

fn old_native_sampling_function(array: bool) -> ShaderGraph {
    let mut graph = ShaderGraph::new_function("Native sample");
    let ty = if array {
        "texture_2d_array<f32>"
    } else {
        "texture_2d<f32>"
    };
    graph.nodes = vec![
        SgNode::new(
            1,
            [0.0, 0.0],
            SgNodeKind::FunctionInput {
                name: "tex".into(),
                ty: ty.into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            2,
            [0.0, 100.0],
            SgNodeKind::FunctionInput {
                name: "smp".into(),
                ty: "sampler".into(),
                default: String::new(),
            },
        ),
        SgNode::new(
            3,
            [300.0, 0.0],
            SgNodeKind::FreeCall {
                name: "textureSampleLevel".into(),
                args: if array { 5 } else { 4 },
            },
        ),
        SgNode::new(
            4,
            [600.0, 0.0],
            SgNodeKind::FunctionOutput {
                outputs: vec![shader_graph::SgFnPin {
                    name: "rgba".into(),
                    ty: "vec4f".into(),
                    default: String::new(),
                }],
            },
        ),
    ];
    graph.nodes[2]
        .defaults
        .insert("a2".into(), "vec2f(0.25)".into());
    graph.nodes[2]
        .defaults
        .insert("a3".into(), if array { "0".into() } else { "1.0".into() });
    if array {
        graph.nodes[2].defaults.insert("a4".into(), "1.0".into());
    }
    graph.edges = [(1, 3, 0), (2, 3, 1), (3, 4, 0)]
        .into_iter()
        .map(|(from_node, to_node, to_port)| shader_graph::SgEdge {
            from_node,
            from_port: 0,
            to_node,
            to_port,
        })
        .collect();
    graph
}

#[test]
fn retired_texture_native_free_and_function_open_migrate_only_direct_resources() {
    use crate::texture_picker::tests::Harness;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(format!("{}.meta", self.0.display()));
        }
    }
    let free = include_str!(
        "../../../graphon_render/src/shader_graph/tests/fixtures/p1/example_scanlines_post.gsg"
    )
    .to_string();
    let function = old_native_sampling_function(false).to_gsg_string().unwrap();
    for (ext, original, expected) in [("gsg", free, 3), ("gsf", function, 1)] {
        let file = Scratch(
            std::env::temp_dir().join(format!("ge_native_retired_{}.{ext}", std::process::id())),
        );
        std::fs::write(&file.0, &original).unwrap();
        let mut world = World::new();
        let mut session = crate::editor::test_session();
        session.shader_editing = Some(file.0.to_string_lossy().replace('\\', "/"));
        session.shader_editor_open = true;
        let h = Harness::new();
        let previews = Default::default();
        let frame = |session: &mut EditorSession, world: &mut World| {
            h.frame(vec![], |ui| {
                super::ui::show_core(ui, world, session, &previews, true);
            })
        };
        frame(&mut session, &mut world);
        let model = session.shader_panel.model();
        assert_eq!(
            session.shader_panel.texture_migration_notice, expected,
            "{ext}"
        );
        assert_eq!(
            model
                .nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::SampleImage { .. }))
                .count(),
            expected
        );
        assert_eq!(std::fs::read_to_string(&file.0).unwrap(), original);
        session.undo(&mut world);
        frame(&mut session, &mut world);
        assert_eq!(
            session
                .shader_panel
                .model()
                .nodes
                .iter()
                .filter(|n| matches!(n.kind, SgNodeKind::SampleImage { .. }))
                .count(),
            0
        );
        assert_eq!(std::fs::read_to_string(&file.0).unwrap(), original);
        assert!(!std::path::Path::new(&format!("{}.meta", file.0.display())).exists());
    }
    // Raw arrays are deliberately *not* candidates; their index semantics
    // must not change to a checked Index merely by opening an external file.
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(old_native_sampling_function(true), "scratch_raw_array.gsf");
    assert!(!session.shader_panel.can_migrate_texture_draft());
    assert_eq!(
        super::ui::migrate_texture_draft(&mut session, &World::new()),
        0
    );
    assert!(!session.shader_panel.dirty && session.toasts.is_empty());
}

#[test]
fn retired_texture_migration_from_subgraph_keeps_current_view() {
    let mut graph = ShaderGraph::new_surface("Root legacy");
    graph.nodes.push(SgNode::new(
        42,
        [20.0, 20.0],
        SgNodeKind::SampleNormal {
            mip: Default::default(),
        },
    ));
    graph.subgraphs.push(shader_graph::SgSubgraph {
        id: 77,
        name: "Nested".into(),
        nodes: vec![SgNode::new(78, [0.0, 0.0], SgNodeKind::Uv)],
        edges: vec![],
    });
    let mut session = crate::editor::test_session();
    session
        .shader_panel
        .load_from(graph, "scratch_root_legacy.gsg");
    session.shader_panel.enter_subgraph(77);
    assert!(
        session.shader_panel.can_migrate_texture_draft(),
        "root legacy candidates remain accessible from nested views"
    );
    let world = World::new();
    assert_eq!(super::ui::migrate_texture_draft(&mut session, &world), 1);
    assert_eq!(session.shader_panel.open_subgraph, Some(77));
    assert!(session.shader_panel.snarl.nodes().any(|node| node.id == 78));
    assert!(session
        .shader_panel
        .model()
        .nodes
        .iter()
        .any(|node| node.id == 42
            && matches!(
                node.kind,
                SgNodeKind::SampleTexture {
                    ty: shader_graph::SgTexType::Normal,
                    ..
                }
            )));
    assert!(!session.shader_panel.can_migrate_texture_draft());
}

#[test]
fn retired_texture_missing_or_broken_literal_keeps_original_draft() {
    let missing =
        std::env::temp_dir().join(format!("ge_missing_literal_{}.png", std::process::id()));
    let broken = std::env::temp_dir().join(format!("ge_broken_literal_{}.png", std::process::id()));
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }
    assert!(!missing.exists());
    let broken = Scratch(broken);
    std::fs::write(&broken.0, b"not an image").unwrap();
    for asset in [&missing, &broken.0] {
        let mut graph = ShaderGraph::new_surface("Unverified literal");
        graph.nodes.push(SgNode::new(
            42,
            [20.0, 20.0],
            SgNodeKind::ConstantTexture {
                path: asset.to_string_lossy().replace('\\', "/"),
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        ));
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let key = asset.to_string_lossy().replace('\\', "/");
        std::sync::Arc::make_mut(&mut world.textures).push(key, &[255, 255, 255, 255], 1, 1);
        session
            .shader_panel
            .load_from(graph, "scratch_missing_literal.gsg");
        let before = session.shader_panel.model().to_gsg_string().unwrap();
        assert_eq!(super::ui::migrate_texture_draft(&mut session, &world), 0);
        assert_eq!(
            session.shader_panel.model().to_gsg_string().unwrap(),
            before
        );
        assert!(!session.shader_panel.dirty);
        assert!(!session.toasts.is_empty());
    }
    assert_eq!(std::fs::read(&broken.0).unwrap(), b"not an image");
    assert!(!broken.0.with_extension("png.meta").exists());
}

#[test]
fn retired_texture_persistent_cooked_runtime_is_sufficient_without_source() {
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir =
        Scratch(std::env::temp_dir().join(format!("ge_cooked_literal_{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    let path = dir.0.join("source.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([32, 64, 128, 255]))
        .save(&path)
        .unwrap();
    let cooked = crate::texture_import::ensure_gtex(&path).unwrap();
    let meta = crate::asset_ids::meta_path_of(&path);
    let cooked_before = std::fs::read(&cooked).unwrap();
    let meta_before = std::fs::read(&meta).unwrap();
    std::fs::remove_file(&path).unwrap();
    let key = path.to_string_lossy().replace('\\', "/");
    let mut graph = ShaderGraph::new_surface("Runtime only");
    graph.nodes.push(SgNode::new(
        42,
        [20.0, 20.0],
        SgNodeKind::ConstantTexture {
            path: key.clone(),
            clamp: false,
            mip: Default::default(),
            sampler: None,
            ty: Default::default(),
            space: Default::default(),
        },
    ));
    let mut session = crate::editor::test_session();
    let world = World::new();
    session
        .shader_panel
        .load_from(graph, "scratch_runtime_only.gsg");
    assert_eq!(super::ui::migrate_texture_draft(&mut session, &world), 1);
    assert!(session
        .shader_panel
        .model()
        .nodes
        .iter()
        .any(|node| matches!(&node.kind, SgNodeKind::TextureAsset2D { path, .. } if path == &key)));
    assert!(!path.exists());
    assert_eq!(std::fs::read(&meta).unwrap(), meta_before);
    assert_eq!(std::fs::read(&cooked).unwrap(), cooked_before);
    assert!(!world.texture_registered(&key));
}

#[test]
fn retired_texture_clean_external_reload_migrates_draft_only() {
    use crate::texture_picker::tests::Harness;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("gsg.meta"));
        }
    }
    let file =
        Scratch(std::env::temp_dir().join(format!("ge_retired_reload_{}.gsg", std::process::id())));
    let initial = ShaderGraph::new_surface("Initial").to_gsg_string().unwrap();
    std::fs::write(&file.0, &initial).unwrap();
    let mut session = crate::editor::test_session();
    session.shader_editing = Some(file.0.to_str().unwrap().replace('\\', "/"));
    session.shader_editor_open = true;
    let mut world = World::new();
    let previews = Default::default();
    let h = Harness::new();
    let frame = |session: &mut EditorSession, world: &mut World| {
        h.frame(vec![], |ui| {
            super::ui::show_core(ui, world, session, &previews, true);
        })
    };
    frame(&mut session, &mut world);
    assert!(!session.shader_panel.dirty);
    let legacy = r#"version: 3
kind: surface
name: External texture
nodes:
  - {id: 1, kind: surface-output, pos: [300, 30]}
  - {id: 42, kind: constant-texture, path: assets/textures/blue_noise_classic.png, pos: [70, 30]}
edges:
  - {from_node: 42, from_port: 0, to_node: 1, to_port: 0}
"#;
    std::fs::write(&file.0, legacy).unwrap();
    // Avoid filesystem timestamp granularity races; the panel still runs the
    // real external-file read, conflict check, and migration.
    session.shader_panel.loaded_mtime = Some(std::time::UNIX_EPOCH);
    frame(&mut session, &mut world);
    assert!(session.shader_panel.dirty);
    assert_eq!(session.shader_panel.texture_migration_notice, 1);
    let model = session.shader_panel.model();
    assert!(model
        .nodes
        .iter()
        .any(|n| n.id == 42 && matches!(n.kind, SgNodeKind::SampleTexture { .. })));
    assert!(model.nodes.iter().any(|n| matches!(&n.kind, SgNodeKind::TextureAsset2D { path, .. } if path == "assets/textures/blue_noise_classic.png")));
    assert!(!model
        .nodes
        .iter()
        .any(|n| matches!(n.kind, SgNodeKind::ConstantTexture { .. })));
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), legacy);
    assert!(!file.0.with_extension("gsg.meta").exists());
    session.undo(&mut world);
    frame(&mut session, &mut world);
    assert!(session
        .shader_panel
        .model()
        .nodes
        .iter()
        .any(|n| n.id == 42 && matches!(n.kind, SgNodeKind::ConstantTexture { .. })));
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), legacy);
}

#[test]
fn legacy_texture_open_migrates_working_copy_then_undoes_without_writing() {
    use crate::texture_picker::tests::Harness;
    struct Scratch(std::path::PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
            let _ = std::fs::remove_file(self.0.with_extension("gsg.meta"));
        }
    }
    let file = Scratch(
        std::env::temp_dir().join(format!("ge_texture_migration_{}.gsg", std::process::id())),
    );
    let original = r#"version: 3
kind: surface
name: Open migration
params:
  - {name: Map, default: {path: ""}}
nodes:
  - {id: 1, kind: surface-output, pos: [300, 30]}
  - {id: 2, kind: param-texture, name: Map, clamp: true, pos: [70, 30]}
edges:
  - {from_node: 2, from_port: 0, to_node: 1, to_port: 0}
"#;
    std::fs::write(&file.0, original).unwrap();
    let rel = file.0.to_str().unwrap().replace('\\', "/");
    let mut session = crate::editor::test_session();
    session.shader_editing = Some(rel);
    session.shader_editor_open = true;
    let mut world = crate::world::World::new();
    let previews = Default::default();
    let h = Harness::new();
    let frame = |session: &mut crate::editor::EditorSession, world: &mut crate::world::World| {
        h.frame(vec![], |ui| {
            super::ui::show_core(ui, world, session, &previews, true).map_or((), |_| ())
        })
    };
    frame(&mut session, &mut world);
    let count = |session: &crate::editor::EditorSession| {
        session
            .shader_panel
            .model()
            .nodes
            .iter()
            .filter(|node| matches!(node.kind, SgNodeKind::TextureAssetParameter { .. }))
            .count()
    };
    assert_eq!(count(&session), 1);
    assert_eq!(session.shader_panel.texture_migration_notice, 1);
    assert!(session.shader_panel.dirty);
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), original);
    assert!(!file.0.with_extension("gsg.meta").exists());

    session.undo(&mut world);
    frame(&mut session, &mut world);
    assert_eq!(
        count(&session),
        0,
        "redraw must not redo an undone migration"
    );
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), original);
    assert!(!file.0.with_extension("gsg.meta").exists());
    session.redo(&mut world);
    assert_eq!(count(&session), 1);
    assert_eq!(std::fs::read_to_string(&file.0).unwrap(), original);
    assert!(!file.0.with_extension("gsg.meta").exists());

    session.shader_panel.save(&mut world).unwrap();
    let written = std::fs::read_to_string(&file.0).unwrap();
    assert!(written.contains("kind: texture-asset-parameter"));
    assert!(!written.contains("kind: param-texture"));
    assert!(file.0.with_extension("gsg.meta").exists());
}

#[test]
fn blackboard_properties_and_static_are_visible_without_stage_or_constants() {
    use crate::texture_picker::tests::Harness;
    let mut panel = PanelState::default();
    panel.ensure_blank();
    for declaration in [
        "{name: Map, default: {path: ''}}",
        "{name: ENABLE_FOAM, default: true, is_static: true}",
    ] {
        panel
            .params
            .push(serde_yaml_ng::from_str(declaration).unwrap());
    }
    let mut world = crate::world::World::new();
    let mut changed = false;
    for zoom in [1.0, 1.5] {
        let h = Harness::new();
        h.0.set_zoom_factor(zoom);
        let mut draw = |ui: &mut egui::Ui| {
            crate::sg_blackboard::blackboard_ui(ui, &mut world, &mut panel, &mut changed)
        };
        h.frame(vec![], &mut draw);
        let frame = h.frame(vec![], &mut draw);
        assert!(Harness::text(&frame, "Properties").is_some());
        assert!(Harness::text(&frame, "Keywords / Static Parameters").is_some());
        for excluded in ["Константы", "Вершинный вход", "Фрагментные выходы"]
        {
            assert!(Harness::text(&frame, excluded).is_none());
        }
        let io = h.frame(vec![], |ui| {
            crate::sg_blackboard::graph_interface_ui(ui, &mut panel, &mut changed)
        });
        assert!(Harness::text(&io, "Входы / выходы").is_some());
        assert!(Harness::text(&io, "Фрагментные выходы").is_some());
    }
}

#[test]
fn blackboard_constant_reader_in_liquid_subgraph_uses_shared_value() {
    use crate::texture_picker::tests::Harness;
    let source = include_str!("../../../../assets/shader_graphs/SG_Liquid.gsg");
    let mut panel = PanelState::default();
    panel.load_from(ShaderGraph::from_gsg_str(source).unwrap(), "");
    panel.enter_subgraph(1000);
    assert_eq!(panel.open_subgraph, Some(1000));
    let zero = panel
        .snarl
        .node_ids()
        .find(|(_, n)| matches!(&n.kind, SgNodeKind::NamedConst { name, .. } if name == "ZERO"))
        .unwrap()
        .0;
    panel.selected = vec![zero.0];
    let mut world = crate::world::World::new();
    let mut changed = false;
    let h = Harness::new();
    let mut draw =
        |ui: &mut egui::Ui| crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
    h.frame(vec![], &mut draw);
    let frame = h.frame(vec![], &mut draw);
    assert!(Harness::text(&frame, "Общее значение для всех нод с этим именем").is_some());
    assert_eq!(
        panel
            .model()
            .consts
            .iter()
            .find(|constant| constant.name == "ZERO")
            .unwrap()
            .value,
        shader_graph::SgParamValue::Scalar(0.0)
    );
}

#[test]
fn blackboard_texture_drop_spawns_a_handle_only() {
    use crate::texture_picker::tests::Harness;
    let h = Harness::new();
    let mut panel = PanelState::default();
    panel.ensure_blank();
    panel
        .params
        .push(serde_yaml_ng::from_str("{name: Mask, default: {path: ''}}").unwrap());
    let mut world = crate::world::World::new();
    let mut browser = crate::content_browser::Browser::default();
    let previews = Default::default();
    let mut run = |panel: &mut PanelState, events, arm: bool| {
        let mut changed = false;
        let mut save = false;
        h.frame(events, |ui| {
            if arm {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    crate::sg_blackboard::DragProperties::from_rows(panel, [0]),
                );
            }
            body_ui(
                ui,
                &mut world,
                panel,
                &mut browser,
                &previews,
                &mut changed,
                &mut save,
            );
        });
    };
    run(&mut panel, vec![], false);
    run(&mut panel, vec![], false);
    let at = panel.canvas_view.unwrap().1.center();
    run(
        &mut panel,
        vec![
            egui::Event::PointerMoved(at),
            egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            },
        ],
        true,
    );
    assert!(panel.model().nodes.iter().any(|node| matches!(&node.kind,
        SgNodeKind::TextureAssetParameter { name, legacy_clamp: None } if name == "Mask")));
    assert!(!panel.model().nodes.iter().any(|node| matches!(
        node.kind,
        SgNodeKind::ParamTexture { .. } | SgNodeKind::SampleTexture { .. }
    )));
}

#[test]
fn clipboard_keeps_literals_and_renames_only_conflicting_imported_bindings() {
    use graphon_render::shader_graph::SgParamValue;
    let fixtures = |value, asset| {
        format!(
            r#"version: 3
kind: surface
name: Clipboard texture
params:
  - {{name: Map, default: {{path: {asset}}}}}
consts:
  - {{name: SHARED, value: {value}}}
nodes:
  - {{id: 1, kind: surface-output, pos: [0, 0]}}
  - {{id: 2, kind: named-const, name: SHARED, ty: scalar, pos: [110, 0]}}
  - {{id: 3, kind: texture-asset-parameter, name: Map, pos: [120, 0]}}
  - {{id: 4, kind: literal-constant, value: [0.2, 0.3, 0.4, 0.7], pos: [130, 0]}}
edges: []
"#
        )
    };
    let mut panel = PanelState::default();
    panel.load_from(
        ShaderGraph::from_gsg_str(&fixtures(0.5, "source.ktx2")).unwrap(),
        "source.gsg",
    );
    panel.selected = panel
        .snarl
        .node_ids()
        .filter(|(_, n)| n.id > 1)
        .map(|(i, _)| i.0)
        .collect();
    panel.copy_selection();
    panel.load_from(
        ShaderGraph::from_gsg_str(&fixtures(0.8, "dest.ktx2")).unwrap(),
        "dest.gsg",
    );
    assert!(panel.paste_selection());
    let model = panel.model();
    assert!(model
        .consts
        .iter()
        .any(|c| c.name == "SHARED" && c.value == SgParamValue::Scalar(0.8)));
    assert!(model
        .consts
        .iter()
        .any(|c| c.name == "SHARED_2" && c.value == SgParamValue::Scalar(0.5)));
    assert!(model.params.iter().any(|p| p.name == "Map_2"
        && matches!(&p.default,
        SgParamValue::Texture(value) if value.path == "source.ktx2")));
    assert!(model.nodes.iter().any(|n| n.id > 4
        && matches!(&n.kind,
        SgNodeKind::NamedConst { name, .. } if name == "SHARED_2")));
    assert!(model.nodes.iter().any(|n| n.id > 4
        && matches!(&n.kind,
        SgNodeKind::TextureAssetParameter { name, .. } if name == "Map_2")));
    assert!(model.nodes.iter().any(|n| n.id > 4
        && matches!(
            &n.kind,
            SgNodeKind::LiteralConstant {
                value: SgParamValue::Color([0.2, 0.3, 0.4, 0.7])
            }
        )));
}

#[test]
fn glass_optics_details_visible_dock_and_float() {
    for zoom in [1.0, 2.0] {
        for floating in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let mut session = crate::editor::test_session();
            let mut graph = ShaderGraph::new_surface("Glass guard");
            graph.kind = SgKind::Glass;
            graph.nodes[0].kind = SgNodeKind::GlassOutput;
            graph.probe = Some(shader_graph::SgProbe::default());
            session.shader_panel.load_from(graph, "");
            session.shader_panel.details_open = true;
            session.shader_panel.blackboard_open = false;
            session.shader_panel.previews_on = false;
            session.shader_panel.mat_preview_on = false;
            let mut world = crate::world::World::new();
            let mut labels = Vec::new();
            for _ in 0..4 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1800.0, 1500.0),
                    )),
                    ..Default::default()
                };
                let mut changed = false;
                let mut save = false;
                let mut out = ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let body = |ui: &mut egui::Ui| {
                            body_ui(
                                ui,
                                &mut world,
                                &mut session.shader_panel,
                                &mut session.browser,
                                &Default::default(),
                                &mut changed,
                                &mut save,
                            )
                        };
                        if floating {
                            crate::editor::floating_window_ui(
                                &SHADER_SPEC,
                                ui,
                                true,
                                false,
                                "Шейдер-граф",
                                Some([20.0, 20.0, 1400.0, 1200.0]),
                                body,
                            );
                        } else {
                            crate::editor::docked_window_ui_with_saved_size(
                                &SHADER_SPEC,
                                ui,
                                true,
                                true,
                                Some(1200.0),
                                body,
                            );
                        }
                    });
                });
                out.textures_delta.clear();
                labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::epaint::Shape::Text(t) => {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            s.clip_rect
                                .expand(0.5)
                                .contains_rect(rect)
                                .then(|| t.galley.job.text.clone())
                        }
                        _ => None,
                    })
                    .collect();
            }
            for label in [
                "Запись глубины",
                "Depth Test",
                "Уточнение",
                "Отладка оптики",
                "Допуск глубины",
                "Промах отражения",
                "Промах преломления",
                "Цвет промаха (linear RGB)",
            ] {
                assert!(
                    labels.iter().any(|text: &String| text.contains(label)),
                    "float={floating} zoom={zoom}: {label}: {labels:?}"
                );
            }
        }
    }
}

#[test]
fn glass_material_editor_controls_visible_dock_and_float() {
    for zoom in [1.0, 2.0] {
        for floating in [false, true] {
            let ctx = egui::Context::default();
            ctx.set_zoom_factor(zoom);
            let uid = 0xA110_0010;
            let shader_path = "shader_graphs/glass_guard.gsg";
            let mut session = crate::editor::test_session();
            let mut graph = ShaderGraph::new_surface("Glass guard");
            graph.kind = SgKind::Glass;
            graph.nodes[0].kind = SgNodeKind::GlassOutput;
            let mut world = crate::world::World::new();
            world.shader_graphs.insert(uid, graph);
            world.shader_graph_paths.insert(uid, shader_path.into());
            let mut material = crate::graphon_material::GraphonMaterial::new("Glass guard");
            material.transparent = true;
            material.shader = Some(crate::scene::GesRef {
                uid,
                path: shader_path.into(),
            });
            let mut labels = Vec::new();
            for _ in 0..4 {
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1800.0, 1500.0),
                    )),
                    ..Default::default()
                };
                let mut open_parent = false;
                let mut out = ctx.run_ui(raw, |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        let body = |ui: &mut egui::Ui| {
                            material_body_ui(
                                ui,
                                &mut world,
                                &mut session,
                                "materials/glass_guard.gmat",
                                &mut material,
                                &mut open_parent,
                            )
                        };
                        if floating {
                            crate::editor::floating_window_ui(
                                &SHADER_SPEC,
                                ui,
                                true,
                                false,
                                "Материал",
                                Some([20.0, 20.0, 1400.0, 1200.0]),
                                body,
                            );
                        } else {
                            crate::editor::docked_window_ui_with_saved_size(
                                &SHADER_SPEC,
                                ui,
                                true,
                                true,
                                Some(1200.0),
                                body,
                            );
                        }
                    });
                });
                out.textures_delta.clear();
                labels = out
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::epaint::Shape::Text(t) => {
                            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                            s.clip_rect
                                .expand(0.5)
                                .contains_rect(rect)
                                .then(|| t.galley.job.text.clone())
                        }
                        _ => None,
                    })
                    .collect();
            }
            for label in ["Участие в Glass Depth", "IOR"] {
                assert!(
                    labels.iter().any(|text: &String| text.contains(label)),
                    "float={floating} zoom={zoom}: {label}: {labels:?}"
                );
            }
        }
    }
}

#[test]
fn texture_details_use_asset_picker_without_raw_path_field() {
    let cases = [
        (
            SgNodeKind::ConstantTexture {
                path: "assets/textures/Tile/Albedo_00001_.png".into(),
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
            "Текстура",
            "Albedo_00001_.png",
        ),
        (
            SgNodeKind::TriplanarTexture {
                path: "assets/textures/Tile/Concrete.png".into(),
                clamp: false,
                mip: Default::default(),
                sampler: None,
            },
            "Текстура",
            "Concrete.png",
        ),
        (
            SgNodeKind::SampleCubemap {
                path: "assets/textures/HDRI/studio.hdr".into(),
            },
            "Окружение",
            "studio.hdr",
        ),
    ];

    for (kind, label, file_name) in cases {
        for zoom in [1.0, 2.0] {
            for floating in [false, true] {
                let mut world = crate::world::World::new();
                let mut panel = PanelState::default();
                let id = panel
                    .snarl
                    .insert_node(egui::Pos2::ZERO, SgNode::new(1, [0.0; 2], kind.clone()));
                panel.selected = vec![id.0];
                let ctx = egui::Context::default();
                ctx.set_zoom_factor(zoom);
                let mut visible = Vec::new();
                let mut changed = false;
                for _ in 0..4 {
                    let raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1500.0, 1000.0),
                        )),
                        ..Default::default()
                    };
                    let mut out = ctx.run_ui(raw, |ui| {
                        egui::CentralPanel::default().show(ui, |ui| {
                            let body = |ui: &mut egui::Ui| {
                                ui.set_width(crate::sg_details::DETAILS_WIDTH);
                                crate::sg_details::details_ui(
                                    ui,
                                    &mut world,
                                    &mut panel,
                                    &mut changed,
                                );
                            };
                            if floating {
                                crate::editor::floating_window_ui(
                                    &SHADER_SPEC,
                                    ui,
                                    true,
                                    false,
                                    "Шейдер-граф",
                                    Some([30.0, 30.0, 920.0, 700.0]),
                                    body,
                                );
                            } else {
                                crate::editor::docked_window_ui_with_saved_size(
                                    &SHADER_SPEC,
                                    ui,
                                    true,
                                    true,
                                    Some(700.0),
                                    body,
                                );
                            }
                        });
                    });
                    out.textures_delta.clear();
                    visible = out
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::epaint::Shape::Text(t) => {
                                let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                                s.clip_rect
                                    .expand(0.5)
                                    .contains_rect(rect)
                                    .then(|| t.galley.job.text.clone())
                            }
                            _ => None,
                        })
                        .collect();
                }
                assert!(!changed);
                for expected in [label, file_name] {
                    assert!(
                        visible.iter().any(|text| text == expected),
                        "{zoom}x float={floating}: {expected}: {visible:?}"
                    );
                }
                for retired in ["Путь", "Из библиотеки", "Из реестра"] {
                    assert!(
                        !visible.iter().any(|text| text == retired),
                        "{retired}: {visible:?}"
                    );
                }
            }
        }
    }
}
