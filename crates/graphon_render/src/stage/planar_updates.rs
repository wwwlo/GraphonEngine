//! Scheduling state for bounded planar captures. Residency (texture lifetime),
//! work (this frame), and publication (last *encoded* camera and parameters)
//! are separate. A deferred capture never pairs an old image with a new VP.
use crate::resources::{FrameResources, TextureRole};
use crate::snapshot::{
    InstanceSnapshots, PlanarSlotMap, RenderSnapshot, ShadowSettings, MAX_PLANAR_CAPTURES,
};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Weak};

const N: usize = MAX_PLANAR_CAPTURES;
pub(crate) type Sizes = [Option<(u32, u32)>; N];
pub(crate) type Params = [[f32; 24]; N];

/// The publication prefix stays compatible with P1/P2 exports. Receiver
/// bounds, unlike a capture's VP, describe the *current* recipient. Updating
/// them must not render a new image or wait behind the capture budget.
#[repr(C)]
#[derive(Clone, Copy, bytemuck::Pod, bytemuck::Zeroable)]
pub(crate) struct PlanarMaterialUniform {
    captures: Params,
    bounds: [[[f32; 4]; 2]; N],
}

const _: () = assert!(std::mem::size_of::<PlanarMaterialUniform>() as u64
    == crate::resources::PLANAR_TABLE_BYTES);

impl PlanarMaterialUniform {
    pub(crate) fn new(mut captures: Params, slots: &PlanarSlotMap) -> Self {
        let bounds = std::array::from_fn(|i| {
            let footprint = slots.captures[i].and_then(|p| p.bounds);
            captures[i][23] = f32::from_bits(u32::from(footprint.is_some()));
            footprint.map_or([[0.; 4]; 2], |m| [m.row(0).to_array(), m.row(2).to_array()])
        });
        Self { captures, bounds }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PlaneKey {
    scene: u64,
    id: u64,
    generation: u64,
    plane: [u32; 4],
    shadows: bool,
    size: (u32, u32),
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Request {
    plane: PlaneKey,
    // None means there is no proof of stability and this slot is always dirty.
    content: Option<u64>,
}

#[derive(Clone, Copy)]
struct Published {
    request: Request,
    params: [f32; 24],
}

#[derive(Default)]
pub(crate) struct PlanarUpdateScheduler {
    published: [Option<Published>; N],
    pending: [Option<Request>; N],
    cursor: usize,
    pub(crate) budget_override: Option<usize>,
    counts: [usize; 6],
    geometry: GeometryWatch,
}

impl PlanarUpdateScheduler {
    pub(crate) fn counts(&self) -> (usize, usize, usize, usize, usize, usize) {
        let [scheduled, resident, reused, deferred, invalid, budget] = self.counts;
        (scheduled, resident, reused, deferred, invalid, budget)
    }

    pub(crate) fn invalidate(&mut self) {
        self.published = [None; N];
        self.pending = [None; N];
    }

    pub(crate) fn published_params(&self) -> Params {
        self.published
            .map(|entry| entry.map_or([0.; 24], |p| p.params))
    }

    // Called after the graph has encoded capture and publication. If the caller
    // abandons the returned command buffers abort_frame invalidates the prediction.
    pub(crate) fn commit(&mut self, table: Params) {
        for (i, pending) in self.pending.iter_mut().enumerate() {
            if let Some(request) = pending.take() {
                self.published[i] = (table[i][17] != 0.).then_some(Published {
                    request,
                    params: table[i],
                });
            }
        }
    }

    fn select(&mut self, requests: [Option<Request>; N], budget: usize) -> Sizes {
        let budget = budget.clamp(1, N);
        let resident = requests.iter().flatten().count();
        let mut work = [None; N];
        let mut scheduled = 0;
        let mut reused = 0;
        let mut invalid = 0;
        let start = self.cursor;
        self.pending = [None; N];
        for offset in 0..N {
            let i = (start + offset) % N;
            let Some(request) = requests[i] else {
                self.published[i] = None;
                continue;
            };
            if self.published[i].is_some_and(|p| p.request.plane != request.plane) {
                self.published[i] = None;
            }
            if request.content.is_some() && self.published[i].is_some_and(|p| p.request == request)
            {
                reused += 1;
            } else if scheduled < budget {
                self.pending[i] = Some(request);
                work[i] = Some(request.plane.size);
                self.cursor = (i + 1) % N;
                scheduled += 1;
            } else if self.published[i].is_none() {
                invalid += 1;
            }
        }
        self.counts = [
            scheduled,
            resident,
            reused,
            resident - reused - scheduled,
            invalid,
            budget,
        ];
        work
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn begin(
        &mut self,
        s: &RenderSnapshot,
        slots: PlanarSlotMap,
        sizes: Sizes,
        gpu: &FrameResources,
        generation: u64,
        sky_epoch: u64,
        dynamic_gpu: bool,
        shadows_available: bool,
        reuse: bool,
        budget: usize,
    ) -> Sizes {
        if s.reset_history {
            self.invalidate();
        }
        if sizes.iter().all(Option::is_none) {
            self.geometry = GeometryWatch::default();
            return self.select([None; N], budget);
        }
        let content = (reuse && !dynamic_gpu)
            .then(|| self.geometry.scene_key(s, sky_epoch, gpu))
            .flatten();
        let ids = slots.routing_key();
        let requests = std::array::from_fn(|i| {
            let p = slots.captures[i]?;
            Some(Request {
                plane: PlaneKey {
                    scene: s.scene_serial,
                    id: ids[i]?,
                    generation,
                    plane: [
                        p.normal.x.to_bits(),
                        p.normal.y.to_bits(),
                        p.normal.z.to_bits(),
                        p.offset.to_bits(),
                    ],
                    shadows: p.shadows && shadows_available,
                    size: sizes[i]?,
                },
                content,
            })
        });
        self.select(requests, budget)
    }
}

#[derive(Default)]
struct GeometryWatch {
    scene: u64,
    revision: Option<u64>,
    instances: Option<InstanceSnapshots>,
    mesh: Weak<crate::mesh::MeshLibrary>,
    textures: Weak<crate::textures::TextureLibrary>,
    data: Weak<crate::textures::TextureLibrary>,
    mesh_revision: u64,
    epoch: u64,
    uncertified: bool,
    sampled: Vec<(TextureRole, u32)>,
    shadows: Option<ShadowSettings>,
}

impl GeometryWatch {
    /// A shared immutable snapshot or a valid scene-qualified change revision
    /// avoids scanning all meshes every frame. Synthetic snapshots without a
    /// journal still detect edits (including same-length transform changes).
    fn observe(&mut self, s: &RenderSnapshot) {
        let revision = s
            .foliage
            .instance_changes(&s.instances)
            .map(|b| b.revision)
            .filter(|r| *r != 0);
        let mesh = Arc::downgrade(&s.meshes);
        let textures = Arc::downgrade(&s.textures);
        let data = Arc::downgrade(&s.textures_data);
        let mesh_revision = s.meshes.gpu_change_sequence();
        let resources_same = mesh.ptr_eq(&self.mesh)
            && textures.ptr_eq(&self.textures)
            && data.ptr_eq(&self.data)
            && self.mesh_revision == mesh_revision;
        let same = resources_same
            && self.scene == s.scene_serial
            && self.instances.as_ref().is_some_and(|prev| {
                prev.shares_storage_with(&s.instances)
                    || (revision.is_some() && revision == self.revision)
                    || (revision.is_none() && prev.as_slice() == s.instances.as_slice())
            });
        if !same {
            self.epoch = self.epoch.wrapping_add(1);
            self.sampled.clear();
            self.uncertified = false;
            let mut unique = std::collections::BTreeSet::new();
            for i in s.instances.iter() {
                let m = &i.material;
                self.uncertified |=
                    m.tess.is_some() || !i.morph_weights.is_empty() || m.alpha_hashed;
                for (role, id) in [
                    (TextureRole::Color, m.texture),
                    (TextureRole::Color, m.texture_emissive),
                    (TextureRole::Data, m.texture_normal),
                    (TextureRole::Data, m.texture_mr),
                    (TextureRole::Data, m.texture_height),
                ] {
                    if id != 0 {
                        unique.insert((role, id));
                    }
                }
            }
            self.sampled.extend(unique);
        }
        if self.shadows != Some(s.shadows) {
            self.epoch = self.epoch.wrapping_add(1);
            self.shadows = Some(s.shadows);
        }
        self.scene = s.scene_serial;
        self.revision = revision;
        self.instances = Some(s.instances.clone());
        self.mesh = mesh;
        self.mesh_revision = mesh_revision;
        self.textures = textures;
        self.data = data;
    }

    fn scene_key(
        &mut self,
        s: &RenderSnapshot,
        sky_epoch: u64,
        gpu: &FrameResources,
    ) -> Option<u64> {
        self.observe(s);
        if self.uncertified
            || !s.skin_palette.is_empty()
            || !s.skin_skeleton_overrides.is_empty()
            || s.foliage.procedural_scatter(&s.instances).is_some()
            || s.has_fade
            || !s.compute_graphs.is_empty()
            || !s.free_compute.is_empty()
            || !s.material_pipelines.is_empty()
            || !s.fn_graphs.is_empty()
            || !s.sg_envs.is_empty()
            // Their GPU data may change in-place while the snapshot/sky identity is stable
            // (rolling probe bake, local shadow atlas, cloud or atmosphere transport).
            || !s.probe_volumes.is_empty()
            || (s.reflection_probes_enabled && !s.reflection_probes.is_empty())
            || (s.shadows_enabled && s.lights.iter().any(|light| light.cast_shadows))
            || matches!(&s.sky_source, crate::snapshot::SkySource::Atmosphere(_)
                | crate::snapshot::SkySource::Graph(_))
            || s.free_light.is_some()
            || s.surface_graphs.iter().any(|g| !certified_graph(g))
        {
            return None;
        }
        let mut h = DefaultHasher::new();
        (
            self.epoch,
            s.scene_version,
            s.scene_asset_shader_revision,
            s.scene_asset_material_revision,
            s.textures.gpu_change_sequence(),
            s.textures_data.gpu_change_sequence(),
            sky_epoch,
        )
            .hash(&mut h);
        // Asset sync later in prepare only uploads when a library changes. Both library identity
        // and change sequence are already inputs; fail open while a referenced descriptor is
        // not resident. Check only distinct stock slots, not every instance or texture.
        for &(role, id) in &self.sampled {
            let lib = if role == TextureRole::Color {
                &s.textures
            } else {
                &s.textures_data
            };
            let gen = lib.generation(id as usize);
            let descriptor = gpu.checked_texture_descriptor(role, id, gen)?;
            (
                role,
                id,
                gen,
                descriptor.slot_plus_one,
                descriptor.layer,
                descriptor.format,
                descriptor.mips,
            )
                .hash(&mut h);
            if let Some((_, companion)) = descriptor.grass_binding() {
                let gen = lib.generation(companion as usize);
                let aux = gpu.checked_texture_descriptor(role, companion, gen)?;
                (
                    companion,
                    gen,
                    aux.slot_plus_one,
                    aux.layer,
                    aux.format,
                    aux.mips,
                )
                    .hash(&mut h);
            }
        }
        for m in [
            s.camera.view,
            s.camera.inv_view,
            s.camera.proj,
            s.camera.view_proj,
            s.camera.inv_view_proj,
        ] {
            m.to_cols_array().map(f32::to_bits).hash(&mut h);
        }
        s.camera.position.to_array().map(f32::to_bits).hash(&mut h);
        [s.camera.near, s.camera.far, s.lod_bias, s.sky_env_intensity]
            .map(f32::to_bits)
            .hash(&mut h);
        (
            s.glass_enabled,
            s.glass_depth_enabled,
            s.lod_enabled,
            s.shadows_enabled,
            s.env_spec_enabled,
            s.normals_mode as u32,
        )
            .hash(&mut h);
        (
            s.probe_gi,
            s.shadow_debug,
            s.shadow_debug_level.to_bits(),
            s.debug_shadow_range.map(f32::to_bits),
            s.sky_source.shader_mode().to_bits(),
            s.sky_source.hdri().map(|env| env.key),
            s.taa_enabled,
            s.shadow_taa_enabled,
            s.exposure.to_bits(),
        )
            .hash(&mut h);
        for v in [s.ambient_sky, s.ambient_ground] {
            v.to_array().map(f32::to_bits).hash(&mut h)
        }
        s.celestial.appearance_hash(false, &mut h);
        s.sun.is_some().hash(&mut h);
        if let Some(l) = s.sun {
            for v in [l.dir_to_light, l.color] {
                v.to_array().map(f32::to_bits).hash(&mut h)
            }
            [l.intensity, l.sun_size].map(f32::to_bits).hash(&mut h);
        }
        s.lights.len().hash(&mut h);
        for l in &s.lights {
            l.id.hash(&mut h);
            for v in [l.position, l.color] {
                v.to_array().map(f32::to_bits).hash(&mut h)
            }
            l.radius.to_bits().hash(&mut h);
            l.cast_shadows.hash(&mut h);
            l.contact.map(f32::to_bits).hash(&mut h);
            l.spot.is_some().hash(&mut h);
            if let Some(spot) = l.spot {
                spot.dir.to_array().map(f32::to_bits).hash(&mut h);
                [spot.angle_deg, spot.softness]
                    .map(f32::to_bits)
                    .hash(&mut h)
            }
        }
        for g in &s.surface_graphs {
            (g.uid, g.identity_hash, g.params_key).hash(&mut h);
            g.params_page.map(f32::to_bits).hash(&mut h);
        }
        Some(h.finish())
    }
}

// Fail closed for user WGSL, functions, animated inputs, imported resources,
// shader graph time/wind, and unknown future nodes. A pure node graph whose
// inputs are captured below can reuse just like stock PBR.
fn certified_graph(g: &crate::snapshot::SgFrameGraph) -> bool {
    use crate::shader_graph::SgNodeKind::*;
    g.identity_hash != 0
        && g.code.is_none()
        && g.params_storage_rows.is_none()
        && !g.graph.has_vertex_output()
        && g.graph.vertex_module_source().is_none()
        && g.graph.resources.is_empty()
        && g.graph.imports.is_empty()
        && g.graph.structs.is_empty()
        && g.graph.nodes.iter().all(|n| {
            n.defaults.values().all(|s| literal_default(s))
                && !matches!(
                    &n.kind,
                    LiteralConstant {
                        value: crate::shader_graph::SgParamValue::Texture(_)
                    }
                )
                && matches!(
                    &n.kind,
                    ConstantScalar { .. }
                        | ConstantColor { .. }
                        | ConstantVec2 { .. }
                        | LiteralConstant { .. }
                        | Uv
                        | Normal
                        | WorldPos
                        | TangentWorld
                        | ObjectAlbedo
                        | ObjectRoughness
                        | ObjectMetalness
                        | ObjectEmissive
                        | ParamScalar { .. }
                        | ParamColor { .. }
                        | Add
                        | Subtract
                        | Multiply
                        | Divide
                        | OneMinus
                        | Normalize
                        | Saturate
                        | Lerp
                        | Fresnel
                        | PlanarReflection
                        | SurfaceOutput
                        | GlassOutput
                        | SplitVec2
                        | SplitVec3
                        | SplitVec4
                        | CombineVec2
                        | CombineVec3
                        | CombineVec4
                )
        })
}

// Defaults are authored WGSL expressions: an otherwise constant node can still
// read frame time or a texture. Certify only numeric literals and constructors.
fn literal_default(value: &str) -> bool {
    let value = value.trim();
    let scalar = |s: &str| {
        s.trim()
            .trim_end_matches('f')
            .parse::<f32>()
            .is_ok_and(f32::is_finite)
    };
    if scalar(value) {
        return true;
    }
    [
        "vec2f(",
        "vec3f(",
        "vec4f(",
        "vec2<f32>(",
        "vec3<f32>(",
        "vec4<f32>(",
    ]
    .iter()
    .any(|ctor| {
        value
            .strip_prefix(ctor)
            .and_then(|v| v.strip_suffix(')'))
            .is_some_and(|args| args.split(',').all(scalar))
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn req(id: u64, content: Option<u64>) -> Option<Request> {
        Some(Request {
            plane: PlaneKey {
                scene: 1,
                id,
                generation: 1,
                plane: [0; 4],
                shadows: false,
                size: (8, 8),
            },
            content,
        })
    }
    fn table() -> Params {
        let mut t = [[0.; 24]; N];
        for (i, p) in t.iter_mut().enumerate() {
            p[0] = i as f32 + 1.;
            p[17] = 1.;
        }
        t
    }
    #[test]
    fn planar_explicit_defaults_must_not_hide_dynamic_shader_inputs() {
        let graph = |expr: &str| {
            let mut parsed = crate::shader_graph::ShaderGraph::new_surface("certificate QA");
            parsed.nodes[0]
                .defaults
                .insert("emissive".into(), expr.into());
            crate::snapshot::SgFrameGraph {
                uid: 123,
                graph: parsed,
                params_key: 0,
                params_page: [0.; crate::shader_graph::SG_PARAMS_PAGE_FLOATS],
                params_storage_rows: None,
                statics: Default::default(),
                identity_hash: 123,
                code: None,
            }
        };
        assert!(certified_graph(&graph("vec3f(0.8, 0.0, 0.0)")));
        assert!(!certified_graph(&graph("vec3f(frame.params.x)")));
        assert!(!certified_graph(&graph(
            "textureLoad(image, vec2i(0), 0).rgb"
        )));
    }
    #[test]
    fn planar_budget_cache_identity_and_rollback() {
        let mut s = PlanarUpdateScheduler::default();
        let r = [None, req(8, Some(1)), req(42, Some(1)), None];
        assert_eq!(s.select(r, 1), [None, Some((8, 8)), None, None]);
        s.commit(table());
        assert_eq!(s.select(r, 1), [None, None, Some((8, 8)), None]);
        assert_eq!(s.published_params()[1][0], 2.);
        s.commit(table());
        assert_eq!(s.select(r, 1), [None; N]);
        assert_eq!(s.counts(), (0, 2, 2, 0, 0, 1));
        let r = [None, req(9, None), req(43, None), None];
        s.select(r, 1);
        assert_eq!(s.published_params(), [[0.; 24]; N]);
        s.invalidate();
        s.commit(table());
        assert_eq!(s.published_params(), [[0.; 24]; N]);
    }
    #[test]
    fn planar_budget_rotates_under_continuous_dirt() {
        let mut s = PlanarUpdateScheduler::default();
        let r = std::array::from_fn(|i| req(i as u64, None));
        for n in 0..12 {
            let w = s.select(r, 1);
            assert_eq!(w.iter().position(Option::is_some), Some(n % 4));
            s.commit(table());
        }
    }
}
