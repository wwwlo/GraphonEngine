//! Навмеш в мире: загрузка .genav, поиск путей для behavior-нод
//! навигации и сбор треугольников статики для запекания (окно «Навмеш»).
//!
//! Источник геометрии запекания — включённые объекты со статическим
//! несенсорным телом; треугольники берутся из грубейшего LOD (тот же
//! выбор, что у физики — play.rs), трансформ инстанса уже мировой
//! (recompute_hierarchy его предкомпонует).

use glam::Vec3;

use super::World;

impl World {
    /// Загрузка .genav в мир: декод сетки + запоминание rel-пути для
    /// записи в .ges. Битый файл — ошибка наружу, старый навмеш
    /// сохраняется (как у кривых).
    pub fn load_navmesh(&mut self, rel: &str) -> Result<(), String> {
        let resolved = crate::gltf::resolve_asset_path(rel);
        let text = std::fs::read_to_string(&resolved).map_err(|e| format!("{rel}: {e}"))?;
        let asset =
            crate::nav::NavMeshAsset::from_genav_str(&text).map_err(|e| format!("{rel}: {e}"))?;
        let data = crate::nav::NavMeshData::from_asset(&asset)?;
        self.navmesh = Some(std::sync::Arc::new(data));
        self.navmesh_rel = Some(super::graph_rel_key(rel));
        self.touch();
        Ok(())
    }

    /// Назначить готовую сетку (запекание в окне «Навмеш») + rel-путь.
    pub fn set_navmesh(&mut self, data: crate::nav::NavMeshData, rel: String) {
        self.navmesh = Some(std::sync::Arc::new(data));
        self.navmesh_rel = Some(rel);
        self.touch();
    }

    /// Путь по навмешу сцены: None — навмеша нет, точки вне сетки или
    /// острова не связаны. Точки прилипают к ближайшим проходимым
    /// ячейкам (nav/path.rs).
    pub fn nav_find_path(&self, from: Vec3, to: Vec3) -> Option<Vec<Vec3>> {
        crate::nav::find_path(self.navmesh.as_ref()?, from, to)
    }

    /// Частичный путь: `(точки, complete)`; недостижимая цель — ломаная до
    /// ближайшей достижимой точки острова старта (`nav/path.rs`).
    pub fn nav_find_path_partial(&self, from: Vec3, to: Vec3) -> Option<(Vec<Vec3>, bool)> {
        crate::nav::find_path_partial(self.navmesh.as_ref()?, from, to)
    }

    /// Треугольники статической геометрии для запекания: мировой
    /// треугольный суп (grubейший LOD каждого статического объекта).
    /// Пустой — статики нет (окно покажет ошибку запекания).
    pub fn collect_static_triangles(&self) -> Vec<[Vec3; 3]> {
        let mut out = Vec::new();
        for o in &self.instances {
            let Some(params) = o.physics else {
                continue;
            };
            if params.kind != graphon_physics::BodyKind::Static || params.sensor {
                continue;
            }
            if !o.enabled {
                continue;
            }
            let asset = self.meshes.try_asset(o.instance.mesh);
            let Some(asset) = asset else {
                continue;
            };
            let cpu = asset.lods.last().map(|l| &l.cpu).unwrap_or(&asset.cpu);
            let m = o.instance.transform;
            for tri in cpu.indices.chunks_exact(3) {
                let v = |i: u32| {
                    let p = cpu.vertices[i as usize];
                    m.transform_point3(Vec3::new(p[0], p[1], p[2]))
                };
                out.push([v(tri[0]), v(tri[1]), v(tri[2])]);
            }
        }
        out
    }
}
