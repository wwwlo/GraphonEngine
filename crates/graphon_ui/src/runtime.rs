//! UiRuntime: документ + шрифты + атлас + ввод → кадр для render-пасса.
//! Живёт на стороне мира (main thread); GPU ничего не знает о модели.

use crate::atlas::{Atlas, AtlasKey};
use crate::batch::{BatchBuilder, RenderFrame};
use crate::binding::{UiBindingSpec, UiBindingWrite, UiCompiledBinding};
use crate::item_template::{UiCollectionLayout, UiItemDataContext, UiItemPresenter};
use crate::layout::{layout, LayoutResult, UiRect};
use crate::model::*;
use crate::text::CosmicFonts;
use crate::view_model::UiViewModelRegistry;
use crate::{UiCollectionChange, UiItemId};
use std::collections::hash_map::DefaultHasher;
use std::collections::HashMap;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

/// Событие UI для шины .geb (app маппит в BgEvent EV_UI_*).
#[derive(Clone, Debug, PartialEq)]
pub struct UiEvent {
    pub kind: UiEventKind,
    /// Имя элемента-источника (уникально в документе).
    pub path: String,
    /// Значение-смысловка (текст кнопки и т.п.).
    pub value: Option<String>,
    /// Индекс выбранного пункта (Dropdown → Change; меню LOAD: обратный
    /// маппинг «Перечислить сейвы» → «Загрузить игру»). None — неприменимо.
    pub index: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiEventKind {
    /// Intermediate interactive edit; routed to PropertyChanged bindings only.
    Input,
    /// TextInput commit due to blur; routed to OnFocusLost bindings only.
    FocusLost,
    /// Указатель вошёл на интерактивный элемент.
    Hover,
    /// Отпускание ЛКМ над тем же элементом, что и нажатие.
    Click,
    /// Значение виджета изменилось (CheckBox — тогл, Slider — конец drag/
    /// клавиатурный шаг): value — "true"/"false" или число строкой.
    Change,
    /// Событие по оси анимации (Этап 4.6): path — имя события,
    /// value — имя анимации.
    AnimEvent,
}

/// Debug counters for a materialized collection viewport. No GPU readback.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UiVirtualizationStats {
    pub total_items: usize,
    pub materialized_items: usize,
    pub pooled_items: usize,
    pub visible_range: crate::UiVisibleRange,
}

/// Типизированное значение свойства определён в model.rs (параметры
/// фрагментов сериализуются) — реэкспорт для прежнего пути
/// `graphon_ui::runtime::UiValue`.
pub use crate::model::UiValue;

/// Клавиши навигации фокусом (Этап 4.4). Хост маппит физические клавиши/
/// геймпад-кнопки на этот enum; ядро не знает раскладок. Backspace/Delete/
/// Home/End — редактирование TextInput (хост шлёт их в UI только при
/// активном текстовом фокусе).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UiNavKey {
    Tab,
    BackTab,
    ArrowUp,
    ArrowDown,
    ArrowLeft,
    ArrowRight,
    Enter,
    Space,
    Backspace,
    Delete,
    Home,
    End,
}

/// Текстовое редактирование TextInput (транзиентное состояние рантайма).
struct TextEdit {
    idx: usize,
    /// Каретка — байтовый индекс в value.
    caret: usize,
    /// Значение на момент входа в редактирование (Change на blur только
    /// при фактическом изменении).
    focus_value: String,
}

pub struct UiRuntime {
    doc: UiDocument,
    view_models: UiViewModelRegistry,
    bindings: Vec<UiCompiledBinding>,
    item_presenters: Vec<UiItemPresenter>,
    pressed_collection: Option<(usize, UiItemId)>,
    template_structure_dirty: bool,
    /// Pre-style author document and dependency-indexed style snapshots.
    style_session: Option<crate::style_runtime::UiStyleSession>,
    fonts: CosmicFonts,
    atlas: Atlas,
    vp: [f32; 2],
    /// Оффсет вьюпорта в физических px таргета (y вниз): раскладка и ввод
    /// локальны, рендер прибавляет его при выводе (RenderFrame.origin).
    /// Хост ставит рект видимой области между панелями редактора в Play —
    /// центр UI совпадает с центром вьюпорта, а не окна.
    origin: [f32; 2],
    laid: Option<LayoutResult>,
    hover: Option<usize>,
    pressed: Option<usize>,
    /// Активный drag Slider'а (индекс элемента) — движение мыши пишет value.
    drag: Option<usize>,
    /// Фокус клавиатурной навигации (Этап 4.4) — индекс кнопки; мышь его
    /// снимает (движение указателя) — hover важнее фокуса.
    focus: Option<usize>,
    /// Текстовое редактирование (TextInput): пока Some — символы и
    /// редактирующие клавиши идут в поле, а не в навигацию.
    edit: Option<TextEdit>,
    /// Часы рантайма (блинк каретки); двигает хост через advance_time.
    time: f32,
    /// Последняя позиция указателя (px, y вниз) — подсветка вкладок Tabs
    /// под курсором. (−1, −1) — указатель вне UI.
    pointer: [f32; 2],
    events: Vec<UiEvent>,
    /// Играющие UI-анимации (Этап 4.3): индекс в doc.animations + время.
    active_anims: Vec<ActiveAnim>,
    /// Повторяющиеся диагностические предупреждения — один раз.
    warned: HashMap<&'static str, bool>,
    /// Кадр изменился с прошлого bake (Этап 4.11): мутации (свойства,
    /// ввод, анимации, invalidate) ставят; bake сбрасывает. Пасс при
    /// changed=false пропускает upload и Clear.
    dirty: bool,
    /// Tooltip (волна виджетов): (элемент, момент смены hover/фокуса на
    /// него) — показ после Tooltip::delay_ms игрового времени (time).
    tip: Option<(usize, f32)>,
    /// Тултип нарисован в прошлом кадре: переход видимости ставит dirty
    /// (иначе damage-skip пропустит кадр его появления/гасения).
    tip_visible: bool,
    /// Кастомные easing-кривые (волна 2): rel-путь .gecv → LUT
    /// EASE_LUT_N сэмплов 0..1→0..1. Отдаёт хост (app грузит ассеты).
    ease_curves: HashMap<String, std::rc::Rc<[f32; Self::EASE_LUT_N]>>,
    /// Фейд смены сцены (11-20): цвет полноэкранного квада поверх всего
    /// (вкл. тултип). Alpha 0 — выкл. Пишет хост (World.scene_fade),
    /// альфа меняется каждый кадр фейда — set_fade ставит dirty.
    fade: [f32; 4],
}

#[derive(Clone, Copy)]
struct ActiveAnim {
    anim: usize,
    time: f32,
}

impl UiRuntime {
    /// Размер атласа по умолчанию (сторона квадрата, px).
    pub const ATLAS_SIZE: u32 = 2048;
    /// Число сэмплов LUT кастомных easing-кривых (волна 2, паритет
    /// CURVE_LUT_SAMPLES частиц на стороне app).
    pub const EASE_LUT_N: usize = 256;

    pub fn new(doc: UiDocument, fonts: CosmicFonts) -> Self {
        Self {
            doc,
            view_models: UiViewModelRegistry::default(),
            bindings: Vec::new(),
            item_presenters: Vec::new(),
            pressed_collection: None,
            template_structure_dirty: false,
            style_session: None,
            fonts,
            atlas: Atlas::new(Self::ATLAS_SIZE),
            vp: [0.0; 2],
            origin: [0.0; 2],
            laid: None,
            hover: None,
            pressed: None,
            drag: None,
            focus: None,
            edit: None,
            time: 0.0,
            pointer: [-1.0, -1.0],
            events: Vec::new(),
            active_anims: Vec::new(),
            warned: HashMap::new(),
            dirty: true,
            tip: None,
            tip_visible: false,
            ease_curves: HashMap::new(),
            fade: [0.0; 4],
        }
    }

    /// Фейд смены сцены (11-20): текущий цвет полноэкранного квада.
    pub fn fade(&self) -> [f32; 4] {
        self.fade
    }

    /// Фейд смены сцены (11-20): цвет квада поверх всего (alpha 0 — выкл).
    /// Кадр фейда меняет альфу — dirty на каждом изменении (damage-skip
    /// иначе пропустил бы кадр).
    pub fn set_fade(&mut self, color: [f32; 4]) {
        if self.fade != color {
            self.fade = color;
            self.dirty = true;
        }
    }

    /// Отдать рантайму LUT кастомной easing-кривой (волна 2): `asset` —
    /// rel-путь .gecv, совпадает со значением `AnimEase::Curve { asset }`.
    pub fn set_ease_curve(&mut self, asset: &str, lut: [f32; Self::EASE_LUT_N]) {
        self.ease_curves
            .insert(asset.to_string(), std::rc::Rc::new(lut));
    }

    pub fn doc(&self) -> &UiDocument {
        &self.doc
    }

    // Rows belong to the presenter. Persisting them alongside collection data
    // would mount the same ItemId twice on the next load.
    fn strip_presenter_rows(&self, document: &mut UiDocument) {
        document.elements.retain(|element| {
            !self.item_presenters.iter().any(|presenter| {
                let Some((slot, _)) = element
                    .name
                    .strip_prefix(presenter.host_name())
                    .and_then(|suffix| suffix.strip_prefix('/'))
                    .and_then(|suffix| suffix.split_once('/'))
                else {
                    return false;
                };
                slot.strip_prefix('@')
                    .or_else(|| slot.strip_prefix("__virtual_pool__"))
                    .is_some_and(|id| id.parse::<u64>().is_ok())
            })
        });
    }

    pub fn persistent_document(&self) -> UiDocument {
        let mut document = self.doc.clone();
        self.strip_presenter_rows(&mut document);
        document
    }

    pub fn restore_document(&mut self, mut document: UiDocument) {
        // Older saves included materialized rows and hidden pool entries.
        self.strip_presenter_rows(&mut document);
        for presenter in &mut self.item_presenters {
            presenter.reset_instances();
        }
        self.doc = document;
        self.invalidate_template_structure();
    }

    /// Structural template changes shift indices used by input/focus state.
    /// Reset only on insert/remove; ordinary item updates retain interaction.
    pub(crate) fn invalidate_template_resources(&mut self) {
        self.template_structure_dirty = true;
    }

    pub(crate) fn invalidate_template_structure(&mut self) {
        self.template_structure_dirty = true;
        self.hover = None;
        self.pressed = None;
        self.drag = None;
        self.focus = None;
        self.edit = None;
        self.pressed_collection = None;
        self.invalidate();
    }

    pub fn install_item_presenter(&mut self, presenter: UiItemPresenter) -> Result<(), String> {
        let host = self
            .doc
            .find(presenter.host_name())
            .ok_or_else(|| format!("item template host '{}' not found", presenter.host_name()))?;
        if presenter.is_native_view()
            && !self.doc.elements[host]
                .components
                .iter()
                .any(|component| matches!(component, Component::ScrollView(_)))
        {
            self.doc.elements[host]
                .components
                .push(Component::ScrollView(ScrollView::default()));
            self.invalidate();
        }
        if self
            .item_presenters
            .iter()
            .any(|existing| existing.host_name() == presenter.host_name())
        {
            return Err(format!(
                "duplicate item presenter '{}'",
                presenter.host_name()
            ));
        }
        self.item_presenters.push(presenter);
        Ok(())
    }

    /// Called by the asset host only *after* loading resources for updated
    /// templates. Scroll/key handlers can recycle widgets earlier in the frame.
    pub fn take_template_resources_dirty(&mut self) -> bool {
        std::mem::take(&mut self.template_structure_dirty)
    }

    pub fn sync_item_templates(&mut self) -> (Vec<String>, bool) {
        let mut errors = Vec::new();
        for presenter in &self.item_presenters {
            let Some(key_field) = presenter.key_field() else {
                continue;
            };
            if let Some(model) = self.view_models.instance_mut(presenter.owner()) {
                if let Err(error) = model.set_collection_key_field(presenter.property(), key_field)
                {
                    errors.push(format!("{}: {error}", presenter.host_name()));
                }
            }
        }
        let selection_may_change = self.item_presenters.iter().any(|presenter| {
            if !presenter.is_native_view() {
                return false;
            }
            let Some(collection) = self
                .view_models
                .instance(presenter.owner())
                .and_then(|model| model.collection(presenter.property()))
            else {
                return false;
            };
            let Some(since) = presenter.synced_revision() else {
                return true;
            };
            match collection.changes_since(since) {
                Some(changes) => changes.iter().any(|delta| {
                    matches!(
                        &delta.change,
                        UiCollectionChange::Remove { .. } | UiCollectionChange::Reset
                    )
                }),
                None => true, // dropped journal history: reconcile selected IDs
            }
        });
        let focused_name = self
            .focus
            .and_then(|index| self.doc.elements.get(index))
            .map(|element| element.name.clone());
        let models = std::mem::take(&mut self.view_models);
        let mut presenters = std::mem::take(&mut self.item_presenters);
        for presenter in &mut presenters {
            if let Some(collection) = models
                .instance(presenter.owner())
                .and_then(|model| model.collection(presenter.property()))
            {
                if let Err(error) = presenter.sync(self, collection) {
                    errors.push(error);
                }
            }
        }
        self.view_models = models;
        self.item_presenters = presenters;
        if self.template_structure_dirty {
            self.focus = focused_name.and_then(|name| self.doc.find(&name));
        }
        if selection_may_change {
            self.prune_collection_selection();
        }
        (errors, self.template_structure_dirty)
    }

    fn prune_collection_selection(&mut self) {
        let mut valid = Vec::new();
        for presenter in &self.item_presenters {
            if !presenter.is_native_view() {
                continue;
            }
            let keys = self
                .view_models
                .instance(presenter.owner())
                .and_then(|model| model.collection(presenter.property()))
                .map(|collection| {
                    collection
                        .items()
                        .iter()
                        .map(|item| item.id.0)
                        .collect::<HashSet<_>>()
                });
            if let Some(keys) = keys {
                valid.push((presenter.host_name().to_owned(), keys));
            }
        }
        for (host, keys) in valid {
            let Some(index) = self.doc.find(&host) else {
                continue;
            };
            let mut changed = false;
            for component in &mut self.doc.elements[index].components {
                let config = match component {
                    Component::ListView(list) => &mut list.collection,
                    Component::GridView(grid) => &mut grid.collection,
                    _ => continue,
                };
                let before = config.selected_keys.len();
                config.selected_keys.retain(|key| keys.contains(key));
                changed |= before != config.selected_keys.len();
            }
            if changed {
                self.dirty = true;
            }
        }
    }

    pub fn item_context_for_path(&self, path: &str) -> Option<UiItemDataContext> {
        self.item_presenters
            .iter()
            .find_map(|presenter| presenter.context_for_path(path))
    }

    pub fn item_context_for_event(&self, event: &UiEvent) -> Option<UiItemDataContext> {
        if let Some(context) = self.item_context_for_path(&event.path) {
            return Some(context);
        }
        let id = UiItemId(event.value.as_deref()?.parse().ok()?);
        self.item_presenters
            .iter()
            .find(|presenter| {
                presenter.is_native_view()
                    && presenter.host_name() == event.path
                    && presenter.root_for(id).is_some()
            })
            .map(|presenter| UiItemDataContext {
                owner: presenter.owner(),
                collection: presenter.property().to_string(),
                item_key: id,
            })
    }

    /// Observe the bounded widget working set, including pooled subtrees.
    pub fn virtualization_stats(&self, host: &str) -> Option<UiVirtualizationStats> {
        let presenter = self
            .item_presenters
            .iter()
            .find(|presenter| presenter.is_native_view() && presenter.host_name() == host)?;
        let total_items = self
            .view_models
            .instance(presenter.owner())
            .and_then(|model| model.collection(presenter.property()))
            .map(|collection| collection.len())
            .unwrap_or(0);
        Some(UiVirtualizationStats {
            total_items,
            materialized_items: presenter.instance_count(),
            pooled_items: presenter.pool_size(),
            visible_range: presenter.visible_range(),
        })
    }

    pub fn view_models(&self) -> &UiViewModelRegistry {
        &self.view_models
    }

    pub fn view_models_mut(&mut self) -> &mut UiViewModelRegistry {
        &mut self.view_models
    }

    fn collection_hit(&self, point: [f32; 2]) -> Option<(usize, UiItemId)> {
        let laid = self.laid.as_ref()?;
        for (pi, presenter) in self.item_presenters.iter().enumerate().rev() {
            if !presenter.is_native_view() {
                continue;
            }
            let Some(host_idx) = self.doc.find(presenter.host_name()) else {
                continue;
            };
            if !self.doc.elements[host_idx].visible
                || !self.input_enabled(host_idx)
                || !laid.rects[host_idx].rect.contains(point)
            {
                continue;
            }
            for (id, root) in presenter.roots() {
                let Some(idx) = self.doc.find(root) else {
                    continue;
                };
                if laid.rects[idx].rect.contains(point) && self.clip_chain_allows(laid, idx, point)
                {
                    return Some((pi, id));
                }
            }
        }
        None
    }

    fn collection_config_mut(&mut self, pi: usize) -> Option<(usize, &mut CollectionView)> {
        let host = self.item_presenters.get(pi)?.host_name().to_owned();
        let index = self.doc.find(&host)?;
        let config = self.doc.elements[index]
            .components
            .iter_mut()
            .find_map(|component| match component {
                Component::ListView(view) => Some(&mut view.collection),
                Component::GridView(view) => Some(&mut view.collection),
                _ => None,
            })?;
        Some((index, config))
    }

    /// Select a stable item key; state is retained in the native widget.
    fn select_collection_item(&mut self, pi: usize, id: UiItemId) -> bool {
        let Some(presenter) = self.item_presenters.get(pi) else {
            return false;
        };
        let owner = presenter.owner();
        let source = presenter.property().to_string();
        let Some(index) = self
            .view_models
            .instance(owner)
            .and_then(|vm| vm.collection(&source))
            .and_then(|collection| collection.index_of(id))
        else {
            return false;
        };
        let Some((host, config)) = self.collection_config_mut(pi) else {
            return false;
        };
        if config.selection_mode == CollectionSelectionMode::None {
            return false;
        }
        let changed = match config.selection_mode {
            CollectionSelectionMode::None => false,
            CollectionSelectionMode::Single => {
                let selected = vec![id.0];
                if config.selected_keys == selected {
                    false
                } else {
                    config.selected_keys = selected;
                    true
                }
            }
            CollectionSelectionMode::Multiple => {
                if let Some(position) = config.selected_keys.iter().position(|key| *key == id.0) {
                    config.selected_keys.remove(position);
                } else {
                    config.selected_keys.push(id.0);
                }
                true
            }
        };
        self.focus = Some(host);
        if changed {
            self.dirty = true;
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path: self.doc.elements[host].name.clone(),
                value: Some(id.0.to_string()),
                index: u32::try_from(index).ok(),
            });
        }
        self.scroll_collection_item_into_view(pi, id);
        changed
    }

    fn scroll_collection_item_into_view(&mut self, pi: usize, id: UiItemId) {
        self.ensure_layout();
        let Some(presenter) = self.item_presenters.get(pi) else {
            return;
        };
        let Some(host) = self.doc.find(presenter.host_name()) else {
            return;
        };
        let Some(index) = self
            .view_models
            .instance(presenter.owner())
            .and_then(|model| model.collection(presenter.property()))
            .and_then(|collection| collection.index_of(id))
        else {
            return;
        };
        let Some(laid) = &self.laid else {
            return;
        };
        let viewport = laid.rects[host].rect;
        let columns = presenter.column_count(viewport.w);
        // Off-screen selected items have no widget yet. Use index geometry
        // rather than looking for a non-existent instantiated row.
        let offsets = presenter.item_offsets(index, columns, viewport.w);
        let width = offsets[2] - offsets[0];
        let height = offsets[3] - offsets[1];
        let (min_x, min_y, max_x, max_y) = (
            offsets[0],
            offsets[1],
            offsets[0] + width,
            offsets[1] + height,
        );
        let max_scroll_x = (laid.rects[host].content[0] - viewport.w).max(0.0);
        let max_scroll_y = (laid.rects[host].content[1] - viewport.h).max(0.0);
        let Some(Component::ScrollView(scroll)) = self.doc.elements[host]
            .components
            .iter_mut()
            .find(|component| matches!(component, Component::ScrollView(_)))
        else {
            return;
        };
        let prior = [scroll.scroll_x, scroll.scroll_y];
        let new_x = if min_x < prior[0] {
            min_x
        } else if max_x > prior[0] + viewport.w {
            max_x - viewport.w
        } else {
            prior[0]
        };
        let new_y = if min_y < prior[1] {
            min_y
        } else if max_y > prior[1] + viewport.h {
            max_y - viewport.h
        } else {
            prior[1]
        };
        scroll.scroll_x = new_x.clamp(0.0, max_scroll_x);
        scroll.scroll_y = new_y.clamp(0.0, max_scroll_y);
        if prior != [scroll.scroll_x, scroll.scroll_y] {
            self.invalidate();
            let _ = self.sync_item_templates();
        }
    }

    fn collection_navigation(&mut self, key: UiNavKey) -> bool {
        let Some(host) = self.focus else {
            return false;
        };
        let Some(pi) = self.item_presenters.iter().position(|presenter| {
            presenter.is_native_view() && self.doc.find(presenter.host_name()) == Some(host)
        }) else {
            return false;
        };
        let presenter = &self.item_presenters[pi];
        let Some(collection) = self
            .view_models
            .instance(presenter.owner())
            .and_then(|vm| vm.collection(presenter.property()))
        else {
            return false;
        };
        let size = collection.len();
        if size == 0 {
            return false;
        }
        let view = &self.doc.elements[host];
        let selected = view
            .components
            .iter()
            .find_map(|component| match component {
                Component::ListView(list) => list.collection.selected_keys.last().copied(),
                Component::GridView(grid) => grid.collection.selected_keys.last().copied(),
                _ => None,
            });
        let from = selected.and_then(|id| collection.index_of(UiItemId(id)));
        let columns = view
            .components
            .iter()
            .find_map(|component| match component {
                Component::GridView(_) => {
                    let w = self
                        .laid
                        .as_ref()
                        .map(|laid| laid.rects[host].rect.w)
                        .unwrap_or(0.0);
                    UiCollectionLayout::from_element(view).map(|(_, layout)| layout.column_count(w))
                }
                _ => None,
            })
            .unwrap_or(1);
        let destination = match key {
            UiNavKey::Home => 0,
            UiNavKey::End => size - 1,
            UiNavKey::ArrowDown => from.map(|i| (i + columns).min(size - 1)).unwrap_or(0),
            UiNavKey::ArrowUp => from.map(|i| i.saturating_sub(columns)).unwrap_or(0),
            UiNavKey::ArrowRight if columns > 1 => from.map(|i| (i + 1).min(size - 1)).unwrap_or(0),
            UiNavKey::ArrowLeft if columns > 1 => from.map(|i| i.saturating_sub(1)).unwrap_or(0),
            UiNavKey::Enter | UiNavKey::Space => {
                if let Some(id) = selected {
                    self.events.push(UiEvent {
                        kind: UiEventKind::Click,
                        path: self.doc.elements[host].name.clone(),
                        value: Some(id.to_string()),
                        index: from.and_then(|index| u32::try_from(index).ok()),
                    });
                }
                return true;
            }
            _ => return false,
        };
        let id = collection.items()[destination].id;
        self.select_collection_item(pi, id);
        true
    }

    fn selected_collection_roots(&self) -> HashSet<String> {
        let mut selected = HashSet::new();
        for presenter in &self.item_presenters {
            if !presenter.is_native_view() {
                continue;
            }
            let Some(host) = self.doc.find(presenter.host_name()) else {
                continue;
            };
            for component in &self.doc.elements[host].components {
                let keys = match component {
                    Component::ListView(list) => &list.collection.selected_keys,
                    Component::GridView(grid) => &grid.collection.selected_keys,
                    _ => continue,
                };
                for key in keys {
                    if let Some(root) = presenter.root_for(UiItemId(*key)) {
                        selected.insert(root.to_string());
                    }
                }
            }
        }
        selected
    }

    /// Compile property paths once on UI rebuild, never on a per-frame binding tick.
    pub fn install_binding(&mut self, spec: UiBindingSpec) -> Result<(), String> {
        let target = self.get_property(&spec.path)?;
        self.bindings
            .push(UiCompiledBinding::compile(spec, target)?);
        Ok(())
    }

    /// Apply only properties whose ViewModel revisions changed. A single source
    /// may target many controls; each binding tracks its own revision.
    pub fn sync_view_model_bindings(&mut self) -> Vec<String> {
        let mut errors = Vec::new();
        for index in 0..self.bindings.len() {
            let b = &self.bindings[index];
            let Some(generation) = self.view_models.generation(b.spec.owner) else {
                continue;
            };
            if b.spec.mode == crate::UiBindingMode::OneTime
                && b.last_generation == Some(generation)
                && b.last_version.is_some()
            {
                continue;
            }
            // An active TextInput owns its edit buffer until commit/blur.
            // Do not replace partial numeric input ("1.") with normalized
            // model text ("1") while the user is still typing.
            if b.spec.mode == crate::UiBindingMode::TwoWay
                && self
                    .edit
                    .as_ref()
                    .is_some_and(|edit| self.doc.elements[edit.idx].name == b.element)
            {
                continue;
            }
            let Some(vm) = self.view_models.instance(b.spec.owner) else {
                continue;
            };
            let Some(source) = vm.get(&b.spec.source) else {
                continue;
            };
            let version = vm.property_version(&b.spec.source).unwrap_or(0);
            if b.last_generation == Some(generation) && b.last_version == Some(version) {
                continue;
            }
            let source = source.clone();
            let path = b.spec.path.clone();
            let target = b.target.clone();
            let new_value = match source.to_ui(&target) {
                Ok(value) => value,
                Err(err) => {
                    errors.push(format!("{path}: {err}"));
                    continue;
                }
            };
            let result = if self.get_property(&path).as_ref() == Ok(&new_value) {
                Ok(())
            } else {
                self.set_property(&path, new_value)
            };
            if let Err(err) = result {
                errors.push(format!("{path}: {err}"));
            } else {
                self.bindings[index].last_generation = Some(generation);
                self.bindings[index].last_version = Some(version);
            }
        }
        errors
    }

    fn wants_binding_input(&self, element: &str) -> bool {
        self.bindings.iter().any(|binding| {
            binding.element == element
                && binding.spec.mode == crate::UiBindingMode::TwoWay
                && binding.spec.trigger == crate::UiBindingTrigger::PropertyChanged
        })
    }

    fn wants_binding_blur(&self, element: &str) -> bool {
        self.bindings.iter().any(|binding| {
            binding.element == element
                && binding.spec.mode == crate::UiBindingMode::TwoWay
                && binding.spec.trigger == crate::UiBindingTrigger::OnFocusLost
        })
    }

    /// Reassert the authoritative model after a failed reverse write.
    pub fn restore_binding_event(&mut self, path: &str) -> Vec<String> {
        for binding in &mut self.bindings {
            if binding.element == path && binding.spec.mode == crate::UiBindingMode::TwoWay {
                binding.last_generation = None;
                binding.last_version = None;
            }
        }
        self.sync_view_model_bindings()
    }

    /// Read live widget values using the compiled property paths. The World
    /// validates and commits these writes to Behavior *before* feeding them
    /// back into the ViewModel; failed writes do not corrupt authoritative state.
    pub fn binding_writes_for_event(&self, event: &UiEvent) -> Vec<Result<UiBindingWrite, String>> {
        self.bindings
            .iter()
            .filter(|binding| binding.accepts_event(event.kind, &event.path))
            .map(|binding| {
                let spec = &binding.spec;
                let vm = self
                    .view_models
                    .instance(spec.owner)
                    .ok_or_else(|| format!("no ViewModel for entity {}", spec.owner))?;
                let source_type = vm
                    .schema()
                    .properties
                    .get(&spec.source)
                    .ok_or_else(|| format!("unknown ViewModel property '{}'", spec.source))?
                    .ty;
                let value = self.get_property(&spec.path)?;
                let value = binding.convert_input(value, source_type)?;
                Ok(UiBindingWrite {
                    owner: spec.owner,
                    source: spec.source.clone(),
                    value,
                })
            })
            .collect()
    }

    /// Retain the authoring UI for non-destructive theme switching and hot reload.
    pub fn install_style_session(&mut self, session: crate::UiStyleSession) {
        self.style_session = Some(session);
    }

    pub fn style_theme(&self) -> Option<&str> {
        self.style_session.as_ref().map(|session| session.theme())
    }

    pub fn set_style_theme(&mut self, name: &str) -> Result<crate::UiStyleUpdate, String> {
        let Some(mut session) = self.style_session.take() else {
            return Err("UI style runtime is not initialized".into());
        };
        let report = session.set_theme(&mut self.doc, name);
        self.style_session = Some(session);
        if let Ok(ref update) = report {
            self.apply_style_damage(update);
        }
        report
    }

    pub fn reload_style_sheet(
        &mut self,
        rel: &str,
        sheet: crate::UiStyleSheet,
    ) -> Result<crate::UiStyleUpdate, String> {
        let Some(mut session) = self.style_session.take() else {
            return Err("UI style runtime is not initialized".into());
        };
        let report = session.reload_sheet(&mut self.doc, rel, sheet);
        self.style_session = Some(session);
        if let Ok(ref update) = report {
            self.apply_style_damage(update);
        }
        report
    }

    pub fn uses_style_sheet(&self, rel: &str) -> bool {
        self.style_session
            .as_ref()
            .is_some_and(|session| session.uses_sheet(rel))
    }

    fn apply_style_damage(&mut self, update: &crate::UiStyleUpdate) {
        if update.changed_properties > 0 {
            self.dirty = true;
            if update.layout_changed {
                self.laid = None;
            }
        }
    }

    /// Мутабельный доступ к документу (панель-дизайнер). После правок
    /// зови [`Self::invalidate`], иначе раскладка останется старой.
    pub fn doc_mut(&mut self) -> &mut UiDocument {
        &mut self.doc
    }

    /// Сброс раскладки (после правок документа в обход set_property).
    pub fn invalidate(&mut self) {
        self.laid = None;
        self.dirty = true;
    }

    /// Rect элемента после раскладки (None — нет/не раскладывался).
    pub fn layout_rect(&mut self, idx: usize) -> Option<UiRect> {
        self.ensure_layout();
        self.laid.as_ref()?.rects.get(idx).map(|l| l.rect)
    }

    /// Reveal a direct child of a vertically scrollable panel after navigation.
    pub fn scroll_child_into_view(&mut self, name: &str) {
        let Some(child) = self.doc.find(name) else {
            return;
        };
        let Some(parent) = self.doc.elements[child]
            .parent
            .as_deref()
            .and_then(|p| self.doc.find(p))
        else {
            return;
        };
        self.ensure_layout();
        let Some(layout) = &self.laid else { return };
        let view = layout.rects[parent];
        let rect = layout.rects[child].rect;
        let delta = if rect.y < view.rect.y {
            rect.y - view.rect.y
        } else {
            (rect.y + rect.h - view.rect.y - view.rect.h).max(0.0)
        };
        if delta == 0.0 {
            return;
        }
        for component in &mut self.doc.elements[parent].components {
            if let Component::ScrollView(scroll) = component {
                scroll.scroll_y =
                    (scroll.scroll_y + delta).clamp(0.0, (view.content[1] - view.rect.h).max(0.0));
                self.invalidate();
                return;
            }
        }
    }

    /// Full virtual scroll extent, independent of materialized children.
    /// Clamps scroll after collection shrink/viewport resize.
    pub(crate) fn set_virtual_collection_extent(
        &mut self,
        host: &str,
        content: [f32; 2],
    ) -> Option<[f32; 2]> {
        let index = self.doc.find(host)?;
        let rect = self.layout_rect(index)?;
        let scroll = self.doc.elements[index]
            .components
            .iter_mut()
            .find_map(|component| match component {
                Component::ScrollView(scroll) => Some(scroll),
                _ => None,
            })?;
        let limit_x = (content[0] - rect.w).max(0.0);
        let limit_y = (content[1] - rect.h).max(0.0);
        let changed = scroll.virtual_content != content
            || scroll.scroll_x > limit_x
            || scroll.scroll_y > limit_y;
        scroll.virtual_content = content;
        scroll.scroll_x = scroll.scroll_x.clamp(0.0, limit_x);
        scroll.scroll_y = scroll.scroll_y.clamp(0.0, limit_y);
        let offset = [scroll.scroll_x, scroll.scroll_y];
        if changed {
            self.invalidate();
        }
        Some(offset)
    }

    /// Верхний видимый элемент под точкой (любой, не только Button) —
    /// выделение в дизайнере. z = порядок в векторе (поздние выше).
    pub fn element_at(&mut self, p: [f32; 2]) -> Option<usize> {
        self.ensure_layout();
        let laid = self.laid.as_ref()?;
        for i in (0..self.doc.elements.len()).rev() {
            let e = &self.doc.elements[i];
            if !e.visible || !laid.rects[i].rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    /// Элементы, целиком лежащие в прямоугольнике (дизайн-координаты) —
    /// rubber-band выделение дизайнера. Скрытые пропускаются; порядок —
    /// как в документе (корневые раньше потомков).
    pub fn elements_in_rect(&mut self, rect: UiRect) -> Vec<String> {
        self.ensure_layout();
        let Some(laid) = self.laid.as_ref() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for i in 0..self.doc.elements.len() {
            if !self.doc.elements[i].visible {
                continue;
            }
            let r = laid.rects[i].rect;
            if r.x >= rect.x
                && r.y >= rect.y
                && r.x + r.w <= rect.x + rect.w
                && r.y + r.h <= rect.y + rect.h
            {
                out.push(self.doc.elements[i].name.clone());
            }
        }
        out
    }

    pub fn fonts_mut(&mut self) -> &mut CosmicFonts {
        &mut self.fonts
    }

    /// Атлас (CPU-образ — растеризатор канваса дизайнера).
    pub fn atlas(&self) -> &Atlas {
        &self.atlas
    }

    /// Мутабельный доступ к атласу: app грузит картинки Image/NineSlice
    /// (Этап 4.7) после rebuild_ui.
    pub fn atlas_mut(&mut self) -> &mut Atlas {
        &mut self.atlas
    }

    pub fn set_viewport(&mut self, vp: [f32; 2]) {
        if self.vp != vp {
            self.vp = vp;
            self.laid = None;
            self.dirty = true;
            // Width-responsive GridView adjusts columns even if no data changed.
            if !self.item_presenters.is_empty() {
                let _ = self.sync_item_templates();
            }
        }
    }

    /// Оффсет вьюпорта в физических px таргета (y вниз). Локальная
    /// раскладка не меняется (dirty не нужен для лейаута), но кадр обязан
    /// перерисоваться: пасс выводит по frame.origin — при changed=false
    /// таргет хранит прошлый кадр на старом месте.
    pub fn set_origin(&mut self, o: [f32; 2]) {
        if self.origin != o {
            self.origin = o;
            self.dirty = true;
        }
    }

    /// Текущий оффсет (для хоста — сводить координаты локально).
    pub fn origin(&self) -> [f32; 2] {
        self.origin
    }

    /// Оконные координаты → локальные (минус оффсет).
    fn to_local(&self, x: f32, y: f32) -> [f32; 2] {
        [x - self.origin[0], y - self.origin[1]]
    }

    /// Ввод: движение указателя. Координаты — px, y вниз (оконные);
    /// сводятся в локальные минус оффсет вьюпорта.
    pub fn on_mouse_move(&mut self, x: f32, y: f32) {
        let [x, y] = self.to_local(x, y);
        self.dirty = true;
        self.pointer = [x, y];
        self.ensure_layout();
        if let Some(i) = self.drag {
            self.drag_to(i, x, y);
        }
        let hit = self.hit([x, y]);
        if hit != self.hover {
            self.hover = hit;
            // Мышь важнее клавиатурного фокуса: указатель ушёл с кнопки —
            // фокус снимается (иначе две кнопки подсвечены).
            if hit.is_some() {
                self.focus = None;
            }
            if let Some(i) = hit {
                self.events.push(UiEvent {
                    kind: UiEventKind::Hover,
                    path: self.doc.elements[i].name.clone(),
                    value: None,

                    index: None,
                });
            }
        }
    }

    /// Ввод: кнопка мыши (button 0 = ЛКМ; остальные Этап 1 игнорирует).
    /// Координаты оконные — сводятся в локальные минус оффсет.
    pub fn on_mouse_button(&mut self, button: u8, down: bool, x: f32, y: f32) {
        let [x, y] = self.to_local(x, y);
        self.dirty = true;
        if button != 0 {
            return;
        }
        self.ensure_layout();
        if down {
            self.pressed_collection = self.collection_hit([x, y]);
            self.pressed = self.hit([x, y]);
            // TextInput: клик по полю начинает/продолжает редактирование
            // (каретка под x), клик мимо — коммит+blur.
            if let Some(i) = self.pressed {
                if has_text_input(&self.doc.elements[i]) {
                    self.begin_edit(i, x);
                } else if self.edit.as_ref().is_some_and(|e| e.idx != i) {
                    self.blur_edit(true);
                }
            } else if self.edit.is_some() {
                self.blur_edit(true);
            }
            // Dropdown: клик вне открытого списка закрывает его без выбора.
            let hit = self.pressed;
            for idx in 0..self.doc.elements.len() {
                let open = self.doc.elements[idx]
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::Dropdown(d) if d.open));
                if open && hit != Some(idx) {
                    if let Some(Component::Dropdown(d)) = self.doc.elements[idx]
                        .components
                        .iter_mut()
                        .find(|c| matches!(c, Component::Dropdown(_)))
                    {
                        d.open = false;
                    }
                    self.dirty = true;
                }
            }
            // Slider/ScrollBar захватывают drag: value следует за указателем
            // уже с нажатия (клик по треку прыгает к курсору).
            if let Some(i) = self.pressed {
                if has_slider(&self.doc.elements[i]) || has_scrollbar(&self.doc.elements[i]) {
                    self.drag = Some(i);
                    self.drag_to(i, x, y);
                }
            }
        } else {
            if let Some(i) = self.drag.take() {
                self.drag_to(i, x, y);
                if let Some(v) = slider_value_string(&self.doc.elements[i]) {
                    self.events.push(UiEvent {
                        kind: UiEventKind::Change,
                        path: self.doc.elements[i].name.clone(),
                        value: Some(v),

                        index: None,
                    });
                }
                if let Some(v) = scrollbar_value_string(&self.doc.elements[i]) {
                    self.events.push(UiEvent {
                        kind: UiEventKind::Change,
                        path: self.doc.elements[i].name.clone(),
                        value: Some(v),

                        index: None,
                    });
                }
            }
            let released_on = self.hit([x, y]);
            let released_collection = self.collection_hit([x, y]);
            if let Some((presenter, id)) = self.pressed_collection.take() {
                if released_collection == Some((presenter, id)) && !self.edit.is_some() {
                    self.select_collection_item(presenter, id);
                }
            }
            if released_on.is_some() && released_on == self.pressed {
                let i = released_on.unwrap();
                // Виджеты тоглятся до Click: Change уходит раньше клика.
                self.toggle_checkbox(i);
                self.check_radio(i);
                self.activate_tab(i, x);
                self.click_dropdown(i, y);
                let collection_value = if self.doc.elements[i]
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::ListView(_) | Component::GridView(_)))
                {
                    released_collection.and_then(|(pi, id)| {
                        (self.item_presenters[pi].host_name() == self.doc.elements[i].name)
                            .then_some(id.0.to_string())
                    })
                } else {
                    None
                };
                self.events.push(UiEvent {
                    kind: UiEventKind::Click,
                    path: self.doc.elements[i].name.clone(),
                    value: collection_value.or_else(|| click_label(&self.doc.elements[i])),
                    index: released_collection.and_then(|(pi, id)| {
                        let presenter = &self.item_presenters[pi];
                        self.view_models
                            .instance(presenter.owner())
                            .and_then(|vm| vm.collection(presenter.property()))
                            .and_then(|collection| collection.index_of(id))
                            .and_then(|index| u32::try_from(index).ok())
                    }),
                });
            }
            self.pressed = None;
        }
    }

    /// Начать (или продолжить) редактирование TextInput: фокус + каретка
    /// под x. Повторный клик по тому же полю только двигает каретку.
    fn begin_edit(&mut self, i: usize, x: f32) {
        self.focus = Some(i);
        let caret = self.caret_from_x(i, x);
        if self.edit.as_ref().is_some_and(|e| e.idx == i) {
            if let Some(e) = self.edit.as_mut() {
                e.caret = caret;
            }
        } else {
            let focus_value = self.doc.elements[i]
                .components
                .iter()
                .find_map(|c| match c {
                    Component::TextInput(t) => Some(t.value.clone()),
                    _ => None,
                })
                .unwrap_or_default();
            self.edit = Some(TextEdit {
                idx: i,
                caret,
                focus_value,
            });
        }
        self.dirty = true;
    }

    /// Покинуть редактирование. commit — шлём Change, если value изменился
    /// с момента входа (Enter/Tab/клик мимо). Escape — без коммита.
    fn blur_edit(&mut self, commit: bool) {
        let Some(e) = self.edit.take() else {
            return;
        };
        if !commit {
            self.dirty = true;
            return;
        }
        let el = &self.doc.elements[e.idx];
        let value = el
            .components
            .iter()
            .find_map(|c| match c {
                Component::TextInput(t) => Some(t.value.clone()),
                _ => None,
            })
            .unwrap_or_default();
        if value != e.focus_value {
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path: el.name.clone(),
                value: Some(value.clone()),
                index: None,
            });
            if self.wants_binding_blur(&el.name) {
                self.events.push(UiEvent {
                    kind: UiEventKind::FocusLost,
                    path: el.name.clone(),
                    value: Some(value),
                    index: None,
                });
            }
        }
        self.dirty = true;
    }

    /// Каретка (байтовый индекс) по экранному x внутри TextInput: граница
    /// первого глифа, чья середина правее x; мимо всех — конец строки.
    /// Глиф ≈ символ (MVP, кластеры не разбираем).
    fn caret_from_x(&mut self, i: usize, x: f32) -> usize {
        let Some(l) = self.laid.as_ref().and_then(|l| l.rects.get(i)) else {
            return 0;
        };
        let Some(t) = self.doc.elements[i]
            .components
            .iter()
            .find_map(|c| match c {
                Component::TextInput(t) => Some(t),
                _ => None,
            })
        else {
            return 0;
        };
        let layout = self.fonts.layout(&t.font, t.size, &t.value, None);
        let local_x = x - l.rect.x - TEXT_PAD_X;
        for (n, g) in layout.glyphs.iter().enumerate() {
            if g.x + g.w * 0.5 >= local_x {
                return byte_index_of_char(&t.value, n);
            }
        }
        t.value.len()
    }

    /// Тогл CheckBox (мышь/клавиатура): flipped checked + Change.
    fn toggle_checkbox(&mut self, i: usize) {
        let el = &mut self.doc.elements[i];
        let mut fired = false;
        for c in el.components.iter_mut() {
            if let Component::CheckBox(cb) = c {
                cb.checked = !cb.checked;
                fired = true;
            }
        }
        if fired {
            let checked = matches!(
                self.doc.elements[i]
                    .components
                    .iter()
                    .find(|c| matches!(c, Component::CheckBox(_))),
                Some(Component::CheckBox(cb)) if cb.checked
            );
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path: self.doc.elements[i].name.clone(),
                value: Some(checked.to_string()),

                index: None,
            });
        }
    }

    /// Включить RadioButton (мышь/клавиатура): checked=true у всех радио
    /// группы, у прочих той же группы — false. Change «true» — если кнопка
    /// была выключена (повторный клик по включённой — события нет).
    fn check_radio(&mut self, i: usize) {
        let group = self.doc.elements[i]
            .components
            .iter()
            .find_map(|c| match c {
                Component::RadioButton(r) => Some(r.group.clone()),
                _ => None,
            });
        let Some(group) = group else {
            return;
        };
        let target = self.doc.elements[i].name.clone();
        let mut changed = false;
        for e in &mut self.doc.elements {
            for c in e.components.iter_mut() {
                if let Component::RadioButton(r) = c {
                    if r.group == group {
                        let want = e.name == target;
                        if r.checked != want {
                            r.checked = want;
                            changed = true;
                        }
                    }
                }
            }
        }
        if changed {
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path: self.doc.elements[i].name.clone(),
                value: Some("true".into()),

                index: None,
            });
        }
    }

    /// Клик по заголовкам Tabs: вкладка под x становится активной, Change —
    /// её индекс (до Click, Change раньше).
    fn activate_tab(&mut self, i: usize, x: f32) {
        let rect = match self.laid.as_ref().and_then(|l| l.rects.get(i)) {
            Some(l) => l.rect,
            None => return,
        };
        let labels = self.doc.elements[i]
            .components
            .iter()
            .find_map(|c| match c {
                Component::Tabs(t) => Some(t.labels.len()),
                _ => None,
            });
        let Some(n) = labels.filter(|n| *n > 0 && rect.w > 0.0) else {
            return;
        };
        let k = (((x - rect.x) / rect.w) * n as f32).floor() as usize;
        let k = k.min(n - 1);
        let el = &mut self.doc.elements[i];
        if let Some(Component::Tabs(t)) = el
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Tabs(_)))
        {
            if t.active != k {
                t.active = k;
                self.dirty = true;
                self.events.push(UiEvent {
                    kind: UiEventKind::Change,
                    path: el.name.clone(),
                    value: Some(format!("{k}")),

                    index: None,
                });
            }
        }
    }

    /// Клик по Dropdown (на отпускании): закрытый — открывает список;
    /// открытый — выбирает пункт под y (Change с текстом опции) или
    /// закрывает по клику на кнопку.
    fn click_dropdown(&mut self, i: usize, y: f32) {
        let rect = match self.laid.as_ref().and_then(|l| l.rects.get(i)) {
            Some(l) => l.rect,
            None => return,
        };
        let Some(Component::Dropdown(d)) = self.doc.elements[i]
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Dropdown(_)))
        else {
            return;
        };
        if !d.open {
            d.open = true;
            self.dirty = true;
            return;
        }
        let row = ((y - rect.y) / d.row_height.max(1.0)).floor() as isize - 1;
        if row >= 0 && (row as usize) < d.options.len() {
            d.selected = row as usize;
            d.open = false;
            self.dirty = true;
            let value = d.options.get(d.selected).cloned().unwrap_or_default();
            let selected = d.selected as u32;
            let path = self.doc.elements[i].name.clone();
            self.events.push(UiEvent {
                kind: UiEventKind::Change,
                path,
                value: Some(value),
                index: Some(selected),
            });
        } else {
            // Клик по кнопке — закрыть без выбора.
            d.open = false;
            self.dirty = true;
        }
    }

    /// Клавиши по сфокусированному Dropdown: стрелки двигают выбранный
    /// пункт (Change с текстом опции), Enter/Space — открыть/закрыть,
    /// Escape — закрыть. true — съедено (по образцу step_focused_tabs).
    fn step_focused_dropdown(&mut self, key: UiNavKey) -> bool {
        let Some(i) = self.focus else {
            return false;
        };
        let el = &mut self.doc.elements[i];
        let Some(Component::Dropdown(d)) = el
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Dropdown(_)))
        else {
            return false;
        };
        let n = d.options.len();
        if n == 0 {
            return false;
        }
        let dir = match key {
            UiNavKey::ArrowDown => Some(1isize),
            UiNavKey::ArrowUp => Some(-1isize),
            UiNavKey::Enter | UiNavKey::Space => {
                d.open = !d.open;
                self.dirty = true;
                return true;
            }
            _ => None,
        };
        let Some(dir) = dir else {
            return false;
        };
        d.selected = (d.selected as isize + dir).rem_euclid(n as isize) as usize;
        d.open = true;
        let value = d.options.get(d.selected).cloned().unwrap_or_default();
        let selected = d.selected as u32;
        let path = el.name.clone();
        self.dirty = true;
        self.events.push(UiEvent {
            kind: UiEventKind::Change,
            path,
            value: Some(value),
            index: Some(selected),
        });
        true
    }

    /// Есть ли активное текстовое редактирование — хост решает,
    /// маршрутизировать ли редактирующие клавиши и текст в UI.
    pub fn has_text_edit(&self) -> bool {
        self.edit.is_some()
    }

    /// Ввод текста (Ime Commit от хоста): вставка в редактируемый
    /// TextInput на каретке. Однострочный MVP: \n и \r пропускаем.
    /// Возвращает true, если текст съеден полем.
    pub fn on_text_input(&mut self, text: &str) -> bool {
        let Some(e) = self.edit.as_mut() else {
            return false;
        };
        let clean: String = text.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        if clean.is_empty() {
            return true; // событие адресовано полю, просто нечего вставить
        }
        let live_binding = self.bindings.iter().any(|binding| {
            binding.element == self.doc.elements[e.idx].name
                && binding.spec.mode == crate::UiBindingMode::TwoWay
                && binding.spec.trigger == crate::UiBindingTrigger::PropertyChanged
        });
        let el = &mut self.doc.elements[e.idx];
        if let Some(Component::TextInput(t)) = el
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::TextInput(_)))
        {
            let caret = e.caret.min(t.value.len());
            t.value.insert_str(caret, &clean);
            e.caret = caret + clean.len();
            if live_binding {
                self.events.push(UiEvent {
                    kind: UiEventKind::Input,
                    path: el.name.clone(),
                    value: Some(t.value.clone()),
                    index: None,
                });
            }
        }
        self.dirty = true;
        true
    }

    /// Часы рантайма (блинк каретки). Хотя бы один тик в кадр; пока идёт
    /// редактирование — кадр грязный (каретка мигает).
    pub fn advance_time(&mut self, dt: f32) {
        self.time += dt;
        if dt > 0.0 && self.edit.is_some() {
            self.dirty = true;
        }
    }

    /// Стрелки по сфокусированным Tabs: переключают вкладку вместо перехода
    /// фокуса (по образцу nudge_focused_slider). true — съедено.
    fn step_focused_tabs(&mut self, dir: isize) -> bool {
        let Some(i) = self.focus else {
            return false;
        };
        let el = &mut self.doc.elements[i];
        let Some(Component::Tabs(t)) = el
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Tabs(_)))
        else {
            return false;
        };
        let n = t.labels.len();
        if n == 0 {
            return false;
        }
        t.active = (t.active as isize + dir).rem_euclid(n as isize) as usize;
        let k = t.active;
        self.dirty = true;
        self.events.push(UiEvent {
            kind: UiEventKind::Change,
            path: el.name.clone(),
            value: Some(format!("{k}")),

            index: None,
        });
        true
    }

    /// Drag активного ползунка: Slider шагает по x, ScrollBar — по своей оси.
    fn drag_to(&mut self, i: usize, x: f32, y: f32) {
        let before = slider_value_string(&self.doc.elements[i])
            .or_else(|| scrollbar_value_string(&self.doc.elements[i]));
        if has_scrollbar(&self.doc.elements[i]) {
            self.scrollbar_drag_to(i, x, y);
        } else {
            self.slider_drag_to(i, x);
        }
        let after = slider_value_string(&self.doc.elements[i])
            .or_else(|| scrollbar_value_string(&self.doc.elements[i]));
        if after.is_some()
            && after != before
            && self.wants_binding_input(&self.doc.elements[i].name)
        {
            self.events.push(UiEvent {
                kind: UiEventKind::Input,
                path: self.doc.elements[i].name.clone(),
                value: after,
                index: None,
            });
        }
    }

    /// Slider под указателем: value из x с зажимом и квантом step.
    fn slider_drag_to(&mut self, i: usize, x: f32) {
        let rect = match self.laid.as_ref().and_then(|l| l.rects.get(i)) {
            Some(l) => l.rect,
            None => return,
        };
        let el = &mut self.doc.elements[i];
        for c in el.components.iter_mut() {
            if let Component::Slider(s) = c {
                let t = if rect.w > 0.0 {
                    ((x - rect.x) / rect.w).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                s.value = slider_quantize(s, s.min + t * (s.max - s.min));
            }
        }
        self.dirty = true;
    }

    /// ScrollBar под указателем: value из позиции по оси полосы (0..1).
    fn scrollbar_drag_to(&mut self, i: usize, x: f32, y: f32) {
        let rect = match self.laid.as_ref().and_then(|l| l.rects.get(i)) {
            Some(l) => l.rect,
            None => return,
        };
        let el = &mut self.doc.elements[i];
        for c in el.components.iter_mut() {
            if let Component::ScrollBar(sb) = c {
                let t = if sb.vertical {
                    if rect.h > 0.0 {
                        ((y - rect.y) / rect.h).clamp(0.0, 1.0)
                    } else {
                        0.0
                    }
                } else if rect.w > 0.0 {
                    ((x - rect.x) / rect.w).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                sb.value = t;
            }
        }
        self.dirty = true;
    }

    /// Клавиатурный шаг Slider'а под фокусом (стрелки). true — съедено.
    fn nudge_focused_slider(&mut self, dir: f32) -> bool {
        let Some(i) = self.focus else {
            return false;
        };
        let el = &mut self.doc.elements[i];
        let mut done = false;
        for c in el.components.iter_mut() {
            if let Component::Slider(s) = c {
                let (lo, hi) = slider_range(s);
                let dv = if s.step > 0.0 {
                    s.step
                } else {
                    (hi - lo) * 0.01
                };
                s.value = slider_quantize(s, s.value + dir * dv);
                done = true;
            }
        }
        if done {
            if let Some(v) = slider_value_string(&self.doc.elements[i]) {
                self.events.push(UiEvent {
                    kind: UiEventKind::Change,
                    path: self.doc.elements[i].name.clone(),
                    value: Some(v),

                    index: None,
                });
            }
            self.dirty = true;
        }
        done
    }

    /// Стрелки по сфокусированной ScrollBar: шаг 0.1 с Change; шагает только
    /// полоса своей ориентации (vertical — Up/Down, иначе — Left/Right).
    /// true — съедено.
    fn nudge_focused_scrollbar(&mut self, dir: f32, vertical: bool) -> bool {
        let Some(i) = self.focus else {
            return false;
        };
        let el = &mut self.doc.elements[i];
        let mut done = false;
        for c in el.components.iter_mut() {
            if let Component::ScrollBar(sb) = c {
                if sb.vertical != vertical {
                    continue;
                }
                sb.value = (sb.value + dir * 0.1).clamp(0.0, 1.0);
                done = true;
            }
        }
        if done {
            if let Some(v) = scrollbar_value_string(&self.doc.elements[i]) {
                self.events.push(UiEvent {
                    kind: UiEventKind::Change,
                    path: self.doc.elements[i].name.clone(),
                    value: Some(v),

                    index: None,
                });
            }
            self.dirty = true;
        }
        done
    }

    /// Клавиатурная навигация фокусом (Этап 4.4; основа геймпад-навигации):
    /// Tab/стрелки двигают фокус по видимым интерактивным элементам (порядок
    /// вектора = порядок табуляции), Enter/Space активируют (Click; CheckBox
    /// дополнительно тоглится и шлёт Change), стрелки на сфокусированном
    /// Slider'е шагают значение вместо перехода фокуса. Мышь сохраняет
    /// приоритет: движение указателя снимает фокус. При активном
    /// редактировании TextInput клавиши идут в поле (edit_key). Возвращает
    /// true, если клавиша съедена UI.
    pub fn on_key(&mut self, key: UiNavKey) -> bool {
        self.dirty = true;
        self.ensure_layout();
        // Активное редактирование — всё в поле.
        if self.edit.is_some() {
            return self.edit_key(key);
        }
        if self.collection_navigation(key) {
            return true;
        }
        // Фокус на TextInput, редактирование не начато: редактирующая
        // клавиша/пробел начинает его (каретка в конец) и тут же работает.
        if self
            .focus
            .is_some_and(|i| has_text_input(&self.doc.elements[i]))
            && matches!(
                key,
                UiNavKey::ArrowLeft
                    | UiNavKey::ArrowRight
                    | UiNavKey::Backspace
                    | UiNavKey::Delete
                    | UiNavKey::Home
                    | UiNavKey::End
                    | UiNavKey::Space
            )
        {
            if let Some(i) = self.focus {
                self.begin_edit(i, f32::MAX); // x мимо всех глифов — конец
            }
            return self.edit_key(key);
        }
        match key {
            UiNavKey::Tab => {
                self.move_focus(1);
                true
            }
            UiNavKey::BackTab => {
                self.move_focus(-1);
                true
            }
            UiNavKey::ArrowDown => {
                // Dropdown под фокусом: стрелка двигает выбор, не фокус;
                // вертикальная ScrollBar — шагает значение.
                if !self.step_focused_dropdown(key) && !self.nudge_focused_scrollbar(1.0, true) {
                    self.move_focus(1);
                }
                true
            }
            UiNavKey::ArrowUp => {
                if !self.step_focused_dropdown(key) && !self.nudge_focused_scrollbar(-1.0, true) {
                    self.move_focus(-1);
                }
                true
            }
            UiNavKey::ArrowRight => {
                if !self.nudge_focused_slider(1.0)
                    && !self.step_focused_tabs(1)
                    && !self.nudge_focused_scrollbar(1.0, false)
                {
                    self.move_focus(1);
                }
                true
            }
            UiNavKey::ArrowLeft => {
                if !self.nudge_focused_slider(-1.0)
                    && !self.step_focused_tabs(-1)
                    && !self.nudge_focused_scrollbar(-1.0, false)
                {
                    self.move_focus(-1);
                }
                true
            }
            UiNavKey::Enter | UiNavKey::Space => {
                if let Some(i) = self.focus {
                    if self.step_focused_tabs(1) {
                        // Enter/Space по Tabs переключает вкладку по кругу
                        // (Change уже ушёл из step_focused_tabs).
                    } else if self.step_focused_dropdown(key) {
                        // Enter/Space по Dropdown открывает/закрывает список.
                    } else if has_text_input(&self.doc.elements[i]) {
                        // Фокус без редактирования (мышь сняла? нет — тогда
                        // edit активен): Enter начинает редактирование.
                        self.begin_edit(i, f32::MAX);
                    } else {
                        self.toggle_checkbox(i);
                        self.check_radio(i);
                        self.events.push(UiEvent {
                            kind: UiEventKind::Click,
                            path: self.doc.elements[i].name.clone(),
                            value: click_label(&self.doc.elements[i]),

                            index: None,
                        });
                    }
                }
                true
            }
            // Редактирующие клавиши без активного поля — чужие (хост не
            // должен их сюда слать; на всякий случай не съедаем).
            UiNavKey::Backspace | UiNavKey::Delete | UiNavKey::Home | UiNavKey::End => false,
        }
    }

    /// Клавиша в активном TextInput: редактирование строки по каретке
    /// (байтовые границы символов), Enter — коммит+blur, Tab — коммит+шаг
    /// фокуса, Escape — blur без коммита (через on_key не приходит — хост
    /// Escape себе оставляет; обработка на будущее). Всегда съедено.
    fn edit_key(&mut self, key: UiNavKey) -> bool {
        if self.edit.is_none() {
            return false;
        }
        match key {
            UiNavKey::Enter => {
                self.blur_edit(true);
                return true;
            }
            UiNavKey::Tab => {
                self.blur_edit(true);
                self.move_focus(1);
                return true;
            }
            UiNavKey::BackTab => {
                self.blur_edit(true);
                self.move_focus(-1);
                return true;
            }
            _ => {}
        }
        // E0499-ловушка: edit заём + doc мутация — через take/возврат.
        let mut e = self.edit.take().expect("проверено выше");
        let mut changed = false;
        {
            let el = &mut self.doc.elements[e.idx];
            if let Some(Component::TextInput(t)) = el
                .components
                .iter_mut()
                .find(|c| matches!(c, Component::TextInput(_)))
            {
                let len = t.value.len();
                match key {
                    UiNavKey::Backspace => {
                        if e.caret > 0 {
                            let p = prev_char_boundary(&t.value, e.caret);
                            t.value.drain(p..e.caret);
                            e.caret = p;
                            changed = true;
                        }
                    }
                    UiNavKey::Delete => {
                        if e.caret < len {
                            let n = next_char_boundary(&t.value, e.caret);
                            t.value.drain(e.caret..n);
                            changed = true;
                        }
                    }
                    UiNavKey::ArrowLeft => e.caret = prev_char_boundary(&t.value, e.caret),
                    UiNavKey::ArrowRight => e.caret = next_char_boundary(&t.value, e.caret),
                    UiNavKey::Home => e.caret = 0,
                    UiNavKey::End => e.caret = len,
                    UiNavKey::Space => {
                        let at = e.caret.min(len);
                        t.value.insert(at, ' ');
                        e.caret = at + 1;
                        changed = true;
                    }
                    _ => {}
                }
            }
        }
        let edit_idx = e.idx;
        self.edit = Some(e);
        if changed {
            if self.wants_binding_input(&self.doc.elements[edit_idx].name) {
                self.events.push(UiEvent {
                    kind: UiEventKind::Input,
                    path: self.doc.elements[edit_idx].name.clone(),
                    value: self.doc.elements[edit_idx].components.iter().find_map(|c| {
                        if let Component::TextInput(t) = c {
                            Some(t.value.clone())
                        } else {
                            None
                        }
                    }),
                    index: None,
                });
            }
            self.dirty = true;
        }
        true
    }

    /// Есть ли фокус (кнопка подсвечена клавиатурой) — хост решает,
    /// активировать ли Enter/Space: без фокуса пробел остаётся игре.
    pub fn has_focus(&self) -> bool {
        self.focus.is_some()
    }

    /// Есть ли фокусируемые (Button/CheckBox/Slider) элементы — хост решает,
    /// маршрутизировать ли клавиатуру в UI (в режиме GameAndUi не отбираем
    /// клавиши у игры, если табулировать нечего).
    pub fn has_focusable(&mut self) -> bool {
        self.ensure_layout();
        self.doc
            .elements
            .iter()
            .enumerate()
            .any(|(i, e)| e.visible && is_interactive(e) && self.input_enabled(i))
    }

    /// Disabled is inherited from containers. A disabled panel cannot
    /// accidentally leave interactive descendants reachable by Tab or mouse.
    fn input_enabled(&self, mut idx: usize) -> bool {
        for _ in 0..=self.doc.elements.len() {
            let Some(element) = self.doc.elements.get(idx) else {
                return false;
            };
            if crate::style::ui_element_disabled(element) {
                return false;
            }
            let Some(parent) = element.parent.as_deref() else {
                return true;
            };
            let Some(next) = self.doc.find(parent) else {
                return true;
            };
            idx = next;
        }
        // Defensive cycle guard for malformed parent references.
        false
    }

    /// Следующая/предыдущая видимая кнопка по порядку документа (цикл).
    fn move_focus(&mut self, dir: isize) {
        let count = self.doc.elements.len();
        if count == 0 {
            return;
        }
        let start = match self.focus {
            Some(i) => i as isize,
            None => {
                // С нуля фокус идёт на первую (dir=1) или последнюю (dir=-1).
                if dir > 0 {
                    -1
                } else {
                    count as isize
                }
            }
        };
        let mut idx = start;
        for _ in 0..count {
            idx = (idx + dir).rem_euclid(count as isize);
            let i = idx as usize;
            let e = &self.doc.elements[i];
            if e.visible && is_interactive(e) && self.input_enabled(i) {
                self.focus = Some(i);
                return;
            }
        }
    }

    /// Точка над интерактивным элементом? (Маршрутизация ввода app-стороной:
    /// режим Ui поглощает события при попадании.)
    pub fn hit_test(&mut self, x: f32, y: f32) -> bool {
        let [x, y] = self.to_local(x, y);
        self.ensure_layout();
        self.hit([x, y]).is_some()
    }

    /// Забрать события кадра (вызывает тик мира до формирования шины).
    pub fn take_events(&mut self) -> Vec<UiEvent> {
        std::mem::take(&mut self.events)
    }

    /// Запустить UI-анимацию по имени (Этап 4.3). Имя — уже в пространстве
    /// документа (у канвасов мега-документа с префиксом `#<id>/`; глобальные
    /// — как есть). Уже играющая — рестарт с нуля. Err — нет анимации.
    pub fn play_anim(&mut self, name: &str) -> Result<(), String> {
        let idx = self
            .doc
            .animations
            .iter()
            .position(|a| a.name == name)
            .ok_or_else(|| format!("анимация UI «{name}» не найдена"))?;
        match self.active_anims.iter_mut().find(|a| a.anim == idx) {
            Some(active) => active.time = 0.0,
            None => self.active_anims.push(ActiveAnim {
                anim: idx,
                time: 0.0,
            }),
        }
        self.dirty = true;
        Ok(())
    }

    /// Остановить играющую анимацию (значения остаются на текущем сэмпле).
    pub fn stop_anim(&mut self, name: &str) {
        if let Some(idx) = self.doc.animations.iter().position(|a| a.name == name) {
            self.active_anims.retain(|a| a.anim != idx);
            self.dirty = true;
        }
    }

    /// Остановить ВСЕ активные UI-анимации (дизайнер откатывает doc при
    /// снятии сэмплов — тикающие анимации ему мешают).
    pub fn stop_all_anims(&mut self) {
        if !self.active_anims.is_empty() {
            self.active_anims.clear();
            self.dirty = true;
        }
    }

    /// Тик UI-анимаций: двигает часы, сэмплирует ключи и пишет свойства;
    /// события по оси (Этап 4.6) пересекшие интервал тика уходят в events
    /// (UiEventKind::AnimEvent, path = имя события, value = имя анимации).
    /// Режимы (Этап 4.5): once — снятие с активных по концу; loop — часы
    /// по модулю duration; ping_pong — треугольная волна туда-обратно.
    pub fn tick_anims(&mut self, dt: f32) {
        if self.active_anims.is_empty() {
            return;
        }
        self.dirty = true;
        let running = std::mem::take(&mut self.active_anims);
        for mut active in running {
            let t0 = active.time;
            active.time += dt;
            let (duration, mode) = {
                let a = &self.doc.animations[active.anim];
                (a.duration, a.mode)
            };
            self.sample_anim(active, true, t0);
            let done = active.time >= duration.max(1e-6);
            match mode {
                AnimPlayMode::Once => {
                    if !done {
                        self.active_anims.push(active);
                    }
                }
                AnimPlayMode::Loop | AnimPlayMode::PingPong => {
                    // duration <= 0 не завершает циклические режимы (защита
                    // от вырожденного деления — крутимся с минимальной фазой).
                    if duration > 1e-6 || !done {
                        self.active_anims.push(active);
                    }
                }
            }
        }
    }

    /// Сэмпл одной активной анимации в её текущее время: пишет свойства
    /// треков; события оси — только при fire_events (интервал t0..time).
    fn sample_anim(&mut self, active: ActiveAnim, fire_events: bool, t0: f32) {
        let (name, duration, tracks, mode, anim_events) = {
            let a = &self.doc.animations[active.anim];
            (
                a.name.clone(),
                a.duration,
                a.tracks.clone(),
                a.mode,
                a.events.clone(),
            )
        };
        // Фаза сэмпла: t ∈ [0, duration] (для ping_pong — в обратную сторону).
        let dur = duration.max(1e-6);
        let sample_t = match mode {
            AnimPlayMode::Once => active.time.min(dur),
            AnimPlayMode::Loop => active.time.rem_euclid(dur),
            AnimPlayMode::PingPong => {
                let cycle = active.time.rem_euclid(dur * 2.0);
                if cycle <= dur {
                    cycle
                } else {
                    dur * 2.0 - cycle
                }
            }
        };
        for track in &tracks {
            let Some(value) = sample_track(track, sample_t, &self.ease_curves) else {
                continue;
            };
            if let Err(e) = self.set_property(&track.path, value) {
                self.warn_once("anim-track", &format!("анимация «{name}»: {e}"));
            }
        }
        if fire_events {
            for ev in &anim_events {
                if anim_event_crossed(ev.t, t0, active.time, dur, mode) {
                    self.events.push(UiEvent {
                        kind: UiEventKind::AnimEvent,
                        path: ev.name.clone(),
                        value: Some(name.clone()),
                        index: None,
                    });
                }
            }
        }
    }

    /// Скраббинг (дизайнер 2v волна 3): установить время анимации и
    /// сэмплировать БЕЗ событий оси (стреляют только при проигрывании
    /// tick_anims). Активная остаётся на t — следующий tick продолжит с
    /// него (▶ с курсора; play_anim без аргументов стартует с нуля).
    pub fn seek_anim(&mut self, name: &str, t: f32) -> Result<(), String> {
        let idx = self
            .doc
            .animations
            .iter()
            .position(|a| a.name == name)
            .ok_or_else(|| format!("анимация UI «{name}» не найдена"))?;
        let active = match self.active_anims.iter_mut().find(|a| a.anim == idx) {
            Some(a) => {
                a.time = t.max(0.0);
                *a
            }
            None => {
                let a = ActiveAnim {
                    anim: idx,
                    time: t.max(0.0),
                };
                self.active_anims.push(a);
                a
            }
        };
        self.dirty = true;
        self.sample_anim(active, false, active.time);
        Ok(())
    }

    /// Текущее время активной анимации (скраббер таймлайна дизайнера).
    pub fn anim_time(&self, name: &str) -> Option<f32> {
        let idx = self.doc.animations.iter().position(|a| a.name == name)?;
        self.active_anims
            .iter()
            .find(|a| a.anim == idx)
            .map(|a| a.time)
    }

    /// Установить свойство: путь "элемент.компонент.поле"
    /// (например "health.text.value", "bar.progress_bar.value") или
    /// "элемент.visible" — атрибут элемента (нода ui-set-visible).
    pub fn set_property(&mut self, path: &str, value: UiValue) -> Result<(), String> {
        // Двухчастный путь — атрибут элемента, не компонент.
        let mut it = path.splitn(3, '.');
        let elem = it.next().unwrap_or("");
        let tail = it.next().unwrap_or("");
        let rest = it.next();
        if rest.is_none() {
            if elem.is_empty() || tail.is_empty() {
                return Err(format!(
                    "'{path}': жду 'элемент.visible' или 'элемент.компонент.поле'"
                ));
            }
            let idx = self
                .doc
                .find(elem)
                .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
            if tail != "visible" {
                return Err(format!(
                    "'{path}': поле элемента '{tail}' не найдено (есть 'visible')"
                ));
            }
            match value {
                UiValue::Bool(v) => self.doc.elements[idx].visible = v,
                _ => return Err(format!("'{path}': visible — булево")),
            }
            self.laid = None;
            self.dirty = true;
            return Ok(());
        }
        let (elem, comp, field) = (elem, tail, rest.unwrap());
        let idx = self
            .doc
            .find(elem)
            .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
        // Transform — не компонент: «элемент.transform.<поле>» с числовым
        // индексом (offsets.0..3, anchor_min.0/1, anchor_max.0/1, pivot.0/1).
        // Пути нужны трекам UI-анимаций (позиция/размер — самый частый кейс
        // таймлайна) и нодам ui-set-*.
        if comp == "transform" {
            let t = &mut self.doc.elements[idx].transform;
            let res = match field.split_once('.') {
                Some(("offsets", i)) => {
                    let i: usize = i.parse().map_err(|_| format!("'{path}': индекс offsets"))?;
                    match value {
                        UiValue::F32(x) if i < 4 => {
                            t.offsets[i] = x;
                            Ok(())
                        }
                        _ => Err(format!("'{path}': offsets.{i} — f32")),
                    }
                }
                Some(("anchor_min", i)) | Some(("anchor_max", i)) | Some(("pivot", i)) => {
                    let i: usize = i.parse().map_err(|_| format!("'{path}': индекс поля"))?;
                    let a = match field.split_once('.').map(|(n, _)| n).unwrap() {
                        "anchor_min" => &mut t.anchor_min,
                        "anchor_max" => &mut t.anchor_max,
                        _ => &mut t.pivot,
                    };
                    match value {
                        UiValue::F32(x) if i < 2 => {
                            a[i] = x;
                            Ok(())
                        }
                        _ => Err(format!("'{path}': индекс-поле — f32")),
                    }
                }
                _ => Err(format!(
                    "'{path}': поле transform '{field}' (offsets.N/anchor_min.N/anchor_max.N/pivot.N)"
                )),
            };
            res?;
            self.laid = None;
            self.dirty = true;
            return Ok(());
        }
        let element = &mut self.doc.elements[idx];
        let mut done = false;
        for c in element.components.iter_mut() {
            done |= set_component_field(c, comp, &field, &value);
            if done {
                break;
            }
        }
        if !done {
            return Err(format!(
                "'{path}': компонент '{comp}' или поле '{field}' не найдены"
            ));
        }
        if comp == "style" && field == "disabled" && matches!(value, UiValue::Bool(true)) {
            // Evict any active descendant of a newly disabled container.
            if self.hover.is_some_and(|i| !self.input_enabled(i)) {
                self.hover = None;
            }
            if self.focus.is_some_and(|i| !self.input_enabled(i)) {
                self.focus = None;
            }
            if self.pressed.is_some_and(|i| !self.input_enabled(i)) {
                self.pressed = None;
            }
            if self.drag.is_some_and(|i| !self.input_enabled(i)) {
                self.drag = None;
            }
            if self
                .edit
                .as_ref()
                .is_some_and(|e| !self.input_enabled(e.idx))
            {
                self.edit = None;
            }
            // A disabled dropdown must not leave an interactive-looking
            // floating options list open after losing input ownership.
            let blocked: Vec<usize> = (0..self.doc.elements.len())
                .filter(|&i| !self.input_enabled(i))
                .collect();
            for index in blocked {
                for component in &mut self.doc.elements[index].components {
                    if let Component::Dropdown(dropdown) = component {
                        dropdown.open = false;
                    }
                }
            }
        }
        self.laid = None;
        self.dirty = true;
        Ok(())
    }

    /// Заменить пункты выпадающего списка целиком (меню LOAD: нода
    /// «UI: пункты списка»; через set_property не достать — у UiValue нет
    /// списка). Путь — имя элемента. selected зажимается в новый диапазон.
    pub fn set_dropdown_options(&mut self, path: &str, options: Vec<String>) -> Result<(), String> {
        let idx = self
            .doc
            .find(path)
            .ok_or_else(|| format!("элемент '{path}' не найден"))?;
        let element = &mut self.doc.elements[idx];
        let Some(Component::Dropdown(d)) = element
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::Dropdown(_)))
        else {
            return Err(format!("элемент '{path}' не содержит dropdown"));
        };
        d.options = options;
        if d.selected >= d.options.len() {
            d.selected = d.options.len().saturating_sub(1);
        }
        d.open = false;
        self.laid = None;
        self.dirty = true;
        Ok(())
    }

    /// Прочитать свойство (путь — как в set_property; «элемент.visible»
    /// тоже работает).
    pub fn get_property(&self, path: &str) -> Result<UiValue, String> {
        let mut it = path.splitn(3, '.');
        let elem = it.next().unwrap_or("");
        let tail = it.next().unwrap_or("");
        let rest = it.next();
        if rest.is_none() {
            let idx = self
                .doc
                .find(elem)
                .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
            if tail == "visible" {
                return Ok(UiValue::Bool(self.doc.elements[idx].visible));
            }
            return Err(format!(
                "'{path}': поле элемента '{tail}' не найдено (есть 'visible')"
            ));
        }
        let (elem, comp, field) = (elem, tail, rest.unwrap());
        let idx = self
            .doc
            .find(elem)
            .ok_or_else(|| format!("элемент '{elem}' не найден"))?;
        // Transform — не компонент: «элемент.transform.<поле>»
        // (паритет set_property).
        if comp == "transform" {
            let t = &self.doc.elements[idx].transform;
            let get = |a: &[f32; 2], name: &str| -> Result<UiValue, String> {
                let i: usize = field
                    .rsplit('.')
                    .next()
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| format!("'{path}': индекс {name}"))?;
                a.get(i)
                    .copied()
                    .map(UiValue::F32)
                    .ok_or_else(|| format!("'{path}': индекс {name} вне диапазона"))
            };
            return match field.split_once('.').map(|(n, _)| n).unwrap_or("") {
                "offsets" => {
                    let i: usize = field
                        .rsplit('.')
                        .next()
                        .and_then(|s| s.parse().ok())
                        .ok_or_else(|| format!("'{path}': индекс offsets"))?;
                    t.offsets
                        .get(i)
                        .copied()
                        .map(UiValue::F32)
                        .ok_or_else(|| format!("'{path}': индекс offsets вне 0..3"))
                }
                "anchor_min" => get(&t.anchor_min, "anchor_min"),
                "anchor_max" => get(&t.anchor_max, "anchor_max"),
                "pivot" => get(&t.pivot, "pivot"),
                _ => Err(format!(
                    "'{path}': поле transform '{field}' (offsets.N/anchor_min.N/anchor_max.N/pivot.N)"
                )),
            };
        }
        let element = &self.doc.elements[idx];
        for c in element.components.iter() {
            if let Some(v) = get_component_field(c, comp, &field) {
                return Ok(v);
            }
        }
        Err(format!("'{path}': компонент/поле не найдены"))
    }

    /// Испечь кадр (вызывается при extract'е в RenderSnapshot). Раскладка
    /// пересчитывается при необходимости; растеризация глифов — по мере
    /// промахов атласа.
    pub fn bake(&mut self) -> RenderFrame {
        if self.vp[0] <= 0.0 || self.vp[1] <= 0.0 {
            return RenderFrame::default();
        }
        self.ensure_layout();
        let mut builder = BatchBuilder::new();
        let selected_roots = self.selected_collection_roots();
        let white = self.atlas.white_uv();
        let laid = self.laid.as_ref().unwrap();

        // Обход с корнями; clip-стек из предков.
        fn walk(
            rt: &mut UiRuntime,
            builder: &mut BatchBuilder,
            idxs: &[usize],
            clip: Option<UiRect>,
            white: [f32; 4],
            selected_roots: &HashSet<String>,
        ) {
            for &i in idxs {
                let mut el = rt.doc.elements[i].clone();
                if !el.visible {
                    continue;
                }
                // State visuals are baked into the already-cloned render element.
                // Content, values and interactive state remain in rt.doc.
                crate::style::apply_ui_visual_state(&mut el, "normal");
                let checked = el.components.iter().any(|c| {
                    matches!(
                        c,
                        Component::CheckBox(b) if b.checked
                    ) || matches!(c, Component::RadioButton(b) if b.checked)
                });
                let selected = el.components.iter().any(|c| {
                    matches!(
                        c, Component::Style(b) if b.selected
                    ) || matches!(c, Component::Tabs(t) if !t.labels.is_empty())
                        || matches!(c, Component::Dropdown(d) if !d.options.is_empty())
                });
                if checked {
                    crate::style::apply_ui_visual_state(&mut el, "checked");
                }
                if selected {
                    crate::style::apply_ui_visual_state(&mut el, "selected");
                }
                if rt.focus == Some(i) {
                    crate::style::apply_ui_visual_state(&mut el, "focused");
                }
                if rt.hover == Some(i) {
                    crate::style::apply_ui_visual_state(&mut el, "hover");
                }
                if rt.pressed == Some(i) {
                    crate::style::apply_ui_visual_state(&mut el, "pressed");
                }
                if !rt.input_enabled(i) {
                    crate::style::apply_ui_visual_state(&mut el, "disabled");
                }
                let l = rt.laid.as_ref().unwrap().rects[i];
                if l.rect.w <= 0.0 || l.rect.h <= 0.0 {
                    continue;
                }
                let mut clip_now = clip;
                if el
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::ClipRect(_) | Component::ScrollView(_)))
                {
                    clip_now = Some(match clip_now {
                        Some(c) => c.intersect(&l.rect),
                        None => l.rect,
                    });
                }
                for c in &el.components {
                    emit_component(rt, builder, &el, &l, c, clip_now, white);
                }
                if selected_roots.contains(&el.name) {
                    builder.push(l.rect, white, [0.26, 0.48, 0.85, 0.28], clip_now);
                }
                let children = rt.laid.as_ref().unwrap().children[i].clone();
                walk(rt, builder, &children, clip_now, white, selected_roots);
            }
        }
        let roots = laid.roots.clone();
        walk(self, &mut builder, &roots, None, white, &selected_roots);
        self.emit_tooltip(&mut builder);
        // Фейд смены сцены (11-20): поверх всего, в т.ч. тултипа. Альфа
        // зажата до 0.998 — иначе ровно чёрная точка свопа уходила бы в
        // opaque-группу батчера и рисовалась ПОД интерфейсом (правило
        // opaque-first, тот же приём что у свечения текста).
        if self.fade[3] > 0.0 {
            let mut c = self.fade;
            c[3] = c[3].min(0.998);
            builder.push(
                UiRect {
                    x: 0.0,
                    y: 0.0,
                    w: self.vp[0],
                    h: self.vp[1],
                },
                white,
                c,
                None,
            );
        }

        let deltas = self.atlas.take_deltas();
        let mut frame = builder.build_ordered(deltas);
        frame.changed = std::mem::replace(&mut self.dirty, false);
        frame.origin = self.origin;
        frame
    }

    /// Тултип (волна виджетов): hover/фокус элемента с компонентом Tooltip
    /// дольше delay_ms → бокс поверх всех. Позиция — над элементом, кламп
    /// экрана; не влезает сверху — под элемент. Часы — self.time (хост
    /// гоняет advance_time; без хода времени тултип не появляется).
    fn emit_tooltip(&mut self, builder: &mut BatchBuilder) {
        // Кандидат: hover, иначе фокус; только с непустым Tooltip.
        let cand = self.hover.or(self.focus).filter(|&i| {
            self.doc.elements[i]
                .components
                .iter()
                .any(|c| matches!(c, Component::Tooltip(t) if !t.text.is_empty()))
        });
        match (cand, self.tip) {
            (Some(i), Some((ti, _))) if ti == i => {}
            (Some(i), _) => self.tip = Some((i, self.time)),
            (None, _) => self.tip = None,
        }
        let Some((i, since)) = self.tip else {
            if self.tip_visible {
                self.tip_visible = false;
                self.dirty = true;
            }
            return;
        };
        let tip = match self.doc.elements[i]
            .components
            .iter()
            .find_map(|c| match c {
                Component::Tooltip(t) => Some(t.clone()),
                _ => None,
            }) {
            Some(t) => t,
            None => {
                self.tip = None;
                return;
            }
        };
        if (self.time - since) * 1000.0 < tip.delay_ms.max(1) as f32 {
            if self.tip_visible {
                self.tip_visible = false;
                self.dirty = true;
            }
            return;
        }
        if !self.tip_visible {
            self.tip_visible = true;
            self.dirty = true;
        }
        let Some(l) = self.laid.as_ref().and_then(|l| l.rects.get(i)) else {
            return;
        };
        let anchor = l.rect;
        const PAD: f32 = 8.0;
        const GAP: f32 = 6.0;
        let layout = self.fonts.layout(&tip.font, tip.size, &tip.text, None);
        let bw = layout.width + PAD * 2.0;
        let bh = layout.height + PAD * 2.0;
        let bx = (anchor.x + anchor.w * 0.5 - bw * 0.5).clamp(0.0, (self.vp[0] - bw).max(0.0));
        let mut by = anchor.y - bh - GAP;
        if by < 0.0 {
            by = (anchor.y + anchor.h + GAP).min((self.vp[1] - bh).max(0.0));
        }
        let clip = Some(UiRect {
            x: 0.0,
            y: 0.0,
            w: self.vp[0],
            h: self.vp[1],
        });
        emit_rounded_fill(
            self,
            builder,
            UiRect {
                x: bx,
                y: by,
                w: bw,
                h: bh,
            },
            tip.bg,
            tip.corner_radius,
            clip,
        );
        emit_glyphs(
            self,
            builder,
            &layout,
            [bx + PAD, by + PAD],
            tip.text_color,
            clip,
        );
    }

    // ─── внутреннее ────────────────────────────────────────────────────────

    fn ensure_layout(&mut self) {
        if self.laid.is_some() {
            return;
        }
        // measure — в отдельном скоупе: замыкание держит заимствования полей,
        // а пост-проход зажима ниже мутирует doc.
        let mut measure_once = |slf: &mut Self| -> LayoutResult {
            let doc = &slf.doc;
            let fonts = &mut slf.fonts;
            let atlas = &slf.atlas;
            let mut measure = |doc: &UiDocument, i: usize| -> [f32; 2] {
                let mut size = [0.0f32; 2];
                for c in &doc.elements[i].components {
                    match c {
                        Component::Text(t) => {
                            let l = fonts.layout_tracked(
                                &t.font,
                                t.size,
                                &t.value,
                                None,
                                t.letter_spacing,
                            );
                            size[0] = size[0].max(l.width);
                            size[1] = size[1].max(l.height);
                        }
                        Component::Button(b) => {
                            let l = fonts.layout(&b.font, b.size, &b.text, None);
                            size[0] = size[0].max(l.width + 24.0);
                            size[1] = size[1].max(l.height + 14.0);
                        }
                        Component::CheckBox(cb) => {
                            let l = fonts.layout(&cb.font, cb.size, &cb.text, None);
                            size[0] = size[0].max(cb.box_size + 8.0 + l.width);
                            size[1] = size[1].max(l.height.max(cb.box_size));
                        }
                        Component::RadioButton(r) => {
                            let l = fonts.layout(&r.font, r.size, &r.text, None);
                            size[0] = size[0].max(r.box_size + 8.0 + l.width);
                            size[1] = size[1].max(l.height.max(r.box_size));
                        }
                        Component::TextInput(t) => {
                            let shown = if t.value.is_empty() {
                                &t.placeholder
                            } else {
                                &t.value
                            };
                            let l = fonts.layout(&t.font, t.size, shown, None);
                            size[0] = size[0].max(l.width + TEXT_PAD_X * 2.0);
                            size[1] = size[1].max(l.height + 12.0);
                        }
                        Component::Dropdown(d) => {
                            let mut w = 0.0f32;
                            for o in &d.options {
                                let l = fonts.layout(&d.font, d.size, o, None);
                                w = w.max(l.width);
                            }
                            // +32 на стрелку и отступы.
                            size[0] = size[0].max(w + 32.0);
                            size[1] = size[1].max(d.row_height);
                        }
                        // Точечный Slider без размеров — дефолтная длина трека.
                        Component::Slider(s) => {
                            size[0] = size[0].max(160.0);
                            size[1] = size[1].max(s.handle_size);
                        }
                        // Точечная ScrollBar — дефолтная длина трека, толщина по
                        // своей оси.
                        Component::ScrollBar(sb) => {
                            if sb.vertical {
                                size[0] = size[0].max(sb.thickness);
                                size[1] = size[1].max(160.0);
                            } else {
                                size[0] = size[0].max(160.0);
                                size[1] = size[1].max(sb.thickness);
                            }
                        }
                        // RichText меряется по склейке сегментов (метрики общие).
                        Component::RichText(rt) => {
                            let joined: String =
                                rt.segments.iter().map(|s| s.text.as_str()).collect();
                            let l = fonts.layout(&rt.font, rt.size, &joined, None);
                            size[0] = size[0].max(l.width);
                            size[1] = size[1].max(l.height);
                        }
                        // Точечные картинки меряются в натуральный размер слота
                        // (пока app не загрузил файл — [0,0], раскладка уходит в
                        // stretch-фолбэк, как у прочих неизмеримых).
                        Component::Image(im) if !im.texture.is_empty() => {
                            if let Some([w, h]) = atlas.image_size(&im.texture) {
                                size[0] = size[0].max(w);
                                size[1] = size[1].max(h);
                            }
                        }
                        Component::NineSlice(ns) if !ns.texture.is_empty() => {
                            if let Some([w, h]) = atlas.image_size(&ns.texture) {
                                size[0] = size[0].max(w);
                                size[1] = size[1].max(h);
                            }
                        }
                        _ => {}
                    }
                }
                size
            };
            layout(doc, slf.vp, &mut measure)
        };
        self.laid = Some(measure_once(self));
        // Зажим под свежую раскладку: scroll ScrollView — в [0, контент−вид],
        // active Tabs — в [0, labels). Изменение — одна перераскладка.
        let mut relayout = false;
        for i in 0..self.doc.elements.len() {
            let el = &mut self.doc.elements[i];
            for c in el.components.iter_mut() {
                match c {
                    Component::ScrollView(sv) => {
                        let l = &self.laid.as_ref().expect("только что").rects[i];
                        let max_x = (l.content[0] - l.rect.w).max(0.0);
                        let max_y = (l.content[1] - l.rect.h).max(0.0);
                        if sv.scroll_x > max_x || sv.scroll_y > max_y {
                            sv.scroll_x = sv.scroll_x.clamp(0.0, max_x);
                            sv.scroll_y = sv.scroll_y.clamp(0.0, max_y);
                            relayout = true;
                        }
                    }
                    Component::Tabs(t) => {
                        if !t.labels.is_empty() && t.active >= t.labels.len() {
                            t.active = t.labels.len() - 1;
                            relayout = true;
                        }
                    }
                    Component::Dropdown(d) => {
                        if !d.options.is_empty() && d.selected >= d.options.len() {
                            d.selected = d.options.len() - 1;
                            relayout = true;
                        }
                    }
                    Component::ScrollBar(sb) => {
                        let v = sb.value.clamp(0.0, 1.0);
                        if v != sb.value {
                            sb.value = v;
                            relayout = true;
                        }
                    }
                    _ => {}
                }
            }
        }
        if relayout {
            self.laid = Some(measure_once(self));
        }
    }

    /// Верхний интерактивный элемент под точкой с учётом clip-цепи. Tabs
    /// интерактивны только в полосе заголовков (содержимое — для детей).
    fn hit(&self, p: [f32; 2]) -> Option<usize> {
        let laid = self.laid.as_ref()?;
        for (i, e) in self.doc.elements.iter().enumerate().rev() {
            if !e.visible || !is_interactive(e) || !self.input_enabled(i) {
                continue;
            }
            let mut rect = laid.rects[i].rect;
            if let Some(t) = e.components.iter().find_map(|c| match c {
                Component::Tabs(t) => Some(t),
                _ => None,
            }) {
                rect.h = t.header_height.min(rect.h);
            }
            // Открытый Dropdown: кликабельны кнопка и строки списка вниз
            // (список выходит за rect элемента — оверлей в z).
            if let Some(d) = e.components.iter().find_map(|c| match c {
                Component::Dropdown(d) if d.open => Some(d),
                _ => None,
            }) {
                rect.h = d.row_height * (d.options.len() as f32 + 1.0);
            }
            if !rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    /// Верхний ScrollView под точкой (для колеса): не обязан быть
    /// интерактивным — колесо доходит до зоны сквозь статичный контент,
    /// как в вебе. Учитывает clip-цепь.
    fn scroll_hit(&self, p: [f32; 2]) -> Option<usize> {
        let laid = self.laid.as_ref()?;
        for (i, e) in self.doc.elements.iter().enumerate().rev() {
            if !e.visible
                || !self.input_enabled(i)
                || !e
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::ScrollView(_)))
            {
                continue;
            }
            if !laid.rects[i].rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    /// Колесо мыши: скроллит ближайший ScrollView под точкой (зажим по
    /// контенту из раскладки); иначе — шагает ScrollBar под точкой.
    /// Возвращает true, если колесо съедено.
    pub fn on_mouse_wheel(&mut self, dx: f32, dy: f32, x: f32, y: f32) -> bool {
        let [x, y] = self.to_local(x, y);
        self.ensure_layout();
        let Some(i) = self
            .scroll_hit([x, y])
            .or_else(|| self.scrollbar_hit([x, y]))
        else {
            return false;
        };
        // ScrollView: скролл контента с зажимом.
        if self.doc.elements[i]
            .components
            .iter()
            .any(|c| matches!(c, Component::ScrollView(_)))
        {
            let laid = self.laid.as_ref().expect("ensure_layout выше");
            let view = laid.rects[i].rect;
            let content = laid.rects[i].content;
            let max_x = (content[0] - view.w).max(0.0);
            let max_y = (content[1] - view.h).max(0.0);
            let el = &mut self.doc.elements[i];
            let Some(Component::ScrollView(sv)) = el
                .components
                .iter_mut()
                .find(|c| matches!(c, Component::ScrollView(_)))
            else {
                return false;
            };
            sv.scroll_x = (sv.scroll_x + dx * sv.wheel_step).clamp(0.0, max_x);
            sv.scroll_y = (sv.scroll_y - dy * sv.wheel_step).clamp(0.0, max_y);
            self.laid = None;
            self.dirty = true;
            // Keep the materialized range in step with the wheel.
            if self.item_presenters.iter().any(|presenter| {
                presenter.is_native_view() && self.doc.find(presenter.host_name()) == Some(i)
            }) {
                let _ = self.sync_item_templates();
            }
            return true;
        }
        // ScrollBar: шаг wheel_step доли 0..1 по своей оси.
        let el = &mut self.doc.elements[i];
        let Some(Component::ScrollBar(sb)) = el
            .components
            .iter_mut()
            .find(|c| matches!(c, Component::ScrollBar(_)))
        else {
            return false;
        };
        let d = if sb.vertical { -dy } else { dx };
        sb.value = (sb.value + d * sb.wheel_step.max(0.0)).clamp(0.0, 1.0);
        let path = el.name.clone();
        self.events.push(UiEvent {
            kind: UiEventKind::Change,
            path,
            value: Some(format!("{}", sb.value)),

            index: None,
        });
        self.dirty = true;
        true
    }

    /// Верхняя ScrollBar под точкой (фолбэк колеса) — с учётом clip-цепи.
    fn scrollbar_hit(&self, p: [f32; 2]) -> Option<usize> {
        let laid = self.laid.as_ref()?;
        for (i, e) in self.doc.elements.iter().enumerate().rev() {
            if !e.visible
                || !self.input_enabled(i)
                || !e
                    .components
                    .iter()
                    .any(|c| matches!(c, Component::ScrollBar(_)))
            {
                continue;
            }
            if !laid.rects[i].rect.contains(p) {
                continue;
            }
            if self.clip_chain_allows(laid, i, p) {
                return Some(i);
            }
        }
        None
    }

    /// Точка внутри rect'ов всех ClipRect-предков?
    fn clip_chain_allows(&self, laid: &LayoutResult, mut i: usize, p: [f32; 2]) -> bool {
        loop {
            let parent = match self.doc.elements[i].parent.as_deref() {
                Some(name) => match self.doc.find(name) {
                    Some(p) => p,
                    None => return true,
                },
                None => return true,
            };
            if self.doc.elements[parent]
                .components
                .iter()
                .any(|c| matches!(c, Component::ClipRect(_) | Component::ScrollView(_)))
                && !laid.rects[parent].rect.contains(p)
            {
                return false;
            }
            i = parent;
        }
    }

    fn warn_once(&mut self, key: &'static str, msg: &str) {
        if self.warned.insert(key, true).is_none() {
            log::warn!("{msg}");
        }
    }
}

fn click_label(e: &UiElement) -> Option<String> {
    e.components.iter().find_map(|c| match c {
        Component::Button(b) => Some(b.text.clone()),
        Component::CheckBox(cb) => Some(cb.text.clone()),
        Component::RadioButton(r) => Some(r.text.clone()),
        Component::Tabs(t) => t.labels.get(t.active).cloned(),
        Component::TextInput(t) => Some(t.value.clone()),
        Component::Dropdown(d) => d.options.get(d.selected).cloned(),
        _ => None,
    })
}

/// Интерактивен для указателя (hit/маршрутизация поглощения) и участвует
/// в фокусной навигации (порядок документа = табуляция). ScrollView скроллится
/// колесом без фокуса (scroll_hit) — в список не входит.
fn is_interactive(e: &UiElement) -> bool {
    !crate::style::ui_element_disabled(e)
        && e.components.iter().any(|c| {
            matches!(
                c,
                Component::Button(_)
                    | Component::CheckBox(_)
                    | Component::RadioButton(_)
                    | Component::Slider(_)
                    | Component::ScrollBar(_)
                    | Component::Tabs(_)
                    | Component::TextInput(_)
                    | Component::Dropdown(_)
                    | Component::ListView(_)
                    | Component::GridView(_)
            )
        })
}

fn has_slider(e: &UiElement) -> bool {
    e.components
        .iter()
        .any(|c| matches!(c, Component::Slider(_)))
}

fn has_scrollbar(e: &UiElement) -> bool {
    e.components
        .iter()
        .any(|c| matches!(c, Component::ScrollBar(_)))
}

/// Горизонтальный отступ текста TextInput от краёв поля, px.
const TEXT_PAD_X: f32 = 8.0;

fn has_text_input(e: &UiElement) -> bool {
    e.components
        .iter()
        .any(|c| matches!(c, Component::TextInput(_)))
}

/// Байтовый индекс символа с номером char_idx (граница; мимо — len).
fn byte_index_of_char(s: &str, char_idx: usize) -> usize {
    s.char_indices()
        .nth(char_idx)
        .map(|(b, _)| b)
        .unwrap_or(s.len())
}

/// Граница предыдущего символа перед байтовым i (0 при i==0).
fn prev_char_boundary(s: &str, i: usize) -> usize {
    s.char_indices()
        .take_while(|(b, _)| *b < i)
        .last()
        .map(|(b, _)| b)
        .unwrap_or(0)
}

/// Граница следующего символа после байтового i (len при конце).
fn next_char_boundary(s: &str, i: usize) -> usize {
    let start = i.min(s.len());
    match s[start..].chars().next() {
        Some(c) => start + c.len_utf8(),
        None => s.len(),
    }
}

/// Диапазон слайдера в безопасном порядке (min > max не паникует).
fn slider_range(s: &Slider) -> (f32, f32) {
    if s.min <= s.max {
        (s.min, s.max)
    } else {
        (s.max, s.min)
    }
}

/// Зажим в диапазон + квант step (> 0), безопасный при вырожденном range.
fn slider_quantize(s: &Slider, v: f32) -> f32 {
    let (lo, hi) = slider_range(s);
    let v = if v.is_finite() { v } else { lo };
    let v = v.max(lo).min(hi);
    if s.step > 0.0 && hi > lo {
        let q = ((v - lo) / s.step).round() * s.step + lo;
        q.max(lo).min(hi)
    } else {
        v
    }
}

/// Текущее value Slider'а элементом — строкой для Change (Display f32 —
/// краткий roundtrip).
fn slider_value_string(e: &UiElement) -> Option<String> {
    e.components.iter().find_map(|c| match c {
        Component::Slider(s) => Some(format!("{}", s.value)),
        _ => None,
    })
}

/// Текущее value ScrollBar'а элементом — строкой для Change.
fn scrollbar_value_string(e: &UiElement) -> Option<String> {
    e.components.iter().find_map(|c| match c {
        Component::ScrollBar(s) => Some(format!("{}", s.value)),
        _ => None,
    })
}

/// Сэмпл трека в момент t (Этап 4.3/4.6): зажим крайними ключами,
/// интерполяция между соседями по easing ключа (F32 и Color по компонентам;
/// step — дискретный переход на следующем ключе). Ключей < 1 — None.
fn sample_track(
    track: &AnimTrack,
    t: f32,
    ease_curves: &HashMap<String, std::rc::Rc<[f32; UiRuntime::EASE_LUT_N]>>,
) -> Option<UiValue> {
    let keys = &track.keys;
    let first = keys.first()?;
    if keys.len() == 1 || t <= first.t {
        return Some(key_value(first.value));
    }
    let last = keys.last().expect("len > 1");
    if t >= last.t {
        return Some(key_value(last.value));
    }
    let mut prev = first;
    for next in &keys[1..] {
        if t <= next.t {
            let span = next.t - prev.t;
            let f = if span > 1e-6 {
                (t - prev.t) / span
            } else {
                1.0
            };
            let f = apply_ease(&prev.ease, f, ease_curves);
            return Some(lerp_value(prev.value, next.value, f));
        }
        prev = next;
    }
    Some(key_value(last.value))
}

/// Easing-функция (Этап 4.6): квадратичные + smoothstep; step — 0 до
/// конца сегмента (дискретный переход). Curve (волна 2) — LUT кастомной
/// кривой; нет LUT в рантайме — линейный фолбэк (warn_once).
fn apply_ease(
    ease: &AnimEase,
    f: f32,
    ease_curves: &HashMap<String, std::rc::Rc<[f32; UiRuntime::EASE_LUT_N]>>,
) -> f32 {
    match ease {
        AnimEase::Linear => f,
        AnimEase::EaseIn => f * f,
        AnimEase::EaseOut => 1.0 - (1.0 - f) * (1.0 - f),
        AnimEase::EaseInOut => {
            // smoothstep
            f * f * (3.0 - 2.0 * f)
        }
        AnimEase::Step => 0.0,
        AnimEase::Curve { asset } => {
            let Some(lut) = ease_curves.get(asset).map(|r| &**r) else {
                return f;
            };
            let n = (UiRuntime::EASE_LUT_N - 1) as f32;
            let x = (f.clamp(0.0, 1.0) * n).min(n);
            let i = x as usize;
            let frac = x - i as f32;
            let a = lut[i];
            let b = lut[(i + 1).min(UiRuntime::EASE_LUT_N - 1)];
            a + (b - a) * frac
        }
    }
}

/// Прошло ли событие оси (время e_t) интервал тика [t0, t1) с учётом
/// режима (Этап 4.6): once — прямое пересечение; loop — период duration;
/// ping_pong — период 2·duration, событие стреляет на прямом проходе
/// (e_t) и на обратном (2d − e_t).
fn anim_event_crossed(e_t: f32, t0: f32, t1: f32, dur: f32, mode: AnimPlayMode) -> bool {
    if t1 <= t0 {
        return false;
    }
    let hits = |offset: f32, period: f32| -> bool {
        // offset + k·period ∈ [t0, t1)
        let k0 = ((t0 - offset) / period).ceil();
        for k in [k0, k0 + 1.0] {
            let t = offset + k * period;
            if t >= t0 && t < t1 {
                return true;
            }
        }
        false
    };
    match mode {
        AnimPlayMode::Once => e_t >= t0 && e_t < t1,
        AnimPlayMode::Loop => hits(e_t, dur),
        AnimPlayMode::PingPong => {
            hits(e_t, dur * 2.0)
                || (dur - e_t).abs() > 1e-6 && hits(dur * 2.0 - e_t, dur * 2.0)
                || (dur - e_t).abs() > 1e-6 && hits(e_t + dur, dur * 2.0)
        }
    }
}

fn key_value(v: AnimValue) -> UiValue {
    match v {
        AnimValue::F32(v) => UiValue::F32(v),
        AnimValue::Color(c) => UiValue::Color(c),
    }
}

fn lerp_value(a: AnimValue, b: AnimValue, f: f32) -> UiValue {
    match (a, b) {
        (AnimValue::F32(a), AnimValue::F32(b)) => UiValue::F32(a + (b - a) * f),
        (AnimValue::Color(a), AnimValue::Color(b)) => UiValue::Color([
            a[0] + (b[0] - a[0]) * f,
            a[1] + (b[1] - a[1]) * f,
            a[2] + (b[2] - a[2]) * f,
            a[3] + (b[3] - a[3]) * f,
        ]),
        // Разнотипные ключи на треке — некорректный документ: прыжок к b.
        (_, b) => key_value(b),
    }
}

/// Глиф → квады: растр в атласе (растеризация по промаху), tint — цвет текста.
fn emit_component(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    el: &UiElement,
    l: &crate::ElementLayout,
    c: &Component,
    clip: Option<UiRect>,
    white: [f32; 4],
) {
    let rect = l.rect;
    match c {
        Component::Panel(p) => {
            emit_panel(rt, builder, rect, p, white, clip);
        }
        Component::GlassPanel(p) => {
            builder.push_glass(
                rect, p.tint, p.blur_radius, p.corner_radius,
                p.refraction_strength, p.border_width, p.border_opacity, clip,
            );
        }
        Component::ProgressBar(pb) => {
            builder.push(rect, white, pb.back, clip);
            let v = pb.value.clamp(0.0, 1.0);
            if v > 0.0 {
                builder.push(
                    UiRect {
                        w: rect.w * v,
                        ..rect
                    },
                    white,
                    pb.fill,
                    clip,
                );
            }
        }
        Component::Button(b) => {
            let state = hover_state(rt, el);
            let color = match state {
                HoverState::Pressed => b.pressed,
                HoverState::Hovered | HoverState::Focused => b.hover,
                HoverState::None => b.normal,
            };
            // Текстура состояния (fallback pressed→hover→image); пустая или
            // незагруженная — цветная заливка по старому пути.
            let tex = match state {
                HoverState::Pressed => {
                    if !b.pressed_image.is_empty() {
                        &b.pressed_image
                    } else if !b.hover_image.is_empty() {
                        &b.hover_image
                    } else {
                        &b.image
                    }
                }
                HoverState::Hovered | HoverState::Focused => {
                    if !b.hover_image.is_empty() {
                        &b.hover_image
                    } else {
                        &b.image
                    }
                }
                HoverState::None => &b.image,
            };
            let mut textured = false;
            if !tex.is_empty() {
                match rt.atlas.uv(&crate::atlas::AtlasKey::Image(tex.clone())) {
                    Some(uv) => {
                        builder.push(rect, uv, color, clip);
                        textured = true;
                    }
                    None => rt.warn_once(
                        "ui-image-not-loaded",
                        &format!(
                            "UI-картинка «{tex}» не в атласе (загружает app при rebuild_ui)"
                        ),
                    ),
                }
            }
            if !textured {
                emit_rounded_fill(rt, builder, rect, color, b.corner_radius, clip);
            }
            let layout = rt.fonts.layout(&b.font, b.size, &b.text, None);
            if let Some((top, bottom)) = layout
                .glyphs
                .iter()
                .map(|glyph| (glyph.y, glyph.y + glyph.h))
                .reduce(|(top, bottom), (y0, y1)| (top.min(y0), bottom.max(y1)))
            {
                let offset = [
                    rect.x + (rect.w - layout.width) * 0.5,
                    rect.y + (rect.h - top - bottom) * 0.5,
                ];
                emit_glyphs(rt, builder, &layout, offset, b.text_color, clip);
            }
        }
        Component::CheckBox(cb) => {
            // Бокс — слева по центру; фон по hover-статусу, при checked
            // внутренняя заливка check-цветом (галка-символ шрифтом
            // не гарантируется — читаемый filled-box).
            let bs = cb.box_size.min(rect.w).min(rect.h);
            let bx = rect.x;
            let by = rect.y + (rect.h - bs) * 0.5;
            let bg = match hover_state(rt, el) {
                HoverState::Pressed | HoverState::Hovered | HoverState::Focused => cb.hover,
                HoverState::None => cb.normal,
            };
            builder.push(UiRect { x: bx, y: by, w: bs, h: bs }, white, bg, clip);
            if cb.checked && bs > 4.0 {
                let inset = bs * 0.22;
                builder.push(
                    UiRect {
                        x: bx + inset,
                        y: by + inset,
                        w: bs - inset * 2.0,
                        h: bs - inset * 2.0,
                    },
                    white,
                    cb.check,
                    clip,
                );
            }
            if !cb.text.is_empty() {
                let layout = rt.fonts.layout(&cb.font, cb.size, &cb.text, None);
                let offset = [
                    bx + bs + 8.0,
                    rect.y + (rect.h - layout.height) * 0.5,
                ];
                emit_glyphs(rt, builder, &layout, offset, cb.text_color, clip);
            }
        }
        Component::Slider(s) => {
            let (lo, hi) = slider_range(s);
            let t = if hi > lo {
                ((s.value - lo) / (hi - lo)).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let th = s.track_height.min(rect.h);
            let ty = rect.y + (rect.h - th) * 0.5;
            builder.push(
                UiRect { x: rect.x, y: ty, w: rect.w, h: th },
                white,
                s.back,
                clip,
            );
            if t > 0.0 {
                builder.push(
                    UiRect { x: rect.x, y: ty, w: rect.w * t, h: th },
                    white,
                    s.fill,
                    clip,
                );
            }
            let hs = s.handle_size.min(rect.h);
            builder.push(
                UiRect {
                    x: rect.x + rect.w * t - hs * 0.5,
                    y: rect.y + (rect.h - hs) * 0.5,
                    w: hs,
                    h: hs,
                },
                white,
                s.handle,
                clip,
            );
        }
        Component::ScrollBar(sb) => {
            // Трек на всю полосу; ручка — квадрат thickness, позиция по
            // value вдоль оси.
            let v = sb.value.clamp(0.0, 1.0);
            if sb.vertical {
                let th = sb.thickness.min(rect.w);
                let tx = rect.x + (rect.w - th) * 0.5;
                let track = UiRect { x: tx, y: rect.y, w: th, h: rect.h };
                builder.push(track, white, sb.track, clip);
                let grip = th.max(1.0);
                let gy = rect.y + (rect.h - grip) * v;
                builder.push(
                    UiRect { x: tx, y: gy, w: th, h: grip },
                    white,
                    sb.handle,
                    clip,
                );
            } else {
                let th = sb.thickness.min(rect.h);
                let ty = rect.y + (rect.h - th) * 0.5;
                let track = UiRect { x: rect.x, y: ty, w: rect.w, h: th };
                builder.push(track, white, sb.track, clip);
                let grip = th.max(1.0);
                let gx = rect.x + (rect.w - grip) * v;
                builder.push(
                    UiRect { x: gx, y: ty, w: grip, h: th },
                    white,
                    sb.handle,
                    clip,
                );
            }
        }
        Component::RadioButton(r) => {
            // Бокс — слева по центру; при checked — точка внутри.
            let bs = r.box_size.min(rect.w).min(rect.h);
            let bx = rect.x;
            let by = rect.y + (rect.h - bs) * 0.5;
            let bg = match hover_state(rt, el) {
                HoverState::Pressed | HoverState::Hovered | HoverState::Focused => r.hover,
                HoverState::None => r.normal,
            };
            builder.push(UiRect { x: bx, y: by, w: bs, h: bs }, white, bg, clip);
            if r.checked && bs > 4.0 {
                let inset = bs * 0.28;
                builder.push(
                    UiRect {
                        x: bx + inset,
                        y: by + inset,
                        w: bs - inset * 2.0,
                        h: bs - inset * 2.0,
                    },
                    white,
                    r.check,
                    clip,
                );
            }
            if !r.text.is_empty() {
                let layout = rt.fonts.layout(&r.font, r.size, &r.text, None);
                let offset = [
                    bx + bs + 8.0,
                    rect.y + (rect.h - layout.height) * 0.5,
                ];
                emit_glyphs(rt, builder, &layout, offset, r.text_color, clip);
            }
        }
        Component::Tabs(t) => {
            // Полоса заголовков равными долями по верхней кромке; активная
            // вкладка — active_color, вкладка под курсором — hover.
            let n = t.labels.len();
            if n == 0 {
                return;
            }
            let hh = t.header_height.min(rect.h);
            let tw = rect.w / n as f32;
            let el_idx = rt.doc.find(&el.name);
            let hovered_tab = if tw > 0.0
                && matches!(
                    hover_state(rt, el),
                    HoverState::Hovered | HoverState::Pressed
                )
                && el_idx.is_some_and(|h| rt.hover == Some(h))
            {
                (((rt.pointer[0] - rect.x) / tw).floor() as usize).min(n - 1)
            } else {
                usize::MAX
            };
            for (k, label) in t.labels.iter().enumerate() {
                let tr = UiRect {
                    x: rect.x + tw * k as f32,
                    y: rect.y,
                    w: tw,
                    h: hh,
                };
                let color = if k == t.active {
                    t.active_color
                } else if k == hovered_tab {
                    t.hover
                } else {
                    t.normal
                };
                builder.push(tr, white, color, clip);
                if !label.is_empty() {
                    let layout = rt.fonts.layout(&t.font, t.size, label, None);
                    let offset = [
                        tr.x + (tr.w - layout.width) * 0.5,
                        tr.y + (tr.h - layout.height) * 0.5,
                    ];
                    emit_glyphs(rt, builder, &layout, offset, t.text_color, clip);
                }
            }
        }
        Component::TextInput(t) => {
            // Фон: active при редактировании, hover при наведении. Текст
            // или плейсхолдер; каретка при редактировании, блинк ~1.5 Гц.
            let idx = rt.doc.find(&el.name);
            let editing = idx.is_some_and(|i| rt.edit.as_ref().is_some_and(|e| e.idx == i));
            let bg = if editing {
                t.active
            } else {
                match hover_state(rt, el) {
                    HoverState::Pressed | HoverState::Hovered | HoverState::Focused => t.hover,
                    HoverState::None => t.normal,
                }
            };
            builder.push(rect, white, bg, clip);
            let empty = t.value.is_empty();
            let shown = if empty { &t.placeholder } else { &t.value };
            if !shown.is_empty() {
                let layout = rt.fonts.layout(&t.font, t.size, shown, None);
                let offset = [
                    rect.x + TEXT_PAD_X,
                    rect.y + (rect.h - layout.height) * 0.5,
                ];
                let color = if empty { t.placeholder_color } else { t.text_color };
                emit_glyphs(rt, builder, &layout, offset, color, clip);
            }
            if editing && (rt.time * 1.5) as i32 % 2 == 0 {
                let caret = rt.edit.as_ref().map(|e| e.caret).unwrap_or(0);
                let layout = rt.fonts.layout(&t.font, t.size, &t.value, None);
                // x каретки: за глифом перед кареткой (глиф ≈ символ, MVP).
                let g_idx = t.value[..caret.min(t.value.len())].chars().count();
                let cx = rect.x
                    + TEXT_PAD_X
                    + if g_idx == 0 {
                        0.0
                    } else {
                        layout
                            .glyphs
                            .get(g_idx - 1)
                            .map(|g| g.x + g.w)
                            .unwrap_or(layout.width)
                    };
                builder.push(
                    UiRect {
                        x: cx,
                        y: rect.y + 4.0,
                        w: 1.5,
                        h: (rect.h - 8.0).max(1.0),
                    },
                    white,
                    t.caret_color,
                    clip,
                );
            }
        }
        Component::Dropdown(d) => {
            // Кнопка + (при open) строки списка вниз — оверлей в z документа.
            // Строка под курсором — hover, выбранная — active.
            let n = d.options.len();
            let rh = d.row_height.max(1.0);
            let idx = rt.doc.find(&el.name);
            let hovered_row = if d.open && idx.is_some_and(|i| rt.hover == Some(i)) {
                let row = ((rt.pointer[1] - rect.y) / rh).floor() as isize - 1;
                if row >= 0 && (row as usize) < n {
                    Some(row as usize)
                } else {
                    None
                }
            } else {
                None
            };
            let btn = UiRect { x: rect.x, y: rect.y, w: rect.w, h: rh.min(rect.h) };
            let btn_bg = if d.open {
                d.active
            } else {
                match hover_state(rt, el) {
                    HoverState::Pressed | HoverState::Hovered | HoverState::Focused => d.hover,
                    HoverState::None => d.normal,
                }
            };
            builder.push(btn, white, btn_bg, clip);
            let label = d.options.get(d.selected).cloned().unwrap_or_default();
            if !label.is_empty() {
                let layout = rt.fonts.layout(&d.font, d.size, &label, None);
                emit_glyphs(
                    rt,
                    builder,
                    &layout,
                    [btn.x + 8.0, btn.y + (btn.h - layout.height) * 0.5],
                    d.text_color,
                    clip,
                );
            }
            if !d.open {
                // Стрелка ▾ (U+25BE есть в дефолтном шрифте — паритет кнопки).
                let layout = rt.fonts.layout(&d.font, d.size, "▾", None);
                emit_glyphs(
                    rt,
                    builder,
                    &layout,
                    [btn.x + btn.w - 8.0 - layout.width, btn.y + (btn.h - layout.height) * 0.5],
                    d.text_color,
                    clip,
                );
            }
            if d.open {
                for (k, option) in d.options.iter().enumerate() {
                    let rr = UiRect {
                        x: rect.x,
                        y: rect.y + rh * (k as f32 + 1.0),
                        w: rect.w,
                        h: rh,
                    };
                    let bg = if Some(k) == hovered_row {
                        d.hover
                    } else if k == d.selected {
                        d.active
                    } else {
                        d.normal
                    };
                    builder.push(rr, white, bg, clip);
                    if !option.is_empty() {
                        let layout = rt.fonts.layout(&d.font, d.size, option, None);
                        emit_glyphs(
                            rt,
                            builder,
                            &layout,
                            [rr.x + 8.0, rr.y + (rr.h - layout.height) * 0.5],
                            d.text_color,
                            clip,
                        );
                    }
                }
            }
        }
        Component::ScrollView(sv) => {
            // Полосы прокрутки: track на всю зону, handle — доля видимой
            // части. Рисуются только когда контент больше вида.
            let bw = sv.bar_width.min(rect.w * 0.5).min(rect.h * 0.5);
            if bw <= 0.0 {
                return;
            }
            let content = l.content;
            let max_y = content[1] - rect.h;
            let max_x = content[0] - rect.w;
            if max_y > 0.0 {
                let track = UiRect {
                    x: rect.x + rect.w - bw,
                    y: rect.y,
                    w: bw,
                    h: rect.h,
                };
                builder.push(track, white, sv.bar_track, clip);
                let frac = (rect.h / content[1].max(1.0)).clamp(0.1, 1.0);
                let handle_h = rect.h * frac;
                let hy = rect.y + (rect.h - handle_h) * (sv.scroll_y / max_y).clamp(0.0, 1.0);
                builder.push(
                    UiRect { x: track.x, y: hy, w: bw, h: handle_h },
                    white,
                    sv.bar_handle,
                    clip,
                );
            }
            if max_x > 0.0 {
                let track = UiRect {
                    x: rect.x,
                    y: rect.y + rect.h - bw,
                    w: rect.w,
                    h: bw,
                };
                builder.push(track, white, sv.bar_track, clip);
                let frac = (rect.w / content[0].max(1.0)).clamp(0.1, 1.0);
                let handle_w = rect.w * frac;
                let hx = rect.x + (rect.w - handle_w) * (sv.scroll_x / max_x).clamp(0.0, 1.0);
                builder.push(
                    UiRect { x: hx, y: track.y, w: handle_w, h: bw },
                    white,
                    sv.bar_handle,
                    clip,
                );
            }
        }
        Component::Text(t) => {
            let layout =
                rt.fonts
                    .layout_tracked(&t.font, t.size, &t.value, None, t.letter_spacing);
            let dx = match t.align {
                TextAlign::Left => rect.x,
                TextAlign::Center => rect.x + (rect.w - layout.width) * 0.5,
                TextAlign::Right => rect.x + rect.w - layout.width,
            };
            // Свечение: полупрозрачный дубль тех же квадов ПОД основным
            // проходом. Батчер сортирует opaque (alpha >= 0.999) первыми —
            // с opaque-текстом дубль ушёл бы поверх, поэтому при включённом
            // свечении основной проход опускаем в прозрачную группу (0.998
            // неотличимо от opaque при альфа-бленде, но сохраняет z-порядок
            // пар).
            if t.glow[3] > 0.0 {
                emit_glyphs(rt, builder, &layout, [dx, rect.y], t.glow, clip);
                let mut main = t.color;
                if main[3] >= 0.999 {
                    main[3] = 0.998;
                }
                emit_glyphs(rt, builder, &layout, [dx, rect.y], main, clip);
            } else {
                emit_glyphs(rt, builder, &layout, [dx, rect.y], t.color, clip);
            }
        }
        Component::RichText(t) => {
            if t.segments.is_empty() {
                return;
            }
            let segs: Vec<(String, [f32; 4])> = t
                .segments
                .iter()
                .map(|s| (s.text.clone(), s.color))
                .collect();
            let layout = rt.fonts.layout_rich(&t.font, t.size, &segs, None);
            let dx = match t.align {
                TextAlign::Left => rect.x,
                TextAlign::Center => rect.x + (rect.w - layout.width) * 0.5,
                TextAlign::Right => rect.x + rect.w - layout.width,
            };
            // Тинт — белый: цвет глифа несёт сегмент.
            emit_glyphs(rt, builder, &layout, [dx, rect.y], [1.0; 4], clip);
        }
        Component::Image(img) => {
            if img.texture.is_empty() {
                return;
            }
            let key = AtlasKey::Image(img.texture.clone());
            match rt.atlas.uv(&key) {
                Some(uv) => builder.push(rect, uv, img.color, clip),
                None => rt.warn_once(
                    "ui-image-not-loaded",
                    &format!(
                        "UI-картинка «{}» не в атласе (загружает app при rebuild_ui)",
                        img.texture
                    ),
                ),
            }
        }
        Component::NineSlice(ns) => {
            if ns.texture.is_empty() {
                return;
            }
            let Some(slot) = rt.atlas.image_rect(&ns.texture) else {
                rt.warn_once(
                    "ui-image-not-loaded",
                    &format!(
                        "UI-картинка «{}» не в атласе (загружает app при rebuild_ui)",
                        ns.texture
                    ),
                );
                return;
            };
            emit_nine_slice(rt, builder, rect, slot, ns, clip);
        }
        Component::ListView(view) => {
            emit_collection_empty(rt, builder, el, rect, &view.collection, clip);
        }
        Component::GridView(view) => {
            emit_collection_empty(rt, builder, el, rect, &view.collection, clip);
        }
        Component::Canvas(_)
        | Component::LayoutBox(_)
        | Component::ClipRect(_)
        | Component::Tooltip(_)
        // Слот фрагмента: раскрывается миром до рантайма; дошедший сюда
        // (битый файл/цикл) — пустой контейнер.
        | Component::Fragment(_)
        | Component::Style(_) => {}
    }
}

fn emit_collection_empty(
    runtime: &mut UiRuntime,
    builder: &mut BatchBuilder,
    element: &UiElement,
    rect: UiRect,
    collection: &CollectionView,
    clip: Option<UiRect>,
) {
    if collection.empty_text.is_empty() {
        return;
    }
    let empty = runtime
        .item_presenters
        .iter()
        .find(|presenter| presenter.is_native_view() && presenter.host_name() == element.name)
        .and_then(|presenter| {
            runtime
                .view_models
                .instance(presenter.owner())
                .and_then(|model| model.collection(presenter.property()))
        })
        .is_none_or(|items| items.is_empty());
    if !empty {
        return;
    }
    let label = runtime
        .fonts
        .layout("default", 14.0, &collection.empty_text, None);
    emit_glyphs(
        runtime,
        builder,
        &label,
        [
            rect.x + collection.padding[0] + 8.0,
            rect.y + collection.padding[1] + 8.0,
        ],
        [0.72, 0.74, 0.78, 0.9],
        clip,
    );
}

/// Сторона SDF-плашки четверть-диска для скруглённых углов Panel (px).
/// Поле 64×64 + CORNER_PLATE_PAD с каждой стороны: паддинг продолжает
/// поле (считается той же формулой), поэтому билинейный заход за uv-край
/// внутреннего rect не цепляет соседний слот атласа.
const CORNER_PLATE_PX: u32 = 64 + 2 * CORNER_PLATE_PAD;
/// Паддинг плашки, px (обе стороны поля).
const CORNER_PLATE_PAD: u32 = 2;
/// Динамический диапазон поля, plate-px на единицу m (m = 0.5 ± d/(2·RANGE)).
const CORNER_PLATE_RANGE: f32 = 4.0;

/// SDF-плашка четверть-диска (для AtlasKey::CornerPlate): RGB = поле
/// расстояний к окружности (центр в нижнем правом углу плашки, r = 64
/// полевых px; внутри диска — к 1.0, снаружи — к 0.0, граница 0.5), A = 255.
/// Квад рисуется тою же MSDF-веткой, что глифы (median → alpha), поэтому
/// градации поля — как у glyphux-плашек, паритет CPU/GPU бесплатен.
pub(crate) fn corner_plate_rgba() -> (u32, u32, Vec<u8>) {
    let n = CORNER_PLATE_PX;
    let center = (
        CORNER_PLATE_PAD as f32 + 64.0,
        CORNER_PLATE_PAD as f32 + 64.0,
    );
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for py in 0..n {
        for px in 0..n {
            let d = (px as f32 + 0.5 - center.0).hypot(py as f32 + 0.5 - center.1);
            let m = (0.5 + (64.0 - d) / (2.0 * CORNER_PLATE_RANGE)).clamp(0.0, 1.0);
            let b = (m * 255.0).round() as u8;
            rgba.extend_from_slice(&[b, b, b, 255]);
        }
    }
    (n, n, rgba)
}

fn emit_panel(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    rect: UiRect,
    p: &Panel,
    white: [f32; 4],
    clip: Option<UiRect>,
) {
    emit_rounded_fill(rt, builder, rect, p.color, p.corner_radius, clip);
}

/// Скруглённая цветная заливка (Panel/Button/Tooltip): раскладка на 7
/// квадов. Прямые части (средняя колонна во всю высоту + две боковины
/// между углами) — обычные заливки; углы — четверть-диски из SDF-плашки
/// атласа тому же MSDF-путём, что глифы (extra = (1, range)): шейдер и
/// CPU-растр не тронуты. Плашка одна на атлас, печётся при первом
/// скруглённом эмите; uv зеркалится под каждый угол (плашка хранит диск
/// у нижнего правого угла). corner_radius зажимается до min(w, h)/2
/// (CSS border-radius): при пределе заливка — капсула.
fn emit_rounded_fill(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    rect: UiRect,
    color: [f32; 4],
    corner_radius: f32,
    clip: Option<UiRect>,
) {
    let r = corner_radius.clamp(0.0, rect.w.min(rect.h) * 0.5);
    if r <= 0.0 {
        builder.push(rect, rt.atlas.white_uv(), color, clip);
        return;
    }
    let white = rt.atlas.white_uv();
    let key = crate::atlas::AtlasKey::CornerPlate;
    if rt.atlas.uv(&key).is_none() {
        let (w, h, rgba) = corner_plate_rgba();
        let _ = rt.atlas.glyph_slot(key.clone(), w, h, Some(rgba));
    }
    let Some(uv) = rt.atlas.uv(&key) else {
        rt.warn_once("ui-atlas-full", "UI-атлас переполнен");
        return;
    };
    // Внутренний rect поля внутри слота: 2px паддинга по краям плашки
    // делают бесследным билинейный заход за uv-край (соседний слот).
    let (su0, sv0, su1, sv1) = (uv[0], uv[1], uv[2], uv[3]);
    let pad = CORNER_PLATE_PAD as f32 / CORNER_PLATE_PX as f32;
    let (iu0, iv0, iu1, iv1) = (
        su0 + pad * (su1 - su0),
        sv0 + pad * (sv1 - sv0),
        su1 - pad * (su1 - su0),
        sv1 - pad * (sv1 - sv0),
    );
    let [x, y, w, h] = [rect.x, rect.y, rect.w, rect.h];
    // Прямые части.
    builder.push(
        UiRect {
            x: x + r,
            y,
            w: w - 2.0 * r,
            h,
        },
        white,
        color,
        clip,
    );
    builder.push(
        UiRect {
            x,
            y: y + r,
            w: r,
            h: h - 2.0 * r,
        },
        white,
        color,
        clip,
    );
    builder.push(
        UiRect {
            x: x + w - r,
            y: y + r,
            w: r,
            h: h - 2.0 * r,
        },
        white,
        color,
        clip,
    );
    // Углы. range_screen = r/8: baked-поле крутится на 1/(2·RANGE) за
    // plate-px (см. corner_plate_rgba), масштаб плашки 64/r → градиент
    // на экране ~1 px (паритет AA у глифов). Плашка хранит диск у своего
    // нижнего правого угла; центр дуги панели — во ВНУТРЕННЕМ углу квада,
    // поэтому зеркалим uv так, чтобы диск встал к внутреннему углу:
    // TL — без зеркала, TR — по u, BL — по v, BR — по обеим.
    let extra = [1.0, r / 8.0];
    let corners = [
        (UiRect { x, y, w: r, h: r }, [iu0, iv0, iu1, iv1]),
        (
            UiRect {
                x: x + w - r,
                y,
                w: r,
                h: r,
            },
            [iu1, iv0, iu0, iv1],
        ),
        (
            UiRect {
                x,
                y: y + h - r,
                w: r,
                h: r,
            },
            [iu0, iv1, iu1, iv0],
        ),
        (
            UiRect {
                x: x + w - r,
                y: y + h - r,
                w: r,
                h: r,
            },
            [iu1, iv1, iu0, iv0],
        ),
    ];
    for (cr, quv) in corners {
        builder.push_extra(cr, quv, color, extra, clip);
    }
}

/// Сетка 3×3 nine-slice (Этап 4.7): углы 1:1 в px исходника, рёбра/центр
/// растянуты на остаток rect'а. Insets, не влезающие в rect по сумме,
/// сжимаются пропорционально (fit_edges) — без наложения углов.
fn emit_nine_slice(
    rt: &UiRuntime,
    builder: &mut BatchBuilder,
    rect: UiRect,
    slot: crate::atlas::AtlasRect,
    ns: &NineSlice,
    clip: Option<UiRect>,
) {
    let (sw, sh) = (slot.w, slot.h);
    let [il, it, ir, ib] = ns.insets;
    let (dl, dr) = fit_edges(il, ir, rect.w);
    let (dt, db) = fit_edges(it, ib, rect.h);
    // Dest-точки сетки.
    let dx = [rect.x, rect.x + dl, rect.x + rect.w - dr, rect.x + rect.w];
    let dy = [rect.y, rect.y + dt, rect.y + rect.h - db, rect.y + rect.h];
    // Source-точки (px внутри слота); s1 <= s2 — иначе центр «переворачивается».
    let sx1 = il.max(0.0).min(sw);
    let sx2 = (sw - ir.max(0.0)).max(sx1).min(sw);
    let sy1 = it.max(0.0).min(sh);
    let sy2 = (sh - ib.max(0.0)).max(sy1).min(sh);
    let sx = [0.0, sx1, sx2, sw];
    let sy = [0.0, sy1, sy2, sh];
    for j in 0..3 {
        for i in 0..3 {
            let d = UiRect {
                x: dx[i],
                y: dy[j],
                w: dx[i + 1] - dx[i],
                h: dy[j + 1] - dy[j],
            };
            if d.w <= 0.0 || d.h <= 0.0 {
                continue;
            }
            let s = crate::atlas::AtlasRect {
                x: slot.x + sx[i],
                y: slot.y + sy[j],
                w: sx[i + 1] - sx[i],
                h: sy[j + 1] - sy[j],
            };
            builder.push(d, rt.atlas.uv_rect(s), ns.color, clip);
        }
    }
}

/// Insets одной оси, влезающие в total: как есть; не влезают — пропорциональный
/// сжим кромок (центр не отрицателен).
fn fit_edges(a: f32, b: f32, total: f32) -> (f32, f32) {
    let a = a.max(0.0);
    let b = b.max(0.0);
    if a + b <= total {
        (a, b)
    } else {
        let k = total / (a + b);
        (a * k, b * k)
    }
}

#[derive(PartialEq)]
enum HoverState {
    None,
    Hovered,
    Pressed,
    /// Фокус клавиатурной навигации (Этап 4.4) — подсветка как hover.
    Focused,
}

fn hover_state(rt: &UiRuntime, el: &UiElement) -> HoverState {
    let Some(laid) = rt.laid.as_ref() else {
        return HoverState::None;
    };
    let Some(i) = rt.doc.find(&el.name) else {
        return HoverState::None;
    };
    if rt.pressed == Some(i) {
        HoverState::Pressed
    } else if rt.hover == Some(i) {
        HoverState::Hovered
    } else if rt.focus == Some(i) {
        HoverState::Focused
    } else {
        HoverState::None
    }
}

/// Квады глифов раскладки: atlas-промах → растеризация → дельта.
/// MSDF-глиф: плашка копируется в атлас один раз на (шрифт, glyph_id) —
/// на все кегли; uv квада — inner-rect плашки (паритет GPU/CPU в
/// median-триселекте, см. ui.wgsl).
fn emit_glyphs(
    rt: &mut UiRuntime,
    builder: &mut BatchBuilder,
    layout: &crate::text::TextLayout,
    offset: [f32; 2],
    color: [f32; 4],
    clip: Option<UiRect>,
) {
    for g in &layout.glyphs {
        // Итоговый тинт = цвет компонента × цвет сегмента (RichText; у
        // обычного текста сегмент — белый).
        let c = [
            color[0] * g.color[0],
            color[1] * g.color[1],
            color[2] * g.color[2],
            color[3] * g.color[3],
        ];
        let rect = UiRect {
            x: offset[0] + g.x,
            y: offset[1] + g.y,
            w: g.w,
            h: g.h,
        };
        if let Some(m) = g.msdf {
            let slot_key = AtlasKey::Glyph(((m.font_idx as u64) << 32) | m.glyph_id as u64);
            if rt.atlas.uv(&slot_key).is_none() {
                let plate = rt
                    .fonts
                    .msdf_font(m.font_idx)
                    .and_then(|f| f.plate_rgba(m.glyph_id));
                match plate {
                    Some((w, h, rgba)) => {
                        let _ = rt.atlas.glyph_slot(slot_key.clone(), w, h, Some(rgba));
                    }
                    None => {
                        rt.warn_once("msdf-plate", "UI-текст: плашка MSDF не найдена");
                        continue;
                    }
                }
            }
            let Some(uv) = rt.atlas.uv(&slot_key) else {
                rt.warn_once("glyph-atlas-full", "UI-атлас переполнен");
                continue;
            };
            let Some(font) = rt.fonts.msdf_font(m.font_idx) else {
                continue;
            };
            let Some(mg) = font.glyphs.get(&m.glyph_id) else {
                continue;
            };
            // Inner-rect плашки → uv (нормирован внутрь uv-rect слота).
            let p = font.plate_px as f32;
            let du = uv[2] - uv[0];
            let dv = uv[3] - uv[1];
            let quv = [
                uv[0] + mg.inner[0] / p * du,
                uv[1] + mg.inner[1] / p * dv,
                uv[0] + mg.inner[2] / p * du,
                uv[1] + mg.inner[3] / p * dv,
            ];
            builder.push_extra(rect, quv, c, [1.0, m.range_screen], clip);
            continue;
        }
        let mut hasher = DefaultHasher::new();
        g.cache_key.hash(&mut hasher);
        let key = AtlasKey::Glyph(hasher.finish());
        if rt.atlas.uv(&key).is_none() {
            match rt.fonts.rasterize(g.cache_key) {
                Some(r) => {
                    let _ = rt.atlas.glyph_slot(key.clone(), r.w, r.h, Some(r.rgba));
                }
                None => {
                    rt.warn_once("glyph-raster", "UI-текст: глиф не растеризовался");
                    continue;
                }
            }
        }
        let Some(uv) = rt.atlas.uv(&key) else {
            rt.warn_once("glyph-atlas-full", "UI-атлас переполнен");
            continue;
        };
        builder.push(rect, uv, c, clip);
    }
}

// ─── свойства ───────────────────────────────────────────────────────────────

fn set_component_field(c: &mut Component, comp: &str, field: &str, value: &UiValue) -> bool {
    macro_rules! f32_field {
        ($dst:expr) => {
            match value {
                UiValue::F32(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! str_field {
        ($dst:expr) => {
            match value {
                UiValue::Str(v) => {
                    *$dst = v.clone();
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! bool_field {
        ($dst:expr) => {
            match value {
                UiValue::Bool(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! color_field {
        ($dst:expr) => {
            match value {
                UiValue::Color(v) => {
                    *$dst = *v;
                    return true;
                }
                _ => return false,
            }
        };
    }
    macro_rules! field {
        ($b:ident, { $($name:literal => $dst:expr,)* }) => {
            match field {
                $( $name => { let _ = &$b; $dst } )*
                _ => return false,
            }
        };
    }
    match (comp, c) {
        ("style", Component::Style(b)) => field!(b, {
            "disabled" => bool_field!(&mut b.disabled),
            "selected" => bool_field!(&mut b.selected),
        }),
        ("text", Component::Text(b)) => field!(b, {
            "value" => str_field!(&mut b.value),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "color" => color_field!(&mut b.color),
            "letter_spacing" => f32_field!(&mut b.letter_spacing),
            "glow" => color_field!(&mut b.glow),
        }),
        ("panel", Component::Panel(b)) => field!(b, {
            "color" => color_field!(&mut b.color),
            "corner_radius" => f32_field!(&mut b.corner_radius),
        }),
        ("glass_panel", Component::GlassPanel(b)) => field!(b, {
            "tint" => color_field!(&mut b.tint),
            "blur_radius" => f32_field!(&mut b.blur_radius),
            "refraction_strength" => f32_field!(&mut b.refraction_strength),
            "corner_radius" => f32_field!(&mut b.corner_radius),
            "border_width" => f32_field!(&mut b.border_width),
            "border_opacity" => f32_field!(&mut b.border_opacity),
        }),
        ("button", Component::Button(b)) => field!(b, {
            "text" => str_field!(&mut b.text),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "pressed" => color_field!(&mut b.pressed),
            "text_color" => color_field!(&mut b.text_color),
            "corner_radius" => f32_field!(&mut b.corner_radius),
            // Текстуры: set работает только с уже загруженными в атлас
            // (т.е. упомянутыми в документе) — регистрация при rebuild_ui.
            "image" => str_field!(&mut b.image),
            "hover_image" => str_field!(&mut b.hover_image),
            "pressed_image" => str_field!(&mut b.pressed_image),
        }),
        ("checkbox", Component::CheckBox(b)) => field!(b, {
            "checked" => bool_field!(&mut b.checked),
            "text" => str_field!(&mut b.text),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "box_size" => f32_field!(&mut b.box_size),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "check" => color_field!(&mut b.check),
            "text_color" => color_field!(&mut b.text_color),
        }),
        ("progress_bar", Component::ProgressBar(b)) => field!(b, {
            "value" => f32_field!(&mut b.value),
            "fill" => color_field!(&mut b.fill),
            "back" => color_field!(&mut b.back),
        }),
        ("slider", Component::Slider(b)) => field!(b, {
            "value" => f32_field!(&mut b.value),
            "min" => f32_field!(&mut b.min),
            "max" => f32_field!(&mut b.max),
            "step" => f32_field!(&mut b.step),
            "track_height" => f32_field!(&mut b.track_height),
            "handle_size" => f32_field!(&mut b.handle_size),
            "fill" => color_field!(&mut b.fill),
            "back" => color_field!(&mut b.back),
            "handle" => color_field!(&mut b.handle),
        }),
        ("scroll_view", Component::ScrollView(b)) => field!(b, {
            "scroll_x" => f32_field!(&mut b.scroll_x),
            "scroll_y" => f32_field!(&mut b.scroll_y),
            "fit_parent_height" => bool_field!(&mut b.fit_parent_height),
            "wheel_step" => f32_field!(&mut b.wheel_step),
            "bar_width" => f32_field!(&mut b.bar_width),
            "bar_track" => color_field!(&mut b.bar_track),
            "bar_handle" => color_field!(&mut b.bar_handle),
        }),
        ("list_view", Component::ListView(view)) if field == "selected_key" => {
            selected_key_field(&mut view.collection, value)
        }
        ("grid_view", Component::GridView(view)) if field == "selected_key" => {
            selected_key_field(&mut view.collection, value)
        }
        ("radio_button", Component::RadioButton(b)) => field!(b, {
            "checked" => bool_field!(&mut b.checked),
            "text" => str_field!(&mut b.text),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "group" => str_field!(&mut b.group),
            "box_size" => f32_field!(&mut b.box_size),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "check" => color_field!(&mut b.check),
            "text_color" => color_field!(&mut b.text_color),
        }),
        ("tabs", Component::Tabs(b)) => {
            // active — индекс: из графов числом (f32, округление вниз).
            if field == "active" {
                match value {
                    UiValue::F32(v) => {
                        b.active = (*v).max(0.0) as usize;
                        return true;
                    }
                    _ => return false,
                }
            }
            field!(b, {
                "header_height" => f32_field!(&mut b.header_height),
                "size" => f32_field!(&mut b.size),
                "font" => str_field!(&mut b.font),
                "normal" => color_field!(&mut b.normal),
                "hover" => color_field!(&mut b.hover),
                "active_color" => color_field!(&mut b.active_color),
                "text_color" => color_field!(&mut b.text_color),
            })
        }
        ("text_input", Component::TextInput(b)) => field!(b, {
            "value" => str_field!(&mut b.value),
            "placeholder" => str_field!(&mut b.placeholder),
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "normal" => color_field!(&mut b.normal),
            "hover" => color_field!(&mut b.hover),
            "active" => color_field!(&mut b.active),
            "text_color" => color_field!(&mut b.text_color),
            "placeholder_color" => color_field!(&mut b.placeholder_color),
            "caret_color" => color_field!(&mut b.caret_color),
        }),
        ("dropdown", Component::Dropdown(b)) => {
            // selected — индекс: из графов числом (как tabs.active).
            if field == "selected" {
                match value {
                    UiValue::F32(v) => {
                        b.selected = (*v).max(0.0) as usize;
                        return true;
                    }
                    _ => return false,
                }
            }
            field!(b, {
                "row_height" => f32_field!(&mut b.row_height),
                "size" => f32_field!(&mut b.size),
                "font" => str_field!(&mut b.font),
                "normal" => color_field!(&mut b.normal),
                "hover" => color_field!(&mut b.hover),
                "active" => color_field!(&mut b.active),
                "text_color" => color_field!(&mut b.text_color),
            })
        }
        ("image", Component::Image(b)) => field!(b, {
            "texture" => str_field!(&mut b.texture),
            "color" => color_field!(&mut b.color),
        }),
        ("nine_slice", Component::NineSlice(b)) => field!(b, {
            "texture" => str_field!(&mut b.texture),
            "color" => color_field!(&mut b.color),
        }),
        ("tooltip", Component::Tooltip(b)) => field!(b, {
            "text" => str_field!(&mut b.text),
            "delay_ms" => match value {
                UiValue::F32(v) => {
                    b.delay_ms = (*v).max(0.0) as u32;
                    return true;
                }
                _ => return false,
            },
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
            "bg" => color_field!(&mut b.bg),
            "text_color" => color_field!(&mut b.text_color),
            "corner_radius" => f32_field!(&mut b.corner_radius),
        }),
        ("scroll_bar", Component::ScrollBar(b)) => field!(b, {
            "value" => f32_field!(&mut b.value),
            "vertical" => bool_field!(&mut b.vertical),
            "thickness" => f32_field!(&mut b.thickness),
            "wheel_step" => f32_field!(&mut b.wheel_step),
            "track" => color_field!(&mut b.track),
            "handle" => color_field!(&mut b.handle),
        }),
        ("rich_text", Component::RichText(b)) => field!(b, {
            "size" => f32_field!(&mut b.size),
            "font" => str_field!(&mut b.font),
        }),
        _ => false,
    }
}

fn selected_key_field(view: &mut CollectionView, value: &UiValue) -> bool {
    if view.selection_mode == CollectionSelectionMode::None {
        return false;
    }
    match value {
        UiValue::Str(value) => {
            if value.is_empty() {
                view.selected_keys.clear();
                return true;
            }
            if let Ok(key) = value.parse::<u64>() {
                if key == 0 {
                    return false;
                }
                view.selected_keys = vec![key];
                return true;
            }
            false
        }
        _ => false,
    }
}

fn collection_field(view: &CollectionView, field: &str) -> Option<UiValue> {
    match field {
        "selected_key" => Some(UiValue::Str(
            view.selected_keys
                .last()
                .map(|key| key.to_string())
                .unwrap_or_default(),
        )),
        "selected_count" => Some(UiValue::F32(view.selected_keys.len() as f32)),
        _ => None,
    }
}

fn get_component_field(c: &Component, comp: &str, field: &str) -> Option<UiValue> {
    match (comp, c) {
        ("style", Component::Style(b)) => match field {
            "disabled" => Some(UiValue::Bool(b.disabled)),
            "selected" => Some(UiValue::Bool(b.selected)),
            _ => None,
        },
        ("text", Component::Text(b)) => match field {
            "value" => Some(UiValue::Str(b.value.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "color" => Some(UiValue::Color(b.color)),
            "letter_spacing" => Some(UiValue::F32(b.letter_spacing)),
            "glow" => Some(UiValue::Color(b.glow)),
            _ => None,
        },
        ("panel", Component::Panel(b)) => match field {
            "color" => Some(UiValue::Color(b.color)),
            "corner_radius" => Some(UiValue::F32(b.corner_radius)),
            _ => None,
        },
        ("glass_panel", Component::GlassPanel(b)) => match field {
            "tint" => Some(UiValue::Color(b.tint)),
            "blur_radius" => Some(UiValue::F32(b.blur_radius)),
            "refraction_strength" => Some(UiValue::F32(b.refraction_strength)),
            "corner_radius" => Some(UiValue::F32(b.corner_radius)),
            "border_width" => Some(UiValue::F32(b.border_width)),
            "border_opacity" => Some(UiValue::F32(b.border_opacity)),
            _ => None,
        },
        ("button", Component::Button(b)) => match field {
            "text" => Some(UiValue::Str(b.text.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "pressed" => Some(UiValue::Color(b.pressed)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            "corner_radius" => Some(UiValue::F32(b.corner_radius)),
            "image" => Some(UiValue::Str(b.image.clone())),
            "hover_image" => Some(UiValue::Str(b.hover_image.clone())),
            "pressed_image" => Some(UiValue::Str(b.pressed_image.clone())),
            _ => None,
        },
        ("checkbox", Component::CheckBox(b)) => match field {
            "checked" => Some(UiValue::Bool(b.checked)),
            "text" => Some(UiValue::Str(b.text.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "box_size" => Some(UiValue::F32(b.box_size)),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "check" => Some(UiValue::Color(b.check)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("progress_bar", Component::ProgressBar(b)) => match field {
            "value" => Some(UiValue::F32(b.value)),
            "fill" => Some(UiValue::Color(b.fill)),
            "back" => Some(UiValue::Color(b.back)),
            _ => None,
        },
        ("slider", Component::Slider(b)) => match field {
            "value" => Some(UiValue::F32(b.value)),
            "min" => Some(UiValue::F32(b.min)),
            "max" => Some(UiValue::F32(b.max)),
            "step" => Some(UiValue::F32(b.step)),
            "track_height" => Some(UiValue::F32(b.track_height)),
            "handle_size" => Some(UiValue::F32(b.handle_size)),
            "fill" => Some(UiValue::Color(b.fill)),
            "back" => Some(UiValue::Color(b.back)),
            "handle" => Some(UiValue::Color(b.handle)),
            _ => None,
        },
        ("scroll_view", Component::ScrollView(b)) => match field {
            "scroll_x" => Some(UiValue::F32(b.scroll_x)),
            "scroll_y" => Some(UiValue::F32(b.scroll_y)),
            "fit_parent_height" => Some(UiValue::Bool(b.fit_parent_height)),
            "wheel_step" => Some(UiValue::F32(b.wheel_step)),
            "bar_width" => Some(UiValue::F32(b.bar_width)),
            "bar_track" => Some(UiValue::Color(b.bar_track)),
            "bar_handle" => Some(UiValue::Color(b.bar_handle)),
            _ => None,
        },
        ("list_view", Component::ListView(view)) => collection_field(&view.collection, field),
        ("grid_view", Component::GridView(view)) => collection_field(&view.collection, field),
        ("radio_button", Component::RadioButton(b)) => match field {
            "checked" => Some(UiValue::Bool(b.checked)),
            "text" => Some(UiValue::Str(b.text.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "group" => Some(UiValue::Str(b.group.clone())),
            "box_size" => Some(UiValue::F32(b.box_size)),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "check" => Some(UiValue::Color(b.check)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("tabs", Component::Tabs(b)) => match field {
            "active" => Some(UiValue::F32(b.active as f32)),
            "header_height" => Some(UiValue::F32(b.header_height)),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "active_color" => Some(UiValue::Color(b.active_color)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("text_input", Component::TextInput(b)) => match field {
            "value" => Some(UiValue::Str(b.value.clone())),
            "placeholder" => Some(UiValue::Str(b.placeholder.clone())),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "active" => Some(UiValue::Color(b.active)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            "placeholder_color" => Some(UiValue::Color(b.placeholder_color)),
            "caret_color" => Some(UiValue::Color(b.caret_color)),
            _ => None,
        },
        ("dropdown", Component::Dropdown(b)) => match field {
            "selected" => Some(UiValue::F32(b.selected as f32)),
            "row_height" => Some(UiValue::F32(b.row_height)),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "normal" => Some(UiValue::Color(b.normal)),
            "hover" => Some(UiValue::Color(b.hover)),
            "active" => Some(UiValue::Color(b.active)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            _ => None,
        },
        ("image", Component::Image(b)) => match field {
            "texture" => Some(UiValue::Str(b.texture.clone())),
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        ("nine_slice", Component::NineSlice(b)) => match field {
            "texture" => Some(UiValue::Str(b.texture.clone())),
            "color" => Some(UiValue::Color(b.color)),
            _ => None,
        },
        ("tooltip", Component::Tooltip(b)) => match field {
            "text" => Some(UiValue::Str(b.text.clone())),
            "delay_ms" => Some(UiValue::F32(b.delay_ms as f32)),
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            "bg" => Some(UiValue::Color(b.bg)),
            "text_color" => Some(UiValue::Color(b.text_color)),
            "corner_radius" => Some(UiValue::F32(b.corner_radius)),
            _ => None,
        },
        ("scroll_bar", Component::ScrollBar(b)) => match field {
            "value" => Some(UiValue::F32(b.value)),
            "vertical" => Some(UiValue::Bool(b.vertical)),
            "thickness" => Some(UiValue::F32(b.thickness)),
            "wheel_step" => Some(UiValue::F32(b.wheel_step)),
            "track" => Some(UiValue::Color(b.track)),
            "handle" => Some(UiValue::Color(b.handle)),
            _ => None,
        },
        ("rich_text", Component::RichText(b)) => match field {
            "size" => Some(UiValue::F32(b.size)),
            "font" => Some(UiValue::Str(b.font.clone())),
            _ => None,
        },
        _ => None,
    }
}
