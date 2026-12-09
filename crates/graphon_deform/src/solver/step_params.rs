// Based on tinyNeDO engine.js, Copyright 2026 wrong-nebula, Apache-2.0.
// Modified for GraphonEngine: typed options and uniform packing.
use super::uniforms::*;

#[derive(Clone, Copy, Debug, Default)]
pub struct StepMeshCounts {
    pub verts: u32,
    pub faces: u32,
    pub hinges: u32,
    pub edges: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct StepOptions {
    pub dt: f64,
    pub substeps: u32,
    pub gravity: f64,
    pub damping: f64,
    pub mu: f64,
    pub ka: f64,
    pub query_radius: f64,
    pub contact_radius: f64,
    pub contact_stiffness: f64,
    pub friction: f64,
    pub rest_excl_r2: f64,
    pub pull_target: [f64; 3],
    pub pull_stiffness: f64,
    pub pull_vertex: u32,
    pub sphere_pos: [f64; 4],
    pub sphere_vel: [f64; 4],
    pub box_pos: [f64; 4],
    pub box_half: [f64; 3],
    pub box_rot: [[f64; 3]; 3],
    pub box_vel: [f64; 3],
    pub pinch_radius: f64,
    /// Vertex-triangle deformable self-contact.
    pub enable_vt: bool,
    /// Edge-edge deformable self-contact.
    pub enable_ee: bool,
    pub num_capsules: u32,
    pub use_pin_targets: bool,
    pub wind: [f64; 3],
    pub wind_drag: f64,
    pub wind_lift: f64,
    pub warp_scale: f64,
    pub weft_scale: f64,
    pub floor_y: f64,
}
impl Default for StepOptions {
    fn default() -> Self {
        Self {
            dt: 1.0 / 60.0,
            substeps: 2,
            gravity: 9.81,
            damping: 0.3,
            mu: 30.,
            ka: 30.,
            query_radius: 0.036,
            contact_radius: 0.012,
            contact_stiffness: 1.8e4,
            friction: 0.35,
            rest_excl_r2: 0.0064,
            pull_target: [0.; 3],
            pull_stiffness: 0.,
            pull_vertex: 0,
            sphere_pos: [0., -10., 0., 0.],
            sphere_vel: [0., 0., 0., 5e4],
            box_pos: [0., -10., 0., 0.],
            box_half: [0.1; 3],
            box_rot: [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.]],
            box_vel: [0.; 3],
            pinch_radius: 0.085,
            enable_vt: true,
            enable_ee: true,
            num_capsules: 0,
            use_pin_targets: false,
            wind: [0.; 3],
            wind_drag: 0.,
            wind_lift: 0.35,
            warp_scale: 1.,
            weft_scale: 1.,
            floor_y: 0.,
        }
    }
}
fn vec4(v: [f64; 3], w: f64) -> [f32; 4] {
    [v[0] as f32, v[1] as f32, v[2] as f32, w as f32]
}

impl StepOptions {
    pub fn pack(&self, n: StepMeshCounts) -> Result<(SimParams, DatParams), &'static str> {
        if self.substeps == 0
            || !self.dt.is_finite()
            || self.dt <= 0.
            || self.num_capsules > LEGACY_CAPSULE_SET_CAPACITY as u32
        {
            return Err("invalid step configuration");
        }
        let dt = (self.dt / self.substeps as f64) as f32;
        let bulk = self.mu + self.ka;
        let sim = SimParams {
            num_verts: n.verts,
            num_faces: n.faces,
            num_hinges: n.hinges,
            num_edges: n.edges,
            dt,
            gravity: self.gravity as f32,
            damping: self.damping as f32,
            mu: self.mu as f32,
            bulk: bulk as f32,
            stretch_slope: ((bulk * (1e-10 - 1.) - self.mu) / 2e-10) as f32,
            contact_r: self.contact_radius as f32,
            contact_k: self.contact_stiffness as f32,
            friction: self.friction as f32,
            friction_eps: 0.01,
            query_radius: self.query_radius as f32,
            curv_thresh: 0.,
            pull_target: vec4(self.pull_target, self.pull_stiffness),
            pull_vertex: self.pull_vertex,
            max_vt_pairs: MAX_VT_PAIRS,
            rest_excl_r2: self.rest_excl_r2 as f32,
            hash_table_mask: HASH_TABLE_SIZE - 1,
            sphere_pos: self.sphere_pos.map(|v| v as f32),
            sphere_vel: self.sphere_vel.map(|v| v as f32),
            box_pos: self.box_pos.map(|v| v as f32),
            box_half: vec4(self.box_half, self.pinch_radius),
            box_rot0: vec4(self.box_rot[0], self.box_vel[0]),
            box_rot1: vec4(self.box_rot[1], self.box_vel[1]),
            box_rot2: vec4(self.box_rot[2], self.box_vel[2]),
            ee_params: [
                MAX_EE_PAIRS,
                u32::from(self.enable_ee && n.edges > 0),
                self.num_capsules,
                u32::from(self.use_pin_targets),
            ],
            wind_vec: vec4(self.wind, self.wind_drag),
            aniso_params: [
                self.warp_scale as f32,
                self.weft_scale as f32,
                self.wind_lift as f32,
                self.floor_y as f32,
            ],
        };
        let dat = DatParams {
            num_verts: n.verts,
            num_faces: n.faces,
            dt,
            gamma: 0.85,
            safe_radius: (self.query_radius * 0.45) as f32,
            sphere_r: sim.sphere_pos[3],
            floor_y: self.floor_y as f32,
            num_capsules: self.num_capsules,
            sphere_pos: [sim.sphere_pos[0], sim.sphere_pos[1], sim.sphere_pos[2], 0.],
            box_pos: sim.box_pos,
            box_half: vec4(self.box_half, 0.),
            box_rot0: vec4(self.box_rot[0], 0.),
            box_rot1: vec4(self.box_rot[1], 0.),
            box_rot2: vec4(self.box_rot[2], 0.),
        };
        Ok((sim, dat))
    }
}
