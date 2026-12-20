//! Единый пикер текстур: выбор в отдельном окне, мутация остаётся у вызывающего.
mod preview;
#[cfg(test)]
pub(crate) mod tests;

use std::sync::{Arc, Mutex};

use egui::{Color32, Context, Id, Key, Modifiers, Response, Ui};
use preview::PreviewCache;

use crate::editor::inspector::PickChange;

const ROW_HEIGHT: f32 = 34.0;

#[derive(Clone, Copy)]
pub(crate) struct Options<'a> {
    placeholder: &'a str,
    clear: Option<&'a str>,
}

impl<'a> Options<'a> {
    pub(crate) fn optional(placeholder: &'a str, clear: &'a str) -> Self {
        Self {
            placeholder,
            clear: Some(clear),
        }
    }

    pub(crate) fn required(placeholder: &'a str) -> Self {
        Self {
            placeholder,
            clear: None,
        }
    }
}

fn texture_name(key: &str) -> &str {
    match key {
        "procedural:soft" => "Мягкая точка (процедурная)",
        _ => key.rsplit(['/', '\\']).next().unwrap_or(key),
    }
}

struct Row {
    key: String,
    name: String,
    search: String,
}

impl Row {
    fn new(key: String) -> Self {
        let name = texture_name(&key).to_owned();
        let search = format!("{} {}", key, name)
            .to_lowercase()
            .replace('\\', "/");
        Self { key, name, search }
    }

    fn path(&self) -> &str {
        self.key.strip_prefix("assets/").unwrap_or(&self.key)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Selection {
    Clear,
    Asset(usize),
}

struct Dialog {
    owner: Id,
    last_frame: u64,
    original: Option<String>,
    rows: Vec<Row>,
    query: String,
    matched: Vec<usize>,
    selected: Option<Selection>,
    first_frame: bool,
}

impl Dialog {
    fn new(
        owner: Id,
        frame: u64,
        current: Option<&str>,
        options: Options<'_>,
        keys: Vec<String>,
    ) -> Self {
        let mut dialog = Self {
            owner,
            last_frame: frame,
            original: current.map(str::to_owned),
            rows: Vec::new(),
            query: String::new(),
            matched: Vec::new(),
            selected: None,
            first_frame: true,
        };
        dialog.refresh(keys, options, current);
        dialog
    }

    fn refresh(&mut self, keys: Vec<String>, options: Options<'_>, current: Option<&str>) {
        self.rows = keys
            .into_iter()
            .filter(|key| !key.is_empty())
            .map(Row::new)
            .collect();
        self.rows
            .sort_by(|a, b| a.search.cmp(&b.search).then_with(|| a.key.cmp(&b.key)));
        self.rows.dedup_by(|a, b| a.key == b.key);
        self.selected = current
            .and_then(|key| {
                self.rows
                    .iter()
                    .position(|row| row.key == key || row.path() == key)
            })
            .map(Selection::Asset)
            .or_else(|| {
                if current.is_none() && options.clear.is_some() {
                    Some(Selection::Clear)
                } else {
                    None
                }
            });
        self.filter();
    }

    fn filter(&mut self) {
        let query = self.query.to_lowercase().replace('\\', "/");
        self.matched.clear();
        self.matched
            .extend(self.rows.iter().enumerate().filter_map(|(i, row)| {
                query
                    .split_whitespace()
                    .all(|word| row.search.contains(word))
                    .then_some(i)
            }));
        if let Some(Selection::Asset(index)) = self.selected {
            if self.matched.binary_search(&index).is_err() {
                self.selected = None;
            }
        }
        // В поиске не активируем скрытую команду «снять» клавишей Enter.
        if !query.trim().is_empty() && self.selected == Some(Selection::Clear) {
            self.selected = None;
        }
    }

    fn pick(&self) -> PickChange {
        match self.selected {
            Some(Selection::Asset(i)) => PickChange::Assign(self.rows[i].key.clone()),
            Some(Selection::Clear) => PickChange::Clear,
            None => PickChange::None,
        }
    }
}

#[derive(Default)]
struct State {
    dialog: Option<Dialog>,
    preview: PreviewCache,
}

type Shared = Arc<Mutex<State>>;

fn state_id() -> Id {
    Id::new("graphon_texture_picker")
}

fn scope_id() -> Id {
    state_id().with("selection")
}

/// Invalidate the editor target even when another document/entity happens to
/// use the same widget id and stores the same current texture.
pub(crate) fn bind_scope(ctx: &Context, scope: Id) {
    let previous = ctx.data_mut(|d| {
        let old = d.get_temp::<Id>(scope_id());
        if old != Some(scope) {
            d.insert_temp(scope_id(), scope);
        }
        old
    });
    if previous != Some(scope) {
        if let Some(state) = ctx.data(|d| d.get_temp::<Shared>(state_id())) {
            let mut state = state.lock().unwrap();
            state.dialog = None;
            state.preview.cancel_pending();
        }
    }
}

pub(crate) fn is_open(ctx: &Context) -> bool {
    let Some(state) = ctx.data(|d| d.get_temp::<Shared>(state_id())) else {
        return false;
    };
    let frame = ctx.cumulative_frame_nr();
    let state = state.lock().unwrap();
    state
        .dialog
        .as_ref()
        .is_some_and(|d| frame <= d.last_frame + 1)
}

/// No catalogue supplier, thumbnail or metadata access on a closed field.
/// Return the field response as well, so legacy drag-and-drop stays at the caller.
pub(crate) fn field(
    ui: &mut Ui,
    id_salt: Id,
    current: Option<&str>,
    label: Option<&str>,
    options: Options<'_>,
    mut catalog: impl FnMut() -> Vec<String>,
) -> (Response, PickChange) {
    let current = current.filter(|key| !key.is_empty());
    let scope = ui.ctx().data(|d| d.get_temp::<Id>(scope_id()));
    let owner = ui.make_persistent_id((id_salt, scope));
    let shown = label
        .or_else(|| current.map(texture_name))
        .unwrap_or(options.placeholder);
    let short = crate::sg_blackboard::clip_middle(shown, 20);
    let response = ui
        .push_id(id_salt, |ui| {
            ui.button(short)
                .on_hover_text(current.unwrap_or("Выбрать текстуру"))
        })
        .inner;
    let frame = ui.ctx().cumulative_frame_nr();
    let open = response.clicked()
        && !egui::DragAndDrop::has_payload_of_type::<crate::content_browser::DragAsset>(ui.ctx());
    let shared = if open {
        Some(ui.ctx().data_mut(|d| {
            let state = d.get_temp::<Shared>(state_id()).unwrap_or_default();
            d.insert_temp(state_id(), state.clone());
            state
        }))
    } else {
        ui.ctx().data(|d| d.get_temp::<Shared>(state_id()))
    };

    let Some(shared) = shared else {
        return (response, PickChange::None);
    };
    let mut state = shared.lock().unwrap();
    if state
        .dialog
        .as_ref()
        .is_some_and(|d| frame > d.last_frame + 1)
    {
        state.dialog = None;
        state.preview.cancel_pending();
    }
    if open {
        state.dialog = Some(Dialog::new(owner, frame, current, options, catalog()));
    }
    let State { dialog, preview } = &mut *state;
    let Some(active) = dialog.as_mut().filter(|d| d.owner == owner) else {
        return (response, PickChange::None);
    };
    if active.original.as_deref() != current {
        *dialog = None;
        preview.cancel_pending();
        return (response, PickChange::None);
    }
    active.last_frame = frame;
    preview.poll(ui.ctx());
    let modal = egui::Modal::new(owner.with("texture_picker_modal")).show(ui.ctx(), |ui| {
        dialog_ui(ui, active, preview, options, &mut catalog)
    });
    let outcome = modal.inner;
    let result = if outcome.confirm {
        active.pick()
    } else {
        PickChange::None
    };
    if outcome.confirm || outcome.cancel || modal.should_close() {
        *dialog = None;
        preview.cancel_pending();
    }
    (response, result)
}

pub(crate) fn path_field(
    ui: &mut Ui,
    id: Id,
    path: &mut String,
    options: Options<'_>,
    catalog: impl FnMut() -> Vec<String>,
) -> bool {
    let (_, choice) = field(ui, id, Some(path), None, options, catalog);
    match choice {
        PickChange::Assign(key) if *path != key => {
            *path = key;
            true
        }
        PickChange::Clear if !path.is_empty() => {
            path.clear();
            true
        }
        _ => false,
    }
}

#[derive(Clone, Copy, Default)]
struct Outcome {
    confirm: bool,
    cancel: bool,
}

fn dialog_ui(
    ui: &mut Ui,
    dialog: &mut Dialog,
    preview: &mut PreviewCache,
    options: Options<'_>,
    catalog: &mut impl FnMut() -> Vec<String>,
) -> Outcome {
    let size = ui.ctx().content_rect().size();
    let width = (size.x - 32.0).clamp(120.0, 520.0);
    let preview_side = (size.y * 0.21).clamp(44.0, 116.0);
    let list_height = (size.y - preview_side - 155.0).clamp(42.0, 288.0);
    ui.set_width(width);
    ui.heading("Выбрать текстуру");
    let search_id = ui.make_persistent_id("texture_query");
    let (escape, enter, up, down) = ui.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::Escape),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
        )
    });
    let search = ui.add(
        egui::TextEdit::singleline(&mut dialog.query)
            .id(search_id)
            .hint_text("Поиск по имени или пути…")
            .desired_width(width),
    );
    if dialog.first_frame {
        search.request_focus();
        dialog.first_frame = false;
    }
    if search.changed() {
        dialog.filter();
    }

    ui.horizontal(|ui| {
        ui.strong("Ассеты");
        ui.weak(dialog.matched.len().to_string());
        if ui.button("↻ Обновить").clicked() {
            let previous = match dialog.selected {
                Some(Selection::Asset(i)) => Some(dialog.rows[i].key.clone()),
                _ => dialog.original.clone(),
            };
            dialog.refresh(catalog(), options, previous.as_deref());
            preview.invalidate();
        }
    });
    if let Some(clear) = options.clear.filter(|_| dialog.query.trim().is_empty()) {
        if ui
            .selectable_label(dialog.selected == Some(Selection::Clear), clear)
            .clicked()
        {
            dialog.selected = Some(Selection::Clear);
        }
    }

    let mut confirm = false;
    let mut list = egui::ScrollArea::vertical();
    if (up || down) && !dialog.matched.is_empty() {
        let pos = match dialog.selected {
            Some(Selection::Asset(idx)) => dialog.matched.binary_search(&idx).ok(),
            _ => None,
        };
        let row = match pos {
            Some(i) if up => i.saturating_sub(1),
            Some(i) => (i + 1).min(dialog.matched.len() - 1),
            None if up => dialog.matched.len() - 1,
            None => 0,
        };
        dialog.selected = Some(Selection::Asset(dialog.matched[row]));
        let pitch = ROW_HEIGHT + ui.spacing().item_spacing.y;
        list = list.vertical_scroll_offset((row as f32 * pitch - list_height / 2.0).max(0.0));
    }
    list.max_height(list_height)
        .min_scrolled_height(list_height)
        .auto_shrink([false, false])
        .show_rows(ui, ROW_HEIGHT, dialog.matched.len(), |ui, range| {
            for i in range {
                let idx = dialog.matched[i];
                let row = &dialog.rows[idx];
                let selection = Selection::Asset(idx);
                let image = preview.thumbnail(ui.ctx(), &row.key);
                let resp = texture_row(ui, row, image.as_ref(), dialog.selected == Some(selection));
                if resp.clicked() || resp.double_clicked() {
                    dialog.selected = Some(selection);
                    confirm |= resp.double_clicked();
                }
            }
        });
    if dialog.matched.is_empty() {
        ui.weak("Текстуры не найдены.");
    }

    ui.separator();
    ui.strong("Предпросмотр");
    let selected = match dialog.selected {
        Some(Selection::Asset(i)) => Some(&dialog.rows[i]),
        _ => None,
    };
    preview.show_details(ui, selected.map(|r| r.key.as_str()), preview_side, width);
    ui.separator();
    let mut cancel = escape;
    ui.horizontal(|ui| {
        let found = dialog.selected.is_some();
        confirm |= ui
            .add_enabled(found, egui::Button::new("Выбрать"))
            .clicked();
        // Поиск остаётся в фокусе: Enter подтверждает только выбранную строку.
        confirm |= found && enter;
        cancel |= ui.button("Отмена").clicked();
    });
    Outcome {
        confirm: confirm && !cancel,
        cancel,
    }
}

fn texture_row(
    ui: &mut Ui,
    row: &Row,
    image: Option<&egui::TextureHandle>,
    selected: bool,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), ROW_HEIGHT),
        egui::Sense::click(),
    );
    if selected || response.hovered() {
        let visuals = if selected {
            &ui.visuals().selection.bg_fill
        } else {
            &ui.visuals().widgets.hovered.bg_fill
        };
        ui.painter().rect_filled(rect, 3.0, *visuals);
    }
    let image_rect = egui::Rect::from_center_size(
        egui::pos2(rect.left() + 19.0, rect.center().y),
        egui::vec2(30.0, 30.0),
    );
    preview::paint_preview(ui, image_rect, image);
    let text_left = rect.left() + 40.0;
    for (offset, text, color) in [
        (0.0, row.name.as_str(), ui.visuals().text_color()),
        (16.0, row.path(), Color32::GRAY),
    ] {
        let origin = egui::pos2(text_left, rect.top() + offset);
        let mut job = egui::text::LayoutJob::simple_singleline(
            text.to_owned(),
            egui::TextStyle::Small.resolve(ui.style()),
            color,
        );
        job.wrap.max_width = (rect.right() - text_left).max(0.0);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        // Paint labels, don't register widgets over the row's click target.
        ui.painter().galley(origin, galley, color);
    }
    response.on_hover_text(&row.key)
}
