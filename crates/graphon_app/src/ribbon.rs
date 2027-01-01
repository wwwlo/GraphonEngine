//! Ribbon-лента верхней панели (этапы 1–4: скелет → команды → поведение →
//! painter-иконки).
//!
//! Замена связке «меню + тулбар» по варианту 04 макета редизайна
//! (_research/node_ui/menu_toolbar_variants.html): табы смысловых разделов
//! редактора + лента крупных подписанных команд. Этап 2 перенёс команды
//! из тулбара (этап 28), контекст-меню вьюпорта (menus.rs), главного окна
//! (windows.rs) и хоткеев; этап 3 — коллапс (Ctrl+F1, persist), Esc,
//! привязка с выбором цели, сброс вида камеры, тогл HUD; этап 4 заменил
//! текстовые глифы на painter-иконки (ribbon_icons.rs).
//!
//! Табы: «Файл» (сцена/импорт), «Создать» (примитивы/сущности), «Редакти-
//! рование» (история/буфер/гизмо/иерархия), «Вид» (debug/сетка/оверлеи/
//! камера), «Игра» (симуляция/HUD), «Качество» (тени/пост).
//!
//! Расположение: первой среди панелей кадра (frame.rs) — резервирует
//! верхнюю полосу до доков. Старый тулбар (этап 28) удалён на этапе 5:
//! его «＋ Создать», debug-ComboBox и ▶ Играть переехали на табы ленты,
//! постоянный кластер ▶/💾 — в строку табов. Rect ленты уходит в гейт
//! мыши ui_rects; открытый попап растягивает его до низа экрана (приём
//! menu_open бывшего тулбара) — сам попап рисуется Area из frame.rs
//! ПОСЛЕ всех панелей (egui-layout-guard, ловушка 4).
//!
//! Рамлесс (кастомный кэпшен): при окне без рамки ОС остаток строки табов
//! отдаётся caption.rs (драг окна, имя сцены, min/max/close) — флаг chrome
//! в ribbon_ui; включается в main.rs, пока не задан window.native_frame.

use crate::editor::{EditorSession, GizmoMode, SnapMode};
use crate::editor_settings::SceneCameraPrefs;
use crate::ribbon_icons::{paint as paint_rib_icon, RibIcon};
use crate::theme;
use crate::world::World;

/// Высота строки табов (как у прежнего тулбара).
const TAB_ROW_H: f32 = 30.0;
/// Высота тела ленты в развёрнутом виде (группа: мишень + подпись).
const BODY_H: f32 = 72.0;
/// Ширина мишени пункта: запас под 10-px подписи (Фиттс — крупные цели).
const ITEM_W: f32 = 58.0;
/// Высота мишени: иконка сверху, подпись снизу.
const ITEM_H: f32 = 38.0;
/// Радиус подсветки мишени под курсором.
const ITEM_RADIUS: f32 = 6.0;
/// Общий суффикс блокировки в Play.
const BLOCK_PLAY: &str = "недоступно в игровом режиме";

/// Пункты группы «Примитивы»: (подпись, ключ меша; расшифровка в
/// `scene::resolve_mesh`). Переехали из удалённого toolbar.rs (этап 5) —
/// единственный потребитель, контекст-меню вьюпорта дублирует список
/// своими строками.
const PRIMITIVES: [(&str, &str); 6] = [
    ("Куб", "cube"),
    ("Сфера", "sphere"),
    ("Плоскость", "plane"),
    ("Цилиндр", "cylinder"),
    ("Конус", "cone"),
    ("Тор", "torus"),
];

/// Процедурные звуки: (подпись, ключ буфера; регистрация в
/// graphon_audio::tone). Тоже из toolbar.rs.
const SOUNDS: [(&str, &str); 3] = [
    ("Пинг", "procedural:ping"),
    ("Гул", "procedural:hum"),
    ("Шум", "procedural:noise"),
];

/// Список префабов: .gesp в assets/prefabs (rel-пути, отсортированы).
/// Папки нет — пустой список. Из toolbar.rs.
fn list_prefabs() -> Vec<String> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir("assets/prefabs") else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().is_some_and(|e| e == "gesp") {
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                out.push(format!("assets/prefabs/{name}"));
            }
        }
    }
    out.sort();
    out
}

/// Все сцены проекта: .ges под assets/ рекурсивно, rel-пути от assets/
/// (тот же корень, что у Content Browser, — формат путей кликабелен для
/// load_scene_from). Переключатель сцен ленты (мультисценность) и
/// пикер сцен окна «Проект» (ПР5).
pub(crate) fn list_scenes() -> Vec<String> {
    list_scenes_under(crate::content_browser::ROOT)
}

/// Ядро list_scenes с явным корнем: тесты сканируют assets репозитория
/// (CWD тестов — crates/graphon_app, относительного assets/ там нет).
fn list_scenes_under(root: &str) -> Vec<String> {
    fn walk(dir: &std::path::Path, rel: &str, out: &mut Vec<String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            let child_rel = if rel.is_empty() {
                name
            } else {
                format!("{rel}/{name}")
            };
            if path.is_dir() {
                walk(&path, &child_rel, out);
            } else if path.extension().is_some_and(|e| e == "ges") {
                out.push(child_rel);
            }
        }
    }
    let mut out = Vec::new();
    walk(std::path::Path::new(root), "", &mut out);
    out.sort();
    out
}

/// Таб ленты: смысловой раздел редактора (IA плана редизайна).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum RibbonTab {
    /// Сцена: новая/открыть/сохранить, импорт.
    File,
    /// Спавн примитивов и сущностей — самый частый раздел, таб по умолчанию.
    #[default]
    Create,
    /// История, буфер обмена, гизмо, иерархия.
    Edit,
    /// Debug-виды, сетка, оверлеи, камера.
    View,
    /// Запуск/пауза/стоп симуляции, HUD.
    Game,
    /// Тени, каскады, пост-эффекты.
    Quality,
}

impl RibbonTab {
    /// Порядок табов слева направо.
    pub const ALL: [RibbonTab; 6] = [
        RibbonTab::File,
        RibbonTab::Create,
        RibbonTab::Edit,
        RibbonTab::View,
        RibbonTab::Game,
        RibbonTab::Quality,
    ];

    /// Подпись вкладки.
    pub fn name(self) -> &'static str {
        match self {
            RibbonTab::File => "Файл",
            RibbonTab::Create => "Создать",
            RibbonTab::Edit => "Редактирование",
            RibbonTab::View => "Вид",
            RibbonTab::Game => "Игра",
            RibbonTab::Quality => "Качество",
        }
    }

    /// Ключ для UiPrefs (persist collapsed + активный таб между запусками).
    pub fn key(self) -> &'static str {
        match self {
            RibbonTab::File => "file",
            RibbonTab::Create => "create",
            RibbonTab::Edit => "edit",
            RibbonTab::View => "view",
            RibbonTab::Game => "game",
            RibbonTab::Quality => "quality",
        }
    }

    /// Таб по ключу из настроек; неизвестный/пустой — таб по умолчанию.
    pub fn from_key(key: &str) -> Self {
        match key {
            "file" => RibbonTab::File,
            "edit" => RibbonTab::Edit,
            "view" => RibbonTab::View,
            "game" => RibbonTab::Game,
            "quality" => RibbonTab::Quality,
            _ => RibbonTab::Create,
        }
    }
}

/// Открытый попап ленты (Area рисует frame.rs после всех панелей).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RibbonPopup {
    /// Меню кнопки «Играть»: стартовая сцена, продолжение сейва,
    /// пауза/шаг/стоп, сборка и запуск.
    Play,
    /// Свет: точечный/прожектор.
    Light,
    /// Физические тела/коллайдеры/trigger volume.
    Physics,
    /// Gameplay-пресеты, которые уже имеют runtime-реализацию.
    Gameplay,
    /// NavMesh authoring: source geometry + окно bake.
    Navigation,
    /// Окружение: вода, scatter, локальные объёмы и reflection probe.
    Environment,
    /// VFX: частицы, декали и локальные атмосферные эффекты.
    Vfx,
    /// Cinematics: камера, target и Sequence editor.
    Cinematic,
    /// Звук: процедурные буферы.
    Sound,
    /// Префабы из assets/prefabs.
    Prefab,
    /// Сцены проекта: все .ges под assets/ (переключатель мультисценности).
    Scenes,
    /// Проект (ПР4): параметры проекта, игра из стартовой сцены.
    Project,
    /// Недавние сцены.
    Recent,
    /// История undo с прыжком к метке.
    History,
    /// Закладки ракурса камеры (переход, как хоткей 1..9).
    Bookmarks,
}

/// Состояние ленты между кадрами (в EditorSession).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RibbonState {
    /// Активный таб.
    pub tab: RibbonTab,
    /// Свёрнута в строку табов (кнопка справа или повторный клик по табу).
    pub collapsed: bool,
    /// Открытый попап (None — нет).
    pub popup: Option<RibbonPopup>,
    /// Якорь попапа: низ центра вызвавшего пункта.
    pub popup_anchor: egui::Pos2,
    /// Кадр открытия попапа: клик, открывший его, не должен же его
    /// закрывать (проверка «мимо» стартует со следующего кадра).
    pub popup_just_opened: bool,
}

impl Default for RibbonState {
    fn default() -> Self {
        Self {
            tab: RibbonTab::default(),
            collapsed: false,
            popup: None,
            popup_anchor: egui::Pos2::ZERO,
            popup_just_opened: false,
        }
    }
}

/// Кнопка сворачивания/разворачивания ленты у правого края строки табов —
/// и при нативной рамке (сама правый блок строки), и внутри кастомного
/// кэпшена рамлесс-окна (caption.rs).
pub(crate) fn collapse_btn(ui: &mut egui::Ui, session: &mut EditorSession) {
    let label = if session.ribbon.collapsed {
        "▼ Развернуть"
    } else {
        "▲ Свернуть"
    };
    if ui
        .add(egui::Button::new(egui::RichText::new(label).weak()).frame(false))
        .on_hover_text("Лента: строка табов ↔ полная · Ctrl+F1 — горячая клавиша")
        .clicked()
    {
        session.ribbon.collapsed = !session.ribbon.collapsed;
        session.ribbon.popup = None;
    }
}

/// Лента: строка табов + (если не свёрнута) тело активного таба.
/// Возвращает объединённый rect панелей — для гейта мыши ui_rects;
/// открытый попап растягивает его до низа экрана (как menu_open тулбара).
pub fn ribbon_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    chrome: bool,
) -> Option<egui::Rect> {
    let tabs_resp = egui::Panel::top("ribbon_tabs")
        .resizable(false)
        .exact_size(TAB_ROW_H)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.horizontal(|ui| {
                for tab in RibbonTab::ALL {
                    let active = session.ribbon.tab == tab;
                    let btn = egui::Button::new(egui::RichText::new(tab.name()).strong().color(
                        if active {
                            theme::ACCENT
                        } else {
                            theme::TEXT_STRONG
                        },
                    ))
                    .fill(if active {
                        theme::ACCENT_FILL
                    } else {
                        egui::Color32::TRANSPARENT
                    })
                    .frame(false);
                    if ui
                        .add(btn)
                        .on_hover_text("Переключить раздел · повторный клик — свернуть ленту")
                        .clicked()
                    {
                        if active {
                            session.ribbon.collapsed = !session.ribbon.collapsed;
                        } else {
                            session.ribbon.tab = tab;
                            session.ribbon.collapsed = false;
                            session.ribbon.popup = None;
                        }
                        if session.ribbon.collapsed {
                            session.ribbon.popup = None;
                        }
                    }
                }
                // Визуальный разрыв между табами и постоянным кластером.
                ui.add_space(14.0);
                // Постоянный кластер игрового редактора: ▶ и 💾 видны на
                // любом табе. Дублирование табов «Игра»/«Файл» намеренно —
                // самые частые действия не должны требовать переключения
                // раздела (как play-controls у края в Unity).
                let play_label = if world.playing {
                    "⏹ Стоп"
                } else {
                    "▶ Играть"
                };
                let play_btn = egui::Button::new(egui::RichText::new(play_label).strong()).fill(
                    if world.playing {
                        theme::STOP_FILL
                    } else {
                        egui::Color32::TRANSPARENT
                    },
                );
                if ui
                    .add(play_btn)
                    .on_hover_text(if world.playing {
                        "Выйти из игрового режима (Esc): мир откатится"
                    } else {
                        "Игровой режим (F5): сцена тикает как игра; Esc — выход"
                    })
                    .clicked()
                {
                    session.toggle_play(world);
                }
                // Выпадающее меню Play: стартовая сцена, продолжение сейва,
                // пауза/шаг/стоп, сборка+запуск (модель — «проект▾»).
                let play_more = ui.add(egui::Button::new("▾")).on_hover_text(
                    "Действия Play: стартовая сцена, продолжение сейва, \
                     пауза/шаг/стоп, сборка и запуск",
                );
                if play_more.clicked() {
                    toggle_popup(session, RibbonPopup::Play, play_more.rect);
                }
                let save_enabled = !world.playing;
                if ui
                    .add_enabled(save_enabled, egui::Button::new("💾 Сохранить"))
                    .on_hover_text(if save_enabled {
                        "Сохранить сцену (Ctrl+S)"
                    } else {
                        "Сохранить сцену (Ctrl+S)\n\n(недоступно в игровом режиме)"
                    })
                    .clicked()
                {
                    session.save_scene(world);
                }
                if chrome {
                    // Рамлесс: остаток строки — кастомный кэпшен (драг окна,
                    // имя сцены, кнопки min/max/close; сворачивание ленты
                    // живёт в его правом блоке).
                    crate::caption::caption_strip_ui(ui, world, session);
                } else {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        collapse_btn(ui, session);
                    });
                }
            });
        });

    let mut rect = tabs_resp.response.rect;
    if session.ribbon.collapsed {
        return Some(rect);
    }

    let tab = session.ribbon.tab;
    let body_resp = egui::Panel::top("ribbon_body")
        .resizable(false)
        .exact_size(BODY_H)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.horizontal(|ui| match tab {
                RibbonTab::File => tab_file(ui, world, session),
                RibbonTab::Create => tab_create(ui, world, session),
                RibbonTab::Edit => tab_edit(ui, world, session),
                RibbonTab::View => tab_view(ui, world, session),
                RibbonTab::Game => tab_game(ui, world, session),
                RibbonTab::Quality => tab_quality(ui, world, session),
            });
        });
    rect = rect.union(body_resp.response.rect);
    // Открытый попап живёт Area ниже панелей — клики по нему должны гейтиться
    // (приём menu_open тулбара): растягиваем rect ленты до низа экрана.
    if session.ribbon.popup.is_some() {
        let screen = body_resp.response.ctx.viewport_rect();
        rect = egui::Rect::from_min_size(
            rect.left_top(),
            egui::vec2(rect.width(), (screen.bottom() - rect.top()).max(0.0)),
        );
    }
    Some(rect)
}

/// Точка прицела спавна (центр вьюпорта) — как в тулбаре (этап 28).
fn spawn_center(session: &EditorSession) -> ((f32, f32), (u32, u32)) {
    let (vw, vh) = session.browser.win_px;
    (
        (vw.max(2.0) * 0.5, vh.max(2.0) * 0.5),
        (vw.max(1.0) as u32, vh.max(1.0) as u32),
    )
}

/// Тултип с причиной блокировки (фидбег вместо молчаливого не-клика).
fn tip_for(enabled: bool, tip: &str, blocked: &str) -> String {
    if enabled {
        tip.to_string()
    } else {
        format!("{tip}\n\n({blocked})")
    }
}

/// Переключение попапа: повторный клик по тому же пункту закрывает.
/// Открытие помечает popup_just_opened — открывший клик не считается
/// «мимо» в этом же кадре (см. ribbon_popup_ui).
fn toggle_popup(session: &mut EditorSession, popup: RibbonPopup, anchor: egui::Rect) {
    if session.ribbon.popup == Some(popup) {
        session.ribbon.popup = None;
        session.ribbon.popup_just_opened = false;
    } else {
        session.ribbon.popup = Some(popup);
        session.ribbon.popup_anchor = anchor.center_bottom();
        session.ribbon.popup_just_opened = true;
    }
}

/// Подписи слотов закладок для попапа ленты: App кладёт снапшот в
/// session.bookmark_slots перед кадром (лента App-агностична). Короткая
/// суть ракурса — режим камеры и его главная величина.
pub fn bookmark_labels(slots: Option<&[Option<SceneCameraPrefs>; 9]>) -> [Option<String>; 9] {
    let mut out: [Option<String>; 9] = Default::default();
    let Some(slots) = slots else {
        return out;
    };
    for (i, s) in slots.iter().enumerate() {
        out[i] = s.as_ref().map(|p| {
            if p.free_cam {
                format!("своб. ({:.0}; {:.0}; {:.0})", p.pos[0], p.pos[1], p.pos[2])
            } else {
                format!("орбита r{:.0} h{:.0}", p.orbit_radius, p.orbit_height)
            }
        });
    }
    out
}

// ─── Таб «Файл» ────────────────────────────────────────────────────────────

fn tab_file(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let editable = !world.playing;
    rib_group(ui, "Проект", |ui| {
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::New,
            "новая",
            &tip_for(
                editable,
                "Новая пустая сцена (Ctrl+N): история и путь сброшены",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.new_scene(world);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Open,
            "открыть",
            &tip_for(
                editable,
                "Загрузить сцену по пути из поля «Файл» окна «GraphonEngine»",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.load_scene(world);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Open,
            "добавочно",
            &tip_for(
                editable,
                "Открыть сцену добавочно (Ctrl+Shift+O): присоединить к миру, не закрывая открытые",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.browse_and_load_additive(world);
        }
        let scenes_btn = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Scenes),
            RibIcon::Open,
            "сцена▾",
            &tip_for(
                editable,
                "Все сцены проекта (.ges под assets/): переключение одной открытой сцены",
                BLOCK_PLAY,
            ),
        );
        if scenes_btn.clicked() {
            toggle_popup(session, RibbonPopup::Scenes, scenes_btn.rect);
        }
        let recent_enabled = editable && !session.recent_scenes.is_empty();
        let recent_tip = if session.recent_scenes.is_empty() {
            "Недавние сцены (список пуст — открывайте сцены, Ctrl+O)"
        } else {
            "Недавние сцены…"
        };
        let r = rib_item(
            ui,
            recent_enabled,
            session.ribbon.popup == Some(RibbonPopup::Recent),
            RibIcon::Recent,
            "недавние▾",
            &tip_for(recent_enabled, recent_tip, BLOCK_PLAY),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Recent, r.rect);
        }
        if rib_item(
            ui,
            true,
            false,
            RibIcon::Save,
            "сохранить",
            "Сохранить сцену (Ctrl+S) — в Play сама команда блокирует запись",
        )
        .clicked()
        {
            session.save_scene(world);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::SaveAs,
            "как…",
            &tip_for(editable, "Сохранить сцену как…", BLOCK_PLAY),
        )
        .clicked()
        {
            session.save_scene_as(world);
        }
    });
    rib_group(ui, "Импорт", |ui| {
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Import,
            "меш…",
            &tip_for(
                editable,
                "Импорт glTF/GLB/.blend в assets (тот же диалог, что в браузере)",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            crate::content_browser::import_dialog(world, session);
        }
    });
    rib_group(ui, "Редактор", |ui| {
        if rib_item(
            ui,
            true,
            session.settings_open,
            RibIcon::Gear,
            "настройки",
            "Окно настроек редактора: рамка окна ОС, вьюпорт, панели, каскады теней",
        )
        .clicked()
        {
            session.settings_open = true;
        }
    });
    rib_group(ui, "Сборка", |ui| {
        let building = session
            .build
            .lock()
            .map(|m| m.is_running())
            .unwrap_or(false);
        if rib_item(
            ui,
            !building,
            false,
            RibIcon::Save,
            "собрать",
            "Собрать игру: данные (runtime-форматы ассетов) + плеер (cargo, фоном). \
             Прогресс и отмена — в окне «Проект» → «Сборка», ход — в консоли (`)",
        )
        .clicked()
        {
            crate::build::job::start(session, world, false);
        }
        if rib_item(
            ui,
            !building,
            false,
            RibIcon::Play,
            "собрать ▷",
            "Собрать игру и запустить её из папки сборки",
        )
        .clicked()
        {
            crate::build::job::start(session, world, true);
        }
        let out = std::path::Path::new(crate::asset_ids::ASSETS_ROOT)
            .parent()
            .unwrap_or_else(|| std::path::Path::new("."))
            .join(world.project.build.output_dir());
        if rib_item(
            ui,
            true,
            false,
            RibIcon::Open,
            "папка",
            &format!("Открыть папку сборки в проводнике ({})", out.display()),
        )
        .clicked()
        {
            if let Err(e) = std::process::Command::new("explorer").arg(&out).spawn() {
                log::warn!("папка сборки {}: {e}", out.display());
            }
        }
    });
}

// ─── Таб «Создать» ─────────────────────────────────────────────────────────

fn tab_create(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let editable = !world.playing;
    let (at, _viewport) = spawn_center(session);
    rib_group(ui, "Примитивы", |ui| {
        for (label, key) in PRIMITIVES {
            if rib_item(
                ui,
                editable,
                false,
                primitive_icon(key),
                label,
                &tip_for(
                    editable,
                    &format!("Спавн «{label}» в центр вьюпорта (отмена — Ctrl+Z)"),
                    BLOCK_PLAY,
                ),
            )
            .clicked()
            {
                session.add_object(world, at, key);
            }
        }
    });
    rib_group(ui, "Сцена", |ui| {
        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Light),
            RibIcon::Light,
            "свет▾",
            &tip_for(editable, "Свет: точечный или прожектор…", BLOCK_PLAY),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Light, r.rect);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Camera,
            "камера",
            &tip_for(editable, "Спавн камеры в центр вьюпорта", BLOCK_PLAY),
        )
        .clicked()
        {
            session.add_camera(world, at);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Particles,
            "частицы",
            &tip_for(editable, "Партикл-система в центр вьюпорта", BLOCK_PLAY),
        )
        .clicked()
        {
            let (_at, viewport) = spawn_center(session);
            session.spawn_particles_at(world, at, viewport);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Decal,
            "декаль",
            &tip_for(editable, "Декаль в центр вьюпорта", BLOCK_PLAY),
        )
        .clicked()
        {
            session.add_decal(world, at);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Empty,
            "пустышка",
            &tip_for(
                editable,
                "Пустышка (группа): дети прикрепляются к ней в иерархии",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.add_group(world, at);
        }
    });
    rib_group(ui, "Системы", |ui| {
        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Physics),
            RibIcon::Colliders,
            "физика▾",
            &tip_for(
                editable,
                "RigidBody/Collider пресеты и Trigger Volume…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Physics, r.rect);
        }

        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Gameplay),
            RibIcon::AiDebug,
            "игровое▾",
            &tip_for(
                editable,
                "Готовые gameplay-сущности на существующих runtime-системах…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Gameplay, r.rect);
        }

        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Navigation),
            RibIcon::Navmesh,
            "навигация▾",
            &tip_for(
                editable,
                "NavMesh source geometry и окно запекания…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Navigation, r.rect);
        }

        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Environment),
            RibIcon::Probes,
            "среда▾",
            &tip_for(
                editable,
                "Water Surface, Scatter/Foliage и локальные объёмы…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Environment, r.rect);
        }

        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Vfx),
            RibIcon::Particles,
            "VFX▾",
            &tip_for(
                editable,
                "Частицы, декали и локальные атмосферные эффекты…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Vfx, r.rect);
        }

        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Cinematic),
            RibIcon::Camera,
            "кино▾",
            &tip_for(
                editable,
                "Cinematic Camera, Camera Target и Sequence editor…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Cinematic, r.rect);
        }
    });

    // UI и объёмы (перенос из футера «Иерархии»): канвас игрового UI и
    // локальные вольюмы — пост и туман.
    rib_group(ui, "UI и объёмы", |ui| {
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Canvas,
            "canvas",
            &tip_for(
                editable,
                "Игровой UI канвас (как Canvas в Unity): несёт .gui-документ; \
                 правки — в инспекторе",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.add_canvas(world, at);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Volume,
            "пост-вольюм",
            &tip_for(
                editable,
                "Зона локального пост-процесса под прицелом",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.add_post_volume(world, at);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Fog,
            "туман",
            &tip_for(
                editable,
                "Сфера локального тумана с цветным свечением под прицелом",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.add_fog_volume(world, at);
        }
        if rib_item(
            ui,
            editable,
            false,
            RibIcon::Ssr,
            "проба",
            &tip_for(
                editable,
                "Проба отражений (Reflection Probe, как в Unity) под прицелом",
                BLOCK_PLAY,
            ),
        )
        .clicked()
        {
            session.add_reflection_probe(world, at);
        }
        if rib_item(ui, editable, false, RibIcon::Plane, "зеркало",
            &tip_for(editable, "Плоскость отражения (Reflection Plane)", BLOCK_PLAY)).clicked()
        {
            session.add_reflection_plane(world, at);
        }
    });
    rib_group(ui, "Звук и префаб", |ui| {
        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Sound),
            RibIcon::Sound,
            "звук▾",
            &tip_for(editable, "Эмиттер процедурного звука…", BLOCK_PLAY),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Sound, r.rect);
        }
        let r = rib_item(
            ui,
            editable,
            session.ribbon.popup == Some(RibbonPopup::Prefab),
            RibIcon::Prefab,
            "префаб▾",
            &tip_for(
                editable,
                "Спавн префаба .gesp из assets/prefabs…",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Prefab, r.rect);
        }
    });
}

/// Иконка примитива по ключу меша (PRIMITIVES выше).
fn primitive_icon(key: &str) -> RibIcon {
    match key {
        "cube" => RibIcon::Cube,
        "sphere" => RibIcon::Sphere,
        "plane" => RibIcon::Plane,
        "cylinder" => RibIcon::Cylinder,
        "cone" => RibIcon::Cone,
        _ => RibIcon::Torus,
    }
}

// ─── Таб «Редактирование» ──────────────────────────────────────────────────

fn tab_edit(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let editable = !world.playing;
    rib_group(ui, "История", |ui| {
        let undo_enabled = editable && !session.undo.is_empty();
        if rib_item(
            ui,
            undo_enabled,
            false,
            RibIcon::Undo,
            "отменить",
            &tip_for(undo_enabled, "Отмена (Ctrl+Z)", "история пуста"),
        )
        .clicked()
        {
            session.undo(world);
        }
        let redo_enabled = editable && !session.redo.is_empty();
        if rib_item(
            ui,
            redo_enabled,
            false,
            RibIcon::Redo,
            "повторить",
            &tip_for(redo_enabled, "Повтор (Ctrl+Y)", "нечего повторять"),
        )
        .clicked()
        {
            session.redo(world);
        }
        let hist_enabled = editable && !session.undo.is_empty();
        let r = rib_item(
            ui,
            hist_enabled,
            session.ribbon.popup == Some(RibbonPopup::History),
            RibIcon::History,
            "история▾",
            &tip_for(
                hist_enabled,
                "История правок: прыжок к метке",
                "история пуста",
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::History, r.rect);
        }
    });
    rib_group(ui, "Буфер", |ui| {
        let anchor = session.anchor_slot(world);
        let has_sel = anchor.is_some();
        let sel_enabled = editable && has_sel;
        if rib_item(
            ui,
            sel_enabled,
            false,
            RibIcon::Copy,
            "копировать",
            &tip_for(
                sel_enabled,
                "Копировать выделенное (Ctrl+C)",
                "нет выделения",
            ),
        )
        .clicked()
        {
            session.copy_selected(world);
        }
        let paste_enabled = editable && !session.copied.is_empty();
        if rib_item(
            ui,
            paste_enabled,
            false,
            RibIcon::Paste,
            "вставить",
            &tip_for(paste_enabled, "Вставить из буфера (Ctrl+V)", "буфер пуст"),
        )
        .clicked()
        {
            session.paste_clipboard(world);
        }
        if rib_item(
            ui,
            sel_enabled,
            false,
            RibIcon::Duplicate,
            "дублировать",
            &tip_for(
                sel_enabled,
                "Дублировать выделенное (Ctrl+D)",
                "нет выделения",
            ),
        )
        .clicked()
        {
            session.duplicate_selected(world);
        }
        if rib_item(
            ui,
            sel_enabled,
            false,
            RibIcon::Delete,
            "удалить",
            &tip_for(sel_enabled, "Удалить выделенное (Del)", "нет выделения"),
        )
        .clicked()
        {
            session.delete_selected(world);
        }
    });
    rib_group(ui, "Гизмо", |ui| {
        for (mode, icon, key, label) in [
            (GizmoMode::Move, RibIcon::Move, "W", "перенос"),
            (GizmoMode::Rotate, RibIcon::Rotate, "E", "поворот"),
            (GizmoMode::Scale, RibIcon::Scale, "R", "масштаб"),
            (GizmoMode::Multi, RibIcon::Multi, "Q", "мульти"),
        ] {
            if rib_item(
                ui,
                true,
                session.gizmo_mode == mode,
                icon,
                label,
                &format!(
                    "Гизмо: {} ({key}) · повторный клик/клавиша — «все ручки на пивоте»",
                    mode.name_ru()
                ),
            )
            .clicked()
            {
                session.gizmo_mode = if session.gizmo_mode == mode {
                    GizmoMode::Combined
                } else {
                    mode
                };
            }
        }
        if rib_item(
            ui,
            true,
            session.gizmo_local,
            RibIcon::Local,
            "локально",
            "Оси гизмо: локальные/мировые (X, как в Unity/Blender)",
        )
        .clicked()
        {
            session.gizmo_local = !session.gizmo_local;
        }
    });
    rib_group(ui, "Иерархия", |ui| {
        let anchor = session.anchor_slot(world);
        let attach_enabled = editable && anchor.is_some();
        let attach_tip = if session.attach_pick {
            "Выбор цели: кликните сущность во вьюпорте · Esc — отмена"
        } else {
            "Привязать выделенное к цели: далее клик — выбор цели во вьюпорте"
        };
        if rib_item(
            ui,
            attach_enabled,
            session.attach_pick,
            RibIcon::Attach,
            "привязать",
            &tip_for(attach_enabled, attach_tip, "нет выделения"),
        )
        .clicked()
        {
            session.attach_pick = !session.attach_pick;
            if session.attach_pick {
                session.add_toast(
                    crate::toast::Kind::Warn,
                    "Выбор цели привязки: кликните сущность во вьюпорте (Esc — отмена)",
                );
            }
        }
        // v2: родительство у сущностей ЛЮБОГО типа.
        let parented = anchor
            .and_then(|slot| world.get_entity(slot))
            .map(|v| v.id())
            .and_then(|id| world.parent_of_id(id))
            .is_some();
        let detach_enabled = editable && parented;
        if rib_item(
            ui,
            detach_enabled,
            false,
            RibIcon::Detach,
            "открепить",
            &tip_for(
                detach_enabled,
                "Открепить в корень иерархии",
                "нет выделения или оно уже в корне",
            ),
        )
        .clicked()
        {
            if let Some(slot) = anchor {
                let res = match slot {
                    crate::world::EntitySlot::Object(i) => world.set_parent(i, None),
                    crate::world::EntitySlot::Group(i) => world.set_parent_group(i, None),
                    crate::world::EntitySlot::Camera(i) => world.set_parent_camera(i, None),
                    crate::world::EntitySlot::Light(i) => world.set_parent_light(i, None),
                    crate::world::EntitySlot::Emitter(i) => world.set_parent_emitter(i, None),
                    crate::world::EntitySlot::Particles(i) => world.set_parent_particles(i, None),
                    crate::world::EntitySlot::Decal(i) => world.set_parent_decal(i, None),
                    crate::world::EntitySlot::PostVolume(i) => {
                        world.set_parent_post_volume(i, None)
                    }
                    crate::world::EntitySlot::FogVolume(i) => world.set_parent_fog_volume(i, None),
                    crate::world::EntitySlot::ReflectionProbe(i) => {
                        world.set_parent_reflection_probe(i, None)
                    }
                };
                if let Err(e) = &res {
                    log::warn!("{e}");
                }
            }
        }
        let focus_enabled = editable && anchor.is_some();
        if rib_item(
            ui,
            focus_enabled,
            false,
            RibIcon::Focus,
            "фокус",
            &tip_for(
                focus_enabled,
                "Фокус камеры на выделенном объекте (F)",
                "нет выделенного объекта",
            ),
        )
        .clicked()
        {
            if let Some((center, radius)) = session.selection_focus_bounds(world) {
                world.view_camera = None;
                world.focus_camera_on(center, radius);
            }
        }
    });
}

// ─── Таб «Вид» ─────────────────────────────────────────────────────────────

fn debug_caption(view: graphon_render::DebugView) -> &'static str {
    use graphon_render::DebugView::*;
    match view {
        TransparentCoverage => "Покрытие слоёв",
        TransparentDepthOrder => "Порядок глубины",
        RefractionSource => "Фон до стекла",
        TransparentResolved => "Цвет после стекла",
        RefractionChange => "Изменение HDR",
        TransparencyPath => "Путь прозрачности",
        _ => view.as_str(),
    }
}

fn debug_item(
    ui: &mut egui::Ui,
    active: bool,
    icon: RibIcon,
    label: &str,
    tip: &str,
) -> egui::Response {
    // Match rib_item's actual painted font; reserve the full hit area and a gutter.
    let text = ui.painter().layout_no_wrap(
        label.to_owned(),
        egui::FontId::proportional(10.0),
        theme::GHOST,
    );
    let width = ITEM_W.max(text.size().x.ceil() + 8.0);
    rib_item_sized(ui, width, true, active, icon, label, tip)
}

fn tab_view(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    rib_group(ui, "Debug-виды", |ui| {
        rib_cell(ui, 176.0, "режим", |ui| {
            let debug_combo = egui::ComboBox::from_id_salt("ribbon_debug_view")
                .selected_text(debug_caption(world.debug_view))
                // width alone is a minimum in egui; truncate enforces the cell limit.
                .width(ui.available_width())
                .truncate()
                .show_ui(ui, |ui| {
                    ui.set_min_width(320.0);
                    for cat in graphon_render::DebugCategory::ALL {
                        ui.weak(cat.name_ru());
                        for v in cat.members() {
                            let item = ui.selectable_value(
                                &mut world.debug_view,
                                *v,
                                format!("{} — {}", v.as_str(), v.label()),
                            );
                            if let Some(help) = v.transparency_help() {
                                item.on_hover_text(help);
                            }
                        }
                    }
                })
                .response;
            #[cfg(test)]
            ui.ctx().data_mut(|d| {
                d.insert_temp(egui::Id::new("probe debug combo rect"), debug_combo.rect)
            });
            debug_combo.on_hover_text(format!(
                "[{}] {}\n{}",
                world.debug_view.category().name_ru(),
                world.debug_view.as_str(),
                world.debug_view.label(),
            ));
        });
        if debug_item(
            ui,
            false,
            RibIcon::ChevronLeft,
            "назад",
            "Предыдущий режим категории",
        )
        .clicked()
        {
            world.debug_view = world.debug_view.prev_in_category();
        }
        if debug_item(
            ui,
            false,
            RibIcon::ChevronRight,
            "вперёд",
            "Следующий режим категории",
        )
        .clicked()
        {
            world.debug_view = world.debug_view.next_in_category();
        }
        if debug_item(
            ui,
            world.forward_mask_debug,
            RibIcon::Multi,
            "fwd mask",
            "Подсветка forward-пикселей (бит 31 mask — паритет видимости forward_lit)",
        )
        .clicked()
        {
            world.forward_mask_debug = !world.forward_mask_debug;
        }
        if world.project.alife.is_enabled()
            && debug_item(
                ui,
                crate::editor::simulation_global_graph::is_open(ui.ctx()),
                RibIcon::Navmesh,
                "граф симуляции",
                "Глобальный граф симуляции: регионы, порталы и маршруты НПС (Ctrl+Shift+G)",
            )
            .clicked()
        {
            crate::editor::simulation_global_graph::toggle(ui.ctx());
        }

        if world.project.alife.is_enabled()
            && debug_item(
                ui,
                crate::editor::simulation_lod_panel::is_open(ui.ctx()),
                RibIcon::AiDebug,
                "Simulation LOD",
                "Редактор мира и отладчик Simulation LOD (Ctrl+Shift+A)",
            )
            .clicked()
        {
            crate::editor::simulation_lod_panel::toggle(ui.ctx());
        }
        // Диапазон глубины атласа (Shadow Range Min/Max Unity) — только
        // у вида ShadowAtlas. Растягивает контраст глубины в min…max.
        if world.debug_view == graphon_render::DebugView::ShadowAtlas {
            rib_cell(ui, 108.0, "range min", |ui| {
                ui.label("Shadow Range Min")
                    .on_hover_text("Глубины атласа ниже min — чёрные");
                if ui
                    .add(egui::Slider::new(
                        &mut world.debug_shadow_range[0],
                        0.0..=0.98,
                    ))
                    .changed()
                {
                    world.debug_shadow_range[0] =
                        world.debug_shadow_range[0].min(world.debug_shadow_range[1] - 0.01);
                }
            });
            rib_cell(ui, 108.0, "range max", |ui| {
                ui.label("Shadow Range Max")
                    .on_hover_text("Глубины атласа выше max — белые");
                if ui
                    .add(egui::Slider::new(
                        &mut world.debug_shadow_range[1],
                        0.02..=1.0,
                    ))
                    .changed()
                {
                    world.debug_shadow_range[1] =
                        world.debug_shadow_range[1].max(world.debug_shadow_range[0] + 0.01);
                }
            });
        }
    });
    rib_group(ui, "Сетка", |ui| {
        if rib_item(
            ui,
            true,
            session.show_grid,
            RibIcon::Grid,
            "сетка",
            "Сетка земли в редакторе (в Play не рисуется)",
        )
        .clicked()
        {
            session.show_grid = !session.show_grid;
        }
        rib_cell(ui, 150.0, "шаг", |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for step in [0.25f32, 0.5, 1.0, 2.0, 5.0] {
                if ui
                    .selectable_label((session.grid_step - step).abs() < 1e-4, format!("{step}"))
                    .clicked()
                {
                    session.grid_step = step;
                }
            }
        });
        // Режим Ctrl-привязки переноса: шаг сетки (выше) или Unity V-drag —
        // вершина перетаскиваемого, ближайшая к курсору, к ближайшей
        // вершине чужого инстанса; мимо — молча остаётся снап к сетке.
        rib_cell(ui, 100.0, "привязка", |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (mode, label) in [(SnapMode::Grid, "сетка"), (SnapMode::Points, "точки")]
            {
                if ui
                    .selectable_label(session.snap_mode == mode, label)
                    .clicked()
                {
                    session.snap_mode = mode;
                }
            }
        });
    });
    rib_group(ui, "Оверлеи", |ui| {
        if rib_item(
            ui,
            true,
            session.show_icons,
            RibIcon::Icons,
            "значки",
            "Значки сущностей во вьюпорте (свет/камеры/частицы…)",
        )
        .clicked()
        {
            session.show_icons = !session.show_icons;
        }
        if rib_item(
            ui,
            session.show_icons,
            session.show_icon_labels,
            RibIcon::Names,
            "имена",
            &tip_for(
                session.show_icons,
                "Подписи имён у значков",
                "сначала включите значки",
            ),
        )
        .clicked()
        {
            session.show_icon_labels = !session.show_icon_labels;
        }
        if rib_item(
            ui,
            true,
            session.show_camera_frustums,
            RibIcon::Frustum,
            "фрустумы",
            "Проволочные фрустумы камер (этап 35d)",
        )
        .clicked()
        {
            session.show_camera_frustums = !session.show_camera_frustums;
        }
        if rib_item(
            ui,
            true,
            session.show_skeleton,
            RibIcon::Bones,
            "кости",
            "Скелет выделенного скин-объекта: кости — линии к родителю, суставы — точки (этап 54)",
        )
        .clicked()
        {
            session.show_skeleton = !session.show_skeleton;
        }
        if rib_item(
            ui,
            true,
            session.show_colliders,
            RibIcon::Colliders,
            "коллайдеры",
            "Проволочные формы коллайдеров всех объектов с физикой: зелёный — динамика, \
             серо-голубой — статика, янтарный — кинематика, жёлтый — сенсоры; \
             hull/mesh — каркас грубейшего LOD",
        )
        .clicked()
        {
            session.show_colliders = !session.show_colliders;
        }
        if rib_item(
            ui,
            true,
            session.show_navmesh,
            RibIcon::Navmesh,
            "навмеш",
            "Запечённая навигационная сетка сцены (.genav): заливка островов,              границы треугольников; запекание — окно «Навмеш» (рельс справа)",
        )
        .clicked()
        {
            session.show_navmesh = !session.show_navmesh;
        }
        if rib_item(
            ui,
            true,
            session.show_ai_debug,
            RibIcon::AiDebug,
            "ИИ",
            "Пути, цели, блокировки и off-mesh переходы агентов в Play; HUD — очередь A*",
        )
        .clicked()
        {
            session.show_ai_debug = !session.show_ai_debug;
        }
        if rib_item(
            ui,
            true,
            session.show_probes,
            RibIcon::Probes,
            "пробы",
            "Объём световых проб (APV): каркас бокса сетки + точки проб              (валидные зелёные/невалидные красные); запекание — секция «Объём проб» узла «Мир»",
        )
        .clicked()
        {
            session.show_probes = !session.show_probes;
        }
        if rib_item(
            ui,
            true,
            session.profiler_panel.overlay,
            RibIcon::Stat,
            "стата",
            "Мини-график frame-time в углу вьюпорта (панель «Профайлер»)",
        )
        .clicked()
        {
            session.profiler_panel.overlay = !session.profiler_panel.overlay;
        }
    });
    rib_group(ui, "Камера", |ui| {
        let bookmarks_enabled = !world.playing;
        let r = rib_item(
            ui,
            bookmarks_enabled,
            session.ribbon.popup == Some(RibbonPopup::Bookmarks),
            RibIcon::Bookmark,
            "закладки▾",
            &tip_for(
                bookmarks_enabled,
                "Закладки ракурса камеры: список и переход…\nСохранение — Ctrl+1..9",
                BLOCK_PLAY,
            ),
        );
        if r.clicked() {
            toggle_popup(session, RibbonPopup::Bookmarks, r.rect);
        }
        if rib_item(
            ui,
            true,
            false,
            RibIcon::CamReset,
            "сброс",
            "Сброс вида камеры: орбитальный ракурс по умолчанию текущей сцены (выход из free-cam)",
        )
        .clicked()
        {
            world.reset_camera_view();
        }
        ui.add_enabled_ui(!world.playing, |ui| {
            ui.menu_button("Проекция", |ui| {
                for (ortho, name) in [(false,"Перспектива"),(true,"Ортография")] {
                    if ui.selectable_label(world.is_editor_orthographic() == ortho, name).clicked() {
                        world.set_editor_projection(ortho); ui.close();
                    }
                }
                if let Some(label) = world.editor_lens_label() { ui.label(label); }
                if ui.button("Сбросить фокус").clicked() { world.reset_editor_focus(); ui.close(); }
                ui.separator();
                use glam::Vec3;
                for (name, dir) in [("Спереди",Vec3::NEG_Z),("Сзади",Vec3::Z),("Слева",Vec3::X),
                    ("Справа",Vec3::NEG_X),("Сверху",Vec3::NEG_Y),("Снизу",Vec3::Y)] {
                    if ui.button(name).clicked() { world.editor_axis_view(dir); ui.close(); }
                }
            });
        });
        // Клип-плоскости редакторской камеры: пишем рабочую копию в сессии
        // (App синкает её в мир до extract). Диапазоны — sanity-границы;
        // связку near < far добирает синк в App (far.max(near + 0.1)).
        rib_cell(ui, 132.0, "клип near/far", |ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            ui.add(
                egui::DragValue::new(&mut session.editor_cam.near)
                    .speed(0.005)
                    .range(0.01..=10.0)
                    .prefix("n "),
            )
            .on_hover_text("Ближняя клип-плоскость редакторской камеры, м (режет вплотную)");
            ui.add(
                egui::DragValue::new(&mut session.editor_cam.far)
                    .speed(1.0)
                    .range(1.0..=5000.0)
                    .prefix("f "),
            )
            .on_hover_text("Дальняя клип-плоскость редакторской камеры, м (горизонт обрезки)");
        });
    });
}

// ─── Таб «Игра» ────────────────────────────────────────────────────────────

fn tab_game(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    rib_group(ui, "Симуляция", |ui| {
        if rib_item(
            ui,
            !world.playing,
            false,
            RibIcon::Play,
            "играть",
            &tip_for(
                !world.playing,
                "Игровой режим (F5): сцена тикает как игра; Esc — выход",
                "уже в игровом режиме",
            ),
        )
        .clicked()
        {
            session.toggle_play(world);
        }
        if rib_item(
            ui,
            true,
            world.paused,
            RibIcon::Pause,
            "пауза",
            "Пауза анимаций (Space)",
        )
        .clicked()
        {
            world.paused = !world.paused;
        }
        if rib_item(
            ui,
            world.playing,
            false,
            RibIcon::Stop,
            "стоп",
            &tip_for(
                world.playing,
                "Выйти из игрового режима (Esc): мир откатится",
                "не в игровом режиме",
            ),
        )
        .clicked()
        {
            session.exit_play(world);
        }
    });
    rib_group(ui, "Проект", |ui| {
        let project_btn = rib_item(
            ui,
            !world.playing,
            session.ribbon.popup == Some(RibbonPopup::Project),
            RibIcon::Prefab,
            "проект▾",
            &tip_for(
                !world.playing,
                "Проект: параметры (имя, сцены билда, слои, коллизии слоёв, теги), игра из стартовой сцены",
                BLOCK_PLAY,
            ),
        );
        if project_btn.clicked() {
            toggle_popup(session, RibbonPopup::Project, project_btn.rect);
        }
    });
}

// ─── Таб «Качество» ────────────────────────────────────────────────────────

fn tab_quality(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    rib_group(ui, "Свет и тени", |ui| {
        if rib_item(
            ui,
            true,
            world.shadows_enabled,
            RibIcon::Shadow,
            "тени",
            "Тени (N)",
        )
        .clicked()
        {
            world.shadows_enabled = !world.shadows_enabled;
        }
        if rib_item(
            ui,
            true,
            world.shadow_taa_enabled,
            RibIcon::Taa,
            "TAA теней",
            "Накопление истории мягких теней; выкл — свежий марш каждый кадр (шумнее)",
        )
        .clicked()
        {
            world.shadow_taa_enabled = !world.shadow_taa_enabled;
        }
        // Число каскадов/сплиты/разрешение/bias — секция «Тени» узла «Мир»
        // (инспектор); здесь остаются только быстрые тоглы.
    });
    rib_group(ui, "Пост", |ui| {
        if rib_item(
            ui,
            true,
            world.glass_enabled,
            RibIcon::Glass,
            "стекло",
            "Стекло (преломления)",
        )
        .clicked()
        {
            world.glass_enabled = !world.glass_enabled;
        }
        if rib_item(
            ui,
            true,
            world.ssr_enabled,
            RibIcon::Ssr,
            "SSR",
            "Screen-space reflections",
        )
        .clicked()
        {
            world.ssr_enabled = !world.ssr_enabled;
        }
        let editable = !world.playing
            && !session.sequence_editor.preview
            && !crate::editor::save_prompt::pending(session);
        for global in [true, false] {
            let (on, caption, hint) = if global {
                (
                    world.fog_enabled,
                    "Global Fog",
                    "Глобальный профиль и слои тумана",
                )
            } else {
                (
                    world.local_fog_enabled,
                    "Local Fog",
                    "Локальные объёмы тумана",
                )
            };
            if rib_item(ui, editable, on, RibIcon::Fog, caption, hint).clicked() {
                let before = crate::editor::FogControls::capture(world);
                if global {
                    world.set_global_fog_enabled(!on);
                } else {
                    world.local_fog_enabled = !on;
                }
                session.finish_fog_controls(world, before, None);
            }
        }
        if rib_item(
            ui,
            true,
            world.cas_enabled,
            RibIcon::Cas,
            "CAS",
            "CAS-шарпенинг финального кадра",
        )
        .clicked()
        {
            world.cas_enabled = !world.cas_enabled;
        }
        if rib_item(
            ui,
            true,
            world.dlaa_enabled,
            RibIcon::Cas,
            "DLAA",
            "DLAA — пост-сглаживание рёбер (порт GShade DLAA.fx)",
        )
        .clicked()
        {
            world.dlaa_enabled = !world.dlaa_enabled;
        }
        if rib_item(
            ui,
            true,
            world.smaa_enabled,
            RibIcon::Cas,
            "SMAA",
            "SMAA 1x — субпиксельный морфологический AA (порт SMAA.h v2.8)",
        )
        .clicked()
        {
            world.smaa_enabled = !world.smaa_enabled;
        }
    });
}

// ─── Попапы ленты (Area после всех панелей — вызывает frame.rs) ────────────

/// Открытый попап ленты: история undo / «Свет▾» / «Звук▾» / «Префаб▾» /
/// «Сцена▾» / «Недавние▾» / «Закладки▾». Клик ЛКМ мимо закрывает (паттерн
/// context_menu_ui).
pub fn ribbon_popup_ui(ctx: &egui::Context, world: &mut World, session: &mut EditorSession) {
    let Some(popup) = session.ribbon.popup else {
        return;
    };
    let anchor = session.ribbon.popup_anchor;
    let (at, viewport) = spawn_center(session);
    let mut chosen = false;
    let resp = egui::Area::new(egui::Id::new("ribbon_popup"))
        .order(egui::Order::Foreground)
        .pivot(egui::Align2::CENTER_TOP)
        .fixed_pos(anchor)
        .constrain(true)
        .show(ctx, |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.set_min_width(190.0);
                match popup {
                    RibbonPopup::Light => {
                        ui.label(egui::RichText::new("Свет").weak());
                        ui.separator();
                        if ui.button("Точечный").clicked() {
                            session.add_light(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Прожектор")
                            .on_hover_text("Конус света, ось по умолчанию вниз")
                            .clicked()
                        {
                            session.add_spot_light(world, at);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Physics => {
                        use graphon_physics::{BodyKind, ColliderKind};

                        ui.label(egui::RichText::new("Физика").weak());
                        ui.separator();
                        ui.weak("Static");
                        if ui.button("Box Collider").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cube",
                                BodyKind::Static,
                                ColliderKind::Box,
                                false,
                                "Static Box",
                            );
                            chosen = true;
                        }
                        if ui.button("Sphere Collider").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "sphere",
                                BodyKind::Static,
                                ColliderKind::Sphere,
                                false,
                                "Static Sphere",
                            );
                            chosen = true;
                        }
                        if ui.button("Capsule Collider").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cylinder",
                                BodyKind::Static,
                                ColliderKind::Capsule,
                                false,
                                "Static Capsule",
                            );
                            chosen = true;
                        }

                        ui.separator();
                        ui.weak("Dynamic");
                        if ui.button("Dynamic Box").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cube",
                                BodyKind::Dynamic,
                                ColliderKind::Box,
                                false,
                                "Dynamic Box",
                            );
                            chosen = true;
                        }
                        if ui.button("Dynamic Sphere").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "sphere",
                                BodyKind::Dynamic,
                                ColliderKind::Sphere,
                                false,
                                "Dynamic Sphere",
                            );
                            chosen = true;
                        }
                        if ui.button("Dynamic Capsule").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cylinder",
                                BodyKind::Dynamic,
                                ColliderKind::Capsule,
                                false,
                                "Dynamic Capsule",
                            );
                            chosen = true;
                        }

                        ui.separator();
                        ui.weak("Kinematic / Sensor");
                        if ui.button("Kinematic Box").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cube",
                                BodyKind::Kinematic,
                                ColliderKind::Box,
                                false,
                                "Kinematic Box",
                            );
                            chosen = true;
                        }
                        if ui.button("Kinematic Capsule").clicked() {
                            session.add_physics_primitive(
                                world,
                                at,
                                "cylinder",
                                BodyKind::Kinematic,
                                ColliderKind::Capsule,
                                false,
                                "Kinematic Capsule",
                            );
                            chosen = true;
                        }
                        if ui.button("Trigger Volume").clicked() {
                            session.add_trigger_volume(world, at);
                            chosen = true;
                        }
                        ui.separator();
                        crate::editor::deformable_create_menu(ui,world,session,at,&mut chosen);
                    }
                    RibbonPopup::Gameplay => {
                        ui.label(egui::RichText::new("Игровое").weak());
                        ui.separator();
                        if ui
                            .button("Character Controller")
                            .on_hover_text(
                                "Kinematic Capsule + behaviors/fps_controller.geb",
                            )
                            .clicked()
                        {
                            session.add_character_controller(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Behavior Entity")
                            .on_hover_text(
                                "Пустая сущность-хост: Behavior назначается в Inspector/Content Browser",
                            )
                            .clicked()
                        {
                            session.add_behavior_entity(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Trigger Volume")
                            .on_hover_text("Sensor collider для событий столкновений")
                            .clicked()
                        {
                            session.add_trigger_volume(world, at);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Navigation => {
                        ui.label(egui::RichText::new("Навигация").weak());
                        ui.separator();
                        if ui
                            .button("NavMesh Source — Plane")
                            .on_hover_text(
                                "Отдельная authoring-геометрия для bake; не участвует в render/GI/physics",
                            )
                            .clicked()
                        {
                            session.add_navmesh_source(world, at, "plane");
                            chosen = true;
                        }
                        if ui
                            .button("NavMesh Source — Volume")
                            .on_hover_text("Кубическая source-геометрия для bake")
                            .clicked()
                        {
                            session.add_navmesh_source(world, at, "cube");
                            chosen = true;
                        }
                        ui.separator();
                        if ui.button("Открыть окно «Навмеш»").clicked() {
                            session.navmesh_window_open = true;
                            chosen = true;
                        }
                    }
                    RibbonPopup::Environment => {
                        ui.label(egui::RichText::new("Среда").weak());
                        ui.separator();
                        if ui
                            .button("Water Surface")
                            .on_hover_text(
                                "Plane 8×8 с материалом из настроек проекта",
                            )
                            .clicked()
                        {
                            session.add_water_surface(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Scatter / Foliage")
                            .on_hover_text(
                                "Открыть палитру расселения активной сцены",
                            )
                            .clicked()
                        {
                            session.open_scene_scatter();
                            chosen = true;
                        }
                        ui.separator();
                        if ui.button("Post Volume").clicked() {
                            session.add_post_volume(world, at);
                            chosen = true;
                        }
                        if ui.button("Fog Volume").clicked() {
                            session.add_fog_volume(world, at);
                            chosen = true;
                        }
                        if ui.button("Reflection Plane").clicked() {
                            session.add_reflection_plane(world, at);
                            chosen = true;
                        }
                        if ui.button("Reflection Probe").clicked() {
                            session.add_reflection_probe(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Light Probe Volume")
                            .on_hover_text(
                                "Adaptive Probe Volume по габаритам текущей статики",
                            )
                            .clicked()
                        {
                            session.add_probe_volume(world);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Vfx => {
                        ui.label(egui::RichText::new("VFX").weak());
                        ui.separator();
                        if ui.button("Particle System").clicked() {
                            session.spawn_particles_at(world, at, viewport);
                            chosen = true;
                        }
                        if ui.button("Decal").clicked() {
                            session.add_decal(world, at);
                            chosen = true;
                        }
                        if ui.button("Fog Volume").clicked() {
                            session.add_fog_volume(world, at);
                            chosen = true;
                        }
                        if ui.button("Post Volume").clicked() {
                            session.add_post_volume(world, at);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Cinematic => {
                        ui.label(egui::RichText::new("Cinematics").weak());
                        ui.separator();
                        if ui.button("Cinematic Camera").clicked() {
                            session.add_cinematic_camera(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Camera Target")
                            .on_hover_text("Маркер для look-at в camera track")
                            .clicked()
                        {
                            session.add_camera_target(world, at);
                            chosen = true;
                        }
                        if ui
                            .button("Spline Path")
                            .on_hover_text(
                                "Scene-level Linear/Catmull-Rom/Bezier path с distance sampling",
                            )
                            .clicked()
                        {
                            session.add_spline(world, at);
                            chosen = true;
                        }
                        ui.separator();
                        if ui.button("Открыть Sequence Editor").clicked() {
                            session.sequence_open = true;
                            chosen = true;
                        }
                    }
                    RibbonPopup::Sound => {
                        ui.label(egui::RichText::new("Звук").weak());
                        ui.separator();
                        for (label, key) in SOUNDS {
                            if ui.button(label).clicked() {
                                session.spawn_emitter_at(world, at, viewport, key, label);
                                chosen = true;
                            }
                        }
                    }
                    RibbonPopup::Prefab => {
                        ui.label(egui::RichText::new("Префаб").weak());
                        ui.separator();
                        let prefabs = list_prefabs();
                        if prefabs.is_empty() {
                            ui.weak("(нет .gesp в assets/prefabs)");
                        }
                        let mut picked: Option<String> = None;
                        for rel in &prefabs {
                            let stem = std::path::Path::new(rel)
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .unwrap_or(rel.as_str())
                                .to_string();
                            if ui.button(stem).clicked() {
                                picked = Some(rel.clone());
                            }
                        }
                        if let Some(rel) = picked {
                            session.spawn_prefab_at(world, at, viewport, &rel);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Scenes => {
                        ui.label(egui::RichText::new("Сцены проекта").weak());
                        ui.separator();
                        let scenes = list_scenes();
                        if scenes.is_empty() {
                            ui.weak("(нет .ges в assets/ — создайте сцену, Ctrl+N)");
                        }
                        // Активная сцена помечена ● (путь сессии может быть
                        // абсолютным — сравниваем суффиксом).
                        let active = session.scene_path.replace('\\', "/");
                        let mut picked: Option<String> = None;
                        egui::ScrollArea::vertical()
                            .max_height(300.0)
                            .show(ui, |ui| {
                                for rel in &scenes {
                                    let stem = std::path::Path::new(rel)
                                        .file_stem()
                                        .and_then(|s| s.to_str())
                                        .unwrap_or(rel.as_str())
                                        .to_string();
                                    let is_active =
                                        active == *rel || active.ends_with(&format!("/{rel}"));
                                    if ui
                                        .selectable_label(is_active, stem)
                                        .on_hover_text(rel)
                                        .clicked()
                                    {
                                        picked = Some(format!(
                                            "{}/{}",
                                            crate::content_browser::ROOT,
                                            rel
                                        ));
                                    }
                                }
                            });
                        if let Some(path) = picked {
                            session.load_scene_from(world, &path);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Play => {
                        ui.label(egui::RichText::new("Играть").weak());
                        ui.separator();
                        if ui
                            .add_enabled(!world.playing, egui::Button::new("▶ Играть (F5)"))
                            .clicked()
                        {
                            session.toggle_play(world);
                            chosen = true;
                        }
                        if ui
                            .add_enabled(
                                !world.playing,
                                egui::Button::new("▶ Играть из стартовой сцены"),
                            )
                            .on_hover_text("Открыть стартовую сцену проекта и сразу войти в Play")
                            .clicked()
                        {
                            session.play_start_scene(world);
                            chosen = true;
                        }
                        let latest_slot = World::list_save_slots().into_iter().next();
                        let resume = ui
                            .add_enabled(
                                !world.playing && latest_slot.is_some(),
                                egui::Button::new("⟳ Продолжить с последнего сейва"),
                            )
                            .on_hover_text(match &latest_slot {
                                Some(slot) => {
                                    format!("Свежайший слот: «{slot}» (saves/{slot}.gesave)")
                                }
                                None => "Нет сейвов (saves/*.gesave): сохраняйте из Play \
                                     (нода «Сохранить игру» или автосейв плеера)"
                                    .to_string(),
                            });
                        if resume.clicked() {
                            session.play_from_latest_save(world);
                            chosen = true;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(world.playing, egui::Button::new("⏸ Пауза (F6)"))
                            .clicked()
                        {
                            world.paused = !world.paused;
                            chosen = true;
                        }
                        if ui
                            .add_enabled(world.paused, egui::Button::new("⏭ Шаг кадра (F10)"))
                            .on_hover_text("Один кадр симуляции из паузы")
                            .clicked()
                        {
                            world.paused = true;
                            world.step_frames += 1;
                            chosen = true;
                        }
                        if ui
                            .add_enabled(world.playing, egui::Button::new("⏹ Стоп (Esc)"))
                            .clicked()
                        {
                            session.exit_play(world);
                            chosen = true;
                        }
                        ui.separator();
                        if ui
                            .add_enabled(
                                !world.playing,
                                egui::Button::new("🔧 Собрать и запустить"),
                            )
                            .on_hover_text(
                                "Собрать игру (данные + плеер, фоном) и запустить \
                                 её из папки сборки",
                            )
                            .clicked()
                        {
                            crate::build::job::start(session, world, true);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Project => {
                        ui.label(egui::RichText::new("Проект").weak());
                        ui.separator();
                        // Сводка: имя, стартовая, число сцен билда.
                        let name = if world.project.name.is_empty() {
                            "(без имени)"
                        } else {
                            world.project.name.as_str()
                        };
                        ui.weak(format!(
                            "{name} · сцен в билде: {}",
                            world.project.scenes.len()
                        ));
                        let start_label = world
                            .project
                            .start_scene
                            .as_ref()
                            .and_then(|r| crate::project::resolve_scene_path(r, &world.assets))
                            .map_or("не задана".to_string(), |p| p);
                        ui.weak(format!("Стартовая: {start_label}"));
                        ui.add_space(4.0);
                        if ui
                            .button("Параметры проекта…")
                            .on_hover_text(
                                "Окно «Проект»: имя, сцены билда, слои, матрица коллизий, теги",
                            )
                            .clicked()
                        {
                            session.project_open = true;
                            chosen = true;
                        }
                        let can_play = !world.playing;
                        if ui
                            .add_enabled(can_play, egui::Button::new("▶ Играть из стартовой"))
                            .on_hover_text(
                                "Открыть стартовую сцену проекта и сразу войти в Play (F5 выходит)",
                            )
                            .clicked()
                        {
                            session.play_start_scene(world);
                            chosen = true;
                        }
                    }
                    RibbonPopup::Recent => {
                        ui.label(egui::RichText::new("Недавние сцены").weak());
                        ui.separator();
                        if session.recent_scenes.is_empty() {
                            ui.weak("(список пуст)");
                        }
                        let mut picked: Option<String> = None;
                        for path in &session.recent_scenes {
                            if ui.button(path).clicked() {
                                picked = Some(path.clone());
                            }
                        }
                        if let Some(path) = picked {
                            session.load_scene_from(world, &path);
                            chosen = true;
                        }
                    }
                    RibbonPopup::History => {
                        let labels: Vec<String> = session
                            .undo
                            .iter()
                            .map(crate::editor::describe_command)
                            .collect();
                        let redo_n = session.redo.len();
                        ui.label(egui::RichText::new("История правок").weak());
                        if redo_n > 0 {
                            ui.weak(format!("Отменено вперёд: {redo_n} (redo — Ctrl+Y)"));
                        }
                        ui.separator();
                        if labels.is_empty() {
                            ui.weak("(история пуста)");
                        }
                        let mut jump: Option<usize> = None;
                        egui::ScrollArea::vertical()
                            .max_height(280.0)
                            .show(ui, |ui| {
                                for (i, label) in labels.iter().enumerate() {
                                    let current = i + 1 == labels.len();
                                    let text = if current {
                                        format!("{}. {} · текущее", i + 1, label)
                                    } else {
                                        format!("{}. {}", i + 1, label)
                                    };
                                    if ui.button(text).clicked() {
                                        jump = Some(i);
                                    }
                                }
                            });
                        if let Some(i) = jump {
                            let jumps = session.undo.len().saturating_sub(1 + i);
                            for _ in 0..jumps {
                                session.undo(world);
                            }
                            chosen = true;
                        }
                    }
                    RibbonPopup::Bookmarks => {
                        ui.label(egui::RichText::new("Закладки ракурса").weak());
                        ui.separator();
                        // Снапшот подписей кладёт App перед кадром; выбор
                        // уходит флагом — ракурс применяет App после кадра
                        // (camera_bookmark_restore, та же семантика, что у
                        // хоткея 1..9).
                        let mut jump: Option<usize> = None;
                        for (i, slot) in session.bookmark_slots.iter().enumerate() {
                            match slot {
                                Some(label) => {
                                    if ui.button(format!("{} · {}", i + 1, label)).clicked() {
                                        jump = Some(i);
                                    }
                                }
                                None => {
                                    ui.add_enabled(
                                        false,
                                        egui::Button::new(format!("{} · пусто", i + 1)),
                                    );
                                }
                            }
                        }
                        ui.separator();
                        ui.weak("Ctrl+1..9 — сохранить текущий ракурс");
                        if let Some(i) = jump {
                            session.pending_bookmark_jump = Some(i);
                            chosen = true;
                        }
                    }
                }
            });
        });
    // Клик ЛКМ мимо закрывает (в rect попапа клик обработан его кнопками).
    // Кадр открытия пропускаем: тот же клик стоит на пункте-опенере —
    // это не «мимо» (иначе попап закрывался бы мгновенно).
    let just_opened = session.ribbon.popup_just_opened;
    session.ribbon.popup_just_opened = false;
    let miss = !just_opened
        && ctx.input(|i| {
            let in_rect = i
                .pointer
                .interact_pos()
                .is_some_and(|p| resp.response.rect.contains(p));
            i.pointer.button_clicked(egui::PointerButton::Primary) && !in_rect
        });
    if chosen || miss {
        session.ribbon.popup = None;
    }
}

// ─── Примитивы ленты ───────────────────────────────────────────────────────

/// Группа ленты: ряд мишеней + заголовок снизу справа (чанкинг по Миллеру,
/// подпись группы вторична). Заголовок рисует painter — НЕ through_layout:
/// вложенные with_layout/right_to_left в egui 0.36 сдвигают плейсер
/// родительской строки (следующие группы уезжали за правый край экрана,
/// регресс ловился стражем ribbon_hud_toggle).
fn rib_group(ui: &mut egui::Ui, title: &str, add_items: impl FnOnce(&mut egui::Ui)) {
    let group = ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = 2.0;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            add_items(ui);
        });
        // Полоса под заголовок (текст — painter'ом, см. ниже).
        ui.add_space(11.0);
    });
    let rect = group.response.rect;
    let painter = ui.painter();
    let galley = painter.layout_no_wrap(
        title.to_owned(),
        egui::FontId::proportional(10.0),
        theme::GHOST,
    );
    let size = galley.size();
    painter.galley(
        egui::pos2(rect.right() - size.x - 1.0, rect.bottom() - size.y),
        galley,
        theme::GHOST,
    );
}

/// Мишень пункта ленты: иконка сверху, подпись снизу (recognition over
/// recall — в ленте всё подписано). `active` — вжатое состояние тоггла/
/// радио-режима (подсветка ACCENT). Возвращает Response клика (disabled —
/// hover-only).
fn rib_item(
    ui: &mut egui::Ui,
    enabled: bool,
    active: bool,
    icon: RibIcon,
    label: &str,
    tip: &str,
) -> egui::Response {
    rib_item_sized(ui, ITEM_W, enabled, active, icon, label, tip)
}

fn rib_item_sized(
    ui: &mut egui::Ui,
    width: f32,
    enabled: bool,
    active: bool,
    icon: RibIcon,
    label: &str,
    tip: &str,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(width, ITEM_H),
        if enabled {
            egui::Sense::click()
        } else {
            egui::Sense::hover()
        },
    );
    let painter = ui.painter();
    if active && enabled {
        painter.rect_filled(rect, ITEM_RADIUS, theme::ACCENT_FILL);
    } else if enabled && response.hovered() {
        painter.rect_filled(rect, ITEM_RADIUS, theme::HOVER_BG);
    }
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(("probe ribbon item rect", label)),
            response.rect,
        )
    });
    let color = if enabled {
        theme::GHOST
    } else {
        theme::ICON_FAINT
    };
    let icon_color = if !enabled {
        theme::ICON_FAINT
    } else if active {
        theme::ACCENT
    } else {
        theme::TEXT_STRONG
    };
    let icon_rect = egui::Rect::from_center_size(
        rect.center_top() + egui::vec2(0.0, 11.0),
        egui::vec2(20.0, 20.0),
    );
    paint_rib_icon(painter, icon_rect, icon_color, icon);
    painter.text(
        rect.center_bottom(),
        egui::Align2::CENTER_BOTTOM,
        label,
        egui::FontId::proportional(10.0),
        color,
    );
    response.on_hover_text(tip)
}

/// Ячейка ленты нестандартной ширины (ComboBox, ряд мини-кнопок):
/// виджет сверху, подпись снизу — как у rib_item.
fn rib_cell(ui: &mut egui::Ui, w: f32, label: &str, add_widget: impl FnOnce(&mut egui::Ui)) {
    let (rect, _response) = ui.allocate_exact_size(egui::vec2(w, ITEM_H), egui::Sense::hover());
    let widget_rect = egui::Rect::from_min_size(
        rect.left_top() + egui::vec2(0.0, 2.0),
        egui::vec2(w, ITEM_H - 14.0),
    );
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(widget_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    add_widget(&mut child);
    ui.painter().text(
        rect.center_bottom(),
        egui::Align2::CENTER_BOTTOM,
        label,
        egui::FontId::proportional(10.0),
        theme::GHOST,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Кадр ленты headless: тексты с rect (для кликов) и rect панелей.
    struct Frame {
        texts: Vec<String>,
        places: Vec<(String, egui::Rect)>,
        rect: Option<egui::Rect>,
    }

    fn run(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
    ) -> Frame {
        run_sized(ctx, world, session, events, 1920.0, 1080.0)
    }

    fn run_sized(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        events: Vec<egui::Event>,
        width: f32,
        height: f32,
    ) -> Frame {
        let mut raw = egui::RawInput::default();
        // 1920×1080: ширина с запасом под самый широкий таб («Игра» +
        // «Качество» с ComboBox) — иначе правый край контента уходит за
        // screen_rect и пункты там не получают ховер/клик.
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(width, height),
        ));
        // RawInput coordinates are logical points; the harness may specify a physical DPI.
        if let Some(ppp) = ctx.data(|d| d.get_temp::<f32>(egui::Id::new("ribbon test dpi"))) {
            raw.viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(ppp);
        }
        raw.events = events;
        let mut rect = None;
        let mut full = ctx.run_ui(raw, |ui| {
            rect = ribbon_ui(ui, world, session, false);
            // Попап рисует frame.rs после всех панелей — в тесте тоже.
            ribbon_popup_ui(ui, world, session);
        });
        full.textures_delta.clear();
        let mut texts = Vec::new();
        let mut places = Vec::new();
        for c in &full.shapes {
            if let egui::epaint::Shape::Text(t) = &c.shape {
                texts.push(t.galley.job.text.clone());
                // Painter::text кладёт в TextShape.pos левый верхний угол
                // (anchor.anchor_size → rect.min) — прямоугольник текста
                // восстанавливается тривиально.
                places.push((
                    t.galley.job.text.clone(),
                    egui::Rect::from_min_size(t.pos, t.galley.size()),
                ));
            }
        }
        Frame {
            texts,
            places,
            rect,
        }
    }

    /// События клика по центру текстовой подписи из пробы кадра.
    fn click_events(probe: &Frame, text: &str) -> Vec<egui::Event> {
        let r = probe
            .places
            .iter()
            .find(|(t, _)| t == text)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| panic!("подпись «{text}» не найдена: {:?}", probe.texts));
        let c = r.center();
        vec![
            egui::Event::PointerMoved(c),
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos: c,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    /// Дымовой тест иконок: каждая отрисовывается без паники и даёт шейпы.
    #[test]
    fn ribbon_debug_controls_separate_at_native_and_double_dpi() {
        use graphon_render::DebugView;
        for dpi in [1.0_f32, 2.0] {
            let ctx = egui::Context::default();
            ctx.data_mut(|d| d.insert_temp(egui::Id::new("ribbon test dpi"), dpi));
            let (w, h) = (1280.0 / dpi, 720.0 / dpi);
            let mut session = crate::editor::test_session();
            session.ribbon.tab = RibbonTab::View;
            let mut world = World::new();
            let mut alife = world.project.alife.settings();
            alife.enabled = true;
            world.project.alife = graphon_simulation::SimulationConfig::try_new(alife).unwrap();
            let names = [
                "назад",
                "вперёд",
                "fwd mask",
                "граф симуляции",
                "Simulation LOD",
                "сетка",
            ];
            let item = |name: &str| {
                ctx.data(|d| {
                    d.get_temp::<egui::Rect>(egui::Id::new(("probe ribbon item rect", name)))
                })
                .unwrap()
            };
            let selected = || {
                ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new("probe debug combo rect")))
                    .unwrap()
            };
            let mut first = None;
            let longest = *DebugView::ALL
                .iter()
                .filter(|v| v.category() != graphon_render::DebugCategory::Transparency)
                .max_by_key(|v| v.as_str().len())
                .unwrap();
            let mut errors = Vec::new();
            for v in [DebugView::Final, DebugView::RefractionChange, longest] {
                world.debug_view = v;
                run_sized(&ctx, &mut world, &mut session, vec![], w, h);
                let f = run_sized(&ctx, &mut world, &mut session, vec![], w, h);
                assert!((ctx.pixels_per_point() - dpi).abs() < 0.01);
                let combo = selected();
                let mut right = combo.right();
                for name in names {
                    let bbox = item(name);
                    let (_, txt) = f.places.iter().find(|(t, _)| t == name).unwrap();
                    if bbox.left() < right - 0.1
                        || txt.left() < bbox.left() - 0.1
                        || txt.right() > bbox.right() + 0.1
                        || bbox.right() > w
                    {
                        errors.push(format!("{} @{}x {}: previous right {:.1}, cell {:.1}..{:.1}, text {:.1}..{:.1}, screen {w}",v.as_str(),dpi,name,right,bbox.left(),bbox.right(),txt.left(),txt.right()));
                    }
                    right = bbox.right();
                }
                if let Some(width) = first {
                    if (combo.width() - width as f32).abs() > 1.0 {
                        errors.push(format!("unstable combo: {width} -> {}", combo.width()));
                    }
                } else {
                    first = Some(combo.width());
                }
            }
            println!(
                "dpi={dpi} combo={}..{}, back={}..{}, grid={}..{}",
                selected().left(),
                selected().right(),
                item("назад").left(),
                item("назад").right(),
                item("сетка").left(),
                item("сетка").right()
            );
            assert!(errors.is_empty(), "{}", errors.join("\n"));
            world.debug_view = DebugView::RefractionChange;
            for name in names.into_iter().take(5) {
                let f = run_sized(&ctx, &mut world, &mut session, vec![], w, h);
                run_sized(&ctx, &mut world, &mut session, click_events(&f, name), w, h);
                match name {
                    "назад" => assert_eq!(world.debug_view, DebugView::TransparentResolved),
                    "вперёд" => assert_eq!(world.debug_view, DebugView::RefractionChange),
                    "fwd mask" => assert!(world.forward_mask_debug),
                    "граф симуляции" => {
                        assert!(crate::editor::simulation_global_graph::is_open(&ctx))
                    }
                    "Simulation LOD" => assert!(crate::editor::simulation_lod_panel::is_open(&ctx)),
                    _ => unreachable!(),
                }
            }
        }
    }

    /// The new group at the end of the actual scrollable combo remains reachable
    /// at a normal editor window size (not merely present in the debug enum).
    #[test]
    fn ribbon_transparency_debug_scroll_select() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.ribbon.tab = RibbonTab::View;
        let mut world = World::new();
        let mut frame = |events| run_sized(&ctx, &mut world, &mut session, events, 1280., 720.);
        frame(vec![]);
        let f = frame(vec![]);
        let caption = f
            .places
            .iter()
            .find(|(t, _)| t == "final")
            .expect("current debug view");
        let anchor = caption.1.center();
        frame(click_events(&f, &caption.0));
        frame(vec![]);
        let pointer = anchor + egui::vec2(0., 75.);
        frame(vec![egui::Event::PointerMoved(pointer)]);
        for _ in 0..5 {
            frame(vec![egui::Event::MouseWheel {
                unit: egui::MouseWheelUnit::Point,
                delta: egui::vec2(0., -1800.),
                modifiers: egui::Modifiers::default(),
                phase: egui::TouchPhase::Move,
            }]);
        }
        let mut f = frame(vec![]);
        for _ in 0..12 {
            f = frame(vec![]);
        }
        let row = f
            .places
            .iter()
            .find(|(title, _)| title.starts_with("refraction_change") && title.contains("HDR"))
            .expect("visible refraction diagnostic");
        assert!(row.1.center().y < 720.0);
        frame(click_events(&f, &row.0));
        assert_eq!(
            world.debug_view,
            graphon_render::DebugView::RefractionChange
        );
    }

    #[test]
    fn ribbon_icons_paint_all() {
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(400.0, 400.0),
        ));
        let mut full = ctx.run_ui(raw, |ui| {
            let painter = ui.painter();
            for (i, icon) in RibIcon::ALL.iter().enumerate() {
                let rect = egui::Rect::from_min_size(
                    egui::pos2(10.0 + (i % 7) as f32 * 52.0, 10.0 + (i / 7) as f32 * 52.0),
                    egui::vec2(20.0, 20.0),
                );
                paint_rib_icon(painter, rect, theme::TEXT_STRONG, *icon);
            }
        });
        full.textures_delta.clear();
        let shapes_before = full.shapes.len();
        assert!(
            shapes_before >= RibIcon::ALL.len(),
            "каждая иконка должна дать хотя бы один шейп: {shapes_before}"
        );
    }

    /// Страж: лента с реальными командами в кадре — все табы и опорные
    /// пункты активного таба по умолчанию (Создать) видны; высота полная.
    #[test]
    fn ribbon_visible_headless() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let r = f.rect.expect("rect ленты для гейта мыши");
        assert!(
            (r.height() - (TAB_ROW_H + BODY_H)).abs() < 2.0,
            "высота ленты {} ≠ {} (табы {} + тело {})",
            r.height(),
            TAB_ROW_H + BODY_H,
            TAB_ROW_H,
            BODY_H
        );
        for needle in [
            "Файл",
            "Создать",
            "Редактирование",
            "Вид",
            "Игра",
            "Качество",
            // Опорные пункты активного таба (хвост IA):
            "Примитивы",
            "Тор",
            "пустышка",
            "префаб",
            // Группа «UI и объёмы» (перенос из футера «Иерархии»):
            "UI и объёмы",
            "canvas",
            "пост-вольюм",
            "туман",
            "Свернуть",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра: {:?}",
                f.texts
            );
        }
    }

    /// Страж: свёрнутая лента — только строка табов, тело не рисуется.
    #[test]
    fn ribbon_collapsed_is_tabs_only() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.ribbon.collapsed = true;
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let r = f.rect.expect("rect ленты для гейта мыши");
        assert!(
            r.height() < TAB_ROW_H + 2.0,
            "свёрнутая лента должна быть строкой табов, высота {}",
            r.height()
        );
        assert!(
            !f.texts.iter().any(|t| t.contains("Примитивы")),
            "тело ленты не должно рисоваться в свёрнутом виде: {:?}",
            f.texts
        );
        assert!(
            f.texts.iter().any(|t| t.contains("Создать")),
            "табы должны остаться: {:?}",
            f.texts
        );
    }

    /// Клик по табу «Вид» переключает раздел: группы тела меняются.
    /// Хит-тест кадра N идёт по виджетам кадра N-1 — прогрев обязателен.
    /// Опорные подписи — снизу сгиба: «Камера» — последняя группа таба
    /// (закладки/сброс/клип-плоскости).
    #[test]
    fn ribbon_tab_click_switches_tab() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let f = run(&ctx, &mut world, &mut session, vec![]);
        assert_eq!(session.ribbon.tab, RibbonTab::View, "таб не переключился");
        for needle in [
            "Debug-виды",
            // Группа «Сетка»: селектор режима привязки (сетка/точки).
            "привязка",
            "точки",
            // Последняя группа «Камера»: сброс вида + клип-плоскости.
            "сброс",
            "клип near/far",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "«{needle}» пропал из кадра таба «Вид»: {:?}",
                f.texts
            );
        }
        assert!(
            !f.texts.iter().any(|t| t.contains("Примитивы")),
            "группы таба «Создать» должны уйти: {:?}",
            f.texts
        );
    }

    /// Страж (Э3 v2 forward_lit): пункт «fwd mask» в табе «Вид» виден и
    /// тоглит world.forward_mask_debug (подсветка forward-пикселей в
    /// композите). Лента — Panel::top, плавающего варианта нет; хвост таба
    /// («Камера») покрыт стражом выше.
    #[test]
    fn ribbon_forward_mask_toggle() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        // Прогрев хит-теста после смены таба (виджеты кадра N-1).
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("fwd mask")),
            "пункт «fwd mask» пропал из таба «Вид»: {:?}",
            probe.texts
        );
        assert!(
            !world.forward_mask_debug,
            "подсветка не выключена по умолчанию"
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "fwd mask"),
        );
        assert!(
            world.forward_mask_debug,
            "клик по «fwd mask» не включил подсветку forward-пикселей"
        );
    }

    /// Клик по «Куб» спавнит объект и пишет undo; в Play пункт мёртв.
    /// World::new() строит стартовую сцену — считаем от её базовой длины.
    #[test]
    fn ribbon_spawn_cube_and_play_gate() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let base = world.instances.len();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Куб"));
        assert_eq!(
            world.instances.len(),
            base + 1,
            "куб должен появиться в мире после клика"
        );
        assert_eq!(session.undo.len(), 1, "спавн пишет undo-запись");
        // В Play тот же пункт disabled (hover-only) — спавна нет.
        let mut world_play = World::new();
        world_play.playing = true;
        let base_play = world_play.instances.len();
        let probe_play = run(&ctx, &mut world_play, &mut session, vec![]);
        run(
            &ctx,
            &mut world_play,
            &mut session,
            click_events(&probe_play, "Куб"),
        );
        assert_eq!(
            world_play.instances.len(),
            base_play,
            "в Play спавн с ленты заблокирован"
        );
    }

    /// Undo/redo с ленты откатывают и возвращают спавн.
    #[test]
    fn ribbon_undo_redo_roundtrip() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let base = world.instances.len();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Куб"));
        assert_eq!(world.instances.len(), base + 1);
        // Таб «Редактирование» → «отменить».
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "Редактирование"),
        );
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "отменить"),
        );
        assert_eq!(world.instances.len(), base, "отмена убирает куб");
        assert_eq!(session.redo.len(), 1);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "повторить"),
        );
        assert_eq!(world.instances.len(), base + 1, "повтор возвращает куб");
    }

    /// Popup истории: список меток, клик по метке прыгает (undo до неё),
    /// гейт растянут до низа экрана, клик мимо закрывает.
    #[test]
    fn ribbon_history_popup_jump_and_gate() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let base = world.instances.len();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Куб"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Куб"));
        assert_eq!(world.instances.len(), base + 2);
        // Таб «Редактирование» → «история▾».
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "Редактирование"),
        );
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "история▾"),
        );
        assert_eq!(
            session.ribbon.popup,
            Some(RibbonPopup::History),
            "попап истории не открылся"
        );
        // Кадр с открытым попапом: гейт растянут, метки на месте.
        let f = run(&ctx, &mut world, &mut session, vec![]);
        let r = f.rect.expect("rect гейта с попапом");
        assert!(
            r.height() > 500.0,
            "открытый попап должен растягивать гейт до низа экрана: {}",
            r.height()
        );
        assert!(
            f.texts.iter().any(|t| t.contains("История правок")),
            "заголовок попапа не виден: {:?}",
            f.texts
        );
        assert!(
            f.texts.iter().any(|t| t.contains("Спавн объекта")),
            "метки команд не видны: {:?}",
            f.texts
        );
        // Прыжок к первой метке: откачен только второй спавн (состояние
        // ПОСЛЕ команды 1 — стандарт семантики истории).
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "1. Спавн объекта"),
        );
        assert_eq!(
            world.instances.len(),
            base + 1,
            "прыжок к первой метке оставляет её спавн и откатывает последующие"
        );
        assert_eq!(session.ribbon.popup, None, "попап закрывается после выбора");
        // Клик мимо открывает заново и закрывает мимо-кликом.
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "история▾"),
        );
        run(&ctx, &mut world, &mut session, vec![]);
        let miss = egui::pos2(1500.0, 850.0);
        run(
            &ctx,
            &mut world,
            &mut session,
            vec![
                egui::Event::PointerMoved(miss),
                egui::Event::PointerButton {
                    pos: miss,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                },
                egui::Event::PointerButton {
                    pos: miss,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                },
            ],
        );
        assert_eq!(session.ribbon.popup, None, "мимо-клик закрывает попап");
    }

    /// Таб «Файл»: «сцена▾» открывает переключатель сцен проекта, активная
    /// помечена, клик по пункту грузит выбранную сцену (мультисценность:
    /// одна открытая сцена за раз, переход полной заменой мира).
    #[test]
    fn ribbon_scenes_popup_switch() {
        // list_scenes() сканирует assets/ от cwd процесса — входим в корень
        // репо под общим замком cwd-тестов (паттерн content_browser).
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let _lock = crate::content_browser::sg22i_material_files::CWD_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct CwdGuard(std::path::PathBuf);
        impl Drop for CwdGuard {
            fn drop(&mut self) {
                let _ = std::env::set_current_dir(&self.0);
            }
        }
        let prev = std::env::current_dir().unwrap();
        std::env::set_current_dir(&root).unwrap();
        let _cwd = CwdGuard(prev);

        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.scene_path = "assets/scenes/demo.ges".into();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Файл"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "сцена▾"),
        );
        assert_eq!(
            session.ribbon.popup,
            Some(RibbonPopup::Scenes),
            "попап сцен не открылся"
        );
        let f = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            f.texts.iter().any(|t| t.contains("Сцены проекта")),
            "заголовок попапа не виден: {:?}",
            f.texts
        );
        assert!(
            f.texts.iter().any(|t| t.contains("anim_smoke")),
            "список сцен не виден: {:?}",
            f.texts
        );
        // Клик по видимой сцене списка: переключение, попап закрылся, сцена
        // чиста. Берём верхний элемент: в assets/scenes много сцен, и
        // play_smoke уходит ниже 300-пиксельного валика ScrollArea.
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "anim_smoke"),
        );
        assert!(
            session.ribbon.popup.is_none(),
            "попап закрывается после выбора"
        );
        assert!(
            world
                .scene_path
                .replace('\\', "/")
                .ends_with("assets/scenes/anim_smoke.ges"),
            "открыта выбранная сцена: {}",
            world.scene_path
        );
        assert!(!session.is_dirty(), "загруженная сцена чиста");
    }

    /// ПР4: таб «Игра» → «проект▾» открывает попап проекта (сводка,
    /// «Параметры проекта…», «▶ Играть из стартовой»); клик по параметрам
    /// ставит project_open и закрывает попап.
    #[test]
    fn ribbon_game_project_popup() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Игра"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "проект▾"),
        );
        assert_eq!(
            session.ribbon.popup,
            Some(RibbonPopup::Project),
            "попап проекта не открылся"
        );
        let f = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            f.texts.iter().any(|t| t.contains("Параметры проекта")),
            "кнопка параметров не видна: {:?}",
            f.texts
        );
        assert!(
            f.texts.iter().any(|t| t.contains("Играть из стартовой")),
            "кнопка стартовой сцены не видна: {:?}",
            f.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&f, "Параметры проекта…"),
        );
        assert!(session.project_open, "окно «Проект» открывается");
        assert!(
            session.ribbon.popup.is_none(),
            "попап закрывается после выбора"
        );
    }

    /// Меню кнопки «Играть» (постоянный кластер): открывается по «▾»,
    /// все пункты видны; «▶ Играть (F5)» входит в Play и закрывает меню.
    #[test]
    fn ribbon_play_popup_menu_visible_and_enters_play() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "▾"));
        assert_eq!(
            session.ribbon.popup,
            Some(RibbonPopup::Play),
            "меню Play не открылось"
        );
        let f = run(&ctx, &mut world, &mut session, vec![]);
        // Опорные подписи — снизу меню: продолжение сейва и сборка.
        for needle in [
            "Играть из стартовой сцены",
            "Продолжить с последнего сейва",
            "Шаг кадра",
            "Собрать и запустить",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "пункт «{needle}» не виден: {:?}",
                f.texts
            );
        }
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&f, "▶ Играть (F5)"),
        );
        assert!(world.playing, "клик по «Играть (F5)» входит в Play");
        assert!(
            session.ribbon.popup.is_none(),
            "меню закрывается после выбора"
        );
    }

    /// Таб «Файл»: пункт «настройки» (группа «Редактор») открывает окно
    /// настроек редактора.
    #[test]
    fn ribbon_file_opens_settings_window() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Файл"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "настройки"),
        );
        assert!(session.settings_open, "окно «Настройки» не открылось");
    }

    /// Таб «Вид»: кнопка «вперёд» листает debug-режим.
    #[test]
    fn ribbon_debug_nav() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let before = world.debug_view;
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "вперёд"),
        );
        assert_ne!(world.debug_view, before, "debug-режим не переключился");
    }

    /// Таб «Вид»: слайдеры диапазона глубины атласа (Shadow Range
    /// Min/Max) видимы ТОЛЬКО при debug-режиме ShadowAtlas — в прочих
    /// режимах их в кадре нет (иначе сбивают раскладку ленты).
    #[test]
    fn ribbon_shadow_range_sliders_only_in_atlas_mode() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));

        // Нижний режим (Final по умолчанию): слайдеров нет.
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().all(|t| !t.contains("Shadow Range")),
            "слайдеры диапазона видны не у атласа: {:?}",
            probe.texts
        );

        // Включаем вид атласа напрямую — слайдеры появляются.
        world.debug_view = graphon_render::DebugView::ShadowAtlas;
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        for needle in ["Shadow Range Min", "Shadow Range Max"] {
            assert!(
                probe.texts.iter().any(|t| t.contains(needle)),
                "слайдер «{needle}» не виден у ShadowAtlas: {:?}",
                probe.texts
            );
        }
    }

    /// Таб «Игра»: играть/стоп переключают симуляцию, пауза вжимается.
    #[test]
    fn ribbon_play_pause_stop() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Игра"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "играть"),
        );
        assert!(world.playing, "играть не включил Play");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "пауза"),
        );
        assert!(world.paused, "пауза не вжалась");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "стоп"));
        assert!(!world.playing, "стоп не выключил Play");
    }

    /// Привязка через выбор цели (этап 3): якорь прикрепляется к цели,
    /// само-прикрепление — no-op.
    #[test]
    fn ribbon_attach_anchor_flow() {
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        let base = world.instances.len();
        session.add_object(&mut world, (100.0, 100.0), "cube");
        session.add_object(&mut world, (500.0, 400.0), "cube");
        let child = base;
        let target = base + 1;
        session.select_entity_slot(&world, crate::world::EntitySlot::Object(child));
        session.attach_pick = true;
        session.attach_anchor_to(&mut world, crate::world::EntitySlot::Object(target));
        assert_eq!(
            world.instances[child].parent,
            Some(world.instances[target].id),
            "якорь должен стать ребёнком цели"
        );
        // Цель = сам выделенный: отмена, parent не трогаем.
        let parent_before = world.instances[child].parent;
        session.attach_anchor_to(&mut world, crate::world::EntitySlot::Object(child));
        assert_eq!(world.instances[child].parent, parent_before);
    }

    /// Сброс вида камеры (таб «Вид»): free-cam и сдвиги орбиты возвращаются
    /// к ракурсу свежего мира.
    #[test]
    fn ribbon_camera_reset_restores_default_view() {
        let mut world = World::new();
        let default_pos = world.camera_position();
        world.enable_free_camera();
        world.set_free_camera(glam::vec3(1.0, 2.0, 3.0), glam::vec3(0.0, 0.0, 1.0));
        assert_ne!(world.camera_position(), default_pos);
        world.reset_camera_view();
        assert!(!world.free_cam, "сброс выходит из free-cam");
        assert_eq!(
            world.camera_position(),
            default_pos,
            "орбитальный ракурс = ракурс свежей сцены"
        );
    }

    /// Тогл «Кости» (таб «Вид», группа «Оверлеи», этап 54): переключает
    /// session.show_skeleton; по умолчанию скелет включён. Подпись «кости»
    /// присутствует в кадре — охват видимости пункта (страж ловит обрезку
    /// группы за правый край: 1920 px ширины хватает всем табам).
    #[test]
    fn ribbon_skeleton_toggle() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        assert!(session.show_skeleton, "скелет по умолчанию включён");
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("кости")),
            "пункт «кости» должен быть в ленте «Вид»: {:?}",
            probe.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "кости"),
        );
        assert!(!session.show_skeleton, "тогл гасит скелет");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "кости"),
        );
        assert!(session.show_skeleton, "повторный тогл возвращает скелет");
    }

    /// Тогл «Коллайдеры» (таб «Вид», группа «Оверлеи»): переключает
    /// session.show_colliders; по умолчанию оверлей включён. Подпись
    /// «коллайдеры» присутствует в кадре — охват видимости пункта (страж
    /// ловит обрезку группы за правый край ленты).
    #[test]
    fn ribbon_colliders_toggle() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        assert!(session.show_colliders, "коллайдеры по умолчанию включены");
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("коллайдеры")),
            "пункт «коллайдеры» должен быть в ленте «Вид»: {:?}",
            probe.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "коллайдеры"),
        );
        assert!(!session.show_colliders, "тогл гасит оверлей коллайдеров");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "коллайдеры"),
        );
        assert!(session.show_colliders, "повторный тогл возвращает оверлей");
    }

    /// Тумблер «навмеш» в «Вид» → «Оверлеи»: переключает show_navmesh.
    #[test]
    fn ribbon_navmesh_toggle() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        assert!(session.show_navmesh, "навмеш по умолчанию включён");
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("навмеш")),
            "пункт «навмеш» должен быть в ленте «Вид»: {:?}",
            probe.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "навмеш"),
        );
        assert!(!session.show_navmesh, "тогл гасит оверлей навмеша");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "навмеш"),
        );
        assert!(session.show_navmesh, "повторный тогл возвращает оверлей");
    }

    #[test]
    fn alife_graph_debug_ribbon_button_toggles_window() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        world.project = crate::project::ProjectSettings::from_gproj_str(
            "name: A-Life UI Test\nalife:\n  enabled: true\n",
        )
        .unwrap();
        session.ribbon.tab = RibbonTab::View;
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(probe.texts.iter().any(|t| t == "граф симуляции"));
        assert!(!crate::editor::simulation_global_graph::is_open(&ctx));
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "граф симуляции"),
        );
        assert!(crate::editor::simulation_global_graph::is_open(&ctx));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "граф симуляции"),
        );
        assert!(!crate::editor::simulation_global_graph::is_open(&ctx));
    }

    /// AI-оверлей не меняет кадр по умолчанию и включается из группы
    /// «Оверлеи» вместе с остальными визуальными диагностиками.
    #[test]
    fn ribbon_ai_debug_toggle() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        assert!(!session.show_ai_debug);
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|text| text == "ИИ"),
            "пункт «ИИ» должен быть виден: {:?}",
            probe.texts
        );
        run(&ctx, &mut world, &mut session, click_events(&probe, "ИИ"));
        assert!(session.show_ai_debug);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "ИИ"));
        assert!(!session.show_ai_debug);

        for (width, height) in [(1280.0, 720.0), (3840.0, 2160.0)] {
            let probe = run_sized(&ctx, &mut world, &mut session, vec![], width, height);
            let label = probe
                .places
                .iter()
                .find(|(text, _)| text == "ИИ")
                .unwrap_or_else(|| panic!("«ИИ» отсутствует при {width}x{height}"));
            assert!(
                label.1.left() >= 0.0 && label.1.right() <= width,
                "«ИИ» обрезан при {width}x{height}: {:?}",
                label.1
            );
        }
    }

    /// Постоянный кластер (этап 5): ▶ Играть и 💾 Сохранить живут в строке
    /// табов и работают на любом табе — без переключения раздела.
    #[test]
    fn ribbon_play_cluster_on_any_tab() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        // Дефолтный таб «Создать» — кластер на месте.
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("▶ Играть")),
            "кластер должен быть виден на табе «Создать»: {:?}",
            probe.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "▶ Играть"),
        );
        assert!(world.playing, "кластер «Играть» включает Play");
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "⏹ Стоп"),
        );
        assert!(!world.playing, "кластер «Стоп» выключает Play");
        // 💾 дизейблится в Play (hover-only) — клик не пишет файл/тост.
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("💾 Сохранить")),
            "кнопка «Сохранить» должна быть в кластере: {:?}",
            probe.texts
        );
    }

    /// Попап закладок (таб «Вид»): занятый слот ставит pending_bookmark_jump,
    /// пустой неактивен, в Play доступ закрыт.
    #[test]
    fn editor_camera_projection_menu_axes_visible_and_clickable() {
        let ctx=egui::Context::default();
        let mut s=crate::editor::test_session(); let mut w=World::new();
        s.ribbon.tab=RibbonTab::View;
        run(&ctx,&mut w,&mut s,vec![]);
        let f=run(&ctx,&mut w,&mut s,vec![]);
        run(&ctx,&mut w,&mut s,click_events(&f,"Проекция"));
        let f=run(&ctx,&mut w,&mut s,vec![]);
        for label in ["Перспектива","Ортография","Сбросить фокус","Спереди","Сзади","Слева","Справа","Сверху","Снизу"] {
            assert!(f.texts.iter().any(|t| t.contains(label)),"missing {label}: {:?}",f.texts);
        }
        run(&ctx,&mut w,&mut s,click_events(&f,"Сверху"));
        assert!(w.is_editor_orthographic());
        let (_,v,_) = w.camera(1.6,50.0,0.1,80.);
        assert!((-v.row(2).truncate()).dot(glam::Vec3::NEG_Y)>0.99999);
    }

    #[test]
    fn ribbon_bookmarks_popup_jump_gate() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        let mut world = World::new();
        session.bookmark_slots[2] = Some("орбита r25 h10".to_string());
        run(&ctx, &mut world, &mut session, vec![]);
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(&ctx, &mut world, &mut session, click_events(&probe, "Вид"));
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t.contains("закладки▾")),
            "пункт «закладки▾» должен быть на табе «Вид»: {:?}",
            probe.texts
        );
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "закладки▾"),
        );
        assert_eq!(
            session.ribbon.popup,
            Some(RibbonPopup::Bookmarks),
            "попап закладок не открылся"
        );
        // Кадр с открытым попапом: заголовок, занятый и пустой слоты,
        // подсказка хоткея записи.
        let f = run(&ctx, &mut world, &mut session, vec![]);
        for needle in [
            "Закладки ракурса",
            "3 · орбита r25 h10",
            "1 · пусто",
            "Ctrl+1..9",
        ] {
            assert!(
                f.texts.iter().any(|t| t.contains(needle)),
                "«{needle}» не виден в попапе: {:?}",
                f.texts
            );
        }
        // Клик по занятому слоту: флаг перехода, попап закрыт.
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "3 · орбита r25 h10"),
        );
        assert_eq!(session.pending_bookmark_jump, Some(2));
        assert_eq!(session.ribbon.popup, None);
        // Клик по пустому слоту: add_enabled(false) — выбор не меняется.
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "закладки▾"),
        );
        let probe = run(&ctx, &mut world, &mut session, vec![]);
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "1 · пусто"),
        );
        assert_eq!(
            session.pending_bookmark_jump,
            Some(2),
            "пустой слот не перезаписывает выбор"
        );
        // Попап закрываем тогглом: таб «Вид» уже активен — клик по табу
        // свернул бы ленту (повторный клик по активному табу = коллапс).
        run(
            &ctx,
            &mut world,
            &mut session,
            click_events(&probe, "закладки▾"),
        );
        assert_eq!(session.ribbon.popup, None);
        // Гейт Play: пункт disabled (hover-only) — попап не открывается.
        let mut world_play = World::new();
        world_play.playing = true;
        let probe_play = run(&ctx, &mut world_play, &mut session, vec![]);
        run(
            &ctx,
            &mut world_play,
            &mut session,
            click_events(&probe_play, "закладки▾"),
        );
        assert_ne!(
            session.ribbon.popup,
            Some(RibbonPopup::Bookmarks),
            "в Play попап закладок не открывается"
        );
    }

    /// Подписи закладок: режим камеры + главная величина; None — всё пусто.
    #[test]
    fn ribbon_bookmark_labels_format() {
        let mut orbit = SceneCameraPrefs::default();
        orbit.orbit_radius = 24.6;
        orbit.orbit_height = 9.9;
        let mut free = SceneCameraPrefs::default();
        free.free_cam = true;
        free.pos = [1.0, 2.0, 3.0];
        let slots: [Option<SceneCameraPrefs>; 9] = [
            Some(orbit),
            None,
            None,
            None,
            Some(free),
            None,
            None,
            None,
            None,
        ];
        let labels = bookmark_labels(Some(&slots));
        assert_eq!(labels[0].as_deref(), Some("орбита r25 h10"));
        assert!(labels[1].is_none());
        assert_eq!(labels[4].as_deref(), Some("своб. (1; 2; 3)"));
        assert!(
            bookmark_labels(None).iter().all(|l| l.is_none()),
            "без записи сцены все слоты пустые"
        );
    }
}
