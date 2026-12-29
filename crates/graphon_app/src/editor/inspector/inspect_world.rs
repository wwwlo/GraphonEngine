//! Инспектор узла «Мир»: inspect_world + туманные объёмы + гравитация (этап R10: механический вынос без изменения логики).
use super::*;

/// Инспектор узла «Мир» (этап 39): глобальные настройки сцены — солнце,
/// заполняющий свет, звук (мастер/доплер/реверб/эхо). Код переехал из
/// удалённых окон «Освещение»/«Звук» (World Settings как в UE / нода
/// World в Unigine): один якорь «Мир» в «Иерархии» вместо двух окон.
pub(crate) fn inspect_world(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // The world always has ID 0. Keep its header compact above the sky controls.
    let weather_id = ui.make_persistent_id("world_weather");
    let mut show_weather = ui.data(|d| d.get_temp::<bool>(weather_id)).unwrap_or(false);
    ui.horizontal(|ui| {
        ui.label("Тип");
        ui.label("Мир");
        ui.separator();
        ui.label("ID");
        ui.monospace("0");
        if ui
            .toggle_value(&mut show_weather, "Погода")
            .on_hover_text("Динамическая погода")
            .changed()
        {
            ui.data_mut(|d| d.insert_temp(weather_id, show_weather));
        }
    });
    if show_weather {
        ui.indent(weather_id, |ui| {
            super::weather_ui::weather_ui(ui, world, session)
        });
    }
    // Солнце: undo со слиянием цепочки ползунков (этап 8).
    section_ui(ui, "world_sun", "Освещение", |ui| {
        let sun_before = world.sun;
        let (mut az, mut el) = sun_angles(world.sun.dir_to_light);
        let mut sun_color = srgb_of(world.sun.color);
        let mut sun_dirty = drag_f32(ui, "Азимут°", &mut az, 0.5);
        sun_dirty |= drag_f32(ui, "Высота°", &mut el, 0.5);
        sun_dirty |= drag_f32(ui, "Интенсивность", &mut world.sun.intensity, 0.1);
        sun_dirty |= drag_f32(ui, "Размер источника", &mut world.sun.sun_size, 0.005);
        world.sun.sun_size = world.sun.sun_size.clamp(0.0, 1.0);
        ui.horizontal(|ui| {
            ui.label("Цвет");
            if ui.color_edit_button_srgb(&mut sun_color).changed() {
                sun_dirty = true;
            }
        });
        if sun_dirty {
            world.sun.dir_to_light = sun_dir_from_angles(az, el);
            world.sun.color = lin_of(sun_color);
            world.touch();
            session.push_sun(sun_before, world.sun);
        }
    });
    super::time_of_day_ui::time_of_day_ui(ui, world, session);
    // Небо (sky-пасс): источник — процедурное / HDRI .exr / шейдер-граф
    // .gsg. Декод .exr синхронный (~0.7 c для 4k) — редкое действие, ок в
    // UI-потоке. Настройки атмосферы и переключение режима поддерживают undo.
    section_ui(ui, "world_sky", "Небо", |ui| {
        use crate::world::SkyMode;
        ui.horizontal(|ui| {
            ui.label("Источник:");
            let before = world.sky_mode();
            let mut mode = before;
            egui::ComboBox::from_id_salt("sky_mode_pick")
                .selected_text(match mode {
                    SkyMode::Procedural => "процедурное",
                    SkyMode::Atmosphere => "Атмосфера",
                    SkyMode::Hdri => "HDRI",
                    SkyMode::Graph => "шейдер-граф",
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mode, SkyMode::Procedural, "процедурное");
                    ui.selectable_value(&mut mode, SkyMode::Atmosphere, "Атмосфера");
                    ui.selectable_value(&mut mode, SkyMode::Hdri, "HDRI");
                    ui.selectable_value(&mut mode, SkyMode::Graph, "шейдер-граф");
                });
            if mode != before {
                session.push_sky_mode(before, mode);
                world.touch();
            }
            if let Err(e) = world.set_sky_mode(mode) {
                log::warn!("Небо: {e}");
            }
        });
        match world.sky_mode() {
            SkyMode::Atmosphere => {
                let before = world.atmosphere;
                let mut air = before;
                atmosphere_ui(ui, &mut air, world, session);
                world.atmosphere = air.validated();
                if before != world.atmosphere {
                    world.sync_cloud_thickness();
                    session.push_atmosphere(before, world.atmosphere);
                    world.touch();
                }
                return;
            }
            SkyMode::Procedural => {
                ui.small("Градиент + диск солнца (sky_radiance).");
            }
            SkyMode::Hdri => {
                ui.horizontal(|ui| {
                    ui.label("Файл:");
                    let current = world.sky_hdri_path().unwrap_or_default().to_owned();
                    let mut picked = current.clone();
                    crate::texture_picker::path_field(
                        ui,
                        egui::Id::new("sky_env_pick"),
                        &mut picked,
                        crate::texture_picker::Options::required("не выбрано"),
                        || {
                            world
                                .asset_db
                                .by_rel
                                .keys()
                                .filter(|rel| {
                                    std::path::Path::new(rel).extension().is_some_and(|ext| {
                                        ext.eq_ignore_ascii_case("exr")
                                            || ext.eq_ignore_ascii_case("hdr")
                                    })
                                })
                                .cloned()
                                .collect()
                        },
                    );
                    // База ассетов может отстать от диска (вотчер не поднялся,
                    // редактор из другого каталога) — явный рескан.
                    if ui
                        .button("↻")
                        .on_hover_text(
                            "Пересканировать ассеты (если новый файл не появился в списке)",
                        )
                        .clicked()
                    {
                        world.rescan_assets();
                    }
                    if picked != current {
                        if let Err(e) = world.select_sky_hdri(picked) {
                            log::warn!("HDRI-небо: {e}");
                        }
                    }
                });
                // Пустой список — почти всегда путь/файл: подсказка называет
                // корень ассетов, который сканируется (assets от CWD).
                let has_hdri = world.asset_db.by_rel.keys().any(|r| {
                    let l = r.to_ascii_lowercase();
                    l.ends_with(".exr") || l.ends_with(".hdr")
                });
                if !has_hdri {
                    let root = std::env::current_dir()
                        .map(|c| format!("{}", c.join(crate::asset_ids::ASSETS_ROOT).display()))
                        .unwrap_or_else(|_| crate::asset_ids::ASSETS_ROOT.into());
                    ui.small(format!(
                        "В базе нет .exr/.hdr. Корень ассетов: {root}. \
                         Положи файл внутрь и нажми ↻."
                    ));
                }
            }
            SkyMode::Graph => {
                ui.horizontal(|ui| {
                    ui.label("Файл:");
                    let current = world.sky_graph_path().unwrap_or_default().to_owned();
                    let mut picked = current.clone();
                    egui::ComboBox::from_id_salt("sky_graph_pick")
                        .selected_text(if current.is_empty() {
                            "не выбрано".to_string()
                        } else {
                            current.clone()
                        })
                        .show_ui(ui, |ui| {
                            let mut gsgs: Vec<String> = world
                                .asset_db
                                .by_rel
                                .keys()
                                .filter(|r| r.to_ascii_lowercase().ends_with(".gsg"))
                                .cloned()
                                .collect();
                            gsgs.sort();
                            for rel in gsgs {
                                ui.selectable_value(&mut picked, rel.clone(), rel);
                            }
                        });
                    if picked != current {
                        if let Err(e) = world.select_sky_graph(picked) {
                            log::warn!("sky-граф: {e}");
                        }
                    }
                });
                if world.sky_graph_path().is_none() {
                    ui.small("Выбери .gsg класса «небо» (sky_graph.wgsl-контракт).");
                }
            }
        }
        if world.selected_sky_unavailable() {
            ui.colored_label(ui.visuals().error_fg_color, "Источник неба недоступен")
                .on_hover_text(
                    "Небо останется чёрным. Исправьте файл или выберите другой источник.",
                );
        }
        // Яркость — общий множитель HDRI и бейка графа (умножает sky.wgsl).
        let mut sky_intensity = world.sky_env_intensity;
        let sky_intensity_resp = ui.add_enabled(
            world.sky_mode() != SkyMode::Procedural,
            egui::Slider::new(&mut sky_intensity, 0.0..=8.0).text("Яркость"),
        );
        if sky_intensity_resp.changed() {
            world.sky_env_intensity = sky_intensity;
        }
    });
    // Кастомные параметры (42a): layout проекта — таблицы surface/material.
    section_ui(
        ui,
        "world_custom_params",
        "Кастомные параметры",
        |ui| {
            custom_params_section(ui, world, session);
        },
    );
    // SSAO (GTAO) — как SSAO Godot WorldEnvironment: вкл/радиус/сила/
    // степень; undo одной командой на цепочку правок (как звук).
    section_ui(ui, "world_ssao", "SSAO", |ui| {
        let before = world.ssao;
        let mut dirty = false;
        if ui.checkbox(&mut world.ssao.enabled, "Включено").changed() {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Радиус, м");
            if ui
                .add(egui::Slider::new(&mut world.ssao.radius, 0.05..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Интенсивность");
            if ui
                .add(egui::Slider::new(&mut world.ssao.intensity, 0.0..=8.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Степень");
            if ui
                .add(egui::Slider::new(&mut world.ssao.power, 0.5..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        if dirty {
            world.touch();
            session.push_ssao(before, world.ssao);
        }
    });
    // SAO (порт техники AO_SAO из GShade SSAO.fx) — независимый второй AO
    // поверх GTAO: свет-пасс берёт min(gtao, sao) — объединение окклюзии
    // без двойного затемнения щелей (умножение двух карт давало бы
    // провалы). Дефолт выключен: включённый вместе с GTAO чуть темнит
    // ambient — это выбор пользователя, не дефект.
    section_ui(ui, "world_sao", "SAO", |ui| {
        let before = world.sao;
        let mut dirty = false;
        if ui.checkbox(&mut world.sao.enabled, "Включено").changed() {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Радиус, м");
            if ui
                .add(egui::Slider::new(&mut world.sao.radius, 0.05..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Bias");
            if ui
                .add(egui::Slider::new(&mut world.sao.bias, 0.0..=0.5))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Интенсивность");
            if ui
                .add(egui::Slider::new(&mut world.sao.intensity, 0.0..=8.0))
                .changed()
            {
                dirty = true;
            }
        });
        if dirty {
            world.touch();
            session.push_sao(before, world.sao);
        }
    });
    // Окклюзионный куллинг (Hi-Z против пирамиды глубины кадра N−1): вкл/
    // порог кадров гистерезиса/глубинный запас/mip-сдвиг. Дефолт выключен —
    // окклюзия меняет видимость, старые сцены без секции не тронуты.
    section_ui(ui, "world_occlusion", "GPU Occlusion Culling", |ui| {
        let before = world.occlusion;
        let mut dirty = false;
        if ui
            .checkbox(&mut world.occlusion.enabled, "Включено")
            .changed()
        {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Порог, кадров");
            if ui
                .add(egui::Slider::new(&mut world.occlusion.frames, 1..=10))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Запас глубины");
            if ui
                .add(egui::Slider::new(
                    &mut world.occlusion.margin,
                    0.0005..=0.02,
                ))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Mip-сдвиг");
            if ui
                .add(egui::Slider::new(&mut world.occlusion.mip_bias, -2.0..=2.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.separator();
        dirty |= ui
            .checkbox(
                &mut world.occlusion.early_prepass,
                "Early Depth + Current Hi-Z",
            )
            .on_hover_text("Дополнительная глубина текущего кадра. В режиме Two-Phase включается автоматически.")
            .changed();
        ui.horizontal(|ui| {
            ui.label("Лимит ячеек Hi-Z");
            dirty |= ui
                .add(egui::Slider::new(
                    &mut world.occlusion.max_hiz_cells,
                    1..=256,
                ))
                .changed();
        });
        ui.horizontal(|ui| {
            ui.label("Мин. инстансов");
            dirty |= ui
                .add(egui::DragValue::new(&mut world.occlusion.min_instances).range(0..=16384))
                .changed();
        });
        dirty |= ui
            .checkbox(
                &mut world.occlusion.diagnostics,
                "GPU-диагностика в консоли",
            )
            .changed();
        dirty |= ui.checkbox(&mut world.occlusion.two_phase, "Two-Phase (same-frame recovery)").on_hover_text("Проверяет кандидатов по текущей глубине и восстанавливает видимость в этом же кадре.").changed();
        ui.label(if world.occlusion.two_phase {
            "Early + Late GPU"
        } else {
            "Legacy temporal / frustum only"
        });
        if ui.button("Сбросить настройки").clicked() {
            world.occlusion = Default::default();
            dirty = true;
        }
        if dirty {
            world.touch();
            session.push_occlusion(before, world.occlusion);
        }
    });
    // Reflection-пробы — ноды иерархии (план «отражения объектами сцены»):
    // секция списка в узле «Мир» удалена; добавление — меню вьюпорта/лента,
    // правка — инспектор ноды, глобальный тоггл — панель «Конвейер».
    // Тени солнца (аналог секции Shadows Unity / Shadow Quality Survarium):
    // дальность/каскады/сплиты/разрешение атласа/bias/мягкость/blur.
    // Каждый слайдер на своей строке — в узком доке хвост ряда срезается
    // клипом (страж-тест поймал пропажу). Сплиты — абсолютные метры
    // (границы каскадов 0/1, 1/2, 2/3; последний каскад до дальности).
    section_ui(ui, "world_shadows", "Тени", |ui| {
        let before = world.shadows;
        let mut dirty = false;
        ui.horizontal(|ui| {
            ui.label("Дальность теней, м")
                .on_hover_text(
                    "Аналог Max Distance Unity. Реальная дальность =                      min(этого, far камеры). Сплиты — абсолютные метры, от                      дальности НЕ масштабируются",
                );
            if ui
                .add(egui::Slider::new(&mut world.shadows.max_distance, 20.0..=2000.0).logarithmic(true))
                .changed()
            {
                world.shadows = world.shadows.validated();
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Каскады");
            if ui
                .add(egui::Slider::new(
                    &mut world.shadows.cascades,
                    1..=graphon_render::draw_list::SHADOW_CASCADES as u32,
                ))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Запас к солнцу, м").on_hover_text(
                "Аналог Pancake Size Godot: добавка к радиусу слайса в \
                 пэде каскадов к солнцу — ловит кастеры выше/позади среза \
                 (верх стены не обрывается). Больше — меньше дыр на высоких \
                 стенах, но тайл атласа захватывает больше лишнего",
            );
            if ui
                .add(egui::Slider::new(&mut world.shadows.near_pad, 0.0..=256.0))
                .changed()
            {
                world.shadows.near_pad = world.shadows.validated().near_pad;
                dirty = true;
            }
        });
        // Сплиты только для каскадов ≥2: count−1 границ. Монотонность —
        // сосед снизу не выше текущего, сосед сверху не ниже (подтяжка
        // при драге, без неё значения «застревают» при пересечении).
        let n_splits = world.shadows.cascades.saturating_sub(1).min(3) as usize;
        for i in 0..n_splits {
            ui.horizontal(|ui| {
                ui.label(format!("Split {}", i + 1));
                let mut lo = if i == 0 {
                    1.0
                } else {
                    world.shadows.splits[i - 1] + 1.0
                };
                let mut hi = if i + 1 < n_splits {
                    world.shadows.splits[i + 1] - 1.0
                } else {
                    world.shadows.max_distance
                };
                lo = lo.min(hi);
                hi = hi.max(lo);
                if ui
                    .add(egui::Slider::new(&mut world.shadows.splits[i], lo..=hi))
                    .changed()
                {
                    dirty = true;
                }
            });
        }
        ui.horizontal(|ui| {
            ui.label("Разрешение карты, px")
                .on_hover_text(
                    "Разрешение теневой карты НА КАСКАД — как «Shadow                      Resolution» Unity (256 на скрине-примере). Атлас =                      2×карта. Снап к степеням двойки 128…4096",
                );
            if ui
                .add(
                    egui::Slider::new(
                        &mut world.shadows.cascade_size,
                        graphon_render::snapshot::SHADOW_CASCADE_MIN
                            ..=graphon_render::snapshot::SHADOW_CASCADE_MAX,
                    )
                    .logarithmic(true),
                )
                .changed()
            {
                // Снап к ближайшей степени двойки: лог-слайдер даёт
                // промежуточные значения, validated() их округлял только
                // вверх — слайдер застревал на максимуме.
                world.shadows.cascade_size =
                    world.shadows.validated().cascade_size;
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Depth Bias");
            if ui
                .add(egui::Slider::new(&mut world.shadows.depth_bias, 0.0..=2.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.horizontal(|ui| {
            ui.label("Normal Bias");
            if ui
                .add(egui::Slider::new(&mut world.shadows.normal_bias, 0.0..=4.0))
                .changed()
            {
                dirty = true;
            }
        });
        if ui
            .checkbox(&mut world.shadows.soft_shadows, "Мягкие тени")
            .changed()
        {
            dirty = true;
        }
        if ui
            .checkbox(&mut world.shadows.blur_enabled, "Blur теней")
            .on_hover_text("Пространственный blur поля видимости — гасит шум полутеней")
            .changed()
        {
            dirty = true;
        }
        if world.shadows.blur_enabled {
            ui.horizontal(|ui| {
                ui.label("Радиус blur, px");
                if ui
                    .add(egui::Slider::new(&mut world.shadows.blur_radius, 1.0..=8.0))
                    .changed()
                {
                    dirty = true;
                }
            });
        }
        dirty |= vgsf_settings_ui(ui, &mut world.shadows.denoiser);
        dirty |= contact_settings_ui(ui, &mut world.shadows.contact);
        if dirty {
            world.touch();
            session.push_shadow(before, world.shadows);
        }
    });
    section_ui(ui, "world_dithering", "Dithering Reconstruction", |ui| {
        ui.small(if world.shadows.dithering.strict_camera() {
            "Строгая реконструкция включена"
        } else {
            "Строгая реконструкция выключена"
        });
        if ui.button("Настройки Dithering…").clicked() {
            session.dithering_open = true;
        }
    });
    // Заполняющий свет неба/земли.
    section_ui(
        ui,
        "world_ambient",
        "Заполняющий свет",
        |ui| {
            let (sky_before, ground_before) = (world.ambient_sky, world.ambient_ground);
            let mut sky = srgb_of(world.ambient_sky);
            let mut ground = srgb_of(world.ambient_ground);
            let mut amb_dirty = false;
            ui.horizontal(|ui| {
                ui.label("Небо");
                if ui.color_edit_button_srgb(&mut sky).changed() {
                    amb_dirty = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Земля");
                if ui.color_edit_button_srgb(&mut ground).changed() {
                    amb_dirty = true;
                }
            });
            if amb_dirty {
                world.ambient_sky = lin_of(sky);
                world.ambient_ground = lin_of(ground);
                world.touch();
                session.push_ambient(
                    sky_before,
                    world.ambient_sky,
                    ground_before,
                    world.ambient_ground,
                );
            }
        },
    );
    // Локальные туманные объёмы — ноды иерархии (kind: fog_volume): создаются
    // кнопкой «туман» в ленте «Создать»/меню вьюпорта, правятся
    // инспектором объекта (как пост-вольюмы).
    // Объём световых проб (APV): сетка + параметры бейка + «Запечь».
    // Переехало из удалённого окна «Пробы света» (код — probe_panel.rs).
    section_ui(ui, "world_probes", "Объём проб", |ui| {
        crate::probe_panel::probe_section_ui(ui, world, session);
    });
    ui.add_space(4.0);
    // Звук сцены (этап 11c): мастер, доплер, реверб, эхо — undo одной
    // командой на кадр правки.
    section_ui(ui, "world_audio", "Звук", |ui| {
        let settings_before = world.audio.clone();
        let mut dirty = false;
        dirty |= drag_f32(ui, "Громкость", &mut world.audio.master_gain, 0.05);
        dirty |= drag_f32(ui, "Доплер", &mut world.audio.doppler_factor, 0.05);
        ui.separator();
        ui.label("Реверб");
        let preset_before = world.audio.reverb_preset;
        egui::ComboBox::from_id_salt("реверб-пресет мира")
            .selected_text(world.audio.reverb_preset.name_ru())
            .show_ui(ui, |ui| {
                for preset in ReverbPreset::ALL {
                    ui.selectable_value(&mut world.audio.reverb_preset, preset, preset.name_ru());
                }
            });
        if world.audio.reverb_preset != preset_before {
            dirty = true;
        }
        ui.horizontal(|ui| {
            ui.label("Мокрость");
            if ui
                .add(egui::Slider::new(&mut world.audio.reverb_wet, 0.0..=1.0))
                .changed()
            {
                dirty = true;
            }
        });
        ui.separator();
        ui.label("Эхо (общий слот)");
        ui.horizontal(|ui| {
            ui.label("Мокрость");
            if ui
                .add(egui::Slider::new(&mut world.audio.echo_wet, 0.0..=1.0))
                .changed()
            {
                dirty = true;
            }
        });
        dirty |= drag_f32(ui, "Задержка, с", &mut world.audio.echo.delay, 0.005);
        dirty |= drag_f32(ui, "Обратная связь", &mut world.audio.echo.feedback, 0.01);
        dirty |= drag_f32(ui, "Демпфирование", &mut world.audio.echo.damping, 0.01);
        if dirty {
            world.touch();
            session.push_audio(settings_before, world.audio.clone());
        }
    });
    // Локализация UI (Этап 4.8): код языка — словарь assets/ui/loc/<lang>.yaml
    // резолвит '@key' в Text/Button при rebuild_ui. Правка пересобирает
    // рантайм (строки резолвятся заново); undo нет (паритет секции «Небо»).
    section_ui(ui, "world_ui_lang", "Интерфейс", |ui| {
        ui.horizontal(|ui| {
            ui.label("Язык UI");
            let mut lang = world.ui_lang.clone();
            if ui
                .add(egui::TextEdit::singleline(&mut lang).desired_width(60.0))
                .changed()
            {
                lang = lang.trim().to_string();
                if lang.is_empty() {
                    lang = crate::scene::default_ui_lang();
                }
                if lang != world.ui_lang {
                    world.ui_lang = lang;
                    world.touch();
                    world.rebuild_ui();
                }
            }
        });
        ui.small("Словарь — assets/ui/loc/<язык>.yaml; '@ключ' в текстах.");
    });
    ui.add_space(4.0);
    ui.small("Полномочия «Мира» — сцена целиком; отдельные источники —");
    ui.small("свет/эмиттеры в «Иерархии».");
}

fn vgsf_settings_ui(
    ui: &mut egui::Ui,
    settings: &mut graphon_render::snapshot::ShadowDenoiserSettings,
) -> bool {
    let before = *settings;
    ui.separator();
    ui.checkbox(&mut settings.enabled, "Variance-guided Shadow Filtering")
        .on_hover_text("Заменяет legacy blur/TAA солнца; отдельная история для каждого света.");
    if settings.enabled {
        ui.label("Качество VGSF");
        ui.horizontal_wrapped(|ui| {
            for (quality, label) in ["Low", "Medium", "High", "Ultra"].into_iter().enumerate() {
                if ui.button(label).clicked() {
                    settings.apply_quality(quality as u32);
                }
            }
        });
    }
    if settings.enabled {
        ui.checkbox(&mut settings.temporal, "Временная репроекция");
        ui.add_enabled_ui(settings.temporal, |ui| {
            ui.label("Длина истории VGSF");
            ui.add(egui::Slider::new(&mut settings.max_history, 1..=64));
        });
        ui.checkbox(&mut settings.spatial, "À-trous фильтрация");
        ui.add_enabled_ui(settings.spatial, |ui| {
            ui.label("Итерации À-trous");
            ui.add(egui::Slider::new(&mut settings.atrous_iterations, 0..=5));
            ui.label("Чувствительность к дисперсии");
            ui.add(egui::Slider::new(
                &mut settings.variance_sensitivity,
                0.1..=8.0,
            ));
            ui.label("Резкость границ нормалей");
            ui.add(egui::Slider::new(
                &mut settings.normal_sharpness,
                1.0..=128.0,
            ));
            if settings.enabled {
                ui.checkbox(&mut settings.penumbra_aware, "Учитывать полутень");
            }
            ui.checkbox(&mut settings.adaptive_tiles, "Адаптивные тайлы");
        });
    }
    if settings.enabled {
        ui.checkbox(&mut settings.local_shadows, "Point / Spot VGSF");
        ui.add_enabled_ui(settings.local_shadows, |ui| {
            ui.label("Разрешение локальных теней");
            egui::ComboBox::from_id_salt("vgsf_local_divisor")
                .selected_text(format!("1:{}", settings.local_resolution_divisor))
                .show_ui(ui, |ui| {
                    for divisor in [2, 4] {
                        ui.selectable_value(
                            &mut settings.local_resolution_divisor,
                            divisor,
                            format!("1:{divisor}"),
                        );
                    }
                });
        });
        ui.checkbox(&mut settings.contact_shadows, "Contact VGSF");
        ui.label("Радиус локального источника, м");
        ui.add(egui::Slider::new(
            &mut settings.local_source_radius,
            0.0..=10.0,
        ));
        ui.add_enabled_ui(settings.contact_shadows, |ui| {
            ui.checkbox(&mut settings.adaptive_rays, "Адаптивные RT-лучи")
                .on_hover_text("Hybrid RT и адаптивные тайлы: дополнительные лучи в шумных областях.");
            ui.checkbox(&mut settings.async_compute, "Async Compute VGSF")
                .on_hover_text("Требуется физическая Vulkan compute queue и GRAPHON_CONTACT_ASYNC=1; иначе graphics.");
        });
        ui.small("Диагностика: Debug View → Тени → VGSF.");
        if ui.button("Сброс VGSF").clicked() {
            *settings = graphon_render::snapshot::ShadowDenoiserSettings {
                enabled: true,
                ..Default::default()
            };
        }
    }
    *settings = settings.sanitized();
    *settings != before
}

fn contact_settings_ui(
    ui: &mut egui::Ui,
    settings: &mut graphon_render::snapshot::ContactShadowSettings,
) -> bool {
    let before = *settings;
    ui.separator();
    ui.label("Контактные тени");
    ui.checkbox(&mut settings.enabled, "Включить контактные тени");
    ui.add_enabled_ui(settings.enabled, |ui| {
        ui.label("Профиль качества");
        for (label, divisor, steps, lights) in [
            ("Низкий", 4, 12, 1),
            ("Средний", 2, 24, 2),
            ("Высокий", 2, 48, 4),
            ("Ультра", 1, 96, 4),
        ] {
            if ui.button(label).clicked() {
                settings.trace_divisor = divisor;
                settings.max_steps = steps;
                settings.max_local_lights = lights;
                settings.adaptive_steps = label != "Ультра";
            }
        }
        ui.label("Разрешение трассировки");
        egui::ComboBox::from_id_salt("contact_trace_resolution")
            .selected_text(format!("1:{}", settings.trace_divisor))
            .show_ui(ui, |ui| {
                for divisor in [1, 2, 4] {
                    ui.selectable_value(
                        &mut settings.trace_divisor,
                        divisor,
                        format!("1:{divisor}"),
                    );
                }
            });
        ui.checkbox(&mut settings.hierarchical, "Hi-Z");
        ui.checkbox(&mut settings.hybrid, "Hybrid RT")
            .on_hover_text("Требуется треугольный RT-бэкенд; иначе только экранная трассировка.");
        ui.checkbox(&mut settings.adaptive_steps, "Адаптивные шаги");
        ui.checkbox(&mut settings.temporal, "Временная фильтрация");
        ui.checkbox(&mut settings.spatial, "Пространственная фильтрация");
        ui.label("Длина луча, м");
        ui.add(egui::Slider::new(&mut settings.ray_length, 0.01..=10.0).logarithmic(true));
        ui.label("Дальность, м");
        ui.add(egui::Slider::new(&mut settings.max_distance, 0.1..=5000.0).logarithmic(true));
        ui.label("Толщина, м");
        ui.add(egui::Slider::new(&mut settings.thickness, 0.001..=1.0).logarithmic(true));
        ui.label("Смещение нормали, м");
        ui.add(egui::Slider::new(&mut settings.normal_bias, 0.0..=0.1));
        ui.label("Интенсивность контактных теней");
        ui.add(egui::Slider::new(&mut settings.intensity, 0.0..=1.0));
        ui.label("Максимум шагов");
        ui.add(egui::Slider::new(&mut settings.max_steps, 1..=128));
        ui.label("Локальные источники на пиксель");
        ui.add(egui::Slider::new(&mut settings.max_local_lights, 0..=4));
        if ui.button("Сброс контактных теней").clicked() {
            *settings = graphon_render::snapshot::ContactShadowSettings::default();
        }
    });
    *settings = settings.sanitized();
    *settings != before
}

/// Правка гравитации Play (этап 22): секция «Мир» «Параметров», без undo
/// (как огни).
pub(crate) fn dirty_gravity_ui(ui: &mut egui::Ui, world: &mut World) {
    let mut g = world.physics_gravity;
    if drag_vec3(ui, "Гравитация", &mut g, 0.1) {
        world.physics_gravity = g;
        world.touch();
    }
}

#[cfg(test)]
mod tests {
    /// Секция «Интерфейс» (Этап 4.8, язык локализации UI): развёрнута по
    /// умолчанию — строка «Язык UI» обязана быть в кадре под скроллом в обоих
    /// вариантах окна (egui-layout-guard). Опоры снизу сгиба: «Язык UI»
    /// (конец секции) + «Полномочия» (подписи после секции, самый низ).
    #[test]
    fn ui_lang_section_visible_headless_both_variants() {
        fn probe(full: &mut egui::FullOutput) -> Vec<String> {
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        }
        let mut session = crate::editor::test_session();
        session.main_open = true;
        // Секции мира — только при выделенном узле «Мир» (details.rs).
        session.selected_world = true;
        let mut world = crate::world::World::new();
        world.shadows.contact.enabled = true;
        world.shadows.denoiser.enabled = true;
        world.shadows.dithering.complementary_alpha = true;
        world.shadows.dithering.camera_two_frame = true;

        // Док-вариант, высокий экран — секции без скролла (4000: список
        // секций мира длиннее «Тумана» из стража тумана — «Интерфейс» в
        // самом хвосте).
        session.main_docked = true;
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 4000.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::docked_ui(ui, world, session);
                });
            });
            probe(&mut full)
        };
        let texts = run(&mut world, &mut session);
        for needle in [
            "Контактные тени",
            "Максимум шагов",
            "Variance-guided Shadow Filtering",
            "Настройки Dithering",
            "Длина истории VGSF",
            "Async Compute VGSF",
            "Интерфейс",
            "Язык UI",
            "Полномочия",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропала: {texts:?}"
            );
        }

        // Плавающее окно: sizing-пасс + высокий persist-rect (ловушка №7).
        session.details.open = true;
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::float_ui(ui, world, session);
                });
            });
            probe(&mut full)
        };
        let _warmup = run(&mut world, &mut session);
        let texts = run(&mut world, &mut session);
        for needle in [
            "Контактные тени",
            "Максимум шагов",
            "Variance-guided Shadow Filtering",
            "Настройки Dithering",
            "Длина истории VGSF",
            "Async Compute VGSF",
            "Интерфейс",
            "Язык UI",
            "Полномочия",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Инспектор reflection-пробы (план «отражения объектами сцены» —
    /// пробы стали нодами иерархии, секция в узле «Мир» удалена):
    /// опорные подписи инспектора пробы обязаны быть в кадре в обоих
    /// вариантах окна (egui-layout-guard). Опоры: «Проба отражений»
    /// (строка типа) + «Сфера влияния» (секция параметров).
    #[test]
    fn reflection_probe_inspector_visible_headless_both_variants() {
        fn probe(full: &mut egui::FullOutput) -> Vec<String> {
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        }
        let mut session = crate::editor::test_session();
        session.main_open = true;
        let mut world = crate::world::World::new();
        world
            .reflection_probe_nodes
            .push(crate::world::ReflectionProbeNode {
                id: 42,
                name: "Проба стража".into(),
                ..Default::default()
            });
        world.recompute_hierarchy();
        session.select_entity_slot(&world, crate::world::EntitySlot::ReflectionProbe(0));

        session.main_docked = true;
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 4000.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::docked_ui(ui, world, session);
                });
            });
            probe(&mut full)
        };
        let texts = run(&mut world, &mut session);
        for needle in ["Проба отражений", "Сфера влияния"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропала: {texts:?}"
            );
        }

        session.details.open = true;
        session.details.docked = false;
        session.float_rects.insert(
            crate::editor::WIN_DETAILS.to_string(),
            [8.0, 8.0, 700.0, 4000.0],
        );
        let ctx = egui::Context::default();
        let run = |world: &mut crate::world::World,
                   session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::details::float_ui(ui, world, session);
                });
            });
            probe(&mut full)
        };
        let _warmup = run(&mut world, &mut session);
        let texts = run(&mut world, &mut session);
        for needle in ["Проба отражений", "Сфера влияния"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {texts:?}"
            );
        }
    }
}

fn cloud_thickness_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    scale_m: &mut f32,
) {
    ui.label("Карта толщины (PNG/JPEG)")
        .on_hover_text("Маска PNG/JPEG: чёрный убирает слой, белый сохраняет заданную толщину.");
    let current = world
        .cloud_thickness
        .selected
        .as_ref()
        .map(|s| s.path.as_str());
    let (_, change) = crate::texture_picker::field(
        ui,
        egui::Id::new("cloud_thickness_map"),
        current,
        None,
        crate::texture_picker::Options::optional("Без карты", "Без карты"),
        || {
            world
                .asset_db
                .by_rel
                .keys()
                .filter(|p| crate::scene::dirt_rel(p).is_some())
                .cloned()
                .collect()
        },
    );
    let next = match change {
        PickChange::Assign(path) => Some(Some(crate::scene::GesRef {
            uid: world.assets.uid_of(&path).unwrap_or_default(),
            path,
        })),
        PickChange::Clear => Some(None),
        PickChange::None => None,
    };
    if let Some(after) = next.filter(|s| *s != world.cloud_thickness.selected) {
        let before = world.cloud_thickness.selected.clone();
        world.set_cloud_thickness(after.clone());
        session.push(crate::editor::undo::Command::CloudThicknessMap { before, after });
        world.touch();
    }
    if let Some(error) = &world.cloud_thickness.error {
        ui.small("Карта недоступна: используется полная толщина")
            .on_hover_text(error);
    }
    drag_f32(ui, "Масштаб карты, м", scale_m, 1.);
}

fn atmosphere_ui(
    ui: &mut egui::Ui,
    air: &mut graphon_render::atmosphere::AtmosphereSnapshot,
    world: &mut World,
    session: &mut EditorSession,
) {
    use graphon_render::atmosphere::{AuroraMode, CloudMode, CloudProfile};
    drag_f32(ui, "Уровень моря, м", &mut air.sea_level_m, 1.);
    drag_f32(ui, "Рассеяние Рэлея", &mut air.rayleigh, 0.01);
    drag_f32(ui, "Рассеяние Ми", &mut air.mie, 0.01);
    drag_f32(ui, "Анизотропия", &mut air.anisotropy, 0.005);
    drag_f32(ui, "Озон", &mut air.ozone, 0.01);
    drag_f32(ui, "Альбедо земли", &mut air.ground_albedo, 0.01);
    ui.label("Облака");
    let c = &mut air.clouds;
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut c.mode, CloudMode::Off, "Выкл.");
        ui.selectable_value(&mut c.mode, CloudMode::Static, "Статика");
        ui.selectable_value(&mut c.mode, CloudMode::Dynamic2D, "Динамика 2D");
        ui.selectable_value(&mut c.mode, CloudMode::Volumetric, "Объёмные");
    });
    if air.resolved().clouds.mode != CloudMode::Off {
        let c = &mut air.clouds;
        drag_f32(ui, "Покрытие", &mut c.coverage, 0.005);
        drag_f32(ui, "Плотность", &mut c.density, 0.01);
        drag_f32(ui, "Основание, м", &mut c.base_m, 1.);
        drag_f32(ui, "Толщина, м", &mut c.thickness_m, 1.);
        cloud_thickness_ui(ui, world, session, &mut c.thickness_map_scale_m);
        drag_f32(ui, "Масштаб шума, м", &mut c.scale_m, 1.);
        if matches!(c.mode, CloudMode::Dynamic2D | CloudMode::Volumetric) {
            drag_f32(ui, "Ветер X, м/с", &mut c.wind_mps[0], 0.1);
            drag_f32(ui, "Ветер Z, м/с", &mut c.wind_mps[1], 0.1);
        }
        if c.mode == CloudMode::Volumetric {
            ui.horizontal(|ui| {
                ui.label("Зерно шума");
                ui.add(
                    egui::DragValue::new(&mut c.seed)
                        .range(0..=16_777_215)
                        .speed(1),
                );
            });
        }
    }

    ui.label("Северное сияние")
        .on_hover_text("Сияние видно ночью. К восходу оно гаснет.");
    ui.horizontal_wrapped(|ui| {
        ui.selectable_value(&mut air.aurora.mode, AuroraMode::Off, "Выкл.");
        ui.selectable_value(&mut air.aurora.mode, AuroraMode::Flat, "Ленты 2D");
        ui.selectable_value(&mut air.aurora.mode, AuroraMode::Volumetric, "Объёмное");
    });
    let active = air.resolved();
    if active.clouds.mode != air.clouds.mode {
        ui.small("Объёмное сияние заменяет облака. Их настройки сохранены.");
    } else if active.aurora.mode != air.aurora.mode {
        ui.small("Для лент 2D смените статические облака или отключите их.");
    }
    let a = &mut air.aurora;
    if a.mode != AuroraMode::Off {
        ui.horizontal(|ui| {
            ui.label("Цвет сияния");
            // The picker converts through HSV, which can round RGB even on idle frames.
            let mut color = a.color;
            if ui.color_edit_button_rgb(&mut color).changed() {
                a.color = color;
            }
        });
        drag_f32(ui, "Высота, м", &mut a.height_m, 100.);
        drag_f32(ui, "Скорость, м/с", &mut a.speed_mps, 1.);
        drag_f32(ui, "Яркость сияния", &mut a.intensity, 0.01);
    }
    if active.clouds.mode == CloudMode::Volumetric || active.aurora.mode == AuroraMode::Volumetric {
        ui.label("Профиль");
        ui.horizontal_wrapped(|ui| {
            let profile = &mut air.clouds.profile;
            ui.selectable_value(profile, CloudProfile::Reference, "Эталон");
            ui.selectable_value(profile, CloudProfile::High, "Высокий");
            ui.selectable_value(profile, CloudProfile::Medium, "Средний");
        });
    }
    ui.label("Радуга")
        .on_hover_text("Встаньте спиной к низкому солнцу на освещённом месте.");
    ui.horizontal(|ui| {
        ui.label("Взвесь вручную")
            .on_hover_text("Плотность капель воды в воздухе. При нуле радуга выключена.");
        ui.add(
            egui::DragValue::new(&mut air.moisture)
                .range(0.0..=1.0)
                .speed(0.005),
        );
    });
}
