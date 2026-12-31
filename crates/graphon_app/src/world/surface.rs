//! Запрос звуковой поверхности по визуальной LOD0-геометрии.
//!
//! Физическая опора даёт только author id объекта: её coarsest LOD/COLS не
//! используются для выбора submesh или Vertex paint. Запрос выполняется по
//! событию (например, шагу), а не каждый кадр.

use glam::Vec3;
use graphon_render::mesh::{MeshAsset, VERTEX_COLOR_WHITE};

use super::*;

/// Как была разрешена поверхность попадания.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SurfaceSource {
    Submesh,
    VertexPaint,
    ObjectDefault,
    Material,
    AssetName,
    ProjectDefault,
    None,
}

/// Параметры короткого луча к поверхности.
#[derive(Clone, Copy, Debug)]
pub struct SurfaceQuery {
    pub lift: f32,
    pub max_dist: f32,
    pub walkable_cos: f32,
    pub up: Vec3,
}

impl Default for SurfaceQuery {
    fn default() -> Self {
        Self {
            lift: 0.05,
            max_dist: 0.6,
            walkable_cos: 0.5,
            up: Vec3::Y,
        }
    }
}

/// Попадание по LOD0 и разрешённый surface ID из project.gproj.
#[derive(Clone, Debug)]
pub struct SurfaceHit {
    pub entity: u64,
    pub surface: String,
    pub weights: [f32; 4],
    pub source: SurfaceSource,
    pub point: Vec3,
    pub normal: Vec3,
    pub triangle: u32,
    pub surface_index: Option<u32>,
    pub bary: [f32; 3],
}

impl World {
    /// Один BVH-луч только по объекту опоры. Глобального обхода инстансов нет.
    pub fn surface_hit_entity(
        &self,
        entity: u64,
        origin: Vec3,
        dir: Vec3,
        query: SurfaceQuery,
    ) -> Option<SurfaceHit> {
        let Some(EntitySlot::Object(index)) = self.slot_of(EntityId::Object(entity)) else {
            return None;
        };
        let obj = self.instances.get(index)?;
        if !obj.enabled {
            return None;
        }
        let asset = self.meshes.try_asset(obj.instance.mesh)?;
        let bvh = asset.bvh.as_ref()?;
        let model = obj.instance.transform;
        let inv = model.inverse();
        let local_origin = inv.transform_point3(origin);
        let local_dir = inv.transform_vector3(dir);
        if local_dir.length_squared() < 1e-12 {
            return None;
        }
        let hit = bvh.raycast(&asset.cpu, local_origin, local_dir)?;
        if hit.t > query.max_dist {
            return None;
        }
        let local_point = local_origin + local_dir * hit.t;
        let point = model.transform_point3(local_point);
        let tri = hit.tri as usize;
        let base = tri * 3;
        let ia = *asset.cpu.indices.get(base)? as usize;
        let ib = *asset.cpu.indices.get(base + 1)? as usize;
        let ic = *asset.cpu.indices.get(base + 2)? as usize;
        let a = asset.cpu.vertices.get(ia)?;
        let b = asset.cpu.vertices.get(ib)?;
        let c = asset.cpu.vertices.get(ic)?;
        let pa = Vec3::new(a[0], a[1], a[2]);
        let pb = Vec3::new(b[0], b[1], b[2]);
        let pc = Vec3::new(c[0], c[1], c[2]);
        let n_local = (pb - pa).cross(pc - pa);
        let mut normal = (inv.transpose() * n_local.extend(0.0))
            .truncate()
            .normalize_or_zero();
        if normal.dot(query.up) < 0.0 {
            normal = -normal;
        }
        if normal.dot(query.up) < query.walkable_cos {
            return None;
        }
        let surface_index = asset.surface_of_triangle(hit.tri).map(|i| i as u32);
        let colors = [
            [a[12], a[13], a[14], a[15]],
            [b[12], b[13], b[14], b[15]],
            [c[12], c[13], c[14], c[15]],
        ];
        let (surface, weights, source) =
            self.resolve_surface(obj, asset, surface_index, Some((colors, hit.bary)));
        Some(SurfaceHit {
            entity,
            surface,
            weights,
            source,
            point,
            normal,
            triangle: hit.tri,
            surface_index,
            bary: hit.bary,
        })
    }

    /// Короткий луч вниз от точки стопы по известному объекту опоры.
    pub fn surface_hit_under(
        &self,
        entity: u64,
        foot_world: Vec3,
        query: SurfaceQuery,
    ) -> Option<SurfaceHit> {
        let origin = foot_world + query.up * query.lift;
        self.surface_hit_entity(entity, origin, -query.up, query)
    }

    /// Редкий fallback: physics broadphase выбирает объект, затем обычный
    /// targeted LOD0 query. Используется, только если ground entity неизвестен.
    pub fn surface_hit_ray(
        &mut self,
        shooter: u64,
        origin: Vec3,
        dir: Vec3,
        query: SurfaceQuery,
    ) -> Option<SurfaceHit> {
        let (entity, distance, normal) =
            self.cast_ray_layered(origin, dir, query.max_dist, shooter)?;
        if let Some(hit) = self.surface_hit_entity(entity, origin, dir, query) {
            return Some(hit);
        }
        let surface = self.surface_fallback(entity);
        Some(SurfaceHit {
            entity,
            surface,
            weights: [0.0; 4],
            source: SurfaceSource::ObjectDefault,
            point: origin + dir * distance,
            normal,
            triangle: u32::MAX,
            surface_index: None,
            bary: [0.0; 3],
        })
    }

    /// Поверхность без геометрического попадания: одна секция/объект/материал/
    /// project default. Для процедурного примитива не требуется BVH.
    pub fn surface_fallback(&self, entity: u64) -> String {
        let Some(EntitySlot::Object(index)) = self.slot_of(EntityId::Object(entity)) else {
            return self.project.default_surface.clone();
        };
        let Some(obj) = self.instances.get(index) else {
            return self.project.default_surface.clone();
        };
        let Some(asset) = self.meshes.try_asset(obj.instance.mesh) else {
            return self.project.default_surface.clone();
        };
        let surface_index = (asset.surface_count() == 1).then_some(0);
        self.resolve_surface(obj, asset, surface_index, None).0
    }

    fn resolve_surface(
        &self,
        obj: &WorldObject,
        asset: &MeshAsset,
        surface_index: Option<u32>,
        colors: Option<([[f32; 4]; 3], [f32; 3])>,
    ) -> (String, [f32; 4], SurfaceSource) {
        let bindings = &obj.sound_surfaces;
        let active = obj.component_kind_enabled(&crate::scene::ComponentKind::SurfaceBinding);
        if let Some(index) = surface_index.filter(|_| active) {
            let name = asset
                .surfaces
                .get(index as usize)
                .map(|s| s.name.as_str())
                .unwrap_or("");
            let explicit = bindings
                .by_name
                .get(name)
                .or_else(|| bindings.by_index.get(&index));
            if let Some(id) = explicit.filter(|id| !id.is_empty()) {
                return (id.clone(), [0.0; 4], SurfaceSource::Submesh);
            }
        }
        if active && bindings.vertex_paint {
            if let Some((colors, bary)) = colors {
                if let Some((weights, channel)) =
                    vertex_surface_weights(colors, bary, &self.project.vertex_surfaces)
                {
                    return (
                        self.project.vertex_surfaces[channel].clone(),
                        weights,
                        SurfaceSource::VertexPaint,
                    );
                }
            }
        }
        if active && !bindings.default.is_empty() {
            return (
                bindings.default.clone(),
                [0.0; 4],
                SurfaceSource::ObjectDefault,
            );
        }
        let material_asset = surface_index
            .and_then(|i| obj.instance.surface_mats.get(&i))
            .map(|s| s.material_asset)
            .filter(|uid| *uid != 0)
            .unwrap_or(obj.instance.material_asset);
        if let Some(material) = self.materials.get(&material_asset) {
            if !material.surface.is_empty() {
                return (material.surface.clone(), [0.0; 4], SurfaceSource::Material);
            }
        }
        if let Some(name) = surface_index
            .and_then(|i| asset.surfaces.get(i as usize))
            .map(|s| s.name.as_str())
            .filter(|name| self.project.surface_definition(name).is_some())
        {
            return (name.to_string(), [0.0; 4], SurfaceSource::AssetName);
        }
        if !self.project.default_surface.is_empty() {
            return (
                self.project.default_surface.clone(),
                [0.0; 4],
                SurfaceSource::ProjectDefault,
            );
        }
        (String::new(), [0.0; 4], SurfaceSource::None)
    }
}

/// Интерполирует только веса, никогда surface ID. Белый — sentinel «не
/// окрашено»; каналы без имени в project-палитре не участвуют в сумме.
fn vertex_surface_weights(
    colors: [[f32; 4]; 3],
    bary: [f32; 3],
    palette: &[String; 4],
) -> Option<([f32; 4], usize)> {
    if colors.iter().all(|color| *color == VERTEX_COLOR_WHITE) {
        return None;
    }
    let mut color = [0.0f32; 4];
    for channel in 0..4 {
        color[channel] = colors[0][channel] * bary[0]
            + colors[1][channel] * bary[1]
            + colors[2][channel] * bary[2];
        if !color[channel].is_finite() {
            return None;
        }
        color[channel] = color[channel].clamp(0.0, 1.0);
    }
    if color == VERTEX_COLOR_WHITE {
        return None;
    }
    let mut weights = [0.0f32; 4];
    let mut sum = 0.0;
    for channel in 0..4 {
        if !palette[channel].is_empty() {
            weights[channel] = color[channel];
            sum += color[channel];
        }
    }
    if sum <= 1e-5 {
        return None;
    }
    for weight in &mut weights {
        *weight /= sum;
    }
    let mut dominant = 0;
    for channel in 1..4 {
        if weights[channel] > weights[dominant] {
            dominant = channel;
        }
    }
    Some((weights, dominant))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::world::{MeshInstance, WorldObject};
    use glam::Mat4;
    use graphon_render::mesh::{CpuMesh, LoadedMesh, MeshId, MeshSurface};
    use graphon_render::tri_bvh::TriBvh;
    use std::collections::BTreeMap;

    fn vertex(p: [f32; 3], color: [f32; 4]) -> [f32; 16] {
        let mut v = [0.0; 16];
        v[0..3].copy_from_slice(&p);
        v[12..16].copy_from_slice(&color);
        v
    }

    fn object(mesh: MeshId, id: u64) -> WorldObject {
        WorldObject {
            component_metadata: Default::default(),
            gameplay: Default::default(),
            nav_source: false,
            sound_surfaces: Default::default(),
            footsteps: None,
            interactable: None,
            grass: None,
            scatter: None,
            id,
            name: "surface floor".into(),
            parent: None,
            tags: Vec::new(),
            layer: 0,
            local: Mat4::IDENTITY,
            instance: MeshInstance {
                lod_override: None,
                mesh,
                transform: Mat4::IDENTITY,
                prev_transform: Mat4::IDENTITY,
                material: Default::default(),
                transparent: false,
                cast_shadows: true,
                sg_params: BTreeMap::new(),
                material_params: BTreeMap::new(),
                material_asset: 0,
                surface_mats: BTreeMap::new(),
                surface_params: BTreeMap::new(),
                morph_weights: Vec::new(),
                reflection_probes: Default::default(),
                reflection_probe_anchor: 0,
            },
            physics: None,
            ragdoll: false,
            behavior_graph: Vec::new(),
            script_params: BTreeMap::new(),
            enabled: true,
            canvas: None,
        }
    }

    pub(crate) fn world_with_two_surfaces(colors: [[f32; 4]; 6]) -> World {
        let mut world = World::from_scene(&crate::scene::SceneData::empty());
        let cpu = CpuMesh {
            vertices: vec![
                vertex([0.0, 0.0, 0.0], colors[0]),
                vertex([1.0, 0.0, 0.0], colors[1]),
                vertex([0.0, 0.0, 1.0], colors[2]),
                vertex([2.0, 0.0, 0.0], colors[3]),
                vertex([3.0, 0.0, 0.0], colors[4]),
                vertex([2.0, 0.0, 1.0], colors[5]),
            ],
            indices: vec![0, 1, 2, 3, 4, 5],
        };
        let mesh = Arc::make_mut(&mut world.meshes).push_full(
            "two_surfaces".into(),
            LoadedMesh {
                bvh: Some(TriBvh::build(&cpu)),
                cpu,
                skin: None,
                morphs: None,
                surfaces: vec![
                    MeshSurface {
                        name: "left".into(),
                        first_index: 0,
                        index_count: 3,
                    },
                    MeshSurface {
                        name: "right".into(),
                        first_index: 3,
                        index_count: 3,
                    },
                ],
                lods: Vec::new(),
                cols: Vec::new(),
            },
        );
        world.instances.push(object(mesh, 77));
        world.project.vertex_surfaces =
            ["soil".into(), "grass".into(), "rock".into(), "sand".into()];
        world.project.default_surface = "default".into();
        world
    }

    #[test]
    fn explicit_submesh_beats_paint_and_object_default() {
        let mut world = world_with_two_surfaces([[1.0, 0.0, 0.0, 0.0]; 6]);
        let obj = &mut world.instances[0];
        obj.sound_surfaces.default = "object".into();
        obj.sound_surfaces
            .by_name
            .insert("left".into(), "wood".into());
        obj.sound_surfaces.by_index.insert(1, "metal".into());
        obj.sound_surfaces.vertex_paint = true;
        let left = world
            .surface_hit_under(77, Vec3::new(0.2, 0.0, 0.2), SurfaceQuery::default())
            .expect("left hit");
        let right = world
            .surface_hit_under(77, Vec3::new(2.2, 0.0, 0.2), SurfaceQuery::default())
            .expect("right hit");
        assert_eq!(left.surface, "wood");
        assert_eq!(left.source, SurfaceSource::Submesh);
        assert_eq!(right.surface, "metal");
        assert_eq!(right.surface_index, Some(1));
    }

    #[test]
    fn vertex_paint_uses_lod0_weights_and_white_falls_back() {
        let colors = [
            [1.0, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
        ];
        let mut world = world_with_two_surfaces(colors);
        world.instances[0].sound_surfaces.vertex_paint = true;
        world.instances[0].sound_surfaces.default = "object".into();
        let left = world
            .surface_hit_under(77, Vec3::new(0.2, 0.0, 0.2), SurfaceQuery::default())
            .unwrap();
        let right = world
            .surface_hit_under(77, Vec3::new(2.2, 0.0, 0.2), SurfaceQuery::default())
            .unwrap();
        assert_eq!(left.surface, "soil");
        assert_eq!(left.weights, [1.0, 0.0, 0.0, 0.0]);
        assert_eq!(right.surface, "grass");
        assert_eq!(right.weights, [0.0, 1.0, 0.0, 0.0]);

        let mut white = world_with_two_surfaces([VERTEX_COLOR_WHITE; 6]);
        white.instances[0].sound_surfaces.vertex_paint = true;
        white.instances[0].sound_surfaces.default = "object".into();
        let hit = white
            .surface_hit_under(77, Vec3::new(0.2, 0.0, 0.2), SurfaceQuery::default())
            .unwrap();
        assert_eq!(hit.surface, "object");
        assert_eq!(hit.source, SurfaceSource::ObjectDefault);
    }

    #[test]
    fn interpolated_weights_are_normalized_before_dominance() {
        let palette = ["soil".into(), "grass".into(), "rock".into(), "sand".into()];
        let colors = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
        ];
        let (weights, dominant) =
            vertex_surface_weights(colors, [0.5, 0.25, 0.25], &palette).unwrap();
        assert_eq!(weights, [0.5, 0.5, 0.0, 0.0]);
        assert_eq!(dominant, 0, "равные веса разрешаются первым каналом");
    }

    #[test]
    fn white_vertices_stay_unpainted_with_inexact_barycentric_sum() {
        let palette = ["soil".into(), "grass".into(), "rock".into(), "sand".into()];
        assert_eq!(
            vertex_surface_weights([VERTEX_COLOR_WHITE; 3], [0.955, 0.044, 0.001], &palette,),
            None,
            "f32-сумма bary не должна превращать белый в равные веса"
        );
    }

    #[test]
    fn material_and_project_fallback_do_not_need_bvh() {
        let mut world = world_with_two_surfaces([VERTEX_COLOR_WHITE; 6]);
        world.instances[0].instance.material_asset = 42;
        world.materials.insert(
            42,
            crate::graphon_material::GraphonMaterial {
                surface: "material_surface".into(),
                ..Default::default()
            },
        );
        assert_eq!(world.surface_fallback(77), "material_surface");
        world.instances[0].instance.material_asset = 0;
        assert_eq!(world.surface_fallback(77), "default");
    }
}
