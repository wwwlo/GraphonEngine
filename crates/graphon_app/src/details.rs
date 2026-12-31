//! Панель «Параметры» (этап 11, переработка PM1 по образцу окна Parameters
//! редактора Unigine): приколотый слева док со свойствами выделенной
//! сущности — общая секция (имя/тип/id), сворачиваемые секции-панели
//! ([`crate::editor::inspect_object_category`] и соседи), подсказка при пустом
//! выделении.
//!
//! Вкладка-переключатель — на левой рельсе (rails.rs, образец — Substance
//! Painter); панель также тогглится Ctrl+I.

use egui::{vec2, Rect, Sense, Stroke, StrokeKind};

use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::{
    docked_window_ui, floating_window_ui, inspect_camera, inspect_decal, inspect_emitter,
    inspect_group, inspect_light, inspect_particles, inspect_post_volume, EditorSession,
    WIN_DETAILS,
};
use crate::theme::{ACCENT, GHOST, HOVER_BG};
use crate::world::{EntitySlot, World};

const DETAILS_SPEC: DockSpec = DockSpec {
    panel_id: "details_panel",
    side: DockSide::Left,
    panel_default: 260.0,
    panel_min: 180.0,
    win_width: 280.0,
    win_size: None,
    win_pos: Some([300.0, 80.0]),
    collapsible: false,
    pin: Some(("pin_details_float", "Прикрепить «Параметры»")),
};

/// Вкладка «Параметров» (PM3, образец — вкладки Unigine Parameters):
/// «Нода» — общая секция и типовые секции; «Физика» — тело/коллайдер/
/// масса. Вкладка «Физика» показывается только у мешей (контекстная,
/// как Property/Material у Unigine появляются по выбору).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PanelTab {
    #[default]
    Node,
    Physics,
}

impl PanelTab {
    /// Канонический ключ для UiPrefs (сериализация настроек).
    pub fn key(self) -> &'static str {
        match self {
            PanelTab::Node => "node",
            PanelTab::Physics => "physics",
        }
    }

    /// Обратный разбор; неизвестный ключ — вкладка «Нода».
    pub fn from_key(key: &str) -> Self {
        match key {
            "physics" => PanelTab::Physics,
            _ => PanelTab::Node,
        }
    }
}

/// Фильтр одиночного меша. Не меняет активную вкладку и не записывается в сцену.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InspectorCategory {
    #[default]
    All,
    General,
    Geometry,
    Material,
    Animation,
    Components,
    Behavior,
    Audio,
}

impl InspectorCategory {
    const ITEMS: [Self; 8] = [Self::All, Self::General, Self::Geometry, Self::Material, Self::Animation, Self::Components, Self::Behavior, Self::Audio];

    fn metadata(self) -> (&'static str, &'static str) {
        match self {
            Self::All => ("all", "Все параметры"),
            Self::General => ("general", "Общее"),
            Self::Geometry => ("geometry", "Геометрия"),
            Self::Material => ("material", "Материал"),
            Self::Animation => ("animation", "Анимация"),
            Self::Components => ("components", "Компоненты"),
            Self::Behavior => ("behavior", "Поведение"),
            Self::Audio => ("audio", "Звук"),
        }
    }

    pub(crate) fn groups() -> impl Iterator<Item = Self> {
        Self::ITEMS.into_iter().filter(|&category| category != Self::All && category != Self::Components)
    }

    pub fn key(self) -> &'static str {
        self.metadata().0
    }

    pub fn from_key(key: &str) -> Self {
        Self::ITEMS.into_iter().find(|item| item.key() == key).unwrap_or_default()
    }

    pub(crate) fn label(self) -> &'static str {
        self.metadata().1
    }

    fn picker(&mut self, ui: &mut egui::Ui) {
        egui::ComboBox::from_id_salt("object_inspector_category")
            .width(ui.available_width().clamp(1.0, 200.0))
            .selected_text(self.label())
            .show_ui(ui, |ui| {
                for category in Self::ITEMS {
                    if ui.selectable_value(self, category, category.label()).clicked() {
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Раздел параметров выбранного объекта");
    }
}

/// Состояние панели «Параметры» (живёт в EditorSession).
#[derive(Default)]
pub struct Details {
    /// Панель показана (Ctrl+I / иконка в левом верхнем углу).
    pub open: bool,
    /// Прикреплена левым доком (этап 29); false — плавающее окно.
    pub docked: bool,
    /// Активная вкладка (PM3); сохраняется в UiPrefs.details_tab.
    pub tab: PanelTab,
    pub category: InspectorCategory,
    pub(crate) surface_rows: crate::editor::inspector::SurfaceRowsCache,
    // Move one pointer out during immediate-mode drawing rather than copying and
    // initializing the entire (potentially large) selected-object draft every frame.
    pub(crate) object_draft: Option<Box<crate::editor::inspector::ObjectInspectorDraft>>,
    pub(crate) shader_rows: crate::editor::inspector::ShaderRowsCache,
}

impl Details {
    /// Панель открыта и прикреплена по умолчанию — преемник плавающего
    /// инспектора.
    pub fn new() -> Self {
        Self {
            open: true,
            docked: true,
            tab: PanelTab::Node,
            category: InspectorCategory::All,
            object_draft: Default::default(),
            shader_rows: Default::default(),
            surface_rows: Default::default(),
        }
    }
}

/// Кадр «Сведений» из док-блока (этап 29): левый док, вызывается ДО любых
/// Areas. None — панель не прикреплена (или закрыта) и здесь не рисуется.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
) -> Option<egui::Rect> {
    docked_window_ui(
        &DETAILS_SPEC,
        ui,
        session.details.open,
        session.details.docked,
        |ui| body_ui(ui, world, session),
    )
}

/// Плавающее окно «Параметры» (этап 29) — из плавающей секции, после Areas.
pub fn float_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let saved = session.float_rect_of(WIN_DETAILS);
    let out = floating_window_ui(
        &DETAILS_SPEC,
        ui,
        session.details.open,
        session.details.docked,
        WIN_DETAILS,
        saved,
        |ui| body_ui(ui, world, session),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_DETAILS, rect);
    }
    session.details.open = out.open;
    if out.pin_dock_clicked {
        session.details.docked = true;
    }
}

fn body_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let _panel = crate::inspector_cpu::panel();
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new(WIN_DETAILS).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Место под пин открепления (рисуется поверх угла; в доке — шире).
            ui.add_space(if session.details.docked { 40.0 } else { 26.0 });
            // «Висячие» индексы (узел удалён) снимаются до диспетчера.
            let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Selection);
            session.clear_stale_selection(world);
        });
    });
    ui.separator();

    // Полоска вкладок (PM3) — самостоятельный левый мини-док ВНУТРИ тела:
    // в ui.horizontal доступная высота правой части = высота строки, уже
    // ужатой вкладками (~110px), и ScrollArea обрежет контент по ней
    // (регресс «пропали настройки», ловится world_settings_visible_headless).
    // SidePanel честно оставляет контенту полную высоту панели/окна.
    let target = InspectorTarget::selected(world, session);
    let mesh = matches!(target, InspectorTarget::Single(EntitySlot::Object(_)));
    egui::Panel::left("details_tabs")
        .frame(egui::Frame::NONE)
        .resizable(false)
        .exact_size(40.0)
        .show(ui, |ui| tab_strip_ui(ui, mesh, session));
    let view = if let InspectorTarget::Single(EntitySlot::Object(idx)) = target {
        let tab = session.details.tab;
        let section = if tab == PanelTab::Node {
            session.details.category.picker(ui);
            session.details.category.key()
        } else {
            ""
        };
        // Отдельны и прокрутка, и ID полей: активный ввод из соседнего
        // раздела не должен попасть в другую строку или другой объект.
        egui::Id::new(("mesh_details", world.scene_serial, world.instances[idx].id, tab.key(), section))
    } else {
        target.view_key()
    };
    ui.push_id(view, |ui| {
        egui::ScrollArea::vertical()
            .id_salt("details_content")
            .auto_shrink([false, false])
            .show(ui, |ui| tab_content_ui(ui, world, session, target));
    });
}

#[derive(Clone, Copy)]
enum InspectorTarget {
    Multi,
    World,
    Single(EntitySlot),
    Empty,
}

impl InspectorTarget {
    /// Resolve once for the rail, picker and content; never clone the selected object.
    fn selected(world: &World, session: &EditorSession) -> Self {
        let _timing = crate::inspector_cpu::scope(crate::inspector_cpu::Section::Selection);
        if session.selected_entity_slots(world).len() > 1 {
            Self::Multi
        } else if session.world_selected() {
            Self::World
        } else {
            session.anchor_slot(world).map_or(Self::Empty, Self::Single)
        }
    }

    fn view_key(self) -> egui::Id {
        match self {
            Self::Single(slot) => egui::Id::new(("entity_details", std::mem::discriminant(&slot))),
            target => egui::Id::new(("details_selection", std::mem::discriminant(&target))),
        }
    }
}

fn tab_content_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession, target: InspectorTarget) {
    match target {
        InspectorTarget::Multi => crate::editor::inspect_multi(ui, world, session),
        InspectorTarget::World => crate::editor::inspect_world(ui, world, session),
        InspectorTarget::Single(EntitySlot::Object(idx)) => {
            crate::inspector_cpu::mark_object();
            if session.details.tab == PanelTab::Physics {
                crate::editor::inspect_object_physics(ui, world, idx, session);
            } else {
                let category = session.details.category;
                crate::editor::inspect_object_category(ui, world, idx, session, category);
            }
        }
        InspectorTarget::Single(EntitySlot::Group(gi)) => inspect_group(ui, world, gi, session),
        InspectorTarget::Single(EntitySlot::Light(li)) => inspect_light(ui, world, li, session),
        InspectorTarget::Single(EntitySlot::Emitter(ei)) => inspect_emitter(ui, world, ei, session),
        InspectorTarget::Single(EntitySlot::Particles(pi)) => inspect_particles(ui, world, pi, session),
        InspectorTarget::Single(EntitySlot::Decal(di)) => inspect_decal(ui, world, di, session),
        InspectorTarget::Single(EntitySlot::Camera(ci)) => inspect_camera(ui, world, ci, session),
        InspectorTarget::Single(EntitySlot::PostVolume(vi)) => inspect_post_volume(ui, world, vi, session),
        InspectorTarget::Single(EntitySlot::FogVolume(vi)) => {
            crate::editor::inspect_fog_volume(ui, world, vi, session)
        }
        InspectorTarget::Single(EntitySlot::ReflectionProbe(vi)) => {
            crate::editor::inspect_reflection_probe(ui, world, vi, session)
        }
        InspectorTarget::Empty => {
            ui.add_space(8.0);
            ui.small("Выберите объект —");
            ui.small("ЛКМ по вьюпорту или");
            ui.small("строка в «Иерархии».");
        }
    }
}

/// Полоска вкладок (PM3): узкая колонка кнопок-иконок слева; «Физика»
/// рисуется только когда якорь — меш.
fn tab_strip_ui(ui: &mut egui::Ui, mesh: bool, session: &mut EditorSession) {
    ui.vertical(|ui| {
        ui.set_min_width(30.0);
        ui.add_space(2.0);
        if tab_button_ui(
            ui,
            "Нода",
            !mesh || session.details.tab == PanelTab::Node,
            paint_node_icon,
        ) {
            session.details.tab = PanelTab::Node;
        }
        // «Физика» показывается только у одиночного меша (в мультиселекте
        // контент — общие поля).
        if mesh
            && tab_button_ui(
                ui,
                "Физика",
                session.details.tab == PanelTab::Physics,
                paint_physics_icon,
            )
        {
            session.details.tab = PanelTab::Physics;
        }
    });
    ui.add_space(4.0);
}

/// Квадратная кнопка-иконка вкладки; true — клик.
fn tab_button_ui(
    ui: &mut egui::Ui,
    tooltip: &str,
    selected: bool,
    paint: impl FnOnce(&egui::Painter, Rect, egui::Color32),
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(vec2(24.0, 24.0), Sense::click());
    let color = if selected { ACCENT } else { GHOST };
    if resp.hovered() {
        ui.painter().rect_filled(rect, 4.0, HOVER_BG);
    }
    if selected {
        ui.painter()
            .rect_stroke(rect, 4.0, Stroke::new(1.5, ACCENT), StrokeKind::Inside);
    }
    paint(ui.painter(), rect, color);
    resp.on_hover_text(tooltip).clicked()
}

/// Иконка вкладки «Нода»: кубик в изометрии (шестиугольник + рёбра).
fn paint_node_icon(p: &egui::Painter, rect: Rect, color: egui::Color32) {
    let c = rect.center();
    let r = rect.width() * 0.32;
    let h = r * 0.5;
    // Вершины шестиугольника (верх/низ сплюснуты — изометрический куб).
    let top = c + vec2(0.0, -r);
    let bottom = c + vec2(0.0, r);
    let tl = c + vec2(-r, -h);
    let tr = c + vec2(r, -h);
    let bl = c + vec2(-r, h);
    let br = c + vec2(r, h);
    let stroke = Stroke::new(1.4, color);
    p.add(egui::Shape::line_segment([tl, top], stroke));
    p.add(egui::Shape::line_segment([top, tr], stroke));
    p.add(egui::Shape::line_segment([tr, br], stroke));
    p.add(egui::Shape::line_segment([br, bottom], stroke));
    p.add(egui::Shape::line_segment([bottom, bl], stroke));
    p.add(egui::Shape::line_segment([bl, tl], stroke));
    // Видимые рёбра куба: центр — к верхней левой, верхней правой и
    // нижней вершинам (три лица сходятся в центре силуэта).
    p.add(egui::Shape::line_segment([tl, c], stroke));
    p.add(egui::Shape::line_segment([tr, c], stroke));
    p.add(egui::Shape::line_segment([c, bottom], stroke));
}

/// Иконка вкладки «Физика»: ящик на пружине-змейке (тело/коллайдер).
fn paint_physics_icon(p: &egui::Painter, rect: Rect, color: egui::Color32) {
    let stroke = Stroke::new(1.4, color);
    // Ящик — верхняя треть.
    let box_top = rect.top() + rect.height() * 0.14;
    let box_h = rect.height() * 0.30;
    let inset = rect.width() * 0.24;
    let bx = Rect::from_min_size(
        egui::pos2(rect.left() + inset, box_top),
        vec2(rect.width() - 2.0 * inset, box_h),
    );
    p.rect_stroke(bx, 2.0, stroke, StrokeKind::Inside);
    // Пружина — зигзаг под ящиком.
    let mut y = bx.bottom() + 3.0;
    let bottom = rect.bottom() - 4.0;
    let mid = rect.center().x;
    let amp = rect.width() * 0.22;
    let mut left = true;
    let steps = 3;
    let dy = (bottom - y) / steps as f32;
    let mut prev = egui::pos2(mid, y);
    for _ in 0..steps {
        y += dy;
        let next = egui::pos2(mid + if left { -amp } else { amp }, y - dy * 0.5);
        p.add(egui::Shape::line_segment([prev, next], stroke));
        prev = next;
        left = !left;
    }
    p.add(egui::Shape::line_segment(
        [prev, egui::pos2(mid, bottom)],
        stroke,
    ));
}

/// Мини-иконка «ползунки» (вкладка «Параметров» на левой рельсе, rails.rs).
pub(crate) fn paint_sliders_icon(p: &egui::Painter, rect: Rect, active: bool) {
    let c = |x: f32, y: f32| egui::pos2(rect.left() + x, rect.top() + y);
    let color = if active { ACCENT } else { GHOST };
    let line = Stroke::new(1.5, color);
    for (i, y) in [6.0f32, 11.0, 16.0].into_iter().enumerate() {
        let knob_x = [7.0f32, 15.0, 10.0][i];
        p.add(egui::Shape::line_segment([c(4.0, y), c(18.0, y)], line));
        p.circle_filled(c(knob_x, y), 2.5, color);
    }
}

#[cfg(test)]
mod category_tests;

#[cfg(test)]
mod tests {
    /// Диагностика регресса ScrollArea: контент вкладки «Параметров»
    /// обязан попадать в кадр (настройки «пропали» после обёртки в скролл).
    /// Обе вёрстки: док-панель и плавающее окно (egui-layout-guard).
    #[test]
    fn tab_content_visible_headless_both_variants() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.selected = Some(0);
        // Детерминированная сцена с объектом-тегами: World::new() в тестах
        // без CWD-ассетов пуст (старый тест проходил по пустой ветке).
        let scene = crate::scene::SceneData::from_ges_str(
            r"
scene: { version: 1, name: 'чипы' }
settings:
  camera: { orbit_radius: 9.5, height: 4.4, target: [0.0, 0.9, 0.0] }
  sun: { dir: [0.5, 0.487, 0.716], color: [1.0, 0.94, 0.86], intensity: 8.0 }
  ambient: { sky: [0.34, 0.46, 0.66], sky_gain: 0.12, ground: [0.32, 0.26, 0.2], ground_gain: 0.08 }
nodes:
  - id: 1
    name: А
    tags: [ai.enemy, goblin]
    mesh:
      source: { path: procedural:cube }
",
            &crate::asset_ids::AssetRegistry::empty(),
        )
        .unwrap();
        let mut world = crate::world::World::from_scene(&scene);
        // Секция «Теги»: чипы из словаря + чужой тег с «?» (HP уехало
        // в переменные .geb — боевой слой на графах).
        world.project.tags = vec!["ai".into(), "ai.enemy".into()];
        let collect_texts = |world: &mut crate::world::World,
                             session: &mut crate::editor::EditorSession,
                             docked: bool|
         -> Vec<String> {
            let ctx = egui::Context::default();
            let mut run = || {
                let mut raw = egui::RawInput::default();
                // Высота с запасом: секция материала (фолдауты поверхности/PBR)
                // выросла против плоского списка — нижняя игла «из словаря…»
                // должна попадать в кадр, а не в сгиб (иглы снизу сгиба).
                raw.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1600.0, 1800.0),
                ));
                let mut full = ctx.run_ui(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        if docked {
                            super::docked_ui(ui, world, session);
                        } else {
                            super::float_ui(ui, world, session);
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
            if docked {
                run()
            } else {
                // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
                let _ = run();
                run()
            }
        };
        for docked in [true, false] {
            session.details.docked = docked;
            let texts = collect_texts(&mut world, &mut session, docked);
            println!("тексты панели (docked={docked}): {texts:#?}");
            // Плавающее окно дефолтной высоты обрезает список секций скроллом
            // («Теги» ниже сгиба — как и раньше, с HP-строкой): там проверяем
            // подписи до сгиба, в доке — полный набор.
            let needles: &[&str] = if docked {
                &["Все параметры", "Имя", "Теги", "ai.enemy ✕", "goblin? ✕", "из словаря…"]
            } else {
                &["Все параметры", "Имя", "Трансформ"]
            };
            for needle in needles {
                assert!(
                    texts.iter().any(|(t)| t.contains(needle)),
                    "контент вкладки «{needle}» пропал из кадра (docked={docked}): {texts:?}"
                );
            }
        }
    }

    /// Узел «Мир»: секции настроек (Освещение/SSAO/Звук…) обязаны быть
    /// в кадре под скроллом — «пропали настройки».
    #[test]
    fn world_settings_visible_headless() {
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.selected_world = true;
        let mut world = crate::world::World::from_scene(&crate::scene::SceneData::demo());
        let ctx = egui::Context::default();
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, 900.0),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                super::docked_ui(ui, &mut world, &mut session);
            });
        });
        full.textures_delta.clear();
        let texts: Vec<(String, [f32; 2])> = full
            .shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::epaint::Shape::Text(t) => {
                    Some((t.galley.job.text.clone(), [t.pos.x, t.pos.y]))
                }
                _ => None,
            })
            .collect();
        println!("мир: {texts:#?}");
        // Опорные подписи — от верха до хвоста видимой части (900 px):
        // «Окклюзия» (Hi-Z) в середине; секция «Пробы отражений» уехала
        // из «Мира» (пробы стали нодами иерархии, план «отражения
        // объектами сцены», 2026-11-25) — хвост «Тени» вернулся, нижняя
        // опора — «Запас к солнцу, м».
        for needle in [
            "Освещение",
            "Небо",
            "SSAO",
            "SAO",
            "GPU Occlusion Culling",
            "Тени",
        ] {
            assert!(
                texts.iter().any(|(t, _)| t.contains(needle)),
                "секция «{needle}» пропала: {texts:?}"
            );
        }
        // Тот же тело в ПЛАВАЮЩЕМ окне: вкладки-Panel и скролл обязаны
        // работать и там. Первый кадр — sizing-пасс egui (окно ещё пусто),
        // проверяем второй. «Заполняющий свет»/«Звук» ниже сгиба окна —
        // их достаёт прокрутка, поэтому верхние секции.
        session.details.docked = false;
        let ctx = egui::Context::default();
        let mut run = |world: &mut crate::world::World,
                       session: &mut crate::editor::EditorSession|
         -> Vec<String> {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1600.0, 900.0),
            ));
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::float_ui(ui, world, session);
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
        let _warmup = run(&mut world, &mut session);
        let texts = run(&mut world, &mut session);
        // 42e: третья секция «Кастомных параметров» опустила сгиб окна —
        // «SSAO» уходит за сгиб (её достаёт прокрутка), опорная — «Небо»
        // выше «Кастомных параметров»; полную длину проверяет док выше.
        for needle in ["Освещение", "Небо"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "плавающее окно: секция «{needle}» пропала: {texts:?}"
            );
        }
    }

    /// Визуальное редактирование физики: блок авторского размера коллайдера
    /// в «Физике» (и общей секции мультиселекта) обязан попадать в кадр —
    /// док и плавающее окно. Опорные подписи снизу секции: «Трение»/
    /// «Упругость»/«Убрать физику»/«Связи»; сам блок — «Радиус» (sphere).
    #[test]
    fn physics_size_rows_visible_headless() {
        use crate::scene::SceneData;
        let mut world = crate::world::World::from_scene(&SceneData::demo());
        // Два тела с физикой: сфера (якорь) и бокс (сосед мультиселекта).
        let mut sphere_physics = graphon_physics::BodyParams::default();
        sphere_physics.collider = graphon_physics::ColliderKind::Sphere;
        world.instances[0].physics = Some(sphere_physics);
        world.instances[1].physics = Some(graphon_physics::BodyParams::default());
        let second_id = world.instances[1].id;

        let frame_texts = |world: &mut crate::world::World,
                           session: &mut crate::editor::EditorSession,
                           docked: bool|
         -> Vec<String> {
            let ctx = egui::Context::default();
            let mut run = || {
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
                            super::float_ui(ui, world, session);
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
            if docked {
                run()
            } else {
                // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
                let _ = run();
                run()
            }
        };

        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.details.tab = crate::details::PanelTab::Physics;
        session.selected = Some(0);

        let texts = frame_texts(&mut world, &mut session, true);
        for needle in ["Радиус", "Трение", "Упругость", "Убрать физику", "Связи"]
        {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Тот же контент в плавающем окне (хвост под скроллом — верхние).
        session.details.docked = false;
        let texts = frame_texts(&mut world, &mut session, false);
        for needle in ["Радиус", "Убрать физику"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "окно: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Цилиндр/конус: «Полувысота» (те же ручки, что у капсулы) + чекбокс
        // сенсора; hull — строка «оболочка из меша» без блока размера.
        for (collider, needles) in [
            (
                graphon_physics::ColliderKind::Cylinder,
                vec!["Радиус", "Полувысота", "триггер"],
            ),
            (
                graphon_physics::ColliderKind::Cone,
                vec!["Радиус", "Полувысота"],
            ),
            (
                graphon_physics::ColliderKind::Hull,
                vec!["оболочка из меша"],
            ),
        ] {
            world.instances[0].physics = Some(graphon_physics::BodyParams {
                collider,
                ..Default::default()
            });
            session.selected = Some(0);
            session.details.docked = true;
            let texts = frame_texts(&mut world, &mut session, true);
            for needle in &needles {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док ({collider:?}): «{needle}» пропал из кадра: {texts:?}"
                );
            }
            session.details.docked = false;
            let texts = frame_texts(&mut world, &mut session, false);
            for needle in &needles {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "окно ({collider:?}): «{needle}» пропал из кадра: {texts:?}"
                );
            }
        }
        // Мультиселект (PM5): общая секция «Физика» якоря с тем же блоком.
        session.details.docked = true;
        world.instances[0].physics = Some(graphon_physics::BodyParams {
            collider: graphon_physics::ColliderKind::Sphere,
            ..Default::default()
        });
        session.extra_selected = vec![second_id];
        let texts = frame_texts(&mut world, &mut session, true);
        for needle in ["Радиус", "Масса"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "мультиселект: «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Страж (egui-layout-guard): секция «Проекция» инспектора камеры —
    /// комбо вида проекции и ползунки fov («размер орто» у ортографии) —
    /// обязана попадать в кадр: док и плавающее окно. Переключение вида в
    /// комбо меняет набор ручек (регресс «выбрал орто — слайдер пропал»).
    #[test]
    fn camera_projection_rows_visible_headless() {
        use crate::scene::{CamProjection, SceneData, DEFAULT_CAM_ORTHO_SIZE};
        let mut world = crate::world::World::from_scene(&SceneData::demo());
        world.cameras.push(crate::world::CameraNode {
            tags: Vec::new(),
            id: 500,
            name: "Главная".into(),
            parent: None,
            local: glam::Mat4::IDENTITY,
            transform: glam::Mat4::IDENTITY,
            fov: 50.0,
            near: 0.1,
            far: 80.0,
            projection: CamProjection::Perspective,
            post_stack: Vec::new(),
            ortho_size: DEFAULT_CAM_ORTHO_SIZE,
            fly: false,
            speed: 6.0,
            sensitivity: 2.2,
            active: false,
            behavior_graph: Vec::new(),
            script_params: Default::default(),
            canvas: None,
        });
        let frame_texts = |world: &mut crate::world::World,
                           session: &mut crate::editor::EditorSession,
                           docked: bool|
         -> Vec<String> {
            let ctx = egui::Context::default();
            let mut run = || {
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
                            super::float_ui(ui, world, session);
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
            if docked {
                run()
            } else {
                // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
                let _ = run();
                run()
            }
        };

        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.selected_camera = Some(0);
        // Перспектива: комбо «Перспектива» + fov; near/far общие.
        let texts = frame_texts(&mut world, &mut session, true);
        for needle in ["Проекция", "Перспектива", "fov°", "near", "Теги"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "док: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        session.details.docked = false;
        let texts = frame_texts(&mut world, &mut session, false);
        for needle in ["Проекция", "fov°"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "окно: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        // Ортография: «размер орто» вместо «fov°» (комбо — «Ортографическая»).
        world.cameras[0].projection = CamProjection::Orthographic;
        session.details.docked = true;
        let texts = frame_texts(&mut world, &mut session, true);
        for needle in ["Ортографическая", "размер орто", "near"] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "орто: «{needle}» пропал из кадра: {texts:?}"
            );
        }
        assert!(
            !texts.iter().any(|t| t.contains("fov°")),
            "у ортокамеры fov-ручки быть не должно: {texts:?}"
        );
    }

    /// Регресс: выпадашка «Коллайдер» вкладки «Физика» обязана менять вид
    /// коллайдера объекта — клик по кнопке, клик по пункту попапа, мир
    /// получил новый ColliderKind (репорт: «не могу выбрать ничего кроме
    /// box»). Headless-клики по подписям, док-панель «Параметры».
    #[test]
    fn physics_collider_combo_changes_kind_headless() {
        let mut world = crate::world::World::new();
        let idx = world.instances.len();
        world.spawn_gameplay_object(
            "Куб",
            "cube",
            glam::Mat4::IDENTITY,
            Some(graphon_physics::BodyParams::default()),
        );
        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.details.tab = crate::details::PanelTab::Physics;
        session.selected = Some(idx);

        let ctx = egui::Context::default();
        struct Frame {
            texts: Vec<String>,
            places: Vec<(String, egui::Rect)>,
        }
        let mut run = |world: &mut crate::world::World,
                       session: &mut crate::editor::EditorSession,
                       events: Vec<egui::Event>|
         -> Frame {
            let mut raw = egui::RawInput::default();
            raw.screen_rect = Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1920.0, 1080.0),
            ));
            raw.events = events;
            let mut full = ctx.run_ui(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    super::docked_ui(ui, world, session);
                });
            });
            full.textures_delta.clear();
            let mut texts = Vec::new();
            let mut places = Vec::new();
            for c in &full.shapes {
                if let egui::epaint::Shape::Text(t) = &c.shape {
                    texts.push(t.galley.job.text.clone());
                    places.push((
                        t.galley.job.text.clone(),
                        egui::Rect::from_min_size(t.pos, t.galley.size()),
                    ));
                }
            }
            Frame { texts, places }
        };

        // Прогрев (sizing-пасс), затем кадр пробы с координатой кнопки.
        let _ = run(&mut world, &mut session, vec![]);
        let probe = run(&mut world, &mut session, vec![]);
        assert!(
            !probe.texts.iter().any(|t| t == "sphere"),
            "попап закрыт до клика: {:?}",
            probe.texts
        );
        // Живой клик по кнопке комбобокса: press на одном кадре, release на
        // следующем (попап открывается со 2-го кадра — первый его кадр —
        // sizing-пасс без шейпов, поэтому кадр ожидания обязателен).
        let press_at = |probe: &Frame, needle: &str, pressed: bool| -> Vec<egui::Event> {
            let r = probe
                .places
                .iter()
                .find(|(t, _)| t == needle)
                .map(|(_, r)| *r)
                .unwrap_or_else(|| panic!("подпись «{needle}» не найдена: {:?}", probe.texts));
            let c = r.center();
            let mut events = vec![egui::Event::PointerMoved(c)];
            if pressed {
                events.push(egui::Event::PointerButton {
                    pos: c,
                    button: egui::PointerButton::Primary,
                    pressed: true,
                    modifiers: egui::Modifiers::default(),
                });
            } else {
                events.push(egui::Event::PointerButton {
                    pos: c,
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: egui::Modifiers::default(),
                });
            }
            events
        };
        run(&mut world, &mut session, press_at(&probe, "box", true));
        run(&mut world, &mut session, press_at(&probe, "box", false));
        let probe = run(&mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t == "sphere"),
            "попап комбобокса не открылся: {:?}",
            probe.texts
        );
        // Клик по «sphere»: значение пишется в edits и применяется к миру
        // тем же кадром (edits.apply в конце inspect_object_physics).
        run(&mut world, &mut session, press_at(&probe, "sphere", true));
        run(&mut world, &mut session, press_at(&probe, "sphere", false));
        let collider = world.instances[idx].physics.map(|p| p.collider);
        assert_eq!(
            collider,
            Some(graphon_physics::ColliderKind::Sphere),
            "выпадашка «Коллайдер» не сменила вид"
        );
        // И обратно — сфера → бокс (двусторонность, регресс на «только box»).
        let probe = run(&mut world, &mut session, vec![]);
        assert!(
            probe.texts.iter().any(|t| t == "sphere"),
            "выбор не записался — кнопка снова «box»: {:?}",
            probe.texts
        );
        run(&mut world, &mut session, press_at(&probe, "sphere", true));
        run(&mut world, &mut session, press_at(&probe, "sphere", false));
        let probe = run(&mut world, &mut session, vec![]);
        run(&mut world, &mut session, press_at(&probe, "box", true));
        run(&mut world, &mut session, press_at(&probe, "box", false));
        let probe = run(&mut world, &mut session, vec![]);
        assert!(
            !probe.texts.iter().any(|t| t == "sphere"),
            "после обратного выбора попап должен быть закрыт: {:?}",
            probe.texts
        );
        let collider = world.instances[idx].physics.map(|p| p.collider);
        assert_eq!(
            collider,
            Some(graphon_physics::ColliderKind::Box),
            "обратная смена вида не применилась"
        );
    }

    /// Ragdoll (В2-15): чекбокс «Ragdoll в Play» у скин-ноды — на видном
    /// месте вкладки «Нода» (сразу под общей секцией): док и плавающее
    /// окно. Без скина чекбокс не рисуется (опорная подпись «LOD» —
    /// маркер соседней секции ниже; у демо-ноды без скина «Ragdoll» нет).
    #[test]
    fn ragdoll_checkbox_visible_headless_both_variants() {
        use crate::scene::SceneData;
        let mut world = crate::world::World::from_scene(&SceneData::demo());
        // Скин-нода: мини-скелет на первом инстансе (как манекен anim.rs).
        let skin = graphon_render::mesh::SkinAsset {
            joints: vec![[0, 0, 0, 0]],
            weights: vec![[1.0; 4]],
            skeleton: std::sync::Arc::new(graphon_render::anim::Skeleton {
                name: "мини".into(),
                parents: vec![-1, 0],
                names: vec!["корень".into(), "кончик".into()],
                rest_local: vec![
                    graphon_render::anim::LocalTransform::default(),
                    graphon_render::anim::LocalTransform::default(),
                ],
                inverse_binds: vec![glam::Mat4::IDENTITY; 2],
            }),
            clips: std::sync::Arc::new(Vec::new()),
            modifiers: Vec::new(),
            blend_spaces: Vec::new(),
            sections: Vec::new(),
            clip_tags: Vec::new(),
        };
        let meshes = std::sync::Arc::make_mut(&mut world.meshes);
        let mesh = meshes.push_skinned("мини".into(), graphon_render::mesh::cube(), skin);
        world.instances[0].instance.mesh = mesh;

        let frame_texts = |world: &mut crate::world::World,
                           session: &mut crate::editor::EditorSession,
                           docked: bool|
         -> Vec<String> {
            let ctx = egui::Context::default();
            let mut run = || {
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
                            super::float_ui(ui, world, session);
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
            if docked {
                run()
            } else {
                // Плавающее окно: первый кадр — sizing-пасс, проверяем второй.
                let _ = run();
                run()
            }
        };

        let mut session = crate::editor::test_session();
        session.details.open = true;
        session.details.docked = true;
        session.details.tab = crate::details::PanelTab::Node;
        session.selected = Some(0);

        use super::InspectorCategory as Cat;
        session.details.category = Cat::Animation;
        for docked in [true, false] {
            session.details.docked = docked;
            session.selected = Some(0);
            let texts = frame_texts(&mut world, &mut session, docked);
            for needle in ["Ragdoll в Play", "физическая кукла из костей скелета", "Контроллер анимации"] {
                assert!(texts.iter().any(|t| t.contains(needle)), "docked={docked} {needle}: {texts:?}");
            }

            session.selected = Some(1);
            let texts = frame_texts(&mut world, &mut session, docked);
            assert!(!texts.iter().any(|t| t.contains("Ragdoll в Play")));
            assert!(texts.iter().any(|t| t.contains("со скелетом")), "{texts:?}");
            session.selected = Some(0);
            assert!(frame_texts(&mut world, &mut session, docked).iter().any(|t| t.contains("Ragdoll в Play")));
        }

        // Старые соседние контролы не исчезли: доступны в своих категориях.
        for (category, needle) in [(Cat::General, "Трансформ"), (Cat::Geometry, "LOD"), (Cat::Material, "Поверхности")] {
            session.details.category = category;
            let texts = frame_texts(&mut world, &mut session, false);
            assert!(texts.iter().any(|t| t.contains(needle)), "{category:?}: {texts:?}");
        }
    }
}
