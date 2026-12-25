//! Редактор шейдер-графов (этап SG6): плавающее окно на egui-snarl.
//!
//! Модель графа — [`ShaderGraph`] (graphon_render); snarl хранит живую копию
//! нод и позиции. После каждого кадра модель пересобирается из snarl;
//! структурные правки пишутся в undo снапшотами YAML-текста .gsg
//! (Command::ShaderGraph, цепочка сливается по rel). Запись на диск —
//! кнопка «Сохранить».

use egui_snarl::ui::{AnyPins, PinInfo, PinWireInfo, SnarlPin, SnarlStyle, SnarlViewer, WireStyle};
use egui_snarl::{InPin, InPinId, OutPin, OutPinId, Snarl};
use std::collections::HashMap;

use graphon_render::shader_graph::{
    self, SgCmp, SgKind, SgMipMode, SgNode, SgNodeKind, SgNormalSpace, SgParamType, SgPortVal,
    SgSmpAniso, SgSmpFilter, SgSmpWrap, SgTexType, SgType, ShaderGraph,
};

use crate::editor::windows::{DockSide, DockSpec};
use crate::editor::EditorSession;
use crate::toast::Kind;
use crate::world::World;

use crate::content_browser::previews_lock;

const SHADER_SPEC: DockSpec = DockSpec {
    panel_id: "shader_graph_dock",
    side: DockSide::Bottom,
    panel_default: 380.0,
    panel_min: 220.0,
    win_width: 920.0,
    win_size: Some([920.0, 640.0]),
    win_pos: None,
    // Стрелка сворачивания отключена: пин прикрепления рисуется поверх неё
    // и съедает клик — окно вместо сворачивания уходило в док (баг
    // «при сворачивании/разворачивании размер не сохраняется»).
    collapsible: false,
    pin: Some(("pin_shader_graph", "Прикрепить «Шейдер-граф» (нижний док)")),
};

// === этап R9: механический вынос без изменения логики ===
mod arrange;
#[cfg(test)]
mod blackboard_tests;
#[cfg(test)]
mod post_stage_tests;
mod state;
#[cfg(test)]
mod tests;
mod ui;
mod viewer;

pub(crate) use arrange::*;
pub(crate) use state::*;
pub use state::{save_open_graph, PanelState};
pub(crate) use ui::*;
pub use ui::{docked_ui, show};
pub(crate) use viewer::*;
