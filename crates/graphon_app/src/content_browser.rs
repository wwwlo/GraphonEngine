//! Content Browser (этап 9): нижняя док-панель в стиле Unreal Engine —
//! слева дерево папок `assets/`, справа сетка ассетов с превью, тулбар с
//! поиском и импортом.
//!
//! Модуль владеет только состоянием панели и её отрисовкой; действия над
//! миром (спавн, назначение текстуры, загрузка сцены, импорт в библиотеки)
//! идут через [`crate::editor::EditorSession`] — там же история undo.
//!
//! Пути ассетов всюду — строки с прямыми слэшами относительно корня
//! `assets/` (как в ссылках сцены: "meshes/crystal.gltf") — сохранение и
//! загрузка сессий стабильны между ОС. Виртуальная папка [`BUILTIN_REL`]
//! («Встроенные») показывает процедурные меши библиотеки.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use egui::{Color32, FontId, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};

use crate::editor::EditorSession;
use crate::world::World;

/// Корень ассетов на диске (относительно CWD — так же живут пути сцен).
pub const ROOT: &str = "assets";
/// Виртуальная папка дерева с процедурными мешами (не существует на диске).
pub const BUILTIN_REL: &str = ":builtin";

/// Размер тайла сетки (иконка) и его ширина вместе с подписью.
const TILE: Vec2 = vec2(92.0, 92.0);
const TILE_W: f32 = 96.0;
const LABEL_H: f32 = 16.0;

// ─── Палитра (тёмная, в духе UE) ─────────────────────────────────────────

const TILE_BG: Color32 = Color32::from_rgb(0x2a, 0x2b, 0x2e);
const TILE_BG_HOVER: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);
const ACCENT: Color32 = Color32::from_rgb(0x38, 0xa0, 0xff);
const FOLDER_COLOR: Color32 = Color32::from_rgb(0xd9, 0xa9, 0x4b);
const SCENE_COLOR: Color32 = Color32::from_rgb(0x9f, 0xd0, 0x7f);
const GHOST: Color32 = Color32::from_rgb(0x8a, 0x8e, 0x96);

// ─── Модель ассетов ──────────────────────────────────────────────────────

/// Тип ассета (классификация по расширению; нераспознанные файлы не
/// показываются вовсе — служебные .bin рядом с .gltf, временные файлы).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssetKind {
    Folder,
    /// glTF/GLB — на диске; сетка раскрывает файл в тайлы по мешам внутри.
    Mesh,
    /// PNG-альбедо.
    Texture,
    /// Сцена RON.
    Scene,
}

/// Запись листинга: имя, путь относительно корня (с «/»), тип.
#[derive(Clone, Debug)]
pub struct AssetEntry {
    pub name: String,
    pub rel: String,
    pub kind: AssetKind,
}

/// Классификация файла по расширению имени. None — файл скрыт из браузера.
pub fn classify(file_name: &str) -> Option<AssetKind> {
    let ext = Path::new(file_name)
        .extension()?
        .to_str()?
        .to_ascii_lowercase();
    match ext.as_str() {
        "gltf" | "glb" => Some(AssetKind::Mesh),
        "png" => Some(AssetKind::Texture),
        "ron" => Some(AssetKind::Scene),
        _ => None,
    }
}

/// Подкаталог корня для типа ассета (куда импорт кладёт файл).
pub fn subdir_of(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh => "meshes",
        AssetKind::Texture => "textures",
        AssetKind::Scene => "scenes",
        AssetKind::Folder => "",
    }
}

/// Листинг папки: сначала подпапки, затем файлы (в обоих — по алфавиту без
/// учёта регистра). Скрытые/служебные файлы отсеяны классификацией.
pub fn scan_dir(root: &Path, rel: &str) -> Vec<AssetEntry> {
    let dir = if rel.is_empty() {
        root.to_path_buf()
    } else {
        root.join(rel)
    };
    let Ok(read) = std::fs::read_dir(&dir) else {
        return Vec::new();
    };
    let (mut folders, mut files) = (Vec::new(), Vec::new());
    for e in read.flatten() {
        let Ok(ft) = e.file_type() else { continue };
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let child = if rel.is_empty() {
            name.clone()
        } else {
            format!("{rel}/{name}")
        };
        let entry = |kind| AssetEntry { name: name.clone(), rel: child.clone(), kind };
        if ft.is_dir() {
            folders.push(entry(AssetKind::Folder));
        } else if let Some(kind) = classify(&name) {
            files.push(entry(kind));
        }
    }
    let by_name = |a: &AssetEntry, b: &AssetEntry| a.name.to_lowercase().cmp(&b.name.to_lowercase());
    folders.sort_by(by_name);
    files.sort_by(by_name);
    folders.extend(files);
    folders
}

/// Все папки дерева (дерево рисуется по кэшу, без ре-скана каждый кадр).
pub fn walk_dirs(root: &Path, rel: &str, out: &mut Vec<String>) {
    for e in scan_dir(root, rel) {
        if e.kind == AssetKind::Folder {
            out.push(e.rel.clone());
            walk_dirs(root, &e.rel, out);
        }
    }
}

/// Рекурсивный обход файлов корня (поиск — плоский список по всему дереву).
pub fn walk_files(root: &Path, rel: &str, out: &mut Vec<AssetEntry>) {
    for e in scan_dir(root, rel) {
        match e.kind {
            AssetKind::Folder => walk_files(root, &e.rel, out),
            _ => out.push(e),
        }
    }
}

/// Поиск по всему дереву: имя файла содержит подстроку (без регистра).
pub fn search_all(root: &Path, query: &str) -> Vec<AssetEntry> {
    let q = query.to_lowercase();
    let mut out = Vec::new();
    walk_files(root, "", &mut out);
    out.retain(|e| e.name.to_lowercase().contains(&q));
    out
}

/// Родительский путь rel-строки ("" у корневых).
fn parent_of(rel: &str) -> &str {
    rel.rsplit_once('/').map_or("", |(p, _)| p)
}

/// Последний сегмент rel-строки.
fn last_seg(rel: &str) -> &str {
    rel.rsplit('/').next().unwrap_or(rel)
}

/// Имена мешей внутри glTF-файла (JSON читается без загрузки буферов).
/// Неименованные получают «mesh_N»; нечитаемый файл — пустой список.
pub fn read_mesh_names(path: &Path) -> Vec<String> {
    let Ok(doc) = gltf::Gltf::open(path) else {
        return Vec::new();
    };
    doc.meshes()
        .enumerate()
        .map(|(i, m)| m.name().map_or_else(|| format!("mesh_{i}"), str::to_string))
        .collect()
}

// ─── Состояние панели ────────────────────────────────────────────────────

/// Состояние Content Browser (живёт в [`crate::editor::EditorSession`]).
#[derive(Default)]
pub struct Browser {
    /// Панель показана (Ctrl+B; F1 прячет весь UI — см. session.visible).
    pub open: bool,
    /// Показанная папка (rel от корня; "" — корень, [`BUILTIN_REL`] —
    /// процедурные меши).
    cwd: String,
    /// Раскрытые узлы дерева.
    expanded: HashSet<String>,
    /// Кэш листинга текущей папки/поиска (None — пересканировать).
    listing: Option<Vec<AssetEntry>>,
    /// Поиск по всему дереву (непустой — сетка показывает его результаты).
    search: String,
    /// Подсветка выбранного тайла (ключ = rel файла или ключ меша).
    selected: Option<String>,
    /// Кэш имён мешей glTF-файлов (rel → имена; пустой вектор — файл не
    /// читается, тайл один на файл).
    mesh_names: HashMap<String, Vec<String>>,
    /// Все папки дерева — кэш для дерева без ре-скана на кадр.
    tree_dirs: Vec<String>,
    /// Размер вьюпорта в физ. пикселях (кадр от build()) — точка спавна.
    pub win_px: (f32, f32),
}

impl Browser {
    /// Смена показанной папки: сброс поиска и листинга.
    fn navigate(&mut self, rel: &str) {
        self.cwd = rel.to_string();
        self.search.clear();
        self.listing = None;
    }

    /// Полная инвалидация кэшей (кнопка «Обновить», импорт).
    fn invalidate(&mut self) {
        self.listing = None;
        self.mesh_names.clear();
        self.tree_dirs.clear();
    }

    /// Готовый листинг для сетки: поиск по дереву либо текущая папка.
    fn ensure_listing(&mut self) {
        if self.listing.is_some() {
            return;
        }
        let root = PathBuf::from(ROOT);
        if self.search.trim().is_empty() {
            self.listing = Some(if self.cwd == BUILTIN_REL {
                Vec::new() // процедурные меши рисуются из мира
            } else {
                scan_dir(&root, &self.cwd)
            });
            if self.tree_dirs.is_empty() {
                let mut dirs = Vec::new();
                walk_dirs(&root, "", &mut dirs);
                self.tree_dirs = dirs;
            }
        } else {
            self.listing = Some(search_all(&root, self.search.trim()));
        }
    }

    /// Имена мешей glTF-файла (лениво, с кэшем). Пустой вектор — файл не
    /// разобран (сетка покажет один тайл на файл).
    fn mesh_names(&mut self, rel: &str) -> Vec<String> {
        if !self.mesh_names.contains_key(rel) {
            let names = read_mesh_names(&PathBuf::from(ROOT).join(rel));
            self.mesh_names.insert(rel.to_string(), names);
        }
        self.mesh_names.get(rel).cloned().unwrap_or_default()
    }
}

// ─── Отрисовка панели ────────────────────────────────────────────────────

/// Кадр Content Browser. Вызывается из `EditorUi::build` с корневым `Ui`
/// до гизмо и окон — панель резервирует нижнюю полосу, плавающие окна
/// ложатся поверх.
pub fn browser_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    session.browser.ensure_listing();
    let root = PathBuf::from(ROOT);

    egui::Panel::bottom("content_browser")
        .resizable(true)
        .default_size(260.0)
        .min_size(150.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                if ui.button("Обновить").clicked() {
                    session.browser.invalidate();
                }
                ui.separator();
                let search = ui.add(
                    egui::TextEdit::singleline(&mut session.browser.search)
                        .desired_width(170.0)
                        .hint_text("Поиск…"),
                );
                if search.changed() {
                    session.browser.listing = None;
                }
                ui.separator();
                let cwd = session.browser.cwd.clone();
                let crumbs = if cwd == BUILTIN_REL {
                    format!("{ROOT} › Встроенные")
                } else if cwd.is_empty() {
                    ROOT.to_string()
                } else {
                    format!("{ROOT} › {}", cwd.replace('/', " › "))
                };
                ui.label(crumbs);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.small(format!(
                        "Меши {} · Текстуры {}",
                        world.meshes.len(),
                        world.textures.len()
                    ));
                });
            });
            ui.separator();

            // Дерево слева, сетка — всё остальное.
            egui::Panel::left("content_browser_tree")
                .resizable(true)
                .default_size(190.0)
                .min_size(110.0)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                        tree_ui(ui, session);
                    });
                });

            egui::CentralPanel::no_frame()
                .show(ui, |ui| {
                    let entries = session.browser.listing.clone().unwrap_or_default();
                    let search_active = !session.browser.search.trim().is_empty();
                    let cwd = session.browser.cwd.clone();
                    egui::ScrollArea::both().auto_shrink(false).show(ui, |ui| {
                        ui.add_space(4.0);
                        ui.horizontal_wrapped(|ui| {
                            if !search_active && cwd == BUILTIN_REL {
                                builtin_tiles(ui, world, session);
                            } else {
                                for e in &entries {
                                    entry_tiles(ui, session, e);
                                }
                            }
                        });
                    });
                });
        });
    let _ = root;
}

/// Дерево папок: корень, виртуальные «Встроенные», затем поддерево каталогов.
fn tree_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let cwd = session.browser.cwd.clone();

    // Корень ассетов.
    ui.horizontal(|ui| {
        paint_folder_icon(ui);
        ui.add_space(2.0);
        if ui.selectable_label(cwd.is_empty(), ROOT).clicked() {
            session.browser.navigate("");
        }
    });
    // Виртуальная папка процедурных мешей.
    ui.horizontal(|ui| {
        paint_cube_icon(ui);
        ui.add_space(2.0);
        if ui.selectable_label(cwd == BUILTIN_REL, "Встроенные").clicked() {
            session.browser.navigate(BUILTIN_REL);
        }
    });

    // Поддерево каталогов из кэша (раскрытие — по треугольнику).
    let dirs = session.browser.tree_dirs.clone();
    tree_dir_rows(ui, session, &dirs, "", 0.0);
}

/// Строки поддерева каталогов с префиксом `parent`.
fn tree_dir_rows(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    dirs: &[String],
    parent: &str,
    depth: f32,
) {
    let cwd = session.browser.cwd.clone();
    for d in dirs.iter().filter(|d| parent_of(d) == parent) {
        let name = last_seg(d);
        ui.horizontal(|ui| {
            ui.add_space(depth * 14.0 + 2.0);
            // Треугольник раскрытия (рисован — глифы шрифта не гарантированы).
            let (tri, tri_resp) = ui.allocate_exact_size(vec2(13.0, 16.0), Sense::click());
            paint_triangle(ui.painter(), tri, session.browser.expanded.contains(d));
            if tri_resp.clicked() {
                if !session.browser.expanded.remove(d) {
                    session.browser.expanded.insert(d.clone());
                }
            }
            paint_folder_icon(ui);
            ui.add_space(2.0);
            if ui.selectable_label(cwd == *d, name).clicked() {
                session.browser.navigate(d);
                // Навигация по папке неявно раскрывает её ветку.
                session.browser.expanded.insert(d.clone());
            }
        });
        if session.browser.expanded.contains(d) {
            tree_dir_rows(ui, session, dirs, d, depth + 1.0);
        }
    }
}

/// Тайлы текущей папки: папки — навигация, файлы — по типу (действия над
/// мешами/текстурами/сценами — этап 9b).
fn entry_tiles(ui: &mut egui::Ui, session: &mut EditorSession, e: &AssetEntry) {
    match e.kind {
        AssetKind::Folder => {
            let rel = e.rel.clone();
            let resp = tile_frame(ui, session, &rel, &e.name, e.rel.clone(), |p, r| {
                paint_folder_big(p, r);
            });
            if resp.double_clicked() {
                session.browser.navigate(&rel);
                session.browser.expanded.insert(rel);
            }
        }
        AssetKind::Mesh => {
            // glTF-файл раскрывается в тайлы по мешам (ключ тайла = ключ
            // библиотеки «file:путь#имя», как в ссылках сцены).
            let names = session.browser.mesh_names(&e.rel);
            if names.is_empty() {
                let key = format!("file:{}", e.rel);
                tile_frame(ui, session, &key, &e.name, e.rel.clone(), |p, r| {
                    paint_mesh_placeholder(p, r);
                });
            } else {
                for name in names {
                    let key = format!("file:{}#{}", e.rel, name);
                    tile_frame(ui, session, &key, &name, key.clone(), |p, r| {
                        paint_mesh_placeholder(p, r);
                    });
                }
            }
        }
        AssetKind::Texture => {
            let rel = e.rel.clone();
            tile_frame(ui, session, &rel, &e.name, rel.clone(), |p, r| {
                paint_tex_placeholder(p, r);
            });
        }
        AssetKind::Scene => {
            let rel = e.rel.clone();
            tile_frame(ui, session, &rel, &e.name, rel.clone(), |p, r| {
                paint_scene_big(p, r);
            });
        }
    }
}

/// Тайлы процедурных мешей (виртуальная папка «Встроенные»).
fn builtin_tiles(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let _ = world; // превью и спавн — этапы 9b/9c
    for (name, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")] {
        tile_frame(ui, session, name, label, name.to_string(), |p, r| {
            paint_mesh_placeholder(p, r);
        });
    }
}

/// Каркас тайла: фон, иконка, выделение, подпись, тултип. Возвращает
/// response — клики/двойные клики/драг на усмотрение вызывающего.
fn tile_frame(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    tooltip: String,
    paint: impl FnOnce(&egui::Painter, Rect),
) -> egui::Response {
    let selected = session.browser.selected.as_deref() == Some(key);
    let resp = ui
        .vertical(|ui| {
            let (rect, resp) = ui.allocate_exact_size(TILE, Sense::click_and_drag());
            let bg = if resp.hovered() { TILE_BG_HOVER } else { TILE_BG };
            ui.painter().rect_filled(rect, 4.0, bg);
            paint(ui.painter(), rect);
            if selected {
                ui.painter()
                    .rect_stroke(rect, 4.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
            }
            if resp.clicked() {
                session.browser.selected = Some(key.to_string());
            }
            resp
        })
        .inner;
    ui.add_sized(
        [TILE_W, LABEL_H],
        egui::Label::new(egui::RichText::new(label).small()).truncate(),
    );
    resp.on_hover_text(tooltip)
}

// ─── Иконки (рисование — без зависимости от глифов шрифта) ─────────────

fn paint_triangle(p: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let pts: Vec<egui::Pos2> = if open {
        vec![
            egui::pos2(c.x - 4.0, c.y - 2.5),
            egui::pos2(c.x + 4.0, c.y - 2.5),
            egui::pos2(c.x, c.y + 3.5),
        ]
    } else {
        vec![
            egui::pos2(c.x - 2.5, c.y - 4.0),
            egui::pos2(c.x + 3.5, c.y),
            egui::pos2(c.x - 2.5, c.y + 4.0),
        ]
    };
    p.add(egui::Shape::convex_polygon(pts, GHOST, Stroke::NONE));
}

/// Маленькая папка для строки дерева (рисуется в позиции курсора, курсор
/// двигает вызывающий через add_space).
fn paint_folder_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let tab = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top()),
        egui::pos2(rect.left() + 6.0, rect.top() + 4.0),
    );
    let body = Rect::from_min_max(
        egui::pos2(rect.left(), rect.top() + 3.0),
        egui::pos2(rect.right(), rect.bottom()),
    );
    p.rect_filled(tab, 1.0, FOLDER_COLOR);
    p.rect_filled(body, 1.0, FOLDER_COLOR);
}

/// Большая папка — тайл сетки.
fn paint_folder_big(p: &egui::Painter, rect: Rect) {
    let body = Rect::from_min_max(
        egui::pos2(rect.left() + 12.0, rect.top() + 28.0),
        egui::pos2(rect.right() - 12.0, rect.bottom() - 24.0),
    );
    let tab = Rect::from_min_max(
        egui::pos2(body.left(), body.top() - 7.0),
        egui::pos2(body.left() + 26.0, body.top()),
    );
    p.rect_filled(tab, 2.0, FOLDER_COLOR);
    p.rect_filled(body, 2.0, FOLDER_COLOR);
}

/// Документ сцены — тайл сетки.
fn paint_scene_big(p: &egui::Painter, rect: Rect) {
    let sheet = Rect::from_min_max(
        egui::pos2(rect.left() + 24.0, rect.top() + 14.0),
        egui::pos2(rect.right() - 24.0, rect.bottom() - 18.0),
    );
    p.rect_filled(sheet, 2.0, Color32::from_rgb(0xe8, 0xe8, 0xe4));
    for i in 0..4 {
        let y = sheet.top() + 10.0 + i as f32 * 9.0;
        let line = Rect::from_min_max(
            egui::pos2(sheet.left() + 6.0, y),
            egui::pos2(sheet.right() - 6.0 - (i % 2) as f32 * 10.0, y + 2.5),
        );
        p.rect_filled(line, 1.0, SCENE_COLOR);
    }
}

/// Заглушка меша (до появления 3D-превью, этап 9c).
fn paint_mesh_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(rect.shrink(16.0), 3.0, Stroke::new(1.5, GHOST), StrokeKind::Inside);
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "Меш",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Заглушка текстуры (миниатюра файла — этап 9b).
fn paint_tex_placeholder(p: &egui::Painter, rect: Rect) {
    p.rect_stroke(rect.shrink(16.0), 3.0, Stroke::new(1.5, GHOST), StrokeKind::Inside);
    p.text(
        rect.center(),
        egui::Align2::CENTER_CENTER,
        "PNG",
        FontId::proportional(12.0),
        GHOST,
    );
}

/// Маленький куб для строки дерева («Встроенные»).
fn paint_cube_icon(ui: &mut egui::Ui) {
    let rect = Rect::from_min_size(ui.cursor().min, vec2(14.0, 13.0));
    let p = ui.painter();
    let (l, t, r, b) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let mx = rect.center().x;
    let top = egui::pos2(mx, t);
    let lft = egui::pos2(l, t + 3.5);
    let rgt = egui::pos2(r, t + 3.5);
    let mid = egui::pos2(mx, t + 7.0);
    let bl = egui::pos2(l, b);
    let br = egui::pos2(r, b);
    let bot = egui::pos2(mx, b - 2.0);
    p.add(egui::Shape::convex_polygon(vec![top, rgt, mid], FOLDER_COLOR, Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![top, mid, lft], FOLDER_COLOR.linear_multiply(1.2), Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![lft, mid, bot], FOLDER_COLOR.linear_multiply(0.8), Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![mid, rgt, br], FOLDER_COLOR.linear_multiply(0.9), Stroke::NONE));
    p.add(egui::Shape::convex_polygon(vec![bl, bot, br], FOLDER_COLOR.linear_multiply(0.7), Stroke::NONE));
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    /// Уникальная временная папка, удаляется при выходе (без внешних
    /// зависимостей).
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> Self {
            let p = std::env::temp_dir().join(format!(
                "graphon_cb_test_{tag}_{}_{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Классификация: ассеты узнаваются, служебные файлы скрыты.
    #[test]
    fn classify_by_extension() {
        assert_eq!(classify("crystal.gltf"), Some(AssetKind::Mesh));
        assert_eq!(classify("MODEL.GLB"), Some(AssetKind::Mesh));
        assert_eq!(classify("grid.png"), Some(AssetKind::Texture));
        assert_eq!(classify("demo.ron"), Some(AssetKind::Scene));
        assert_eq!(classify("crystal.bin"), None);
        assert_eq!(classify("notes.txt"), None);
        assert_eq!(classify("noext"), None);
    }

    /// Подкаталог импорта по типу.
    #[test]
    fn subdir_matches_kind() {
        assert_eq!(subdir_of(AssetKind::Mesh), "meshes");
        assert_eq!(subdir_of(AssetKind::Texture), "textures");
        assert_eq!(subdir_of(AssetKind::Scene), "scenes");
    }

    /// Листинг: папки перед файлами, алфавит, служебные скрыты, пути rel.
    #[test]
    fn scan_dir_sorts_and_hides() {
        let t = TempDir::new("scan");
        let root = t.0.clone();
        std::fs::write(root.join("b_texture.png"), b"x").unwrap();
        std::fs::write(root.join("a_scene.ron"), b"x").unwrap();
        std::fs::write(root.join("mesh.bin"), b"x").unwrap();
        std::fs::write(root.join(".hidden.png"), b"x").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();

        let entries = scan_dir(&root, "");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        // Папка первая, затем файлы по алфавиту; .bin и .hidden не видны.
        assert_eq!(names, vec!["sub", "a_scene.ron", "b_texture.png"]);
        assert_eq!(entries[0].kind, AssetKind::Folder);
        assert_eq!(entries[1].kind, AssetKind::Scene);
        assert_eq!(entries[2].rel, "b_texture.png");
    }

    /// Поиск: рекурсивный, без папок, по подстроке без регистра.
    #[test]
    fn search_walks_tree() {
        let t = TempDir::new("search");
        let root = t.0.clone();
        std::fs::create_dir_all(root.join("meshes")).unwrap();
        std::fs::write(root.join("meshes/Crystal.glb"), b"x").unwrap();
        std::fs::write(root.join("grid.png"), b"x").unwrap();
        std::fs::write(root.join("other.ron"), b"x").unwrap();

        let hit = search_all(&root, "crys");
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].rel, "meshes/Crystal.glb");
        assert_eq!(search_all(&root, "PNG").len(), 1);
        assert_eq!(search_all(&root, "нет_такого").len(), 0);
    }

    /// Родитель/последний сегмент rel-пути.
    #[test]
    fn rel_path_segments() {
        assert_eq!(parent_of("meshes/crystal.gltf"), "meshes");
        assert_eq!(parent_of("meshes/nested/c.glb"), "meshes/nested");
        assert_eq!(parent_of("top.ron"), "");
        assert_eq!(last_seg("meshes/crystal.gltf"), "crystal.gltf");
        assert_eq!(last_seg("top.ron"), "top.ron");
    }

    /// Имена мешей glTF: тестовый кристалл (бин glbin) — один меш «Crystal»;
    /// нечитаемый файл даёт пустой список.
    #[test]
    fn mesh_names_of_gltf() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_path_buf();
        let crystal = repo.join(ROOT).join("meshes/crystal.gltf");
        if crystal.exists() {
            assert_eq!(read_mesh_names(&crystal), vec!["Crystal"]);
        }
        assert!(read_mesh_names(&repo.join("нет_такого_файла.gltf")).is_empty());
    }
}
