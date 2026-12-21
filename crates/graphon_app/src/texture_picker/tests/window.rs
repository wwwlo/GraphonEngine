use super::*;

fn field_ui(ui: &mut Ui) {
    super::super::field(
        ui,
        Id::new("window-placement"),
        None,
        None,
        Options::required("Карта"),
        || vec!["procedural:first".into()],
    );
}

fn open(h: &Harness) -> egui::FullOutput {
    let closed = h.frame(vec![], field_ui);
    h.click(Harness::text(&closed, "Карта").unwrap(), field_ui)
}

fn drag(h: &Harness, from: egui::Pos2, delta: egui::Vec2) -> egui::FullOutput {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        pressed,
        button: egui::PointerButton::Primary,
        modifiers: Modifiers::NONE,
    };
    h.frame(
        vec![egui::Event::PointerMoved(from), button(from, true)],
        field_ui,
    );
    for fraction in [0.35, 0.65, 1.0] {
        h.frame(
            vec![egui::Event::PointerMoved(from + delta * fraction)],
            field_ui,
        );
    }
    h.frame(vec![button(from + delta, false)], field_ui);
    h.frame(vec![], field_ui)
}

#[test]
fn title_moves_only_the_window_and_preserves_selection() {
    let h = Harness::new();
    crate::editor::fonts::install(&h.0);
    let shown = open(&h);
    let start = geometry(&h.0).window;
    let delta = egui::vec2(71.0, -43.0);
    drag(
        &h,
        Harness::text(&shown, "Выбрать текстуру").unwrap(),
        delta,
    );
    let moved = geometry(&h.0).window;
    assert!(
        (moved.min - start.min - delta).length() < 1.5,
        "title drag {start:?} -> {moved:?}"
    );
    assert_eq!(moved.size(), start.size());
    assert!(is_open(&h.0));
}

fn assert_top_padding_drag(x: impl FnOnce(Rect) -> f32) {
    let h = Harness::new();
    crate::editor::fonts::install(&h.0);
    open(&h);
    let before = geometry(&h.0).window;
    let delta = egui::vec2(48.0, -26.0);
    let start = egui::pos2(x(before), before.top() + 5.0);
    let hovered = h.frame(vec![egui::Event::PointerMoved(start)], field_ui);
    drag(&h, start, delta);
    let after = geometry(&h.0).window;
    assert!(
        (after.min - before.min - delta).length() < 1.5 && after.size() == before.size(),
        "top strip at {start:?}: {before:?} -> {after:?}"
    );
    assert_eq!(hovered.platform_output.cursor_icon, egui::CursorIcon::Grab);
    assert!(is_open(&h.0));
}

#[test]
fn top_padding_moves_from_center() {
    assert_top_padding_drag(|window| window.center().x);
}

#[test]
fn top_padding_moves_from_right_without_resizing() {
    assert_top_padding_drag(|window| window.right() - 3.0);
}

#[test]
fn title_ignores_outside_and_rounded_corner_but_not_visible_top_strip() {
    let h = Harness::new();
    open(&h);
    let bounds = geometry(&h.0).window;
    let delta = egui::vec2(24.0, 17.0);
    for start in [
        bounds.center_top() - egui::vec2(0.0, 2.0),
        bounds.min + egui::vec2(0.5, 0.5),
    ] {
        let hovered = h.frame(vec![egui::Event::PointerMoved(start)], field_ui);
        assert_ne!(hovered.platform_output.cursor_icon, egui::CursorIcon::Grab);
        drag(&h, start, delta);
        assert_eq!(geometry(&h.0).window, bounds);
    }
    let search = Harness::text(&h.frame(vec![], field_ui), "Поиск по имени или пути…");
    drag(&h, search.unwrap(), delta);
    assert_eq!(geometry(&h.0).window, bounds);
    h.frame(vec![press(Key::Escape)], field_ui);
    assert!(!is_open(&h.0));
}

#[test]
fn toolbar_matches_reference_with_editor_fonts() {
    let h = Harness::new();
    crate::editor::fonts::install(&h.0);
    let out = open(&h);
    let g = geometry(&h.0);
    let left = Harness::text(&out, "↻ Обновить").unwrap();
    let label = Harness::text(&out, "Размер значков").unwrap();
    assert!(
        (left.y - label.y).abs() <= 2.5 && (left.y - g.slider.center().y).abs() <= 2.5,
        "refresh: {left:?}, label: {label:?}, slider: {:?}",
        g.slider
    );
    assert!(
        (g.window.right() - PADDING - g.slider.right()).abs() <= 2.0,
        "slider not aligned with the right end of search: {:?}",
        g.slider
    );
}

#[test]
fn editor_exit_and_new_context_restore_changed_geometry_only() {
    use crate::{editor::test_session, editor_settings::EditorSettings};
    let path = std::env::temp_dir().join(format!(
        "graphon-texture-placement-{}.yaml",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut profile = EditorSettings::default();
    profile.ui.console_open = true;
    profile.favorite_assets = vec!["sentinel.gmat".into()];
    profile.save_to(&path).unwrap();
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains("texture_picker_bounds"),
        "old profiles have no picker key"
    );
    let (wanted, original_ui) = {
        let mut session = test_session();
        let h = Harness::new();
        session.texture_picker_geometry.bind(&h.0);
        let mut profile = EditorSettings::load_from(&path).unwrap();
        session.apply_ui_settings(&profile.ui, &profile.viewport, false, false);
        let original_ui = session.ui_snapshot();
        open(&h);
        assert!(session.ui_snapshot().texture_picker_bounds.is_none());
        let delta = egui::vec2(-140.0, 29.0);
        let before = geometry(&h.0).window;
        let from = before.center_top() + egui::vec2(0.0, 5.0);
        drag(&h, from, delta);
        let moved = geometry(&h.0);
        let growth = egui::vec2(54.0, -38.0);
        drag(&h, moved.grip.corner.center(), growth);
        let wanted = geometry(&h.0).window;
        assert!((wanted.size() - moved.window.size() - growth).length() < 1.5);
        assert!((wanted.min - moved.window.min).length() < 1.5);
        h.frame(vec![press(Key::Escape)], field_ui);
        assert!(!is_open(&h.0));
        assert!(
            EditorSettings::load_from(&path)
                .unwrap()
                .ui
                .texture_picker_bounds
                .is_none(),
            "a gesture does not write the profile"
        );
        profile.ui = session.ui_snapshot();
        assert!(profile.ui.texture_picker_bounds.is_some());
        profile.save_to(&path).unwrap();
        (wanted, original_ui)
    };

    let h = Harness::new();
    let mut fresh = test_session();
    fresh.texture_picker_geometry.bind(&h.0);
    let loaded = EditorSettings::load_from(&path).unwrap();
    fresh.apply_ui_settings(&loaded.ui, &loaded.viewport, false, false);
    assert!(
        !is_open(&h.0),
        "opening the editor must not open the picker"
    );
    open(&h);
    let actual = geometry(&h.0).window;
    assert!(
        (actual.min - wanted.min).length() < 1.5 && (actual.size() - wanted.size()).length() < 1.5
    );
    assert_eq!(loaded.favorite_assets, ["sentinel.gmat"]);
    let mut rest = fresh.ui_snapshot();
    rest.texture_picker_bounds = None;
    assert_eq!(rest, original_ui);
    std::fs::remove_file(path).unwrap();
}

#[test]
fn title_clamps_at_viewport_edges_and_does_not_consume_other_gestures() {
    let h = Harness::new();
    let out = open(&h);
    let default = geometry(&h.0);
    assert!((default.window.center() - egui::pos2(640.0, 360.0)).length() < 1.5);
    let delta = egui::vec2(-2700.0, 1700.0);
    drag(&h, Harness::text(&out, "Выбрать текстуру").unwrap(), delta);
    let corner = geometry(&h.0);
    assert!(
        (corner.window.left() - 8.0).abs() < 1.5 && (corner.window.bottom() - 712.0).abs() < 1.5
    );
    drag(&h, corner.slider.center(), egui::vec2(31.0, 0.0));
    let scaled = geometry(&h.0);
    assert_eq!(scaled.window, corner.window);
    assert!(scaled.row_height > corner.row_height);
    drag(&h, scaled.panes.list.center(), egui::vec2(22.0, -14.0));
    assert_eq!(geometry(&h.0).window, scaled.window);
    assert!(is_open(&h.0));
}

#[test]
fn invalid_saved_bounds_and_constrained_viewport_do_not_corrupt_layout() {
    let prefs = Preferences::default();
    let pos = Placement::default();
    let normal = Rect::from_min_size(egui::pos2(35.0, 22.0), egui::vec2(1280.0, 720.0));
    for invalid in [[f32::NAN, 0.0, 500.0, 340.0], [23.0, 34.0, -1.0, 4.0]] {
        prefs.window.restore(Some(invalid));
        assert!(prefs.window.snapshot().is_none());
        assert_eq!(pos.resolve(normal, &prefs).center(), normal.center());
    }
    let wanted = [455.0, 135.0, 562.0, 478.0];
    prefs.window.restore(Some(wanted));
    let narrow = Rect::from_min_size(egui::pos2(13.0, 27.0), egui::vec2(380.0, 330.0));
    let clamped = pos.resolve(narrow, &prefs);
    assert!(narrow.contains_rect(clamped));
    assert_eq!(prefs.window.snapshot(), Some(wanted));
    let restored = pos.resolve(normal, &prefs);
    assert_eq!(restored.min, normal.min + egui::vec2(wanted[0], wanted[1]));
    assert_eq!(restored.size(), egui::vec2(wanted[2], wanted[3]));
}
