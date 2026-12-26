//! Adapt project folders and virtual locations to the shared tree keyboard protocol.
//! Paths, not flattened row numbers, survive rebuilds and keep aliases distinct.
use super::*;

pub(super) fn focus_id() -> Id {
    crate::tree_controls::TreeOwner::AssetBrowser.id()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FolderRowKind {
    Root,
    Builtin,
    Favorites,
    Search,
    Favorite,
    Directory,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowGesture {
    None,
    Focus,
    Select,
}

pub(super) struct FolderTreeCursor {
    kind: FolderRowKind,
    key: String,
    index: usize,
}

impl FolderTreeCursor {
    fn new(index: usize, row: &TreeRow, browser: &Browser) -> Self {
        let (kind, key) = row.identity(browser);
        Self {
            kind,
            key: key.to_owned(),
            index,
        }
    }
    pub(super) fn matches(&self, row: &TreeRow, browser: &Browser) -> bool {
        row.identity(browser) == (self.kind, self.key.as_str())
    }
    pub(super) fn remap(&mut self, old: &str, new: &str) {
        if matches!(
            self.kind,
            FolderRowKind::Directory | FolderRowKind::Favorite
        ) {
            if let Some(mapped) = remap_location(&self.key, old, new) {
                self.key = mapped;
            }
        }
    }
}

impl TreeRow {
    fn identity<'a>(&self, browser: &'a Browser) -> (FolderRowKind, &'a str) {
        match *self {
            Self::Root => (FolderRowKind::Root, ""),
            Self::Builtin => (FolderRowKind::Builtin, BUILTIN_REL),
            Self::Favorites => (FolderRowKind::Favorites, FAVORITES_REL),
            Self::Search(i) => (
                FolderRowKind::Search,
                browser
                    .settings
                    .saved_searches
                    .get(i)
                    .map_or("", |s| s.name.as_str()),
            ),
            Self::Favorite(i) => (
                FolderRowKind::Favorite,
                browser
                    .settings
                    .favorite_folders
                    .get(i)
                    .map_or("", String::as_str),
            ),
            Self::Directory { index, .. } => (
                FolderRowKind::Directory,
                browser.tree_dirs.get(index).map_or("", String::as_str),
            ),
        }
    }

    pub(super) fn widget_id(&self, parent: Id, browser: &Browser) -> Id {
        parent.with(self.identity(browser))
    }

    fn depth(&self) -> usize {
        match *self {
            Self::Directory { depth, .. } => depth,
            _ => 0, // Shortcuts are independent locations, not physical parents.
        }
    }

    fn branch(&self, browser: &Browser) -> Option<bool> {
        match *self {
            Self::Directory { index, .. } if browser.folder_has_children(index) => {
                Some(browser.expanded.contains(&browser.tree_dirs[index]))
            }
            _ => None,
        }
    }
}

impl Browser {
    pub(super) fn folder_has_children(&self, index: usize) -> bool {
        self.tree_dirs
            .get(index)
            .zip(self.tree_dirs.get(index + 1))
            .is_some_and(|(path, next)| parent_of(next) == path)
    }

    pub(super) fn set_folder_open(&mut self, rel: &str, open: bool) {
        let changed = if open {
            self.expanded.insert(rel.to_owned())
        } else {
            self.expanded.remove(rel)
        };
        if changed {
            self.tree_rows = None;
        }
    }

    fn cursor_index(&self, rows: &[TreeRow]) -> Option<usize> {
        if let Some(cursor) = &self.tree_cursor {
            if rows
                .get(cursor.index)
                .is_some_and(|r| cursor.matches(r, self))
            {
                return Some(cursor.index);
            }
            if let Some(index) = rows.iter().position(|r| cursor.matches(r, self)) {
                return Some(index);
            }
        }
        let current = self.selected.as_deref().unwrap_or(&self.cwd);
        rows.iter().position(|row| row.identity(self).1 == current)
    }

    pub(super) fn choose_folder(
        &mut self,
        root: &Path,
        rel: &str,
        mode: SelectionMode,
        activate: bool,
    ) {
        if mode == SelectionMode::CursorOnly || rel.starts_with(':') || !navigable(root, rel) {
            return;
        }
        if self.is_builtin_selection(rel) || (activate && mode == SelectionMode::Replace) {
            if self.navigate_in(root, rel) {
                self.select_single(rel);
            }
            return;
        }
        match mode {
            SelectionMode::Replace => self.select_single(rel),
            SelectionMode::Toggle => {
                if self.selected.as_deref() == Some(rel) {
                    self.selected = if self.selected_extra.is_empty() {
                        None
                    } else {
                        Some(self.selected_extra.remove(0))
                    };
                } else if let Some(i) = self.selected_extra.iter().position(|s| s == rel) {
                    self.selected_extra.remove(i);
                } else if self.selected.is_none() {
                    self.select_single(rel);
                } else {
                    self.selected_extra.push(rel.to_owned());
                }
            }
            SelectionMode::Extend | SelectionMode::AddRange => self.extend_folder_range(rel, mode),
            SelectionMode::CursorOnly => {}
        }
    }

    fn extend_folder_range(&mut self, rel: &str, mode: SelectionMode) {
        let index = |name| self.tree_order.iter().position(|path| path == name);
        let Some((a, b)) = self.selected.as_deref().and_then(index).zip(index(rel)) else {
            self.select_single(rel);
            return;
        };
        let anchor = &self.tree_order[a];
        let range = &self.tree_order[a.min(b)..=a.max(b)];
        if mode == SelectionMode::Extend {
            self.selected_extra = range.iter().filter(|s| *s != anchor).cloned().collect();
        } else {
            let already: HashSet<_> = self.selected_extra.iter().map(String::as_str).collect();
            let extra: Vec<_> = range
                .iter()
                .filter(|s| *s != anchor && !already.contains(s.as_str()))
                .cloned()
                .collect();
            self.selected_extra.extend(extra);
        }
    }

    fn choose_row(&mut self, row: &TreeRow, mode: SelectionMode, activate: bool) {
        if mode == SelectionMode::CursorOnly {
            return;
        }
        match *row {
            TreeRow::Directory { .. } | TreeRow::Favorite(_) => {
                let rel = row.identity(self).1.to_owned();
                self.choose_folder(Path::new(ROOT), &rel, mode, activate);
            }
            TreeRow::Search(i) if activate => {
                if let Some(search) = self.settings.saved_searches.get(i) {
                    self.search.clone_from(&search.query);
                    self.filters.set_from_names(&search.kinds);
                    self.selected = None;
                    self.selected_extra.clear();
                    self.invalidate_listing();
                }
            }
            TreeRow::Root | TreeRow::Builtin | TreeRow::Favorites if activate => {
                self.navigate(match row {
                    TreeRow::Builtin => BUILTIN_REL,
                    TreeRow::Favorites => FAVORITES_REL,
                    _ => "",
                });
            }
            _ if mode == SelectionMode::Replace => {
                self.selected = None;
                self.selected_extra.clear();
            }
            _ => {}
        }
    }

    pub(super) fn tree_gesture(
        &mut self,
        index: usize,
        row: &TreeRow,
        gesture: RowGesture,
        modifiers: egui::Modifiers,
    ) {
        let cursor = FolderTreeCursor::new(index, row, self);
        if gesture == RowGesture::Select {
            self.choose_row(row, SelectionMode::click(modifiers), true);
        }
        self.tree_cursor = Some(cursor);
    }

    /// Run only for a consumed key. Reconcile a stale row index by stable identity
    /// after a collapse, rename or settings update; idle frames remain O(viewport).
    pub(super) fn tree_key(
        &mut self,
        rows: &[TreeRow],
        key: crate::tree_controls::TreeKey,
    ) -> Option<usize> {
        let action = key.resolve(
            rows.len(),
            self.cursor_index(rows),
            |i| rows[i].depth(),
            |i| rows[i].branch(self),
        )?;
        let i = match action {
            TreeAction::Select(i, _) | TreeAction::Activate(i) | TreeAction::SetOpen(i, _) => i,
        };
        let row = &rows[i];
        let cursor = FolderTreeCursor::new(i, row, self);
        match action {
            TreeAction::Select(_, mode) => self.choose_row(row, mode, false),
            TreeAction::Activate(_) => self.choose_row(row, SelectionMode::Replace, true),
            TreeAction::SetOpen(_, open) => {
                if let TreeRow::Directory { index, .. } = *row {
                    let rel = self.tree_dirs[index].clone();
                    self.set_folder_open(&rel, open);
                }
            }
        }
        self.tree_cursor = Some(cursor);
        Some(i)
    }
}
