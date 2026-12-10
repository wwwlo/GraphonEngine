// Based on tinyNeDO, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified for GraphonEngine: typed Rust ABI / extracted WGSL declarations.
// See vendor/tinynedo/LICENSE and NOTICE; upstream d191873e9884e951caafde9fc64914d63d9a00c0.
struct SimParams {
    num_verts: u32,
    num_faces: u32,
    num_hinges: u32,
    num_edges: u32,
    dt: f32,
    gravity: f32,
    damping: f32,
    mu: f32,
    bulk: f32,
    stretch_slope: f32,
    contact_r: f32,
    contact_k: f32,
    friction: f32,
    friction_eps: f32,
    query_radius: f32,
    curv_thresh: f32,
    pull_target: vec4<f32>,
    pull_vertex: u32,
    max_vt_pairs: u32,
    rest_excl_r2: f32,
    hash_table_mask: u32,
    sphere_pos: vec4<f32>,
    sphere_vel: vec4<f32>,
    box_pos: vec4<f32>,
    box_half: vec4<f32>,
    box_rot0: vec4<f32>,
    box_rot1: vec4<f32>,
    box_rot2: vec4<f32>,
    ee_params: vec4<u32>,
    wind_vec: vec4<f32>,
    aniso_params: vec4<f32>,
}
struct Capsule {
    p0_r: vec4<f32>,
    p1_pad: vec4<f32>,
    vel: vec4<f32>,
    angular: vec4<f32>,
}
struct CapsuleSet {
    count: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    caps: array<Capsule, 32>,
}
struct CollisionParams {
    count: u32,
    deform_layer: u32,
    owner_lo: u32,
    owner_hi: u32,
}
struct SceneCollider {
    metadata: vec4<u32>,
    entity: vec4<u32>,
    center_radius: vec4<f32>,
    rotation: vec4<f32>,
    shape: vec4<f32>,
    motion_origin: vec4<f32>,
    linear_friction: vec4<f32>,
    angular_stiffness: vec4<f32>,
    material: vec4<f32>,
}
struct SceneTriangle {
    a: vec4<f32>,
    b: vec4<f32>,
    c: vec4<f32>,
}
struct DatParams {
    num_verts: u32,
    num_faces: u32,
    dt: f32,
    gamma: f32,
    safe_radius: f32,
    sphere_r: f32,
    floor_y: f32,
    num_capsules: u32,
    sphere_pos: vec4<f32>,
    box_pos: vec4<f32>,
    box_half: vec4<f32>,
    box_rot0: vec4<f32>,
    box_rot1: vec4<f32>,
    box_rot2: vec4<f32>,
}
struct TetParams {
    num_tets: u32,
    inversion_min_j: f32,
    inversion_stiffness: f32,
    inversion_max_stress: f32,
}
struct RodParams {
    num_segs: u32,
    num_bends: u32,
    dt: f32,
    angular_damping: f32,
    wind_drag: vec4<f32>,
}
struct RibbonParams {
    num_nodes: u32,
    _p0: u32,
    _p1: u32,
    _p2: u32,
    cam_pos_width: vec4<f32>,
}
struct TearParams {
    num_faces: u32,
    num_hinges: u32,
    num_edges: u32,
    mode: u32,
    enable_tear: u32,
    enable_plastic: u32,
    max_events: u32,
    _p0: u32,
    yield_thresh: f32,
    yield_rate: f32,
    tear_thresh: f32,
    min_dm_scale: f32,
    weakening_start: f32,
    weakening_rate: f32,
    min_strength: f32,
    dt: f32,
}
struct UpsampleParams {
    num_fine_verts: u32,
    num_splats: u32,
    _pad0: u32,
    _pad1: u32,
}
struct NormParams {
    num_verts: u32,
    num_faces: u32,
    _pad0: u32,
    _pad1: u32,
}
struct NedoUniforms {
    num_verts: u32,
    num_reduce_parts: u32,
    num_clusters: u32,
    _pad0: u32,
}
struct SuperParams {
    num_clusters: u32,
    num_supers: u32,
    is_f16: u32,
    _pad0: u32,
}
struct IndParams {
    max_vt: u32,
    max_ee: u32,
    _p0: u32,
    _p1: u32,
}
