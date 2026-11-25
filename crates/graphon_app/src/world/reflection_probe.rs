//! Reflection-пробы как ноды иерархии (Unity-style Reflection Probe):
//! сфера влияния с кромкой бленда и интенсивностью; realtime rolling-захват
//! кубмапы на стороне рендера (стадии probe_capture/probe_prefilter).
//! Нода — лист (как туманные объёмы): центр = композированный
//! transform.pos, радиус — собственное поле (масштаб трансформа не
//! используется).
//!
//! Исторически пробы жили безымянным списком в settings сцены (секция
//! «Пробы отражений» узла «Мир»); при загрузке .ges старый список
//! мигрируется в ноды (world/load.rs), обратно не пишется.

use super::*;

/// Reflection-проба мира (лист иерархии): сфера влияния + параметры
/// бленда. Рендер-контракт — `ReflectionProbeSnapshot` (сфера,
/// HDRP-style блендинг в gi_apply).
#[derive(Clone, PartialEq, Debug)]
pub struct ReflectionProbeNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист
    /// иерархии, родителем проба быть не может).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    /// Радиус сферы влияния (м).
    pub radius: f32,
    /// Ширина кромки бленда у границы сферы, м (0 — жёсткая граница).
    pub blend_distance: f32,
    /// Множитель радианса пробы (яркость отражения; 1.0 — нейтраль).
    pub intensity: f32,
}

impl Default for ReflectionProbeNode {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            tags: Vec::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            radius: 10.0,
            blend_distance: 1.0,
            intensity: 1.0,
        }
    }
}

impl ReflectionProbeNode {
    /// Снапшот для рендера: позиция — мировая поза (после
    /// recompute_hierarchy), остальное — как есть.
    pub fn snapshot(&self) -> graphon_render::snapshot::ReflectionProbeSnapshot {
        graphon_render::snapshot::ReflectionProbeSnapshot {
            position: self.transform.col(3).truncate(),
            radius: self.radius,
            blend_distance: self.blend_distance,
            intensity: self.intensity,
        }
    }
}
