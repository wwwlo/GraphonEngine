//! Окно «Ввод»: карта ввода .geim — два режима.
//!
//! «Ребиндинг» (дефолт): персональные привязки поверх ассета — пишутся в
//! per-user оверрайды (`%APPDATA%\graphon\input_overrides.yaml`), проектный
//! файл не трогается. «Правка карты»: структура и дефолты ассета (добавить/
//! переименовать/удалить действие или ось, дефолтные привязки) — черновик
//! сессии, «Сохранить карту» пишет канонику в файл .geim.
//!
//! Захват привязки: клик по чипу/«+» ставит [`CaptureTarget`] в сессию;
//! app.rs перехватывает ближайшее нажатие (клавиша/кнопка/колесо) до хоткеев
//! и Play-ввода и зовёт [`apply_capture`]. Esc отменяет захват.

use crate::editor::windows::{docked_window_ui, floating_window_ui, DockSide, DockSpec};
use crate::editor::{EditorSession, WIN_INPUT};
use crate::input::Binding;
use crate::input_map::{InputBindings, InputMapAsset};
use crate::world::World;

const INPUT_SPEC: DockSpec = DockSpec {
    panel_id: "input_window_dock",
    side: DockSide::Right,
    panel_default: 300.0,
    panel_min: 220.0,
    win_width: 380.0,
    win_size: None,
    win_pos: None,
    collapsible: false,
    pin: Some(("pin_input", "Прикрепить «Ввод» (правый док)")),
};

/// Что перезаписывает ближайший захваченный ввод.
#[derive(Clone, PartialEq, Debug)]
pub struct CaptureTarget {
    /// true — правка черновика ассета (режим «Правка карты»); false —
    /// per-user оверрайд (режим «Ребиндинг»).
    pub edit: bool,
    pub kind: CaptureKind,
    /// Заменяемый индекс в списке привязок; None — добавить в конец.
    pub replace: Option<usize>,
}

#[derive(Clone, PartialEq, Debug)]
pub enum CaptureKind {
    Action(String),
    AxisPos(String),
    AxisNeg(String),
}

impl CaptureTarget {
    /// Заглушка для `take()` на пустом Option: apply_capture её игнорирует.
    pub fn cancel() -> Self {
        Self {
            edit: false,
            kind: CaptureKind::Action(String::new()),
            replace: None,
        }
    }
}

/// Применить захваченную привязку. Вызывается из app.rs (hotkeys.rs),
/// когда окно «Ввод» ждёт нажатия.
pub fn apply_capture(
    bindings: &mut InputBindings,
    session: &mut EditorSession,
    target: CaptureTarget,
    b: Binding,
) {
    let edit = target.edit;
    let replace = target.replace;
    match &target.kind {
        CaptureKind::Action(name) if !name.is_empty() => {
            let name = name.clone();
            if edit {
                let Some(draft) = &mut session.input_draft else {
                    return;
                };
                let Some(act) = draft.actions.iter_mut().find(|a| a.name == name) else {
                    return;
                };
                push_or_replace(&mut act.bindings, replace, b);
            } else {
                let Some(rel) = bindings.map_rel().map(str::to_string) else {
                    return; // встроенный дефолт: ребиндинг некуда писать
                };
                let cur = bindings
                    .effective_map()
                    .action(&name)
                    .map(|a| a.bindings.clone())
                    .unwrap_or_default();
                let mut next = cur;
                push_or_replace(&mut next, replace, b);
                bindings.overrides.set_action_bindings(&rel, &name, next);
                bindings.overrides.save();
                bindings.sync();
            }
        }
        CaptureKind::AxisPos(name) | CaptureKind::AxisNeg(name) if !name.is_empty() => {
            let name = name.clone();
            let positive = matches!(target.kind, CaptureKind::AxisPos(_));
            if edit {
                let Some(draft) = &mut session.input_draft else {
                    return;
                };
                let Some(ax) = draft.axes.iter_mut().find(|a| a.name == name) else {
                    return;
                };
                let side = if positive {
                    &mut ax.positive
                } else {
                    &mut ax.negative
                };
                push_or_replace(side, replace, b);
            } else {
                let Some(rel) = bindings.map_rel().map(str::to_string) else {
                    return;
                };
                let cur = bindings
                    .overrides
                    .effective_axis_side(&rel, bindings.asset_map(), &name, positive)
                    .to_vec();
                let mut next = cur;
                push_or_replace(&mut next, replace, b);
                bindings
                    .overrides
                    .set_axis_side(&rel, &name, positive, next);
                bindings.overrides.save();
                bindings.sync();
            }
        }
        _ => {}
    }
}

fn push_or_replace(list: &mut Vec<Binding>, replace: Option<usize>, b: Binding) {
    match replace {
        Some(i) if i < list.len() => list[i] = b,
        _ => list.push(b),
    }
}

/// Док-часть пары: «Ввод» прикреплён правым доком. pub: смоук-бин
/// (input_smoke) рисует пару вне редактора.
pub fn docked_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
) -> Option<egui::Rect> {
    docked_window_ui(
        &INPUT_SPEC,
        ui,
        session.input_window_open,
        session.input_window_docked,
        |ui| panel_body(ui, world, session, input),
    )
}

/// Плавающая часть пары: окно с крестиком и пином. pub: смоук-бин.
pub fn float_ui(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
) {
    let saved = session.float_rect_of(WIN_INPUT);
    let out = floating_window_ui(
        &INPUT_SPEC,
        ui,
        session.input_window_open,
        session.input_window_docked,
        WIN_INPUT,
        saved,
        |ui| panel_body(ui, world, session, input),
    );
    if let Some(rect) = out.persist_rect {
        session.capture_float_rect(WIN_INPUT, rect);
    }
    session.input_window_open = out.open;
    if out.pin_dock_clicked {
        session.input_window_docked = true;
    }
}

/// Тело окна — общее для дока и плавающего окна. pub: смоук-бин
/// (input_smoke) рисует тело вне редактора.
pub fn panel_body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
) {
    // Шапка: какая карта активна.
    match input.map_rel() {
        Some(rel) => {
            ui.horizontal(|ui| {
                ui.label("Карта:");
                ui.monospace(rel);
            });
        }
        None => {
            ui.label("Карта ввода не назначена — встроенный дефолт (редактирование недоступно).");
            ui.horizontal(|ui| {
                if ui
                    .button("Создать и назначить default.geim")
                    .on_hover_text("assets/input/default.geim с набором FPS-действий")
                    .clicked()
                {
                    create_and_assign_default(world, session, input);
                }
            });
            ui.separator();
        }
    }

    // Режимы: ребиндинг (per-user) / правка карты (ассет).
    ui.horizontal(|ui| {
        ui.selectable_value(&mut session.input_edit_mode, false, "Ребиндинг");
        ui.selectable_value(&mut session.input_edit_mode, true, "Правка карты")
            .on_hover_text("Структура и дефолты ассета .geim");
    });

    // Строка состояния захвата — до списков: видна, какая строка ждёт ввода.
    if session.input_capture.is_some() {
        ui.colored_label(
            crate::theme::STATUS_WARN,
            "Нажмите клавишу, кнопку мыши или поверните колесо… (Esc — отмена)",
        );
    }

    if session.input_edit_mode {
        edit_mode_body(ui, world, session, input);
    } else {
        rebind_mode_body(ui, session, input);
    }
}

/// Режим «Ребиндинг»: эффективная карта (ассет + оверрайды), правки —
/// в per-user слой. ● — действие/ось имеет оверрайд.
fn rebind_mode_body(ui: &mut egui::Ui, session: &mut EditorSession, input: &mut InputBindings) {
    let Some(rel) = input.map_rel().map(str::to_string) else {
        ui.label(
            "Назначьте карту ввода (кнопка выше или окно «Проект»), чтобы переназначать клавиши.",
        );
        return;
    };
    let map = input.effective_map().clone();
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label("Действия");
        for act in map.actions.iter() {
            let overridden = input.overrides.action_overridden(&rel, &act.name);
            ui.horizontal(|ui| {
                ui.label(&act.name);
                if overridden {
                    ui.colored_label(crate::theme::STATUS_WARN, "●");
                }
            });
            binding_chips(ui, session, &act.name, &rel, input, &act.bindings);
        }
        ui.separator();
        ui.label("Оси");
        for ax in map.axes.iter() {
            let overridden = input.overrides.axis_overridden(&rel, &ax.name);
            ui.horizontal(|ui| {
                ui.label(&ax.name);
                if overridden {
                    ui.colored_label(crate::theme::STATUS_WARN, "●");
                }
            });
            ui.horizontal(|ui| {
                ui.label("+");
                binding_chips_side(ui, session, &ax.name, true, &rel, input, &ax.positive);
            });
            ui.horizontal(|ui| {
                ui.label("−");
                binding_chips_side(ui, session, &ax.name, false, &rel, input, &ax.negative);
            });
        }
        ui.separator();
        ui.label("● — есть персональный оверрайд. Клик по привязке — заменить, ✕ — убрать, + — добавить, ↺ — вернуть дефолт ассета.");
    });
}

/// Чипы привязок действия (режим ребиндинга).
fn binding_chips(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    name: &str,
    rel: &str,
    input: &mut InputBindings,
    effective: &[Binding],
) {
    let mut changed: Option<Vec<Binding>> = None;
    ui.horizontal(|ui| {
        for (bi, b) in effective.iter().enumerate() {
            let label = b.label();
            let clicked = ui
                .selectable_label(false, label)
                .on_hover_text("Клик — заменить (захват клавиши)")
                .clicked();
            if clicked {
                session.input_capture = Some(CaptureTarget {
                    edit: false,
                    kind: CaptureKind::Action(name.to_string()),
                    replace: Some(bi),
                });
            }
            if ui.button("✕").on_hover_text("Убрать привязку").clicked() {
                let mut next = effective.to_vec();
                next.remove(bi);
                changed = Some(next);
            }
        }
        if ui
            .button("+")
            .on_hover_text("Добавить привязку (захват)")
            .clicked()
        {
            session.input_capture = Some(CaptureTarget {
                edit: false,
                kind: CaptureKind::Action(name.to_string()),
                replace: None,
            });
        }
        if ui
            .button("↺")
            .on_hover_text("Сбросить оверрайд — вернуть дефолт ассета")
            .clicked()
        {
            input.overrides.reset_action(rel, name);
            input.overrides.save();
            input.sync();
        }
    });
    if let Some(next) = changed {
        input.overrides.set_action_bindings(rel, name, next);
        input.overrides.save();
        input.sync();
    }
}

/// Чипы одной стороны оси (режим ребиндинга).
fn binding_chips_side(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    name: &str,
    positive: bool,
    rel: &str,
    input: &mut InputBindings,
    effective: &[Binding],
) {
    let mut changed: Option<Vec<Binding>> = None;
    ui.horizontal(|ui| {
        for (bi, b) in effective.iter().enumerate() {
            let clicked = ui
                .selectable_label(false, b.label())
                .on_hover_text("Клик — заменить (захват клавиши)")
                .clicked();
            if clicked {
                session.input_capture = Some(CaptureTarget {
                    edit: false,
                    kind: if positive {
                        CaptureKind::AxisPos(name.to_string())
                    } else {
                        CaptureKind::AxisNeg(name.to_string())
                    },
                    replace: Some(bi),
                });
            }
            if ui.button("✕").on_hover_text("Убрать привязку").clicked() {
                let mut next = effective.to_vec();
                next.remove(bi);
                changed = Some(next);
            }
        }
        if ui
            .button("+")
            .on_hover_text("Добавить привязку (захват)")
            .clicked()
        {
            session.input_capture = Some(CaptureTarget {
                edit: false,
                kind: if positive {
                    CaptureKind::AxisPos(name.to_string())
                } else {
                    CaptureKind::AxisNeg(name.to_string())
                },
                replace: None,
            });
        }
        if ui
            .button("↺")
            .on_hover_text("Сбросить оверрайд — вернуть дефолт ассета")
            .clicked()
        {
            input.overrides.reset_axis(rel, name);
            input.overrides.save();
            input.sync();
        }
    });
    if let Some(next) = changed {
        input.overrides.set_axis_side(rel, name, positive, next);
        input.overrides.save();
        input.sync();
    }
}

/// Режим «Правка карты»: черновик ассета сессии (как у кривой) — имена,
/// состав, дефолтные привязки. «Сохранить карту» пишет .geim.
fn edit_mode_body(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
) {
    if input.map_rel().is_none() {
        ui.label("Карта не назначена: создайте её кнопкой выше.");
        return;
    }
    if session.input_draft_rel.as_deref() != input.map_rel() {
        session.input_draft = Some(input.asset_map().clone());
        session.input_draft_rel = input.map_rel().map(str::to_string);
    }
    if session.input_draft.is_none() {
        return;
    }
    // Keep the commit controls outside the scrolling bindings list: large action maps
    // must not push Save/Cancel beyond the window's visible area.
    let mut save = false;
    let mut cancel = false;
    ui.horizontal(|ui| {
        if ui.button("Сохранить карту").clicked() {
            save = true;
        }
        if ui.button("Отмена").clicked() {
            cancel = true;
        }
    });
    ui.label("Внимание: переименование/удаление действия осиротит ноды графов и оверрайды, которые на него ссылаются.");
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.label("Действия");
        let mut remove_action: Option<usize> = None;
        let action_count = session.input_draft.as_ref().map_or(0, |d| d.actions.len());
        for i in 0..action_count {
            // Переименование — короткий заём черновика внутри замыкания;
            // дальше — клоны имени/привязок, чтобы edit_chips мог взять
            // сессию (input_capture) без конфликта заимствований.
            ui.horizontal(|ui| {
                if let Some(draft) = &mut session.input_draft {
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut draft.actions[i].name),
                    );
                }
                if ui.button("✕").on_hover_text("Удалить действие").clicked() {
                    remove_action = Some(i);
                }
            });
            let (name, bindings) = {
                let draft = session.input_draft.as_ref();
                (
                    draft.map(|d| d.actions[i].name.clone()).unwrap_or_default(),
                    draft
                        .map(|d| d.actions[i].bindings.clone())
                        .unwrap_or_default(),
                )
            };
            edit_chips(ui, session, &name, &bindings);
        }
        if let Some(i) = remove_action {
            if let Some(draft) = &mut session.input_draft {
                draft.actions.remove(i);
            }
        }
        ui.horizontal(|ui| {
            ui.add_sized(
                [110.0, 18.0],
                egui::TextEdit::singleline(&mut session.input_new_action)
                    .hint_text("новое действие"),
            );
            if ui.button("+ Действие").clicked() {
                let name = session.input_new_action.trim().to_string();
                let unique = session
                    .input_draft
                    .as_ref()
                    .is_some_and(|d| !d.actions.iter().any(|a| a.name == name));
                if unique && !name.is_empty() {
                    if let Some(draft) = &mut session.input_draft {
                        draft.actions.push(crate::input_map::InputAction {
                            name: name.clone(),
                            bindings: Vec::new(),
                        });
                    }
                    session.input_new_action.clear();
                } else {
                    log::warn!("действие «{name}» не добавлено: пустое или дублирует существующее");
                }
            }
        });
        ui.separator();
        ui.label("Оси");
        let mut remove_axis: Option<usize> = None;
        let axis_count = session.input_draft.as_ref().map_or(0, |d| d.axes.len());
        for i in 0..axis_count {
            ui.horizontal(|ui| {
                if let Some(draft) = &mut session.input_draft {
                    ui.add_sized(
                        [110.0, 18.0],
                        egui::TextEdit::singleline(&mut draft.axes[i].name),
                    );
                }
                if ui.button("✕").on_hover_text("Удалить ось").clicked() {
                    remove_axis = Some(i);
                }
            });
            let (name, pos, neg) = {
                let draft = session.input_draft.as_ref();
                (
                    draft.map(|d| d.axes[i].name.clone()).unwrap_or_default(),
                    draft
                        .map(|d| d.axes[i].positive.clone())
                        .unwrap_or_default(),
                    draft
                        .map(|d| d.axes[i].negative.clone())
                        .unwrap_or_default(),
                )
            };
            ui.horizontal(|ui| {
                ui.label("+");
                edit_chips_side(ui, session, &name, true, &pos);
            });
            ui.horizontal(|ui| {
                ui.label("−");
                edit_chips_side(ui, session, &name, false, &neg);
            });
        }
        if let Some(i) = remove_axis {
            if let Some(draft) = &mut session.input_draft {
                draft.axes.remove(i);
            }
        }
        ui.horizontal(|ui| {
            ui.add_sized(
                [110.0, 18.0],
                egui::TextEdit::singleline(&mut session.input_new_axis).hint_text("новая ось"),
            );
            if ui.button("+ Ось").clicked() {
                let name = session.input_new_axis.trim().to_string();
                let unique = session
                    .input_draft
                    .as_ref()
                    .is_some_and(|d| !d.axes.iter().any(|a| a.name == name));
                if unique && !name.is_empty() {
                    if let Some(draft) = &mut session.input_draft {
                        draft.axes.push(crate::input_map::InputAxis {
                            name,
                            positive: Vec::new(),
                            negative: Vec::new(),
                        });
                    }
                    session.input_new_axis.clear();
                } else {
                    log::warn!("ось не добавлена: пустое имя или дубль");
                }
            }
        });
    });
    if save {
        if let Some(draft) = session.input_draft.take() {
            input.save_asset(&draft);
            session.input_draft_rel = None;
            // Браузер: свежая каноника/хэш тайла.
            if let Some(rel) = input.map_rel().map(str::to_string) {
                session.browser.invalidate_asset(&rel);
            }
            let _ = world;
        }
    }
    if cancel {
        session.input_draft = None;
        session.input_draft_rel = None;
    }
}

/// Чипы дефолтных привязок действия (режим правки) — пишут черновик.
fn edit_chips(ui: &mut egui::Ui, session: &mut EditorSession, name: &str, bindings: &[Binding]) {
    let mut remove: Option<usize> = None;
    ui.horizontal(|ui| {
        for (bi, b) in bindings.iter().enumerate() {
            if ui
                .selectable_label(false, b.label())
                .on_hover_text("Клик — заменить (захват клавиши)")
                .clicked()
            {
                session.input_capture = Some(CaptureTarget {
                    edit: true,
                    kind: CaptureKind::Action(name.to_string()),
                    replace: Some(bi),
                });
            }
            if ui.button("✕").clicked() {
                remove = Some(bi);
            }
        }
        if ui.button("+").clicked() {
            session.input_capture = Some(CaptureTarget {
                edit: true,
                kind: CaptureKind::Action(name.to_string()),
                replace: None,
            });
        }
    });
    // ✕ — прямая правка черновика (захват не нужен); замена/добавление
    // идёт через apply_capture → input_draft.
    if let Some(i) = remove {
        if let Some(draft) = &mut session.input_draft {
            if let Some(act) = draft.actions.iter_mut().find(|a| a.name == name) {
                act.bindings.remove(i);
            }
        }
    }
}

/// Чипы стороны оси (режим правки).
fn edit_chips_side(
    ui: &mut egui::Ui,
    session: &mut EditorSession,
    name: &str,
    positive: bool,
    bindings: &[Binding],
) {
    let mut remove: Option<usize> = None;
    ui.horizontal(|ui| {
        for (bi, b) in bindings.iter().enumerate() {
            if ui
                .selectable_label(false, b.label())
                .on_hover_text("Клик — заменить (захват клавиши)")
                .clicked()
            {
                session.input_capture = Some(CaptureTarget {
                    edit: true,
                    kind: if positive {
                        CaptureKind::AxisPos(name.to_string())
                    } else {
                        CaptureKind::AxisNeg(name.to_string())
                    },
                    replace: Some(bi),
                });
            }
            if ui.button("✕").clicked() {
                remove = Some(bi);
            }
        }
        if ui.button("+").clicked() {
            session.input_capture = Some(CaptureTarget {
                edit: true,
                kind: if positive {
                    CaptureKind::AxisPos(name.to_string())
                } else {
                    CaptureKind::AxisNeg(name.to_string())
                },
                replace: None,
            });
        }
    });
    if let Some(i) = remove {
        if let Some(draft) = &mut session.input_draft {
            if let Some(ax) = draft.axes.iter_mut().find(|a| a.name == name) {
                let side = if positive {
                    &mut ax.positive
                } else {
                    &mut ax.negative
                };
                side.remove(i);
            }
        }
    }
}

/// Создать assets/input/default.geim из встроенного дефолта и назначить
/// его в project.gproj (write-through, как правки окна «Проект»).
fn create_and_assign_default(
    world: &mut World,
    session: &mut EditorSession,
    input: &mut InputBindings,
) {
    let rel = "input/default.geim";
    let dir = format!("{}/input", crate::content_browser::ROOT);
    if let Err(e) = std::fs::create_dir_all(&dir) {
        log::warn!("карта ввода: каталог не создан: {e}");
        return;
    }
    let path = format!("{}/{}", crate::content_browser::ROOT, rel);
    let map = InputMapAsset::default_map();
    let text = match map.to_geim_string() {
        Ok(t) => t,
        Err(e) => {
            log::warn!("карта ввода: сериализация: {e}");
            return;
        }
    };
    if let Err(e) = std::fs::write(&path, &text) {
        log::warn!("карта ввода: запись {path}: {e}");
        return;
    }
    crate::asset_ids::ensure_uid(
        std::path::Path::new(&path),
        crate::asset_ids::MetaKind::InputMap,
    );
    world.project.input_map = Some(rel.to_string());
    if let Err(e) = world.project.save(&world.project_path) {
        log::warn!("project.gproj не сохранён: {e}");
    }
    input.assign_if_changed(Some(rel));
    input.sync();
    session.browser.invalidate();
    log::info!("карта ввода создана и назначена: {rel}");
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Прогон пары «док/плавающее окно» headless; возвращает тексты кадра.
    fn run_container(
        ctx: &egui::Context,
        world: &mut World,
        session: &mut EditorSession,
        input: &mut InputBindings,
        docked: bool,
    ) -> Vec<String> {
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1600.0, if docked { 1800.0 } else { 900.0 }),
        ));
        let mut full = ctx.run_ui(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                if docked {
                    docked_ui(ui, world, session, input);
                } else {
                    float_ui(ui, world, session, input);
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
    }

    /// Страж видимости (egui-layout-guard): оба контейнера. Док (панель во
    /// всю высоту) проверяет полную длину — опорные подписи снизу сгиба:
    /// хвост легенды и последние строки списков. Плавающее окно короче —
    /// опорные подписи из видимой части (полную длину покрыл док).
    #[test]
    fn input_window_visible_both_containers() {
        for docked in [true, false] {
            let ctx = egui::Context::default();
            ctx.all_styles_mut(|s| s.animation_time = 0.0);
            let mut session = crate::editor::test_session();
            session.input_window_open = true;
            session.input_window_docked = docked;
            let mut world = World::new();
            // Назначенная карта: файла нет — sync оставляет встроенный
            // дефолт, но rel задан и окно показывает списки (не hint).
            let mut input = InputBindings::new();
            input.assign_if_changed(Some("input/test.geim"));
            input.sync();
            // Плавающее окно: первый прогон — sizing-пасс, проверяем
            // второй (доку рисуется сразу — прогрев ему не вредит).
            let texts = run_container(&ctx, &mut world, &mut session, &mut input, docked);
            let texts = run_container(&ctx, &mut world, &mut session, &mut input, docked);
            let needles: &[&str] = if docked {
                &[
                    "Ребиндинг",
                    "Правка карты",
                    "Действия",
                    "Оси",
                    // Снизу сгиба: последняя ось и хвост легенды.
                    "vehicle_camera_orbit_y",
                    "reload",
                    "ЛКМ",
                    "вернуть дефолт ассета",
                ]
            } else {
                // Автомобильные действия увеличили список. Оси и легенду
                // проверяет высокий док; здесь опора — низ видимой части.
                &[
                    "Ребиндинг",
                    "Действия",
                    "vehicle_handbrake",
                    "vehicle_shift_down",
                ]
            };
            for needle in needles {
                assert!(
                    texts.iter().any(|t| t.contains(needle)),
                    "док={docked}: «{needle}» пропал из кадра: {texts:?}"
                );
            }
        }
    }

    /// Страж режима «Правка карты»: черновик и кнопки сейва/отмены видимы,
    /// опорная подпись — предупреждение внизу (снизу сгиба).
    #[test]
    fn input_window_edit_mode_visible() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.input_window_open = true;
        session.input_window_docked = true;
        session.input_edit_mode = true;
        let mut world = World::new();
        let mut input = InputBindings::new();
        input.assign_if_changed(Some("input/test.geim"));
        input.sync();
        let texts = run_container(&ctx, &mut world, &mut session, &mut input, true);
        for needle in [
            "Сохранить карту",
            "Отмена",
            "новое действие",
            "переименование",
        ] {
            assert!(
                texts.iter().any(|t| t.contains(needle)),
                "правка карты: «{needle}» пропал из кадра: {texts:?}"
            );
        }
    }

    /// Захват: пока цель живёт, строка подсказки видна в кадре.
    #[test]
    fn input_window_capture_hint_visible() {
        let ctx = egui::Context::default();
        let mut session = crate::editor::test_session();
        session.input_window_open = true;
        session.input_window_docked = true;
        session.input_capture = Some(CaptureTarget {
            edit: false,
            kind: CaptureKind::Action("jump".to_string()),
            replace: Some(0),
        });
        let mut world = World::new();
        let mut input = InputBindings::new();
        input.assign_if_changed(Some("input/test.geim"));
        input.sync();
        let texts = run_container(&ctx, &mut world, &mut session, &mut input, true);
        assert!(
            texts.iter().any(|t| t.contains("Нажмите клавишу")),
            "подсказка захвата видна: {texts:?}"
        );
    }

    /// apply_capture (режим правки): захваченная клавиша пишется в черновик
    /// (replace/добавление); пустое имя — игнор.
    #[test]
    fn apply_capture_edits_draft() {
        let mut input = InputBindings::new();
        let mut session = crate::editor::test_session();
        session.input_draft = Some(InputMapAsset::default_map());
        session.input_draft_rel = Some("input/test.geim".to_string());
        apply_capture(
            &mut input,
            &mut session,
            CaptureTarget {
                edit: true,
                kind: CaptureKind::Action("jump".to_string()),
                replace: Some(0),
            },
            crate::input::Binding::Key(winit::keyboard::KeyCode::KeyF),
        );
        let draft = session.input_draft.as_ref().unwrap();
        assert_eq!(
            draft.action("jump").unwrap().bindings,
            vec![crate::input::Binding::Key(winit::keyboard::KeyCode::KeyF)]
        );
        // Добавление в конец (replace: None).
        apply_capture(
            &mut input,
            &mut session,
            CaptureTarget {
                edit: true,
                kind: CaptureKind::AxisPos("move_forward".to_string()),
                replace: None,
            },
            crate::input::Binding::WheelUp,
        );
        let draft = session.input_draft.as_ref().unwrap();
        assert_eq!(
            *draft.axis("move_forward").unwrap().positive.last().unwrap(),
            crate::input::Binding::WheelUp
        );
        // Пустое имя (cancel-заглушка) — черновик не тронут.
        let before = session.input_draft.clone();
        apply_capture(
            &mut input,
            &mut session,
            CaptureTarget::cancel(),
            crate::input::Binding::WheelDown,
        );
        assert_eq!(session.input_draft, before);
    }
}
