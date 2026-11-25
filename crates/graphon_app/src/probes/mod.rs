//! Объём световых проб (Adaptive Probe Volume, этап 1): формат `.gepv`
//! (`asset.rs`) и запекание (`bake.rs`) — GPU-трассировка косинус-лучей из
//! проб по мировому BVH статики с проекцией иррадианса на SH L2; валидность,
//! сдвиг проб из геометрии и dilation. Одна сцена — один объём (геометрия
//! сетки — в `SceneProbeVolume`, world/probe_volume.rs несёт данные бейка).

pub mod asset;
pub mod bake;
pub mod bricks;
/// Запечённая кубмапа reflection-пробы (.gecube) — этап В плана
/// «отражения объектами сцены».
pub mod cube;

pub use asset::{ProbeVolumeAsset, GEPV_VERSION};
pub use bake::{
    bake, bake_device, BakeEnv, BakeLight, BakeProgress, ProbeBakeConfig, ProbeBakeJob,
    ProbeBakeStats,
};
pub use bricks::{plan_bricks, BrickGrid};
pub use cube::{read_gecube, write_gecube, GECUBE_MAGIC};
