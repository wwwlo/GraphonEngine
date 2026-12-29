use super::*;
use std::collections::{BTreeMap, HashMap};

const MESH_WGSL: &str = include_str!("../../../../../shaders/mesh.wgsl");
const COMMON_WGSL: &str = include_str!("../../../../../shaders/common.wgsl");

fn n(id: u64, x: f32, y: f32, kind: SgNodeKind) -> SgNode {
    SgNode::new(id, [x, y], kind)
}

fn e(from_node: u64, from_port: u32, to_node: u64, to_port: u32) -> SgEdge {
    SgEdge {
        from_node,
        from_port,
        to_node,
        to_port,
    }
}

mod basics;
mod branch;
mod custom_expr;
mod functions;
mod golden;
mod hosts;
mod lighting;
mod limits128;
mod loops;
mod material_pass;
mod materials;
mod nodes;
mod params;
mod particle;
mod repeat;
mod repo;
mod sampler;
mod surface_normal_gpu;
mod vertex;

mod water_p0;
