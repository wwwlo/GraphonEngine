//! Универсальный импорт .wgsl ↔ свободный граф (SG20a).
//!
//! В противоположность [`crate::shader_graph_import`] (точный round-trip
//! кодоген-файлов) этот модуль берёт ЛЮБОЙ рукописный шейдер: исходник
//! разбирается фронтендом naga (`wgsl-in`), и entry-функция лоузерится в
//! DAG стандартных нод. Класс графа — [`crate::shader_graph::SgKind::Free`];
//! ресурсы `@group/@binding` снимаются с исходника в
//! [`crate::shader_graph::SgResource`], кодоген экспорта — [`free_source`].
//!
//! Контракт честных потерь (как в SG14, восстановление — до нормальной
//! формы):
//! • имена локальных `let` не живут в графе (в naga IR они нужны только
//!   для текста ошибок — тоже опущены);
//! • if/return-лестницы, `var` с условным присваиванием и циклы — SG20b,
//!   пока [`FreeImportError::UnsupportedConstruct`] с номером строки
//!   ИСХОДНИКА (импорты раскрываются с картой смещений строк);
//! • целые типы — SG20c, текстуры/буферы как операнды — SG20d, вызовы
//!   функций и матрицы — SG20e.
//!
//! Самопроверка: импортированный граф регенерируется [`free_source`] и
//! прогоняется через naga — расхождение = [`FreeImportError::Inconsistent`].

use std::collections::{BTreeMap, BTreeSet};

use naga::{
    AddressSpace, BinaryOperator, DerivativeAxis, Expression, ImageClass, ImageDimension,
    MathFunction, Module, ScalarKind, SwizzleComponent, TypeInner, UnaryOperator, VectorSize,
};

use crate::shader_graph::{
    fmt_f32_public, SgCmp, SgConst, SgEdge, SgFnPin, SgInt, SgKind, SgNode, SgNodeKind,
    SgParamValue, SgResource, SgResourceClass, SgType, ShaderGraph, SG_VERSION,
};
use crate::shader_graph_import::shader_graph_layout;

// ─── Ошибки ──────────────────────────────────────────────────────────────


// === этап R3: механический вынос без изменения логики ===
mod naga_types;
mod lower;
mod entry;
mod emit;
#[cfg(test)]
mod tests;

pub use entry::{wgsl_to_free_graph, FreeImportError};
pub use emit::{free_source, free_source_surface, is_free_surface, used_fn_bodies};
pub(crate) use naga_types::*;
pub(crate) use lower::*;
