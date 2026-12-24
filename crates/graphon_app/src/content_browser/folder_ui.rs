//! Folder/file interaction shared by the tree, tiles, and app shortcut router.
use super::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BrowserShortcut {
    Copy,
    Cut,
    Paste,
    Rename,
    Delete,
    Back,
    Forward,
    Up,
}

#[derive(Clone, Debug)]
pub(crate) struct AssetClipboard {
    pub(crate) rels: Vec<String>,
    pub(crate) cut: bool,
}

impl Browser {
    fn is_builtin_selection(&self, key: &str) -> bool {
        self.cwd == BUILTIN_REL
            && self.search.trim().is_empty()
            && matches!(key, "cube" | "plane" | "sphere")
    }

    pub(crate) fn source_rel(&self, key: &str) -> Option<String> {
        if self.is_builtin_selection(key) {
            return None;
        }
        // Selection keys are root-relative, not world asset paths. A real
        // directory called "assets" must not be stripped or redirected.
        let rel = key
            .strip_prefix("file:")
            .map(|r| r.split('#').next().unwrap_or(r))
            .unwrap_or(key);
        if rel.is_empty() || rel.starts_with(':') {
            return None;
        }
        Some(rel.to_string())
    }

    pub(crate) fn selected_source_rels(&self) -> Vec<String> {
        let mut out = Vec::new();
        for rel in self
            .selected
            .iter()
            .chain(&self.selected_extra)
            .filter_map(|key| self.source_rel(key))
        {
            if !out.contains(&rel) {
                out.push(rel);
            }
        }
        out
    }

    pub(crate) fn selection_contains_rel(&self, rel: &str) -> bool {
        self.selected_source_rels().iter().any(|r| r == rel)
    }

    pub(crate) fn select_for_context(&mut self, rel: &str) {
        // This helper receives a proven real tile/tree path. Leave the
        // virtual selection before using a name shared with a builtin.
        if self.is_builtin_selection(rel) {
            self.navigate(parent_of(rel));
        }
        if !self.selection_contains_rel(rel) {
            self.select_single(rel);
        }
    }

    pub(crate) fn current_destination(&self) -> Option<String> {
        if self.cwd.starts_with(':') || !self.search.trim().is_empty() {
            return None;
        }
        Some(self.cwd.clone())
    }

    pub(crate) fn remap_clipboard(&mut self, pairs: &[(String, String)]) {
        if let Some(clipboard) = &mut self.asset_clipboard {
            for rel in &mut clipboard.rels {
                if let Some(mapped) = pairs.iter().find_map(|(old, new)| remap_rel(rel, old, new)) {
                    *rel = mapped;
                }
            }
        }
    }

    pub(crate) fn prune_clipboard(&mut self, deleted: &[(String, bool)]) {
        if let Some(clipboard) = &mut self.asset_clipboard {
            clipboard.rels.retain(|rel| {
                let key = rel.to_lowercase();
                !deleted.iter().any(|(target, is_dir)| {
                    let target = target.to_lowercase();
                    key == target || (*is_dir && key.starts_with(&format!("{target}/")))
                })
            });
            if clipboard.rels.is_empty() {
                self.asset_clipboard = None;
            }
        }
    }

    pub(crate) fn queue_shortcut(
        &mut self,
        ctx: &egui::Context,
        chord: crate::editor_hotkeys::Chord,
    ) -> bool {
        use crate::input::Binding;
        use winit::keyboard::KeyCode;
        if !self.open
            || ctx.egui_wants_keyboard_input()
            || self.editing.is_some()
            || self.rename_file.is_some()
            || self.delete_pending.is_some()
            || chord.shift
        {
            return false;
        }
        let owns_pointer = self
            .keyboard_rect
            .is_some_and(|(layer, rect)| ctx.rect_contains_pointer(layer, rect));
        if !owns_pointer && !self.keyboard_focus {
            return false;
        }
        let shortcut = match (chord.key, chord.ctrl, chord.alt) {
            (Binding::Key(KeyCode::KeyC), true, false) => BrowserShortcut::Copy,
            (Binding::Key(KeyCode::KeyX), true, false) => BrowserShortcut::Cut,
            (Binding::Key(KeyCode::KeyV), true, false) => BrowserShortcut::Paste,
            (Binding::Key(KeyCode::F2), false, false) => BrowserShortcut::Rename,
            (Binding::Key(KeyCode::Delete), false, false) => BrowserShortcut::Delete,
            (Binding::Key(KeyCode::ArrowLeft), false, true) => BrowserShortcut::Back,
            (Binding::Key(KeyCode::ArrowRight), false, true) => BrowserShortcut::Forward,
            (Binding::Key(KeyCode::ArrowUp), false, true) => BrowserShortcut::Up,
            _ => return false,
        };
        if !self.shortcuts.contains(&shortcut) {
            self.shortcuts.push(shortcut);
        }
        true
    }

    pub(crate) fn begin_browser_input(&mut self, ui: &egui::Ui) {
        let rect = ui.max_rect().intersect(ui.clip_rect());
        let layer = ui.layer_id();
        self.keyboard_rect = Some((layer, rect));
        if ui.input(|input| input.pointer.any_pressed()) {
            self.keyboard_focus = ui.ctx().rect_contains_pointer(layer, rect);
        }
    }

    pub(crate) fn tree_click(&mut self, rel: &str, ctrl: bool, shift: bool) {
        self.tree_click_in(Path::new(ROOT), rel, ctrl, shift);
    }

    pub(super) fn tree_click_in(&mut self, root: &Path, rel: &str, ctrl: bool, shift: bool) {
        if !navigable(root, rel) || rel.starts_with(':') {
            return;
        }
        if (!ctrl && !shift) || self.is_builtin_selection(rel) {
            if self.navigate_in(root, rel) {
                self.select_single(rel);
            }
        } else {
            // Shift ranges use only visible expanded tree rows, never the
            // unrelated tile order or collapsed descendants.
            let order = std::mem::replace(&mut self.order, self.tree_order.clone());
            self.click_select(rel, ctrl, shift);
            self.order = order;
        }
    }

    pub(crate) fn rebuild_tree_order(&mut self) {
        fn walk(dirs: &[String], expanded: &HashSet<String>, parent: &str, out: &mut Vec<String>) {
            for dir in dirs.iter().filter(|d| parent_of(d) == parent) {
                if !out.contains(dir) {
                    out.push(dir.clone());
                }
                if expanded.contains(dir) {
                    walk(dirs, expanded, dir, out);
                }
            }
        }
        let mut order = self.settings.favorite_folders.clone();
        order.retain(|d| self.tree_dirs.contains(d));
        walk(&self.tree_dirs, &self.expanded, "", &mut order);
        self.tree_order = order;
    }
}

pub(crate) fn queue_browser_shortcut(
    session: &mut EditorSession,
    ctx: &egui::Context,
    chord: crate::editor_hotkeys::Chord,
) -> bool {
    session.visible && session.browser.queue_shortcut(ctx, chord)
}

pub(crate) fn set_clipboard(session: &mut EditorSession, cut: bool) {
    let rels = session
        .browser
        .selected_source_rels()
        .into_iter()
        .filter(|rel| Path::new(ROOT).join(rel).is_file() || Path::new(ROOT).join(rel).is_dir())
        .collect::<Vec<_>>();
    if rels.is_empty() {
        session.add_toast(
            crate::toast::Kind::Warn,
            "Выберите файлы или папки".to_string(),
        );
        return;
    }
    let count = rels.len();
    session.browser.asset_clipboard = Some(AssetClipboard { rels, cut });
    session.add_toast(
        crate::toast::Kind::Success,
        format!(
            "{}: {count}",
            if cut {
                "Вырезано"
            } else {
                "В буфере ассетов"
            }
        ),
    );
}

pub(crate) fn paste_clipboard(world: &mut World, session: &mut EditorSession, dest: &str) {
    let Some(clipboard) = session.browser.asset_clipboard.clone() else {
        return;
    };
    let report = transfer_assets(world, session, &clipboard.rels, dest, !clipboard.cut);
    if clipboard.cut && report.errors.is_empty() {
        session.browser.asset_clipboard = None;
    }
}

pub(crate) fn request_rename(session: &mut EditorSession) {
    let rels = session.browser.selected_source_rels();
    if rels.len() != 1 {
        session.add_toast(
            crate::toast::Kind::Warn,
            "Для переименования выберите один ассет".to_string(),
        );
        return;
    }
    let rel = &rels[0];
    let path = Path::new(ROOT).join(rel);
    session.browser.rename_is_dir = path.is_dir();
    if !session.browser.rename_is_dir && !path.is_file() {
        return;
    }
    session.browser.rename_file = Some(rel.clone());
    session.browser.rename_buffer = last_seg(rel).to_string();
    session.browser.edit_focus_pending = true;
}

pub(crate) fn request_delete(session: &mut EditorSession) {
    let targets = delete_targets(&session.browser, Path::new(ROOT));
    if !targets.is_empty() {
        session.browser.delete_pending = Some(targets);
    }
}

pub(crate) fn process_shortcuts(world: &mut World, session: &mut EditorSession) {
    for shortcut in std::mem::take(&mut session.browser.shortcuts) {
        match shortcut {
            BrowserShortcut::Copy => set_clipboard(session, false),
            BrowserShortcut::Cut => set_clipboard(session, true),
            BrowserShortcut::Paste => {
                if let Some(dest) = session.browser.current_destination() {
                    paste_clipboard(world, session, &dest);
                } else {
                    session.add_toast(
                        crate::toast::Kind::Warn,
                        "Откройте реальную папку для вставки".to_string(),
                    );
                }
            }
            BrowserShortcut::Rename => request_rename(session),
            BrowserShortcut::Delete => request_delete(session),
            BrowserShortcut::Back | BrowserShortcut::Forward | BrowserShortcut::Up => {
                run_navigation_shortcut(Path::new(ROOT), session, shortcut);
            }
        }
    }
}

pub(crate) fn selection_context_entries(ui: &mut egui::Ui, session: &mut EditorSession, rel: &str) {
    if ui.button("Копировать (Ctrl+C)").clicked() {
        session.browser.select_for_context(rel);
        set_clipboard(session, false);
        ui.close();
    }
    if ui.button("Вырезать (Ctrl+X)").clicked() {
        session.browser.select_for_context(rel);
        set_clipboard(session, true);
        ui.close();
    }
    if ui.button("Переименовать (F2)").clicked() {
        session.browser.select_for_context(rel);
        request_rename(session);
        ui.close();
    }
    if ui.button("Удалить (Delete)").clicked() {
        session.browser.select_for_context(rel);
        request_delete(session);
        ui.close();
    }
}

pub(crate) fn paste_context_entry(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    dest: &str,
) {
    if ui
        .add_enabled(
            session.browser.asset_clipboard.is_some(),
            egui::Button::new("Вставить (Ctrl+V)"),
        )
        .clicked()
    {
        paste_clipboard(world, session, dest);
        ui.close();
    }
}

pub(crate) fn folder_context_menu(
    resp: &egui::Response,
    world: &mut World,
    session: &mut EditorSession,
    rel: &str,
) {
    resp.context_menu(|ui| {
        let favorite = session.browser.settings.is_folder_favorite(rel);
        if ui
            .button(if favorite {
                "Убрать из избранного"
            } else {
                "★ Папку в избранное"
            })
            .clicked()
        {
            session.browser.settings.toggle_folder(rel);
            session.browser.settings.save();
            session.browser.listing = None;
            ui.close();
        }
        if ui.button("Новая папка").clicked() {
            new_folder(session, rel);
            ui.close();
        }
        ui.menu_button("Новый рукописный шейдер ▸", |ui| {
            use graphon_render::SgKind;
            for (kind, label) in [
                (SgKind::Surface, "Материал (surface)"),
                (SgKind::MaterialPass, "Проход материала"),
                (SgKind::Glass, "Стекло (glass)"),
                (SgKind::Post, "Пост-эффект (post)"),
                (SgKind::Compute, "Compute-пасс (AO)"),
            ] {
                if ui.button(label).clicked() {
                    new_shader_code(world, session, rel, kind);
                    ui.close();
                }
            }
        });
        ui.separator();
        if ui.button("Открыть в проводнике").clicked() {
            reveal_in_explorer(session, rel);
            ui.close();
        }
        paste_context_entry(ui, world, session, rel);
        selection_context_entries(ui, session, rel);
    });
}

pub(crate) fn folder_drag_source(
    ui: &egui::Ui,
    session: &mut EditorSession,
    resp: &egui::Response,
    rel: &str,
) {
    if resp.drag_started() {
        session.browser.select_for_context(rel);
        egui::DragAndDrop::set_payload(
            ui.ctx(),
            DragAsset {
                key: rel.to_string(),
                label: last_seg(rel).to_string(),
                kind: AssetKind::Folder,
                rel: rel.to_string(),
            },
        );
    }
}

pub(crate) fn asset_actions_ui(ui: &mut egui::Ui, world: &mut World, session: &mut EditorSession) {
    let count = session.browser.selected_source_rels().len();
    let dest = session.browser.current_destination();
    ui.horizontal_wrapped(|ui| {
        if ui
            .add_enabled(count > 0, egui::Button::new("Копировать"))
            .on_hover_text("Ctrl+C")
            .clicked()
        {
            set_clipboard(session, false);
        }
        if ui
            .add_enabled(count > 0, egui::Button::new("Вырезать"))
            .on_hover_text("Ctrl+X")
            .clicked()
        {
            set_clipboard(session, true);
        }
        if ui
            .add_enabled(
                dest.is_some() && session.browser.asset_clipboard.is_some(),
                egui::Button::new("Вставить"),
            )
            .on_hover_text("Ctrl+V")
            .clicked()
        {
            if let Some(dest) = &dest {
                paste_clipboard(world, session, dest);
            }
        }
        if ui
            .add_enabled(count == 1, egui::Button::new("Переименовать"))
            .on_hover_text("F2")
            .clicked()
        {
            request_rename(session);
        }
        if ui
            .add_enabled(count > 0, egui::Button::new("Удалить"))
            .on_hover_text("Delete")
            .clicked()
        {
            request_delete(session);
        }
        if let Some(clip) = &session.browser.asset_clipboard {
            ui.small(format!(
                "{}: {}",
                if clip.cut {
                    "Вырезано"
                } else {
                    "В буфере"
                },
                clip.rels.len()
            ));
        }
    });
}
