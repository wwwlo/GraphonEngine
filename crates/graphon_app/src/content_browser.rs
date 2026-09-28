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
use std::sync::Arc;

use egui::{Color32, FontId, Id, LayerId, Order, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};

use crate::editor::EditorSession;
use crate::gltf::load_png_rgba;
use crate::world::World;

/// Корень ассетов на диске (относительно CWD — так же живут пути сцен).
pub const ROOT: &str = "assets";
/// Виртуальная папка дерева с процедурными мешами (не существует на диске).
pub const BUILTIN_REL: &str = ":builtin";
/// Сторона 3D-превью меша — согласована с graphon_render::preview.
pub const PREVIEW_SIZE: usize = 128;

/// Хранилище готовых 3D-превью (ключ — имя меша в библиотеке). Общее для
/// редактора (чтение → TextureHandle) и рендер-потока (запись результатов
/// оффскрин-рендера).
pub type PreviewStore = Arc<std::sync::Mutex<HashMap<String, egui::ColorImage>>>;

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
/// показываются вовсе — служебные .bin рядом с .gltf, временные файлы,
/// .meta реестра ассетов).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AssetKind {
    Folder,
    /// glTF/GLB — на диске; сетка раскрывает файл в тайлы по мешам внутри.
    Mesh,
    /// PNG-альбедо.
    Texture,
    /// Сцена .ges (этап 14a).
    Scene,
    /// Префаб .gesp (этап 14a: только виден; спавн/DnD — этап 14b).
    Prefab,
    /// WAV — на диске; двойной клик — превью, драг — эмиттер (этап 11d).
    Sound,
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
        "gltf" | "glb" | "blend" => Some(AssetKind::Mesh),
        "png" => Some(AssetKind::Texture),
        "ges" => Some(AssetKind::Scene),
        "gesp" => Some(AssetKind::Prefab),
        "wav" => Some(AssetKind::Sound),
        _ => None,
    }
}

/// Подкаталог корня для типа ассета (куда импорт кладёт файл).
pub fn subdir_of(kind: AssetKind) -> &'static str {
    match kind {
        AssetKind::Mesh => "meshes",
        AssetKind::Texture => "textures",
        AssetKind::Scene => "scenes",
        AssetKind::Prefab => "prefabs",
        AssetKind::Sound => "sounds",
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

/// Nearest-даунсемпл RGBA8 до вписывания в квадрат `max` (пропорции
/// сохраняются). Миниатюры браузера; движок текстуры тоже сэмплирует
/// nearest — картинка в тайле совпадает с текстурой на объекте.
pub fn downsample_rgba(rgba: &[u8], w: u32, h: u32, max: u32) -> (Vec<u8>, u32, u32) {
    if w <= max && h <= max {
        return (rgba.to_vec(), w, h);
    }
    let scale = max as f32 / w.max(h) as f32;
    let (tw, th) = (
        ((w as f32 * scale).round() as u32).max(1),
        ((h as f32 * scale).round() as u32).max(1),
    );
    let mut out = vec![0u8; (tw * th * 4) as usize];
    for y in 0..th {
        let sy = (((y as f32 + 0.5) / scale) as u32).min(h - 1) as usize;
        for x in 0..tw {
            let sx = (((x as f32 + 0.5) / scale) as u32).min(w - 1) as usize;
            let src = (sy * w as usize + sx) * 4;
            let dst = ((y * tw + x) * 4) as usize;
            out[dst..dst + 4].copy_from_slice(&rgba[src..src + 4]);
        }
    }
    (out, tw, th)
}

/// Путь назначения без затирания: существующий файл → «имя_1.ext» и далее.
pub fn unique_dest(dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let stem = Path::new(file_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("asset");
    let ext = Path::new(file_name)
        .extension()
        .and_then(|s| s.to_str())
        .map(|e| format!(".{e}"))
        .unwrap_or_default();
    for i in 1..1000 {
        let candidate = dir.join(format!("{stem}_{i}{ext}"));
        if !candidate.exists() {
            return candidate;
        }
    }
    candidate // крайне маловероятно; затирание — меньшее зло
}

/// Груз для перетаскивания тайла ассета в вьюпорт.
#[derive(Clone)]
struct DragAsset {
    /// Ключ библиотеки («cube», «file:meshes/x.glb#Body», «assets/sounds/x.wav»).
    key: String,
    /// Отображаемое имя — подпись у курсора при перетаскивании.
    label: String,
    /// Тип — дроп ведёт себя по-разному: меш спавнит объект, звук — эмиттер.
    kind: AssetKind,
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
    /// Декодированные миниатюры PNG (rel → None = файл не читается).
    thumb_images: HashMap<String, Option<egui::ColorImage>>,
    /// GPU-текстуры миниатюр (создаются лениво, живут до закрытия панели).
    thumbs: HashMap<String, egui::TextureHandle>,
    /// Размер вьюпорта в физ. пикселях (кадр от build()) — точка спавна.
    pub win_px: (f32, f32),
    /// Верхняя граница панели в поинтах (кадр от browser_ui): дроп ниже —
    /// это панель, выше — вьюпорт.
    panel_top: Option<f32>,
    /// Очередь запросов 3D-превью (id, имя меша) — рендер-потоку через
    /// Job::Frame (drain каждый кадр из main.rs).
    preview_requests: Vec<(u32, String)>,
    /// Ключи, уже отправленные на рендер превью (без повторных запросов).
    pending_previews: HashSet<String>,
    /// Очередь play/stop превью звука (ключи буферов) — аудиосистеме через
    /// main.rs (этап 11d): двойной клик по WAV-тайлу.
    sound_requests: Vec<String>,
}

impl Browser {
    /// Drain очереди запросов превью (кадр main.rs → Job::Frame).
    pub fn take_preview_requests(&mut self) -> Vec<(u32, String)> {
        std::mem::take(&mut self.preview_requests)
    }

    /// Drain очереди play/stop превью звука (кадр main.rs → аудиосистема).
    pub fn take_sound_requests(&mut self) -> Vec<String> {
        std::mem::take(&mut self.sound_requests)
    }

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

    /// Имена мешей файла (лениво, с кэшем). Пустой вектор — файл не
    /// разобран (сетка покажет один тайл на файл). .blend раскрывается по
    /// мешам ТОЛЬКО из свежего кэша конверсии: без кэша — один тайл (первый
    /// меш), конверсия в отрисовке UI не запускается — она бывает при
    /// импорте или первом спавне, после чего тайлы появляются.
    fn mesh_names(&mut self, rel: &str) -> Vec<String> {
        if !self.mesh_names.contains_key(rel) {
            let path = PathBuf::from(ROOT).join(rel);
            let names = if is_blend(&path) {
                crate::blend::cached_glb(&path)
                    .map(|glb| read_mesh_names(&glb))
                    .unwrap_or_default()
            } else {
                read_mesh_names(&path)
            };
            self.mesh_names.insert(rel.to_string(), names);
        }
        self.mesh_names.get(rel).cloned().unwrap_or_default()
    }
}

/// .blend ли это (регистр расширения не важен).
pub fn is_blend(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map_or(false, |e| e.eq_ignore_ascii_case("blend"))
}

// ─── Отрисовка панели ────────────────────────────────────────────────────

/// Кадр Content Browser. Вызывается из `EditorUi::build` с корневым `Ui`
/// до гизмо и окон — панель резервирует нижнюю полосу, плавающие окна
/// ложатся поверх.
pub fn browser_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    session.browser.ensure_listing();

    let panel = egui::Panel::bottom("content_browser")
        .resizable(true)
        .default_size(260.0)
        .min_size(150.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                // Импорт — синхронный диалог, как у загрузки сцены: кадры
                // рендер-потока приостанавливаются, после закрытия цикл идёт.
                // (Та же кнопка дублируется в футере «Иерархии».)
                if ui.button("Импорт").clicked() {
                    import_dialog(world, session);
                }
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
                                builtin_tiles(ui, world, session, previews);
                            } else {
                                for e in &entries {
                                    entry_tiles(ui, world, session, previews, e);
                                }
                            }
                        });
                    });
                });
        });

    // Граница «панель / вьюпорт» для дропа DnD + подсветка зоны приема.
    let panel_top = panel.response.rect.top();
    session.browser.panel_top = Some(panel_top);
    if egui::DragAndDrop::has_payload_of_type::<DragAsset>(ui.ctx()) {
        let ctx = ui.ctx().clone();
        let screen = ctx.viewport_rect();
        let viewport = Rect::from_min_max(screen.min, Pos2::new(screen.max.x, panel_top));
        let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("cb_dnd_zone")));
        painter.rect_stroke(viewport, 0.0, Stroke::new(3.0, ACCENT), StrokeKind::Inside);
    }
}

/// Дерево папок: корень, виртуальные «Встроенные», затем поддерево каталогов.
fn tree_ui(ui: &mut egui::Ui, session: &mut EditorSession) {
    let cwd = session.browser.cwd.clone();

    // Корень ассетов.
    ui.horizontal(|ui| {
        paint_folder_icon(ui);
        ui.add_space(16.0);
        if ui.selectable_label(cwd.is_empty(), ROOT).clicked() {
            session.browser.navigate("");
        }
    });
    // Виртуальная папка процедурных мешей.
    ui.horizontal(|ui| {
        paint_cube_icon(ui);
        ui.add_space(16.0);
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
            ui.add_space(16.0);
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

/// Тайлы текущей папки: папки — навигация, файлы — по типу.
fn entry_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    e: &AssetEntry,
) {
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
                mesh_tile(ui, world, session, previews, &key, &e.name);
            } else {
                for name in names {
                    let key = format!("file:{}#{}", e.rel, name);
                    mesh_tile(ui, world, session, previews, &key, &name);
                }
            }
        }
        AssetKind::Texture => {
            let rel = e.rel.clone();
            let thumb = texture_thumb(ui, session, &rel);
            let tex_id = thumb.as_ref().map(|t| t.id());
            let aspect = thumb
                .as_ref()
                .map(|t| (t.size()[0] as f32, t.size()[1] as f32));
            let resp = tile_frame(ui, session, &rel, &e.name, rel.clone(), move |p, r| {
                match (tex_id, aspect) {
                    (Some(id), Some((w, h))) => paint_image(p, r, id, w, h),
                    _ => paint_tex_placeholder(p, r),
                }
            });
            if resp.double_clicked() {
                assign_texture_to_selected(world, session, &rel);
            }
        }
        AssetKind::Scene => {
            let rel = e.rel.clone();
            let resp = tile_frame(ui, session, &rel, &e.name, rel.clone(), |p, r| {
                paint_scene_big(p, r);
            });
            if resp.double_clicked() {
                let path = format!("{ROOT}/{rel}");
                session.scene_path = path;
                session.load_scene(world);
            }
        }
        AssetKind::Prefab => {
            let rel = e.rel.clone();
            let resp = tile_frame(ui, session, &rel, &e.name, rel.clone(), |p, r| {
                paint_scene_big(p, r);
            });
            // Двойной клик — спавн в центр вида; драг — DnD в вьюпорт
            // (этап 14b). Точка дропа обрабатывается в drop_payload.
            if resp.double_clicked() {
                let center = (
                    session.browser.win_px.0 * 0.5,
                    session.browser.win_px.1 * 0.5,
                );
                let (w, h) = session.browser.win_px;
                session.spawn_prefab_at(
                    world,
                    center,
                    (w.max(1.0) as u32, h.max(1.0) as u32),
                    &rel,
                );
            }
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset { key: rel.clone(), label: e.name.clone(), kind: AssetKind::Prefab },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
        }
        AssetKind::Sound => {
            let rel = e.rel.clone();
            // Ключ буфера — как при импорте («assets/sounds/x.wav»).
            let key = format!("{ROOT}/{rel}");
            let resp = tile_frame(ui, session, &rel, &e.name, rel.clone(), |p, r| {
                paint_sound_big(p, r);
            });
            // Двойной клик — play/stop превью (аудиосистеме через main.rs).
            if resp.double_clicked() {
                session.browser.sound_requests.push(key.clone());
            }
            // Драг — груз для DnD: дроп в вьюпорт спавнит эмиттер.
            if resp.drag_started() {
                egui::DragAndDrop::set_payload(
                    ui.ctx(),
                    DragAsset { key, label: e.name.clone(), kind: AssetKind::Sound },
                );
            }
            if resp.drag_stopped() {
                let pos = ui.input(|i| i.pointer.interact_pos());
                drop_payload(ui, world, session, pos);
            }
        }
    }
}

/// Тайл меша: 3D-превью из хранилища (или запрос рендер-потоку), двойной
/// клик — спавн, драг — груз DnD.
fn mesh_tile(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
    key: &str,
    label: &str,
) {
    // Готовое превью → GPU-текстура; нет — разовый запрос рендер-потоку.
    let preview_id = if let Some(handle) = session.browser.thumbs.get(key) {
        Some((handle.id(), handle.size()[0] as f32, handle.size()[1] as f32))
    } else {
        let mut store = previews.lock().unwrap();
        match store.remove(key) {
            Some(image) => {
                let (w, h) = (image.width() as f32, image.height() as f32);
                let handle = ui
                    .ctx()
                    .load_texture(format!("preview:{key}"), image, egui::TextureOptions::LINEAR);
                let id = (handle.id(), w, h);
                session.browser.thumbs.insert(key.to_string(), handle);
                Some(id)
            }
            None => {
                if session.browser.pending_previews.insert(key.to_string()) {
                    if let Some(id) = world.meshes.id_of(key) {
                        session.browser.preview_requests.push((id.0, key.to_string()));
                    }
                }
                None
            }
        }
    };
    let resp = tile_frame(ui, session, key, label, key.to_string(), move |p, r| {
        match preview_id {
            Some((id, w, h)) => paint_image(p, r, id, w, h),
            None => paint_mesh_placeholder(p, r),
        }
    });
    mesh_tile_actions(ui, world, session, key, label, resp);
}

/// Действия тайла меша: двойной клик — спавн в центр экрана, драг —
/// груз для DnD (дроп обрабатывается на этом же response).
fn mesh_tile_actions(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    key: &str,
    label: &str,
    resp: egui::Response,
) {
    if resp.drag_started() {
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset { key: key.to_string(), label: label.to_string(), kind: AssetKind::Mesh },
        );
    }
    if resp.drag_stopped() {
        let pos = ui.input(|i| i.pointer.interact_pos());
        drop_payload(ui, world, session, pos);
    }
    if resp.double_clicked() {
        let (w, h) = session.browser.win_px;
        session.spawn_mesh_at(world, (w * 0.5, h * 0.5), (w.max(1.0) as u32, h.max(1.0) as u32), key);
    }
}

/// Дроп груза: над вьюпортом — спавн в точке курсора (луч в землю);
/// над панелью — отмена перетаскивания. Меш спавнит объект, звук —
/// эмиттер (этап 11d).
fn drop_payload(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, pos: Option<Pos2>) {
    let drag = egui::DragAndDrop::payload::<DragAsset>(ui.ctx());
    egui::DragAndDrop::clear_payload(ui.ctx());
    let (Some(drag), Some(pos)) = (drag, pos) else { return };
    let over_viewport = session
        .browser
        .panel_top
        .is_none_or(|top| pos.y < top);
    if !over_viewport {
        return;
    }
    let ppp = ui.ctx().pixels_per_point();
    let (w, h) = session.browser.win_px;
    let screen = (pos.x * ppp, pos.y * ppp);
    let viewport = (w.max(1.0) as u32, h.max(1.0) as u32);
    match drag.kind {
        AssetKind::Sound => session.spawn_emitter_at(world, screen, viewport, &drag.key, &drag.label),
        // Префаб: спавн инстанса в точку дропа (этап 14b).
        AssetKind::Prefab => session.spawn_prefab_at(world, screen, viewport, &drag.key),
        _ => session.spawn_mesh_at(world, screen, viewport, &drag.key),
    }
}

/// Миниатюра PNG (ленивый decode + GPU-текстура, оба кэшируются по rel).
fn texture_thumb(ui: &mut egui::Ui, session: &mut EditorSession, rel: &str) -> Option<egui::TextureHandle> {
    if let Some(handle) = session.browser.thumbs.get(rel) {
        return Some(handle.clone());
    }
    let image = match session.browser.thumb_images.get(rel) {
        Some(cached) => cached.clone(),
        None => {
            let path = PathBuf::from(ROOT).join(rel);
            let decoded = load_png_rgba(path.to_str().unwrap_or_default())
                .ok()
                .map(|(rgba, w, h)| {
                    let (bytes, tw, th) = downsample_rgba(&rgba, w, h, 128);
                    egui::ColorImage::from_rgba_unmultiplied([tw as usize, th as usize], &bytes)
                });
            session.browser.thumb_images.insert(rel.to_string(), decoded.clone());
            decoded
        }
    }?;
    let handle = ui.ctx().load_texture(format!("thumb:{rel}"), image, egui::TextureOptions::NEAREST);
    session.browser.thumbs.insert(rel.to_string(), handle.clone());
    Some(handle)
}

/// Двойной клик по PNG: слой в материал выделенному. Неимпортированную
/// текстуру импортируем в библиотеку на месте.
fn assign_texture_to_selected(world: &mut World, session: &mut EditorSession, rel: &str) {
    let name = format!("{ROOT}/{rel}");
    let layer = match world.textures.id_of(&name) {
        Some(layer) => layer,
        None => {
            let path = PathBuf::from(ROOT).join(rel);
            let (rgba, w, h) = match load_png_rgba(path.to_str().unwrap_or_default()) {
                Ok(data) => data,
                Err(e) => {
                    log::warn!("текстура {rel}: {e}");
                    return;
                }
            };
            Arc::make_mut(&mut world.textures).push(name, &rgba, w, h);
            world.touch();
            log::info!("текстура {rel} добавлена в библиотеку");
            (world.textures.len() - 1) as u32
        }
    };
    session.assign_texture(world, layer);
}

/// Тайлы процедурных мешей (виртуальная папка «Встроенные»).
fn builtin_tiles(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    previews: &PreviewStore,
) {
    for (name, label) in [("plane", "Плоскость"), ("cube", "Куб"), ("sphere", "Сфера")] {
        mesh_tile(ui, world, session, previews, name, label);
    }
}

/// Копия файла ассета в соответствующий подкаталог assets/ с загрузкой в
/// библиотеки мира (меш — все меши файла, текстура — слой, сцена — файл).
/// Файловый диалог; публичная — кнопка есть и в футере «Иерархии».
pub fn import_dialog(world: &mut World, session: &mut EditorSession) {
    let Some(files) = rfd::FileDialog::new()
        .add_filter(
            "Ассеты (glTF, blend, PNG, GES, WAV)",
            &["gltf", "glb", "blend", "png", "ges", "gesp", "wav"],
        )
        .set_title("Импорт ассетов")
        .pick_files()
    else {
        return;
    };
    let mut last_kind = None;
    let mut imported = 0usize;
    for f in &files {
        if import_one(world, f) {
            imported += 1;
            last_kind = classify(&f.file_name().unwrap_or_default().to_string_lossy());
        }
    }
    session.browser.invalidate();
    if imported > 0 {
        // Реестр uid свежий: у новых ассетов уже есть .meta (их заводит
        // import_one), скан подхватывает их в карту.
        world.rescan_assets();
    }
    if let Some(kind) = last_kind {
        // Импорт переоткрывает папку назначения — новый ассет сразу виден.
        session.browser.navigate(subdir_of(kind));
    }
    log::info!("импорт завершён: {imported} файл(ов)");
}

/// Импорт одного файла: false — файл пропущен (причина в логе).
fn import_one(world: &mut World, src: &Path) -> bool {
    let raw_name = src.file_name().map(|n| n.to_string_lossy().into_owned());
    let Some(raw_name) = raw_name else { return false };
    let Some(kind) = classify(&raw_name) else {
        log::warn!("импорт: «{raw_name}» — нераспознанный тип");
        return false;
    };
    // «#» ломает разбор ссылки «file:путь#имя» — заменяем при копировании.
    let file_name = raw_name.replace('#', "_");
    let dest = unique_dest(&PathBuf::from(ROOT).join(subdir_of(kind)), &file_name);
    if let Err(e) = std::fs::copy(src, &dest) {
        log::warn!("импорт {raw_name}: копирование не удалось: {e}");
        return false;
    }
    let rel = format!(
        "{}/{}",
        subdir_of(kind),
        dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or(file_name)
    );
    // Стабильный uid ассета (этап 14a): sidecar .meta рядом с файлом —
    // источник истины для ссылок «uid + путь» в сценах .ges.
    let meta_kind = match kind {
        AssetKind::Mesh => crate::asset_ids::MetaKind::Mesh,
        AssetKind::Texture => crate::asset_ids::MetaKind::Texture,
        AssetKind::Scene => crate::asset_ids::MetaKind::Scene,
        AssetKind::Prefab => crate::asset_ids::MetaKind::Prefab,
        AssetKind::Sound => crate::asset_ids::MetaKind::Sound,
        AssetKind::Folder => unreachable!("classify не возвращает Folder для файлов"),
    };
    if crate::asset_ids::ensure_uid(&dest, meta_kind).is_none() {
        log::warn!("импорт {rel}: .meta не записан — ассет без uid (ссылки по пути)");
    }

    match kind {
        AssetKind::Mesh => {
            // .blend сперва конвертируется в GLB (Blender, кэш по mtime),
            // дальше — общий glTF-путь (этап 7c).
            let mesh_src = if is_blend(&dest) {
                match crate::blend::ensure_glb(&dest) {
                    Ok(glb) => glb,
                    Err(e) => {
                        log::warn!("импорт {rel}: {e}");
                        return false;
                    }
                }
            } else {
                dest.clone()
            };
            let names = read_mesh_names(&mesh_src);
            if names.is_empty() {
                log::warn!("импорт {rel}: мешей нет или файл не читается");
                return false;
            }
            let meshes = Arc::make_mut(&mut world.meshes);
            for n in &names {
                match crate::gltf::load_gltf_mesh(mesh_src.to_str().unwrap_or_default(), Some(n)) {
                    Ok(cpu) => {
                        let key = format!("file:{rel}#{n}");
                        meshes.push(key, cpu);
                    }
                    Err(e) => log::warn!("импорт {rel}#{n}: {e}"),
                }
            }
        }
        AssetKind::Texture => {
            match load_png_rgba(dest.to_str().unwrap_or_default()) {
                Ok((rgba, w, h)) => {
                    Arc::make_mut(&mut world.textures).push(format!("{ROOT}/{rel}"), &rgba, w, h);
                }
                Err(e) => {
                    log::warn!("импорт {rel}: {e}");
                    return false;
                }
            }
        }
        // Сцена и префаб — только файл на диске (двойной клик грузит сцену;
        // спавн префабов — этап 14b).
        AssetKind::Scene | AssetKind::Prefab => {}
        // Звук (этап 11d): декод в библиотеку мира (ключ = путь, как у
        // текстур); битый WAV — файл остаётся на диске, в библиотеку не идёт.
        AssetKind::Sound => match graphon_audio::buffer::load_wav(&dest) {
            Ok(asset) => {
                log::info!(
                    "звук «{rel}»: {:.2} сек, {} кан.",
                    asset.duration_secs(),
                    asset.channels
                );
                Arc::make_mut(&mut world.audio_buffers).push(
                    format!("{ROOT}/{rel}"),
                    asset.samples,
                    asset.freq,
                    asset.channels,
                );
            }
            Err(e) => {
                log::warn!("импорт {rel}: {e}");
                return false;
            }
        },
        AssetKind::Folder => unreachable!("classify не возвращает Folder для файлов"),
    }
    world.touch();
    log::info!("импорт: {rel}");
    true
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

/// Заглушка текстуры (миниатюра не декодировалась).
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

/// Иконка звука: нота с волной-хвостом (этап 11d).
fn paint_sound_big(p: &egui::Painter, rect: Rect) {
    let note = Color32::from_rgb(0xc8, 0x9b, 0x3c);
    let c = rect.center();
    // Головка ноты (эллипс) + штиль.
    p.circle_filled(egui::pos2(c.x - 8.0, c.y + 12.0), 7.0, note);
    p.line_segment(
        [
            egui::pos2(c.x - 1.5, c.y + 10.0),
            egui::pos2(c.x - 1.5, c.y - 16.0),
        ],
        Stroke::new(3.0, note),
    );
    // Флаг штиля.
    p.line_segment(
        [egui::pos2(c.x - 1.5, c.y - 16.0), egui::pos2(c.x + 10.0, c.y - 8.0)],
        Stroke::new(3.0, note),
    );
    // Волна справа — «звучит».
    let mut prev = egui::pos2(c.x + 12.0, c.y);
    for i in 1..=12 {
        let x = c.x + 12.0 + i as f32 * 2.5;
        let y = c.y + (i % 2 * 2 - 1) as f32 * (10.0 - i as f32 * 0.6);
        let next = egui::pos2(x, y);
        p.line_segment([prev, next], Stroke::new(1.5, GHOST));
        prev = next;
    }
}

/// Миниатюра по центру тайла с сохранением пропорций.
fn paint_image(p: &egui::Painter, rect: Rect, texture: egui::TextureId, w: f32, h: f32) {
    let area = rect.shrink(10.0);
    let scale = (area.width() / w.max(1.0)).min(area.height() / h.max(1.0));
    let (dw, dh) = (w * scale, h * scale);
    let c = rect.center();
    let dst = Rect::from_min_size(
        Pos2::new(c.x - dw * 0.5, c.y - dh * 0.5),
        vec2(dw, dh),
    );
    let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
    p.image(texture, dst, uv, Color32::WHITE);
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
        assert_eq!(classify("w.wav"), Some(AssetKind::Sound), "WAV — звук (11d)");
        assert_eq!(subdir_of(AssetKind::Sound), "sounds");
        assert_eq!(classify("MODEL.GLB"), Some(AssetKind::Mesh));
        assert_eq!(classify("scene.blend"), Some(AssetKind::Mesh), ".blend — меш (7c)");
        assert_eq!(classify("Scene.BLEND"), Some(AssetKind::Mesh));
        assert_eq!(classify("grid.png"), Some(AssetKind::Texture));
        assert_eq!(classify("demo.ges"), Some(AssetKind::Scene));
        assert_eq!(classify("box.gesp"), Some(AssetKind::Prefab), "префаб — свой тип (14b спавн)");
        assert_eq!(classify("demo.ron"), None, "формат RON выведен (14a)");
        assert_eq!(classify("box.ges.meta"), None, "sidecar реестра скрыт");
        assert_eq!(classify("crystal.bin"), None);
        assert_eq!(classify("notes.txt"), None);
        assert_eq!(classify("noext"), None);
    }

    /// Определение .blend по расширению (диспетчер импорта).
    #[test]
    fn blend_detection_by_extension() {
        assert!(is_blend(Path::new("a/x.blend")));
        assert!(is_blend(Path::new("x.BLEND")));
        assert!(!is_blend(Path::new("x.glb")));
        assert!(!is_blend(Path::new("x.gltf")));
        assert!(!is_blend(Path::new("noext")));
    }

    /// Подкаталог импорта по типу.
    #[test]
    fn subdir_matches_kind() {
        assert_eq!(subdir_of(AssetKind::Mesh), "meshes");
        assert_eq!(subdir_of(AssetKind::Texture), "textures");
        assert_eq!(subdir_of(AssetKind::Scene), "scenes");
        assert_eq!(subdir_of(AssetKind::Prefab), "prefabs");
    }

    /// Листинг: папки перед файлами, алфавит, служебные скрыты, пути rel.
    #[test]
    fn scan_dir_sorts_and_hides() {
        let t = TempDir::new("scan");
        let root = t.0.clone();
        std::fs::write(root.join("b_texture.png"), b"x").unwrap();
        std::fs::write(root.join("a_scene.ges"), b"x").unwrap();
        std::fs::write(root.join("mesh.bin"), b"x").unwrap();
        std::fs::write(root.join(".hidden.png"), b"x").unwrap();
        std::fs::create_dir_all(root.join("sub")).unwrap();

        let entries = scan_dir(&root, "");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        // Папка первая, затем файлы по алфавиту; .bin и .hidden не видны.
        assert_eq!(names, vec!["sub", "a_scene.ges", "b_texture.png"]);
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
        std::fs::write(root.join("other.ges"), b"x").unwrap();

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
        assert_eq!(parent_of("top.ges"), "");
        assert_eq!(last_seg("meshes/crystal.gltf"), "crystal.gltf");
        assert_eq!(last_seg("top.ges"), "top.ges");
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

    /// Даунсемпл: малые изображения не трогаются, большие вписываются в
    /// квадрат с сохранением пропорций; значения сэмплов предсказуемы.
    #[test]
    fn downsample_fits_and_preserves_aspect() {
        let (bytes, w, h) = downsample_rgba(&[10u8; 16], 2, 2, 128);
        assert_eq!((w, h, bytes.len()), (2, 2, 16)); // малое — как было

        // 512×256 → вписывается в 128: 128×64.
        let src = vec![200u8; 512 * 256 * 4];
        let (bytes, w, h) = downsample_rgba(&src, 512, 256, 128);
        assert_eq!((w, h), (128, 64));
        assert_eq!(bytes.len(), 128 * 64 * 4);
        assert!(bytes.iter().all(|&b| b == 200));

        // Портретная ориентация: 256×512 → 64×128.
        let src = vec![7u8; 256 * 512 * 4];
        assert_eq!(downsample_rgba(&src, 256, 512, 128), (vec![7u8; 64 * 128 * 4], 64, 128));

        // Значения: 4×4 → 2×2 (scale 0.5) сэмплит пиксели (1|3, 1|3).
        // Красим квадранты 2×2: R, G / B, W — сэмплы попадают в центр.
        let mut px = vec![0u8; 4 * 4 * 4];
        let put = |px: &mut [u8], x: usize, y: usize, c: [u8; 4]| {
            px[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].copy_from_slice(&c);
        };
        let fill = |px: &mut [u8], qx: usize, qy: usize, c: [u8; 4]| {
            for y in qy * 2..qy * 2 + 2 {
                for x in qx * 2..qx * 2 + 2 {
                    put(px, x, y, c);
                }
            }
        };
        fill(&mut px, 0, 0, [255, 0, 0, 255]);
        fill(&mut px, 1, 0, [0, 255, 0, 255]);
        fill(&mut px, 0, 1, [0, 0, 255, 255]);
        fill(&mut px, 1, 1, [255, 255, 255, 255]);
        let (bytes, w, h) = downsample_rgba(&px, 4, 4, 2);
        assert_eq!((w, h), (2, 2));
        assert_eq!(&bytes[0..4], &[255, 0, 0, 255]);
        assert_eq!(&bytes[4..8], &[0, 255, 0, 255]);
        assert_eq!(&bytes[8..12], &[0, 0, 255, 255]);
        assert_eq!(&bytes[12..16], &[255, 255, 255, 255]);
    }

    /// unique_dest не затирает: вторая копия получает суффикс _1.
    #[test]
    fn unique_dest_avoids_clobber() {
        let t = TempDir::new("dest");
        let dir = t.0.clone();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a.png"));
        std::fs::write(dir.join("a.png"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a_1.png"));
        std::fs::write(dir.join("a_1.png"), b"x").unwrap();
        assert_eq!(unique_dest(&dir, "a.png"), dir.join("a_2.png"));
        assert_eq!(unique_dest(&dir, "b.ges"), dir.join("b.ges"));
    }

    /// Конвенция имён текстур библиотеки (import_one использует
    /// «assets/<путь>» — как ссылки в сценах .ges).
    #[test]
    fn texture_library_naming_convention() {
        let mut lib = graphon_render::textures::TextureLibrary::with_white_layer();
        let white = [255u8; 2 * 2 * 4];
        let layer = lib.push("assets/textures/test_grid.png".into(), &white, 2, 2);
        assert_eq!(layer, 1, "слой 0 — зарезервированный белый");
        assert_eq!(lib.id_of("assets/textures/test_grid.png"), Some(layer));
        assert_eq!(lib.name_of(layer), "assets/textures/test_grid.png");
    }
}
