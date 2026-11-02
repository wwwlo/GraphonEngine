//! Методы мира для объёма световых проб (APV): загрузка запечённого
//! `.gepv` и установка свежих данных из бейка. Геометрия сетки (центр/
//! размер/разрешение) живёт в `World.probe_volume` — заполняется прямо из
//! .ges при загрузке сцены (world/load.rs), тут только данные бейка.

use graphon_render::probe::ProbeVolumeData;

use super::World;

impl World {
    /// Загружает запечённый объём из rel-пути («probes/x.gepv»): битый файл
    /// — ошибка наружу, прежний объём в мире сохраняется (как у навмеша).
    pub fn load_probe_volume(&mut self, rel: &str) -> Result<(), String> {
        let path = crate::gltf::resolve_asset_path(rel);
        let text = std::fs::read_to_string(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let asset = crate::probes::ProbeVolumeAsset::from_gepv_str(&text)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let data = asset.from_asset()?;
        self.probe_data = Some(std::sync::Arc::new(data));
        self.probe_volume_rel = Some(super::graph_rel_key(rel));
        self.touch();
        Ok(())
    }

    /// Устанавливает свежезапечённые данные и привязывает их к сцене
    /// (rel-путь пойдёт в .ges при сейве — как set_navmesh).
    pub fn set_probe_volume(&mut self, data: ProbeVolumeData, rel: String) {
        self.probe_data = Some(std::sync::Arc::new(data));
        self.probe_volume_rel = Some(rel);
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
            if !o.enabled || o.instance.transparent {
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
