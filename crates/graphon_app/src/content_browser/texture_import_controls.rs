use super::import_params::TEX_HDR_MIPS;
use super::*;
use crate::texture_import::{self, ImportInspection, NormalSourceConvention, TexPreset};

const NORMAL_GL_LABEL: &str = "OpenGL (+Y)";
const NORMAL_DX_LABEL: &str = "DirectX (−Y)";

pub(super) fn texture_settings_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) {
    texture_settings_ui_in(ui, world, session, Path::new(ROOT), rel);
}

pub(super) fn texture_settings_ui_in(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    root: &Path,
    rel: &str,
) {
    let path = root.join(rel);
    let browser = &mut session.browser;
    if browser
        .texture_inspection
        .as_ref()
        .is_none_or(|(key, _)| key != rel)
    {
        browser.texture_inspection = Some((rel.into(), texture_import::inspect_texture(&path)));
    }
    let inspection = &browser.texture_inspection.as_ref().unwrap().1;
    let editable = inspection.editable;
    summary(ui, inspection);
    ui.separator();
    ui.strong("Настройки импорта");
    if texture_import::imported_texture_overridden(root, rel) {
        ui.label("Текстура перекрыта активным монтированием: показаны данные базового файла, реимпорт недоступен.");
        ui.add(egui::Label::new(path.display().to_string()).wrap());
        return;
    }
    if !editable {
        ui.add(egui::Label::new(path.display().to_string()).wrap());
        ui.label("Нативная текстура: формат, слои, каналы и мипы берутся из файла.");
        if let Some(source) = inspection.normal_source {
            ui.add(egui::Label::new(
                "Для карт нормалей требуется исходник OpenGL (+Y). Нативные данные не конвертируются.",
            ).wrap());
            if source == NormalSourceConvention::DirectX {
                ui.colored_label(ui.visuals().warn_fg_color,
                    "DirectX задан в старых метаданных. Подготовьте OpenGL (+Y) исходник до импорта.");
            }
        }
        if let Some((_, error)) = browser
            .texture_import_error
            .as_ref()
            .filter(|(key, _)| key == rel)
        {
            ui.colored_label(ui.visuals().error_fg_color, error);
        }
        return;
    }

    let stored = texture_import::tex_settings_of(&path);
    let mut st = match browser.tex_draft.as_ref() {
        Some((key, draft)) if key == rel => draft.clone(),
        _ => stored.clone(),
    };
    ui.add(
        egui::TextEdit::singleline(&mut browser.texture_import_query)
            .hint_text("Поиск по настройкам…")
            .desired_width(ui.available_width()),
    );
    let query = browser.texture_import_query.trim().to_lowercase();
    let matches = |s: &str| {
        query
            .split_whitespace()
            .all(|t| s.to_lowercase().contains(t))
    };
    let open = !query.is_empty();

    if matches("Сжатие Compression Пресет Формат Без альфы Качество")
    {
        egui::CollapsingHeader::new("Сжатие")
            .default_open(true)
            .open(open.then_some(true))
            .show(ui, |ui| {
                ui.label("Пресет");
                choose(ui, "tex_preset", &mut st.preset, &TEX_PRESETS);
                ui.label("Профиль сжатия");
                choose(ui, "tex_quality", &mut st.quality, &TEX_QUALITIES);
                ui.checkbox(&mut st.unchanged, "Принудительно RGBA8")
                    .on_hover_text(
                        "Старый режим Unchanged. Сохраняет прежнюю обработку размеров и мипов.",
                    );
                ui.checkbox(&mut st.discard_alpha, "Игнорировать альфу")
                    .on_hover_text(
                        "Делает текстуру непрозрачной до генерации мипов и выбора формата.",
                    );
            });
    }

    if st.preset() == TexPreset::Normal
        && matches(
            "Карта нормалей нормаль Normal Map конвенция источника OpenGL DirectX Инвертировать G +Y −Y",
        )
    {
        egui::CollapsingHeader::new("Карта нормалей")
            .default_open(true)
            .open(open.then_some(true))
            .show(ui, |ui| normal_source_selector(ui, &mut st));
    }

    if matches(
        "Текстура Texture Power of Two Mode Разрешение Padding Color Заполнение sRGB Гамма Linear",
    ) {
        egui::CollapsingHeader::new("Текстура")
            .default_open(true)
            .open(open.then_some(true))
            .show(ui, |ui| {
                ui.label("Разрешение (степень двойки)");
                choose(ui, "tex_resolution", &mut st.resolution, &TEX_RESOLUTIONS);
                if matches!(st.resolution.as_str(), "pad" | "pad_square") {
                    ui.label("Цвет заполнения");
                    ui.color_edit_button_srgba_unmultiplied(&mut st.padding_color)
                        .on_hover_text("Справа и снизу; исходные пиксели не растягиваются.");
                }
                ui.label("Цветовое пространство");
                if st.supports_color_adjustments() {
                    let current = st.srgb.map_or("Авто (по пресету)", |v| {
                        if v {
                            "sRGB"
                        } else {
                            "Linear"
                        }
                    });
                    egui::ComboBox::from_id_salt("tex_srgb")
                        .selected_text(current)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut st.srgb, None, "Авто (по пресету)");
                            ui.selectable_value(&mut st.srgb, Some(true), "sRGB");
                            ui.selectable_value(&mut st.srgb, Some(false), "Linear");
                        });
                } else if st.preset() == TexPreset::Normal {
                    ui.weak("Linear (карта нормалей)");
                } else {
                    ui.weak("По пресету (каналы данных или HDR).");
                }
                ui.add_enabled(
                    st.effective_srgb() && st.mipmap != "none",
                    egui::Checkbox::new(&mut st.gamma_mips, "Гамма-коррекция мипов"),
                );
            });
    }

    if matches("Путь к файлу File Path Source Исходный файл") {
        egui::CollapsingHeader::new("Путь к файлу")
            .open(open.then_some(true))
            .show(ui, |ui| {
                let path = format!("{ROOT}/{rel}");
                ui.add(egui::Label::new(&path).wrap()).on_hover_text(&path);
            });
    }

    if matches("Коррекция Adjustments Яркость Brightness Кривые Curve Насыщенность Saturation Насыщенность слабых Vibrance Оттенок Hue Альфа Alpha Хромакей Chroma Key Порог Threshold Цвет Color Минимальная Максимальная") {
        egui::CollapsingHeader::new("Коррекция").open(open.then_some(true)).show(ui, |ui| {
            let color = st.supports_color_adjustments();
            let a = &mut st.adjustments;
            if color {
                adjust(ui, "Яркость", &mut a.brightness, 0.0..=8.0, "Множитель в линейном пространстве.");
                adjust(ui, "Кривая яркости", &mut a.brightness_curve, 0.1..=4.0, "Степень яркости без сдвига оттенка.");
                adjust(ui, "Насыщенность слабых цветов", &mut a.vibrance, -1.0..=1.0, "Сильнее влияет на менее насыщенные цвета.");
                adjust(ui, "Насыщенность", &mut a.saturation, 0.0..=2.0, "0: оттенки серого; 1: как в исходнике.");
                adjust(ui, "Кривая RGB", &mut a.rgb_curve, 0.1..=4.0, "Степень, отдельно для каждого канала.");
                adjust(ui, "Сдвиг оттенка, °", &mut a.hue, -180.0..=180.0, "Поворот оттенка в HSV.");
            } else {
                ui.weak("RGB-коррекция доступна только для цветовых пресетов.");
            }
            if !st.discard_alpha {
                adjust(ui, "Мин. альфа", &mut a.min_alpha, 0.0..=1.0, "Исходный 0 отображается в это значение.");
                adjust(ui, "Макс. альфа", &mut a.max_alpha, 0.0..=1.0, "Исходный 1 отображается в это значение.");
                if color {
                    ui.checkbox(&mut a.chroma_key,"Хромакей").on_hover_text("Сравнивает исходный RGB, до коррекций.");
                    if a.chroma_key {
                        ui.label("Цвет ключа");
                        ui.color_edit_button_srgb(&mut a.chroma_color);
                        adjust(ui,"Порог ключа",&mut a.chroma_threshold,0.0..=1.0,"Расстояние по RGB, нормированное до 1.");
                    }
                }
            }
        });
    }

    if matches(
        "Уровни детализации Level of Detail LOD Bias Мипмапы Mip Gen Сдвиг мипов Texture Group",
    ) {
        egui::CollapsingHeader::new("Уровни детализации")
            .default_open(true)
            .open(open.then_some(true))
            .show(ui, |ui| {
                ui.label("Мипмапы");
                let options = if st.preset() == TexPreset::Hdr {
                    &TEX_HDR_MIPS[..]
                } else {
                    &TEX_MIPMAPS[..]
                };
                choose(ui, "tex_mipmap", &mut st.mipmap, options);
                if st.mipmap == "none" {
                    st.lod_bias = 0;
                } else {
                    ui.label("Сдвиг мипов при импорте");
                    ui.add(egui::DragValue::new(&mut st.lod_bias).range(0..=15))
                        .on_hover_text(
                            "Пропустить верхние уровни в GTEX. Это не LOD sampler и не стриминг.",
                        );
                }
            });
    }

    if matches("Не реализовано Группы текстур Texture Group Defer deferred Compression Отложенное сжатие Composite Texture Композитинг Стриминг VRAM") {
        egui::CollapsingHeader::new("Не реализовано").open(open.then_some(true)).show(ui, |ui| {
            ui.label("Группы текстур, отложенное сжатие, композитинг с другой текстурой, управление VRAM.");
        });
    }

    let st = st.normalized();
    let changed = st != stored.clone().normalized();
    let apply = ui
        .add_enabled(
            changed && path.is_file(),
            egui::Button::new("Применить и реимпорт"),
        )
        .clicked();
    let reset = changed && ui.small_button("Отменить правки").clicked();
    if apply {
        match world.apply_texture_import_settings(root, rel, &st) {
            Ok(()) => {
                browser.invalidate_asset(rel);
                browser.texture_import_error = None;
            }
            Err(error) => browser.texture_import_error = Some((rel.into(), error)),
        }
    }
    if reset {
        browser.texture_import_error = None;
    }
    if let Some((_, error)) = browser
        .texture_import_error
        .as_ref()
        .filter(|(key, _)| key == rel)
    {
        ui.colored_label(ui.visuals().error_fg_color, error);
    }
    browser.tex_draft = Some((rel.into(), if reset { stored } else { st }));
}

fn normal_source_selector(ui: &mut egui::Ui, draft: &mut texture_import::TextureSettings) {
    let Some(mut source) = draft.normal_source_convention() else {
        return;
    };
    ui.label("Конвенция источника");
    ui.horizontal_wrapped(|ui| {
        ui.radio_value(&mut source, NormalSourceConvention::OpenGl, NORMAL_GL_LABEL)
            .on_hover_text("Исходник OpenGL: канал G сохраняется при импорте.");
        ui.radio_value(
            &mut source,
            NormalSourceConvention::DirectX,
            NORMAL_DX_LABEL,
        )
        .on_hover_text("Исходник DirectX: канал G инвертируется один раз при реимпорте.");
    });
    ui.small("В движке: OpenGL (+Y), Linear.");
    draft.set_normal_source_convention(source);
}

fn choose(ui: &mut egui::Ui, id: &str, value: &mut String, options: &[(&str, &str)]) {
    egui::ComboBox::from_id_salt(id)
        .selected_text(tex_option_label(value, options))
        .show_ui(ui, |ui| {
            for (key, label) in options {
                ui.selectable_value(value, key.to_string(), *label);
            }
        });
}

fn adjust(
    ui: &mut egui::Ui,
    name: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
    help: &str,
) {
    ui.label(name);
    ui.add(egui::DragValue::new(value).speed(0.01).range(range))
        .on_hover_text(help);
}

fn summary(ui: &mut egui::Ui, info: &ImportInspection) {
    ui.strong("Сводка текстуры");
    if let Some((w, h)) = info.source {
        ui.label(format!("Источник: {w} × {h}"));
    } else {
        ui.weak("Размер источника недоступен.");
    }
    if let Some(c) = &info.cooked {
        ui.label(format!("Верхний mip: {} × {}", c.width, c.height));
        let color = c
            .srgb
            .map_or("", |v| if v { " · sRGB" } else { " · Linear" });
        ui.label(format!("{} · {}{color}", c.method, c.format));
        ui.label(format!("Мипы: {}", c.mip_count));
        ui.label(format!("Данные уровней: {}", size_string(c.payload_bytes)))
            .on_hover_text("Объём закодированных данных уровней, не занятая VRAM.");
        if let Some(alpha) = c.alpha_channels {
            ui.label(if alpha {
                "Альфа в формате: есть"
            } else {
                "Альфа в формате: нет"
            })
            .on_hover_text("Наличие канала, не проверка прозрачных пикселей.");
        }
    } else {
        ui.weak("Нет свежих данных импорта.");
    }
}

#[cfg(test)]
#[path = "normal_source_selector_tests.rs"]
mod normal_source_selector_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn texture_import_search_guard_docked_and_floating() {
        for (docked, ppp) in [(true, 1.0), (false, 1.0), (true, 2.0), (false, 2.0)] {
            let ctx = egui::Context::default();
            crate::editor::fonts::install(&ctx);
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.browser.texture_import_query = "lod".into();
            let area = egui::Rect::from_min_size(egui::Pos2::ZERO, vec2(1280.0 / ppp, 720.0 / ppp));
            let mut labels = Vec::new();
            for _ in 0..3 {
                let mut raw = egui::RawInput {
                    screen_rect: Some(area),
                    ..Default::default()
                };
                raw.viewports
                    .entry(egui::ViewportId::ROOT)
                    .or_default()
                    .native_pixels_per_point = Some(ppp);
                let mut full = ctx.run_ui(raw, |ui| {
                    let mut draw = |ui: &mut egui::Ui| {
                        egui::ScrollArea::vertical()
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                texture_settings_ui_in(
                                    ui,
                                    &mut world,
                                    &mut session,
                                    Path::new("not-a-project"),
                                    "fixture.png",
                                )
                            });
                    };
                    if docked {
                        egui::Panel::right("import_guard")
                            .exact_size(240.0)
                            .show(ui, draw);
                    } else {
                        egui::Window::new("Параметры")
                            .default_pos(egui::pos2(16.0, 12.0))
                            .default_size(vec2(250.0, 310.0))
                            .show(ui.ctx(), &mut draw);
                    }
                });
                full.textures_delta.clear();
                labels = full
                    .shapes
                    .iter()
                    .filter_map(|s| match &s.shape {
                        egui::epaint::Shape::Text(t)
                            if s.clip_rect
                                .expand(0.5)
                                .contains_rect(Rect::from_min_size(t.pos, t.galley.size())) =>
                        {
                            Some(t.galley.job.text.clone())
                        }
                        _ => None,
                    })
                    .collect();
            }
            assert!(
                labels
                    .iter()
                    .any(|label| label == "Сдвиг мипов при импорте"),
                "{docked} {ppp}: {labels:?}"
            );
            assert!(labels.iter().any(|label| label == "Применить и реимпорт"));
            assert!(
                !labels.iter().any(|label| label == "Сжатие"),
                "search hides unrelated section"
            );
        }
    }
}
