//! Навигация: запекание навмеша Recast-стилем и поиск путей по нему.
//!
//! Пайплайн (Recast, этап B): воксельная растеризация статической
//! геометрии в heightfield → фильтры проходимости (уклон, уступы,
//! низкий потолок, эрозия радиусом агента) → поле дистанций →
//! watershed-регионы (со слиянием мелких) → контуры с RDP-упрощением →
//! полимеш (ear clipping + жадное выпуклое слияние, ≤6 вершин) →
//! A* по полигонам + funnel/string-pulling. Спаны на XZ-ячейку
//! разбиваются на слои по высоте (пол под мостом + настил), каждый слой
//! полимешится отдельно; запросы учитывают Y. Формат ассета — `.genav`
//! (`asset.rs`), версия 4; файлы версии 1 грузятся старой триангуляцией
//! ячеек, версии 2–3 — одно-/многослойной сеткой без обязательных off-mesh links.

pub mod asset;
pub mod bake;
pub mod contours;
pub mod path;
pub mod polymesh;
pub mod regions;

pub use asset::{NavBakeConfig, NavMeshAsset, NavOffMeshLink, GENAV_VERSION};
pub use bake::{bake, bake_with_links, NavMeshData, NavTopo};
pub use path::{
    find_path, find_path_detailed, find_path_partial, find_path_partial_detailed,
    find_path_partial_with_scratch, find_path_with_scratch, snap_to_navmesh, NavDetailedPath,
    NavOffMeshTraversal, NavPathScratch,
};

mod graph;
pub use graph::*;
mod steering;
pub use steering::*;
mod transit;
pub use transit::*;

pub use graphon_simulation::{RegionId, PortalId, AssetUid, SimulationTick};
