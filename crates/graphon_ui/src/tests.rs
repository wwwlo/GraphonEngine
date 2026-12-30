//! Тесты ядра graphon_ui. Текстовые тесты грузят реальный шрифт из
//! assets/fonts (путь через CARGO_MANIFEST_DIR — без chdir/CWD).

use crate::model::*;
use crate::*;

fn vp() -> [f32; 2] {
    [1280.0, 720.0]
}

/// Документ-хелпер: VBox-корень + точечные дети из замера.
fn doc_vbox() -> UiDocument {
    serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [10, 10, -10, -10] }
    components:
      - layout_box: { kind: vertical, spacing: 4, padding: [8, 8, 8, 8] }
  - name: a
    parent: root
  - name: b
    parent: root
"#,
    )
    .unwrap()
}

/// Мутации документа (дизайнер панели `.gui`): уникальные имена, удаление
/// поддерева, rename с перелинковкой детей, reparent с защитой от цикла.
#[test]
fn document_mutations() {
    let mut doc = doc_vbox();
    let a = doc.add_element(Some("root"), "panel");
    assert_eq!(a, "panel");
    let a2 = doc.add_element(Some("root"), "panel");
    assert_eq!(a2, "panel_2", "имя второго элемента уникализировано");
    let child = doc.add_element(Some("panel"), "label");

    // rename: дети едут за родителем.
    doc.rename_element("panel", "hp_panel").unwrap();
    assert!(doc.find("panel").is_none());
    assert_eq!(
        doc.elements[doc.find(&child).unwrap()].parent.as_deref(),
        Some("hp_panel")
    );
    assert!(doc.rename_element("hp_panel", "label").is_err(), "занято");

    // reparent: цикл отклонён (root внутри поддерева label? нет — наоборот).
    assert!(doc.reparent("root", Some(&child)).is_err(), "цикл");
    doc.reparent(&child, Some("root")).unwrap();
    assert_eq!(
        doc.elements[doc.find(&child).unwrap()].parent.as_deref(),
        Some("root")
    );

    // remove: поддерево уходит целиком.
    assert!(doc.remove_element("panel_2"));
    assert!(doc.find("panel_2").is_none());
    assert!(!doc.remove_element("нет_такого"));
}

/// Мерж канваса сущности (Этап 3): префиксные имена, synthetic-root на
/// весь экран, перелинковка parent'ов, конфликт имён отклоняет целиком.
#[test]
fn append_prefixed_merges_canvas_document() {
    let mut mega = doc_vbox();
    let mut canvas_doc = doc_vbox();
    canvas_doc.add_element(Some("root"), "btn");

    mega.append_prefixed("#12/", &canvas_doc).unwrap();

    // Synthetic root на весь экран, имени-префикса без «/».
    let r = mega.find("#12").expect("synthetic root");
    assert_eq!(mega.elements[r].parent, None);
    assert_eq!(mega.elements[r].transform.anchor_max, [1.0, 1.0]);
    // Корни канваса подвешены к synthetic root, дети — к переименованным.
    let root12 = mega.find("#12/root").unwrap();
    assert_eq!(mega.elements[root12].parent.as_deref(), Some("#12"));
    let btn = mega.find("#12/btn").unwrap();
    assert_eq!(mega.elements[btn].parent.as_deref(), Some("#12/root"));
    // Исходные имена не тронуты.
    assert!(mega.find("root").is_some());
    assert!(mega.find("btn").is_none());

    // Конфликт: тот же канвас второй раз — Err, документ не меняется.
    let n = mega.elements.len();
    assert!(mega.append_prefixed("#12/", &canvas_doc).is_err());
    assert_eq!(mega.elements.len(), n, "при конфликте мерж атомарен");
    // Пересечение с чужим префиксом: «#» + «12/root» = «#12/root» (занято).
    let mut other = UiDocument {
        version: 1,
        params: Vec::new(),
        elements: Vec::new(),
        animations: Vec::new(),
    };
    other.add_element(None, "12/root");
    assert!(mega.append_prefixed("#", &other).is_err());
    assert_eq!(mega.elements.len(), n);
}

/// Мерж двух канвасов: z-порядок = порядку мержа (позже — выше), имена
/// не пересекаются.
#[test]
fn append_prefixed_two_canvases() {
    let mut mega = UiDocument {
        version: 1,
        params: Vec::new(),
        elements: Vec::new(),
        animations: Vec::new(),
    };
    let c1 = doc_vbox();
    let c2 = doc_vbox();
    mega.append_prefixed("#7/", &c1).unwrap();
    mega.append_prefixed("#9/", &c2).unwrap();
    assert!(mega.find("#7/root").is_some());
    assert!(mega.find("#9/root").is_some());
    assert!(
        mega.find("#7/root").unwrap() < mega.find("#9/root").unwrap(),
        "канвас #7 рисуется раньше #9 (раньше смержан — ниже)"
    );
}

/// Канвас с пустым документом: только synthetic root — валидно.
#[test]
fn append_prefixed_empty_canvas() {
    let mut mega = UiDocument {
        version: 1,
        params: Vec::new(),
        elements: Vec::new(),
        animations: Vec::new(),
    };
    let empty = UiDocument {
        version: 1,
        params: Vec::new(),
        elements: Vec::new(),
        animations: Vec::new(),
    };
    mega.append_prefixed("#3/", &empty).unwrap();
    assert_eq!(mega.elements.len(), 1);
    assert!(mega.find("#3").is_some());
}

#[test]
fn serde_roundtrip() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: hud
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [40, 40, -40, -40] }
    components:
      - canvas: {}
  - name: title
    parent: hud
    components:
      - text: { font: default, size: 24, value: "Привет", color: [1, 1, 0, 1], align: center }
  - name: btn
    parent: hud
    components:
      - button: { text: "Старт", normal: [0.2, 0.2, 0.2, 1] }
  - name: hp
    parent: hud
    components:
      - progress_bar: { value: 0.5 }
  - name: clip
    parent: hud
    components:
      - clip_rect: {}
"#,
    )
    .unwrap();
    let y = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&y).unwrap();
    assert_eq!(doc, doc2);
    assert_eq!(doc.elements.len(), 5);
}

#[test]
fn anchors_offsets_and_auto_size() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: full
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [10, 20, -30, -40] }
  - name: point
    transform: { anchor_min: [1, 1], anchor_max: [1, 1], offsets: [-100, -50, 0, 0] }
  - name: auto
    transform: { anchor_min: [0.5, 0.5], anchor_max: [0.5, 0.5], offsets: [0, 0, 0, 0] }
"#,
    )
    .unwrap();
    let mut measure = |_: &UiDocument, i: usize| {
        if doc.elements[i].name == "auto" {
            [80.0, 24.0]
        } else {
            [0.0; 2]
        }
    };
    let laid = layout::layout(&doc, vp(), &mut measure);
    let r = |n: &str| laid.rects[doc.find(n).unwrap()].rect;
    // full: viewport [10, 20, 1280-30, 720-40]
    assert_eq!(
        r("full"),
        UiRect {
            x: 10.0,
            y: 20.0,
            w: 1240.0,
            h: 660.0
        }
    );
    // point: правый нижний угол, ширина 100 (off_r-off_l), высота 50
    assert_eq!(
        r("point"),
        UiRect {
            x: 1180.0,
            y: 670.0,
            w: 100.0,
            h: 50.0
        }
    );
    // auto: точечный якорь в центре, размер из measure
    assert_eq!(
        r("auto"),
        UiRect {
            x: 640.0,
            y: 360.0,
            w: 80.0,
            h: 24.0
        }
    );
}

#[test]
fn layout_box_vertical_stacks_children() {
    let doc = doc_vbox();
    let mut measure = |_: &UiDocument, _: usize| [100.0f32, 20.0];
    let laid = layout::layout(&doc, vp(), &mut measure);
    let r = |n: &str| laid.rects[doc.find(n).unwrap()].rect;
    // root: viewport + offsets [10,10,-10,-10]
    assert_eq!(
        r("root"),
        UiRect {
            x: 10.0,
            y: 10.0,
            w: 1260.0,
            h: 700.0
        }
    );
    // зона = root − padding(8): y от 18; a: 100x20 (stretch width! content[0]>0 → min(100, zone))
    assert_eq!(
        r("a"),
        UiRect {
            x: 18.0,
            y: 18.0,
            w: 100.0,
            h: 20.0
        }
    );
    // b: ниже с spacing 4
    assert_eq!(
        r("b"),
        UiRect {
            x: 18.0,
            y: 42.0,
            w: 100.0,
            h: 20.0
        }
    );
}

#[test]
fn batcher_splits_by_scissor_and_opaque_first() {
    let mut b = batch::BatchBuilder::new();
    let white = [0.0, 0.0, 1.0 / 2048.0, 1.0 / 2048.0];
    let clip = UiRect {
        x: 4.0,
        y: 4.0,
        w: 10.0,
        h: 10.0,
    };
    b.push(
        UiRect {
            x: 0.0,
            y: 0.0,
            w: 5.0,
            h: 5.0,
        },
        white,
        [1.0, 1.0, 1.0, 1.0],
        None,
    );
    b.push(
        UiRect {
            x: 0.0,
            y: 6.0,
            w: 5.0,
            h: 5.0,
        },
        white,
        [1.0, 0.0, 0.0, 0.5],
        Some(clip),
    );
    b.push(
        UiRect {
            x: 0.0,
            y: 12.0,
            w: 5.0,
            h: 5.0,
        },
        white,
        [0.0, 1.0, 0.0, 0.5],
        Some(clip),
    );
    b.push(
        UiRect {
            x: 0.0,
            y: 18.0,
            w: 5.0,
            h: 5.0,
        },
        white,
        [0.0, 0.0, 1.0, 1.0],
        None,
    );
    let frame = b.build(Vec::new());
    assert_eq!(frame.verts.len(), 16);
    assert_eq!(frame.indices.len(), 24);
    // opaque первыми; два opaque с одинаковым scissor (None) мерджатся в
    // один batch, прозрачные под scissor — второй.
    assert_eq!(frame.batches.len(), 2);
    assert_eq!(frame.batches[0].scissor, None);
    assert_eq!(frame.batches[0].count, 12);
    assert_eq!(frame.batches[1].scissor, Some([4, 4, 10, 10]));
    assert_eq!(frame.batches[1].count, 12);
}

fn test_font_bytes() -> Vec<u8> {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/fonts/roboto-regular.ttf"
    );
    std::fs::read(path).expect("assets/fonts/roboto-regular.ttf (jsdelivr, Apache-2.0)")
}

fn runtime_with_font(doc: UiDocument) -> UiRuntime {
    let mut fonts = CosmicFonts::new();
    fonts.add_font("default", test_font_bytes()).unwrap();
    let mut rt = UiRuntime::new(doc, fonts);
    rt.set_viewport(vp());
    rt
}

#[test]
fn vehicle_hud_scroll_reaches_last_command_at_960x540() {
    let doc: UiDocument =
        serde_yaml_ng::from_str(include_str!("../../../assets/ui/vehicle_hud.gui")).unwrap();
    let mut rt = runtime_with_font(doc);
    rt.set_viewport([960.0, 540.0]);
    for name in ["hud", "readings", "advanced_panel", "offroad_map"] {
        rt.set_property(&format!("{name}.visible"), UiValue::Bool(true))
            .unwrap();
        let index = rt.doc().find(name).unwrap();
        let rect = rt.layout_rect(index).unwrap();
        assert!(rect.y >= 0.0 && rect.y + rect.h <= 540.0, "{name}");
    }

    let button = rt.doc().find("offroad_trailer_brake").unwrap();
    assert!(rt.layout_rect(button).unwrap().y >= 540.0);
    assert!(rt.on_mouse_wheel(0.0, -3.0, 480.0, 460.0));
    let rect = rt.layout_rect(button).unwrap();
    assert!(rect.y >= 52.0 && rect.y + rect.h <= 540.0);
    let x = rect.x + rect.w / 2.0;
    let y = rect.y + rect.h / 2.0;
    rt.on_mouse_button(0, true, x, y);
    rt.on_mouse_button(0, false, x, y);
    assert!(rt.take_events().iter().any(|event| {
        event.kind == UiEventKind::Click && event.path == "offroad_trailer_brake"
    }));

    rt.set_viewport([1280.0, 720.0]);
    assert_eq!(rt.layout_rect(button).unwrap().y, 565.0);
    assert_eq!(
        rt.get_property("offroad_map.scroll_view.scroll_y").unwrap(),
        UiValue::F32(0.0)
    );
}

#[test]
fn escape_panel_labels_stay_inside_and_above_translucent_backgrounds() {
    let doc: UiDocument =
        serde_yaml_ng::from_str(include_str!("../../../assets/ui/escape_bag.gui")).unwrap();
    let controls =
        ["title", "key_blue", "key_amber", "key_close"].map(|name| (name, doc.find(name).unwrap()));
    let mut rt = runtime_with_font(doc);
    rt.set_property("keypad.visible", UiValue::Bool(true))
        .unwrap();
    rt.set_property("title.text.value", UiValue::Str("Код шлюза".into()))
        .unwrap();
    for (name, _) in &controls[1..] {
        rt.set_property(
            &format!("{name}.button.text"),
            UiValue::Str("Кнопка".into()),
        )
        .unwrap();
    }
    for [width, height] in [[960, 540], [1280, 720]] {
        rt.set_viewport([width as f32, height as f32]);
        let frame = rt.bake();
        let mut pixels = vec![0; (width * height * 4) as usize];
        crate::render::rasterize(
            &frame,
            rt.atlas().image(),
            rt.atlas().size(),
            &mut pixels,
            [width, height],
            crate::render::UiView::identity(),
        );
        for (name, index) in controls {
            let rect = rt.layout_rect(index).unwrap();
            let rows = (0..rect.h as usize)
                .filter(|row| {
                    (0..rect.w as usize).any(|col| {
                        let pixel =
                            ((rect.y as usize + row) * width as usize + rect.x as usize + col) * 4;
                        pixels[pixel..pixel + 3].iter().all(|c| *c > 190)
                    })
                })
                .count();
            assert!(rows >= 9, "{name}: {rows} visible rows at {width}");
        }
    }
}

#[test]
fn vehicle_hud_button_labels_are_vertically_centered() {
    let doc: UiDocument =
        serde_yaml_ng::from_str(include_str!("../../../assets/ui/vehicle_hud.gui")).unwrap();
    let buttons =
        ["toggle_diff", "gear_auto", "resume_camera"].map(|name| (name, doc.find(name).unwrap()));
    let mut rt = runtime_with_font(doc);
    rt.set_viewport([1280.0, 720.0]);
    rt.set_property("advanced_panel.visible", UiValue::Bool(true))
        .unwrap();
    for (name, _) in buttons {
        rt.set_property(
            &format!("{name}.button.text_color"),
            UiValue::Color([1.0, 0.0, 0.0, 1.0]),
        )
        .unwrap();
    }
    let frame = rt.bake();
    let mut pixels = vec![0; 1280 * 720 * 4];
    crate::render::rasterize(
        &frame,
        rt.atlas().image(),
        rt.atlas().size(),
        &mut pixels,
        [1280, 720],
        crate::render::UiView::identity(),
    );
    for (name, index) in buttons {
        let rect = rt.layout_rect(index).unwrap();
        let rows = (0..rect.h as usize)
            .filter(|row| {
                (0..rect.w as usize).any(|col| {
                    let pixel = ((rect.y as usize + row) * 1280 + rect.x as usize + col) * 4;
                    pixels[pixel] > 160 && pixels[pixel + 1] < 64
                })
            })
            .collect::<Vec<_>>();
        let top = *rows.first().expect("visible button text");
        let bottom = rect.h as usize - 1 - rows.last().unwrap();
        assert!(
            top.abs_diff(bottom) <= 2,
            "{name}: top={top}, bottom={bottom}"
        );
    }
}

#[test]
fn view_model_binding_rebinds_after_owner_recreation_at_same_revision() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: title
    components:
      - text: {value: "initial"}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let schema = || {
        UiViewModelSchema::from_yaml(
            "name: Hud\nproperties:\n  caption: {type: string, default: default}\n",
        )
        .unwrap()
    };

    rt.view_models_mut().register(42, schema()).unwrap();
    rt.install_binding(UiBindingSpec {
        owner: 42,
        source: "caption".into(),
        path: "title.text.value".into(),
        mode: UiBindingMode::OneWay,
        trigger: UiBindingTrigger::OnCommit,
    })
    .unwrap();
    rt.view_models_mut()
        .set(42, "caption", UiVmValue::String("first".into()))
        .unwrap();
    assert!(rt.sync_view_model_bindings().is_empty());
    assert_eq!(
        rt.get_property("title.text.value"),
        Ok(UiValue::Str("first".into()))
    );

    // The replacement reaches property revision 1 as well. Revision-only
    // caches would incorrectly skip this update and leave "first" visible.
    rt.view_models_mut().clear(42);
    rt.view_models_mut().register(42, schema()).unwrap();
    rt.view_models_mut()
        .set(42, "caption", UiVmValue::String("second".into()))
        .unwrap();
    assert!(rt.sync_view_model_bindings().is_empty());
    assert_eq!(
        rt.get_property("title.text.value"),
        Ok(UiValue::Str("second".into()))
    );
}

#[test]
fn one_time_binding_runs_once_per_view_model_instance() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: title
    components:
      - text: {value: "initial"}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let schema = || {
        UiViewModelSchema::from_yaml(
            "name: Hud\nproperties:\n  caption: {type: string, default: default}\n",
        )
        .unwrap()
    };

    rt.view_models_mut().register(7, schema()).unwrap();
    rt.install_binding(UiBindingSpec {
        owner: 7,
        source: "caption".into(),
        path: "title.text.value".into(),
        mode: UiBindingMode::OneTime,
        trigger: UiBindingTrigger::OnCommit,
    })
    .unwrap();
    assert!(rt.sync_view_model_bindings().is_empty());
    assert_eq!(
        rt.get_property("title.text.value"),
        Ok(UiValue::Str("default".into()))
    );

    rt.view_models_mut()
        .set(7, "caption", UiVmValue::String("ignored".into()))
        .unwrap();
    assert!(rt.sync_view_model_bindings().is_empty());
    assert_eq!(
        rt.get_property("title.text.value"),
        Ok(UiValue::Str("default".into()))
    );

    rt.view_models_mut().clear(7);
    rt.view_models_mut().register(7, schema()).unwrap();
    rt.view_models_mut()
        .set(7, "caption", UiVmValue::String("replacement".into()))
        .unwrap();
    assert!(rt.sync_view_model_bindings().is_empty());
    assert_eq!(
        rt.get_property("title.text.value"),
        Ok(UiValue::Str("replacement".into()))
    );
}

#[test]
fn button_click_event_and_hover() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 220, 140] }
    components:
      - button: { text: "Пуск" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Промах — ничего не происходит.
    rt.on_mouse_move(50.0, 50.0);
    rt.on_mouse_button(0, true, 50.0, 50.0);
    rt.on_mouse_button(0, false, 50.0, 50.0);
    assert!(rt.take_events().is_empty());
    // Наведение + клик внутри.
    rt.on_mouse_move(150.0, 120.0);
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 150.0, 120.0);
    let ev = rt.take_events();
    assert_eq!(ev.len(), 2);
    assert_eq!(ev[0].kind, UiEventKind::Hover);
    assert_eq!(ev[0].path, "btn");
    assert_eq!(ev[1].kind, UiEventKind::Click);
    assert_eq!(ev[1].value.as_deref(), Some("Пуск"));
    // Нажали внутри, отпустили снаружи — не клик.
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 500.0, 500.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click));
}

/// Оффсет вьюпорта (регресс «кнопки меню не по центру вьюпорта»):
/// раскладка локальна (vp = размер дырки между панелями), ввод приходит
/// в ОКОННЫХ координатах и сводится минус оффсет; bake кладёт origin в
/// RenderFrame — его прибавляет рендер-пасс при выводе.
#[test]
fn origin_offsets_layout_input_and_frame() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0.5, 0.5], anchor_max: [0.5, 0.5], offsets: [-60, -20, 60, 20] }
    components:
      - button: { text: "Пуск" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.set_viewport([400.0, 300.0]); // размер дырки
    rt.set_origin([300.0, 200.0]); // дырка в окне
                                   // Центр дырки в ОКОННЫХ координатах (300+200, 200+150) — попадание.
    rt.on_mouse_move(500.0, 350.0);
    rt.on_mouse_button(0, true, 500.0, 350.0);
    rt.on_mouse_button(0, false, 500.0, 350.0);
    let ev = rt.take_events();
    assert!(
        ev.iter()
            .any(|e| e.kind == UiEventKind::Click && e.path == "btn"),
        "клик по центру дырки попадает: {ev:?}"
    );
    // Точка слева-выше окна дырки (локально отрицательная) — промах.
    rt.on_mouse_button(0, true, 100.0, 100.0);
    rt.on_mouse_button(0, false, 100.0, 100.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click));
    // bake несёт origin — пасс сдвигает вывод в дырку.
    let frame = rt.bake();
    assert_eq!(frame.origin, [300.0, 200.0]);
}

/// extract_subtree/insert_subtree (2v волна 4, шаблоны дизайнера):
/// вырезка BFS-клонов без мутации, вставка со свободными именами и
/// перенацеленными родителями.
#[test]
fn subtree_extract_insert_roundtrip() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
    components:
      - panel: {}
  - name: grp
    parent: root
    components:
      - panel: {}
  - name: grp_child
    parent: grp
    components:
      - text: { value: "x" }
  - name: grp_child_2
    parent: grp
    components:
      - text: { value: "y" }
"#,
    )
    .unwrap();
    let mut doc = doc;
    let subtree = doc.extract_subtree("grp").expect("поддерево есть");
    assert_eq!(subtree.len(), 3, "grp + два ребёнка, BFS");
    assert_eq!(subtree[0].name, "grp");
    assert_eq!(subtree[1].parent.as_deref(), Some("grp"));
    // Вырезка не мутирует.
    assert!(doc.find("grp_child").is_some());
    // Вставка под root: имена свободные (grp уже занято → grp_3 и т.п.),
    // родители внутри копии перенацелены.
    let new_root = doc.insert_subtree(Some("root"), &subtree).expect("вставка");
    assert_ne!(new_root, "grp");
    assert_eq!(
        doc.elements[doc.find(&new_root).unwrap()].parent.as_deref(),
        Some("root")
    );
    let kids: Vec<String> = doc
        .elements
        .iter()
        .filter(|e| e.parent.as_deref() == Some(new_root.as_str()))
        .map(|e| e.name.clone())
        .collect();
    assert_eq!(kids.len(), 2);
    // Дети копии указывают на новый корень копии, не на старый grp.
    for k in &kids {
        let i = doc.find(k).unwrap();
        assert_eq!(doc.elements[i].parent.as_deref(), Some(new_root.as_str()));
    }
    // Всего элементов: 4 + 3.
    assert_eq!(doc.elements.len(), 7);
}

#[test]
fn elements_in_rect_marquee() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
    transform: { anchor_min: [0, 0], anchor_max: [1, 1], offsets: [0, 0, 0, 0] }
    components:
      - panel: {}
  - name: a
    parent: root
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 160, 140] }
    components:
      - panel: {}
  - name: b
    parent: root
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [200, 100, 300, 140] }
    components:
      - panel: {}
  - name: hidden_el
    parent: root
    visible: false
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [110, 110, 150, 130] }
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Рамка вокруг a: b частично снаружи — не берём; root больше рамки — не берём.
    let names = rt.elements_in_rect(UiRect {
        x: 90.0,
        y: 90.0,
        w: 90.0,
        h: 60.0,
    });
    assert_eq!(names, vec!["a".to_string()]);
    // Рамка на всё вьюпорт: root целиком не влезает, точно влезают a и b.
    let names = rt.elements_in_rect(UiRect {
        x: 0.0,
        y: 0.0,
        w: 400.0,
        h: 300.0,
    });
    assert!(names.contains(&"a".to_string()) && names.contains(&"b".to_string()));
    assert!(!names.contains(&"root".to_string()));
    assert!(!names.contains(&"hidden_el".to_string()));
    // Вырожденная рамка (просто клик) — ничего.
    assert!(rt
        .elements_in_rect(UiRect {
            x: 120.0,
            y: 120.0,
            w: 0.0,
            h: 0.0
        })
        .is_empty());
}

#[test]
fn click_respects_clip_rect() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: clip
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 100] }
    components:
      - clip_rect: {}
  - name: btn
    parent: clip
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [50, 50, 250, 150] }
    components:
      - button: { text: "X" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Кнопка пересекает границу clip: внутри clip-часть кликабельна.
    rt.on_mouse_move(75.0, 75.0);
    rt.on_mouse_button(0, true, 75.0, 75.0);
    rt.on_mouse_button(0, false, 75.0, 75.0);
    assert!(rt
        .take_events()
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "btn"));
    // За пределами clip (но внутри rect кнопки) — не кликабельна.
    rt.on_mouse_move(150.0, 75.0);
    rt.on_mouse_button(0, true, 150.0, 75.0);
    rt.on_mouse_button(0, false, 150.0, 75.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click));
}

#[test]
fn set_property_relabels_and_rebakes() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: label
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 0, 0] }
    components:
      - text: { value: "HP 100" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let before = rt.bake();
    assert!(!before.verts.is_empty());
    rt.set_property("label.text.value", UiValue::Str("HP 42".into()))
        .unwrap();
    assert_eq!(
        rt.get_property("label.text.value").unwrap(),
        UiValue::Str("HP 42".into())
    );
    let after = rt.bake();
    // Количество глиф-квадов изменилось (100 → 42, другая ширина).
    assert_ne!(before.verts.len(), after.verts.len());
    // Промах поля — ошибка без паники.
    assert!(rt
        .set_property("label.text.nope", UiValue::F32(1.0))
        .is_err());
    assert!(rt
        .set_property("ghost.text.value", UiValue::Str("x".into()))
        .is_err());
}

#[test]
fn bake_produces_atlas_deltas_for_glyphs() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: t
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 0, 0] }
    components:
      - text: { value: "Hello" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    // Глифы растеризованы → дельты в кадре; второй bake — без новых дельт.
    assert!(!frame.deltas.is_empty());
    assert!(!frame.batches.is_empty());
    let frame2 = rt.bake();
    assert!(frame2.deltas.is_empty());
}

#[test]
fn progress_bar_value_clamped() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 20] }
    components:
      - progress_bar: { value: 2.0 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    // back + fill (backfill value>1 → кламп 1.0): 2 квада.
    assert_eq!(frame.verts.len(), 8);
    rt.set_property("bar.progress_bar.value", UiValue::F32(-1.0))
        .unwrap();
    let frame = rt.bake();
    // value<=0 — только back.
    assert_eq!(frame.verts.len(), 4);
}

#[test]
fn checkbox_click_toggles_and_emits() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: chk
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 220, 140] }
    components:
      - checkbox: { text: "Звук" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("chk.checkbox.checked").unwrap(),
        UiValue::Bool(false)
    );
    // Клик внутри: Hover, Change("true") тогля раньше Click.
    rt.on_mouse_move(150.0, 120.0);
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 150.0, 120.0);
    let ev = rt.take_events();
    assert_eq!(ev.len(), 3);
    assert_eq!(ev[0].kind, UiEventKind::Hover);
    assert_eq!(ev[1].kind, UiEventKind::Change);
    assert_eq!(ev[1].value.as_deref(), Some("true"));
    assert_eq!(ev[2].kind, UiEventKind::Click);
    assert_eq!(ev[2].value.as_deref(), Some("Звук"));
    assert_eq!(
        rt.get_property("chk.checkbox.checked").unwrap(),
        UiValue::Bool(true)
    );
    // Второй клик — обратно.
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 150.0, 120.0);
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("false")));
    // Клавиатура: Tab фокусирует, Enter тоглит (Change + Click).
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::Enter);
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("true")));
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "chk"));
    // Промах — тишина.
    rt.on_mouse_move(50.0, 50.0);
    rt.on_mouse_button(0, true, 50.0, 50.0);
    rt.on_mouse_button(0, false, 50.0, 50.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click && e.kind != UiEventKind::Change));
}

#[test]
fn slider_drag_updates_value_clamped() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: vol
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 120] }
    components:
      - slider: { value: 5.0, min: 0.0, max: 10.0 }
  - name: stp
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 200, 300, 220] }
    components:
      - slider: { value: 0.0, min: 0.0, max: 1.0, step: 0.25 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Drag: down посередине → move за правый край → up: value зажат в max,
    // Change на отпускании.
    rt.on_mouse_button(0, true, 200.0, 110.0);
    rt.on_mouse_move(500.0, 110.0);
    rt.on_mouse_button(0, false, 500.0, 110.0);
    assert_eq!(
        rt.get_property("vol.slider.value").unwrap(),
        UiValue::F32(10.0)
    );
    let ev = rt.take_events();
    assert_eq!(ev.len(), 1);
    assert_eq!(ev[0].kind, UiEventKind::Change);
    assert_eq!(ev[0].path, "vol");
    assert_eq!(ev[0].value.as_deref(), Some("10"));
    // Drag влево за край — зажим в min.
    rt.on_mouse_button(0, true, 200.0, 110.0);
    rt.on_mouse_move(-50.0, 110.0);
    rt.on_mouse_button(0, false, -50.0, 110.0);
    assert_eq!(
        rt.get_property("vol.slider.value").unwrap(),
        UiValue::F32(0.0)
    );
    rt.take_events();
    // Квант step: клик на 60% трека (t=0.6) → 0.5 (шаг 0.25).
    rt.on_mouse_button(0, true, 220.0, 210.0);
    rt.on_mouse_button(0, false, 220.0, 210.0);
    assert_eq!(
        rt.get_property("stp.slider.value").unwrap(),
        UiValue::F32(0.5)
    );
    rt.take_events();
    // Клавиатура: фокус (первый интерактивный — vol), стрелка вправо —
    // шаг 1% диапазона = 0.1.
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::ArrowRight);
    let v = match rt.get_property("vol.slider.value").unwrap() {
        UiValue::F32(v) => v,
        other => panic!("жду F32, получил {other:?}"),
    };
    assert!((v - 0.1).abs() < 1e-4, "value после шага: {v}");
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change));
}

#[test]
fn checkbox_slider_property_paths() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: chk
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 20] }
    components:
      - checkbox: {}
  - name: vol
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 30, 100, 50] }
    components:
      - slider: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // bool-путь чекбокса (round-trip).
    rt.set_property("chk.checkbox.checked", UiValue::Bool(true))
        .unwrap();
    assert_eq!(
        rt.get_property("chk.checkbox.checked").unwrap(),
        UiValue::Bool(true)
    );
    rt.set_property("chk.checkbox.text", UiValue::Str("Музыка".into()))
        .unwrap();
    assert_eq!(
        rt.get_property("chk.checkbox.text").unwrap(),
        UiValue::Str("Музыка".into())
    );
    // Числовые пути слайдера.
    rt.set_property("vol.slider.value", UiValue::F32(0.7))
        .unwrap();
    rt.set_property("vol.slider.max", UiValue::F32(2.0))
        .unwrap();
    assert_eq!(
        rt.get_property("vol.slider.value").unwrap(),
        UiValue::F32(0.7)
    );
    assert_eq!(
        rt.get_property("vol.slider.max").unwrap(),
        UiValue::F32(2.0)
    );
    // Тип не тот — ошибка без паники.
    assert!(rt
        .set_property("chk.checkbox.checked", UiValue::F32(1.0))
        .is_err());
    assert!(rt
        .set_property("vol.slider.value", UiValue::Bool(true))
        .is_err());
    assert!(rt.get_property("chk.checkbox.nope").is_err());
}

#[test]
fn text_layout_measures_with_real_font() {
    let mut fonts = CosmicFonts::new();
    fonts.add_font("default", test_font_bytes()).unwrap();
    let l = fonts.layout("default", 16.0, "Hello", None);
    assert_eq!(l.glyphs.len(), 5);
    assert!(l.width > 10.0);
    assert!(l.height > 10.0, "высота строки: {}", l.height);
    let r = fonts.rasterize(l.glyphs[0].cache_key).expect("растр глифа");
    assert!(r.w > 0 && r.h > 0 && r.rgba.len() == (r.w * r.h * 4) as usize);
}

/// Скругление Panel: SDF-плашка четверть-диска. Поле насыщено внутри
/// диска (у нижнего правого угла) и снаружи, переход по диагонали;
/// паддинг продолжает поле (билиней у uv-края не цепляет соседний слот).
#[test]
fn corner_plate_sdf_quarter_disc() {
    let (w, h, rgba) = crate::runtime::corner_plate_rgba();
    assert_eq!((w, h), (68, 68));
    assert_eq!(rgba.len(), (68 * 68 * 4) as usize);
    let px = |x: u32, y: u32| rgba[((y * w + x) * 4) as usize];
    // Центр диска (нижний правый угол плашки) — насыщен 255.
    assert_eq!(px(67, 67), 255);
    // Внешний угол (верхний левый) — пусто 0.
    assert_eq!(px(0, 0), 0);
    // Переход по диагонали: граница окружности проходит рядом с (20, 20).
    let t = px(20, 20);
    assert!((40..=180).contains(&t), "переход на диагонали: {t}");
    assert!(px(30, 30) > 200, "ближе к центру — светлее: {}", px(30, 30));
    assert!(px(10, 10) < 20, "дальше от центра — темнее: {}", px(10, 10));
    // Паддинг (крайние строка/столбец) считается той же формулой: у правого
    // края внизу поле продолжается (не мусор).
    assert_eq!(px(67, 2), px(66, 2), "правый паддинг == поле у края");
    assert!(px(67, 2) > 100, "у дуги в паддинге — переход, не 0");
}

/// Скругление фона Button: фон — 7 квадов (цвет состояния normal),
/// подпись — глифы поверх (не тронуты). 0 — одинарный фон-квад.
#[test]
fn button_corner_radius_rounds_background_only() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: round
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 110, 50] }
    components:
      - button: { text: "OK", corner_radius: 10.0, normal: [0.2, 0.2, 0.25, 1.0] }
  - name: square
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 100, 110, 140] }
    components:
      - button: { text: "OK" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    let normal = [0.2f32, 0.2, 0.25, 1.0];
    // round: 7 фоновых + глифы «OK»; square: 1 фоновый квад + глифы.
    let bg_round: Vec<_> = frame
        .verts
        .iter()
        .filter(|v| v.color == normal && v.pos[1] < 60.0)
        .collect();
    assert_eq!(bg_round.len(), 28, "7 фоновых квадов кнопки");
    assert_eq!(
        bg_round.iter().filter(|v| v.extra[0] > 0.5).count(),
        16,
        "4 угла — MSDF-плашка"
    );
    let bg_square: Vec<_> = frame
        .verts
        .iter()
        .filter(|v| v.color == [0.16, 0.16, 0.19, 1.0])
        .collect();
    assert_eq!(bg_square.len(), 4, "прямая кнопка — одинарный фон");
    // Подпись обеих кнопок на месте (глифы «O»,«K» — белый тинт не тронут).
    let glyphs = frame
        .verts
        .iter()
        .filter(|v| v.color == [1.0, 1.0, 1.0, 1.0] && v.extra[0] <= 0.5)
        .count();
    assert!(glyphs > 8, "глифы подписей: {glyphs}");
}

/// Скругление фона Tooltip: бокс — 7 квадов bg-цвета (после delay hover'а),
/// текст — глифы поверх. Путь tooltip.corner_radius живой.
#[test]
fn tooltip_corner_radius_rounds_box() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: b
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 220, 140] }
    components:
      - button: { text: "B" }
      - tooltip: { text: "Подсказка", delay_ms: 100, corner_radius: 6.0, bg: [0.5, 0.1, 0.1, 1.0] }
"#,
    )
    .unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2, "YAML round-trip с tooltip.corner_radius");
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("b.tooltip.corner_radius").unwrap(),
        UiValue::F32(6.0)
    );
    rt.set_property("b.tooltip.corner_radius", UiValue::F32(9.0))
        .unwrap();
    // Ритм кадров: hover → bake (якорь тултипа ставится в эмите), потом
    // время, потом bake с показом.
    rt.on_mouse_move(150.0, 120.0);
    let _ = rt.bake();
    rt.advance_time(0.2);
    let frame = rt.bake();
    let bg = [0.5f32, 0.1, 0.1, 1.0];
    let box_verts: Vec<_> = frame.verts.iter().filter(|v| v.color == bg).collect();
    assert_eq!(box_verts.len(), 28, "7 фоновых квадов тултипа");
    assert_eq!(
        box_verts.iter().filter(|v| v.extra[0] > 0.5).count(),
        16,
        "4 угла бокса — MSDF-плашка"
    );
    // Глифы текста тултипа идут ПОСЛЕ его фона (поверх). Поиск с
    // ограничением индекса: белый глиф «B» кнопки (opaque-first) раньше.
    let bg_start = frame.verts.iter().position(|v| v.color == bg).unwrap();
    let bg_end = frame.verts.iter().rposition(|v| v.color == bg).unwrap();
    let text_after = frame
        .verts
        .iter()
        .enumerate()
        .skip(bg_end + 1)
        .find(|(_, v)| v.color == [1.0, 1.0, 1.0, 1.0] && v.extra[0] <= 0.5);
    assert!(
        text_after.is_some(),
        "текст тултипа поверх фона (bg {bg_start}..{bg_end})"
    );
}

/// Путь button.corner_radius: round-trip YAML + set/get.
#[test]
fn button_corner_radius_roundtrip_and_property() {
    let src = r#"
version: 1
elements:
  - name: b
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 80, 30] }
    components:
      - button: { text: "Go", corner_radius: 4.0 }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2, "YAML round-trip с button.corner_radius");
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("b.button.corner_radius").unwrap(),
        UiValue::F32(4.0)
    );
    rt.set_property("b.button.corner_radius", UiValue::F32(12.0))
        .unwrap();
    assert_eq!(
        rt.get_property("b.button.corner_radius").unwrap(),
        UiValue::F32(12.0)
    );
}

/// Эмит скруглённой панели: 7 квадов (3 прямых + 4 угла-MSDF), угловой
/// range = r/8, uv плашки зеркалится под каждый угол (плашка — угол
/// нижний-правый), цвет единый. Плашка уходит в атлас первым bake'ом.
#[test]
fn panel_corner_emit_seven_quads_with_mirrored_uv() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: p
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 110, 70] }
    components:
      - panel: { color: [0.1, 0.2, 0.3, 0.9], corner_radius: 16.0 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    // 3 прямых + 4 угла = 7 квадов = 28 вершин; плашка — в дельтах атласа.
    assert_eq!(frame.verts.len(), 28, "7 квадов");
    assert!(!frame.deltas.is_empty(), "плашка угла ушла в атлас");
    let msdf: Vec<_> = frame.verts.iter().filter(|v| v.extra[0] > 0.5).collect();
    let plain: Vec<_> = frame.verts.iter().filter(|v| v.extra[0] <= 0.5).collect();
    assert_eq!(msdf.len(), 16, "4 угла × 4 вершины");
    assert_eq!(plain.len(), 12, "3 прямых квада × 4 вершины");
    assert!(
        msdf.iter().all(|v| (v.extra[1] - 2.0).abs() < 1e-6),
        "range = r/8 = 2.0"
    );
    assert!(
        frame.verts.iter().all(|v| v.color == [0.1, 0.2, 0.3, 0.9]),
        "все квады — цвет панели"
    );
    // Угловой квад по позиции вершины (TL у панели: x 10..26, y 10..26).
    // Квады достаём по индексам кадра — вершины у соседних квадов
    // совпадают по позиции (стык колонны и угла).
    let quad_at = |x0: f32, y0: f32| -> [&crate::UiVertex; 4] {
        for tri in frame.indices.chunks_exact(6) {
            let b = tri[0] as usize;
            let q = [
                &frame.verts[b],
                &frame.verts[b + 1],
                &frame.verts[b + 2],
                &frame.verts[b + 3],
            ];
            if q[0].pos == [x0, y0] {
                return q;
            }
        }
        panic!("квад у ({x0}, {y0}) не найден");
    };
    let tl = quad_at(10.0, 10.0);
    let br = quad_at(94.0, 54.0);
    // v0 = (x0,y0), v1 = (x1,y0), v3 = (x0,y1): норма — u растёт к v1,
    // v растёт к v3.
    let v0 = tl[0];
    let v1 = tl[1];
    let v3 = tl[3];
    assert!(
        v0.uv[0] < v1.uv[0] && v0.uv[1] < v3.uv[1],
        "TL: uv без зеркала"
    );
    let b0 = br[0];
    let b1 = br[1];
    let b3 = br[3];
    assert!(
        b0.uv[0] > b1.uv[0] && b0.uv[1] > b3.uv[1],
        "BR: uv зеркален"
    );
    // Прямые части: средняя колонна — обычный квад (угол по (26, 10)).
    assert!(quad_at(26.0, 10.0).iter().all(|v| v.extra[0] <= 0.5));
    // Второй bake — дельт нет (плашка в кэше слота).
    let frame2 = rt.bake();
    assert!(frame2.deltas.is_empty());
}

/// Радиус зажимается до min(w, h)/2 (CSS border-radius); 0 / отсутствие
/// поля — одинарный квад как прежде.
#[test]
fn panel_corner_radius_clamps_and_zero_is_single_quad() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: big
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 60] }
    components:
      - panel: { corner_radius: 500.0 }
  - name: zero
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 100, 100, 160] }
    components:
      - panel: { corner_radius: 0.0 }
  - name: plain
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 200, 100, 260] }
    components:
      - panel: { color: [1, 0, 0, 1] }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    // big: r=30 (кламп до 60/2) — колонна + 4 угла = 5 квадов (боковины
    // схлопнулись: h−2r = 0); zero + plain: по одинарному кваду.
    assert_eq!(frame.verts.len(), 20 + 4 + 4);
    // TL угол «big» — MSDF-квад 30×30: вершины ровно (0,0),(30,0),(30,30),(0,30).
    let tl = frame
        .indices
        .chunks_exact(6)
        .map(|t| t[0] as usize)
        .find(|&b| frame.verts[b].pos == [0.0, 0.0] && frame.verts[b].extra[0] > 0.5)
        .map(|b| {
            [
                frame.verts[b].pos,
                frame.verts[b + 1].pos,
                frame.verts[b + 2].pos,
                frame.verts[b + 3].pos,
            ]
        });
    assert_eq!(
        tl,
        Some([[0.0, 0.0], [30.0, 0.0], [30.0, 30.0], [0.0, 30.0]]),
        "TL угол big — r=30"
    );
}

/// Сквозной CPU-растр: центр панели непрозрачен, скруглённый угол прозрачен,
/// прямая кромка между углами непрозрачна. Паритет с GPU-путём (та же
/// MSDF-ветка растеризатора).
#[test]
fn panel_corner_cpu_raster_rounds_corners() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: p
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 110, 70] }
    components:
      - panel: { color: [1.0, 0.0, 0.0, 1.0], corner_radius: 16.0 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    let (w, h) = (120u32, 80u32);
    let mut out = vec![0u8; (w * h * 4) as usize];
    crate::render::rasterize(
        &frame,
        rt.atlas().image(),
        rt.atlas().size(),
        &mut out,
        [w, h],
        crate::render::UiView::identity(),
    );
    let px = |x: u32, y: u32| -> [u8; 4] {
        let o = ((y * w + x) * 4) as usize;
        [out[o], out[o + 1], out[o + 2], out[o + 3]]
    };
    // Центр и кромки между углами — красные непрозрачные.
    assert_eq!(px(60, 40), [255, 0, 0, 255], "центр");
    assert_eq!(px(11, 40), [255, 0, 0, 255], "левая кромка между углами");
    assert_eq!(px(60, 11), [255, 0, 0, 255], "верхняя кромка");
    // Скруглённые уголки — прозрачные (угол квада вне диска).
    assert_eq!(px(11, 11)[3], 0, "верхний левый угол срезан");
    assert_eq!(px(108, 11)[3], 0, "верхний правый угол срезан");
    assert_eq!(px(11, 68)[3], 0, "нижний левый угол срезан");
    assert_eq!(px(108, 68)[3], 0, "нижний правый угол срезан");
    // Дуга: пиксель на расстоянии ~r от угла внутри — красный.
    assert!(px(24, 13)[3] > 200, "под дугой — заливка: {:?}", px(24, 13));
}

/// YAML round-trip corner_radius и property-путь panel.corner_radius.
#[test]
fn panel_corner_radius_roundtrip_and_property() {
    let src = r#"
version: 1
elements:
  - name: p
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 50, 50] }
    components:
      - panel: { corner_radius: 8.0 }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2, "YAML round-trip с corner_radius");
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("p.panel.corner_radius").unwrap(),
        UiValue::F32(8.0)
    );
    rt.set_property("p.panel.corner_radius", UiValue::F32(20.0))
        .unwrap();
    assert_eq!(
        rt.get_property("p.panel.corner_radius").unwrap(),
        UiValue::F32(20.0)
    );
}

/// Трекинг (letter-spacing): глиф i линии сдвинут на spacing·i, в ширину
/// входит замыкающий интервал. Кэш различает раскладки по spacing.
#[test]
fn text_letter_spacing_shifts_glyphs_and_widens() {
    let mut fonts = CosmicFonts::new();
    fonts.add_font("default", test_font_bytes()).unwrap();
    let plain = fonts.layout("default", 16.0, "Hello", None);
    let tracked = fonts.layout_tracked("default", 16.0, "Hello", None, 4.0);
    assert_eq!(plain.glyphs.len(), tracked.glyphs.len());
    // Сдвиг каждого глифа ровно spacing·i (носик placement общий у пары).
    for (i, (p, t)) in plain.glyphs.iter().zip(tracked.glyphs.iter()).enumerate() {
        let shift = t.x - p.x;
        assert!(
            (shift - 4.0 * i as f32).abs() < 1e-3,
            "глиф {i}: сдвиг {shift}, ожидалось {}",
            4.0 * i as f32
        );
    }
    // Ширина выросла на spacing·n (интервал после каждого глифа, линия одна).
    let dw = tracked.width - plain.width;
    assert!(
        (dw - 4.0 * plain.glyphs.len() as f32).abs() < 1.0,
        "прирост ширины {dw}, ожидалось ~{}",
        4.0 * plain.glyphs.len() as f32
    );
    // Кэш: повторный вызов — та же раскладка; spacing=0 — прежняя ширина.
    let again = fonts.layout_tracked("default", 16.0, "Hello", None, 4.0);
    assert_eq!(again.width, tracked.width);
    let zero = fonts.layout_tracked("default", 16.0, "Hello", None, 0.0);
    assert_eq!(zero.width, plain.width);
}

/// Свечение текста: при glow alpha>0 квадов вдвое — полупрозрачный дубль
/// проходит ПОД основным (оба в прозрачной группе батчера (порог
/// opaque >= 0.999: основной проход опущен до 0.998), иначе сортировка
/// opaque-first ушла бы дублем поверх). Property-пути letter_spacing/
/// glow живые, YAML round-trip с новыми полями.
#[test]
fn text_glow_duplicate_under_main_and_fields_roundtrip() {
    let src = r#"
version: 1
elements:
  - name: t
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 0, 0] }
    components:
      - text:
          value: "Hi"
          letter_spacing: 2.0
          glow: [1.0, 0.8, 0.2, 0.45]
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2, "YAML round-trip с letter_spacing/glow");

    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("t.text.letter_spacing").unwrap(),
        UiValue::F32(2.0)
    );
    assert_eq!(
        rt.get_property("t.text.glow").unwrap(),
        UiValue::Color([1.0, 0.8, 0.2, 0.45])
    );
    let frame = rt.bake();
    // 2 глифа × 2 прохода × 4 вершины.
    assert_eq!(frame.verts.len(), 2 * 2 * 4, "дубль-свечение удвоило квады");
    let glow: Vec<_> = frame
        .verts
        .iter()
        .filter(|v| (v.color[0] - 1.0).abs() < 1e-6 && (v.color[3] - 0.45).abs() < 1e-6)
        .collect();
    let main: Vec<_> = frame.verts.iter().filter(|v| v.color[3] > 0.9).collect();
    assert_eq!(glow.len(), 8, "свечение: полупрозрачная копия");
    assert_eq!(main.len(), 8, "основной проход");
    // Дубль раньше в потоке вершин (порядок внутри прозрачной группы
    // стабилен — stable sort по opaque).
    let first_glow = frame
        .verts
        .iter()
        .position(|v| (v.color[3] - 0.45).abs() < 1e-6)
        .unwrap();
    let first_main = frame.verts.iter().position(|v| v.color[3] > 0.9).unwrap();
    assert!(first_glow < first_main, "свечение под текстом");
    // Позиции пар совпадают (тот же layout/offset).
    assert_eq!(glow[0].pos, main[0].pos);

    // Выключение свечения (alpha=0) — квады снова одинарные.
    rt.set_property("t.text.glow", UiValue::Color([1.0, 0.8, 0.2, 0.0]))
        .unwrap();
    let frame = rt.bake();
    assert_eq!(frame.verts.len(), 2 * 4);
    // Трекинг через property-путь двигает глифы (правый край растёт:
    // первый глиф по определению трекинга на месте).
    let x0 = frame.verts.iter().map(|v| v.pos[0]).fold(0.0f32, f32::max);
    rt.set_property("t.text.letter_spacing", UiValue::F32(6.0))
        .unwrap();
    let frame = rt.bake();
    let x1 = frame.verts.iter().map(|v| v.pos[0]).fold(0.0f32, f32::max);
    assert!(x1 > x0, "трекинг раздвинул глифы: {x0} → {x1}");
}

/// UI-анимации (Этап 4.3): сэмпл трека (зажим, линейный lerp F32/Color),
/// play/tick/stop, префиксование имён и треков при мерже канваса.
/// seek_anim (2v волна 3, скраббинг таймлайна): сэмпл в произвольный t
/// без событий оси; ▶ с курсора (tick продолжает с seek-позиции);
/// ping_pong-фаза; anim_time.
#[test]
fn ui_anims_seek_scrub() {
    let gui = r#"
version: 1
elements:
  - name: bar
    components:
      - panel: { color: [0, 0, 0, 0] }
animations:
  - name: pulse
    duration: 1.0
    mode: ping_pong
    tracks:
      - path: bar.panel.color
        keys:
          - { t: 0.0, value: [0, 0, 0, 0] }
          - { t: 1.0, value: [0, 0, 0, 1] }
    events:
      - { t: 0.5, name: "mid" }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    let mut rt = runtime_with_font(doc);
    // Скрабб до t=0.25: значение как у тика на 0.25, события НЕ стреляют.
    rt.seek_anim("pulse", 0.25).unwrap();
    assert_eq!(rt.anim_time("pulse"), Some(0.25));
    let alpha = |rt: &UiRuntime| match rt.get_property("bar.panel.color") {
        Ok(crate::UiValue::Color(c)) => c[3],
        other => panic!("color: {other:?}"),
    };
    assert!((alpha(&rt) - 0.25).abs() < 1e-6);
    assert!(rt.take_events().is_empty(), "seek не стреляет событиями");
    // Tick продолжает с seek-позиции: +0.3 → t=0.55 — ping_pong фаза
    // туда (0.55), alpha 0.55; событие mid (t=0.5) пересечено — стреляет.
    rt.tick_anims(0.3);
    assert!((alpha(&rt) - 0.55).abs() < 1e-6);
    assert!(rt
        .take_events()
        .iter()
        .any(|e| e.kind == UiEventKind::AnimEvent && e.path == "mid"));
    // Скрабб за пределы duration: ping_pong — треугольная фаза
    // (t=1.75 → 0.25), once-зажим смотрится в других тестах.
    rt.seek_anim("pulse", 1.75).unwrap();
    assert!(
        (alpha(&rt) - 0.25).abs() < 1e-6,
        "ping_pong t=1.75 → фаза 0.25"
    );
    // Неизвестная анимация — ошибка; anim_time у неактивной — None.
    assert!(rt.seek_anim("nope", 0.0).is_err());
    rt.stop_anim("pulse");
    assert_eq!(rt.anim_time("pulse"), None);
}

/// Transform-пути в set/get_property (2v волна 3): «элемент.transform.
/// offsets.N» — треки таймлайна анимируют позицию/размер.
#[test]
fn transform_property_paths() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: box
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 20, 30, 40] }
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("box.transform.offsets.2"),
        Ok(crate::UiValue::F32(30.0))
    );
    rt.set_property("box.transform.offsets.0", crate::UiValue::F32(111.0))
        .unwrap();
    rt.set_property("box.transform.anchor_min.1", crate::UiValue::F32(0.5))
        .unwrap();
    assert_eq!(
        rt.get_property("box.transform.offsets.0"),
        Ok(crate::UiValue::F32(111.0))
    );
    assert_eq!(
        rt.get_property("box.transform.anchor_min.1"),
        Ok(crate::UiValue::F32(0.5))
    );
    // Ошибки: индекс вне диапазона / не f32 / неизвестное поле.
    assert!(rt
        .set_property("box.transform.offsets.4", crate::UiValue::F32(1.0))
        .is_err());
    assert!(rt
        .set_property("box.transform.offsets.0", crate::UiValue::Str("x".into()))
        .is_err());
    assert!(rt.get_property("box.transform.rotate.0").is_err());
    // stop_all_anims: ▶ + очистка всего (anim_time пустеет).
    let rt2_doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: p
    components:
      - panel: { color: [0, 0, 0, 0] }
animations:
  - name: a
    duration: 1.0
    tracks:
      - path: p.panel.color
        keys:
          - { t: 0.0, value: [0, 0, 0, 0] }
          - { t: 1.0, value: [0, 0, 0, 1] }
"#,
    )
    .unwrap();
    let mut rt2 = runtime_with_font(rt2_doc);
    rt2.play_anim("a").unwrap();
    rt2.tick_anims(0.1);
    assert_eq!(rt2.anim_time("a"), Some(0.1));
    rt2.stop_all_anims();
    assert_eq!(rt2.anim_time("a"), None);
}

#[test]
fn ui_anims_sample_play_and_merge() {
    let gui = r#"
version: 1
elements:
  - name: panel
    components:
      - panel: { color: [0, 0, 0, 0] }
  - name: title
    components:
      - text: { value: "x", size: 10 }
animations:
  - name: fade_in
    duration: 1.0
    tracks:
      - path: panel.panel.color
        keys:
          - { t: 0.0, value: [0, 0, 0, 0] }
          - { t: 1.0, value: [0, 0, 0, 1] }
      - path: title.text.size
        keys:
          - { t: 0.0, value: 10.0 }
          - { t: 0.5, value: 20.0 }
          - { t: 1.0, value: 5.0 }
"#;
    let mut doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    assert_eq!(doc.animations.len(), 1);
    assert_eq!(
        doc.animations[0].tracks.len(),
        2,
        "round-trip YAML анимаций"
    );

    let mut rt = runtime_with_font(doc.clone());
    // Зажим крайними ключами и lerp.
    rt.tick_anims(0.0);
    assert_eq!(
        rt.get_property("title.text.size"),
        Ok(crate::UiValue::F32(10.0))
    );
    // Запуск.
    rt.play_anim("fade_in").unwrap();
    rt.tick_anims(0.25);
    assert!(
        (match rt.get_property("title.text.size") {
            Ok(crate::UiValue::F32(v)) => v,
            other => panic!("size: {other:?}"),
        } - 15.0)
            .abs()
            < 1e-6,
        "lerp f32 по ключам 10→20→5 на t=0.25: 15"
    );
    let color = match rt.get_property("panel.panel.color") {
        Ok(crate::UiValue::Color(c)) => c,
        other => panic!("color: {other:?}"),
    };
    assert!(
        (color[3] - 0.25).abs() < 1e-6,
        "lerp color по альфе на t=0.25: 0.25"
    );
    // Доигрывание: после duration анимация снята, значение — финальный ключ.
    rt.tick_anims(0.8);
    assert_eq!(
        rt.get_property("title.text.size"),
        Ok(crate::UiValue::F32(5.0)),
        "финальный ключ"
    );
    assert!(
        rt.play_anim("fade_in").is_ok(),
        "рестарт после завершения — снова доступна"
    );
    rt.stop_anim("fade_in");
    assert!(
        rt.play_anim("no_such").is_err(),
        "неизвестная анимация — Err"
    );

    // Мерж: имя и треки получают префикс `#<id>/`.
    let mut mega = UiDocument {
        version: 1,
        params: Vec::new(),
        elements: Vec::new(),
        animations: Vec::new(),
    };
    mega.append_prefixed("#7/", &doc).unwrap();
    let anim = mega
        .animations
        .iter()
        .find(|a| a.name == "#7/fade_in")
        .expect("префикс имени");
    assert!(
        anim.tracks.iter().any(|t| t.path == "#7/panel.panel.color"),
        "префикс путей треков"
    );
    // Играет под префиксным именем и пишет по префиксному пути.
    let mut rt = runtime_with_font(mega);
    rt.play_anim("#7/fade_in").unwrap();
    rt.tick_anims(0.5);
    assert_eq!(
        rt.get_property("#7/title.text.size"),
        Ok(crate::UiValue::F32(20.0)),
        "сэмпл по префиксному пути"
    );
}

/// Клавиатурная навигация фокусом (Этап 4.4): Tab/стрелки двигают фокус
/// по кнопкам (цикл по порядку документа), Enter/Space активируют
/// (событие Click), мышь снимает фокус.
#[test]
fn keyboard_focus_navigates_and_activates() {
    let mut rt = runtime_with_font(doc_vbox());
    // Две кнопки в документ (после VBox-корня и точечных a/b).
    rt.doc_mut().add_element(None, "ok");
    rt.doc_mut().add_element(None, "cancel");
    for el in rt.doc_mut().elements.iter_mut() {
        if el.name == "ok" || el.name == "cancel" {
            el.components.push(Component::Button(Button::default()));
        }
    }
    rt.set_viewport([800.0, 600.0]);

    // Первая Tab — фокус на первой кнопке по порядку документа.
    assert!(rt.on_key(crate::UiNavKey::Tab));
    rt.on_key(crate::UiNavKey::Enter);
    let ev = rt.take_events();
    assert!(
        ev.iter()
            .any(|e| e.kind == UiEventKind::Click && e.path == "ok"),
        "Enter на фокусе — Click по первой кнопке: {ev:?}"
    );
    // Следующая Tab — вторая кнопка; BackTab — обратно (цикл).
    rt.on_key(crate::UiNavKey::Tab);
    rt.on_key(crate::UiNavKey::Space);
    let ev = rt.take_events();
    assert!(
        ev.iter()
            .any(|e| e.kind == UiEventKind::Click && e.path == "cancel"),
        "Space активирует вторую кнопку: {ev:?}"
    );
    rt.on_key(crate::UiNavKey::BackTab);
    rt.on_key(crate::UiNavKey::Enter);
    let ev = rt.take_events();
    assert!(
        ev.iter()
            .any(|e| e.kind == UiEventKind::Click && e.path == "ok"),
        "BackTab вернул фокус на первую: {ev:?}"
    );
    // Стрелки тоже двигают; мышь снимает фокус (hover важнее).
    rt.on_key(crate::UiNavKey::ArrowRight);
    assert!(rt.has_focus());
    rt.on_mouse_move(1.0, 1.0);
    assert!(!rt.has_focus(), "движение мыши сняло фокус");
    // Enter без фокуса — Click не создаётся (hover-событие мыши тут ни при чём).
    rt.take_events();
    rt.on_key(crate::UiNavKey::Enter);
    let ev = rt.take_events();
    assert!(
        !ev.iter().any(|e| e.kind == UiEventKind::Click),
        "активация без фокуса молчит: {ev:?}"
    );
    assert!(rt.has_focusable());
}

/// Режимы проигрывания (Этап 4.5): once снимается с активных, loop крутит
/// по модулю duration, ping_pong разворачивается туда-обратно.
#[test]
fn ui_anim_play_modes() {
    let gui = r#"
version: 1
elements:
  - name: spinner
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - progress_bar: { value: 0.0 }
animations:
  - name: spin
    duration: 1.0
    mode: loop
    tracks:
      - path: spinner.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
  - name: pulse
    duration: 1.0
    mode: ping_pong
    tracks:
      - path: spinner.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    assert_eq!(doc.animations[0].mode, crate::AnimPlayMode::Loop);
    assert_eq!(doc.animations[1].mode, crate::AnimPlayMode::PingPong);
    let mut rt = runtime_with_font(doc);

    // loop: t=1.4 → фаза 0.4.
    rt.play_anim("spin").unwrap();
    rt.tick_anims(1.4);
    let v = match rt.get_property("spinner.progress_bar.value") {
        Ok(crate::UiValue::F32(v)) => v,
        other => panic!("loop: {other:?}"),
    };
    assert!(
        (v - 0.4).abs() < 1e-5,
        "loop: время по модулю duration — фаза 0.4: {v}"
    );
    // Циклическая анимация осталась активной (рестарт невозможен без stop —
    // play_anim на играющей loop просто сбрасывает время; это ок).
    rt.stop_anim("spin");

    // ping_pong: t=1.5 → обратная фаза 0.5; t=2.5 → фаза 0.5 (второй проход).
    rt.play_anim("pulse").unwrap();
    rt.tick_anims(1.5);
    let v = match rt.get_property("spinner.progress_bar.value") {
        Ok(crate::UiValue::F32(v)) => v,
        other => panic!("pingpong 1.5: {other:?}"),
    };
    assert!(
        (v - 0.5).abs() < 1e-5,
        "ping_pong на t=1.5 разворачивается: фаза 0.5: {v}"
    );
    rt.tick_anims(1.0); // суммарно 2.5 → цикл 2.0 → обратный проход 0.5
    let v = match rt.get_property("spinner.progress_bar.value") {
        Ok(crate::UiValue::F32(v)) => v,
        other => panic!("pingpong 2.5: {other:?}"),
    };
    assert!(
        (v - 0.5).abs() < 1e-5,
        "ping_pong на t=2.5 — второй проход, фаза 0.5: {v}"
    );
    // once (без mode) — прежнее поведение: финальный ключ, анимация снята.
    rt.doc_mut().animations[0].mode = crate::AnimPlayMode::Once;
    rt.play_anim("spin").unwrap();
    rt.tick_anims(5.0);
    assert_eq!(
        rt.get_property("spinner.progress_bar.value"),
        Ok(crate::UiValue::F32(1.0)),
        "once — зажим финальным ключом"
    );
    rt.play_anim("spin").unwrap();
}

/// Easing сегментов (Этап 4.6): ease_out выше линейной в начале сегмента,
/// step держит значение прежнего ключа до следующего.
#[test]
fn ui_anim_easing_shapes_interpolation() {
    let gui = r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - progress_bar: { value: 0.0 }
animations:
  - name: out
    duration: 1.0
    tracks:
      - path: bar.progress_bar.value
        keys:
          - { t: 0.0, value: 0.0, ease: ease_out }
          - { t: 1.0, value: 1.0 }
  - name: steps
    duration: 1.0
    tracks:
      - path: bar.progress_bar.value
        keys:
          - { t: 0.0, value: 0.0, ease: step }
          - { t: 1.0, value: 1.0 }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    assert_eq!(
        doc.animations[0].tracks[0].keys[0].ease,
        crate::AnimEase::EaseOut
    );
    let mut rt = runtime_with_font(doc);
    let read = |rt: &UiRuntime| -> f32 {
        match rt.get_property("bar.progress_bar.value") {
            Ok(crate::UiValue::F32(v)) => v,
            other => panic!("value: {other:?}"),
        }
    };
    rt.play_anim("out").unwrap();
    rt.tick_anims(0.25);
    let v = read(&rt);
    assert!(
        v > 0.4 && v < 0.45,
        "ease_out на четверти сегмента далеко впереди линейной: {v}"
    );
    rt.stop_anim("out");
    rt.play_anim("steps").unwrap();
    rt.tick_anims(0.9);
    assert_eq!(read(&rt), 0.0, "step держит прежний ключ до следующего");
    rt.tick_anims(0.2); // за t=1.0
    assert_eq!(read(&rt), 1.0, "после ключа — новое значение");
}

/// События по оси анимации (Этап 4.6): once стреляет при проходе времени,
/// loop — каждый цикл, ping_pong — на обратном проходе тоже. Событие —
/// UiEventKind::AnimEvent, path = имя события, value = имя анимации.
#[test]
fn ui_anim_events_fire_on_axis() {
    let gui = r#"
version: 1
elements:
  - name: bar
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 40] }
    components:
      - progress_bar: { value: 0.0 }
animations:
  - name: once_anim
    duration: 1.0
    events: [{ t: 0.5, name: "hit" }]
    tracks:
      - path: bar.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
  - name: loop_anim
    duration: 1.0
    mode: loop
    events: [{ t: 0.5, name: "tick" }]
    tracks:
      - path: bar.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
  - name: pp_anim
    duration: 1.0
    mode: ping_pong
    events: [{ t: 0.5, name: "swing" }]
    tracks:
      - path: bar.progress_bar.value
        keys: [{ t: 0.0, value: 0.0 }, { t: 1.0, value: 1.0 }]
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    let mut rt = runtime_with_font(doc);

    // once: событие на t=0.5 — один раз.
    rt.play_anim("once_anim").unwrap();
    rt.tick_anims(0.4);
    assert!(rt.take_events().is_empty(), "до t=0.5 — тишина");
    rt.tick_anims(0.2); // 0.4 → 0.6 — проход
    let ev = rt.take_events();
    assert_eq!(ev.len(), 1, "одно событие за проход: {ev:?}");
    assert_eq!(ev[0].kind, UiEventKind::AnimEvent);
    assert_eq!(ev[0].path, "hit");
    assert_eq!(ev[0].value.as_deref(), Some("once_anim"));
    rt.tick_anims(0.5);
    assert!(rt.take_events().is_empty(), "once — событие не повторяется");

    // loop: каждый цикл. 1.4 → 1.6 — проход 0.5 второго круга.
    rt.play_anim("loop_anim").unwrap();
    rt.tick_anims(1.6);
    let ev = rt.take_events();
    assert!(
        ev.iter().any(|e| e.path == "tick"),
        "loop стреляет каждый цикл: {ev:?}"
    );

    // ping_pong: на обратном проходе тоже (t=1.5 — фаза 0.5 в обратную).
    rt.play_anim("pp_anim").unwrap();
    rt.tick_anims(1.5);
    let ev = rt.take_events();
    assert!(
        ev.iter().any(|e| e.path == "swing"),
        "ping_pong стреляет на обратном проходе: {ev:?}"
    );
}

/// Image (Этап 4.7): round-trip сериализации, точечный замер в натуральный
/// размер слота, квад с UV слота и тинтом; без загрузки квад не печётся.
#[test]
fn image_component_roundtrip_and_quad_uv() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: pic
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 0, 0] }
    components:
      - image: { texture: "ui/icon.png", color: [1, 0, 0, 1] }
"#,
    )
    .unwrap();
    // Round-trip новых компонентов.
    let yaml = serde_yaml_ng::to_string(&doc).unwrap();
    let back: UiDocument = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(doc, back);

    let mut rt = runtime_with_font(doc);
    // Слот не загружен — квада нет (раскладка меряет 0×0, walk пропускает).
    assert!(rt.bake().verts.is_empty());
    rt.atlas_mut()
        .image_slot("ui/icon.png", 8, 6, vec![255u8; 8 * 6 * 4]);
    // Поздняя загрузка: раскладка уже считалась без слота — пересчитать
    // (в app слоты грузятся rebuild_ui ДО первого bake, invalidate не нужен).
    rt.invalidate();
    let frame = rt.bake();
    assert_eq!(frame.verts.len(), 4, "один квад картинки");
    // UV квада — слот натурального размера (8×6 в атласе 2048²): уникальные
    // грани по каждой оси различаются ровно на размер слота.
    let s = 1.0 / UiRuntime::ATLAS_SIZE as f32;
    let us: std::collections::BTreeSet<i32> = frame
        .verts
        .iter()
        .map(|v| (v.uv[0] * 1e6).round() as i32)
        .collect();
    let vs: std::collections::BTreeSet<i32> = frame
        .verts
        .iter()
        .map(|v| (v.uv[1] * 1e6).round() as i32)
        .collect();
    assert_eq!(us.len(), 2);
    assert_eq!(vs.len(), 2);
    let span = |set: &std::collections::BTreeSet<i32>| {
        (*set.iter().next_back().unwrap() - *set.iter().next().unwrap()) as f32 / 1e6
    };
    assert!((span(&us) - 8.0 * s).abs() < 2e-6, "ширина UV = слот");
    assert!((span(&vs) - 6.0 * s).abs() < 2e-6, "высота UV = слот");
    for v in &frame.verts {
        assert_eq!(v.color, [1.0, 0.0, 0.0, 1.0], "тинт из компонента");
    }
    // Measure: пустые offsets (w=h=0) → auto-size в натуральный размер слота.
    let idx = rt.doc().find("pic").unwrap();
    let rect = rt.layout_rect(idx).unwrap();
    assert_eq!(
        [rect.x, rect.y, rect.w, rect.h],
        [10.0, 10.0, 8.0, 6.0],
        "точечный Image меряется в натуральный размер картинки"
    );
}

/// NineSlice (Этап 4.7): сетка 3×3 с insets — углы 1:1 в px, UV по сетке.
#[test]
fn nine_slice_bakes_nine_quads_with_inset_uvs() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: frame
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 100, 60] }
    components:
      - nine_slice: { texture: "ui/f.png", insets: [10, 8, 10, 8] }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.atlas_mut()
        .image_slot("ui/f.png", 30, 20, vec![200u8; 30 * 20 * 4]);
    let frame = rt.bake();
    assert_eq!(frame.verts.len(), 36, "9 квадов сетки");
    assert_eq!(frame.indices.len(), 54);
    // Dest-сетка: колонки {0,10,90,100}, строки {0,8,52,60}.
    let xs: std::collections::BTreeSet<i32> = frame.verts.iter().map(|v| v.pos[0] as i32).collect();
    assert_eq!(xs, [0, 10, 90, 100].into_iter().collect());
    let ys: std::collections::BTreeSet<i32> = frame.verts.iter().map(|v| v.pos[1] as i32).collect();
    assert_eq!(ys, [0, 8, 52, 60].into_iter().collect());
    // UV: 4 уникальные грани по каждой оси (сетка 3×3 внутри слота).
    let us: std::collections::BTreeSet<i32> = frame
        .verts
        .iter()
        .map(|v| (v.uv[0] * 1e6).round() as i32)
        .collect();
    assert_eq!(us.len(), 4);
    let vs: std::collections::BTreeSet<i32> = frame
        .verts
        .iter()
        .map(|v| (v.uv[1] * 1e6).round() as i32)
        .collect();
    assert_eq!(vs.len(), 4);
}

/// Insets, не влезающие в rect по сумме, сжимаются пропорционально —
/// углы не налезают друг на друга.
#[test]
fn nine_slice_insets_shrink_to_fit() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: s
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 12, 12] }
    components:
      - nine_slice: { texture: "ui/s.png", insets: [10, 10, 10, 10] }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.atlas_mut()
        .image_slot("ui/s.png", 40, 40, vec![128u8; 40 * 40 * 4]);
    let frame = rt.bake();
    // 10+10 > 12 → кромки по 6, центр 0. Грани: {0, 6, 6, 12}.
    let xs: std::collections::BTreeSet<i32> = frame.verts.iter().map(|v| v.pos[0] as i32).collect();
    assert_eq!(xs, [0, 6, 12].into_iter().collect(), "центр схлопнулся");
}

/// Damage-skip (Этап 4.11): повторный bake без мутаций — changed=false
/// (пасс пропускает upload и Clear); мутации (свойство, ввод, анимации,
/// invalidate) ставят changed.
#[test]
fn bake_reports_changed_only_on_mutations() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: b
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 110, 60] }
    components:
      - button: { text: "Ok" }
  - name: t
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 80, 0, 0] }
    components:
      - text: { value: "x" }
animations:
  - name: fade
    duration: 1.0
    tracks:
      - path: t.text.color
        keys: [{ t: 0.0, value: [1, 1, 1, 1] }, { t: 1.0, value: [0, 0, 0, 1] }]
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Первый bake всегда changed (свежий рантайм).
    assert!(rt.bake().changed, "первый bake — changed");
    // Повтор без мутаций — не changed.
    assert!(!rt.bake().changed, "два bake подряд — второй unchanged");
    // set_property — changed.
    rt.set_property("t.text.value", UiValue::Str("y".into()))
        .unwrap();
    assert!(rt.bake().changed, "set_property — changed");
    assert!(!rt.bake().changed, "и снова стабилен");
    // Ввод (hover) — changed.
    rt.on_mouse_move(20.0, 20.0);
    assert!(rt.bake().changed, "hover — changed");
    // Анимации: play и каждый тик — changed; стоп — changed; затем стабилен.
    rt.play_anim("fade").unwrap();
    assert!(rt.bake().changed, "play_anim — changed");
    rt.tick_anims(1.0 / 60.0);
    assert!(rt.bake().changed, "тик анимации — changed");
    rt.tick_anims(1.0 / 60.0);
    assert!(rt.bake().changed, "тик анимации — changed");
    rt.stop_anim("fade");
    assert!(rt.bake().changed, "stop_anim — changed");
    assert!(!rt.bake().changed, "после стопа — стабилен");
    // Клавиатурная навигация — changed.
    rt.on_key(UiNavKey::Tab);
    assert!(rt.bake().changed, "навигация — changed");
}

// ─── Новые виджеты (волна 11-18): ScrollView, RadioButton, Tabs ────────────

#[test]
fn scroll_view_wheel_scrolls_clamps_and_clips() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 260] }
    components:
      - scroll_view: { wheel_step: 50.0 }
  - name: row1
    parent: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 80] }
    components:
      - panel: {}
  - name: row2
    parent: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 80, 200, 160] }
    components:
      - panel: {}
  - name: row3
    parent: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 160, 200, 240] }
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Контент 240 px высотой, вид 160 → max scroll 80.
    assert!(rt.on_mouse_wheel(0.0, -1.0, 150.0, 150.0));
    assert_eq!(
        rt.get_property("scroll.scroll_view.scroll_y").unwrap(),
        UiValue::F32(50.0)
    );
    rt.on_mouse_wheel(0.0, -1.0, 150.0, 150.0);
    assert_eq!(
        rt.get_property("scroll.scroll_view.scroll_y").unwrap(),
        UiValue::F32(80.0)
    );
    // Дальше — зажим, колесо всё равно съедено (зона под курсором).
    rt.on_mouse_wheel(0.0, -1.0, 150.0, 150.0);
    assert_eq!(
        rt.get_property("scroll.scroll_view.scroll_y").unwrap(),
        UiValue::F32(80.0)
    );
    // Назад.
    rt.on_mouse_wheel(0.0, 1.0, 150.0, 150.0);
    assert_eq!(
        rt.get_property("scroll.scroll_view.scroll_y").unwrap(),
        UiValue::F32(30.0)
    );
    // Мимо зоны — не съедено.
    assert!(!rt.on_mouse_wheel(0.0, -1.0, 10.0, 10.0));
    // Клип: после скролла 30 row1 уехал вверх на 30 — его низ (80−30=50)
    // всё ещё в зоне (100..260); проверим хит дочерней кнопкой за пределами
    // видимой части — clip-цепь ScrollView отсекает.
    rt.set_property("scroll.scroll_view.scroll_y", UiValue::F32(80.0))
        .unwrap();
    // row1 теперь в y 20..60 (экранные 100..100+80−80=100? view y=100..260;
    // row1 y = 100+0−80 = 20 — вне зоны) — клик по его координатам мимо.
    // Сам факт: клип через clip_chain — проверяем через element_at не нужно,
    // главное что scroll зажался и bake не паникует.
    let frame = rt.bake();
    assert!(!frame.verts.is_empty());
}

#[test]
fn scroll_view_hit_respects_clip() {
    // Кнопка под клипом ScrollView не кликабельна вне видимой части.
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 200] }
    components:
      - scroll_view: { scroll_y: 60.0 }
  - name: btn
    parent: scroll
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 120, 180, 160] }
    components:
      - button: { text: "X" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Контент 160, вид 100 → max scroll 60; scroll_y=60 не зажат.
    // Кнопка в контенте y 120..160; после сдвига на −60 экранные
    // 160..200 — внутри view (100..200): кликабельна.
    rt.on_mouse_move(150.0, 180.0);
    rt.on_mouse_button(0, true, 150.0, 180.0);
    rt.on_mouse_button(0, false, 150.0, 180.0);
    assert!(rt
        .take_events()
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "btn"));
    // scroll_y=0: кнопка y 220..260, view 100..200 — клип отсекает.
    rt.set_property("scroll.scroll_view.scroll_y", UiValue::F32(0.0))
        .unwrap();
    rt.on_mouse_move(150.0, 240.0);
    rt.on_mouse_button(0, true, 150.0, 240.0);
    rt.on_mouse_button(0, false, 150.0, 240.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click));
}

#[test]
fn radio_button_group_exclusive_and_emits() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: r1
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 280, 124] }
    components:
      - radio_button: { text: "Лёгкий", group: "diff" }
  - name: r2
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 130, 280, 154] }
    components:
      - radio_button: { text: "Сложный", group: "diff", checked: true }
  - name: solo
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 160, 280, 184] }
    components:
      - radio_button: { text: "Одиночная", group: "" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Клик по r1: r1 включён, r2 снят, Change("true") раньше Click.
    rt.on_mouse_move(150.0, 112.0);
    rt.on_mouse_button(0, true, 150.0, 112.0);
    rt.on_mouse_button(0, false, 150.0, 112.0);
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change
        && e.path == "r1"
        && e.value.as_deref() == Some("true")));
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "r1"));
    assert_eq!(
        rt.get_property("r1.radio_button.checked").unwrap(),
        UiValue::Bool(true)
    );
    assert_eq!(
        rt.get_property("r2.radio_button.checked").unwrap(),
        UiValue::Bool(false)
    );
    // Одиночная группа (пустая) не тронута.
    assert_eq!(
        rt.get_property("solo.radio_button.checked").unwrap(),
        UiValue::Bool(false)
    );
    // Клавиатура: Tab (первый интерактивный — r1) + Enter → включён и так —
    // Change нет, Click есть. Снимем вручную и включим с клавиатуры.
    rt.set_property("r1.radio_button.checked", UiValue::Bool(false))
        .unwrap();
    rt.set_property("r2.radio_button.checked", UiValue::Bool(true))
        .unwrap();
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::Enter);
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.path == "r1"));
    assert_eq!(
        rt.get_property("r1.radio_button.checked").unwrap(),
        UiValue::Bool(true)
    );
    assert_eq!(
        rt.get_property("r2.radio_button.checked").unwrap(),
        UiValue::Bool(false)
    );
    // Пути свойств.
    rt.set_property("r1.radio_button.group", UiValue::Str("mode".into()))
        .unwrap();
    assert_eq!(
        rt.get_property("r1.radio_button.group").unwrap(),
        UiValue::Str("mode".into())
    );
    assert!(rt
        .set_property("r1.radio_button.checked", UiValue::F32(1.0))
        .is_err());
}

#[test]
fn tabs_click_and_keyboard_switch_active() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: tabs
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 400, 300] }
    components:
      - tabs: { labels: ["Оружие", "Броня", "Квесты"], header_height: 30.0 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Клик по середине второй вкладки (ширина вкладки 100).
    rt.on_mouse_move(250.0, 110.0);
    rt.on_mouse_button(0, true, 250.0, 110.0);
    rt.on_mouse_button(0, false, 250.0, 110.0);
    assert_eq!(
        rt.get_property("tabs.tabs.active").unwrap(),
        UiValue::F32(1.0)
    );
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change
        && e.path == "tabs"
        && e.value.as_deref() == Some("1")));
    // Клик ниже полосы заголовков (y=200) — не переключает и не кликает.
    rt.on_mouse_button(0, true, 250.0, 200.0);
    rt.on_mouse_button(0, false, 250.0, 200.0);
    let ev = rt.take_events();
    assert!(ev.iter().all(|e| e.kind != UiEventKind::Click));
    assert_eq!(
        rt.get_property("tabs.tabs.active").unwrap(),
        UiValue::F32(1.0)
    );
    // Клавиатура: фокус на tabs, стрелка вправо - вкладка 2, Change "2";
    // Enter циклит по кругу на 0.
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::ArrowRight);
    assert_eq!(
        rt.get_property("tabs.tabs.active").unwrap(),
        UiValue::F32(2.0)
    );
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("2")));
    rt.on_key(UiNavKey::Enter);
    assert_eq!(
        rt.get_property("tabs.tabs.active").unwrap(),
        UiValue::F32(0.0)
    );
    // active из графа: числом, зажим к последней вкладке при раскладке.
    rt.set_property("tabs.tabs.active", UiValue::F32(99.0))
        .unwrap();
    rt.on_mouse_move(50.0, 50.0); // любой ввод дёргает ensure_layout
    assert_eq!(
        rt.get_property("tabs.tabs.active").unwrap(),
        UiValue::F32(2.0)
    );
}

#[test]
fn new_widgets_serde_round_trip() {
    let src = r#"
version: 1
elements:
  - name: a
    components:
      - scroll_view: { scroll_y: 12.5, wheel_step: 20.0, bar_width: 4.0, fit_parent_height: true }
  - name: b
    components:
      - radio_button: { text: "Да", group: "g", checked: true, box_size: 14.0 }
  - name: c
    components:
      - tabs: { labels: ["Один", "Два"], active: 1, header_height: 24.0 }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2);
    // Неизвестный компонент — ошибка.
    assert!(serde_yaml_ng::from_str::<UiDocument>(
        "version: 1\nelements:\n  - name: x\n    components:\n      - nope: {}\n"
    )
    .is_err());
}

// --- LayoutBox::Grid (волна 11-18) -------------------------------------------

#[test]
fn layout_box_grid_places_cells() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 300, 200] }
    components:
      - layout_box: { kind: grid, columns: 2, spacing: 10.0, padding: [4.0, 4.0, 4.0, 4.0] }
  - name: a
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 0, 0] }
    components:
      - panel: {}
  - name: b
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 0, 0] }
    components:
      - panel: {}
  - name: c
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 0, 0] }
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Зона: 300x200 минус padding 4 с каждой стороны = 292x192.
    // spacing 10: ячейки (292−10)/2=141 x (192−10)/2=91, шаг 151/101.
    let mut rect = |name: &str| {
        let idx = rt.doc().find(name).unwrap();
        rt.layout_rect(idx).unwrap()
    };
    let a = rect("a");
    let b = rect("b");
    let c = rect("c");
    // Дети без explicit/measured размера занимают всю ячейку.
    assert_eq!((a.x, a.y, a.w, a.h), (4.0, 4.0, 141.0, 91.0));
    assert_eq!((b.x, b.y), (4.0 + 151.0, 4.0));
    assert_eq!((c.x, c.y), (4.0, 4.0 + 101.0));
}

#[test]
fn layout_box_grid_auto_columns_and_row_height() {
    // 4 ребёнка, columns 0 → авто ceil(√4) = 2; row_height фиксированная.
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 200, 200] }
    components:
      - layout_box:
          kind: grid
          row_height: 50.0
  - name: a
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 30, 30] }
    components:
      - panel: {}
  - name: b
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 30, 30] }
    components:
      - panel: {}
  - name: c
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 30, 30] }
    components:
      - panel: {}
  - name: d
    parent: grid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 30, 30] }
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let mut rect = |name: &str| {
        let idx = rt.doc().find(name).unwrap();
        rt.layout_rect(idx).unwrap()
    };
    // Ячейки 100x50; explicit размер 30x30 сохраняется.
    assert_eq!(
        (rect("a").x, rect("a").y, rect("a").w, rect("a").h),
        (0.0, 0.0, 30.0, 30.0)
    );
    assert_eq!((rect("b").x, rect("b").y), (100.0, 0.0));
    assert_eq!((rect("c").x, rect("c").y), (0.0, 50.0));
    assert_eq!((rect("d").x, rect("d").y), (100.0, 50.0));
    // Авто-размер точечного Grid: content берётся из measure (explicit
    // offsets в контент не входят — как у прочих контейнеров), поэтому
    // дети — кнопки (меряются 24x14 с пустой подписью). 2 кнопки → авто
    // ceil(√2)=2 колонки, 1 строка: 48 x 50 (row_height фиксированная).
    let gui = r#"
version: 1
elements:
  - name: g
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 0, 0] }
    components:
      - layout_box: { kind: grid, row_height: 50.0 }
  - name: a
    parent: g
    components:
      - button: {}
  - name: b
    parent: g
    components:
      - button: {}
"#;
    let doc2: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    let mut rt2 = runtime_with_font(doc2);
    let idx = rt2.doc().find("g").unwrap();
    let r = rt2.layout_rect(idx).unwrap();
    assert_eq!((r.w, r.h), (48.0, 50.0));
}

#[test]
fn layout_box_grid_serde_round_trip() {
    // Grid-поля пишутся только когда заданы; старые документы без них читаются.
    let src = r#"
version: 1
elements:
  - name: g
    components:
      - layout_box: { kind: grid, columns: 3, row_height: 64.0, spacing: 4.0 }
  - name: v
    components:
      - layout_box: {}
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    assert!(out.contains("columns: 3"), "явные колонки пишутся: {out}");
    assert!(
        out.contains("row_height: 64"),
        "явная высота пишется: {out}"
    );
    // Заданные-дефолтом поля не пишутся (старые документы чистые).
    assert!(!out.contains("row_height: null"), "None не пишется: {out}");
    assert!(!out.contains("columns: 0"), "0 колонок не пишется: {out}");
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2);
}

// --- duplicate_subtree (дизайнер, волна 11-18) -------------------------------

#[test]
fn duplicate_subtree_copies_with_unique_names() {
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
    components:
      - panel: {}
  - name: panel_a
    parent: root
    components:
      - panel: {}
  - name: panel_b
    parent: panel_a
    components:
      - panel: {}
"#,
    )
    .unwrap();
    let fresh = doc.duplicate_subtree("panel_a").unwrap();
    assert_eq!(fresh, "panel_a_2");
    // Дубликат: тот же родитель, ребёнок скопирован с новым именем.
    let a2 = doc.find("panel_a_2").unwrap();
    assert_eq!(doc.elements[a2].parent.as_deref(), Some("root"));
    let child = doc
        .elements
        .iter()
        .find(|e| e.parent.as_deref() == Some("panel_a_2"))
        .expect("ребёнок копии");
    assert_ne!(child.name, "panel_b");
    assert!(child.name.starts_with("panel_b"));
    // Повторный дубликат того же узла — следующее свободное имя.
    let fresh2 = doc.duplicate_subtree("panel_a").unwrap();
    assert_eq!(fresh2, "panel_a_3");
    // Исходники не тронуты, корень на месте.
    assert!(doc.find("panel_a").is_some());
    assert!(doc.find("root").is_some());
    assert!(doc.duplicate_subtree("ghost").is_none());
}

// --- TextInput / Dropdown (волна 11-18, вторая часть) ------------------------

#[test]
fn text_input_type_edit_and_commit() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: inp
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 132] }
    components:
      - text_input: {}
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 200, 200, 232] }
    components:
      - button: { text: "X" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Клик по полю начинает редактирование; текст вставляется на каретку.
    rt.on_mouse_move(150.0, 116.0);
    rt.on_mouse_button(0, true, 150.0, 116.0);
    rt.on_mouse_button(0, false, 150.0, 116.0);
    assert!(rt.has_text_edit());
    assert!(rt.on_text_input("привет"));
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("привет".into())
    );
    // Без редактирования on_text_input ничего не съедает.
    // Home + Backspace у начала — тишина; Delete удаляет «п».
    rt.on_key(UiNavKey::Home);
    rt.on_key(UiNavKey::Backspace);
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("привет".into())
    );
    rt.on_key(UiNavKey::Delete);
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("ривет".into())
    );
    // End + Backspace удаляет «т».
    rt.on_key(UiNavKey::End);
    rt.on_key(UiNavKey::Backspace);
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("риве".into())
    );
    // Пробел вставляется (не Click).
    rt.on_key(UiNavKey::Space);
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("риве ".into())
    );
    // Enter — коммит Change + blur; повторный Enter/текст мимо поля.
    rt.on_key(UiNavKey::Enter);
    assert!(!rt.has_text_edit());
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change
        && e.path == "inp"
        && e.value.as_deref() == Some("риве ")));
    assert!(!rt.on_text_input("x"));
    // Повторный вход: значение не менялось с прошлого фокуса — blur без
    // Change (клик мимо по кнопке).
    rt.on_mouse_move(150.0, 116.0);
    rt.on_mouse_button(0, true, 150.0, 116.0);
    rt.on_mouse_button(0, false, 150.0, 116.0);
    assert!(rt.on_text_input("!"));
    rt.take_events();
    rt.on_mouse_move(150.0, 216.0);
    rt.on_mouse_button(0, true, 150.0, 216.0); // down по кнопке: blur поля
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("риве !")));
    // Tab из поля: коммит (если изменилось) + переход фокуса.
    rt.on_mouse_button(0, false, 150.0, 216.0);
    rt.on_mouse_move(150.0, 116.0);
    rt.on_mouse_button(0, true, 150.0, 116.0);
    rt.on_mouse_button(0, false, 150.0, 116.0);
    rt.take_events();
    rt.on_key(UiNavKey::Tab);
    assert!(!rt.has_text_edit());
    let ev = rt.take_events();
    assert!(
        ev.iter().all(|e| e.kind != UiEventKind::Change),
        "значение не менялось — Change нет"
    );
}

#[test]
fn text_input_caret_from_click_inserts_mid() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: inp
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [0, 0, 300, 32] }
    components:
      - text_input: { value: "abcd" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Позиция клика из самой раскладки (метрики шрифта не хардкодим):
    // сразу за вторым глифом ('b') — каретка перед 'c', вставка "abXcd".
    let click_x = {
        let layout = rt.fonts_mut().layout("default", 16.0, "abcd", None);
        let g = layout.glyphs[1]; // 'b'
        8.0 + g.x + g.w + 0.5 // TEXT_PAD_X + край глифа
    };
    rt.on_mouse_move(click_x, 16.0);
    rt.on_mouse_button(0, true, click_x, 16.0);
    rt.on_mouse_button(0, false, click_x, 16.0);
    assert!(rt.on_text_input("X"));
    assert_eq!(
        rt.get_property("inp.text_input.value").unwrap(),
        UiValue::Str("abXcd".into())
    );
}

#[test]
fn dropdown_open_select_close() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: dd
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 126] }
    components:
      - dropdown: { options: ["Меч", "Лук", "Посох"], row_height: 26.0 }
  - name: below
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 300, 200, 332] }
    components:
      - button: { text: "B" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Клик открывает список (Click есть, Change нет).
    rt.on_mouse_move(150.0, 110.0);
    rt.on_mouse_button(0, true, 150.0, 110.0);
    rt.on_mouse_button(0, false, 150.0, 110.0);
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "dd"));
    assert!(ev.iter().all(|e| e.kind != UiEventKind::Change));
    // Открытый список: клик по второму пункту (y = 100 + 26*2 + 13).
    rt.on_mouse_move(150.0, 165.0);
    rt.on_mouse_button(0, true, 150.0, 165.0);
    rt.on_mouse_button(0, false, 150.0, 165.0);
    assert_eq!(
        rt.get_property("dd.dropdown.selected").unwrap(),
        UiValue::F32(1.0)
    );
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change
        && e.path == "dd"
        && e.value.as_deref() == Some("Лук")));
    // Клик мимо (по нижней кнопке) закрывает без выбора: повторное открытие
    // и клик мимо.
    rt.on_mouse_move(150.0, 110.0);
    rt.on_mouse_button(0, true, 150.0, 110.0);
    rt.on_mouse_button(0, false, 150.0, 110.0);
    rt.take_events();
    rt.on_mouse_move(150.0, 310.0);
    rt.on_mouse_button(0, true, 150.0, 310.0);
    rt.on_mouse_button(0, false, 150.0, 310.0);
    let ev = rt.take_events();
    assert!(ev.iter().all(|e| e.kind != UiEventKind::Change));
    assert_eq!(
        rt.get_property("dd.dropdown.selected").unwrap(),
        UiValue::F32(1.0)
    );
    // Клавиатура: фокус (первый интерактивный — dd), стрелка вниз —
    // выбор со Change, открытие списка.
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::ArrowDown);
    assert_eq!(
        rt.get_property("dd.dropdown.selected").unwrap(),
        UiValue::F32(2.0)
    );
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("Посох")));
    // Путь selected из графа: зажим к последнему варианту.
    rt.set_property("dd.dropdown.selected", UiValue::F32(99.0))
        .unwrap();
    rt.on_mouse_move(10.0, 10.0);
    assert_eq!(
        rt.get_property("dd.dropdown.selected").unwrap(),
        UiValue::F32(2.0)
    );
}

/// Меню LOAD: Change от Dropdown несёт index выбранного пункта (обратный
/// маппинг «Перечислить сейвы» → пин «слот» ноды «Загрузить игру»);
/// set_dropdown_options меняет пункты целиком и зажимает selected.
#[test]
fn dropdown_change_carries_index_and_set_options() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: dd
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 300, 126] }
    components:
      - dropdown: { options: ["Меч", "Лук", "Посох"], row_height: 26.0 }
  - name: below
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 300, 200, 332] }
    components:
      - button: { text: "B" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Мышь: открыть, выбрать второй пункт — index 1.
    rt.on_mouse_move(150.0, 110.0);
    rt.on_mouse_button(0, true, 150.0, 110.0);
    rt.on_mouse_button(0, false, 150.0, 110.0);
    rt.take_events();
    rt.on_mouse_move(150.0, 165.0);
    rt.on_mouse_button(0, true, 150.0, 165.0);
    rt.on_mouse_button(0, false, 150.0, 165.0);
    let ev = rt.take_events();
    let ch = ev
        .iter()
        .find(|e| e.kind == UiEventKind::Change)
        .expect("Change после выбора");
    assert_eq!(ch.value.as_deref(), Some("Лук"));
    assert_eq!(ch.index, Some(1), "index выбранного пункта");
    // Клавиатура: Tab-фокус на dd, стрелка вниз — index 2.
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::ArrowDown);
    let ev = rt.take_events();
    let ch = ev
        .iter()
        .find(|e| e.kind == UiEventKind::Change)
        .expect("Change после стрелки");
    assert_eq!(ch.value.as_deref(), Some("Посох"));
    assert_eq!(ch.index, Some(2));
    // Замена пунктов: selected (2) зажат к новому последнему (1).
    rt.set_dropdown_options(
        "dd",
        vec![
            "a — 01.01.2026 00:00".to_string(),
            "b — 02.01.2026 00:00".to_string(),
        ],
    )
    .unwrap();
    assert_eq!(
        rt.get_property("dd.dropdown.selected").unwrap(),
        UiValue::F32(1.0),
        "selected зажат после замены пунктов"
    );
    // Пункты реально новые: открыть, клик по первой строке → value/index.
    rt.on_mouse_move(150.0, 110.0);
    rt.on_mouse_button(0, true, 150.0, 110.0);
    rt.on_mouse_button(0, false, 150.0, 110.0);
    rt.take_events();
    rt.on_mouse_move(150.0, 139.0);
    rt.on_mouse_button(0, true, 150.0, 139.0);
    rt.on_mouse_button(0, false, 150.0, 139.0);
    let ev = rt.take_events();
    let ch = ev
        .iter()
        .find(|e| e.kind == UiEventKind::Change)
        .expect("Change по новому списку");
    assert_eq!(ch.value.as_deref(), Some("a — 01.01.2026 00:00"));
    assert_eq!(ch.index, Some(0));
    // Ошибки: нет элемента / нет dropdown в элементе.
    assert!(rt.set_dropdown_options("nope", vec![]).is_err());
    assert!(rt.set_dropdown_options("below", vec![]).is_err());
}

#[test]
fn text_input_dropdown_serde_and_property_paths() {
    let src = r#"
version: 1
elements:
  - name: i
    components:
      - text_input: { value: "abc", placeholder: "подсказка" }
  - name: d
    components:
      - dropdown: { options: ["а", "б"], selected: 1, row_height: 20.0 }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    // Транзиентный open не пишется.
    assert!(!out.contains("open"));
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2);
    let mut rt = runtime_with_font(doc);
    rt.set_property("i.text_input.value", UiValue::Str("xyz".into()))
        .unwrap();
    assert_eq!(
        rt.get_property("i.text_input.value").unwrap(),
        UiValue::Str("xyz".into())
    );
    rt.set_property("d.dropdown.selected", UiValue::F32(0.0))
        .unwrap();
    assert_eq!(
        rt.get_property("d.dropdown.selected").unwrap(),
        UiValue::F32(0.0)
    );
    // Тип не тот — ошибка без паники.
    assert!(rt
        .set_property("i.text_input.value", UiValue::F32(1.0))
        .is_err());
    assert!(rt
        .set_property("d.dropdown.selected", UiValue::Str("а".into()))
        .is_err());
}

// --- Волна виджетов 11-19: Tooltip / ScrollBar / RichText -------------------

/// Тултип: появляется после delay_ms hover'а, рисуется поверх (последним),
/// клампится/переворачивается у верхнего края, скрывается при уходе hover'а.
#[test]
fn tooltip_shows_after_delay_and_clamps() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: top
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 4, 220, 44] }
    components:
      - button: { text: "Верх" }
      - tooltip: { text: "Подсказка", delay_ms: 300 }
  - name: mid
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [400, 300, 520, 340] }
    components:
      - button: { text: "Середина" }
      - tooltip: { text: "Другая", delay_ms: 300 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let bg = [0.08f32, 0.08, 0.10, 0.9];
    let bg_quads = |rt: &mut UiRuntime| -> Vec<[f32; 2]> {
        rt.bake()
            .verts
            .iter()
            .filter(|v| v.color == bg)
            .map(|v| v.pos)
            .collect()
    };
    // Hover «mid»: до задержки тултипа нет.
    rt.on_mouse_move(450.0, 320.0);
    assert!(bg_quads(&mut rt).is_empty(), "тултип раньше задержки");
    rt.advance_time(0.4);
    let tips = bg_quads(&mut rt);
    assert_eq!(tips.len(), 4, "фон тултипа — квад (4 вершины): {tips:?}");
    // Над элементом: низ бокса выше верха кнопки.
    assert!(
        tips.iter().all(|p| p[1] <= 300.0),
        "тултип над элементом: {tips:?}"
    );
    // Уход мыши — тултип гаснет (даже после накопленного времени).
    rt.on_mouse_move(10.0, 10.0);
    assert!(bg_quads(&mut rt).is_empty(), "тултип убран уходом hover'а");
    // Hover «top» у самого верха: не влезает сверху — рисуется под элементом.
    // Ритм кадров: bake сразу (якорь тултипа ставится, показа нет), потом
    // время, потом bake с показом.
    rt.on_mouse_move(150.0, 20.0);
    assert!(
        bg_quads(&mut rt).is_empty(),
        "якорь поставлен, задержка не прошла"
    );
    rt.advance_time(0.4);
    let tips = bg_quads(&mut rt);
    assert_eq!(tips.len(), 4, "тултип у верхнего края: {tips:?}");
    let y0 = tips.iter().map(|p| p[1]).fold(f32::MAX, f32::min);
    assert!(y0 >= 44.0, "тултип перевернулся под элемент: {tips:?}");
}

/// ScrollBar: драг/клик по треку, колесо, клавиатурный шаг, зажим 0..1,
/// Change до графа, property-пути.
#[test]
fn scrollbar_drag_click_wheel_keys_and_paths() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: sb
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 110, 260] }
    components:
      - scroll_bar: {}
  - name: hb
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [300, 100, 460, 110] }
    components:
      - scroll_bar: { vertical: false }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    // Клик по вертикальному треку: прыжок к позиции (y=180 середина).
    rt.on_mouse_move(105.0, 180.0);
    rt.on_mouse_button(0, true, 105.0, 180.0);
    assert_eq!(
        rt.get_property("sb.scroll_bar.value").unwrap(),
        UiValue::F32(0.5)
    );
    // Драг вниз до конца; на отпускании — Change "1".
    rt.on_mouse_move(105.0, 260.0);
    rt.on_mouse_button(0, false, 105.0, 260.0);
    assert_eq!(
        rt.get_property("sb.scroll_bar.value").unwrap(),
        UiValue::F32(1.0)
    );
    let ev = rt.take_events();
    assert!(ev.iter().any(|e| e.kind == UiEventKind::Change
        && e.path == "sb"
        && e.value.as_deref() == Some("1")));
    // Колесо вверх над полосой: -wheel_step (0.1).
    assert!(rt.on_mouse_wheel(0.0, 1.0, 105.0, 200.0));
    assert_eq!(
        rt.get_property("sb.scroll_bar.value").unwrap(),
        UiValue::F32(0.9)
    );
    // Колесо мимо полосы — не съедено.
    assert!(!rt.on_mouse_wheel(0.0, 1.0, 600.0, 600.0));
    // Клавиатура: Tab — фокус (первый интерактивный sb), ArrowDown x2.
    rt.on_key(UiNavKey::Tab);
    rt.on_key(UiNavKey::ArrowDown);
    rt.on_key(UiNavKey::ArrowDown);
    assert_eq!(
        rt.get_property("sb.scroll_bar.value").unwrap(),
        UiValue::F32(1.0),
        "зажим сверху"
    );
    let ev = rt.take_events();
    assert!(ev
        .iter()
        .any(|e| e.kind == UiEventKind::Change && e.value.as_deref() == Some("1")));
    // Горизонтальная: стрелки Left/Right шагают.
    rt.on_key(UiNavKey::Tab); // фокус на hb
    rt.on_key(UiNavKey::ArrowRight);
    assert_eq!(
        rt.get_property("hb.scroll_bar.value").unwrap(),
        UiValue::F32(0.1)
    );
    // Зажим из графа: значение вне 0..1 клампится при раскладке.
    rt.set_property("sb.scroll_bar.value", UiValue::F32(5.0))
        .unwrap();
    rt.on_mouse_move(10.0, 10.0); // дергаем ensure_layout
    assert_eq!(
        rt.get_property("sb.scroll_bar.value").unwrap(),
        UiValue::F32(1.0)
    );
    // Промах поля — ошибка без паники.
    assert!(rt
        .set_property("sb.scroll_bar.value", UiValue::Str("x".into()))
        .is_err());
}

/// RichText: сегменты красятся разными тинтами глифов, метрики совпадают
/// с обычным текстом склейки, serde round-trip, property-пути.
#[test]
fn rich_text_segments_tint_and_roundtrip() {
    let src = r#"
version: 1
elements:
  - name: r
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 0, 0] }
    components:
      - rich_text:
          size: 20.0
          segments:
            - { text: "HP ", color: [1, 1, 1, 1] }
            - { text: "42", color: [1, 0, 0, 1] }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(src).unwrap();
    let out = serde_yaml_ng::to_string(&doc).unwrap();
    let doc2: UiDocument = serde_yaml_ng::from_str(&out).unwrap();
    assert_eq!(doc, doc2);
    let mut rt = runtime_with_font(doc);
    let frame = rt.bake();
    let red: Vec<_> = frame
        .verts
        .iter()
        .filter(|v| v.color[0] == 1.0 && v.color[1] == 0.0 && v.color[3] > 0.0)
        .collect();
    let white: Vec<_> = frame
        .verts
        .iter()
        .filter(|v| v.color[0] == 1.0 && v.color[1] == 1.0 && v.color[3] > 0.0)
        .collect();
    assert!(!red.is_empty(), "глифы «42» красные есть");
    assert!(!white.is_empty(), "глифы «HP » белые есть");
    // Сегментация честная: красные глифы правее белых (порядок в склейке).
    let white_max_x = white.iter().map(|v| v.pos[0]).fold(0.0f32, f32::max);
    let red_min_x = red.iter().map(|v| v.pos[0]).fold(f32::MAX, f32::min);
    assert!(
        white_max_x < red_min_x,
        "красное за белым: {white_max_x} vs {red_min_x}"
    );
    // Метрики: ширина == у plain-текста той же склейки.
    let w_plain = {
        let mut fonts = CosmicFonts::new();
        fonts.add_font("default", test_font_bytes()).unwrap();
        fonts.layout("default", 20.0, "HP 42", None).width
    };
    let w_rich = {
        let mut fonts2 = CosmicFonts::new();
        fonts2.add_font("default", test_font_bytes()).unwrap();
        fonts2
            .layout_rich(
                "default",
                20.0,
                &[
                    ("HP ".into(), [1.0; 4]),
                    ("42".into(), [1.0, 0.0, 0.0, 1.0]),
                ],
                None,
            )
            .width
    };
    assert!((w_plain - w_rich).abs() < 0.5, "{w_plain} vs {w_rich}");
    // Property-пути.
    rt.set_property("r.rich_text.size", UiValue::F32(30.0))
        .unwrap();
    assert_eq!(
        rt.get_property("r.rich_text.size").unwrap(),
        UiValue::F32(30.0)
    );
    // Пустой RichText — без паники и глифов.
    let doc_empty: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: e
    components:
      - rich_text: {}
"#,
    )
    .unwrap();
    let mut rt_empty = runtime_with_font(doc_empty);
    let _ = rt_empty.bake();
}

/// Tooltip/ScrollBar property-пути: set/get симметричны, тип не тот — ошибка.
#[test]
fn wave1_property_paths_roundtrip() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: b
    components:
      - button: { text: "X" }
      - tooltip: { text: "t", delay_ms: 200 }
      - scroll_bar: { value: 0.3 }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.set_property("b.tooltip.text", UiValue::Str("новая".into()))
        .unwrap();
    assert_eq!(
        rt.get_property("b.tooltip.text").unwrap(),
        UiValue::Str("новая".into())
    );
    rt.set_property("b.tooltip.delay_ms", UiValue::F32(900.0))
        .unwrap();
    assert_eq!(
        rt.get_property("b.tooltip.delay_ms").unwrap(),
        UiValue::F32(900.0)
    );
    rt.set_property("b.scroll_bar.track", UiValue::Color([0.1, 0.2, 0.3, 1.0]))
        .unwrap();
    assert_eq!(
        rt.get_property("b.scroll_bar.track").unwrap(),
        UiValue::Color([0.1, 0.2, 0.3, 1.0])
    );
    // delay_ms из графа отрицательным не бывает.
    rt.set_property("b.tooltip.delay_ms", UiValue::F32(-5.0))
        .unwrap();
    assert_eq!(
        rt.get_property("b.tooltip.delay_ms").unwrap(),
        UiValue::F32(0.0)
    );
}

/// Волна 2: кастомный easing из .gecv-LUT — AnimEase::Curve сэмплит
/// отданный хостом LUT (в т.ч. детерминированный фолбэк без LUT).
#[test]
fn custom_curve_easing_uses_lut() {
    let gui = r#"
version: 1
elements:
  - name: p
    components:
      - panel: {}
  - name: l
    components:
      - text: { value: "v" }
animations:
  - name: grow
    duration: 1.0
    tracks:
      - path: "p.panel.color"
        keys:
          - { t: 0.0, value: [0, 0, 0, 1], ease: { curve: { asset: "ui/ease.gecv" } } }
          - { t: 1.0, value: [1, 1, 1, 1] }
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    let mut rt = runtime_with_font(doc);
    // LUT: f=0 → 0, f=0.5 → 1 (остальное линейно) — на t=0.5 значение
    // уже финальное (в отличие от линейного 0.5).
    let mut lut = [0.0f32; UiRuntime::EASE_LUT_N];
    for (i, v) in lut.iter_mut().enumerate() {
        let f = i as f32 / (UiRuntime::EASE_LUT_N - 1) as f32;
        *v = if f >= 0.5 { 1.0 } else { f * 2.0 };
    }
    rt.set_ease_curve("ui/ease.gecv", lut);
    rt.set_viewport(vp());
    rt.play_anim("grow").unwrap();
    rt.tick_anims(0.5);
    match rt.get_property("p.panel.color").unwrap() {
        UiValue::Color(c) => assert!(c[0] > 0.95, "LUT-половина пути даёт финал: {c:?}"),
        other => panic!("цвет: {other:?}"),
    }
    // Без LUT — линейный фолбэк (без паники): тот же док, свежий рантайм.
    let doc2: UiDocument = serde_yaml_ng::from_str(gui).unwrap();
    let mut rt2 = runtime_with_font(doc2);
    rt2.set_viewport(vp());
    rt2.play_anim("grow").unwrap();
    rt2.tick_anims(0.5);
    match rt2.get_property("p.panel.color").unwrap() {
        UiValue::Color(c) => assert!((c[0] - 0.5).abs() < 0.05, "фолбэк линеен: {c:?}"),
        other => panic!("цвет: {other:?}"),
    }
    // Serde round-trip Curve (asset не теряется).
    let out = serde_yaml_ng::to_string(&rt.doc()).unwrap();
    assert!(out.contains("ease.gecv"), "asset в YAML: {out}");
}

// ─── MSDF (волна 3 текста, docs/ui.md) ─────────────────────────────────────

/// Ручной MSDF-шрифт: плашка plate_px² с одним глифом известных метрик
/// (image не важна — раскладке нужны метрики, эмиту — размер плашки).
fn msdf_fixture(glyph_id: u16, bounds: [f32; 4], range_em: f32) -> MsdfFont {
    let plate_px = 48u32;
    let mut image = vec![255u8; (plate_px * plate_px * 4) as usize];
    for a in image.chunks_exact_mut(4) {
        a[3] = 255;
    }
    let mut glyphs = std::collections::HashMap::new();
    glyphs.insert(
        glyph_id,
        MsdfGlyph {
            plate: [0, 0, plate_px, plate_px],
            inner: [4.0, 4.0, 44.0, 44.0],
            bounds,
            advance: 0.7,
            range_em,
        },
    );
    MsdfFont {
        image,
        side: plate_px,
        plate_px,
        glyphs,
    }
}

/// Квад MSDF-глифа строится из em-bounds таблицы: w/h = bounds·size,
/// range_screen = range_em·size; bitmap-носик swash не участвует.
#[test]
fn msdf_layout_quad_from_em_bounds() {
    let mut fonts = CosmicFonts::new();
    fonts.add_font("default", test_font_bytes()).unwrap();
    // glyph_id 'A' в roboto — узнаём через обычную раскладку.
    let bitmap = fonts.layout("default", 16.0, "A", None);
    let gid = bitmap.glyphs[0].cache_key.glyph_id;

    let bounds = [0.05, -0.01, 0.65, 0.71];
    fonts.add_msdf_font("msdf", msdf_fixture(gid, bounds, 0.15));
    let l = fonts.layout("msdf", 20.0, "A", None);
    assert_eq!(l.glyphs.len(), 1);
    let g = &l.glyphs[0];
    let m = g.msdf.expect("MSDF-ветка");
    assert_eq!(m.glyph_id, gid);
    assert!((m.range_screen - 0.15 * 20.0).abs() < 1e-4, "range_screen");
    assert!(
        (g.w - (bounds[2] - bounds[0]) * 20.0).abs() < 1e-3,
        "w из em-bounds: {}",
        g.w
    );
    assert!(
        (g.h - (bounds[3] - bounds[1]) * 20.0).abs() < 1e-3,
        "h из em-bounds: {}",
        g.h
    );
}

/// Эмит: плашка уходит в атлас один раз (на все кегли), квад глифа несёт
/// extra=(1, range_screen) и uv в пределах слота плашки.
#[test]
fn msdf_bake_plate_slot_and_extra() {
    let mut fonts = CosmicFonts::new();
    fonts.add_font("default", test_font_bytes()).unwrap();
    let bitmap = fonts.layout("default", 16.0, "A", None);
    let gid = bitmap.glyphs[0].cache_key.glyph_id;
    fonts.add_msdf_font("msdf", msdf_fixture(gid, [0.05, 0.0, 0.65, 0.7], 0.15));

    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 210, 60] }
    components:
      - text: { value: "A", size: 20, font: msdf }
"#,
    )
    .unwrap();
    let mut rt = UiRuntime::new(doc, fonts);
    rt.set_viewport(vp());
    let frame = rt.bake();
    // white pixel + плашка = 2 слота; плашка одна хотя размеров больше нет —
    // на все кегли один слот (инвариант волны 3).
    assert!(
        frame.verts.iter().any(|v| v.extra[0] > 0.5),
        "MSDF-квад в кадре"
    );
    let msdf_verts: Vec<_> = frame.verts.iter().filter(|v| v.extra[0] > 0.5).collect();
    assert!(
        msdf_verts
            .iter()
            .all(|v| (v.extra[1] - 0.15 * 20.0).abs() < 1e-4),
        "range_screen у всех вершин квада"
    );
    // UV внутри атласа (0..1), у разных вершин квада — разные углы.
    assert!(msdf_verts.iter().all(|v| v.uv[0] >= 0.0 && v.uv[1] >= 0.0));
    let min_u = msdf_verts.iter().fold(1.0f32, |a, v| a.min(v.uv[0]));
    let max_u = msdf_verts.iter().fold(0.0f32, |a, v| a.max(v.uv[0]));
    assert!(max_u > min_u, "uv квада не вырожден");
}

/// Текстуры состояний Button (11-20, меню как в сталкере): image/
/// hover_image/pressed_image выбираются состоянием; fallback
/// pressed→hover→image; тинт — цветом состояния; квад фона текстурированный.
#[test]
fn button_state_textures_with_fallbacks() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 100, 220, 140] }
    components:
      - button:
          text: ""
          normal: [1, 1, 1, 1]
          hover: [1, 0, 0, 1]
          image: "ui/btn.png"
          hover_image: "ui/btn_h.png"
          pressed_image: "ui/btn_p.png"
  - name: btn2
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [100, 200, 220, 240] }
    components:
      - button:
          text: ""
          normal: [1, 1, 1, 1]
          image: "ui/only.png"
"#,
    )
    .unwrap();
    // Round-trip: новые поля сериализуются, старые доки без них читаются.
    let yaml = serde_yaml_ng::to_string(&doc).unwrap();
    assert_eq!(doc, serde_yaml_ng::from_str::<UiDocument>(&yaml).unwrap());
    let mut rt = runtime_with_font(doc);
    // Размеры слотов различаемы по uv-пролёту: 8×6 / 8×7 / 9×6.
    for (rel, w, h) in [
        ("ui/btn.png", 8u32, 6u32),
        ("ui/btn_h.png", 8, 7),
        ("ui/btn_p.png", 9, 6),
        ("ui/only.png", 8, 6),
    ] {
        rt.atlas_mut()
            .image_slot(rel, w, h, vec![255u8; (w * h * 4) as usize]);
    }
    let s = 1.0 / UiRuntime::ATLAS_SIZE as f32;
    // uv-пролёт квада фона кнопки `btn` (первый push элемента) — (w, h) слота.
    let bg_span = |rt: &mut UiRuntime| -> (f32, f32) {
        let frame = rt.bake();
        assert_eq!(frame.verts.len(), 8, "по одному кваду на кнопку");
        let us: std::collections::BTreeSet<i32> = frame.verts[..4]
            .iter()
            .map(|v| (v.uv[0] * 1e6).round() as i32)
            .collect();
        let vs: std::collections::BTreeSet<i32> = frame.verts[..4]
            .iter()
            .map(|v| (v.uv[1] * 1e6).round() as i32)
            .collect();
        (
            (*us.iter().next_back().unwrap() - *us.iter().next().unwrap()) as f32 / 1e6,
            (*vs.iter().next_back().unwrap() - *vs.iter().next().unwrap()) as f32 / 1e6,
        )
    };
    let near = |a: f32, b: f32| (a - b).abs() < 2e-6;

    // Обычное состояние — image; тинт = normal (белый).
    let (wu, hv) = bg_span(&mut rt);
    assert!(near(wu, 8.0 * s) && near(hv, 6.0 * s), "normal → image");
    assert_eq!(rt.bake().verts[0].color, [1.0, 1.0, 1.0, 1.0]);
    // Hover — hover_image (8×7); тинт = hover (красный).
    rt.on_mouse_move(150.0, 120.0);
    let frame = rt.bake();
    let us: std::collections::BTreeSet<i32> = frame.verts[..4]
        .iter()
        .map(|v| (v.uv[0] * 1e6).round() as i32)
        .collect();
    let vs: std::collections::BTreeSet<i32> = frame.verts[..4]
        .iter()
        .map(|v| (v.uv[1] * 1e6).round() as i32)
        .collect();
    let w = (*us.iter().next_back().unwrap() - *us.iter().next().unwrap()) as f32 / 1e6;
    let h = (*vs.iter().next_back().unwrap() - *vs.iter().next().unwrap()) as f32 / 1e6;
    assert!(near(w, 8.0 * s) && near(h, 7.0 * s), "hover → hover_image");
    assert_eq!(
        frame.verts[0].color,
        [1.0, 0.0, 0.0, 1.0],
        "тинт hover-цветом"
    );
    // Pressed — pressed_image (9×6).
    rt.on_mouse_button(0, true, 150.0, 120.0);
    let (wu, hv) = bg_span(&mut rt);
    assert!(
        near(wu, 9.0 * s) && near(hv, 6.0 * s),
        "pressed → pressed_image"
    );
    rt.on_mouse_button(0, false, 150.0, 120.0);
    // btn2 — только image: hover и pressed падают на него же (8×6).
    rt.on_mouse_move(150.0, 220.0);
    let frame = rt.bake();
    let us: std::collections::BTreeSet<i32> = frame.verts[4..8]
        .iter()
        .map(|v| (v.uv[0] * 1e6).round() as i32)
        .collect();
    let vs: std::collections::BTreeSet<i32> = frame.verts[4..8]
        .iter()
        .map(|v| (v.uv[1] * 1e6).round() as i32)
        .collect();
    let w = (*us.iter().next_back().unwrap() - *us.iter().next().unwrap()) as f32 / 1e6;
    let h = (*vs.iter().next_back().unwrap() - *vs.iter().next().unwrap()) as f32 / 1e6;
    assert!(
        near(w, 8.0 * s) && near(h, 6.0 * s),
        "hover без hover_image → image"
    );
    rt.on_mouse_button(0, true, 150.0, 220.0);
    let frame = rt.bake();
    let us: std::collections::BTreeSet<i32> = frame.verts[4..8]
        .iter()
        .map(|v| (v.uv[0] * 1e6).round() as i32)
        .collect();
    let vs: std::collections::BTreeSet<i32> = frame.verts[4..8]
        .iter()
        .map(|v| (v.uv[1] * 1e6).round() as i32)
        .collect();
    let w = (*us.iter().next_back().unwrap() - *us.iter().next().unwrap()) as f32 / 1e6;
    let h = (*vs.iter().next_back().unwrap() - *vs.iter().next().unwrap()) as f32 / 1e6;
    assert!(
        near(w, 8.0 * s) && near(h, 6.0 * s),
        "pressed без своих → image"
    );
    // Задание текстуры состояния из графов (property-пути).
    rt.set_property(
        "btn2.button.hover_image",
        UiValue::Str("ui/btn_h.png".into()),
    )
    .unwrap();
    assert_eq!(
        rt.get_property("btn2.button.hover_image").unwrap(),
        UiValue::Str("ui/btn_h.png".into())
    );
}

/// Фейд смены сцены (11-20): set_fade — полноэкранный квад ПОВЕРХ всего
/// (вкл. тултип), альфа 1.0 зажата до 0.998 (opaque-first батчера иначе
/// ушла бы под интерфейс), повторное то же значение — не dirty.
#[test]
fn fade_quad_covers_viewport_topmost() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: btn
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 110, 60] }
    components:
      - button: { text: "Ok" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    let n = rt.bake().verts.len();
    assert!(n > 0);
    // Квад появляется, полный экран (vp), цвет как задан, хвост квадов.
    rt.set_fade([0.0, 0.0, 0.0, 0.5]);
    let frame = rt.bake();
    assert_eq!(frame.verts.len(), n + 4, "один квад фейда");
    for v in &frame.verts[n..] {
        assert_eq!(v.color, [0.0, 0.0, 0.0, 0.5], "цвет фейд-квада");
    }
    let xs: std::collections::BTreeSet<i32> =
        frame.verts[n..].iter().map(|v| v.pos[0] as i32).collect();
    let ys: std::collections::BTreeSet<i32> =
        frame.verts[n..].iter().map(|v| v.pos[1] as i32).collect();
    assert_eq!(xs.len(), 2, "квад на весь vp по x");
    assert_eq!(ys.len(), 2, "квад на весь vp по y");
    // Порог opaque: 1.0 зажимается до 0.998, иначе батчер уведёт квад
    // в opaque-группу (рисуется ПЕРВЫМ — под интерфейсом).
    rt.set_fade([0.0, 0.0, 0.0, 1.0]);
    let frame = rt.bake();
    assert_eq!(
        frame.verts[n..][0].color[3],
        0.998,
        "чёрная точка не opaque"
    );
    // Гашение: [0;4] — квад пропадает.
    rt.set_fade([0.0; 4]);
    assert_eq!(rt.bake().verts.len(), n, "альфа 0 — квада нет");
    // Стабильность: повторное присвоение не дёргает dirty.
    rt.set_fade([0.0, 0.0, 0.0, 0.4]);
    let _ = rt.bake();
    rt.set_fade([0.0, 0.0, 0.0, 0.4]);
    assert!(!rt.bake().changed, "то же значение — не changed");
    rt.set_fade([0.0, 0.0, 0.0, 0.5]);
    assert!(rt.bake().changed, "смена альфы — changed");
}

/// UI-фрагменты: сериализация компонента-слота и параметров документа.
#[test]
fn fragment_serde_roundtrip() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
params:
  - { name: caption, value: "Начать" }
  - { name: max_hp, value: 100 }
  - { name: enabled, value: true }
elements:
  - name: slot
    components:
      - fragment:
          path: ui/fragments/menu_button.gui
          params:
            - { name: caption, value: "Играть" }
"#,
    )
    .unwrap();
    assert_eq!(doc.params.len(), 3, "параметры документа прочитаны");
    assert_eq!(doc.params[0].value, UiValue::Str("Начать".into()));
    assert_eq!(doc.params[1].value, UiValue::F32(100.0), "число — F32");
    assert_eq!(doc.params[2].value, UiValue::Bool(true));
    let frag = doc.elements[0]
        .components
        .iter()
        .find_map(|c| match c {
            Component::Fragment(f) => Some(f),
            _ => None,
        })
        .expect("компонент-слот");
    assert_eq!(frag.path, "ui/fragments/menu_button.gui");
    assert_eq!(frag.params[0].name, "caption");
    // Round-trip: пишем и читаем обратно — без потерь.
    let text = serde_yaml_ng::to_string(&doc).unwrap();
    let back: UiDocument = serde_yaml_ng::from_str(&text).unwrap();
    assert_eq!(doc, back);
    // Старые документы без params/fragment читаются как раньше.
    let old: UiDocument = serde_yaml_ng::from_str("version: 1\nelements:\n  - name: a\n").unwrap();
    assert!(old.params.is_empty());
}

/// Лоадер тестов: таблица документов по пути.
fn frag_loader<'a>(
    table: &'a [(&str, UiDocument)],
) -> impl FnMut(&str) -> Result<UiDocument, String> + 'a {
    move |path: &str| {
        table
            .iter()
            .find(|(k, _)| *k == path)
            .map(|(_, d)| d.clone())
            .ok_or_else(|| format!("нет в таблице: {path}"))
    }
}

/// Документ-фрагмент кнопки: параметры с дефолтами + плейсхолдеры.
fn menu_button_frag() -> UiDocument {
    serde_yaml_ng::from_str(
        r#"
version: 1
params:
  - { name: caption, value: "Кнопка" }
  - { name: width, value: 120 }
elements:
  - name: root
    transform: { anchor_min: [0, 0], anchor_max: [1, 1] }
    components:
      - panel: { color: [0.1, 0.1, 0.1, 1] }
  - name: title
    parent: root
    components:
      - text: { value: "{caption} ({width} px)" }
"#,
    )
    .unwrap()
}

/// Раскрытие слота: префиксные имена, корни у слота, компонент снят,
/// параметры подставлены (переопределение слота бьёт дефолт фрагмента).
#[test]
fn expand_fragment_basic() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: bg
  - name: play
    parent: bg
    transform: { anchor_min: [0, 0], anchor_max: [0, 0], offsets: [10, 10, 130, 40] }
    components:
      - fragment:
          path: ui/menu_button.gui
          params:
            - { name: caption, value: "Играть" }
"#,
    )
    .unwrap();
    let table = [("ui/menu_button.gui", menu_button_frag())];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);

    // Слот — контейнер без компонента.
    let slot = &host.elements[host.find("play").unwrap()];
    assert!(
        slot.components
            .iter()
            .all(|c| !matches!(c, Component::Fragment(_))),
        "компонент Fragment снят"
    );
    assert_eq!(slot.parent.as_deref(), Some("bg"));
    // Содержимое с префиксом, корень подвешен к слоту.
    let root = host.find("#play/root").expect("корень фрагмента");
    assert_eq!(host.elements[root].parent.as_deref(), Some("play"));
    let title = host.find("#play/title").unwrap();
    assert_eq!(host.elements[title].parent.as_deref(), Some("#play/root"));
    // Подстановка: переопределение caption + дефолт width.
    let text = host.elements[title]
        .components
        .iter()
        .find_map(|c| match c {
            Component::Text(t) => Some(t.value.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(text, "Играть (120 px)");
    // Нераскрытых слотов не осталось.
    assert!(host.elements.iter().all(|e| e
        .components
        .iter()
        .all(|c| !matches!(c, Component::Fragment(_)))));
}

/// Дефолт фрагмента работает без переопределений; числа с дробной частью и
/// булевы подставляются; неизвестный плейсхолдер остаётся литералом.
#[test]
fn expand_fragment_defaults_and_literals() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: s
    components:
      - fragment: { path: ui/f.gui }
"#,
    )
    .unwrap();
    let frag: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
params:
  - { name: ratio, value: 0.5 }
  - { name: on, value: false }
elements:
  - name: t
    components:
      - text: { value: "r={ratio} o={on} {unknown} {не имя}" }
"#,
    )
    .unwrap();
    let table = [("ui/f.gui", frag)];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);
    let t = host.find("#s/t").unwrap();
    let v = host.elements[t]
        .components
        .iter()
        .find_map(|c| match c {
            Component::Text(t) => Some(t.value.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(v, "r=0.5 o=false {unknown} {не имя}");
}

/// Вложенные фрагменты: префиксы складываются (`#a/b/…`), цикл включений
/// отклоняется (слот остаётся пустым контейнером, повторной вставки нет).
#[test]
fn expand_fragment_nested_and_cycle() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: outer
    components:
      - fragment: { path: ui/a.gui }
"#,
    )
    .unwrap();
    let frag_a: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: inner_slot
    components:
      - fragment: { path: ui/b.gui }
"#,
    )
    .unwrap();
    let frag_b: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: leaf
    components:
      - text: { value: "hi" }
"#,
    )
    .unwrap();
    let table = [("ui/a.gui", frag_a), ("ui/b.gui", frag_b)];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);
    assert!(
        host.find("#outer/inner_slot/leaf").is_some(),
        "вложенный префикс"
    );
    assert_eq!(
        host.elements[host.find("#outer/inner_slot/leaf").unwrap()]
            .parent
            .as_deref(),
        Some("#outer/inner_slot")
    );

    // Цикл A→B→A: второе раскрытие A отклонено, лист вставлен один раз.
    let mut cyc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: s
    components:
      - fragment: { path: ui/cyc_a.gui }
"#,
    )
    .unwrap();
    let cyc_a: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: x
    components:
      - fragment: { path: ui/cyc_b.gui }
"#,
    )
    .unwrap();
    let cyc_b: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: y
    components:
      - fragment: { path: ui/cyc_a.gui }
"#,
    )
    .unwrap();
    let table = [("ui/cyc_a.gui", cyc_a), ("ui/cyc_b.gui", cyc_b)];
    let mut loader = frag_loader(&table);
    cyc.expand_fragments(&mut loader);
    assert!(cyc.find("#s/x").is_some(), "первый уровень раскрыт");
    assert!(cyc.find("#s/x/y").is_some(), "второй уровень раскрыт");
    assert_eq!(
        cyc.elements.iter().filter(|e| e.name == "#s/x/y").count(),
        1,
        "цикл отрезан — элемент один"
    );
    // Слот цикла остался пустым контейнером.
    let y = cyc.find("#s/x/y").unwrap();
    assert!(cyc.elements[y]
        .components
        .iter()
        .all(|c| !matches!(c, Component::Fragment(_))));
}

/// Отказы: битый файл, конфликт имён, пустой path — слот остаётся пустым
/// контейнером, документ не падает.
#[test]
fn expand_fragment_failures_are_contained() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r##"
version: 1
elements:
  - name: broken
    components:
      - fragment: { path: ui/missing.gui }
  - name: clash
    components:
      - fragment: { path: ui/f.gui }
  - name: fresh
    components:
      - fragment: { path: "" }
  - name: "#clash/root"
"##,
    )
    .unwrap();
    let frag = menu_button_frag();
    let table = [("ui/f.gui", frag)];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);
    // Битый файл: слот без содержимого.
    assert!(host.find("#broken/root").is_none());
    // Конфликт имён (элемент #clash/root занят): атомарный отказ.
    assert!(host.find("#clash/title").is_none());
    // Пустой path: тихий пропуск, слот жив как контейнер.
    let fresh = &host.elements[host.find("fresh").unwrap()];
    assert!(fresh
        .components
        .iter()
        .all(|c| !matches!(c, Component::Fragment(_))));
}

/// Анимации фрагмента едут с префиксом слота (паритет append_prefixed).
#[test]
fn expand_fragment_animations_prefixed() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: slot
    components:
      - fragment: { path: ui/anim.gui }
"#,
    )
    .unwrap();
    let frag: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: t
    components:
      - text: { value: x }
animations:
  - name: pulse
    duration: 1
    tracks:
      - path: t.text.size
        keys:
          - { t: 0, value: 10 }
"#,
    )
    .unwrap();
    let table = [("ui/anim.gui", frag)];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);
    assert_eq!(host.animations.len(), 1);
    assert_eq!(host.animations[0].name, "#slot/pulse");
    assert_eq!(host.animations[0].tracks[0].path, "#slot/t.text.size");
}

/// Подстановка покрывает строковые списки (Tabs.labels) и RichText-сегменты.
#[test]
fn expand_fragment_substitutes_string_lists() {
    let mut host: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: s
    components:
      - fragment:
          path: ui/lists.gui
          params:
            - { name: first, value: One }
"#,
    )
    .unwrap();
    let frag: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
params:
  - { name: second, value: Two }
elements:
  - name: tabs
    components:
      - tabs: { labels: ["{first}", "{second}"] }
  - name: rich
    components:
      - rich_text:
          segments:
            - { text: "{first}" }
            - { text: "!" }
"#,
    )
    .unwrap();
    let table = [("ui/lists.gui", frag)];
    let mut loader = frag_loader(&table);
    host.expand_fragments(&mut loader);
    let tabs = host.elements[host.find("#s/tabs").unwrap()]
        .components
        .iter()
        .find_map(|c| match c {
            Component::Tabs(t) => Some(t.labels.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(tabs, vec!["One".to_string(), "Two".to_string()]);
    let rich = &host.elements[host.find("#s/rich").unwrap()].components;
    let segs = rich
        .iter()
        .find_map(|c| match c {
            Component::RichText(r) => Some(r.segments.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(segs[0].text, "One");
}

// --- Структурные операции редактора с анимационными треками -----------------

#[test]
fn rename_and_remove_update_animation_targets() {
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - { name: root }
  - { name: panel, parent: root }
  - { name: child, parent: panel }
  - { name: panel_extra, parent: root }
  - { name: outside }
animations:
  - name: edit
    duration: 1
    events: [{ t: 0.5, name: kept }]
    tracks:
      - { path: panel.visible, keys: [{ t: 0, value: 1 }] }
      - { path: child.visible, keys: [{ t: 0, value: 1 }] }
      - { path: panel_extra.visible, keys: [{ t: 0, value: 1 }] }
      - { path: outside.visible, keys: [{ t: 0, value: 1 }] }
"#,
    )
    .unwrap();

    doc.rename_element("panel", "group").unwrap();
    let paths: Vec<&str> = doc.animations[0]
        .tracks
        .iter()
        .map(|track| track.path.as_str())
        .collect();
    assert_eq!(
        paths,
        [
            "group.visible",
            "child.visible",
            "panel_extra.visible",
            "outside.visible"
        ],
        "переименовывается только точное имя первого сегмента"
    );

    assert!(doc.remove_element("group"));
    assert!(doc.find("group").is_none());
    assert!(doc.find("child").is_none());
    let paths: Vec<&str> = doc.animations[0]
        .tracks
        .iter()
        .map(|track| track.path.as_str())
        .collect();
    assert_eq!(paths, ["panel_extra.visible", "outside.visible"]);
    assert_eq!(doc.animations.len(), 1, "пустые анимации не удаляются");
    assert_eq!(doc.animations[0].events.len(), 1, "события сохраняются");
}

#[test]
fn duplicate_subtree_copies_only_internal_tracks() {
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - { name: root }
  - { name: node, parent: root }
  - { name: child, parent: node }
  - { name: leaf, parent: child }
  - { name: outside }
animations:
  - name: move
    duration: 2
    mode: loop
    events: [{ t: 0.5, name: original_event }]
    tracks:
      - { path: node.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
      - { path: child.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
      - { path: leaf.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
      - { path: outside.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
"#,
    )
    .unwrap();

    let root = doc.duplicate_subtree("node").unwrap();
    assert_eq!(root, "node_2");
    let child = doc
        .elements
        .iter()
        .find(|element| element.parent.as_deref() == Some("node_2"))
        .expect("ребёнок копии")
        .name
        .clone();
    let leaf = doc
        .elements
        .iter()
        .find(|element| element.parent.as_deref() == Some(child.as_str()))
        .expect("вложенный ребёнок копии")
        .name
        .clone();
    assert_eq!(doc.animations.len(), 1, "анимация не дублируется");
    assert_eq!(doc.animations[0].events.len(), 1, "событие не дублируется");
    let paths: Vec<&str> = doc.animations[0]
        .tracks
        .iter()
        .map(|track| track.path.as_str())
        .collect();
    assert_eq!(
        paths.len(),
        7,
        "три внутренних трека копируются, внешний — нет"
    );
    assert_eq!(
        &paths[4..],
        [
            "node_2.transform.offsets.0",
            "child_2.transform.offsets.0",
            "leaf_2.transform.offsets.0"
        ]
    );
    assert_eq!(child, "child_2");
    assert_eq!(leaf, "leaf_2");
    assert_eq!(
        paths
            .iter()
            .filter(|path| path.starts_with("outside."))
            .count(),
        1,
        "исходный внешний трек остался в единственном экземпляре"
    );
}

#[test]
fn subtree_document_clipboard_remaps_tracks_and_yaml_roundtrip() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
params: [{ name: document_param, value: 1 }]
elements:
  - { name: root }
  - { name: group, parent: root }
  - { name: child, parent: group }
  - { name: leaf, parent: child }
  - { name: outside }
animations:
  - name: pulse
    duration: 1.5
    mode: ping_pong
    events: [{ t: 0.5, name: source_event }]
    tracks:
      - { path: group.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
      - { path: leaf.transform.offsets.0, keys: [{ t: 1, value: 10 }] }
      - { path: outside.transform.offsets.0, keys: [{ t: 0, value: 0 }] }
  - name: fade
    duration: 2
    tracks:
      - { path: child.transform.offsets.1, keys: [{ t: 0, value: 0 }] }
"#,
    )
    .unwrap();
    let source = doc.extract_subtree_document("group").unwrap();
    assert_eq!(source.elements.len(), 3);
    assert!(
        source.params.is_empty(),
        "параметры всего документа не копируются"
    );
    assert_eq!(source.animations.len(), 2);
    assert_eq!(source.animations[0].tracks.len(), 2);
    assert!(source.animations[0].events.is_empty());
    assert!(source.animations[0]
        .tracks
        .iter()
        .all(|track| !track.path.starts_with("outside.")));

    let yaml = serde_yaml_ng::to_string(&source).unwrap();
    let source: UiDocument = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(source.elements.len(), 3);
    assert_eq!(source.animations[0].mode, AnimPlayMode::PingPong);

    let mut destination = doc.clone();
    destination
        .animations
        .retain(|animation| animation.name == "pulse");
    let root = destination
        .insert_subtree_document(Some("root"), &source)
        .unwrap();
    assert_eq!(root, "group_2");
    assert_eq!(destination.animations.len(), 2, "fade создан при вставке");
    let pulse = &destination.animations[0];
    assert_eq!(
        pulse.tracks.len(),
        5,
        "к трём исходным добавлены два внутренних"
    );
    assert_eq!(
        pulse.events.len(),
        1,
        "события существующей анимации не тронуты"
    );
    assert!(pulse
        .tracks
        .iter()
        .any(|track| track.path == "group_2.transform.offsets.0"));
    assert!(pulse
        .tracks
        .iter()
        .any(|track| track.path == "leaf_2.transform.offsets.0"));
    assert_eq!(
        pulse
            .tracks
            .iter()
            .filter(|track| track.path.starts_with("outside."))
            .count(),
        1
    );
    let fade = destination
        .animations
        .iter()
        .find(|animation| animation.name == "fade")
        .unwrap();
    assert_eq!(fade.duration, 2.0);
    assert!(fade.events.is_empty(), "события буфера не вставляются");
    assert_eq!(fade.tracks[0].path, "child_2.transform.offsets.1");
    let copied_child = destination.find("child_2").unwrap();
    assert_eq!(
        destination.elements[copied_child].parent.as_deref(),
        Some("group_2")
    );
}

#[test]
fn reorder_subtree_moves_nested_block_and_clamps_index() {
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - { name: root }
  - { name: a, parent: root }
  - { name: b, parent: root }
  - { name: a_child, parent: a }
  - { name: b_child, parent: b }
  - { name: a_leaf, parent: a_child }
  - { name: c, parent: root }
"#,
    )
    .unwrap();
    fn names(doc: &UiDocument) -> Vec<&str> {
        doc.elements
            .iter()
            .map(|element| element.name.as_str())
            .collect()
    }

    doc.reorder_subtree("a", 1).unwrap();
    assert_eq!(
        names(&doc),
        ["root", "b", "b_child", "a", "a_child", "a_leaf", "c"]
    );
    let before = doc.clone();
    doc.reorder_subtree("a", 1).unwrap();
    assert_eq!(doc, before, "повтор того же индекса детерминирован");

    doc.reorder_subtree("a", usize::MAX).unwrap();
    assert_eq!(
        names(&doc),
        ["root", "b", "b_child", "c", "a", "a_child", "a_leaf"],
        "большой индекс зажимается в конец списка соседей"
    );
    doc.reorder_subtree("a", 0).unwrap();
    assert_eq!(
        names(&doc),
        ["root", "a", "a_child", "a_leaf", "b", "b_child", "c"]
    );
    let a = doc.find("a").unwrap();
    let child = doc.find("a_child").unwrap();
    let leaf = doc.find("a_leaf").unwrap();
    assert!(a < child && child < leaf, "родители остаются раньше детей");
    assert_eq!(doc.elements[a].parent.as_deref(), Some("root"));
    assert!(doc.reorder_subtree("missing", 0).is_err());
}

// --- Структурная валидация документа ----------------------------------------

#[test]
fn validation_accepts_valid_legacy_document() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: root
  - name: child
    parent: root
"#,
    )
    .unwrap();
    assert!(doc.validate().is_empty());
    let yaml = serde_yaml_ng::to_string(&doc).unwrap();
    let decoded: UiDocument = serde_yaml_ng::from_str(&yaml).unwrap();
    assert_eq!(decoded, doc, "старый YAML читается и пишется без миграции");
}

#[test]
fn validation_finds_structural_errors_and_indices() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
params:
  - { name: shared, value: 1 }
  - { name: shared, value: 2 }
elements:
  - name: a
    components:
      - tabs: { labels: [one], active: 2 }
      - dropdown: { options: [one], selected: 1 }
      - fragment:
          path: ""
          params: [{ name: local, value: 1 }, { name: local, value: 2 }]
  - { name: a, parent: ghost }
  - { name: b, parent: c }
  - { name: c, parent: b }
"#,
    )
    .unwrap();
    let issues = doc.validate();
    for expected in [
        "повторяющееся имя параметра «shared»",
        "повторяющееся имя параметра «local»",
        "повторяющееся имя элемента «a»",
        "родитель «ghost» не найден",
        "цикл родителей",
        "Tabs: активная вкладка",
        "Dropdown: выбранный пункт",
    ] {
        assert!(
            issues.iter().any(|issue| issue.message.contains(expected)),
            "нет диагностики «{expected}»: {issues:?}"
        );
    }
    assert!(issues
        .iter()
        .all(|issue| issue.severity == UiIssueSeverity::Error));
    assert!(issues
        .iter()
        .any(|issue| issue.element.as_deref() == Some("b")
            && issue.message.contains("цикл родителей")));
}

#[test]
fn validation_checks_animation_paths_types_and_times() {
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: panel
    components: [{ panel: {} }]
  - name: flag
    components: [{ checkbox: {} }]
animations:
  - name: broken
    duration: 1
    events:
      - { t: 0.5, name: hit }
      - { t: 1.5, name: hit }
    tracks:
      - path: missing.panel.color
        keys: [{ t: 0, value: [1, 1, 1, 1] }]
      - path: panel.panel.color
        keys: [{ t: 2, value: 1 }]
      - path: flag.checkbox.checked
        keys: [{ t: 0, value: 1 }]
      - path: panel.panel.corner_radius
        keys: [{ t: 1, value: 4 }, { t: 0.5, value: 2 }]
      - path: panel.panel.corner_radius
        keys: []
  - name: broken
    duration: 0
    tracks: []
  - name: nan_values
    duration: 1
    tracks:
      - path: panel.panel.corner_radius
        keys: [{ t: 0, value: 0 }]
"#,
    )
    .unwrap();
    doc.animations[2].tracks[0].keys[0].t = f32::NAN;
    doc.animations[2].tracks[0].keys[0].value = AnimValue::F32(f32::INFINITY);

    let issues = doc.validate();
    for expected in [
        "некорректный путь",
        "неанимируемое свойство",
        "тип значения не совпадает",
        "ключи трека не отсортированы",
        "повторяющееся имя события",
        "событие 1: время",
        "повторяющееся имя анимации",
        "длительность 0",
        "вне допустимой оси анимации",
        "значение содержит NaN или бесконечность",
    ] {
        assert!(
            issues.iter().any(|issue| issue.message.contains(expected)),
            "нет диагностики «{expected}»: {issues:?}"
        );
    }
    let wrong_type = issues
        .iter()
        .find(|issue| issue.message.contains("тип значения не совпадает"))
        .unwrap();
    assert_eq!(wrong_type.severity, UiIssueSeverity::Error);
    assert_eq!(wrong_type.element.as_deref(), Some("panel"));
    assert_eq!(wrong_type.animation.as_deref(), Some("broken"));
    assert_eq!(wrong_type.track, Some(1));
    assert!(issues.iter().any(|issue| {
        issue.severity == UiIssueSeverity::Warning
            && issue.track == Some(4)
            && issue.message.contains("трек не содержит ключей")
    }));
    assert!(issues.iter().any(|issue| {
        issue.severity == UiIssueSeverity::Warning
            && issue.animation.as_deref() == Some("broken")
            && issue.message.contains("анимация не содержит треков")
    }));
}

#[test]
fn glass_panel_roundtrip_runtime_and_batch() {
    let source = r#"
version: 1
elements:
  - name: glass
    transform:
      anchor_min: [0, 0]
      anchor_max: [0, 0]
      offsets: [20, 30, 320, 210]
    components:
      - glass_panel:
          tint: [0.8, 0.9, 1.0, 0.25]
          blur_radius: 20.0
          refraction_strength: 1.5
          corner_radius: 24.0
          border_width: 2.0
          border_opacity: 0.6
"#;
    let doc: UiDocument = serde_yaml_ng::from_str(source).unwrap();
    let saved = serde_yaml_ng::to_string(&doc).unwrap();
    assert!(saved.contains("glass_panel"));
    let reparsed: UiDocument = serde_yaml_ng::from_str(&saved).unwrap();
    assert_eq!(doc, reparsed);
    let mut rt = runtime_with_font(doc);
    assert_eq!(
        rt.get_property("glass.glass_panel.blur_radius").unwrap(),
        UiValue::F32(20.0)
    );
    rt.set_property("glass.glass_panel.blur_radius", UiValue::F32(7.0))
        .unwrap();
    assert_eq!(
        rt.get_property("glass.glass_panel.blur_radius").unwrap(),
        UiValue::F32(7.0)
    );
    let frame = rt.bake();
    assert!(frame.has_glass);
    assert_eq!(frame.verts.len(), 4);
    assert!(frame.verts.iter().all(|v| v.extra[0] == 2.0));
    assert!(frame
        .verts
        .iter()
        .all(|v| v.effect == [24.0, 1.5, 2.0, 0.6]));
}

#[test]
fn style_disabled_blocks_pointer_focus_click_and_runtime_activation() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: off
    transform: { offsets: [100, 100, 220, 140] }
    components:
      - style: { disabled: true }
      - button: { text: "Disabled" }
  - name: on
    transform: { offsets: [300, 100, 420, 140] }
    components:
      - style: {}
      - button: { text: "Enabled" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    assert!(!rt.hit_test(150.0, 120.0));
    rt.on_mouse_move(150.0, 120.0);
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 150.0, 120.0);
    assert!(
        rt.take_events().is_empty(),
        "disabled button must never emit UI events"
    );
    assert!(rt.hit_test(350.0, 120.0));
    rt.on_key(UiNavKey::Tab);
    assert!(
        rt.has_focus(),
        "enabled button should receive keyboard focus"
    );
    rt.on_key(UiNavKey::Enter);
    let events = rt.take_events();
    assert_eq!(
        events
            .iter()
            .filter(|event| event.kind == UiEventKind::Click)
            .count(),
        1
    );
    assert_eq!(events.last().unwrap().path, "on");

    rt.set_property("on.style.disabled", UiValue::Bool(true))
        .unwrap();
    assert_eq!(
        rt.get_property("on.style.disabled").unwrap(),
        UiValue::Bool(true)
    );
    assert!(
        !rt.has_focus(),
        "disabling focused widget must evict focus immediately"
    );
    assert!(!rt.has_focusable(), "both buttons are now disabled");
    assert!(!rt.hit_test(350.0, 120.0));
    rt.on_key(UiNavKey::Enter);
    assert!(rt.take_events().is_empty());

    rt.set_property("off.style.disabled", UiValue::Bool(false))
        .unwrap();
    rt.on_mouse_move(150.0, 120.0);
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.on_mouse_button(0, false, 150.0, 120.0);
    let events = rt.take_events();
    assert!(events
        .iter()
        .any(|e| e.kind == UiEventKind::Click && e.path == "off"));

    // A widget disabled between mouse down and mouse up must not deliver
    // a delayed Click event (and must discard any in-progress drag).
    rt.on_mouse_button(0, true, 150.0, 120.0);
    rt.set_property("off.style.disabled", UiValue::Bool(true))
        .unwrap();
    rt.on_mouse_button(0, false, 150.0, 120.0);
    assert!(rt
        .take_events()
        .iter()
        .all(|e| e.kind != UiEventKind::Click));
}

#[test]
fn style_disabling_edited_input_cancels_edit_without_emitting_change() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: input
    transform: { offsets: [100, 100, 320, 140] }
    components:
      - style: {}
      - text_input: { value: "Hello" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.on_mouse_button(0, true, 150.0, 120.0);
    assert!(rt.has_text_edit());
    rt.take_events();
    rt.set_property("input.style.disabled", UiValue::Bool(true))
        .unwrap();
    assert!(!rt.has_text_edit());
    assert!(!rt.has_focus());
    assert!(!rt.on_text_input("blocked"));
    rt.on_mouse_button(0, false, 150.0, 120.0);
    assert!(rt.take_events().is_empty());
    assert_eq!(
        rt.get_property("input.text_input.value").unwrap(),
        UiValue::Str("Hello".into())
    );
}

#[test]
fn disabled_container_blocks_descendant_mouse_focus_and_wheel_input() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: parent
    transform: { offsets: [50, 50, 400, 400] }
    components:
      - style: { disabled: true }
      - panel: {}
  - name: child
    parent: parent
    transform: { offsets: [100, 100, 220, 140] }
    components:
      - button: { text: "Nested" }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    assert!(!rt.hit_test(190.0, 170.0));
    assert!(!rt.has_focusable());
    rt.on_key(UiNavKey::Tab);
    assert!(!rt.has_focus());
    rt.on_mouse_button(0, true, 190.0, 170.0);
    rt.on_mouse_button(0, false, 190.0, 170.0);
    assert!(rt.take_events().is_empty());
    rt.set_property("parent.style.disabled", UiValue::Bool(false))
        .unwrap();
    assert!(rt.has_focusable());
    assert!(rt.hit_test(190.0, 170.0));
}

#[test]
fn variant_visual_states_reach_actual_ui_bake() {
    let source = include_str!("../../../assets/ui_styles/default.gstyle");
    let sheet = UiStyleSheet::from_yaml(source).unwrap();
    let mut doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: action
    transform: { offsets: [100, 100, 260, 145] }
    components:
      - style: { variants: { button: primary }, size_variants: { button: medium } }
      - button: { text: "Launch" }
"#,
    )
    .unwrap();
    let issues = resolve_ui_styles(&mut doc, &mut |_| Ok(sheet.clone()));
    assert!(issues.is_empty(), "{issues:?}");
    let mut rt = runtime_with_font(doc);
    let has_color = |rt: &mut UiRuntime, expected: [f32; 4]| {
        rt.bake()
            .verts
            .iter()
            .any(|v| v.color == expected && v.extra == [0.0; 2])
    };

    assert!(
        has_color(&mut rt, [0.20, 0.48, 0.95, 1.0]),
        "normal token must reach renderer"
    );
    rt.on_key(UiNavKey::Tab);
    assert!(
        has_color(&mut rt, [0.35, 0.62, 1.0, 1.0]),
        "focused palette must reach renderer"
    );
    rt.on_mouse_move(150.0, 120.0);
    assert!(
        has_color(&mut rt, [0.30, 0.58, 1.0, 1.0]),
        "hover color must remain functional"
    );
    rt.on_mouse_button(0, true, 150.0, 120.0);
    assert!(
        has_color(&mut rt, [0.12, 0.31, 0.78, 1.0]),
        "pressed palette must reach renderer"
    );

    rt.set_property("action.style.disabled", UiValue::Bool(true))
        .unwrap();
    assert!(
        has_color(&mut rt, [0.22, 0.25, 0.30, 0.55]),
        "disabled palette must reach renderer"
    );
    assert!(
        !rt.hit_test(150.0, 120.0),
        "disabled state must block pointer input"
    );
}

#[test]
fn disabled_scrollview_does_not_consume_wheel_input() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: scroll
    transform: { offsets: [100, 100, 300, 240] }
    components:
      - style: { disabled: true }
      - scroll_view: {}
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    assert!(!rt.on_mouse_wheel(0.0, -1.0, 150.0, 120.0));
    rt.set_property("scroll.style.disabled", UiValue::Bool(false))
        .unwrap();
    assert!(rt.on_mouse_wheel(0.0, -1.0, 150.0, 120.0));
}

#[test]
fn disabling_open_dropdown_closes_popup() {
    let doc: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: menu
    transform: { offsets: [100, 100, 300, 170] }
    components:
      - style: {}
      - dropdown: { options: ["One", "Two"] }
"#,
    )
    .unwrap();
    let mut rt = runtime_with_font(doc);
    rt.on_mouse_button(0, true, 150.0, 110.0);
    rt.on_mouse_button(0, false, 150.0, 110.0);
    let is_open = |rt: &UiRuntime| {
        rt.doc().elements[0]
            .components
            .iter()
            .any(|c| matches!(c, Component::Dropdown(d) if d.open))
    };
    assert!(is_open(&rt));
    rt.set_property("menu.style.disabled", UiValue::Bool(true))
        .unwrap();
    assert!(!is_open(&rt));
    assert!(!rt.hit_test(150.0, 110.0));
}

#[test]
fn switching_semantic_variant_preserves_element_identity_geometry_and_clicks() {
    let sheet =
        UiStyleSheet::from_yaml(include_str!("../../../assets/ui_styles/default.gstyle")).unwrap();
    let authored: UiDocument = serde_yaml_ng::from_str(
        r#"
version: 1
elements:
  - name: action
    transform: { offsets: [100, 100, 260, 145] }
    components:
      - style: { variants: { button: primary }, size_variants: { button: small } }
      - button: { text: "Confirm" }
"#,
    )
    .unwrap();
    for variant in ["primary", "secondary", "danger"] {
        let mut source = authored.clone();
        let Component::Style(style) = &mut source.elements[0].components[0] else {
            panic!("style")
        };
        style.variants.insert("button".into(), variant.into());
        let mut resolved = source.clone();
        let issues = resolve_ui_styles(&mut resolved, &mut |_| Ok(sheet.clone()));
        assert!(issues.is_empty(), "{issues:?}");
        assert_eq!(resolved.elements[0].name, authored.elements[0].name);
        assert_eq!(
            resolved.elements[0].transform,
            authored.elements[0].transform
        );
        let Component::Button(button) = &resolved.elements[0].components[1] else {
            panic!("button")
        };
        assert_eq!(button.text, "Confirm");
        assert_eq!(
            button.size, 12.0,
            "size variant must survive semantic variant change"
        );
        let mut runtime = runtime_with_font(resolved);
        runtime.on_mouse_move(150.0, 120.0);
        runtime.on_mouse_button(0, true, 150.0, 120.0);
        runtime.on_mouse_button(0, false, 150.0, 120.0);
        assert!(runtime
            .take_events()
            .iter()
            .any(|e| e.kind == UiEventKind::Click
                && e.path == "action"
                && e.value.as_deref() == Some("Confirm")));
    }
}
