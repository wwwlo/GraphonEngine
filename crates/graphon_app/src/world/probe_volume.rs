//! Методы мира для объёмов световых проб (APV этап 2, мультивольюмы):
//! загрузка запечённых `.gepv` по индексу вольюма и установка свежих
//! данных из бейка. Геометрия сеток (центр/размер/разрешение) живёт в
//! `World.probe_volumes` — заполняется прямо из .ges при загрузке сцены,
//! тут только данные бейка.

use graphon_render::probe::ProbeVolumeData;

use super::World;

/// Рантайм-запись одного объёма проб: геометрия сетки + параметры бейка +
/// плотность (этап 4) + запечённые кирпичи (этап 3: базовая сетка + вставки
/// уточнения; у равномерного бейка — один кирпич) и rel-путь ассета
/// (.gepv → .ges).
pub struct ProbeVolumeRuntime {
    pub name: String,
    pub volume: crate::scene::SceneProbeVolume,
    pub bake: crate::probes::ProbeBakeConfig,
    /// Множитель плотности адаптивной сетки (вход планировщика кирпичей).
    pub density: f32,
    /// Ручные боксы плотности (adjustment/exclusion) — тоже вход
    /// планировщика; сэмплинг их не видит (кирпичи — его вывод).
    pub density_boxes: Vec<crate::scene::ProbeDensityBox>,
    /// Кирпичи (SH L2 + валидность) — читает рендер (снапшот → storage-
    /// буферы). Заменяются целиком при перезапекании; пусто — не запечён.
    pub bricks: Vec<std::sync::Arc<ProbeVolumeData>>,
    /// rel-путь .gepv для записи в .ges.
    pub rel: Option<String>,
}

impl World {
    /// Загружает запечённый объём в вольюм `index` из rel-пути
    /// («probes/x.gepv»): битый файл — ошибка наружу, прежние кирпичи
    /// вольюма сохраняются (как у навмеша). .gepv v1 (равномерная сетка)
    /// читается как один кирпич.
    pub fn load_probe_volume(&mut self, index: usize, rel: &str) -> Result<(), String> {
        let path = crate::gltf::resolve_asset_path(rel);
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let asset = crate::probes::ProbeVolumeAsset::from_gepv_str(&text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let bricks = asset.from_asset()?;
        let volume = self
            .probe_volumes
            .get_mut(index)
            .ok_or_else(|| format!("объём проб #{index} не найден"))?;
        volume.bricks = bricks.into_iter().map(std::sync::Arc::new).collect();
        volume.rel = Some(super::graph_rel_key(rel));
        self.touch();
        Ok(())
    }

    /// Устанавливает свежезапечённые кирпичи вольюма и привязывает их к
    /// сцене (rel-путь пойдёт в .ges при сейве — как set_navmesh).
    pub fn set_probe_volume(&mut self, index: usize, bricks: Vec<ProbeVolumeData>, rel: String) {
        let Some(volume) = self.probe_volumes.get_mut(index) else {
            log::warn!("set_probe_volume: объём #{index} не найден");
            return;
        };
        volume.bricks = bricks.into_iter().map(std::sync::Arc::new).collect();
        volume.rel = Some(rel);
        self.touch();
    }

    /// Снимок списка вольюмов для undo-команд (записи без запечённых SH).
    pub fn probe_volume_entries(&self) -> Vec<crate::scene::SceneProbeVolumeEntry> {
        self.probe_volumes
            .iter()
            .map(|v| crate::scene::SceneProbeVolumeEntry {
                name: v.name.clone(),
                volume: v.volume,
                bake: v.bake,
                rel: v.rel.clone(),
                density: v.density,
                density_boxes: v.density_boxes.clone(),
            })
            .collect()
    }

    /// Применение снимка списка (undo/redo): пересборка рантайм-записей.
    /// Запечённые данные переиспользуются по совпавшему rel; если данных
    /// нет (свежая сессия/другой снимок) — .gepv догружается с диска.
    pub fn apply_probe_volume_entries(
        &mut self,
        entries: Vec<crate::scene::SceneProbeVolumeEntry>,
    ) {
        let old = std::mem::take(&mut self.probe_volumes);
        self.probe_volumes = entries
            .into_iter()
            .map(|e| {
                let bricks = old
                    .iter()
                    .find(|o| o.rel.is_some() && o.rel == e.rel)
                    .map(|o| o.bricks.clone())
                    .unwrap_or_default();
                ProbeVolumeRuntime {
                    name: e.name,
                    volume: e.volume,
                    bake: e.bake,
                    density: e.density,
                    density_boxes: e.density_boxes,
                    bricks,
                    rel: e.rel,
                }
            })
            .collect();
        for i in 0..self.probe_volumes.len() {
            if self.probe_volumes[i].bricks.is_empty() {
                let rel = self.probe_volumes[i].rel.clone();
                if let Some(rel) = rel {
                    let _ = self.load_probe_volume(i, &rel);
                }
            }
        }
        self.touch();
    }

    /// Треугольники ВСЕЙ включённой непрозрачной статики с альбедо и
    /// эмиссивом на треугольник для запекания проб (в отличие от
    /// collect_static_triangles — только тела с физикой; GI хочет всю
    /// видимую геометрию). Альбедо материала без текстур (shortcut бейка).
    /// shortcut: альбедо текстур не учитываются (только фактор материала) —
    /// шахматный пол запечётся серым; учесть при апгрейде бейка.
    pub fn collect_render_triangles(&self) -> (Vec<[glam::Vec3; 3]>, Vec<[f32; 3]>, Vec<[f32; 3]>) {
        let mut tris = Vec::new();
        let mut albedos = Vec::new();
        let mut emissives = Vec::new();
        for o in &self.instances {
            if !o.enabled || o.nav_source || o.instance.transparent {
                continue;
            }
            let Some(asset) = self.meshes.try_asset(o.instance.mesh) else {
                continue;
            };
            let cpu = asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu);
            let m = o.instance.transform;
            let albedo = o.instance.material.albedo;
            let emissive = albedo * o.instance.material.emissive_intensity;
            for tri in cpu.indices.chunks_exact(3) {
                let v = |i: u32| {
                    let p = cpu.vertices[i as usize];
                    m.transform_point3(glam::Vec3::new(p[0], p[1], p[2]))
                };
                tris.push([v(tri[0]), v(tri[1]), v(tri[2])]);
                albedos.push(albedo.to_array());
                emissives.push(emissive.to_array());
            }
        }
        (tris, albedos, emissives)
    }
}
