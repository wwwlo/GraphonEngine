//! Игровой UI: retained-ядро (модель `.gui`, layout, батчер, текст, ввод).
//!
//! Модели взяты из LyShine (O3DE): элемент = Transform2D (anchors+offsets) +
//! компоненты-данные; дерево плоское (parent по имени), порядок элементов =
//! z-порядок рисования. Рендер-нейтрально: `UiRuntime::bake` выдаёт
//! [`RenderFrame`] (вершины в пикселях, батчи со scissor, дельты атласа) —
//! GPU-часть живёт в graphon_render (пасс `ui_overlay`).
//!
//! Этап 1 (docs/ui.md): Panel/Text/Button/ProgressBar/LayoutBox(V/H/Stack)/
//! ClipRect; Этап 4.7 — Image/NineSlice (картинки в атласе, грузит app);
//! 4.12 — CheckBox/Slider; волна 11-18 — ScrollView (клип-цепь + колесо),
//! RadioButton (группы), Tabs (полоса заголовков), LayoutKind::Grid,
//! UiDocument::duplicate_subtree (дизайнер); вторая часть волны —
//! TextInput (каретка/Ime/редактирующие клавиши) и Dropdown (open-оверлей);
//! волна 11-19 — Tooltip (hover/фокус ≥ delay, поверх всех), ScrollBar
//! (0..1: драг/клик/колесо/стрелки), RichText (цветные сегменты по
//! байтовым смещениям кластеров), element-level путь «элемент.visible»;
//! волна 3 MSDF (docs/ui.md) — плашки `.gtex`-шрифтов, квады из em-bounds,
//! median-триселект в шейдере и CPU-растре.

mod atlas;
mod batch;
mod binding;
mod item_template;
mod layout;
mod model;
mod msdf;
mod observable;
mod render;
mod runtime;
mod style;
mod style_runtime;
mod text;
mod validation;
mod view_model;
mod virtual_list;

pub use atlas::{Atlas, AtlasDelta, AtlasKey};
pub use batch::{RenderBatch, RenderFrame, UiVertex};
pub use layout::{ElementLayout, LayoutResult, UiRect};
pub use model::*;
pub use msdf::{MsdfFont, MsdfGlyph};
pub use render::{rasterize, UiView};
pub use runtime::{UiEvent, UiEventKind, UiNavKey, UiRuntime, UiValue, UiVirtualizationStats};
pub use style::*;
pub use style_runtime::*;
pub use text::CosmicFonts;
pub use validation::{UiIssue, UiIssueSeverity};

#[cfg(test)]
mod tests;

pub use binding::{UiBindingMode, UiBindingSpec, UiBindingTrigger, UiBindingWrite};
pub use view_model::{
    UiDataContext, UiViewModelInstance, UiViewModelRegistry, UiViewModelSchema, UiVmChange,
    UiVmOwnerSnapshot, UiVmProperty, UiVmPropertyId, UiVmPropertySnapshot, UiVmSavedValue,
    UiVmSubscription, UiVmType, UiVmValue,
};

pub use observable::{
    UiCollectionChange, UiCollectionCommand, UiCollectionDelta, UiCollectionItem,
    UiCollectionMessage, UiCollectionQueue, UiItemId, UiObservableCollection,
};

pub use item_template::{
    resolve_item_field, UiCollectionLayout, UiItemDataContext, UiItemFieldBinding, UiItemPresenter,
    UiItemTemplate, UiItemTemplateLibrary, UiItemTemplateMount, UiNestedItemTemplate,
};

pub use virtual_list::{collection_extent, visible_grid_indices, visible_items, UiVisibleRange};
