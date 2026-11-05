//! Локальные туманные объёмы: сферы с цветным инскаттером внутри
//! глобального froxel-тумана (эмиссивное свечение, от света не зависит).
//! Нода иерархии — лист (как пост-вольюмы): центр = композированный
//! transform.pos, радиус — собственное поле (масштаб трансформа не
//! используется).

use super::*;

/// Туманный объём мира (лист иерархии): сфера с радиусом/цветом/плотностью.
#[derive(Clone, PartialEq, Debug)]
pub struct FogVolumeNode {
    /// Стабильный идентификатор сущности (из файла сцены / new_uid).
    pub id: u64,
    pub name: String,

    /// Теги геймплея (как у объектов): HasTag/FindByTag/Chase/фильтры.
    pub tags: Vec<String>,
    /// Родитель по id — объект ИЛИ пустышка; None — корень (лист
    /// иерархии, родителем волюм быть не может).
    pub parent: Option<u64>,
    /// Локальный трансформ (относительно родителя; у корней = мировой).
    pub local: Mat4,
    /// Композированный мир (recompute_hierarchy); читают extract/гизмо.
    pub transform: Mat4,
    /// Радиус сферы (м).
    pub radius: f32,
    /// Цвет инскаттера (линейный, альбедо тумана).
    pub tint: [f32; 3],
    /// Пиковая плотность в центре (1/м).
    pub density: f32,
}

impl Default for FogVolumeNode {
    fn default() -> Self {
        Self {
            id: 0,
            name: String::new(),
            tags: Vec::new(),
            parent: None,
            local: Mat4::IDENTITY,
            transform: Mat4::IDENTITY,
            radius: 2.0,
            tint: [1.0, 1.0, 1.0],
            density: 0.1,
        }
    }
}

impl FogVolumeNode {
    /// Снапшот для рендера: центр — мировая поза (после
    /// recompute_hierarchy), остальное — как есть.
    pub fn snapshot(&self) -> graphon_render::snapshot::FogVolumeSnapshot {
        graphon_render::snapshot::FogVolumeSnapshot {
            center: self.transform.col(3).truncate(),
            radius: self.radius,
            tint: Vec3::from_array(self.tint),
            density: self.density,
        }
    }
}
