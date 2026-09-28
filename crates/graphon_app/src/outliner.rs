//! Панель «Иерархия» (этап 10b): World Outliner как в Unreal Engine —
//! приколотая справа панель с деревом объектов, поиск, прикрепление/
//! открепление drag&drop, футер с кнопками спавна (переехали из плавающего
//! окна «Объекты»).
//!
//! Иконка-переключатель в правом верхнем углу видна всегда (панель открыта
//! или нет) — клик тогглит панель.
//!
//! Дерево строится по `WorldObject.parent` (стабильные id, этап 14a;
//! неизвестный родитель и циклы — корень, как в recompute_hierarchy).
//! Выбор общий с кликом по вьюпорту (`session.selected`).

use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, Id, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2, vec2};

use crate::editor::EditorSession;
use crate::world::World;

// ─── Палитра (согласована с content_browser) ─────────────────────────────

const ACCENT: Color32 = Color32::from_rgb(0x38, 0xa0, 0xff);
const ROW_H: f32 = 20.0;
const INDENT: f32 = 14.0;
const GHOST: Color32 = Color32::from_rgb(0x8a, 0x8e, 0x96);
const NODE_COLOR: Color32 = Color32::from_rgb(0x9f, 0xd0, 0x7f);
const HOVER_BG: Color32 = Color32::from_rgb(0x37, 0x39, 0x3d);

/// Состояние панели «Иерархия» (живёт в EditorSession).
#[derive(Default)]
pub struct Outliner {
    /// Панель показана (Ctrl+H / иконка в правом верхнем углу).
    pub open: bool,
    /// Фильтр по подстроке имени.
    search: String,
    /// Раскрытые узлы (по имени; при активном фильтре дерево раскрыто).
    expanded: HashSet<String>,
    /// Цель дропа текущего драга: индекс наведённой строки (кадр от panel_ui).
    drop_target: Option<usize>,
}

impl Outliner {
    /// Панель открыта по умолчанию — преемник всегда видимого окна
    /// «Объекты».
    pub fn new() -> Self {
        Self { open: true, ..Default::default() }
    }
}

/// Классификация меша для иконки строки.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum MeshKind {
    Plane,
    Cube,
    Sphere,
    File,
}

fn mesh_kind(mesh: &str) -> MeshKind {
    match mesh {
        "plane" => MeshKind::Plane,
        "cube" => MeshKind::Cube,
        "sphere" => MeshKind::Sphere,
        _ => MeshKind::File,
    }
}

/// Структура дерева: корни + дети по индексу. Родство по стабильному id
/// (этап 14a); сам себе родитель и цикл — корень (как в recompute_hierarchy).
/// Чистая функция — тесты гоняют её без UI.
fn build_tree(
    instances: &[crate::world::WorldObject],
) -> (Vec<usize>, Vec<Vec<usize>>) {
    let n = instances.len();
    let mut index_by_id: HashMap<u64, usize> = HashMap::with_capacity(n);
    for (i, o) in instances.iter().enumerate() {
        index_by_id.entry(o.id).or_insert(i);
    }
    let mut parent_of: Vec<Option<usize>> = instances
        .iter()
        .enumerate()
        .map(|(i, o)| {
            o.parent
                .and_then(|p| index_by_id.get(&p).copied())
                .filter(|&pi| pi != i)
        })
        .collect();
    // Слом циклов: все УЧАСТНИКИ цикла становятся корнями (семантика
    // recompute_hierarchy). Обход по снимку — порядок не влияет.
    {
        let original = parent_of.clone();
        for i in 0..n {
            let mut visited = vec![false; n];
            visited[i] = true;
            let mut cur = original[i];
            let mut cyclic = false;
            while let Some(p) = cur {
                if visited[p] {
                    cyclic = true;
                    break;
                }
                visited[p] = true;
                cur = original[p];
            }
            if cyclic {
                parent_of[i] = None;
            }
        }
    }
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut roots = Vec::new();
    for (i, &p) in parent_of.iter().enumerate() {
        match p {
            Some(p) => children[p].push(i),
            None => roots.push(i),
        }
    }
    (roots, children)
}

/// Видимость строки при фильтре: имя содержит подстроку (без регистра).
fn matches_filter(name: &str, query: &str) -> bool {
    query.is_empty() || name.to_lowercase().contains(&query.to_lowercase())
}

// ─── Отрисовка ───────────────────────────────────────────────────────────

/// Кадр панели «Иерархия»: правый док (резервируется до гизмо и окон).
pub fn panel_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    egui::Panel::right("outliner_panel")
        .resizable(true)
        .default_size(250.0)
        .min_size(160.0)
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new("Иерархия").strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    // Место под угловую иконку-переключатель (рисуется поверх).
                    ui.add_space(26.0);
                    ui.small(format!("{} об.", world.instances.len()));
                });
            });
            ui.add(
                egui::TextEdit::singleline(&mut session.outliner.search)
                    .desired_width(ui.available_width())
                    .hint_text("Фильтр…"),
            );
            ui.separator();

            // Футер кнопок — нижняя полоса панели (резервируется ДО дерева,
            // иначе ScrollArea выталкивает его за нижний край).
            egui::Panel::bottom("outliner_footer").show(ui, |ui| {
                ui.horizontal(|ui| {
                    // Точка спавна — центр вьюпорта (физ. пиксели, кадр build()).
                    let (w, h) = session.browser.win_px;
                    let viewport_px = (w.max(1.0), h.max(1.0));
                    if ui.button("＋Куб").clicked() {
                        session.add_object(world, viewport_px, "cube");
                    }
                    if ui.button("＋Сфера").clicked() {
                        session.add_object(world, viewport_px, "sphere");
                    }
                    if ui.button("＋Пол").clicked() {
                        session.add_object(world, viewport_px, "plane");
                    }
                    // Тот же импорт, что в Content Browser: glTF/GLB/.blend
                    // копируются в assets/ и попадают в библиотеки мира.
                    if ui
                        .button("📂 Импорт")
                        .on_hover_text("Импорт мешей (glTF, blend) в ассеты")
                        .clicked()
                    {
                        crate::content_browser::import_dialog(world, session);
                    }
                });
                ui.horizontal(|ui| {
                    let has_sel = session.selected.is_some();
                    if ui
                        .add_enabled(has_sel, egui::Button::new("⧉ Дубль"))
                        .on_disabled_hover_text("нет выделения")
                        .clicked()
                    {
                        session.duplicate_selected(world);
                    }
                    if ui
                        .add_enabled(has_sel, egui::Button::new("🗑 Удалить"))
                        .on_disabled_hover_text("нет выделения")
                        .clicked()
                    {
                        session.delete_selected(world);
                    }
                });
            });

            let (roots, children) = build_tree(&world.instances);
            let query = session.outliner.search.trim().to_lowercase();
            let searching = !query.is_empty();

            egui::CentralPanel::no_frame().show(ui, |ui| {
                egui::ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
                    for &r in &roots {
                        draw_node(ui, world, session, &children, r, 0, &query, searching);
                    }
                    // Пустое место под деревом: клик — снять выделение.
                    // (Дроп сюда = открепление: строка-источник получает
                    // drag_stopped с drop_target = None и зовёт set_parent(None).)
                    let resp = ui
                        .allocate_response(vec2(ui.available_width(), 48.0), Sense::click());
                    if resp.clicked() {
                        session.selected = None;
                    }
                });
            });
        });
}

/// Рекурсивная строка узла: треугольник раскрытия, иконка типа, имя,
/// драг/дроп и контекстное меню.
fn draw_node(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    children: &[Vec<usize>],
    idx: usize,
    depth: usize,
    query: &str,
    searching: bool,
) {
    // Локальные копии: дальше мир заимствуется мутабельно.
    let (name, kind) = {
        let o = &world.instances[idx];
        (o.name.clone(), mesh_kind(world.meshes.name_of(o.instance.mesh)))
    };
    let has_children = !children[idx].is_empty();
    let expanded = searching || session.outliner.expanded.contains(&name);
    if !matches_filter(&name, query) {
        return;
    }

    ui.horizontal(|ui| {
        ui.add_space(depth as f32 * INDENT);
        // Треугольник раскрытия (клик — только при наличии детей).
        let (tri, tri_resp) = ui.allocate_exact_size(vec2(12.0, ROW_H), Sense::click());
        if has_children {
            paint_triangle(ui.painter(), tri, expanded);
            if tri_resp.clicked() {
                if !session.outliner.expanded.remove(&name) {
                    session.outliner.expanded.insert(name.clone());
                }
            }
        }
        // Иконка типа меша.
        let (ic, _) = ui.allocate_exact_size(vec2(14.0, ROW_H), Sense::hover());
        paint_kind(ui.painter(), ic, kind);
        // Строка выбора.
        let label = ui.selectable_label(session.selected == Some(idx), &name);
        if label.clicked() {
            session.selected = Some(idx);
        }
        // Бейдж префаб-инстанса (14b): ромб перед именем связи.
        if world.link_of(world.instances[idx].id).is_some() {
            ui.label(
                egui::RichText::new("◈")
                    .color(egui::Color32::from_rgb(0x38, 0xa0, 0xff))
                    .small(),
            )
            .on_hover_text("сущность префаб-инстанса");
        }
        row_drag_and_menu(ui, world, session, idx, &label);
    });

    if expanded {
        for &c in &children[idx] {
            draw_node(ui, world, session, children, c, depth + 1, query, searching);
        }
    }
}

/// Драг строки (груз = индекс), подсветка цели дропа, дроп и меню.
fn row_drag_and_menu(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    idx: usize,
    label: &egui::Response,
) {
    if label.drag_started() {
        egui::DragAndDrop::set_payload(ui.ctx(), idx);
        session.outliner.drop_target = None;
    }

    let dragging = egui::DragAndDrop::payload::<usize>(ui.ctx()).map(|arc| *arc);
    if let Some(dragged) = dragging {
        if dragged != idx && label.hovered() {
            // Единственная наведённая строка становится целью дропа.
            session.outliner.drop_target = Some(idx);
            ui.painter()
                .rect_stroke(label.rect, 2.0, Stroke::new(2.0, ACCENT), StrokeKind::Inside);
        }
        // Release обрабатывает СТРОКА-ИСТОЧНИК (egui держит жест на ней):
        // цель — последняя наведённая строка; мимо строк — корень.
        if dragged == idx && label.drag_stopped() {
            let target = session.outliner.drop_target.take();
            egui::DragAndDrop::clear_payload(ui.ctx());
            match target {
                Some(t) if t != idx => {
                    let target_id = world.instances[t].id;
                    let dragged_name = world.instances[dragged].name.clone();
                    match world.set_parent(dragged, Some(target_id)) {
                        Ok(()) => log::info!("«{dragged_name}» прикреплён к «{}»", world.instances[t].name),
                        Err(e) => log::warn!("{e}"),
                    }
                }
                _ => {
                    // Дроп мимо строк — открепление; совпадение с самим
                    // собой — просто отмена жеста.
                    if let Some(t) = target {
                        let _ = t; // t == idx — отмена
                    } else {
                        match world.set_parent(dragged, None) {
                            Ok(()) => log::info!("«{}» откреплён в корень", world.instances[dragged].name),
                            Err(e) => log::warn!("{e}"),
                        }
                    }
                }
            }
        }
    }

    label.context_menu(|ui| {
        let name = world.instances[idx].name.clone();
        ui.label(egui::RichText::new(format!("«{name}»")).weak());
        ui.separator();
        // Сущность префаб-инстанса (14b): прикрепления запрещены (структуру
        // шаблона не переприкрепляешь), вместо них — операции префаба.
        if let Some(link) = world.link_of(world.instances[idx].id) {
            ui.label(egui::RichText::new("◈ префаб-инстанс").weak());
            if ui.button("Вернуть ноду из префаба").clicked() {
                let slot = world.slot_of(crate::world::EntityId::Object(
                    world.instances[idx].id,
                ));
                if let Some(slot) = slot {
                    session.revert_entity(world, slot);
                }
                ui.close();
            }
            if ui.button("Применить инстанс к префабу").clicked() {
                let instance = world.instance_index(link.instance_id);
                if let Some(instance) = instance {
                    session.apply_instance(world, instance);
                }
                ui.close();
            }
            if ui.button("Удалить инстанс целиком").clicked() {
                let instance = world.instance_index(link.instance_id);
                if let Some(instance) = instance {
                    session.delete_instance(world, instance);
                }
                ui.close();
            }
            return;
        }
        let sel = session.selected;
        if ui
            .add_enabled(
                sel.is_some() && sel != Some(idx),
                egui::Button::new("Прикрепить к выделенному"),
            )
            .clicked()
        {
            let target_id = world.instances[sel.unwrap()].id;
            match world.set_parent(idx, Some(target_id)) {
                Ok(()) => log::info!("«{name}» прикреплён к выделенному"),
                Err(e) => log::warn!("{e}"),
            }
            ui.close();
        }
        if ui
            .add_enabled(
                world.instances[idx].parent.is_some(),
                egui::Button::new("Открепить (в корень)"),
            )
            .clicked()
        {
            match world.set_parent(idx, None) {
                Ok(()) => log::info!("«{name}» откреплён в корень"),
                Err(e) => log::warn!("{e}"),
            }
            ui.close();
        }
    });
}

/// Дроп на пустое место убран отдельным обработчиком: строка-источник
/// получает drag_stopped в любом случае (egui держит жест на ней) и при
/// drop_target = None открепляет объект в корень.

/// Иконка-переключатель панели (правый верхний угол, видна всегда).
/// Вызывается ПОСЛЕ panel_ui — Area поверх панели забирает клики себе.
pub fn toggle_ui(ctx: &egui::Context, session: &mut EditorSession) {
    egui::Area::new(Id::new("outliner_toggle"))
        .anchor(Align2::RIGHT_TOP, vec2(-8.0, 8.0))
        .show(ctx, |ui| {
            let (rect, resp) = ui.allocate_exact_size(vec2(22.0, 22.0), Sense::click());
            if resp.hovered() {
                ui.painter().rect_filled(rect, 4.0, HOVER_BG);
            }
            if session.outliner.open {
                ui.painter()
                    .rect_stroke(rect, 4.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
            }
            paint_hierarchy_icon(ui.painter(), rect, session.outliner.open);
            if resp.clicked() {
                session.outliner.open = !session.outliner.open;
            }
            resp.on_hover_text("Иерархия (Ctrl+H)");
        });
}

// ─── Иконки (рисование, как в content_browser) ───────────────────────────

fn paint_triangle(p: &egui::Painter, rect: Rect, open: bool) {
    let c = rect.center();
    let pts: Vec<Pos2> = if open {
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

/// Мини-иконка иерархии: корень + два потомка на линиях-связях.
fn paint_hierarchy_icon(p: &egui::Painter, rect: Rect, active: bool) {
    let c = |x: f32, y: f32| egui::pos2(rect.left() + x, rect.top() + y);
    let color = if active { ACCENT } else { GHOST };
    p.add(egui::Shape::line_segment(
        [c(11.0, 9.0), c(11.0, 12.0)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(6.0, 12.0), c(16.0, 12.0)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(6.0, 12.0), c(6.0, 13.5)],
        Stroke::new(1.5, color),
    ));
    p.add(egui::Shape::line_segment(
        [c(16.0, 12.0), c(16.0, 13.5)],
        Stroke::new(1.5, color),
    ));
    p.rect_filled(Rect::from_center_size(c(11.0, 6.0), Vec2::splat(6.0)), 1.0, color);
    p.rect_filled(Rect::from_center_size(c(6.0, 16.0), Vec2::splat(5.0)), 1.0, color);
    p.rect_filled(Rect::from_center_size(c(16.0, 16.0), Vec2::splat(5.0)), 1.0, color);
}

/// Иконка типа меша в строке дерева.
fn paint_kind(p: &egui::Painter, rect: Rect, kind: MeshKind) {
    let c = rect.center();
    match kind {
        // Плоскость: лежащий ромб.
        MeshKind::Plane => p.add(egui::Shape::convex_polygon(
            vec![
                egui::pos2(c.x, c.y - 3.0),
                egui::pos2(c.x + 5.0, c.y),
                egui::pos2(c.x, c.y + 3.0),
                egui::pos2(c.x - 5.0, c.y),
            ],
            NODE_COLOR,
            Stroke::NONE,
        )),
        // Куб: квадрат.
        MeshKind::Cube => p.rect_filled(Rect::from_center_size(c, Vec2::splat(8.0)), 1.0, NODE_COLOR),
        // Сфера: круг.
        MeshKind::Sphere => p.circle_filled(c, 4.5, NODE_COLOR),
        // Файл: светлый документ.
        MeshKind::File => p.rect_filled(
            Rect::from_center_size(c, vec2(7.0, 9.0)),
            1.0,
            Color32::from_rgb(0xe8, 0xe8, 0xe4),
        ),
    };
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn obj(name: &str, id: u64, parent: Option<u64>) -> crate::world::WorldObject {
        use graphon_render::mesh::MeshId;
        use crate::world::MeshInstance;
        use graphon_render::snapshot::MaterialSnapshot;
        let t = glam::Mat4::IDENTITY;
        crate::world::WorldObject {
            id,
            name: name.to_string(),
            parent,
            local: t,
            instance: MeshInstance {
                mesh: MeshId::CUBE,
                transform: t,
                prev_transform: t,
                material: MaterialSnapshot::default(),
                transparent: false,
            },
        }
    }

    /// Плоский список раскладывается в дерево: дети под родителями, корни
    /// в порядке следования.
    #[test]
    fn build_tree_groups_children() {
        let objs = vec![
            obj("Пол", 1, None),
            obj("Родитель", 2, None),
            obj("Ребёнок", 3, Some(2)),
            obj("Внук", 4, Some(3)),
            obj("Сирота", 5, Some(999)),
        ];
        let (roots, children) = build_tree(&objs);
        assert_eq!(roots, vec![0, 1, 4], "сирота — корень");
        assert_eq!(children[1], vec![2]);
        assert_eq!(children[2], vec![3]);
        assert!(children[0].is_empty());
    }

    /// Сам себе родитель и цикл A→B→A — корни (без паник и вечно висящих
    /// узлов).
    #[test]
    fn build_tree_breaks_cycles() {
        let objs = vec![
            obj("A", 1, Some(1)), // сам себе родитель
            obj("B", 2, Some(3)), // цикл B→C→B
            obj("C", 3, Some(2)),
            obj("D", 4, None),
        ];
        // Оба участника цикла B→C→B становятся корнями (как в recompute).
        let (roots, children) = build_tree(&objs);
        assert_eq!(roots, vec![0, 1, 2, 3]);
        assert!(children.iter().all(|c| c.is_empty()));
    }

    /// Переименование не ломает дерево: родство по id, не по имени.
    #[test]
    fn build_tree_survives_renames() {
        let mut objs = vec![
            obj("Родитель", 1, None),
            obj("Ребёнок", 2, Some(1)),
        ];
        objs[0].name = "Другое имя".into();
        let (roots, children) = build_tree(&objs);
        assert_eq!(roots, vec![0]);
        assert_eq!(children[0], vec![1]);
    }

    /// Фильтр: подстрока без учёта регистра; пустой фильтр пропускает всех.
    #[test]
    fn filter_matches_substring() {
        assert!(matches_filter("Глиняный куб", ""));
        assert!(matches_filter("Глиняный куб", "куб"));
        assert!(matches_filter("ГЛИНЯНЫЙ КУБ", "глин"));
        assert!(!matches_filter("Синяя сфера", "куб"));
    }

    /// Классификация мешей для иконок: процедурные по имени, остальное —
    /// файл.
    #[test]
    fn mesh_kind_by_name() {
        assert_eq!(mesh_kind("plane"), MeshKind::Plane);
        assert_eq!(mesh_kind("cube"), MeshKind::Cube);
        assert_eq!(mesh_kind("sphere"), MeshKind::Sphere);
        assert_eq!(mesh_kind("file:assets/meshes/crystal.gltf#Crystal"), MeshKind::File);
    }
}
