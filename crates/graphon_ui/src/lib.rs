//! Игровой UI: retained-ядро (модель `.gui`, layout, батчер, текст, ввод).
//!
//! Модели взяты из LyShine (O3DE): элемент = Transform2D (anchors+offsets) +
//! компоненты-данные; дерево плоское (parent по имени), порядок элементов =
//! z-порядок рисования. Рендер-нейтрально: `UiRuntime::bake` выдаёт
//! [`RenderFrame`] (вершины в пикселях, батчи со scissor, дельты атласа) —
//! GPU-часть живёт в graphon_render (пасс `ui_overlay`).
//!
//! Этап 1 (docs/ui.md): Panel/Text/Button/ProgressBar/LayoutBox(V/H/Stack)/
//! ClipRect. Image/NineSlice/CheckBox/Slider — следующие волны (Image ждёт
//! доставку текстур рендера в атлас, дизайнер — Этап 2).

mod atlas;
mod batch;
mod layout;
mod model;
mod render;
mod runtime;
mod text;

pub use atlas::{Atlas, AtlasDelta, AtlasKey};
pub use batch::{RenderBatch, RenderFrame, UiVertex};
pub use layout::{ElementLayout, LayoutResult, UiRect};
pub use model::*;
pub use render::{rasterize, UiView};
pub use runtime::{UiEvent, UiEventKind, UiNavKey, UiRuntime, UiValue};
pub use text::CosmicFonts;

#[cfg(test)]
mod tests;
