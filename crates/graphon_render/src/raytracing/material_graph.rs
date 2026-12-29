//! Restricted ray-hit Shader Graph lowering. Each supported output becomes
//! a bounded register program; unsupported dependencies fall back per output.
use std::collections::{HashMap, HashSet};

use super::{bits, words, Slot};
use crate::{
    shader_graph::{
        prepare_graph, SgKind, SgMipMode, SgNodeKind as K, SgParamValue, SgTexType, ShaderGraph,
    },
    snapshot::{MaterialSnapshot, RenderSnapshot, SgFnGraph, SgFrameGraph},
};

const MAX_INSTRUCTIONS: usize = 512;
const MAX_REGISTERS: usize = 32;
const MAX_DEPTH: usize = 256;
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
    Tan = 43,
    Exp = 44,
    Exp2 = 45,
    Log = 46,
    Log2 = 47,
    InverseSqrt = 48,
    Sign = 49,
    Ceil = 50,
    Round = 51,
    Trunc = 52,
    Atan = 53,
    Asin = 54,
    Acos = 55,
    Mod = 56,
    Step = 57,
    Atan2 = 58,
    SmoothStep = 59,
    Length = 60,
    Distance = 61,
    Reflect = 62,
    Refract = 63,
    Global = 64,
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

// Register operands are encoded in header.y/z/w and (for Combine and
// explicit texture gradients) payload.x. Other words are immediates.
fn operand_fields(op: u32, payload: Slot) -> u8 {
    match op {
        0..=8 | 28..=33 | 64 => 0,
        9..=14 | 38..=40 | 56..=58 | 61..=62 => 0b0011,
        15 | 42 | 59 | 63 => 0b0111,
        24 => match payload[1].to_bits() {
            2 => 0b0011,
            3 => 0b0111,
            _ => 0b1111,
        },
        25 | 26 | 34 | 35 => match payload[1].to_bits() {
            0 => 0b0001,
            3 => 0b1101,
            _ => 0b0101,
        },
        _ => 0b0001,
    }
}

impl Program {
    /// Linear-scan allocation from SSA last uses. Reuse an input's slot only
    /// after all operands have been read by this instruction. Keep the final
    /// result live through the end. Reject graphs exceeding live-register budget.
    fn allocate(mut self) -> Option<Self> {
        let count = self.instructions.len() / 2;
        let mut uses = vec![0usize; count];
        uses[self.result.id as usize] += 1;
        for (i, pair) in self.instructions.chunks_exact(2).enumerate() {
            let fields = operand_fields(pair[0][0].to_bits(), pair[1]);
            for k in 0..4 {
                if fields & (1 << k) != 0 {
                    let id = if k < 3 { pair[0][k + 1] } else { pair[1][0] }.to_bits() as usize;
                    if id >= i {
                        return None;
                    }
                    uses[id] += 1;
                }
            }
        }
        let mut mapping = vec![0usize; count];
        let mut free = [true; MAX_REGISTERS];
        for (i, pair) in self.instructions.chunks_exact_mut(2).enumerate() {
            let op = pair[0][0].to_bits();
            let fields = operand_fields(op, pair[1]);
            for k in 0..4 {
                if fields & (1 << k) != 0 {
                    let field = if k < 3 {
                        &mut pair[0][k + 1]
                    } else {
                        &mut pair[1][0]
                    };
                    let id = field.to_bits() as usize;
                    *field = bits(mapping[id] as u32);
                    uses[id] -= 1;
                    if uses[id] == 0 {
                        free[mapping[id]] = true;
                    }
                }
            }
            let dst = free.iter().position(|v| *v)?;
            mapping[i] = dst;
            free[dst] = uses[i] == 0;
            pair[0][0] = bits(op | ((dst as u32) << 8));
        }
        self.result.id = mapping[self.result.id as usize] as u32;
        Some(self)
    }
}

struct Compiler<'a> {
    graph: &'a ShaderGraph,
    frame: &'a SgFrameGraph,
    functions: &'a [SgFnGraph],
    custom: &'a crate::shader_graph::SgCustomParams,
    call_stack: Vec<usize>,
    arguments: HashMap<String, Register>,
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
                if p.count.is_some() || (!p.is_static && row >= crate::shader_graph::MAX_SG_PARAMS)
                {
                    return None;
                }
                let actual = match p.default {
                    SgParamValue::Scalar(_) | SgParamValue::Int(_) | SgParamValue::Bool(_) => 1,
                    SgParamValue::Vec2(_) => 2,
                    SgParamValue::Vec3(_) | SgParamValue::Color(_) => 3,
                    _ => return None,
                };
                if actual != width {
                    return None;
                }
                let mut value = [0.0; 4];
                if p.is_static {
                    let resolved = self.frame.statics.get(name).unwrap_or(&p.default);
                    match resolved {
                        SgParamValue::Scalar(v) => value[0] = *v,
                        SgParamValue::Int(v) => value[0] = v.0 as f32,
                        SgParamValue::Bool(v) => value[0] = u32::from(*v) as f32,
                        SgParamValue::Vec2(v) => value[..2].copy_from_slice(v),
                        SgParamValue::Vec3(v) => value[..3].copy_from_slice(v),
                        SgParamValue::Color(v) => value[..3].copy_from_slice(&v[..3]),
                        _ => return None,
                    }
                } else {
                    value[..width]
                        .copy_from_slice(self.frame.params_page.get(row * 4..row * 4 + width)?);
                }
                if matches!(p.default, SgParamValue::Bool(_)) {
                    value[0] = if value[0] > 0.5 { 1.0 } else { 0.0 };
                }
                if width == 1 {
                    value = [value[0]; 4];
                }
                return self.literal(value, width);
            }
            if !p.is_static {
                row += p.count.unwrap_or(1) as usize;
            }
        }
        None
    }
    fn parameter_texture_uv(
        &mut self,
        name: &str,
        uv: Register,
        require_valid: bool,
    ) -> Option<(u32, bool, Register)> {
        let mut row = 0usize;
        let mut found = false;
        for p in &self.graph.params {
            if p.name == name {
                if p.is_static
                    || p.count.is_some()
                    || p.sampler.is_some()
                    || !matches!(p.default, SgParamValue::Texture(_))
                {
                    return None;
                }
                found = true;
                break;
            }
            if !p.is_static {
                row += p.count.unwrap_or(1) as usize;
            }
        }
        if !found || row >= crate::shader_graph::MAX_SG_PARAMS {
            return None;
        }
        let page = &self.frame.params_page;
        let layer = (*page.get(row * 4)? + 0.5).max(0.0) as u32;
        let role = *page.get(row * 4 + 1)?;
        let data = role > 0.5;
        if require_valid {
            let tag = role.fract();
            let low = *page.get(row * 4 + 2)?;
            let high = *page.get(row * 4 + 3)?;
            if (tag == 0.0 && low >= 0.5)
                || (tag != 0.0 && (tag != 0.25 || (low.to_bits() | high.to_bits()) == 0))
            {
                return None;
            }
        }
        let transform = (crate::shader_graph::SG_TEX_TRANSFORM_BASE + row) * 4;
        let transform = page.get(transform..transform + 4)?;
        let scale = self.literal([transform[0], transform[1], 0.0, 0.0], 2)?;
        let offset = self.literal([transform[2], transform[3], 0.0, 0.0], 2)?;
        let uv = self.emit(Op::Mul, [uv.id, scale.id, 0], [0.0; 4], 2)?;
        let uv = self.emit(Op::Add, [uv.id, offset.id, 0], [0.0; 4], 2)?;
        Some((layer, data, uv))
    }

    /// Resolve the optional Texture2D pin, including reroutes. An unsupported
    /// wired source cannot silently become the object's unrelated normal map.
    fn wired_texture(&self, id: u64, port: usize) -> Option<&K> {
        let mut target = (id, port as u32);
        for _ in 0..=self.graph.nodes.len() {
            let edge = self
                .graph
                .edges
                .iter()
                .find(|e| (e.to_node, e.to_port) == target)?;
            let node = self.graph.nodes.iter().find(|n| n.id == edge.from_node)?;
            if !matches!(node.kind, K::Reroute) {
                return Some(&node.kind);
            }
            target = (node.id, 0);
        }
        None
    }

    /// Trace through reroutes without interpreting raster-only operations.
    /// Used only by the explicit screen-derivative fallback below.
    fn wired_source(&self, id: u64, port: u32) -> Option<(u64, u32)> {
        let mut target = (id, port);
        for _ in 0..=self.graph.nodes.len() {
            let mut matching = self
                .graph
                .edges
                .iter()
                .filter(|e| (e.to_node, e.to_port) == target);
            let edge = matching.next()?;
            if matching.next().is_some() {
                return None;
            }
            let node = self.graph.nodes.iter().find(|n| n.id == edge.from_node)?;
            if !matches!(node.kind, K::Reroute) {
                return Some((node.id, edge.from_port));
            }
            if edge.from_port != 0 {
                return None;
            }
            target = (node.id, 0);
        }
        None
    }

    /// Identify the precise UV chart the raster graph supplies to SPOM and
    /// its derivative pair. None is unsupported; Some(None) is raw mesh UV.
    fn uv_chart_source(&self, id: u64, port: u32) -> Option<Option<(u64, u32)>> {
        if let Some((source, output)) = self.wired_source(id, port) {
            let node = self.graph.nodes.iter().find(|n| n.id == source)?;
            return Some(if output == 0 && matches!(node.kind, K::Uv) {
                None
            } else {
                Some((source, output))
            });
        }
        if self
            .graph
            .edges
            .iter()
            .any(|e| e.to_node == id && e.to_port == port)
        {
            return None;
        }
        let node = self.graph.nodes.iter().find(|n| n.id == id)?;
        let inputs = node.kind.inputs();
        let p = inputs.get(port as usize)?;
        (node.defaults.get(&p.name).unwrap_or(&p.default).trim() == "in.uv").then_some(None)
    }

    /// SPOM intentionally becomes flat UV in the geometric RT backend. Its
    /// ordinary texture readers must not fall back to unrelated PBR slots
    /// solely because raster dpdx/dpdy are unavailable to a single ray.
    /// Only derivatives of the exact UV chart supplied to SPOM qualify.
    /// A transformed chart retains its UV values but its mip is an
    /// approximation: the ray cone models the original mesh UV footprint.
    fn spom_mesh_uv_derivatives(&self, sample: u64) -> bool {
        let Some((spom, 0)) = self.wired_source(sample, 0) else {
            return false;
        };
        if !self
            .graph
            .nodes
            .iter()
            .any(|n| n.id == spom && matches!(n.kind, K::Spom))
        {
            return false;
        }
        let Some(chart) = self.uv_chart_source(spom, 2) else {
            return false;
        };
        [(2, true), (3, false)].into_iter().all(|(port, x)| {
            let Some((derivative, 0)) = self.wired_source(sample, port) else {
                return false;
            };
            self.graph.nodes.iter().any(|n| {
                n.id == derivative
                    && if x {
                        matches!(n.kind, K::Dpdx)
                    } else {
                        matches!(n.kind, K::Dpdy)
                    }
            }) && self.uv_chart_source(derivative, 0) == Some(chart)
        })
    }

    fn texture_sample(
        &mut self,
        id: u64,
        port: u32,
        depth: usize,
        mip: SgMipMode,
        uv: Register,
        op: Op,
        layer: u32,
        normal: bool,
    ) -> Option<Register> {
        if self
            .graph
            .edges
            .iter()
            .any(|e| e.to_node == id && e.to_port == 1)
        {
            return None;
        }
        let (mode, first, second) = match mip {
            SgMipMode::Standard => (0, 0, 0),
            SgMipMode::Lod | SgMipMode::Bias => {
                let v = self.input(id, 2, depth)?;
                if v.width != 1 {
                    return None;
                }
                (if mip == SgMipMode::Lod { 1 } else { 2 }, v.id, 0)
            }
            SgMipMode::Gradient if self.spom_mesh_uv_derivatives(id) => (0, 0, 0),
            SgMipMode::Gradient => {
                let dx = self.input(id, 2, depth)?;
                let dy = self.input(id, 3, depth)?;
                (3, self.coerce(dx, 2)?.id, self.coerce(dy, 2)?.id)
            }
        };
        let sample = self.emit(
            op,
            [uv.id, layer, first],
            [bits(second), bits(mode), 0.0, 0.0],
            4,
        )?;
        match port {
            0 if normal => {
                // Immediate layer, or the material's dynamic normal slot. The
                // shader resolves its current descriptor even after reimport.
                let source = if matches!(op, Op::MaterialNormal) {
                    2
                } else {
                    1
                };
                self.emit(Op::UnpackNormal, [sample.id, layer, source], [0.0; 4], 3)
            }
            2 if normal => None,
            0 => self.coerce(sample, 3),
            1 => self.emit(Op::Component, [sample.id, 3, 0], [0.0; 4], 1),
            2 => Some(sample),
            3..=5 => self.emit(Op::Component, [sample.id, port - 3, 0], [0.0; 4], 1),
            _ => None,
        }
    }

    fn function(
        &mut self,
        id: u64,
        port: u32,
        depth: usize,
        uid: u64,
        path: &str,
        args: &[crate::shader_graph::SgFnPin],
        rets: &[crate::shader_graph::SgFnPin],
    ) -> Option<Register> {
        fn width(ty: &str) -> Option<usize> {
            match ty {
                "f32" => Some(1),
                "vec2f" | "vec2<f32>" => Some(2),
                "vec3f" | "vec3<f32>" => Some(3),
                "vec4f" | "vec4<f32>" => Some(4),
                _ => None,
            }
        }
        let index = self
            .functions
            .iter()
            .position(|f| (uid != 0 && f.uid == uid) || f.path == path)?;
        if self.call_stack.contains(&index) || self.call_stack.len() >= 16 {
            return None;
        }
        let graph = prepare_graph(&self.functions[index].graph).ok()?;
        if graph.kind != SgKind::Function || !graph.params.is_empty() {
            return None;
        }
        let input_nodes: Vec<_> = graph
            .nodes
            .iter()
            .filter_map(|n| match &n.kind {
                K::FunctionInput { name, ty, .. } => Some((name, ty)),
                _ => None,
            })
            .collect();
        if input_nodes.len() != args.len() {
            return None;
        }
        let out = graph
            .nodes
            .iter()
            .find(|n| matches!(n.kind, K::FunctionOutput { .. }))?;
        let K::FunctionOutput { outputs } = &out.kind else {
            return None;
        };
        let expected = rets.get(port as usize)?;
        let actual = outputs.get(port as usize)?;
        if actual.name != expected.name || actual.ty != expected.ty {
            return None;
        }
        let result_width = width(&actual.ty)?;
        let mut arguments = HashMap::new();
        for (i, (name, ty)) in input_nodes.iter().enumerate() {
            if args[i].name != **name || args[i].ty != **ty {
                return None;
            }
            let value = self.input(id, i as u32, depth)?;
            arguments.insert((*name).clone(), self.coerce(value, width(ty)?)?);
        }
        let mut call_stack = self.call_stack.clone();
        call_stack.push(index);
        let mut child = Compiler {
            graph: &graph,
            frame: self.frame,
            functions: self.functions,
            custom: self.custom,
            call_stack,
            arguments,
            instructions: std::mem::take(&mut self.instructions),
            cache: HashMap::new(),
            visiting: HashSet::new(),
        };
        let result = child
            .input(out.id, port, depth + 1)
            .and_then(|r| child.coerce(r, result_width));
        self.instructions = child.instructions;
        result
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
                | K::ParamInt { .. }
                | K::ParamBool { .. }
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
            K::ParamScalar { name } | K::ParamInt { name } | K::ParamBool { name } => {
                self.param(&name, 1)
            }
            K::ParamVec2 { name } => self.param(&name, 2),
            K::ParamVec3 { name } | K::ParamColor { name } => self.param(&name, 3),
            K::StaticSwitch { name } if port == 0 => {
                let on = match self.frame.statics.get(&name).or_else(|| {
                    self.graph
                        .params
                        .iter()
                        .find(|p| p.name == name)
                        .map(|p| &p.default)
                })? {
                    SgParamValue::Bool(b) => *b,
                    SgParamValue::Int(v) => v.0 != 0,
                    SgParamValue::Scalar(v) => *v != 0.0,
                    _ => return None,
                };
                self.input(id, if on { 0 } else { 1 }, depth)
            }
            K::EnumSwitch { name, cases } if port == 0 && !cases.is_empty() => {
                let value = self.frame.statics.get(&name).or_else(|| {
                    self.graph
                        .params
                        .iter()
                        .find(|p| p.name == name)
                        .map(|p| &p.default)
                });
                let index = match value {
                    Some(SgParamValue::Int(v)) => v.0 as i64,
                    Some(SgParamValue::Scalar(v)) => *v as i64,
                    _ => 0,
                };
                self.input(id, index.clamp(0, cases.len() as i64 - 1) as u32, depth)
            }
            K::FunctionInput { name, .. } if port == 0 => self.arguments.get(&name).copied(),
            K::FunctionCall {
                uid,
                path,
                args,
                rets,
                ..
            } => self.function(id, port, depth, uid, &path, &args, &rets),
            K::NamedConst { name, ty } if port == 0 => {
                use crate::shader_graph::SgParamType as T;
                let c = self
                    .graph
                    .consts
                    .iter()
                    .find(|c| c.name == name && c.ty == ty)?;
                match (&c.value, ty) {
                    (SgParamValue::Scalar(v), T::Scalar) => self.literal([*v; 4], 1),
                    (SgParamValue::Vec2(v), T::Vec2) => self.literal([v[0], v[1], 0.0, 0.0], 2),
                    (SgParamValue::Vec3(v), T::Vec3) => self.literal([v[0], v[1], v[2], 0.0], 3),
                    (SgParamValue::Color(v), T::Color) => self.literal(*v, 4),
                    _ => None,
                }
            }
            K::ParamGlobal { name } if port == 0 => {
                let (word, kind) = self.custom.global_word_of(&name)?;
                if word >= 16 {
                    return None;
                }
                let kind = match kind {
                    crate::shader_graph::SgCustomKind::F32 => 0,
                    crate::shader_graph::SgCustomKind::I32 => 1,
                    crate::shader_graph::SgCustomKind::U32 => 2,
                };
                self.emit(Op::Global, [word, kind, 0], [0.0; 4], 1)
            }
            // The acceleration structures contain base triangles, not the
            // raster micro-surface. Preserve material sampling and ordinary
            // alpha without inventing a ray intersection, coverage or shadow.
            K::Spom => match port {
                0 => self.input(id, 2, depth),
                1 => {
                    let reference = self.input(id, 4, depth)?;
                    self.emit(Op::Saturate, [reference.id, 0, 0], [0.0; 4], 1)
                }
                2 => self.literal([0.0; 4], 1),
                3 | 4 => self.literal([1.0; 4], 1),
                _ => None,
            },
            K::Reroute if port == 0 => self.input(id, 0, depth),
            K::Add
            | K::Subtract
            | K::Multiply
            | K::Divide
            | K::Min
            | K::Max
            | K::Power
            | K::Mod
            | K::Step
            | K::Atan2
            | K::SmoothStep
            | K::Clamp
            | K::Lerp
                if port == 0 =>
            {
                let a = self.input(id, 0, depth)?;
                let b = self.input(id, 1, depth)?;
                let c = if matches!(kind, K::Lerp | K::Clamp | K::SmoothStep) {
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
                    K::Mod => Op::Mod,
                    K::Step => Op::Step,
                    K::Atan2 => Op::Atan2,
                    K::SmoothStep => Op::SmoothStep,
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
            | K::Tan
            | K::Exp
            | K::Exp2
            | K::Log
            | K::Log2
            | K::InverseSqrt
            | K::Sign
            | K::Ceil
            | K::Round
            | K::Trunc
            | K::Atan
            | K::Asin
            | K::Acos
            | K::Length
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
                    K::Tan => Op::Tan,
                    K::Exp => Op::Exp,
                    K::Exp2 => Op::Exp2,
                    K::Log => Op::Log,
                    K::Log2 => Op::Log2,
                    K::InverseSqrt => Op::InverseSqrt,
                    K::Sign => Op::Sign,
                    K::Ceil => Op::Ceil,
                    K::Round => Op::Round,
                    K::Trunc => Op::Trunc,
                    K::Atan => Op::Atan,
                    K::Asin => Op::Asin,
                    K::Acos => Op::Acos,
                    K::Length => Op::Length,
                    _ => Op::Cos,
                };
                if matches!(kind, K::Normalize) && a.width == 1 {
                    return None;
                }
                self.emit(
                    op,
                    [a.id, a.width as u32, 0],
                    [0.0; 4],
                    if matches!(kind, K::Length) {
                        1
                    } else {
                        a.width
                    },
                )
            }
            K::Dot | K::Cross | K::Distance | K::Reflect if port == 0 => {
                let a = self.input(id, 0, depth)?;
                let b = self.input(id, 1, depth)?;
                let width = if matches!(kind, K::Cross | K::Reflect) {
                    3
                } else {
                    a.width.max(b.width)
                };
                if width < 2 && !matches!(kind, K::Distance) {
                    return None;
                }
                let a = self.coerce(a, width)?;
                let b = self.coerce(b, width)?;
                let (op, result_width) = match kind {
                    K::Dot => (Op::Dot, 1),
                    K::Distance => (Op::Distance, 1),
                    K::Reflect => (Op::Reflect, width),
                    _ => (Op::Cross, 3),
                };
                self.emit(op, [a.id, b.id, width as u32], [0.0; 4], result_width)
            }
            K::Refract if port == 0 => {
                let a = self.input(id, 0, depth)?;
                let b = self.input(id, 1, depth)?;
                let c = self.input(id, 2, depth)?;
                let a = self.coerce(a, 3)?;
                let b = self.coerce(b, 3)?;
                if c.width != 1 {
                    return None;
                }
                self.emit(Op::Refract, [a.id, b.id, c.id], [0.0; 4], 3)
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
            K::ParamTexture {
                name,
                clamp: false,
                mip,
            } => {
                let uv = self.input(id, 0, depth)?;
                let uv = self.coerce(uv, 2)?;
                let (layer, data, uv) = self.parameter_texture_uv(&name, uv, false)?;
                self.texture_sample(
                    id,
                    port,
                    depth,
                    mip,
                    uv,
                    if data { Op::DataTexture } else { Op::Texture },
                    layer,
                    false,
                )
            }
            K::SampleNormal { mip }
            | K::SampleTexture {
                mip,
                space: crate::shader_graph::SgNormalSpace::Tangent,
                ..
            }
            | K::BakedTexture {
                mip,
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
                let normal =
                    matches!(kind, K::SampleNormal { .. }) || kind.tex_type() == SgTexType::Normal;
                let wire = kind.texture_asset_input().filter(|&p| {
                    self.graph
                        .edges
                        .iter()
                        .any(|e| e.to_node == id && e.to_port == p as u32)
                });
                let (op, layer, uv) = if let Some(pin) = wire {
                    let source = self.wired_texture(id, pin)?.clone();
                    // A legacy literal with a clamp/default sampler was not
                    // part of this restricted interpreter's supported subset.
                    // Preserve that eligibility after splitting the sample.
                    if matches!(source, K::BakedTextureAsset2D { .. })
                        && self
                            .graph
                            .nodes
                            .iter()
                            .find(|n| n.id == id)
                            .and_then(|n| n.defaults.get("sampler"))
                            .is_some_and(|value| !value.is_empty())
                    {
                        return None;
                    }
                    let (layer, data, uv) = match source {
                        K::BakedTextureAsset2D { layer, role, .. }
                            if layer != crate::textures::MISSING_TEXTURE_LAYER =>
                        {
                            (
                                layer,
                                role == crate::shader_graph::SgTextureObj::MaterialData,
                                uv,
                            )
                        }
                        K::TextureAssetParameter { name, legacy_clamp }
                            if legacy_clamp != Some(true) =>
                        {
                            self.parameter_texture_uv(&name, uv, true)?
                        }
                        _ => return None,
                    };
                    if normal && !data {
                        return None;
                    }
                    (if data { Op::DataTexture } else { Op::Texture }, layer, uv)
                } else {
                    match kind {
                        K::BakedTexture { layer, .. } => (
                            if normal { Op::DataTexture } else { Op::Texture },
                            layer,
                            uv,
                        ),
                        _ => (
                            if normal {
                                Op::MaterialNormal
                            } else {
                                Op::MaterialTexture
                            },
                            0,
                            uv,
                        ),
                    }
                };
                self.texture_sample(id, port, depth, mip, uv, op, layer, normal)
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
    pub(super) unsupported_outputs: u32,
}
impl MaterialGraph {
    pub(super) fn compile(frame: &SgFrameGraph, snapshot: &RenderSnapshot) -> Option<Self> {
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
        // Explicitly report connected surface ports not yet implemented by the ray transport.
        let mut unsupported_outputs = (7..=11).chain(13..=15).fold(0u32, |mask, port| {
            let connected = graph
                .edges
                .iter()
                .any(|e| e.to_node == output.id && e.to_port == port);
            let overridden = output.kind.inputs().get(port as usize).is_some_and(|p| {
                let Some(v) = output.defaults.get(&p.name) else {
                    return false;
                };
                match port {
                    13 => v.trim().parse::<f32>() != Ok(0.0),
                    14 | 15 => v.trim().parse::<f32>() != Ok(1.0),
                    _ => true,
                }
            });
            if connected || overridden {
                mask | (1 << port)
            } else {
                mask
            }
        });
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
                functions: &snapshot.fn_graphs,
                custom: &snapshot.custom_params.layout,
                call_stack: Vec::new(),
                arguments: HashMap::new(),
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
                programs[i] = Program {
                    instructions: compiler.instructions,
                    result,
                }
                .allocate();
            }
            if programs[i].is_none() {
                unsupported_outputs |= 1 << port;
            }
        }
        if programs.iter().all(Option::is_none) && !default_emissive {
            return None;
        }
        Some(Self {
            programs,
            default_emissive,
            unsupported_outputs,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rt_spom_preserves_base_material_samples_and_neutral_outputs() {
        use crate::shader_graph::{
            SgCustomParams, SgEdge, SgNode, SgNormalSpace, SgTextureObj, SG_PARAMS_PAGE_FLOATS,
        };
        let mut graph = ShaderGraph::new_surface("spom-flat-rt");
        let sample = K::SampleTexture {
            mip: SgMipMode::Gradient,
            ty: SgTexType::Normal,
            space: SgNormalSpace::Tangent,
        };
        let asset_pin = sample.texture_asset_input().unwrap() as u32;
        graph.nodes.extend([
            SgNode::new(2, [0.; 2], K::Spom),
            SgNode::new(3, [0.; 2], K::Uv),
            SgNode::new(4, [0.; 2], K::Dpdx),
            SgNode::new(5, [0.; 2], K::Dpdy),
            SgNode::new(6, [0.; 2], sample),
            SgNode::new(
                7,
                [0.; 2],
                K::BakedTextureAsset2D {
                    generation: None,
                    layer: 37,
                    role: SgTextureObj::MaterialData,
                },
            ),
            SgNode::new(
                9,
                [0.; 2],
                K::SampleTexture {
                    mip: SgMipMode::Gradient,
                    ty: SgTexType::Default,
                    space: SgNormalSpace::Tangent,
                },
            ),
            SgNode::new(
                10,
                [0.; 2],
                K::BakedTextureAsset2D {
                    generation: None,
                    layer: 41,
                    role: SgTextureObj::MaterialColor,
                },
            ),
        ]);
        graph.nodes[1]
            .defaults
            .insert("reference_depth".into(), "0.375".into());
        for (src, port, dst, input) in [
            (3, 0, 2, 2),
            (3, 0, 4, 0),
            (3, 0, 5, 0),
            (2, 0, 6, 0),
            (4, 0, 6, 2),
            (5, 0, 6, 3),
            (7, 0, 6, asset_pin),
            (2, 0, 9, 0),
            (4, 0, 9, 2),
            (5, 0, 9, 3),
            (10, 0, 9, asset_pin),
        ] {
            graph.edges.push(SgEdge {
                from_node: src,
                from_port: port,
                to_node: dst,
                to_port: input,
            });
        }
        let frame = SgFrameGraph {
            uid: 1,
            graph,
            params_key: 0,
            params_page: [0.; SG_PARAMS_PAGE_FLOATS],
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: 0,
            code: None,
        };
        let custom = SgCustomParams::default();
        for (transformed, bad_gradients) in
            [(false, false), (false, true), (true, false), (true, true)]
        {
            let mut graph = frame.graph.clone();
            if transformed {
                graph.nodes.extend([
                    SgNode::new(11, [0.; 2], K::ConstantVec2 { value: [2., 3.] }),
                    SgNode::new(12, [0.; 2], K::Multiply),
                    SgNode::new(13, [0.; 2], K::ConstantVec2 { value: [0.2, -0.5] }),
                    SgNode::new(14, [0.; 2], K::Add),
                ]);
                for (from, to, input) in [(3, 12, 0), (11, 12, 1), (12, 14, 0), (13, 14, 1)] {
                    graph.edges.push(SgEdge {
                        from_node: from,
                        from_port: 0,
                        to_node: to,
                        to_port: input,
                    });
                }
                for edge in graph
                    .edges
                    .iter_mut()
                    .filter(|e| matches!((e.to_node, e.to_port), (2, 2) | (4, 0) | (5, 0)))
                {
                    edge.from_node = 14;
                }
            }
            if bad_gradients {
                // Screen derivatives of a constant/mismatched UV cannot be
                // reconstructed from the mesh's ray-cone footprint.
                graph
                    .nodes
                    .push(SgNode::new(8, [0.; 2], K::ConstantVec2 { value: [2., 3.] }));
                graph
                    .edges
                    .iter_mut()
                    .find(|e| e.to_node == 5)
                    .unwrap()
                    .from_node = 8;
            }
            let mut compiler = Compiler {
                graph: &graph,
                frame: &frame,
                functions: &[],
                custom: &custom,
                call_stack: vec![],
                arguments: HashMap::new(),
                instructions: vec![],
                cache: HashMap::new(),
                visiting: HashSet::new(),
            };
            let uv = compiler.node(2, 0, 0).unwrap();
            assert_eq!(uv.width, 2);
            assert_eq!(
                compiler.instructions[2 * uv.id as usize][0].to_bits(),
                if transformed {
                    Op::Add as u32
                } else {
                    Op::Uv as u32
                }
            );
            let d = compiler.node(2, 1, 0).unwrap();
            assert_eq!(
                compiler.instructions[2 * d.id as usize][0].to_bits(),
                Op::Saturate as u32
            );
            let literal_id = compiler.instructions[2 * d.id as usize][1].to_bits() as usize;
            assert_eq!(compiler.instructions[2 * literal_id + 1], [0.375; 4]);
            for (p, value) in [(2, 0.), (3, 1.), (4, 1.)] {
                let r = compiler.node(2, p, 0).unwrap();
                assert_eq!(r.width, 1);
                assert_eq!(compiler.instructions[2 * r.id as usize + 1], [value; 4]);
            }
            let start = compiler.instructions.len();
            let normal = compiler.node(6, 0, 0);
            if bad_gradients {
                assert!(normal.is_none());
                assert!(compiler.node(9, 0, 0).is_none());
            } else {
                assert_eq!(normal.unwrap().width, 3);
                let ops = &compiler.instructions[start..];
                assert_eq!(ops.len(), 4);
                assert_eq!(ops[0][0].to_bits(), Op::DataTexture as u32);
                assert_eq!(ops[0][2].to_bits(), 37);
                assert_eq!(ops[1][1].to_bits(), 0); // ray-cone LOD, no fake derivatives
                assert_eq!(ops[2][0].to_bits(), Op::UnpackNormal as u32);
                let start = compiler.instructions.len();
                let color = compiler.node(9, 0, 0).unwrap();
                assert_eq!(color.width, 3);
                let ops = &compiler.instructions[start..];
                assert_eq!(ops[0][0].to_bits(), Op::Texture as u32);
                assert_eq!(ops[0][2].to_bits(), 41);
                assert_eq!(ops[1][1].to_bits(), 0);
            }
        }
    }

    #[test]
    fn rt_normal_unpack_carries_sample_provenance_after_register_allocation() {
        use crate::shader_graph::{
            SgCustomParams, SgEdge, SgNode, SgNormalSpace, SgTextureObj, SG_PARAMS_PAGE_FLOATS,
        };
        let normal = K::SampleTexture {
            mip: SgMipMode::Standard,
            ty: SgTexType::Normal,
            space: SgNormalSpace::Tangent,
        };
        for (kind, wired, expected, source) in [
            (
                K::SampleNormal {
                    mip: SgMipMode::Standard,
                },
                false,
                0,
                2,
            ),
            (normal.clone(), false, 0, 2),
            (normal.clone(), true, 12, 1),
            (
                K::BakedTexture {
                    layer: 37,
                    mip: SgMipMode::Standard,
                    sampler: None,
                    clamp: false,
                    ty: SgTexType::Normal,
                    space: SgNormalSpace::Tangent,
                },
                false,
                37,
                1,
            ),
        ] {
            let mut graph = ShaderGraph::new_surface("normal");
            graph.nodes.push(SgNode::new(8, [0.; 2], kind.clone()));
            if wired {
                graph.nodes.push(SgNode::new(
                    9,
                    [0.; 2],
                    K::BakedTextureAsset2D {
                        generation: None,
                        layer: expected,
                        role: SgTextureObj::MaterialData,
                    },
                ));
                graph.nodes.push(SgNode::new(10, [0.; 2], K::Reroute));
                graph.edges.extend([
                    SgEdge {
                        from_node: 9,
                        from_port: 0,
                        to_node: 10,
                        to_port: 0,
                    },
                    SgEdge {
                        from_node: 10,
                        from_port: 0,
                        to_node: 8,
                        to_port: kind.texture_asset_input().unwrap() as u32,
                    },
                ]);
            }
            let frame = SgFrameGraph {
                uid: 1,
                graph,
                params_key: 0,
                params_page: [0.; SG_PARAMS_PAGE_FLOATS],
                params_storage_rows: None,
                statics: Default::default(),
                identity_hash: 0,
                code: None,
            };
            let custom = SgCustomParams::default();
            let mut compiler = Compiler {
                graph: &frame.graph,
                frame: &frame,
                functions: &[],
                custom: &custom,
                call_stack: vec![],
                arguments: HashMap::new(),
                instructions: vec![],
                cache: HashMap::new(),
                visiting: HashSet::new(),
            };
            let result = compiler.node(8, 0, 0).expect("supported normal node");
            let program = Program {
                instructions: compiler.instructions,
                result,
            }
            .allocate()
            .unwrap();
            let ops: Vec<_> = program
                .instructions
                .chunks_exact(2)
                .map(|p| p[0].map(f32::to_bits))
                .collect();
            let (sample, unpack) = (ops[ops.len() - 2], ops[ops.len() - 1]);
            assert_eq!(
                sample[0] & 255,
                if source == 2 {
                    Op::MaterialNormal as u32
                } else {
                    Op::DataTexture as u32
                }
            );
            assert_eq!(unpack[0] & 255, Op::UnpackNormal as u32);
            assert_eq!(
                (unpack[1], unpack[2], unpack[3]),
                (sample[0] >> 8, expected, source)
            );
        }
    }

    #[test]
    fn rt_material_properties_at_end_of_uniform_page_keep_scalar_and_texture_uv() {
        use crate::shader_graph::{
            params_page_with_texture_identities, SgCustomParams, SgNode, SgParam, SgTexture,
        };
        let mut graph = ShaderGraph::new_surface("RT upper property rows");
        graph.params = (0..128)
            .map(|row| SgParam {
                name: format!("p{row:03}"),
                default: SgParamValue::Scalar(row as f32),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,
                count: None,
                array_defaults: Vec::new(),
            })
            .collect();
        graph.params[127].default = SgParamValue::Texture(SgTexture {
            path: "end.ktx2".into(),
            tiling: [2.0, 3.0],
            offset: [-0.5, 0.125],
        });
        graph.nodes.push(SgNode::new(
            8,
            [0.; 2],
            K::TextureAssetParameter {
                name: "p127".into(),
                legacy_clamp: None,
            },
        ));
        let (page, missing, _) = params_page_with_texture_identities(
            &graph,
            &mut |p| (p == "end.ktx2").then_some((79, true)),
            &[("p126".to_string(), SgParamValue::Scalar(123.25))].into(),
            &mut |id, data, array| (id == 79 && data && !array).then_some(0xf012_3344_7654_3210),
        );
        assert!(missing.is_empty());
        let frame = SgFrameGraph {
            uid: 3,
            graph,
            params_key: 0,
            params_page: page,
            params_storage_rows: None,
            statics: Default::default(),
            identity_hash: 0,
            code: None,
        };
        let custom = SgCustomParams::default();
        let mut compiler = Compiler {
            graph: &frame.graph,
            frame: &frame,
            functions: &[],
            custom: &custom,
            call_stack: vec![],
            arguments: HashMap::new(),
            instructions: vec![],
            cache: HashMap::new(),
            visiting: HashSet::new(),
        };
        let scalar = compiler.param("p126", 1).unwrap();
        assert_eq!(
            compiler.instructions[2 * scalar.id as usize + 1],
            [123.25; 4]
        );
        let uv = compiler.literal([0.75, 0.25, 0., 0.], 2).unwrap();
        let start = compiler.instructions.len();
        let (layer, data, _) = compiler.parameter_texture_uv("p127", uv, true).unwrap();
        assert_eq!((layer, data), (79, true));
        let code = &compiler.instructions[start..];
        assert_eq!(code[1], [2., 3., 0., 0.]);
        assert_eq!(code[3], [-0.5, 0.125, 0., 0.]);
        assert_eq!(code[4][0].to_bits(), Op::Mul as u32);
        assert_eq!(code[6][0].to_bits(), Op::Add as u32);
    }

    #[test]
    fn register_allocator_reuses_last_use_slots() {
        let mut instructions = vec![words(Op::Constant as u32, 0, 0, 0), [0.25; 4]];
        for i in 1..160u32 {
            instructions.extend([words(Op::OneMinus as u32, i - 1, 0, 0), [0.0; 4]]);
        }
        let program = Program {
            instructions,
            result: Register { id: 159, width: 1 },
        }
        .allocate()
        .unwrap();
        assert_eq!(program.instructions.len() / 2, 160);
        assert!(program
            .instructions
            .chunks_exact(2)
            .all(|pair| pair[0][0].to_bits() >> 8 == 0));
        assert_eq!(program.result.id, 0);
    }

    #[test]
    fn register_allocator_preserves_shared_values_and_rejects_excess_pressure() {
        let mut instructions = vec![words(Op::Constant as u32, 0, 0, 0), [0.5; 4]];
        instructions.extend([words(Op::Mul as u32, 0, 0, 0), [0.0; 4]]);
        instructions.extend([words(Op::Add as u32, 0, 1, 0), [0.0; 4]]);
        let program = Program {
            instructions,
            result: Register { id: 2, width: 1 },
        }
        .allocate()
        .unwrap();
        assert_eq!(program.instructions[2][0].to_bits() >> 8, 1);
        assert_eq!(program.instructions[4][1].to_bits(), 0);
        assert_eq!(program.instructions[4][2].to_bits(), 1);
        let mut instructions = Vec::new();
        for _ in 0..33 {
            instructions.extend([words(Op::Constant as u32, 0, 0, 0), [1.0; 4]]);
        }
        let mut last = 0;
        for i in 1..33 {
            instructions.extend([words(Op::Add as u32, last, i, 0), [0.0; 4]]);
            last = 33 + i - 1;
        }
        assert!(Program {
            instructions,
            result: Register { id: last, width: 1 }
        }
        .allocate()
        .is_none());
    }
}
