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
