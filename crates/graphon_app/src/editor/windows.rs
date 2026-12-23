//! Окна редактора: док/float-пары (главное, история, освещение,
//! звук, анимация), тело главного окна, отчёт загрузки, тогглы окон.
//!
//! (этап R2a: механический вынос из editor.rs без изменения логики)

use super::*;

use graphon_gfx::{OutputDepth, VSync};
use graphon_render::raytracing::RayTracingBackend;

fn ray_backend_option(
    ui: &mut egui::Ui,
    selected: &mut RayTracingBackend,
    backend: RayTracingBackend,
) -> egui::Response {
    let response = ui
        .add_enabled(
            backend == RayTracingBackend::Proxy,
            egui::Button::selectable(*selected == backend, backend.label()),
        )
        .on_disabled_hover_text("Временно отключено: может оставить окно пустым при запуске.");
    if response.clicked() {
        *selected = backend;
    }
    response
}

/// Пин открепления поверх угла прикреплённой панели. rect None — панель не
/// в доке, рисовать нечего. Кнопка рисуется в корневом слое (там же,
/// где панель): чужое плавающее окно накрывает пин, он не «плавает»
/// поверх окон (регресс «пин поверх чужих окон»).
pub(crate) fn undock_pin_ui(
    ctx: &egui::Context,
    id: &str,
    rect: Option<egui::Rect>,
    off_x: f32,
    name: &str,
    docked: &mut bool,
) {
    if let Some(rect) = rect {
        if pin_overlay_ui(
            ctx,
            id,
            rect,
            egui::LayerId::background(),
            true,
            &format!("Открепить «{name}»"),
            off_x,
        ) {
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
    /// Показывать ли стрелку сворачивания заголовка. False у ВСЕХ окон:
    /// раньше стрелка была у граф-панелей, но пин прикрепления рисуется
    /// поверх неё и съедает клик (окно вместо сворачивания уходило в док),
    /// поле оставлено на случай возврата стрелки с другим местом пина.
    pub collapsible: bool,
    /// Пин прикрепления в заголовке (None — пин встроен в тело, браузер).
    pub pin: Option<(&'static str, &'static str)>,
}

/// Док-часть пары: панель, если окно открыт и прикреплён. Вызывается ИЗ
/// ДОК-БЛОКА (до любых Areas — Area между Panel «молча ломает» следующую
/// панель, egui 0.36).
///
/// Восстановление размера после «ужатого экрана»: egui обрезает размер
/// панели по доступному пространству КАЖДЫЙ кадр и перезаписывает
/// обрезанное в PanelState — окно редактора, восстановленное меньше
/// прежнего (свёрнутое/RDP/другой монитор), оставляло панель ужатой
/// навсегда (баг «при сворачивании/разворачивании окна высота панели
/// сбрасывается»). Храним в ctx.data последнюю «здоровую» высоту (когда
/// панель НЕ уперлась в потолок доступного) и возвращаем её в PanelState,
/// как только экран снова её вмещает.
pub(crate) fn docked_window_ui(
    cfg: &DockSpec,
    ui: &mut egui::Ui,
    open: bool,
    docked: bool,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<egui::Rect> {
    docked_window_ui_with_saved_size(cfg, ui, open, docked, None, body).map(|out| out.shown)
}

/// Результат док-панели с размером, который безопасно писать в настройки.
/// `persist_size` не уменьшается из-за временно маленького экрана.
pub(crate) struct DockOutcome {
    pub shown: egui::Rect,
    pub persist_size: f32,
}

/// Вариант [`docked_window_ui`] для панели, размер которой должен переживать
/// новый egui Context / перезапуск редактора. `saved_size` используется как
/// начальная «здоровая» величина и как default_size до появления PanelState.
pub(crate) fn docked_window_ui_with_saved_size(
    cfg: &DockSpec,
    ui: &mut egui::Ui,
    open: bool,
    docked: bool,
    saved_size: Option<f32>,
    body: impl FnOnce(&mut egui::Ui),
) -> Option<DockOutcome> {
    if !(open && docked) {
        return None;
    }
    let axis = match cfg.side {
        DockSide::Left | DockSide::Right => 0,
        DockSide::Bottom => 1,
    };
    let avail_before = ui.available_rect_before_wrap().size()[axis];
    let good_key = egui::Id::new(cfg.panel_id).with("dock_good_size");
    let stored_good: Option<f32> = ui.ctx().data_mut(|d| d.get_persisted(good_key));
    let saved_size = saved_size.filter(|v| v.is_finite() && *v >= cfg.panel_min);
    // Даже при первом кадре на маленьком экране у нас есть «здоровая»
    // величина: сохранённая из настроек либо штатный default.
    let mut good = stored_good
        .or(saved_size)
        .unwrap_or(cfg.panel_default)
        .max(cfg.panel_min);
    if stored_good.is_none() {
        ui.ctx().data_mut(|d| d.insert_persisted(good_key, good));
    }
    // PanelState лежит в ctx.data под СЫРЫМ id панели (соль "__resize" —
    // только у виджета ручки ресайза, не у состояния). Страж
    // docked_panel_height_survives_small_screen ловит смену ключа egui.
    let bar_id = egui::Id::new(cfg.panel_id);
    if avail_before >= good {
        if let Some(st) = egui::PanelState::load(ui.ctx(), bar_id) {
            if st.size()[axis] < good - 1.0 {
                let mut r = st.outer_rect;
                r.max[axis] = r.min[axis] + good;
                ui.ctx()
                    .data_mut(|d| d.insert_persisted(bar_id, egui::PanelState { outer_rect: r }));
            }
        }
    }
    let panel = match cfg.side {
        DockSide::Left => egui::Panel::left(cfg.panel_id),
        DockSide::Right => egui::Panel::right(cfg.panel_id),
        DockSide::Bottom => egui::Panel::bottom(cfg.panel_id),
    };
    let resp = panel
        .resizable(true)
        .default_size(good)
        .min_size(cfg.panel_min)
        .show(ui, body);
    // «Здоровая» высота: панель не уперлась в потолок доступного
    // (упёрлась — это ужатие экраном, а не выбор пользователя).
    let h = resp.response.rect.size()[axis];
    if h < avail_before - 1.0 {
        good = h;
        ui.ctx().data_mut(|d| d.insert_persisted(good_key, good));
    }
    Some(DockOutcome {
        shown: resp.response.rect,
        persist_size: good,
    })
}

/// Итог плавающей части пары: показано ли окно и новые значения флагов.
pub(crate) struct FloatOutcome {
    pub shown: Option<egui::Rect>,
    /// Что писать в настройки как запомненный rect окна (39e): обычно
    /// [`Self::shown`], но при ужатии экраном — последний «здоровый» rect,
    /// чтобы свёрнутое/маленькое окно редактора не портили сохранённый
    /// размер для следующего запуска.
    pub persist_rect: Option<egui::Rect>,
    /// Значение флага «открыто» после кадра (крестик гасит).
    pub open: bool,
    /// Клик по пину — прикрепить.
    pub pin_dock_clicked: bool,
}

/// Плавающая часть пары: окно с крестиком + пин прикрепления. Вызывается
/// ТОЛЬКО из плавающей секции (после всех Areas). Флаги пишутся вызывающим:
/// копия `open` вместо `&mut session.x` — заём session занят body.
///
/// Восстановление размера после «ужатого экрана»: egui обрезает окно по
/// размеру экрана и ПЕРЕЗАПИСЫВАЕТ обрезанный размер в своё состояние
/// (Area + Resize — оба pub(crate), извне не поправить). Обходим сменой id
/// окна: свежее id = свежие состояния, окно переинициализируется из
/// default_size/default_pos (наш «здоровый» rect из ctx.data). Эпоха
/// растёт только когда зафиксировано ужатие, а экран снова вмещает
/// здоровый размер — зацикливания нет (пока экран мал, эпоха не растёт).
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
            persist_rect: None,
            open,
            pin_dock_clicked: false,
        };
    }
    let (saved_pos, saved_size) = match saved_rect {
        Some([x, y, w, h]) if w > 1.0 && h > 1.0 => (Some([x, y]), Some([w, h])),
        _ => (None, None),
    };
    let mut shown_open = open;
    let title = title.into();
    // Слой/id окна — тот же, что создаст Window::show: Area::new(Id::new(
    // title.text())), где text() — Option<Cow<str>> (Atoms). Без Some(..)
    // id отличается, и пин уходит в отдельный пустой слой под окном.
    // Пин рисуем в слое окна, чтобы чужое плавающее окно накрывало пин,
    // а не наоборот (регресс «пин поверх чужих окон»).
    let title_id = egui::Id::new(Some(title.text()));
    // Механизм «эпох» — см. документацию функции. persist_*-ключи нужны,
    // чтобы пережить перезапуск ctx не требуется: всё живёт в ctx.data
    // текущей сессии, при старте сессии берётся saved_rect из настроек.
    let epoch_key = title_id.with("float_epoch");
    let good_key = title_id.with("float_good_rect");
    let pending_key = title_id.with("float_restore_pending");
    let (epoch, good_rect, pending): (u32, Option<egui::Rect>, bool) = ui.ctx().data_mut(|d| {
        (
            d.get_persisted(epoch_key).unwrap_or(0),
            d.get_persisted(good_key),
            d.get_persisted(pending_key).unwrap_or(false),
        )
    });
    // «Здоровый» rect (последний размер, НЕ ужатый экраном) главнее
    // сохранённого в настройках: настройки могли быть отравлены до фикса.
    let (base_pos, base_size) = good_rect
        .map(|g| (Some([g.min.x, g.min.y]), Some([g.width(), g.height()])))
        .unwrap_or((saved_pos, saved_size));
    let area_id = if epoch == 0 {
        title_id
    } else {
        title_id.with(("float_epoch", epoch))
    };
    let window_layer = egui::LayerId::new(egui::Order::Middle, area_id);
    let mut window = egui::Window::new(title)
        .id(area_id)
        .open(&mut shown_open)
        .collapsible(cfg.collapsible);
    window = match base_size.or(cfg.win_size) {
        Some(size) => window.default_size(egui::vec2(size[0], size[1])),
        None => window.default_width(cfg.win_width),
    };
    if let Some(pos) = base_pos.or(cfg.win_pos) {
        window = window.default_pos(egui::pos2(pos[0], pos[1]));
    }
    let resp = window.show(ui, body);
    let shown = resp.as_ref().map(|r| r.response.rect);
    let rendered = resp.as_ref().is_some_and(|rr| rr.inner.is_some());
    // Детект ужатия экраном + обновление «здорового» rect. persist пишем
    // «здоровый» rect во всех кадрах эпизода (включая кадр смены эпохи) —
    // иначе ужатое значение ушло бы в настройки.
    let screen = ui.ctx().content_rect();
    let mut persist_rect = shown;
    match (shown, base_size) {
        (Some(r), Some(g)) if rendered => {
            let ceil_h = r.height() >= screen.height() - 0.5;
            let ceil_w = r.width() >= screen.width() - 0.5;
            let shrunk_h = r.height() < g[1] - 1.0;
            let shrunk_w = r.width() < g[0] - 1.0;
            // Экран уже вмещает здоровый размер в ужатых измерениях?
            let fits_h = screen.height() >= g[1] - 0.5;
            let fits_w = screen.width() >= g[0] - 0.5;
            // Бамп: либо свежее ужатие на уже вмещающем экране (потолок
            // нужен только тут — для детекта), либо эпизод кончился
            // (pending) и экран вмещает здоровый размер, а окно всё ещё
            // меньше. Зацикливания нет: свежее окно по здоровому размеру
            // на вмещающем экране не ужмётся.
            let bump_now = (shrunk_h && ceil_h && fits_h && !pending)
                || (shrunk_w && ceil_w && fits_w && !pending)
                || (pending && shrunk_h && fits_h)
                || (pending && shrunk_w && fits_w);
            let mut new_epoch = epoch;
            let mut new_pending = pending;
            let mut new_good = None;
            if bump_now {
                new_epoch += 1;
                new_pending = false;
                persist_rect = good_rect;
            } else if !pending && ((ceil_h && shrunk_h) || (ceil_w && shrunk_w)) {
                // Свежий эпизод ужатия, экран меньше здорового размера —
                // ждём большего экрана, «здоровый» rect не трогаем.
                new_pending = true;
                persist_rect = good_rect;
            } else if !pending {
                // Здоровый кадр: запоминаем размер/позицию.
                new_good = Some(r);
            } else if !shrunk_h && !shrunk_w {
                // pending, но окно вернулось к здоровому размеру само.
                new_pending = false;
            }
            // Во всех состояниях эпизода (новый/ждущий) в настройки
            // пишем здоровый rect, а не ужатый.
            if new_pending {
                persist_rect = good_rect;
            }
            if new_epoch != epoch || new_pending != pending || new_good.is_some() {
                ui.ctx().data_mut(|d| {
                    if new_epoch != epoch {
                        d.insert_persisted(epoch_key, new_epoch);
                    }
                    if new_pending != pending {
                        d.insert_persisted(pending_key, new_pending);
                    }
                    if let Some(g) = new_good {
                        d.insert_persisted(good_key, g);
                    }
                });
            }
        }
        (Some(r), None) => {
            // Нет ещё базового размера (первый показ) — запоминаем как есть.
            ui.ctx().data_mut(|d| d.insert_persisted(good_key, r));
        }
        _ => {}
    }
    let mut pin_dock_clicked = false;
    if let Some(rect) = shown {
        if let Some((pin_id, pin_tooltip)) = cfg.pin {
            if pin_overlay_ui(
                ui,
                pin_id,
                rect,
                window_layer,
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
        persist_rect,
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

const PROFILER_SPEC: DockSpec = DockSpec {
    panel_id: "profiler_dock",
    side: DockSide::Right,
    panel_default: 340.0,
    panel_min: 260.0,
    win_width: 430.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_profiler", "Прикрепить «Профайлер» (правый док)")),
};

/// «Профайлер» (история кадров, CPU/GPU-тайминги): правый док или плавающее
/// окно. Тело — `profiler_panel::panel_ui`.
pub(crate) fn profiler_docked_ui(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &PROFILER_SPEC,
        ui,
        session.profiler_open,
        session.profiler_docked,
        |ui| crate::profiler_panel::panel_ui(ui, session),
    )
}

pub(crate) fn profiler_float_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_PROFILER);
    let out = floating_window_ui(
        &PROFILER_SPEC,
        ui,
        session.profiler_open,
        session.profiler_docked,
        WIN_PROFILER,
        saved,
        |ui| crate::profiler_panel::panel_ui(ui, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_PROFILER, rect);
    }
    session.profiler_open = out.open;
    if out.pin_dock_clicked {
        session.profiler_docked = true;
    }
}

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
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_MAIN, rect);
    }
    session.main_open = out.open;
    if out.pin_dock_clicked {
        session.main_docked = true;
    }
}

// ─── Контекст-меню вьюпорта (этап 30d) ───────────────────────────────────

/// Короткая подпись режима нормалей для ComboBox (полный текст — в
/// hover-текст; длинная подпись раздувает скролл-колонку, см. egui-layout-
/// guard, ловушка 2а).
fn normals_mode_name(mode: graphon_render::passes::gbuffer::NormalsMode) -> &'static str {
    match mode {
        graphon_render::passes::gbuffer::NormalsMode::Rgba8Oct => "RGBA8 oct",
        graphon_render::passes::gbuffer::NormalsMode::Rg16Oct => "RG16 oct (точные)",
        graphon_render::passes::gbuffer::NormalsMode::Rgb10a2Xyz => "RGB10A2 XYZ",
    }
}

/// Тело окна «GraphonEngine» под вертикальным скроллом: без него низ
/// (рендер-ручки, пост/GI, статистика) недостижим ни в доке, ни в окне.
pub(crate) fn main_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| main_body_scroll_ui(ui, world, session));
}

fn ssrtgi_quality_ui(ui: &mut egui::Ui, mode: crate::world::GiMode, quality: &mut graphon_render::snapshot::SsrtgiSettings) {
    use graphon_render::snapshot::SsrtgiSettings;

    ui.strong(mode.name_ru());
    ui.horizontal(|ui| {
        ui.label("GI Resolution");
        let choices = [(8, "1/8"), (4, "1/4"), (2, "1/2"), (1, "Full")];
        let current = choices
            .iter()
            .find_map(|&(d, label)| (d == quality.resolution_divisor).then_some(label))
            .unwrap_or("1/4");
        egui::ComboBox::from_id_salt("ssrtgi_resolution")
            .selected_text(current)
            .show_ui(ui, |ui| {
                for (d, label) in choices {
                    ui.selectable_value(&mut quality.resolution_divisor, d, label);
                }
            });
    })
    .response
    .on_hover_text("Разрешение прохода GI относительно выходного кадра. Render Scale не меняется.");
    ui.horizontal_wrapped(|ui| {
        ui.label("Rays per Texel");
        for rays in [1, 2, 4, 8] {
            ui.selectable_value(&mut quality.rays_per_texel, rays, rays.to_string());
        }
    })
    .response
    .on_hover_text(
        "Новые независимые выборки на тексель за кадр. Стоимость растёт с числом лучей.",
    );
    ui.add(egui::Slider::new(&mut quality.march_steps, 4..=32).text("March Steps"));
    ui.add(egui::Slider::new(&mut quality.refinement_steps, 0..=8).text("Refinement Steps"));
    ui.add(
        egui::Slider::new(&mut quality.screen_distance, 0.5..=128.0)
            .text("Screen Distance")
            .suffix(" м")
            .logarithmic(true),
    );
    ui.add(
        egui::Slider::new(&mut quality.surface_thickness, 0.0..=4.0)
            .text("Surface Thickness")
            .suffix(" м"),
    )
    .on_hover_text("Допуск экранного пересечения по глубине. 0 прекращает экранные попадания; большие значения могут давать засветы на границах.");
    ui.checkbox(&mut quality.proxy_fallback, "Proxy Fallback")
        .on_hover_text(
            "На экранном промахе трассирует выбранный BVH. Без него сразу берётся небо.",
        );
    ui.add_enabled_ui(quality.proxy_fallback, |ui| {
        ui.checkbox(
            &mut quality.world_cascade,
            "World-space Cascade (experimental)",
        )
        .on_hover_text("Reuse exact local Proxy hits and flat-face radiance on screen misses. Uncertain queries use the full BVH.");
        ui.checkbox(&mut quality.ambient_cube, "Ambient Cube GI")
            .on_hover_text("Дальнее непрямое освещение из трёх мировых каскадов. На ближних поверхностях и при недостоверной пробе остаётся SSRTGI. Требуется режим Proxy BVH. Если включён Hybrid Trace, тот же backend обновляет пробы и проверяет видимость до поверхности.");
        if quality.ambient_cube {
            ui.add(egui::Slider::new(&mut quality.ambient_cube_near, 0.0..=64.0)
                .text("SSRTGI Near").suffix(" м"))
                .on_hover_text("До этой дистанции SSRTGI не изменяется. Далее за 2 м выполняется переход к Ambient Cube.");
        }
        let mut limited = quality.proxy_trace_distance.is_some();
        if ui.checkbox(&mut limited, "Limit Proxy Distance").changed() {
            quality.proxy_trace_distance =
                limited.then_some(SsrtgiSettings::DEFAULT_LIMITED_PROXY_DISTANCE);
        }
        if let Some(distance) = &mut quality.proxy_trace_distance {
            ui.add(
                egui::Slider::new(distance, 0.25..=1024.0)
                    .text("Proxy Distance")
                    .suffix(" м")
                    .logarithmic(true),
            );
        }
    });
    ui.add(egui::Slider::new(&mut quality.intensity, 0.0..=8.0).text("GI Intensity"));
    ui.add(
        egui::Slider::new(&mut quality.filter_radius, 0.0..=4.0)
            .text("Filter Radius")
            .suffix("×"),
    )
    .on_hover_text("Множитель радиуса 3×3-апсемпла. 0 — только центральный сэмпл.");
    ui.add(egui::Slider::new(&mut quality.depth_tolerance, 0.01..=1.0).text("Depth Tolerance"))
        .on_hover_text(
            "Относительный допуск различия глубины для фильтра. Меньше — жёстче границы.",
        );
    ui.add(
        egui::Slider::new(&mut quality.normal_sensitivity, 0.0..=16.0).text("Normal Sensitivity"),
    )
    .on_hover_text("Степень веса по совпадению нормалей. 0 — выключить этот вес.");
    if ui.button("Reset SSRTGI").clicked() {
        *quality = SsrtgiSettings::default();
    }
}

fn main_body_scroll_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let dirty_mark = if session.any_dirty() { " ●" } else { "" };
    ui.label(format!("Сцена: «{}»{dirty_mark}", world.scene_name));
    ui.label(format!(
        "{:.0} fps · t {:.1} с · правка сцены {}",
        session.fps_ema, world.time_s, world.scene_version
    ));
    ui.separator();

    // Файл сцены: путь правится текстом (файловый диалог —
    // после M1). Кнопки операций — лента ribbon, таб «Файл»
    // (редизайн панели, этап 5): там же недавние и «сохранить как».
    ui.horizontal(|ui| {
        ui.label("Файл");
        ui.add(egui::TextEdit::singleline(&mut session.scene_path).desired_width(150.0));
    });
    ui.separator();

    // Теневые ручки (дальность/каскады/сплиты/разрешение/bias) — секция
    // «Тени» узла «Мир»; тоглы — лента «Качество».
    ui.checkbox(&mut world.particles_enabled, "Симуляция частиц")
        .on_hover_text("Глобальный тогл рендера и симуляции частиц");
    ui.checkbox(&mut session.browser.open, "Ассеты (Ctrl+B)");
    ui.checkbox(&mut session.outliner.open, "Иерархия (Ctrl+H)");
    ui.checkbox(&mut session.details.open, "Параметры (Ctrl+I)");
    let mut sg_open = session.shader_editor_open;
    if ui.checkbox(&mut sg_open, "Шейдер-граф (Ctrl+G)").changed() {
        // Снятие галочки при несохранённых правках — в страж закрытия
        // (окно остаётся открытым до решения модалки).
        if sg_open {
            session.shader_editor_open = true;
        } else {
            session.request_shader_panel_close();
        }
    }
    ui.checkbox(&mut session.render_graph_open, "Конвейер (Ctrl+R)");
    ui.checkbox(&mut session.anim_open, WIN_ANIM);
    ui.checkbox(&mut session.behavior_editor_open, WIN_BEHAVIOR);
    ui.horizontal(|ui| {
        ui.checkbox(&mut session.curve_editor_open, WIN_CURVE);
        // «НЛА» в тот же ряд: окно настроек уложено в высоту экрана впритык
        // (страж fog_section_visible_headless_both_variants), лишняя строка
        // вытесняет «Экспозицию» за клип-рект. «Машина» — туда же в ряд
        // (строка не добавляется).
        ui.checkbox(&mut session.nla_window_open, WIN_NLA);
        ui.checkbox(&mut session.machine_window_open, WIN_MACHINE);
        ui.checkbox(&mut session.sequence_open, WIN_SEQUENCE);
    });
    egui::CollapsingHeader::new("Прозрачность")
        .id_salt("transparency_settings")
        .default_open(true)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label("Transparency Mode");
                egui::ComboBox::from_id_salt("transparency_mode_pick")
                    .selected_text(world.transparency_mode.label())
                    .show_ui(ui, |ui| {
                        for mode in graphon_render::snapshot::TransparencyMode::ALL {
                            ui.selectable_value(&mut world.transparency_mode, mode, mode.label());
                        }
                    });
            })
            .response
            .on_hover_ui(|ui| {
                ui.label("Auto: Weighted OIT для Alpha/Additive, Hybrid для преломления. \
                 Weighted OIT: предпочитать OIT; Replace/Refraction безопасно \
                 переключают кадр на Sorted. Hybrid: до восьми слоёв на пиксель (четыре при ограничениях памяти); при переполнении, нехватке памяти или несовместимости весь кадр использует Sorted. Sorted: всегда сортировать Back-to-Front.");
                if let Some(status) = session.profiler_panel.last_report.as_ref().and_then(|report|report.transparency_status.as_deref()) {
                    ui.separator();
                    ui.label(status);
                }
            });
        });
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
            // Масштаб рендера (своя строка: в узком доке слайдер после
            // длинного чекбокса молча не рендерится). Живое применение —
            // через snapshot (renderer_service пересоздаёт таргеты сам).
            let mut scale = world.render_scale;
            let scale_resp = ui.add(
                egui::Slider::new(&mut scale, 0.25..=2.0)
                    .text("Масштаб рендера (1 — натив)")
                    .fixed_decimals(2),
            );
            if scale_resp
                .on_hover_text(
                    "Внутреннее разрешение кадра: < 1 — апскейл FSR1 (EASU+RCAS, \
                     быстрее), > 1 — brute-force SSAA с даунсэмплом (чётче и \
                     дороже; вариант связки hashed+TAA против зерна листвы \
                     вблизи). Применяется на лету.",
                )
                .changed()
            {
                world.render_scale = scale;
            }
            // Кодирование нормалей GBuffer1: качество (дефолт RGBA8 oct —
            // ~0.9° у полюса; RG16/RGB10A2 — точные режимы, шероховатость
            // у них переезжает в GBuffer0.a). Живое применение — через
            // snapshot: renderer_service дергает ensure_gbuffer_normals_mode
            // (ребилд gbuffer1 и семейства пайплайнов). Настройка редактора:
            // в игре режим константен на сессию.
            let normals_resp = ui.horizontal(|ui| {
                ui.label("Нормали GBuffer:");
                let mut mode = world.normals_mode;
                egui::ComboBox::from_id_salt("gbuffer_normals")
                    .selected_text(normals_mode_name(mode))
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut mode,
                            graphon_render::passes::gbuffer::NormalsMode::Rgba8Oct,
                            "RGBA8 oct",
                        );
                        ui.selectable_value(
                            &mut mode,
                            graphon_render::passes::gbuffer::NormalsMode::Rg16Oct,
                            "RG16 oct (точные)",
                        );
                        ui.selectable_value(
                            &mut mode,
                            graphon_render::passes::gbuffer::NormalsMode::Rgb10a2Xyz,
                            "RGB10A2 XYZ",
                        );
                    });
                if mode != world.normals_mode {
                    world.normals_mode = mode;
                }
            });
            normals_resp.response.on_hover_text(
                "Формат нормалей в GBuffer1: RGBA8 oct — дефолт (8 бит/канал, \
                 дизер ±½LSB маскирует бэндинг); RG16 oct и RGB10A2 XYZ — \
                 точные режимы (~0.004°/~0.36° против ~0.9°), для гладких \
                 металлов и чистых отражений. Смена пересобирает таргеты и \
                 пайплайны на лету; в игре не переключается.",
            );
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
            ui.horizontal(|ui| {
                ui.label("Global Illumination");
                egui::ComboBox::from_id_salt("gi_mode_settings")
                    .selected_text(world.gi_mode.name_ru())
                    .show_ui(ui, |ui| {
                        for mode in [
                            crate::world::GiMode::Off,
                            crate::world::GiMode::Ssrtgi,
                            crate::world::GiMode::SsrtgiYcocg,
                            crate::world::GiMode::DirectionalSh,
                            crate::world::GiMode::ProbeVolume,
                            crate::world::GiMode::Webray,
                        ] {
                            ui.selectable_value(&mut world.gi_mode, mode, mode.name_ru());
                        }
                    });
            });
            ui.horizontal(|ui| {
                ui.label("Ray tracing backend");
                egui::ComboBox::from_id_salt("ray_backend_settings")
                    .selected_text(world.ray_backend.label())
                    .show_ui(ui, |ui| {
                        for backend in RayTracingBackend::ALL {
                            ray_backend_option(ui, &mut world.ray_backend, backend);
                        }
                    });
            });
            if world.ray_backend.uses_triangles() {
                ui.label("Software RT: GI / SSR / PT (экспериментально).");
            }
            if world.gi_mode == crate::world::GiMode::DirectionalSh {
                let quality = &mut world.directional_gi;
                ui.horizontal(|ui| {
                    ui.label("SH-разрешение");
                    egui::ComboBox::from_id_salt("gi_sh_resolution")
                        .selected_text(if quality.resolution_divisor == 1 {
                            "Full".to_owned()
                        } else {
                            format!("1/{}", quality.resolution_divisor)
                        })
                        .show_ui(ui, |ui| {
                            for (divisor, label) in
                                [(8, "1/8"), (4, "1/4"), (2, "1/2"), (1, "Full")]
                            {
                                ui.selectable_value(
                                    &mut quality.resolution_divisor,
                                    divisor,
                                    label,
                                );
                            }
                        });
                });
                ui.horizontal(|ui| {
                    ui.label("Лучей на тексель");
                    for rays in [1, 2, 4, 8] {
                        ui.selectable_value(&mut quality.rays_per_texel, rays, rays.to_string());
                    }
                });
                ui.checkbox(&mut quality.spatial, "Spatial Filtering");
                ui.checkbox(&mut quality.hybrid_apv, "APV Hybrid");
                ui.add(egui::Slider::new(&mut quality.intensity, 0.0..=8.0).text("GI Intensity"));
                ui.add(
                    egui::Slider::new(&mut quality.trace_distance, 0.5..=128.0)
                        .text("Trace Distance (м)"),
                );
                ui.label("Full и 8 лучей существенно увеличивают стоимость GI.");
                if ui.button("Сброс качества GI").clicked() {
                    *quality = Default::default();
                }
            } else if matches!(world.gi_mode, crate::world::GiMode::Ssrtgi | crate::world::GiMode::SsrtgiYcocg) {
                // Capture reads these preferences each frame. Touching the
                // scene here would also reset raw history on apply-only edits.
                ssrtgi_quality_ui(ui, world.gi_mode, &mut world.ssrtgi);
            }
            ui.checkbox(&mut world.gi_accum_enabled, "Temporal GI")
                .on_hover_text(
                    "Directional SH: репроекция по движению и накопление до 32 сэмплов. \
                     SSRTGI RGB / YCoCg: история с проверкой глубины, нормали и движения.",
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
            // Слайдер на своей строке: в узком доке после чекбокса ширины
            // не остаётся (страж-тест поймал пропажу).
            ui.checkbox(&mut world.dlaa_enabled, "DLAA (сглаживание краёв)");
            if ui
                .add(egui::Slider::new(&mut world.post.dlaa_strength, 0.0..=1.0).text("сила DLAA"))
                .changed()
            {
                world.touch();
            }
            ui.checkbox(&mut world.smaa_enabled, "SMAA (морфологический AA)")
                .on_hover_text(
                    "Субпиксельный морфологический AA (порт SMAA 1x, SMAA.h v2.8); \
                     поверх/вместо DLAA — включайте один из них или каскадьте",
                );
            if ui
                .add(
                    egui::Slider::new(&mut world.post.smaa_threshold, 0.0..=0.25)
                        .text("порог SMAA"),
                )
                .changed()
            {
                world.touch();
            }
            if ui
                .add(egui::Slider::new(&mut world.post.smaa_strength, 0.0..=2.0).text("сила SMAA"))
                .on_hover_text(
                    "Не-канонический множитель бленда: 1.0 — канонический SMAA, \
                     >1 — сильнее (гало у рёбер), 0 — выкл",
                )
                .changed()
            {
                world.touch();
            }
            ui.checkbox(&mut world.flares_enabled, "Lens flares")
                .on_hover_text("Anamorphic-блики и ghost'ы солнца");
            ui.checkbox(&mut world.auto_exposure_enabled, "Автоэкспозиция")
                .on_hover_text("Eye adaptation; выключено — ручная экспозиция сцены");
        });
    // Синхронизация и темп: vsync — свойство свопчейна рендер-потока
    // (дифф уходит Job::RenderSettings), max_fps — страховка для «Выкл».
    // Глубина цвета — тоже свойство свопчейна: 10-битный Rgb10a2Unorm
    // (гамма кодируется в шейдерах пост-стека) против классического
    // 8-битного sRGB. Без world.touch(): темп кадра контент сцены не мутирует.
    egui::CollapsingHeader::new("Синхронизация и вывод")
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
            ui.horizontal(|ui| {
                ui.label("Вывод");
                egui::ComboBox::from_id_salt("output_depth_pick")
                    .selected_text(world.output_depth.label())
                    .show_ui(ui, |ui| {
                        for d in [OutputDepth::Auto, OutputDepth::TenBit, OutputDepth::Srgb8] {
                            ui.selectable_value(&mut world.output_depth, d, d.label());
                        }
                    });
            })
            .response
            .on_hover_text(
                "Глубина цвета свопчейна. «10 бит» (Rgb10a2Unorm) убирает \
                 ступеньки в градиентах; sRGB-контракт кодируется в шейдерах \
                 пост-стека, поэтому применение пересобирает таргеты рендера. \
                 Не HDR10/PQ — цветовое пространство остаётся sRGB",
            );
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
    // Туман (этап 24d + ленты «река/слой»): настройки сцены, правки
    // напрямую + touch (сброс накопителей PT/GI). Лента — полоса плотности:
    // река экспоненциально прилипает к уровню воды, слой — гауссова полоса
    // по высоте; туманятся все, кто внутри.
    egui::CollapsingHeader::new("Туман")
        .id_salt("fog_settings")
        .default_open(false)
        .show(ui, |ui| {
            let mut fog = world.fog.density;
            if ui
                .add(egui::Slider::new(&mut fog, 0.0..=0.02).text("Плотность"))
                .changed()
            {
                world.fog.density = fog;
                world.touch();
            }
            let mut falloff = world.fog.height_falloff;
            if ui
                .add(egui::Slider::new(&mut falloff, 0.01..=1.0).text("Высотный спад"))
                .changed()
            {
                world.fog.height_falloff = falloff;
                world.touch();
            }
            // Дальность тома: froxel-сетка по Z — [near, min(cam_far, это)].
            // При игровых дальностях камеры (far 1000+) без лимита шаг среза
            // 15.6 м — свет «перепрыгивает» слои (TLoU2-стиль, ~300 м).
            let mut fog_max = world.fog.max_distance;
            if ui
                .add(
                    egui::Slider::new(&mut fog_max, 10.0..=5000.0)
                        .text("Дальность тумана")
                        .suffix(" м"),
                )
                .changed()
            {
                world.fog.max_distance = fog_max;
                world.touch();
            }
            // Туман на env-небе (HDRI/шейдер-граф): процедурное небо
            // туманится всегда, режим его не касается.
            ui.horizontal(|ui| {
                ui.label("Туман на небе");
                let mut sky_mode = world.fog.sky_mode;
                egui::ComboBox::from_id_salt("fog_sky_mode")
                    .selected_text(match sky_mode {
                        graphon_render::snapshot::FogSkyMode::Off => "Выкл",
                        graphon_render::snapshot::FogSkyMode::Blend => "Смешивание",
                        graphon_render::snapshot::FogSkyMode::Full => "Как процедурное",
                    })
                    .show_ui(ui, |ui| {
                        ui.selectable_value(
                            &mut sky_mode,
                            graphon_render::snapshot::FogSkyMode::Off,
                            "Выкл",
                        );
                        ui.selectable_value(
                            &mut sky_mode,
                            graphon_render::snapshot::FogSkyMode::Blend,
                            "Смешивание",
                        );
                        ui.selectable_value(
                            &mut sky_mode,
                            graphon_render::snapshot::FogSkyMode::Full,
                            "Как процедурное",
                        );
                    });
                if sky_mode != world.fog.sky_mode {
                    world.fog.sky_mode = sky_mode;
                    world.touch();
                }
            });
            if world.fog.sky_mode == graphon_render::snapshot::FogSkyMode::Blend {
                let mut blend = world.fog.sky_blend;
                if ui
                    .add(egui::Slider::new(&mut blend, 0.0..=1.0).text("Смешивание с небом"))
                    .changed()
                {
                    world.fog.sky_blend = blend;
                    world.touch();
                }
            }
            ui.label("Шум");
            ui.horizontal(|ui| {
                let current = world
                    .fog_noise
                    .as_ref()
                    .map(|n| n.rel.clone())
                    .unwrap_or_default();
                let mut picked = current.clone();
                crate::texture_picker::path_field(
                    ui,
                    egui::Id::new("fog_noise_pick"),
                    &mut picked,
                    crate::texture_picker::Options::required("выкл"),
                    || {
                        world
                            .asset_db
                            .by_rel
                            .keys()
                            .filter(|rel| {
                                std::path::Path::new(rel)
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                            })
                            .cloned()
                            .collect()
                    },
                );
                if picked != current {
                    if picked.is_empty() {
                        world.fog_noise = None;
                    } else {
                        match crate::fog_noise::load_fog_noise(
                            &std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&picked),
                        ) {
                            Ok(n) => world.fog_noise = Some(n),
                            Err(e) => log::warn!("Шум тумана «{picked}»: {e}"),
                        }
                    }
                    world.touch();
                }
            })
            .response
            .on_hover_text("Seamless-тайлинговый PNG (luma); мажет плотность тумана");
            let mut n_scale = world.fog.noise_scale;
            if ui
                .add(egui::Slider::new(&mut n_scale, 0.05..=10.0).text("Масштаб шума"))
                .changed()
            {
                world.fog.noise_scale = n_scale;
                world.touch();
            }
            let mut n_strength = world.fog.noise_strength;
            if ui
                .add(egui::Slider::new(&mut n_strength, 0.0..=1.0).text("Сила шума"))
                .changed()
            {
                world.fog.noise_strength = n_strength;
                world.touch();
            }
            // Карта высот: лента «рельеф» (подушка над рельефом) и маска
            // реки по суше. uv = (world.xz − offset)/size, H = tex.r·height.
            ui.label("Карта высот (рельеф)");
            ui.horizontal(|ui| {
                let current = world
                    .fog_heightmap
                    .as_ref()
                    .map(|n| n.rel.clone())
                    .unwrap_or_default();
                let mut picked = current.clone();
                crate::texture_picker::path_field(
                    ui,
                    egui::Id::new("fog_hm_pick"),
                    &mut picked,
                    crate::texture_picker::Options::required("выкл"),
                    || {
                        world
                            .asset_db
                            .by_rel
                            .keys()
                            .filter(|rel| {
                                std::path::Path::new(rel)
                                    .extension()
                                    .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
                            })
                            .cloned()
                            .collect()
                    },
                );
                if picked != current {
                    if picked.is_empty() {
                        world.fog_heightmap = None;
                    } else {
                        match crate::fog_noise::load_fog_noise(
                            &std::path::Path::new(crate::asset_ids::ASSETS_ROOT).join(&picked),
                        ) {
                            Ok(n) => world.fog_heightmap = Some(n),
                            Err(e) => log::warn!("Карта высот тумана «{picked}»: {e}"),
                        }
                    }
                    world.touch();
                }
            })
            .response
            .on_hover_text(
                "Светлая = высоко, тёмная = низко; рельеф не обязан совпадать с геометрией",
            );
            ui.horizontal(|ui| {
                ui.label("Угол");
                let mut ox = world.fog.heightmap_offset[0];
                let mut oz = world.fog.heightmap_offset[1];
                let cx = ui
                    .add(egui::DragValue::new(&mut ox).speed(0.5).prefix("x "))
                    .changed();
                let cz = ui
                    .add(egui::DragValue::new(&mut oz).speed(0.5).prefix("z "))
                    .changed();
                if cx || cz {
                    world.fog.heightmap_offset = [ox, oz];
                    world.touch();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Размер");
                let mut sx = world.fog.heightmap_size[0];
                let mut sz = world.fog.heightmap_size[1];
                let cx = ui
                    .add(
                        egui::DragValue::new(&mut sx)
                            .speed(0.5)
                            .prefix("x ")
                            .range(1.0..=100000.0),
                    )
                    .changed();
                let cz = ui
                    .add(
                        egui::DragValue::new(&mut sz)
                            .speed(0.5)
                            .prefix("z ")
                            .range(1.0..=100000.0),
                    )
                    .changed();
                if cx || cz {
                    world.fog.heightmap_size = [sx, sz];
                    world.touch();
                }
            });
            let mut hm_h = world.fog.heightmap_height;
            if ui
                .add(
                    egui::DragValue::new(&mut hm_h)
                        .speed(0.2)
                        .prefix("Высота рельефа ")
                        .range(0.1..=10000.0),
                )
                .changed()
            {
                world.fog.heightmap_height = hm_h;
                world.touch();
            }
            ui.horizontal(|ui| {
                ui.label("Ветер");
                let mut wx = world.fog.wind[0];
                let mut wz = world.fog.wind[1];
                let changed_x = ui
                    .add(egui::DragValue::new(&mut wx).speed(0.05).prefix("x "))
                    .changed();
                let changed_z = ui
                    .add(egui::DragValue::new(&mut wz).speed(0.05).prefix("z "))
                    .changed();
                if changed_x || changed_z {
                    world.fog.wind = [wx, wz];
                    world.touch();
                }
            });
            ui.label("Ленты");
            let max_bands = graphon_render::snapshot::MAX_FOG_BANDS;
            let mut remove = None;
            // Копия по индексу: иначе iter_mut держит borrow на world и
            // world.touch() внутри строки не скомпилируется.
            for i in 0..world.fog.bands.len() {
                let mut band = world.fog.bands[i];
                let mut touched = false;
                ui.horizontal(|ui| {
                    let mut kind = band.kind;
                    egui::ComboBox::from_id_salt(format!("fog_band_kind_{i}"))
                        .selected_text(match kind {
                            graphon_render::snapshot::FogBandKind::River => "Река",
                            graphon_render::snapshot::FogBandKind::Layer => "Слой",
                            graphon_render::snapshot::FogBandKind::Terrain => "Рельеф",
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut kind,
                                graphon_render::snapshot::FogBandKind::River,
                                "Река",
                            );
                            ui.selectable_value(
                                &mut kind,
                                graphon_render::snapshot::FogBandKind::Layer,
                                "Слой",
                            );
                            ui.selectable_value(
                                &mut kind,
                                graphon_render::snapshot::FogBandKind::Terrain,
                                "Рельеф",
                            )
                            .on_hover_text("Подушка над картой высот; нужна «Карта высот»");
                        });
                    if kind != band.kind {
                        band.kind = kind;
                        touched = true;
                    }
                    let mut density = band.density;
                    if ui
                        .add(
                            egui::Slider::new(&mut density, 0.0..=0.2)
                                .text("ρ")
                                .fixed_decimals(3),
                        )
                        .changed()
                    {
                        band.density = density;
                        touched = true;
                    }
                    let (level_label, soft_label) = match band.kind {
                        graphon_render::snapshot::FogBandKind::River => ("вода", "k"),
                        graphon_render::snapshot::FogBandKind::Layer => ("центр", "w"),
                        graphon_render::snapshot::FogBandKind::Terrain => ("—", "толщина"),
                    };
                    if level_label != "—" {
                        let mut level = band.level;
                        if ui
                            .add(
                                egui::DragValue::new(&mut level)
                                    .speed(0.05)
                                    .prefix(format!("{level_label} ")),
                            )
                            .changed()
                        {
                            band.level = level;
                            touched = true;
                        }
                    }
                    let mut soft = band.softness;
                    if ui
                        .add(
                            egui::DragValue::new(&mut soft)
                                .speed(0.02)
                                .prefix(format!("{soft_label} "))
                                .range(0.01..=100.0),
                        )
                        .changed()
                    {
                        band.softness = soft;
                        touched = true;
                    }
                    if ui.button("✖").on_hover_text("Удалить ленту").clicked() {
                        remove = Some(i);
                    }
                });
                world.fog.bands[i] = band;
                if touched {
                    world.touch();
                }
            }
            if let Some(i) = remove {
                world.fog.bands.remove(i);
                world.touch();
            }
            if world.fog.bands.len() < max_bands {
                ui.menu_button("+ Лента", |ui| {
                    if ui.button("Река (по уровню воды)").clicked() {
                        world
                            .fog
                            .bands
                            .push(graphon_render::snapshot::FogBandSnapshot {
                                kind: graphon_render::snapshot::FogBandKind::River,
                                density: 0.05,
                                level: 0.0,
                                softness: 1.0,
                            });
                        world.touch();
                        ui.close();
                    }
                    if ui.button("Слой (полоса по высоте)").clicked() {
                        world
                            .fog
                            .bands
                            .push(graphon_render::snapshot::FogBandSnapshot {
                                kind: graphon_render::snapshot::FogBandKind::Layer,
                                density: 0.1,
                                level: 2.0,
                                softness: 1.0,
                            });
                        world.touch();
                        ui.close();
                    }
                    if ui.button("Рельеф (по карте высот)").clicked() {
                        world
                            .fog
                            .bands
                            .push(graphon_render::snapshot::FogBandSnapshot {
                                kind: graphon_render::snapshot::FogBandKind::Terrain,
                                density: 0.15,
                                level: 0.0,
                                softness: 2.0,
                            });
                        world.touch();
                        ui.close();
                    }
                });
            }
        });
    let mut expo = world.exposure;
    if ui
        .add(egui::Slider::new(&mut expo, 0.2..=3.0).text("Экспозиция"))
        .changed()
    {
        world.exposure = expo;
        world.touch();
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
            if ui.button("✕").on_hover_text("Убрать из цепочки").clicked() {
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
            .map(|g| g.params.iter().filter(|p| p.exposed).cloned().collect())
            .unwrap_or_default();
        if !decl.is_empty() {
            use graphon_render::shader_graph::SgParamValue;
            let mut current = world.post_sg_params.get(&uid).cloned().unwrap_or_default();
            let mut after: Option<BTreeMap<String, SgParamValue>> = None;
            egui::CollapsingHeader::new(format!("   параметры ({})", decl.len()))
                .id_salt(("post_params", uid))
                .default_open(false)
                .show(ui, |ui| {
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
                                Some(world),
                                p.range,
                                false,
                                p.options.as_deref(),
                                false,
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
    if let Some(rect) = out.persist_rect {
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

/// «Анимация» (этап 13d; редактор — этап 53): правый док или плавающее
/// окно. Плейбек скин-объектов + редактирование: таймлайн, ключи/кривые,
/// клипы (создание/сохранение в .gean), события — тело в anim_editor.rs.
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
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_ANIM, rect);
    }
    session.anim_open = out.open;
    if out.pin_dock_clicked {
        session.anim_docked = true;
    }
}

pub(crate) fn anim_body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    // Этап 53: тело панели переехало в anim_editor (редактор ключей,
    // кривых и клипов); здесь — точка входа для дока и плавающего окна.
    crate::anim_editor::panel_ui(ui, world, session);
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

/// Модалка стража несохранённых правок (мультисценность): сцена изменена,
/// отложенное действие — открыть другую сцену, создать новую или закрыть
/// окно — ждёт решения: «Сохранить» (пустой путь ведёт в диалог
/// «Сохранить как»), «Не сохранять», «Отмена». Пока `pending_guard` Some,
/// окно висит по центру поверх всего (паттерн — как у load_report_ui).
pub(crate) fn guard_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(guard) = &session.pending_guard else {
        return;
    };
    let action_label = match &guard.action {
        GuardAction::Open(path) => {
            let name = std::path::Path::new(path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            format!("Перейти к сцене «{name}»?")
        }
        GuardAction::New => "Создать новую сцену?".to_string(),
        GuardAction::Quit => "Выйти из редактора?".to_string(),
        GuardAction::OpenPlay(path) => {
            let name = std::path::Path::new(path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| path.clone());
            format!("Открыть сцену «{name}» и войти в игру?")
        }
        GuardAction::CloseScene(handle) => {
            let name = session
                .scene_index(*handle)
                .map(|i| session.scenes[i].name.clone())
                .unwrap_or_else(|| "сцена".into());
            format!("Закрыть сцену «{name}»?")
        }
    };
    egui::Window::new(egui::RichText::new("Несохранённые изменения").strong())
        .id(egui::Id::new("scene_guard"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(format!("Сцена «{}» изменена.", world.scene_name));
            ui.label(format!(
                "{action_label} Несохранённые правки будут потеряны."
            ));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let save_all = session.dirty_count() > 1;
                let save_label = if save_all {
                    "💾 Сохранить все"
                } else {
                    "💾 Сохранить"
                };
                if ui
                    .button(save_label)
                    .on_hover_text(if save_all {
                        "Сохранить все грязные сцены набора, затем выполнить действие"
                    } else {
                        "Сохранить сцену, затем выполнить действие"
                    })
                    .clicked()
                {
                    session.resolve_guard(world, true);
                }
                if ui
                    .button("Не сохранять")
                    .on_hover_text("Выполнить действие без сохранения правок")
                    .clicked()
                {
                    session.resolve_guard(world, false);
                }
                if ui.button("Отмена").clicked() {
                    session.cancel_guard();
                }
            });
        });
}

/// Модалка стража закрытия панели шейдер-графа: граф изменён и не записан,
/// окно закрывают (крестик/тоггл рельсы/Ctrl+G) — ждёт решения «Сохранить /
/// Не сохранять / Отмена» (паттерн scene guard_ui). «Не сохранять»
/// отбрасывает правки (дисковая версия главнее); неудачное сохранение
/// (SG24a-гейт битого графа) оставляет модалку открытой — решение можно
/// поменять. Пока `shader_close_pending`, окно висит по центру.
pub(crate) fn shader_guard_ui(
    ctx: &egui::Context,
    world: &mut World,
    session: &mut EditorSession,
    previews: &crate::content_browser::PreviewStore,
) {
    if !session.shader_close_pending {
        return;
    }
    let name = session.shader_panel.name.clone();
    egui::Window::new(egui::RichText::new("Несохранённые изменения").strong())
        .id(egui::Id::new("shader_guard"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(460.0);
            ui.label(format!("Шейдер-граф «{name}» изменён."));
            ui.label("Закрыть редактор графа? Несохранённые правки будут потеряны.");
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui
                    .button("💾 Сохранить")
                    .on_hover_text("Записать граф, затем закрыть окно")
                    .clicked()
                {
                    crate::shader_graph_panel::save_open_graph(session, previews, world);
                    if !session.shader_panel.dirty {
                        session.shader_editor_open = false;
                        session.shader_close_pending = false;
                    }
                }
                if ui
                    .button("Не сохранять")
                    .on_hover_text("Закрыть без сохранения — правки отбрасываются")
                    .clicked()
                {
                    session.shader_panel.discard_changes();
                    session.shader_editor_open = false;
                    session.shader_close_pending = false;
                }
                if ui.button("Отмена").clicked() {
                    session.shader_close_pending = false;
                }
            });
        });
}

/// Страж несохранённых `.gui`: активная и stash-вкладки сохраняются единой
/// операцией; ошибка записи оставляет модалку и отменяет закрытие.
pub(crate) fn ui_guard_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(action) = session.ui_close_pending.clone() else {
        return;
    };
    let text = match &action {
        crate::editor::UiCloseAction::Tab(rel) => {
            format!(
                "Закрыть интерфейс «{}» без сохранения?",
                if rel.is_empty() { "новый" } else { rel }
            )
        }
        crate::editor::UiCloseAction::Editor => {
            "Закрыть дизайнер со всеми несохранёнными интерфейсами?".to_string()
        }
        crate::editor::UiCloseAction::Quit => {
            "Выйти из редактора? Есть несохранённые интерфейсы.".to_string()
        }
    };
    egui::Window::new(egui::RichText::new("Несохранённые интерфейсы").strong())
        .id(egui::Id::new("ui_document_guard"))
        .collapsible(false)
        .resizable(false)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.set_max_width(480.0);
            ui.label(text);
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("💾 Сохранить").clicked() {
                    let saved = match &action {
                        crate::editor::UiCloseAction::Tab(rel) => session
                            .save_ui_tab(world, rel)
                            .map_err(|e| session.add_toast(crate::toast::Kind::Error, e))
                            .is_ok(),
                        crate::editor::UiCloseAction::Editor
                        | crate::editor::UiCloseAction::Quit => {
                            if session.save_all_dirty_ui(world) {
                                true
                            } else {
                                session.add_toast(
                                    crate::toast::Kind::Error,
                                    "Не все интерфейсы удалось сохранить",
                                );
                                false
                            }
                        }
                    };
                    if saved {
                        match &action {
                            crate::editor::UiCloseAction::Tab(rel) => {
                                session.close_ui_tab_now(rel);
                            }
                            crate::editor::UiCloseAction::Editor => {
                                session.ui_editor_open = false;
                            }
                            crate::editor::UiCloseAction::Quit => {
                                session.quit_confirmed = true;
                            }
                        }
                        session.ui_close_pending = None;
                    }
                }
                if ui.button("Не сохранять").clicked() {
                    match &action {
                        crate::editor::UiCloseAction::Tab(rel) => {
                            session.close_ui_tab_now(rel);
                        }
                        crate::editor::UiCloseAction::Editor => session.discard_all_ui(),
                        crate::editor::UiCloseAction::Quit => session.quit_confirmed = true,
                    }
                    session.ui_close_pending = None;
                }
                if ui.button("Отмена").clicked() {
                    session.ui_close_pending = None;
                }
            });
        });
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

/// Пиктограмма «Профайлер»: три столбика графика разной высоты.
fn paint_profiler_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let s = rect.size();
    let bar_w = s.x * 0.16;
    let gap = s.x * 0.10;
    let x0 = rect.min.x + s.x * 0.14;
    let base = rect.max.y - s.y * 0.16;
    for (i, h) in [0.30f32, 0.52, 0.74].iter().enumerate() {
        let x = x0 + i as f32 * (bar_w + gap);
        painter.rect_filled(
            egui::Rect::from_min_size(egui::pos2(x, base - s.y * h), egui::vec2(bar_w, s.y * h)),
            1.0,
            c,
        );
    }
}

/// Пиктограмма «Микшер»: три вертикальных фейдера с ручками.
fn paint_mixer_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let s = rect.size();
    let line_h = s.y * 0.62;
    let y0 = rect.min.y + s.y * 0.14;
    for i in 0..3 {
        let x = rect.min.x + s.x * (0.26 + 0.24 * i as f32);
        let top = y0 + line_h * 0.18 * i as f32;
        painter.line_segment(
            [egui::pos2(x, top), egui::pos2(x, top + line_h)],
            egui::Stroke::new(1.2, c),
        );
        painter.circle_filled(egui::pos2(x, top + line_h * 0.55), s.x * 0.07, c);
    }
}

/// Пиктограмма «Кривая»: ломаная с точками-ключами (та же грамматика, что
/// у иконок тайлов .gecv в браузере).
fn paint_curve_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let pts = [
        rect.min + egui::vec2(rect.width() * 0.12, rect.height() * 0.75),
        rect.min + egui::vec2(rect.width() * 0.38, rect.height() * 0.2),
        rect.min + egui::vec2(rect.width() * 0.62, rect.height() * 0.6),
        rect.min + egui::vec2(rect.width() * 0.88, rect.height() * 0.3),
    ];
    for w in pts.windows(2) {
        painter.line_segment([w[0], w[1]], egui::Stroke::new(1.4, c));
    }
    for pt in pts {
        painter.circle_filled(pt, rect.width().min(rect.height()) * 0.09, c);
    }
}

/// Пиктограмма «Ввод»: клавиатура — контур + три «клавиши» в ряд.
/// Пиктограмма «Навмеш» в рельсе: соты из треугольников (та же
/// грамматика, что у иконки тайла .genav в браузере).
fn paint_navmesh_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let k = rect.width().min(rect.height()) / 16.0;
    let cc = rect.center();
    for (dx, dy, up) in [
        (-3.0, 2.2, true),
        (3.0, 2.2, false),
        (-3.0, -2.8, false),
        (3.0, -2.8, true),
    ] {
        let base = cc + egui::vec2(dx * k, dy * k);
        let (a, b, d) = if up {
            (
                base + egui::vec2(0.0, -2.4 * k),
                base + egui::vec2(-2.2 * k, 1.8 * k),
                base + egui::vec2(2.2 * k, 1.8 * k),
            )
        } else {
            (
                base + egui::vec2(0.0, 2.4 * k),
                base + egui::vec2(-2.2 * k, -1.8 * k),
                base + egui::vec2(2.2 * k, -1.8 * k),
            )
        };
        let stroke = egui::Stroke::new(1.2, c);
        painter.line_segment([a, b], stroke);
        painter.line_segment([b, d], stroke);
        painter.line_segment([d, a], stroke);
    }
}

fn paint_input_icon(painter: &egui::Painter, rect: egui::Rect, _open: bool) {
    let c = crate::theme::ACCENT;
    let body = egui::Rect::from_min_size(
        rect.min + egui::vec2(rect.width() * 0.08, rect.height() * 0.2),
        egui::vec2(rect.width() * 0.84, rect.height() * 0.6),
    );
    painter.rect(
        body,
        2.0,
        egui::Color32::TRANSPARENT,
        egui::Stroke::new(1.2, c),
        egui::StrokeKind::Middle,
    );
    let key_w = body.width() * 0.2;
    for i in 0..3 {
        let k = egui::Rect::from_min_size(
            egui::pos2(
                body.min.x + body.width() * (0.14 + i as f32 * 0.3),
                body.min.y + body.height() * 0.35,
            ),
            egui::vec2(key_w, body.height() * 0.3),
        );
        painter.rect(k, 1.0, c, egui::Stroke::NONE, egui::StrokeKind::Middle);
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

/// Тогглы окон редактора (главное/история/конвейер/графы/анимация/ассеты) —
/// вкладками ПРАВОЙ РЕЛЬСЫ (rails.rs, SP-стиль). Раньше — Area в правом
/// верхнем углу: наезжала на рельсу. Рисуется в теле рельсы ПОД
/// вкладкой «Иерархии».
pub(crate) fn window_toggles_rail_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let toggle = |ui: &mut egui::Ui,
                  open: bool,
                  tooltip: &str,
                  paint: &dyn Fn(&egui::Painter, egui::Rect, bool)|
     -> bool {
        crate::rails::rail_tab_ui(ui, tooltip, open, |p, r, active| paint(p, r, active))
    };
    if toggle(ui, session.main_open, WIN_MAIN, &paint_window_icon) {
        session.main_open = !session.main_open;
    }
    if toggle(ui, session.history_open, WIN_HISTORY, &paint_history_icon) {
        session.history_open = !session.history_open;
    }
    if toggle(
        ui,
        session.render_graph_open,
        "Конвейер (Ctrl+R)",
        &paint_render_graph_icon,
    ) {
        session.render_graph_open = !session.render_graph_open;
    }
    if toggle(ui, session.profiler_open, "Профайлер", &paint_profiler_icon) {
        session.profiler_open = !session.profiler_open;
    }
    if toggle(
        ui,
        session.audio_mixer_open,
        "Микшер (Ctrl+M)",
        &paint_mixer_icon,
    ) {
        session.audio_mixer_open = !session.audio_mixer_open;
    }
    if toggle(ui, session.curve_editor_open, "Кривая", &paint_curve_icon) {
        session.curve_editor_open = !session.curve_editor_open;
    }
    if toggle(ui, session.input_window_open, "Ввод", &paint_input_icon) {
        session.input_window_open = !session.input_window_open;
    }
    if toggle(
        ui,
        session.navmesh_window_open,
        "Навмеш",
        &paint_navmesh_icon,
    ) {
        session.navmesh_window_open = !session.navmesh_window_open;
    }
    if toggle(
        ui,
        session.shader_editor_open,
        "Шейдер-граф (Ctrl+G)",
        &paint_shader_graph_icon,
    ) {
        session.toggle_shader_panel();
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
    if toggle(
        ui,
        session.ui_editor_open,
        crate::editor::WIN_UI,
        &crate::editor::widgets::paint_ui_icon,
    ) {
        if session.ui_editor_open && session.any_ui_dirty() {
            session.ui_close_pending = Some(crate::editor::UiCloseAction::Editor);
        } else {
            session.ui_editor_open = !session.ui_editor_open;
            if session.ui_editor_open && session.ui_editing.is_none() {
                // Без ассета — новый документ UI.
                session.ui_editing = Some(String::new());
            }
        }
    }
    if toggle(ui, session.anim_open, WIN_ANIM, &paint_anim_icon) {
        session.anim_open = !session.anim_open;
    }
    if toggle(ui, session.sequence_open, WIN_SEQUENCE, &paint_history_icon) {
        session.sequence_open = !session.sequence_open;
    }
    if toggle(
        ui,
        session.browser.open,
        "Ассеты (Ctrl+B)",
        &paint_browser_icon,
    ) {
        session.browser.open = !session.browser.open;
    }
    if toggle(
        ui,
        session.console_open,
        "Консоль (Ctrl+`)",
        &paint_console_icon,
    ) {
        session.console_open = !session.console_open;
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ray_backend_options_show_proxy_enabled_and_software_triangles_disabled() {
        use super::{ray_backend_option, RayTracingBackend};

        for width in [300.0, 700.0] {
            let ctx = egui::Context::default();
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 180.0),
                )),
                ..Default::default()
            };
            let mut selected = RayTracingBackend::Proxy;
            let mut output = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    let proxy = ray_backend_option(ui, &mut selected, RayTracingBackend::Proxy);
                    let triangles =
                        ray_backend_option(ui, &mut selected, RayTracingBackend::SoftwareTriangles);
                    assert!(ui.clip_rect().contains_rect(proxy.rect) && proxy.enabled());
                    assert!(ui.clip_rect().contains_rect(triangles.rect) && !triangles.enabled());
                });
            });
            output.textures_delta.clear();
            assert_eq!(selected, RayTracingBackend::Proxy);
        }
    }
    use crate::editor::EditorSession;
    use crate::world::World;

    /// Высота закреплённой панели переживает «ужатый экран»: egui обрезает
    /// PanelState по доступному пространству каждый кадр и запоминает
    /// обрезанное — раньше после сворачивания/восстановления окна
    /// редактора (меньшего прежнего) высота браузера сбрасывалась. Сейчас
    /// «здоровая» высота (не упершаяся в потолок) восстанавливается, как
    /// только экран снова её вмещает. Заодно ловит смену соли "__resize"
    /// resize_widget_id в egui (приватная fn, соль взята из исходников).
    #[test]
    fn docked_panel_height_survives_small_screen() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let mut session = crate::editor::test_session();
        session.browser.open = true;
        session.browser.docked = true;
        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let big = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let small = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 200.0));
        let mut t = 10.0f64;
        let mut run = |world: &mut World, session: &mut EditorSession, screen: egui::Rect| -> f32 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen);
            t += 0.05;
            raw.time = Some(t);
            let rect = std::cell::Cell::new(0.0f32);
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(r) =
                        crate::content_browser::browser_docked_ui(ui, world, session, &previews)
                    {
                        rect.set(r.height());
                    }
                });
            });
            full.textures_delta.clear();
            rect.get()
        };
        // Прогрев: здоровая высота = дефолт 260.
        for _ in 0..3 {
            let _ = run(&mut world, &mut session, big);
        }
        // Пользователь когда-то растянул панель до 400 (имитируем записью
        // «здоровой» высоты — сидит в ctx.data).
        ctx.data_mut(|d| {
            d.insert_persisted(
                egui::Id::new("content_browser").with("dock_good_size"),
                400.0f32,
            )
        });
        // «Свёрнутое» окно: экран 200px — панель ужата по потолку, хорошую
        // высоту (400) трогать нельзя.
        for _ in 0..3 {
            let h = run(&mut world, &mut session, small);
            assert!(
                h < 300.0,
                "панель должна была ужаться на маленьком экране: {h}"
            );
        }
        // Восстановление на большой экран — высота возвращается к 400.
        let mut restored = 0.0;
        for _ in 0..4 {
            restored = run(&mut world, &mut session, big);
        }
        assert!(
            (restored - 400.0).abs() < 2.0,
            "высота док-панели не восстановлена: {restored}"
        );
    }

    /// Высота нижнего дока браузера проходит через UiPrefs и на новом
    /// egui Context восстанавливается до пользовательского значения.
    #[test]
    fn docked_browser_height_survives_session_restart() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();

        let mut source = crate::editor::test_session();
        source.browser.open = true;
        source.browser.docked = true;
        source.browser.dock_height = Some(397.0);
        let ui_prefs = source.ui_snapshot();

        let mut session = crate::editor::test_session();
        session.apply_ui_settings(
            &ui_prefs,
            &crate::editor_settings::ViewportPrefs::default(),
            false,
            false,
        );
        assert_eq!(session.browser.dock_height, Some(397.0));

        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let mut t = 20.0f64;
        let mut height = 0.0;
        for _ in 0..3 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen);
            t += 0.05;
            raw.time = Some(t);
            let rect = std::cell::Cell::new(0.0f32);
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    if let Some(r) = crate::content_browser::browser_docked_ui(
                        ui,
                        &mut world,
                        &mut session,
                        &previews,
                    ) {
                        rect.set(r.height());
                    }
                });
            });
            full.textures_delta.clear();
            height = rect.get();
        }
        assert!(
            (height - 397.0).abs() < 2.0,
            "после перезапуска высота браузера не восстановлена: {height}"
        );
        assert!(
            session
                .browser
                .dock_height
                .is_some_and(|h| (h - 397.0).abs() < 2.0),
            "в сессии потеряна восстановленная высота: {:?}",
            session.browser.dock_height
        );
    }

    /// Размер плавающего окна переживает «ужатый экран»: egui обрезает
    /// окно по экрану и перезаписывает обрезанный размер в своё состояние
    /// (Area + Resize недоступны извне) — окно шейдер-графа оставалось
    /// низким навсегда («делает минимальное окно»). Сейчас фиксируется
    /// ужатие и при возврате экрана окно переинициализируется (смена id/
    /// «эпоха») из здорового сохранённого размера; в настройки же весь
    /// эпизод пишется здоровый rect (persist_rect), а не ужатый.
    #[test]
    fn float_window_size_survives_small_screen() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let mut session = crate::editor::test_session();
        session.shader_editing = Some(String::new());
        session.shader_editor_open = true;
        session.shader_editor_docked = false;
        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let big = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1600.0, 900.0));
        let small = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(700.0, 480.0));
        let mut t = 10.0f64;
        let mut run = |world: &mut World, session: &mut EditorSession, screen: egui::Rect| -> f32 {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(screen);
            t += 0.05;
            raw.time = Some(t);
            let h = std::cell::Cell::new(0.0f32);
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    crate::shader_graph_panel::show(ui, world, session, &previews);
                    if let Some(r) = session.float_rects.values().next() {
                        h.set(r[3]);
                    }
                });
            });
            full.textures_delta.clear();
            h.get()
        };
        // Прогрев (второй кадр — первый полноценный, sizing-пасс первый).
        let mut healthy = 0.0;
        for _ in 0..3 {
            healthy = run(&mut world, &mut session, big);
        }
        assert!(healthy > 500.0, "ожидали полноразмерное окно: {healthy}");
        // Реальный (не сохранённый) размер окна — из состояния Area egui.
        let area_h = |ctx: &egui::Context| {
            ctx.memory(|m| {
                m.area_rect(egui::Id::new(Some("Шейдер-граф — Новый граф")))
                    .map(|r| r.height())
            })
        };
        // «Свёрнутое» окно редактора: высота ужата по экрану 480.
        for _ in 0..3 {
            let _ = run(&mut world, &mut session, small);
            let h = area_h(&ctx).unwrap_or(0.0);
            assert!(
                h <= 481.0 && h > 0.0,
                "ожидали ужатое окно на маленьком экране: {h}"
            );
        }
        // В настройки за время эпизода писался ЗДОРОВЫЙ размер.
        let persisted = session.float_rects.values().next().copied().unwrap();
        assert!(
            (persisted[3] - healthy).abs() < 2.0,
            "в настройки попал ужатый размер: {persisted:?}"
        );
        // Восстановление экрана — окно возвращается к здоровому размеру.
        let mut restored = 0.0;
        for _ in 0..5 {
            restored = run(&mut world, &mut session, big);
        }
        assert!(
            (restored - healthy).abs() < 2.0,
            "размер окна не восстановлен: {restored} (было {healthy})"
        );
    }

    /// Стрелка сворачивания заголовка у граф-окон отключена: пин
    /// прикрепления рисовался поверх неё и съедал клик — окно вместо
    /// сворачивания уходило в док (баг «при сворачивании/разворачивании
    /// размер не сохраняется»). Треугольника стрелки в шапке быть не
    /// должно, само окно — видимо (опора: заголовок).
    #[test]
    fn graph_window_has_no_collapsible_arrow() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let mut session = crate::editor::test_session();
        session.shader_editing = Some(String::new());
        session.shader_editor_open = true;
        session.shader_editor_docked = false;
        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.time = Some(10.05);
        // Первый кадр — sizing-пасс, второй — полноценный.
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::shader_graph_panel::show(ui, &mut world, &mut session, &previews);
            });
        });
        full.textures_delta.clear();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.time = Some(10.10);
        let full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                crate::shader_graph_panel::show(ui, &mut world, &mut session, &previews);
            });
        });
        // Маленькие ЗАЛИТЫЕ треугольники (convex_polygon из 3 точек) в
        // кадре. Стрелка сворачивания — залитая; хвост пина — контурный
        // (closed_line, заливка прозрачная), его не считаем.
        fn triangles(shape: &egui::epaint::Shape, out: &mut Vec<egui::Rect>) {
            match shape {
                egui::epaint::Shape::Path(p)
                    if p.points.len() == 3 && p.fill != egui::Color32::TRANSPARENT =>
                {
                    let r = egui::Rect::from_two_pos(p.points[0], p.points[1])
                        .union(egui::Rect::from_two_pos(p.points[1], p.points[2]));
                    if r.width() < 30.0 && r.height() < 30.0 {
                        out.push(r);
                    }
                }
                egui::epaint::Shape::Vec(v) => {
                    for s in v.iter() {
                        triangles(s, out);
                    }
                }
                _ => {}
            }
        }
        let mut tris = Vec::new();
        for c in &full.shapes {
            triangles(&c.shape, &mut tris);
        }
        // Окно шейдер-графа на экране?
        let win = session
            .float_rects
            .values()
            .next()
            .map(|r| egui::Rect::from_min_size(egui::pos2(r[0], r[1]), egui::vec2(r[2], r[3])))
            .expect("окно шейдер-графа показано");
        // Стрелка сворачивания жила бы в шапке окна (верхняя полоса,
        // правая половина). Таких треугольников быть не должно.
        let arrow = tris.iter().find(|r| {
            r.center().y < win.min.y + 40.0 && r.center().x > win.min.x + win.width() * 0.5
        });
        assert!(
            arrow.is_none(),
            "стрелка сворачивания в шапке окна жива: {arrow:?}"
        );
    }

    /// Страж видимости модалки стража закрытия шейдер-графа (новое окно,
    /// egui-layout-guard): при pending — заголовок, текст про граф и три
    /// кнопки («Сохранить/Не сохранять/Отмена») в кадре; без pending
    /// модалки нет (scene-страж тут не рисуется — pending_guard None).
    #[test]
    fn shader_guard_modal_visible_headless() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let previews = crate::content_browser::PreviewStore::default();
        let ctx = egui::Context::default();
        let mut t = 10.0f64;
        let mut run = |session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            t += 0.05;
            raw.time = Some(t);
            let mut full = ctx.run_ui(raw, |ctx| {
                super::shader_guard_ui(ctx, &mut world, session, &previews);
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(sh) => Some(sh.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Без pending — модалки нет.
        let texts = run(&mut session);
        assert!(
            !texts.iter().any(|t| t.contains("Несохранённые изменения")),
            "модалка без pending не рисуется: {texts:?}"
        );
        // pending: окно dirty + закрытие отложено. Прогрев — новый Window
        // первый кадр sizing-пасс (ловушка №3), проверяем после него.
        session.shader_editing = Some(String::new());
        session.shader_editor_open = true;
        session.shader_panel.ensure_blank();
        session.shader_panel.dirty = true;
        session.shader_close_pending = true;
        let mut texts = Vec::new();
        for _ in 0..2 {
            texts = run(&mut session);
        }
        for needle in [
            "Несохранённые изменения",
            "Новый граф",
            "Закрыть редактор графа",
            "Сохранить",
            "Не сохранять",
            "Отмена",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "модалка стража: «{needle}» пропала из кадра: {texts:?}"
            );
        }
    }

    /// Секция «Туман» (ленты «река/слой» + шум): заголовок обязан быть в
    /// кадре под скроллом в обоих вариантах (док + плавающее окно) —
    /// «пропали настройки». «Экспозиция» стоит ниже секции — тоже опора.
    /// Дальше секция раскрывается кликом по заголовку и проверяется её
    /// контент (слайдер «Дальность тумана», «Ветер», «+ Лента» — опоры
    /// снизу сгиба, egui-layout-guard). Контент свёрнут по умолчанию
    /// (default_open(false)).
    #[test]
    fn fog_section_visible_headless_both_variants() {
        fn probe(full: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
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
        }

        let mut session = crate::editor::test_session();
        session.main_open = true;
        let mut world = World::new();
        world.transparency_mode = graphon_render::snapshot::TransparencyMode::Hybrid;

        // Док-вариант. Экран высокий — открытая секция должна влезть без
        // скролла (иначе «+ Лента» уйдёт под валик и не попадёт в shapes).
        session.main_docked = true;
        let ctx = egui::Context::default();
        let mut t = 10.0f64;
        let mut run = |world: &mut World,
                       session: &mut EditorSession,
                       events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 2200.0),
            ));
            // Время растёт между кадрами (как в caption.rs) — иначе egui
            // не регистрирует клик.
            t += 0.05;
            raw.time = Some(t);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            probe(&full)
        };
        let texts = run(&mut world, &mut session, vec![]);
        for needle in ["Hybrid Layered", "Туман", "Экспозиция"] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "док: «{needle}» пропала: {texts:?}"
            );
        }
        // Раскрываем секцию кликом по заголовку: ховер-кадр → press →
        // release (образец caption.rs — нажатие/отпускание разными кадрами).
        let header = texts
            .iter()
            .find(|(t, _)| t.as_str() == "Туман")
            .map(|(_, r)| *r)
            .expect("заголовок «Туман» в кадре");
        let c = header.center();
        let _ = run(&mut world, &mut session, vec![egui::Event::PointerMoved(c)]);
        let _ = run(
            &mut world,
            &mut session,
            vec![egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let _ = run(
            &mut world,
            &mut session,
            vec![egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        // Досвет: тело CollapsingHeader раскрывается по кадрам (анимация/
        // инкрементальная высота тела) — контент в конце секции попадает
        // в кадр не на первом же кадре после клика.
        for _ in 0..8 {
            let _ = run(&mut world, &mut session, vec![]);
        }
        let texts = run(&mut world, &mut session, vec![]);
        for needle in ["Дальность тумана", "Туман на небе", "Ветер", "+ Лента"]
        {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "док (секция открыта): «{needle}» пропала: {texts:?}"
            );
        }

        // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
        // Окну задаём высокий rect — иначе дефолтная высота обрезает
        // скролл раньше «Тумана» (ловушка №7 egui-layout-guard).
        session.main_docked = false;
        session
            .float_rects
            .insert(super::WIN_MAIN.to_string(), [8.0, 8.0, 700.0, 4000.0]);
        let ctx = egui::Context::default();
        let mut t = 10.0f64;
        let mut run = |world: &mut World,
                       session: &mut EditorSession,
                       events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            // Экран выше окна: floating_window_ui клампит rect по экрану,
            // без этого 4000px-окно сожмётся обратно до ~900 и скролл
            // обрежется раньше «Тумана».
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            t += 0.05;
            raw.time = Some(t);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            probe(&full)
        };
        let _warmup = run(&mut world, &mut session, vec![]);
        let texts = run(&mut world, &mut session, vec![]);
        for needle in ["Hybrid Layered", "Туман", "Экспозиция"] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {texts:?}"
            );
        }
        // Раскрываем секцию кликом по заголовку (после warmup шейпы есть).
        let header = texts
            .iter()
            .find(|(t, _)| t.as_str() == "Туман")
            .map(|(_, r)| *r)
            .expect("заголовок «Туман» в кадре");
        let c = header.center();
        let _ = run(&mut world, &mut session, vec![egui::Event::PointerMoved(c)]);
        let _ = run(
            &mut world,
            &mut session,
            vec![egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        let _ = run(
            &mut world,
            &mut session,
            vec![egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        // Досвет: тело CollapsingHeader раскрывается по кадрам (анимация/
        // инкрементальная высота тела) — контент в конце секции попадает
        // в кадр не на первом же кадре после клика.
        for _ in 0..8 {
            let _ = run(&mut world, &mut session, vec![]);
        }
        let texts = run(&mut world, &mut session, vec![]);
        for needle in ["Дальность тумана", "Туман на небе", "Ветер", "+ Лента"]
        {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "плавающее окно (секция открыта): «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Секция «Пост-обработка» (default_open): строки DLAA и SMAA (чекбокс +
    /// слайдер) обязаны быть в кадре в обоих вариантах (док + плавающее
    /// окно), опора снизу — «Автоэкспозиция» (последняя строка секции,
    /// egui-layout-guard).
    #[test]
    fn post_section_dlaa_visible_headless_both_variants() {
        fn probe(full: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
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
        }

        let mut session = crate::editor::test_session();
        session.main_open = true;
        let mut world = World::new();

        // Док-вариант: секция раскрыта по умолчанию, клик не нужен.
        session.main_docked = true;
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 2200.0),
        ));
        raw.time = Some(10.05);
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::main_docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        let texts = probe(&full);
        for needle in [
            "Пост-обработка",
            "DLAA (сглаживание краёв)",
            "сила",
            "SMAA (морфологический AA)",
            "порог SMAA",
            "сила SMAA",
            "Автоэкспозиция",
        ] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "док: «{needle}» пропала: {texts:?}"
            );
        }

        // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
        session.main_docked = false;
        session
            .float_rects
            .insert(super::WIN_MAIN.to_string(), [8.0, 8.0, 700.0, 4000.0]);
        let ctx = egui::Context::default();
        let mut t = 10.0f64;
        let mut run = |world: &mut World,
                       session: &mut EditorSession,
                       events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            t += 0.05;
            raw.time = Some(t);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            probe(&full)
        };
        let _warmup = run(&mut world, &mut session, vec![]);
        let texts = run(&mut world, &mut session, vec![]);
        for needle in [
            "Пост-обработка",
            "DLAA (сглаживание краёв)",
            "сила",
            "SMAA (морфологический AA)",
            "порог SMAA",
            "сила SMAA",
            "Автоэкспозиция",
        ] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Секция «Сглаживание и денойз» (default_open): слайдер «Масштаб
    /// рендера» (render_scale: < 1 — FSR1-апскейл, > 1 — SSAA-даунсэмпл)
    /// обязан быть в кадре в обоих вариантах (док + плавающее окно).
    /// Опоры: «Вес истории» (строка выше) и «Сигмы детектора истории»
    /// (последний слайдер секции, снизу сгиба — egui-layout-guard).
    #[test]
    fn ssrtgi_controls_visible_headless_in_dock_and_float() {
        for docked in [true, false] {
            for mode in [
                crate::world::GiMode::Ssrtgi,
                crate::world::GiMode::SsrtgiYcocg,
                crate::world::GiMode::DirectionalSh,
            ] {
                let mut session = crate::editor::test_session();
                session.main_open = true;
                session.main_docked = docked;
                session
                    .float_rects
                    .insert(super::WIN_MAIN.to_owned(), [8.0, 8.0, 385.0, 4000.0]);
                let mut world = World::new();
                world.gi_mode = mode;
                let ctx = egui::Context::default();
                let mut texts = Vec::new();
                for i in 0..3 {
                    let mut full = ctx.run_ui(
                        egui::RawInput {
                            screen_rect: Some(egui::Rect::from_min_size(
                                egui::Pos2::ZERO,
                                egui::vec2(1600.0, 5000.0),
                            )),
                            time: Some(10.0 + f64::from(i) * 0.05),
                            ..Default::default()
                        },
                        |ctx| {
                            egui::CentralPanel::default().show(ctx, |ui| {
                                if docked {
                                    super::main_docked_ui(ui, &mut world, &mut session);
                                } else {
                                    super::main_float_ui(ui, &mut world, &mut session);
                                }
                            });
                        },
                    );
                    full.textures_delta.clear();
                    texts = full
                        .shapes
                        .iter()
                        .filter_map(|s| match &s.shape {
                            egui::epaint::Shape::Text(t)
                                if s.clip_rect.intersects(egui::Rect::from_min_size(
                                    t.pos,
                                    t.galley.size(),
                                )) =>
                            {
                                Some(t.galley.job.text.clone())
                            }
                            _ => None,
                        })
                        .collect();
                }
                let shows = |needle: &str| texts.iter().any(|text| text.contains(needle));
                let rgb = matches!(mode, crate::world::GiMode::Ssrtgi | crate::world::GiMode::SsrtgiYcocg);
                if rgb { assert!(shows(mode.name_ru()), "active SSRTGI heading missing"); }
                for label in [
                    "GI Resolution",
                    "Rays per Texel",
                    "March Steps",
                    "Refinement Steps",
                    "Screen Distance",
                    "Surface Thickness",
                    "Proxy Fallback",
                    "World-space Cascade (experimental)",
                    "Ambient Cube GI",
                    "Limit Proxy Distance",
                    "Filter Radius",
                    "Depth Tolerance",
                    "Normal Sensitivity",
                    "Reset SSRTGI",
                ] {
                    assert_eq!(
                        shows(label),
                        rgb,
                        "docked={docked} {mode:?} {label}: {texts:?}"
                    );
                }
                assert_eq!(shows("APV Hybrid"), !rgb);
                assert_eq!(
                    texts.iter().filter(|t| t.contains("Temporal GI")).count(),
                    1
                );
            }
        }
    }

    #[test]
    fn ssrtgi_limit_input_and_reset_are_live() {
        use graphon_render::snapshot::SsrtgiSettings;

        let mut world = World::new();
        world.gi_mode = crate::world::GiMode::Ssrtgi;
        world.gi_accum_enabled = false;
        world.directional_gi.intensity = 4.0;
        world.ssrtgi = SsrtgiSettings {
            resolution_divisor: 2,
            rays_per_texel: 4,
            intensity: 1.5,
            ..Default::default()
        };
        let scene_version = world.scene_version;
        let ctx = egui::Context::default();
        let mut time = 10.0;

        fn draw(
            ctx: &egui::Context,
            quality: &mut SsrtgiSettings,
            time: &mut f64,
            events: Vec<egui::Event>,
        ) -> Vec<(String, egui::Rect)> {
            *time += 0.05;
            let mut out = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(385.0, 680.0),
                    )),
                    time: Some(*time),
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        super::ssrtgi_quality_ui(ui, crate::world::GiMode::Ssrtgi, quality);
                    });
                },
            );
            out.textures_delta.clear();
            out.shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::epaint::Shape::Text(t) => {
                        let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
                        s.clip_rect
                            .intersects(rect)
                            .then(|| (t.galley.job.text.clone(), rect))
                    }
                    _ => None,
                })
                .collect()
        }

        let click = |quality: &mut SsrtgiSettings, time: &mut f64, label: &str| {
            let texts = draw(&ctx, quality, time, vec![]);
            let pos = texts
                .iter()
                .find(|(t, _)| t == label)
                .unwrap_or_else(|| panic!("missing {label}: {texts:?}"))
                .1
                .center();
            draw(&ctx, quality, time, vec![egui::Event::PointerMoved(pos)]);
            for pressed in [true, false] {
                draw(
                    &ctx,
                    quality,
                    time,
                    vec![egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    }],
                );
            }
        };
        click(
            &mut world.ssrtgi,
            &mut time,
            "World-space Cascade (experimental)",
        );
        assert!(world.ssrtgi.world_cascade);
        click(&mut world.ssrtgi, &mut time, "Ambient Cube GI");
        assert!(world.ssrtgi.ambient_cube && world.ssrtgi.world_cascade);
        assert!(draw(&ctx, &mut world.ssrtgi, &mut time, vec![]).iter().any(|(s,_)|s=="SSRTGI Near"));
        click(&mut world.ssrtgi, &mut time, "Limit Proxy Distance");
        assert_eq!(
            world.ssrtgi.proxy_trace_distance,
            Some(SsrtgiSettings::DEFAULT_LIMITED_PROXY_DISTANCE)
        );
        click(&mut world.ssrtgi, &mut time, "Proxy Fallback");
        assert!(!world.ssrtgi.proxy_fallback);
        click(&mut world.ssrtgi, &mut time, "Limit Proxy Distance");
        assert_eq!(
            world.ssrtgi.proxy_trace_distance,
            Some(SsrtgiSettings::DEFAULT_LIMITED_PROXY_DISTANCE)
        );
        click(&mut world.ssrtgi, &mut time, "Reset SSRTGI");
        assert_eq!(world.ssrtgi, SsrtgiSettings::default());
        assert!(!world.gi_accum_enabled);
        assert_eq!(world.directional_gi.intensity, 4.0);
        assert_eq!(world.scene_version, scene_version);
    }

    #[test]
    fn smoothing_section_render_scale_visible_headless_both_variants() {
        fn probe(full: &egui::FullOutput) -> Vec<(String, egui::Rect)> {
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
        }

        let mut session = crate::editor::test_session();
        session.main_open = true;
        let mut world = World::new();
        world.gi_mode = crate::world::GiMode::DirectionalSh;

        // Док-вариант: секция раскрыта по умолчанию, клик не нужен.
        session.main_docked = true;
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 2200.0),
        ));
        raw.time = Some(10.05);
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::main_docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        let texts = probe(&full);
        for needle in [
            "Сглаживание и денойз",
            "Вес истории",
            "Масштаб рендера",
            "Нормали GBuffer",
            "Global Illumination",
            "Ray tracing backend",
            "Directional SH L1",
            "SH-разрешение",
            "Лучей на тексель",
            "Spatial Filtering",
            "APV Hybrid",
            "GI Intensity",
            "Trace Distance",
            "Temporal GI",
            "Сигмы детектора истории",
        ] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "док: «{needle}» пропала: {texts:?}"
            );
        }

        // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
        session.main_docked = false;
        session
            .float_rects
            .insert(super::WIN_MAIN.to_string(), [8.0, 8.0, 700.0, 4000.0]);
        let ctx = egui::Context::default();
        let mut t = 10.0f64;
        let mut run = |world: &mut World,
                       session: &mut EditorSession,
                       events: Vec<egui::Event>|
         -> Vec<(String, egui::Rect)> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            t += 0.05;
            raw.time = Some(t);
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            probe(&full)
        };
        let _warmup = run(&mut world, &mut session, vec![]);
        let texts = run(&mut world, &mut session, vec![]);
        for needle in [
            "Сглаживание и денойз",
            "Вес истории",
            "Масштаб рендера",
            "Нормали GBuffer",
            "Global Illumination",
            "Ray tracing backend",
            "Directional SH L1",
            "SH-разрешение",
            "Лучей на тексель",
            "Spatial Filtering",
            "APV Hybrid",
            "GI Intensity",
            "Trace Distance",
            "Temporal GI",
            "Сигмы детектора истории",
        ] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Страж секции «Синхронизация и вывод» панели «Мир» (10-битный вывод):
    /// новая строка «Вывод» + хвост секции (лимит FPS) и секции ниже сгиба
    /// (LOD, физика) — оба варианта окна. Регресс-образец: правка раскладки
    /// секции молча режет хвост (egui-layout-guard, опорные подписи снизу).
    #[test]
    fn output_depth_row_visible_headless_both_variants() {
        static CWD_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _serial = CWD_LOCK.lock().unwrap();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let ctx = egui::Context::default();
        // Cell: две прогонные closure берут время по очереди.
        let t = std::cell::Cell::new(10.0f64);
        // Док: CentralPanel + main_body_ui (как docked-панель «Мир»).
        let run_docked = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            t.set(t.get() + 0.05);
            raw.time = Some(t.get());
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_body_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(x) => Some(x.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Плавающее окно: прогрев (sizing-пасс), пробуем со второго кадра.
        let run_float = |world: &mut World, session: &mut EditorSession| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 5000.0),
            ));
            t.set(t.get() + 0.05);
            raw.time = Some(t.get());
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::main_float_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(x) => Some(x.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let anchors = [
            "Синхронизация и вывод",
            "Вывод",
            "Авто (10 бит, если поддерживается)",
            "Лимит FPS (0 — выкл)",
            "LOD",
            "Физика:",
        ];
        let docked = run_docked(&mut world, &mut session);
        for needle in anchors {
            assert!(
                docked.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропала: {docked:?}"
            );
        }
        // Плавающее окно: без явного размера egui запоминает высоту
        // sizing-пасса и хвост секции оказывается ниже валика скролла
        // (не обязан быть в shapes) — сидируем высокий rect, как будто
        // пользователь когда-то растянул окно.
        session.capture_float_rect(
            crate::editor::WIN_MAIN,
            egui::Rect::from_min_size(egui::pos2(8.0, 8.0), egui::vec2(460.0, 4900.0)),
        );
        let _warmup = run_float(&mut world, &mut session);
        let floating = run_float(&mut world, &mut session);
        for needle in anchors {
            assert!(
                floating.iter().any(|t| t.contains(needle)),
                "плавающее окно: «{needle}» пропала: {floating:?}"
            );
        }
    }
}
