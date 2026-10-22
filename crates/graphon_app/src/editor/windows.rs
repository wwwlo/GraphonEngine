//! Окна редактора: док/float-пары (главное, история, освещение,
//! звук, анимация), тело главного окна, отчёт загрузки, тогглы окон.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

use graphon_gfx::VSync;

/// Пин открепления поверх угла прикреплённой панели. rect None — панель не
/// в доке, рисовать нечего.
pub(crate) fn undock_pin_ui(
    ctx: &egui::Context,
    id: &str,
    rect: Option<egui::Rect>,
    off_x: f32,
    name: &str,
    docked: &mut bool,
) {
    if let Some(rect) = rect {
        if pin_overlay_ui(ctx, id, rect, true, &format!("Открепить «{name}»"), off_x) {
            *docked = false;
        }
    }
}

// ─── Генератор пар «док / плавающее окно» (R2b) ──────────────────────────

/// Сторона док-панели.
pub(crate) enum DockSide {
    Left,
    Right,
    Bottom,
}

/// Параметры пары: док-панель (id, сторона, размеры) + плавающее окно
/// (заголовок, размеры, позиция) + пин прикрепления. Заменяет 9 копий
/// скелета `*_docked_ui`/`*_float_ui` (этапы 11–12, 29).
pub(crate) struct DockSpec {
    pub panel_id: &'static str,
    pub side: DockSide,
    /// Размер панели вдоль дока по умолчанию.
    pub panel_default: f32,
    pub panel_min: f32,
    /// Ширина окна по умолчанию (если [`Self::win_size`] не задан).
    pub win_width: f32,
    /// Полный размер окна по умолчанию (браузер, графы) — вместо ширины.
    pub win_size: Option<[f32; 2]>,
    /// Стартовая позиция окна (None — egui каскадирует сам).
    pub win_pos: Option<[f32; 2]>,
    /// Показывать ли стрелку сворачивания заголовка (все окна — false,
    /// кроме граф-панелей: их вид исторический).
    pub collapsible: bool,
    /// Пин прикрепления в заголовке (None — пин встроен в тело, браузер).
    pub pin: Option<(&'static str, &'static str)>,
}

/// Док-часть пары: панель, если окно открыт и прикреплён. Вызывается ИЗ
/// ДОК-БЛОКА (до любых Areas — Area между Panel «молча ломает» следующую
/// панель, egui 0.36).
pub(crate) fn docked_window_ui(
    cfg: &DockSpec,
    ui: &mut egui::Ui,
    open: bool,
    docked: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<egui::Rect> {
    if !(open && docked) {
        return None;
    }
    let panel = match cfg.side {
        DockSide::Left => egui::Panel::left(cfg.panel_id),
        DockSide::Right => egui::Panel::right(cfg.panel_id),
        DockSide::Bottom => egui::Panel::bottom(cfg.panel_id),
    };
    let resp = panel
        .resizable(true)
        .default_size(cfg.panel_default)
        .min_size(cfg.panel_min)
        .show(ui, body);
    Some(resp.response.rect)
}

/// Итог плавающей части пары: показано ли окно и новые значения флагов.
pub(crate) struct FloatOutcome {
    pub shown: Option<egui::Rect>,
    /// Значение флага «открыто» после кадра (крестик гасит).
    pub open: bool,
    /// Клик по пину — прикрепить.
    pub pin_dock_clicked: bool,
}

/// Плавающая часть пары: окно с крестиком + пин прикрепления. Вызывается
/// ТОЛЬКО из плавающей секции (после всех Areas). Флаги пишутся вызывающим:
/// копия `open` вместо `&mut session.x` — заём session занят body.
pub(crate) fn floating_window_ui(
    cfg: &DockSpec,
    ui: &mut egui::Ui,
    open: bool,
    docked: bool,
    title: impl Into<egui::WidgetText>,
    // Сохранённый прямоугольник из настроек (39e): перекрывает спек —
    // раскладка переживает перезапуск. egui применит default_* только при
    // первом открытии за сессию; дальше его собственное состояние.
    saved_rect: Option<[f32; 4]>,
    body: impl FnOnce(&mut egui::Ui),
) -> FloatOutcome {
    if !(open && !docked) {
        return FloatOutcome {
            shown: None,
            open,
            pin_dock_clicked: false,
        };
    }
    let (saved_pos, saved_size) = match saved_rect {
        Some([x, y, w, h]) if w > 1.0 && h > 1.0 => (Some([x, y]), Some([w, h])),
        _ => (None, None),
    };
    let mut shown_open = open;
    let mut window = egui::Window::new(title)
        .open(&mut shown_open)
        .collapsible(cfg.collapsible);
    window = match saved_size.or(cfg.win_size) {
        Some(size) => window.default_size(egui::vec2(size[0], size[1])),
        None => window.default_width(cfg.win_width),
    };
    if let Some(pos) = saved_pos.or(cfg.win_pos) {
        window = window.default_pos(egui::pos2(pos[0], pos[1]));
    }
    let resp = window.show(ui, body);
    let shown = resp.map(|r| r.response.rect);
    let mut pin_dock_clicked = false;
    if let Some(rect) = shown {
        if let Some((pin_id, pin_tooltip)) = cfg.pin {
            if pin_overlay_ui(
                ui,
                pin_id,
                rect,
                false,
                pin_tooltip,
                crate::theme::PIN_OVERLAY_OFFSET,
            ) {
                pin_dock_clicked = true;
            }
        }
    }
    FloatOutcome {
        shown,
        open: shown_open,
        pin_dock_clicked,
    }
}

const MAIN_SPEC: DockSpec = DockSpec {
    panel_id: "main_dock",
    side: DockSide::Left,
    panel_default: 280.0,
    panel_min: 200.0,
    win_width: 280.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_main", "Прикрепить «GraphonEngine» (левый док)")),
};

/// «GraphonEngine» (главное окно): левый док или плавающее окно.
pub(crate) fn main_docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &MAIN_SPEC,
        ui,
        session.main_open,
        session.main_docked,
        |ui| main_body_ui(ui, world, session),
    )
}

pub(crate) fn main_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_MAIN);
    let out = floating_window_ui(
        &MAIN_SPEC,
        ui,
        session.main_open,
        session.main_docked,
        WIN_MAIN,
        saved,
        |ui| main_body_ui(ui, world, session),
    );
    if let Some(rect) = out.shown {
        session.capture_float_rect(WIN_MAIN, rect);
    }
    session.main_open = out.open;
    if out.pin_dock_clicked {
        session.main_docked = true;
    }
}

// ─── Контекст-меню вьюпорта (этап 30d) ───────────────────────────────────

/// Тело окна «GraphonEngine» под вертикальным скроллом: без него низ
/// (рендер-ручки, пост/GI, статистика) недостижим ни в доке, ни в окне.
pub(crate) fn main_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| main_body_scroll_ui(ui, world, session));
}

fn main_body_scroll_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.label(format!("Сцена: «{}»", world.scene_name));
    ui.label(format!(
        "{:.0} fps · t {:.1} с · правка сцены {}",
        session.fps_ema, world.time_s, world.scene_version
    ));
    ui.separator();

    // Файл сцены: путь правится текстом (файловый диалог —
    // после M1), сохранение/загрузка теми же кнопками.
    ui.horizontal(|ui| {
        ui.label("Файл");
        ui.add(egui::TextEdit::singleline(&mut session.scene_path).desired_width(150.0));
    });
    ui.horizontal(|ui| {
        if ui.button("💾 Сохранить (Ctrl+S)").clicked() {
            session.save_scene(world);
        }
        if ui.button("📂 Открыть (Ctrl+O)").clicked() {
            session.load_scene(world);
        }
        if ui
            .button("…")
            .on_hover_text("Файловый диалог выбора сцены")
            .clicked()
        {
            session.browse_and_load_scene(world);
        }
    });
    ui.horizontal(|ui| {
        // Новая сцена и «сохранить как» (этап 24d).
        if ui
            .button("🆕 Новая (Ctrl+N)")
            .on_hover_text("Пустая сцена: история и путь файла сброшены")
            .clicked()
        {
            session.new_scene(world);
        }
        if ui.button("Сохранить как…").clicked() {
            session.save_scene_as(world);
        }
        // Недавние сцены (editor_settings): порядок = свежесть. Выбор —
        // обычная загрузка: сессия запомнит путь, мир перезагрузится.
        if !session.recent_scenes.is_empty() {
            ui.separator();
            let mut picked: Option<String> = None;
            ui.menu_button("🕘 Недавние", |ui| {
                for path in &session.recent_scenes {
                    if ui.button(path).clicked() {
                        picked = Some(path.clone());
                        ui.close();
                    }
                }
            });
            if let Some(path) = picked {
                session.load_scene_from(world, &path);
            }
        }
    });
    ui.separator();

    // Сетка (этап 24a): показ + шаг (он же шаг снапа
    // переноса по Ctrl). В Play не рисуется.
    ui.horizontal(|ui| {
        ui.checkbox(&mut session.show_grid, "Сетка");
        ui.separator();
        ui.label("Шаг");
        for step in [0.25, 0.5, 1.0, 2.0, 5.0] {
            if ui
                .selectable_label((session.grid_step - step).abs() < 1e-4, format!("{step}"))
                .clicked()
            {
                session.grid_step = step;
            }
        }
        ui.separator();
        // Значки сущностей (этап 26) и их подписи имён.
        ui.checkbox(&mut session.show_icons, "Значки");
        ui.add_enabled(
            session.show_icons,
            egui::Checkbox::new(&mut session.show_icon_labels, "Имена"),
        );
    });
    ui.separator();

    // Навигация debug-режимами — те же переходы, что Tab/B.
    let (_, i, n) = world.debug_view.position();
    ui.horizontal(|ui| {
        if ui.button("◀").clicked() {
            world.debug_view = world.debug_view.prev_in_category();
        }
        if ui.button("▶").clicked() {
            world.debug_view = world.debug_view.next_in_category();
        }
        if ui.button("Группа ▶").clicked() {
            world.debug_view = world.debug_view.next_category_first();
        }
        ui.label(format!(
            "[{}/{}] {} · mode {}",
            i + 1,
            n,
            world.debug_view.as_str(),
            world.debug_view.mode()
        ));
    });
    ui.separator();

    ui.checkbox(&mut world.shadows_enabled, "Тени (N)");
    ui.checkbox(&mut world.paused, "Пауза анимаций (Space)");
    ui.checkbox(&mut world.glass_enabled, "Стекло");
    ui.checkbox(&mut world.ssr_enabled, "SSR");
    ui.checkbox(&mut world.fog_enabled, "Туман");
    ui.checkbox(&mut world.cas_enabled, "CAS-шарпенинг");
    ui.checkbox(&mut world.shadow_taa_enabled, "Теневой TAA")
        .on_hover_text(
            "Накопление истории мягких теней; выключено — только свежий \
             марш (тени шумнее, но обновляются каждый кадр)",
        );
    ui.horizontal(|ui| {
        ui.label("Каскады");
        egui::ComboBox::from_id_salt("shadow_cascades_pick")
            .selected_text(format!("{}", world.shadow_cascades))
            .show_ui(ui, |ui| {
                for n in [1u32, 2, 3, 4] {
                    ui.selectable_value(&mut world.shadow_cascades, n, format!("{n}"));
                }
            });
    });
    ui.add(
        egui::Slider::new(&mut world.shadow_max_distance, 20.0..=1000.0)
            .text("Дальность теней, м"),
    );
    ui.checkbox(&mut world.shadow_blur_enabled, "Blur теней").on_hover_text(
        "Пространственный blur поля видимости теней — гасит шум полутеней",
    );
    if world.shadow_blur_enabled {
        ui.add(
            egui::Slider::new(&mut world.shadow_blur_radius, 1.0..=8.0)
                .text("Радиус blur, px"),
        );
    }
    ui.checkbox(&mut world.particles_enabled, "Симуляция частиц")
        .on_hover_text("Глобальный тогл рендера частиц (окно «Частицы» — редактор систем)");
    ui.checkbox(&mut session.browser.open, "Ассеты (Ctrl+B)");
    ui.checkbox(&mut session.outliner.open, "Иерархия (Ctrl+H)");
    ui.checkbox(&mut session.details.open, "Параметры (Ctrl+I)");
    ui.checkbox(&mut session.particles_open, "Частицы (Ctrl+P)");
    ui.checkbox(&mut session.shader_editor_open, "Шейдер-граф (Ctrl+G)");
    ui.checkbox(&mut session.render_graph_open, "Конвейер (Ctrl+R)");
    ui.checkbox(&mut session.anim_open, WIN_ANIM);
    ui.checkbox(&mut session.behavior_editor_open, WIN_BEHAVIOR);
    // Сглаживание и денойз: вес истории TAA и фильтры трассировщика.
    // Без world.touch(): ручки не мутируют контент сцены, сброс
    // PT-накопителя им не нужен (в отличие от тумана/экспозиции ниже).
    ui.separator();
    egui::CollapsingHeader::new("Сглаживание и денойз")
        .id_salt("smoothing_denoise")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut world.taa_enabled, "TAA");
            let mut alpha = world.taa_history_alpha;
            let alpha_resp = ui.add_enabled(
                world.taa_enabled,
                egui::Slider::new(&mut alpha, 0.02..=1.0).text("Вес истории (1 — выкл)"),
            );
            if alpha_resp
                .on_hover_text(
                    "Доля нового кадра в смешивании TAA: меньше — глаже, \
                     но сильнее мыло и шлейфы",
                )
                .changed()
            {
                world.taa_history_alpha = alpha;
            }
            ui.checkbox(&mut world.pt_denoise_enabled, "Денойз трассировщика (R)")
                .on_hover_text("Пространственный à-trous фильтр свежего сэмпла path tracer'а");
            // Тоглы накопления сбрасывают семантику истории, поэтому
            // переключение само инвалидирует накопитель (touch →
            // scene_version → ключ PT): иначе сброс случился бы только на
            // следующем событии, а уже видимый остаток висел бы до него —
            // «галочки не влияют».
            ui.checkbox(&mut world.pt_accum_enabled, "Накопление кадров")
                .on_hover_text(
                    "Сведéние статики MC-сэмплами; выключено — каждый кадр \
                     свежий 1-spp, без накопления (A/B шума и стоимости)",
                )
                .changed()
                .then(|| world.touch());
            ui.checkbox(&mut world.gi_accum_enabled, "Накопление SSRTGI")
                .on_hover_text(
                    "Сведéние статики ¼-буфера SSRTGI (лучи вращаются по \
                     кадрам); в движении камеры история сбрасывается — \
                     свежий 1-spp, как и без галочки",
                )
                .changed()
                .then(|| world.touch());
            if ui
                .checkbox(&mut world.pt_reset_gi_switch, "Сброс при смене GI")
                .on_hover_text(
                    "Полный сброс накопителя на KeyG/переключении GI. Без него \
                     старый webray-радианс тает через EMA сотни кадров \
                     (остаточное изображение)",
                )
                .changed()
            {
                world.touch();
            }
            if ui
                .checkbox(&mut world.pt_reset_lights, "Сброс при движении света")
                .on_hover_text(
                    "Хэш солнца и огней в ключе сброса: убирает шлейфы за \
                     анимированным светом, ценой — 1-spp шум при каждом кадре \
                     анимации",
                )
                .changed()
            {
                world.touch();
            }
            if ui
                .checkbox(&mut world.pt_reset_camera, "Сброс при движении камеры")
                .on_hover_text(
                    "Камера в ключе сброса и в Final/Indirect (как в режиме \
                     PathTrace): без шлейфов, но каждый сдвиг камеры — свежий \
                     1-spp кадр",
                )
                .changed()
            {
                world.touch();
            }
            if ui
                .checkbox(&mut world.pt_temporal_enabled, "Temporal-накопление (Y)")
                .on_hover_text("Репроекция истории трассировщика вместо сброса при движении камеры")
                .changed()
            {
                world.touch();
            }
            let mut frames = world.pt_temporal_max_frames;
            let frames_resp = ui.add_enabled(
                world.pt_temporal_enabled && world.pt_accum_enabled,
                egui::Slider::new(&mut frames, 1.0..=1000.0)
                    .logarithmic(true)
                    .text("Кадры накопления"),
            );
            if frames_resp
                .on_hover_text("Предел временного накопления path tracer'а в кадрах")
                .changed()
            {
                world.pt_temporal_max_frames = frames;
            }
            let mut sigmas = world.pt_outlier_sigmas;
            let sigmas_resp = ui.add_enabled(
                world.pt_temporal_enabled && world.pt_denoise_enabled,
                egui::Slider::new(&mut sigmas, 0.0..=8.0).text("Сигмы детектора истории"),
            );
            if sigmas_resp
                .on_hover_text(
                    "Порог отбраковки несовместимой истории (SVGF-style); \
                     0 — выкл; активен только с денойзом",
                )
                .changed()
            {
                world.pt_outlier_sigmas = sigmas;
            }
        });
    // Пост-эффекты (Beautify): тоглы гейтятся в extract обнулением
    // интенсивностей — гейты проходов «по значению» не меняются.
    egui::CollapsingHeader::new("Пост-обработка")
        .id_salt("post_effects")
        .default_open(true)
        .show(ui, |ui| {
            ui.checkbox(&mut world.bloom_enabled, "Bloom");
            ui.checkbox(&mut world.dof_enabled, "DoF (размытие глубиной)");
            ui.checkbox(&mut world.flares_enabled, "Lens flares")
                .on_hover_text("Anamorphic-блики и ghost'ы солнца");
            ui.checkbox(&mut world.auto_exposure_enabled, "Автоэкспозиция")
                .on_hover_text("Eye adaptation; выключено — ручная экспозиция сцены");
        });
    // Синхронизация и темп: vsync — свойство свопчейна рендер-потока
    // (дифф уходит Job::RenderSettings), max_fps — страховка для «Выкл».
    // Без world.touch(): темп кадра контент сцены не мутирует.
    egui::CollapsingHeader::new("Синхронизация")
        .id_salt("vsync_settings")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Вертикальная синхронизация");
                egui::ComboBox::from_id_salt("vsync_pick")
                    .selected_text(world.vsync.label())
                    .show_ui(ui, |ui| {
                        for v in [VSync::EveryVBlank, VSync::HalfVBlank, VSync::Off] {
                            ui.selectable_value(&mut world.vsync, v, v.label());
                        }
                    });
            });
            let mut cap = world.max_fps;
            let cap_resp = ui
                .add(egui::Slider::new(&mut cap, 0.0..=360.0).text("Лимит FPS (0 — выкл)"))
                .on_hover_text(
                    "Ограничитель темпа рендер-потока; обязателен при vsync \
                     «Выкл» — без него цикл уходит в разгон",
                );
            if cap_resp.changed() {
                world.max_fps = cap;
            }
        });
    // LOD (49g): глобальные настройки выбора уровня детализации.
    egui::CollapsingHeader::new("LOD")
        .id_salt("lod_settings")
        .default_open(false)
        .show(ui, |ui| {
            ui.checkbox(&mut world.lod_enabled, "Выбор уровня включён")
                .on_hover_text(
                    "Выключение рисует все объекты детальным уровнем 0                      (A/B-фототест стоимости)",
                );
            let mut bias = world.lod_bias;
            let bias_resp = ui.add(
                egui::Slider::new(&mut bias, -2.0..=2.0).text("Смещение порогов"),
            );
            if bias_resp
                .on_hover_text(
                    "Положительное — детальнее (пороги /2^bias),                      отрицательное — грубее и быстрее",
                )
                .changed()
            {
                world.lod_bias = bias;
            }
            ui.label(
                egui::RichText::new(
                    "Уровни приходят из исходника (субмеши «имя_LODk»);                      просмотр выбора — debug-вью «Сегментация: LOD-уровни»",
                )
                .weak(),
            );
        });
    // Физика (этап 22): гравитация Play — правки напрямую
    // + touch (как огни, этап 6); тела считаются в Play.
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(format!("Физика: {} тел (Play)", world.physics_body_count()));
    });
    dirty_gravity_ui(ui, world);
    // Туман и экспозиция (этап 24d): настройки сцены,
    // правки напрямую + touch (сброс накопителей PT/GI).
    let mut fog = world.fog_density;
    if ui
        .add(
            egui::Slider::new(&mut fog, 0.0..=0.02)
                .text("Туман")
                .logarithmic(false),
        )
        .changed()
    {
        world.fog_density = fog;
        world.touch();
    }
    let mut expo = world.exposure;
    if ui
        .add(egui::Slider::new(&mut expo, 0.2..=3.0).text("Экспозиция"))
        .changed()
    {
        world.exposure = expo;
        world.touch();
    }
    // HDRI-небо (sky-пасс): выбор .exr equirect из ассетов + яркость.
    // Декод синхронный (~0.7 c для 4k) — редкое действие, ок в UI-потоке.
    ui.horizontal(|ui| {
        ui.label("Небо:");
        let current = world
            .sky_env
            .as_ref()
            .map(|s| s.rel.clone())
            .unwrap_or_default();
        let mut picked = current.clone();
        egui::ComboBox::from_id_salt("sky_env_pick")
            .selected_text(if current.is_empty() {
                "процедурное".to_string()
            } else {
                current.clone()
            })
            .show_ui(ui, |ui| {
                ui.selectable_value(&mut picked, String::new(), "процедурное");
                let mut exrs: Vec<String> = world
                    .asset_db
                    .by_rel
                    .keys()
                    .filter(|r| r.to_ascii_lowercase().ends_with(".exr"))
                    .cloned()
                    .collect();
                exrs.sort();
                for rel in exrs {
                    ui.selectable_value(&mut picked, rel.clone(), rel);
                }
            });
        if picked != current {
            if picked.is_empty() {
                world.sky_env = None;
            } else {
                match crate::sky_env::load_exr(
                    &std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&picked),
                ) {
                    Ok(a) => {
                        world.sky_env = Some(crate::sky_env::SkyEnvState {
                            rel: picked,
                            width: a.width,
                            height: a.height,
                            key: a.key,
                            rgba_f16: std::sync::Arc::new(a.rgba_f16),
                        });
                        world.sky_env_intensity = world.sky_env_intensity.max(1.0);
                    }
                    Err(e) => log::warn!("HDRI-небо: {e}"),
                }
            }
        }
    });
    let mut sky_intensity = world.sky_env_intensity;
    let sky_intensity_resp = ui.add_enabled(
        world.sky_env.is_some(),
        egui::Slider::new(&mut sky_intensity, 0.0..=8.0).text("Яркость HDRI"),
    );
    if sky_intensity_resp.changed() {
        world.sky_env_intensity = sky_intensity;
    }
    // Пост-цепочка (SG7c): состав и порядок до тонмапа.
    // Пополнение — контекст-меню тайла .gsg в браузере.
    let names: Vec<String> = world
        .post_graph_uids
        .iter()
        .map(|uid| {
            world
                .shader_graphs
                .get(uid)
                .map(|g| g.name.clone())
                .unwrap_or_else(|| format!("uid {uid}"))
        })
        .collect();
    let mut new_chain: Option<Vec<u64>> = None;
    for i in 0..world.post_graph_uids.len() {
        ui.horizontal(|ui| {
            let up = ui.add_enabled(i > 0, egui::Button::new("▲")).clicked();
            let down = ui
                .add_enabled(i + 1 < world.post_graph_uids.len(), egui::Button::new("▼"))
                .clicked();
            if ui.button("✕").clicked() {
                let mut c = world.post_graph_uids.clone();
                c.remove(i);
                new_chain = Some(c);
            }
            ui.label(format!("{}. {}", i + 1, names[i]));
            // Порядок правится после цикла (world занят).
            if up || down {
                let mut c = world.post_graph_uids.clone();
                let j = if up { i - 1 } else { i + 1 };
                c.swap(i, j);
                new_chain = Some(c);
            }
        });
        // Параметры пост-графа (SG9): свёрнутый список виджетов поверх
        // дефолтов; правки — Command::PostParams (undo-слияние).
        let uid = world.post_graph_uids[i];
        let decl: Vec<graphon_render::shader_graph::SgParam> = world
            .shader_graphs
            .get(&uid)
            .map(|g| g.params.clone())
            .unwrap_or_default();
        if !decl.is_empty() {
            use graphon_render::shader_graph::SgParamValue;
            let mut current = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
            let mut after: Option<BTreeMap<String, SgParamValue>> = None;
            egui::CollapsingHeader::new(format!("   параметры ({})", decl.len()))
                .id_salt(("post_params", uid))
                .default_open(false)
                .show(ui, |ui| {
                    let tex_names: Vec<String> = world.texture_names();
                    for p in &decl {
                        let overridden = current.contains_key(&p.name);
                        let mut value = current
                            .get(&p.name)
                            .cloned()
                            .unwrap_or_else(|| p.default.clone());
                        let mut edit: Option<SgParamValue> = None;
                        let mut reset = false;
                        ui.horizontal(|ui| {
                            ui.monospace(
                                egui::RichText::new(if overridden { "•" } else { " " }).small(),
                            );
                            ui.label(&p.name);
                            // SG22b: общий редактор значений (все типы + слайдер).
                            if crate::sg_blackboard::param_value_ui(
                                ui,
                                egui::Id::new("post_param").with(uid).with(&p.name),
                                &mut value,
                                &tex_names,
                                p.range,
                            ) {
                                edit = Some(value.clone());
                            }
                            if overridden && ui.small_button("сброс").clicked() {
                                reset = true;
                            }
                        });
                        if let Some(v) = edit {
                            current.insert(p.name.clone(), v);
                            after = Some(current.clone());
                        }
                        if reset {
                            current.remove(&p.name);
                            after = Some(current.clone());
                        }
                    }
                });
            if let Some(a) = after {
                session.push_post_params(world, uid, a);
            }
        }
    }
    if world.post_graph_uids.is_empty() {
        ui.label("пусто — ПКМ по .gsg в браузере → «В цепочку пост-эффектов»");
    }
    if let Some(after) = new_chain {
        session.push_post(world, after);
    }
    if ui.button("Очистить пост-цепочку").clicked() && !world.post_graph_uids.is_empty()
    {
        session.push_post(world, Vec::new());
    }
    if ui
        .button(format!("Непрямое: {} (G)", world.gi_mode.name_ru()))
        .clicked()
    {
        world.gi_mode = world.gi_mode.next();
    }
    ui.separator();

    ui.label(format!(
        "Объектов {} · огней {} · декалей {}",
        world.instances.len(),
        world.lights.len(),
        world.decals.len()
    ));
    let p = world.camera_position();
    ui.label(format!(
        "Камера ({:.2}, {:.2}, {:.2}){}",
        p.x,
        p.y,
        p.z,
        if world.free_cam {
            " · свободная"
        } else {
            " · орбита"
        }
    ));

    ui.separator();
    ui.small("ЛКМ — камера/выбор, WASD — полёт, F1 — панель");
    ui.small("Tab/Shift+Tab — режим, B — группа, H — таблица");
}

/// «История» (undo/redo): левый док или плавающее окно.
const HISTORY_SPEC: DockSpec = DockSpec {
    panel_id: "history_dock",
    side: DockSide::Left,
    panel_default: 220.0,
    panel_min: 140.0,
    win_width: 200.0,
    win_size: None,
    win_pos: Some([24.0, 470.0]),
    collapsible: false,
    pin: Some(("pin_history", "Прикрепить «Историю» (левый док)")),
};

pub(crate) fn history_docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &HISTORY_SPEC,
        ui,
        session.history_open,
        session.history_docked,
        |ui| history_body_ui(ui, world, session),
    )
}

pub(crate) fn history_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_HISTORY);
    let out = floating_window_ui(
        &HISTORY_SPEC,
        ui,
        session.history_open,
        session.history_docked,
        WIN_HISTORY,
        saved,
        |ui| history_body_ui(ui, world, session),
    );
    if let Some(rect) = out.shown {
        session.capture_float_rect(WIN_HISTORY, rect);
    }
    session.history_open = out.open;
    if out.pin_dock_clicked {
        session.history_docked = true;
    }
}

pub(crate) fn history_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    ui.horizontal(|ui| {
        if ui
            .add_enabled(
                !session.undo.is_empty(),
                egui::Button::new("↶ Отменить (Ctrl+Z)"),
            )
            .clicked()
        {
            session.undo(world);
        }
        if ui
            .add_enabled(
                !session.redo.is_empty(),
                egui::Button::new("↷ Вернуть (Ctrl+Y)"),
            )
            .clicked()
        {
            session.redo(world);
        }
    });
    ui.label(format!(
        "шагов: {} назад, {} вперёд",
        session.undo.len(),
        session.redo.len()
    ));
}

/// «Освещение»: правый док или плавающее окно. Правки света — undo
/// «Анимация» (этап 13d): правый док или плавающее окно. Плейбек
/// скин-объектов: выбор объекта, клипы (play/stop с фейдом), скорость.
const ANIM_SPEC: DockSpec = DockSpec {
    panel_id: "anim_dock",
    side: DockSide::Right,
    panel_default: 280.0,
    panel_min: 180.0,
    win_width: 280.0,
    win_size: None,
    win_pos: Some([860.0, 60.0]),
    collapsible: false,
    pin: Some(("pin_anim", "Прикрепить «Анимацию» (правый док)")),
};

pub(crate) fn anim_docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &ANIM_SPEC,
        ui,
        session.anim_open,
        session.anim_docked,
        |ui| anim_body_ui(ui, world, session),
    )
}

pub(crate) fn anim_float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_ANIM);
    let out = floating_window_ui(
        &ANIM_SPEC,
        ui,
        session.anim_open,
        session.anim_docked,
        WIN_ANIM,
        saved,
        |ui| anim_body_ui(ui, world, session),
    );
    if let Some(rect) = out.shown {
        session.capture_float_rect(WIN_ANIM, rect);
    }
    session.anim_open = out.open;
    if out.pin_dock_clicked {
        session.anim_docked = true;
    }
}

pub(crate) fn anim_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let skinned = world.skinned_instances();
    if skinned.is_empty() {
        ui.label("Скин-объектов нет: откройте сцену с glTF-скелетом");
        return;
    }
    // Выбор объекта: прежний выбор, отвалившийся после
    // удаления/загрузки сцены, заменяется первым живым.
    session.anim_object = session
        .anim_object
        .filter(|i| skinned.iter().any(|(idx, _)| idx == i))
        .or_else(|| skinned.first().map(|(i, _)| *i));
    for (idx, _) in &skinned {
        let name = &world.instances[*idx].name;
        if ui
            .selectable_label(session.anim_object == Some(*idx), name)
            .clicked()
        {
            session.anim_object = Some(*idx);
        }
    }
    let Some(obj) = session.anim_object else {
        return;
    };
    let Some((_, mesh)) = skinned.iter().find(|(i, _)| *i == obj) else {
        return;
    };
    // Копия данных скинового ассета до мутабельных вызовов:
    // skin держит immutable-заём мира, кнопки — mutable.
    let Some(skin) = world.meshes.skin_of(*mesh) else {
        return;
    };
    let skeleton_info = format!(
        "Скелет «{}»: {} джойнтов",
        skin.skeleton.name,
        skin.skeleton.num_joints()
    );
    let clips_info: Vec<(String, f32)> = skin
        .clips
        .iter()
        .map(|c| (c.name.clone(), c.duration))
        .collect();
    // Бленд-спейсы (32d): снимок до мутабельных вызовов (имена клипов,
    // точки сэмплов, диапазоны осей).
    let spaces_info: Vec<(String, bool, Vec<String>, Vec<[f32; 2]>, Vec<(f32, f32)>)> = skin
        .blend_spaces
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                s.auto_speed,
                s.samples
                    .iter()
                    .map(|smp| {
                        skin.clips
                            .get(smp.clip)
                            .map(|c| c.name.clone())
                            .unwrap_or_default()
                    })
                    .collect(),
                s.samples.iter().map(|smp| smp.values).collect(),
                s.axes.iter().map(|a| (a.min, a.max)).collect(),
            )
        })
        .collect();
    // Секции-монтажи (51a): снимок реестра до мутабельных вызовов (имена
    // клипов и цепочек next — читатели skin).
    let sections_info: Vec<(String, String, (f32, f32), String)> = skin
        .sections
        .iter()
        .map(|s| {
            (
                s.name.clone(),
                skin.clips
                    .get(s.clip)
                    .map(|c| c.name.clone())
                    .unwrap_or_else(|| "?".into()),
                (s.start, s.end),
                s.next
                    .and_then(|i| skin.sections.get(i))
                    .map(|n| n.name.clone())
                    .unwrap_or_else(|| "—".into()),
            )
        })
        .collect();
    ui.separator();
    ui.label(skeleton_info);
    ui.add(egui::Slider::new(&mut session.anim_fade, 0.0..=2.0).text("фейд, с"));
    ui.separator();
    ui.label("Клипы");
    for (ci, (name, duration)) in clips_info.iter().enumerate() {
        ui.horizontal(|ui| {
            ui.monospace(format!("{name} ({duration:.2} с)"));
            if ui.button("▶").on_hover_text("Играть с фейдом").clicked() {
                world.play_clip(obj, ci, session.anim_fade);
            }
            if ui.button("■").on_hover_text("Погасить с фейдом").clicked() {
                world.stop_clip(obj, ci, session.anim_fade);
            }
        });
    }
    if !sections_info.is_empty() {
        ui.separator();
        ui.label(egui::RichText::new("Секции (монтаж)").strong());
        for (si, (name, clip_name, window, next_name)) in sections_info.iter().enumerate() {
            ui.horizontal(|ui| {
                ui.monospace(format!(
                    "{name}: «{clip_name}» [{:.2}..{:.2}] с → {next_name}",
                    window.0, window.1
                ));
                if ui.button("▶").on_hover_text("Играть (с фейдом)").clicked() {
                    world.play_section(obj, si, session.anim_fade);
                }
                if ui
                    .button("⤳")
                    .on_hover_text("Жёсткий прыжок (JumpToSection)")
                    .clicked()
                {
                    world.jump_to_section(obj, si);
                }
            });
        }
    }
    // ── Бленд-спейсы (этап 32d): скаттер сэмплов + параметры ──
    if !spaces_info.is_empty() {
        ui.separator();
        ui.label(egui::RichText::new("Бленд-спейсы").strong());
        let snap = world.spaces_snapshot(obj);
        for (si, (name, auto, clip_names, values, ranges)) in spaces_info.iter().enumerate() {
            ui.collapsing(
                format!("{name}{}", if *auto { " · авто-speed" } else { "" }),
                |ui| {
                    // Ручные параметры осям (единичные; auto_speed перекрывает 0).
                    let (params, auto_speed, playing) =
                        snap.clone().unwrap_or(([0.0; 2], 0.0, Vec::new()));
                    if *auto {
                        ui.monospace(format!("ось 0 = скорость: {auto_speed:.1}"));
                    } else {
                        let mut v = params[0];
                        let (mn, mx) = ranges.first().copied().unwrap_or((0.0, 1.0));
                        if ui
                            .add(egui::Slider::new(&mut v, mn..=mx).text("ось 0"))
                            .changed()
                        {
                            world.set_anim_param(obj, 0, v);
                        }
                    }
                    if ranges.len() > 1 {
                        let mut v = params[1];
                        let (mn, mx) = ranges[1];
                        if ui
                            .add(egui::Slider::new(&mut v, mn..=mx).text("ось 1"))
                            .changed()
                        {
                            world.set_anim_param(obj, 1, v);
                        }
                    }
                    ui.horizontal(|ui| {
                        if ui.button("▶").on_hover_text("Играть спейс").clicked() {
                            world.play_blend_space(obj, si, 0, session.anim_fade);
                        }
                        if ui.button("■").on_hover_text("Погасить спейс").clicked() {
                            world.stop_blend_space(obj, si, session.anim_fade);
                        }
                    });
                    // Скаттер: нормируем точки в квадрат, сэмплы — круги
                    // (радиус по весу играющего спейса), текущая точка — крест.
                    let (rect, _) =
                        ui.allocate_exact_size(egui::vec2(140.0, 110.0), egui::Sense::hover());
                    let painter = ui.painter_at(rect);
                    painter.rect_filled(rect, 3.0, egui::Color32::from_gray(26));
                    let norm = |p: [f32; 2]| -> egui::Pos2 {
                        let (a0, a1) = (
                            ranges.first().copied().unwrap_or((0.0, 1.0)),
                            ranges.get(1).copied().unwrap_or((0.0, 0.0)),
                        );
                        let nx = if a0.1 > a0.0 {
                            (p[0] - a0.0) / (a0.1 - a0.0)
                        } else {
                            0.0
                        };
                        let ny = if a1.1 > a1.0 {
                            (p[1] - a1.0) / (a1.1 - a1.0)
                        } else {
                            0.5
                        };
                        egui::pos2(
                            rect.left() + 8.0 + nx * (rect.width() - 16.0),
                            rect.bottom() - 8.0 - ny * (rect.height() - 16.0),
                        )
                    };
                    let weights = playing
                        .iter()
                        .find(|(s, _, _)| *s == si)
                        .map(|(_, _, w)| w.clone());
                    for (i, p) in values.iter().enumerate() {
                        let at = norm(*p);
                        let w = weights
                            .as_ref()
                            .and_then(|w| w.get(i))
                            .copied()
                            .unwrap_or(0.0);
                        let r = 3.0 + w * 4.0;
                        let color = if w > 1e-3 {
                            crate::theme::ACCENT
                        } else {
                            egui::Color32::from_gray(150)
                        };
                        painter.circle_filled(at, r, color);
                        if let Some(cname) = clip_names.get(i) {
                            painter.text(
                                at + egui::vec2(0.0, -r - 3.0),
                                egui::Align2::CENTER_BOTTOM,
                                cname,
                                egui::FontId::proportional(9.0),
                                egui::Color32::from_gray(180),
                            );
                        }
                    }
                    // Текущая точка параметров.
                    let cur = norm([params[0], if *auto { auto_speed } else { params[1] }]);
                    let stroke = egui::Stroke::new(1.5, crate::theme::HIGHLIGHT);
                    painter.line_segment(
                        [cur - egui::vec2(6.0, 0.0), cur + egui::vec2(6.0, 0.0)],
                        stroke,
                    );
                    painter.line_segment(
                        [cur - egui::vec2(0.0, 6.0), cur + egui::vec2(0.0, 6.0)],
                        stroke,
                    );
                },
            );
        }
    }
    // ── Слои (этап 31d): вес/режим/очередь на слой, старт клипа на слое ──
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Слои").strong());
        let count = world.anim_layers(obj).map(|l| l.len()).unwrap_or(0);
        if count < graphon_render::anim::MAX_ANIM_LAYERS
            && ui
                .button("＋ слой")
                .on_hover_text("Новый слой сверху (вес 1, перезапись)")
                .clicked()
        {
            world.add_anim_layer(obj, graphon_render::anim::LayerMode::Overwrite);
        }
    });
    let layer_count = world.anim_layers(obj).map(|l| l.len()).unwrap_or(0);
    for li in 0..layer_count {
        // Снимок слоя до мутабельных вызовов (заёмы не пересекаются).
        let snapshot = world.anim_layers(obj).and_then(|ls| ls.get(li)).map(|l| {
            (
                l.weight,
                l.mode,
                l.start_bone.clone(),
                l.controller
                    .active_clips()
                    .iter()
                    .map(|c| (c.clip, c.weight, c.time, c.speed))
                    .collect::<Vec<_>>(),
            )
        });
        let Some((weight, mode, bone, active)) = snapshot else {
            break;
        };
        use graphon_render::anim::LayerMode;
        let mode_label = |m: LayerMode| match m {
            LayerMode::Overwrite => "перезапись",
            LayerMode::Additive => "аддитив",
        };
        ui.collapsing(
            format!("Слой {li} — {:.2}, {}", weight, mode_label(mode)),
            |ui| {
                ui.horizontal(|ui| {
                    let mut bone_str = bone.clone().unwrap_or_default();
                    let bone_resp = ui
                        .add(
                            egui::TextEdit::singleline(&mut bone_str)
                                .hint_text("кость (nStartBone)")
                                .desired_width(110.0),
                        )
                        .on_hover_text(
                            "51c: слой перезаписывает кость и её \
                             поддерево; пусто — всё покрытие каналов",
                        );
                    if bone_resp.changed() {
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            let trimmed = bone_str.trim();
                            l.start_bone = (!trimmed.is_empty()).then(|| trimmed.to_owned());
                        }
                    }
                    let mut w = weight;
                    if ui
                        .add(egui::Slider::new(&mut w, 0.0..=1.0).text("вес"))
                        .changed()
                    {
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            l.weight = w;
                        }
                    }
                    let mut m = mode;
                    let combo = egui::ComboBox::from_id_salt(("anim_mode", li))
                        .selected_text(mode_label(m))
                        .width(96.0)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut m, LayerMode::Overwrite, "перезапись");
                            ui.selectable_value(&mut m, LayerMode::Additive, "аддитив");
                        });
                    if combo.response.changed() {
                        if let Some(l) = world.anim_layer_mut(obj, li) {
                            l.mode = m;
                        }
                    }
                    if li > 0 && ui.button("✕").on_hover_text("Удалить слой").clicked()
                    {
                        world.remove_anim_layer(obj, li);
                    }
                });
                if active.is_empty() {
                    ui.label("— пусто");
                }
                for (clip, weight, time, speed) in active {
                    ui.horizontal(|ui| {
                        let name = clips_info.get(clip).map(|(n, _)| n.as_str()).unwrap_or("?");
                        ui.monospace(format!("{name}: вес {weight:.2}, t {time:.2} с"));
                        let mut s = speed;
                        if ui
                            .add(egui::Slider::new(&mut s, 0.0..=3.0).text("скорость"))
                            .changed()
                        {
                            if let Some(l) = world.anim_layer_mut(obj, li) {
                                l.controller.set_speed(clip, s);
                            }
                        }
                        if ui
                            .button("■")
                            .on_hover_text("Погасить на этом слое")
                            .clicked()
                        {
                            if let Some(l) = world.anim_layer_mut(obj, li) {
                                l.controller.stop(clip, session.anim_fade);
                            }
                        }
                    });
                }
                ui.horizontal(|ui| {
                    ui.label("играть:");
                    let mut pick = 0usize;
                    ui.add(
                        egui::DragValue::new(&mut pick)
                            .range(0..=clips_info.len().saturating_sub(1))
                            .prefix("#"),
                    );
                    if ui
                        .button("▶")
                        .on_hover_text("Играть на этом слое")
                        .clicked()
                    {
                        world.play_clip_on(obj, li, pick, session.anim_fade);
                    }
                });
            },
        );
    }

    // ── Таймлайн верхнего клипа базы: playhead + метки событий ──
    let timeline = world
        .anim_layers(obj)
        .and_then(|ls| ls.first())
        .and_then(|l| {
            let top = l.controller.active_clips().last()?;
            let skin = world.meshes.skin_of(*mesh)?;
            let clip = skin.clips.get(top.clip)?;
            Some((
                clip.name.clone(),
                top.time,
                clip.duration,
                clip.events.iter().map(|e| e.t).collect::<Vec<_>>(),
            ))
        });
    if let Some((name, time, duration, events)) = timeline {
        ui.separator();
        ui.label(format!("Таймлайн: {name}"));
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
        ui.painter()
            .rect_filled(rect, 3.0, egui::Color32::from_rgb(24, 32, 44));
        let at = |t: f32| rect.left() + rect.width() * (t / duration.max(1e-6)).clamp(0.0, 1.0);
        for t in &events {
            ui.painter().line_segment(
                [
                    egui::pos2(at(*t), rect.top() + 2.0),
                    egui::pos2(at(*t), rect.bottom() - 2.0),
                ],
                egui::Stroke::new(2.0, crate::theme::HIGHLIGHT),
            );
        }
        ui.painter().line_segment(
            [
                egui::pos2(at(time), rect.top()),
                egui::pos2(at(time), rect.bottom()),
            ],
            egui::Stroke::new(2.0, crate::theme::ACCENT),
        );
    }

    // ── События клипа: правка in-memory + сохранение sidecar ──
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("События клипа").strong());
        if ui
            .button("💾 sidecar")
            .on_hover_text("Сохранить события в <меш>.anim.yaml рядом с источником (реимпорт применит их к .gesk)")
            .clicked()
        {
            match world.save_anim_sidecar(obj) {
                Ok(path) => log::info!("sidecar событий: {path}"),
                Err(e) => log::warn!("{e}"),
            }
        }
    });
    let clip_names: Vec<String> = clips_info.iter().map(|(n, _)| n.clone()).collect();
    let mut chosen = session
        .anim_events_clip
        .unwrap_or(0)
        .min(clip_names.len().saturating_sub(1));
    egui::ComboBox::from_id_salt("anim_events_clip")
        .selected_text(clip_names.get(chosen).map(String::as_str).unwrap_or("?"))
        .show_ui(ui, |ui| {
            for (i, n) in clip_names.iter().enumerate() {
                ui.selectable_value(&mut chosen, i, n);
            }
        });
    session.anim_events_clip = Some(chosen);
    let events_snapshot: Vec<graphon_render::anim::AnimEvent> = world
        .meshes
        .skin_of(*mesh)
        .and_then(|s| s.clips.get(chosen))
        .map(|c| c.events.clone())
        .unwrap_or_default();
    for (ei, ev) in events_snapshot.iter().enumerate() {
        let mut name = ev.name.clone();
        let mut t = ev.t;
        let mut t_end = ev.t_end;
        let mut custom = ev.custom.clone();
        ui.horizontal(|ui| {
            ui.label(format!("{ei}."));
            ui.add(egui::TextEdit::singleline(&mut name).desired_width(70.0));
            ui.add(egui::DragValue::new(&mut t).speed(0.05).prefix("t "));
            ui.add(egui::DragValue::new(&mut t_end).speed(0.05).prefix("…"));
            ui.add(egui::TextEdit::singleline(&mut custom).desired_width(90.0));
            if ui.button("✕").clicked() {
                if let Some(events) = world.clip_events_mut(obj, chosen) {
                    events.remove(ei);
                }
            }
            if name != ev.name || t != ev.t || t_end != ev.t_end || custom != ev.custom {
                if let Some(events) = world.clip_events_mut(obj, chosen) {
                    if let Some(slot) = events.get_mut(ei) {
                        slot.name = name;
                        slot.t = t;
                        slot.t_end = t_end.max(t);
                        slot.custom = custom;
                    }
                }
            }
        });
    }
    if ui.button("＋ событие").clicked() {
        if let Some(events) = world.clip_events_mut(obj, chosen) {
            events.push(graphon_render::anim::AnimEvent {
                name: "событие".into(),
                t: 0.0,
                t_end: 0.0,
                custom: String::new(),
            });
        }
    }

    // ── Журнал сработавших (последние 8) ──
    ui.separator();
    ui.label(egui::RichText::new("Журнал событий").strong());
    let journal: Vec<String> = world
        .anim_event_log
        .iter()
        .take(8)
        .map(|(t, e)| format!("[{t:.2} с] слой {}: {}", e.layer, e.event.name))
        .collect();
    if journal.is_empty() {
        ui.label("— пусто");
    }
    for line in journal {
        ui.monospace(line);
    }
}

// ─── История правок и структурные действия (этап 5) ─────────────────────

/// Столбик иконок справа (под иконкой «Иерархии»): показ/скрытие плавающих
/// окон и док-панелей. Area — после всех панелей, поверх.
/// Окно ошибки/сводки предупреждений загрузки сцены. Битый файл, превышение
/// капов или недостающий .ges больше не «молча заменяются демо» — автор
/// видит причину; warnings парсера (uid-подмены, дубли id) — тем же окном.
/// Закрывается ОК или крестиком — оба гасят оба отчёта.
pub(crate) fn load_report_ui(ctx: &egui::Context, session: &mut EditorSession) {
    let (title, body, is_error) = if let Some(error) = &session.load_error {
        ("Загрузка сцены не удалась".to_string(), error.clone(), true)
    } else if !session.load_warnings.is_empty() {
        let mut body = session
            .load_warnings
            .iter()
            .take(8)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        if session.load_warnings.len() > 8 {
            body.push_str(&format!("\n… и ещё {}", session.load_warnings.len() - 8));
        }
        (
            format!(
                "Сцена загружена с предупреждениями ({})",
                session.load_warnings.len()
            ),
            body,
            false,
        )
    } else {
        return;
    };
    let mut open = true;
    egui::Window::new(egui::RichText::new(title).strong())
        .id(egui::Id::new("load_report"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.set_max_width(520.0);
            let color = if is_error {
                crate::theme::STATUS_ERROR
            } else {
                crate::theme::STATUS_WARN
            };
            ui.colored_label(
                color,
                if is_error {
                    "Мир заменён встроенной демо-сценой."
                } else {
                    "Сцена загружена, часть ссылок/нод деградировала:"
                },
            );
            ui.add_space(4.0);
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&body).monospace()));
                });
            ui.add_space(8.0);
            ui.vertical_centered_justified(|ui| {
                if ui.button("ОК").clicked() {
                    session.load_error = None;
                    session.load_warnings.clear();
                }
            });
        });
    if !open {
        session.load_error = None;
        session.load_warnings.clear();
    }
}

/// Отчёт проверки/ошибки рукописного .wgsl (SG16): отдельное окно — текст
/// модалки загрузки сцены («мир заменён») не про шейдер. Закрывается ОК
/// или крестиком.
pub(crate) fn shader_report_ui(ctx: &egui::Context, session: &mut EditorSession) {
    let Some((title, body)) = session.shader_report.clone() else {
        return;
    };
    let mut open = true;
    egui::Window::new(egui::RichText::new(title).strong())
        .id(egui::Id::new("shader_report"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_TOP, [0.0, 60.0])
        .show(ctx, |ui| {
            ui.set_max_width(520.0);
            egui::ScrollArea::vertical()
                .max_height(240.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(egui::RichText::new(&body).monospace()));
                });
            ui.add_space(8.0);
            ui.vertical_centered_justified(|ui| {
                if ui.button("ОК").clicked() {
                    session.shader_report = None;
                }
            });
        });
    if !open {
        session.shader_report = None;
    }
}

/// Пиктограмма «Конвейер»: три ноды-прямоугольника со связями.
fn paint_render_graph_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let s = rect.size();
    let a = egui::Rect::from_min_size(
        rect.min + egui::vec2(s.x * 0.10, s.y * 0.14),
        egui::vec2(s.x * 0.32, s.y * 0.24),
    );
    let b = egui::Rect::from_min_size(
        rect.min + egui::vec2(s.x * 0.10, s.y * 0.60),
        egui::vec2(s.x * 0.32, s.y * 0.24),
    );
    let k = egui::Rect::from_min_size(
        rect.min + egui::vec2(s.x * 0.60, s.y * 0.38),
        egui::vec2(s.x * 0.30, s.y * 0.24),
    );
    for r in [a, b, k] {
        painter.rect_stroke(r, 2.0, egui::Stroke::new(1.4, c), egui::StrokeKind::Inside);
    }
    painter.line_segment(
        [
            a.right_center(),
            k.left_center() - egui::vec2(0.0, s.y * 0.06),
        ],
        egui::Stroke::new(1.2, c),
    );
    painter.line_segment(
        [
            b.right_center(),
            k.left_center() + egui::vec2(0.0, s.y * 0.06),
        ],
        egui::Stroke::new(1.2, c),
    );
}

pub(crate) fn window_toggles_ui(ctx: &egui::Context, session: &mut EditorSession) {
    egui::Area::new(egui::Id::new("window_toggles"))
        .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-8.0, 36.0))
        .show(ctx, |ui| {
            let toggle = |ui: &mut egui::Ui,
                          open: bool,
                          tooltip: &str,
                          paint: &dyn Fn(&egui::Painter, egui::Rect, bool)|
             -> bool {
                let (rect, resp) = ui.allocate_exact_size(
                    egui::vec2(crate::theme::ICON_SIZE, crate::theme::ICON_SIZE),
                    egui::Sense::click(),
                );
                if resp.hovered() {
                    ui.painter().rect_filled(rect, 4.0, WINDOW_TOGGLE_HOVER);
                }
                if open {
                    ui.painter().rect_stroke(
                        rect,
                        4.0,
                        egui::Stroke::new(1.5, WINDOW_TOGGLE_ACCENT),
                        egui::StrokeKind::Inside,
                    );
                }
                paint(ui.painter(), rect, open);
                resp.on_hover_text(tooltip).clicked()
            };
            if toggle(ui, session.main_open, WIN_MAIN, &paint_window_icon) {
                session.main_open = !session.main_open;
            }
            if toggle(ui, session.history_open, WIN_HISTORY, &paint_history_icon) {
                session.history_open = !session.history_open;
            }
            if toggle(
                ui,
                session.particles_open,
                WIN_PARTICLES,
                &paint_particles_icon,
            ) {
                session.particles_open = !session.particles_open;
            }
            if toggle(
                ui,
                session.render_graph_open,
                "Конвейер (Ctrl+R)",
                &paint_render_graph_icon,
            ) {
                session.render_graph_open = !session.render_graph_open;
            }
            if toggle(
                ui,
                session.shader_editor_open,
                "Шейдер-граф (Ctrl+G)",
                &paint_shader_graph_icon,
            ) {
                session.shader_editor_open = !session.shader_editor_open;
                if session.shader_editor_open && session.shader_editing.is_none() {
                    // Без ассета — новый граф (как Ctrl+G).
                    session.shader_editing = Some(String::new());
                }
            }
            if toggle(
                ui,
                session.behavior_editor_open,
                "Визуальный скрипт",
                &paint_behavior_icon,
            ) {
                session.behavior_editor_open = !session.behavior_editor_open;
                if session.behavior_editor_open && session.behavior_editing.is_none() {
                    // Без ассета — новый граф поведения.
                    session.behavior_editing = Some(String::new());
                }
            }
            if toggle(ui, session.anim_open, WIN_ANIM, &paint_anim_icon) {
                session.anim_open = !session.anim_open;
            }
            if toggle(
                ui,
                session.browser.open,
                "Ассеты (Ctrl+B)",
                &paint_browser_icon,
            ) {
                session.browser.open = !session.browser.open;
            }
        });
}
