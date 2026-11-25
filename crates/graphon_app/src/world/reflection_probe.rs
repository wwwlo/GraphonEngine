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

/// Режим захвата пробы (этап В плана; как Type у Unity Reflection
/// Probe): realtime — rolling-захват каждые N кадров; baked — кубмапа
/// из ассета .gecube (запечена из редактора); custom — та же механика,
/// но ассет назначен пользователем.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum ProbeMode {
    /// Realtime (дефолт): rolling-захват.
    #[default]
    Realtime,
    /// Baked: запечённая (baked_rel — .gecube из редактора).
    Baked,
    /// Custom: пользовательская кубмапа (baked_rel — чужой .gecube).
    Custom,
}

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
    /// Радиус сферы влияния (м; только форма Sphere).
    pub radius: f32,
    /// Ширина кромки бленда у границы объёма, м (0 — жёсткая граница).
    pub blend_distance: f32,
    /// Множитель радианса пробы (яркость отражения; 1.0 — нейтраль).
    pub intensity: f32,
    /// Форма объёма влияния (этап Б плана: сфера — поведение v1).
    pub shape: graphon_render::snapshot::ProbeShape,
    /// Полуразмеры бокса влияния (м; только Box).
    pub box_half_extents: Vec3,
    /// Смещение центра бокса от точки захвата в локальных осях ноды (м).
    pub box_offset: Vec3,
    /// Box projection (параллакс-коррекция направления сэмпла; только Box).
    pub box_projection: bool,
    /// Важность (Unity Importance): при числе проб сверх бюджета кадра
    /// выживают более важные (extract сортирует по убыванию).
    pub importance: i32,
    /// Режим захвата (этап В): Realtime — rolling; Baked/Custom — слой
    /// заливается из `baked_rel` (.gecube), захват не участвует.
    pub mode: ProbeMode,
    /// Запечённая кубмапа (rel-путь под assets/, «probes/….gecube»);
    /// только Baked/Custom. Пиксели грузятся в World::reflection_probe_baked.
    pub baked_rel: Option<String>,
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
            shape: graphon_render::snapshot::ProbeShape::Sphere,
            box_half_extents: Vec3::splat(2.0),
            box_offset: Vec3::ZERO,
            box_projection: false,
            importance: 0,
            mode: ProbeMode::Realtime,
            baked_rel: None,
        }
    }
}

impl ReflectionProbeNode {
    /// Снапшот для рендера: позиция — мировая поза (после
    /// recompute_hierarchy), остальное — как есть. Поворот бокса — из
    /// мирового трансформа (масштаб ноды сфере/боксу не положен —
    /// инспектор держит его единичным).
    pub fn snapshot(&self) -> graphon_render::snapshot::ReflectionProbeSnapshot {
        let (_scale, rot, _pos) = self.transform.to_scale_rotation_translation();
        graphon_render::snapshot::ReflectionProbeSnapshot {
            position: self.transform.col(3).truncate(),
            radius: self.radius,
            blend_distance: self.blend_distance,
            intensity: self.intensity,
            shape: self.shape,
            box_half_extents: self.box_half_extents,
            box_offset: self.box_offset,
            box_rotation: rot,
            box_projection: self.box_projection,
            importance: self.importance,
            baked: None,
        }
    }
}

impl World {
    /// Слот ноды пробы в активном списке кадра (видимые, по важности —
    /// тот же порядок, что собирает extract). Для заказа бейка (этап В):
    /// слот = индекс в RenderSnapshot.reflection_probes.
    pub fn active_reflection_probe_slot(&self, id: u64) -> Option<usize> {
        let mut list: Vec<&ReflectionProbeNode> = self
            .reflection_probe_nodes
            .iter()
            .filter(|v| self.visible_in_editor(v.id))
            .collect();
        list.sort_by_key(|v| std::cmp::Reverse(v.importance));
        list.iter().position(|v| v.id == id)
    }

    /// Догрузка запечённой кубмапы пробы (.gecube, этап В): чтение
    /// baked_rel ноды в `reflection_probe_baked`. Вызов — загрузка сцены,
    /// назначение ассета из инспектора, завершение бейка.
    pub fn load_reflection_probe_baked(&mut self, id: u64) -> Result<(), String> {
        let Some(node) = self.reflection_probe_nodes.iter().find(|v| v.id == id) else {
            return Err(format!("проба id {id} не найдена"));
        };
        let Some(rel) = &node.baked_rel else {
            self.reflection_probe_baked.remove(&id);
            return Ok(());
        };
        let path = crate::gltf::resolve_asset_path(rel);
        let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let body = crate::probes::read_gecube(&bytes)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .to_vec();
        self.reflection_probe_baked
            .insert(id, std::sync::Arc::new(body));
        self.touch();
        Ok(())
    }
}
