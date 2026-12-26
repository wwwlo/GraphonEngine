//! Hierarchy of authorable .gui elements. Document names are stable across reorder.
use super::*;
use crate::tree_controls::{DropZone, SelectionMode, TreeAction, TreeFocus, TreeOwner};
use graphon_ui::UiDocument;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[derive(Default)]
pub(super) struct TreeNavigation {
    cursor: Option<String>,
    anchor: Option<String>,
    cached: Option<(usize, Arc<[Row]>)>,
    #[cfg(test)]
    pub(super) drawn: Vec<(String, egui::Id)>,
}

impl TreeNavigation {
    pub(super) fn invalidate(&mut self) {
        self.cached = None;
    }

    pub(super) fn renamed(&mut self, from: &str, to: &str) {
        for name in [&mut self.cursor, &mut self.anchor] {
            if name.as_deref() == Some(from) {
                *name = Some(to.to_owned());
            }
        }
    }
}

struct Row {
    name: String,
    parent: Option<String>,
    visible: bool,
    container: bool,
    parent_row: Option<usize>,
    depth: usize,
    branch: Option<bool>,
    sibling_index: usize,
    sibling_count: usize,
}

/// One ordered projection serves both drawing and keyboard ranges. Build the
/// adjacency list once; never infer tree order from document storage indices.
fn rows(doc: &UiDocument, filter: &str, collapsed: &HashSet<String>) -> Vec<Row> {
    let names: HashMap<_, _> = doc
        .elements
        .iter()
        .enumerate()
        .map(|(i, e)| (e.name.as_str(), i))
        .collect();
    let root = doc.elements.len();
    let parent: Vec<_> = doc
        .elements
        .iter()
        .map(|e| {
            e.parent
                .as_deref()
                .and_then(|p| names.get(p).copied())
                .unwrap_or(root)
        })
        .collect();
    let mut children = vec![vec![]; root + 1];
    let mut ordinal = vec![0; root];
    for (i, &p) in parent.iter().enumerate() {
        ordinal[i] = children[p].len();
        children[p].push(i);
    }
    let mut visible = vec![filter.is_empty(); root];
    if !filter.is_empty() {
        for (i, _) in doc
            .elements
            .iter()
            .enumerate()
            .filter(|(_, e)| e.name.to_lowercase().contains(filter))
        {
            let mut j = i;
            while j != root && !visible[j] {
                visible[j] = true;
                j = parent[j];
            }
        }
    }
    let mut stack: Vec<_> = children[root].iter().rev().map(|&i| (i, 0, None)).collect();
    let mut result = Vec::new();
    while let Some((index, depth, parent_row)) = stack.pop() {
        if !visible[index] {
            continue;
        }
        let branch = children[index]
            .iter()
            .any(|&i| visible[i])
            .then(|| !filter.is_empty() || !collapsed.contains(&doc.elements[index].name));
        let row_index = result.len();
        let element = &doc.elements[index];
        result.push(Row {
            name: element.name.clone(),
            parent: element.parent.clone(),
            visible: element.visible,
            container: is_ui_container(element),
            parent_row,
            depth,
            branch,
            sibling_index: ordinal[index],
            sibling_count: children[parent[index]].len(),
        });
        if branch == Some(true) {
            stack.extend(
                children[index]
                    .iter()
                    .rev()
                    .map(|&i| (i, depth + 1, Some(row_index))),
            );
        }
    }
    result
}

fn select(panel: &mut PanelState, rows: &[Row], index: usize, mode: SelectionMode) {
    let name = &rows[index].name;
    match mode {
        SelectionMode::Replace => {
            panel.selected = vec![name.clone()];
            panel.tree_nav.anchor = Some(name.clone());
        }
        SelectionMode::Toggle => {
            if let Some(at) = panel.selected.iter().position(|v| v == name) {
                panel.selected.remove(at);
            } else {
                panel.selected.push(name.clone());
            }
            panel.tree_nav.anchor = Some(name.clone());
        }
        SelectionMode::Extend | SelectionMode::AddRange => {
            let anchor = panel
                .tree_nav
                .anchor
                .as_deref()
                .or(panel.tree_nav.cursor.as_deref())
                .and_then(|n| rows.iter().position(|r| r.name == n))
                .unwrap_or(index);
            panel.tree_nav.anchor = Some(rows[anchor].name.clone());
            if matches!(mode, SelectionMode::Extend) {
                panel.selected.clear();
            }
            let mut known: HashSet<_> = panel.selected.iter().cloned().collect();
            for row in &rows[anchor.min(index)..=anchor.max(index)] {
                let name = &row.name;
                if known.insert(name.clone()) {
                    panel.selected.push(name.clone());
                }
            }
        }
        SelectionMode::CursorOnly => {}
    }
    panel.tree_nav.cursor = Some(name.clone());
}

fn set_open(panel: &mut PanelState, name: &str, open: bool) {
    panel.tree_nav.invalidate();
    if open {
        panel.tree_collapsed.remove(name);
    } else {
        panel.tree_collapsed.insert(name.to_owned());
    }
}

fn navigate(
    ui: &egui::Ui,
    panel: &mut PanelState,
    rows: &[Row],
    focus: TreeFocus,
    filtered: bool,
) -> Option<usize> {
    let key = focus.input(ui, panel.tree_drag.is_none())?;
    let locate = |n: &str| rows.iter().position(|r| r.name == n);
    let current = panel
        .tree_nav
        .cursor
        .as_deref()
        .and_then(locate)
        .or_else(|| panel.selected.iter().rev().find_map(|name| locate(name)));
    let selection = key.selection;
    let action = key.resolve_indexed(
        rows.len(),
        current,
        |i| rows[i].depth,
        |i| rows[i].branch,
        |i| rows[i].parent_row,
    )?;
    match action {
        TreeAction::Select(i, mode) => {
            select(panel, rows, i, mode);
            Some(i)
        }
        TreeAction::SetOpen(i, open) => {
            if filtered && !open {
                // Filtering pins matching branches open, so Left still reaches their parent.
                if let Some(parent) = rows[i].parent_row {
                    select(panel, rows, parent, selection);
                    return Some(parent);
                }
            } else if !filtered {
                set_open(panel, &rows[i].name, open);
            }
            Some(i)
        }
        TreeAction::Activate(i) => {
            select(panel, rows, i, SelectionMode::Replace);
            if let Some(open) = rows[i].branch.filter(|_| !filtered) {
                set_open(panel, &rows[i].name, !open);
            }
            Some(i)
        }
    }
}

#[derive(Clone)]
enum Target {
    Row(String, DropZone),
    Root,
}

/// An entire selected forest moves as one operation. Keep the insertion anchor
/// by name through reparents; data indexes (including those of descendants) move.
fn destination<'a>(
    doc: &'a UiDocument,
    roots: &[String],
    target: &'a Target,
) -> Option<(Option<&'a str>, usize)> {
    if roots.is_empty() {
        return None;
    }
    let (parent, adjacent) = match target {
        Target::Root => (None, None),
        Target::Row(name, zone) => {
            let index = doc.find(name)?;
            if roots.iter().any(|r| r == name) {
                return None;
            }
            match zone {
                DropZone::Into => (Some(name.as_str()), None),
                DropZone::Above | DropZone::Below => (
                    doc.elements[index].parent.as_deref(),
                    Some((name.as_str(), matches!(zone, DropZone::Below))),
                ),
            }
        }
    };
    let mut at = parent;
    for _ in 0..=doc.elements.len() {
        let Some(p) = at else { break };
        if roots.iter().any(|r| r == p) {
            return None;
        }
        at = doc.elements[doc.find(p)?].parent.as_deref();
    }
    if at.is_some() {
        return None;
    } // malformed cyclic document
    let siblings: Vec<_> = doc
        .elements
        .iter()
        .filter(|e| e.parent.as_deref() == parent)
        .map(|e| &e.name)
        .collect();
    let retained: Vec<_> = siblings
        .iter()
        .copied()
        .filter(|n| !roots.contains(*n))
        .collect();
    let at = if let Some((name, below)) = adjacent {
        retained.iter().position(|n| n.as_str() == name)? + usize::from(below)
    } else {
        retained.len()
    };
    let order: Vec<_> = retained[..at]
        .iter()
        .copied()
        .chain(roots.iter())
        .chain(retained[at..].iter().copied())
        .collect();
    (order != siblings).then_some((parent, at))
}

fn move_forest(panel: &mut PanelState, roots: &[String], target: &Target) -> bool {
    let Some(rt) = panel.runtime.as_mut() else {
        return false;
    };
    let mut doc = rt.doc().clone();
    let Some((parent, at)) = destination(&doc, roots, target) else {
        return false;
    };
    let parent = parent.map(str::to_owned);
    // Move to the end first so 'at' indexes only the retained siblings.
    for name in roots {
        if doc.reparent(name, parent.as_deref()).is_err()
            || doc.reorder_subtree(name, usize::MAX).is_err()
        {
            return false;
        }
    }
    for (offset, name) in roots.iter().enumerate() {
        if doc.reorder_subtree(name, at + offset).is_err() {
            return false;
        }
    }
    *rt.doc_mut() = doc;
    rt.invalidate();
    if let Some(parent) = parent {
        panel.tree_collapsed.remove(&parent);
    }
    true
}

pub(super) fn tree_ui(ui: &mut egui::Ui, panel: &mut PanelState) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label("Элементы");
        if ui
            .add(
                egui::TextEdit::singleline(&mut panel.tree_filter)
                    .hint_text("Поиск")
                    .desired_width(150.0),
            )
            .changed()
        {
            panel.tree_nav.invalidate();
        }
    });
    let Some(doc) = panel.doc() else {
        ui.weak("нет документа");
        return false;
    };
    let count = doc.elements.len();
    let filtered = !panel.tree_filter.trim().is_empty();
    let rows = match panel.tree_nav.cached.as_ref() {
        Some((n, rows)) if *n == count => Arc::clone(rows),
        _ => {
            let view: Arc<[_]> = rows(
                doc,
                &panel.tree_filter.trim().to_lowercase(),
                &panel.tree_collapsed,
            )
            .into();
            panel.tree_nav.cached = Some((count, Arc::clone(&view)));
            view
        }
    };
    let focus = TreeFocus::new(ui, TreeOwner::UiEditor.id());
    let reveal = navigate(ui, panel, &rows, focus, filtered);
    let mut target = None;
    if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
        panel.tree_drag = None;
    }
    // The existing ScrollArea is shared with the inspector below. Reserve the
    // entire tree once, but register widgets only where rows intersect its clip.
    let height =
        ui.spacing().interact_size.y.max(
            ui.text_style_height(&egui::TextStyle::Button) + 2. * ui.spacing().button_padding.y,
        );
    let gap = ui.spacing().item_spacing.y;
    let pitch = height + gap;
    let extent = (rows.len() as f32 * pitch - gap).max(0.);
    let (area, _) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), extent),
        egui::Sense::hover(),
    );
    let row_rect = |i: usize| {
        egui::Rect::from_min_size(
            egui::pos2(area.left(), area.top() + i as f32 * pitch),
            egui::vec2(area.width(), height),
        )
    };
    if let Some(i) = reveal {
        ui.scroll_to_rect_animation(row_rect(i), None, egui::style::ScrollAnimation::none());
    }
    let clip = ui.clip_rect().intersect(area);
    let (first, last) = if clip.is_positive() {
        (
            ((clip.top() - area.top()) / pitch).floor() as usize,
            (((clip.bottom() - area.top()) / pitch).ceil() as usize).min(rows.len()),
        )
    } else {
        (0, 0)
    };
    #[cfg(test)]
    panel.tree_nav.drawn.clear();
    for i in first..last {
        let row = &rows[i];
        let name = &row.name;
        let rect = row_rect(i);
        let mut cell = ui.new_child(
            egui::UiBuilder::new()
                .id(TreeOwner::UiEditor
                    .id()
                    .with(("row", panel.loaded.as_deref(), name)))
                .max_rect(rect)
                .layout(egui::Layout::left_to_right(egui::Align::Center)),
        );
        cell.set_clip_rect(clip.intersect(rect));
        let ui = &mut cell;
        ui.add_space(row.depth as f32 * 14.);
        if let Some(open) = row.branch {
            if ui
                .small_button(if open { "▾" } else { "▸" })
                .on_hover_text(if open {
                    "Свернуть"
                } else {
                    "Развернуть"
                })
                .clicked()
            {
                focus.claim(ui);
                panel.tree_nav.cursor = Some(name.clone());
                if !filtered {
                    set_open(panel, name, !open);
                }
            }
        } else {
            ui.add_space(18.);
        }
        let label = if row.visible {
            name.clone()
        } else {
            format!("{name} (скрыт)")
        };
        let selected = panel.selected.contains(name);
        let resp = ui.add_sized(
            [ui.available_width().max(0.), ui.spacing().interact_size.y],
            egui::Button::selectable(selected, (label, egui::Atom::grow()))
                .truncate()
                .sense(egui::Sense::click_and_drag()),
        );
        if resp.clicked() {
            focus.claim(ui);
            select(
                panel,
                &rows,
                i,
                SelectionMode::click(ui.input(|i| i.modifiers)),
            );
        }
        if panel.tree_nav.cursor.as_ref() == Some(name) {
            focus.paint_cursor(ui, resp.rect);
        }
        #[cfg(test)]
        panel.tree_nav.drawn.push((name.clone(), resp.id));
        if resp.drag_started_by(egui::PointerButton::Primary) {
            focus.claim(ui);
            if !selected {
                select(panel, &rows, i, SelectionMode::Replace);
            }
            let roots: HashSet<_> = selected_roots(panel).into_iter().collect();
            panel.tree_drag = Some(
                rows.iter()
                    .map(|r| &r.name)
                    .filter(|n| roots.contains(*n))
                    .cloned()
                    .collect(),
            );
        }
        if let Some((roots, p)) = panel
            .tree_drag
            .as_ref()
            .zip(ui.input(|i| i.pointer.latest_pos()))
            .filter(|_| resp.contains_pointer())
        {
            let zone = DropZone::at(resp.rect, p.y);
            let candidate = Target::Row(name.clone(), zone);
            if panel
                .doc()
                .is_some_and(|doc| destination(doc, roots, &candidate).is_some())
            {
                zone.paint(ui, resp.rect);
                target = Some(candidate);
            }
        }
        changed |= row_actions(ui, panel, row, &resp);
    }
    if let Some(roots) = &panel.tree_drag {
        let (rect, resp) =
            ui.allocate_exact_size(egui::vec2(ui.available_width(), 24.), egui::Sense::hover());
        let hot = resp.contains_pointer()
            && panel
                .doc()
                .is_some_and(|doc| destination(doc, roots, &Target::Root).is_some());
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            "Отпустите — перенести в корень",
            egui::FontId::proportional(11.),
            if hot {
                crate::theme::ACCENT
            } else {
                ui.visuals().weak_text_color()
            },
        );
        if hot {
            target = Some(Target::Root);
        }
    }
    if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
        if let (Some(roots), Some(target)) = (panel.tree_drag.take(), target) {
            changed |= move_forest(panel, &roots, &target);
        }
    } else if !ui.input(|i| i.pointer.primary_down()) {
        panel.tree_drag = None;
    }
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        for (label, tpl) in [
            ("＋ Панель", KindTemplate::Panel),
            ("＋ Текст", KindTemplate::Text),
            ("＋ Кнопка", KindTemplate::Button),
        ] {
            if ui.small_button(label).clicked() {
                add_element(panel, None, tpl, None);
                changed = true;
            }
        }
    });
    changed
}
fn row_actions(
    ui: &mut egui::Ui,
    panel: &mut PanelState,
    row: &Row,
    resp: &egui::Response,
) -> bool {
    let mut changed = false;
    let name = row.name.clone();
    // Palette payload can be dropped on a container (as a child),
    // or on a leaf row (immediately after it as a sibling).
    if resp.dnd_hover_payload::<PaletteDrag>().is_some() {
        ui.painter().line_segment(
            [resp.rect.left_bottom(), resp.rect.right_bottom()],
            egui::Stroke::new(2.0, crate::theme::ACCENT),
        );
    }
    if let Some(payload) = resp.dnd_release_payload::<PaletteDrag>() {
        let as_child = row.container;
        let parent = if as_child {
            Some(name.clone())
        } else {
            row.parent.clone()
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
                    if let Err(e) = rt
                        .doc_mut()
                        .reorder_subtree(&new_name, row.sibling_index + 1)
                    {
                        log::warn!("palette hierarchy sibling placement: {e}");
                    }
                }
                rt.invalidate();
            }
        }
        changed = true;
    }

    resp.context_menu(|ui| {
        ui.label("Добавить дочерний:");
        for tpl in KindTemplate::ALL {
            if ui.button(tpl.label()).clicked() {
                add_element(panel, Some(&name), tpl, None);
                changed = true;
                ui.close();
            }
        }
        ui.separator();
        ui.label("Порядок (z и фокус):");
        for (label, target) in [
            ("Выше", row.sibling_index.saturating_sub(1)),
            (
                "Ниже",
                (row.sibling_index + 1).min(row.sibling_count.saturating_sub(1)),
            ),
            ("На задний план", 0),
            ("На передний план", row.sibling_count.saturating_sub(1)),
        ] {
            if ui
                .add_enabled(target != row.sibling_index, egui::Button::new(label))
                .clicked()
            {
                if let Some(rt) = panel.runtime.as_mut() {
                    match rt.doc_mut().reorder_subtree(&name, target) {
                        Ok(()) => {
                            rt.invalidate();
                            changed = true;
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
                    changed = true;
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
                    changed = true;
                }
            }
            ui.close();
        }
    });

    changed
}
