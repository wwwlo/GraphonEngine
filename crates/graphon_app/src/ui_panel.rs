//! Дизайнер игрового UI (Этап 2, docs/ui.md): панель-документ `.gui`.
//!
//! Модель — `UiDocument` (ядро graphon_ui); канвас рисует GPU-бейк
//! (`graphon_render::ui_designer`, волна 4.13): тот же кадр и тот же
//! ui.wgsl, что и игровой пасс (WYSIWYG), текстура Rgba8Unorm
//! регистрируется в egui как нативная — CPU-растеризатор
//! (`graphon_ui::rasterize`) остался в ядре для тестов. Панель живёт
//! парой «док/плавающее окно» (образец — behavior_panel): структурные правки
//! пишутся в undo снапшотами YAML-текста (Command::UiDocument, слияние по
//! group ID жеста/поля); запись на диск — кнопка «Сохранить» (обновляет
//! рантайм мира, если документ — активный ui_doc сцены).

use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::EditorSession;
use crate::world::World;

mod assets;
mod collection_authoring;
#[cfg(test)]
mod expansion_tests;
mod style_editor;
mod validation;

const UI_SPEC: DockSpec = DockSpec {
    panel_id: "ui_editor_dock",
    side: DockSide::Bottom,
    panel_default: 440.0,
    panel_min: 240.0,
    win_width: 980.0,
    win_size: Some([1100.0, 720.0]),
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_ui_editor", "Прикрепить «Интерфейс» (нижний док)")),
};

/// Референс-разрешение канваса по умолчанию (дизайн в px; anchors
/// нормированы к нему). Превью разрешения (волна 2) — настройка панели:
/// сменный root-size раскладки, зум-вписывание пересчитывается.
const DESIGN_RES: [f32; 2] = [1920.0, 1080.0];

/// Сколько последних событий рантайма показывает панель «События»
/// интерактивного превью.
const PREVIEW_EVENTS_MAX: usize = 8;

/// Snap драга ключей/событий таймлайна, сек.
const TL_SNAP: f32 = 0.05;
/// Высота строки дорожки таймлайна.
const TL_TRACK_H: f32 = 22.0;
/// Ширина колонки подписей дорожек.
const TL_LABEL_W: f32 = 150.0;

/// Драг по таймлайну (2v волна 3).
enum TlDrag {
    /// Ключ трека: индекс трека + ключа + стартовый t.
    Key {
        track: usize,
        key: usize,
        start_t: f32,
    },
    /// Событие оси: индекс + стартовый t.
    Event { idx: usize, start_t: f32 },
    /// Рулер: курсор следует указателю (seek каждый кадр).
    Ruler,
}

/// Пресеты превью разрешения (волна 2): «WxH».
const RESOLUTION_PRESETS: [[f32; 2]; 6] = [
    [1920.0, 1080.0],
    [1280.0, 720.0],
    [2560.0, 1440.0],
    [1366.0, 768.0],
    [1170.0, 2532.0], // портрет (телефон)
    [800.0, 480.0],   // мелкий HUD
];

/// Состояние панели (живёт в EditorSession — переживает кадры).
pub struct PanelState {
    /// Какой ассет загружен (rel-путь; пустая строка — новый несохранённый).
    pub loaded: Option<String>,
    /// Документ отличается от диска (2v хвост): правки/undo после
    /// последнего «Сохранить». Индикатор ● на вкладке; грязную вкладку
    /// закрыть можно, но её стейт остаётся в стэше до конца сессии.
    pub dirty: bool,
    /// Рантайм-документ дизайнера (шрифты + атлас + раскладка).
    pub runtime: Option<graphon_ui::UiRuntime>,
    /// Выделение — имена элементов (индексы плывут при add/remove).
    pub selected: Vec<String>,
    /// Масштаб: экранные px на дизайн-px. 0 — «не инициализирован»,
    /// вписать по available при первом кадре канваса.
    pub zoom: f32,
    /// Экранная позиция дизайн-точки (0,0).
    pub origin: egui::Pos2,
    /// Rect канваса последнего кадра (хит-гейт панорамы СКМ в on_window_event
    /// + дельта переноса: канвас «приклеен» к окну/доку при смене позиции).
    pub canvas_rect: Option<egui::Rect>,
    /// Rect канваса прошлого кадра (для дельты переноса origin).
    last_canvas_rect: Option<egui::Rect>,
    /// СКМ зажата над канвасом (панорама; кнопку глотает frame.rs).
    pub mmb_down: bool,
    /// Последняя позиция указателя при панораме СКМ.
    pub mmb_last: Option<egui::Pos2>,
    /// Драг перемещения выделенных элементов (дизайн-координаты).
    drag: Option<DragState>,
    /// Rubber-band выделение: [старт, текущая] в дизайн-координатах.
    marquee: Option<[egui::Pos2; 2]>,
    /// Драг в дереве (имя тащимого элемента) → репарент по отпусканию.
    tree_drag: Option<String>,
    /// Поиск и свёрнутые ветки иерархии (состояние текущего документа).
    tree_filter: String,
    tree_collapsed: std::collections::HashSet<String>,
    /// Внутренний clipboard поддерева и связанных animation-треков.
    clipboard: Vec<graphon_ui::UiDocument>,
    /// Превью нажатия кнопок на канвасе (прошлое состояние ЛКМ).
    last_primary_down: bool,
    /// Ожидающий GPU-бейк канваса (забирает app.rs в Job::Frame; рендер-
    /// поток отвечает TextureId нативной текстуры + ёмкостью для UV).
    gpu_req: Option<crate::render_thread::UiDesignerBakeRequest>,
    /// Приёмник ответов бейка (по одному на pending-запрос).
    gpu_rx: Option<std::sync::mpsc::Receiver<(egui::TextureId, [u32; 2])>>,
    /// Последняя готовая текстура (id, ёмкость) — рисуем, пока свежий
    /// бейк в пути (1 кадр латентности).
    gpu_tex: Option<(egui::TextureId, [u32; 2])>,
    /// mtime последней своей записи (check_external: чужая правка с диска).
    saved_mtime: Option<std::time::SystemTime>,
    /// Превью анимаций: играющие имена (рантайм-мутация, в undo не идёт;
    /// гасится на смене документа).
    playing_anims: Vec<String>,
    /// Snap драга к сетке, дизайн-px (0 — выключен).
    snap_step: f32,
    /// Таймлайн анимаций (2v волна 3): тогл в шапке + bottom-панель.
    timeline: bool,
    /// Анимация, выбранная в таймлайне (None — первая из документа).
    tl_anim: Option<String>,
    /// Курсор таймлайна, сек.
    tl_time: f32,
    /// Драг по таймлайну (ключ/событие/рулер).
    tl_drag: Option<TlDrag>,
    /// Ключ, открытый в редакторе значения (dblclick): [трек, ключ].
    tl_edit: Option<[usize; 2]>,
    /// Черновик переименования выбранной анимации.
    tl_rename: Option<String>,
    /// Временный runtime интерактивного/анимационного превью. Авторский
    /// `runtime` остаётся источником YAML, undo и сохранения.
    preview_runtime: Option<graphon_ui::UiRuntime>,
    /// Активно превью анимации (Seek/▶); при выключении transient runtime
    /// удаляется, если не включён интерактивный Preview.
    anim_preview: bool,
    /// Шаблоны пользователя (2v волна 4): кеш поддеревьев из
    /// assets/ui_templates/*.yaml (имя файла → BFS-список элементов).
    templates: Vec<(String, Vec<graphon_ui::UiElement>)>,
    templates_loaded: bool,
    /// Стили проекта (2v волна 4): именованные цвета из
    /// assets/ui_theme.yaml — палитра-сэмплы под color-полями инспектора
    /// (клик пишет конкретный RGBA; «@имя» в [f32;4] не выразить).
    themes: Vec<(String, [f32; 4])>,
    themes_loaded: bool,
    /// Retained visual stylesheet editor, with independent asset undo/redo.
    style_editor: style_editor::StyleEditorState,
    collection_authoring: collection_authoring::CollectionAuthoringState,
    /// Palette search and favourites are local presentation preferences.
    palette_search: String,
    palette_favorites: std::collections::HashSet<KindTemplate>,
    palette_variant: String,
    palette_size: String,
    palette_kind: KindTemplate,
    palette_favorites_only: bool,
    palette_favorites_loaded: bool,
    /// Ключи TTF из assets/fonts, читаются один раз на документ.
    font_options: Vec<String>,
    /// После смены texture/font/easing обновить runtime один раз после UI.
    resources_dirty: bool,
    /// Интерактивное превью (2v волна 2): ввод канваса живёт в отдельном
    /// runtime, правки авторского документа заблокированы.
    preview: bool,
    /// UI Preview theme is transient and never serialized into .gui.
    preview_theme: String,
    /// Группа текущей непрерывной правки для undo (0 — дискретная команда).
    edit_group: u64,
    /// Сохранённый YAML: dirty вычисляется сравнением, а не липким флагом.
    saved_text: String,
    /// Внешняя версия изменилась при несохранённых локальных правках.
    external_conflict: bool,
    /// Ошибка загрузки, видимая пользователю вместо молчаливого stale-документа.
    load_error: Option<String>,
    /// Последние события рантайма превью: «Kind path=value» (новые в конце).
    preview_events: Vec<String>,
    /// Превью разрешения канваса (волна 2): root-size раскладки/бейка в
    /// дизайнере. Смена влечёт перераскладку (set_viewport инвалидит).
    resolution: [f32; 2],
    /// Оверлей safe-area (волна 2): рамка внутренней безопасной зоны.
    safe_area: bool,
    /// Кеш документов UI-фрагментов для инспектора (путь → док; None —
    /// битый/отсутствующий). Диск читаем один раз на путь; смена документа
    /// чистит (другой контекст).
    frag_defs: std::collections::HashMap<String, Option<graphon_ui::UiDocument>>,
    /// Кэш структурных и файловых замечаний; пересчёт после правки/по кнопке.
    issues: Vec<graphon_ui::UiIssue>,
    issues_dirty: bool,
}

/// Ручка ресайза гизмо (волна 2): за какие края тянем.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum ResizeHandle {
    Left,
    Right,
    Top,
    Bottom,
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl ResizeHandle {
    /// Курсор для ручки.
    fn cursor(self) -> egui::CursorIcon {
        match self {
            ResizeHandle::Left | ResizeHandle::Right => egui::CursorIcon::ResizeEast,
            ResizeHandle::Top | ResizeHandle::Bottom => egui::CursorIcon::ResizeNorth,
            ResizeHandle::TopLeft | ResizeHandle::BottomRight => egui::CursorIcon::ResizeNorthWest,
            ResizeHandle::TopRight | ResizeHandle::BottomLeft => egui::CursorIcon::ResizeNorthEast,
        }
    }

    /// Ручка тянет левый край (масштаб от правого края bounds).
    fn pulls_left(self) -> bool {
        matches!(
            self,
            ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft
        )
    }
    /// Ручка тянет правый край.
    fn pulls_right(self) -> bool {
        matches!(
            self,
            ResizeHandle::Right | ResizeHandle::TopRight | ResizeHandle::BottomRight
        )
    }
    /// Ручка тянет верхний край.
    fn pulls_top(self) -> bool {
        matches!(
            self,
            ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight
        )
    }
    /// Ручка тянет нижний край.
    fn pulls_bottom(self) -> bool {
        matches!(
            self,
            ResizeHandle::Bottom | ResizeHandle::BottomLeft | ResizeHandle::BottomRight
        )
    }
}

/// Угол anchor-box: драг двигает пару anchors этого угла, визуальный
/// rect элемента удерживается (как в Unity при драге якорей).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AnchorCorner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Новые offsets элемента при ресайзе ручкой от стартовых offsets и
/// дельты (дизайн-px). Anchors не трогаем: край = anchor + offset, значит
/// правится только соответствующая пара offsets. Зажим: размер не меньше
/// 1 px (второй край — стартовый, дельта не «перепрыгивает» его).
fn resize_offsets(start: [f32; 4], handle: ResizeHandle, dx: f32, dy: f32) -> [f32; 4] {
    let mut o = start;
    match handle {
        ResizeHandle::Left | ResizeHandle::TopLeft | ResizeHandle::BottomLeft => {
            o[0] = (start[0] + dx).min(start[2] - 1.0);
        }
        _ => {}
    }
    match handle {
        ResizeHandle::Right | ResizeHandle::TopRight | ResizeHandle::BottomRight => {
            o[2] = (start[2] + dx).max(start[0] + 1.0);
        }
        _ => {}
    }
    match handle {
        ResizeHandle::Top | ResizeHandle::TopLeft | ResizeHandle::TopRight => {
            o[1] = (start[1] + dy).min(start[3] - 1.0);
        }
        _ => {}
    }
    match handle {
        ResizeHandle::Bottom | ResizeHandle::BottomLeft | ResizeHandle::BottomRight => {
            o[3] = (start[3] + dy).max(start[1] + 1.0);
        }
        _ => {}
    }
    o
}

/// Сторона квадрата ручки гизмо, экранные px (зум-независимо).
const HANDLE_PX: f32 = 7.0;

/// 8 хит-зон ручек по экранному rect'у выделения (порядок: углы, края).
fn handle_rects(rect: egui::Rect) -> [(ResizeHandle, egui::Rect); 8] {
    let h = HANDLE_PX * 0.5;
    let c = rect.center();
    let at = |x: f32, y: f32| {
        egui::Rect::from_center_size(egui::pos2(x, y), egui::vec2(HANDLE_PX, HANDLE_PX))
    };
    [
        (ResizeHandle::TopLeft, at(rect.left(), rect.top())),
        (ResizeHandle::TopRight, at(rect.right(), rect.top())),
        (ResizeHandle::BottomLeft, at(rect.left(), rect.bottom())),
        (ResizeHandle::BottomRight, at(rect.right(), rect.bottom())),
        (ResizeHandle::Left, at(rect.left(), c.y)),
        (ResizeHandle::Right, at(rect.right(), c.y)),
        (ResizeHandle::Top, at(c.x, rect.top())),
        (ResizeHandle::Bottom, at(c.x, rect.bottom())),
    ]
}

/// Смарт-гайды (2v, хвост волны 1): магнит краёв/центров драганных
/// элементов к краям/центрам ВИДИМЫХ не-выделенных соседей. Порог —
/// ~6 экранных px в дизайн-px (зажим 2..40). Возвращает скорректированную
/// дельту и линии гайдов (vertical?, координата в дизайн-px) для отрисовки.
fn smart_guides(
    panel: &mut PanelState,
    drag: &DragState,
    mut dx: f32,
    mut dy: f32,
) -> (f32, f32, Vec<(bool, f32)>) {
    let thr = (6.0 / panel.zoom.max(0.01)).clamp(2.0, 40.0);
    let Some(rt) = panel.runtime.as_mut() else {
        return (dx, dy, Vec::new());
    };
    let sel: std::collections::HashSet<&str> = drag
        .start_rects
        .iter()
        .map(|(n, _)| n.as_str())
        .chain(drag.start_offsets.iter().map(|(n, _)| n.as_str()))
        .collect();
    // Кандидаты: левый/центр/правый (верх/центр/низ) соседей.
    let (mut xs, mut ys) = (Vec::new(), Vec::new());
    for i in 0..rt.doc().elements.len() {
        let e = &rt.doc().elements[i];
        if !e.visible || sel.contains(e.name.as_str()) {
            continue;
        }
        let Some(r) = rt.layout_rect(i) else {
            continue;
        };
        xs.push(r.x);
        xs.push(r.x + r.w * 0.5);
        xs.push(r.x + r.w);
        ys.push(r.y);
        ys.push(r.y + r.h * 0.5);
        ys.push(r.y + r.h);
    }
    // Лучший магнит по каждой оси: минимальная |поправка| среди всех
    // пар «край драганного ↔ кандидат».
    let mut adj_x: Option<(f32, f32)> = None; // (поправка к dx, линия)
    let mut adj_y: Option<(f32, f32)> = None;
    for (_, r0) in &drag.start_rects {
        let (x0, y0, w, h) = (r0[0], r0[1], r0[2], r0[3]);
        for v in [x0 + dx, x0 + w * 0.5 + dx, x0 + w + dx] {
            for &c in &xs {
                let d = c - v;
                if d.abs() <= thr && adj_x.map_or(true, |(bd, _)| d.abs() < bd.abs()) {
                    adj_x = Some((d, c));
                }
            }
        }
        for v in [y0 + dy, y0 + h * 0.5 + dy, y0 + h + dy] {
            for &c in &ys {
                let d = c - v;
                if d.abs() <= thr && adj_y.map_or(true, |(bd, _)| d.abs() < bd.abs()) {
                    adj_y = Some((d, c));
                }
            }
        }
    }
    let mut guides = Vec::new();
    if let Some((d, at)) = adj_x {
        dx += d;
        guides.push((true, at));
    }
    if let Some((d, at)) = adj_y {
        dy += d;
        guides.push((false, at));
    }
    (dx, dy, guides)
}

/// Ручка под экранной точкой (для старта драга и курсора).
fn handle_at(rect: egui::Rect, p: egui::Pos2) -> Option<ResizeHandle> {
    handle_rects(rect)
        .into_iter()
        .find(|(_, r)| r.expand(2.0).contains(p))
        .map(|(h, _)| h)
}

/// Экранный rect единичного выделения (хит-тест ручек/курсоров).
fn sel_rect_screen(panel: &mut PanelState) -> Option<egui::Rect> {
    let name = panel.single_sel()?;
    panel.runtime.as_mut().and_then(|rt| {
        rt.doc().find(&name).and_then(|i| {
            rt.layout_rect(i).map(|r| {
                egui::Rect::from_min_max(
                    panel.origin + egui::vec2(r.x * panel.zoom, r.y * panel.zoom),
                    panel.origin + egui::vec2((r.x + r.w) * panel.zoom, (r.y + r.h) * panel.zoom),
                )
            })
        })
    })
}

/// 4 угла anchor-box единичного выделения (экранные координаты).
fn anchor_corners_screen(panel: &mut PanelState) -> Option<[(AnchorCorner, egui::Pos2); 4]> {
    let name = panel.single_sel()?;
    let rt = panel.runtime.as_mut()?;
    let idx = rt.doc().find(&name)?;
    let t = rt.doc().elements[idx].transform;
    let parent = rt.doc().elements[idx]
        .parent
        .as_deref()
        .and_then(|p| rt.doc().find(p))
        .and_then(|pi| rt.layout_rect(pi))
        .unwrap_or(graphon_ui::UiRect {
            x: 0.0,
            y: 0.0,
            w: panel.resolution[0],
            h: panel.resolution[1],
        });
    let at = |fx: f32, fy: f32| {
        panel.origin
            + egui::vec2(
                (parent.x + parent.w * fx) * panel.zoom,
                (parent.y + parent.h * fy) * panel.zoom,
            )
    };
    Some([
        (AnchorCorner::TopLeft, at(t.anchor_min[0], t.anchor_min[1])),
        (AnchorCorner::TopRight, at(t.anchor_max[0], t.anchor_min[1])),
        (
            AnchorCorner::BottomLeft,
            at(t.anchor_min[0], t.anchor_max[1]),
        ),
        (
            AnchorCorner::BottomRight,
            at(t.anchor_max[0], t.anchor_max[1]),
        ),
    ])
}

/// Угол anchor-box под точкой (хит-тест ручек якоря).
fn anchor_handle_at(panel: &mut PanelState, p: egui::Pos2) -> Option<AnchorCorner> {
    anchor_corners_screen(panel)?
        .into_iter()
        .find(|(_, c)| {
            egui::Rect::from_center_size(*c, egui::vec2(HANDLE_PX, HANDLE_PX))
                .expand(2.0)
                .contains(p)
        })
        .map(|(c, _)| c)
}

/// Per-item геометрия мультивыделения (rect/parent/anchors, дизайн-px) +
/// bounds выделения. None — нет рантайма, выделение не полное.
fn sel_group_start(panel: &mut PanelState) -> Option<GroupDragStart> {
    let sel = panel.selected.clone();
    if sel.len() < 2 {
        return None;
    }
    let rt = panel.runtime.as_mut()?;
    let mut items = Vec::new();
    let mut b: Option<[f32; 4]> = None; // x0, y0, x1, y1
    for name in &sel {
        let idx = rt.doc().find(name)?;
        let r = rt.layout_rect(idx)?;
        let parent = rt.doc().elements[idx]
            .parent
            .as_deref()
            .and_then(|p| rt.doc().find(p))
            .and_then(|pi| rt.layout_rect(pi))
            .unwrap_or(graphon_ui::UiRect {
                x: 0.0,
                y: 0.0,
                w: panel.resolution[0],
                h: panel.resolution[1],
            });
        let t = rt.doc().elements[idx].transform;
        items.push(GroupItemStart {
            name: name.clone(),
            rect: [r.x, r.y, r.w, r.h],
            parent: [parent.x, parent.y, parent.w, parent.h],
            anchor_min: t.anchor_min,
            anchor_max: t.anchor_max,
        });
        let er = [r.x, r.y, r.x + r.w, r.y + r.h];
        b = Some(match b {
            None => er,
            Some(g) => [
                g[0].min(er[0]),
                g[1].min(er[1]),
                g[2].max(er[2]),
                g[3].max(er[3]),
            ],
        });
    }
    let b = b?;
    Some(GroupDragStart {
        bounds: [b[0], b[1], b[2] - b[0], b[3] - b[1]],
        items,
    })
}

/// Экранный bounds мультивыделения (хит-тест групповых ручек).
fn group_bounds_screen(panel: &mut PanelState) -> Option<egui::Rect> {
    let g = sel_group_start(panel)?;
    Some(egui::Rect::from_min_size(
        panel.origin + egui::vec2(g.bounds[0] * panel.zoom, g.bounds[1] * panel.zoom),
        egui::vec2(g.bounds[2] * panel.zoom, g.bounds[3] * panel.zoom),
    ))
}

/// Данные Anchor-драга для выделенного (дизайн-px).
fn anchor_drag_start(panel: &mut PanelState, corner: AnchorCorner) -> Option<AnchorDragStart> {
    let name = panel.single_sel()?;
    let rt = panel.runtime.as_mut()?;
    let idx = rt.doc().find(&name)?;
    let r = rt.layout_rect(idx)?;
    let parent = rt.doc().elements[idx]
        .parent
        .as_deref()
        .and_then(|p| rt.doc().find(p))
        .and_then(|pi| rt.layout_rect(pi))
        .unwrap_or(graphon_ui::UiRect {
            x: 0.0,
            y: 0.0,
            w: panel.resolution[0],
            h: panel.resolution[1],
        });
    let t = rt.doc().elements[idx].transform;
    Some(AnchorDragStart {
        corner,
        name,
        rect: [r.x, r.y, r.w, r.h],
        parent: [parent.x, parent.y, parent.w, parent.h],
        anchor_min: t.anchor_min,
        anchor_max: t.anchor_max,
    })
}

struct DragState {
    /// Точка захвата в дизайн-координатах.
    start: egui::Pos2,
    /// Оффсеты выделенных на момент захвата (Move/Resize).
    start_offsets: Vec<(String, [f32; 4])>,
    /// Rect'ы выделенных на момент захвата (Move) — смарт-гайды магнитят
    /// края/центры драганного к НЕ выделенным соседям.
    start_rects: Vec<(String, [f32; 4])>,
    /// Был ли сдвиг (отличие от простого клика).
    moved: bool,
    mode: DragMode,
    /// Данные GroupResize (bounds + per-item геометрия на момент захвата).
    group: Option<GroupDragStart>,
    /// Данные Anchor (rect/parent/anchors на момент захвата).
    anchor: Option<AnchorDragStart>,
}

/// Режим драга канваса.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum DragMode {
    /// Перемещение выделенных.
    Move,
    /// Ресайз ручкой (единичное выделение).
    Resize(ResizeHandle),
    /// Ресайз bounds мультивыделения (масштаб от противоположного края).
    GroupResize(ResizeHandle),
    /// Драг угла anchor-box (визуальный rect удерживается).
    Anchor(AnchorCorner),
}

/// Захват группового ресайза.
struct GroupDragStart {
    /// Bounds выделения на момент захвата (дизайн-px: x, y, w, h).
    bounds: [f32; 4],
    items: Vec<GroupItemStart>,
}

struct GroupItemStart {
    name: String,
    /// Визуальный rect (дизайн-px: x, y, w, h).
    rect: [f32; 4],
    /// Rect родителя (дизайн-px) — для пересчёта offsets.
    parent: [f32; 4],
    anchor_min: [f32; 2],
    anchor_max: [f32; 2],
}

/// Захват anchor-драга.
struct AnchorDragStart {
    corner: AnchorCorner,
    /// Имя элемента (взято при захвате — драг не может пережить смену
    /// единичного выделения).
    name: String,
    /// Визуальный rect элемента (дизайн-px) — удерживается.
    rect: [f32; 4],
    /// Rect родителя (дизайн-px).
    parent: [f32; 4],
    anchor_min: [f32; 2],
    anchor_max: [f32; 2],
}

impl Default for PanelState {
    fn default() -> Self {
        Self {
            loaded: None,
            dirty: false,
            runtime: None,
            selected: Vec::new(),
            zoom: 0.0,
            origin: egui::Pos2::ZERO,
            canvas_rect: None,
            last_canvas_rect: None,
            mmb_down: false,
            mmb_last: None,
            drag: None,
            marquee: None,
            tree_drag: None,
            tree_filter: String::new(),
            tree_collapsed: std::collections::HashSet::new(),
            clipboard: Vec::new(),
            last_primary_down: false,
            gpu_req: None,
            gpu_rx: None,
            gpu_tex: None,
            saved_mtime: None,
            playing_anims: Vec::new(),
            snap_step: 0.0,
            timeline: false,
            tl_anim: None,
            tl_time: 0.0,
            tl_drag: None,
            tl_edit: None,
            tl_rename: None,
            preview_runtime: None,
            anim_preview: false,
            templates: Vec::new(),
            templates_loaded: false,
            themes: Vec::new(),
            themes_loaded: false,
            style_editor: style_editor::StyleEditorState::default(),
            collection_authoring: collection_authoring::CollectionAuthoringState::default(),
            palette_search: String::new(),
            palette_favorites: std::collections::HashSet::new(),
            palette_variant: String::new(),
            palette_size: String::new(),
            palette_kind: KindTemplate::Button,
            palette_favorites_only: false,
            palette_favorites_loaded: false,
            font_options: Vec::new(),
            resources_dirty: false,
            preview: false,
            preview_theme: String::new(),
            edit_group: 0,
            saved_text: String::new(),
            external_conflict: false,
            load_error: None,
            preview_events: Vec::new(),
            resolution: DESIGN_RES,
            safe_area: false,
            frag_defs: std::collections::HashMap::new(),
            issues: Vec::new(),
            issues_dirty: true,
        }
    }
}

/// Документ нового несохранённого .gui: один канвас на весь экран.
fn blank_doc() -> graphon_ui::UiDocument {
    graphon_ui::UiDocument {
        version: 1,
        params: Vec::new(),
        elements: vec![graphon_ui::UiElement {
            name: "canvas".into(),
            parent: None,
            visible: true,
            transform: graphon_ui::Transform2D {
                anchor_min: [0.0, 0.0],
                anchor_max: [1.0, 1.0],
                offsets: [0.0; 4],
                pivot: [0.0; 2],
            },
            components: vec![graphon_ui::Component::Canvas(graphon_ui::Canvas {})],
        }],
        animations: Vec::new(),
    }
}

/// Runtime дизайнера с теми же ресурсами, что игровой UI: шрифты,
/// изображения и LUT easing загружаются до первой раскладки/bake.
fn designer_runtime(doc: graphon_ui::UiDocument, resolution: [f32; 2]) -> graphon_ui::UiRuntime {
    let fonts = crate::world::ui::collect_fonts(&doc);
    let mut rt = graphon_ui::UiRuntime::new(doc, fonts);
    rt.set_viewport(resolution);
    crate::world::ui::load_doc_images(&mut rt);
    crate::world::ui::load_doc_ease_curves(&mut rt);
    rt
}

impl PanelState {
    /// Загрузить ассет в дизайнер (если ещё не он).
    pub fn ensure_loaded(&mut self, rel: &str) {
        if self.loaded.as_deref() == Some(rel) {
            return;
        }
        let resolved = crate::gltf::resolve_asset_path(rel);
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|t| {
                serde_yaml_ng::from_str::<graphon_ui::UiDocument>(&t).map_err(|e| e.to_string())
            }) {
            Ok(doc) => {
                self.set_doc(doc, rel);
                self.saved_mtime = std::fs::metadata(&resolved).and_then(|m| m.modified()).ok();
            }
            Err(e) => {
                log::warn!("интерфейс «{rel}»: {e}");
                self.load_error = Some(format!("{rel}: {e}"));
                if self.runtime.is_none() {
                    self.loaded = Some(rel.to_string());
                }
            }
        }
    }

    /// Новый пустой документ (редактирование без ассета).
    pub fn ensure_blank(&mut self) {
        if self.loaded.is_some() {
            return;
        }
        self.set_doc(blank_doc(), "");
    }

    /// Вкл/выкл интерактивного превью. Все виджетные мутации живут в
    /// отдельном runtime; авторский документ и его dirty-baseline не трогаем.
    pub fn set_preview(&mut self, on: bool) {
        if on == self.preview {
            return;
        }
        self.preview = on;
        self.anim_preview = false;
        self.playing_anims.clear();
        if on {
            self.refresh_preview_runtime();
        } else {
            self.preview_runtime = None;
        }
        self.preview_events.clear();
        self.drag = None;
        self.marquee = None;
        self.tree_drag = None;
        self.last_primary_down = false;
    }

    /// Пересобрать transient runtime из текущего авторского документа.
    fn refresh_preview_runtime(&mut self) {
        let Some(mut doc) = self.runtime.as_ref().map(|rt| rt.doc().clone()) else {
            self.preview_runtime = None;
            return;
        };
        // Match World::rebuild_ui: recursively expand referenced GUI fragments
        // before indexing styles. This includes nested Style components whose
        // stylesheet is absent from the outer authored .gui.
        let mut fragments = std::collections::HashMap::new();
        doc.expand_fragments(&mut |rel| {
            fragments
                .entry(rel.to_string())
                .or_insert_with(|| {
                    let text = std::fs::read_to_string(crate::world::ui::on_disk(rel))
                        .map_err(|e| format!("{rel}: {e}"))?;
                    serde_yaml_ng::from_str::<graphon_ui::UiDocument>(&text)
                        .map_err(|e| format!("{rel}: {e}"))
                })
                .clone()
        });
        // Retain a style session on the transient Preview runtime. A theme
        // switch changes only visual fields, preserving input, focus and UI
        // animation state without touching the authoring .gui / Undo.
        let (session, styled, issues) = graphon_ui::UiStyleSession::compile(
            doc,
            &mut |rel| {
                let text = std::fs::read_to_string(crate::world::ui::on_disk(rel))
                    .map_err(|e| format!("{rel}: {e}"))?;
                let sheet = graphon_ui::UiStyleSheet::from_yaml(&text)?;
                sheet.validate_all_rules().map_err(|e| e.join("; "))?;
                Ok(sheet)
            },
            &self.preview_theme,
        );
        for issue in issues {
            log::warn!("UI style Preview [{}]: {}", issue.element, issue.message);
        }
        let mut rt = designer_runtime(styled, self.resolution);
        if session.has_styles() {
            rt.install_style_session(session);
        }
        collection_authoring::install_sample_collections(
            &mut rt,
            &self.preview_theme,
            &self.collection_authoring.sample_yaml,
            self.collection_authoring.edited_template(),
        );
        self.preview_runtime = Some(rt);
    }

    /// Refresh the interactive preview when a linked style sheet changes.
    /// No authored values or undo history are touched.
    pub(crate) fn on_style_asset_changed(&mut self, rel: &str) {
        let used = self.runtime.as_ref().is_some_and(|rt| {
            rt.doc().elements.iter().any(|e| {
                e.components.iter().any(|c| match c {
                    graphon_ui::Component::Style(binding) => {
                        let linked = if binding.sheet.is_empty() {
                            graphon_ui::DEFAULT_UI_STYLE_SHEET
                        } else {
                            &binding.sheet
                        };
                        linked.trim_start_matches("assets/") == rel.trim_start_matches("assets/")
                    }
                    _ => false,
                })
            })
        });
        if used
            || self
                .preview_runtime
                .as_ref()
                .is_some_and(|rt| rt.uses_style_sheet(rel))
        {
            self.issues_dirty = true;
            if self.preview || self.anim_preview {
                if let Some(rt) = self.preview_runtime.as_mut() {
                    let result = (|| {
                        let text = std::fs::read_to_string(crate::world::ui::on_disk(rel))
                            .map_err(|e| e.to_string())?;
                        let sheet = graphon_ui::UiStyleSheet::from_yaml(&text)?;
                        rt.reload_style_sheet(rel, sheet)
                    })();
                    match result {
                        Ok(report) => {
                            if report.resources_changed {
                                crate::world::ui::load_runtime_style_resources(rt);
                            }
                        }
                        Err(e) => self.load_error = Some(format!("UI style '{rel}': {e}")),
                    }
                }
            }
        }
    }

    /// Runtime для отрисовки и ввода: transient при Preview/Seek, иначе авторский.
    fn view_runtime_mut(&mut self) -> Option<&mut graphon_ui::UiRuntime> {
        if self.preview_runtime.is_some() {
            self.preview_runtime.as_mut()
        } else {
            self.runtime.as_mut()
        }
    }

    /// Первая аним-мутация создаёт transient runtime из авторского документа.
    fn anim_ensure_preview(&mut self) {
        if !self.anim_preview {
            self.refresh_preview_runtime();
            self.anim_preview = true;
        }
    }

    /// Завершить анимационное превью без восстановления всего документа:
    /// ключи и структурные правки, сделанные после ▶, остаются в авторском runtime.
    fn anim_restore(&mut self) -> bool {
        if !self.anim_preview {
            return false;
        }
        self.anim_preview = false;
        self.playing_anims.clear();
        if self.preview {
            self.refresh_preview_runtime();
        } else {
            self.preview_runtime = None;
        }
        true
    }

    /// Пересбор рантайма из YAML-текста (undo/redo команды .gui из
    /// редактора): saved-baseline сохраняется, поэтому возврат к точке
    /// сохранения снова делает документ чистым.
    pub fn reload_from_text(&mut self, text: &str) {
        if let Ok(doc) = serde_yaml_ng::from_str::<graphon_ui::UiDocument>(text) {
            let rel = self.loaded.clone().unwrap_or_default();
            let saved = self.saved_text.clone();
            self.set_doc(doc, &rel);
            self.saved_text = saved;
            self.refresh_dirty();
        }
    }

    fn set_doc(&mut self, doc: graphon_ui::UiDocument, rel: &str) {
        self.saved_text = serde_yaml_ng::to_string(&doc).unwrap_or_default();
        self.font_options = assets::load_font_options();
        self.resources_dirty = false;
        self.runtime = Some(designer_runtime(doc, self.resolution));
        self.loaded = Some(rel.to_string());
        self.selected.clear();
        self.tree_filter.clear();
        self.tree_collapsed.clear();
        self.drag = None;
        // Новый документ — другой атлас/кадр: старая текстура не валидна.
        self.gpu_tex = None;
        self.playing_anims.clear();
        // Кеш UI-фрагментов — к контексту старого документа.
        self.frag_defs.clear();
        self.issues_dirty = true;
        self.preview = false;
        self.preview_runtime = None;
        self.anim_preview = false;
        self.preview_events.clear();
        self.tl_drag = None;
        self.tl_edit = None;
        self.tl_rename = None;
        self.external_conflict = false;
        self.load_error = None;
        self.dirty = false;
    }

    /// Забрать ожидающий запрос GPU-бейка (его заберёт app.rs в Job::Frame).
    pub fn take_designer_request(&mut self) -> Option<crate::render_thread::UiDesignerBakeRequest> {
        self.gpu_req.take()
    }

    /// Внешняя правка: чистый документ перечитывается только после успешного
    /// разбора; грязный получает явный конфликт и никогда не теряет правки.
    pub fn check_external(&mut self) {
        if self.external_conflict {
            return;
        }
        let Some(rel) = self.loaded.as_deref().filter(|r| !r.is_empty()) else {
            return;
        };
        let resolved = crate::gltf::resolve_asset_path(rel);
        let (Ok(mtime), Some(stamp)) = (
            std::fs::metadata(&resolved).and_then(|m| m.modified()),
            self.saved_mtime,
        ) else {
            return;
        };
        if mtime <= stamp {
            return;
        }
        if self.dirty {
            self.external_conflict = true;
            log::warn!("интерфейс «{rel}» изменён снаружи при несохранённых правках");
            return;
        }
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                serde_yaml_ng::from_str::<graphon_ui::UiDocument>(&text).map_err(|e| e.to_string())
            }) {
            Ok(doc) => {
                let rel = rel.to_string();
                self.set_doc(doc, &rel);
                self.saved_mtime = Some(mtime);
                log::info!("интерфейс «{rel}» изменён снаружи — перечитан");
            }
            Err(e) => {
                self.load_error = Some(format!("{rel}: внешняя версия не прочитана: {e}"));
                self.saved_mtime = Some(mtime);
                log::warn!("интерфейс «{rel}»: внешняя версия не прочитана: {e}");
            }
        }
    }

    /// Решение конфликта «Перечитать»: локальные правки отбрасываются явно.
    pub fn reload_external(&mut self) {
        let Some(rel) = self.loaded.clone().filter(|r| !r.is_empty()) else {
            return;
        };
        let resolved = crate::gltf::resolve_asset_path(&rel);
        match std::fs::read_to_string(&resolved)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                serde_yaml_ng::from_str::<graphon_ui::UiDocument>(&text).map_err(|e| e.to_string())
            }) {
            Ok(doc) => {
                self.set_doc(doc, &rel);
                self.saved_mtime = std::fs::metadata(resolved).and_then(|m| m.modified()).ok();
            }
            Err(e) => self.load_error = Some(format!("{rel}: {e}")),
        }
    }

    /// Решение конфликта «Оставить мои»: файл не перезаписывается до Save.
    pub fn keep_local_changes(&mut self) {
        self.external_conflict = false;
        self.saved_mtime = self
            .loaded
            .as_deref()
            .filter(|r| !r.is_empty())
            .and_then(|rel| {
                std::fs::metadata(crate::gltf::resolve_asset_path(rel))
                    .and_then(|m| m.modified())
                    .ok()
            });
    }

    pub fn refresh_dirty(&mut self) {
        self.dirty = self.doc_text() != self.saved_text;
    }

    fn refresh_issues(&mut self) {
        if !self.issues_dirty {
            return;
        }
        self.issues = self
            .runtime
            .as_ref()
            .map(|rt| {
                let mut issues = rt.doc().validate();
                issues.extend(validation::validate_assets(rt.doc()));
                issues
            })
            .unwrap_or_default();
        self.issues_dirty = false;
    }

    /// Применить отложенную смену ресурсов после завершения заёмов egui.
    fn flush_resource_changes(&mut self) {
        if !std::mem::take(&mut self.resources_dirty) {
            return;
        }
        let Some(rt) = self.runtime.as_mut() else {
            return;
        };
        let fonts = crate::world::ui::collect_fonts(rt.doc());
        *rt.fonts_mut() = fonts;
        crate::world::ui::load_doc_images(rt);
        crate::world::ui::load_doc_ease_curves(rt);
        rt.invalidate();
    }

    /// Сериализация документа (undo-снапшоты/сохранение).
    fn doc_text(&self) -> String {
        self.runtime
            .as_ref()
            .map(|rt| serde_yaml_ng::to_string(rt.doc()).unwrap_or_default())
            .unwrap_or_default()
    }

    /// Записать .gui на диск и обновить рантайм мира (если документ
    /// активен в сцене). Возвращает rel.
    pub fn save(&mut self, world: &mut World) -> Result<String, String> {
        let rt = self.runtime.as_ref().ok_or("нет документа")?;
        let text = serde_yaml_ng::to_string(rt.doc()).map_err(|e| format!("сериализация: {e}"))?;
        let rel = match self.loaded.as_deref() {
            Some(rel) if !rel.is_empty() => rel.to_string(),
            _ => {
                // Имя от первого canvas-элемента, иначе дефолт.
                let base = rt
                    .doc()
                    .elements
                    .iter()
                    .find(|e| {
                        e.components
                            .iter()
                            .any(|c| matches!(c, graphon_ui::Component::Canvas(_)))
                    })
                    .map(|e| e.name.as_str())
                    .unwrap_or("ui");
                format!("ui/{base}.gui")
            }
        };
        let path = crate::gltf::resolve_asset_path(&rel);
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("каталог: {e}"))?;
        }
        std::fs::write(&path, &text).map_err(|e| format!("запись: {e}"))?;
        let _uid = crate::asset_ids::ensure_uid(&path, crate::asset_ids::MetaKind::UiDocument)
            .ok_or_else(|| format!("{rel}: не удалось записать .meta"))?;
        self.saved_mtime = std::fs::metadata(&path).and_then(|m| m.modified()).ok();
        crate::world::ui::reload_ui_doc_if_active(world, &rel)?;
        self.loaded = Some(rel.clone());
        self.saved_text = text;
        self.external_conflict = false;
        self.dirty = false;
        Ok(rel)
    }

    /// «Сохранить как»: отмена диалога не меняет документ; путь обязан быть
    /// внутри assets, чтобы ссылки/сборка продолжали работать.
    pub fn save_as(&mut self, world: &mut World) -> Result<Option<String>, String> {
        let mut dialog = rfd::FileDialog::new().add_filter("Graphon UI", &["gui"]);
        if let Some(rel) = self.loaded.as_deref().filter(|r| !r.is_empty()) {
            let path = crate::gltf::resolve_asset_path(rel);
            if let Some(dir) = path.parent() {
                dialog = dialog.set_directory(dir);
            }
            if let Some(name) = path.file_name() {
                dialog = dialog.set_file_name(name.to_string_lossy());
            }
        } else {
            dialog = dialog
                .set_directory(crate::world::ui::ui_assets_root().join("ui"))
                .set_file_name("ui.gui");
        }
        let Some(mut path) = dialog.save_file() else {
            return Ok(None);
        };
        match path.extension().and_then(|ext| ext.to_str()) {
            None => {
                let _ = path.set_extension("gui");
            }
            Some(ext) if ext.eq_ignore_ascii_case("gui") => {}
            Some(_) => return Err("файл должен иметь расширение .gui".into()),
        }
        let root = crate::world::ui::ui_assets_root();
        let rel = path
            .strip_prefix(&root)
            .map_err(|_| "файл должен находиться внутри assets/".to_string())?
            .to_str()
            .ok_or_else(|| "путь не является UTF-8".to_string())?
            .replace('\\', "/");
        let previous = self.loaded.clone();
        self.loaded = Some(rel);
        match self.save(world) {
            Ok(saved) => Ok(Some(saved)),
            Err(error) => {
                self.loaded = previous;
                Err(error)
            }
        }
    }

    // ─── мелкие помощники ──────────────────────────────────────────────

    /// Может ли глобальный dispatcher передать клавишу канвасу `.gui`.
    pub(crate) fn canvas_accepts_edit_input(&self, pos: egui::Pos2) -> bool {
        !self.preview && self.canvas_rect.is_some_and(|rect| rect.contains(pos))
    }

    /// Стабильный ключ одного жеста/поля. Нулевое значение запрещает merge:
    /// rename → цвет → добавление элемента остаются отдельными командами.
    fn continuous_edit_group(&self, ctx: &egui::Context) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        if let Some(drag) = &self.drag {
            "canvas".hash(&mut h);
            drag.start.x.to_bits().hash(&mut h);
            drag.start.y.to_bits().hash(&mut h);
            std::mem::discriminant(&drag.mode).hash(&mut h);
            self.selected.hash(&mut h);
        } else if let Some(drag) = &self.tl_drag {
            "timeline".hash(&mut h);
            self.tl_anim.hash(&mut h);
            match drag {
                TlDrag::Key { track, key, .. } => {
                    track.hash(&mut h);
                    key.hash(&mut h);
                }
                TlDrag::Event { idx, .. } => idx.hash(&mut h),
                TlDrag::Ruler => "ruler".hash(&mut h),
            }
        } else if let Some(id) = ctx.memory(|m| m.focused()) {
            id.hash(&mut h);
        } else {
            return 0;
        }
        let value = h.finish();
        if value == 0 {
            1
        } else {
            value
        }
    }

    fn doc(&self) -> Option<&graphon_ui::UiDocument> {
        self.runtime.as_ref().map(|rt| rt.doc())
    }

    /// Единственное выделение (инспектор редактирует его).
    fn single_sel(&self) -> Option<String> {
        if self.selected.len() == 1 {
            self.selected.first().cloned()
        } else {
            None
        }
    }
}

/// Показ плавающего окна (плавающая секция, после всех Areas).
pub fn show(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    if !(session.ui_editor_open && !session.ui_editor_docked) {
        return;
    }
    show_core(ui, world, session, false);
}

/// Ветка дока (док-блок, до любых Areas). None — не прикреплён/закрыт.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    if !(session.ui_editor_open && session.ui_editor_docked) {
        return None;
    }
    show_core(ui, world, session, true)
}

/// Запрос из вкладок мультидока (2v волна 4): переключение/закрытие/
/// переупорядочивание. Выполняется в show_core после отрисовки (swap
/// стейта — со следующего кадра).
enum TabReq {
    Switch(String),
    Close(String),
    Move(String, bool), // (rel, вправо?)
}

impl EditorSession {
    /// Открыть .gui в дизайнере (мультидок 2v волна 4): новая вкладка
    /// (или переключение на уже открытую) + активация.
    pub fn open_ui_doc(&mut self, rel: &str) {
        self.ui_editing = Some(rel.to_string());
        self.ui_editor_open = true;
        if !rel.is_empty() && !self.ui_tabs.iter().any(|t| t == rel) {
            self.ui_tabs.push(rel.to_string());
        }
    }

    pub fn any_ui_dirty(&self) -> bool {
        self.ui_panel.dirty
            || self.ui_panel.style_editor.dirty()
            || self.ui_panel.collection_authoring.dirty()
            || self.ui_stash.values().any(|state| {
                state.dirty || state.style_editor.dirty() || state.collection_authoring.dirty()
            })
    }

    /// Сохранить активный документ и синхронизировать rel вкладки после
    /// автоматического имени нового `.gui`.
    pub(crate) fn save_active_ui(&mut self, world: &mut World) -> Result<String, String> {
        let old = self.ui_panel.loaded.clone().unwrap_or_default();
        let rel = self.ui_panel.save(world)?;
        if self.ui_panel.style_editor.dirty() {
            self.ui_panel.style_editor.save()?;
        }
        if self.ui_panel.collection_authoring.save_if_dirty()? {
            world.rebuild_ui();
        }
        if old != rel {
            self.remap_ui_document_rel(&old, &rel);
            for tab in &mut self.ui_tabs {
                if *tab == old {
                    *tab = rel.clone();
                }
            }
        }
        if !rel.is_empty() && !self.ui_tabs.iter().any(|tab| tab == &rel) {
            self.ui_tabs.push(rel.clone());
        }
        self.ui_editing = Some(rel.clone());
        Ok(rel)
    }

    pub fn save_ui_tab(&mut self, world: &mut World, rel: &str) -> Result<(), String> {
        if self.ui_panel.loaded.as_deref() == Some(rel) {
            return self.save_active_ui(world).map(|_| ());
        }
        let Some(mut state) = self.ui_stash.remove(rel) else {
            return Ok(());
        };
        let result = state.save(world).and_then(|new_rel| {
            if state.style_editor.dirty() {
                state.style_editor.save()?;
            }
            if state.collection_authoring.save_if_dirty()? {
                world.rebuild_ui();
            }
            Ok(new_rel)
        });
        match result {
            Ok(new_rel) => {
                self.remap_ui_document_rel(rel, &new_rel);
                for tab in &mut self.ui_tabs {
                    if tab == rel {
                        *tab = new_rel.clone();
                    }
                }
                if !new_rel.is_empty() && !self.ui_tabs.iter().any(|tab| tab == &new_rel) {
                    self.ui_tabs.push(new_rel.clone());
                }
                self.ui_stash.insert(new_rel, state);
                Ok(())
            }
            Err(e) => {
                self.ui_stash.insert(rel.to_string(), state);
                Err(e)
            }
        }
    }

    /// false — хотя бы один документ не записался; закрытие отменяется.
    pub fn save_all_dirty_ui(&mut self, world: &mut World) -> bool {
        if (self.ui_panel.dirty
            || self.ui_panel.style_editor.dirty()
            || self.ui_panel.collection_authoring.dirty())
            && self.save_active_ui(world).is_err()
        {
            return false;
        }
        let dirty: Vec<String> = self
            .ui_stash
            .iter()
            .filter(|(_, state)| {
                state.dirty || state.style_editor.dirty() || state.collection_authoring.dirty()
            })
            .map(|(rel, _)| rel.clone())
            .collect();
        for rel in dirty {
            if self.save_ui_tab(world, &rel).is_err() {
                return false;
            }
        }
        true
    }

    pub fn close_ui_tab_now(&mut self, rel: &str) {
        self.ui_tabs.retain(|tab| tab != rel);
        self.ui_stash.remove(rel);
        if self.ui_editing.as_deref() == Some(rel) {
            // Не возвращать закрытый активный документ через stash на
            // следующем кадре переключения вкладки.
            self.ui_panel = PanelState::default();
            self.ui_editing = self.ui_tabs.last().cloned();
            if self.ui_editing.is_none() {
                self.ui_editor_open = false;
            }
        }
    }

    /// «Не сохранять» при закрытии всего дизайнера: stash и активный
    /// transient-документ удаляются, повторное открытие читает файлы с диска.
    pub fn discard_all_ui(&mut self) {
        self.ui_stash.clear();
        self.ui_panel = PanelState::default();
        self.ui_editing = None;
        self.ui_editor_open = false;
    }
}

/// Общее ядро пары док/окно: загрузка, контейнер, undo, сохранение.
fn show_core(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    docked: bool,
) -> Option<egui::Rect> {
    // Мультидок (2v волна 4): ui_editing — активная вкладка; смена —
    // swap активного PanelState со стэшем под rel. Состояния неактивных
    // документов (включая несохранённые правки) живут в stash.
    {
        let rel = session.ui_editing.clone().unwrap_or_default();
        if session.ui_panel.loaded.as_deref() != Some(rel.as_str()) {
            let old = session.ui_panel.loaded.clone().unwrap_or_default();
            let prev = std::mem::take(&mut session.ui_panel);
            session.ui_stash.insert(old, prev);
            session.ui_panel = session.ui_stash.remove(&rel).unwrap_or_default();
            if !rel.is_empty() && !session.ui_tabs.iter().any(|t| t == &rel) {
                session.ui_tabs.push(rel);
            }
        }
        if session.ui_tabs.is_empty() {
            // Вкладки не переживают рестарт пустыми: активная прошлой сессии.
            if let Some(r) = session.ui_editing.clone().filter(|r| !r.is_empty()) {
                session.ui_tabs.push(r);
            }
        }
    }
    let Some(rel) = session.ui_editing.clone() else {
        session.ui_editor_open = false;
        return None;
    };
    if rel.is_empty() {
        session.ui_panel.ensure_blank();
    } else {
        session.ui_panel.ensure_loaded(&rel);
        session.ui_panel.check_external();
    }
    session.ui_panel.refresh_issues();
    let float_title = (!docked).then(|| {
        let name = session
            .ui_panel
            .loaded
            .as_deref()
            .filter(|r| !r.is_empty())
            .map(|r| r.rsplit('/').next().unwrap_or(r).to_string())
            .unwrap_or_else(|| "новый".into());
        format!("{} — {}", crate::editor::WIN_UI, name)
    });
    let saved = float_title
        .as_deref()
        .and_then(|t| session.float_rects.get(t).copied());

    let tabs: Vec<String> = session.ui_tabs.clone();
    // Грязные метки вкладок: активная — из panel, остальные — из стэша.
    let tabs_dirty: Vec<bool> = tabs
        .iter()
        .map(|t| {
            if session.ui_panel.loaded.as_deref() == Some(t.as_str()) {
                session.ui_panel.dirty
                    || session.ui_panel.style_editor.dirty()
                    || session.ui_panel.collection_authoring.dirty()
            } else {
                session.ui_stash.get(t).is_some_and(|s| {
                    s.dirty || s.style_editor.dirty() || s.collection_authoring.dirty()
                })
            }
        })
        .collect();

    let panel = &mut session.ui_panel;
    // Load collection asset pickers outside the egui rendering callbacks;
    // subsequent frames reuse the cached catalog until explicit refresh.
    if !panel.preview
        && panel.runtime.as_ref().is_some_and(|rt| {
            rt.doc().elements.iter().any(|element| {
                element.components.iter().any(|component| {
                    matches!(
                        component,
                        graphon_ui::Component::ListView(_) | graphon_ui::Component::GridView(_)
                    )
                })
            })
        })
    {
        panel.collection_authoring.ensure_catalog();
    }
    let before = panel.doc_text();
    let mut changed = false;
    let mut save_requested = false;
    let mut save_as_requested = false;
    let mut captured: Option<(String, egui::Rect)> = None;
    let mut tab_req: Option<TabReq> = None;

    let dock_rect = if docked {
        crate::editor::docked_window_ui(&UI_SPEC, ui, true, true, |ui| {
            body_ui(
                ui,
                panel,
                &mut changed,
                &mut save_requested,
                &mut save_as_requested,
                &tabs,
                &tabs_dirty,
                &mut tab_req,
            )
        })
    } else {
        let title = float_title.clone().expect("проверено выше");
        let mut open = session.ui_editor_open;
        let out = crate::editor::floating_window_ui(
            &UI_SPEC,
            ui,
            open,
            false,
            title.clone(),
            saved,
            |ui| {
                body_ui(
                    ui,
                    panel,
                    &mut changed,
                    &mut save_requested,
                    &mut save_as_requested,
                    &tabs,
                    &tabs_dirty,
                    &mut tab_req,
                )
            },
        );
        if let Some(rect) = out.persist_rect {
            captured = Some((title, rect));
        }
        open = out.open;
        if out.pin_dock_clicked {
            session.ui_editor_docked = true;
        }
        if !open && session.any_ui_dirty() {
            session.ui_close_pending = Some(crate::editor::UiCloseAction::Editor);
            session.ui_editor_open = true;
        } else {
            session.ui_editor_open = open;
        }
        out.shown
    };

    // The .guit editor saves an independent asset, never an .gui Undo
    // snapshot. Rebuild the world only after an explicit template save.
    collection_authoring::show(ui.ctx(), &mut session.ui_panel.collection_authoring);
    let sample_changed = session.ui_panel.collection_authoring.take_sample_dirty();
    let template_changed = session.ui_panel.collection_authoring.take_visual_dirty();
    if session.ui_panel.preview && (sample_changed || template_changed) {
        session.ui_panel.refresh_preview_runtime();
    }
    if let Some(path) = session.ui_panel.collection_authoring.take_saved() {
        session.ui_panel.issues_dirty = true;
        world.rebuild_ui();
        if session.ui_panel.preview {
            session.ui_panel.refresh_preview_runtime();
        }
        session.add_toast(
            crate::toast::Kind::Success,
            format!("UI шаблон сохранён: {path}"),
        );
    }

    // Сохранение и undo — после последнего заёма panel (add_toast мутирует
    // session целиком: тосты публикуем после освобождения заёма, как в
    // behavior_panel).
    let mut toast: Option<(crate::toast::Kind, String)> = None;
    if save_requested {
        match session.save_active_ui(world) {
            Ok(saved_rel) => {
                log::info!("интерфейс сохранён: {saved_rel}");
                session.ui_editing = Some(saved_rel.clone());
                // Документ совпал с диском — индикатор ● гаснет.
                session.ui_panel.dirty = false;
                session.ui_panel.issues_dirty = true;
                session.ui_panel.refresh_issues();
                let errors = session
                    .ui_panel
                    .issues
                    .iter()
                    .filter(|issue| issue.severity == graphon_ui::UiIssueSeverity::Error)
                    .count();
                toast = Some((
                    if errors == 0 {
                        crate::toast::Kind::Success
                    } else {
                        crate::toast::Kind::Warn
                    },
                    if errors == 0 {
                        format!("Интерфейс сохранён: {saved_rel}")
                    } else {
                        format!("Интерфейс сохранён: {saved_rel}; проблем: {errors}")
                    },
                ));
            }
            Err(e) => {
                log::warn!("сохранение интерфейса: {e}");
                toast = Some((
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                ));
            }
        }
    } else if save_as_requested {
        let previous = session.ui_panel.loaded.clone().unwrap_or_default();
        match session.ui_panel.save_as(world) {
            Ok(Some(saved_rel)) => {
                session.remap_ui_document_rel(&previous, &saved_rel);
                for tab in &mut session.ui_tabs {
                    if *tab == previous {
                        *tab = saved_rel.clone();
                    }
                }
                session.ui_editing = Some(saved_rel.clone());
                if !session.ui_tabs.iter().any(|tab| tab == &saved_rel) {
                    session.ui_tabs.push(saved_rel.clone());
                }
                toast = Some((
                    crate::toast::Kind::Success,
                    format!("Интерфейс сохранён: {saved_rel}"),
                ));
            }
            Ok(None) => {}
            Err(e) => {
                toast = Some((
                    crate::toast::Kind::Error,
                    format!("Сохранение не удалось: {e}"),
                ));
            }
        }
    }
    if let Some((kind, text)) = toast {
        session.add_toast(kind, text);
    }
    if let Some(rel) = session.ui_panel.style_editor.take_saved() {
        // Explicit save reimports immediately. The watcher may be unavailable
        // or debounced; the user must not need a second save for Play parity.
        if let Err(e) = crate::world::ui::reload_ui_style_if_active(world, &rel) {
            session.add_toast(
                crate::toast::Kind::Warn,
                format!("UI style refresh '{rel}': {e}"),
            );
        }
        session.ui_panel.on_style_asset_changed(&rel);
        session.ui_panel.issues_dirty = true;
    }
    let panel = &mut session.ui_panel;
    // Превью — read-only (двойная страховка поверх гейтов body_ui): ни один
    // путь не должен пушить undo-снапшот с рантайм-мутациями превью.
    if panel.preview {
        changed = false;
    }
    if changed {
        let after = panel.doc_text();
        if before != after {
            let rel = panel.loaded.clone().unwrap_or_default();
            let group = panel.edit_group;
            // panel больше не трогаем до конца блока — push берёт session.
            session.push_ui_document(rel, before, after, group);
            // Правка ушла в undo-историю; сравнение с saved-baseline также
            // корректно обрабатывает серию правок обратно к сохранённому YAML.
            session.ui_panel.issues_dirty = true;
            session.ui_panel.refresh_dirty();
        }
    }
    if let Some((t, r)) = captured {
        session.capture_float_rect(&t, r);
    }
    // Запросы вкладок (мультидок 2v волна 4): swap стейта произойдёт
    // на входе следующего кадра (здесь panel ещё заимствован).
    if let Some(req) = tab_req {
        match req {
            TabReq::Switch(rel) => session.ui_editing = Some(rel),
            TabReq::Close(rel) => {
                let dirty = if session.ui_panel.loaded.as_deref() == Some(rel.as_str()) {
                    session.ui_panel.dirty
                        || session.ui_panel.style_editor.dirty()
                        || session.ui_panel.collection_authoring.dirty()
                } else {
                    session.ui_stash.get(&rel).is_some_and(|state| {
                        state.dirty
                            || state.style_editor.dirty()
                            || state.collection_authoring.dirty()
                    })
                };
                if dirty {
                    session.ui_close_pending = Some(crate::editor::UiCloseAction::Tab(rel));
                } else {
                    session.close_ui_tab_now(&rel);
                }
            }
            TabReq::Move(rel, right) => {
                if let Some(i) = session.ui_tabs.iter().position(|t| t == &rel) {
                    let j = if right {
                        (i + 1).min(session.ui_tabs.len().saturating_sub(1))
                    } else {
                        i.saturating_sub(1)
                    };
                    if i != j {
                        session.ui_tabs.swap(i, j);
                    }
                }
            }
        }
    }
    dock_rect
}

// ─── Тело панели ────────────────────────────────────────────────────────────

fn body_ui(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    changed: &mut bool,
    save: &mut bool,
    save_as: &mut bool,
    tabs: &[String],
    tabs_dirty: &[bool],
    tab_req: &mut Option<TabReq>,
) {
    // Вкладки мультидока — первыми В ШАПКЕ (ширина, не высота: правую
    // колонку и стражи её хвоста не трогаем).
    // Шапка: вкладки + имя + сохранить.
    ui.horizontal(|ui| {
        for (i, tab) in tabs.iter().enumerate() {
            let short = tab.rsplit('/').next().unwrap_or(tab);
            let active = panel.loaded.as_deref() == Some(tab.as_str());
            // Грязная метка ●: документ отличается от диска (флаги собраны
            // в show_core: активная — из panel, неактивные — из стэша).
            let label = if tabs_dirty.get(i).copied().unwrap_or(false) {
                format!("{short} ●")
            } else {
                short.to_string()
            };
            let resp = ui.selectable_label(active, label);
            if resp.clicked() && !active {
                *tab_req = Some(TabReq::Switch(tab.clone()));
            }
            resp.context_menu(|ui| {
                if ui.button("Закрыть вкладку").clicked() {
                    *tab_req = Some(TabReq::Close(tab.clone()));
                    ui.close();
                }
                if ui.button("Влево").clicked() {
                    *tab_req = Some(TabReq::Move(tab.clone(), false));
                    ui.close();
                }
                if ui.button("Вправо").clicked() {
                    *tab_req = Some(TabReq::Move(tab.clone(), true));
                    ui.close();
                }
            });
        }
        if !tabs.is_empty() {
            ui.separator();
        }
        let name = panel
            .loaded
            .as_deref()
            .filter(|r| !r.is_empty())
            .unwrap_or("<новый документ>");
        ui.label(name);
        if ui
            .add_enabled(!panel.preview, egui::Button::new("Сохранить"))
            .clicked()
        {
            *save = true;
        }
        // Интерактивное превью (2v волна 2): ввод канваса живой, документ
        // read-only; выход — пересбор рантайма из снимка. Оба виджета
        // обязаны рендериться каждый кадр (short-circuit || пропустит второй).
        let mut preview = panel.preview;
        let c1 = ui.selectable_value(&mut preview, false, "Правка").changed();
        let c2 = ui.selectable_value(&mut preview, true, "Превью").changed();
        if c1 || c2 {
            panel.set_preview(preview);
        }
        if panel.preview {
            panel.style_editor.ensure_loaded();
            let names: Vec<String> = panel
                .style_editor
                .selected_sheet()
                .map(|sheet| sheet.themes.keys().cloned().collect())
                .unwrap_or_default();
            let mut next = panel.preview_theme.clone();
            egui::ComboBox::from_id_salt("ui_preview_global_theme")
                .selected_text(if next.is_empty() {
                    "Theme: Base"
                } else {
                    &next
                })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut next, String::new(), "Base");
                    for name in names {
                        ui.selectable_value(&mut next, name.clone(), &name);
                    }
                });
            if next != panel.preview_theme {
                if let Some(rt) = panel.preview_runtime.as_mut() {
                    match rt.set_style_theme(&next) {
                        Ok(_) => panel.preview_theme = next,
                        Err(err) => panel.load_error = Some(format!("UI Theme: {err}")),
                    }
                }
            }
        }
        ui.weak(format!("зум {:.0}%", panel.zoom * 100.0));
        // Превью разрешения (волна 2): раскладка/бейк под выбранный
        // root-size; смена — пересчёт вписывания (zoom=0 → refit).
        egui::ComboBox::from_id_salt("ui_res_preview")
            .selected_text(format!(
                "{:.0}×{:.0}",
                panel.resolution[0], panel.resolution[1]
            ))
            .show_ui(ui, |ui| {
                for r in RESOLUTION_PRESETS {
                    let label = format!("{:.0}×{:.0}", r[0], r[1]);
                    if ui
                        .selectable_value(&mut panel.resolution, r, label)
                        .changed()
                    {
                        panel.zoom = 0.0; // refit под новый размер
                        if let Some(rt) = panel.runtime.as_mut() {
                            rt.set_viewport(panel.resolution);
                        }
                    }
                }
            });
        ui.checkbox(&mut panel.safe_area, "Safe area");
        // Snap драга к сетке (0 — выкл). Сетка рисуется на канвасе.
        let mut snap_on = panel.snap_step > 0.0;
        if ui.checkbox(&mut snap_on, "Сетка").changed() {
            panel.snap_step = if snap_on { 8.0 } else { 0.0 };
        }
        if snap_on {
            let mut step = panel.snap_step;
            if ui
                .add(
                    egui::DragValue::new(&mut step)
                        .speed(1.0)
                        .range(2.0..=128.0),
                )
                .changed()
            {
                panel.snap_step = step.max(2.0);
            }
        }
        // Таймлайн анимаций (2v волна 3): bottom-панель окна дизайнера.
        let mut timeline = panel.timeline;
        if ui.checkbox(&mut timeline, "Таймлайн").changed() {
            if !timeline {
                // Выключение с играющей/скрабленной анимацией — откат
                // сэмплов (документ read-only относительно аним-превью).
                panel.anim_restore();
            }
            panel.timeline = timeline;
        }
    });
    if let Some(error) = panel.load_error.clone() {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(ui.visuals().error_fg_color, error);
            if ui.small_button("Скрыть").clicked() {
                panel.load_error = None;
            }
        });
    }
    if panel.external_conflict {
        ui.horizontal_wrapped(|ui| {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "Файл изменён снаружи. Локальные правки не перезаписаны.",
            );
            if ui.button("Перечитать").clicked() {
                panel.reload_external();
            }
            if ui.button("Оставить мои").clicked() {
                panel.keep_local_changes();
            }
        });
    }
    ui.separator();
    // Палитра — вертикальная панель слева: высоту дока/окна и правую
    // колонку не трогаем (стражи хвоста колонки держат компоновку),
    // канвас отдаёт ~96 px ширины. В превью документ read-only — палитра
    // не нужна (паритет read-only: никаких правок из панелей).
    if !panel.preview {
        *changed |= palette_ui(ui, panel);
    }

    // Таймлайн — авторский редактор, в интерактивном Preview полностью скрыт,
    // чтобы ни один контрол не менял authoring document в обход dirty/undo.
    if panel.timeline && !panel.preview {
        *changed |= timeline_ui(ui, panel);
    }

    // Правая колонка — Panel (не ScrollArea в horizontal — ловушка №1
    // egui-layout-guard): честно оставляет канвасу полную высоту.
    let mut side_changed = false;
    egui::Panel::right("ui_panel_side")
        .frame(egui::Frame::NONE)
        .resizable(false)
        .exact_size(300.0)
        .show(ui, |ui| {
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("ui_panel_side_scroll")
                .show(ui, |ui| {
                    if panel.preview {
                        anims_ui(ui, panel);
                        preview_events_ui(ui, panel);
                    } else {
                        side_changed |= tree_ui(ui, panel);
                        ui.separator();
                        side_changed |= inspector_ui(ui, panel);
                        ui.separator();
                        egui::CollapsingHeader::new("Style System (.gstyle)")
                            .id_salt("ui_style_system")
                            .default_open(false)
                            .show(ui, |ui| {
                                side_changed |= style_editor::show(
                                    ui,
                                    &mut panel.style_editor,
                                    panel.runtime.as_mut(),
                                );
                            });
                        ui.separator();
                        issues_ui(ui, panel);
                        ui.separator();
                        anims_ui(ui, panel);
                        preview_events_ui(ui, panel);
                        ui.separator();
                        side_changed |= fragment_params_ui(ui, panel);
                        ui.separator();
                        side_changed |= align_ui(ui, panel);
                    }
                });
        });
    // Превью — read-only: правки из панелей (дерево/инспектор/параметры)
    // не идут в undo и на диск (защита от «правка в превью → снапшот с
    // рантайм-мутациями»). Заодно закрывает колесо/клавиши полей.
    if panel.preview {
        side_changed = false;
    }
    *changed |= side_changed;

    // Канвас — остаток.
    canvas_ui(ui, panel, changed);
    if !panel.preview && !ui.ctx().egui_wants_keyboard_input() {
        let (ctrl, shift, s) = ui.input(|i| {
            (
                i.modifiers.ctrl,
                i.modifiers.shift,
                i.key_pressed(egui::Key::S),
            )
        });
        // Ctrl+S обрабатывает App::run_editor_action (одна запись).
        // Здесь только отдельное «Сохранить как».
        if ctrl && shift && s {
            *save_as = true;
        }
    }
    panel.flush_resource_changes();
    panel.edit_group = if *changed {
        panel.continuous_edit_group(ui.ctx())
    } else {
        0
    };
}

/// Каталог шаблонов пользователя (2v волна 4): assets/ui_templates/.
fn templates_dir() -> std::path::PathBuf {
    crate::gltf::resolve_asset_path("ui_templates")
}

/// Перечитать кеш шаблонов с диска (первый показ палитры / кнопка ⟳).
fn load_templates(panel: &mut PanelState) {
    panel.templates.clear();
    let dir = templates_dir();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "yaml") {
                if let Ok(text) = std::fs::read_to_string(&p) {
                    if let Ok(els) = serde_yaml_ng::from_str::<Vec<graphon_ui::UiElement>>(&text) {
                        let name = p
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .unwrap_or("шаблон")
                            .to_string();
                        panel.templates.push((name, els));
                    }
                }
            }
        }
    }
    panel.templates.sort_by(|a, b| a.0.cmp(&b.0));
    panel.templates_loaded = true;
}

/// Сохранить поддерево элемента как шаблон (yaml BFS-списка элементов).
fn save_template(panel: &mut PanelState, elem: &str) {
    let Some(rt) = panel.runtime.as_ref() else {
        return;
    };
    let Some(sub) = rt.doc().extract_subtree(elem) else {
        return;
    };
    let dir = templates_dir();
    if std::fs::create_dir_all(&dir).is_err() {
        log::warn!("шаблоны: не создать каталог {}", dir.display());
        return;
    }
    // Имя файла — база имени («panel_2» → «panel»), небуквы → '_'.
    let base = elem
        .rfind('_')
        .filter(|&p| !elem[p + 1..].is_empty() && elem[p + 1..].chars().all(|c| c.is_ascii_digit()))
        .map(|p| &elem[..p])
        .unwrap_or(elem);
    let safe: String = base
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let path = dir.join(format!("{safe}.yaml"));
    match serde_yaml_ng::to_string(&sub) {
        Ok(text) => match std::fs::write(&path, text) {
            Ok(()) => {
                log::info!("шаблон сохранён: {}", path.display());
                panel.templates_loaded = false;
            }
            Err(e) => log::warn!("шаблон {}: {e}", path.display()),
        },
        Err(e) => log::warn!("шаблон {}: сериализация: {e}", path.display()),
    }
}

/// Родитель по умолчанию для вставки (палитра/шаблоны): единичное
/// выделение → первый канвас в документе.
fn insert_parent(panel: &PanelState) -> Option<String> {
    panel.single_sel().or_else(|| {
        panel.runtime.as_ref().and_then(|rt| {
            rt.doc()
                .elements
                .iter()
                .find(|e| {
                    e.components
                        .iter()
                        .any(|c| matches!(c, graphon_ui::Component::Canvas(_)))
                })
                .map(|e| e.name.clone())
        })
    })
}

/// Файл стилей проекта: assets/ui_theme.yaml (имя → [r,g,b,a] линейные).
fn theme_file() -> std::path::PathBuf {
    crate::gltf::resolve_asset_path("ui_theme.yaml")
}

fn load_themes(panel: &mut PanelState) {
    panel.themes.clear();
    let path = theme_file();
    if let Ok(text) = std::fs::read_to_string(&path) {
        if let Ok(map) =
            serde_yaml_ng::from_str::<std::collections::BTreeMap<String, [f32; 4]>>(&text)
        {
            panel.themes = map.into_iter().collect();
        }
    }
    panel.themes_loaded = true;
}

/// Цветовой редактор инспектора дизайнера: пикер + сэмплы стилей проекта
/// (клик по сэмплу пишет конкретный RGBA — «@имя» в [f32;4] не выразить,
/// модель цвета в .gui массивная). Темы передаём слайсом: у вызывающих
/// component_editor рантайм уже заимствован из panel (дизъюнктные поля).
fn ui_color_edit(ui: &mut egui::Ui, themes: &[(String, [f32; 4])], c: &mut [f32; 4]) -> bool {
    let mut changed = crate::sg_blackboard::color_edit_linear(ui, c);
    if !themes.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.weak("стили:");
            for (name, col) in themes {
                let col32 = egui::Color32::from_rgb(
                    (col[0].clamp(0.0, 1.0) * 255.0) as u8,
                    (col[1].clamp(0.0, 1.0) * 255.0) as u8,
                    (col[2].clamp(0.0, 1.0) * 255.0) as u8,
                );
                if ui
                    .add(
                        egui::Button::new("  ")
                            .fill(col32)
                            .min_size(egui::vec2(18.0, 14.0)),
                    )
                    .on_hover_text(name.clone())
                    .clicked()
                {
                    *c = *col;
                    changed = true;
                }
            }
        });
    }
    changed
}

/// Palette favorites are document-independent editor preferences.
fn palette_favorites_path() -> std::path::PathBuf {
    crate::world::ui::ui_assets_root().join("ui_palette_favorites.yaml")
}

fn load_palette_favorites(panel: &mut PanelState) {
    panel.palette_favorites_loaded = true;
    if let Ok(src) = std::fs::read_to_string(palette_favorites_path()) {
        if let Ok(names) = serde_yaml_ng::from_str::<Vec<String>>(&src) {
            panel.palette_favorites = KindTemplate::ALL
                .into_iter()
                .filter(|tpl| names.iter().any(|name| name == &format!("{tpl:?}")))
                .collect();
        }
    }
}

fn save_palette_favorites(panel: &PanelState) {
    let names: Vec<String> = KindTemplate::ALL
        .into_iter()
        .filter(|tpl| panel.palette_favorites.contains(tpl))
        .map(|tpl| format!("{tpl:?}"))
        .collect();
    if let Ok(src) = serde_yaml_ng::to_string(&names) {
        if let Err(e) = std::fs::write(palette_favorites_path(), src) {
            log::warn!("UI palette favorites: {e}");
        }
    }
}

fn palette_drag_for(panel: &PanelState, tpl: KindTemplate) -> PaletteDrag {
    let configured = panel.palette_kind == tpl;
    PaletteDrag {
        tpl,
        variant: (configured && !panel.palette_variant.is_empty())
            .then(|| panel.palette_variant.clone()),
        size: (configured && !panel.palette_size.is_empty()).then(|| panel.palette_size.clone()),
        sheet: panel.style_editor.path.clone(),
    }
}

/// A palette drop is a single authoring command: create the widget, attach
/// style metadata, then invalidate. The outer UI document snapshot records
/// the entire insertion (including style links) as one Undo action.
fn add_palette_item(
    panel: &mut PanelState,
    parent: Option<&str>,
    payload: &PaletteDrag,
    pos: Option<[f32; 2]>,
) {
    add_element(panel, parent, payload.tpl, pos);
    let Some(kind) = payload.tpl.component_kind() else {
        return;
    };
    if payload.variant.is_none() && payload.size.is_none() {
        return;
    }
    let Some(name) = panel.selected.first().cloned() else {
        return;
    };
    let Some(rt) = panel.runtime.as_mut() else {
        return;
    };
    let Some(index) = rt.doc().find(&name) else {
        return;
    };
    let mut binding = graphon_ui::UiStyleBinding::default();
    binding.sheet = payload.sheet.clone();
    if let Some(variant) = &payload.variant {
        binding.variants.insert(kind.into(), variant.clone());
    }
    if let Some(size) = &payload.size {
        binding.size_variants.insert(kind.into(), size.clone());
    }
    rt.doc_mut().elements[index]
        .components
        .push(graphon_ui::Component::Style(binding));
    rt.invalidate();
}

/// Палитра виджетов (2v): вертикальная панель слева от канваса.
/// Drag&Drop на канвас ставит элемент в точку отпускания; клик — в центр
/// видимой области канваса. Родитель — как у add_element (выделение →
/// первый canvas). Панель — слева, чтобы не съедать высоту правой колонки.
fn palette_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut clicked: Option<PaletteDrag> = None;
    let mut insert_template: Option<usize> = None;
    egui::Panel::left("ui_palette_bar")
        .frame(egui::Frame::NONE)
        .resizable(false)
        .exact_size(210.0)
        .show(ui, |ui| {
            egui::ScrollArea::vertical()
                .id_salt("ui_palette_scroll")
                .show(ui, |ui| {
                    if !panel.palette_favorites_loaded {
                        load_palette_favorites(panel);
                    }
                    panel.style_editor.ensure_loaded();
                    ui.strong("Palette");
                    ui.add(
                        egui::TextEdit::singleline(&mut panel.palette_search)
                            .desired_width(176.0)
                            .hint_text("Поиск компонентов"),
                    );
                    ui.checkbox(&mut panel.palette_favorites_only, "Избранное");
                    // Keep the two primary authoring groups reachable without
                    // scrolling past a growing Containers section. The chips
                    // reuse the existing search filter instead of adding
                    // separate palette state.
                    ui.horizontal(|ui| {
                        for category in ["Containers", "Controls"] {
                            if ui.small_button(category).clicked() {
                                panel.palette_search = category.to_string();
                            }
                        }
                    });
                    ui.separator();
                    ui.weak("Preset for:");
                    egui::ComboBox::from_id_salt("ui_palette_preset_kind")
                        .selected_text(panel.palette_kind.label())
                        .show_ui(ui, |ui| {
                            for tpl in KindTemplate::ALL {
                                if tpl.component_kind().is_some()
                                    && ui
                                        .selectable_value(&mut panel.palette_kind, tpl, tpl.label())
                                        .clicked()
                                {
                                    panel.palette_variant.clear();
                                    panel.palette_size.clear();
                                }
                            }
                        });
                    let chosen_kind = panel.palette_kind.component_kind().unwrap_or("button");
                    let variants: Vec<String> = panel
                        .style_editor
                        .selected_sheet()
                        .and_then(|sheet| sheet.variants.get(chosen_kind))
                        .map(|v| v.keys().cloned().collect())
                        .unwrap_or_default();
                    let sizes: Vec<String> = panel
                        .style_editor
                        .selected_sheet()
                        .and_then(|sheet| sheet.sizes.get(chosen_kind))
                        .map(|v| v.keys().cloned().collect())
                        .unwrap_or_default();
                    egui::ComboBox::from_id_salt("ui_palette_variant")
                        .selected_text(if panel.palette_variant.is_empty() {
                            "Style: default"
                        } else {
                            &panel.palette_variant
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut panel.palette_variant,
                                String::new(),
                                "Default",
                            );
                            for name in &variants {
                                ui.selectable_value(&mut panel.palette_variant, name.clone(), name);
                            }
                        });
                    egui::ComboBox::from_id_salt("ui_palette_size")
                        .selected_text(if panel.palette_size.is_empty() {
                            "Size: default"
                        } else {
                            &panel.palette_size
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut panel.palette_size, String::new(), "Default");
                            for name in &sizes {
                                ui.selectable_value(&mut panel.palette_size, name.clone(), name);
                            }
                        });
                    ui.weak("Выберите preset, затем перетащите компонент");
                    ui.separator();
                    for category in ["Containers", "Controls", "Indicators", "Text", "Media"] {
                        egui::CollapsingHeader::new(category)
                            .id_salt(("ui_palette_group", category))
                            .default_open(true)
                            .show(ui, |ui| {
                                for tpl in KindTemplate::ALL {
                                    if tpl.category() != category
                                        || (panel.palette_favorites_only
                                            && !panel.palette_favorites.contains(&tpl))
                                        || (!panel.palette_search.is_empty()
                                            && !tpl
                                                .label()
                                                .to_lowercase()
                                                .contains(&panel.palette_search.to_lowercase())
                                            && !format!("{tpl:?}")
                                                .to_lowercase()
                                                .contains(&panel.palette_search.to_lowercase())
                                            && !tpl
                                                .category()
                                                .to_lowercase()
                                                .contains(&panel.palette_search.to_lowercase()))
                                    {
                                        continue;
                                    }
                                    let payload = palette_drag_for(panel, tpl);
                                    ui.horizontal(|ui| {
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(23.0, 23.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().rect_filled(
                                            rect.shrink(2.0),
                                            4.0,
                                            crate::theme::ACCENT.gamma_multiply(0.24),
                                        );
                                        ui.painter().text(
                                            rect.center(),
                                            egui::Align2::CENTER_CENTER,
                                            tpl.label().chars().next().unwrap_or(' ').to_string(),
                                            egui::FontId::proportional(12.0),
                                            crate::theme::ACCENT,
                                        );
                                        let resp = ui.dnd_drag_source(
                                            egui::Id::new(("ui_palette_item", tpl)),
                                            payload.clone(),
                                            |ui| ui.small_button(tpl.label()),
                                        );
                                        if resp.inner.clicked() {
                                            clicked = Some(payload);
                                        }
                                        if ui
                                            .small_button(
                                                if panel.palette_favorites.contains(&tpl) {
                                                    "★"
                                                } else {
                                                    "☆"
                                                },
                                            )
                                            .on_hover_text("Избранное")
                                            .clicked()
                                        {
                                            if !panel.palette_favorites.remove(&tpl) {
                                                panel.palette_favorites.insert(tpl);
                                            }
                                            save_palette_favorites(panel);
                                        }
                                        if ui
                                            .small_button("⋯")
                                            .on_hover_text("Настроить preset")
                                            .clicked()
                                        {
                                            panel.palette_kind = tpl;
                                            panel.palette_variant.clear();
                                            panel.palette_size.clear();
                                        }
                                    });
                                }
                            });
                    }
                    // Шаблоны пользователя: вставка из кеша (сохранение — ПКМ
                    // по элементу дерева «Сохранить как шаблон»).
                    ui.separator();
                    ui.weak("Шаблоны");
                    if !panel.templates_loaded {
                        load_templates(panel);
                    }
                    for (i, (name, _)) in panel.templates.iter().enumerate() {
                        if ui.small_button(name).clicked() {
                            insert_template = Some(i);
                        }
                    }
                    if ui
                        .small_button("⟳")
                        .on_hover_text("Обновить список шаблонов")
                        .clicked()
                    {
                        panel.templates_loaded = false;
                    }
                    // Стили проекта: редактирование assets/ui_theme.yaml — те же
                    // цвета, что сэмплами под пикерами инспектора (правая колонка
                    // не трогаем — высоту дока едим только мы).
                    ui.separator();
                    ui.weak("Стили");
                    if !panel.themes_loaded {
                        load_themes(panel);
                    }
                    let mut theme_dirty = false;
                    let mut kill_theme = None;
                    for (i, (name, col)) in panel.themes.clone().iter().enumerate() {
                        let mut n = name.clone();
                        let mut c = *col;
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::TextEdit::singleline(&mut n).desired_width(56.0))
                                .changed()
                            {
                                panel.themes[i].0 = n;
                                theme_dirty = true;
                            }
                            if crate::sg_blackboard::color_edit_linear(ui, &mut c) {
                                panel.themes[i].1 = c;
                                theme_dirty = true;
                            }
                            if ui.small_button("✕").clicked() {
                                kill_theme = Some(i);
                            }
                        });
                    }
                    if let Some(i) = kill_theme {
                        panel.themes.remove(i);
                        theme_dirty = true;
                    }
                    if ui.small_button("＋ стиль").clicked() {
                        let mut n = 1;
                        loop {
                            let name = if n == 1 {
                                "accent".into()
                            } else {
                                format!("accent_{n}")
                            };
                            if !panel.themes.iter().any(|(t, _)| t == &name) {
                                panel.themes.push((name, [0.8, 0.5, 0.1, 1.0]));
                                break;
                            }
                            n += 1;
                        }
                        theme_dirty = true;
                    }
                    if theme_dirty {
                        // Сразу на диск (файл — точка общего доступа с миром).
                        let map: std::collections::BTreeMap<String, [f32; 4]> =
                            panel.themes.iter().cloned().collect();
                        if let Ok(text) = serde_yaml_ng::to_string(&map) {
                            if let Err(e) = std::fs::write(theme_file(), text) {
                                log::warn!("ui_theme.yaml: {e}");
                            }
                        }
                    }
                });
        });
    if let Some(payload) = clicked {
        // Центр видимой области канваса в дизайн-координатах (пока
        // канвас не лейаутился — центр референс-разрешения).
        let center = panel
            .canvas_rect
            .filter(|_| panel.zoom > 0.0)
            .map(|r| {
                let c = r.center();
                egui::pos2(
                    (c.x - panel.origin.x) / panel.zoom,
                    (c.y - panel.origin.y) / panel.zoom,
                )
            })
            .unwrap_or(egui::pos2(
                panel.resolution[0] * 0.5,
                panel.resolution[1] * 0.5,
            ));
        add_palette_item(panel, None, &payload, Some([center.x, center.y]));
        return true;
    }
    if let Some(i) = insert_template {
        let parent = insert_parent(panel);
        if let Some(rt) = panel.runtime.as_mut() {
            let sub = panel
                .templates
                .get(i)
                .map(|(_, els)| els.clone())
                .unwrap_or_default();
            if let Some(new_root) = rt.doc_mut().insert_subtree(parent.as_deref(), &sub) {
                rt.invalidate();
                panel.selected = vec![new_root];
                return true;
            }
        }
    }
    false
}

/// UiValue → AnimValue: треки ключают только f32/цвет (AnimValue untagged,
/// паритет BgValue — строку/булево в ключ не записать).
fn ui_value_to_anim(v: graphon_ui::UiValue) -> Option<graphon_ui::AnimValue> {
    match v {
        graphon_ui::UiValue::F32(x) => Some(graphon_ui::AnimValue::F32(x)),
        graphon_ui::UiValue::Color(c) => Some(graphon_ui::AnimValue::Color(c)),
        _ => None,
    }
}

/// Кандидаты треков для выделенного элемента: все F32/Color-пути,
/// уже поддерживаемые runtime. Строки/bool AnimValue не поддерживает.
fn track_candidates(rt: &graphon_ui::UiRuntime, elem: &str) -> Vec<(&'static str, String)> {
    let mut out: Vec<(&'static str, String)> = Vec::new();
    for (field, label) in [
        ("offsets.0", "Лево"),
        ("offsets.1", "Верх"),
        ("offsets.2", "Право"),
        ("offsets.3", "Низ"),
        ("anchor_min.0", "Якорь min X"),
        ("anchor_min.1", "Якорь min Y"),
        ("anchor_max.0", "Якорь max X"),
        ("anchor_max.1", "Якорь max Y"),
    ] {
        out.push((label, format!("{elem}.transform.{field}")));
    }
    let Some(idx) = rt.doc().find(elem) else {
        return out;
    };
    for c in &rt.doc().elements[idx].components {
        let (comp, fields): (&str, &[(&str, &str)]) = match c {
            graphon_ui::Component::GlassPanel(_) => (
                "glass_panel",
                &[
                    ("tint", "Тонировка стекла"),
                    ("blur_radius", "Радиус размытия"),
                    ("refraction_strength", "Преломление"),
                    ("corner_radius", "Скругление стекла"),
                    ("border_width", "Ширина кромки"),
                    ("border_opacity", "Яркость кромки"),
                ],
            ),
            graphon_ui::Component::Panel(_) => (
                "panel",
                &[
                    ("color", "Цвет панели"),
                    ("corner_radius", "Скругление панели"),
                ],
            ),
            graphon_ui::Component::Text(_) => (
                "text",
                &[
                    ("size", "Кегль текста"),
                    ("color", "Цвет текста"),
                    ("letter_spacing", "Трекинг"),
                    ("glow", "Свечение"),
                ],
            ),
            graphon_ui::Component::Button(_) => (
                "button",
                &[
                    ("size", "Кегль кнопки"),
                    ("normal", "Цвет кнопки"),
                    ("hover", "Цвет наведения"),
                    ("pressed", "Цвет нажатия"),
                    ("text_color", "Цвет подписи"),
                    ("corner_radius", "Скругление кнопки"),
                ],
            ),
            graphon_ui::Component::CheckBox(_) => (
                "checkbox",
                &[
                    ("size", "Кегль флажка"),
                    ("box_size", "Размер бокса"),
                    ("normal", "Цвет флажка"),
                    ("hover", "Цвет наведения"),
                    ("check", "Цвет галки"),
                    ("text_color", "Цвет подписи"),
                ],
            ),
            graphon_ui::Component::ProgressBar(_) => (
                "progress_bar",
                &[
                    ("value", "Значение прогресса"),
                    ("fill", "Заполнение"),
                    ("back", "Фон прогресса"),
                ],
            ),
            graphon_ui::Component::Slider(_) => (
                "slider",
                &[
                    ("value", "Значение слайдера"),
                    ("min", "Минимум"),
                    ("max", "Максимум"),
                    ("step", "Шаг слайдера"),
                    ("track_height", "Высота трека"),
                    ("handle_size", "Размер ручки"),
                    ("fill", "Заполнение слайдера"),
                    ("back", "Фон слайдера"),
                    ("handle", "Цвет ручки"),
                ],
            ),
            graphon_ui::Component::ScrollView(_) => (
                "scroll_view",
                &[
                    ("scroll_x", "Скролл X"),
                    ("scroll_y", "Скролл Y"),
                    ("wheel_step", "Шаг колеса"),
                    ("bar_width", "Ширина полосы"),
                    ("bar_track", "Трек полосы"),
                    ("bar_handle", "Ручка полосы"),
                ],
            ),
            graphon_ui::Component::RadioButton(_) => (
                "radio_button",
                &[
                    ("size", "Кегль варианта"),
                    ("box_size", "Размер точки"),
                    ("normal", "Цвет варианта"),
                    ("hover", "Цвет наведения"),
                    ("check", "Цвет точки"),
                    ("text_color", "Цвет подписи"),
                ],
            ),
            graphon_ui::Component::Tabs(_) => (
                "tabs",
                &[
                    ("active", "Активная вкладка"),
                    ("header_height", "Высота полосы вкладок"),
                    ("size", "Кегль вкладок"),
                    ("normal", "Цвет вкладки"),
                    ("hover", "Цвет наведения вкладки"),
                    ("active_color", "Цвет активной вкладки"),
                    ("text_color", "Цвет текста вкладок"),
                ],
            ),
            graphon_ui::Component::TextInput(_) => (
                "text_input",
                &[
                    ("size", "Кегль ввода"),
                    ("normal", "Цвет поля"),
                    ("hover", "Цвет наведения поля"),
                    ("active", "Цвет активного поля"),
                    ("text_color", "Цвет ввода"),
                    ("placeholder_color", "Цвет плейсхолдера"),
                    ("caret_color", "Цвет каретки"),
                ],
            ),
            graphon_ui::Component::Dropdown(_) => (
                "dropdown",
                &[
                    ("selected", "Выбранный пункт"),
                    ("row_height", "Высота строки"),
                    ("size", "Кегль списка"),
                    ("normal", "Цвет списка"),
                    ("hover", "Цвет наведения списка"),
                    ("active", "Цвет выбранного"),
                    ("text_color", "Цвет текста списка"),
                ],
            ),
            graphon_ui::Component::Image(_) => ("image", &[("color", "Тинт изображения")]),
            graphon_ui::Component::NineSlice(_) => ("nine_slice", &[("color", "Тинт NineSlice")]),
            graphon_ui::Component::Tooltip(_) => (
                "tooltip",
                &[
                    ("delay_ms", "Задержка подсказки"),
                    ("size", "Кегль подсказки"),
                    ("bg", "Фон подсказки"),
                    ("text_color", "Текст подсказки"),
                    ("corner_radius", "Скругление подсказки"),
                ],
            ),
            graphon_ui::Component::ScrollBar(_) => (
                "scroll_bar",
                &[
                    ("value", "Значение полосы"),
                    ("thickness", "Толщина полосы"),
                    ("wheel_step", "Шаг колеса полосы"),
                    ("track", "Цвет трека полосы"),
                    ("handle", "Цвет ручки полосы"),
                ],
            ),
            graphon_ui::Component::RichText(_) => ("rich_text", &[("size", "Кегль RichText")]),
            graphon_ui::Component::Canvas(_)
            | graphon_ui::Component::ListView(_)
            | graphon_ui::Component::GridView(_)
            | graphon_ui::Component::LayoutBox(_)
            | graphon_ui::Component::ClipRect(_)
            | graphon_ui::Component::Fragment(_)
            | graphon_ui::Component::Style(_) => continue,
        };
        for (field, label) in fields {
            out.push((label, format!("{elem}.{comp}.{field}")));
        }
    }
    out
}

/// Таймлайн UI-анимаций (2v волна 3): bottom-панель окна дизайнера.
/// Рулер + дорожки ключей + дорожка событий; ▶/■ с курсора, ◆ запись
/// текущих значений в ключи, ＋ трек/событие/анимация. Правки структуры
/// (добавление/удаление/перемещение) — через changed → undo-снапшоты;
/// скраббинг/▶ — только transient preview_runtime; ■ удаляет его,
/// авторские ключи и структурные правки не откатываются.
fn timeline_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut changed = false;
    // Короткий заём рантайма: имена анимаций и данные выбранной.
    let (anim_names, selected, has_doc) = match panel.runtime.as_ref() {
        Some(rt) => {
            let names: Vec<String> = rt.doc().animations.iter().map(|a| a.name.clone()).collect();
            let sel = panel
                .tl_anim
                .clone()
                .filter(|n| names.contains(n))
                .or_else(|| names.first().cloned());
            (names, sel, true)
        }
        None => (Vec::new(), None, false),
    };
    if !has_doc {
        ui.weak("нет документа");
        return false;
    }
    let Some(sel) = selected else {
        ui.horizontal(|ui| {
            ui.weak("Таймлайн");
            if ui.small_button("＋ анимация").clicked() {
                add_anim(panel);
                changed = true;
            }
        });
        return changed;
    };

    // ── Тулбар ──
    let mut add_anim_clicked = false;
    let mut add_event_clicked = false;
    let mut duplicate_anim_clicked = false;
    let mut delete_anim_clicked = false;
    ui.horizontal(|ui| {
        ui.weak("Таймлайн");
        egui::ComboBox::from_id_salt("ui_tl_anim")
            .selected_text(&sel)
            .width(120.0)
            .show_ui(ui, |ui| {
                for n in &anim_names {
                    ui.selectable_value(&mut panel.tl_anim, Some(n.clone()), n);
                }
            });
        ui.menu_button("Анимация", |ui| {
            if ui.button("Переименовать").clicked() {
                panel.tl_rename = Some(sel.clone());
                ui.close();
            }
            if ui.button("Дублировать").clicked() {
                duplicate_anim_clicked = true;
                ui.close();
            }
            if ui.button("Удалить").clicked() {
                delete_anim_clicked = true;
                ui.close();
            }
        });
        // ▶/■ с курсора: снапшот ДО первой мутации, откат на ■.
        if ui
            .small_button("▶")
            .on_hover_text("Играть с курсора")
            .clicked()
        {
            let t = panel.tl_time;
            panel.anim_ensure_preview();
            if let Some(rt) = panel.view_runtime_mut() {
                if rt.seek_anim(&sel, t).is_ok() && !panel.playing_anims.contains(&sel) {
                    panel.playing_anims.push(sel.clone());
                }
            }
        }
        if ui
            .small_button("■")
            .on_hover_text("Стоп и завершение transient Preview")
            .clicked()
        {
            if let Some(rt) = panel.view_runtime_mut() {
                rt.stop_anim(&sel);
            }
            panel.playing_anims.retain(|n| n != &sel);
            panel.anim_restore();
        }
        if ui
            .small_button("◆")
            .on_hover_text("Записать ключи текущих значений треков в курсор")
            .clicked()
        {
            changed |= tl_record_keys(panel, &sel);
        }
        let mut t = panel.tl_time;
        if ui
            .add(
                egui::DragValue::new(&mut t)
                    .speed(0.01)
                    .range(0.0..=f64::MAX as f32)
                    .prefix("t "),
            )
            .changed()
        {
            panel.tl_time = t.max(0.0);
            tl_seek(panel, &sel, panel.tl_time);
        }
        // Длительность и режим — правки документа (undo).
        let mut dur = 0.0f32;
        let mut mode = graphon_ui::AnimPlayMode::Once;
        if let Some(rt) = panel.runtime.as_ref() {
            if let Some(a) = rt.doc().animations.iter().find(|a| a.name == sel) {
                dur = a.duration;
                mode = a.mode;
            }
        }
        let mut dur2 = dur;
        if ui
            .add(
                egui::DragValue::new(&mut dur2)
                    .speed(0.05)
                    .range(0.05..=60.0)
                    .prefix("длит "),
            )
            .changed()
        {
            if let Some(rt) = panel.runtime.as_mut() {
                if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == sel) {
                    a.duration = dur2;
                    changed = true;
                }
            }
        }
        let mut mode2 = mode;
        egui::ComboBox::from_id_salt("ui_tl_mode")
            .selected_text(tl_mode_label(mode))
            .show_ui(ui, |ui| {
                for m in [
                    graphon_ui::AnimPlayMode::Once,
                    graphon_ui::AnimPlayMode::Loop,
                    graphon_ui::AnimPlayMode::PingPong,
                ] {
                    ui.selectable_value(&mut mode2, m, tl_mode_label(m));
                }
            });
        if mode2 != mode {
            if let Some(rt) = panel.runtime.as_mut() {
                if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == sel) {
                    a.mode = mode2;
                    changed = true;
                }
            }
        }
        // ＋ трек: кандидаты по единичному выделению.
        let sel_elem = panel.single_sel();
        ui.menu_button("＋ трек", |ui| {
            let Some(elem) = sel_elem.clone() else {
                ui.weak("выделите элемент");
                return;
            };
            let cands = panel
                .runtime
                .as_ref()
                .map(|rt| track_candidates(rt, &elem))
                .unwrap_or_default();
            if cands.is_empty() {
                ui.weak("нет кандидатов");
            }
            for (label, path) in cands {
                let enabled = panel
                    .runtime
                    .as_ref()
                    .map_or(false, |rt| rt.get_property(&path).is_ok());
                if ui
                    .add_enabled(enabled, egui::Button::new(format!("{label} — {path}")))
                    .clicked()
                {
                    let t = panel.tl_time;
                    if let Some(rt) = panel.runtime.as_mut() {
                        let v = rt.get_property(&path);
                        if let (Some(a), Ok(v)) = (
                            rt.doc_mut().animations.iter_mut().find(|a| a.name == sel),
                            v,
                        ) {
                            if let Some(av) = ui_value_to_anim(v) {
                                a.tracks.push(graphon_ui::AnimTrack {
                                    path,
                                    keys: vec![graphon_ui::AnimKey {
                                        t,
                                        value: av,
                                        ease: Default::default(),
                                    }],
                                });
                                changed = true;
                            }
                        }
                    }
                    ui.close();
                }
            }
        });
        add_event_clicked = ui.small_button("＋ событие").clicked();
        add_anim_clicked = ui.small_button("＋ анимация").clicked();
    });
    if let Some(mut draft) = panel.tl_rename.clone() {
        ui.horizontal(|ui| {
            ui.label("Имя анимации");
            ui.add(egui::TextEdit::singleline(&mut draft).desired_width(160.0));
            if ui.button("Применить").clicked() {
                let name = draft.trim();
                let unique = panel.runtime.as_ref().is_some_and(|rt| {
                    !name.is_empty()
                        && !rt
                            .doc()
                            .animations
                            .iter()
                            .any(|a| a.name == name && a.name != sel)
                });
                if unique {
                    if let Some(a) = panel
                        .runtime
                        .as_mut()
                        .and_then(|rt| rt.doc_mut().animations.iter_mut().find(|a| a.name == sel))
                    {
                        a.name = name.to_string();
                        panel.tl_anim = Some(name.to_string());
                        panel.tl_rename = None;
                        changed = true;
                    }
                }
            }
            if ui.button("Отмена").clicked() {
                panel.tl_rename = None;
            } else if panel.tl_rename.is_some() {
                panel.tl_rename = Some(draft);
            }
        });
    }
    if duplicate_anim_clicked {
        if let Some(rt) = panel.runtime.as_mut() {
            if let Some(mut copy) = rt.doc().animations.iter().find(|a| a.name == sel).cloned() {
                copy.name = unique_anim_name(rt, &format!("{sel}_copy"));
                panel.tl_anim = Some(copy.name.clone());
                rt.doc_mut().animations.push(copy);
                changed = true;
            }
        }
    }
    if delete_anim_clicked {
        if let Some(rt) = panel.runtime.as_mut() {
            let before = rt.doc().animations.len();
            rt.doc_mut().animations.retain(|a| a.name != sel);
            if rt.doc().animations.len() != before {
                panel.playing_anims.retain(|n| n != &sel);
                panel.tl_anim = rt.doc().animations.first().map(|a| a.name.clone());
                panel.anim_restore();
                changed = true;
            }
        }
    }
    if add_anim_clicked {
        add_anim(panel);
        changed = true;
    }
    if add_event_clicked {
        let t = panel.tl_time;
        if let Some(rt) = panel.runtime.as_mut() {
            if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == sel) {
                let mut n = 1;
                loop {
                    let name = if n == 1 {
                        "event".into()
                    } else {
                        format!("event_{n}")
                    };
                    if !a.events.iter().any(|e| e.name == name) {
                        a.events.push(graphon_ui::AnimKeyEvent { t, name });
                        changed = true;
                        break;
                    }
                    n += 1;
                }
            }
        }
    }
    // Играющая анимация двигает курсор (скраббер живой).
    if panel.playing_anims.contains(&sel) {
        if let Some(t) = panel
            .preview_runtime
            .as_ref()
            .or(panel.runtime.as_ref())
            .and_then(|rt| rt.anim_time(&sel))
        {
            panel.tl_time = t;
        }
    }

    // ── Рулер + дорожки ──
    let (duration, n_tracks) = {
        let Some(rt) = panel.runtime.as_ref() else {
            return changed;
        };
        rt.doc()
            .animations
            .iter()
            .find(|a| a.name == sel)
            .map(|a| (a.duration, a.tracks.len()))
            .unwrap_or((1.0, 0))
    };
    let dur_total = (duration * 1.15).max(1.0);
    let lane_w = ((ui.available_width() - TL_LABEL_W).max(120.0) / dur_total * dur_total).max(60.0);
    let px_per_sec = lane_w / dur_total;
    egui::ScrollArea::both()
        .id_salt("ui_tl_scroll")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.set_min_width(TL_LABEL_W + lane_w);
            // Рулер.
            let (rr, ruler) = ui.allocate_exact_size(
                egui::vec2(TL_LABEL_W + lane_w, 18.0),
                egui::Sense::click_and_drag(),
            );
            let lane0 = rr.min.x + TL_LABEL_W;
            let painter = ui.painter();
            painter.line_segment(
                [rr.left_bottom(), rr.right_bottom()],
                egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
            );
            let mut tick = 0.0f32;
            while tick <= dur_total {
                let x = lane0 + tick * px_per_sec;
                let major = (tick.round() - tick).abs() < 1e-3;
                painter.line_segment(
                    [
                        egui::pos2(x, rr.bottom() - if major { 8.0 } else { 4.0 }),
                        egui::pos2(x, rr.bottom()),
                    ],
                    egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
                );
                if major && tick < dur_total {
                    painter.text(
                        egui::pos2(x + 2.0, rr.top()),
                        egui::Align2::LEFT_TOP,
                        format!("{tick:.0}s"),
                        egui::FontId::proportional(10.0),
                        ui.visuals().weak_text_color(),
                    );
                }
                tick += 0.5;
            }
            // Скраббер.
            let sx = lane0 + panel.tl_time.min(dur_total) * px_per_sec;
            painter.line_segment(
                [egui::pos2(sx, rr.top()), egui::pos2(sx, rr.bottom())],
                egui::Stroke::new(1.5, crate::theme::ACCENT),
            );
            if ruler.drag_started() || (ruler.clicked() && panel.tl_drag.is_none()) {
                panel.tl_drag = Some(TlDrag::Ruler);
            }
            if let Some(TlDrag::Ruler) = panel.tl_drag {
                if let Some(p) = ruler.interact_pointer_pos() {
                    let t = (((p.x - lane0) / px_per_sec) / TL_SNAP).round() * TL_SNAP;
                    panel.tl_time = t.clamp(0.0, duration);
                    tl_seek(panel, &sel, panel.tl_time);
                }
            }
            if ruler.drag_stopped() {
                panel.tl_drag = None;
            }

            // Дорожки ключей.
            for ti in 0..n_tracks {
                tl_track_row(
                    ui,
                    panel,
                    &sel,
                    ti,
                    lane0,
                    lane_w,
                    px_per_sec,
                    duration,
                    &mut changed,
                );
            }
            // Дорожка событий.
            tl_events_row(
                ui,
                panel,
                &sel,
                lane0,
                lane_w,
                px_per_sec,
                duration,
                &mut changed,
            );
        });

    // Редактор значения ключа (dblclick по ключу).
    if let Some([ti, ki]) = panel.tl_edit {
        let mut open = true;
        egui::Window::new("Ключ")
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                changed |= tl_key_value_editor(ui, panel, &sel, ti, ki);
            });
        if !open {
            panel.tl_edit = None;
        }
    }
    changed
}

/// Русские подписи режима проигрывания.
fn tl_mode_label(m: graphon_ui::AnimPlayMode) -> &'static str {
    match m {
        graphon_ui::AnimPlayMode::Once => "однократно",
        graphon_ui::AnimPlayMode::Loop => "по кругу",
        graphon_ui::AnimPlayMode::PingPong => "туда-обратно",
    }
}

/// Добавить анимацию с уникальным именем (anim, anim_2, …).
fn add_anim(panel: &mut PanelState) {
    let Some(rt) = panel.runtime.as_mut() else {
        return;
    };
    let mut n = 1;
    loop {
        let name = if n == 1 {
            "anim".into()
        } else {
            format!("anim_{n}")
        };
        if !rt.doc().animations.iter().any(|a| a.name == name) {
            rt.doc_mut().animations.push(graphon_ui::UiAnim {
                name: name.clone(),
                duration: 1.0,
                tracks: Vec::new(),
                events: Vec::new(),
                mode: Default::default(),
            });
            rt.invalidate();
            panel.tl_anim = Some(name);
            break;
        }
        n += 1;
    }
}

fn unique_anim_name(rt: &graphon_ui::UiRuntime, base: &str) -> String {
    let mut n = 1;
    loop {
        let name = if n == 1 {
            base.to_string()
        } else {
            format!("{base}_{n}")
        };
        if !rt.doc().animations.iter().any(|a| a.name == name) {
            return name;
        }
        n += 1;
    }
}

/// Скраббинг: transient runtime до первой мутации + seek без событий оси.
fn tl_seek(panel: &mut PanelState, anim: &str, t: f32) {
    panel.anim_ensure_preview();
    if let Some(rt) = panel.view_runtime_mut() {
        if let Err(e) = rt.seek_anim(anim, t) {
            log::warn!("таймлайн: {e}");
        }
    }
}

/// ◆: записать текущие значения свойств треков ключами в позицию курсора
/// (ключ в пределах TL_SNAP заменяется).
fn tl_record_keys(panel: &mut PanelState, anim: &str) -> bool {
    let t = panel.tl_time;
    let values: Vec<Option<graphon_ui::AnimValue>> = {
        let Some(author) = panel.runtime.as_ref() else {
            return false;
        };
        let Some(a) = author.doc().animations.iter().find(|a| a.name == anim) else {
            return false;
        };
        let visible = panel.preview_runtime.as_ref().unwrap_or(author);
        a.tracks
            .iter()
            .map(|track| {
                visible
                    .get_property(&track.path)
                    .ok()
                    .and_then(ui_value_to_anim)
            })
            .collect()
    };
    let mut changed = false;
    for (ti, value) in values.into_iter().enumerate() {
        let Some(av) = value else {
            continue;
        };
        if let Some(a) = panel
            .runtime
            .as_mut()
            .and_then(|rt| rt.doc_mut().animations.iter_mut().find(|a| a.name == anim))
        {
            let keys = &mut a.tracks[ti].keys;
            if let Some(k) = keys.iter_mut().find(|k| (k.t - t).abs() < TL_SNAP) {
                k.value = av;
            } else {
                keys.push(graphon_ui::AnimKey {
                    t,
                    value: av,
                    ease: Default::default(),
                });
                keys.sort_by(|x, y| x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal));
            }
            changed = true;
        }
    }
    changed
}

/// Одна дорожка трека: подпись + полоса с ключами-кружками.
fn tl_track_row(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    anim: &str,
    ti: usize,
    lane0: f32,
    lane_w: f32,
    px_per_sec: f32,
    duration: f32,
    changed: &mut bool,
) {
    let (path, n_keys) = {
        let Some(rt) = panel.runtime.as_ref() else {
            return;
        };
        let Some(a) = rt.doc().animations.iter().find(|a| a.name == anim) else {
            return;
        };
        let Some(tr) = a.tracks.get(ti) else {
            return;
        };
        (tr.path.clone(), tr.keys.len())
    };
    ui.horizontal(|ui| {
        let (lr, label_resp) =
            ui.allocate_exact_size(egui::vec2(TL_LABEL_W, TL_TRACK_H), egui::Sense::click());
        ui.painter().text(
            lr.min + egui::vec2(2.0, 4.0),
            egui::Align2::LEFT_TOP,
            path.clone(),
            egui::FontId::proportional(11.0),
            ui.visuals().text_color(),
        );
        label_resp.context_menu(|ui| {
            ui.label(&path);
            if ui
                .add_enabled(ti > 0, egui::Button::new("Трек выше"))
                .clicked()
            {
                if let Some(a) = panel
                    .runtime
                    .as_mut()
                    .and_then(|rt| rt.doc_mut().animations.iter_mut().find(|a| a.name == anim))
                {
                    a.tracks.swap(ti, ti - 1);
                    *changed = true;
                }
                ui.close();
            }
            let can_down = panel.runtime.as_ref().is_some_and(|rt| {
                rt.doc()
                    .animations
                    .iter()
                    .find(|a| a.name == anim)
                    .is_some_and(|a| ti + 1 < a.tracks.len())
            });
            if ui
                .add_enabled(can_down, egui::Button::new("Трек ниже"))
                .clicked()
            {
                if let Some(a) = panel
                    .runtime
                    .as_mut()
                    .and_then(|rt| rt.doc_mut().animations.iter_mut().find(|a| a.name == anim))
                {
                    a.tracks.swap(ti, ti + 1);
                    *changed = true;
                }
                ui.close();
            }
            if ui.button("Удалить трек").clicked() {
                if let Some(a) = panel
                    .runtime
                    .as_mut()
                    .and_then(|rt| rt.doc_mut().animations.iter_mut().find(|a| a.name == anim))
                {
                    if ti < a.tracks.len() {
                        a.tracks.remove(ti);
                        *changed = true;
                    }
                }
                ui.close();
            }
        });
        let (lane, lane_resp) = ui.allocate_exact_size(
            egui::vec2(lane_w, TL_TRACK_H),
            egui::Sense::click_and_drag(),
        );
        let painter = ui.painter();
        painter.line_segment(
            [
                lane.min + egui::vec2(0.0, TL_TRACK_H * 0.5),
                lane.max - egui::vec2(0.0, TL_TRACK_H * 0.5),
            ],
            egui::Stroke::new(1.0, ui.visuals().weak_text_color().gamma_multiply(0.6)),
        );
        // Dblclick по пустой полосе — ключ со значением текущего свойства.
        if lane_resp.double_clicked() {
            let t = (((lane_resp.interact_pointer_pos().unwrap_or(lane.min).x - lane0)
                / px_per_sec)
                / TL_SNAP)
                .round()
                * TL_SNAP;
            let t = t.clamp(0.0, duration);
            if let Some(rt) = panel.runtime.as_mut() {
                let v = rt.get_property(&path);
                if let (Some(a), Ok(v)) = (
                    rt.doc_mut().animations.iter_mut().find(|a| a.name == anim),
                    v,
                ) {
                    if let Some(av) = ui_value_to_anim(v) {
                        let keys = &mut a.tracks[ti].keys;
                        keys.push(graphon_ui::AnimKey {
                            t,
                            value: av,
                            ease: Default::default(),
                        });
                        keys.sort_by(|x, y| {
                            x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal)
                        });
                        *changed = true;
                    }
                }
            }
        }
        // Ключи: хит-зоны, драг, dblclick-редактор, ПКМ-easing.
        for ki in 0..n_keys {
            let key_t = {
                let Some(rt) = panel.runtime.as_ref() else {
                    continue;
                };
                rt.doc()
                    .animations
                    .iter()
                    .find(|a| a.name == anim)
                    .and_then(|a| a.tracks.get(ti))
                    .and_then(|tr| tr.keys.get(ki))
                    .map(|k| k.t)
                    .unwrap_or(0.0)
            };
            let cx = lane0 + key_t.min(dur_total_of(duration)) * px_per_sec;
            let cy = lane.center().y;
            let kr = egui::Rect::from_center_size(
                egui::pos2(cx, cy),
                egui::vec2(11.0, TL_TRACK_H - 4.0),
            );
            let resp = ui.interact(
                kr,
                ui.id().with(("tl_key", ti, ki)),
                egui::Sense::click_and_drag(),
            );
            let hot = resp.hovered() || resp.dragged();
            painter.circle_filled(
                egui::pos2(cx, cy),
                if hot { 5.5 } else { 4.5 },
                if hot {
                    egui::Color32::WHITE
                } else {
                    crate::theme::ACCENT
                },
            );
            if resp.drag_started() {
                panel.tl_drag = Some(TlDrag::Key {
                    track: ti,
                    key: ki,
                    start_t: key_t,
                });
            }
            if let Some(TlDrag::Key { track, key, .. }) = panel.tl_drag {
                if track == ti && key == ki && resp.dragged() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let t = (((p.x - lane0) / px_per_sec) / TL_SNAP).round() * TL_SNAP;
                        let t = t.clamp(0.0, duration);
                        if let Some(rt) = panel.runtime.as_mut() {
                            if let Some(a) =
                                rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                            {
                                a.tracks[ti].keys[ki].t = t;
                                *changed = true;
                            }
                        }
                    }
                }
            }
            if resp.drag_stopped() {
                panel.tl_drag = None;
                // Пересортировка после драга (ключ мог уехать мимо соседа).
                if let Some(rt) = panel.runtime.as_mut() {
                    if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == anim) {
                        a.tracks[ti].keys.sort_by(|x, y| {
                            x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal)
                        });
                    }
                }
            }
            if resp.double_clicked() {
                panel.tl_edit = Some([ti, ki]);
            }
            resp.context_menu(|ui| {
                ui.label(format!("Ключ {path} @ {key_t:.2}s"));
                let cur = panel.runtime.as_ref().and_then(|rt| {
                    rt.doc()
                        .animations
                        .iter()
                        .find(|a| a.name == anim)
                        .and_then(|a| a.tracks.get(ti))
                        .and_then(|tr| tr.keys.get(ki))
                        .map(|k| k.ease.clone())
                });
                if let Some(cur) = cur {
                    for (label, make) in [
                        ("linear", graphon_ui::AnimEase::Linear),
                        ("ease_in", graphon_ui::AnimEase::EaseIn),
                        ("ease_out", graphon_ui::AnimEase::EaseOut),
                        ("ease_in_out", graphon_ui::AnimEase::EaseInOut),
                        ("step", graphon_ui::AnimEase::Step),
                    ] {
                        if ui
                            .selectable_label(
                                std::mem::discriminant(&cur) == std::mem::discriminant(&make),
                                label,
                            )
                            .clicked()
                        {
                            if let Some(rt) = panel.runtime.as_mut() {
                                if let Some(a) =
                                    rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                                {
                                    if let Some(k) =
                                        a.tracks.get_mut(ti).and_then(|tr| tr.keys.get_mut(ki))
                                    {
                                        k.ease = make;
                                        *changed = true;
                                    }
                                }
                            }
                            ui.close();
                        }
                    }
                    // Кривая: путь .gecv (ручной ввод — пикера ассетов нет).
                    let is_curve = matches!(cur, graphon_ui::AnimEase::Curve { .. });
                    let mut asset = match &cur {
                        graphon_ui::AnimEase::Curve { asset } => asset.clone(),
                        _ => String::new(),
                    };
                    ui.separator();
                    ui.label("curve (.gecv):");
                    if assets::asset_path_edit(
                        ui,
                        ("ui_key_curve", ti, ki),
                        &[crate::content_browser::AssetKind::Curve],
                        &mut asset,
                    ) {
                        if let Some(rt) = panel.runtime.as_mut() {
                            if let Some(a) =
                                rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                            {
                                if let Some(k) =
                                    a.tracks.get_mut(ti).and_then(|tr| tr.keys.get_mut(ki))
                                {
                                    k.ease = graphon_ui::AnimEase::Curve {
                                        asset: asset.clone(),
                                    };
                                    panel.resources_dirty = true;
                                    *changed = true;
                                }
                            }
                        }
                    }
                    let _ = is_curve;
                    ui.separator();
                    if ui.small_button("Удалить ключ").clicked() {
                        if let Some(rt) = panel.runtime.as_mut() {
                            if let Some(a) =
                                rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                            {
                                if ti < a.tracks.len() && ki < a.tracks[ti].keys.len() {
                                    a.tracks[ti].keys.remove(ki);
                                    *changed = true;
                                }
                            }
                        }
                        ui.close();
                    }
                }
            });
        }
    });
}

fn dur_total_of(duration: f32) -> f32 {
    (duration * 1.15).max(1.0)
}

/// Редактор значения ключа (popup по dblclick): тип — по существующему
/// значению ключа (f32 → DragValue, цвет → color_edit_linear).
fn tl_key_value_editor(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    anim: &str,
    ti: usize,
    ki: usize,
) -> bool {
    let mut changed = false;
    if !panel.themes_loaded {
        load_themes(panel);
    }
    let themes = &panel.themes;
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == anim) else {
        return false;
    };
    let Some(k) = a.tracks.get_mut(ti).and_then(|tr| tr.keys.get_mut(ki)) else {
        return false;
    };
    match &mut k.value {
        graphon_ui::AnimValue::F32(v) => {
            changed |= ui.add(egui::DragValue::new(v).speed(0.1)).changed();
        }
        graphon_ui::AnimValue::Color(c) => {
            changed |= ui_color_edit(ui, themes, c);
        }
    }
    changed
}

/// Дорожка событий оси: маркеры-флажки с именами.
fn tl_events_row(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    anim: &str,
    lane0: f32,
    lane_w: f32,
    px_per_sec: f32,
    duration: f32,
    changed: &mut bool,
) {
    let n = {
        let Some(rt) = panel.runtime.as_ref() else {
            return;
        };
        rt.doc()
            .animations
            .iter()
            .find(|a| a.name == anim)
            .map(|a| a.events.len())
            .unwrap_or(0)
    };
    ui.horizontal(|ui| {
        let (lr, _) =
            ui.allocate_exact_size(egui::vec2(TL_LABEL_W, TL_TRACK_H), egui::Sense::hover());
        ui.painter().text(
            lr.min + egui::vec2(2.0, 4.0),
            egui::Align2::LEFT_TOP,
            "события",
            egui::FontId::proportional(11.0),
            ui.visuals().weak_text_color(),
        );
        let (lane, _) =
            ui.allocate_exact_size(egui::vec2(lane_w, TL_TRACK_H), egui::Sense::hover());
        for ei in 0..n {
            let (et, name) = {
                let Some(rt) = panel.runtime.as_ref() else {
                    continue;
                };
                rt.doc()
                    .animations
                    .iter()
                    .find(|a| a.name == anim)
                    .and_then(|a| a.events.get(ei))
                    .map(|e| (e.t, e.name.clone()))
                    .unwrap_or((0.0, String::new()))
            };
            let cx = lane0 + et.min(dur_total_of(duration)) * px_per_sec;
            let top = lane.min.y + 3.0;
            let rect = egui::Rect::from_min_size(
                egui::pos2(cx - 5.0, top),
                egui::vec2(120.0f32.min(lane.right() - cx + 5.0), TL_TRACK_H - 4.0),
            );
            let resp = ui.interact(
                rect,
                ui.id().with(("tl_ev", ei)),
                egui::Sense::click_and_drag(),
            );
            let col = egui::Color32::from_rgb(0x7c, 0x5c, 0xd8);
            let painter = ui.painter();
            // Флажок: штырь + треугольник.
            painter.line_segment(
                [egui::pos2(cx, top), egui::pos2(cx, top + 14.0)],
                egui::Stroke::new(1.5, col),
            );
            painter.text(
                egui::pos2(cx + 4.0, top),
                egui::Align2::LEFT_TOP,
                format!("⚑ {name}"),
                egui::FontId::proportional(11.0),
                col,
            );
            if resp.drag_started() {
                panel.tl_drag = Some(TlDrag::Event {
                    idx: ei,
                    start_t: et,
                });
            }
            if let Some(TlDrag::Event { idx, .. }) = panel.tl_drag {
                if idx == ei && resp.dragged() {
                    if let Some(p) = resp.interact_pointer_pos() {
                        let t = (((p.x - lane0) / px_per_sec) / TL_SNAP).round() * TL_SNAP;
                        let t = t.clamp(0.0, duration);
                        if let Some(rt) = panel.runtime.as_mut() {
                            if let Some(a) =
                                rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                            {
                                if let Some(e) = a.events.get_mut(ei) {
                                    e.t = t;
                                    *changed = true;
                                }
                            }
                        }
                    }
                }
            }
            if resp.drag_stopped() {
                panel.tl_drag = None;
                if let Some(rt) = panel.runtime.as_mut() {
                    if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == anim) {
                        a.events.sort_by(|x, y| {
                            x.t.partial_cmp(&y.t).unwrap_or(std::cmp::Ordering::Equal)
                        });
                    }
                }
            }
            resp.context_menu(|ui| {
                ui.label(format!("Событие «{name}»"));
                if let Some(event) = panel.runtime.as_mut().and_then(|rt| {
                    rt.doc_mut()
                        .animations
                        .iter_mut()
                        .find(|a| a.name == anim)
                        .and_then(|a| a.events.get_mut(ei))
                }) {
                    if ui
                        .add(egui::TextEdit::singleline(&mut event.name))
                        .changed()
                    {
                        *changed = true;
                    }
                }
                if ui.small_button("Удалить").clicked() {
                    if let Some(rt) = panel.runtime.as_mut() {
                        if let Some(a) = rt.doc_mut().animations.iter_mut().find(|a| a.name == anim)
                        {
                            if ei < a.events.len() {
                                a.events.remove(ei);
                                *changed = true;
                            }
                        }
                    }
                    ui.close();
                }
            });
        }
    });
}

/// Дерево элементов (корни → дети по parent). Выделение, контекстное меню,
/// D&D-репарент (драг строки → отпускание над целью).
fn tree_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label("Элементы");
        ui.add(
            egui::TextEdit::singleline(&mut panel.tree_filter)
                .hint_text("Поиск")
                .desired_width(150.0),
        );
    });
    let Some(doc) = panel.doc().cloned() else {
        ui.weak("нет документа");
        return false;
    };
    let filter = panel.tree_filter.trim().to_lowercase();
    let visible = tree_visible_indices(&doc, &filter);
    let roots: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(i, e)| {
            visible.contains(i)
                && match e.parent.as_deref() {
                    None => true,
                    Some(p) => doc.find(p).is_none(),
                }
        })
        .map(|(i, _)| i)
        .collect();
    let mut drop: Option<(String, String)> = None;
    for &r in &roots {
        tree_node(
            ui,
            panel,
            &doc,
            r,
            0,
            &visible,
            !filter.is_empty(),
            &mut changed,
            &mut drop,
        );
    }
    let mut drop_root = false;
    if let Some(drag_name) = panel.tree_drag.clone() {
        let (rect, _) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.0), egui::Sense::hover());
        let hot = rect.contains(ui.input(|i| i.pointer.latest_pos()).unwrap_or_default());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Отпустите — перенести в корень",
            egui::FontId::proportional(11.0),
            if hot {
                crate::theme::ACCENT
            } else {
                ui.visuals().weak_text_color()
            },
        );
        if hot && ui.input(|i| i.pointer.any_released()) {
            drop_root = true;
            drop = None;
            if let Some(rt) = panel.runtime.as_mut() {
                match rt.doc_mut().reparent(&drag_name, None) {
                    Ok(()) => {
                        rt.invalidate();
                        changed = true;
                    }
                    Err(e) => log::warn!("перенос в корень: {e}"),
                }
            }
        }
    }
    if ui.input(|i| i.pointer.any_released()) {
        panel.tree_drag = None;
    }
    if !drop_root {
        if let Some((drag_name, target)) = drop {
            if drag_name != target {
                if let Some(rt) = panel.runtime.as_mut() {
                    match rt.doc_mut().reparent(&drag_name, Some(&target)) {
                        Ok(()) => {
                            rt.invalidate();
                            changed = true;
                        }
                        Err(e) => log::warn!("репарент: {e}"),
                    }
                }
            }
        }
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if ui.small_button("＋ Панель").clicked() {
            add_element(panel, None, KindTemplate::Panel, None);
            changed = true;
        }
        if ui.small_button("＋ Текст").clicked() {
            add_element(panel, None, KindTemplate::Text, None);
            changed = true;
        }
        if ui.small_button("＋ Кнопка").clicked() {
            add_element(panel, None, KindTemplate::Button, None);
            changed = true;
        }
    });
    changed
}

/// Индексы совпадений и всех их предков; пустой фильтр показывает всё.
fn tree_visible_indices(
    doc: &graphon_ui::UiDocument,
    filter: &str,
) -> std::collections::HashSet<usize> {
    if filter.is_empty() {
        return (0..doc.elements.len()).collect();
    }
    let mut out = std::collections::HashSet::new();
    for (idx, el) in doc.elements.iter().enumerate() {
        if !el.name.to_lowercase().contains(filter) {
            continue;
        }
        out.insert(idx);
        let mut parent = el.parent.clone();
        let mut guard = 0;
        while let Some(name) = parent {
            let Some(pi) = doc.find(&name) else {
                break;
            };
            if !out.insert(pi) {
                break;
            }
            parent = doc.elements[pi].parent.clone();
            guard += 1;
            if guard > doc.elements.len() {
                break;
            }
        }
    }
    out
}

fn tree_node(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    doc: &graphon_ui::UiDocument,
    idx: usize,
    depth: usize,
    visible: &std::collections::HashSet<usize>,
    force_open: bool,
    changed: &mut bool,
    drop: &mut Option<(String, String)>,
) {
    if !visible.contains(&idx) {
        return;
    }
    let el = &doc.elements[idx];
    let name = el.name.clone();
    let children: Vec<usize> = doc
        .elements
        .iter()
        .enumerate()
        .filter(|(i, e)| visible.contains(i) && e.parent.as_deref() == Some(name.as_str()))
        .map(|(i, _)| i)
        .collect();
    let siblings: Vec<String> = doc
        .elements
        .iter()
        .filter(|e| e.parent == el.parent)
        .map(|e| e.name.clone())
        .collect();
    let sibling_index = siblings.iter().position(|n| n == &name).unwrap_or(0);
    let is_sel = panel.selected.contains(&name);
    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * 14.0);
        if children.is_empty() {
            ui.add_space(18.0);
        } else {
            let collapsed = panel.tree_collapsed.contains(&name) && !force_open;
            if ui
                .small_button(if collapsed { "▸" } else { "▾" })
                .on_hover_text(if collapsed {
                    "Развернуть"
                } else {
                    "Свернуть"
                })
                .clicked()
            {
                if collapsed {
                    panel.tree_collapsed.remove(&name);
                } else {
                    panel.tree_collapsed.insert(name.clone());
                }
            }
        }
        let label = if el.visible {
            name.clone()
        } else {
            format!("{} (скрыт)", name)
        };
        let resp = ui.selectable_label(is_sel, label);
        if resp.clicked() {
            let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
            if ctrl {
                if let Some(p) = panel.selected.iter().position(|n| n == &name) {
                    panel.selected.swap_remove(p);
                } else {
                    panel.selected.push(name.clone());
                }
            } else {
                panel.selected = vec![name.clone()];
            }
        }
        // Palette payload can be dropped on a container (as a child),
        // or on a leaf row (immediately after it as a sibling).
        if resp.dnd_hover_payload::<PaletteDrag>().is_some() {
            ui.painter().line_segment(
                [resp.rect.left_bottom(), resp.rect.right_bottom()],
                egui::Stroke::new(2.0, crate::theme::ACCENT),
            );
        }
        if let Some(payload) = resp.dnd_release_payload::<PaletteDrag>() {
            let as_child = is_ui_container(el);
            let parent = if as_child {
                Some(name.clone())
            } else {
                el.parent.clone()
            };
            add_palette_item(panel, parent.as_deref(), &payload, None);
            if let Some(new_name) = panel.selected.first().cloned() {
                if let Some(rt) = panel.runtime.as_mut() {
                    if !as_child && parent.is_none() {
                        if let Err(e) = rt.doc_mut().reparent(&new_name, None) {
                            log::warn!("palette hierarchy root insertion: {e}");
                        }
                    }
                    if !as_child {
                        if let Err(e) = rt.doc_mut().reorder_subtree(&new_name, sibling_index + 1) {
                            log::warn!("palette hierarchy sibling placement: {e}");
                        }
                    }
                    rt.invalidate();
                }
            }
            *changed = true;
        }
        if resp.drag_started() {
            panel.tree_drag = Some(name.clone());
        }
        if panel.tree_drag.is_some()
            && panel.tree_drag.as_deref() != Some(name.as_str())
            && resp.hovered()
            && ui.input(|i| i.pointer.any_released())
        {
            *drop = panel.tree_drag.clone().map(|d| (d, name.clone()));
        }
        resp.context_menu(|ui| {
            ui.label("Добавить дочерний:");
            for tpl in KindTemplate::ALL {
                if ui.button(tpl.label()).clicked() {
                    add_element(panel, Some(&name), tpl, None);
                    *changed = true;
                    ui.close();
                }
            }
            ui.separator();
            ui.label("Порядок (z и фокус):");
            for (label, target) in [
                ("Выше", sibling_index.saturating_sub(1)),
                (
                    "Ниже",
                    (sibling_index + 1).min(siblings.len().saturating_sub(1)),
                ),
                ("На задний план", 0),
                ("На передний план", siblings.len().saturating_sub(1)),
            ] {
                if ui
                    .add_enabled(target != sibling_index, egui::Button::new(label))
                    .clicked()
                {
                    if let Some(rt) = panel.runtime.as_mut() {
                        match rt.doc_mut().reorder_subtree(&name, target) {
                            Ok(()) => {
                                rt.invalidate();
                                *changed = true;
                            }
                            Err(e) => log::warn!("порядок UI: {e}"),
                        }
                    }
                    ui.close();
                }
            }
            ui.separator();
            if ui.button("Дублировать").clicked() {
                if let Some(rt) = panel.runtime.as_mut() {
                    if let Some(fresh) = rt.doc_mut().duplicate_subtree(&name) {
                        rt.invalidate();
                        panel.selected = vec![fresh];
                        *changed = true;
                    }
                }
                ui.close();
            }
            if ui.button("Сохранить как шаблон").clicked() {
                save_template(panel, &name);
                ui.close();
            }
            if ui.button("Удалить поддерево").clicked() {
                if let Some(rt) = panel.runtime.as_mut() {
                    if rt.doc_mut().remove_element(&name) {
                        panel.selected.retain(|s| rt.doc().find(s).is_some());
                        rt.invalidate();
                        *changed = true;
                    }
                }
                ui.close();
            }
        });
    });
    if panel.tree_collapsed.contains(&name) && !force_open {
        return;
    }
    for c in children {
        tree_node(
            ui,
            panel,
            doc,
            c,
            depth + 1,
            visible,
            force_open,
            changed,
            drop,
        );
    }
}

/// Шаблон виджета палитры/контекст-меню. Payload D&D палитры на канвас
/// (egui dnd требует Any + Send + Sync — enum удовлетворяет).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum KindTemplate {
    Panel,
    GlassPanel,
    Text,
    Button,
    Progress,
    Container,
    Clip,
    Scroll,
    ListView,
    GridView,
    Radio,
    Tabs,
    Input,
    List,
    CheckBox,
    Slider,
    Image,
    NineSlice,
    Tooltip,
    ScrollBar,
    RichText,
    Fragment,
}

/// Drag payload retains the selected preset at drag start (no mutable UI state
/// is consulted on drop, so changing palette selection cannot alter a drag).
#[derive(Clone, Debug)]
struct PaletteDrag {
    tpl: KindTemplate,
    variant: Option<String>,
    size: Option<String>,
    sheet: String,
}

impl KindTemplate {
    fn category(self) -> &'static str {
        match self {
            Self::Panel
            | Self::GlassPanel
            | Self::Container
            | Self::Clip
            | Self::Scroll
            | Self::ListView
            | Self::GridView
            | Self::Fragment => "Containers",
            Self::Text | Self::RichText | Self::Tooltip => "Text",
            Self::Image | Self::NineSlice => "Media",
            Self::Progress | Self::Slider | Self::ScrollBar => "Indicators",
            _ => "Controls",
        }
    }

    fn component_kind(self) -> Option<&'static str> {
        match self {
            Self::Panel => Some("panel"),
            Self::GlassPanel => Some("glass_panel"),
            Self::Text => Some("text"),
            Self::RichText => Some("rich_text"),
            Self::Button => Some("button"),
            Self::CheckBox => Some("checkbox"),
            Self::Progress => Some("progress_bar"),
            Self::Slider => Some("slider"),
            Self::Scroll => Some("scroll_view"),
            Self::ListView => Some("list_view"),
            Self::GridView => Some("grid_view"),
            Self::ScrollBar => Some("scroll_bar"),
            Self::Radio => Some("radio_button"),
            Self::Tabs => Some("tabs"),
            Self::Input => Some("text_input"),
            Self::List => Some("dropdown"),
            Self::Image => Some("image"),
            Self::NineSlice => Some("nine_slice"),
            Self::Tooltip => Some("tooltip"),
            _ => None,
        }
    }

    /// Approximate default drop ghost size in design pixels.
    fn ghost_size(self) -> [f32; 2] {
        match self {
            Self::Panel => [220.0, 120.0],
            Self::GlassPanel => [300.0, 180.0],
            Self::Container | Self::Scroll | Self::Clip | Self::ListView | Self::GridView => {
                [260.0, 180.0]
            }
            Self::Button | Self::List | Self::Input => [220.0, 52.0],
            Self::Image | Self::NineSlice => [160.0, 120.0],
            _ => [180.0, 48.0],
        }
    }

    /// Все шаблоны — порядок палитры (19 вариантов match add_element).
    const ALL: [KindTemplate; 22] = [
        KindTemplate::Panel,
        KindTemplate::GlassPanel,
        KindTemplate::Text,
        KindTemplate::Button,
        KindTemplate::CheckBox,
        KindTemplate::Progress,
        KindTemplate::Slider,
        KindTemplate::Image,
        KindTemplate::NineSlice,
        KindTemplate::Container,
        KindTemplate::Clip,
        KindTemplate::Scroll,
        KindTemplate::ListView,
        KindTemplate::GridView,
        KindTemplate::ScrollBar,
        KindTemplate::Radio,
        KindTemplate::Tabs,
        KindTemplate::Input,
        KindTemplate::List,
        KindTemplate::Tooltip,
        KindTemplate::RichText,
        KindTemplate::Fragment,
    ];

    /// Подпись в палитре.
    fn label(self) -> &'static str {
        match self {
            KindTemplate::Panel => "Панель",
            KindTemplate::GlassPanel => "Стекло",
            KindTemplate::Text => "Текст",
            KindTemplate::Button => "Кнопка",
            KindTemplate::Progress => "Прогресс",
            KindTemplate::Container => "Контейнер",
            KindTemplate::Clip => "Обрезка",
            KindTemplate::Scroll => "Скролл",
            KindTemplate::ListView => "ListView",
            KindTemplate::GridView => "GridView",
            KindTemplate::Radio => "Радио",
            KindTemplate::Tabs => "Вкладки",
            KindTemplate::Input => "Поле ввода",
            KindTemplate::List => "Список",
            KindTemplate::CheckBox => "Флажок",
            KindTemplate::Slider => "Слайдер",
            KindTemplate::Image => "Изображение",
            KindTemplate::NineSlice => "NineSlice",
            KindTemplate::Tooltip => "Подсказка",
            KindTemplate::ScrollBar => "Полоса",
            KindTemplate::RichText => "RichText",
            KindTemplate::Fragment => "Фрагмент",
        }
    }
}

/// Дублировать выделенные (Ctrl+D): топовые элементы выделения (чей
/// родитель не выделен) копируются со поддеревьями; выделение переходит
/// на копии. true — документ изменился (undo-пуш снаружи).
fn duplicate_selected(panel: &mut PanelState) -> bool {
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let sel = panel.selected.clone();
    let mut new_sel: Vec<String> = Vec::new();
    let mut changed = false;
    for name in &sel {
        // Топовый: родитель не в выделении (иначе копия едет внутрь копии).
        let parent_selected = rt
            .doc()
            .find(name)
            .and_then(|i| rt.doc().elements[i].parent.clone())
            .is_some_and(|p| sel.iter().any(|s| *s == p));
        if parent_selected {
            continue;
        }
        if let Some(fresh) = rt.doc_mut().duplicate_subtree(name) {
            new_sel.push(fresh);
            changed = true;
        }
    }
    if changed {
        rt.invalidate();
        panel.selected = new_sel;
    }
    changed
}

/// Верхние элементы выделения: потомки выделенного корня отдельно не копируются
/// и при nudge не получают двойное смещение.
fn selected_roots(panel: &PanelState) -> Vec<String> {
    let Some(rt) = panel.runtime.as_ref() else {
        return Vec::new();
    };
    panel
        .selected
        .iter()
        .filter(|name| {
            let Some(mut idx) = rt.doc().find(name) else {
                return false;
            };
            let mut guard = 0;
            while let Some(parent) = rt.doc().elements[idx].parent.as_deref() {
                // Любой выделенный предок, не только непосредственный:
                // иначе A → B → C при выделении A+C копирует C дважды.
                if panel.selected.iter().any(|selected| selected == parent) {
                    return false;
                }
                let Some(parent_idx) = rt.doc().find(parent) else {
                    break;
                };
                idx = parent_idx;
                guard += 1;
                if guard > rt.doc().elements.len() {
                    break;
                }
            }
            true
        })
        .cloned()
        .collect()
}

fn copy_selected(panel: &mut PanelState, cut: bool) -> bool {
    let roots = selected_roots(panel);
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    panel.clipboard = roots
        .iter()
        .filter_map(|name| rt.doc().extract_subtree_document(name))
        .collect();
    if !cut || panel.clipboard.is_empty() {
        return false;
    }
    for name in roots {
        rt.doc_mut().remove_element(&name);
    }
    panel.selected.clear();
    rt.invalidate();
    true
}

fn paste_selected(panel: &mut PanelState) -> bool {
    let clipboard = panel.clipboard.clone();
    if clipboard.is_empty() {
        return false;
    }
    let parent = insert_parent(panel);
    let mut fresh = Vec::new();
    if let Some(rt) = panel.runtime.as_mut() {
        for source in &clipboard {
            if let Some(name) = rt
                .doc_mut()
                .insert_subtree_document(parent.as_deref(), source)
            {
                fresh.push(name);
            }
        }
        if !fresh.is_empty() {
            rt.invalidate();
            panel.selected = fresh;
            panel.resources_dirty = true;
            return true;
        }
    }
    false
}

fn delete_selected(panel: &mut PanelState) -> bool {
    let roots = selected_roots(panel);
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let mut changed = false;
    for name in roots {
        changed |= rt.doc_mut().remove_element(&name);
    }
    if changed {
        panel.selected.clear();
        rt.invalidate();
    }
    changed
}

fn nudge_selected(panel: &mut PanelState, dx: f32, dy: f32) -> bool {
    let roots = selected_roots(panel);
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let mut changed = false;
    for name in roots {
        if let Some(idx) = rt.doc().find(&name) {
            let offsets = &mut rt.doc_mut().elements[idx].transform.offsets;
            offsets[0] += dx;
            offsets[2] += dx;
            offsets[1] += dy;
            offsets[3] += dy;
            changed = true;
        }
    }
    if changed {
        rt.invalidate();
    }
    changed
}

fn fit_selection(panel: &mut PanelState) {
    let Some(canvas) = panel.canvas_rect else {
        return;
    };
    let mut bounds: Option<graphon_ui::UiRect> = None;
    if let Some(rt) = panel.runtime.as_mut() {
        for name in &panel.selected {
            let Some(idx) = rt.doc().find(name) else {
                continue;
            };
            let Some(r) = rt.layout_rect(idx) else {
                continue;
            };
            bounds = Some(match bounds {
                None => r,
                Some(b) => graphon_ui::UiRect {
                    x: b.x.min(r.x),
                    y: b.y.min(r.y),
                    w: (b.x + b.w).max(r.x + r.w) - b.x.min(r.x),
                    h: (b.y + b.h).max(r.y + r.h) - b.y.min(r.y),
                },
            });
        }
    }
    let b = bounds.unwrap_or(graphon_ui::UiRect {
        x: 0.0,
        y: 0.0,
        w: panel.resolution[0],
        h: panel.resolution[1],
    });
    if b.w <= 0.0 || b.h <= 0.0 {
        return;
    }
    let z = ((canvas.width() - 32.0) / b.w)
        .min((canvas.height() - 32.0) / b.h)
        .clamp(0.05, 4.0);
    panel.zoom = z;
    panel.origin = egui::pos2(
        canvas.center().x - (b.x + b.w * 0.5) * z,
        canvas.center().y - (b.y + b.h * 0.5) * z,
    );
}

/// Добавить элемент шаблона; родитель — единственное выделение (иначе корень).
/// `pos` — центр в дизайн-координатах (drop палитры); None — [0,0] шаблона.
/// Restrict automatic palette parenting to genuine UI containers.
/// A selected Button/TextInput cannot silently become an invalid layout parent.
fn is_ui_container(element: &graphon_ui::UiElement) -> bool {
    element.components.iter().any(|component| {
        matches!(
            component,
            graphon_ui::Component::Canvas(_)
                | graphon_ui::Component::Panel(_)
                | graphon_ui::Component::GlassPanel(_)
                | graphon_ui::Component::LayoutBox(_)
                | graphon_ui::Component::ClipRect(_)
                | graphon_ui::Component::ScrollView(_)
                | graphon_ui::Component::ListView(_)
                | graphon_ui::Component::GridView(_)
                | graphon_ui::Component::Tabs(_)
        )
    })
}

fn preferred_ui_parent(doc: &graphon_ui::UiDocument, requested: Option<&str>) -> Option<String> {
    let mut current = requested.map(str::to_string);
    for _ in 0..=doc.elements.len() {
        let Some(name) = current else { break };
        let Some(index) = doc.find(&name) else { break };
        let element = &doc.elements[index];
        if is_ui_container(element) {
            return Some(name);
        }
        current = element.parent.clone();
    }
    doc.elements
        .iter()
        .find(|element| {
            element
                .components
                .iter()
                .any(|c| matches!(c, graphon_ui::Component::Canvas(_)))
        })
        .map(|element| element.name.clone())
}

fn palette_drop_target(panel: &mut PanelState, pos: [f32; 2]) -> Option<String> {
    let rt = panel.runtime.as_mut()?;
    for index in (0..rt.doc().elements.len()).rev() {
        let el = &rt.doc().elements[index];
        if !el.visible || !is_ui_container(el) {
            continue;
        }
        if rt.layout_rect(index).is_some_and(|rect| {
            pos[0] >= rect.x
                && pos[0] <= rect.x + rect.w
                && pos[1] >= rect.y
                && pos[1] <= rect.y + rect.h
        }) {
            return Some(rt.doc().elements[index].name.clone());
        }
    }
    None
}

fn snap_palette_pos(pos: [f32; 2], step: f32) -> [f32; 2] {
    if step <= 0.0 {
        pos
    } else {
        [
            (pos[0] / step).round() * step,
            (pos[1] / step).round() * step,
        ]
    }
}

/// LayoutBox drop ordering follows the child's screen position, not creation
/// time; the existing sibling reorder routine preserves subtrees.
fn palette_layout_insert_index(
    rt: &mut graphon_ui::UiRuntime,
    parent: &str,
    pos: [f32; 2],
) -> Option<usize> {
    let index = rt.doc().find(parent)?;
    let kind = rt.doc().elements[index]
        .components
        .iter()
        .find_map(|component| {
            if let graphon_ui::Component::LayoutBox(layout) = component {
                Some(layout.kind)
            } else {
                None
            }
        })?;
    if !matches!(
        kind,
        graphon_ui::LayoutKind::Vertical | graphon_ui::LayoutKind::Horizontal
    ) {
        return None;
    }
    let siblings: Vec<usize> = rt
        .doc()
        .elements
        .iter()
        .enumerate()
        .filter(|(_, el)| el.parent.as_deref() == Some(parent))
        .map(|(i, _)| i)
        .collect();
    let mut index = 0;
    for sibling in siblings {
        if let Some(rect) = rt.layout_rect(sibling) {
            let before = match kind {
                graphon_ui::LayoutKind::Vertical => pos[1] > rect.y + rect.h * 0.5,
                _ => pos[0] > rect.x + rect.w * 0.5,
            };
            if before {
                index += 1;
            }
        }
    }
    Some(index)
}

/// Insertion marker for Vertical/Horizontal LayoutBox children, in design px.
fn palette_layout_marker(
    rt: &mut graphon_ui::UiRuntime,
    parent: &str,
    pos: [f32; 2],
) -> Option<([f32; 2], [f32; 2])> {
    let pi = rt.doc().find(parent)?;
    let kind = rt.doc().elements[pi]
        .components
        .iter()
        .find_map(|component| {
            if let graphon_ui::Component::LayoutBox(layout) = component {
                Some(layout.kind)
            } else {
                None
            }
        })?;
    if !matches!(
        kind,
        graphon_ui::LayoutKind::Vertical | graphon_ui::LayoutKind::Horizontal
    ) {
        return None;
    }
    let parent_rect = rt.layout_rect(pi)?;
    let insert = palette_layout_insert_index(rt, parent, pos)?;
    let siblings: Vec<usize> = rt
        .doc()
        .elements
        .iter()
        .enumerate()
        .filter(|(_, el)| el.parent.as_deref() == Some(parent))
        .map(|(i, _)| i)
        .collect();
    let boundary = if let Some(&next) = siblings.get(insert) {
        let rect = rt.layout_rect(next)?;
        if kind == graphon_ui::LayoutKind::Vertical {
            rect.y
        } else {
            rect.x
        }
    } else if let Some(&last) = siblings.last() {
        let rect = rt.layout_rect(last)?;
        if kind == graphon_ui::LayoutKind::Vertical {
            rect.y + rect.h
        } else {
            rect.x + rect.w
        }
    } else if kind == graphon_ui::LayoutKind::Vertical {
        parent_rect.y
    } else {
        parent_rect.x
    };
    if kind == graphon_ui::LayoutKind::Vertical {
        Some((
            [parent_rect.x, boundary],
            [parent_rect.x + parent_rect.w, boundary],
        ))
    } else {
        Some((
            [boundary, parent_rect.y],
            [boundary, parent_rect.y + parent_rect.h],
        ))
    }
}

/// Parent-accurate palette insertion. Canvas and layout positions are in
/// design pixels, while a child's Transform2D offsets are parent-local.
fn drop_palette_item(
    panel: &mut PanelState,
    payload: &PaletteDrag,
    parent: Option<&str>,
    pos: [f32; 2],
) {
    let pos = snap_palette_pos(pos, panel.snap_step);
    let insert = parent.and_then(|name| {
        panel
            .runtime
            .as_mut()
            .and_then(|rt| palette_layout_insert_index(rt, name, pos))
    });
    add_palette_item(panel, parent, payload, Some(pos));
    if let (Some(index), Some(name)) = (insert, panel.selected.first().cloned()) {
        if let Some(rt) = panel.runtime.as_mut() {
            if let Err(e) = rt.doc_mut().reorder_subtree(&name, index) {
                log::warn!("UI palette insert order: {e}");
            }
            rt.invalidate();
        }
    }
}

fn add_element(
    panel: &mut PanelState,
    parent: Option<&str>,
    tpl: KindTemplate,
    pos: Option<[f32; 2]>,
) {
    if panel.runtime.is_none() {
        return;
    }
    // Родитель: явный → единственное выделение → первый canvas.
    let requested = parent.map(str::to_string).or_else(|| panel.single_sel());
    let parent = panel
        .runtime
        .as_ref()
        .and_then(|rt| preferred_ui_parent(rt.doc(), requested.as_deref()));
    let parent_rect = parent.as_ref().and_then(|name| {
        panel
            .runtime
            .as_mut()
            .and_then(|rt| rt.doc().find(name).and_then(|i| rt.layout_rect(i)))
    });
    let Some(rt) = panel.runtime.as_mut() else {
        return;
    };
    let (base, size, comps) = match tpl {
        KindTemplate::Panel => (
            "panel",
            [0.0, 0.0, 220.0, 120.0],
            vec![graphon_ui::Component::Panel(graphon_ui::Panel::default())],
        ),
        KindTemplate::GlassPanel => (
            "glass",
            [0.0, 0.0, 300.0, 180.0],
            vec![graphon_ui::Component::GlassPanel(
                graphon_ui::GlassPanel::default(),
            )],
        ),
        KindTemplate::Text => (
            "text",
            [0.0, 0.0, 0.0, 0.0], // авто-размер из шейпинга
            vec![graphon_ui::Component::Text(graphon_ui::Text {
                value: "Текст".into(),
                ..Default::default()
            })],
        ),
        KindTemplate::Button => (
            "button",
            [0.0, 0.0, 160.0, 40.0],
            vec![graphon_ui::Component::Button(graphon_ui::Button {
                text: "Кнопка".into(),
                ..Default::default()
            })],
        ),
        KindTemplate::Progress => (
            "progress",
            [0.0, 0.0, 220.0, 18.0],
            vec![graphon_ui::Component::ProgressBar(
                graphon_ui::ProgressBar {
                    value: 0.5,
                    ..Default::default()
                },
            )],
        ),
        KindTemplate::Container => (
            "box",
            [0.0, 0.0, 220.0, 140.0],
            vec![graphon_ui::Component::LayoutBox(graphon_ui::LayoutBox {
                kind: graphon_ui::LayoutKind::Vertical,
                spacing: 6.0,
                padding: [8.0; 4],
                ..Default::default()
            })],
        ),
        KindTemplate::Clip => (
            "clip",
            [0.0, 0.0, 220.0, 120.0],
            vec![graphon_ui::Component::ClipRect(graphon_ui::ClipRect {})],
        ),
        KindTemplate::Scroll => (
            "scroll",
            [0.0, 0.0, 240.0, 180.0],
            vec![graphon_ui::Component::ScrollView(
                graphon_ui::ScrollView::default(),
            )],
        ),
        KindTemplate::ListView => (
            "list_view",
            [0.0, 0.0, 280.0, 220.0],
            vec![graphon_ui::Component::ListView(graphon_ui::ListView {
                collection: graphon_ui::CollectionView {
                    items_source: "items".into(),
                    item_template: "ui/templates/inventory_slot.guit".into(),
                    ..Default::default()
                },
                ..Default::default()
            })],
        ),
        KindTemplate::GridView => (
            "grid_view",
            [0.0, 0.0, 320.0, 220.0],
            vec![graphon_ui::Component::GridView(graphon_ui::GridView {
                collection: graphon_ui::CollectionView {
                    items_source: "items".into(),
                    item_template: "ui/templates/inventory_grid_card.guit".into(),
                    ..Default::default()
                },
                columns: 0,
                cell_width: 100.0,
                cell_height: 96.0,
                spacing: 6.0,
            })],
        ),
        KindTemplate::Radio => (
            "radio",
            [0.0, 0.0, 180.0, 24.0],
            vec![graphon_ui::Component::RadioButton(
                graphon_ui::RadioButton {
                    text: "Вариант".into(),
                    group: "group_1".into(),
                    ..Default::default()
                },
            )],
        ),
        KindTemplate::Tabs => (
            "tabs",
            [0.0, 0.0, 320.0, 220.0],
            vec![graphon_ui::Component::Tabs(graphon_ui::Tabs::default())],
        ),
        KindTemplate::Input => (
            "input",
            [0.0, 0.0, 220.0, 32.0],
            vec![graphon_ui::Component::TextInput(graphon_ui::TextInput {
                placeholder: "Введите текст…".into(),
                ..Default::default()
            })],
        ),
        KindTemplate::List => (
            "dropdown",
            [0.0, 0.0, 220.0, 26.0],
            vec![graphon_ui::Component::Dropdown(
                graphon_ui::Dropdown::default(),
            )],
        ),
        KindTemplate::CheckBox => (
            "checkbox",
            [0.0, 0.0, 180.0, 24.0],
            vec![graphon_ui::Component::CheckBox(graphon_ui::CheckBox {
                text: "Флажок".into(),
                ..Default::default()
            })],
        ),
        KindTemplate::Slider => (
            "slider",
            [0.0, 0.0, 220.0, 24.0],
            vec![graphon_ui::Component::Slider(graphon_ui::Slider::default())],
        ),
        KindTemplate::Image => (
            "image",
            [0.0, 0.0, 160.0, 160.0],
            vec![graphon_ui::Component::Image(graphon_ui::Image::default())],
        ),
        KindTemplate::NineSlice => (
            "nine_slice",
            [0.0, 0.0, 220.0, 120.0],
            vec![graphon_ui::Component::NineSlice(
                graphon_ui::NineSlice::default(),
            )],
        ),
        KindTemplate::Tooltip => (
            "tooltip",
            [0.0, 0.0, 180.0, 40.0],
            vec![
                graphon_ui::Component::Button(graphon_ui::Button::default()),
                graphon_ui::Component::Tooltip(graphon_ui::Tooltip {
                    text: "Подсказка".into(),
                    ..Default::default()
                }),
            ],
        ),
        KindTemplate::ScrollBar => (
            "scroll_bar",
            [0.0, 0.0, 16.0, 180.0],
            vec![graphon_ui::Component::ScrollBar(
                graphon_ui::ScrollBar::default(),
            )],
        ),
        KindTemplate::RichText => (
            "rich_text",
            [0.0, 0.0, 260.0, 48.0],
            vec![graphon_ui::Component::RichText(graphon_ui::RichText {
                segments: vec![graphon_ui::RichSegment {
                    text: "Форматированный текст".into(),
                    ..Default::default()
                }],
                ..Default::default()
            })],
        ),
        KindTemplate::Fragment => (
            "fragment",
            [0.0, 0.0, 220.0, 120.0],
            vec![graphon_ui::Component::Fragment(
                graphon_ui::Fragment::default(),
            )],
        ),
    };
    let name = rt.doc_mut().add_element(parent.as_deref(), base);
    let idx = rt.doc().find(&name).expect("только добавлен");
    let mut tr = graphon_ui::Transform2D {
        offsets: size,
        ..Default::default()
    };
    if let Some([cx, cy]) = pos {
        let w = size[2] - size[0];
        let h = size[3] - size[1];
        let local_x = cx - parent_rect.map_or(0.0, |rect| rect.x);
        let local_y = cy - parent_rect.map_or(0.0, |rect| rect.y);
        tr.offsets = [
            local_x - w * 0.5,
            local_y - h * 0.5,
            local_x + w * 0.5,
            local_y + h * 0.5,
        ];
    }
    rt.doc_mut().elements[idx].transform = tr;
    rt.doc_mut().elements[idx].components = comps;
    rt.invalidate();
    panel.selected = vec![name];
}

// ─── Проверка документа ───────────────────────────────────────────────────────

fn issues_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    let errors = panel
        .issues
        .iter()
        .filter(|issue| issue.severity == graphon_ui::UiIssueSeverity::Error)
        .count();
    let title = if panel.issues.is_empty() {
        "Проблемы".to_string()
    } else {
        format!("Проблемы: {errors} ошибок, {} всего", panel.issues.len())
    };
    egui::CollapsingHeader::new(title)
        .id_salt("ui_document_issues")
        .default_open(true)
        .show(ui, |ui| {
            if ui.small_button("Проверить сейчас").clicked() {
                panel.issues_dirty = true;
                panel.refresh_issues();
            }
            if panel.issues.is_empty() {
                ui.weak("Замечаний нет");
                return;
            }
            for issue in panel.issues.clone() {
                let (icon, color) = match issue.severity {
                    graphon_ui::UiIssueSeverity::Error => ("Ошибка", ui.visuals().error_fg_color),
                    graphon_ui::UiIssueSeverity::Warning => {
                        ("Предупреждение", ui.visuals().warn_fg_color)
                    }
                };
                let short: String = issue.message.chars().take(96).collect();
                let resp = ui
                    .selectable_label(false, format!("{icon}: {short}"))
                    .on_hover_text(&issue.message);
                ui.painter().rect_stroke(
                    resp.rect,
                    0.0,
                    egui::Stroke::new(0.5, color),
                    egui::StrokeKind::Inside,
                );
                if resp.clicked() {
                    if let Some(element) = issue.element {
                        panel.selected = vec![element];
                    }
                    if let Some(animation) = issue.animation {
                        panel.tl_anim = Some(animation);
                        panel.timeline = true;
                        panel.tl_edit = issue.track.map(|track| [track, 0]);
                    }
                }
            }
        });
}

// ─── Превью анимаций ─────────────────────────────────────────────────────────

/// Секция «Анимации» боковой колонки: список doc.animations с ▶/■.
/// Превью — рантайм-мутация (как hover/press на канвасе): в undo не идёт,
/// undo/redo просто пересоберёт рантайм из документа (анимации сдут).
fn anims_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    if panel
        .runtime
        .as_ref()
        .map_or(true, |rt| rt.doc().animations.is_empty())
    {
        return;
    }
    ui.label("Анимации");
    // Убрали анимацию из документа — выкинуть из превью.
    let valid: Vec<String> = panel
        .runtime
        .as_ref()
        .map(|rt| rt.doc().animations.iter().map(|a| a.name.clone()).collect())
        .unwrap_or_default();
    panel.playing_anims.retain(|n| valid.contains(n));
    for name in valid {
        let playing = panel.playing_anims.iter().any(|n| *n == name);
        let btn = if playing { "■" } else { "▶" };
        ui.horizontal(|ui| {
            if ui.small_button(btn).clicked() {
                if playing {
                    if let Some(rt) = panel.view_runtime_mut() {
                        rt.stop_anim(&name);
                    }
                    panel.playing_anims.retain(|n| n != &name);
                    panel.anim_restore();
                } else {
                    panel.anim_ensure_preview();
                    match panel.view_runtime_mut().map(|rt| rt.play_anim(&name)) {
                        Some(Ok(())) => panel.playing_anims.push(name.clone()),
                        Some(Err(e)) => log::warn!("превью анимации: {e}"),
                        None => {}
                    }
                }
            }
            ui.label(&name);
        });
    }
    ui.weak("превью не пишется в undo; ■ откатывает сэмплы");
}

/// Панель «События» интерактивного превью (2v волна 2): последние события
/// рантайма (клики/change/hover/события оси анимаций) — видимость EV_UI_*
/// без запуска игры. Новые — ниже; за пределами PREVIEW_EVENTS_MAX отрезаются.
fn preview_events_ui(ui: &mut egui::Ui, panel: &mut PanelState) {
    if !panel.preview || panel.preview_events.is_empty() {
        return;
    }
    ui.separator();
    ui.label("События");
    for e in panel.preview_events.iter().rev() {
        ui.weak(e);
    }
}

// ─── Выравнивание выделенных ─────────────────────────────────────────────────

/// Панель выравнивания: видна при мульти-выделении. Края/центры — сдвиг
/// offsets каждого выделенного (размер не меняется); распределение —
/// равные промежутки по bounds выделения. Пишет через undo (changed).
fn align_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    if panel.selected.len() < 2 {
        return false;
    }
    ui.label("Выровнять");
    let mut done = false;
    ui.horizontal_wrapped(|ui| {
        for (label, mode) in [
            ("◀ Лево", AlignMode::Left),
            ("▲ Верх", AlignMode::Top),
            ("▶ Право", AlignMode::Right),
            ("▼ Низ", AlignMode::Bottom),
            ("Центр ⇋", AlignMode::CenterH),
            ("Центр ⇅", AlignMode::CenterV),
            ("Расст. ⇋", AlignMode::DistributeH),
            ("Расст. ⇅", AlignMode::DistributeV),
        ] {
            if ui.small_button(label).clicked() {
                done |= apply_align(panel, mode);
            }
        }
    });
    done
}

#[derive(Clone, Copy)]
enum AlignMode {
    Left,
    Top,
    Right,
    Bottom,
    CenterH,
    CenterV,
    DistributeH,
    DistributeV,
}

/// Рассчитать дельты сдвига offsets выделенных для режима. None — нет
/// рантайма/выделения. Работает по layout-rect'ам (anchors не трогаем:
/// сдвиг обеих пары offsets на одну дельту сохраняет размер и anchor).
fn apply_align(panel: &mut PanelState, mode: AlignMode) -> bool {
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    // Rect'ы выделенных (имена, отфильтрованные выжившие в документе).
    let mut items: Vec<(String, graphon_ui::UiRect)> = Vec::new();
    for name in &panel.selected {
        let Some(idx) = rt.doc().find(name) else {
            continue;
        };
        let Some(rect) = rt.layout_rect(idx) else {
            continue;
        };
        items.push((name.clone(), rect));
    }
    if items.len() < 2 {
        return false;
    }
    let min_x = items.iter().map(|(_, r)| r.x).fold(f32::MAX, f32::min);
    let max_x = items
        .iter()
        .map(|(_, r)| r.x + r.w)
        .fold(f32::MIN, f32::max);
    let min_y = items.iter().map(|(_, r)| r.y).fold(f32::MAX, f32::min);
    let max_y = items
        .iter()
        .map(|(_, r)| r.y + r.h)
        .fold(f32::MIN, f32::max);
    // Целевые левые края для распределения (равные промежутки).
    let dist_dx: Option<Vec<f32>> = match mode {
        AlignMode::DistributeH => {
            let n = items.len();
            let total_w: f32 = items.iter().map(|(_, r)| r.w).sum();
            let gap = if n > 1 {
                ((max_x - min_x) - total_w) / (n - 1) as f32
            } else {
                0.0
            };
            let mut xs = Vec::with_capacity(n);
            let mut cursor = min_x;
            for (_, r) in &items {
                xs.push(cursor);
                cursor += r.w + gap;
            }
            Some(xs)
        }
        _ => None,
    };
    let dist_dy: Option<Vec<f32>> = match mode {
        AlignMode::DistributeV => {
            let n = items.len();
            let total_h: f32 = items.iter().map(|(_, r)| r.h).sum();
            let gap = if n > 1 {
                ((max_y - min_y) - total_h) / (n - 1) as f32
            } else {
                0.0
            };
            let mut ys = Vec::with_capacity(n);
            let mut cursor = min_y;
            for (_, r) in &items {
                ys.push(cursor);
                cursor += r.h + gap;
            }
            Some(ys)
        }
        _ => None,
    };
    let mut changed_any = false;
    for (k, (name, rect)) in items.iter().enumerate() {
        let (dx, dy) = match mode {
            AlignMode::Left => (min_x - rect.x, 0.0),
            AlignMode::Right => (max_x - (rect.x + rect.w), 0.0),
            AlignMode::Top => (0.0, min_y - rect.y),
            AlignMode::Bottom => (0.0, max_y - (rect.y + rect.h)),
            AlignMode::CenterH => ((min_x + max_x) * 0.5 - (rect.x + rect.w * 0.5), 0.0),
            AlignMode::CenterV => (0.0, (min_y + max_y) * 0.5 - (rect.y + rect.h * 0.5)),
            AlignMode::DistributeH => (dist_dx.as_ref().expect("dist_dx")[k] - rect.x, 0.0),
            AlignMode::DistributeV => (0.0, dist_dy.as_ref().expect("dist_dy")[k] - rect.y),
        };
        if dx == 0.0 && dy == 0.0 {
            continue;
        }
        if let Some(idx) = rt.doc().find(name) {
            let off = &mut rt.doc_mut().elements[idx].transform.offsets;
            off[0] += dx;
            off[2] += dx;
            off[1] += dy;
            off[3] += dy;
            changed_any = true;
        }
    }
    if changed_any {
        rt.invalidate();
    }
    changed_any
}

// ─── Канвас ─────────────────────────────────────────────────────────────────

fn canvas_ui(ui: &mut egui::Ui, panel: &mut PanelState, changed: &mut bool) {
    let canvas_rect = ui.available_rect_before_wrap();
    panel.canvas_rect = Some(canvas_rect);
    // Канвас «приклеен» к своей области: перенос окна/дока сдвигает origin
    // на ту же дельту (приём snarl_viewport_shift шейдер-графа — трансформ
    // якорится к clip-rect, а не к абсолютным координатам экрана). Без
    // этого рамка и растр оставались на старых экранных координатах при
    // переносе плавающего окна.
    if let Some(prev) = panel.last_canvas_rect {
        let d = canvas_rect.min - prev.min;
        if d != egui::Vec2::ZERO && panel.zoom > 0.0 {
            panel.origin += d;
        }
    }
    panel.last_canvas_rect = Some(canvas_rect);
    let Some(rt) = (if panel.preview_runtime.is_some() {
        panel.preview_runtime.as_mut()
    } else {
        panel.runtime.as_mut()
    }) else {
        ui.painter().text(
            canvas_rect.center(),
            egui::Align2::CENTER_CENTER,
            "нет документа",
            egui::FontId::proportional(16.0),
            ui.visuals().weak_text_color(),
        );
        return;
    };

    // Инициализация вписывания (под превью-разрешение).
    if panel.zoom <= 0.0 {
        let z = (canvas_rect.width() / panel.resolution[0])
            .min(canvas_rect.height() / panel.resolution[1])
            .min(1.0);
        panel.zoom = z;
        panel.origin = egui::pos2(
            canvas_rect.center().x - panel.resolution[0] * z * 0.5,
            canvas_rect.center().y - panel.resolution[1] * z * 0.5,
        );
    }
    // Панорама СКМ (кнопку глотает frame.rs).
    if panel.mmb_down {
        let p = ui.input(|i| i.pointer.latest_pos());
        if let (Some(l), Some(p)) = (panel.mmb_last, p) {
            panel.origin += p - l;
        }
        panel.mmb_last = p;
    }
    // Зум колесом под указателем (как холст шейдер-графа). В превью
    // колесо без Ctrl — скролл ближайшего ScrollView (как в игре), зум
    // остаётся только на Ctrl+колесо.
    if canvas_rect.contains(ui.input(|i| i.pointer.latest_pos()).unwrap_or_default()) {
        ui.input_mut(|i| {
            let scroll = i.smooth_scroll_delta;
            if scroll.y != 0.0 && !i.modifiers.ctrl {
                if panel.preview {
                    // Дизайн-координаты под курсором (как pointer_design
                    // ниже; здесь раньше, чтобы не глотать чужой скролл).
                    if let Some(p) = i.pointer.latest_pos() {
                        let d = egui::pos2(
                            (p.x - panel.origin.x) / panel.zoom,
                            (p.y - panel.origin.y) / panel.zoom,
                        );
                        rt.on_mouse_wheel(scroll.x, scroll.y, d.x, d.y);
                    }
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                } else {
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                    let pointer = i.pointer.latest_pos().unwrap_or(egui::Pos2::ZERO);
                    let factor = (scroll.y / 200.0).exp();
                    let z0 = panel.zoom;
                    let z1 = (z0 * factor).clamp(0.05, 4.0);
                    // Зум к указателю: design-точка под курсором не движется.
                    let d = (pointer - panel.origin) / z0;
                    panel.zoom = z1;
                    panel.origin = pointer - d * z1;
                }
            }
        });
    }

    // Мутирующий ввод идёт только в transient Preview. В режиме правки
    // клик по CheckBox/Slider/Tabs/TextInput является выделением, а не правкой YAML.
    let pointer_design = ui
        .input(|i| i.pointer.latest_pos())
        .filter(|p| canvas_rect.contains(*p))
        .map(|p| {
            egui::pos2(
                (p.x - panel.origin.x) / panel.zoom,
                (p.y - panel.origin.y) / panel.zoom,
            )
        });
    if panel.preview {
        if let Some(d) = pointer_design {
            rt.on_mouse_move(d.x, d.y);
            let down = ui.input(|i| i.pointer.primary_down());
            if down != panel.last_primary_down {
                rt.on_mouse_button(0, down, d.x, d.y);
                panel.last_primary_down = down;
            }
        } else {
            rt.on_mouse_move(-1.0, -1.0);
            if panel.last_primary_down {
                rt.on_mouse_button(0, false, -1.0, -1.0);
                panel.last_primary_down = false;
            }
        }
    } else {
        panel.last_primary_down = false;
    }
    // Превью: клавиатурная навигация и текстовый ввод живут в рантайме
    // (паритет ui_nav_dispatch в app.rs: edit-клавиши — только при текстовом
    // фокусе, Enter/Space — только при фокусе; Escape хост себе не оставляет
    // — не заведён, как в игровом пути).
    if panel.preview && !ui.ctx().egui_wants_keyboard_input() {
        let editing = rt.has_text_edit();
        let has_focus = rt.has_focus();
        for ev in ui.input(|i| i.events.clone()) {
            match ev {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } => {
                    let nav = match key {
                        egui::Key::Tab => Some(if modifiers.shift {
                            graphon_ui::UiNavKey::BackTab
                        } else {
                            graphon_ui::UiNavKey::Tab
                        }),
                        egui::Key::Enter => Some(graphon_ui::UiNavKey::Enter),
                        egui::Key::Space => Some(graphon_ui::UiNavKey::Space),
                        egui::Key::ArrowUp => Some(graphon_ui::UiNavKey::ArrowUp),
                        egui::Key::ArrowDown => Some(graphon_ui::UiNavKey::ArrowDown),
                        egui::Key::ArrowLeft => Some(graphon_ui::UiNavKey::ArrowLeft),
                        egui::Key::ArrowRight => Some(graphon_ui::UiNavKey::ArrowRight),
                        egui::Key::Backspace => Some(graphon_ui::UiNavKey::Backspace),
                        egui::Key::Delete => Some(graphon_ui::UiNavKey::Delete),
                        egui::Key::Home => Some(graphon_ui::UiNavKey::Home),
                        egui::Key::End => Some(graphon_ui::UiNavKey::End),
                        _ => None,
                    };
                    if let Some(nav) = nav {
                        let edit_key = matches!(
                            nav,
                            graphon_ui::UiNavKey::Backspace
                                | graphon_ui::UiNavKey::Delete
                                | graphon_ui::UiNavKey::Home
                                | graphon_ui::UiNavKey::End
                        );
                        let activate = matches!(
                            nav,
                            graphon_ui::UiNavKey::Enter | graphon_ui::UiNavKey::Space
                        );
                        if editing || (!edit_key && !(activate && !has_focus)) {
                            rt.on_key(nav);
                        }
                    }
                }
                // Текст: обычный (Event::Text) и IME-композиция (Commit).
                egui::Event::Text(t) => {
                    rt.on_text_input(&t);
                }
                egui::Event::Ime(egui::ImeEvent::Commit(t)) => {
                    rt.on_text_input(&t);
                }
                _ => {}
            }
        }
    }
    if panel.preview {
        // События превью — в панель «События» (новые в конец, хвост отрезаем).
        for ev in rt.take_events() {
            let mut s = format!("{:?} {}", ev.kind, ev.path);
            if let Some(index) = ev.index {
                s.push_str(&format!(" [{index}]"));
            }
            if let Some(v) = ev.value {
                s.push_str(&format!(" = {v}"));
            }
            panel.preview_events.push(s);
        }
        if panel.preview_events.len() > PREVIEW_EVENTS_MAX {
            let cut = panel.preview_events.len() - PREVIEW_EVENTS_MAX;
            panel.preview_events.drain(..cut);
        }
    } else {
        let _ = rt.take_events(); // события редактора — не для шины
    }

    // Превью анимаций: тикаем играющие (часы — кадр egui; события оси
    // уходят в тот же дрен выше на следующем кадре).
    if !panel.playing_anims.is_empty() {
        let dt = ui.ctx().input(|i| i.stable_dt);
        rt.tick_anims(dt);
    }
    // Часы рантайма: блинк каретки TextInput в превью дизайнера.
    {
        let dt = ui.ctx().input(|i| i.stable_dt);
        rt.advance_time(dt);
    }

    // GPU-бейк — только ВИДИМОЙ области канваса в полном зуме: размер
    // вывода ограничен rect'ом канваса (~экран), зум хоть ×32 — чёткость
    // не падает и лимит текстуры адаптера недостижим (паритет бывшего
    // CPU-растра; кадр печатает рендер-поток — 1 кадр латентности,
    // пока ответ в пути, рисуем прошлую текстуру).
    rt.set_viewport(panel.resolution);
    let frame = rt.bake();
    let design_rect = egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(panel.resolution[0], panel.resolution[1]),
    );
    // Видимый кусок дизайна (дизайн-координаты).
    let vis_min = egui::Pos2::new(
        (canvas_rect.min.x - panel.origin.x) / panel.zoom,
        (canvas_rect.min.y - panel.origin.y) / panel.zoom,
    );
    let vis_max = egui::Pos2::new(
        (canvas_rect.max.x - panel.origin.x) / panel.zoom,
        (canvas_rect.max.y - panel.origin.y) / panel.zoom,
    );
    let visible = design_rect.intersect(egui::Rect::from_min_max(vis_min, vis_max));
    let size = [
        ((visible.width() * panel.zoom).ceil() as u32).max(1),
        ((visible.height() * panel.zoom).ceil() as u32).max(1),
    ];
    // Ответ рендер-потока (если пришёл — обновляем готовую текстуру).
    if let Some(rx) = &panel.gpu_rx {
        match rx.try_recv() {
            Ok((id, cap)) => panel.gpu_tex = Some((id, cap)),
            Err(std::sync::mpsc::TryRecvError::Disconnected) => panel.gpu_rx = None,
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
        }
    }
    if panel.gpu_req.is_none() {
        let (tx, rx) = std::sync::mpsc::channel();
        panel.gpu_req = Some(crate::render_thread::UiDesignerBakeRequest {
            frame: Box::new(frame),
            size,
            view: [
                panel.zoom,
                -visible.min.x * panel.zoom,
                -visible.min.y * panel.zoom,
                0.0,
            ],
            respond: tx,
        });
        panel.gpu_rx = Some(rx);
    }
    if let Some((id, cap)) = &panel.gpu_tex {
        // Виджет — ровно видимый кусок дизайна; UV — занятый кусок
        // ёмкости (текстура растёт амортизированно, паритет baker).
        let uv = egui::Rect::from_min_max(
            egui::Pos2::ZERO,
            egui::pos2(
                size[0] as f32 / cap[0] as f32,
                size[1] as f32 / cap[1] as f32,
            ),
        );
        let img_rect = egui::Rect::from_min_size(
            panel.origin + visible.min.to_vec2() * panel.zoom,
            egui::vec2(size[0] as f32, size[1] as f32),
        );
        ui.painter()
            .with_clip_rect(canvas_rect)
            .image(*id, img_rect, uv, egui::Color32::WHITE);
    }

    // Рамка канваса.
    let canvas_frame = egui::Rect::from_min_size(
        panel.origin,
        egui::vec2(
            panel.resolution[0] * panel.zoom,
            panel.resolution[1] * panel.zoom,
        ),
    );
    ui.painter().with_clip_rect(canvas_rect).rect_stroke(
        canvas_frame,
        0.0,
        egui::Stroke::new(1.0, ui.visuals().weak_text_color()),
        egui::StrokeKind::Inside,
    );

    // Оверлей safe-area (волна 2): внутренняя «безопасная» зона — рамка
    // с отступами по долям от превью-разрешения (ориентир под мелкие
    // экраны/чёлки; абсолют в px зависел бы от устройства).
    if panel.safe_area {
        let safe = egui::Rect::from_min_max(
            panel.origin + egui::vec2(canvas_frame.width() * 0.04, canvas_frame.height() * 0.06),
            canvas_frame.right_bottom()
                - egui::vec2(canvas_frame.width() * 0.04, canvas_frame.height() * 0.06),
        );
        let painter = ui.painter().with_clip_rect(canvas_rect);
        painter.rect_stroke(
            safe,
            0.0,
            egui::Stroke::new(1.0, crate::theme::ACCENT.gamma_multiply(0.8)),
            egui::StrokeKind::Inside,
        );
        painter.text(
            safe.left_top() + egui::vec2(4.0, 2.0),
            egui::Align2::LEFT_TOP,
            "safe area",
            egui::FontId::proportional(10.0),
            crate::theme::ACCENT.gamma_multiply(0.8),
        );
    }

    // Сетка snap'а: линии через шаг по видимой области дизайна.
    if panel.snap_step > 0.0 {
        let painter = ui.painter().with_clip_rect(canvas_rect);
        let step = panel.snap_step;
        let col = ui.visuals().weak_text_color().gamma_multiply(0.35);
        let screen_x = |x: f32| panel.origin.x + x * panel.zoom;
        let screen_y = |y: f32| panel.origin.y + y * panel.zoom;
        let mut x = (vis_min.x / step).ceil() * step;
        while x < vis_max.x {
            painter.line_segment(
                [
                    egui::pos2(screen_x(x), canvas_rect.top()),
                    egui::pos2(screen_x(x), canvas_rect.bottom()),
                ],
                egui::Stroke::new(0.5, col),
            );
            x += step;
        }
        let mut y = (vis_min.y / step).ceil() * step;
        while y < vis_max.y {
            painter.line_segment(
                [
                    egui::pos2(canvas_rect.left(), screen_y(y)),
                    egui::pos2(canvas_rect.right(), screen_y(y)),
                ],
                egui::Stroke::new(0.5, col),
            );
            y += step;
        }
    }

    // Ghost preview and drop-target outline. Payload is immutable from the
    // moment dragging begins. Escape is handled by egui's DnD plugin.
    if !panel.preview {
        if let Some(payload) = egui::DragAndDrop::payload::<PaletteDrag>(ui.ctx()) {
            if let Some(pointer) = ui.input(|i| i.pointer.latest_pos()) {
                if canvas_frame.contains(pointer) && !ui.input(|i| i.key_pressed(egui::Key::Escape))
                {
                    let design = snap_palette_pos(
                        [
                            (pointer.x - panel.origin.x) / panel.zoom,
                            (pointer.y - panel.origin.y) / panel.zoom,
                        ],
                        panel.snap_step,
                    );
                    let parent = palette_drop_target(panel, design);
                    let ghost_size = payload.tpl.ghost_size();
                    let rect = egui::Rect::from_center_size(
                        panel.origin + egui::vec2(design[0], design[1]) * panel.zoom,
                        egui::vec2(ghost_size[0] * panel.zoom, ghost_size[1] * panel.zoom),
                    );
                    let painter = ui.painter().with_clip_rect(canvas_rect);
                    painter.rect_filled(rect, 5.0, crate::theme::ACCENT.gamma_multiply(0.20));
                    painter.rect_stroke(
                        rect,
                        5.0,
                        egui::Stroke::new(1.6, crate::theme::ACCENT),
                        egui::StrokeKind::Inside,
                    );
                    painter.text(
                        rect.center(),
                        egui::Align2::CENTER_CENTER,
                        payload.tpl.label(),
                        egui::FontId::proportional(12.0),
                        crate::theme::ACCENT,
                    );
                    if let Some(name) = parent {
                        if let Some(rt) = panel.runtime.as_mut() {
                            if let Some(bounds) =
                                rt.doc().find(&name).and_then(|i| rt.layout_rect(i))
                            {
                                let area = egui::Rect::from_min_size(
                                    panel.origin + egui::vec2(bounds.x, bounds.y) * panel.zoom,
                                    egui::vec2(bounds.w, bounds.h) * panel.zoom,
                                );
                                painter.rect_stroke(
                                    area,
                                    1.0,
                                    egui::Stroke::new(2.0, crate::theme::ACCENT),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if let Some((start, end)) = palette_layout_marker(rt, &name, design) {
                                let screen = |p: [f32; 2]| {
                                    panel.origin + egui::vec2(p[0], p[1]) * panel.zoom
                                };
                                painter.line_segment(
                                    [screen(start), screen(end)],
                                    egui::Stroke::new(3.0, crate::theme::ACCENT),
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // В превью канвас — «игровой»: без гизмо/rubber-band и без правок
    // (выделение/драг/marquee/D&D-палитры/Ctrl+D — всё только в правке).
    if !panel.preview {
        draw_gizmos(ui, panel, canvas_rect);
        // Rubber-band рамка (поверх гизмо).
        if let Some(m) = panel.marquee {
            let rect = egui::Rect::from_two_pos(
                panel.origin + m[0].to_vec2() * panel.zoom,
                panel.origin + m[1].to_vec2() * panel.zoom,
            );
            let painter = ui.painter().with_clip_rect(canvas_rect);
            painter.rect_filled(rect, 0.0, crate::theme::ACCENT.gamma_multiply(0.12));
            painter.rect_stroke(
                rect,
                0.0,
                egui::Stroke::new(1.0, crate::theme::ACCENT),
                egui::StrokeKind::Inside,
            );
        }
    }

    // Клик-выделение и драг перемещения.
    let resp = ui.interact(
        canvas_rect,
        ui.make_persistent_id("ui_canvas"),
        egui::Sense::click_and_drag(),
    );
    if panel.preview {
        // Канвас в превью интерактивен через рантайм (ввод выше) — правок
        // и выделения здесь нет. interact оставлен (гейтит скролл родителя).
        return;
    }
    // Горячие клавиши правки активны только над канвасом и не перехватывают
    // текстовые поля/Preview. Nudge работает с повтором key_pressed ОС.
    if resp.hovered() && !ui.ctx().egui_wants_keyboard_input() {
        let (ctrl, shift) = ui.input(|i| (i.modifiers.ctrl, i.modifiers.shift));
        if ctrl && ui.input(|i| i.key_pressed(egui::Key::D)) {
            *changed |= duplicate_selected(panel);
        } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::C)) {
            *changed |= copy_selected(panel, false);
        } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::X)) {
            *changed |= copy_selected(panel, true);
        } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::V)) {
            *changed |= paste_selected(panel);
        } else if ctrl && ui.input(|i| i.key_pressed(egui::Key::A)) {
            panel.selected = panel
                .runtime
                .as_ref()
                .map(|rt| rt.doc().elements.iter().map(|e| e.name.clone()).collect())
                .unwrap_or_default();
        } else if ui.input(|i| i.key_pressed(egui::Key::Delete)) {
            *changed |= delete_selected(panel);
        } else if ui.input(|i| i.key_pressed(egui::Key::F)) {
            fit_selection(panel);
        } else if !ctrl {
            let step = if shift { 10.0 } else { 1.0 };
            let mut delta = egui::Vec2::ZERO;
            ui.input(|i| {
                delta.x = if i.key_pressed(egui::Key::ArrowLeft) {
                    -step
                } else if i.key_pressed(egui::Key::ArrowRight) {
                    step
                } else {
                    0.0
                };
                delta.y = if i.key_pressed(egui::Key::ArrowUp) {
                    -step
                } else if i.key_pressed(egui::Key::ArrowDown) {
                    step
                } else {
                    0.0
                };
            });
            if delta != egui::Vec2::ZERO {
                *changed |= nudge_selected(panel, delta.x, delta.y);
            }
        }
    }
    // Захват origin/zoom по значению: замыкание не должно заимствовать
    // panel (дальше уходим в &mut — E0502, ловушка из памяти проекта).
    let (origin, zoom) = (panel.origin, panel.zoom);
    let design_pos = |p: egui::Pos2| egui::pos2((p.x - origin.x) / zoom, (p.y - origin.y) / zoom);
    // Drop palette item: hit-test nested containers in design coordinates,
    // convert to parent-local offsets, snap and reorder LayoutBox children.
    if let Some(payload) = resp.dnd_release_payload::<PaletteDrag>() {
        if let Some(p) = resp
            .interact_pointer_pos()
            .filter(|p| canvas_frame.contains(*p))
        {
            if !ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                let d = design_pos(p);
                let snapped = snap_palette_pos([d.x, d.y], panel.snap_step);
                let target = palette_drop_target(panel, snapped);
                drop_palette_item(panel, &payload, target.as_deref(), snapped);
                *changed = true;
            }
        }
    }
    // Курсоры ручек: единичное выделение — ресайз/anchor, мульти — группа.
    if resp.hovered() || resp.dragged() {
        if let Some(p) = resp.interact_pointer_pos() {
            let icon = if panel.selected.len() == 1 {
                sel_rect_screen(panel)
                    .and_then(|r| handle_at(r, p))
                    .map(|h| h.cursor())
                    .or_else(|| anchor_handle_at(panel, p).map(|_| egui::CursorIcon::Crosshair))
            } else if panel.selected.len() > 1 {
                group_bounds_screen(panel)
                    .and_then(|r| handle_at(r, p))
                    .map(|h| h.cursor())
            } else {
                None
            };
            if let Some(icon) = icon {
                ui.ctx().set_cursor_icon(icon);
            }
        }
    }
    if resp.double_clicked() {
        // Двойной клик по пустому — снять выделение (по элементу — в редакторе).
        panel.selected.clear();
    } else if resp.clicked() {
        if let Some(p) = resp.interact_pointer_pos() {
            let d = design_pos(p);
            if let Some(idx) = panel
                .runtime
                .as_mut()
                .and_then(|rt| rt.element_at([d.x, d.y]))
            {
                let name = panel.runtime.as_ref().unwrap().doc().elements[idx]
                    .name
                    .clone();
                let ctrl = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
                if ctrl {
                    if let Some(pos) = panel.selected.iter().position(|n| n == &name) {
                        panel.selected.swap_remove(pos);
                    } else {
                        panel.selected.push(name);
                    }
                } else {
                    panel.selected = vec![name];
                }
            } else if !ui.input(|i| i.modifiers.ctrl || i.modifiers.shift) {
                panel.selected.clear();
            }
        }
    }
    // Драг: ручки (ресайз/anchor/группа), перемещение выделенных, marquee.
    if resp.drag_started() {
        let p = resp.interact_pointer_pos();
        let mut drag: Option<DragState> = None;
        if panel.selected.len() == 1 {
            // 1) ручки ресайза элемента, 2) ручки anchors.
            if let Some(h) = p.and_then(|p| sel_rect_screen(panel).and_then(|r| handle_at(r, p))) {
                let name = panel.selected[0].clone();
                let start_offsets = panel
                    .runtime
                    .as_ref()
                    .and_then(|rt| rt.doc().find(&name))
                    .map(|i| {
                        vec![(
                            name,
                            panel.runtime.as_ref().unwrap().doc().elements[i]
                                .transform
                                .offsets,
                        )]
                    })
                    .unwrap_or_default();
                drag = Some(DragState {
                    start: p.map(design_pos).unwrap_or_default(),
                    start_offsets,
                    start_rects: Vec::new(),
                    moved: false,
                    mode: DragMode::Resize(h),
                    group: None,
                    anchor: None,
                });
            } else if let Some(c) = p.and_then(|p| anchor_handle_at(panel, p)) {
                drag = Some(DragState {
                    start: p.map(design_pos).unwrap_or_default(),
                    start_offsets: Vec::new(),
                    start_rects: Vec::new(),
                    moved: false,
                    mode: DragMode::Anchor(c),
                    group: None,
                    anchor: anchor_drag_start(panel, c),
                });
            }
        } else if panel.selected.len() > 1 {
            if let Some(h) =
                p.and_then(|p| group_bounds_screen(panel).and_then(|r| handle_at(r, p)))
            {
                drag = Some(DragState {
                    start: p.map(design_pos).unwrap_or_default(),
                    start_offsets: Vec::new(),
                    start_rects: Vec::new(),
                    moved: false,
                    mode: DragMode::GroupResize(h),
                    group: sel_group_start(panel),
                    anchor: None,
                });
            }
        }
        if drag.is_none() {
            // Перемещение выделенных по элементу выделения; по пустому —
            // rubber-band выделение.
            let over_sel = resp
                .interact_pointer_pos()
                .map(design_pos)
                .and_then(|d| {
                    panel
                        .runtime
                        .as_mut()
                        .and_then(|rt| rt.element_at([d.x, d.y]))
                })
                .map(|idx| {
                    panel.runtime.as_ref().unwrap().doc().elements[idx]
                        .name
                        .clone()
                })
                .is_some_and(|n| panel.selected.contains(&n));
            if over_sel {
                let start_offsets = panel
                    .selected
                    .iter()
                    .filter_map(|n| {
                        panel
                            .runtime
                            .as_ref()
                            .and_then(|rt| rt.doc().find(n))
                            .map(|i| {
                                (
                                    n.clone(),
                                    panel.runtime.as_ref().unwrap().doc().elements[i]
                                        .transform
                                        .offsets,
                                )
                            })
                    })
                    .collect();
                // Стартовые rect'ы — для смарт-гайдов (магнит к соседям).
                let start_rects: Vec<(String, [f32; 4])> = panel
                    .selected
                    .iter()
                    .filter_map(|n| {
                        panel.runtime.as_mut().and_then(|rt| {
                            rt.doc().find(n).and_then(|i| {
                                rt.layout_rect(i).map(|r| (n.clone(), [r.x, r.y, r.w, r.h]))
                            })
                        })
                    })
                    .collect();
                drag = Some(DragState {
                    start: resp
                        .interact_pointer_pos()
                        .map(design_pos)
                        .unwrap_or_default(),
                    start_offsets,
                    start_rects,
                    moved: false,
                    mode: DragMode::Move,
                    group: None,
                    anchor: None,
                });
            } else if let Some(d) = resp.interact_pointer_pos().map(design_pos) {
                let empty = panel
                    .runtime
                    .as_mut()
                    .and_then(|rt| rt.element_at([d.x, d.y]))
                    .is_none();
                if empty {
                    panel.marquee = Some([d, d]);
                }
            }
        }
        panel.drag = drag;
    }
    if let Some(mut drag) = panel.drag.take() {
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                let d = design_pos(p);
                let mut dx = ((d.x - drag.start.x) * panel.zoom).round() / panel.zoom;
                let mut dy = ((d.y - drag.start.y) * panel.zoom).round() / panel.zoom;
                // Snap к сетке: дельта квантуется шагом (поверх округления px).
                if panel.snap_step > 0.0 {
                    let s = panel.snap_step;
                    dx = (dx / s).round() * s;
                    dy = (dy / s).round() * s;
                }
                if dx != 0.0 || dy != 0.0 {
                    drag.moved = true;
                    match drag.mode {
                        DragMode::Move => {
                            // Смарт-гайды (2v): магнит краёв/центров к
                            // соседям — поверх snap-сетки; линии по видимой
                            // области канваса.
                            let (gdx, gdy, guides) = smart_guides(panel, &drag, dx, dy);
                            let (dx, dy) = (gdx, gdy);
                            if let Some(rt) = panel.runtime.as_mut() {
                                for (name, off0) in &drag.start_offsets {
                                    if let Some(i) = rt.doc().find(name) {
                                        rt.doc_mut().elements[i].transform.offsets = [
                                            off0[0] + dx,
                                            off0[1] + dy,
                                            off0[2] + dx,
                                            off0[3] + dy,
                                        ];
                                    }
                                }
                                rt.invalidate();
                                *changed = true;
                            }
                            if !guides.is_empty() {
                                let painter = ui.painter().with_clip_rect(canvas_rect);
                                let col = crate::theme::ACCENT.gamma_multiply(0.85);
                                for (vertical, at) in guides {
                                    if vertical {
                                        let x = panel.origin.x + at * panel.zoom;
                                        painter.line_segment(
                                            [
                                                egui::pos2(x, canvas_rect.top()),
                                                egui::pos2(x, canvas_rect.bottom()),
                                            ],
                                            egui::Stroke::new(1.0, col),
                                        );
                                    } else {
                                        let y = panel.origin.y + at * panel.zoom;
                                        painter.line_segment(
                                            [
                                                egui::pos2(canvas_rect.left(), y),
                                                egui::pos2(canvas_rect.right(), y),
                                            ],
                                            egui::Stroke::new(1.0, col),
                                        );
                                    }
                                }
                            }
                        }
                        DragMode::Resize(_) => {
                            let DragMode::Resize(h) = drag.mode else {
                                unreachable!("arm отсёк вариант")
                            };
                            if let Some(rt) = panel.runtime.as_mut() {
                                for (name, off0) in &drag.start_offsets {
                                    if let Some(i) = rt.doc().find(name) {
                                        rt.doc_mut().elements[i].transform.offsets =
                                            resize_offsets(*off0, h, dx, dy);
                                    }
                                }
                                rt.invalidate();
                                *changed = true;
                            }
                        }
                        DragMode::GroupResize(h) => {
                            // Масштаб выделения от противоположного края
                            // bounds; anchors элементов не трогаем —
                            // offsets пересчитываются из нового rect.
                            if let (Some(rt), Some(g)) =
                                (panel.runtime.as_mut(), drag.group.as_ref())
                            {
                                let gw = g.bounds[2].max(1.0);
                                let gh = g.bounds[3].max(1.0);
                                let (ox, sx) = if h.pulls_left() {
                                    (g.bounds[0] + gw, ((gw - dx) / gw).max(0.05))
                                } else if h.pulls_right() {
                                    (g.bounds[0], ((gw + dx) / gw).max(0.05))
                                } else {
                                    (g.bounds[0], 1.0)
                                };
                                let (oy, sy) = if h.pulls_top() {
                                    (g.bounds[1] + gh, ((gh - dy) / gh).max(0.05))
                                } else if h.pulls_bottom() {
                                    (g.bounds[1], ((gh + dy) / gh).max(0.05))
                                } else {
                                    (g.bounds[1], 1.0)
                                };
                                for it in &g.items {
                                    if let Some(i) = rt.doc().find(&it.name) {
                                        let nx0 = ox + (it.rect[0] - ox) * sx;
                                        let nx1 = ox + (it.rect[0] + it.rect[2] - ox) * sx;
                                        let ny0 = oy + (it.rect[1] - oy) * sy;
                                        let ny1 = oy + (it.rect[1] + it.rect[3] - oy) * sy;
                                        let (amin, amax, p) =
                                            (it.anchor_min, it.anchor_max, it.parent);
                                        rt.doc_mut().elements[i].transform.offsets = [
                                            nx0 - p[0] - amin[0] * p[2],
                                            ny0 - p[1] - amin[1] * p[3],
                                            nx1 - p[0] - amax[0] * p[2],
                                            ny1 - p[1] - amax[1] * p[3],
                                        ];
                                    }
                                }
                                rt.invalidate();
                                *changed = true;
                            }
                        }
                        DragMode::Anchor(_) => {
                            // Драг угла anchor-box: anchors следуют курсору
                            // (доли parent rect), визуальный rect удерживается
                            // пересчётом offsets.
                            if let (Some(rt), Some(a)) =
                                (panel.runtime.as_mut(), drag.anchor.as_ref())
                            {
                                let fx = ((d.x - a.parent[0]) / a.parent[2]).clamp(0.0, 1.0);
                                let fy = ((d.y - a.parent[1]) / a.parent[3]).clamp(0.0, 1.0);
                                let mut amin = a.anchor_min;
                                let mut amax = a.anchor_max;
                                match a.corner {
                                    AnchorCorner::TopLeft => amin = [fx, fy],
                                    AnchorCorner::TopRight => {
                                        amax[0] = fx;
                                        amin[1] = fy;
                                    }
                                    AnchorCorner::BottomLeft => {
                                        amin[0] = fx;
                                        amax[1] = fy;
                                    }
                                    AnchorCorner::BottomRight => amax = [fx, fy],
                                }
                                if let Some(i) = rt.doc().find(&a.name) {
                                    let (r, p) = (a.rect, a.parent);
                                    let tr = &mut rt.doc_mut().elements[i].transform;
                                    tr.anchor_min = amin;
                                    tr.anchor_max = amax;
                                    tr.offsets = [
                                        r[0] - p[0] - amin[0] * p[2],
                                        r[1] - p[1] - amin[1] * p[3],
                                        r[0] + r[2] - p[0] - amax[0] * p[2],
                                        r[1] + r[3] - p[1] - amax[1] * p[3],
                                    ];
                                }
                                rt.invalidate();
                                *changed = true;
                            }
                        }
                    }
                }
            }
        }
        if resp.drag_stopped() {
            if drag.moved {
                *changed = true;
            }
        } else {
            panel.drag = Some(drag);
        }
    }
    // Rubber-band: обновление рамки и выбор по отпусканию.
    if let Some(m) = panel.marquee.as_mut() {
        if resp.dragged() {
            if let Some(p) = resp.interact_pointer_pos() {
                m[1] = design_pos(p);
            }
        }
    }
    if resp.drag_stopped() {
        if let Some(m) = panel.marquee.take() {
            let rect = egui::Rect::from_two_pos(m[0], m[1]);
            let additive = ui.input(|i| i.modifiers.ctrl || i.modifiers.shift);
            // Микродраг (< ~3 экранных px) — как клик по пустому месту.
            let tiny = rect.width() * panel.zoom < 3.0 && rect.height() * panel.zoom < 3.0;
            if tiny {
                if !additive {
                    panel.selected.clear();
                }
            } else {
                let names = panel
                    .runtime
                    .as_mut()
                    .map(|rt| {
                        rt.elements_in_rect(graphon_ui::UiRect {
                            x: rect.min.x,
                            y: rect.min.y,
                            w: rect.width(),
                            h: rect.height(),
                        })
                    })
                    .unwrap_or_default();
                if additive {
                    for n in names {
                        if !panel.selected.contains(&n) {
                            panel.selected.push(n);
                        }
                    }
                } else {
                    panel.selected = names;
                }
            }
        }
    }
}

/// Параметры фрагмента (UI-фрагменты 11-20): открытый .gui может
/// включаться в другие документы компонентом Fragment — здесь объявляются
/// его параметры (имя + дефолт-значение). Экземпляры подставляют `{имя}`
/// в строковых полях фрагмента при раскрытии (expand_fragments).
fn fragment_params_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut changed = false;
    egui::CollapsingHeader::new("Параметры фрагмента")
        .id_salt("ui_doc_frag_params")
        .default_open(true)
        .show(ui, |ui| {
            if !panel.themes_loaded {
                load_themes(panel);
            }
            let themes = &panel.themes;
            let Some(rt) = panel.runtime.as_mut() else {
                return;
            };
            ui.weak("документ включается в другие .gui (компонент Fragment)");
            let mut kill = None;
            for (i, p) in rt.doc_mut().params.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.add(egui::TextEdit::singleline(&mut p.name).desired_width(90.0));
                    match &mut p.value {
                        graphon_ui::UiValue::F32(v) => {
                            changed |= ui.add(egui::DragValue::new(v).speed(0.5)).changed();
                        }
                        graphon_ui::UiValue::Bool(v) => {
                            changed |= ui.checkbox(v, "").changed();
                        }
                        graphon_ui::UiValue::Str(v) => {
                            changed |= ui
                                .add(egui::TextEdit::singleline(v).desired_width(90.0))
                                .changed();
                        }
                        graphon_ui::UiValue::Color(c) => {
                            changed |= ui_color_edit(ui, themes, c);
                        }
                    }
                    if ui
                        .small_button("✕")
                        .on_hover_text("Удалить параметр")
                        .clicked()
                    {
                        kill = Some(i);
                    }
                });
            }
            if let Some(i) = kill {
                rt.doc_mut().params.remove(i);
                changed = true;
            }
            if ui.small_button("＋ параметр").clicked() {
                // Уникальное имя: param, param_2, …
                let mut n = 1;
                loop {
                    let name = if n == 1 {
                        "param".into()
                    } else {
                        format!("param_{n}")
                    };
                    if !rt.doc().params.iter().any(|p| p.name == name) {
                        rt.doc_mut().params.push(graphon_ui::UiParam {
                            name,
                            value: graphon_ui::UiValue::Str(String::new()),
                        });
                        break;
                    }
                    n += 1;
                }
                changed = true;
            }
        });
    changed
}

/// Гизмо выделения: рамки элементов + anchor-box с линиями оффсетов
/// (как Godot/LyShine: 4 угла якоря + что реально занимает элемент).
/// Слоты UI-фрагментов (компонент Fragment) обводим для всех — иначе на
/// канвасе их не отличить от пустых контейнеров; превью содержимое слота
/// не раскрывает (в дизайнере правится источник).
fn draw_gizmos(ui: &mut egui::Ui, panel: &mut PanelState, canvas_rect: egui::Rect) {
    let Some(rt) = panel.runtime.as_mut() else {
        return;
    };
    let painter = ui.painter().with_clip_rect(canvas_rect);
    let accent = crate::theme::ACCENT;
    let anchor_col = egui::Color32::from_rgb(0xe0, 0x9a, 0x3c);
    // Слоты фрагментов: пунктир + ярлык с путём.
    let slot_col = egui::Color32::from_rgb(0x7c, 0x5c, 0xd8);
    let mut slot_rects: Vec<(egui::Rect, String)> = Vec::new();
    for i in 0..rt.doc().elements.len() {
        // Путь клонируем сразу: layout_rect берёт &mut rt (ленивый layout),
        // дальше имя фрагмента нам уже не нужно.
        let path = rt.doc().elements[i]
            .components
            .iter()
            .find_map(|c| match c {
                graphon_ui::Component::Fragment(f) => Some(f.path.clone()),
                _ => None,
            });
        let Some(path) = path else {
            continue;
        };
        let Some(r) = rt.layout_rect(i) else {
            continue;
        };
        let tl = panel.origin + egui::vec2(r.x * panel.zoom, r.y * panel.zoom);
        let br = panel.origin + egui::vec2((r.x + r.w) * panel.zoom, (r.y + r.h) * panel.zoom);
        slot_rects.push((
            egui::Rect::from_min_max(tl, br),
            if path.is_empty() {
                "（пустой слот）".to_string()
            } else {
                path
            },
        ));
    }
    for (rect, label) in &slot_rects {
        painter.rect_stroke(
            *rect,
            0.0,
            egui::Stroke::new(1.0, slot_col),
            egui::StrokeKind::Inside,
        );
        painter.text(
            rect.min + egui::vec2(2.0, -14.0),
            egui::Align2::LEFT_TOP,
            label,
            egui::FontId::proportional(11.0),
            slot_col,
        );
    }
    let sel = panel.selected.clone();
    let hovered = ui.ctx().pointer_latest_pos();
    // Bounds мультивыделения: рамка группы + общие ручки ресайза.
    let mut group: Option<egui::Rect> = None;
    for name in &sel {
        let Some(idx) = rt.doc().find(name) else {
            continue;
        };
        let Some(r) = rt.layout_rect(idx) else {
            continue;
        };
        let screen = |p: [f32; 2]| panel.origin + egui::vec2(p[0] * panel.zoom, p[1] * panel.zoom);
        let tl = screen([r.x, r.y]);
        let br = screen([r.x + r.w, r.y + r.h]);
        let er = egui::Rect::from_min_max(tl, br);
        group = Some(group.map_or(er, |g: egui::Rect| g.union(er)));
        painter.rect_stroke(
            er,
            0.0,
            egui::Stroke::new(1.5, accent),
            egui::StrokeKind::Inside,
        );
        // Anchor-box: только при единственном выделении.
        if sel.len() == 1 {
            let parent_name = rt.doc().elements[idx].parent.clone();
            let parent_rect = parent_name
                .as_deref()
                .and_then(|p| rt.doc().find(p))
                .and_then(|pi| rt.layout_rect(pi))
                .unwrap_or(graphon_ui::UiRect {
                    x: 0.0,
                    y: 0.0,
                    w: panel.resolution[0],
                    h: panel.resolution[1],
                });
            let t = rt.doc().elements[idx].transform;
            let bx_l = parent_rect.x + parent_rect.w * t.anchor_min[0];
            let bx_r = parent_rect.x + parent_rect.w * t.anchor_max[0];
            let by_t = parent_rect.y + parent_rect.h * t.anchor_min[1];
            let by_b = parent_rect.y + parent_rect.h * t.anchor_max[1];
            let a_tl = screen([bx_l, by_t]);
            let a_br = screen([bx_r, by_b]);
            painter.rect_stroke(
                egui::Rect::from_min_max(a_tl, a_br),
                0.0,
                egui::Stroke::new(1.0, anchor_col),
                egui::StrokeKind::Inside,
            );
            // Линии углов anchor-box → rect элемента (визуализация offsets).
            for (a, b) in [
                (a_tl, tl),
                (egui::pos2(a_br.x, a_tl.y), egui::pos2(br.x, tl.y)),
                (a_br, br),
                (egui::pos2(a_tl.x, a_br.y), egui::pos2(tl.x, br.y)),
            ] {
                painter.line_segment(
                    [a, b],
                    egui::Stroke::new(1.0, anchor_col.gamma_multiply(0.7)),
                );
            }
            // Ручки anchors: 4 угла anchor-box (драг двигает якоря).
            // Углы считаем инлайн: rt уже заимствован, helper с &mut panel
            // здесь не позвать.
            for c in [
                egui::pos2(a_tl.x, a_tl.y),
                egui::pos2(a_br.x, a_tl.y),
                egui::pos2(a_tl.x, a_br.y),
                egui::pos2(a_br.x, a_br.y),
            ] {
                let hr = egui::Rect::from_center_size(c, egui::vec2(HANDLE_PX, HANDLE_PX));
                let hot = hovered.is_some_and(|p| hr.expand(2.0).contains(p));
                painter.rect_filled(
                    hr,
                    1.0,
                    if hot {
                        egui::Color32::WHITE
                    } else {
                        anchor_col
                    },
                );
                painter.rect_stroke(
                    hr,
                    1.0,
                    egui::Stroke::new(1.0, egui::Color32::BLACK.gamma_multiply(0.6)),
                    egui::StrokeKind::Inside,
                );
            }
            // Ручки ресайза: 8 хит-зон (углы + середины краёв), зум-
            // независимые квадраты по экранному rect'у.
            for (_, r) in handle_rects(egui::Rect::from_min_max(tl, br)) {
                let hot = hovered.is_some_and(|p| r.contains(p));
                painter.rect_filled(r, 1.0, if hot { egui::Color32::WHITE } else { accent });
                painter.rect_stroke(
                    r,
                    1.0,
                    egui::Stroke::new(1.0, egui::Color32::BLACK.gamma_multiply(0.6)),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
    // Рамка и ручки bounds мультивыделения (общий ресайз группы).
    if sel.len() > 1 {
        if let Some(g) = group {
            painter.rect_stroke(
                g,
                0.0,
                egui::Stroke::new(1.0, accent.gamma_multiply(0.7)),
                egui::StrokeKind::Inside,
            );
            for (_, r) in handle_rects(g) {
                let hot = hovered.is_some_and(|p| r.contains(p));
                painter.rect_filled(r, 1.0, if hot { egui::Color32::WHITE } else { accent });
                painter.rect_stroke(
                    r,
                    1.0,
                    egui::Stroke::new(1.0, egui::Color32::BLACK.gamma_multiply(0.6)),
                    egui::StrokeKind::Inside,
                );
            }
        }
    }
}

// ─── Инспектор ──────────────────────────────────────────────────────────────

/// YAML-поля одного варианта Component для точечного multi-edit патча.
fn component_yaml_fields(
    component: &graphon_ui::Component,
) -> Result<(serde_yaml_ng::Value, serde_yaml_ng::Mapping), String> {
    let serde_yaml_ng::Value::Mapping(mut root) =
        serde_yaml_ng::to_value(component).map_err(|e| e.to_string())?
    else {
        return Err("компонент сериализован не map".into());
    };
    if root.len() != 1 {
        return Err("ожидался один вариант компонента".into());
    }
    let (variant, fields) = root.into_iter().next().expect("len == 1");
    let serde_yaml_ng::Value::Mapping(fields) = fields else {
        return Err("поля компонента сериализованы не map".into());
    };
    Ok((variant, fields))
}

/// Перенести в target только поля, которые отличаются между original и edited.
/// Остальные индивидуальные значения цели сохраняются, включая удалённые
/// serde-поля при переходе edited к default.
fn apply_component_changes(
    target: &mut graphon_ui::Component,
    original: &graphon_ui::Component,
    edited: &graphon_ui::Component,
) -> Result<(), String> {
    let (variant, original_fields) = component_yaml_fields(original)?;
    let (edited_variant, edited_fields) = component_yaml_fields(edited)?;
    let (target_variant, mut target_fields) = component_yaml_fields(target)?;
    if variant != edited_variant || variant != target_variant {
        return Err("типы компонентов в multi-edit различаются".into());
    }
    let mut keys = Vec::new();
    for key in original_fields.keys().chain(edited_fields.keys()) {
        if !keys.iter().any(|known| known == key) {
            keys.push(key.clone());
        }
    }
    for key in keys {
        if original_fields.get(&key) == edited_fields.get(&key) {
            continue;
        }
        match edited_fields.get(&key) {
            Some(value) => {
                target_fields.insert(key, value.clone());
            }
            None => {
                target_fields.remove(&key);
            }
        }
    }
    let mut root = serde_yaml_ng::Mapping::new();
    root.insert(variant, serde_yaml_ng::Value::Mapping(target_fields));
    *target = serde_yaml_ng::from_value(serde_yaml_ng::Value::Mapping(root))
        .map_err(|e| format!("multi-edit компонента: {e}"))?;
    // При массовом сокращении списков индекс каждой цели зажимается
    // относительно её НОВОГО labels/options, а не только у первой копии.
    match target {
        graphon_ui::Component::Tabs(tabs) => {
            tabs.active = tabs.active.min(tabs.labels.len().saturating_sub(1));
        }
        graphon_ui::Component::Dropdown(dropdown) => {
            dropdown.selected = dropdown
                .selected
                .min(dropdown.options.len().saturating_sub(1));
        }
        _ => {}
    }
    Ok(())
}

fn apply_transform_changes(
    target: &mut graphon_ui::Transform2D,
    original: &graphon_ui::Transform2D,
    edited: &graphon_ui::Transform2D,
) {
    for axis in 0..2 {
        if edited.anchor_min[axis] != original.anchor_min[axis] {
            target.anchor_min[axis] = edited.anchor_min[axis];
        }
        if edited.anchor_max[axis] != original.anchor_max[axis] {
            target.anchor_max[axis] = edited.anchor_max[axis];
        }
        if edited.pivot[axis] != original.pivot[axis] {
            target.pivot[axis] = edited.pivot[axis];
        }
    }
    for edge in 0..4 {
        if edited.offsets[edge] != original.offsets[edge] {
            target.offsets[edge] = edited.offsets[edge];
        }
    }
}

/// Общие свойства мультивыделения. Компонент редактируется на временной
/// копии и атомарно применяется ко всем однотипным компонентам выделения.
fn multi_inspector_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    ui.label(format!("Инспектор — {} элементов", panel.selected.len()));
    if !panel.themes_loaded {
        load_themes(panel);
    }
    let names = panel.selected.clone();
    let mut changed = false;
    let frag_defs = &mut panel.frag_defs;
    let themes = &panel.themes;
    let font_options = &panel.font_options;
    let resources_dirty = &mut panel.resources_dirty;
    let collection_catalog = &mut panel.collection_authoring;
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let Some(first) = names.first().and_then(|n| rt.doc().find(n)) else {
        return false;
    };
    let original_transform = rt.doc().elements[first].transform;
    let mut common_transform = original_transform;
    let mut transform_edited = false;
    egui::CollapsingHeader::new("Общая трансформа")
        .id_salt("ui_multi_transform")
        .default_open(true)
        .show(ui, |ui| {
            ui.weak("Начальные значения — из первого выделенного");
            for (label, values) in [
                ("Якорь min", &mut common_transform.anchor_min),
                ("Якорь max", &mut common_transform.anchor_max),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    transform_edited |= ui
                        .add(
                            egui::DragValue::new(&mut values[0])
                                .speed(0.01)
                                .range(0.0..=1.0),
                        )
                        .changed();
                    transform_edited |= ui
                        .add(
                            egui::DragValue::new(&mut values[1])
                                .speed(0.01)
                                .range(0.0..=1.0),
                        )
                        .changed();
                });
            }
            for (row, label) in ["Лево", "Верх", "Право", "Низ"].into_iter().enumerate()
            {
                ui.horizontal(|ui| {
                    ui.label(label);
                    transform_edited |= ui
                        .add(egui::DragValue::new(&mut common_transform.offsets[row]).speed(1.0))
                        .changed();
                });
            }
        });
    if transform_edited {
        for name in &names {
            if let Some(idx) = rt.doc().find(name) {
                let target = &mut rt.doc_mut().elements[idx].transform;
                apply_transform_changes(target, &original_transform, &common_transform);
            }
        }
        changed = true;
    }
    let mut visible = rt.doc().elements[first].visible;
    if ui.checkbox(&mut visible, "Видимость всех").changed() {
        for name in &names {
            if let Some(idx) = rt.doc().find(name) {
                rt.doc_mut().elements[idx].visible = visible;
            }
        }
        changed = true;
    }

    let components = rt.doc().elements[first].components.clone();
    for source in components {
        let all_have_same = names.iter().all(|name| {
            rt.doc().find(name).is_some_and(|idx| {
                rt.doc().elements[idx]
                    .components
                    .iter()
                    .any(|c| std::mem::discriminant(c) == std::mem::discriminant(&source))
            })
        });
        if !all_have_same {
            continue;
        }
        let title = comp_title(&source).to_string();
        let mut temp_element = rt.doc().elements[first].clone();
        temp_element.name = "multi".into();
        temp_element.parent = None;
        temp_element.components = vec![source.clone()];
        let mut temp_rt = graphon_ui::UiRuntime::new(
            graphon_ui::UiDocument {
                version: 1,
                params: Vec::new(),
                elements: vec![temp_element],
                animations: Vec::new(),
            },
            graphon_ui::CosmicFonts::new(),
        );
        let mut component_changed = false;
        egui::CollapsingHeader::new(format!("Общий: {title}"))
            .id_salt(("ui_multi_component", title))
            .default_open(false)
            .show(ui, |ui| {
                component_changed = component_editor(
                    ui,
                    &mut temp_rt,
                    frag_defs,
                    0,
                    0,
                    themes,
                    font_options,
                    resources_dirty,
                    collection_catalog,
                );
            });
        if component_changed {
            let edited = temp_rt.doc().elements[0].components[0].clone();
            for name in &names {
                if let Some(idx) = rt.doc().find(name) {
                    if let Some(target) = rt.doc_mut().elements[idx]
                        .components
                        .iter_mut()
                        .find(|c| std::mem::discriminant(&**c) == std::mem::discriminant(&edited))
                    {
                        if let Err(e) = apply_component_changes(target, &source, &edited) {
                            log::warn!("{e}");
                        }
                    }
                }
            }
            changed = true;
        }
    }
    changed |= style_editor::multi_inspector(ui, rt, &names, &mut panel.style_editor);
    if changed {
        rt.invalidate();
    }
    changed
}

fn inspector_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut changed = false;
    ui.label("Инспектор");
    let Some(name) = panel.single_sel() else {
        if panel.selected.len() > 1 {
            return multi_inspector_ui(ui, panel);
        }
        ui.weak("ничего не выделено");
        return false;
    };
    if !panel.themes_loaded {
        load_themes(panel);
    }
    let frag_defs = &mut panel.frag_defs;
    let themes = &panel.themes;
    let font_options = &panel.font_options;
    let resources_dirty = &mut panel.resources_dirty;
    let collection_catalog = &mut panel.collection_authoring;
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let Some(idx) = rt.doc().find(&name) else {
        return false;
    };

    // Имя + видимость.
    let mut rename = name.clone();
    ui.horizontal(|ui| {
        ui.label("Имя");
        if ui
            .add(egui::TextEdit::singleline(&mut rename).desired_width(140.0))
            .lost_focus()
            && rename != name
        {
            match rt.doc_mut().rename_element(&name, rename.trim()) {
                Ok(()) => {
                    if let Some(p) = panel.selected.iter_mut().find(|n| **n == name) {
                        *p = rename.trim().to_string();
                    }
                    rt.invalidate();
                    changed = true;
                }
                Err(e) => log::warn!("переименование: {e}"),
            }
        }
    });
    let mut visible = rt.doc().elements[idx].visible;
    if ui.checkbox(&mut visible, "Видим").changed() {
        rt.doc_mut().elements[idx].visible = visible;
        rt.invalidate();
        changed = true;
    }

    // Transform: anchors + offsets.
    egui::CollapsingHeader::new("Трансформа")
        .id_salt(("ui_transform", &name))
        .default_open(true)
        .show(ui, |ui| {
            let mut t = rt.doc().elements[idx].transform;
            ui.horizontal(|ui| {
                ui.label("Якорь min");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.anchor_min[0])
                            .range(0.0..=1.0)
                            .speed(0.01),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.anchor_min[1])
                            .range(0.0..=1.0)
                            .speed(0.01),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Якорь max");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.anchor_max[0])
                            .range(0.0..=1.0)
                            .speed(0.01),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.anchor_max[1])
                            .range(0.0..=1.0)
                            .speed(0.01),
                    )
                    .changed();
            });
            for (row_i, label) in ["Лево", "Верх", "Право", "Низ"].iter().enumerate()
            {
                ui.horizontal(|ui| {
                    ui.label(*label);
                    changed |= ui
                        .add(egui::DragValue::new(&mut t.offsets[row_i]).speed(1.0))
                        .changed();
                });
            }
            if changed {
                rt.doc_mut().elements[idx].transform = t;
            }
        });

    // Компоненты.
    let comps_len = rt.doc().elements[idx].components.len();
    let mut remove_comp: Option<usize> = None;
    for ci in 0..comps_len {
        let title = comp_title(&rt.doc().elements[idx].components[ci]).to_string();
        egui::CollapsingHeader::new(&title)
            .id_salt(("ui_comp", &name, ci))
            .default_open(true)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    if ui
                        .small_button("✕")
                        .on_hover_text("Удалить компонент")
                        .clicked()
                    {
                        remove_comp = Some(ci);
                    }
                });
                changed |= component_editor(
                    ui,
                    rt,
                    frag_defs,
                    idx,
                    ci,
                    themes,
                    font_options,
                    resources_dirty,
                    collection_catalog,
                );
            });
    }
    if let Some(ci) = remove_comp {
        rt.doc_mut().elements[idx].components.remove(ci);
        rt.invalidate();
        changed = true;
    }

    // Native collection templates have a dedicated visual .guit editor.
    // Its asset history is independent of the authored .gui document.
    if let Some(path) = rt.doc().elements[idx]
        .components
        .iter()
        .find_map(|component| match component {
            graphon_ui::Component::ListView(view) => Some(view.collection.item_template.as_str()),
            graphon_ui::Component::GridView(view) => Some(view.collection.item_template.as_str()),
            _ => None,
        })
    {
        let path = path.to_string();
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !path.trim().is_empty(),
                    egui::Button::new("Редактировать шаблон .guit"),
                )
                .on_disabled_hover_text("Сначала укажите путь к шаблону")
                .clicked()
            {
                panel.collection_authoring.open_path(&path);
            }
            ui.weak("Визуальный макет, привязки и тестовые данные");
        });
    }

    // Добавление компонента.
    ui.horizontal(|ui| {
        ui.menu_button("＋ Компонент", |ui| {
            for (label, comp) in addable_components(&rt.doc().elements[idx].components) {
                if ui.button(label).clicked() {
                    rt.doc_mut().elements[idx].components.push(comp);
                    rt.invalidate();
                    changed = true;
                    ui.close();
                }
            }
        });
    });
    ui.separator();
    changed |= style_editor::inspector(ui, rt, idx, &mut panel.style_editor);
    if changed {
        rt.invalidate();
    }
    changed
}

fn collection_view_fields(
    ui: &mut egui::Ui,
    config: &mut graphon_ui::CollectionView,
    catalog: &mut collection_authoring::CollectionAuthoringState,
) -> bool {
    let mut changed = false;
    ui.label("Данные — типизированное list-свойство ViewModel");
    changed |= ui
        .text_edit_singleline(&mut config.items_source)
        .on_hover_text("Имя list-свойства .guivm, например items")
        .changed();
    ui.label("Шаблон элемента — путь к .guit от assets/");
    changed |= ui
        .text_edit_singleline(&mut config.item_template)
        .on_hover_text("Один .guit используется всеми ячейками")
        .changed();
    changed |= collection_authoring::connection_picker(ui, config, catalog);
    ui.label("Поле стабильного ключа (необязательно)");
    changed |= ui
        .text_edit_singleline(&mut config.key_field)
        .on_hover_text("Путь к id в объекте для массовой замены List; например id")
        .changed();
    ui.label("Подпись пустого списка");
    changed |= ui.text_edit_singleline(&mut config.empty_text).changed();
    ui.horizontal(|ui| {
        ui.label("Запас невидимых строк");
        changed |= ui
            .add(
                egui::DragValue::new(&mut config.overscan_rows)
                    .range(0..=32)
                    .speed(1.0),
            )
            .on_hover_text("Дополнительные строки до и после видимой области для плавной прокрутки")
            .changed();
    });
    ui.horizontal(|ui| {
        ui.label("Выбор");
        egui::ComboBox::from_id_salt(("ui_collection_mode", ui.next_auto_id()))
            .selected_text(format!("{:?}", config.selection_mode))
            .show_ui(ui, |ui| {
                for (mode, label) in [
                    (graphon_ui::CollectionSelectionMode::None, "Нет"),
                    (graphon_ui::CollectionSelectionMode::Single, "Один элемент"),
                    (graphon_ui::CollectionSelectionMode::Multiple, "Несколько"),
                ] {
                    changed |= ui
                        .selectable_value(&mut config.selection_mode, mode, label)
                        .changed();
                }
            });
    });
    ui.small("Ключи элементов — стабильные ItemId из ObservableCollection");
    for (axis, label) in config
        .padding
        .iter_mut()
        .zip(["Слева", "Сверху", "Справа", "Снизу"])
    {
        ui.horizontal(|ui| {
            ui.label(label);
            changed |= ui
                .add(egui::DragValue::new(axis).range(0.0..=1000.0).speed(1.0))
                .changed();
        });
    }
    changed
}

fn comp_title(c: &graphon_ui::Component) -> &'static str {
    match c {
        graphon_ui::Component::Canvas(_) => "Canvas",
        graphon_ui::Component::Panel(_) => "Panel",
        graphon_ui::Component::GlassPanel(_) => "GlassPanel",
        graphon_ui::Component::Text(_) => "Text",
        graphon_ui::Component::Button(_) => "Button",
        graphon_ui::Component::CheckBox(_) => "CheckBox",
        graphon_ui::Component::ProgressBar(_) => "ProgressBar",
        graphon_ui::Component::Slider(_) => "Slider",
        graphon_ui::Component::ScrollView(_) => "ScrollView",
        graphon_ui::Component::ListView(_) => "ListView",
        graphon_ui::Component::GridView(_) => "GridView",
        graphon_ui::Component::RadioButton(_) => "RadioButton",
        graphon_ui::Component::Tabs(_) => "Tabs",
        graphon_ui::Component::TextInput(_) => "TextInput",
        graphon_ui::Component::Dropdown(_) => "Dropdown",
        graphon_ui::Component::Image(_) => "Image",
        graphon_ui::Component::NineSlice(_) => "NineSlice",
        graphon_ui::Component::LayoutBox(_) => "LayoutBox",
        graphon_ui::Component::ClipRect(_) => "ClipRect",
        graphon_ui::Component::Tooltip(_) => "Tooltip",
        graphon_ui::Component::ScrollBar(_) => "ScrollBar",
        graphon_ui::Component::RichText(_) => "RichText",
        graphon_ui::Component::Fragment(_) => "Fragment",
        graphon_ui::Component::Style(_) => "Style",
    }
}

/// Доступные к добавлению компоненты (без дубликатов одного вида).
fn addable_components(
    have: &[graphon_ui::Component],
) -> Vec<(&'static str, graphon_ui::Component)> {
    let has = |f: fn(&graphon_ui::Component) -> bool| have.iter().any(f);
    let mut out = Vec::new();
    if !has(|c| matches!(c, graphon_ui::Component::Panel(_))) {
        out.push((
            "Panel",
            graphon_ui::Component::Panel(graphon_ui::Panel::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::GlassPanel(_))) {
        out.push((
            "GlassPanel",
            graphon_ui::Component::GlassPanel(graphon_ui::GlassPanel::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Text(_))) {
        out.push((
            "Text",
            graphon_ui::Component::Text(graphon_ui::Text::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Button(_))) {
        out.push((
            "Button",
            graphon_ui::Component::Button(graphon_ui::Button::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::CheckBox(_))) {
        out.push((
            "CheckBox",
            graphon_ui::Component::CheckBox(graphon_ui::CheckBox::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::ProgressBar(_))) {
        out.push((
            "ProgressBar",
            graphon_ui::Component::ProgressBar(graphon_ui::ProgressBar::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Slider(_))) {
        out.push((
            "Slider",
            graphon_ui::Component::Slider(graphon_ui::Slider::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::ScrollView(_))) {
        out.push((
            "ScrollView",
            graphon_ui::Component::ScrollView(graphon_ui::ScrollView::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::ListView(_))) {
        out.push((
            "ListView",
            graphon_ui::Component::ListView(graphon_ui::ListView::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::GridView(_))) {
        out.push((
            "GridView",
            graphon_ui::Component::GridView(graphon_ui::GridView::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::RadioButton(_))) {
        out.push((
            "RadioButton",
            graphon_ui::Component::RadioButton(graphon_ui::RadioButton::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Tabs(_))) {
        out.push((
            "Tabs",
            graphon_ui::Component::Tabs(graphon_ui::Tabs::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::TextInput(_))) {
        out.push((
            "TextInput",
            graphon_ui::Component::TextInput(graphon_ui::TextInput::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Dropdown(_))) {
        out.push((
            "Dropdown",
            graphon_ui::Component::Dropdown(graphon_ui::Dropdown::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Image(_))) {
        out.push((
            "Image",
            graphon_ui::Component::Image(graphon_ui::Image::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::NineSlice(_))) {
        out.push((
            "NineSlice",
            graphon_ui::Component::NineSlice(graphon_ui::NineSlice::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::LayoutBox(_))) {
        out.push((
            "LayoutBox",
            graphon_ui::Component::LayoutBox(graphon_ui::LayoutBox::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::ClipRect(_))) {
        out.push((
            "ClipRect",
            graphon_ui::Component::ClipRect(graphon_ui::ClipRect {}),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Tooltip(_))) {
        out.push((
            "Tooltip",
            graphon_ui::Component::Tooltip(graphon_ui::Tooltip::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::ScrollBar(_))) {
        out.push((
            "ScrollBar",
            graphon_ui::Component::ScrollBar(graphon_ui::ScrollBar::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::RichText(_))) {
        out.push((
            "RichText",
            graphon_ui::Component::RichText(graphon_ui::RichText::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Fragment(_))) {
        out.push((
            "Fragment",
            graphon_ui::Component::Fragment(graphon_ui::Fragment::default()),
        ));
    }
    if !has(|c| matches!(c, graphon_ui::Component::Style(_))) {
        out.push((
            "Style",
            graphon_ui::Component::Style(graphon_ui::UiStyleBinding::default()),
        ));
    }
    out
}

/// Редактор полей одного компонента. Пишет на месте; вызывающий инвалидирует.
/// `frag_defs` — кеш документов UI-фрагментов (чтение с диска один раз на
/// путь; редактор слота показывает объявленные параметры).
fn component_editor(
    ui: &mut egui::Ui,
    rt: &mut graphon_ui::UiRuntime,
    frag_defs: &mut std::collections::HashMap<String, Option<graphon_ui::UiDocument>>,
    idx: usize,
    ci: usize,
    themes: &[(String, [f32; 4])],
    font_options: &[String],
    resources_dirty: &mut bool,
    collection_catalog: &mut collection_authoring::CollectionAuthoringState,
) -> bool {
    let mut changed = false;
    let style_kinds: Vec<&'static str> = rt.doc().elements[idx]
        .components
        .iter()
        .filter_map(|c| match c {
            graphon_ui::Component::Button(_) => Some("button"),
            graphon_ui::Component::Panel(_) => Some("panel"),
            graphon_ui::Component::GlassPanel(_) => Some("glass_panel"),
            graphon_ui::Component::Text(_) => Some("text"),
            graphon_ui::Component::TextInput(_) => Some("text_input"),
            graphon_ui::Component::Dropdown(_) => Some("dropdown"),
            graphon_ui::Component::Tabs(_) => Some("tabs"),
            graphon_ui::Component::CheckBox(_) => Some("checkbox"),
            graphon_ui::Component::RadioButton(_) => Some("radio_button"),
            graphon_ui::Component::Slider(_) => Some("slider"),
            graphon_ui::Component::ScrollBar(_) => Some("scroll_bar"),
            graphon_ui::Component::ProgressBar(_) => Some("progress_bar"),
            graphon_ui::Component::Image(_) => Some("image"),
            _ => None,
        })
        .collect();
    let Some(comp) = rt.doc_mut().elements[idx].components.get_mut(ci) else {
        return false;
    };
    match comp {
        graphon_ui::Component::GlassPanel(p) => {
            ui.label("GlassPanel — динамический фон сцены");
            ui.horizontal(|ui| {
                ui.label("Тонировка");
                changed |= ui_color_edit(ui, themes, &mut p.tint);
            });
            for (name, value, max) in [
                ("Размытие", &mut p.blur_radius, 32.0),
                ("Преломление", &mut p.refraction_strength, 8.0),
                ("Скругление", &mut p.corner_radius, 500.0),
                ("Кромка", &mut p.border_width, 8.0),
                ("Яркость кромки", &mut p.border_opacity, 1.0),
            ] {
                ui.horizontal(|ui| {
                    ui.label(name);
                    changed |= ui
                        .add(egui::DragValue::new(value).speed(0.2).range(0.0..=max))
                        .changed();
                });
            }
        }
        graphon_ui::Component::Panel(p) => {
            ui.horizontal(|ui| {
                ui.label("Цвет");
                changed |= ui_color_edit(ui, themes, &mut p.color);
            });
            ui.horizontal(|ui| {
                ui.label("Скругление");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut p.corner_radius)
                            .speed(0.5)
                            .range(0.0..=500.0)
                            .suffix(" px"),
                    )
                    .changed();
            });
        }
        graphon_ui::Component::Text(t) => {
            ui.label("Текст");
            changed |= ui
                .add(
                    egui::TextEdit::multiline(&mut t.value)
                        .desired_width(f32::INFINITY)
                        .desired_rows(1),
                )
                .changed();
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_text_font", ci), &mut t.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Цвет");
                changed |= ui_color_edit(ui, themes, &mut t.color);
            });
            ui.horizontal(|ui| {
                ui.label("Выравнивание");
                egui::ComboBox::from_id_salt(("ui_text_align", ci))
                    .selected_text(format!("{:?}", t.align))
                    .show_ui(ui, |ui| {
                        for a in [
                            graphon_ui::TextAlign::Left,
                            graphon_ui::TextAlign::Center,
                            graphon_ui::TextAlign::Right,
                        ] {
                            if ui
                                .selectable_value(&mut t.align, a, format!("{a:?}"))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut t.wrap, "Перенос по ширине").changed();
            });
            ui.horizontal(|ui| {
                ui.label("Трекинг");
                changed |= ui
                    .add(egui::DragValue::new(&mut t.letter_spacing).speed(0.1))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Свечение");
                changed |= ui_color_edit(ui, themes, &mut t.glow);
                ui.weak("alpha 0 — выкл");
            });
        }
        graphon_ui::Component::Button(b) => {
            ui.horizontal(|ui| {
                ui.label("Подпись");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut b.text).desired_width(140.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut b.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_button_font", ci), &mut b.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            // Текстуры состояний (11-20, меню как в сталкере): пусто —
            // цветная заливка; цвета состояний затинтовывают текстуру.
            for (ti, (label, t)) in [
                ("Текстура", &mut b.image),
                ("Текстура нав.", &mut b.hover_image),
                ("Текстура наж.", &mut b.pressed_image),
            ]
            .into_iter()
            .enumerate()
            {
                ui.horizontal(|ui| {
                    ui.label(label);
                    if assets::asset_path_edit(
                        ui,
                        ("ui_button_texture", ci, ti),
                        &[crate::content_browser::AssetKind::Texture],
                        t,
                    ) {
                        *resources_dirty = true;
                        changed = true;
                    }
                });
            }
            ui.weak("путь от assets/ (png); пусто = заливка цветом");
            for (label, c) in [
                ("Обычный", &mut b.normal),
                ("Наведение", &mut b.hover),
                ("Нажатие", &mut b.pressed),
                ("Текст", &mut b.text_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
            ui.horizontal(|ui| {
                ui.label("Скругление");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut b.corner_radius)
                            .speed(0.5)
                            .range(0.0..=500.0)
                            .suffix(" px"),
                    )
                    .changed();
            });
        }
        graphon_ui::Component::ProgressBar(pb) => {
            ui.horizontal(|ui| {
                ui.label("Значение");
                changed |= ui
                    .add(egui::Slider::new(&mut pb.value, 0.0..=1.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Заполнение");
                changed |= ui_color_edit(ui, themes, &mut pb.fill);
            });
            ui.horizontal(|ui| {
                ui.label("Фон");
                changed |= ui_color_edit(ui, themes, &mut pb.back);
            });
        }
        graphon_ui::Component::CheckBox(cb) => {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut cb.checked, "Включён").changed();
            });
            ui.horizontal(|ui| {
                ui.label("Подпись");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut cb.text).desired_width(140.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut cb.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_checkbox_font", ci), &mut cb.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Бокс");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut cb.box_size)
                            .speed(0.5)
                            .range(4.0..=128.0),
                    )
                    .changed();
            });
            for (label, c) in [
                ("Обычный", &mut cb.normal),
                ("Наведение", &mut cb.hover),
                ("Галка", &mut cb.check),
                ("Текст", &mut cb.text_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::Slider(s) => {
            // Диапазон копируем до mutable-заёма value.
            let range = s.min..=s.max;
            ui.horizontal(|ui| {
                ui.label("Значение");
                changed |= ui.add(egui::Slider::new(&mut s.value, range)).changed();
            });
            ui.horizontal(|ui| {
                ui.label("Мин");
                changed |= ui
                    .add(egui::DragValue::new(&mut s.min).speed(0.01))
                    .changed();
                ui.label("Макс");
                changed |= ui
                    .add(egui::DragValue::new(&mut s.max).speed(0.01))
                    .changed();
                ui.label("Шаг");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut s.step)
                            .speed(0.01)
                            .range(0.0..=1e6),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Трек");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut s.track_height)
                            .speed(0.2)
                            .range(1.0..=64.0),
                    )
                    .changed();
                ui.label("Ручка");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut s.handle_size)
                            .speed(0.2)
                            .range(2.0..=128.0),
                    )
                    .changed();
            });
            for (label, c) in [
                ("Заполнение", &mut s.fill),
                ("Фон", &mut s.back),
                ("Ручка", &mut s.handle),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::ScrollView(sv) => {
            changed |= ui
                .checkbox(&mut sv.fit_parent_height, "Ограничить высоту")
                .on_hover_text("Уместить панель по высоте родителя и прокручивать содержимое")
                .changed();
            ui.horizontal(|ui| {
                ui.label("Скролл");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sv.scroll_x)
                            .speed(1.0)
                            .range(0.0..=1e6),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sv.scroll_y)
                            .speed(1.0)
                            .range(0.0..=1e6),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шаг колеса");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sv.wheel_step)
                            .speed(0.5)
                            .range(1.0..=512.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Полосы");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sv.bar_width)
                            .speed(0.5)
                            .range(0.0..=64.0),
                    )
                    .changed();
            });
            for (label, c) in [
                ("Трек полосы", &mut sv.bar_track),
                ("Ручка полосы", &mut sv.bar_handle),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::ListView(view) => {
            changed |= collection_view_fields(ui, &mut view.collection, collection_catalog);
            ui.horizontal(|ui| {
                ui.label("Высота строки");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.row_height)
                            .range(1.0..=1000.0)
                            .speed(1.0),
                    )
                    .changed();
                ui.label("Интервал");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.spacing)
                            .range(0.0..=1000.0)
                            .speed(1.0),
                    )
                    .changed();
            });
        }
        graphon_ui::Component::GridView(view) => {
            changed |= collection_view_fields(ui, &mut view.collection, collection_catalog);
            ui.horizontal(|ui| {
                ui.label("Колонки (0 = авто)");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.columns)
                            .range(0..=128)
                            .speed(1.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Ячейка");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.cell_width)
                            .range(1.0..=2000.0)
                            .speed(1.0),
                    )
                    .changed();
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.cell_height)
                            .range(1.0..=2000.0)
                            .speed(1.0),
                    )
                    .changed();
                ui.label("Интервал");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut view.spacing)
                            .range(0.0..=1000.0)
                            .speed(1.0),
                    )
                    .changed();
            });
        }
        graphon_ui::Component::RadioButton(r) => {
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut r.checked, "Включён").changed();
            });
            ui.horizontal(|ui| {
                ui.label("Подпись");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut r.text).desired_width(140.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Группа");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut r.group).desired_width(140.0))
                    .changed();
            });
            ui.weak("взаимоисключение в пределах группы");
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut r.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_radio_font", ci), &mut r.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Бокс");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut r.box_size)
                            .speed(0.5)
                            .range(4.0..=128.0),
                    )
                    .changed();
            });
            for (label, c) in [
                ("Обычный", &mut r.normal),
                ("Наведение", &mut r.hover),
                ("Точка", &mut r.check),
                ("Текст", &mut r.text_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::Tabs(t) => {
            let mut labels = t.labels.join("\n");
            // Многострочный редактор на своей строке (узкая боковая колонка).
            ui.label("Вкладки (по строке):");
            changed |= ui
                .add(
                    egui::TextEdit::multiline(&mut labels)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3),
                )
                .changed();
            if changed {
                t.labels = labels.lines().map(str::to_string).collect();
                if t.active >= t.labels.len() && !t.labels.is_empty() {
                    t.active = t.labels.len() - 1;
                }
            }
            ui.horizontal(|ui| {
                ui.label("Активная");
                let mut active = t.active as i64;
                if ui
                    .add(
                        egui::DragValue::new(&mut active)
                            .speed(0.1)
                            .range(0..=t.labels.len().saturating_sub(1) as i64),
                    )
                    .changed()
                {
                    t.active = active.max(0) as usize;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Полоса");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.header_height)
                            .speed(0.5)
                            .range(8.0..=128.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_tabs_font", ci), &mut t.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            for (label, c) in [
                ("Обычная", &mut t.normal),
                ("Наведение", &mut t.hover),
                ("Активная", &mut t.active_color),
                ("Текст", &mut t.text_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::TextInput(t) => {
            ui.horizontal(|ui| {
                ui.label("Значение");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut t.value).desired_width(160.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Плейсхолдер");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut t.placeholder).desired_width(140.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_input_font", ci), &mut t.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            for (label, c) in [
                ("Обычный", &mut t.normal),
                ("Наведение", &mut t.hover),
                ("Редактир.", &mut t.active),
                ("Текст", &mut t.text_color),
                ("Плейсхолдер", &mut t.placeholder_color),
                ("Каретка", &mut t.caret_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::Dropdown(d) => {
            let mut options = d.options.join(
                "
",
            );
            // Многострочный редактор на своей строке (узкая боковая колонка).
            ui.label("Варианты (по строке):");
            changed |= ui
                .add(
                    egui::TextEdit::multiline(&mut options)
                        .desired_width(f32::INFINITY)
                        .desired_rows(3),
                )
                .changed();
            if changed {
                d.options = options.lines().map(str::to_string).collect();
                if d.selected >= d.options.len() && !d.options.is_empty() {
                    d.selected = d.options.len() - 1;
                }
            }
            ui.horizontal(|ui| {
                ui.label("Выбран");
                let mut sel = d.selected as i64;
                if ui
                    .add(
                        egui::DragValue::new(&mut sel)
                            .speed(0.1)
                            .range(0..=d.options.len().saturating_sub(1) as i64),
                    )
                    .changed()
                {
                    d.selected = sel.max(0) as usize;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Строка");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut d.row_height)
                            .speed(0.5)
                            .range(8.0..=128.0),
                    )
                    .changed();
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut d.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_dropdown_font", ci), &mut d.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            for (label, c) in [
                ("Обычный", &mut d.normal),
                ("Наведение", &mut d.hover),
                ("Выбранный", &mut d.active),
                ("Текст", &mut d.text_color),
            ] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
        }
        graphon_ui::Component::Image(im) => {
            ui.horizontal(|ui| {
                ui.label("Текстура");
                if assets::asset_path_edit(
                    ui,
                    ("ui_image_texture", ci),
                    &[crate::content_browser::AssetKind::Texture],
                    &mut im.texture,
                ) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.weak("путь от assets/ (png): ui/icon.png");
            ui.horizontal(|ui| {
                ui.label("Тинт");
                changed |= ui_color_edit(ui, themes, &mut im.color);
            });
        }
        graphon_ui::Component::NineSlice(ns) => {
            ui.horizontal(|ui| {
                ui.label("Текстура");
                if assets::asset_path_edit(
                    ui,
                    ("ui_nine_texture", ci),
                    &[crate::content_browser::AssetKind::Texture],
                    &mut ns.texture,
                ) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.weak("путь от assets/ (png): ui/frame.png");
            ui.horizontal(|ui| {
                ui.label("Кромки");
                for v in &mut ns.insets {
                    changed |= ui
                        .add(egui::DragValue::new(v).speed(0.5).range(0.0..=512.0))
                        .changed();
                }
            });
            ui.horizontal(|ui| {
                ui.label("Тинт");
                changed |= ui_color_edit(ui, themes, &mut ns.color);
            });
        }
        graphon_ui::Component::LayoutBox(lb) => {
            ui.horizontal(|ui| {
                ui.label("Тип");
                egui::ComboBox::from_id_salt(("ui_lb_kind", ci))
                    .selected_text(format!("{:?}", lb.kind))
                    .show_ui(ui, |ui| {
                        for k in [
                            graphon_ui::LayoutKind::Vertical,
                            graphon_ui::LayoutKind::Horizontal,
                            graphon_ui::LayoutKind::Stack,
                            graphon_ui::LayoutKind::Grid,
                        ] {
                            if ui
                                .selectable_value(&mut lb.kind, k, format!("{k:?}"))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
            if lb.kind == graphon_ui::LayoutKind::Grid {
                // Поля Grid на своих строках (узкая колонка — ловушка №13).
                ui.horizontal(|ui| {
                    ui.label("Колонок (0 авто)");
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut lb.columns)
                                .speed(0.2)
                                .range(0..=64),
                        )
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("Высота строки");
                    let mut fixed = lb.row_height.unwrap_or(48.0);
                    if ui
                        .add(
                            egui::DragValue::new(&mut fixed)
                                .speed(0.5)
                                .range(1.0..=1024.0),
                        )
                        .changed()
                    {
                        lb.row_height = Some(fixed.max(1.0));
                        changed = true;
                    }
                    let mut auto = lb.row_height.is_none();
                    if ui.checkbox(&mut auto, "авто").changed() {
                        lb.row_height = if auto { None } else { Some(fixed.max(1.0)) };
                        changed = true;
                    }
                });
            }
            ui.horizontal(|ui| {
                ui.label("Отступы");
                for v in &mut lb.padding {
                    changed |= ui.add(egui::DragValue::new(v).speed(1.0)).changed();
                }
            });
            // Слайдер на своей строке (ловушка №13: в хвосте плотного ряда
            // схлопывается в ноль).
            ui.horizontal(|ui| {
                ui.label("Шаг");
                changed |= ui
                    .add(egui::DragValue::new(&mut lb.spacing).speed(0.5))
                    .changed();
            });
        }
        graphon_ui::Component::Tooltip(t) => {
            ui.horizontal(|ui| {
                ui.label("Текст");
                changed |= ui
                    .add(egui::TextEdit::singleline(&mut t.text).desired_width(f32::INFINITY))
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Задержка, мс");
                let mut d = t.delay_ms as i64;
                if ui
                    .add(egui::DragValue::new(&mut d).speed(10).range(0..=10000))
                    .changed()
                {
                    t.delay_ms = d.max(0) as u32;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_tooltip_font", ci), &mut t.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            for (label, c) in [("Фон", &mut t.bg), ("Текст", &mut t.text_color)] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
            ui.horizontal(|ui| {
                ui.label("Скругление");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.corner_radius)
                            .speed(0.5)
                            .range(0.0..=500.0)
                            .suffix(" px"),
                    )
                    .changed();
            });
            ui.weak("показ: hover/фокус элемента дольше задержки");
        }
        graphon_ui::Component::ScrollBar(sb) => {
            ui.horizontal(|ui| {
                ui.label("Значение");
                changed |= ui
                    .add(egui::Slider::new(&mut sb.value, 0.0..=1.0))
                    .changed();
            });
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut sb.vertical, "Вертикальная").changed();
            });
            ui.horizontal(|ui| {
                ui.label("Толщина");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sb.thickness)
                            .speed(0.2)
                            .range(2.0..=64.0),
                    )
                    .changed();
                ui.label("Шаг колеса");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut sb.wheel_step)
                            .speed(0.01)
                            .range(0.01..=0.5),
                    )
                    .changed();
            });
            for (label, c) in [("Трек", &mut sb.track), ("Ручка", &mut sb.handle)] {
                ui.horizontal(|ui| {
                    ui.label(label);
                    changed |= ui_color_edit(ui, themes, c);
                });
            }
            ui.weak("0..1: драг/клик, колесо, стрелки; Change до графа");
        }
        graphon_ui::Component::RichText(t) => {
            // Сегменты — по строке: «текст» + цвет. Список на своих строках
            // (узкая боковая колонка — ловушка №13 egui-layout-guard).
            let mut kill = None;
            let mut seg_changed = false;
            for (si, seg) in t.segments.iter_mut().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}.", si + 1));
                    changed |= ui
                        .add(egui::TextEdit::singleline(&mut seg.text).desired_width(f32::INFINITY))
                        .changed();
                });
                ui.horizontal(|ui| {
                    ui.label("    Цвет");
                    seg_changed |= ui_color_edit(ui, themes, &mut seg.color);
                    if si > 0 && ui.small_button("✕").clicked() {
                        kill = Some(si);
                    }
                });
            }
            changed |= seg_changed;
            if let Some(si) = kill {
                t.segments.remove(si);
                changed = true;
            }
            if ui.small_button("＋ сегмент").clicked() {
                t.segments.push(graphon_ui::RichSegment::default());
                changed = true;
            }
            ui.horizontal(|ui| {
                ui.label("Кегль");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut t.size)
                            .speed(0.5)
                            .range(4.0..=200.0),
                    )
                    .changed();
            });
            ui.horizontal(|ui| {
                ui.label("Шрифт");
                if assets::font_edit(ui, ("ui_rich_font", ci), &mut t.font, font_options) {
                    *resources_dirty = true;
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                ui.label("Выравнивание");
                egui::ComboBox::from_id_salt(("ui_rich_align", ci))
                    .selected_text(format!("{:?}", t.align))
                    .show_ui(ui, |ui| {
                        for a in [
                            graphon_ui::TextAlign::Left,
                            graphon_ui::TextAlign::Center,
                            graphon_ui::TextAlign::Right,
                        ] {
                            if ui
                                .selectable_value(&mut t.align, a, format!("{a:?}"))
                                .changed()
                            {
                                changed = true;
                            }
                        }
                    });
            });
        }
        graphon_ui::Component::Canvas(_) | graphon_ui::Component::ClipRect(_) => {
            ui.weak("параметров нет");
        }
        graphon_ui::Component::Style(binding) => {
            ui.weak("Style Core: привязки применяются в Play/Preview");
            ui.horizontal(|ui| {
                ui.label("Файл .gstyle");
                changed |= ui
                    .add(
                        egui::TextEdit::singleline(&mut binding.sheet)
                            .desired_width(185.0)
                            .hint_text("ui_styles/default.gstyle"),
                    )
                    .changed();
            });
            let mut classes = binding.classes.join(", ");
            ui.horizontal(|ui| {
                ui.label("Классы");
                if ui
                    .add(egui::TextEdit::singleline(&mut classes).desired_width(185.0))
                    .changed()
                {
                    binding.classes = classes
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect();
                    changed = true;
                }
            });
            ui.horizontal(|ui| {
                changed |= ui.checkbox(&mut binding.disabled, "Disabled").changed();
                changed |= ui.checkbox(&mut binding.selected, "Selected").changed();
            });
            for kind in &style_kinds {
                ui.label(format!("{} — варианты", kind));
                ui.horizontal(|ui| {
                    ui.label("Тип");
                    let mut variant = binding.variants.get(*kind).cloned().unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut variant)
                                .desired_width(135.0)
                                .hint_text("primary / secondary / danger"),
                        )
                        .changed()
                    {
                        if variant.trim().is_empty() {
                            binding.variants.remove(*kind);
                        } else {
                            binding
                                .variants
                                .insert((*kind).to_string(), variant.trim().to_string());
                        }
                        changed = true;
                    }
                });
                ui.horizontal(|ui| {
                    ui.label("Размер");
                    let mut size = binding
                        .size_variants
                        .get(*kind)
                        .cloned()
                        .unwrap_or_default();
                    if ui
                        .add(
                            egui::TextEdit::singleline(&mut size)
                                .desired_width(135.0)
                                .hint_text("small / medium / large"),
                        )
                        .changed()
                    {
                        if size.trim().is_empty() {
                            binding.size_variants.remove(*kind);
                        } else {
                            binding
                                .size_variants
                                .insert((*kind).to_string(), size.trim().to_string());
                        }
                        changed = true;
                    }
                });
            }
            ui.label(format!("Локальные overrides: {}", binding.overrides.len()));
            ui.weak("Названия вариантов должны совпадать с определениями в .gstyle.");
        }
        graphon_ui::Component::Fragment(f) => {
            // UI-фрагменты 11-20: путь .gui + значения объявленных
            // параметров (дефолты — в документе фрагмента; здесь
            // переопределения экземпляра).
            ui.horizontal(|ui| {
                ui.label("Фрагмент");
                changed |= assets::asset_path_edit(
                    ui,
                    ("ui_fragment_path", ci),
                    &[crate::content_browser::AssetKind::UiDocument],
                    &mut f.path,
                );
            });
            ui.weak("путь .gui от assets/: ui/fragments/panel.gui");
            if f.path.is_empty() {
                ui.weak("путь не задан — слот пустой контейнер");
                return changed;
            }
            let path = f.path.clone();
            if !frag_defs.contains_key(&path) {
                let root = crate::world::ui::ui_assets_root();
                let disk = root.join(path.strip_prefix("assets/").unwrap_or(&path));
                let loaded = std::fs::read_to_string(&disk)
                    .map_err(|e| format!("{e}"))
                    .and_then(|t| {
                        serde_yaml_ng::from_str::<graphon_ui::UiDocument>(&t)
                            .map_err(|e| format!("{e}"))
                    });
                if let Err(e) = &loaded {
                    ui.weak(format!("не прочитан: {e}"));
                }
                frag_defs.insert(path.clone(), loaded.ok());
            }
            let def = frag_defs.get(&path).and_then(|d| d.as_ref());
            let Some(def) = def else {
                return changed;
            };
            if def.params.is_empty() {
                ui.weak("фрагмент не объявляет параметров");
            } else {
                ui.weak("подстановка {имя} в строковых полях фрагмента");
            }
            for pi in 0..def.params.len() {
                let (pname, pdef) = (def.params[pi].name.clone(), def.params[pi].value.clone());
                let overridden = f.params.iter().any(|o| o.name == pname);
                ui.horizontal(|ui| {
                    ui.label(&pname);
                    let mut cur = f
                        .params
                        .iter()
                        .find(|o| o.name == pname)
                        .map(|o| o.value.clone())
                        .unwrap_or_else(|| pdef.clone());
                    let mut edited = false;
                    match &mut cur {
                        graphon_ui::UiValue::F32(v) => {
                            edited |= ui.add(egui::DragValue::new(v).speed(0.5)).changed();
                        }
                        graphon_ui::UiValue::Bool(v) => {
                            edited |= ui.checkbox(v, "").changed();
                        }
                        graphon_ui::UiValue::Str(v) => {
                            edited |= ui
                                .add(egui::TextEdit::singleline(v).desired_width(120.0))
                                .changed();
                        }
                        graphon_ui::UiValue::Color(c) => {
                            edited |= ui_color_edit(ui, themes, c);
                        }
                    }
                    if edited {
                        upsert_ui_param(&mut f.params, pname.clone(), cur);
                        changed = true;
                    }
                    if overridden
                        && ui
                            .small_button("↺")
                            .on_hover_text("Сбросить к дефолту фрагмента")
                            .clicked()
                    {
                        f.params.retain(|o| o.name != pname);
                        changed = true;
                    }
                });
            }
            // Переопределения, которых фрагмент не объявляет (опечатка?).
            let mut kill = None;
            for (oi, o) in f.params.iter().enumerate() {
                let known = def.params.iter().any(|p| p.name == o.name);
                if !known {
                    ui.horizontal(|ui| {
                        ui.weak(format!("«{}» не объявлен в фрагменте", o.name));
                        if ui.small_button("✕").clicked() {
                            kill = Some(oi);
                        }
                    });
                }
            }
            if let Some(oi) = kill {
                f.params.remove(oi);
                changed = true;
            }
        }
    }
    changed
}

/// Записать параметр слота: по имени — заменить или добавить.
fn upsert_ui_param(
    params: &mut Vec<graphon_ui::UiParam>,
    name: String,
    value: graphon_ui::UiValue,
) {
    match params.iter_mut().find(|o| o.name == name) {
        Some(o) => o.value = value,
        None => params.push(graphon_ui::UiParam { name, value }),
    }
}

#[cfg(test)]
mod style_authoring_tests {
    use super::*;

    #[test]
    fn snap_uses_design_pixels_and_can_be_disabled() {
        assert_eq!(snap_palette_pos([13.0, 27.0], 8.0), [16.0, 24.0]);
        assert_eq!(snap_palette_pos([13.0, 27.0], 0.0), [13.0, 27.0]);
        assert_eq!(snap_palette_pos([-13.0, -27.0], 8.0), [-16.0, -24.0]);
    }

    #[test]
    fn palette_parent_skips_selected_non_container_and_finds_canvas() {
        let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: root
    components:
      - canvas: {}
  - name: group
    parent: root
    components:
      - panel: {}
  - name: action
    parent: group
    components:
      - button: { text: Press }
"#,
        )
        .unwrap();
        assert_eq!(
            preferred_ui_parent(&doc, Some("action")).as_deref(),
            Some("group")
        );
        assert_eq!(
            preferred_ui_parent(&doc, Some("root")).as_deref(),
            Some("root")
        );
        assert_eq!(
            preferred_ui_parent(&doc, Some("missing")).as_deref(),
            Some("root")
        );
    }

    #[test]
    fn canvas_drop_uses_parent_local_offsets_and_attaches_one_style() {
        let doc: graphon_ui::UiDocument = serde_yaml_ng::from_str(
            r#"
version: 1
elements:
  - name: parent
    transform: { offsets: [400, 300, 800, 600] }
    components:
      - panel: {}
"#,
        )
        .unwrap();
        let mut rt = graphon_ui::UiRuntime::new(doc, graphon_ui::CosmicFonts::new());
        rt.set_viewport([1920.0, 1080.0]);
        let mut panel = PanelState::default();
        panel.runtime = Some(rt);
        let payload = PaletteDrag {
            tpl: KindTemplate::Button,
            sheet: "ui_styles/default.gstyle".into(),
            variant: Some("primary".into()),
            size: Some("large".into()),
        };
        drop_palette_item(&mut panel, &payload, Some("parent"), [500.0, 340.0]);
        let child = panel.selected.first().unwrap().clone();
        let rt = panel.runtime.as_ref().unwrap();
        let idx = rt.doc().find(&child).unwrap();
        let inserted = &rt.doc().elements[idx];
        assert_eq!(inserted.parent.as_deref(), Some("parent"));
        assert!(
            ((inserted.transform.offsets[0] + inserted.transform.offsets[2]) * 0.5 - 100.0).abs()
                < 0.01
        );
        assert!(
            ((inserted.transform.offsets[1] + inserted.transform.offsets[3]) * 0.5 - 40.0).abs()
                < 0.01
        );
        let styles: Vec<_> = inserted
            .components
            .iter()
            .filter_map(|component| {
                if let graphon_ui::Component::Style(style) = component {
                    Some(style)
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(styles.len(), 1);
        assert_eq!(styles[0].variants["button"], "primary");
        assert_eq!(styles[0].size_variants["button"], "large");
        let text = serde_yaml_ng::to_string(rt.doc()).unwrap();
        let read_back: graphon_ui::UiDocument = serde_yaml_ng::from_str(&text).unwrap();
        assert_eq!(read_back.elements[idx], *inserted);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Опорные подписи панели: берём снизу сгиба — дерево+инспектор с
    /// трансформой и добавлением компонента. Оба варианта окна (док и
    /// плавающее) — правило из скилла egui-layout-guard.
    #[test]
    fn ui_panel_visible_headless_both_variants() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            // Выделение — root canvas: инспектор показывает Трансформу.
            session.ui_panel.ensure_blank();
            session.ui_panel.selected = vec!["canvas".to_string()];

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 900.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            // Плавающее окно: первый прогон — sizing-пасс, пробуем второй.
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            for needle in [
                "Элементы",     // шапка дерева
                "Инспектор",    // шапка инспектора
                "Трансформа",   // секция трансформа (anchors/offsets)
                "Якорь min",    // хвост трансформы — нижние поля
                "＋ Компонент", // добавление компонента (самый низ)
                "Сохранить",    // шапка панели
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Выделенный элемент с компонентом: инспектор рисует редактор полей
    /// (превью состояний кнопки — цвета normal/hover/pressed). Плавающее
    /// окно (док 440 px упрётся в валик скролла — хвост под ним не рендерится
    /// по определению ScrollArea; правило из egui-layout-guard: полную длину
    /// проверяет высокий вариант).
    #[test]
    fn ui_panel_inspector_component_fields_visible() {
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.ui_editor_open = true;
        session.ui_editor_docked = false;
        session.ui_editing = Some(String::new());
        session.ui_panel.ensure_blank();
        add_element(
            &mut session.ui_panel,
            Some("canvas"),
            KindTemplate::Button,
            None,
        );
        let sel = session.ui_panel.selected.clone();
        assert_eq!(sel, vec!["button".to_string()]);

        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1200.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::show(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Первый прогон окна — sizing-пасс, пробуем второй.
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in [
            "Button",
            "Подпись",
            "Текстура",
            "Текстура нав.",
            "Текстура наж.",
            "Наведение",
            "Нажатие",
            "Скругление",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "поле «{needle}» пропало из инспектора: {texts:?}"
            );
        }

        // Этап 4.7: редакторы Image/NineSlice — самые длинные секции
        // инспектора (текстура + тинт / текстура + кромки + тинт). Хвост
        // «Кромки» — опора нижнего сгиба. Док — нижняя панель 440 px: хвост
        // под валиком по определению (паритет Этапа 2), полную длину гоняет
        // только плавающее окно — ему высокий persist-rect (ловушка №7).
        {
            let rt = session.ui_panel.runtime.as_mut().unwrap();
            let idx = rt.doc().find("button").unwrap();
            rt.doc_mut().elements[idx].components.extend([
                graphon_ui::Component::Image(graphon_ui::Image::default()),
                graphon_ui::Component::NineSlice(graphon_ui::NineSlice::default()),
            ]);
            rt.invalidate();
        }
        session.float_rects.insert(
            format!("{} — {}", crate::editor::WIN_UI, "новый"),
            [8.0, 8.0, 1100.0, 1300.0],
        );
        // Свой прогон: экран 1400 высотой, иначе окно упрётся в потолок
        // (ловушка №7 — окно клэмпится к screen_rect каждый кадр).
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::show(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in ["Image", "Текстура", "NineSlice", "Кромки"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "поле «{needle}» пропало из инспектора (4.7): {texts:?}"
            );
        }
    }

    /// Трекинг/свечение текста (11-19): хвост секции Text инспектора —
    /// «Трекинг» и «Свечение» ниже «Перенос по ширине». Док-вариант режет
    /// хвост под валиком инспектора (Трансформа съедает высоту) — там якорь
    /// верха секции, полную длину гоняет плавающее окно с высоким
    /// persist-rect (паритет стража Этапа 4.7).
    #[test]
    fn ui_panel_text_tracking_glow_visible_both_variants() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();
            add_element(
                &mut session.ui_panel,
                Some("canvas"),
                KindTemplate::Text,
                None,
            );
            session.float_rects.insert(
                format!("{} — {}", crate::editor::WIN_UI, "новый"),
                [8.0, 8.0, 1100.0, 1300.0],
            );

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1400.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            // Плавающее окно: первый прогон — sizing-пасс, пробуем второй.
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            let mut needles = vec!["Шрифт"];
            if !docked {
                // Хвост секции — ниже сгиба, док его не рендерит.
                needles.extend(["Перенос по ширине", "Трекинг", "Свечение"]);
            }
            for needle in needles {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "поле «{needle}» пропало из инспектора Text (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Скругление Panel (11-19): секция из двух строк (Цвет/Скругление) —
    /// влезает в оба варианта окна. Опоры: «Скругление» (новое поле) и
    /// «Цвет» из той же секции.
    #[test]
    fn ui_panel_panel_corner_radius_visible_both_variants() {
        assert_component_fields_visible(KindTemplate::Panel, &["Скругление", "Цвет"]);
    }

    #[test]
    fn ui_panel_scroll_height_visible_both_variants() {
        assert_component_fields_visible(KindTemplate::Scroll, &["Ограничить высоту", "Шаг колеса"]);
    }

    fn assert_component_fields_visible(kind: KindTemplate, labels: &[&str]) {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();
            add_element(&mut session.ui_panel, Some("canvas"), kind, None);

            if kind == KindTemplate::Scroll {
                session.float_rects.insert(
                    format!("{} — новый", crate::editor::WIN_UI),
                    [8.0, 8.0, 1100.0, 1300.0],
                );
            }
            let height = if kind == KindTemplate::Scroll {
                1400.0
            } else {
                900.0
            };
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, height),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            if !docked && kind == KindTemplate::Scroll {
                assert!(texts.iter().any(|text| text.contains("Ручка полосы")));
            }
            for &needle in labels {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "поле «{needle}» пропало из инспектора (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Волна 11-18: секции «Анимации» (превью) и «Выровнять» (мульти-выбор),
    /// snap-тогл «Сетка» в шапке и редакторы новых виджетов (ScrollView/
    /// RadioButton/Tabs). Плавающее окно, высокий экран (хвост под валиком
    /// дока не рендерится — правило egui-layout-guard).
    #[test]
    fn ui_panel_wave3_sections_visible() {
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.ui_editor_open = true;
        session.ui_editor_docked = false;
        session.ui_editing = Some(String::new());
        session.ui_panel.ensure_blank();
        // Два элемента для мульти-выделения (секция «Выровнять»).
        add_element(
            &mut session.ui_panel,
            Some("canvas"),
            KindTemplate::Panel,
            None,
        );
        let first = session.ui_panel.selected[0].clone();
        add_element(
            &mut session.ui_panel,
            Some("canvas"),
            KindTemplate::Panel,
            None,
        );
        let second = session.ui_panel.selected[0].clone();
        // Анимация в документе (секция «Анимации»).
        {
            let rt = session.ui_panel.runtime.as_mut().unwrap();
            rt.doc_mut().animations.push(graphon_ui::UiAnim {
                name: "fade".into(),
                duration: 1.0,
                tracks: Vec::new(),
                events: Vec::new(),
                mode: Default::default(),
            });
        }
        // Третий элемент — редакторы новых виджетов.
        add_element(
            &mut session.ui_panel,
            Some("canvas"),
            KindTemplate::Scroll,
            None,
        );
        let sv = session.ui_panel.selected[0].clone();
        {
            let rt = session.ui_panel.runtime.as_mut().unwrap();
            let idx = rt.doc().find(&sv).unwrap();
            rt.doc_mut().elements[idx].components.extend([
                graphon_ui::Component::RadioButton(graphon_ui::RadioButton::default()),
                graphon_ui::Component::Tabs(graphon_ui::Tabs::default()),
                graphon_ui::Component::TextInput(graphon_ui::TextInput::default()),
                graphon_ui::Component::Dropdown(graphon_ui::Dropdown::default()),
            ]);
            rt.invalidate();
        }
        // Мульти-выделение — ПОСЛЕ всех добавлений (add_element ставит
        // выделение на новый элемент): секция «Выровнять».
        session.ui_panel.selected = vec![first, second];
        // Инспектор с шестью компонентами и шрифтами длиннее 1800 — окно и экран выше.
        session.float_rects.insert(
            format!("{} — {}", crate::editor::WIN_UI, "новый"),
            [8.0, 8.0, 1100.0, 2600.0],
        );

        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 1400.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::show(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        // Первый прогон окна — sizing-пасс, пробуем второй.
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in [
            "Анимации",  // секция превью анимаций
            "fade",      // имя анимации в списке
            "Выровнять", // панель выравнивания (мульти-выбор)
            "Сетка",     // snap-тогл в шапке
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "подпись «{needle}» пропала из кадра волны 3 (мульти): {texts:?}"
            );
        }
        // Одиночное выделение — редакторы компонентов новых виджетов
        // (инспектор мульти-выделения показывает только счётчик).
        session.ui_panel.selected = vec![sv];
        // Первый прогон выше сохранил ужатый экраном rect; для полного
        // инспектора задаём высокий rect повторно перед новым Context.
        session.float_rects.insert(
            format!("{} — {}", crate::editor::WIN_UI, "новый"),
            [8.0, 8.0, 1100.0, 2600.0],
        );
        let ctx = egui::Context::default();
        ctx.all_styles_mut(|s| s.animation_time = 0.0);
        let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 2700.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::show(ui, world, session);
                });
            });
            full.textures_delta.clear();
            full.shapes
                .iter()
                .filter_map(|c| match &c.shape {
                    egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                    _ => None,
                })
                .collect()
        };
        let _ = run(&mut session, &mut world);
        let texts = run(&mut session, &mut world);
        for needle in [
            "Шаг колеса",           // редактор ScrollView
            "Группа",               // редактор RadioButton
            "Вкладки (по строке)",  // редактор Tabs
            "Плейсхолдер",          // редактор TextInput
            "Варианты (по строке)", // редактор Dropdown (хвост инспектора)
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "подпись «{needle}» пропала из кадра волны 3 (сингл): {texts:?}"
            );
        }
    }

    /// 2v волна 1 (канвас): палитра виджетов — полоса под шапкой. Оба
    /// варианта окна (док и плавающее) — правило из скилла egui-layout-guard.
    #[test]
    fn ui_panel_palette_visible_both_variants() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1200.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            // Плавающее окно: первый прогон — sizing-пасс, пробуем второй.
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            for needle in [
                "Palette",    // searchable widget palette heading
                "Containers", // expanded category
                "Контейнер",  // container in the first category
                "Правка",     // preview toggle
                "Превью",     // preview toggle
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
            // With a scrollable palette, categories below the expanded
            // Containers list are not guaranteed to be in the first viewport.
            // Filtering by category brings Controls into view and also checks
            // the palette's category search path.
            session.ui_panel.palette_search = "Controls".into();
            let filtered_texts = run(&mut session, &mut world);
            for needle in ["Controls", "Кнопка"] {
                assert!(
                    filtered_texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» не найдена при фильтре Controls (docked={docked}): {filtered_texts:?}"
                );
            }
        }
    }

    /// 2v волна 4 (мультидок): вкладки в шапке. Оба варианта окна.
    #[test]
    fn ui_panel_tabs_visible_both_variants() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            // Две вкладки: вторая активна (файла может не быть — загрузка
            // WARN'нет, но вкладка рисуется по rel).
            session.open_ui_doc("ui/hud.gui");
            session.open_ui_doc("ui/menu.gui");
            // Грязная метка активной вкладки (индикатор ●): loaded выставлен
            // вручную, чтобы swap на входе не унёс флаг в стэш.
            session.ui_panel.loaded = Some("ui/menu.gui".into());
            session.ui_panel.dirty = true;

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1200.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            for needle in [
                "hud.gui",    // неактивная вкладка
                "menu.gui ●", // активная вкладка с грязной меткой
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "вкладка «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// 2v волна 3 (таймлайн): bottom-панель с рулером/дорожками. Оба
    /// варианта окна; высокий кадр — панель отнимает высоту канваса,
    /// правая колонка ScrollArea должна показать весь хвост.
    #[test]
    fn ui_panel_timeline_visible_both_variants() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();
            session.ui_panel.timeline = true;
            // Анимация с треком и событием: рулер, дорожка, ＋ трек/событие.
            {
                let rt = session.ui_panel.runtime.as_mut().unwrap();
                rt.doc_mut().animations.push(graphon_ui::UiAnim {
                    name: "fade".into(),
                    duration: 1.5,
                    tracks: vec![graphon_ui::AnimTrack {
                        path: "canvas.transform.offsets.0".into(),
                        keys: vec![graphon_ui::AnimKey {
                            t: 0.0,
                            value: graphon_ui::AnimValue::F32(0.0),
                            ease: Default::default(),
                        }],
                    }],
                    events: vec![graphon_ui::AnimKeyEvent {
                        t: 0.5,
                        name: "hit".into(),
                    }],
                    mode: Default::default(),
                });
            }

            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1700.0, 1300.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            for needle in [
                "Таймлайн",                   // подпись панели (тулбар)
                "fade",                       // выбранная анимация (комбобокс)
                "длит",                       // длительность (тулбар)
                "canvas.transform.offsets.0", // подпись дорожки
                "события",                    // дорожка событий
                "＋ трек",                    // добавление трека
                "＋ событие",                 // добавление события
            ] {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "подпись «{needle}» пропала из кадра таймлайна (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Волна виджетов 11-19: редакторы Tooltip/ScrollBar/RichText в
    /// инспекторе. Оба варианта окна (док и плавающее) — правило из скилла
    /// egui-layout-guard; сегмент RichText проверяет кнопку добавления.
    #[test]
    fn ui_panel_wave1_widget_editors_visible() {
        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();
            add_element(
                &mut session.ui_panel,
                Some("canvas"),
                KindTemplate::Button,
                None,
            );
            {
                let rt = session.ui_panel.runtime.as_mut().unwrap();
                let sel = session.ui_panel.selected[0].clone();
                let idx = rt.doc().find(&sel).unwrap();
                rt.doc_mut().elements[idx].components.extend([
                    graphon_ui::Component::Tooltip(graphon_ui::Tooltip {
                        text: "подсказка".into(),
                        ..Default::default()
                    }),
                    graphon_ui::Component::ScrollBar(graphon_ui::ScrollBar::default()),
                    graphon_ui::Component::RichText(graphon_ui::RichText {
                        segments: vec![graphon_ui::RichSegment {
                            text: "сег".into(),
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                ]);
                rt.invalidate();
            }
            if !docked {
                session.float_rects.insert(
                    format!("{} — {}", crate::editor::WIN_UI, "новый"),
                    [8.0, 8.0, 1100.0, 1400.0],
                );
            }
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1400.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            // Плавающее окно: первый прогон — sizing-пасс, берём второй.
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            // Док-панель обрезает хвост инспектора валиком скролла (ловушка
            // egui-layout-guard) — в доке опоры только из начала списка,
            // полную длину проверяет высокий плавающий вариант (прецедент
            // wave3_sections_visible). Шапка (Safe area / превью-разрешение)
            // видна в обоих вариантах — опоры волны 2 добавлены в оба.
            let needles: &[&str] = if docked {
                &["Button", "Подпись", "Safe area", "1920×1080"]
            } else {
                &[
                    "Tooltip",      // заголовок секции
                    "Задержка",     // поле тултипа
                    "Скругление",   // скругление фона тултипа (последняя строка секции)
                    "ScrollBar",    // заголовок секции
                    "Вертикальная", // ориентация полосы
                    "RichText",     // заголовок секции
                    "＋ сегмент",   // добавление сегмента
                    "Safe area",    // тогл оверлея (волна 2)
                    "1920×1080",    // выбранное превью-разрешение (волна 2)
                ]
            };
            for needle in needles {
                assert!(
                    texts.iter().any(|t| t.contains(*needle)),
                    "поле «{needle}» пропало из инспектора (волна 11-19, docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// UI-фрагменты 11-20: редактор слота (путь + объявленные параметры) и
    /// секция «Параметры фрагмента» документа. Оба варианта окна — правило
    /// из скилла egui-layout-guard. Фрагмент-фикстура пишется на диск
    /// (редактор читает его из assets) и удаляется гардом даже при панике.
    #[test]
    fn ui_panel_fragment_editor_visible_both_variants() {
        /// Удаление фикстуры при выходе из теста (в т.ч. после паники).
        struct Cleanup(std::path::PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_file(&self.0);
            }
        }
        let frag_rel = "ui/__frag_guard_tmp.gui";
        let frag_path = crate::world::ui::ui_assets_root().join(frag_rel);
        let _cleanup = Cleanup(frag_path.clone());
        std::fs::create_dir_all(frag_path.parent().unwrap()).unwrap();
        std::fs::write(
            &frag_path,
            r#"
version: 1
params:
  - { name: caption, value: "Начать" }
  - { name: width, value: 120 }
elements:
  - name: t
    components:
      - text: { value: "{caption}" }
"#,
        )
        .unwrap();

        for docked in [true, false] {
            let mut session = crate::editor::test_session();
            let mut world = World::new();
            session.ui_editor_open = true;
            session.ui_editor_docked = docked;
            session.ui_editing = Some(String::new());
            session.ui_panel.ensure_blank();
            add_element(
                &mut session.ui_panel,
                Some("canvas"),
                KindTemplate::Panel,
                None,
            );
            {
                let rt = session.ui_panel.runtime.as_mut().unwrap();
                let sel = session.ui_panel.selected[0].clone();
                let idx = rt.doc().find(&sel).unwrap();
                rt.doc_mut().elements[idx]
                    .components
                    .push(graphon_ui::Component::Fragment(graphon_ui::Fragment {
                        path: frag_rel.to_string(),
                        params: Vec::new(),
                    }));
                // Параметр открытого документа — для секции «Параметры фрагмента».
                rt.doc_mut().params.push(graphon_ui::UiParam {
                    name: "doc_param".into(),
                    value: graphon_ui::UiValue::F32(1.0),
                });
                rt.invalidate();
            }
            if !docked {
                session.float_rects.insert(
                    format!("{} — {}", crate::editor::WIN_UI, "новый"),
                    [8.0, 8.0, 1100.0, 1400.0],
                );
            }
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let run = |session: &mut EditorSession, world: &mut World| -> Vec<String> {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1400.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::show(ui, world, session);
                        }
                    });
                });
                full.textures_delta.clear();
                full.shapes
                    .iter()
                    .filter_map(|c| match &c.shape {
                        egui::epaint::Shape::Text(t) => Some(t.galley.job.text.clone()),
                        _ => None,
                    })
                    .collect()
            };
            let mut texts = run(&mut session, &mut world);
            if !docked {
                texts = run(&mut session, &mut world);
            }
            // Опоры: заголовок секции слота, имя объявленного параметра,
            // секция параметров документа с её кнопкой добавления и
            // именем параметра документа. Док-вариант обрезает хвост
            // инспектора валиком скролла (прецедент wave1) — там опоры из
            // видимой части, полный набор проверяет высокий плавающий.
            let needles: &[&str] = if docked {
                &["Fragment", "ui/__frag_guard_tmp.gui"]
            } else {
                &[
                    "Fragment",            // заголовок секции компонента
                    "Фрагмент",            // подпись поля пути
                    "caption",             // объявленный параметр фрагмента
                    "Параметры фрагмента", // секция документа
                    "＋ параметр",         // добавление параметра документа
                    "doc_param",           // параметр документа
                ]
            };
            for needle in needles {
                assert!(
                    texts.iter().any(|t| t.contains(*needle)),
                    "опора «{needle}» пропала из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Волна 2 (resize-гизмо): математика ресайза — края тянут свои offsets,
    /// anchors не трогаются, зажим минимального размера 1 px.
    #[test]
    fn resize_offsets_edges_and_clamps() {
        let s = [10.0f32, 20.0, 110.0, 80.0];
        // Правый край: offsets[2] += dx.
        assert_eq!(
            resize_offsets(s, ResizeHandle::Right, 15.0, 0.0),
            [10.0, 20.0, 125.0, 80.0]
        );
        // Левый: offsets[0] += dx.
        assert_eq!(
            resize_offsets(s, ResizeHandle::Left, -5.0, 0.0),
            [5.0, 20.0, 110.0, 80.0]
        );
        // Низ: offsets[3] += dy.
        assert_eq!(
            resize_offsets(s, ResizeHandle::Bottom, 0.0, 10.0),
            [10.0, 20.0, 110.0, 90.0]
        );
        // Верх: offsets[1] += dy.
        assert_eq!(
            resize_offsets(s, ResizeHandle::Top, 0.0, -8.0),
            [10.0, 12.0, 110.0, 80.0]
        );
        // Угол: оба края разом.
        assert_eq!(
            resize_offsets(s, ResizeHandle::BottomRight, 20.0, 5.0),
            [10.0, 20.0, 130.0, 85.0]
        );
        // Зажим минимума: левый край не перепрыгивает правый (w >= 1).
        assert_eq!(
            resize_offsets(s, ResizeHandle::Left, 500.0, 0.0),
            [109.0, 20.0, 110.0, 80.0]
        );
        assert_eq!(
            resize_offsets(s, ResizeHandle::Top, 0.0, 500.0),
            [10.0, 79.0, 110.0, 80.0]
        );
        // Дельта 0 — offsets без изменений.
        assert_eq!(resize_offsets(s, ResizeHandle::TopLeft, 0.0, 0.0), s);
    }

    /// Хит-зоны ручек: углы и середины краёв по экранному rect'у.
    #[test]
    fn handle_hit_zones() {
        let r = egui::Rect::from_min_size(egui::pos2(100.0, 100.0), egui::vec2(200.0, 80.0));
        assert_eq!(
            handle_at(r, egui::pos2(100.0, 100.0)),
            Some(ResizeHandle::TopLeft)
        );
        assert_eq!(
            handle_at(r, egui::pos2(300.0, 180.0)),
            Some(ResizeHandle::BottomRight)
        );
        assert_eq!(
            handle_at(r, egui::pos2(300.0, 140.0)),
            Some(ResizeHandle::Right)
        );
        assert_eq!(
            handle_at(r, egui::pos2(200.0, 100.0)),
            Some(ResizeHandle::Top)
        );
        assert_eq!(
            handle_at(r, egui::pos2(100.0, 180.0)),
            Some(ResizeHandle::BottomLeft)
        );
        // Мимо ручек (внутри rect, но не у края).
        assert_eq!(handle_at(r, egui::pos2(200.0, 140.0)), None);
        assert_eq!(handle_at(r, egui::pos2(400.0, 140.0)), None);
        // Всего 8 зон.
        assert_eq!(handle_rects(r).len(), 8);
    }
}
