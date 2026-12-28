//! Переход от ссылки в редакторе к тайлу в браузере ассетов.
use super::*;
use crate::{asset_ids::AssetRegistry, scene::GesRef};

const SHOW: &str = "Показать в браузере";

fn request_id() -> Id {
    Id::new("content_browser_reveal")
}

fn request(ui: &egui::Ui, path: &str, uid: u64) {
    // У пикеров и узлов snarl нет доступа к EditorSession. Запрос читается
    // после run_ui, независимо от порядка доков, окон и повторных проходов.
    ui.ctx()
        .data_mut(|d| d.insert_temp(request_id(), (uid, path.to_owned())));
    ui.ctx().request_repaint();
}

pub(crate) fn reveal_button(ui: &mut egui::Ui, path: &str) {
    reveal_ref_button(ui, path, 0);
}

pub(crate) fn reveal_ref_button(ui: &mut egui::Ui, path: &str, uid: u64) {
    if path.is_empty() || path.starts_with("procedural:") || !path.contains('.') {
        return;
    }
    let response = ui.add(egui::Button::new("").min_size(vec2(22.0, ui.spacing().interact_size.y)));
    crate::editor::paint_browser_icon(ui.painter(), response.rect, response.hovered());
    response
        .widget_info(|| egui::WidgetInfo::labeled(egui::WidgetType::Button, ui.is_enabled(), SHOW));
    if response.on_hover_text(format!("{SHOW}\n{path}")).clicked() {
        request(ui, path, uid);
    }
}

pub(crate) fn reveal_graph_button(ui: &mut egui::Ui, path: Option<&str>) {
    let path = path.filter(|s| !s.is_empty());
    let response = ui.add_enabled(path.is_some(), egui::Button::new(SHOW));
    if let Some(path) = path {
        if response.on_hover_text(path).clicked() {
            request(ui, path, 0);
        }
    } else {
        response.on_disabled_hover_text("Сначала сохраните граф");
    }
}

pub(super) fn take_request(ctx: &egui::Context) -> Option<GesRef> {
    ctx.data_mut(|d| d.remove_temp::<(u64, String)>(request_id()))
        .map(|(uid, path)| GesRef { uid, path })
}

pub(crate) fn flush_reveal(
    ctx: &egui::Context,
    session: &mut EditorSession,
    assets: &AssetRegistry,
) {
    let Some(target) = take_request(ctx) else {
        return;
    };
    if session
        .browser
        .reveal_reference_in(Path::new(ROOT), assets, &target)
    {
        crate::editor::focus_dock_pane(ctx, crate::editor::DockPane::Browser);
    } else {
        let path = target.path;
        session.add_toast(
            crate::toast::Kind::Error,
            format!(
                "Ассет «{path}» не найден в браузере. Проверьте путь или назначьте файл заново."
            ),
        );
    }
}

impl Browser {
    /// Registry lookup is read-only. A renamed reference keeps its identity;
    /// a recycled filename must never reveal an unrelated asset.
    pub(super) fn reveal_reference_in(
        &mut self,
        root: &Path,
        assets: &AssetRegistry,
        target: &GesRef,
    ) -> bool {
        let registered = assets.path_of(target.uid);
        let path = registered.unwrap_or(&target.path);
        self.reveal_checked(root, path, registered.is_none(), |rel| {
            if target.uid == 0 {
                return true;
            }
            if registered.is_none() && assets.uid_of(rel).is_some_and(|owner| owner != target.uid) {
                return false;
            }
            // Legacy references may not have been indexed yet. If a sidecar
            // exists, only a valid, matching identity is safe to show.
            let Ok(meta) = fs_ops::checked_rel(root, &format!("{rel}.meta"), false) else {
                return false;
            };
            !meta.exists()
                || crate::asset_ids::read_meta(&root.join(rel)).is_some_and(|m| m.uid == target.uid)
        })
    }

    #[cfg(test)]
    pub(super) fn reveal_in(&mut self, root: &Path, path: &str) -> bool {
        self.reveal_checked(root, path, true, |_| true)
    }

    fn reveal_checked(
        &mut self,
        root: &Path,
        path: &str,
        allow_legacy_prefix: bool,
        matches_uid: impl FnOnce(&str) -> bool,
    ) -> bool {
        let normalized = path.replace('\\', "/");
        let path = normalized.strip_prefix("file:").unwrap_or(&normalized);
        let (rel, part) = match path.split_once('#') {
            Some((rel, part)) if classify(rel) == Some(AssetKind::Mesh) => (rel, Some(part)),
            _ => (path, None),
        };
        let Some(rel) = local_asset_rel(root, rel, allow_legacy_prefix) else {
            return false;
        };
        let rel = rel.as_str();
        let folder = parent_of(rel);
        // Тот же список, что и при ручном переходе. Не меняем ни историю,
        // ни выбор, если ссылка устарела или исходник скрыт браузером.
        let entries = scan_dir(root, folder);
        let Some(entry) = entries
            .iter()
            .find(|e| e.kind != AssetKind::Folder && e.rel.eq_ignore_ascii_case(rel))
        else {
            return false;
        };
        if !matches_uid(&entry.rel) {
            return false;
        }
        let key = if entry.kind == AssetKind::Mesh {
            let names = self.mesh_names_in(root, &entry.rel);
            let name = names
                .iter()
                .find(|n| Some(n.as_str()) == part)
                .or_else(|| names.first());
            if let Some(name) = name {
                if let Some(base) = lod_group_member(&names, name) {
                    self.lod_expanded.insert(format!("{}#{base}", entry.rel));
                }
                format!("file:{}#{name}", entry.rel)
            } else {
                format!("file:{}", entry.rel)
            }
        } else {
            entry.rel.clone()
        };
        if !self.navigate_in(root, folder) {
            return false;
        }
        if let Some(enabled) = self.filters.flag_mut(entry.kind) {
            *enabled = true;
        }
        self.finish_reveal_listing(root, entries);
        self.select_single(&key);
        self.scroll_to_selection = true;
        self.open = true;
        true
    }
}

/// Existing root-relative filenames take priority (including an actual subfolder
/// named "assets"). Only then interpret the legacy project-relative spelling.
fn local_asset_rel(root: &Path, input: &str, allow_legacy_prefix: bool) -> Option<String> {
    #[cfg(windows)]
    let native = input.replace('/', "\\");
    #[cfg(windows)]
    let path = Path::new(&native);
    #[cfg(not(windows))]
    let path = Path::new(input);
    if path.is_absolute() {
        // Strip a complete root component before checking any untrusted file.
        // checked_rel below rejects traversal and reparse points, unlike a raw canonicalize.
        let base = std::path::absolute(root).ok()?;
        let suffix = path.strip_prefix(&base).ok().or_else(|| {
            let canonical_root = root.canonicalize().ok()?;
            path.strip_prefix(canonical_root).ok()
        })?;
        let rel = suffix.to_str()?.replace('\\', "/");
        return fs_ops::checked_rel(root, &rel, false)
            .ok()?
            .is_file()
            .then_some(rel);
    }
    let rel = input.trim_start_matches("./");
    if fs_ops::checked_rel(root, rel, false).ok()?.is_file() {
        return Some(rel.to_owned());
    }
    if !allow_legacy_prefix {
        return None;
    }
    let rel = rel.strip_prefix("assets/")?;
    fs_ops::checked_rel(root, rel, false)
        .ok()?
        .is_file()
        .then(|| rel.to_owned())
}
