//! Шейдер-графы (этап SG1) — модель узлов, кодогенерация WGSL, формат .gsg.
//!
//! Граф — чистый dataflow-DAG (пул-модель, без exec-линий): рёбра несут
//! значения, вычисление идёт от выхода [`SgNodeKind::SurfaceOutput`] назад.
//! Кодогенерация — сшивка выражений: каждая достижимая нода даёт `let
//! sg{id}_{порт} = …;` в топологическом порядке, блок между маркерами
//! `%SG_BEGIN%`/`%SG_END%` в mesh.wgsl заменяется на сгенерированный.
//! Пустой граф регенерирует семантику дефолтного пути (тот же набор
//! переменных sg_albedo/sg_rough/sg_metal/sg_emissive).
//!
//! Файл .gsg — YAML (serde_yaml_ng, канонический писатель как у .ges):
//! узел несёт `kind` (внутренний тег enum) + собственные параметры,
//! рёбра — ссылки (узел, порт). Порты нумеруются с 0.

mod catalog;
mod codegen;
mod relief_depth;
mod migration;
mod model;
mod parameter_arena;
mod parameter_gpu;
mod parameter_material;
mod parameter_runtime;
mod params;
mod repeat;
mod sample_image;
mod subgraph;
mod templates;

pub use catalog::{NodeMaker, NODE_MENU};
pub use codegen::*;
pub use migration::{
    has_legacy_texture_nodes, is_legacy_texture_candidate, migrate_legacy_textures, MigrationError,
    MigrationReport,
};
pub use model::*;
pub use parameter_arena::*;
pub use parameter_gpu::*;
pub use parameter_material::*;
pub use parameter_runtime::*;
pub use params::*;
pub use repeat::{expand_repeat_cores, lower_repeats, prepare_graph};
pub use sample_image::SgSampleView;
pub use subgraph::{collapse, collapsible, dissolve, flatten, max_node_id};
pub use templates::*;

#[cfg(test)]
mod tests;
