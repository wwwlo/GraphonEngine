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
    /// Форма bounded Shader Graph Volume. Legacy froxel всегда Sphere.
    pub shape: graphon_render::snapshot::VolumeShape,
    /// Полуразмеры ориентированного Box bounds, м.
    pub half_extents: Vec3,
    /// Цвет инскаттера (линейный, альбедо тумана).
    pub tint: [f32; 3],
    /// Пиковая плотность в центре (1/м).
    pub density: f32,
    /// 0 = legacy froxel-volume; иначе UID Volume-графа.
    pub shader: u64,
    pub shader_rel: Option<String>,
    /// PNG-атлас row-major Z-срезов плотности.
    pub texture: Option<String>,
    pub atlas: [u32; 2],
    pub steps: u32,
    /// Number of bounded Beer-Lambert self-shadow samples (0 disables it).
    pub shadow_steps: u32,
    /// Maximum distance in metres for secondary self-shadow integration.
    pub shadow_distance: f32,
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
            shape: graphon_render::snapshot::VolumeShape::Sphere,
            half_extents: Vec3::splat(2.0),
            tint: [1.0, 1.0, 1.0],
            density: 0.1,
            shader: 0,
            shader_rel: None,
            texture: None,
            atlas: [8, 8],
            steps: 48,
            shadow_steps: 0,
            shadow_distance: 8.0,
        }
    }
}

impl FogVolumeNode {
    /// Снапшот для рендера: центр — мировая поза (после
    /// recompute_hierarchy), остальное — как есть.
    pub fn snapshot(
        &self,
        textures: &graphon_render::textures::TextureLibrary,
    ) -> graphon_render::snapshot::FogVolumeSnapshot {
        let extent = match self.shape {
            graphon_render::snapshot::VolumeShape::Sphere => Vec3::splat(self.radius.max(0.01)),
            graphon_render::snapshot::VolumeShape::Box => self.half_extents.max(Vec3::splat(0.01)),
        };
        let world_to_local = (self.transform * Mat4::from_scale(extent)).inverse();
        graphon_render::snapshot::FogVolumeSnapshot {
            center: self.transform.col(3).truncate(),
            radius: self.radius.max(0.01),
            tint: Vec3::from_array(self.tint),
            density: self.density.max(0.0),
            shader: self.shader,
            texture_layer: self.texture.as_deref().and_then(|n| textures.id_of(n)),
            atlas: [self.atlas[0].max(1), self.atlas[1].max(1)],
            steps: self.steps.clamp(4, 64),
            shadow_steps: self.shadow_steps.min(8),
            shadow_distance: self.shadow_distance.clamp(0.1, 100.0),
            world_to_local,
            shape: self.shape,
        }
    }
}
