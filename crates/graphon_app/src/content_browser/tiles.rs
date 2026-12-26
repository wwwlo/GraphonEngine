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
    #[cfg(test)]
    {
        session.browser.viewport_probe.tiles += 1;
    }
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

fn scroll_to_selection(ui: &egui::Ui, browser: &mut Browser, key: &str, rect: Rect) {
    if browser.scroll_to_selection
        && browser.selected.as_deref() == Some(key)
        && !ui.is_sizing_pass()
    {
        ui.scroll_to_rect_animation(
            rect,
            Some(egui::Align::Center),
            egui::style::ScrollAnimation::none(),
        );
        browser.scroll_to_selection = false;
    }
}

/// Подложка компактной строки/ячейки: фон по hover/выделению, штрих у
/// выделенной. Возвращает (response, прямоугольник контента); выбор
/// (session.browser.selected) делает вызывающий код.
pub(crate) fn row_base(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    key: &str,
    size: Vec2,
) -> (egui::Response, Rect) {
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::click_and_drag());
    scroll_to_selection(ui, &mut session.browser, key, rect);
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

pub(super) fn icon_size(mode: ViewMode) -> (Vec2, f32) {
    match mode {
        ViewMode::LargeIcons => (vec2(124.0, 124.0), 128.0),
        // Мелкие: иконка 52, подпись пошире (96) — имя читается.
        ViewMode::SmallIcons => (vec2(52.0, 52.0), 96.0),
        _ => (TILE, TILE_W),
    }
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
    let (tile, tile_w) = icon_size(session.browser.view);
    let selected = session.browser.selected.as_deref() == Some(key)
        || session.browser.selected_extra.iter().any(|k| k == key);
    // Ячейка во всю ширину подписи; иконка — центрированный квадрат в верхней
    // части (у мелких подпись шире иконки: без центрирования значок
    // прижимается к левому краю).
    let (cell, _) = ui.allocate_exact_size(vec2(tile_w, tile.x + LABEL_H + 2.0), Sense::hover());
    scroll_to_selection(ui, &mut session.browser, key, cell);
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
    // A long filename must not paint into the next virtual cell.
    ui.painter().with_clip_rect(rect).text(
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
    // The entire row owns click/drag. Selectable text would intercept Shift
    // clicks on the filename while clicks on the surrounding padding succeed.
    row.add_space(24.0);
    let name_w = (width - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
    row.add_sized(
        [name_w, ROW_H],
        egui::Label::new(egui::RichText::new(label).size(12.5))
            .selectable(false)
            .truncate(),
    );
    row.add_sized(
        [COL_KIND, ROW_H],
        egui::Label::new(egui::RichText::new(kind_name(kind)).small().color(TEXT))
            .selectable(false),
    );
    let (size, mtime) = meta;
    let size_text = if kind == AssetKind::Folder {
        String::new()
    } else {
        size_string(size)
    };
    row.add_sized(
        [COL_SIZE, ROW_H],
        egui::Label::new(egui::RichText::new(size_text).small().color(TEXT)).selectable(false),
    );
    row.add_sized(
        [COL_MTIME, ROW_H],
        egui::Label::new(egui::RichText::new(mtime_text(mtime)).small().color(TEXT))
            .selectable(false),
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
    for rel in browser.selected_source_rels() {
        let path = root.join(&rel);
        let is_dir = path.is_dir();
        if !is_dir && !path.is_file() {
            continue; // встроенные меши («cube») и протухшие ключи
        }
        out.push((rel, is_dir));
    }
    normalize_deletion_targets(out)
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
        AssetKind::Material => "Материал",
        AssetKind::DecalMaterial => "Материал декали",
        AssetKind::BehaviorGraph => "Визуальный скрипт",
        AssetKind::UiDocument => "Интерфейс",
        AssetKind::ShaderCode => "Шейдер (wgsl)",
        AssetKind::ShaderFunction => "Шейдер-функция",
        AssetKind::Curve => "Кривая",
        AssetKind::InputMap => "Карта ввода",
        AssetKind::NavMesh => "Навмеш",
        AssetKind::NlaComposition => "NLA-композиция",
        AssetKind::AnimMachine => "Анимационная машина",
        AssetKind::Sequence => "Последовательность",
        AssetKind::DeformableAsset => "Деформируемый меш",
        AssetKind::DeformableMaterial => "Физический материал",
        AssetKind::SdfCollider => "SDF-коллайдер",
        AssetKind::ColorLut => "3D Color LUT",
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

// ─── Тайлы по типам ассетов (entry_tiles, этап R12: механический вынос
// без изменения логики) ─────────────────────────────────────────────────

/// Ячейка ассета листинга: диспетчер на тайл по типу (см. `*_tile` ниже).
/// Тяжёлые случаи (превью шейдер-графов/материалов, пучки glTF) — свои
/// функции; простые — тайл-фрейм + действия двойного клика + обвязка драга.
pub(crate) fn entry_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
    match e.kind {
        // Исходник шейдера (SG14b/SG16): двойной клик — «Импорт как граф»;
        // драг — назначить выделенному рукописным материалом. Ошибки
        // импорта/валидации — в модалку отчёта, не в тихий лог.
        AssetKind::ShaderCode => shader_code_tile(ui, world, session, e),
        // Функция (SG19): двойной клик — редактор графа (панель умеет
        // kind: function), драг — на холст шаблонного/свободного графа:
        // дроп спавнит FunctionCall с сигнатурой (sg_canvas_surface).
        AssetKind::ShaderFunction => shader_function_tile(ui, world, session, e),
        // Кривая/градиент (.gecv): двойной клик — редактор кривой, драг —
        // на поле кривой в панели частиц (пикер забирает груз в том же
        // кадре — см. drop_payload, ветка Curve).
        AssetKind::Curve => curve_tile(ui, world, session, e),
        AssetKind::InputMap => input_map_tile(ui, world, session, e),
        AssetKind::NavMesh => navmesh_tile(ui, world, session, e),
        AssetKind::NlaComposition => nla_tile(ui, world, session, e),
        AssetKind::AnimMachine => machine_tile(ui, world, session, e),
        AssetKind::Sequence => sequence_tile(ui, world, session, e),
        AssetKind::DeformableAsset | AssetKind::DeformableMaterial | AssetKind::SdfCollider | AssetKind::ColorLut => {
            data_asset_tile(ui, world, session, e)
        }
        AssetKind::Folder => folder_tile(ui, world, session, e),
        AssetKind::Mesh => mesh_entry_tiles(ui, world, session, previews, e),
        AssetKind::Texture => texture_tile(ui, world, session, e),
        AssetKind::Scene => scene_tile(ui, world, session, e),
        AssetKind::Prefab => prefab_tile(ui, world, session, e),
        AssetKind::Sound => sound_tile(ui, world, session, e),
        AssetKind::ShaderGraph => shader_graph_tile(ui, world, session, previews, e),
        AssetKind::Material => material_tile(ui, world, session, previews, e),
        // Материал декали .gdm (50b): превью нет (плоское пятно, не шар);
        // двойной клик — в инспектор выделенной декали (50c), драг —
        // назначить выделенной декали.
        AssetKind::DecalMaterial => decal_material_tile(ui, world, session, e),
        AssetKind::BehaviorGraph => behavior_graph_tile(ui, world, session, e),
        AssetKind::UiDocument => ui_doc_tile(ui, world, session, e),
        AssetKind::Skeleton => skeleton_tile(ui, world, session, e),
        // Клипы анимации (.gean, AN1): данные скиновых мешей — вливаются
        // в скин при его загрузке (merge по имени скелета), не спавнятся.
        AssetKind::AnimationClip => animation_clip_tile(ui, world, session, e),
    }
}

/// Общая обвязка тайла: груз DnD при старте драга и контекст-меню ассета.
/// Отпускание исполняет общий финализатор в конце UI-кадра. Ключ груза — отдельным параметром: большинство
/// тайлов грузит rel, текстуры/звуки — полный путь «assets/rel».
fn tile_drag_and_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    resp: &egui::Response,
    kind: AssetKind,
    key: &str,
    label: &str,
    rel: &str,
) {
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset {
                key: key.to_string(),
                label: label.to_string(),
                kind,
                rel: rel.to_string(),
            },
        );
    }
    asset_context_menu(resp, world, session, rel, kind, None);
}

/// Исходник шейдера (SG14b/SG16): двойной клик — «Импорт как граф», драг —
/// назначить выделенному рукописным материалом.
fn shader_code_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_graph_big(p, r);
        },
    );
    if resp.double_clicked() {
        import_wgsl_as_graph(world, session, &rel);
        ui.ctx().request_repaint();
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Функция (SG19): двойной клик — редактор графа.
fn shader_function_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_graph_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.shader_editing = Some(rel.clone());
        // Как у .gsg: окно редактора обязано ОТКРЫТЬСЯ — иначе при
        // закрытом редакторе двойной клик молча терялся (фикс SG22e).
        session.shader_editor_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Shader);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Кривая/градиент (.gecv): двойной клик — редактор кривой.
fn curve_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_curve_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.curve_editing = Some(rel.clone());
        // Как у .gsg: окно обязано ОТКРЫТЬСЯ — иначе при закрытом
        // редакторе двойной клик молча теряется (фикс SG22e).
        session.curve_editor_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Curve);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Карта ввода (.geim): двойной клик открывает окно «Ввод».
fn input_map_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_input_map_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.input_window_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Input);
    }
    asset_context_menu(&resp, world, session, &rel, e.kind, None);
}

/// Навмеш (.genav): двойной клик — окно «Навмеш».
fn navmesh_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_navmesh_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.navmesh_window_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Navmesh);
    }
    asset_context_menu(&resp, world, session, &rel, e.kind, None);
}

/// NLA-композиция (.genla): двойной клик — окно «НЛА».
fn nla_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_nla_big(p, r);
        },
    );
    if resp.double_clicked() {
        // Как у .gecv: окно обязано ОТКРЫТЬСЯ — иначе при закрытом
        // редакторе двойной клик молча теряется.
        session.nla_editing = Some(rel.clone());
        session.nla_window_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Nla);
    }
    // Драг — груз .genla: дроп на «NLA:» в инспекторе.
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Анимационная машина (.geam): двойной клик — окно «Анимационная машина».
fn machine_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            paint_machine_big(p, r);
        },
    );
    if resp.double_clicked() {
        // Как у .genla: окно обязано ОТКРЫТЬСЯ — иначе двойной клик
        // при закрытом редакторе молча теряется.
        session.machine_editing = Some(rel.clone());
        session.machine_window_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Machine);
    }
    // Драг — груз .geam: дроп на «Аниматор:» в инспекторе.
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Последовательность .geseq: двойной клик — окно «Последовательность»
/// (таймлайн сцены); во вьюпорт не спавнится.
fn sequence_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| {
            crate::content_browser::icons::paint_sequence_big(p, r);
        },
    );
    if resp.double_clicked() {
        crate::sequence_editor::request_open_sequence(world, session, rel.clone());
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Sequence);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Папка: двойной клик — навигация; drop ассета — перенос в соседнюю папку;
/// контекст-меню — удаление.
fn folder_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        e.rel.clone(),
        |p, r| paint_folder_big(p, r),
    );
    folder_drag_source(ui, session, &resp, &rel);
    folder_drop_target(ui, session, &resp, &rel);
    if resp.double_clicked() {
        if session.browser.navigate(&rel) {
            session.browser.select_single(&rel);
        } else {
            session.add_toast(crate::toast::Kind::Warn, "Папка больше недоступна");
        }
    }
    folder_context_menu(&resp, world, session, &rel);
}
fn texture_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let thumb = session
        .browser
        .view
        .draws_thumbnails()
        .then(|| texture_thumb(ui, session, &rel))
        .flatten();
    let tex_id = thumb.as_ref().map(|t| t.id());
    let aspect = thumb
        .as_ref()
        .map(|t| (t.size()[0] as f32, t.size()[1] as f32));
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        move |p, r| match (tex_id, aspect) {
            (Some(id), Some((w, h))) => paint_image(p, r, id, w, h),
            _ => paint_tex_placeholder(p, r),
        },
    );
    if resp.double_clicked() {
        let source = std::path::Path::new(ROOT).join(&rel);
        if crate::asset_ids::blue_noise_parameters_of(&source).is_some() {
            match crate::blue_noise::ui::WindowState::from_asset(&source) {
                Ok(generator) => session.blue_noise_generator = Some(generator),
                Err(error) => log::error!(
                    "Cannot reopen generated noise {}: {}",
                    source.display(),
                    error
                ),
            }
        } else {
            assign_texture_to_selected(world, session, &rel);
        }
    }
    // Драг — груз: дроп на холст шейдер-графа ставит ноду
    // ConstantTexture (ключ — полный путь библиотеки, как у ноды);
    // дроп на вьюпорт/декаль/дерево — по kind в drop_payload.
    tile_drag_and_menu(
        ui,
        world,
        session,
        &resp,
        e.kind,
        &format!("{ROOT}/{rel}"),
        &e.name,
        &rel,
    );
}

/// Сцена (.ges): активная помечена ●; двойной клик — загрузка.
fn scene_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    // Активная сцена (открыта в редакторе) помечена ● — при
    // мультисценности в папке несколько .ges, активную должно быть
    // видно без двойного клика. Путь сессии может быть абсолютным
    // (файловый диалог) — сравниваем суффиксом.
    let full = format!("{ROOT}/{rel}");
    let open = session.scene_path.replace('\\', "/");
    let label = if open == full || open.ends_with(&format!("/{rel}")) {
        format!("● {}", e.name)
    } else {
        e.name.clone()
    };
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &label,
        rel.clone(),
        |p, r| {
            paint_scene_big(p, r);
        },
    );
    if resp.double_clicked() {
        let path = format!("{ROOT}/{rel}");
        session.load_scene_from(world, &path);
    }
    asset_context_menu(&resp, world, session, &rel, e.kind, None);
}

/// Префаб: двойной клик — спавн в центр вида; драг — DnD в вьюпорт
/// (этап 14b). Точка дропа обрабатывается в drop_payload.
fn prefab_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_scene_big(p, r);
        },
    );
    if resp.double_clicked() {
        let center = (
            session.browser.win_px.0 * 0.5,
            session.browser.win_px.1 * 0.5,
        );
        let (w, h) = session.browser.win_px;
        session.spawn_prefab_at(world, center, (w.max(1.0) as u32, h.max(1.0) as u32), &rel);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Звук: двойной клик — play/stop превью; драг — спавн эмиттера в вьюпорте.
fn sound_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    // Ключ буфера — как при импорте («assets/sounds/x.wav»).
    let key = format!("{ROOT}/{rel}");
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_sound_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.browser.sound_requests.push(key.clone());
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &key, &e.name, &rel);
}

/// Шейдер-граф (.gsg): превью материал-шара (SG7d) или иконка
/// (compute-графы шар не представляют); двойной клик — редактор.
fn shader_graph_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let preview_id = session
        .browser
        .view
        .draws_thumbnails()
        .then(|| shader_graph_thumbnail(ui, world, session, previews, &rel))
        .flatten();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        move |p, r| match preview_id {
            Some((id, w, h)) => paint_image(p, r, id, w, h),
            None => paint_graph_big(p, r),
        },
    );
    // Двойной клик — открыть редактор графа (SG6).
    if resp.double_clicked() {
        session.shader_editing = Some(rel.clone());
        session.shader_editor_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Shader);
    }
    // Драг — груз: дроп на выделенный объект назначает материалу.
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

fn shader_graph_thumbnail(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    rel: &str,
) -> Option<(egui::TextureId, f32, f32)> {
    // Превью материал-шара (SG7d): uid из мировой карты (граф не
    // загружен — ленивая загрузка), ключ «sgpreview:{uid}». Готовый
    // кадр → GPU-текстура; нет — разовый запрос рендер-потоку с
    // запечённым клоном графа.
    let uid = match world.shader_uid_of(rel) {
        Some(u) => Some(u),
        None => world.load_shader_graph(rel).ok(),
    };
    let key = uid.map(|u| format!("sgpreview:{u}"));
    // Compute-графы (SG15) без материал-шара: их результат — кадр
    // AO, шар его не представляет; тайл рисует иконку графа.
    let previewable = uid
        .and_then(|u| world.shader_graphs.get(&u))
        .map(|gr| {
            !matches!(
                gr.kind,
                graphon_render::SgKind::Compute
                    | graphon_render::SgKind::MaterialPass
                    | graphon_render::SgKind::Volume
                    | graphon_render::SgKind::Decal
            )
        })
        .unwrap_or(true);
    if !previewable {
        None
    } else {
        match (uid, key.as_deref()) {
            (Some(u), Some(k)) => {
                if let Some(handle) = session.browser.thumbs.get(k) {
                    Some((
                        handle.id(),
                        handle.size()[0] as f32,
                        handle.size()[1] as f32,
                    ))
                } else {
                    let mut store = previews_lock(&previews);
                    match store.remove(k) {
                        Some(image) => {
                            let (w, h) = (image.width() as f32, image.height() as f32);
                            let handle = ui.ctx().load_texture(
                                format!("preview:{k}"),
                                image,
                                egui::TextureOptions::LINEAR,
                            );
                            let id = (handle.id(), w, h);
                            session.browser.thumbs.insert(k.to_string(), handle);
                            Some(id)
                        }
                        None => {
                            if session.browser.pending_previews.insert(k.to_string()) {
                                if let Some(g) = world.shader_graphs.get(&u).cloned() {
                                    let textures = world.textures.clone();
                                    let textures_data = world.textures_data.clone();
                                    let mut baked = g;
                                    graphon_render::shader_graph::bake_textures(
                                        &mut baked,
                                        &mut |p| textures.id_of(p),
                                        &mut |p| textures_data.id_of(p),
                                        &mut |_| None,
                                    );
                                    world.bake_texture_asset_nodes(&mut baked);
                                    session.browser.sg_preview_requests.push(SgPreviewRequest {
                                        uid: u,
                                        key: k.to_string(),
                                        graph: baked,
                                        mesh: graphon_render::mesh::MeshId::SPHERE,
                                        overrides: Default::default(),
                                    });
                                }
                            }
                            None
                        }
                    }
                }
            }
            _ => None,
        }
    }
}

/// Материал-ассет .gmat (43): превью-шар его шейдера (граф с params
/// ассета); без шейдера — иконка.
/// Драг — назначить выделенному объекту/поверхности.
fn material_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let preview_id = session
        .browser
        .view
        .draws_thumbnails()
        .then(|| material_thumbnail(ui, world, session, previews, &rel))
        .flatten();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        move |p, r| match preview_id {
            Some((id, w, h)) => paint_image(p, r, id, w, h),
            None => paint_graph_big(p, r),
        },
    );
    // Двойной клик — редактор материала (SG22i): параметры/
    // текстуры/PBR ассета + «Открыть граф».
    if resp.double_clicked() {
        session.shader_editing = Some(rel.clone());
        session.shader_editor_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Shader);
    }
    // Драг — груз: дроп на выделенный объект назначает материал.
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

fn material_thumbnail(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    rel: &str,
) -> Option<(egui::TextureId, f32, f32)> {
    // Ленивая загрузка: uid есть — из мира, нет — одна загрузка
    // (лоадер сбрасывает кэши страниц).
    let mat = match world.material_asset_uid_of(rel) {
        Some(u) => world.materials.get(&u).cloned(),
        None => world
            .load_material_asset(rel)
            .ok()
            .and_then(|u| world.materials.get(&u).cloned()),
    };
    // Шейдер ассета: явный uid (если прогружен) или путь через
    // реестр графов.
    let shader_uid = mat.as_ref().and_then(|m| m.shader.as_ref()).and_then(|g| {
        if g.uid != 0 && world.shader_graphs.contains_key(&g.uid) {
            Some(g.uid)
        } else {
            world.shader_uid_of(&g.path)
        }
    });
    // .gsg — сам граф с оверрайдами ассета.
    let (root_uid, overrides) = (
        shader_uid.unwrap_or(0),
        mat.as_ref()
            .map(|m| m.sg_params.clone())
            .unwrap_or_default(),
    );
    let oh = crate::world::sg_overrides_hash(&overrides);
    let key = if root_uid != 0 {
        format!("sgpreview:{root_uid}:{oh}")
    } else {
        String::new()
    };
    let request = world
        .shader_graphs
        .get(&root_uid)
        .cloned()
        .map(|g| SgPreviewRequest {
            uid: root_uid,
            key: key.clone(),
            graph: g,
            mesh: graphon_render::mesh::MeshId::SPHERE,
            overrides,
        });
    preview_tile_id(ui, world, &mut session.browser, previews, request)
}

/// Материал декали .gdm (50b): превью нет; двойной клик — подсказка,
/// драг — назначить выделенной декали.
fn decal_material_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_graph_big(p, r);
        },
    );
    if resp.double_clicked() && session.selected_decal.is_none() {
        log::info!("материал декали «{rel}»: выделите декаль — материал назначится драгом");
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Визуальный скрипт (.geb): двойной клик — редактор скрипта (23b-d);
/// драг — вешает скрипт на выделенный объект.
fn behavior_graph_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_behavior_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.behavior_editing = Some(rel.clone());
        session.behavior_editor_open = true;
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::Behavior);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Игровой UI (.gui, Этап 2): двойной клик — дизайнер «Интерфейс».
fn ui_doc_tile(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, e: &AssetEntry) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_ui_big(p, r);
        },
    );
    if resp.double_clicked() {
        session.open_ui_doc(&rel);
        crate::editor::focus_dock_pane(ui.ctx(), crate::editor::DockPane::UiEditor);
    }
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Скелет: подпись на hover (файл читается только под курсором) —
/// число джойнтов/клипов.
fn skeleton_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_sound_big(p, r);
        },
    );
    let resp = if resp.hovered() {
        let info = graphon_render::gem::read_skeleton(&PathBuf::from(ROOT).join(&rel))
            .map(|(s, c)| format!("{} джойнтов, {} клипов", s.num_joints(), c.len()));
        resp.on_hover_text(info.unwrap_or_else(|_| "скелет не читается".into()))
    } else {
        resp
    };
    // Драг — груз .gesk: дроп на пикер «Скелет:»/списки браузера.
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}

/// Клипы анимации (.gean): подпись на hover — число клипов, скелет,
/// длительность.
fn animation_clip_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, r| {
            paint_clip_big(p, r);
        },
    );
    let resp = if resp.hovered() {
        let info =
            graphon_render::gem::read_anim_clip(&PathBuf::from(ROOT).join(&rel)).map(|set| {
                let total: f32 = set.clips.iter().map(|c| c.duration).sum();
                let n = set.clips.len();
                format!(
                    "{n} {} · скелет «{}» · {total:.1} с",
                    if n == 1 { "клип" } else { "клипов" },
                    set.skeleton_name
                )
            });
        resp.on_hover_text(info.unwrap_or_else(|_| "клипы не читаются".into()))
    } else {
        resp
    };
    asset_context_menu(&resp, world, session, &rel, e.kind, None);
}

/// Голова сворачиваемой LOD-группы (49b-UI): имя — `<base>_LOD0`, за
/// которым в списке субмеш есть хотя бы один уровень `<base>_LODk`
/// (k>=1). Возвращает base для ключа раскрытия «rel#base»; прочие имена
/// — None: одинокий `_LOD0` группы не составляет, как и уровень без
/// нулевого (`_LOD1` без `_LOD0` никого не прячет — показываем как есть).
pub(crate) fn lod_group_head(names: &[String], name: &str) -> Option<String> {
    let (base, level) = crate::world::parse_lod_suffix(name)?;
    if level != 0 {
        return None;
    }
    names
        .iter()
        .any(|n| crate::world::parse_lod_suffix(n).is_some_and(|(b, k)| b == base && k >= 1))
        .then_some(base)
}

/// Прячущийся член LOD-группы (49b-UI): имя — `<base>_LODk` (k>=1), чья
/// голова `<base>_LOD0` есть в списке. Тайлы таких имён рисуются только
/// при раскрытой группе; возвращает base для ключа раскрытия «rel#base».
pub(crate) fn lod_group_member(names: &[String], name: &str) -> Option<String> {
    let (base, level) = crate::world::parse_lod_suffix(name)?;
    if level == 0 {
        return None;
    }
    names
        .iter()
        .any(|n| crate::world::parse_lod_suffix(n).is_some_and(|(b, k)| b == base && k == 0))
        .then_some(base)
}

/// Видимость меш-лайна glTF-пучка: уровни LOD-группы 1..n скрыты, пока
/// группа свёрнута; голова и «немarked»-имена видны всегда. Один источник
/// для отрисовки сетки и для `rebuild_order`.
pub(crate) fn mesh_line_visible(
    names: &[String],
    rel: &str,
    name: &str,
    lod_expanded: &HashSet<String>,
) -> bool {
    match lod_group_member(names, name) {
        Some(base) => lod_expanded.contains(&format!("{rel}#{base}")),
        None => true,
    }
}

/// Размер стрелки свёртки LOD-группы (49b-UI) — квадрат под треугольник.
const LOD_ARROW: f32 = 16.0;

/// Стрелка свёртки LOD-группы у тайла-головы (`<base>_LOD0`): клик тоглит
/// раскрытие уровней 1..n. Место зависит от вида сетки: в иконных —
/// правый нижний угол квадрата иконки, в строковых — правый край строки
/// (у «Таблицы» — конец колонки имени, чтобы не лезть на «Изменён»).
/// Рисуется поверх тайла отдельным interact — её область перехватывает
/// клик/драг у тайла.
pub(super) fn lod_collapse_arrow(
    ui: &egui::Ui,
    session: &mut EditorSession,
    group: &str,
    levels: usize,
    tile: &egui::Response,
) {
    let rect = tile.rect;
    let arrow = match session.browser.view {
        ViewMode::LargeIcons | ViewMode::Icons | ViewMode::SmallIcons => {
            let size = match session.browser.view {
                ViewMode::LargeIcons => 124.0,
                ViewMode::SmallIcons => 52.0,
                _ => TILE.x,
            };
            let square = Rect::from_center_size(rect.center(), vec2(size, size));
            Rect::from_min_size(
                square.max - vec2(LOD_ARROW + 2.0, LOD_ARROW + 2.0),
                vec2(LOD_ARROW, LOD_ARROW),
            )
        }
        ViewMode::Tiles | ViewMode::List => Rect::from_center_size(
            Pos2::new(rect.right() - LOD_ARROW / 2.0 - 4.0, rect.center().y),
            vec2(LOD_ARROW, LOD_ARROW),
        ),
        ViewMode::Details => {
            let name_w = (rect.width() - 24.0 - COL_KIND - COL_SIZE - COL_MTIME).max(80.0);
            Rect::from_center_size(
                Pos2::new(
                    rect.left() + 24.0 + name_w - LOD_ARROW / 2.0 - 3.0,
                    rect.center().y,
                ),
                vec2(LOD_ARROW, LOD_ARROW),
            )
        }
    };
    let expanded = session.browser.lod_expanded.contains(group);
    let resp = ui.interact(arrow, ui.id().with(("lod_arrow", group)), Sense::click());
    ui.painter().rect_filled(
        arrow,
        3.0,
        if resp.hovered() {
            ACCENT.gamma_multiply(0.45)
        } else {
            Color32::from_black_alpha(150)
        },
    );
    // Треугольник: вправо (свёрнуто) или вниз (раскрыто).
    let (a, b, c) = if expanded {
        (
            arrow.min,
            Pos2::new(arrow.max.x, arrow.min.y),
            Pos2::new(arrow.center().x, arrow.max.y),
        )
    } else {
        (
            arrow.min,
            Pos2::new(arrow.min.x, arrow.max.y),
            Pos2::new(arrow.max.x, arrow.center().y),
        )
    };
    ui.painter().add(egui::Shape::convex_polygon(
        vec![a, b, c],
        TEXT,
        Stroke::NONE,
    ));
    // Клик читаем до on_hover_text — он отдаёт response по значению.
    let clicked = resp.clicked();
    resp.on_hover_text(format!(
        "LOD-группа: {levels} ур. Клик — {}",
        if expanded {
            "свернуть"
        } else {
            "показать уровни"
        }
    ));
    if clicked {
        if !session.browser.lod_expanded.insert(group.to_string()) {
            session.browser.lod_expanded.remove(group);
        }
        session.browser.tile_slots = None;
    }
}

/// glTF-файл раскрывается в тайлы по мешам (ключ тайла = ключ
/// библиотеки «file:путь#имя», как в ссылках сцены). LOD-группа
/// (49b-UI): уровни 1..n свёрнуты под голову `<base>_LOD0`;
/// стрелка у тайла-головы тоглит раскрытие, по умолчанию —
/// свёрнуто.
fn mesh_entry_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
    let names = session.browser.mesh_names(&e.rel);
    let meta = (e.size, e.modified);
    if names.is_empty() {
        let key = format!("file:{}", e.rel);
        mesh_tile(ui, world, session, previews, &key, &e.name, &e.rel, meta);
    } else {
        for name in &names {
            if !mesh_line_visible(&names, &e.rel, name, &session.browser.lod_expanded) {
                continue;
            }
            let key = format!("file:{}#{}", e.rel, name);
            let resp = mesh_tile(ui, world, session, previews, &key, name, &e.rel, meta);
            if let Some(base) = lod_group_head(&names, name) {
                let group = format!("{}#{}", e.rel, base);
                let levels = names
                    .iter()
                    .filter(|n| crate::world::parse_lod_suffix(n).is_some_and(|(b, _)| b == base))
                    .count();
                lod_collapse_arrow(ui, session, &group, levels, &resp);
            }
        }
    }
}

/// Резолв превью меша для тайла: готовое — GPU-текстура; нет — догрузка
/// файлового ассета (разово на ключ, pending) и запрос рендер-потоку,
/// результат None (тайл рисует плейсхолдер). Запрос повторяется каждый
/// кадр, пока результата нет в store: рендер-поток берёт ≤2 запроса из
/// кадра, остаток списка кадра теряется — с разовой отправкой превью
/// застревало. pub(crate): тот же резолв у сетки слоёв окна «Расселение».
pub(crate) fn mesh_thumb_resolve(
    ui: &egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    key: &str,
) -> Option<(egui::TextureId, f32, f32)> {
    if let Some(handle) = session.browser.thumbs.get(key) {
        return Some((
            handle.id(),
            handle.size()[0] as f32,
            handle.size()[1] as f32,
        ));
    }
    let mut store = previews_lock(&previews);
    match store.remove(key) {
        Some(image) => {
            let (w, h) = (image.width() as f32, image.height() as f32);
            let handle = ui.ctx().load_texture(
                format!("preview:{key}"),
                image,
                egui::TextureOptions::LINEAR,
            );
            let id = (handle.id(), w, h);
            session.browser.thumbs.insert(key.to_string(), handle);
            Some(id)
        }
        None => {
            // Догрузка файлового ассета — разово на ключ (pending):
            // библиотека сцены содержит только её собственные меши, без
            // догрузки превью чужого файла не запросится никогда. Тот
            // же путь, что у спавна — ensure_file_mesh.
            if world.meshes.id_of(key).is_none()
                && session.browser.pending_previews.insert(key.to_string())
            {
                crate::world::ensure_file_mesh(std::sync::Arc::make_mut(&mut world.meshes), key);
            }
            if let Some(id) = world.meshes.id_of(key) {
                session
                    .browser
                    .preview_requests
                    .push((id.0, key.to_string()));
            }
            None
        }
    }
}

pub(crate) fn mesh_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    key: &str,
    label: &str,
    asset_rel: &str,
    meta: (u64, Option<std::time::SystemTime>),
) -> egui::Response {
    // Готовое превью → GPU-текстура; нет — запрос рендер-потоку.
    let preview_id = session
        .browser
        .view
        .draws_thumbnails()
        .then(|| mesh_thumb_resolve(ui, world, session, previews, key))
        .flatten();
    let resp = tile_frame(
        ui,
        session,
        AssetKind::Mesh,
        meta,
        key,
        label,
        key.to_string(),
        move |p, r| match preview_id {
            Some((id, w, h)) => paint_image(p, r, id, w, h),
            None => paint_mesh_placeholder(p, r),
        },
    );
    mesh_tile_actions(ui, world, session, key, label, asset_rel, &resp);
    resp
}

/// Действия тайла меша: двойной клик — спавн в центр экрана, драг —
/// груз для DnD (дроп обрабатывается на этом же response), контекст-меню
/// ассета.
fn mesh_tile_actions(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    asset_rel: &str,
    resp: &egui::Response,
) {
    if !asset_rel.is_empty() {
        let mesh = key.split_once('#').map(|(_, name)| name);
        asset_context_menu(resp, world, session, asset_rel, AssetKind::Mesh, mesh);
    }
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset {
                key: key.to_string(),
                label: label.to_string(),
                kind: AssetKind::Mesh,
                rel: asset_rel.to_string(),
            },
        );
    }
    if resp.double_clicked() {
        let (w, h) = session.browser.win_px;
        session.spawn_mesh_at(
            world,
            (w * 0.5, h * 0.5),
            (w.max(1.0) as u32, h.max(1.0) as u32),
            key,
        );
    }
}

/// Stage 21: standard reusable asset tile with drag and context-menu support.
fn data_asset_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    e: &AssetEntry,
) {
    let rel = e.rel.clone();
    let resp = tile_frame(
        ui,
        session,
        e.kind,
        (e.size, e.modified),
        &rel,
        &e.name,
        rel.clone(),
        |p, rect| paint_scene_big(p, rect),
    );
    tile_drag_and_menu(ui, world, session, &resp, e.kind, &rel, &e.name, &rel);
}
