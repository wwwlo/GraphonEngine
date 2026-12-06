//! Restricted ray-hit Shader Graph lowering. Each supported output becomes
//! a bounded register program; unsupported dependencies fall back per output.
use std::collections::{HashMap, HashSet};

use super::{bits, words, Slot};
use crate::{
    shader_graph::{
        prepare_graph, SgKind, SgMipMode, SgNodeKind as K, SgParamValue, SgTexType, ShaderGraph,
    },
    snapshot::{MaterialSnapshot, SgFrameGraph},
};

const MAX_INSTRUCTIONS: usize = 32;
const MAX_DEPTH: usize = 32;
const OUTPUTS: [u32; 8] = [0, 1, 2, 3, 6, 4, 5, 12];

pub(super) type Variant = (u64, u64, u64);
pub(super) fn variant(m: &MaterialSnapshot) -> Variant {
    (m.shader, m.sg_params_key, m.sg_statics_key)
}
pub(super) fn graph_variant(g: &SgFrameGraph) -> Variant {
    (g.uid, g.params_key, ShaderGraph::static_hash_of(&g.statics))
}

#[derive(Clone, Copy)]
#[repr(u32)]
enum Op {
    Constant = 0,
    Uv = 1,
    World = 2,
    Local = 3,
    VertexColor = 4,
    Albedo = 5,
    Roughness = 6,
    Metallic = 7,
    Emissive = 8,
    Add = 9,
    Sub = 10,
    Mul = 11,
    Div = 12,
    Min = 13,
    Max = 14,
    Lerp = 15,
    Saturate = 16,
    OneMinus = 17,
    Abs = 18,
    Fract = 19,
    Floor = 20,
    Sin = 21,
    Cos = 22,
    Component = 23,
    Combine = 24,
    Texture = 25,
    MaterialTexture = 26,
    Coerce = 27,
    Normal = 28,
    Tangent = 29,
    Time = 30,
    SunDirection = 31,
    SunColor = 32,
    ViewDirection = 33,
    DataTexture = 34,
    MaterialNormal = 35,
    UnpackNormal = 36,
    Normalize = 37,
    Dot = 38,
    Cross = 39,
    Power = 40,
    Sqrt = 41,
    Clamp = 42,
}
#[derive(Clone, Copy)]
struct Register {
    id: u32,
    width: usize,
}
#[derive(Clone)]
struct Program {
    instructions: Vec<Slot>,
    result: Register,
}

struct Compiler<'a> {
    graph: &'a ShaderGraph,
    frame: &'a SgFrameGraph,
    instructions: Vec<Slot>,
    cache: HashMap<(u64, u32), Register>,
    visiting: HashSet<(u64, u32)>,
}
impl Compiler<'_> {
    fn emit(&mut self, op: Op, args: [u32; 3], value: Slot, width: usize) -> Option<Register> {
        let id = self.instructions.len() / 2;
        if id >= MAX_INSTRUCTIONS {
            return None;
        }
        self.instructions
            .extend([words(op as u32, args[0], args[1], args[2]), value]);
        Some(Register {
            id: id as u32,
            width,
        })
    }
    fn literal(&mut self, value: Slot, width: usize) -> Option<Register> {
        if !value.iter().all(|v| v.is_finite()) {
            return None;
        }
        self.emit(Op::Constant, [0; 3], value, width)
    }
    fn leaf(&mut self, op: Op, width: usize) -> Option<Register> {
        self.emit(op, [0; 3], [0.0; 4], width)
    }
    fn coerce(&mut self, r: Register, width: usize) -> Option<Register> {
        if r.width == width {
            return Some(r);
        }
        if width == 1 {
            return None;
        }
        // Scalar registers are splatted; widening vectors pads zeros.
        self.emit(
            Op::Coerce,
            [r.id, r.width as u32, width as u32],
            [0.0; 4],
            width,
        )
    }
    fn default(&mut self, expr: &str) -> Option<Register> {
        let expr = expr.trim();
        match expr {
            "in.uv" => return self.leaf(Op::Uv, 2),
            "in.world" => return self.leaf(Op::World, 3),
            "in.local" => return self.leaf(Op::Local, 3),
            "object.albedo.rgb" => return self.leaf(Op::Albedo, 3),
            "object.params.x" => return self.leaf(Op::Roughness, 1),
            "object.params.y" => return self.leaf(Op::Metallic, 1),
            "object.params.z" => return self.leaf(Op::Emissive, 1),
            _ => {}
        }
        if let Ok(v) = expr.parse::<f32>() {
            return self.literal([v; 4], 1);
        }
        for (prefix, width) in [("vec2f(", 2), ("vec3f(", 3), ("vec4f(", 4)] {
            if let Some(body) = expr.strip_prefix(prefix).and_then(|v| v.strip_suffix(')')) {
                let values = body
                    .split(',')
                    .map(|s| s.trim().parse::<f32>())
                    .collect::<Result<Vec<_>, _>>()
                    .ok()?;
                let mut value = [0.0; 4];
                if values.len() == 1 {
                    value[..width].fill(values[0]);
                } else if values.len() == width {
                    value[..width].copy_from_slice(&values);
                } else {
                    return None;
                }
                return self.literal(value, width);
            }
        }
        None
    }
    fn input(&mut self, id: u64, port: u32, depth: usize) -> Option<Register> {
        if depth > MAX_DEPTH {
            return None;
        }
        let mut edges = self
            .graph
            .edges
            .iter()
            .filter(|e| e.to_node == id && e.to_port == port);
        if let Some(e) = edges.next().copied() {
            if edges.next().is_some() {
                return None;
            }
            return self.node(e.from_node, e.from_port, depth + 1);
        }
        let node = self.graph.nodes.iter().find(|n| n.id == id)?;
        let ports = node.kind.inputs();
        let p = ports.get(port as usize)?;
        let expr = node.defaults.get(&p.name).unwrap_or(&p.default).clone();
        self.default(&expr)
    }
    fn param(&mut self, name: &str, width: usize) -> Option<Register> {
        let mut row = 0usize;
        for p in &self.graph.params {
            if p.name == name {
                if p.count.is_some() || p.is_static {
                    return None;
                }
                let actual = match p.default {
                    SgParamValue::Scalar(_) => 1,
                    SgParamValue::Vec2(_) => 2,
                    SgParamValue::Vec3(_) | SgParamValue::Color(_) => 3,
                    _ => return None,
                };
                if actual != width {
                    return None;
                }
                let mut value = [0.0; 4];
                value[..width]
                    .copy_from_slice(self.frame.params_page.get(row * 4..row * 4 + width)?);
                if width == 1 {
                    value = [value[0]; 4];
                }
                return self.literal(value, width);
            }
            row += p.count.unwrap_or(1) as usize;
        }
        None
    }
    fn node(&mut self, id: u64, port: u32, depth: usize) -> Option<Register> {
        if depth > MAX_DEPTH {
            return None;
        }
        if let Some(r) = self.cache.get(&(id, port)) {
            return Some(*r);
        }
        if !self.visiting.insert((id, port)) {
            return None;
        }
        let result = self.lower(id, port, depth);
        self.visiting.remove(&(id, port));
        if let Some(r) = result {
            self.cache.insert((id, port), r);
        }
        result
    }
    fn lower(&mut self, id: u64, port: u32, depth: usize) -> Option<Register> {
        let kind = self.graph.nodes.iter().find(|n| n.id == id)?.kind.clone();
        let single = matches!(
            &kind,
            K::Uv
                | K::Normal
                | K::TangentWorld
                | K::Time
                | K::SunDirection
                | K::SunColor
                | K::ViewDirection
                | K::WorldPos
                | K::LocalPosition
                | K::VertexColor
                | K::ObjectAlbedo
                | K::ObjectRoughness
                | K::ObjectMetalness
                | K::ObjectEmissive
                | K::ConstantScalar { .. }
                | K::ConstantColor { .. }
                | K::ConstantVec2 { .. }
                | K::ParamScalar { .. }
                | K::ParamVec2 { .. }
                | K::ParamVec3 { .. }
                | K::ParamColor { .. }
        );
        if single && port != 0 {
            return None;
        }
        match kind {
            K::Uv => self.leaf(Op::Uv, 2),
            K::WorldPos => self.leaf(Op::World, 3),
            K::Normal => self.leaf(Op::Normal, 3),
            K::TangentWorld => self.leaf(Op::Tangent, 3),
            K::Time => self.leaf(Op::Time, 1),
            K::SunDirection => self.leaf(Op::SunDirection, 3),
            K::SunColor => self.leaf(Op::SunColor, 3),
            K::ViewDirection => self.leaf(Op::ViewDirection, 3),
            K::LocalPosition => self.leaf(Op::Local, 3),
            K::VertexColor => self.leaf(Op::VertexColor, 4),
            K::ObjectAlbedo => self.leaf(Op::Albedo, 3),
            K::ObjectRoughness => self.leaf(Op::Roughness, 1),
            K::ObjectMetalness => self.leaf(Op::Metallic, 1),
            K::ObjectEmissive => self.leaf(Op::Emissive, 1),
            K::ConstantScalar { value } => self.literal([value; 4], 1),
            K::ConstantColor { value } => self.literal([value[0], value[1], value[2], 0.0], 3),
            K::ConstantVec2 { value } => self.literal([value[0], value[1], 0.0, 0.0], 2),
            K::ParamScalar { name } => self.param(&name, 1),
            K::ParamVec2 { name } => self.param(&name, 2),
            K::ParamVec3 { name } | K::ParamColor { name } => self.param(&name, 3),
            K::StaticSwitch { name } if port == 0 => {
                let on = match self.frame.statics.get(&name)? {
                    SgParamValue::Bool(b) => *b,
                    _ => return None,
                };
                self.input(id, if on { 0 } else { 1 }, depth)
            }
            K::Reroute if port == 0 => self.input(id, 0, depth),
            K::Add
            | K::Subtract
            | K::Multiply
            | K::Divide
            | K::Min
            | K::Max
            | K::Power
            | K::Clamp
            | K::Lerp
                if port == 0 =>
            {
                let a = self.input(id, 0, depth)?;
                let b = self.input(id, 1, depth)?;
                let c = if matches!(kind, K::Lerp | K::Clamp) {
                    Some(self.input(id, 2, depth)?)
                } else {
                    None
                };
                let width = a.width.max(b.width).max(c.map_or(1, |r| r.width));
                let a = self.coerce(a, width)?;
                let b = self.coerce(b, width)?;
                let c = if let Some(c) = c {
                    self.coerce(c, width)?.id
                } else {
                    0
                };
                let op = match kind {
                    K::Add => Op::Add,
                    K::Subtract => Op::Sub,
                    K::Multiply => Op::Mul,
                    K::Divide => Op::Div,
                    K::Min => Op::Min,
                    K::Max => Op::Max,
                    K::Power => Op::Power,
                    K::Clamp => Op::Clamp,
                    _ => Op::Lerp,
                };
                self.emit(op, [a.id, b.id, c], [0.0; 4], width)
            }
            K::Saturate
            | K::OneMinus
            | K::Abs
            | K::Fract
            | K::Floor
            | K::Sin
            | K::Cos
            | K::Normalize
            | K::Sqrt
                if port == 0 =>
            {
                let a = self.input(id, 0, depth)?;
                let op = match kind {
                    K::Saturate => Op::Saturate,
                    K::OneMinus => Op::OneMinus,
                    K::Abs => Op::Abs,
                    K::Fract => Op::Fract,
                    K::Floor => Op::Floor,
                    K::Sin => Op::Sin,
                    K::Normalize => Op::Normalize,
                    K::Sqrt => Op::Sqrt,
                    _ => Op::Cos,
                };
                if matches!(kind, K::Normalize) && a.width == 1 {
                    return None;
                }
                self.emit(op, [a.id, a.width as u32, 0], [0.0; 4], a.width)
            }
            K::Dot | K::Cross if port == 0 => {
                let a = self.input(id, 0, depth)?;
                let b = self.input(id, 1, depth)?;
                let width = a.width.max(b.width);
                if width < 2 || (matches!(kind, K::Cross) && width != 3) {
                    return None;
                }
                let a = self.coerce(a, width)?;
                let b = self.coerce(b, width)?;
                let (op, result_width) = if matches!(kind, K::Dot) {
                    (Op::Dot, 1)
                } else {
                    (Op::Cross, 3)
                };
                self.emit(op, [a.id, b.id, width as u32], [0.0; 4], result_width)
            }
            K::SplitVec2 | K::SplitVec3 | K::SplitVec4 => {
                let width = match kind {
                    K::SplitVec2 => 2,
                    K::SplitVec3 => 3,
                    _ => 4,
                };
                if port as usize >= width {
                    return None;
                }
                let a = self.input(id, 0, depth)?;
                let a = self.coerce(a, width)?;
                self.emit(Op::Component, [a.id, port, 0], [0.0; 4], 1)
            }
            K::CombineVec2 | K::CombineVec3 | K::CombineVec4 if port == 0 => {
                let width = match kind {
                    K::CombineVec2 => 2,
                    K::CombineVec3 => 3,
                    _ => 4,
                };
                let mut ids = [0u32; 4];
                for (p, reg) in ids.iter_mut().enumerate().take(width) {
                    let a = self.input(id, p as u32, depth)?;
                    if a.width != 1 {
                        return None;
                    }
                    *reg = a.id;
                }
                self.emit(
                    Op::Combine,
                    [ids[0], ids[1], ids[2]],
                    [bits(ids[3]), bits(width as u32), 0.0, 0.0],
                    width,
                )
            }
            K::SampleTexture {
                mip: SgMipMode::Standard,
                space: crate::shader_graph::SgNormalSpace::Tangent,
                ..
            }
            | K::BakedTexture {
                mip: SgMipMode::Standard,
                space: crate::shader_graph::SgNormalSpace::Tangent,
                sampler: None,
                clamp: false,
                ..
            } => {
                if self
                    .graph
                    .edges
                    .iter()
                    .any(|e| e.to_node == id && e.to_port == 1)
                {
                    return None;
                }
                let uv = self.input(id, 0, depth)?;
                let uv = self.coerce(uv, 2)?;
                let normal = kind.tex_type() == SgTexType::Normal;
                let (op, layer) = match kind {
                    K::BakedTexture { layer, .. } => {
                        (if normal { Op::DataTexture } else { Op::Texture }, layer)
                    }
                    _ => (
                        if normal {
                            Op::MaterialNormal
                        } else {
                            Op::MaterialTexture
                        },
                        0,
                    ),
                };
                let sample = self.emit(op, [uv.id, layer, 0], [0.0; 4], 4)?;
                match port {
                    0 if normal => self.emit(Op::UnpackNormal, [sample.id, 0, 0], [0.0; 4], 3),
                    2 if normal => None,
                    0 => self.coerce(sample, 3),
                    1 => self.emit(Op::Component, [sample.id, 3, 0], [0.0; 4], 1),
                    2 => Some(sample),
                    3..=5 => self.emit(Op::Component, [sample.id, port - 3, 0], [0.0; 4], 1),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone)]
pub(super) struct MaterialGraph {
    programs: [Option<Program>; 8],
    // Default emissive uses the resolved graph albedo rather than the texture
    // slot. Keep an explicit bit to avoid treating unsupported code as zero.
    default_emissive: bool,
}
impl MaterialGraph {
    pub(super) fn compile(frame: &SgFrameGraph) -> Option<Self> {
        if frame.code.is_some() || frame.graph.kind != SgKind::Surface {
            return None;
        }
        let mut graph = prepare_graph(&frame.graph).ok()?;
        graph.canonicalize();
        let output = graph
            .nodes
            .iter()
            .find(|n| matches!(n.kind, K::SurfaceOutput))?;
        let mut programs = std::array::from_fn(|_| None);
        let mut default_emissive = false;
        for (i, &port) in OUTPUTS.iter().enumerate() {
            if port == 3
                && !graph
                    .edges
                    .iter()
                    .any(|e| e.to_node == output.id && e.to_port == port)
                && !output.defaults.contains_key("emissive")
            {
                default_emissive = true;
                continue;
            }
            let mut compiler = Compiler {
                graph: &graph,
                frame,
                instructions: Vec::new(),
                cache: HashMap::new(),
                visiting: HashSet::new(),
            };
            // Unconnected normal retains existing PBR normal-map fallback.
            if port == 4
                && !graph
                    .edges
                    .iter()
                    .any(|e| e.to_node == output.id && e.to_port == port)
                && !output.defaults.contains_key("normal")
            {
                continue;
            }
            let width = if matches!(port, 0 | 3 | 4 | 12) { 3 } else { 1 };
            if let Some(result) = compiler
                .input(output.id, port, 0)
                .and_then(|r| compiler.coerce(r, width))
            {
                programs[i] = Some(Program {
                    instructions: compiler.instructions,
                    result,
                });
            }
        }
        if programs.iter().all(Option::is_none) && !default_emissive {
            return None;
        }
        Some(Self {
            programs,
            default_emissive,
        })
    }

    pub(super) fn slots(&self) -> usize {
        3 + self
            .programs
            .iter()
            .flatten()
            .map(|p| 1 + p.instructions.len())
            .sum::<usize>()
    }

    /// Append to a shared scene table. All offsets are absolute arena slots.
    pub(super) fn append(&self, arena: &mut Vec<Slot>, base: u32) -> u32 {
        let start = arena.len();
        arena.extend([[0.0; 4]; 3]);
        let mut pointers = [0u32; 8];
        for (i, p) in self.programs.iter().enumerate() {
            let Some(p) = p else { continue };
            pointers[i] = base + arena.len() as u32;
            arena.push(words(
                (p.instructions.len() / 2) as u32,
                p.result.id,
                p.result.width as u32,
                0,
            ));
            arena.extend_from_slice(&p.instructions);
        }
        arena[start] = words(pointers[0], pointers[1], pointers[2], pointers[3]);
        arena[start + 1] = words(
            pointers[4],
            u32::from(self.default_emissive),
            pointers[5],
            pointers[6],
        );
        arena[start + 2] = words(pointers[7], 0, 0, 0);
        base + start as u32
    }
}
