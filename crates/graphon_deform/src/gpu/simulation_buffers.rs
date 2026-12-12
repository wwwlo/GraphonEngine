//! Persistent per-instance GPU buffers, using the tinyNeDO engine.js sizes.
//! Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0; modified for Rust pooling.
use super::allocator::{BufferPool, PooledBuffer};
use crate::{
    collision::{CollisionParams, GpuCollider, GpuTriangle, PackedCollisionScene},
    damage::{DynamicTopologyCapacity, PreparedDamage, TearingComponent},
    preprocess::PreparedMesh,
    render_mesh::PreparedRenderMesh,
    solver::{schedule::TopologyCounts, uniforms::*},
};
use std::collections::{BTreeMap, BTreeSet};

const STORAGE: wgpu::BufferUsages = wgpu::BufferUsages::STORAGE
    .union(wgpu::BufferUsages::COPY_DST)
    .union(wgpu::BufferUsages::COPY_SRC);
const UNIFORM: wgpu::BufferUsages = wgpu::BufferUsages::UNIFORM.union(wgpu::BufferUsages::COPY_DST);
const VERTEX: wgpu::BufferUsages = STORAGE.union(wgpu::BufferUsages::VERTEX);
const INDIRECT: wgpu::BufferUsages = STORAGE.union(wgpu::BufferUsages::INDIRECT);
const INDEX: wgpu::BufferUsages = STORAGE.union(wgpu::BufferUsages::INDEX);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BufferConfig {
    pub max_vt_pairs: u32,
    pub max_ee_pairs: u32,
    pub hash_size: u32,
    /// Allocation capacity, not an engine semantic limit. Increase per solver
    /// for dense scenes; every primitive type shares this stream.
    pub max_colliders: u32,
    /// Triangle storage used by Hull/Mesh SDF queries.
    pub max_collision_triangles: u32,
}
impl Default for BufferConfig {
    fn default() -> Self {
        Self {
            max_vt_pairs: 65536,
            max_ee_pairs: 65536,
            hash_size: 16384,
            max_colliders: 1024,
            max_collision_triangles: 65536,
        }
    }
}
impl BufferConfig {
    /// Mesh-relative initial allocation; pair budgets are estimates, not
    /// worst-case guarantees. Overflow is handled by the GPU fail-closed path.
    pub fn for_mesh(mesh: &PreparedMesh) -> Result<Self, &'static str> {
        let vertices = u32::try_from(mesh.positions.len()).map_err(|_| "vertex count overflow")?;
        let faces = u32::try_from(mesh.faces.len()).map_err(|_| "face count overflow")?;
        let edges = u32::try_from(mesh.edges.len()).map_err(|_| "edge count overflow")?;
        let hash_size = faces
            .max(edges)
            .max(1)
            .checked_mul(2)
            .and_then(u32::checked_next_power_of_two)
            .ok_or("hash capacity overflow")?;
        let max_vt_pairs = vertices
            .checked_mul(16)
            .ok_or("VT capacity overflow")?
            .max(1);
        let max_ee_pairs = edges.checked_mul(16).ok_or("EE capacity overflow")?.max(1);
        Ok(Self {
            hash_size,
            max_vt_pairs,
            max_ee_pairs,
            ..Self::default()
        })
    }

    /// Recommended larger allocation for rebuilding the solver after overflow.
    pub fn grow_contacts(self, flags: u32) -> Result<Self, &'static str> {
        let mut next = self;
        if flags & 1 != 0 {
            next.max_vt_pairs = self
                .max_vt_pairs
                .max(1)
                .checked_mul(2)
                .ok_or("VT capacity overflow")?;
        }
        if flags & 2 != 0 {
            next.max_ee_pairs = self
                .max_ee_pairs
                .max(1)
                .checked_mul(2)
                .ok_or("EE capacity overflow")?;
        }
        Ok(next)
    }
}
#[derive(Clone, Copy, Debug)]
pub struct BufferSpec {
    pub name: &'static str,
    pub bytes: u64,
    pub usage: wgpu::BufferUsages,
}
pub fn plan(mesh: &PreparedMesh, cfg: BufferConfig) -> Result<Vec<BufferSpec>, &'static str> {
    if !cfg.hash_size.is_power_of_two() {
        return Err("hash size must be a power of two");
    }
    if cfg.max_vt_pairs == 0 || cfg.max_ee_pairs == 0 {
        return Err("contact capacity must be positive");
    }
    let n = mesh.positions.len() as u64;
    let c = mesh.coarse.inv_size.len() as u64;
    let s = mesh.super_graph.inv_size.len() as u64;
    let ribbon_nodes = mesh.rod_ribbon_nodes.len() as u64;
    let ribbon_vertices = ribbon_nodes.checked_mul(2).ok_or("size overflow")?;
    if n == 0
        || c == 0
        || s == 0
        || [n, c, s, ribbon_nodes, ribbon_vertices]
            .iter()
            .any(|&v| v > u32::MAX as u64)
    {
        return Err("invalid mesh counts");
    }
    let mut out = Vec::new();
    let mut add = |name, bytes, usage| out.push(BufferSpec { name, bytes, usage });
    for name in ["pos_curr", "pos_prev"] {
        add(name, n * 16, VERTEX);
    }
    for name in [
        "vel_curr",
        "inertial",
        "candidate",
        "grad_u32",
        "raw_grad",
        "last_grad",
        "last_update",
        "update_out",
        "pred_disp",
        "dir_buf",
        "pin_targets",
    ] {
        add(name, n * 16, STORAGE);
    }
    for name in ["h0_buf", "v_buf"] {
        add(name, n * 128, STORAGE);
    }
    for name in ["coarse_acc", "coarse_h", "coarse_out"] {
        add(name, c * 128, STORAGE);
    }
    for name in ["super_acc", "super_h", "super_out"] {
        add(name, s * 128, STORAGE);
    }
    add("log_scale", 32, STORAGE);
    add("reduce_stats", n.div_ceil(64) * 16, STORAGE);
    add("pool_acc", 128, STORAGE);
    add("frac_u32", n * 4, STORAGE);
    // Last atomic stores the maximum primitive extent for this hash build.
    add("hash_head", (u64::from(cfg.hash_size) + 1) * 4, STORAGE);
    add(
        "prim_next",
        mesh.faces.len().max(mesh.edges.len()).max(1) as u64 * 4,
        STORAGE,
    );
    add("vt_pairs", u64::from(cfg.max_vt_pairs) * 8, STORAGE);
    add("ee_pairs", u64::from(cfg.max_ee_pairs) * 8, STORAGE);
    // VT, EE, current overflow, sticky overflow, max substep displacement bits.
    add("pair_counts", 20, STORAGE);
    add("indirect", 32, INDIRECT);
    add(
        "collision_params",
        std::mem::size_of::<CollisionParams>() as u64,
        UNIFORM.union(wgpu::BufferUsages::COPY_SRC),
    );
    add(
        "scene_colliders",
        u64::from(cfg.max_colliders.max(1))
            .checked_mul(std::mem::size_of::<GpuCollider>() as u64)
            .ok_or("size overflow")?,
        STORAGE,
    );
    add(
        "collision_tris",
        u64::from(cfg.max_collision_triangles.max(1))
            .checked_mul(std::mem::size_of::<GpuTriangle>() as u64)
            .ok_or("size overflow")?,
        STORAGE,
    );
    for (name, bytes) in [
        ("sim", 256),
        ("dat", 128),
        ("tp", 16),
        ("rod_params", 32),
        ("ribbon_params", 32),
        ("u_nedo", 16),
        ("sp", 16),
        ("ip", 16),
        ("cap_set", 2064),
    ] {
        // The resident topology patches SimParams on the device; COPY_SRC
        // enables explicit acceptance/diagnostic snapshots of that uniform.
        let usage = if name == "sim" {
            UNIFORM | wgpu::BufferUsages::COPY_SRC
        } else {
            UNIFORM
        };
        add(name, bytes, usage);
    }
    for (name, count, stride) in [
        ("rest_pos", mesh.rest_pos.len(), 16),
        ("faces", mesh.faces.len(), 16),
        ("face_dm_area", mesh.face_dm_inv.len(), 16),
        ("face_area", mesh.face_area.len(), 4),
        ("face_fiber", mesh.face_fiber.len(), 16),
        ("hinges", mesh.hinges.len(), 16),
        ("hinge_weight", mesh.hinge_weight.len(), 4),
        ("edges", mesh.edges.len(), 8),
        ("tets", mesh.tets.len(), 16),
        ("tet_dm_inv", mesh.tet_dm_inv.len(), 48),
        ("tet_mat", mesh.tet_mat.len(), 16),
        ("rod_segs", mesh.rod_segs.len(), 8),
        ("rod_seg_meta", mesh.rod_seg_meta.len(), 16),
        ("rod_bends", mesh.rod_bends.len(), 16),
        ("rod_bend_meta", mesh.rod_bend_meta.len(), 16),
        ("rod_bend_rest", mesh.rod_bend_rest.len(), 16),
        ("rod_twist_links", mesh.rod_twist_links.len(), 8),
        ("rod_twist_meta", mesh.rod_twist_meta.len(), 16),
        ("rod_rest_director", mesh.rod_rest_director.len(), 16),
        ("rod_director", mesh.rod_director.len(), 16),
        ("rod_root_director", mesh.rod_root_director.len(), 16),
        ("rod_torque_u32", mesh.rod_segs.len(), 4),
        ("rod_ribbon_nodes", mesh.rod_ribbon_nodes.len(), 16),
        ("rod_ribbon_output", mesh.rod_ribbon_output.len(), 4),
        ("rod_ribbon_u", mesh.rod_ribbon_u.len(), 4),
        ("csr_row_ptr", mesh.fine.row_ptr.len(), 4),
        ("csr_neighbors", mesh.fine.neighbors.len(), 4),
        ("cluster_id", mesh.coarse.id.len(), 4),
        ("cluster_inv_size", mesh.coarse.inv_size.len(), 4),
        ("coarse_row_ptr", mesh.coarse.adjacency.row_ptr.len(), 4),
        ("coarse_neighbors", mesh.coarse.adjacency.neighbors.len(), 4),
        ("super_id", mesh.super_graph.id.len(), 4),
        ("super_inv_size", mesh.super_graph.inv_size.len(), 4),
        ("super_row_ptr", mesh.super_graph.adjacency.row_ptr.len(), 4),
        (
            "super_neighbors",
            mesh.super_graph.adjacency.neighbors.len(),
            4,
        ),
    ] {
        add(
            name,
            (count as u64)
                .checked_mul(stride)
                .ok_or("size overflow")?
                .max(stride),
            STORAGE,
        );
    }
    add(
        "ribbon_pos",
        ribbon_vertices
            .checked_mul(16)
            .ok_or("size overflow")?
            .max(16),
        VERTEX.union(wgpu::BufferUsages::COPY_SRC),
    );
    add(
        "ribbon_norm",
        ribbon_vertices
            .checked_mul(16)
            .ok_or("size overflow")?
            .max(16),
        VERTEX,
    );
    add(
        "ribbon_tangent",
        ribbon_vertices
            .checked_mul(16)
            .ok_or("size overflow")?
            .max(16),
        VERTEX,
    );
    Ok(out)
}

fn append_render_plan(
    out: &mut Vec<BufferSpec>,
    render: &PreparedRenderMesh,
) -> Result<(), &'static str> {
    let vertices = u64::from(render.vertex_count());
    let faces = u64::from(render.face_count());
    let indices = u64::from(render.index_count());
    if vertices == 0 || faces == 0 || indices == 0 {
        return Err("invalid render mesh counts");
    }
    let mut add = |name, bytes, usage| out.push(BufferSpec { name, bytes, usage });
    add("upsample_params", 16, UNIFORM);
    add("norm_params", 16, UNIFORM);
    add(
        "cage_bindings",
        vertices.checked_mul(48).ok_or("size overflow")?,
        STORAGE,
    );
    add(
        "render_anim_targets",
        u64::from(render.simulation_vertices)
            .checked_mul(16)
            .ok_or("size overflow")?,
        STORAGE,
    );
    add(
        "render_pos",
        vertices.checked_mul(16).ok_or("size overflow")?,
        VERTEX.union(wgpu::BufferUsages::COPY_SRC),
    );
    add(
        "render_normal",
        vertices.checked_mul(16).ok_or("size overflow")?,
        VERTEX,
    );
    add(
        "render_tangent",
        vertices.checked_mul(16).ok_or("size overflow")?,
        VERTEX,
    );
    add(
        "render_uv",
        vertices.checked_mul(8).ok_or("size overflow")?,
        VERTEX,
    );
    add(
        "render_faces",
        faces.checked_mul(16).ok_or("size overflow")?,
        STORAGE,
    );
    add(
        "render_indices",
        indices.checked_mul(4).ok_or("size overflow")?,
        INDEX,
    );
    add(
        "render_frame_acc",
        vertices.checked_mul(48).ok_or("size overflow")?,
        STORAGE,
    );
    Ok(())
}

fn plan_dynamic(
    mesh: &PreparedMesh,
    cfg: BufferConfig,
    cap: DynamicTopologyCapacity,
    damage: &PreparedDamage,
) -> Result<Vec<BufferSpec>, &'static str> {
    if cap.vertices < mesh.positions.len()
        || cap.faces < mesh.faces.len()
        || cap.edges < mesh.edges.len()
        || cap.hinges < mesh.hinges.len()
        || cap.clusters < mesh.coarse.inv_size.len()
        || cap.supers < mesh.super_graph.inv_size.len()
    {
        return Err("dynamic topology capacity smaller than mesh");
    }
    if [
        cap.vertices,
        cap.faces,
        cap.edges,
        cap.hinges,
        cap.clusters,
        cap.supers,
    ]
    .iter()
    .any(|&count| count > u32::MAX as usize)
    {
        return Err("dynamic topology capacity exceeds u32 index space");
    }
    let mut out = plan(mesh, cfg)?;
    let v = cap.vertices as u64;
    let f = cap.faces as u64;
    let e = cap.edges as u64;
    let h = cap.hinges as u64;
    let c = cap.clusters as u64;
    let sp = cap.supers as u64;
    let set = |out: &mut Vec<BufferSpec>, name: &str, bytes: u64| {
        if let Some(spec) = out.iter_mut().find(|spec| spec.name == name) {
            spec.bytes = bytes.max(16);
        }
    };
    for name in [
        "pos_curr",
        "pos_prev",
        "vel_curr",
        "inertial",
        "candidate",
        "grad_u32",
        "raw_grad",
        "last_grad",
        "last_update",
        "update_out",
        "pred_disp",
        "dir_buf",
        "pin_targets",
        "rest_pos",
    ] {
        set(&mut out, name, v.checked_mul(16).ok_or("size overflow")?);
    }
    for name in ["h0_buf", "v_buf"] {
        set(&mut out, name, v.checked_mul(128).ok_or("size overflow")?);
    }
    set(
        &mut out,
        "reduce_stats",
        v.div_ceil(64).checked_mul(16).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "frac_u32",
        v.checked_mul(4).ok_or("size overflow")?,
    );
    set(&mut out, "faces", f.checked_mul(16).ok_or("size overflow")?);
    set(
        &mut out,
        "face_dm_area",
        f.checked_mul(16).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "face_area",
        f.checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "face_fiber",
        f.checked_mul(16).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "hinges",
        h.checked_mul(16).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "hinge_weight",
        h.checked_mul(4).ok_or("size overflow")?,
    );
    set(&mut out, "edges", e.checked_mul(8).ok_or("size overflow")?);
    set(
        &mut out,
        "prim_next",
        f.max(e).max(1).checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "cluster_id",
        v.checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "cluster_inv_size",
        c.checked_mul(4).ok_or("size overflow")?,
    );
    for name in ["coarse_acc", "coarse_h", "coarse_out"] {
        set(&mut out, name, c.checked_mul(128).ok_or("size overflow")?);
    }
    set(
        &mut out,
        "coarse_row_ptr",
        (c + 1).checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "coarse_neighbors",
        (mesh.coarse.adjacency.neighbors.len() as u64)
            .max(c.saturating_mul(8))
            .checked_mul(4)
            .ok_or("size overflow")?,
    );
    set(
        &mut out,
        "super_id",
        c.checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "super_inv_size",
        sp.checked_mul(4).ok_or("size overflow")?,
    );
    for name in ["super_acc", "super_h", "super_out"] {
        set(&mut out, name, sp.checked_mul(128).ok_or("size overflow")?);
    }
    set(
        &mut out,
        "super_row_ptr",
        (sp + 1).checked_mul(4).ok_or("size overflow")?,
    );
    set(
        &mut out,
        "super_neighbors",
        (mesh.super_graph.adjacency.neighbors.len() as u64)
            .max(sp.saturating_mul(8))
            .checked_mul(4)
            .ok_or("size overflow")?,
    );

    out.push(BufferSpec {
        name: "tear_params",
        bytes: 64,
        usage: UNIFORM,
    });
    out.push(BufferSpec {
        name: "damage_edge_meta",
        bytes: e.checked_mul(16).ok_or("size overflow")?.max(16),
        usage: STORAGE,
    });
    out.push(BufferSpec {
        name: "damage_edge_data",
        bytes: e.checked_mul(16).ok_or("size overflow")?.max(16),
        usage: STORAGE,
    });
    out.push(BufferSpec {
        name: "damage_edge_aux",
        bytes: e.checked_mul(8).ok_or("size overflow")?.max(16),
        usage: STORAGE,
    });
    let event_bytes = (damage.event_words() as u64)
        .checked_mul(4)
        .ok_or("size overflow")?;
    out.push(BufferSpec {
        name: "damage_events",
        bytes: event_bytes.max(16),
        usage: STORAGE,
    });
    Ok(out)
}

/// Actual queue writes issued by one collider snapshot update.
/// Record granularity preserves the exact GPU ABI, including float bit patterns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CollisionUploadStats {
    pub writes: u64,
    pub bytes: u64,
    pub skipped_bytes: u64,
}

#[derive(Default)]
struct CollisionUploadCache {
    params: Option<CollisionParams>,
    colliders: Vec<GpuCollider>,
    triangles: Vec<GpuTriangle>,
    last: CollisionUploadStats,
}

/// A CPU shadow of the active GPU prefix. Never compare floats with epsilon:
/// even a signed-zero change is a change in the uploaded representation.
/// Inactive tail records need not be cleared; a later expansion uploads them.
fn upload_dirty_records<T: bytemuck::Pod>(
    shadow: &mut Vec<T>,
    incoming: &[T],
    stats: &mut CollisionUploadStats,
    mut write: impl FnMut(u64, &[u8]),
) {
    let stride = std::mem::size_of::<T>();
    let common = shadow.len().min(incoming.len());
    let old = bytemuck::cast_slice::<T, u8>(&shadow[..common]);
    let new = bytemuck::cast_slice::<T, u8>(incoming);
    // Fast path: static geometry and stationary rigid bodies.
    if common == incoming.len() && old == new {
        stats.skipped_bytes += new.len() as u64;
        shadow.truncate(incoming.len());
        return;
    }
    let changed = |index: usize| {
        index >= common
            || old[index * stride..(index + 1) * stride]
                != new[index * stride..(index + 1) * stride]
    };
    let mut i = 0;
    while i < incoming.len() {
        let start = i;
        if !changed(i) {
            i += 1;
            stats.skipped_bytes += stride as u64;
            continue;
        }
        i += 1;
        while i < incoming.len() && changed(i) {
            i += 1;
        }
        let offset = start * stride;
        let bytes = &new[offset..i * stride];
        write(offset as u64, bytes);
        stats.writes += 1;
        stats.bytes += bytes.len() as u64;
    }
    shadow.resize(incoming.len(), T::zeroed());
    // Refresh the CPU mirror, retaining the allocation.
    // The full memcpy is avoided on the common unchanged path above.
    shadow.copy_from_slice(incoming);
}

pub struct SimulationBuffers {
    buffers: BTreeMap<&'static str, PooledBuffer>,
    collision_upload: std::sync::Mutex<CollisionUploadCache>,
    pub config: BufferConfig,
    counts: (u32, u32, u32),
    topology: TopologyCounts,
    rod_counts: (u32, u32),
    rod_ribbon_nodes: u32,
    rod_angular_damping: f32,
    damage_component: Option<TearingComponent>,
    damage_event_words: u32,
    streaming_damage: bool,
    render_counts: (u32, u32, u32),
    fp16: bool,
}
impl SimulationBuffers {
    pub fn create(
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        fp16: bool,
    ) -> Result<Self, &'static str> {
        Self::create_internal(pool, mesh, cfg, fp16, None, None, None, None)
    }

    pub fn create_with_render_mesh(
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        fp16: bool,
        render: &PreparedRenderMesh,
    ) -> Result<Self, &'static str> {
        Self::create_internal(pool, mesh, cfg, fp16, None, None, None, Some(render))
    }

    pub fn create_with_damage(
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        fp16: bool,
        damage: &PreparedDamage,
        capacity: DynamicTopologyCapacity,
        initial_velocities: Option<&[[f32; 4]]>,
    ) -> Result<Self, &'static str> {
        Self::create_internal(
            pool,
            mesh,
            cfg,
            fp16,
            Some(damage),
            Some(capacity),
            initial_velocities,
            None,
        )
    }

    pub fn create_with_damage_and_render_mesh(
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        fp16: bool,
        damage: &PreparedDamage,
        capacity: DynamicTopologyCapacity,
        initial_velocities: Option<&[[f32; 4]]>,
        render: &PreparedRenderMesh,
    ) -> Result<Self, &'static str> {
        Self::create_internal(
            pool,
            mesh,
            cfg,
            fp16,
            Some(damage),
            Some(capacity),
            initial_velocities,
            Some(render),
        )
    }

    fn create_internal(
        pool: &mut BufferPool<'_>,
        mesh: &PreparedMesh,
        cfg: BufferConfig,
        fp16: bool,
        damage: Option<&PreparedDamage>,
        capacity: Option<DynamicTopologyCapacity>,
        initial_velocities: Option<&[[f32; 4]]>,
        render: Option<&PreparedRenderMesh>,
    ) -> Result<Self, &'static str> {
        let limits = pool.limits();
        let max_dispatch = u64::from(limits.max_compute_workgroups_per_dimension);
        if [
            mesh.positions.len() as u64,
            mesh.faces.len() as u64,
            mesh.edges.len() as u64,
            mesh.hinges.len() as u64,
            mesh.tets.len() as u64,
            mesh.rod_segs.len() as u64,
            mesh.rod_bends.len() as u64,
            mesh.rod_ribbon_nodes.len() as u64,
            u64::from(cfg.max_vt_pairs),
            u64::from(cfg.max_ee_pairs),
            u64::from(cfg.hash_size),
        ]
        .iter()
        .any(|n| n.div_ceil(64) > max_dispatch)
            || mesh.coarse.inv_size.len() as u64 > max_dispatch
            || mesh.super_graph.inv_size.len() as u64 > max_dispatch
        {
            return Err("dispatch limit");
        }
        if mesh.pinned.len() != mesh.positions.len() || mesh.rest_pos.len() != mesh.positions.len()
        {
            return Err("invalid mesh vertex arrays");
        }
        if mesh.face_fiber.len() != mesh.faces.len() {
            return Err("invalid cloth fiber array");
        }
        if mesh.rod_seg_meta.len() != mesh.rod_segs.len()
            || mesh.rod_rest_director.len() != mesh.rod_segs.len()
            || mesh.rod_director.len() != mesh.rod_segs.len()
            || mesh.rod_root_director.len() != mesh.rod_segs.len()
            || mesh.rod_bend_meta.len() != mesh.rod_bends.len()
            || mesh.rod_bend_rest.len() != mesh.rod_bends.len()
            || mesh.rod_twist_links.len() != mesh.rod_bends.len()
            || mesh.rod_twist_meta.len() != mesh.rod_bends.len()
            || mesh.rod_ribbon_nodes.len() != mesh.rod_ribbon_output.len()
            || mesh.rod_ribbon_nodes.len() != mesh.rod_ribbon_u.len()
        {
            return Err("invalid rod mesh arrays");
        }
        let mut ribbon_outputs = BTreeSet::new();
        for (node, &output) in mesh.rod_ribbon_nodes.iter().zip(&mesh.rod_ribbon_output) {
            if node[0] as usize >= mesh.positions.len()
                || node[1] as usize >= mesh.positions.len()
                || node[2] as usize >= mesh.positions.len()
                || node[3] as usize >= mesh.rod_segs.len()
                || output as usize >= mesh.rod_ribbon_nodes.len()
                || !ribbon_outputs.insert(output)
            {
                return Err("invalid rod ribbon topology");
            }
        }
        if damage.is_some() != capacity.is_some() {
            return Err("damage capacity mismatch");
        }
        if let Some(render) = render {
            render.validate_for(mesh)?;
            if [
                u64::from(render.vertex_count()),
                u64::from(render.face_count()),
            ]
            .iter()
            .any(|count| count.div_ceil(64) > max_dispatch)
            {
                return Err("render reconstruction dispatch limit");
            }
        }
        if let Some(damage) = damage {
            if damage.edge_meta.len() != mesh.edges.len()
                || damage.edge_data.len() != mesh.edges.len()
                || damage.edge_aux.len() != mesh.edges.len()
            {
                return Err("damage metadata does not match mesh edges");
            }
        }
        if let Some(velocities) = initial_velocities {
            if velocities.len() != mesh.positions.len() {
                return Err("initial velocity count mismatch");
            }
            if velocities.iter().flatten().any(|v| !v.is_finite()) {
                return Err("non-finite initial velocities");
            }
        }
        let mut specs = match (damage, capacity) {
            (Some(damage), Some(capacity)) => plan_dynamic(mesh, cfg, capacity, damage)?,
            (None, None) => plan(mesh, cfg)?,
            _ => return Err("damage capacity mismatch"),
        };
        if let Some(render) = render {
            append_render_plan(&mut specs, render)?;
        }
        let mut buffers = BTreeMap::new();
        for spec in specs {
            match pool.acquire(spec.name, spec.bytes, spec.usage) {
                Ok(b) => {
                    buffers.insert(spec.name, b);
                }
                Err(e) => {
                    pool.retire(buffers.into_values());
                    return Err(e);
                }
            }
        }
        let topology = TopologyCounts {
            vertices: mesh.positions.len() as u32,
            faces: mesh.faces.len() as u32,
            hinges: mesh.hinges.len() as u32,
            edges: mesh.edges.len() as u32,
            tets: mesh.tets.len() as u32,
            rod_segments: mesh.rod_segs.len() as u32,
            rod_bends: mesh.rod_bends.len() as u32,
            damage_faces: if damage.is_some() {
                mesh.faces.len() as u32
            } else {
                0
            },
            damage_edges: if damage.is_some() {
                mesh.edges.len() as u32
            } else {
                0
            },
            damage_hinges: if damage.is_some() {
                mesh.hinges.len() as u32
            } else {
                0
            },
        };
        let rod_counts = (mesh.rod_segs.len() as u32, mesh.rod_bends.len() as u32);
        let rod_ribbon_nodes = mesh.rod_ribbon_nodes.len() as u32;
        let result = Self {
            buffers,
            collision_upload: Default::default(),
            config: cfg,
            topology,
            counts: (
                mesh.positions.len() as u32,
                mesh.coarse.inv_size.len() as u32,
                mesh.super_graph.inv_size.len() as u32,
            ),
            rod_counts,
            rod_ribbon_nodes,
            rod_angular_damping: mesh.rod_angular_damping,
            damage_component: damage.map(|prepared| prepared.component),
            streaming_damage: false,
            damage_event_words: damage
                .map(|prepared| prepared.event_words() as u32)
                .unwrap_or(0),
            render_counts: render
                .map(|prepared| {
                    (
                        prepared.vertex_count(),
                        prepared.face_count(),
                        prepared.index_count(),
                    )
                })
                .unwrap_or((0, 0, 0)),
            fp16,
        };
        // Reset reused storage before any dispatch, without a new GPU buffer.
        // Chunked queue writes keep temporary host memory bounded.
        let zero = [0u8; 65536];
        for b in result.buffers.values() {
            let mut offset = 0;
            while offset < b.capacity() {
                let size = (b.capacity() - offset).min(zero.len() as u64) as usize;
                pool.queue().write_buffer(b.buffer(), offset, &zero[..size]);
                offset += size as u64;
            }
        }
        let q = pool.queue();
        let write = |name, bytes: &[u8]| {
            if !bytes.is_empty() {
                q.write_buffer(result.get(name), 0, bytes);
            }
        };
        for name in ["pos_curr", "pos_prev", "candidate", "inertial"] {
            write(name, bytemuck::cast_slice(&mesh.positions));
        }
        let velocity: Vec<[f32; 4]> = if let Some(initial) = initial_velocities {
            initial
                .iter()
                .zip(&mesh.pinned)
                .map(|(value, &p)| [value[0], value[1], value[2], p])
                .collect()
        } else {
            mesh.pinned.iter().map(|&p| [0f32, 0., 0., p]).collect()
        };
        write("vel_curr", bytemuck::cast_slice(&velocity));
        let log = 1e-4f32.ln();
        write(
            "log_scale",
            bytemuck::cast_slice(&[log, log, log, 0., log, log, log, 0.]),
        );
        macro_rules! upload {($($name:literal => $data:expr),* $(,)?)=>{$(write($name,bytemuck::cast_slice($data));)*};}
        upload!("rest_pos"=>&mesh.rest_pos,"faces"=>&mesh.faces,"face_dm_area"=>&mesh.face_dm_inv,
            "face_area"=>&mesh.face_area,"face_fiber"=>&mesh.face_fiber,
            "hinges"=>&mesh.hinges,"hinge_weight"=>&mesh.hinge_weight,
            "edges"=>&mesh.edges,"tets"=>&mesh.tets,"tet_dm_inv"=>&mesh.tet_dm_inv,"tet_mat"=>&mesh.tet_mat,
            "rod_segs"=>&mesh.rod_segs,"rod_seg_meta"=>&mesh.rod_seg_meta,
            "rod_bends"=>&mesh.rod_bends,"rod_bend_meta"=>&mesh.rod_bend_meta,
            "rod_bend_rest"=>&mesh.rod_bend_rest,"rod_twist_links"=>&mesh.rod_twist_links,
            "rod_twist_meta"=>&mesh.rod_twist_meta,"rod_rest_director"=>&mesh.rod_rest_director,
            "rod_director"=>&mesh.rod_director,"rod_root_director"=>&mesh.rod_root_director,
            "rod_ribbon_nodes"=>&mesh.rod_ribbon_nodes,
            "rod_ribbon_output"=>&mesh.rod_ribbon_output,
            "rod_ribbon_u"=>&mesh.rod_ribbon_u,
            "csr_row_ptr"=>&mesh.fine.row_ptr,"csr_neighbors"=>&mesh.fine.neighbors,
            "cluster_id"=>&mesh.coarse.id,"cluster_inv_size"=>&mesh.coarse.inv_size,
            "coarse_row_ptr"=>&mesh.coarse.adjacency.row_ptr,"coarse_neighbors"=>&mesh.coarse.adjacency.neighbors,
            "super_id"=>&mesh.super_graph.id,"super_inv_size"=>&mesh.super_graph.inv_size,
            "super_row_ptr"=>&mesh.super_graph.adjacency.row_ptr,"super_neighbors"=>&mesh.super_graph.adjacency.neighbors);
        write(
            "tp",
            bytemuck::bytes_of(&TetParams {
                num_tets: mesh.tets.len() as u32,
                inversion_min_j: mesh.tet_inversion[0],
                inversion_stiffness: mesh.tet_inversion[1],
                inversion_max_stress: mesh.tet_inversion[2],
            }),
        );
        write(
            "rod_params",
            bytemuck::bytes_of(&RodParams {
                num_segs: mesh.rod_segs.len() as u32,
                num_bends: mesh.rod_bends.len() as u32,
                dt: 0.0,
                angular_damping: mesh.rod_angular_damping,
                wind_drag: [0.0; 4],
            }),
        );
        write(
            "ribbon_params",
            bytemuck::bytes_of(&RibbonParams {
                num_nodes: mesh.rod_ribbon_nodes.len() as u32,
                _p0: 0,
                _p1: 0,
                _p2: 0,
                cam_pos_width: [0.0; 4],
            }),
        );
        write(
            "u_nedo",
            bytemuck::bytes_of(&NedoUniforms::new(
                mesh.positions.len() as u32,
                mesh.coarse.inv_size.len() as u32,
            )),
        );
        write(
            "sp",
            bytemuck::bytes_of(&SuperParams {
                num_clusters: mesh.coarse.inv_size.len() as u32,
                num_supers: mesh.super_graph.inv_size.len() as u32,
                is_f16: u32::from(fp16),
                ..Default::default()
            }),
        );
        write(
            "ip",
            bytemuck::bytes_of(&IndParams {
                max_vt: cfg.max_vt_pairs,
                max_ee: cfg.max_ee_pairs,
                ..Default::default()
            }),
        );
        write(
            "indirect",
            bytemuck::cast_slice(&[0u32, 1, 1, 0, 0, 1, 1, 0]),
        );
        // Pooled buffers may retain sticky overflow flags from an older instance.
        write("pair_counts", bytemuck::cast_slice(&[0u32; 5]));
        if let Some(damage) = damage {
            upload!(
                "damage_edge_meta"=>&damage.edge_meta,
                "damage_edge_data"=>&damage.edge_data,
                "damage_edge_aux"=>&damage.edge_aux
            );
            write(
                "tear_params",
                bytemuck::bytes_of(&damage.tear_params(mesh, 0.0)),
            );
        }
        if let Some(render) = render {
            upload!(
                "cage_bindings"=>&render.bindings,
                "render_faces"=>&render.faces,
                "render_uv"=>&render.uvs
            );
            write("render_pos", bytemuck::cast_slice(&render.rest_positions));
            write("render_indices", bytemuck::cast_slice(&render.indices));
            write(
                "upsample_params",
                bytemuck::bytes_of(&UpsampleParams {
                    num_fine_verts: render.vertex_count(),
                    num_splats: 0,
                    _pad0: 0,
                    _pad1: 0,
                }),
            );
            write(
                "norm_params",
                bytemuck::bytes_of(&NormParams {
                    num_verts: render.vertex_count(),
                    num_faces: render.face_count(),
                    _pad0: 0,
                    _pad1: 0,
                }),
            );
        }
        Ok(result)
    }
    pub fn counts(&self) -> (u32, u32, u32) {
        self.counts
    }
    pub fn topology_counts(&self) -> TopologyCounts {
        self.topology
    }
    pub fn fp16(&self) -> bool {
        self.fp16
    }
    pub fn get(&self, name: &str) -> &wgpu::Buffer {
        self.buffers[name].buffer()
    }
    pub fn lookup(&self, name: &str) -> Option<&wgpu::Buffer> {
        self.buffers.get(name).map(PooledBuffer::buffer)
    }
    pub fn bytes(&self) -> u64 {
        self.buffers.values().map(PooledBuffer::capacity).sum()
    }
    /// Encode before the first simulation substep of each rendered frame.
    pub fn snapshot_previous(&self, encoder: &mut wgpu::CommandEncoder) {
        let size = u64::from(self.counts.0) * 16;
        encoder.copy_buffer_to_buffer(self.get("pos_curr"), 0, self.get("pos_prev"), 0, size);
    }
    pub fn update_uniforms(
        &self,
        queue: &wgpu::Queue,
        sim: &SimParams,
        dat: &DatParams,
        caps: &CapsuleSet,
    ) -> Result<(), &'static str> {
        self.write_uniforms(sim, dat, caps, |buffer, offset, bytes| {
            queue.write_buffer(buffer, offset, bytes);
        })
    }

    /// The batched solver records uploads in command order instead of
    /// queue.write_buffer, whose writes precede an entire submission.
    pub(crate) fn write_uniforms(
        &self,
        sim: &SimParams,
        dat: &DatParams,
        caps: &CapsuleSet,
        mut write: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(), &'static str> {
        if sim.max_vt_pairs > self.config.max_vt_pairs
            || sim.ee_params[0] > self.config.max_ee_pairs
            || sim.hash_table_mask != self.config.hash_size - 1
        {
            return Err("uniform capacity mismatch");
        }
        write(self.get("sim"), 0, bytemuck::bytes_of(sim));
        write(self.get("dat"), 0, bytemuck::bytes_of(dat));
        write(self.get("cap_set"), 0, bytemuck::bytes_of(caps));
        if self.rod_counts.0 > 0 {
            let rod = RodParams {
                num_segs: self.rod_counts.0,
                num_bends: self.rod_counts.1,
                dt: sim.dt,
                angular_damping: self.rod_angular_damping,
                wind_drag: sim.wind_vec,
            };
            write(self.get("rod_params"), 0, bytemuck::bytes_of(&rod));
        }
        if let Some(component) = self.damage_component {
            let params = TearParams {
                num_faces: self.topology.damage_faces,
                num_hinges: self.topology.damage_hinges,
                num_edges: self.topology.damage_edges,
                mode: component.mode as u32,
                enable_tear: u32::from(component.enable_tearing),
                enable_plastic: u32::from(component.enable_plasticity),
                max_events: component.event_capacity,
                _p0: u32::from(self.streaming_damage),
                yield_thresh: component.yield_threshold,
                yield_rate: component.yield_rate,
                tear_thresh: component.tear_threshold,
                min_dm_scale: component.min_dm_scale,
                weakening_start: component.weakening_start,
                weakening_rate: component.weakening_rate,
                min_strength: component.min_strength,
                dt: sim.dt,
            };
            write(self.get("tear_params"), 0, bytemuck::bytes_of(&params));
        }
        Ok(())
    }
    /// Expand overflowed VT/EE streams between GPU frames without resetting
    /// position, velocity, multigrid or neural state. The shader's direct
    /// enumeration fallback has already processed every pair in the overflowing
    /// step, so no simulation replay or speculative readback is necessary.
    ///
    /// Call after dropping the solver and all bind groups referencing these
    /// streams; construct a new scheduler before the next advance_frame.
    pub fn grow_contact_capacity(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        flags: u32,
    ) -> Result<bool, String> {
        self.grow_contact_capacity_impl(device, queue, flags, true)
    }

    /// Realtime growth after an asynchronous snapshot. Preserve sticky bits
    /// written by submissions newer than the snapshot; clearing is explicit.
    pub fn grow_contact_capacity_preserving_overflow(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        flags: u32,
    ) -> Result<bool, String> {
        self.grow_contact_capacity_impl(device, queue, flags, false)
    }

    fn grow_contact_capacity_impl(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        flags: u32,
        clear_overflow: bool,
    ) -> Result<bool, String> {
        if flags & 3 == 0 {
            return Ok(false);
        }
        let limits = device.limits();
        let max_pairs = (limits
            .max_buffer_size
            .min(u64::from(limits.max_storage_buffer_binding_size))
            / 8)
        .min(u64::from(limits.max_compute_workgroups_per_dimension) * 64)
        .min(u64::from(u32::MAX)) as u32;

        let mut pending = Vec::new();
        for (bit, name, current) in [
            (1u32, "vt_pairs", self.config.max_vt_pairs),
            (2u32, "ee_pairs", self.config.max_ee_pairs),
        ] {
            if flags & bit == 0 {
                continue;
            }
            let target = current.saturating_mul(2).max(1024).min(max_pairs);
            if target <= current {
                return Err(format!(
                    "{name} cannot grow beyond GPU capacity {current}; lossless fallback remains active"
                ));
            }
            let original = self.buffers.get(name).ok_or("missing contact stream")?;
            let buffer = PooledBuffer::allocate_scene_stream(
                device,
                name,
                u64::from(target) * 8,
                original.buffer().usage(),
            )
            .map_err(str::to_string)?;
            pending.push((name, target, buffer));
        }

        for (name, target, buffer) in pending {
            self.buffers.insert(name, buffer);
            if name == "vt_pairs" {
                self.config.max_vt_pairs = target;
            } else {
                self.config.max_ee_pairs = target;
            }
        }
        queue.write_buffer(
            self.get("ip"),
            0,
            bytemuck::bytes_of(&IndParams {
                max_vt: self.config.max_vt_pairs,
                max_ee: self.config.max_ee_pairs,
                ..Default::default()
            }),
        );
        // Clear the sticky report only after the new buffers and indirect
        // capacities have been published on the same queue.
        if clear_overflow {
            queue.write_buffer(
                self.get("pair_counts"),
                8,
                bytemuck::cast_slice(&[0u32, 0u32]),
            );
        }
        Ok(true)
    }

    /// Amortized growth of the two scene-only buffers. Simulation positions,
    /// velocities, neural state and topology are never rebuilt or reset.
    /// Call before creating solver bind groups; only replaced streams are invalidated.
    pub fn ensure_collision_capacity(
        &mut self,
        device: &wgpu::Device,
        scene: &PackedCollisionScene,
    ) -> Result<bool, String> {
        let needed_colliders = u32::try_from(scene.colliders.len())
            .map_err(|_| "collider stream exceeds u32 index space")?;
        let needed_triangles = u32::try_from(scene.triangles.len())
            .map_err(|_| "collider triangle stream exceeds u32 index space")?;
        let mut grew = false;
        for (name, needed, capacity) in [
            (
                "scene_colliders",
                needed_colliders,
                &mut self.config.max_colliders,
            ),
            (
                "collision_tris",
                needed_triangles,
                &mut self.config.max_collision_triangles,
            ),
        ] {
            if needed <= *capacity {
                continue;
            }
            let new_capacity = needed.checked_next_power_of_two().unwrap_or(needed);
            let stride = if name == "scene_colliders" {
                std::mem::size_of::<GpuCollider>() as u64
            } else {
                std::mem::size_of::<GpuTriangle>() as u64
            };
            let bytes = u64::from(new_capacity)
                .checked_mul(stride)
                .ok_or("collision buffer size overflow")?;
            let old = self
                .buffers
                .get(name)
                .ok_or("missing collision GPU stream")?;
            let replacement =
                PooledBuffer::allocate_scene_stream(device, name, bytes, old.buffer().usage())
                    .map_err(str::to_owned)?;
            self.buffers.insert(name, replacement);
            let cache = self
                .collision_upload
                .get_mut()
                .map_err(|_| "collision upload cache poisoned")?;
            if name == "scene_colliders" {
                cache.colliders.clear();
            } else {
                cache.triangles.clear();
            }
            *capacity = new_capacity;
            grew = true;
        }
        Ok(grew)
    }

    /// Upload only changed collision records. The GPU buffers persist across
    /// ticks; the shadow belongs to these exact allocations, not the scheduler
    /// or transient scene. Queue ordering is unchanged (writes precede dispatch).
    pub fn update_collision_scene(
        &self,
        queue: &wgpu::Queue,
        scene: &PackedCollisionScene,
    ) -> Result<(), String> {
        self.write_collision_scene(scene, |buffer, offset, bytes| {
            queue.write_buffer(buffer, offset, bytes);
        })
    }

    pub(crate) fn write_collision_scene(
        &self,
        scene: &PackedCollisionScene,
        mut write: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(), String> {
        if scene.params.count as usize != scene.colliders.len() {
            return Err("collision header count does not match collider array".into());
        }
        if scene.colliders.len() > self.config.max_colliders as usize {
            return Err(format!(
                "scene needs {} colliders but solver capacity is {}; increase BufferConfig::max_colliders",
                scene.colliders.len(),
                self.config.max_colliders
            ));
        }
        if scene.triangles.len() > self.config.max_collision_triangles as usize {
            return Err(format!(
                "scene needs {} collision triangles but solver capacity is {}; increase BufferConfig::max_collision_triangles",
                scene.triangles.len(),
                self.config.max_collision_triangles
            ));
        }
        let mut cache = self
            .collision_upload
            .lock()
            .map_err(|_| "collision upload cache poisoned")?;
        let mut stats = CollisionUploadStats::default();
        let header = bytemuck::bytes_of(&scene.params);
        if cache.params != Some(scene.params) {
            write(self.get("collision_params"), 0, header);
            stats.writes += 1;
            stats.bytes += header.len() as u64;
            cache.params = Some(scene.params);
        } else {
            stats.skipped_bytes += header.len() as u64;
        }
        upload_dirty_records(
            &mut cache.colliders,
            &scene.colliders,
            &mut stats,
            |offset, bytes| {
                write(self.get("scene_colliders"), offset, bytes);
            },
        );
        upload_dirty_records(
            &mut cache.triangles,
            &scene.triangles,
            &mut stats,
            |offset, bytes| {
                write(self.get("collision_tris"), offset, bytes);
            },
        );
        cache.last = stats;
        Ok(())
    }

    /// Counters for the last successful snapshot update, not allocation/reset writes.
    pub fn collision_upload_stats(&self) -> CollisionUploadStats {
        self.collision_upload
            .lock()
            .expect("collision upload cache")
            .last
    }

    /// Required if an external caller writes collision buffers directly.
    /// Normal solver paths exclusively use update_collision_scene.
    pub fn invalidate_collision_upload_cache(&self) {
        let mut cache = self
            .collision_upload
            .lock()
            .expect("collision upload cache");
        cache.params = None;
        cache.colliders.clear();
        cache.triangles.clear();
        cache.last = CollisionUploadStats::default();
    }

    pub fn collision_capacity(&self) -> (u32, u32) {
        (
            self.config.max_colliders,
            self.config.max_collision_triangles,
        )
    }

    /// Upload only animated inputs; the simulation position buffer stays GPU-owned.
    /// Call mark_hard_pins before allocating this instance.
    pub fn upload_animation_sample(
        &self,
        queue: &wgpu::Queue,
        sample: &crate::animation::AnimationSample,
        rest_directors: &[[f32; 4]],
    ) -> Result<(), String> {
        self.write_animation_sample(sample, rest_directors, |buffer, offset, bytes| {
            queue.write_buffer(buffer, offset, bytes);
        })
    }

    pub(crate) fn write_animation_sample(
        &self,
        sample: &crate::animation::AnimationSample,
        rest_directors: &[[f32; 4]],
        mut write: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(), String> {
        if sample.targets.len() != self.counts.0 as usize
            || rest_directors.len() != self.rod_counts.0 as usize
            || sample
                .directors
                .keys()
                .any(|&i| i as usize >= rest_directors.len())
            || sample
                .targets
                .iter()
                .any(|v| v.iter().any(|x| !x.is_finite()) || !(0.0..=2.0).contains(&v[3]))
            || sample
                .directors
                .values()
                .any(|v| v.iter().any(|x| !x.is_finite()))
            || sample.capsules.len() > LEGACY_CAPSULE_SET_CAPACITY
        {
            return Err("animation GPU target mapping mismatch".into());
        }
        let mut directors = rest_directors.to_vec();
        for (&i, &d) in &sample.directors {
            directors[i as usize] = [d[0], d[1], d[2], 0.0];
        }
        write(
            self.get("pin_targets"),
            0,
            bytemuck::cast_slice(&sample.pin_buffer()),
        );
        if self.render_mesh_enabled() {
            write(
                self.get("render_anim_targets"),
                0,
                bytemuck::cast_slice(&sample.targets),
            );
        }
        if !directors.is_empty() {
            write(
                self.get("rod_root_director"),
                0,
                bytemuck::cast_slice(&directors),
            );
        }
        Ok(())
    }

    /// Explicit teleport/restart only. Caller provides prepared mass and pin
    /// values and a fresh world-space pose; no readback or per-frame geometry upload.
    pub fn reset_animation_pose(
        &self,
        queue: &wgpu::Queue,
        mesh: &PreparedMesh,
    ) -> Result<(), String> {
        self.write_animation_reset(mesh, |buffer, offset, bytes| {
            queue.write_buffer(buffer, offset, bytes);
        })
    }

    pub(crate) fn write_animation_reset(
        &self,
        mesh: &PreparedMesh,
        mut write: impl FnMut(&wgpu::Buffer, u64, &[u8]),
    ) -> Result<(), String> {
        if mesh.positions.len() != self.counts.0 as usize
            || mesh.pinned.len() != mesh.positions.len()
            || mesh.positions.iter().flatten().any(|x| !x.is_finite())
        {
            return Err("animation reset pose mismatch".into());
        }
        for name in ["pos_curr", "pos_prev", "candidate", "inertial"] {
            write(self.get(name), 0, bytemuck::cast_slice(&mesh.positions));
        }
        let velocity: Vec<[f32; 4]> = mesh.pinned.iter().map(|&p| [0., 0., 0., p]).collect();
        write(self.get("vel_curr"), 0, bytemuck::cast_slice(&velocity));
        let log = 1e-4f32.ln();
        write(
            self.get("log_scale"),
            0,
            bytemuck::cast_slice(&[log, log, log, 0., log, log, log, 0.]),
        );
        Ok(())
    }

    pub fn update_pin_targets(
        &self,
        queue: &wgpu::Queue,
        targets: &[[f32; 4]],
    ) -> Result<(), &'static str> {
        if targets.len() != self.counts.0 as usize {
            return Err("pin target count mismatch");
        }
        queue.write_buffer(self.get("pin_targets"), 0, bytemuck::cast_slice(targets));
        Ok(())
    }
    pub fn update_rod_root_directors(
        &self,
        queue: &wgpu::Queue,
        targets: &[[f32; 4]],
    ) -> Result<(), &'static str> {
        if targets.len() != self.rod_counts.0 as usize {
            return Err("rod root director count mismatch");
        }
        if !targets.is_empty() {
            queue.write_buffer(
                self.get("rod_root_director"),
                0,
                bytemuck::cast_slice(targets),
            );
        }
        Ok(())
    }
    pub fn rod_directors(&self) -> Option<&wgpu::Buffer> {
        (self.rod_counts.0 > 0).then(|| self.get("rod_director"))
    }
    pub fn rod_counts(&self) -> (u32, u32) {
        self.rod_counts
    }
    pub fn rod_ribbon_nodes(&self) -> u32 {
        self.rod_ribbon_nodes
    }
    pub fn update_ribbon_params(
        &self,
        queue: &wgpu::Queue,
        camera: [f32; 3],
        half_width: f32,
    ) -> Result<(), &'static str> {
        if camera.iter().any(|value| !value.is_finite())
            || !half_width.is_finite()
            || half_width <= 0.0
        {
            return Err("invalid rod ribbon parameters");
        }
        let params = RibbonParams {
            num_nodes: self.rod_ribbon_nodes,
            _p0: 0,
            _p1: 0,
            _p2: 0,
            cam_pos_width: [camera[0], camera[1], camera[2], half_width],
        };
        queue.write_buffer(self.get("ribbon_params"), 0, bytemuck::bytes_of(&params));
        Ok(())
    }
    pub fn rod_ribbon_buffers(&self) -> (&wgpu::Buffer, &wgpu::Buffer, &wgpu::Buffer) {
        (
            self.get("ribbon_pos"),
            self.get("ribbon_norm"),
            self.get("ribbon_tangent"),
        )
    }
    pub fn render_mesh_enabled(&self) -> bool {
        self.render_counts.0 > 0
    }
    pub fn render_mesh_counts(&self) -> (u32, u32, u32) {
        self.render_counts
    }
    pub fn render_mesh_buffers(
        &self,
    ) -> Option<(
        &wgpu::Buffer,
        &wgpu::Buffer,
        &wgpu::Buffer,
        &wgpu::Buffer,
        &wgpu::Buffer,
    )> {
        self.render_mesh_enabled().then(|| {
            (
                self.get("render_pos"),
                self.get("render_normal"),
                self.get("render_tangent"),
                self.get("render_uv"),
                self.get("render_indices"),
            )
        })
    }
    pub fn damage_enabled(&self) -> bool {
        self.damage_component.is_some()
    }
    pub fn damage_component(&self) -> Option<TearingComponent> {
        self.damage_component
    }
    pub fn damage_event_words(&self) -> u32 {
        self.damage_event_words
    }
    /// Opt in before the first tick of this allocation. The persistent stream
    /// retains structural events across frames until a coherent snapshot drains it.
    pub fn enable_streaming_damage(&mut self) -> Result<(), &'static str> {
        let component = self.damage_component.ok_or("no damage allocation")?;
        let bound = self
            .topology
            .damage_faces
            .checked_add(self.topology.damage_edges)
            .and_then(|n| n.checked_add(self.topology.damage_hinges))
            .ok_or("structural damage event capacity overflow")?;
        if component.event_capacity < bound {
            return Err("structural damage stream capacity is insufficient");
        }
        self.streaming_damage = true;
        Ok(())
    }

    pub fn streaming_damage(&self) -> bool {
        self.streaming_damage
    }

    /// The legacy per-frame reset must never discard an unread structural event.
    pub fn reset_damage_events_for_frame(&self, queue: &wgpu::Queue) {
        if !self.streaming_damage {
            self.clear_damage_events(queue);
        }
    }

    pub fn clear_damage_events(&self, queue: &wgpu::Queue) {
        if self.damage_enabled() {
            queue.write_buffer(
                self.get("damage_events"),
                0,
                bytemuck::cast_slice(&[0u32; 4]),
            );
        }
    }

    /// Drop all bind groups first and submit all recorded work before retiring.
    pub fn retire(self, pool: &mut BufferPool<'_>) {
        pool.retire(self.buffers.into_values());
    }
}
