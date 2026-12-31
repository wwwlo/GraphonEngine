//! Чтение ассета .geb (uid из .meta + граф через мост v1/v2). Исполнение
//! доменных нод давно в ядре (`graphon_behavior`, дефы поверх BgHost) —
//! здесь осталась только загрузка.
use super::*;

/// Чтение .geb с диска: uid из .meta (создаёт при необходимости) + граф
/// (v2 или v1 с авто-миграцией). Общая точка для загрузчика мира и
/// from_scene (конструктор без self).
pub fn load_asset(path: &str) -> Result<(u64, BehaviorGraph), String> {
    let resolved = crate::gltf::resolve_asset_path(path);

    let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{path}: чтение: {e}"))?;
    let uid = crate::asset_ids::ensure_uid(&resolved, crate::asset_ids::MetaKind::BehaviorGraph)
        .ok_or_else(|| format!("{path}: не удалось записать .meta"))?;
    let graph = load_geb_str(&text).map_err(|e| format!("{path}: {e}"))?;
    Ok((uid, graph))
}
