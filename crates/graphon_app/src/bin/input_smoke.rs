//! Смоук менеджера ввода (2026-11-01): «ручной» прогон карты .geim по
//! конвейеру — каноника ассета → InputManager (грани/оси/колесо) →
//! per-user оверрайды ребиндинга (файл → эффективная карта) → окно «Ввод»
//! (тексты кадра, dock + float). Без GPU: egui headless по образцу
//! страж-тестов (egui-layout-guard).
//!
//! Прогон: `cargo run -p graphon_app --bin input_smoke` из корня репо.

use graphon_app::input::Binding;
use graphon_app::input_map::{InputBindings, InputMapAsset};
use graphon_app::world::World;
use winit::keyboard::KeyCode;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    // ── Шаг 1: каноника .geim round-trip ──
    let map = InputMapAsset::default_map();
    let text = map.to_geim_string().expect("сериализация .geim");
    let parsed = InputMapAsset::from_geim_str(&text).expect("разбор .geim");
    assert_eq!(map, parsed, "round-trip бит-в-бит");
    assert!(text.starts_with("version: 1"), "заголовок версии: {text}");
    assert!(
        text.contains("KeyW") && text.contains("MouseLeft"),
        "привязки читаемы: {text}"
    );
    log::info!("шаг 1 ок: .geim каноничен ({} байт)", text.len());

    // ── Шаг 2: менеджер — грани, оси, колесо ──
    let mut manager = graphon_app::input_map::InputManager::new(map.clone());
    manager.set_key(KeyCode::Space, true);
    assert!(manager.state().action("jump"), "Space → jump");
    assert!(manager.state().pressed("jump"), "грань первого кадра");
    assert_eq!(manager.state().axis("move_up"), 1.0, "ось: Space − Ctrl");
    manager.end_frame();
    assert!(!manager.state().pressed("jump"), "грань один кадр");
    assert!(manager.state().action("jump"), "зажатие живёт");
    manager.set_key(KeyCode::KeyW, true);
    manager.set_key(KeyCode::KeyS, true);
    assert_eq!(manager.state().axis("move_forward"), 0.0, "W и S гасятся");
    manager.wheel(true);
    assert_eq!(manager.state().axis("move_up"), 1.0);
    manager.end_frame();
    manager.release_all();
    assert!(!manager.state().action("jump"), "release_all");
    log::info!("шаг 2 ок: менеджер (грани/оси/колесо/release)");

    // ── Шаг 3: per-user оверрайды — ребиндинг через файл ──
    let dir = std::env::temp_dir().join("graphon_input_smoke");
    std::fs::create_dir_all(&dir).expect("tempdir");
    let overrides_path = dir.join("input_overrides.yaml");
    std::env::set_var("GRAPHON_INPUT", &overrides_path);
    let mut bindings = InputBindings::new();
    // Файла карты нет — встроенный дефолт, но rel задан: оверрайды пишутся.
    bindings.assign_if_changed(Some("input/default.geim"));
    bindings.sync();
    bindings.overrides.set_action_bindings(
        "input/default.geim",
        "jump",
        vec![Binding::Key(KeyCode::KeyF)],
    );
    bindings.overrides.save();
    // Свежий экземпляр — как перезапуск редактора/плеера.
    let mut reloaded = InputBindings::new();
    reloaded.assign_if_changed(Some("input/default.geim"));
    reloaded.sync();
    assert_eq!(
        reloaded.effective_map().action("jump").unwrap().bindings,
        vec![Binding::Key(KeyCode::KeyF)],
        "ребиндинг доехал через файл"
    );
    // Сброс оверрайда — дефолт ассета.
    reloaded
        .overrides
        .reset_action("input/default.geim", "jump");
    reloaded.overrides.save();
    let mut clean = InputBindings::new();
    clean.assign_if_changed(Some("input/default.geim"));
    clean.sync();
    assert_eq!(
        clean.effective_map().action("jump").unwrap().bindings,
        map.action("jump").unwrap().bindings,
        "сброс оверрайда вернул дефолт"
    );
    let _ = std::fs::remove_dir_all(&dir);
    log::info!("шаг 3 ок: оверрайды per-user через GRAPHON_INPUT-файл");

    // ── Шаг 4: окно «Ввод» — тексты кадра, док и плавающее ──
    let ctx = egui::Context::default();
    ctx.all_styles_mut(|s| s.animation_time = 0.0);
    let mut world = World::new();
    for docked in [true, false] {
        let mut session = graphon_app::editor::test_session();
        session.input_window_open = true;
        session.input_window_docked = docked;
        let mut local = InputBindings::new();
        local.assign_if_changed(Some("input/default.geim"));
        local.sync();
        // Плавающее окно: первый прогон — sizing-пасс, проверяем второй.
        let mut texts = Vec::new();
        for _ in 0..2 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if docked {
                        graphon_app::input_window::docked_ui(
                            ui,
                            &mut world,
                            &mut session,
                            &mut local,
                        );
                    } else {
                        graphon_app::input_window::float_ui(
                            ui,
                            &mut world,
                            &mut session,
                            &mut local,
                        );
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
        for needle in ["Ребиндинг", "Правка карты", "Действия", "Оси"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док={docked}: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        log::info!("шаг 4 ок: окно «Ввод» видимо (док={docked})");
    }

    log::info!("смоук ок: карта ввода .geim + менеджер + ребиндинг + окно");
}
