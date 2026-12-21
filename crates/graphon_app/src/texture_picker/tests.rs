mod window;

use super::*;
use egui::Rect;
use std::cell::Cell;

pub(crate) struct Harness(pub Context);

impl Harness {
    pub(crate) fn new() -> Self {
        let ctx = Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        Self(ctx)
    }

    pub(crate) fn frame(
        &self,
        events: Vec<egui::Event>,
        mut draw: impl FnMut(&mut Ui),
    ) -> egui::FullOutput {
        let mut out = self.0.run_ui(
            egui::RawInput {
                screen_rect: Some(Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| draw(ui));
            },
        );
        out.textures_delta.clear();
        out
    }

    pub(crate) fn text(out: &egui::FullOutput, value: &str) -> Option<egui::Pos2> {
        out.shapes.iter().rev().find_map(|s| match &s.shape {
            egui::epaint::Shape::Text(t) if t.galley.job.text == value => {
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                s.clip_rect
                    .expand(0.5)
                    .contains_rect(rect)
                    .then_some(rect.center())
            }
            _ => None,
        })
    }

    pub(crate) fn click(&self, pos: egui::Pos2, mut draw: impl FnMut(&mut Ui)) -> egui::FullOutput {
        let button = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        self.frame(
            vec![egui::Event::PointerMoved(pos), button(true)],
            &mut draw,
        );
        self.frame(vec![button(false)], &mut draw);
        self.frame(vec![], &mut draw)
    }
}

fn press(key: Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn texture_picker_virtualizes_search_and_cancel() {
    let h = Harness::new();
    h.0.set_zoom_factor(1.5);
    let scans = Cell::new(0);
    let mut value = String::new();
    let mut draw = |ui: &mut Ui| {
        path_field(
            ui,
            Id::new("texture_guard"),
            &mut value,
            Options::required("Из библиотеки"),
            || {
                scans.set(scans.get() + 1);
                (0..10_000)
                    .map(|i| format!("procedural:folder_{i:05}/entry_{i:05}"))
                    .collect()
            },
        );
    };
    let closed = h.frame(vec![], &mut draw);
    assert_eq!(scans.get(), 0);
    let open = h.click(Harness::text(&closed, "Из библиотеки").unwrap(), &mut draw);
    assert!(is_open(&h.0));
    assert_eq!(scans.get(), 1);
    assert!(Harness::text(&open, "Выбрать").is_some());
    assert!(Harness::text(&open, "Предпросмотр").is_some());
    assert!(Harness::text(&open, "(нет)").is_none());
    assert!(open.shapes.len() < 150, "all 10,000 rows must not be drawn");
    let found = h.frame(
        vec![egui::Event::Text("FoLdEr_09999 entry".into())],
        &mut draw,
    );
    assert!(
        Harness::text(&found, "entry_09999").is_some(),
        "поиск получает фокус и находит по пути"
    );
    let chosen = h.click(Harness::text(&found, "entry_09999").unwrap(), &mut draw);
    assert!(
        Harness::text(&chosen, "Из библиотеки").is_some(),
        "preview does not mutate field"
    );
    h.frame(vec![press(Key::Escape)], &mut draw);
    let closed = h.frame(vec![], &mut draw);
    assert!(Harness::text(&closed, "Выбрать текстуру").is_none());
    assert!(value.is_empty());
    assert_eq!(scans.get(), 1);
}

#[test]
fn texture_picker_graph_param_assigns_exact_library_key() {
    use graphon_render::shader_graph::{SgParamValue, SgTexture};
    use graphon_render::textures::TextureAsset;
    let h = Harness::new();
    let mut world = crate::world::World::new();
    let key = "assets/subdir/VolumeTest.ktx2";
    Arc::make_mut(&mut world.textures).push_asset(TextureAsset::from_rgba(
        key.into(),
        &[0u8; 4],
        1,
        1,
    ));
    Arc::make_mut(&mut world.textures).push_asset(TextureAsset::from_rgba(
        "assets/other/VolumeTest.ktx2".into(),
        &[0u8; 4],
        1,
        1,
    ));
    let mut value = SgParamValue::Texture(SgTexture::default());
    let mut draw = |ui: &mut Ui| {
        crate::sg_blackboard::param_value_ui(
            ui,
            Id::new("sg_param_texture_guard"),
            &mut value,
            Some(&world),
            None,
            false,
            None,
            false,
        );
    };
    let closed = h.frame(vec![], &mut draw);
    h.click(Harness::text(&closed, "(белый)").unwrap(), &mut draw);
    let found = h.frame(vec![egui::Event::Text("subdir volume".into())], &mut draw);
    assert!(Harness::text(&found, "other/VolumeTest.ktx2").is_none());
    let selected = h.click(Harness::text(&found, "VolumeTest.ktx2").unwrap(), &mut draw);
    assert!(Harness::text(&selected, "Выбрать").is_some());
    h.frame(vec![press(Key::Enter)], &mut draw);
    let SgParamValue::Texture(texture) = value else {
        panic!("тип SG значения изменён")
    };
    assert_eq!(texture.path, key);
}

#[test]
fn texture_picker_blocks_commit_after_target_switch() {
    let h = Harness::new();
    bind_scope(&h.0, Id::new("object_a"));
    let mut value = String::new();
    let mut draw = |ui: &mut Ui| {
        path_field(
            ui,
            Id::new("same_slot"),
            &mut value,
            Options::required("Нет карты"),
            || vec!["procedural:first".into(), "procedural:second".into()],
        );
    };
    let closed = h.frame(vec![], &mut draw);
    h.click(Harness::text(&closed, "Нет карты").unwrap(), &mut draw);
    h.frame(vec![press(Key::ArrowDown)], &mut draw);
    bind_scope(&h.0, Id::new("object_b"));
    h.frame(vec![press(Key::Enter)], &mut draw);
    assert!(!is_open(&h.0));
    let closed = h.frame(vec![], &mut draw);
    assert!(
        Harness::text(&closed, "Нет карты").is_some(),
        "старая карта не присваивается новому объекту"
    );
    h.click(Harness::text(&closed, "Нет карты").unwrap(), &mut draw);
    h.frame(vec![press(Key::ArrowDown)], &mut draw);
    h.frame(vec![press(Key::Enter)], &mut draw);
    assert_eq!(
        value, "procedural:first",
        "выбор клавиатурой применён только к живому контексту"
    );
}

#[test]
fn texture_picker_drop_keeps_existing_assignment_without_opening_modal() {
    use crate::content_browser::{AssetKind, DragAsset};
    let h = Harness::new();
    let mut path = String::new();
    let mut draw = |ui: &mut Ui| {
        if egui::DragAndDrop::payload::<DragAsset>(ui.ctx()).is_none() {
            egui::DragAndDrop::set_payload(
                ui.ctx(),
                DragAsset {
                    key: "assets/textures/source.png".into(),
                    rel: "textures/source.png".into(),
                    label: "source.png".into(),
                    kind: AssetKind::Texture,
                },
            );
        }
        match crate::editor::inspector::asset_pick_ui(
            ui,
            Id::new("texture_picker_dnd"),
            &[AssetKind::Texture],
            None,
        ) {
            PickChange::Assign(rel) => path = rel,
            PickChange::None | PickChange::Clear => {}
        }
    };
    let frame = h.frame(vec![], &mut draw);
    let pos = Harness::text(&frame, "(нет)").unwrap();
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    h.frame(
        vec![egui::Event::PointerMoved(pos), button(true)],
        &mut draw,
    );
    h.frame(vec![button(false)], &mut draw);
    assert_eq!(path, "textures/source.png");
    assert!(!is_open(&h.0));
    assert!(egui::DragAndDrop::payload::<DragAsset>(&h.0).is_none());
}

fn geometry(ctx: &Context) -> Geometry {
    let store = ctx.data(|d| d.get_temp::<Shared>(state_id())).unwrap();
    let state = store.lock().unwrap();
    state
        .dialog
        .as_ref()
        .and_then(|d| d.geometry)
        .expect("открытый пикер")
}

#[test]
fn texture_picker_resize_controls_are_visible() {
    for (px, ppp) in [
        (egui::vec2(1280.0, 720.0), 1.0),
        (egui::vec2(1280.0, 720.0), 1.5),
        (egui::vec2(2560.0, 1440.0), 2.0),
    ] {
        let h = Harness::new();
        let value = std::cell::RefCell::new(String::new());
        let points = Cell::new(px / ppp);
        let run = |events| {
            let mut raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(egui::Pos2::ZERO, points.get())),
                events,
                ..Default::default()
            };
            raw.viewports
                .entry(egui::ViewportId::ROOT)
                .or_default()
                .native_pixels_per_point = Some(ppp);
            let mut full = h.0.run_ui(raw, |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    path_field(
                        ui,
                        Id::new("texture_picker_resize_guard"),
                        &mut value.borrow_mut(),
                        Options::required("Из библиотеки"),
                        || {
                            (0..1000)
                                .map(|i| format!("procedural:folder/entry_{i:04}"))
                                .collect()
                        },
                    );
                });
            });
            full.textures_delta.clear();
            full
        };
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let click = |pos| {
            run(vec![egui::Event::PointerMoved(pos), button(pos, true)]);
            run(vec![button(pos, false)]);
            run(vec![])
        };
        let drag = |from: egui::Pos2, delta: egui::Vec2| {
            run(vec![egui::Event::PointerMoved(from), button(from, true)]);
            // Two movement frames catch cumulative delta applied twice.
            run(vec![egui::Event::PointerMoved(from + delta * 0.5)]);
            run(vec![egui::Event::PointerMoved(from + delta)]);
            run(vec![button(from + delta, false)]);
            run(vec![])
        };
        let controls = |out: &egui::FullOutput| {
            for label in [
                "Выбрать текстуру",
                "Размер значков",
                "Предпросмотр",
                "Выбрать",
                "Отмена",
            ] {
                assert!(
                    Harness::text(out, label).is_some(),
                    "{label:?} clipped at {px:?} {ppp}×"
                );
            }
        };

        let start = run(vec![]);
        let open = click(Harness::text(&start, "Из библиотеки").unwrap());
        controls(&open);
        assert!((h.0.pixels_per_point() - ppp).abs() <= 0.01);
        let before = geometry(&h.0);
        let slider = before.slider;
        drag(slider.center(), egui::vec2(slider.width() * 0.44, 0.0));
        let large = geometry(&h.0);
        assert!(
            large.row_height > before.row_height + 15.0,
            "ползунок увеличивает строки"
        );
        drag(
            large.slider.center(),
            egui::vec2(-large.slider.width() * 0.44, 0.0),
        );
        let small = geometry(&h.0);
        assert!(
            small.row_height < large.row_height - 25.0,
            "ползунок уменьшает строки"
        );

        let out = drag(small.grip.right.center(), egui::vec2(38.0, 0.0));
        controls(&out);
        let wider = geometry(&h.0);
        assert!((wider.window.width() - small.window.width() - 38.0).abs() <= 1.0);
        assert_eq!(wider.window.height(), small.window.height());
        assert!(wider.panes.list.width() >= small.panes.list.width() + 37.0);
        drag(wider.grip.right.center(), egui::vec2(-34.0, 0.0));
        let narrower = geometry(&h.0);
        assert!((wider.window.width() - narrower.window.width() - 34.0).abs() <= 1.0);

        // At high DPI the initial height is already clamped to the viewport.
        drag(narrower.grip.bottom.center(), egui::vec2(0.0, -49.0));
        let shorter = geometry(&h.0);
        assert!((narrower.window.height() - shorter.window.height() - 49.0).abs() <= 1.0);
        assert!(shorter.panes.list.height() < narrower.panes.list.height() - 20.0);
        drag(shorter.grip.bottom.center(), egui::vec2(0.0, 21.0));
        let taller = geometry(&h.0);
        assert!((taller.window.height() - shorter.window.height() - 21.0).abs() <= 1.0);
        assert!(taller.panes.list.height() > shorter.panes.list.height() + 9.0);

        drag(taller.grip.corner.center(), egui::vec2(30.0, 19.0));
        let bigger = geometry(&h.0);
        let grow = bigger.window.size() - taller.window.size();
        assert!(
            (grow - egui::vec2(30.0, 19.0)).length() <= 1.5,
            "угол {grow:?}"
        );
        drag(bigger.grip.corner.center(), egui::vec2(-22.0, -13.0));
        let smaller = geometry(&h.0);
        let shrink = bigger.window.size() - smaller.window.size();
        assert!(
            (shrink - egui::vec2(22.0, 13.0)).length() <= 1.5,
            "угол {shrink:?}"
        );

        let out = drag(smaller.panes.divider.center(), egui::vec2(0.0, -45.0));
        controls(&out);
        let enlarged_preview = geometry(&h.0);
        assert!(enlarged_preview.panes.list.height() < smaller.panes.list.height() - 42.0);
        assert!(enlarged_preview.preview.height() > smaller.preview.height() + 42.0);
        let out = drag(
            enlarged_preview.panes.divider.center(),
            egui::vec2(0.0, 30.0),
        );
        controls(&out);
        let retained = geometry(&h.0);
        assert!(retained.preview.height() < enlarged_preview.preview.height() - 27.0);
        assert!(retained.panes.list.height() > enlarged_preview.panes.list.height() + 27.0);
        assert!(retained.window.contains_rect(retained.preview));
        assert!(value.borrow().is_empty());

        let searched = run(vec![egui::Event::Text("entry_0999".into())]);
        assert!(
            Harness::text(&searched, "entry_0999").is_some(),
            "поиск снова в фокусе после drag"
        );
        let before_tab = h.0.memory(|mem| mem.focused()).unwrap();
        run(vec![press(Key::Tab)]);
        assert!(is_open(&h.0));
        assert_ne!(
            h.0.memory(|mem| mem.focused()),
            Some(before_tab),
            "фокус Tab не заблокирован"
        );
        run(vec![press(Key::Escape)]);
        assert!(!is_open(&h.0));
        assert!(value.borrow().is_empty());

        let closed = run(vec![]);
        let open = click(Harness::text(&closed, "Из библиотеки").unwrap());
        controls(&open);
        let reopened = geometry(&h.0);
        assert!((reopened.window.size() - retained.window.size()).length() <= 1.5);
        assert!((reopened.preview.height() - retained.preview.height()).abs() <= 1.5);
        assert_eq!(reopened.row_height, retained.row_height);
        points.set(egui::vec2(400.0, 330.0));
        let cramped = run(vec![]);
        controls(&cramped);
        let clipped_window = geometry(&h.0).window;
        assert!(Rect::from_min_size(egui::Pos2::ZERO, points.get()).contains_rect(clipped_window));
        points.set(egui::vec2(350.0, 330.0)); // Minimum 334-point dialog.
        let narrow = run(vec![]);
        controls(&narrow);
        let assets = Harness::text(&narrow, "↻ Обновить").unwrap();
        let label = Harness::text(&narrow, "Размер значков").unwrap();
        let narrow_layout = geometry(&h.0);
        assert!(
            label.y > assets.y + 2.0,
            "narrow toolbar keeps both groups intact"
        );
        assert!((narrow_layout.slider.center().y - label.y).abs() <= 2.5);
        assert!(narrow_layout.window.contains_rect(narrow_layout.slider));
        points.set(px / ppp);
        controls(&run(vec![]));
        assert!((geometry(&h.0).window.size() - retained.window.size()).length() <= 1.5);

        run(vec![egui::Event::Text("entry_0999".into())]);
        run(vec![press(Key::ArrowDown)]);
        run(vec![press(Key::Enter)]);
        assert_eq!(&*value.borrow(), "procedural:folder/entry_0999");
        assert!(!is_open(&h.0));
    }
}
