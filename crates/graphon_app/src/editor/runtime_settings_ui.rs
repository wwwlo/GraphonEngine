//! Searchable engine settings, backed by the same typed catalog as the runtime.

use super::EditorSession;
use crate::world::World;
use graphon_runtime_config::{
    Apply, Category, Effective, Key, Kind, Overrides, RuntimeConfig, Source, Value,
};
use std::collections::BTreeMap;

const RESTART: &str = "Применится после перезапуска";
const SEARCH: &str = "Название или переменная окружения";

pub(crate) struct State {
    pub(crate) advanced: bool,
    pub(crate) overrides: Overrides,
    category: Category,
    search: String,
    drafts: BTreeMap<Key, String>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            advanced: false,
            overrides: Overrides::default(),
            category: Category::Cpu,
            search: String::new(),
            drafts: BTreeMap::new(),
        }
    }
}

pub(super) fn show(ui: &mut egui::Ui, world: &World, session: &mut EditorSession) {
    let aliases = |key| match key {
        Key::Icons => Value::Bool(session.show_icons),
        Key::BehaviorMt => Value::Bool(world.behavior_multithreading),
        Key::BehaviorThreads => Value::Integer(world.behavior_worker_count() as u32),
        Key::RenderScale => Value::Float(world.render_scale),
        Key::NormalsMode => Value::Text(world.normals_mode.as_key().into()),
        Key::TriangleGi => Value::Text(world.ray_backend.resolved().label().into()),
        Key::DirectionalSh => Value::Text(world.gi_mode.name_ru().into()),
        _ => key.spec().default.clone(),
    };
    settings(
        ui,
        &mut session.runtime_settings,
        graphon_runtime_config::editor_runtime(),
        aliases,
    );
}

fn settings(
    ui: &mut egui::Ui,
    state: &mut State,
    runtime: Option<&RuntimeConfig>,
    alias_value: impl Fn(Key) -> Value,
) {
    ui.label("Параметры движка");
    ui.add(
        egui::TextEdit::singleline(&mut state.search)
            .id_salt("engine_settings_search")
            .hint_text(SEARCH)
            .desired_width(245.0)
            .char_limit(96),
    );
    let filter = state.search.trim().to_lowercase();
    if filter.is_empty() {
        egui::ComboBox::from_id_salt("engine_settings_category")
            .selected_text(state.category.label())
            .width(210.0)
            .show_ui(ui, |ui| {
                for category in Category::ALL {
                    ui.selectable_value(&mut state.category, category, category.label());
                }
            });
    }
    ui.small("Запуск из окружения имеет приоритет. Настройки сохраняются при закрытии редактора.");
    let pending = runtime.map_or(0, |config| {
        Key::ALL
            .iter()
            .filter(|&&key| config.is_pending(key, &state.overrides))
            .count()
    });
    if pending > 0 {
        ui.colored_label(
            ui.visuals().warn_fg_color,
            format!("Ожидают перезапуска: {pending}"),
        );
    }
    ui.separator();
    egui::ScrollArea::vertical()
        .id_salt("engine_settings_rows")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut found = false;
            for category in Category::ALL {
                if filter.is_empty() && category != state.category {
                    continue;
                }
                let keys = Key::ALL.iter().copied().filter(|key| {
                    let spec = key.spec();
                    spec.category == category
                        && (filter.is_empty()
                            || [
                                spec.label,
                                spec.env,
                                spec.explanation,
                                spec.category.label(),
                            ]
                            .iter()
                            .any(|text| text.to_lowercase().contains(&filter)))
                });
                for (index, key) in keys.enumerate() {
                    found = true;
                    if index == 0 && !filter.is_empty() {
                        ui.strong(category.label());
                        ui.add_space(4.0);
                    }
                    ui.push_id(key, |ui| setting_row(ui, state, runtime, key, &alias_value));
                    ui.add_space(8.0);
                }
            }
            if !found {
                ui.label("Настройки не найдены.");
                if ui.button("Очистить поиск").clicked() {
                    state.search.clear();
                }
            }
        });
}

fn setting_row(
    ui: &mut egui::Ui,
    state: &mut State,
    runtime: Option<&RuntimeConfig>,
    key: Key,
    alias_value: &impl Fn(Key) -> Value,
) {
    let spec = key.spec();
    ui.strong(spec.label);
    ui.label(egui::RichText::new(spec.env).small().monospace().weak())
        .on_hover_text(spec.explanation);
    if spec.apply == Apply::Existing {
        ui.label(spec.explanation);
        let external = runtime.and_then(|config| config.external(key));
        ui.small(format!("Сейчас: {}", alias_value(key).label()));
        if let Some(value) = external {
            let label = if key == Key::RenderScale {
                "Стартовое значение из окружения"
            } else {
                "Из окружения"
            };
            ui.small(format!("{label}: {}", value.label()));
        } else if runtime.is_some_and(|config| config.invalid_environment(key)) {
            ui.small("Недопустимое значение переменной окружения проигнорировано.");
        }
        return;
    }

    let mut requested = state
        .overrides
        .get(key)
        .unwrap_or_else(|| spec.default.clone());
    let mut changed = false;
    ui.horizontal_wrapped(|ui| {
        changed |= edit_value(ui, key, &mut requested, &mut state.drafts);
        if ui
            .add_enabled(requested != spec.default, egui::Button::new("Сбросить"))
            .clicked()
        {
            state.drafts.remove(&key);
            requested = spec.default.clone();
            changed = true;
        }
    });
    if changed && state.overrides.set(key, requested).is_ok() {
        if let Some(config) = runtime {
            if config.apply_live(key, &state.overrides) && key == Key::EguiRayon {
                super::tessellation::set_parallel(
                    ui.ctx(),
                    config.current(key).value == Value::Bool(true),
                );
            }
        }
    }
    ui.label(egui::RichText::new(spec.explanation).small());
    let current = runtime.map_or_else(
        || Effective {
            source: Source::Default,
            value: spec.default.clone(),
        },
        |config| config.current(key),
    );
    let default = spec.default.label();
    match spec.apply {
        Apply::Restart => {
            ui.small(format!(
                "Сейчас: {} · по умолчанию: {default}",
                current.value.label()
            ));
            if runtime.is_some_and(|config| config.is_pending(key, &state.overrides)) {
                ui.colored_label(ui.visuals().warn_fg_color, RESTART);
            } else {
                ui.small(RESTART);
            }
        }
        Apply::Hot => {
            ui.small(format!(
                "Применяется сразу · сейчас: {} · по умолчанию: {default}",
                current.value.label()
            ));
        }
        Apply::NextUse => {
            ui.small(format!(
                "При следующем запуске операции · значение: {} · по умолчанию: {default}",
                current.value.label()
            ));
        }
        Apply::Existing => unreachable!(),
    }
    if runtime.is_some_and(|config| config.external(key).is_some()) {
        ui.small(
            "Из окружения. Чтобы использовать сохранённое значение, запустите без этой переменной.",
        );
    } else if runtime.is_some_and(|config| config.invalid_environment(key)) {
        ui.small("Недопустимое значение переменной окружения проигнорировано.");
    }
    if current.source == Source::Constrained {
        ui.small("Отключено: режим несовместим с другим активным режимом Proxy BVH.");
    }
}

fn edit_value(
    ui: &mut egui::Ui,
    key: Key,
    value: &mut Value,
    drafts: &mut BTreeMap<Key, String>,
) -> bool {
    match (key.spec().kind, &mut *value) {
        (Kind::Switch(_), Value::Bool(value)) => ui.checkbox(value, "Включено").changed(),
        (Kind::Integer { min, max }, Value::Integer(value)) => ui
            .add(
                egui::DragValue::new(value)
                    .range(min..=max)
                    .update_while_editing(false),
            )
            .changed(),
        (Kind::Float { min, max }, _) => {
            edit_float(ui, value, min, max, key.spec().default == Value::Auto)
        }
        (Kind::Choice(choices), Value::Text(value)) => {
            let before = value.clone();
            let label = match value.as_ref() {
                "off" => "Выкл.",
                "auto" => "Авто",
                token => token,
            };
            egui::ComboBox::from_id_salt("choice")
                .selected_text(label)
                .width(140.0)
                .show_ui(ui, |ui| {
                    for &choice in choices {
                        let label = match choice {
                            "off" => "Выкл.",
                            "auto" => "Авто",
                            _ => choice,
                        };
                        ui.selectable_value(value, choice.into(), label);
                    }
                });
            *value != before
        }
        (Kind::Text(_), Value::Text(value)) => {
            let draft = drafts.entry(key).or_insert_with(|| value.to_string());
            let response = ui.add(
                egui::TextEdit::singleline(draft)
                    .desired_width(150.0)
                    .char_limit(1024),
            );
            let mut requested = Overrides::default();
            let valid = requested
                .set(key, Value::Text(draft.trim().to_owned().into()))
                .is_ok();
            if !valid {
                ui.colored_label(ui.visuals().error_fg_color, "Некорректный список");
            }
            let apply = ui
                .add_enabled(
                    valid && draft.trim() != value.as_ref(),
                    egui::Button::new("Подтвердить"),
                )
                .clicked();
            if apply
                || (valid
                    && response.lost_focus()
                    && ui.input(|input| input.key_pressed(egui::Key::Enter)))
            {
                *value = draft.trim().to_owned().into();
                return true;
            }
            false
        }
        _ => false,
    }
}

fn edit_float(ui: &mut egui::Ui, value: &mut Value, min: f32, max: f32, optional: bool) -> bool {
    let mut set = *value != Value::Auto;
    let initial = if min > 0.0 {
        30.0f32.clamp(min, max)
    } else {
        0.01f32.clamp(min, max)
    };
    let mut number = match value {
        Value::Float(value) => *value,
        _ => initial,
    };
    let mut changed = optional && ui.checkbox(&mut set, "Задать").changed();
    if set {
        changed |= ui
            .add(
                egui::DragValue::new(&mut number)
                    .range(min..=max)
                    .speed(0.01)
                    .update_while_editing(false),
            )
            .changed();
    }
    if changed {
        *value = if set {
            Value::Float(number)
        } else {
            Value::Auto
        };
    }
    changed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(mut full: egui::FullOutput) -> Vec<String> {
        full.textures_delta.clear();
        fn collect(shape: &egui::Shape, clip: egui::Rect, found: &mut Vec<String>) {
            match shape {
                egui::Shape::Vec(shapes) => {
                    shapes.iter().for_each(|shape| collect(shape, clip, found))
                }
                egui::Shape::Text(text) => {
                    let rect = egui::Rect::from_min_size(text.pos, text.galley.size());
                    if rect.intersect(clip).is_positive() {
                        found.push(text.galley.job.text.clone());
                    }
                }
                _ => {}
            }
        }
        let mut found = Vec::new();
        for clipped in full.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut found);
        }
        found
    }

    #[test]
    fn advanced_visibility_pending_and_environment_in_dock_and_floating() {
        for size in [[1280.0, 720.0], [2560.0, 1440.0]] {
            for floating in [false, true] {
                for filter in [
                    "encode",
                    "GRAPHON_HARDWARE_RT",
                    "GRAPHON_SSR_INDIRECT",
                    "GRAPHON_FORWARD_EXACT_DEPTH",
                ] {
                    let ctx = egui::Context::default();
                    let mut state = State::default();
                    let config = RuntimeConfig::with_env(&state.overrides, |name| {
                        (name == "GRAPHON_PARALLEL_ENCODE").then(|| "1".into())
                    });
                    state
                        .overrides
                        .set(Key::EncodeThreads, Value::Integer(4))
                        .unwrap();
                    config.apply_live(Key::EncodeThreads, &state.overrides);
                    let restart_key = match filter {
                        "GRAPHON_SSR_INDIRECT" => Key::SsrIndirect,
                        "GRAPHON_FORWARD_EXACT_DEPTH" => Key::ForwardExactDepth,
                        _ => Key::HardwareRt,
                    };
                    let Value::Bool(startup_default) = restart_key.spec().default else {
                        unreachable!("restart guard expects a boolean setting");
                    };
                    state
                        .overrides
                        .set(restart_key, Value::Bool(!startup_default))
                        .unwrap();
                    state.search = filter.into();
                    let mut found = Vec::new();
                    for _ in 0..3 {
                        let input = egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(size[0], size[1]),
                            )),
                            ..Default::default()
                        };
                        found = texts(ctx.run_ui(input, |ui| {
                            if floating {
                                egui::Window::new("Настройки · проверка")
                                    .default_size([330.0, 630.0])
                                    .show(ui.ctx(), |ui| {
                                        settings(ui, &mut state, Some(&config), |key| {
                                            key.spec().default.clone()
                                        })
                                    });
                            } else {
                                egui::Panel::right("engine settings")
                                    .exact_size(315.0)
                                    .show(ui, |ui| {
                                        settings(ui, &mut state, Some(&config), |key| {
                                            key.spec().default.clone()
                                        })
                                    });
                            }
                        }));
                    }
                    let screen = format!("floating={floating} size={size:?}");
                    let expected: &[&str] = if filter == "encode" {
                        &[
                            "GRAPHON_ENCODE_THREADS",
                            "сейчас: 4",
                            "GRAPHON_PARALLEL_ENCODE",
                            "Из окружения",
                            "по умолчанию",
                        ]
                    } else {
                        &[filter, RESTART, "Ожидают перезапуска: 1"]
                    };
                    for &needle in expected {
                        assert!(
                            found.join(" ").contains(needle),
                            "{screen}: {needle:?}; {found:?}"
                        );
                    }
                    assert!(
                        !found.join(" ").contains("GRAPHON_PHYS_THREADS"),
                        "{screen}"
                    );
                }
            }
        }
    }

    #[test]
    fn reflection_runtime_settings_visible_narrow_and_hot() {
        for key in [Key::SsrRayDistance, Key::PlanarCaptureBudget, Key::PlanarDirtyReuse, Key::PlanarGpuCull] {
            for floating in [false, true] {
                let ctx = egui::Context::default();
                let mut state = State::default();
                state.search = key.spec().env.into();
                let config = RuntimeConfig::with_env(&state.overrides, |_| None);
                let mut found = Vec::new();
                for _ in 0..3 {
                    let input = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0,720.0))),
                        ..Default::default()
                    };
                    let mut full = ctx.run_ui(input, |ui| {
                        let draw = |ui: &mut egui::Ui| settings(ui, &mut state, Some(&config), |k| k.spec().default.clone());
                        if floating {
                            egui::Window::new("Reflection settings").default_size([330.0, 630.0]).show(ui.ctx(), draw);
                        } else {
                            egui::Panel::right("engine settings").exact_size(315.0).show(ui, draw);
                        }
                    });
                    full.textures_delta.clear();
                    found = texts(full);
                }
                assert!(found.join(" ").contains(key.spec().env), "{key:?} floating={floating}: {found:?}");
                assert!(!found.join(" ").contains(RESTART), "{key:?} must be hot");
            }
        }
    }

    #[test]
    fn rayon_checkbox_applies_without_restart_in_dock_and_float() {
        for scale in [1.0, 2.0] {
            for floating in [false, true] {
                let ctx = egui::Context::default();
                let mut state = State {
                    search: "GRAPHON_EGUI_RAYON".into(),
                    ..Default::default()
                };
                let config = RuntimeConfig::with_env(&state.overrides, |_| None);
                super::super::tessellation::set_parallel(&ctx, false);
                let mut time = 0.0;
                let mut frame = |events| {
                    time += 0.1;
                    let mut raw = egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(1440.0 / scale, 900.0 / scale),
                        )),
                        time: Some(time),
                        events,
                        ..Default::default()
                    };
                    raw.viewports
                        .entry(egui::ViewportId::ROOT)
                        .or_default()
                        .native_pixels_per_point = Some(scale);
                    let mut output = ctx.run_ui(raw, |ui| {
                        let draw = |ui: &mut egui::Ui| {
                            settings(ui, &mut state, Some(&config), |key| {
                                key.spec().default.clone()
                            })
                        };
                        if floating {
                            egui::Window::new("Rayon settings")
                                .default_size([330., 360.])
                                .show(ui.ctx(), draw);
                        } else {
                            egui::Panel::left("rayon settings dock")
                                .default_size(330.)
                                .show(ui, draw);
                        }
                    });
                    output.textures_delta.clear(); // headless UI test
                    output
                };
                for _ in 0..3 {
                    frame(vec![]);
                }
                let output = frame(vec![]);
                let at = output
                    .shapes
                    .iter()
                    .find_map(|s| {
                        let egui::Shape::Text(t) = &s.shape else {
                            return None;
                        };
                        let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                        (t.galley.job.text == "Включено" && s.clip_rect.contains(r.center()))
                            .then_some(r.center())
                    })
                    .expect("visible checkbox label");
                for desired in [true, false] {
                    frame(vec![egui::Event::PointerMoved(at)]);
                    for pressed in [true, false] {
                        frame(vec![egui::Event::PointerButton {
                            pos: at,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        }]);
                    }
                    assert_eq!(
                        ctx.tessellation_options(|o| o.parallel_tessellation),
                        desired
                    );
                    assert_eq!(config.current(Key::EguiRayon).value, Value::Bool(desired));
                }
            }
        }
    }

    #[test]
    fn every_category_has_settings_and_category_names_are_distinct() {
        for category in Category::ALL {
            assert!(Key::ALL.iter().any(|key| key.spec().category == category));
            assert_eq!(
                Category::ALL
                    .iter()
                    .filter(|candidate| candidate.label() == category.label())
                    .count(),
                1
            );
        }
    }
}
