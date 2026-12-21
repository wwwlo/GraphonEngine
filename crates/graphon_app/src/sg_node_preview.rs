//! Превью нод шейдер-графа (как в Unreal/Unity/Blender): живая миниатюра
//! выхода каждой вычислимой ноды. CPU-интерпретатор считает значение на
//! сетке PREVIEW_PX×PREVIEW_PX; движковые данные (сцена, огни, экран)
//! интерпретатору недоступны — нода с таким входом получает плейсхолдер
//! «полоски», ноды-источники движка (кадр, солнце, compute-биндинги)
//! превью не имеют вовсе.
//!
//! Домен значений — линейный f32 (как в WGSL), кодирование в sRGB только
//! при выводе. Текстуры сэмплируются из PNG-файлов библиотеки
//! (bilinear + repeat + pow(2.2)), материальный слой SampleTexture в
//! редакторе неизвестен — нейтральный белый. Подключённый Texture2D
//! показан в GPU-превью материала, не через приближение PNG.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use egui::{Color32, ColorImage, TextureHandle};
use egui_snarl::Snarl;
use graphon_render::shader_graph::{
    SgConst, SgNode, SgNodeKind, SgParam, SgParamValue, ShaderGraph,
};

/// Сторона миниатюры в точках (и пикселях текстуры).
pub(crate) const PREVIEW_PX: usize = 64;
/// Верхний порог узлов: превью всего графа O(пиксели × ноды²) — на гигантских
/// графах выключаемся. shortcut: 96 нод, поднять при GPU-превью.
const MAX_NODES: usize = 96;
/// Период оживления time-зависимых превью (Unreal тоже тикает превью).
const TIME_REFRESH: f32 = 0.12;

// ─── Значение интерпретатора ─────────────────────────────────────────────

/// Значение на «пикселе» превью: f32-компоненты (bool — 0/1 с флагом b).
#[derive(Clone, Copy, Debug)]
struct Val {
    f: [f32; 4],
    /// Число значимых компонент (ширина WGSL-типа).
    w: usize,
    /// Булево семейство (Bool..BoolVec4).
    b: bool,
}

impl Val {
    fn scalar(x: f32) -> Self {
        Val {
            f: [x, 0.0, 0.0, 0.0],
            w: 1,
            b: false,
        }
    }
    fn bool(x: bool) -> Self {
        Val {
            f: [if x { 1.0 } else { 0.0 }, 0.0, 0.0, 0.0],
            w: 1,
            b: true,
        }
    }
    fn vec(w: usize, f: [f32; 4]) -> Self {
        Val {
            f,
            w: w.clamp(1, 4),
            b: false,
        }
    }
    /// Скаляр (w=1) растягивается до ширины w — сплат WGSL.
    fn splat_to(self, w: usize) -> Self {
        if self.w == 1 && w > 1 {
            Val {
                f: [self.f[0]; 4],
                w,
                b: self.b,
            }
        } else {
            Val { w, ..self }
        }
    }
    /// Первый скаляр (для нод, читающих доминирующий вход как float).
    fn x(self) -> f32 {
        self.f[0]
    }
}

/// Бинарная операция со сплатом до общей ширины (семантика WGSL-операторов).
fn bin(a: Val, b: Val, f: impl Fn(f32, f32) -> f32) -> Val {
    let w = a.w.max(b.w);
    let (a, b) = (a.splat_to(w), b.splat_to(w));
    let mut out = [0.0; 4];
    for i in 0..w {
        out[i] = f(a.f[i], b.f[i]);
    }
    Val {
        f: out,
        w,
        b: false,
    }
}

/// Унарная операция по компонентам.
fn un(a: Val, f: impl Fn(f32) -> f32) -> Val {
    let mut out = [0.0; 4];
    for i in 0..a.w {
        out[i] = f(a.f[i]);
    }
    Val {
        f: out,
        w: a.w,
        b: a.b,
    }
}

// ─── Контекст «пикселя» ──────────────────────────────────────────────────

/// Фрагментные входы превью: плоскость y=0 (нормаль вверх), UV — вся сетка.
struct Px {
    uv: [f32; 2],
    world: [f32; 4],
    normal: [f32; 4],
    tangent: [f32; 4],
}

impl Px {
    fn at(x: usize, y: usize) -> Self {
        let u = (x as f32 + 0.5) / PREVIEW_PX as f32;
        let v = (y as f32 + 0.5) / PREVIEW_PX as f32;
        Px {
            uv: [u, v],
            world: [u * 2.0 - 1.0, 0.0, v * 2.0 - 1.0, 1.0],
            normal: [0.0, 1.0, 0.0, 0.0],
            // Плоскость y=0 с UV (u→+X, v→+Z) левосторонняя — честный знак
            // битангента −1 (как у процедурного plane(), MikkTSpace).
            tangent: [1.0, 0.0, 0.0, -1.0],
        }
    }
}

// ─── Снимок графа для интерпретации ──────────────────────────────────────

/// Ноды + рёбра + порт-таблицы, снятые раз в кадр (Snarl или модель —
/// тестам удобнее модель). Ключи — стабильные id SgNode.
pub struct EvalGraph {
    nodes: HashMap<u64, SgNode>,
    ports: HashMap<u64, Vec<(String, String)>>, // вход: (имя, дефолт-выражение)
    inputs: HashMap<(u64, u32), (u64, u32)>,    // (нода, вход) → (источник, выход)
}

impl EvalGraph {
    pub fn from_snarl(snarl: &Snarl<SgNode>) -> Self {
        let mut g = EvalGraph {
            nodes: HashMap::new(),
            ports: HashMap::new(),
            inputs: HashMap::new(),
        };
        for (nid, _) in snarl.node_ids() {
            let Some(n) = snarl.get_node(nid) else {
                continue;
            };
            g.ports.insert(
                n.id,
                n.kind
                    .inputs()
                    .iter()
                    .map(|p| (p.name.clone(), p.default.clone()))
                    .collect(),
            );
            g.nodes.insert(n.id, n.clone());
        }
        for (out, inp) in snarl.wires() {
            let (Some(from), Some(to)) = (
                snarl.get_node(out.node).map(|n| n.id),
                snarl.get_node(inp.node).map(|n| n.id),
            ) else {
                continue;
            };
            g.inputs
                .insert((to, inp.input as u32), (from, out.output as u32));
        }
        g
    }

    pub fn from_model(m: &ShaderGraph) -> Self {
        let mut g = EvalGraph {
            nodes: HashMap::new(),
            ports: HashMap::new(),
            inputs: HashMap::new(),
        };
        for n in &m.nodes {
            g.ports.insert(
                n.id,
                n.kind
                    .inputs()
                    .iter()
                    .map(|p| (p.name.clone(), p.default.clone()))
                    .collect(),
            );
            g.nodes.insert(n.id, n.clone());
        }
        for e in &m.edges {
            g.inputs
                .insert((e.to_node, e.to_port), (e.from_node, e.from_port));
        }
        g
    }

    /// Детерминированный список id (порядок стабильный между кадрами).
    fn ids(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.nodes.keys().copied().collect();
        ids.sort_unstable();
        ids
    }
}

// ─── Внешние значения (параметры/константы/текстуры) ─────────────────────

/// Окружение интерпретатора: таблицы панели + слои библиотеки текстур.
pub struct EvalEnv<'a> {
    pub params: &'a [SgParam],
    pub consts: &'a [SgConst],
    /// Пути слоёв библиотеки по порядку (World::texture_names) — для
    /// BakedTexture{layer}. Порядок предполагается совпадающим с массивом
    /// GPU-слоёв; рассинхрон худший случай — не та текстура в превью.
    pub layer_paths: &'a [String],
    pub time: f32,
}

// ─── Декод PNG ───────────────────────────────────────────────────────────

struct TexData {
    w: usize,
    h: usize,
    /// rgba8 sRGB (как в файле); линеаризация — при сэмпле.
    px: Vec<u8>,
}

/// Декод в rgba8 с прореживанием до ≤128 px (превью хватит). Ошибка — None
/// (кэшируется, чтобы не мучить диск каждый кадр).
fn decode_png(bytes: &[u8]) -> Option<TexData> {
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    // Палитра/16 бит → 8-битные каналы (нормализация png-крейта).
    decoder.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size().unwrap_or(0)];
    let info = reader.next_frame(&mut buf).ok()?;
    let (w, h) = (info.width as usize, info.height as usize);
    let at = |i: usize| buf.get(i).copied().unwrap_or(0);
    let step = ((w.max(h) + 127) / 128).max(1);
    let ow = (w + step - 1) / step;
    let oh = (h + step - 1) / step;
    let mut px = Vec::with_capacity(ow * oh * 4);
    for y in 0..oh {
        for x in 0..ow {
            let (sx, sy) = (
                (x * step).min(w.saturating_sub(1)),
                (y * step).min(h.saturating_sub(1)),
            );
            let i = (sy * w + sx) * info.color_type.samples();
            let [r, g, b, a] = match info.color_type {
                png::ColorType::Grayscale => [at(i), at(i), at(i), 255],
                png::ColorType::GrayscaleAlpha => [at(i), at(i), at(i), at(i + 1)],
                png::ColorType::Rgb => [at(i), at(i + 1), at(i + 2), 255],
                _ => [at(i), at(i + 1), at(i + 2), at(i + 3)],
            };
            px.extend_from_slice(&[r, g, b, a]);
        }
    }
    Some(TexData { w: ow, h: oh, px })
}

// ─── Интерпретатор ───────────────────────────────────────────────────────

struct Evaluator<'a> {
    g: &'a EvalGraph,
    env: &'a EvalEnv<'a>,
    tex: &'a mut HashMap<String, Option<Rc<TexData>>>,
    /// Граф живой (есть нода Время) — кэш перещёлкивается по таймеру.
    time_used: bool,
}

impl Evaluator<'_> {
    /// Значение выхода port ноды node_id; None — вход вне интерпретатора.
    fn out(&mut self, node_id: u64, port: u32, px: &Px, depth: u32) -> Option<Val> {
        if depth > 64 {
            return None;
        }
        let node = self.g.nodes.get(&node_id)?;
        let kind = node.kind.clone(); // clone: порты/дефолты дальше без заимствований
        let out: Option<Val> = match kind {
            // ── Входы фрагмента ──
            SgNodeKind::Uv => Some(Val::vec(2, [px.uv[0], px.uv[1], 0.0, 0.0])),
            SgNodeKind::WorldPos => Some(Val::vec(3, px.world)),
            SgNodeKind::Normal => Some(Val::vec(3, px.normal)),
            SgNodeKind::TangentWorld => Some(Val::vec(3, px.tangent)),
            SgNodeKind::Time => {
                self.time_used = true;
                Some(Val::scalar(self.env.time))
            }
            SgNodeKind::VertexColor => Some(Val::vec(4, [1.0; 4])),
            SgNodeKind::ObjectAlbedo => Some(Val::vec(3, [0.8; 4])),
            SgNodeKind::ObjectRoughness => Some(Val::scalar(0.5)),
            SgNodeKind::ObjectMetalness | SgNodeKind::ObjectEmissive => Some(Val::scalar(0.0)),

            // ── Текстуры ──
            // Материальный слой в редакторе неизвестен — нейтральный белый
            // (тождество умножения: нижние ноды показывают свои закономерности).
            SgNodeKind::SampleTexture { .. } => {
                let texture_port = (self.g.ports.get(&node_id)?.len() - 1) as u32;
                if self.has_texture_asset_source(node_id, texture_port) {
                    return None; // Native formats, LOD and sampler are rendered in material preview.
                }
                let _uv = self.input(node_id, 0, px, depth)?;
                Some(Val::vec(3, [1.0; 4]))
            }
            SgNodeKind::SampleTextureLayer { .. } => {
                let _uv = self.input(node_id, 0, px, depth)?;
                Some(Val::vec(3, [1.0; 4]))
            }
            SgNodeKind::SampleNormal { .. } => Some(Val::vec(3, [0.5, 0.5, 1.0, 0.0])),
            SgNodeKind::ConstantTexture { path, .. } => {
                let uv = self.input(node_id, 0, px, depth)?;
                let t = self.texture(&path)?;
                Some(sample_tex(&t, uv.f[0], uv.f[1]))
            }
            SgNodeKind::BakedTexture { layer, .. } => {
                let uv = self.input(node_id, 0, px, depth)?;
                let path = self.env.layer_paths.get(layer as usize)?;
                let t = self.texture(path)?;
                Some(sample_tex(&t, uv.f[0], uv.f[1]))
            }
            SgNodeKind::ParamTexture { name, .. } => {
                let uv = self.input(node_id, 0, px, depth)?;
                let tex = match self.param(&name)? {
                    SgParamValue::Texture(t) if !t.path.is_empty() => t.clone(),
                    _ => return None,
                };
                let t = self.texture(&tex.path)?;
                // Трансформ UV (Tiling/Offset) — как в кодогене.
                let u = uv.f[0] * tex.tiling[0] + tex.offset[0];
                let v = uv.f[1] * tex.tiling[1] + tex.offset[1];
                Some(sample_tex(&t, u, v))
            }
            // Состояние сэмплера: превью нет (значение — имя пресета, не цвет).
            SgNodeKind::SamplerState { .. } => None,

            // ── Константы и параметры ──
            SgNodeKind::ConstantScalar { value } => Some(Val::scalar(value)),
            SgNodeKind::ConstantColor { value } => {
                Some(Val::vec(3, [value[0], value[1], value[2], 0.0]))
            }
            SgNodeKind::ConstantVec2 { value } => Some(Val::vec(2, [value[0], value[1], 0.0, 0.0])),
            SgNodeKind::LiteralConstant { value } => match value {
                SgParamValue::Scalar(v) => Some(Val::scalar(v)),
                SgParamValue::Int(v) => Some(Val::scalar(v.0 as f32)),
                SgParamValue::Bool(v) => Some(Val::bool(v)),
                SgParamValue::Vec2([x, y]) => Some(Val::vec(2, [x, y, 0.0, 0.0])),
                SgParamValue::Vec3([x, y, z]) => Some(Val::vec(3, [x, y, z, 0.0])),
                SgParamValue::Color(rgba) => Some(Val::vec(4, rgba)),
                SgParamValue::Texture(_) => None,
            },
            SgNodeKind::NamedConst { name, .. } => self
                .env
                .consts
                .iter()
                .find(|c| c.name == name)
                .map(|c| param_val(&c.value)),
            SgNodeKind::ParamScalar { name }
            | SgNodeKind::ParamInt { name }
            | SgNodeKind::ParamBool { name }
            | SgNodeKind::ParamVec2 { name }
            | SgNodeKind::ParamVec3 { name }
            | SgNodeKind::ParamColor { name } => self.param(&name).map(|v| param_val(v)),
            SgNodeKind::StaticSwitch { name } => {
                let on = self
                    .env
                    .params
                    .iter()
                    .find(|p| p.name == name && p.is_static)
                    .and_then(|p| match &p.default {
                        SgParamValue::Bool(b) => Some(*b),
                        _ => None,
                    })
                    .unwrap_or(false);
                self.input(node_id, if on { 0 } else { 1 }, px, depth)
            }

            // ── Арифметика ──
            SgNodeKind::Add => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a + b,
            )
            .into(),
            SgNodeKind::Subtract => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a - b,
            )
            .into(),
            SgNodeKind::Multiply => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a * b,
            )
            .into(),
            SgNodeKind::Divide => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| if b != 0.0 { a / b } else { 0.0 },
            )
            .into(),
            SgNodeKind::Min => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a.min(b),
            )
            .into(),
            SgNodeKind::Max => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a.max(b),
            )
            .into(),
            SgNodeKind::Power => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| if a >= 0.0 { a.powf(b) } else { 0.0 },
            )
            .into(),
            SgNodeKind::Mod => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| {
                    if b != 0.0 {
                        a - b * (a / b).floor()
                    } else {
                        0.0
                    }
                },
            )
            .into(),
            SgNodeKind::Rem => bin(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| if b != 0.0 { a % b } else { 0.0 },
            )
            .into(),

            // ── Функции нескольких входов ──
            SgNodeKind::Lerp => {
                let (a, b, t) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                let w = a.w.max(b.w).max(t.w);
                let (a, b, t) = (a.splat_to(w), b.splat_to(w), t.splat_to(w));
                let mut out = [0.0; 4];
                for i in 0..w {
                    out[i] = a.f[i] + (b.f[i] - a.f[i]) * t.f[i];
                }
                Val::vec(w, out).into()
            }
            SgNodeKind::SmoothStep => {
                let (e0, e1, x) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                bin3(e0, e1, x, |a, b, x| {
                    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
                    t * t * (3.0 - 2.0 * t)
                })
                .into()
            }
            SgNodeKind::Remap => {
                let (x, i0, i1, o0, o1) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                    self.input(node_id, 3, px, depth)?,
                    self.input(node_id, 4, px, depth)?,
                );
                bin5(x, i0, i1, o0, o1, |x, a, b, c, d| {
                    if b != a {
                        c + (x - a) / (b - a) * (d - c)
                    } else {
                        c
                    }
                })
                .into()
            }
            SgNodeKind::Clamp => {
                let (x, lo, hi) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                bin3(x, lo, hi, |x, lo, hi| x.clamp(lo.min(hi), lo.max(hi))).into()
            }
            SgNodeKind::Step => {
                let (e, x) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                bin(e, x, |e, x| if x < e { 0.0 } else { 1.0 }).into()
            }
            SgNodeKind::Atan2 => {
                let (y, x) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                bin(y, x, |y, x| y.atan2(x)).into()
            }
            SgNodeKind::Distance => {
                let (a, b) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let w = a.w.max(b.w);
                let (a, b) = (a.splat_to(w), b.splat_to(w));
                let d: f32 = (0..w)
                    .map(|i| (a.f[i] - b.f[i]).powi(2))
                    .sum::<f32>()
                    .sqrt();
                Val::scalar(d).into()
            }
            SgNodeKind::Select => {
                let (a, b, c) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                let w = a.w.max(b.w).max(c.w);
                let (a, b, c) = (a.splat_to(w), b.splat_to(w), c.splat_to(w));
                let mut out = [0.0; 4];
                for i in 0..w {
                    out[i] = if c.f[i] >= 0.5 { b.f[i] } else { a.f[i] };
                }
                Val::vec(w, out).into()
            }
            // Ветвление (if/else): для превью — та же семантика, что у Select
            // (ленивость на CPU-миниатюре не наблюдаема).
            SgNodeKind::Branch => {
                let (c, a, b) = (
                    self.input(node_id, 0, px, depth)?,
                    self.input(node_id, 1, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                let w = a.w.max(b.w).max(c.w);
                let (a, b, c) = (a.splat_to(w), b.splat_to(w), c.splat_to(w));
                let mut out = [0.0; 4];
                for i in 0..w {
                    out[i] = if c.f[i] >= 0.5 { a.f[i] } else { b.f[i] };
                }
                Val::vec(w, out).into()
            }
            SgNodeKind::Dot => {
                let (a, b) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let w = a.w.max(b.w);
                let (a, b) = (a.splat_to(w), b.splat_to(w));
                Val::scalar((0..w).map(|i| a.f[i] * b.f[i]).sum()).into()
            }
            SgNodeKind::Cross => {
                let (a, b) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let (a, b) = (a.splat_to(3), b.splat_to(3));
                let c = [
                    a.f[1] * b.f[2] - a.f[2] * b.f[1],
                    a.f[2] * b.f[0] - a.f[0] * b.f[2],
                    a.f[0] * b.f[1] - a.f[1] * b.f[0],
                    0.0,
                ];
                Val::vec(3, c).into()
            }
            SgNodeKind::Reflect => {
                let (a, b) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let (a, b) = (a.splat_to(3), b.splat_to(3));
                let d: f32 = (0..3).map(|i| a.f[i] * b.f[i]).sum::<f32>() * 2.0;
                Val::vec(
                    3,
                    [
                        a.f[0] - d * b.f[0],
                        a.f[1] - d * b.f[1],
                        a.f[2] - d * b.f[2],
                        0.0,
                    ],
                )
                .into()
            }
            SgNodeKind::Fresnel => {
                let (c, f0) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                bin(c, f0, |c, f0| f0 + (1.0 - f0) * (1.0 - c).powi(5)).into()
            }
            SgNodeKind::FresnelSchlickVec => {
                let (c, f0) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let k = (1.0 - c.x()).powi(5);
                Val::vec(
                    3,
                    [
                        f0.f[0] + (1.0 - f0.f[0]) * k,
                        f0.f[1] + (1.0 - f0.f[1]) * k,
                        f0.f[2] + (1.0 - f0.f[2]) * k,
                        0.0,
                    ],
                )
                .into()
            }
            SgNodeKind::EdgeFade => {
                let (uv, k) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let m = uv.f[0].min(1.0 - uv.f[0]).min(uv.f[1].min(1.0 - uv.f[1]));
                Val::scalar((m * k.x()).clamp(0.0, 1.0)).into()
            }
            SgNodeKind::PointLightFalloff => {
                let (d, r) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let x = 1.0 - (d.x() / r.x()) * (d.x() / r.x());
                Val::scalar(x * x).into()
            }
            SgNodeKind::AcesTonemap => {
                let c = self.in0(node_id, px, depth)?.splat_to(3);
                Val::vec(3, aces_tonemap([c.f[0], c.f[1], c.f[2]])).into()
            }

            // ── Унарная математика ──
            SgNodeKind::Sqrt => un(self.in0(node_id, px, depth)?, f32::sqrt).into(),
            SgNodeKind::Exp => un(self.in0(node_id, px, depth)?, f32::exp).into(),
            SgNodeKind::Exp2 => un(self.in0(node_id, px, depth)?, f32::exp2).into(),
            SgNodeKind::Log => un(self.in0(node_id, px, depth)?, f32::ln).into(),
            SgNodeKind::Log2 => un(self.in0(node_id, px, depth)?, f32::log2).into(),
            SgNodeKind::InverseSqrt => un(self.in0(node_id, px, depth)?, |x| 1.0 / x.sqrt()).into(),
            SgNodeKind::Sign => un(self.in0(node_id, px, depth)?, |x| x.signum()).into(),
            SgNodeKind::Ceil => un(self.in0(node_id, px, depth)?, f32::ceil).into(),
            SgNodeKind::Round => un(self.in0(node_id, px, depth)?, f32::round).into(),
            SgNodeKind::Trunc => un(self.in0(node_id, px, depth)?, f32::trunc).into(),
            SgNodeKind::Atan => un(self.in0(node_id, px, depth)?, f32::atan).into(),
            SgNodeKind::Asin => un(self.in0(node_id, px, depth)?, f32::asin).into(),
            SgNodeKind::Acos => un(self.in0(node_id, px, depth)?, f32::acos).into(),
            SgNodeKind::OneMinus => un(self.in0(node_id, px, depth)?, |x| 1.0 - x).into(),
            SgNodeKind::Saturate => un(self.in0(node_id, px, depth)?, |x| x.clamp(0.0, 1.0)).into(),
            SgNodeKind::Abs => un(self.in0(node_id, px, depth)?, f32::abs).into(),
            SgNodeKind::Fract => un(self.in0(node_id, px, depth)?, |x| x - x.floor()).into(),
            SgNodeKind::Floor => un(self.in0(node_id, px, depth)?, f32::floor).into(),
            SgNodeKind::Sin => un(self.in0(node_id, px, depth)?, f32::sin).into(),
            SgNodeKind::Cos => un(self.in0(node_id, px, depth)?, f32::cos).into(),
            SgNodeKind::Tan => un(self.in0(node_id, px, depth)?, f32::tan).into(),
            SgNodeKind::Normalize => {
                let a = self.in0(node_id, px, depth)?;
                let l: f32 = (0..a.w).map(|i| a.f[i].powi(2)).sum::<f32>().sqrt();
                if l == 0.0 { a } else { un(a, |x| x / l) }.into()
            }
            SgNodeKind::Length => {
                let a = self.in0(node_id, px, depth)?;
                Val::scalar((0..a.w).map(|i| a.f[i].powi(2)).sum::<f32>().sqrt()).into()
            }
            SgNodeKind::Luminance => {
                let c = self.in0(node_id, px, depth)?.splat_to(3);
                Val::scalar(0.2126 * c.f[0] + 0.7152 * c.f[1] + 0.0722 * c.f[2]).into()
            }
            SgNodeKind::Hash12 => {
                let p = self.in0(node_id, px, depth)?.splat_to(2);
                // hash12 Дэйва Хоскинса (дословно из common.wgsl).
                let mut p3 = [
                    fract(p.f[0] * 0.1031),
                    fract(p.f[1] * 0.1031),
                    fract(p.f[0] * 0.1031),
                ];
                let d = p3[0] * (p3[1] + 33.33) + p3[1] * (p3[2] + 33.33) + p3[2] * (p3[0] + 33.33);
                p3 = [p3[0] + d, p3[1] + d, p3[2] + d];
                Val::scalar(fract((p3[0] + p3[1]) * p3[2])).into()
            }
            // На плоском превью производные нулевые — честный ноль.
            SgNodeKind::Dpdx | SgNodeKind::Dpdy | SgNodeKind::Fwidth => Val {
                f: [0.0; 4],
                w: self.in0(node_id, px, depth)?.w,
                b: false,
            }
            .into(),

            // ── Логика ──
            SgNodeKind::Compare { op } => {
                let (a, b) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                let w = a.w.max(b.w);
                let (a, b) = (a.splat_to(w), b.splat_to(w));
                let mut out = [0.0; 4];
                for i in 0..w {
                    let c = match op {
                        graphon_render::shader_graph::SgCmp::Less => a.f[i] < b.f[i],
                        graphon_render::shader_graph::SgCmp::LessEqual => a.f[i] <= b.f[i],
                        graphon_render::shader_graph::SgCmp::Greater => a.f[i] > b.f[i],
                        graphon_render::shader_graph::SgCmp::GreaterEqual => a.f[i] >= b.f[i],
                        graphon_render::shader_graph::SgCmp::Equal => a.f[i] == b.f[i],
                        graphon_render::shader_graph::SgCmp::NotEqual => a.f[i] != b.f[i],
                    };
                    out[i] = if c { 1.0 } else { 0.0 };
                }
                Val { f: out, w, b: true }.into()
            }
            SgNodeKind::And => bin_bool(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a && b,
            )
            .into(),
            SgNodeKind::Or => bin_bool(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a || b,
            )
            .into(),
            SgNodeKind::Not => {
                let a = self.in0(node_id, px, depth)?;
                un(Val { b: false, ..a }, |x| if x >= 0.5 { 0.0 } else { 1.0 }).into()
            }
            SgNodeKind::Any => {
                let a = self.in0(node_id, px, depth)?;
                Val::bool((0..a.w).any(|i| a.f[i] >= 0.5)).into()
            }
            SgNodeKind::All => {
                let a = self.in0(node_id, px, depth)?;
                Val::bool((0..a.w).all(|i| a.f[i] >= 0.5)).into()
            }

            // ── Целые/битовые (значения как f32, биты — через i32) ──
            SgNodeKind::BitAnd => bin_i(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a & b,
            )
            .into(),
            SgNodeKind::BitOr => bin_i(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a | b,
            )
            .into(),
            SgNodeKind::BitXor => bin_i(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a ^ b,
            )
            .into(),
            SgNodeKind::ShiftLeft => bin_i(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a << b,
            )
            .into(),
            SgNodeKind::ShiftRight => bin_i(
                self.in0(node_id, px, depth)?,
                self.in1(node_id, px, depth)?,
                |a, b| a >> b,
            )
            .into(),
            SgNodeKind::BitwiseNot => {
                let a = self.in0(node_id, px, depth)?;
                un(a, |x| (!(x as i32)) as f32).into()
            }

            // ── Сборка/разбор/прочее ──
            SgNodeKind::SplitVec2 | SgNodeKind::SplitVec3 | SgNodeKind::SplitVec4 => {
                let w = match kind {
                    SgNodeKind::SplitVec2 => 2,
                    SgNodeKind::SplitVec3 => 3,
                    _ => 4,
                };
                let a = self.in0(node_id, px, depth)?.splat_to(w);
                Val::scalar(a.f[(port as usize).min(3)]).into()
            }
            SgNodeKind::CombineVec2 => {
                let (x, y) = (self.in0(node_id, px, depth)?, self.in1(node_id, px, depth)?);
                Val::vec(2, [x.x(), y.x(), 0.0, 0.0]).into()
            }
            SgNodeKind::CombineVec3 => {
                let (x, y, z) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                );
                Val::vec(3, [x.x(), y.x(), z.x(), 0.0]).into()
            }
            SgNodeKind::CombineVec4 => {
                let (x, y, z, w) = (
                    self.in0(node_id, px, depth)?,
                    self.in1(node_id, px, depth)?,
                    self.input(node_id, 2, px, depth)?,
                    self.input(node_id, 3, px, depth)?,
                );
                Val::vec(4, [x.x(), y.x(), z.x(), w.x()]).into()
            }
            SgNodeKind::Swizzle { mask } => {
                let a = self.in0(node_id, px, depth)?;
                let mut out = [0.0; 4];
                let mut w = 0;
                for c in mask.chars().filter(|c| c.is_ascii_alphabetic()) {
                    if w == 4 {
                        break;
                    }
                    let i = match c.to_ascii_lowercase() {
                        'x' | 'r' | 's' => 0,
                        'y' | 'g' | 't' => 1,
                        'z' | 'b' | 'p' => 2,
                        'w' | 'a' | 'q' => 3,
                        _ => continue,
                    };
                    out[w] = a.f[i.min(a.w - 1)];
                    w += 1;
                }
                if w == 0 {
                    return None;
                }
                Val::vec(w, out).into()
            }
            SgNodeKind::Reroute | SgNodeKind::Cast { .. } => self.input(node_id, 0, px, depth),

            // Всё остальное (движковые биндинги, циклы, подграфы, функции,
            // выходы) — вне интерпретатора.
            _ => None,
        };
        out
    }

    fn in0(&mut self, node: u64, px: &Px, d: u32) -> Option<Val> {
        self.input(node, 0, px, d)
    }
    fn in1(&mut self, node: u64, px: &Px, d: u32) -> Option<Val> {
        self.input(node, 1, px, d)
    }

    /// Вход i: ребро → рекурсия, иначе дефолт (переопределение ноды или
    /// порт-таблица). Дефолт-выражения семантические («in.uv») — парсер
    /// распознаёт типовые, прочее — ноль.
    fn has_texture_asset_source(&self, mut node: u64, mut port: u32) -> bool {
        for _ in 0..self.g.nodes.len() {
            let Some(&(source, _)) = self.g.inputs.get(&(node, port)) else {
                return false;
            };
            match self.g.nodes.get(&source).map(|n| &n.kind) {
                Some(SgNodeKind::Reroute) => {
                    node = source;
                    port = 0;
                }
                Some(
                    SgNodeKind::TextureAsset2D { .. }
                    | SgNodeKind::BakedTextureAsset2D { .. }
                    | SgNodeKind::TextureAssetParameter { .. },
                ) => return true,
                _ => return false,
            }
        }
        false
    }

    fn input(&mut self, node_id: u64, i: u32, px: &Px, depth: u32) -> Option<Val> {
        if let Some((src, port)) = self.g.inputs.get(&(node_id, i)) {
            return self.out(*src, *port, px, depth + 1);
        }
        let ports = self.g.ports.get(&node_id)?;
        let (name, default) = ports.get(i as usize)?;
        let expr = self
            .g
            .nodes
            .get(&node_id)?
            .defaults
            .get(name)
            .cloned()
            .unwrap_or_else(|| default.clone());
        Some(parse_default(&expr, px))
    }

    fn param(&self, name: &str) -> Option<&SgParamValue> {
        self.env
            .params
            .iter()
            .find(|p| p.name == name)
            .map(|p| &p.default)
    }

    /// Текстура по пути из библиотеки (кэш с негативными записями).
    fn texture(&mut self, path: &str) -> Option<Rc<TexData>> {
        if let Some(c) = self.tex.get(path) {
            return c.clone();
        }
        let decoded = std::fs::read(path)
            .ok()
            .and_then(|b| decode_png(&b))
            .map(Rc::new);
        self.tex.insert(path.to_string(), decoded.clone());
        decoded
    }
}

fn bin3(a: Val, b: Val, c: Val, f: impl Fn(f32, f32, f32) -> f32) -> Val {
    let w = a.w.max(b.w).max(c.w);
    let (a, b, c) = (a.splat_to(w), b.splat_to(w), c.splat_to(w));
    let mut out = [0.0; 4];
    for i in 0..w {
        out[i] = f(a.f[i], b.f[i], c.f[i]);
    }
    Val::vec(w, out)
}

fn bin5(a: Val, b: Val, c: Val, d: Val, e: Val, f: impl Fn(f32, f32, f32, f32, f32) -> f32) -> Val {
    let w = a.w.max(b.w).max(c.w).max(d.w).max(e.w);
    let (a, b, c, d, e) = (
        a.splat_to(w),
        b.splat_to(w),
        c.splat_to(w),
        d.splat_to(w),
        e.splat_to(w),
    );
    let mut out = [0.0; 4];
    for i in 0..w {
        out[i] = f(a.f[i], b.f[i], c.f[i], d.f[i], e.f[i]);
    }
    Val::vec(w, out)
}

fn bin_bool(a: Val, b: Val, f: impl Fn(bool, bool) -> bool) -> Val {
    let w = a.w.max(b.w);
    let (a, b) = (a.splat_to(w), b.splat_to(w));
    let mut out = [0.0; 4];
    for i in 0..w {
        out[i] = if f(a.f[i] >= 0.5, b.f[i] >= 0.5) {
            1.0
        } else {
            0.0
        };
    }
    Val { f: out, w, b: true }
}

fn bin_i(a: Val, b: Val, f: impl Fn(i32, i32) -> i32) -> Val {
    bin(a, b, |a, b| f(a as i32, b as i32) as f32)
}

fn fract(x: f32) -> f32 {
    x - x.floor()
}

/// Параметр/константа → значение.
fn param_val(v: &SgParamValue) -> Val {
    match v {
        SgParamValue::Scalar(x) => Val::scalar(*x),
        SgParamValue::Int(x) => Val::scalar(x.0 as f32),
        SgParamValue::Bool(b) => Val::bool(*b),
        SgParamValue::Vec2(v) => Val::vec(2, [v[0], v[1], 0.0, 0.0]),
        SgParamValue::Vec3(v) => Val::vec(3, [v[0], v[1], v[2], 0.0]),
        SgParamValue::Color(v) => Val::vec(4, *v),
        SgParamValue::Texture(_) => Val::vec(3, [1.0; 4]),
    }
}

/// Bilinear-сэмпл repeat + sRGB→linear (pow 2.2, как декод GPU).
fn sample_tex(t: &TexData, u: f32, v: f32) -> Val {
    let wrap = |x: f32| x - x.floor();
    let fx = wrap(u) * t.w as f32 - 0.5;
    let fy = wrap(v) * t.h as f32 - 0.5;
    let x0 = fx.floor() as isize;
    let y0 = fy.floor() as isize;
    let tx = fx - x0 as f32;
    let ty = fy - y0 as f32;
    let at = |x: isize, y: isize| -> [f32; 4] {
        let xi = (x.rem_euclid(t.w as isize)) as usize;
        let yi = (y.rem_euclid(t.h as isize)) as usize;
        let i = (yi * t.w + xi) * 4;
        let lin = |b: u8| (b as f32 / 255.0).powf(2.2);
        [
            lin(t.px[i]),
            lin(t.px[i + 1]),
            lin(t.px[i + 2]),
            t.px[i + 3] as f32 / 255.0,
        ]
    };
    let (c00, c10, c01, c11) = (
        at(x0, y0),
        at(x0 + 1, y0),
        at(x0, y0 + 1),
        at(x0 + 1, y0 + 1),
    );
    let mut out = [0.0; 4];
    for i in 0..4 {
        let a = c00[i] + (c10[i] - c00[i]) * tx;
        let b = c01[i] + (c11[i] - c01[i]) * tx;
        out[i] = a + (b - a) * ty;
    }
    Val::vec(4, out)
}

/// ACES (Stephen Hill fit) — матрицы/полином дословно из common.wgsl.
fn aces_tonemap(c: [f32; 3]) -> [f32; 4] {
    const IN_M: [[f32; 3]; 3] = [
        [0.59719, 0.07600, 0.02840],
        [0.35458, 0.90834, 0.01566],
        [0.04823, 0.01566, 0.83777],
    ];
    const OUT_M: [[f32; 3]; 3] = [
        [1.60475, -0.10208, -0.00327],
        [-0.53108, 1.10813, -0.07276],
        [-0.07367, -0.00605, 1.07602],
    ];
    let mul = |m: &[[f32; 3]; 3], v: [f32; 3]| {
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    };
    let v = mul(&IN_M, c);
    let a = [
        v[0] * (v[0] + 0.0245786) - 0.000090537,
        v[1] * (v[1] + 0.0245786) - 0.000090537,
        v[2] * (v[2] + 0.0245786) - 0.000090537,
    ];
    let b = [
        v[0] * (0.983729 * v[0] + 0.4329510) + 0.238081,
        v[1] * (0.983729 * v[1] + 0.4329510) + 0.238081,
        v[2] * (0.983729 * v[2] + 0.4329510) + 0.238081,
    ];
    let o = mul(&OUT_M, [a[0] / b[0], a[1] / b[1], a[2] / b[2]]);
    [
        o[0].clamp(0.0, 1.0),
        o[1].clamp(0.0, 1.0),
        o[2].clamp(0.0, 1.0),
        1.0,
    ]
}

/// Дефолт-выражение порта (WGSL-текст) → значение превью.
fn parse_default(s: &str, px: &Px) -> Val {
    let s = s.trim();
    match s {
        "in.uv" => return Val::vec(2, [px.uv[0], px.uv[1], 0.0, 0.0]),
        "in.color" => return Val::vec(4, [1.0; 4]),
        "in.world" => return Val::vec(3, px.world),
        "in.normal" => return Val::vec(3, px.normal),
        "object.albedo.rgb" => return Val::vec(3, [0.8; 4]),
        "object.params.x" => return Val::scalar(0.5),
        "object.params.y" | "object.params.z" => return Val::scalar(0.0),
        "frame.params.x" => return Val::scalar(px.uv[0].max(0.0) * 0.0), // время недоступно дефолтам
        "true" => return Val::bool(true),
        "false" => return Val::bool(false),
        _ => {}
    }
    if let Some(x) = s.parse::<f32>().ok() {
        return Val::scalar(x);
    }
    // vec2f(a, b) / vec3f(...) / vec4f(...) — числа через запятую; один
    // аргумент — сплат на ширину конструктора (vec3f(0.5) = три 0.5).
    if let Some(open) = s.find('(') {
        let ctor = &s[..open];
        if s.ends_with(')') && ctor.contains("vec") {
            let w = match ctor.trim_end_matches('f') {
                "vec2" | "vec2f" => 2,
                "vec3" | "vec3f" => 3,
                "vec4" | "vec4f" => 4,
                _ => 0,
            };
            let nums: Vec<f32> = s[open + 1..s.len() - 1]
                .split(',')
                .filter_map(|p| p.trim().parse::<f32>().ok())
                .collect();
            if w > 0 && !nums.is_empty() {
                let mut f = [nums[0]; 4]; // сплат-база
                for (i, n) in nums.iter().take(w).enumerate() {
                    f[i] = *n;
                }
                return Val::vec(w, f);
            }
        }
    }
    Val::scalar(0.0)
}

// ─── Публичный предикат и кэш ────────────────────────────────────────────

/// Видовой дефолт превью: развёрнуты только текстуры и текстурные самплы
/// (остальное — компактные ноды, превью разворачивается «▼» по запросу).
pub fn preview_default_shown(kind: &SgNodeKind) -> bool {
    use SgNodeKind::*;
    matches!(
        kind,
        ConstantTexture { .. }
            | BakedTexture { .. }
            | ParamTexture { .. }
            | SampleTexture { .. }
            | SampleTextureLayer { .. }
            | SampleNormal { .. }
    )
}

/// Превью ноды видно: явный выбор пользователя, иначе видовой дефолт.
pub fn preview_shown(node: &SgNode) -> bool {
    node.preview_hidden
        .map(|h| !h)
        .unwrap_or_else(|| preview_default_shown(&node.kind))
}

/// У ноды есть превью: интерпретатор умеет её вид (входы при этом могут
/// оказаться вне интерпретатора — тогда плейсхолдер).
pub(crate) fn previewable(kind: &SgNodeKind) -> bool {
    use SgNodeKind::*;
    matches!(
        kind,
        Uv | WorldPos
            | Normal
            | TangentWorld
            | Time
            | VertexColor
            | ObjectAlbedo
            | ObjectRoughness
            | ObjectMetalness
            | ObjectEmissive
            | SampleTexture { .. }
            | SampleTextureLayer { .. }
            | SampleNormal { .. }
            | ConstantTexture { .. }
            | BakedTexture { .. }
            | ParamTexture { .. }
            | ConstantScalar { .. }
            | ConstantColor { .. }
            | ConstantVec2 { .. }
            | LiteralConstant { .. }
            | NamedConst { .. }
            | ParamScalar { .. }
            | ParamInt { .. }
            | ParamBool { .. }
            | ParamVec2 { .. }
            | ParamVec3 { .. }
            | ParamColor { .. }
            | StaticSwitch { .. }
            | Add
            | Subtract
            | Multiply
            | Divide
            | Min
            | Max
            | Power
            | Lerp
            | SmoothStep
            | Remap
            | Clamp
            | Sqrt
            | Exp
            | Exp2
            | Log
            | Log2
            | InverseSqrt
            | Sign
            | Ceil
            | Round
            | Trunc
            | Mod
            | Atan
            | Atan2
            | Asin
            | Acos
            | Distance
            | Rem
            | BitAnd
            | BitOr
            | BitXor
            | ShiftLeft
            | ShiftRight
            | BitwiseNot
            | Dpdx
            | Dpdy
            | Fwidth
            | Luminance
            | Select
            | Branch
            | And
            | Or
            | Not
            | Any
            | All
            | OneMinus
            | Saturate
            | Abs
            | Fract
            | Floor
            | Sin
            | Cos
            | Tan
            | Normalize
            | Length
            | Step
            | Dot
            | Cross
            | Reflect
            | Fresnel
            | EdgeFade
            | Hash12
            | PointLightFalloff
            | FresnelSchlickVec
            | AcesTonemap
            | SplitVec2
            | SplitVec3
            | SplitVec4
            | CombineVec2
            | CombineVec3
            | CombineVec4
            | Swizzle { .. }
            | Cast { .. }
    )
}

/// Значение → sRGB-пиксель egui. Скаляр — серый, vec2 — rg на чёрном,
/// bool — белый/чёрный.
fn encode(v: Val) -> Color32 {
    let ch = |x: f32| (x.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
    let b = |x: f32| if x >= 0.5 { 255 } else { 0 };
    let (r, g, bl, a) = if v.b {
        (
            b(v.f[0]),
            if v.w > 1 { b(v.f[1]) } else { 255 },
            if v.w > 2 { b(v.f[2]) } else { 255 },
            if v.w > 3 { b(v.f[3]) } else { 255 },
        )
    } else {
        match v.w {
            1 => {
                let c = ch(v.f[0]);
                (c, c, c, 255)
            }
            2 => (ch(v.f[0]), ch(v.f[1]), 0, 255),
            _ => (
                ch(v.f[0]),
                ch(v.f[1]),
                ch(v.f[2]),
                if v.w > 3 { ch(v.f[3]) } else { 255 },
            ),
        }
    };
    Color32::from_rgba_unmultiplied(r, g, bl, a)
}

/// Кэш превью панели: текстуры по id нод + признаки плейсхолдеров.
/// Обновляется только при смене ревизии графа (и по таймеру для «Времени»).
#[derive(Default)]
pub struct NodePreviews {
    pub images: HashMap<u64, TextureHandle>,
    /// Нода вычислима, но вход тянется от движковых данных — плейсхолдер.
    pub unsupported: HashSet<u64>,
    rev: u64,
    last_time: f32,
    time_dep: bool,
    tex_cache: HashMap<String, Option<Rc<TexData>>>,
}

impl NodePreviews {
    /// Пересчёт при необходимости (вызов раз в кадр до snarl.show).
    pub fn update(&mut self, ctx: &egui::Context, g: &EvalGraph, env: &EvalEnv, enabled: bool) {
        if !enabled || g.nodes.len() > MAX_NODES {
            if !self.images.is_empty() || !self.unsupported.is_empty() {
                self.images.clear();
                self.unsupported.clear();
            }
            return;
        }
        let rev = self.revision(g, env);
        let stale = rev != self.rev || (self.time_dep && env.time - self.last_time >= TIME_REFRESH);
        if !stale {
            return;
        }
        self.rev = rev;
        self.last_time = env.time;
        self.images.clear();
        self.unsupported.clear();
        let mut ev = Evaluator {
            g,
            env,
            tex: &mut self.tex_cache,
            time_used: false,
        };
        for id in g.ids() {
            if !g.nodes.get(&id).is_some_and(|n| previewable(&n.kind)) {
                continue;
            }
            let mut img = ColorImage::new(
                [PREVIEW_PX, PREVIEW_PX],
                vec![Color32::BLACK; PREVIEW_PX * PREVIEW_PX],
            );
            let mut ok = true;
            'px: for (y, row) in img.pixels.chunks_mut(PREVIEW_PX).enumerate() {
                for (x, px) in row.iter_mut().enumerate() {
                    let p = Px::at(x, y);
                    match ev.out(id, 0, &p, 0) {
                        Some(v) => *px = encode(v),
                        None => {
                            ok = false;
                            break 'px;
                        }
                    }
                }
            }
            if ok {
                let tex = match self.images.entry(id) {
                    std::collections::hash_map::Entry::Occupied(o) => o.into_mut(),
                    std::collections::hash_map::Entry::Vacant(v) => v.insert(ctx.load_texture(
                        "sg_node_preview",
                        img.clone(),
                        egui::TextureOptions::LINEAR,
                    )),
                };
                tex.set(img, egui::TextureOptions::LINEAR);
            } else {
                self.unsupported.insert(id);
            }
        }
        self.time_dep = ev.time_used;
    }

    /// Дешёвая ревизия: FNV-1a по видам нод, дефолтам, рёбрам и таблицам.
    fn revision(&self, g: &EvalGraph, env: &EvalEnv) -> u64 {
        let mix = |h: u64, bytes: &[u8]| {
            (h ^ graphon_render::hash::fnv1a(bytes)).wrapping_mul(0x100000001b3)
        };
        let mut h = 0xcbf29ce484222325;
        for id in g.ids() {
            h = mix(h, &id.to_le_bytes());
            h = mix(h, format!("{:?}", g.nodes[&id].kind).as_bytes());
            for (k, v) in &g.nodes[&id].defaults {
                h = mix(h, k.as_bytes());
                h = mix(h, v.as_bytes());
            }
            if let Some(p) = g.ports.get(&id) {
                for (name, def) in p {
                    h = mix(h, name.as_bytes());
                    h = mix(h, def.as_bytes());
                }
            }
        }
        let mut wires: Vec<_> = g.inputs.iter().collect();
        wires.sort_unstable();
        for ((n, i), (s, p)) in wires {
            h = mix(h, &n.to_le_bytes());
            h = mix(h, &i.to_le_bytes());
            h = mix(h, &s.to_le_bytes());
            h = mix(h, &p.to_le_bytes());
        }
        h = mix(h, format!("{:?}", env.params).as_bytes());
        h = mix(h, format!("{:?}", env.consts).as_bytes());
        h = mix(h, format!("{:?}", env.layer_paths).as_bytes());
        h
    }
}

/// Отрисовать миниатюру ноды (или плейсхолдер) в теле узла.
pub(crate) fn draw(ui: &mut egui::Ui, previews: &NodePreviews, node_id: u64) -> egui::Rect {
    let size = egui::vec2(PREVIEW_PX as f32, PREVIEW_PX as f32);
    if let Some(tex) = previews.images.get(&node_id) {
        let resp = ui.add(egui::Image::from_texture(tex).fit_to_exact_size(size));
        return resp.rect;
    }
    // Плейсхолдер: тёмная плитка с диагональными штрихами — «движковые
    // данные, превью недоступно».
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    let stroke = egui::Stroke::new(1.0, ui.visuals().weak_text_color());
    let mut x = rect.left() - size.y;
    while x < rect.right() {
        p.line_segment(
            [
                egui::pos2(x, rect.bottom()),
                egui::pos2(x + size.y, rect.top()),
            ],
            stroke,
        );
        x += 8.0;
    }
    p.rect_stroke(rect, 4.0, stroke, egui::StrokeKind::Inside);
    rect
}

// ─── Тесты ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_render::shader_graph::{SgEdge, SgNode};

    fn graph(nodes: Vec<SgNode>, edges: Vec<SgEdge>) -> ShaderGraph {
        let mut g = ShaderGraph::new_surface("тест");
        g.nodes = nodes;
        g.edges = edges;
        g
    }

    fn env<'a>() -> EvalEnv<'a> {
        EvalEnv {
            params: &[],
            consts: &[],
            layer_paths: &[],
            time: 1.0,
        }
    }

    /// Выход ноды в центре миниатюры.
    fn center(g: &EvalGraph, id: u64) -> Option<Val> {
        let mut cache = HashMap::new();
        let e = env();
        let mut ev = Evaluator {
            g,
            env: &e,
            tex: &mut cache,
            time_used: false,
        };
        ev.out(id, 0, &Px::at(PREVIEW_PX / 2, PREVIEW_PX / 2), 0)
    }

    #[test]
    fn one_minus_inverts_scalar_and_vector_preview_without_clamping() {
        for (input, expected) in [
            ("0.25", &[0.75][..]),
            ("vec2f(0.0, 1.0)", &[1.0, 0.0][..]),
            ("vec3f(-0.25, 0.25, 1.25)", &[1.25, 0.75, -0.25][..]),
            ("vec4f(0.0, 0.25, 0.75, 1.0)", &[1.0, 0.75, 0.25, 0.0][..]),
        ] {
            let mut op = SgNode::new(1, [0.0; 2], SgNodeKind::OneMinus);
            op.defaults.insert("x".into(), input.into());
            let g = EvalGraph::from_model(&graph(vec![op], vec![]));
            let out = center(&g, 1).unwrap();
            assert_eq!(out.w as usize, expected.len(), "{input}");
            assert_eq!(&out.f[..expected.len()], expected, "{input}");
        }
    }

    #[test]
    fn uv_add_constant_gradient() {
        // Uv + 0.25: u-компонента центра = 0.5+0.25 (v прикладывается к y).
        let mut add = SgNode::new(2, [0.0; 2], SgNodeKind::Add);
        add.defaults.insert("b".into(), "0.25".into());
        let g = EvalGraph::from_model(&graph(
            vec![SgNode::new(1, [0.0; 2], SgNodeKind::Uv), add],
            vec![SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            }],
        ));
        let v = center(&g, 2).unwrap();
        assert_eq!(v.w, 2);
        let u_center = (PREVIEW_PX as f32 / 2.0 + 0.5) / PREVIEW_PX as f32;
        assert!((v.f[0] - u_center - 0.25).abs() < 1e-6, "u = {}", v.f[0]);
    }

    #[test]
    fn default_expression_parsing() {
        let g = EvalGraph::from_model(&graph(
            vec![SgNode::new(1, [0.0; 2], SgNodeKind::SmoothStep)],
            vec![],
        ));
        // Дефолты edge0=0, edge1=1, x=0 → гладкий ноль.
        let v = center(&g, 1).unwrap();
        assert_eq!(v.f[0], 0.0);
        // edge1=1, x=0.5 → t=0.5 → 0.5.
        let mut node = SgNode::new(1, [0.0; 2], SgNodeKind::SmoothStep);
        node.defaults.insert("x".into(), "0.5".into());
        let g = EvalGraph::from_model(&graph(vec![node], vec![]));
        let v = center(&g, 1).unwrap();
        assert!(
            (v.f[0] - 0.5).abs() < 1e-6,
            "smoothstep(0,1,0.5) = {}",
            v.f[0]
        );
    }

    #[test]
    fn vec_default_and_param_lookup() {
        // Multiply: дефолт-переопределение a = vec3f(0.5) на параметре 0.5 → 0.25.
        let mut node = SgNode::new(1, [0.0; 2], SgNodeKind::Multiply);
        node.defaults.insert("a".into(), "vec3f(0.5)".into());
        node.defaults.insert("b".into(), "0.5".into());
        let g = EvalGraph::from_model(&graph(vec![node], vec![]));
        let v = center(&g, 1).unwrap();
        assert_eq!(v.w, 3);
        assert!((v.f[0] - 0.25).abs() < 1e-6);
    }

    #[test]
    fn engine_input_yields_none() {
        // Add с входом от SunDirection (движковый биндинг) → None → плейсхолдер.
        let g = EvalGraph::from_model(&graph(
            vec![
                SgNode::new(1, [0.0; 2], SgNodeKind::SunDirection),
                SgNode::new(2, [0.0; 2], SgNodeKind::Add),
            ],
            vec![SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            }],
        ));
        assert!(center(&g, 2).is_none());
    }

    #[test]
    fn select_and_swizzle() {
        let mut sel = SgNode::new(1, [0.0; 2], SgNodeKind::Select);
        sel.defaults.insert("a".into(), "0.1".into());
        sel.defaults.insert("b".into(), "0.9".into());
        sel.defaults.insert("cond".into(), "true".into());
        let sw = SgNode::new(2, [0.0; 2], SgNodeKind::Swizzle { mask: "xxx".into() });
        let g = EvalGraph::from_model(&graph(
            vec![sel, sw],
            vec![SgEdge {
                from_node: 1,
                from_port: 0,
                to_node: 2,
                to_port: 0,
            }],
        ));
        let v = center(&g, 2).unwrap();
        assert_eq!(v.w, 3);
        assert!((v.f[0] - 0.9).abs() < 1e-6);
    }

    /// Видовой дефолт: развёрнуты только текстуры и текстурные самплы;
    /// явный выбор (Some) сильнее дефолта.
    #[test]
    fn preview_default_textures_only() {
        let tex = SgNode::new(
            1,
            [0.0; 2],
            SgNodeKind::ConstantTexture {
                path: "x.png".into(),
                clamp: false,
                mip: Default::default(),
                sampler: None,
                ty: Default::default(),
                space: Default::default(),
            },
        );
        assert!(preview_shown(&tex), "текстура развёрнута по умолчанию");
        let sample = SgNode::new(
            4,
            [0.0; 2],
            SgNodeKind::SampleTexture {
                mip: Default::default(),
                ty: Default::default(),
                space: Default::default(),
            },
        );
        assert!(preview_shown(&sample), "сампл материала развёрнут");
        let uv = SgNode::new(2, [0.0; 2], SgNodeKind::Uv);
        assert!(!preview_shown(&uv), "мат-нода свёрнута по умолчанию");
        let mut hidden = uv.clone();
        hidden.preview_hidden = Some(true);
        assert!(!preview_shown(&hidden), "явное скрытие сильнее дефолта");
        let mut shown = tex.clone();
        shown.preview_hidden = Some(false);
        assert!(preview_shown(&shown), "явленное показывание работает");
    }

    #[test]
    fn encode_clamps_and_gamma() {
        let c = encode(Val::vec(3, [1.0, 0.0, -1.0, 0.0]));
        assert_eq!(c.r(), 255);
        assert_eq!(c.g(), 0);
        assert_eq!(c.b(), 0);
        // Линейный 0.5 ≈ sRGB 188 (pow 1/2.2).
        let c = encode(Val::scalar(0.5));
        assert!((c.r() as i32 - 188).abs() <= 2, "r = {}", c.r());
    }
}
