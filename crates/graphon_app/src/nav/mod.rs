//! Навигация: запекание навмеша Recast-стилем и поиск путей по нему.
//!
//! Пайплайн (Recast, этап B): воксельная растеризация статической
//! геометрии в heightfield → фильтры проходимости (уклон, уступы,
//! низкий потолок, эрозия радиусом агента) → поле дистанций →
//! watershed-регионы (со слиянием мелких) → контуры с RDP-упрощением →
//! полимеш (ear clipping + жадное выпуклое слияние, ≤6 вершин) →
//! A* по полигонам + funnel/string-pulling. Формат ассета — `.genav`
//! (`asset.rs`), версия 2; файлы версии 1 грузятся старой
//! триангуляцией ячеек (ветка в `NavMeshData::from_asset`).

pub mod asset;
pub mod bake;
pub mod contours;
pub mod path;
pub mod polymesh;
pub mod regions;

pub use asset::{NavBakeConfig, NavMeshAsset, GENAV_VERSION};
pub use bake::{bake, NavMeshData, NavTopo};
pub use path::find_path;
