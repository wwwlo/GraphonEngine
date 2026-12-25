//! Единый пикер текстур: выбор в отдельном окне, мутация остаётся у вызывающего.
mod layout;
mod preview;
#[cfg(test)]
pub(crate) mod tests;

use std::sync::{Arc, Mutex};

use egui::{Color32, Context, Id, Key, Modifiers, Response, Ui};
pub(crate) use layout::SavedPreferences;
use layout::{Grips, Panes, Placement, Preferences, PADDING};
use preview::PreviewCache;
pub(crate) use preview::source_dimensions as source_texture_dimensions;

pub(crate) fn read_import_thumbnail(key: &str) -> Option<egui::ColorImage> {
    preview::read_editor_thumbnail(key)
}

use crate::editor::inspector::PickChange;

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
    placement: Placement,
    #[cfg(test)]
    geometry: Option<Geometry>,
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
            placement: Placement::default(),
            #[cfg(test)]
            geometry: None,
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
    suspended_pass: Option<u64>,
    dialog: Option<Dialog>,
    preview: PreviewCache,
    preferences: Preferences,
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

pub(crate) fn suspend_for_pass(ctx: &Context) {
    if let Some(state) = ctx.data(|d| d.get_temp::<Shared>(state_id())) {
        state.lock().unwrap().suspended_pass = Some(ctx.cumulative_pass_nr());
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
            let draw = |ui: &mut Ui| {
                let button = ui
                    .button(short)
                    .on_hover_text(current.unwrap_or("Выбрать текстуру"));
                if let Some(key) = current {
                    crate::content_browser::reveal_button(
                        ui,
                        key.strip_prefix("assets/").unwrap_or(key),
                    );
                }
                button
            };
            if ui.layout().is_vertical() {
                ui.horizontal(draw).inner
            } else {
                draw(ui)
            }
        })
        .inner;
    let frame = ui.ctx().cumulative_frame_nr();
    let open = response.clicked()
        && !egui::DragAndDrop::has_payload_of_type::<crate::content_browser::DragAsset>(ui.ctx());
    let shared = if open {
        Some(ui.ctx().data_mut(|d| {
            let state = d.get_temp::<Shared>(state_id()).unwrap_or_else(|| {
                let mut state = State::default();
                if let Some(saved) = d.get_temp::<SavedPreferences>(SavedPreferences::id()) {
                    state.preferences.saved = saved;
                }
                Arc::new(Mutex::new(state))
            });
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
    let State {
        dialog,
        preview,
        preferences,
        suspended_pass,
    } = &mut *state;
    let Some(active) = dialog.as_mut().filter(|d| d.owner == owner) else {
        return (response, PickChange::None);
    };
    if active.original.as_deref() != current {
        *dialog = None;
        preview.cancel_pending();
        return (response, PickChange::None);
    }
    active.last_frame = frame;
    if *suspended_pass == Some(ui.ctx().cumulative_pass_nr()) {
        return (response, PickChange::None);
    }
    preview.poll(ui.ctx());
    let window = active
        .placement
        .resolve(ui.ctx().content_rect(), preferences);
    let modal_id = owner.with("texture_picker_modal");
    // Use egui's backdrop and modality but keep an explicit top-left origin
    // while resizing, so the opposite sides don't move with the mouse.
    let area = egui::Area::new(modal_id)
        .kind(egui::UiKind::Modal)
        .order(egui::Order::Foreground)
        .sense(egui::Sense::hover())
        .fixed_pos(window.min)
        .default_size(window.size())
        .constrain(false);
    let frame_style = egui::Frame::popup(ui.style())
        .inner_margin(0)
        .outer_margin(0)
        .stroke(egui::Stroke::NONE);
    let modal = egui::Modal::new(modal_id)
        .area(area)
        .frame(frame_style)
        .show(ui.ctx(), |ui| {
            dialog_ui(
                ui,
                active,
                preview,
                preferences,
                window.size(),
                frame_style.corner_radius,
                options,
                &mut catalog,
            )
        });
    let outcome = modal.inner;
    let result = if outcome.confirm {
        active.pick()
    } else {
        PickChange::None
    };
    if outcome.confirm || outcome.cancel || (!outcome.handling_drag && modal.should_close()) {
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
    handling_drag: bool,
}

#[cfg(test)]
#[derive(Clone, Copy)]
struct Geometry {
    window: egui::Rect,
    grip: Grips,
    panes: Panes,
    slider: egui::Rect,
    preview: egui::Rect,
    row_height: f32,
}

fn subpane(ui: &mut Ui, rect: egui::Rect, salt: &'static str) -> Ui {
    let clip = rect.intersect(ui.clip_rect());
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .id_salt(salt)
            .max_rect(rect)
            .layout(egui::Layout::top_down(egui::Align::Min)),
    );
    child.set_clip_rect(clip);
    child.set_width(rect.width());
    child
}

fn dialog_ui(
    area: &mut Ui,
    dialog: &mut Dialog,
    preview: &mut PreviewCache,
    prefs: &mut Preferences,
    size: egui::Vec2,
    corner_radius: egui::CornerRadius,
    options: Options<'_>,
    catalog: &mut impl FnMut() -> Vec<String>,
) -> Outcome {
    let (window, _) = area.allocate_exact_size(size, egui::Sense::hover());
    let inner = window.shrink(PADDING);
    let mut header = subpane(area, inner, "texture_picker_header");
    header.heading("Выбрать текстуру");
    let search_id = header.make_persistent_id("texture_query");
    let (escape, enter, up, down) = header.input_mut(|input| {
        (
            input.consume_key(Modifiers::NONE, Key::Escape),
            input.consume_key(Modifiers::NONE, Key::Enter),
            input.consume_key(Modifiers::NONE, Key::ArrowUp),
            input.consume_key(Modifiers::NONE, Key::ArrowDown),
        )
    });
    let search = header.add_sized(
        egui::vec2(inner.width(), 18.0),
        egui::TextEdit::singleline(&mut dialog.query)
            .id(search_id)
            .hint_text("Поиск по имени или пути…"),
    );
    let title_bar =
        egui::Rect::from_min_max(window.min, egui::pos2(window.right(), search.rect.top()));
    let moving = layout::move_from_title(
        area,
        title_bar,
        corner_radius,
        window,
        &mut dialog.placement,
        prefs,
    );
    if dialog.first_frame {
        search.request_focus();
        dialog.first_frame = false;
    }
    if search.changed() {
        dialog.filter();
    }

    let slider = picker_toolbar(&mut header, dialog, preview, prefs, options, catalog);
    if let Some(clear) = options.clear.filter(|_| dialog.query.trim().is_empty()) {
        if header
            .selectable_label(dialog.selected == Some(Selection::Clear), clear)
            .clicked()
        {
            dialog.selected = Some(Selection::Clear);
        }
    }

    let footer = egui::Rect::from_min_max(
        egui::pos2(
            inner.left(),
            inner.bottom() - header.spacing().interact_size.y - 2.0,
        ),
        inner.max,
    );
    let budget = egui::Rect::from_min_max(
        egui::pos2(
            inner.left(),
            header.next_widget_position().y.min(footer.top() - 3.0),
        ),
        egui::pos2(inner.right(), footer.top() - 3.0),
    );
    let panes = Panes::new(budget, prefs);
    let icon_size = prefs.icon_size();
    let row_height = layout::row_height(icon_size);
    let mut list_ui = subpane(area, panes.list, "texture_picker_list");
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
        let pitch = row_height + list_ui.spacing().item_spacing.y;
        list =
            list.vertical_scroll_offset((row as f32 * pitch - panes.list.height() / 2.0).max(0.0));
    }
    let mut confirm = false;
    if dialog.matched.is_empty() {
        list_ui.weak("Текстуры не найдены.");
    } else {
        list.max_height(panes.list.height())
            .min_scrolled_height(panes.list.height())
            .auto_shrink([false, false])
            .show_rows(
                &mut list_ui,
                row_height,
                dialog.matched.len(),
                |ui, range| {
                    for i in range {
                        let idx = dialog.matched[i];
                        let row = &dialog.rows[idx];
                        let selection = Selection::Asset(idx);
                        let image = preview.thumbnail(ui.ctx(), &row.key);
                        let resp = texture_row(
                            ui,
                            row,
                            image.as_ref(),
                            dialog.selected == Some(selection),
                            row_height,
                            icon_size,
                        );
                        if resp.clicked() || resp.double_clicked() {
                            dialog.selected = Some(selection);
                            confirm |= resp.double_clicked();
                        }
                    }
                },
            );
    }
    let divider_id = area.make_persistent_id("texture_picker_divider");
    let divider = panes.drag_divider(area, divider_id, &mut dialog.placement, prefs);
    let mut details_ui = subpane(area, panes.details, "texture_picker_details");
    details_ui.strong("Предпросмотр");
    let selected = match dialog.selected {
        Some(Selection::Asset(i)) => Some(&dialog.rows[i]),
        _ => None,
    };
    let max_preview_width = (inner.width() - 180.0).max(inner.width() * 0.42);
    let side = (panes.details.bottom() - details_ui.next_widget_position().y - 2.0)
        .max(0.0)
        .min(max_preview_width);
    let preview_rect = preview.show_details(
        &mut details_ui,
        selected.map(|r| r.key.as_str()),
        side,
        inner.width(),
    );

    let mut buttons = subpane(area, footer, "texture_picker_buttons");
    let mut cancel = escape;
    buttons.horizontal(|ui| {
        let found = dialog.selected.is_some();
        confirm |= ui
            .add_enabled(found, egui::Button::new("Выбрать"))
            .clicked();
        confirm |= found && enter;
        cancel |= ui.button("Отмена").clicked();
    });

    let grip = Grips::new(window, title_bar.bottom());
    let resize_id = area.make_persistent_id("texture_picker_resize");
    let resize = layout::resize_window(area, window, grip, resize_id, &mut dialog.placement, prefs);
    if moving.stopped
        || divider.stopped
        || resize.stopped
        || slider.drag_stopped()
        || slider.clicked()
    {
        search.request_focus();
    }
    #[cfg(test)]
    {
        dialog.geometry = Some(Geometry {
            window,
            grip,
            panes,
            slider: slider.rect,
            preview: preview_rect,
            row_height,
        });
    }
    #[cfg(not(test))]
    let _ = preview_rect;
    Outcome {
        confirm: confirm && !cancel,
        cancel,
        handling_drag: moving.active || divider.active || resize.active || slider.dragged(),
    }
}

/// Keep the slider against the right edge of the search field. If both groups
/// cannot fit, move the entire icon control to the next line, never half a label.
fn picker_toolbar(
    header: &mut Ui,
    dialog: &mut Dialog,
    preview: &mut PreviewCache,
    prefs: &Preferences,
    options: Options<'_>,
    catalog: &mut impl FnMut() -> Vec<String>,
) -> Response {
    const LABEL: &str = "Размер значков";
    const TRACK: f32 = 100.0;
    let font = egui::TextStyle::Body.resolve(header.style());
    let label_width = header.fonts_mut(|f| {
        f.layout_no_wrap(LABEL.into(), font, Color32::WHITE)
            .size()
            .x
    });
    let group_width = label_width + header.spacing().item_spacing.x + TRACK;
    let icon_control = |ui: &mut Ui| {
        let mut size = prefs.icon_size();
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().slider_width = TRACK;
            let response = ui
                .add(
                    egui::Slider::new(&mut size, layout::ICON_MIN..=layout::ICON_MAX)
                        .integer()
                        .show_value(false),
                )
                .on_hover_text("Размер миниатюр и строк списка");
            if response.changed() {
                prefs.set_icon_size(size);
            }
            ui.label(LABEL);
            response
        })
        .inner
    };
    let same_row = header
        .horizontal(|ui| {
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
            (ui.available_width() >= group_width).then(|| icon_control(ui))
        })
        .inner;
    same_row.unwrap_or_else(|| header.horizontal(icon_control).inner)
}

fn texture_row(
    ui: &mut Ui,
    row: &Row,
    image: Option<&egui::TextureHandle>,
    selected: bool,
    row_height: f32,
    icon: f32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), row_height),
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
        egui::pos2(rect.left() + 4.0 + icon / 2.0, rect.center().y),
        egui::Vec2::splat(icon),
    );
    preview::paint_thumbnail(ui, image_rect, image);
    let text_left = image_rect.right() + 6.0;
    for (offset, text, color) in [
        (0.0, row.name.as_str(), ui.visuals().text_color()),
        (16.0, row.path(), Color32::GRAY),
    ] {
        let origin = egui::pos2(text_left, rect.center().y - 16.0 + offset);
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
