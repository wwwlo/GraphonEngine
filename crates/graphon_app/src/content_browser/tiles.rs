//! Тайлы и листинг: tile_*, форматирование времени/размеров, kind_of_*/delete_targets (этап R7: механический вынос без изменения логики).
use super::*;


/// Каркас тайла: фон, иконка, выделение, подпись, тултип. Возвращает
/// response — клики/двойные клики/драг на усмотрение вызывающего.
/// Ячейка ассета по текущему [`ViewMode`] (общий вход для всех типов
/// ассетов): иконные режимы рисуют `paint` в квадрат с подписью снизу,
/// компактные — глиф типа и текст. Возвращает response для действий типа
/// (двойной клик/драг/контекст-меню остаются в вызывающем коде).
pub(crate) fn tile_frame(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    meta: (u64, Option<std::time::SystemTime>),
    key: &str,
    label: &str,
    tooltip: String,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    match session.browser.view {
        // Все три иконных режима — сетка квадратов с подписью ПОД иконкой
        // (как в проводнике); различие только в размере ячейки.
        ViewMode::LargeIcons | ViewMode::Icons | ViewMode::SmallIcons => {
            tile_grid(ui, session, key, label, tooltip, paint)
        }
        ViewMode::List => {
            tile_compact(ui, session, kind, key, label, tooltip, ui.available_width())
        }
        ViewMode::Tiles => tile_tiles(ui, session, kind, key, label, tooltip),
        ViewMode::Details => tile_details(ui, session, kind, meta, key, label, tooltip),
    }
}

/// Подложка компактной строки/ячейки: фон по hover/выделению, штрих у
/// выделенной. Возвращает (response, прямоугольник контента); выбор
/// (session.browser.selected) делает вызывающий код.
pub(crate) fn row_base(
    ui: &mut egui::Ui,
    session: &EditorSession,
    key: &str,
    size: Vec2,
) -> (egui::Response, Rect) {
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    let bg = if selected {
        ACCENT.gamma_multiply(0.22)
    } else if resp.hovered() {
        TILE_BG_HOVER
    } else {
        Color32::TRANSPARENT
    };
    ui.painter().rect_filled(rect, 3.0, bg);
    if selected {
        ui.painter()
            .rect_stroke(rect, 3.0, Stroke::new(1.2, ACCENT), StrokeKind::Inside);
    }
    (resp, rect)
}

/// Иконные режимы (крупные/обычные/мелкие): сетка квадратных ячеек
/// «иконка + подпись снизу». Ячейка — ОДНО allocation на всю площадь
/// (иконка + подпись): дочерний scope (ui.vertical) в wrapped-ряду не проходит
/// wrap-проверку egui (scope_dyn резервирует место без next_space), и сетка
/// уезжает в одну бесконечную ленту. Подпись рисуем в new_child, прижатом к
/// нижней полосе ячейки (new_child место у ряда не отъедает), ответ строим
/// через ui.interact поверх квадрата иконки — поведение тайла как раньше.
pub(crate) fn tile_grid(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    tooltip: String,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    let (tile, tile_w) = match session.browser.view {
        ViewMode::LargeIcons => (vec2(124.0, 124.0), 128.0),
        // Мелкие: иконка 52, подпись пошире (96) — имя читается.
        ViewMode::SmallIcons => (vec2(52.0, 52.0), 96.0),
        _ => (TILE, TILE_W),
    };
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    // Ячейка во всю ширину подписи; иконка — центрированный квадрат в верхней
    // части (у мелких подпись шире иконки: без центрирования значок
    // прижимается к левому краю).
    let (cell, _) = ui.allocate_exact_size(vec2(tile_w, tile.x + LABEL_H + 2.0), Sense::hover());
    let square =
        Rect::from_center_size(Pos2::new(cell.center().x, cell.top() + tile.x * 0.5), tile);
    let r = ui.interact(
        square,
        ui.id().with(("cb_tile", key)),
        Sense::click_and_drag(),
    );
    let bg = if r.hovered() { TILE_BG_HOVER } else { TILE_BG };
    ui.painter().rect_filled(square, 4.0, bg);
    paint(ui.painter(), square);
    if selected {
        ui.painter()
            .rect_stroke(square, 4.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
    }
    if r.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    // Подпись под иконкой: обрезка длинных имён (Label::truncate) и центровка,
    // как раньше — только теперь в своём Ui поверх нижней полосы ячейки.
    let mut label_ui = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(Rect::from_min_max(
                Pos2::new(cell.left(), square.bottom() + 2.0),
                cell.right_bottom(),
            ))
            .layout(egui::Layout::top_down(egui::Align::Center)),
    );
    label_ui.add_sized(
        [tile_w, LABEL_H],
        egui::Label::new(egui::RichText::new(label).small())
            .truncate()
            .halign(egui::Align::Center),
    );
    r.on_hover_text(tooltip)
}

/// Мелкие значки / список: иконка типа + имя в одну строку; `width` —
/// ширина ячейки (фикс. у мелких значков с переносом, вся строка у списка).
pub(crate) fn tile_compact(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    key: &str,
    label: &str,
    tooltip: String,
    width: f32,
) -> egui::Response {
    let (resp, rect) = row_base(ui, session, key, vec2(width, ROW_H));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 12.0, rect.center().y),
            vec2(16.0, 16.0),
        ),
        kind,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 24.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        if resp.hovered() || resp.clicked() {
            Color32::WHITE
        } else {
            TEXT
        },
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Плитка: средняя иконка слева, имя и тип справа.
pub(crate) fn tile_tiles(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    key: &str,
    label: &str,
    tooltip: String,
) -> egui::Response {
    let (resp, rect) = row_base(ui, session, key, vec2(TILES_W, 44.0));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 26.0, rect.center().y),
            vec2(34.0, 34.0),
        ),
        kind,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.center().y - 7.0),
        egui::Align2::LEFT_CENTER,
        label,
        FontId::proportional(12.5),
        TEXT,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 48.0, rect.center().y + 8.0),
        egui::Align2::LEFT_CENTER,
        kind_name(kind),
        FontId::proportional(10.5),
        GHOST,
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Таблица: строка с колонками имя / тип / размер / изменён (шапка —
/// [`details_header`], ширины — те же константы).
pub(crate) fn tile_details(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    kind: AssetKind,
    meta: (u64, Option<std::time::SystemTime>),
    key: &str,
    label: &str,
    tooltip: String,
) -> egui::Response {
    let width = (ui.available_width() - 2.0).max(240.0);
    let (resp, rect) = row_base(ui, session, key, vec2(width, ROW_H));
    paint_kind_small(
        ui.painter(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 12.0, rect.center().y),
            vec2(16.0, 16.0),
        ),
        kind,
    );
    // Тексты — свои дочерние Ui поверх уже выделенной строки (обрезка
    // длинных имён через Label::truncate).
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.add_space(24.0);
    let name_w = (width - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
    row.add_sized(
        [name_w, ROW_H],
        egui::Label::new(egui::RichText::new(label).size(12.5)).truncate(),
    );
    row.add_sized(
        [COL_KIND, ROW_H],
        egui::Label::new(egui::RichText::new(kind_name(kind)).small().color(TEXT)),
    );
    let (size, mtime) = meta;
    let size_text = if kind == AssetKind::Folder {
        String::new()
    } else {
        size_string(size)
    };
    row.add_sized(
        [COL_SIZE, ROW_H],
        egui::Label::new(egui::RichText::new(size_text).small().color(TEXT)),
    );
    row.add_sized(
        [COL_MTIME, ROW_H],
        egui::Label::new(egui::RichText::new(mtime_text(mtime)).small().color(TEXT)),
    );
    if resp.clicked() {
        let ctrl = ui.input(|i| i.modifiers.ctrl);
        let shift = ui.input(|i| i.modifiers.shift);
        session.browser.click_select(key, ctrl, shift);
    }
    resp.on_hover_text(tooltip)
}

/// Шапка таблицы (рисуется один раз перед строками, ширины колонок —
/// те же, что в [`tile_details`]).
pub(crate) fn details_header(ui: &mut egui::Ui) {
    let width = (ui.available_width() - 2.0).max(240.0);
    let name_w = (width - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let head = |ui: &mut egui::Ui, w: f32, text: &str| {
            ui.add_sized(
                [w, 18.0],
                egui::Label::new(egui::RichText::new(text).small().strong().color(GHOST)),
            );
        };
        head(ui, name_w, "Имя");
        head(ui, COL_KIND, "Тип");
        head(ui, COL_SIZE, "Размер");
        head(ui, COL_MTIME, "Изменён");
    });
    ui.separator();
}

/// Время изменения в локальной зоне («ГГГГ-ММ-ДД ЧЧ:ММ»); не читалось — «—».
pub(crate) fn mtime_text(modified: Option<std::time::SystemTime>) -> String {
    modified
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| format_unix_local(d.as_secs()))
        .unwrap_or_else(|| "—".to_string())
}

/// Секунды эпохи → «ГГГГ-ММ-ДД ЧЧ:ММ» локального времени. Windows —
/// смещение зоны через GetTimeZoneInformation (с поправой DST), прочие —
/// UTC (shortcut: только Windows-редактор, для иных ОС — chrono/tz).
pub(crate) fn format_unix_local(secs: u64) -> String {
    let offset = local_offset_secs(secs);
    let secs = (secs as i64 + offset).max(0) as u64;
    let (y, m, d, h, mi) = civil_parts(secs);
    format!("{y:04}-{m:02}-{d:02} {h:02}:{mi:02}")
}

/// Активное смещение локальной зоны в секундах (UTC = локальное + смещение
/// со знаком минус). Не-Windows — 0.
#[cfg(windows)]
pub(crate) fn local_offset_secs(_secs: u64) -> i64 {
    // GetTimeZoneInformation → 0 unknown / 1 standard / 2 daylight
    // (констант TIME_ZONE_ID_* в windows-sys 0.59 нет).
    use windows_sys::Win32::System::Time::GetTimeZoneInformation;
    unsafe {
        let mut tzi: windows_sys::Win32::System::Time::TIME_ZONE_INFORMATION = std::mem::zeroed();
        let extra = match GetTimeZoneInformation(&mut tzi) {
            2 => tzi.DaylightBias,
            1 => tzi.StandardBias,
            _ => 0,
        };
        -((tzi.Bias as i64 + extra as i64) * 60)
    }
}

#[cfg(not(windows))]
pub(crate) fn local_offset_secs(_secs: u64) -> i64 {
    0
}

/// Секунды эпохи → (год, месяц, день, час, минута) — UTC; алгоритм
/// civil-from-days (H. Hinnant).
pub(crate) fn civil_parts(secs: u64) -> (i64, u32, u32, u32, u32) {
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = if m <= 2 { y + 1 } else { y };
    (y, m, d, (rem / 3600) as u32, ((rem % 3600) / 60) as u32)
}

// ─── Иконки (рисование — без зависимости от глифов шрифта) ─────────────


// ─── Панель «Параметры» и контекст-меню (этап 15e) ──────────────────────

/// rel ассета из ключа выделения: «file:rel#имя» → rel; виртуальные ключи
/// (процедурные меши, папки) — None.
pub(crate) fn rel_from_key(key: &str) -> Option<String> {
    let rest = key.strip_prefix("file:").unwrap_or(key);
    let rel = rest.split('#').next().unwrap_or(rest);
    if rel.is_empty() || !rel.contains('.') || rel.starts_with(':') {
        return None;
    }
    Some(rel.to_string())
}

/// Цели безвозвратного удаления из выделения браузера: якорь + extras,
/// ключи нормализуются в rel («file:rel#имя» → rel), дубли схлопываются,
/// встроенные примитивы и протухшие ключи (нет на диске) отсекаются.
/// is_dir — папка по диску (папки удаляются рекурсивно).
pub(crate) fn delete_targets(browser: &Browser, root: &Path) -> Vec<(String, bool)> {
    let mut out: Vec<(String, bool)> = Vec::new();
    let mut keys: Vec<&str> = Vec::new();
    if let Some(a) = &browser.selected {
        keys.push(a);
    }
    keys.extend(browser.selected_extra.iter().map(String::as_str));
    for key in keys {
        // rel из ключа; папки — голый rel без «file:» и точки (rel_from_key
        // их режет) — ключ берём как есть.
        let rel = match rel_from_key(key) {
            Some(r) => r,
            None if !key.contains('.') && !key.starts_with(':') => key.to_string(),
            None => continue,
        };
        if out.iter().any(|(r, _)| *r == rel) {
            continue;
        }
        let path = root.join(&rel);
        let is_dir = path.is_dir();
        if !is_dir && !path.is_file() {
            continue; // встроенные меши («cube») и протухшие ключи
        }
        out.push((rel, is_dir));
    }
    out
}

/// Тип ассета по ключу тайла — для доп. ключей мультивыделения при дропе
/// во вьюпорт: ключи библиотеки «file:…#имя» и встроенные примитивы —
/// меши, прочее — classify по имени файла.
pub(crate) fn kind_of_key(key: &str) -> Option<AssetKind> {
    if key.starts_with("file:") || matches!(key, "plane" | "cube" | "sphere") {
        return Some(AssetKind::Mesh);
    }
    let rel = rel_from_key(key)?;
    classify(last_seg(&rel))
}

/// Тип ассета по rel (для панели параметров).
pub(crate) fn kind_of_rel(rel: &str) -> Option<AssetKind> {
    classify(last_seg(rel))
}

/// Русское имя типа.
pub(crate) fn kind_name(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh => "Меш",
        AssetKind::Texture => "Текстура",
        AssetKind::Scene => "Сцена",
        AssetKind::Prefab => "Префаб",
        AssetKind::Sound => "Звук",
        AssetKind::Skeleton => "Скелет",
        AssetKind::AnimationClip => "Клипы анимации",
        AssetKind::ShaderGraph => "Шейдер-граф",
        AssetKind::MaterialInstance => "Материал-инстанс",
        AssetKind::Material => "Материал",
        AssetKind::DecalMaterial => "Материал декали",
        AssetKind::BehaviorGraph => "Визуальный скрипт",
        AssetKind::ShaderCode => "Шейдер (wgsl)",
        AssetKind::ShaderFunction => "Шейдер-функция",
        AssetKind::Curve => "Кривая",
        AssetKind::InputMap => "Карта ввода",
        AssetKind::NavMesh => "Навмеш",
        AssetKind::NlaComposition => "NLA-композиция",
        AssetKind::Folder => "Папка",
    }
}

/// «N мин/ч/дн назад» по секундам mtime (без chrono — относительный возраст
/// достаточен для панели параметров).
pub(crate) fn age_string(mtime_secs: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let d = now.saturating_sub(mtime_secs);
    if d < 90 {
        "только что".into()
    } else if d < 3600 {
        format!("{} мин назад", d / 60)
    } else if d < 86_400 {
        format!("{} ч назад", d / 3600)
    } else {
        format!("{} дн назад", d / 86_400)
    }
}

/// Человекочитаемый размер.
pub(crate) fn size_string(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} Б")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} КБ", bytes as f32 / 1024.0)
    } else {
        format!("{:.1} МБ", bytes as f32 / (1024.0 * 1024.0))
    }
}

/// Маска каналов для превью текстуры (этап 15e): один канал из RGB —
/// градации серого, несколько — обычные каналы с нулём выключенных,
/// выключенная альфа — непрозрачность.
pub(crate) fn apply_channel_mask(rgba: &[u8], mask: [bool; 4]) -> Vec<u8> {
    let count = mask.iter().filter(|b| **b).count();
    let mut out = Vec::with_capacity(rgba.len());
    for px in rgba.chunks_exact(4) {
        if count == 0 {
            out.extend_from_slice(&[40, 40, 40, 255]);
            continue;
        }
        if count == 1 {
            // Единственный канал (в т.ч. альфа) — градации серого, показ
            // непрозрачный.
            let idx = mask.iter().position(|b| *b).unwrap_or(0);
            let v = px[idx];
            out.extend_from_slice(&[v, v, v, 255]);
        } else {
            let mut q = [px[0], px[1], px[2], px[3]];
            for c in 0..3 {
                if !mask[c] {
                    q[c] = 0;
                }
            }
            if !mask[3] {
                q[3] = 255;
            }
            out.extend_from_slice(&q);
        }
    }
    out
}

