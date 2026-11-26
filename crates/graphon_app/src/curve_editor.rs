//! Окно «Кривая»: редактор ассета .gecv — MinMaxCurve (4 режима) или
//! ColorGradient. Открывается двойным кликом по тайлу .gecv в браузере
//! или кнопкой «✎» пикера частиц (particles_panel). Правки идут в черновик
//! сессии; «Сохранить» пишет файл и перечитывает ассет в мир (частицы
//! видят новую форму на следующем кадре, uid прежний). Закрытие без сейва
//! отклоняет черновик — на диске старое.

use crate::curve::CurveAsset;
use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_CURVE};
use crate::particles::{ColorGradient, CurveKey, MinMaxCurve};
use crate::world::World;

/// Максимальное число ключей кривой/градиента (редактор ограничивает).
const MAX_KEYS: usize = 8;

/// Опорные оси на канвасе кривой: ноль значения — красная горизонталь,
/// ноль времени (t=0, левая кромка канваса) — зелёная вертикаль. Единица —
/// те же оси слабые и пунктирные: значение 1 — красная горизонталь,
/// время 1 (t=1, правая кромка) — зелёная вертикаль.
const ZERO_LINE_COLOR: egui::Color32 = egui::Color32::from_rgb(0xd0, 0x55, 0x55);
const T_ZERO_LINE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x5f, 0xc0, 0x5f);
const ONE_VALUE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x9a, 0x40, 0x40);
const T_ONE_LINE_COLOR: egui::Color32 = egui::Color32::from_rgb(0x4f, 0x9c, 0x4f);

const CURVE_SPEC: DockSpec = DockSpec {
    panel_id: "curve_editor_dock",
    side: DockSide::Right,
    panel_default: 320.0,
    panel_min: 240.0,
    win_width: 360.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_curve", "Прикрепить «Кривая» (правый док)")),
};

/// Док-часть пары: «Кривая» прикреплена правым доком (этап 29).
pub(crate) fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &CURVE_SPEC,
        ui,
        session.curve_editor_open,
        session.curve_docked,
        |ui| panel_body(ui, world, session),
    )
}

/// Плавающая часть пары: окно с крестиком и пином.
pub(crate) fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_CURVE);
    let out = floating_window_ui(
        &CURVE_SPEC,
        ui,
        session.curve_editor_open,
        session.curve_docked,
        WIN_CURVE,
        saved,
        |ui| panel_body(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_CURVE, rect);
    }
    session.curve_editor_open = out.open;
    if out.pin_dock_clicked {
        session.curve_docked = true;
    }
}

/// Черновик под rel ещё не грузился (или rel сменился) — читаем с диска.
/// Не из библиотеки мира: она может быть устаревшей или пустой; файл —
/// источник истины.
fn ensure_draft(session: &mut EditorSession, rel: &str) {
    if session.curve_draft_rel.as_deref() == Some(rel) {
        return;
    }
    let loaded = std::fs::read_to_string(format!("{}/{}", crate::content_browser::ROOT, rel))
        .ok()
        .and_then(|t| CurveAsset::from_gecv_str(&t).ok());
    match &loaded {
        Some(a) => session.curve_saved_text = a.to_gecv_string().ok(),
        None => session.curve_saved_text = None,
    }
    session.curve_draft = loaded;
    session.curve_draft_rel = Some(rel.to_string());
}

/// Сейв: каноническая запись .gecv → диск → перезагрузка в мир под тем же
/// uid (частицы/пикеры подхватывают новую форму) → сброс кэшей браузера.
fn save(world: &mut World, session: &mut EditorSession, rel: &str, text: &str) {
    let path = format!("{}/{}", crate::content_browser::ROOT, rel);
    if let Err(e) = std::fs::write(&path, text) {
        log::warn!("кривая «{rel}»: запись не удалась: {e}");
        return;
    }
    session.curve_saved_text = Some(text.to_string());
    if let Err(e) = world.load_curve_asset(rel) {
        log::warn!("кривая «{rel}»: мир не перечитал ассет: {e}");
    }
    session.browser.invalidate_asset(rel);
    log::info!("кривая «{rel}» сохранена");
}

/// Тело окна — общее для дока и плавающего окна.
/// pub: смоук-бин (curve_smoke) рисует тело окна вне редактора.
pub fn panel_body(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let Some(rel) = session.curve_editing.clone() else {
        ui.label("Нет ассета: двойной клик по .gecv в браузере или кнопка «✎» пикера частиц.");
        return;
    };
    ensure_draft(session, &rel);
    ui.label(rel.clone());
    ui.add_space(4.0);
    if session.curve_draft.is_none() {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Файл не читается как .gecv (отсутствует или битый).",
        );
        // Сброс draft_rel: ensure_draft перечитает файл (появился/починился).
        if ui.button("↻ Повторить").clicked() {
            session.curve_draft_rel = None;
        }
        return;
    }
    // Вид ассета. Смена вида пересоздаёт содержимое дефолтом — черновик,
    // на диске старое до «Сохранить».
    let mut is_curve = session.curve_draft.as_ref().is_some_and(|d| d.is_curve());
    ui.horizontal(|ui| {
        ui.label("Вид:");
        ui.selectable_value(&mut is_curve, true, "Кривая");
        ui.selectable_value(&mut is_curve, false, "Градиент");
    });
    if is_curve != session.curve_draft.as_ref().is_some_and(|d| d.is_curve()) {
        session.curve_draft = Some(if is_curve {
            CurveAsset::default_curve()
        } else {
            CurveAsset::default_gradient()
        });
    }
    match session.curve_draft.as_mut() {
        Some(CurveAsset::Curve { curve }) => {
            curve_edit_ui(ui, curve);
        }
        Some(CurveAsset::Gradient { gradient }) => {
            gradient_edit_ui(ui, gradient);
        }
        None => unreachable!("проверено выше"),
    }
    ui.add_space(4.0);
    ui.separator();
    let Some(draft_text) = session
        .curve_draft
        .as_ref()
        .and_then(|d| d.to_gecv_string().ok())
    else {
        ui.colored_label(egui::Color32::RED, "Сериализация .gecv не удалась");
        return;
    };
    let dirty = session.curve_saved_text.as_deref() != Some(draft_text.as_str());
    ui.horizontal(|ui| {
        if ui
            .add_enabled(dirty, egui::Button::new("Сохранить"))
            .on_hover_text("Записать .gecv и перечитать ассет в мир")
            .clicked()
        {
            save(world, session, &rel, &draft_text);
        }
        if dirty {
            ui.colored_label(egui::Color32::YELLOW, "● не сохранено");
        }
    });
}

/// Редактор кривой: переключатель режима (4 варианта MinMaxCurve) +
/// painter-редактор ключей для кривых.
fn curve_edit_ui(ui: &mut egui::Ui, curve: &mut MinMaxCurve) -> bool {
    let mut mode = match curve {
        MinMaxCurve::Constant(_) => 0u8,
        MinMaxCurve::Between(_, _) => 1,
        MinMaxCurve::Curve { .. } => 2,
        MinMaxCurve::BetweenCurves { .. } => 3,
    };
    let mode_before = mode;
    egui::ComboBox::from_id_salt("gecv_curve_mode")
        .selected_text(match mode {
            0 => "Константа",
            1 => "Между min-макс",
            2 => "Кривая",
            _ => "Две кривые",
        })
        .show_ui(ui, |ui| {
            ui.selectable_value(&mut mode, 0, "Константа");
            ui.selectable_value(&mut mode, 1, "Между min-макс");
            ui.selectable_value(&mut mode, 2, "Кривая");
            ui.selectable_value(&mut mode, 3, "Две кривые");
        });
    let mut dirty = false;
    if mode != mode_before {
        convert_mode(curve, mode);
        dirty = true;
    }
    match curve {
        MinMaxCurve::Constant(v) => {
            dirty |= ui
                .add(egui::DragValue::new(v).speed(0.05).prefix("значение "))
                .changed();
        }
        MinMaxCurve::Between(a, b) => {
            let (mut lo, mut hi) = (*a, *b);
            ui.horizontal(|ui| {
                dirty |= ui
                    .add(egui::DragValue::new(&mut lo).speed(0.05).prefix("мин "))
                    .changed();
                dirty |= ui
                    .add(egui::DragValue::new(&mut hi).speed(0.05).prefix("макс "))
                    .changed();
            });
            (*a, *b) = (lo, hi);
        }
        MinMaxCurve::Curve { keys } => {
            dirty |= curve_editor(ui, "gecv", false, keys, &mut Vec::new());
        }
        MinMaxCurve::BetweenCurves { a, b } => {
            dirty |= curve_editor(ui, "gecv", true, a, b);
        }
    }
    dirty
}

/// Смена режима MinMaxCurve: новое содержимое — оценка старого в опорных
/// точках (форма сохраняется приблизительно, ничего не выкидываем молча).
/// Все значения считаются ДО присваивания (заём *curve).
fn convert_mode(curve: &mut MinMaxCurve, mode: u8) {
    let mid = curve.eval(0.5, 0.5);
    let lo = curve.eval(0.5, 0.0);
    let hi = curve.eval(0.5, 1.0);
    let (v0, v1) = (curve.eval(0.0, 0.5), curve.eval(1.0, 0.5));
    let (w0, w1) = (curve.eval(0.0, 1.0), curve.eval(1.0, 1.0));
    *curve = match mode {
        0 => MinMaxCurve::Constant(mid),
        1 => MinMaxCurve::Between(lo, hi),
        2 => MinMaxCurve::Curve {
            keys: vec![CurveKey(0.0, v0), CurveKey(1.0, v1)],
        },
        _ => MinMaxCurve::BetweenCurves {
            a: vec![CurveKey(0.0, v0), CurveKey(1.0, v1)],
            b: vec![CurveKey(0.0, w0), CurveKey(1.0, w1)],
        },
    };
}

/// Мини-редактор кривой (перенесён из particles_panel, где жил до
/// ассетизации .gecv): нормализованная сетка, полилиния по ключам,
/// перетаскиваемые ключи (t по X, значение по Y), двойной клик по фону —
/// новый ключ, ПКМ по ключу — удалить (крайние несъёмные). Для «двух
/// кривых» — переключатель А/Б и обе полилинии. Переиспользуется окном
/// «Анимационная машина» для кривых fade_in/fade_out записей .geam.
pub(crate) fn curve_editor(
    ui: &mut egui::Ui,
    id: &str,
    two_curves: bool,
    keys: &mut Vec<CurveKey>,
    keys_b: &mut Vec<CurveKey>,
) -> bool {
    let mut dirty = false;
    // А/Б и выбранный ключ живут в памяти egui: локальная переменная
    // сбрасывалась каждый кадр — вторую кривую было невозможно выбрать
    // (репорт пользователя), выбор ключа тоже не держался бы.
    let active_id = egui::Id::new((id, "active_b"));
    let mut active_b: bool = ui
        .memory_mut(|m| m.data.get_persisted(active_id))
        .unwrap_or(false);
    if two_curves {
        ui.horizontal(|ui| {
            ui.selectable_value(&mut active_b, false, "А");
            ui.selectable_value(&mut active_b, true, "Б");
        });
    }
    ui.memory_mut(|m| m.data.insert_persisted(active_id, active_b));
    let sel_id = egui::Id::new((id, "sel", active_b));
    let mut selected: usize = ui.memory_mut(|m| m.data.get_persisted(sel_id)).unwrap_or(0);
    // Диапазон значений и полилинии обеих кривых — ДО мутабельного заёма
    // активной (target), иначе borrow-конфликт с отрисовкой.
    let (vmin, vmax) = curve_value_range(keys, keys_b);
    // Видимый диапазон за жест драга ЗАМОРОЖЕН. Диапазон автоподгоняется под
    // ключи, и при центрирующем поле (спан < 1) перетаскивание любого ключа
    // пересчитывало окно на каждом кадре — холст со всеми ключами визуально
    // ехал за курсором (репорт «одна точка двигает все точки»). Пока кнопка
    // нажата — окно последнего спокойного кадра; отпускание — однократная
    // подгонка под новые ключи.
    let vrange_id = egui::Id::new((id, "vrange"));
    let (vmin, vmax) = if ui.input(|i| i.pointer.any_down()) {
        ui.memory_mut(|m| m.data.get_persisted(vrange_id))
            .unwrap_or((vmin, vmax))
    } else {
        ui.memory_mut(|m| m.data.insert_persisted(vrange_id, (vmin, vmax)));
        (vmin, vmax)
    };
    // Канвас — на ширину окна (тело «Кривой» пустое рядом с прежними
    // фикс 220×90): зажим снизу, чтобы плавающее окно не раздувало контент.
    let w = ui.available_width().clamp(240.0, 460.0);
    let (rect_full, resp) =
        ui.allocate_exact_size(egui::vec2(w, 150.0), egui::Sense::click_and_drag());
    let rect = rect_full.shrink2(egui::vec2(30.0, 2.0));
    let to_px = |t: f32, v: f32| -> egui::Pos2 {
        let f = (v - vmin) / (vmax - vmin);
        egui::pos2(
            rect.left() + t.clamp(0.0, 1.0) * rect.width(),
            rect.bottom() - f * rect.height(),
        )
    };
    let poly_of = |ks: &[CurveKey]| -> Vec<egui::Pos2> {
        let mut sorted = ks.to_vec();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        sorted.iter().map(|k| to_px(k.0, k.1)).collect()
    };
    let pts_a = poly_of(keys);
    let pts_b = poly_of(keys_b);

    let target: &mut Vec<CurveKey> = if active_b { keys_b } else { keys };
    let painter = ui.painter();

    // Подписи значений (шаги сетки, мин/макс диапазона) — одним шрифтом.
    let range_font = egui::FontId::proportional(9.5);
    let range_col = egui::Color32::from_gray(140);
    // Сетка: рамка + вертикали — четверти t (t всегда 0..1, привязаны к
    // осям), горизонтали — круглые шаги значений внутри видимого диапазона.
    // Прежняя одиночная линия в середине канваса ни к какому значению не
    // привязана — сетка «плыла» относительно координат (репорт).
    painter.rect_stroke(
        rect.expand(2.0),
        2.0,
        egui::Stroke::new(1.0, egui::Color32::from_gray(90)),
        egui::StrokeKind::Inside,
    );
    for i in 1..4 {
        let x = rect.left() + rect.width() * i as f32 / 4.0;
        painter.line_segment(
            [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
            egui::Stroke::new(0.5, egui::Color32::from_gray(45)),
        );
    }
    let step = nice_value_step(vmax - vmin);
    let first = (vmin / step).ceil() as i32;
    let last = (vmax / step).floor() as i32;
    for i in first..=last.min(first + 15) {
        let vy = i as f32 * step;
        // 0 и 1 не дублируем — их рисуют опорные оси ниже.
        if vy.abs() < 1e-6 || (vy - 1.0).abs() < 1e-6 {
            continue;
        }
        let y = to_px(0.0, vy).y;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(0.5, egui::Color32::from_gray(60)),
        );
        // Подпись шага в левой колонке; у краёв прячем — там подписи
        // мин/макс диапазона.
        if y - rect.top() > 10.0 && rect.bottom() - y > 10.0 {
            let _ = painter.text(
                egui::pos2(rect_full.left() + 2.0, y),
                egui::Align2::LEFT_CENTER,
                format!("{vy:.2}"),
                range_font.clone(),
                range_col,
            );
        }
    }
    // Опорные оси для определения нуля (репорт «нужны красная и зелёная
    // линия»): значение 0 — красная горизонталь через весь канвас, время 0 —
    // зелёная вертикаль по левой кромке (t клампится в [0,1], так что
    // t=0 — это кромка рамки).
    if 0.0 > vmin && 0.0 < vmax {
        let y = to_px(0.0, 0.0).y;
        painter.line_segment(
            [egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0, ZERO_LINE_COLOR),
        );
        let _ = painter.text(
            egui::pos2(rect.right() - 3.0, y),
            egui::Align2::RIGHT_CENTER,
            "0",
            egui::FontId::proportional(9.0),
            ZERO_LINE_COLOR,
        );
    }
    painter.line_segment(
        [
            egui::pos2(rect.left(), rect.top()),
            egui::pos2(rect.left(), rect.bottom()),
        ],
        egui::Stroke::new(1.5, T_ZERO_LINE_COLOR),
    );
    // Слабые пунктирные оси единицы (симметрия осей нуля): значение 1 —
    // красная горизонталь, время 1 — зелёная вертикаль у правой кромки.
    if 1.0 > vmin && 1.0 < vmax {
        let y = to_px(0.0, 1.0).y;
        for d in egui::Shape::dashed_line(
            &[egui::pos2(rect.left(), y), egui::pos2(rect.right(), y)],
            egui::Stroke::new(1.0, ONE_VALUE_COLOR),
            6.0,
            4.0,
        ) {
            painter.add(d);
        }
        let _ = painter.text(
            egui::pos2(rect.right() - 3.0, y),
            egui::Align2::RIGHT_CENTER,
            "1",
            egui::FontId::proportional(9.0),
            ONE_VALUE_COLOR,
        );
    }
    for d in egui::Shape::dashed_line(
        &[
            egui::pos2(rect.right(), rect.top()),
            egui::pos2(rect.right(), rect.bottom()),
        ],
        egui::Stroke::new(1.0, T_ONE_LINE_COLOR),
        6.0,
        4.0,
    ) {
        painter.add(d);
    }
    let _ = painter.text(
        egui::pos2(rect_full.left() + 2.0, rect.top()),
        egui::Align2::LEFT_TOP,
        format!("{vmax:.2}"),
        range_font.clone(),
        range_col,
    );
    let _ = painter.text(
        egui::pos2(rect_full.left() + 2.0, rect.bottom() - 11.0),
        egui::Align2::LEFT_TOP,
        format!("{vmin:.2}"),
        range_font,
        range_col,
    );
    let _ = painter.text(
        egui::pos2(rect.left(), rect.bottom() + 4.0),
        egui::Align2::LEFT_TOP,
        "0",
        egui::FontId::proportional(9.0),
        egui::Color32::from_gray(110),
    );
    let _ = painter.text(
        egui::pos2(rect.right(), rect.bottom() + 4.0),
        egui::Align2::RIGHT_TOP,
        "t 1",
        egui::FontId::proportional(9.0),
        egui::Color32::from_gray(110),
    );

    // Полилинии (кусочно-линейно — та же форма, что eval).
    let col_a = crate::theme::ACCENT;
    let col_b = egui::Color32::from_rgb(0xff, 0xa0, 0x38);
    if pts_a.len() >= 2 {
        painter.add(egui::Shape::line(
            pts_a.clone(),
            egui::Stroke::new(1.5, col_a),
        ));
    } else if let Some(p) = pts_a.first() {
        painter.circle_filled(*p, 2.5, col_a);
    }
    if two_curves && pts_b.len() >= 2 {
        painter.add(egui::Shape::line(pts_b, egui::Stroke::new(1.5, col_b)));
    }

    // Ключи активной кривой: драг (Y всегда, X — кроме крайних), ПКМ — удалить.
    // id виджета — по ИНДЕКСУ ключа, не по ранку в сортировке: драг через
    // соседа меняет ранки на лету, и состояние драга перепрыгивало бы на
    // чужой ключ.
    let mut sorted_idx: Vec<usize> = (0..target.len()).collect();
    sorted_idx.sort_by(|&i, &j| target[i].0.total_cmp(&target[j].0));
    let mut drags: Vec<(usize, f32, f32)> = Vec::new();
    for (rank, &ki) in sorted_idx.iter().enumerate() {
        let k = target[ki];
        let center = to_px(k.0, k.1);
        let krect = egui::Rect::from_center_size(center, egui::vec2(12.0, 12.0));
        let kid = egui::Id::new((id, "pkey", active_b, ki));
        let kresp = ui.interact(krect, kid, egui::Sense::click_and_drag());
        if kresp.clicked() {
            selected = ki;
        }
        let is_sel = ki == selected.min(target.len().saturating_sub(1));
        painter.circle_filled(center, 3.0, if active_b { col_b } else { col_a });
        if is_sel {
            painter.circle_stroke(center, 5.5, egui::Stroke::new(1.2, egui::Color32::WHITE));
        }
        if kresp.dragged() {
            if let Some(pos) = kresp.interact_pointer_pos() {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let v = (rect.bottom() - pos.y) / rect.height();
                let v = vmin + v.clamp(0.0, 1.0) * (vmax - vmin);
                // Крайние ключи зафиксированы по t (0 и 1) — иначе
                // полилиния выворачивается.
                let t = if rank == 0 {
                    0.0
                } else if rank == sorted_idx.len() - 1 {
                    1.0
                } else {
                    t
                };
                drags.push((ki, t, v));
            }
        }
        if kresp.secondary_clicked()
            && target.len() > 2
            && rank != 0
            && rank != sorted_idx.len() - 1
        {
            drags.push((ki, f32::NAN, 0.0)); // маркер удаления
        }
    }
    dirty |= apply_curve_edits(target, drags);

    // Двойной клик по фону — добавить ключ в точку клика.
    if resp.double_clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if rect.contains(pos) && target.len() < MAX_KEYS {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let v = (rect.bottom() - pos.y) / rect.height();
                let v = vmin + v.clamp(0.0, 1.0) * (vmax - vmin);
                target.push(CurveKey(t, v));
                dirty = true;
            }
        }
    }
    // Строка выбранного ключа: точная правка t и значения. Драг клампится
    // к видимому диапазону — числами выставляется всё (0, 1, 0.333…).
    selected = selected.min(target.len().saturating_sub(1));
    if !target.is_empty() {
        let mut t_local = target[selected].0;
        let mut v_local = target[selected].1;
        let mut remove = false;
        ui.horizontal(|ui| {
            ui.label(format!("Ключ {}/{}", selected + 1, target.len()));
            dirty |= ui
                .add(
                    egui::DragValue::new(&mut t_local)
                        .speed(0.005)
                        .range(0.0..=1.0)
                        .prefix("t "),
                )
                .changed();
            dirty |= ui
                .add(
                    egui::DragValue::new(&mut v_local)
                        .speed(0.01)
                        .prefix("значение "),
                )
                .changed();
            if target.len() > 2 && ui.small_button("−").on_hover_text("Убрать ключ").clicked()
            {
                remove = true;
            }
        });
        if remove {
            target.remove(selected);
        } else {
            target[selected] = CurveKey(t_local, v_local);
        }
        dirty |= remove;
    }
    ui.memory_mut(|m| m.data.insert_persisted(sel_id, selected));
    // Подсказка жестов видна всегда (hover-only неоткрываем: recall вместо
    // recognition — урок egui-layout-guard про неочевидные жесты).
    ui.small("Драг ключа — двигать · двойной клик по фону — новый ключ · ПКМ по ключу — удалить");
    dirty
}

/// Видимый диапазон значений канваса. Базовая линия [0, 1] включена ВСЕГДА
/// (с паддингом): ось нуля значения (красная горизонталь) и ось нуля
/// времени (зелёная вертикаль у левой кромки) видны для любой кривой — на
/// чистой автоподгонке под ключи ноль уезжал за кадр (репорт «нужны линии
/// для определения 0»). Спан от базовой линии всегда ≥ ~1.1 — драг проходит
/// не меньше единицы за жест. Паддинг 15%+0.05 над ключами: драг уводит
/// значение за пределы текущих ключей. Лимит: кривые в узких высоких
/// диапазонах (50..60) сожмутся к верхней кромке (ручной зум — не в этой
/// итерации).
fn curve_value_range(keys: &[CurveKey], keys_b: &[CurveKey]) -> (f32, f32) {
    let mut vmin = f32::MAX;
    let mut vmax = f32::MIN;
    for k in keys.iter().chain(keys_b.iter()) {
        vmin = vmin.min(k.1);
        vmax = vmax.max(k.1);
    }
    if vmax - vmin < 1e-4 {
        vmax = vmin + 1.0;
    }
    let pad = (vmax - vmin) * 0.15 + 0.05;
    vmin -= pad;
    vmax += pad;
    vmin = vmin.min(-pad);
    vmax = vmax.max(1.0 + pad);
    (vmin, vmax)
}

/// Шаг горизонтальной сетки значений: «круглое» число (1/2/5 × степень
/// десяти), дающее примерно 2–8 строк на видимый спан. Сетка привязана к
/// координатам и не зависит от положения ключей.
fn nice_value_step(span: f32) -> f32 {
    let raw = (span / 5.0).max(1e-6);
    let mag = 10f32.powf(raw.log10().floor());
    let norm = raw / mag;
    let nice = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    };
    nice * mag
}

/// Применение собранных за кадр правок к ключам. Переносы — первыми (по
/// исходным индексам, вектор не сдвигается), удаления (маркер NaN) — после,
/// по убыванию индекса: иначе сдвиг вектора при удалении тащил индексы
/// остальных за границу (паника при удалении+драге в одном кадре).
/// true — что-то изменилось.
fn apply_curve_edits(target: &mut Vec<CurveKey>, edits: Vec<(usize, f32, f32)>) -> bool {
    let mut dirty = false;
    for (ki, t, v) in &edits {
        if !t.is_nan() && *ki < target.len() {
            target[*ki] = CurveKey(*t, *v);
            dirty = true;
        }
    }
    let mut removes: Vec<usize> = edits
        .iter()
        .filter(|(_, t, _)| t.is_nan())
        .map(|(ki, _, _)| *ki)
        .collect();
    removes.sort_unstable_by(|a, b| b.cmp(a));
    removes.dedup();
    for &ki in &removes {
        if ki < target.len() {
            target.remove(ki);
            dirty = true;
        }
    }
    dirty
}

/// Редактор градиента: полоса со стопами-ключами (drag по X переставляет,
/// двойной клик добавляет, ПКМ удаляет), выбранный ключ правится ниже —
/// позиция и цвет. Полоса рисуется до мутаций (borrow). Порядок ключей в
/// векторе НЕ нормализуем: selected — индекс, при сортировке на месте
/// выбор после перетаскивания стопа мимо соседа прыгал на чужой ключ.
fn gradient_edit_ui(ui: &mut egui::Ui, g: &mut ColorGradient) -> bool {
    let mut dirty = false;
    let sel_id = egui::Id::new("gecv_gradient_selected");
    if g.keys.is_empty() {
        g.keys.push(crate::particles::GradientKey {
            t: 0.0,
            color: [1.0; 4],
        });
        dirty = true;
    }
    let w = ui.available_width().clamp(240.0, 460.0);
    let (resp, painter) = ui.allocate_painter(egui::vec2(w, 36.0), egui::Sense::click_and_drag());
    let rect = resp.rect.shrink2(egui::vec2(2.0, 4.0));
    // Фон — сам градиент (sRGB-отображение линейных значений).
    const N: usize = 32;
    for i in 0..N {
        let t = (i as f32 + 0.5) / N as f32;
        let c = g.eval(t);
        let col = egui::Color32::from_rgba_unmultiplied(
            (srgb(c[0]) * 255.0) as u8,
            (srgb(c[1]) * 255.0) as u8,
            (srgb(c[2]) * 255.0) as u8,
            (c[3].clamp(0.0, 1.0) * 255.0) as u8,
        );
        let x0 = rect.left() + rect.width() * i as f32 / N as f32;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, rect.top()),
                egui::pos2(x0 + rect.width() / N as f32 + 1.0, rect.bottom()),
            ),
            0.0,
            col,
        );
    }
    // Стопы-ключи: обход по ранку для отрисовки/захвата, но id виджета и
    // selected — по ИНДЕКСУ ключа (ki): ранк меняется при перетаскивании
    // мимо соседа, и драг+выбор перепрыгивали бы на чужой стоп.
    let mut selected: usize = ui.memory_mut(|m| m.data.get_persisted(sel_id)).unwrap_or(0);
    let mut sorted_idx: Vec<usize> = (0..g.keys.len()).collect();
    sorted_idx.sort_by(|&i, &j| g.keys[i].t.total_cmp(&g.keys[j].t));
    let mut drags: Vec<(usize, f32)> = Vec::new();
    let mut remove: Option<usize> = None;
    for &ki in sorted_idx.iter() {
        let t = g.keys[ki].t;
        let x = rect.left() + t.clamp(0.0, 1.0) * rect.width();
        let center = egui::pos2(x, rect.center().y);
        let krect = egui::Rect::from_center_size(center, egui::vec2(10.0, rect.height()));
        let kresp = ui.interact(
            krect,
            egui::Id::new(("gkey", ki)),
            egui::Sense::click_and_drag(),
        );
        if kresp.clicked() {
            selected = ki;
        }
        if kresp.dragged() {
            if let Some(pos) = kresp.interact_pointer_pos() {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                drags.push((ki, t));
            }
        }
        if kresp.secondary_clicked() && g.keys.len() > 1 {
            remove = Some(ki);
        }
        let diamond = egui::Rect::from_center_size(center, egui::vec2(8.0, 10.0));
        painter.rect_filled(diamond, 1.0, egui::Color32::WHITE);
        if ki == selected.min(g.keys.len().saturating_sub(1)) {
            painter.rect_stroke(
                diamond.expand(2.0),
                1.0,
                egui::Stroke::new(1.2, crate::theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
    }
    for (ki, t) in drags {
        g.keys[ki].t = t;
        dirty = true;
    }
    if let Some(ki) = remove {
        if ki < g.keys.len() {
            g.keys.remove(ki);
            dirty = true;
        }
    }
    if resp.double_clicked() {
        if let Some(pos) = resp.interact_pointer_pos() {
            if rect.contains(pos) && g.keys.len() < MAX_KEYS {
                let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
                let color = g.eval(t);
                g.keys.push(crate::particles::GradientKey { t, color });
                dirty = true;
            }
        }
    }
    // Редактор выбранного ключа. Write-back после удаления кнопкой «−»
    // пропускаем: иначе захваченные до удаления t/color записались бы в
    // соседний стоп, съехавший на освободившийся индекс (порча градиента).
    selected = selected.min(g.keys.len().saturating_sub(1));
    let mut t_local = g.keys[selected].t;
    let mut color_local = g.keys[selected].color;
    let mut removed = false;
    ui.horizontal(|ui| {
        ui.label(format!("Ключ {}/{}", selected + 1, g.keys.len()));
        dirty |= ui
            .add(
                egui::DragValue::new(&mut t_local)
                    .speed(0.01)
                    .range(0.0..=1.0)
                    .prefix("t "),
            )
            .changed();
        dirty |= crate::particles_panel::color_rgba(ui, &mut color_local);
        if g.keys.len() > 1 && ui.small_button("−").on_hover_text("Убрать ключ").clicked()
        {
            g.keys.remove(selected);
            removed = true;
            dirty = true;
        }
    });
    ui.small("Драг стопа — переставить · двойной клик по полосе — новый ключ · ПКМ — удалить");
    if !removed && selected < g.keys.len() {
        g.keys[selected].t = t_local;
        g.keys[selected].color = color_local;
    }
    ui.memory_mut(|m| m.data.insert_persisted(sel_id, selected));
    dirty
}

fn srgb(c: f32) -> f32 {
    if c <= 0.0031308 {
        c * 12.92
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Frame {
        places: Vec<(String, egui::Rect)>,
        /// Центры залитых ACCENT-кружков — ключи канваса (порядок по t).
        circles: Vec<egui::Pos2>,
        /// Двухточечные сегменты опорных цветов (линии 0 и 1).
        segs: Vec<(egui::Pos2, egui::Pos2, egui::Color32)>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        docked: bool,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        run_raw(ctx, world, session, docked, raw)
    }

    /// Кадр с произвольными событиями указателя (драг — серия таких кадров).
    fn run_events(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events = events;
        run_raw(ctx, world, session, true, raw)
    }

    fn run_raw(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        docked: bool,
        raw: egui::RawInput,
    ) -> Frame {
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    docked_ui(ui, world, session);
                } else {
                    float_ui(ui, world, session);
                }
            });
        });
        full.textures_delta.clear();
        let mut places = Vec::new();
        let mut circles = Vec::new();
        let mut segs = Vec::new();
        for c in &full.shapes {
            match &c.shape {
                egui::epaint::Shape::Text(t) => places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                )),
                // Только залитые кружки ключей: обводка выбранного идёт
                // с прозрачной заливкой и сюда не попадает.
                egui::epaint::Shape::Circle(ci) if ci.fill == crate::theme::ACCENT => {
                    circles.push(ci.center)
                }
                // Опорные оси своих цветов (solid + слабые пунктирные);
                // полилиния кривой (Path, других цветов) отфильтрована.
                egui::epaint::Shape::LineSegment { points, stroke }
                    if stroke.color == ZERO_LINE_COLOR
                        || stroke.color == T_ZERO_LINE_COLOR
                        || stroke.color == ONE_VALUE_COLOR
                        || stroke.color == T_ONE_LINE_COLOR =>
                {
                    segs.push((points[0], points[1], stroke.color));
                }
                _ => {}
            }
        }
        Frame {
            places,
            circles,
            segs,
        }
    }

    fn session_with(asset: CurveAsset, rel: &str) -> EditorSession {
        let mut s = crate::editor::test_session();
        s.curve_editor_open = true;
        s.curve_docked = true;
        s.curve_editing = Some(rel.to_string());
        s.curve_saved_text = asset.to_gecv_string().ok();
        s.curve_draft = Some(asset);
        s.curve_draft_rel = Some(rel.to_string());
        s
    }

    /// Страж (egui-layout-guard), оба варианта пары панели (док/плавающее).
    /// Опорные подписи: rel ассета, «Вид:» и выбранный режим/вид. Плавающее
    /// окно прогреваем кадром (первый прогон — sizing-пасс, шейпов нет).
    #[test]
    fn curve_editor_visible_headless_both_variants() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            let mut world = World::from_scene(&crate::scene::SceneData::demo());
            let mut session = session_with(CurveAsset::default_curve(), "curves/fade.gecv");
            session.curve_docked = docked;
            let f = run(&ctx, &mut world, &mut session, docked);
            let f = run(&ctx, &mut world, &mut session, docked);
            let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
            for needle in ["curves/fade.gecv", "Вид:", "Кривая"] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
        }
    }

    /// Репорт «не могу выбрать 2 кривую»: переключатель А/Б обязан держаться
    /// между кадрами (active_b живёт в памяти egui, не в локальной переменной).
    /// Кликаем «Б» синтетически и читаем persisted-флаг из памяти контекста.
    #[test]
    fn two_curves_b_switch_persists_across_frames() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let asset = CurveAsset::Curve {
            curve: MinMaxCurve::BetweenCurves {
                a: vec![CurveKey(0.0, 0.0), CurveKey(1.0, 1.0)],
                b: vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.0)],
            },
        };
        let mut session = session_with(asset, "curves/two.gecv");
        for _ in 0..2 {
            run(&ctx, &mut world, &mut session, true);
        }
        let f = run(&ctx, &mut world, &mut session, true);
        let b_rect = f
            .places
            .iter()
            .find(|(t, _)| t == "Б")
            .map(|(_, r)| *r)
            .expect("переключатель Б в кадре");
        let click_at = b_rect.center();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events.push(egui::Event::PointerMoved(click_at));
        raw.events.push(egui::Event::PointerButton {
            pos: click_at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::PointerButton {
            pos: click_at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        // Кадр после клика: флаг обязан остаться true.
        run(&ctx, &mut world, &mut session, true);
        let active: bool = ctx
            .memory_mut(|m| m.data.get_persisted(egui::Id::new(("gecv", "active_b"))))
            .unwrap_or(false);
        assert!(active, "Б выбрана и держится между кадрами");
        // Строка точной правки ключа видна (репорт «не могу установить 0/1»).
        let f = run(&ctx, &mut world, &mut session, true);
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        for needle in ["Ключ 1/2", "t ", "значение "] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "строка ключа: «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Страж градиентного вида: виджет стопов и редактор ключа видны.
    #[test]
    fn curve_editor_gradient_mode_visible() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = session_with(CurveAsset::default_gradient(), "curves/fade.gecv");
        let f = run(&ctx, &mut world, &mut session, true);
        let f = run(&ctx, &mut world, &mut session, true);
        let texts: Vec<&str> = f.places.iter().map(|(t, _)| t.as_str()).collect();
        for needle in ["Вид:", "Градиент"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Черновик перечитывается при смене ассета (двойной клик по другому
    /// тайлу), битый файл — явная плашка с «Повторить».
    #[test]
    fn draft_follows_editing_rel() {
        let mut s = session_with(CurveAsset::default_curve(), "curves/a.gecv");
        s.curve_editing = Some("curves/b.gecv".to_string());
        ensure_draft(&mut s, "curves/b.gecv");
        assert!(
            s.curve_draft.is_none(),
            "b.gecv на диске нет — плашка ошибки"
        );
        assert!(s.curve_draft_rel.as_deref() == Some("curves/b.gecv"));
    }

    /// Конверсия режимов: вариант сменился, середина (опорная точка
    /// конверсии) сохраняется. Форма через Constant/Between законно
    /// плоская — сравниваем не форму, а непрерывность значений.
    #[test]
    fn mode_conversion_keeps_shape() {
        let mut c = MinMaxCurve::Curve {
            keys: vec![CurveKey(0.0, 0.0), CurveKey(1.0, 2.0)],
        };
        convert_mode(&mut c, 0);
        assert!(matches!(c, MinMaxCurve::Constant(_)));
        assert_eq!(c.eval(0.5, 0.5), 1.0, "середина 0→2 сохранилась");
        convert_mode(&mut c, 2);
        assert!(matches!(c, MinMaxCurve::Curve { .. }));
        assert_eq!(c.eval(0.0, 0.0), 1.0);
        assert_eq!(c.eval(1.0, 0.0), 1.0);
        convert_mode(&mut c, 3);
        assert!(matches!(c, MinMaxCurve::BetweenCurves { .. }));
        assert_eq!(c.eval(0.5, 0.0), 1.0);
        assert_eq!(c.eval(0.5, 1.0), 1.0);
        convert_mode(&mut c, 1);
        assert!(matches!(c, MinMaxCurve::Between(_, _)));
    }

    /// Регрессия «− портит соседний стоп»: удаление выбранного кнопкой
    /// не должно записывать захваченные до удаления t/color в стоп,
    /// съехавший на освободившийся индекс.
    #[test]
    fn gradient_remove_selected_keeps_neighbor() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let mut session = session_with(CurveAsset::default_gradient(), "curves/g.gecv");
        run(&ctx, &mut world, &mut session, true);
        let f = run(&ctx, &mut world, &mut session, true);
        let minus = f
            .places
            .iter()
            .find(|(t, _)| t == "−")
            .map(|(_, r)| *r)
            .expect("кнопка − в кадре");
        click(&ctx, &mut world, &mut session, minus.center());
        let Some(CurveAsset::Gradient { gradient }) = session.curve_draft.as_ref() else {
            panic!("черновик — градиент");
        };
        assert_eq!(gradient.keys.len(), 1, "один стоп удалён");
        assert_eq!(gradient.keys[0].t, 1.0, "оставшийся — второй стоп (t=1)");
        assert_eq!(
            gradient.keys[0].color,
            [1.0, 1.0, 1.0, 0.0],
            "его t/color не перезаписаны удалённым стопом"
        );
    }

    /// Регрессия «выбор прыгает на чужой стоп»: порядок ключей в векторе
    /// редактор не нормализует (оценка сортирует сама), иначе selected-индекс
    /// после перетаскивания стопа мимо соседа указывал на другой ключ.
    #[test]
    fn gradient_editor_preserves_key_vec_order() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let g = ColorGradient {
            keys: vec![
                crate::particles::GradientKey {
                    t: 0.7,
                    color: [1.0, 0.0, 0.0, 1.0],
                },
                crate::particles::GradientKey {
                    t: 0.3,
                    color: [0.0, 1.0, 0.0, 1.0],
                },
            ],
        };
        let mut session = session_with(CurveAsset::Gradient { gradient: g }, "curves/ord.gecv");
        run(&ctx, &mut world, &mut session, true);
        run(&ctx, &mut world, &mut session, true);
        let Some(CurveAsset::Gradient { gradient }) = session.curve_draft.as_ref() else {
            panic!("черновик — градиент");
        };
        assert_eq!(gradient.keys.len(), 2);
        assert_eq!(gradient.keys[0].t, 0.7, "порядок вектора стабилен");
        assert_eq!(gradient.keys[1].t, 0.3);
        assert_eq!(
            gradient.eval(0.3),
            [0.0, 1.0, 0.0, 1.0],
            "оценка по t не зависит от порядка вектора"
        );
    }

    /// Батч правок «удаление + драг в одном кадре»: удаления применяются
    /// первыми по убыванию индекса — иначе сдвиг вектора тащил индексы
    /// за границу (panic).
    #[test]
    fn apply_curve_edits_mixed_batch_is_safe() {
        let mut keys = vec![CurveKey(0.0, 0.0), CurveKey(0.5, 1.0), CurveKey(1.0, 2.0)];
        let dirty = apply_curve_edits(&mut keys, vec![(0, f32::NAN, 0.0), (2, 0.4, 5.0)]);
        assert!(dirty);
        assert_eq!(keys, vec![CurveKey(0.5, 1.0), CurveKey(0.4, 5.0)]);
        // Соседние удаления одним батчем.
        let mut keys = vec![CurveKey(0.0, 0.0), CurveKey(0.5, 1.0), CurveKey(1.0, 2.0)];
        apply_curve_edits(&mut keys, vec![(2, f32::NAN, 0.0), (1, f32::NAN, 0.0)]);
        assert_eq!(keys, vec![CurveKey(0.0, 0.0)]);
        // Индекс вне границ после удалений — игнор, не panic.
        let mut keys = vec![CurveKey(0.0, 0.0), CurveKey(1.0, 1.0)];
        apply_curve_edits(&mut keys, vec![(1, f32::NAN, 0.0), (1, 0.9, 3.0)]);
        assert_eq!(keys, vec![CurveKey(0.0, 0.0)]);
    }

    /// Репорт «невозможно настроить»: ключи, сблизившиеся к ~0.2, давали
    /// видимый диапазон ~0.1, и драг (кламп к видимому) не мог увести
    /// значение дальше ~0.05 за жест. Пол диапазона: за жест — минимум
    /// единица; широкие диапазоны пол не режет.
    #[test]
    fn curve_value_range_has_floor() {
        let (vmin, vmax) = curve_value_range(&[CurveKey(0.0, 0.2063), CurveKey(1.0, 0.15)], &[]);
        assert!(
            vmax - vmin >= 1.0,
            "диапазон не схлопывается: {vmin}..{vmax}"
        );
        assert!(vmin < 0.15 && vmax > 0.2063, "ключи видны: {vmin}..{vmax}");
        let (vmin, vmax) = curve_value_range(&[CurveKey(0.0, 0.0), CurveKey(1.0, 3.0)], &[]);
        assert!(
            (vmax - vmin - 4.0).abs() < 1e-4,
            "широкий диапазон: паддинг 0.5, пол не применён: {vmin}..{vmax}"
        );
        // Выходные ключи дефолтной кривой (1.0 → 0.2) — без изменений по сути.
        let (vmin, vmax) = curve_value_range(&[CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)], &[]);
        assert!(vmax > 1.0 && vmin < 0.2, "паддинг на месте: {vmin}..{vmax}");
    }

    /// Репорт «одна точка двигает все точки»: диапазон автоподгонялся под
    /// ключи на каждом кадре драга, и холст со всеми ключами визуально ехал
    /// за перетаскиваемым. Диапазон заморожен, пока кнопка нажата: ключи,
    /// которые не трогаем, обязаны стоять на месте в пикселях все кадры жеста.
    #[test]
    fn curve_drag_keeps_other_keys_still() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        let asset = CurveAsset::Curve {
            curve: MinMaxCurve::Curve {
                keys: vec![CurveKey(0.0, 0.45), CurveKey(0.5, 0.5), CurveKey(1.0, 0.55)],
            },
        };
        let mut session = session_with(asset, "curves/drag.gecv");
        run(&ctx, &mut world, &mut session, true);
        let f = run(&ctx, &mut world, &mut session, true);
        let before = f.circles.clone();
        assert_eq!(before.len(), 3, "три ключа на канвасе: {before:?}");
        let press_at = before[1];
        // Жест: нажали средний ключ, ведём вверх 6 кадров по 12px, отпускаем.
        // Правка ключа применяется после отрисовки кадра, поэтому кадр N
        // показывает позицию от кадра N−1 — жестом реально тянем 5 кадров.
        run_events(
            &ctx,
            &mut world,
            &mut session,
            vec![
                egui::Event::PointerMoved(press_at),
                egui::Event::PointerButton {
                    pos: press_at,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        let mut travel = 0.0f32;
        for step in 1..=6 {
            let pos = press_at - egui::vec2(0.0, 12.0 * step as f32);
            let f = run_events(
                &ctx,
                &mut world,
                &mut session,
                vec![egui::Event::PointerMoved(pos)],
            );
            assert_eq!(f.circles.len(), 3, "ключи не пропадают за кадр драга");
            for idx in [0usize, 2] {
                assert!(
                    (f.circles[idx] - before[idx]).length() < 0.5,
                    "ключ {} поехал за жест: {:?} → {:?} (шаг {step})",
                    idx + 1,
                    before[idx],
                    f.circles[idx]
                );
            }
            travel = before[1].y - f.circles[1].y;
        }
        assert!(
            travel > 40.0,
            "перетаскиваемый ключ реально двигается: {travel}"
        );
    }

    /// Сетка значений привязана к координатам: шаг — «круглое» число
    /// (1/2/5 × 10ⁿ), строк 2–8 на спан (регрессия «сетка не привязана
    /// к системе координат»).
    #[test]
    fn nice_value_step_is_round_and_fits_span() {
        let cases = [
            (1.0f32, 0.2f32),
            (4.5, 1.0),
            (0.08, 0.02),
            (30.0, 10.0),
            (12.0, 5.0),
        ];
        for (span, want) in cases {
            let step = nice_value_step(span);
            assert!(
                (step - want).abs() < 1e-6,
                "span {span}: шаг {step}, ждал {want}"
            );
            assert!(
                span / step >= 2.0,
                "span {span}: строк меньше двух ({})",
                span / step
            );
        }
        // Вырожденный спан не ломает логарифм.
        assert!(nice_value_step(0.0) > 0.0);
    }

    /// Опорные оси: ноль значения — красная горизонталь через канвас,
    /// ноль времени — зелёная вертикаль у левой кромки. Диапазон всегда
    /// включает [0,1] — оси видны для любой кривой (регрессия «нужны
    /// красная и зелёная линия для определения 0»).
    #[test]
    fn curve_canvas_draws_value_reference_lines() {
        let ctx = egui::Context::default();
        let mut world = World::from_scene(&crate::scene::SceneData::demo());
        for (rel, keys) in [
            (
                "curves/refs.gecv",
                vec![CurveKey(0.0, -1.0), CurveKey(1.0, 1.0)],
            ),
            (
                "curves/fade.gecv",
                vec![CurveKey(0.0, 1.0), CurveKey(1.0, 0.2)],
            ),
        ] {
            let asset = CurveAsset::Curve {
                curve: MinMaxCurve::Curve { keys },
            };
            let mut session = session_with(asset, rel);
            run(&ctx, &mut world, &mut session, true);
            let f = run(&ctx, &mut world, &mut session, true);
            let segs_of = |c: egui::Color32| -> Vec<(egui::Pos2, egui::Pos2)> {
                f.segs
                    .iter()
                    .filter(|(_, _, sc)| *sc == c)
                    .map(|(a, b, _)| (*a, *b))
                    .collect()
            };
            let red = segs_of(ZERO_LINE_COLOR);
            assert!(
                red.iter().any(|(a, b)| (a.y - b.y).abs() < 0.5),
                "{rel}: нет красной горизонтали значения 0"
            );
            let green = segs_of(T_ZERO_LINE_COLOR);
            let left_x = f.circles.first().expect("ключ t=0 в кадре").x;
            assert!(
                green
                    .iter()
                    .any(|(a, b)| (a.x - b.x).abs() < 0.5 && (a.x - left_x).abs() < 1.5),
                "{rel}: нет зелёной вертикали t=0 у левой кромки"
            );
            // Слабые пунктирные оси единицы: красная горизонталь значения 1
            // (отрезки короткие — тире) и зелёная вертикаль t=1 у правой
            // кромки. Базовая линия [0,1] в диапазоне всегда — обе есть.
            let dashes_of = |c: egui::Color32| -> Vec<(egui::Pos2, egui::Pos2)> {
                f.segs
                    .iter()
                    .filter(|(_, _, sc)| *sc == c)
                    .map(|(a, b, _)| (*a, *b))
                    .collect()
            };
            let red_one = dashes_of(ONE_VALUE_COLOR);
            assert!(
                red_one
                    .iter()
                    .any(|(a, b)| (a.y - b.y).abs() < 0.5 && (a.x - b.x).abs() < 30.0),
                "{rel}: нет слабой красной пунктирной горизонтали значения 1"
            );
            let right_x = f.circles.last().expect("ключ t=1 в кадре").x;
            let green_one = dashes_of(T_ONE_LINE_COLOR);
            assert!(
                green_one.iter().any(|(a, b)| {
                    (a.x - b.x).abs() < 0.5
                        && (a.y - b.y).abs() < 30.0
                        && (a.x - right_x).abs() < 1.5
                }),
                "{rel}: нет слабой зелёной пунктирной вертикали t=1 у правой кромки"
            );
        }
    }

    /// Синтетический клик по точке экрана (кнопка в кадре панели).
    fn click(ctx: &egui::Context, world: &mut World, session: &mut EditorSession, at: egui::Pos2) {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        raw.events.push(egui::Event::PointerMoved(at));
        raw.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: egui::Modifiers::NONE,
        });
        raw.events.push(egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                docked_ui(ui, world, session);
            });
        });
        full.textures_delta.clear();
    }
}
