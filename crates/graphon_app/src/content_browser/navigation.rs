//! Root-relative navigation and desktop reveal. Virtual locations never
//! become filesystem arguments; history is bounded and intentionally session-local.
use super::*;

pub(super) const NAV_HISTORY_CAPACITY: usize = 64;

#[derive(Default)]
pub(super) struct NavigationHistory {
    entries: Vec<String>,
    cursor: usize,
}

pub(super) fn virtual_location(rel: &str) -> bool {
    matches!(
        rel,
        BUILTIN_REL | FAVORITES_REL | RECENT_REL | RECENTLY_ADDED_REL | SPAWN_REL | ON_LEVEL_REL
    ) || rel
        .strip_prefix(COLLECTION_PREFIX)
        .is_some_and(|name| !name.trim().is_empty())
}

pub(super) fn navigable(root: &Path, rel: &str) -> bool {
    virtual_location(rel) || fs_ops::checked_rel(root, rel, true).is_ok_and(|path| path.is_dir())
}

pub(super) fn nearest_location(root: &Path, rel: &str) -> String {
    if navigable(root, rel) {
        return rel.to_string();
    }
    let mut parent = parent_of(rel);
    while !parent.is_empty() && !navigable(root, parent) {
        parent = parent_of(parent);
    }
    parent.to_string()
}

/// Keep root-relative paths distinct (including a real directory named
/// "assets"). Windows comparisons are case-insensitive, on component boundaries.
pub(super) fn remap_location(rel: &str, old: &str, new: &str) -> Option<String> {
    let path: Vec<_> = rel.split('/').collect();
    let prefix: Vec<_> = old.split('/').collect();
    if path.len() < prefix.len()
        || !path.iter().zip(&prefix).all(|(a, b)| {
            if cfg!(windows) {
                a.to_lowercase() == b.to_lowercase()
            } else {
                a == b
            }
        })
    {
        return None;
    }
    let suffix = path[prefix.len()..].join("/");
    Some(if suffix.is_empty() {
        new.to_string()
    } else {
        format!("{new}/{suffix}")
    })
}

fn deleted_folder_contains(rel: &str, deleted: &[(String, bool)]) -> bool {
    deleted
        .iter()
        .any(|(path, folder)| *folder && remap_location(rel, path, path).is_some())
}

impl NavigationHistory {
    fn synchronize(&mut self, current: &str) {
        if self.entries.get(self.cursor).map(String::as_str) != Some(current) {
            self.entries = vec![current.to_string()];
            self.cursor = 0;
        }
    }

    fn visit(&mut self, current: &str, next: &str) {
        self.synchronize(current);
        if current == next {
            return;
        }
        self.entries.truncate(self.cursor + 1);
        self.entries.push(next.to_string());
        let overflow = self.entries.len().saturating_sub(NAV_HISTORY_CAPACITY);
        self.entries.drain(..overflow);
        self.cursor = self.entries.len() - 1;
    }

    fn step(&mut self, root: &Path, current: &str, forward: bool) -> Option<String> {
        self.synchronize(current);
        loop {
            let index = if forward {
                self.cursor + 1
            } else {
                self.cursor.checked_sub(1)?
            };
            let next = self.entries.get(index)?.clone();
            if next != current && navigable(root, &next) {
                self.cursor = index;
                return Some(next);
            }
            // Stale folders and adjacent aliases are removed rather than
            // asking the browser to navigate into an invalid path.
            self.entries.remove(index);
            if index < self.cursor {
                self.cursor -= 1;
            }
        }
    }

    fn can_step(&self, current: &str, forward: bool) -> bool {
        self.entries.get(self.cursor).map(String::as_str) == Some(current)
            && if forward {
                self.cursor + 1 < self.entries.len()
            } else {
                self.cursor > 0
            }
    }

    fn rewrite(&mut self, mut path: impl FnMut(usize, String) -> Option<String>) {
        let old_cursor = self.cursor;
        let mut entries = Vec::new();
        let mut cursor = 0;
        for (index, entry) in std::mem::take(&mut self.entries).into_iter().enumerate() {
            if let Some(entry) = path(index, entry) {
                if entries.last() != Some(&entry) {
                    entries.push(entry);
                }
                if index == old_cursor {
                    cursor = entries.len() - 1;
                }
            }
        }
        self.entries = entries;
        self.cursor = cursor;
    }

    fn retarget(&mut self, old: &str, new: &str) {
        self.rewrite(|_, rel| Some(remap_location(&rel, old, new).unwrap_or(rel)));
    }

    fn prune(&mut self, current: &str, fallback: &str, deleted: &[(String, bool)]) {
        self.synchronize(current);
        let cursor = self.cursor;
        self.rewrite(|index, rel| {
            if index == cursor {
                Some(fallback.to_string())
            } else if deleted_folder_contains(&rel, deleted) {
                None
            } else {
                Some(rel)
            }
        });
    }

    #[cfg(test)]
    pub(super) fn len(&self) -> usize {
        self.entries.len()
    }
}

impl Browser {
    fn set_location(&mut self, rel: &str) {
        self.scroll_to_selection = false;
        self.tree_cursor = None;
        self.cwd = rel.to_string();
        self.selected = None;
        self.selected_extra.clear();
        self.search.clear();
        self.invalidate_listing();
        if !virtual_location(rel) {
            let mut ancestor = rel;
            while !ancestor.is_empty() {
                if self.expanded.insert(ancestor.to_string()) {
                    self.tree_rows = None;
                }
                ancestor = parent_of(ancestor);
            }
        }
    }

    pub(super) fn navigate_in(&mut self, root: &Path, rel: &str) -> bool {
        if !navigable(root, rel) {
            return false;
        }
        self.navigation.visit(&self.cwd, rel);
        self.set_location(rel);
        true
    }

    /// The saved location is the initial history entry after a restart.
    /// Removed or unsafe saved folders recover to their nearest real parent.
    pub(crate) fn restore_location(&mut self, rel: &str) {
        self.restore_location_in(Path::new(ROOT), rel);
    }

    pub(super) fn restore_location_in(&mut self, root: &Path, rel: &str) {
        let rel = nearest_location(root, rel);
        self.navigation = NavigationHistory::default();
        self.navigation.synchronize(&rel);
        self.set_location(&rel);
    }

    pub(super) fn recover_scanned_location(&mut self, rel: &str) {
        self.navigation.visit(&self.cwd, rel);
        self.set_location(rel);
    }

    pub(super) fn navigate_history(&mut self, root: &Path, forward: bool) -> bool {
        let Some(next) = self.navigation.step(root, &self.cwd, forward) else {
            return false;
        };
        self.set_location(&next);
        true
    }

    pub(super) fn navigate_up(&mut self, root: &Path) -> bool {
        if self.cwd.is_empty() && self.search.trim().is_empty() {
            return false;
        }
        let parent = nearest_location(root, parent_of(&self.cwd));
        self.navigate_in(root, &parent)
    }

    pub(super) fn remap_navigation(&mut self, old: &str, new: &str) {
        let changed = remap_location(&self.cwd, old, new);
        if let Some(rel) = changed {
            self.cwd = rel;
            self.settings.ui.browser_cwd = self.cwd.clone();
        }
        self.navigation.retarget(old, new);
    }

    pub(super) fn prune_navigation(&mut self, deleted: &[(String, bool)]) {
        let mut fallback = self.cwd.clone();
        while !fallback.is_empty() && deleted_folder_contains(&fallback, deleted) {
            fallback = parent_of(&fallback).to_string();
        }
        self.navigation.prune(&self.cwd, &fallback, deleted);
        if fallback != self.cwd {
            self.set_location(&fallback);
            self.settings.ui.browser_cwd = fallback;
        }
    }

    pub(super) fn explorer_target(&self) -> Option<String> {
        let mut selected = self.selected_source_rels();
        match selected.len() {
            0 => self.current_destination(),
            1 => selected.pop(),
            _ => None,
        }
    }
}

/// Validated absolute target for Explorer. Every path component inside the
/// assets root is checked for redirects before canonicalization, and the
/// canonical target must remain under the canonical root.
fn explorer_path(root: &Path, rel: &str) -> Result<(PathBuf, bool), String> {
    let path = fs_ops::checked_rel(root, rel, true)?;
    let path_meta =
        std::fs::symlink_metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if !path_meta.is_dir() && !path_meta.is_file() {
        return Err(format!("Объект не найден: {}", path.display()));
    }
    let anchor = std::fs::canonicalize(root).map_err(|e| e.to_string())?;
    let target = std::fs::canonicalize(&path).map_err(|e| e.to_string())?;
    if !target.starts_with(&anchor) {
        return Err("Путь находится вне каталога ассетов".into());
    }
    // Re-check the relative path after canonicalization; do not silently
    // follow a replacement reparse point between the two checks.
    fs_ops::checked_rel(root, rel, true)?;
    Ok((target, path_meta.is_dir()))
}

#[cfg(windows)]
fn explorer_compatible_path(path: PathBuf) -> Result<PathBuf, String> {
    let text = path
        .to_str()
        .ok_or("Проводник: путь содержит неподдерживаемые символы")?;
    let normalized = if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.clone()
    };
    if !normalized.is_absolute()
        || std::fs::canonicalize(&normalized).map_err(|e| e.to_string())? != path
    {
        return Err("Проводник: не удалось получить абсолютный путь".into());
    }
    Ok(normalized)
}

/// Build a direct process invocation, never a shell or raw command string.
/// Separate /select, and path arguments leave Windows' quoting to Command.
pub(super) fn explorer_command(root: &Path, rel: &str) -> Result<std::process::Command, String> {
    let (path, folder) = explorer_path(root, rel)?;
    #[cfg(windows)]
    {
        let windows = std::env::var_os("SystemRoot").ok_or("Не найден SystemRoot")?;
        let program = PathBuf::from(windows).join("explorer.exe");
        if !program.is_absolute() || !program.is_file() {
            return Err("Не найден системный Проводник Windows".into());
        }
        let mut cmd = std::process::Command::new(program);
        let path = explorer_compatible_path(path)?;
        if !folder {
            cmd.arg("/select,");
        }
        cmd.arg(path);
        Ok(cmd)
    }
    #[cfg(not(windows))]
    {
        let mut cmd = std::process::Command::new("xdg-open");
        let target = if folder {
            &path
        } else {
            path.parent().ok_or("Нет родительской папки")?
        };
        cmd.arg(target);
        Ok(cmd)
    }
}

pub(super) fn reveal_in_explorer(session: &mut EditorSession, rel: &str) {
    reveal_in_explorer_in(Path::new(ROOT), session, rel);
}

fn reveal_in_explorer_in(root: &Path, session: &mut EditorSession, rel: &str) {
    let result = explorer_command(root, rel)
        .and_then(|mut cmd| cmd.spawn().map(|_| ()).map_err(|e| e.to_string()));
    if let Err(error) = result {
        log::warn!("Проводник: {error}");
        session.add_toast(crate::toast::Kind::Error, format!("Проводник: {error}"));
    }
}

pub(super) fn breadcrumb_parts(cwd: &str) -> Vec<(String, String)> {
    let mut parts = vec![(ROOT.to_string(), String::new())];
    match cwd {
        BUILTIN_REL => parts.push(("Встроенные".into(), cwd.into())),
        FAVORITES_REL => parts.push(("Избранное".into(), cwd.into())),
        RECENT_REL => parts.push(("Недавние".into(), cwd.into())),
        RECENTLY_ADDED_REL => parts.push(("Недавно добавленные".into(), cwd.into())),
        SPAWN_REL => parts.push(("Spawn".into(), cwd.into())),
        ON_LEVEL_REL => parts.push(("На сцене".into(), cwd.into())),
        _ if cwd.starts_with(COLLECTION_PREFIX) => {
            parts.push((cwd[COLLECTION_PREFIX.len()..].to_string(), cwd.into()))
        }
        "" => {}
        _ if cwd.starts_with(':') => {}
        _ => {
            let mut prefix = String::new();
            for component in cwd.split('/') {
                if !prefix.is_empty() {
                    prefix.push('/');
                }
                prefix.push_str(component);
                parts.push((component.to_string(), prefix.clone()));
            }
        }
    }
    parts
}

fn navigation_failed(session: &mut EditorSession) {
    session.add_toast(crate::toast::Kind::Warn, "Папка больше недоступна");
}

pub(super) fn run_navigation_shortcut(
    root: &Path,
    session: &mut EditorSession,
    shortcut: BrowserShortcut,
) {
    let changed = match shortcut {
        BrowserShortcut::Back => session.browser.navigate_history(root, false),
        BrowserShortcut::Forward => session.browser.navigate_history(root, true),
        BrowserShortcut::Up => session.browser.navigate_up(root),
        _ => return,
    };
    if !changed {
        navigation_failed(session);
    }
}

pub(super) fn navigation_ui_in(ui: &mut egui::Ui, session: &mut EditorSession, root: &Path) {
    ui.horizontal_wrapped(|ui| {
        let browser = &session.browser;
        let back = browser.navigation.can_step(&browser.cwd, false);
        let forward = browser.navigation.can_step(&browser.cwd, true);
        let up = !browser.cwd.is_empty() || !browser.search.trim().is_empty();
        for (enabled, label, tip, action) in [
            (back, "Назад", "Alt+←", BrowserShortcut::Back),
            (forward, "Вперёд", "Alt+→", BrowserShortcut::Forward),
            (up, "Вверх", "Alt+↑", BrowserShortcut::Up),
        ] {
            if ui
                .add_enabled(enabled, egui::Button::new(label))
                .on_hover_text(tip)
                .clicked()
            {
                run_navigation_shortcut(root, session, action);
            }
        }
        let target = session.browser.explorer_target();
        if ui
            .add_enabled(target.is_some(), egui::Button::new("В проводнике"))
            .on_hover_text("Открыть выбранную папку, показать файл или открыть текущую папку")
            .clicked()
        {
            if let Some(rel) = target {
                reveal_in_explorer_in(root, session, &rel);
            }
        }
    });
    breadcrumbs_ui(ui, session, root);
}

#[derive(Debug)]
enum CrumbSlot {
    Part {
        index: usize,
        width: f32,
    },
    More {
        hidden: std::ops::Range<usize>,
        width: f32,
    },
}

impl CrumbSlot {
    fn width(&self) -> f32 {
        match self {
            Self::Part { width, .. } | Self::More { width, .. } => *width,
        }
    }
}

/// Fit all ordinary paths, otherwise keep root and as many trailing
/// ancestors as fit. The overflow menu preserves every hidden destination.
fn fit_breadcrumbs(widths: &[f32], available: f32, gap: f32) -> Vec<CrumbSlot> {
    let n = widths.len();
    if n == 0 || available <= 0.0 {
        return Vec::new();
    }
    let full = widths.iter().sum::<f32>() + (n - 1) as f32 * gap;
    if full <= available {
        return widths
            .iter()
            .enumerate()
            .map(|(index, &width)| CrumbSlot::Part { index, width })
            .collect();
    }
    if n == 1 {
        return vec![CrumbSlot::Part {
            index: 0,
            width: available,
        }];
    }
    const MORE: f32 = 30.0;
    const MIN_LEAF: f32 = 24.0;
    let root = widths[0];
    if root + gap + MORE > available {
        // Even the root and overflow cannot fit. A single menu still
        // exposes every path rather than clipping inaccessible widgets.
        return vec![CrumbSlot::More {
            hidden: 0..n,
            width: MORE.min(available),
        }];
    }
    let mut slots = vec![CrumbSlot::Part {
        index: 0,
        width: root,
    }];
    if n == 2 {
        let leaf = (available - root - gap).min(widths[1]);
        if leaf >= MIN_LEAF {
            slots.push(CrumbSlot::Part {
                index: 1,
                width: leaf,
            });
        } else {
            slots.push(CrumbSlot::More {
                hidden: 1..n,
                width: MORE,
            });
        }
        return slots;
    }
    let budget = available - root - MORE - 2.0 * gap;
    if budget < MIN_LEAF {
        slots.push(CrumbSlot::More {
            hidden: 1..n,
            width: MORE,
        });
        return slots;
    }
    let last = n - 1;
    let leaf = widths[last].min(budget);
    let mut start = last;
    let mut used = leaf;
    while start > 1 && used + gap + widths[start - 1] <= budget {
        start -= 1;
        used += gap + widths[start];
    }
    if start > 1 {
        slots.push(CrumbSlot::More {
            hidden: 1..start,
            width: MORE,
        });
    }
    for (index, &width) in widths.iter().enumerate().skip(start) {
        slots.push(CrumbSlot::Part {
            index,
            width: if index == last { leaf } else { width },
        });
    }
    slots
}

fn crumb_width(ui: &mut egui::Ui, name: &str) -> f32 {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let color = ui.visuals().text_color();
    let text = ui.fonts_mut(|fonts| fonts.layout_no_wrap(name.to_owned(), font, color).size().x);
    (text + 2.0 * ui.spacing().button_padding.x + 2.0)
        .ceil()
        .clamp(24.0, 180.0)
}

fn crumb_tooltip(name: &str, rel: &str) -> String {
    if virtual_location(rel) {
        name.to_string()
    } else if rel.is_empty() {
        ROOT.to_string()
    } else {
        format!("{ROOT}/{rel}")
    }
}

fn breadcrumbs_ui(ui: &mut egui::Ui, session: &mut EditorSession, root: &Path) {
    let parts = breadcrumb_parts(&session.browser.cwd);
    let mut available = ui
        .available_width()
        .min(ui.clip_rect().width())
        .min(ui.ctx().content_rect().width());
    if ui.is_sizing_pass() {
        // An egui floating window's first sizing pass may offer more width
        // than the final window. Do not feed that temporary size back as min width.
        available = available.min(480.0);
    }
    let height = ui.spacing().interact_size.y;
    const SEPARATOR: f32 = 10.0;
    let gap = SEPARATOR + 2.0 * ui.spacing().item_spacing.x;
    let widths: Vec<_> = parts
        .iter()
        .map(|(name, _)| crumb_width(ui, name))
        .collect();
    let slots = fit_breadcrumbs(&widths, available, gap);
    if slots.is_empty() {
        return;
    }
    let row_width =
        slots.iter().map(CrumbSlot::width).sum::<f32>() + (slots.len() - 1) as f32 * gap;
    // Reserve exactly one bounded row. Unlike an unbounded horizontal
    // ScrollArea, the child min_rect cannot widen the parent panel/window.
    let (rect, _) = ui.allocate_exact_size(vec2(row_width.min(available), height), Sense::hover());
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .id_salt("cb_breadcrumb_row")
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    row.set_clip_rect(ui.clip_rect().intersect(rect));
    let mut navigate = None;
    for (i, slot) in slots.into_iter().enumerate() {
        if i != 0 {
            row.add_sized([SEPARATOR, height], egui::Label::new("›").truncate());
        }
        match slot {
            CrumbSlot::Part { index, width } => {
                let (name, rel) = &parts[index];
                let resp = row
                    .push_id(("crumb", index), |ui| {
                        ui.add_sized([width, height], egui::Button::new(name).truncate())
                            .on_hover_text(crumb_tooltip(name, rel))
                    })
                    .inner;
                if resp.clicked() {
                    navigate = Some(rel.clone());
                }
            }
            CrumbSlot::More { hidden, width } => {
                let response = row
                    .add_sized([width, height], egui::Button::new("…").truncate())
                    .on_hover_text("Скрытые папки пути");
                let menu_width = (ui.ctx().content_rect().width() - 20.0).clamp(64.0, 240.0);
                egui::Popup::menu(&response).width(menu_width).show(|ui| {
                    ui.set_max_width(menu_width);
                    egui::ScrollArea::vertical()
                        .id_salt("cb_breadcrumb_overflow")
                        .max_height(280.0)
                        .max_width(menu_width)
                        .show(ui, |ui| {
                            for index in hidden {
                                let (name, rel) = &parts[index];
                                if ui
                                    .push_id(index, |ui| {
                                        ui.add_sized(
                                            [menu_width - 16.0, height],
                                            egui::Button::new(name).truncate(),
                                        )
                                        .on_hover_text(crumb_tooltip(name, rel))
                                    })
                                    .inner
                                    .clicked()
                                {
                                    navigate = Some(rel.clone());
                                    ui.close();
                                }
                            }
                        });
                });
            }
        }
    }
    if let Some(rel) = navigate {
        if !session.browser.navigate_in(root, &rel) {
            navigation_failed(session);
        }
    }
}
