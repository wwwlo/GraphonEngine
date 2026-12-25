//! Порт GTAO в шейдер-графы (SG15d): gtao_graph.gsg (main-интеграл) и
//! gtao_denoise_{a,b}.gsg (edge-aware 3×3, beta параметром).
//!
//! 9 срезов × 3 шага × 2 стороны развёрнуты в статический DAG: max-редукция
//! горизонтов НЕ выражается одним Loop-аккумулятором (у Loop свёртка без
//! чтения аккумулятора телом, а горизонты сбрасываются каждый срез) —
//! поэтому честная развёртка ~1700 нод. Ассеты генерируются этим бином и
//! охраняются тестом каноничности (repo_demo_gsg_is_canonical_and_valid),
//! который же гоняет кодоген и naga-валидацию. Запуск из корня репо:
//! cargo run --bin sg_gtao_dump -p graphon_render

use std::collections::HashMap;

use graphon_render::shader_graph::{
    SgCmp, SgEdge, SgKind, SgNode, SgNodeKind, SgParam, SgParamValue, ShaderGraph, SG_VERSION,
};

/// Билдер: авто-id, дедуп скалярных констант, авто-позиции. Все методы
/// принимают `impl Into<V>` — нода или инлайн-константа (один заём).
struct Gb {
    nodes: Vec<SgNode>,
    edges: Vec<SgEdge>,
    id: u64,
    consts: HashMap<u32, u64>,
}

/// Аргумент: готовая нода или скалярная константа.
enum V {
    I(u64),
    C(f32),
}

impl From<u64> for V {
    fn from(v: u64) -> Self {
        V::I(v)
    }
}

impl From<f32> for V {
    fn from(v: f32) -> Self {
        V::C(v)
    }
}

impl V {
    fn resolve(self, g: &mut Gb) -> u64 {
        match self {
            V::I(i) => i,
            V::C(v) => g.c(v),
        }
    }
}

impl Gb {
    fn new() -> Self {
        Gb {
            nodes: Vec::new(),
            edges: Vec::new(),
            id: 0,
            consts: HashMap::new(),
        }
    }

    fn n(&mut self, kind: SgNodeKind) -> u64 {
        self.id += 1;
        let i = self.id as f32;
        let pos = [
            40.0 + (i * 13.0 % 55.0) * 150.0,
            40.0 + (i * 29.0 % 70.0) * 95.0,
        ];
        self.nodes.push(SgNode::new(self.id, pos, kind));
        self.id
    }

    fn c(&mut self, v: f32) -> u64 {
        if let Some(&id) = self.consts.get(&v.to_bits()) {
            return id;
        }
        let id = self.n(SgNodeKind::ConstantScalar { value: v });
        self.consts.insert(v.to_bits(), id);
        id
    }

    fn e(&mut self, from_node: u64, from_port: u32, to_node: u64, to_port: u32) {
        self.edges.push(SgEdge {
            from_node,
            from_port,
            to_node,
            to_port,
        });
    }

    fn op1(&mut self, kind: SgNodeKind, a: impl Into<V>) -> u64 {
        let a = a.into().resolve(self);
        let id = self.n(kind);
        self.e(a, 0, id, 0);
        id
    }

    fn op2(&mut self, kind: SgNodeKind, a: impl Into<V>, b: impl Into<V>) -> u64 {
        let a = a.into().resolve(self);
        let b = b.into().resolve(self);
        let id = self.n(kind);
        self.e(a, 0, id, 0);
        self.e(b, 0, id, 1);
        id
    }

    fn op3(&mut self, kind: SgNodeKind, a: impl Into<V>, b: impl Into<V>, c: impl Into<V>) -> u64 {
        let a = a.into().resolve(self);
        let b = b.into().resolve(self);
        let c = c.into().resolve(self);
        let id = self.n(kind);
        self.e(a, 0, id, 0);
        self.e(b, 0, id, 1);
        self.e(c, 0, id, 2);
        id
    }

    fn cmp(&mut self, op: SgCmp, a: impl Into<V>, b: impl Into<V>) -> u64 {
        let a = a.into().resolve(self);
        let b = b.into().resolve(self);
        let id = self.n(SgNodeKind::Compare { op });
        self.e(a, 0, id, 0);
        self.e(b, 0, id, 1);
        id
    }

    /// select(a, b, cond): cond true → b.
    fn sel(&mut self, a: impl Into<V>, b: impl Into<V>, cond: impl Into<V>) -> u64 {
        self.op3(SgNodeKind::Select, a, b, cond)
    }

    fn clamp01(&mut self, x: impl Into<V>) -> u64 {
        self.op3(SgNodeKind::Clamp, x, 0.0, 1.0)
    }

    fn vec4(&mut self, x: impl Into<V>, y: impl Into<V>, z: impl Into<V>, w: impl Into<V>) -> u64 {
        let x = x.into().resolve(self);
        let y = y.into().resolve(self);
        let z = z.into().resolve(self);
        let w = w.into().resolve(self);
        let id = self.n(SgNodeKind::CombineVec4);
        self.e(x, 0, id, 0);
        self.e(y, 0, id, 1);
        self.e(z, 0, id, 2);
        self.e(w, 0, id, 3);
        id
    }

    /// Явная проводка (компоненты сплитов, нестандартные порты).
    fn port(&mut self, from_node: u64, from_port: u32, to_node: u64, to_port: u32) {
        self.e(from_node, from_port, to_node, to_port);
    }

    fn assemble(self, name: &str, params: Vec<SgParam>) -> ShaderGraph {
        ShaderGraph {
            version: SG_VERSION,
            kind: SgKind::Compute,
            name: name.into(),
            params,
            consts: Vec::new(),
            nodes: self.nodes,
            edges: self.edges,
            resources: Vec::new(),
            entry: String::new(),
            entry_param_ty: String::new(),
            entry_result_ty: String::new(),
            imports: Vec::new(),
            entry_workgroup: [0; 3],
            entry_args: Vec::new(),
            structs: Vec::new(),
            subgraphs: Vec::new(),
            post_stage: Default::default(),
            render_state: graphon_render::shader_graph::SgRenderState::default(),
            probe: None,
        }
    }
}

const PI_9: f32 = std::f32::consts::PI / 9.0;
const PI_HALF: f32 = std::f32::consts::FRAC_PI_2;

/// Общие для всех срезов выражения пикселя (id нод).
struct Shared {
    dims: u64,
    p_view: u64,
    view_vec: u64,
    noise: u64,
    n_view: u64,
    effect_radius: u64,
    falloff_mul: u64,
    falloff_add: u64,
    t_min: u64,
    dims_m1: u64,
}

/// Один двусторонний сэмпл: горизонт-косинус или касательный предел, если
/// сэмпл за экраном / в небе / вырожден (маски вместо continue).
fn sample(g: &mut Gb, s: &Shared, kf: u64, j: u32, side: f32, direction: u64, low: u64) -> u64 {
    let jf = g.c(j as f32);
    let j3 = g.op2(SgNodeKind::Multiply, jf, 3.0);
    let k_j3 = g.op2(SgNodeKind::Add, kf, j3);
    let sn_scaled = g.op2(SgNodeKind::Multiply, k_j3, 0.618034);
    let sn_sum = g.op2(SgNodeKind::Add, s.noise, sn_scaled);
    let step_noise = g.op1(SgNodeKind::Fract, sn_sum);
    let j_sn = g.op2(SgNodeKind::Add, jf, step_noise);
    let j_sn3 = g.op2(SgNodeKind::Divide, j_sn, 3.0);
    let dist_pow = g.op2(SgNodeKind::Power, j_sn3, 2.0);
    let t_raw = g.op2(SgNodeKind::Multiply, s.effect_radius, dist_pow);
    let t = g.op2(SgNodeKind::Max, t_raw, s.t_min);
    let t_side = g.op2(SgNodeKind::Multiply, t, side);
    let sv = g.op2(SgNodeKind::Multiply, direction, t_side);
    let sv_p = g.op2(SgNodeKind::Add, s.p_view, sv);
    let sample_uv = g.op1(SgNodeKind::ProjectToUv, sv_p);
    let su = g.op1(SgNodeKind::SplitVec2, sample_uv);
    // su сам сплит: x — порт 0, y — порт 1 (второй сплит дал бы
    // vec2f(скаляр) — сплат скаляра).
    let zero = g.c(0.0);
    let one = g.c(1.0);
    let b0 = g.n(SgNodeKind::Compare {
        op: SgCmp::GreaterEqual,
    });
    g.port(su, 0, b0, 0);
    g.port(zero, 0, b0, 1);
    let b1 = g.n(SgNodeKind::Compare {
        op: SgCmp::LessEqual,
    });
    g.port(su, 0, b1, 0);
    g.port(one, 0, b1, 1);
    let b2 = g.n(SgNodeKind::Compare {
        op: SgCmp::GreaterEqual,
    });
    g.port(su, 1, b2, 0);
    g.port(zero, 0, b2, 1);
    let b3 = g.n(SgNodeKind::Compare {
        op: SgCmp::LessEqual,
    });
    g.port(su, 1, b3, 0);
    g.port(one, 0, b3, 1);
    let b01 = g.op2(SgNodeKind::And, b0, b1);
    let b23 = g.op2(SgNodeKind::And, b2, b3);
    let inb = g.op2(SgNodeKind::And, b01, b23);
    let spix_raw = g.op2(SgNodeKind::Multiply, sample_uv, s.dims);
    let spix = g.op3(SgNodeKind::Clamp, spix_raw, 0.0, s.dims_m1);
    let s_depth = g.op1(SgNodeKind::DepthLoad, spix);
    let not_sky = g.cmp(SgCmp::Less, s_depth, 1.0);
    let q_view = g.op2(SgNodeKind::ViewFromDepth, sample_uv, s_depth);
    let delta = g.op2(SgNodeKind::Subtract, q_view, s.p_view);
    let dist = g.op1(SgNodeKind::Length, delta);
    let ok_dist = g.cmp(SgCmp::GreaterEqual, dist, 0.0001);
    let w_scaled = g.op2(SgNodeKind::Multiply, dist, s.falloff_mul);
    let w_shifted = g.op2(SgNodeKind::Add, w_scaled, s.falloff_add);
    let weight = g.clamp01(w_shifted);
    let delta_unit = g.op2(SgNodeKind::Divide, delta, dist);
    let shc = g.op2(SgNodeKind::Dot, delta_unit, s.view_vec);
    let mixed = g.op3(SgNodeKind::Lerp, low, shc, weight);
    let ok1 = g.op2(SgNodeKind::And, inb, not_sky);
    let ok = g.op2(SgNodeKind::And, ok1, ok_dist);
    g.sel(low, mixed, ok)
}

/// Интеграл cos² между горизонтами (iarc, line 27-28 эталона); hsign —
/// знак угла горизонта (h0 = −acos(hc1), h1 = +acos(hc0)).
fn integral(g: &mut Gb, hcos: u64, hsign: f32, cos_norm: u64, n_ang: u64, sin_n: u64) -> u64 {
    let hc_clamped = g.op3(SgNodeKind::Clamp, hcos, -1.0, 1.0);
    let a = g.op1(SgNodeKind::Acos, hc_clamped);
    let h = if hsign < 0.0 {
        g.op2(SgNodeKind::Multiply, a, -1.0)
    } else {
        a
    };
    let two_h = g.op2(SgNodeKind::Multiply, 2.0, h);
    let two_h_sin_n = g.op2(SgNodeKind::Multiply, two_h, sin_n);
    let two_h_n = g.op2(SgNodeKind::Subtract, two_h, n_ang);
    let cos_term = g.op1(SgNodeKind::Cos, two_h_n);
    let cn_ct = g.op2(SgNodeKind::Subtract, cos_norm, cos_term);
    let num = g.op2(SgNodeKind::Add, cn_ct, two_h_sin_n);
    g.op2(SgNodeKind::Divide, num, 4.0)
}

/// Один срез: вклад в видимость (уже с масками вырожденности).
fn slice(g: &mut Gb, s: &Shared, k: u32) -> u64 {
    let kf = g.c(k as f32);
    let k_noise = g.op2(SgNodeKind::Add, kf, s.noise);
    let phi = g.op2(SgNodeKind::Multiply, k_noise, PI_9);
    let cos_phi = g.op1(SgNodeKind::Cos, phi);
    let sin_phi = g.op1(SgNodeKind::Sin, phi);
    let direction = g.op3(SgNodeKind::CombineVec3, cos_phi, sin_phi, 0.0);
    let d_dot_v = g.op2(SgNodeKind::Dot, direction, s.view_vec);
    let v_dd = g.op2(SgNodeKind::Multiply, s.view_vec, d_dot_v);
    let ortho = g.op2(SgNodeKind::Subtract, direction, v_dd);
    let ortho_len = g.op1(SgNodeKind::Length, ortho);
    let ok_ortho = g.cmp(SgCmp::GreaterEqual, ortho_len, 0.00001);
    let ortho_unit = g.op2(SgNodeKind::Divide, ortho, ortho_len);
    let ortho_cross = g.op2(SgNodeKind::Cross, ortho_unit, s.view_vec);
    let axis = g.op1(SgNodeKind::Normalize, ortho_cross);
    let n_dot_axis = g.n(SgNodeKind::Dot);
    g.port(s.n_view, 0, n_dot_axis, 0);
    g.port(axis, 0, n_dot_axis, 1);
    let n_axis = g.op2(SgNodeKind::Multiply, axis, n_dot_axis);
    let norm_proj = g.op2(SgNodeKind::Subtract, s.n_view, n_axis);
    let proj_len = g.op1(SgNodeKind::Length, norm_proj);
    let ok_proj = g.cmp(SgCmp::GreaterEqual, proj_len, 0.0001);
    let o_dot_np = g.n(SgNodeKind::Dot);
    g.port(ortho_unit, 0, o_dot_np, 0);
    g.port(norm_proj, 0, o_dot_np, 1);
    let o_dot_pos = g.cmp(SgCmp::GreaterEqual, o_dot_np, 0.0);
    let sign_norm = g.sel(-1.0, 1.0, o_dot_pos);
    let np_dot_vv = g.n(SgNodeKind::Dot);
    g.port(norm_proj, 0, np_dot_vv, 0);
    g.port(s.view_vec, 0, np_dot_vv, 1);
    let cn_raw = g.op2(SgNodeKind::Divide, np_dot_vv, proj_len);
    let cos_norm = g.clamp01(cn_raw);
    let cn_acos = g.op1(SgNodeKind::Acos, cos_norm);
    let n_ang = g.op2(SgNodeKind::Multiply, sign_norm, cn_acos);
    let sin_n = g.op1(SgNodeKind::Sin, n_ang);
    // Касательные-горизонты: предел «открыто» своей стороны (line 16).
    let n_pi = g.op2(SgNodeKind::Add, n_ang, PI_HALF);
    let low0 = g.op1(SgNodeKind::Cos, n_pi);
    let n_mi = g.op2(SgNodeKind::Subtract, n_ang, PI_HALF);
    let low1 = g.op1(SgNodeKind::Cos, n_mi);
    let fudge = g.op3(SgNodeKind::Lerp, proj_len, 1.0, 0.05);

    // Max-редукция горизонтов по шагам (статические цепочки max).
    let sp0 = sample(g, s, kf, 0, 1.0, direction, low0);
    let sp1 = sample(g, s, kf, 1, 1.0, direction, low0);
    let sp2 = sample(g, s, kf, 2, 1.0, direction, low0);
    let h0a = g.op2(SgNodeKind::Max, sp0, sp1);
    let h0 = g.op2(SgNodeKind::Max, h0a, sp2);
    let sn0 = sample(g, s, kf, 0, -1.0, direction, low1);
    let sn1 = sample(g, s, kf, 1, -1.0, direction, low1);
    let sn2 = sample(g, s, kf, 2, -1.0, direction, low1);
    let h1a = g.op2(SgNodeKind::Max, sn0, sn1);
    let h1 = g.op2(SgNodeKind::Max, h1a, sn2);
    // h0 = −acos(clamp(horizon_cos1)); h1 = +acos(clamp(horizon_cos0)).
    let iarc0 = integral(g, h1, -1.0, cos_norm, n_ang, sin_n);
    let iarc1 = integral(g, h0, 1.0, cos_norm, n_ang, sin_n);
    let ii = g.op2(SgNodeKind::Add, iarc0, iarc1);
    let contrib = g.op2(SgNodeKind::Multiply, fudge, ii);
    // Маски вырожденности (продолжения в эталоне): bool → float через
    // select — f32(bool) не из словаря обратного импорта.
    let masks_bool = g.op2(SgNodeKind::And, ok_ortho, ok_proj);
    let mask_f = g.sel(0.0, 1.0, masks_bool);
    g.op2(SgNodeKind::Multiply, contrib, mask_f)
}

/// Main-интеграл GTAO (порт cs_main из shaders/gtao.wgsl): видимость по
/// углам горизонтов от оси взгляда, развёртка 9×3×2. Радиус и сила —
/// параметры SG8 (radius/strength).
fn gtao_graph() -> ShaderGraph {
    let mut g = Gb::new();
    let pix = g.n(SgNodeKind::PixelCoord);
    let dims = g.n(SgNodeKind::TextureDimensions);
    let pix_h = g.op2(SgNodeKind::Add, pix, 0.5);
    let uv = g.op2(SgNodeKind::Divide, pix_h, dims);
    let depth = g.op1(SgNodeKind::DepthLoad, pix);
    let is_sky = g.cmp(SgCmp::GreaterEqual, depth, 1.0);
    // Приёмник с наддувом к камере (эталон 0.99999) — его читают и сэмплы.
    let vp = g.op2(SgNodeKind::ViewFromDepth, uv, depth);
    let p_view = g.op2(SgNodeKind::Multiply, vp, 0.99999);
    let p_neg = g.op2(SgNodeKind::Multiply, p_view, -1.0);
    let view_vec = g.op1(SgNodeKind::Normalize, p_neg);
    // view_z = max(−p_view.z, 1e−3): z — порт 2 сплита.
    let p_split = g.op1(SgNodeKind::SplitVec3, p_neg);
    let view_z = g.n(SgNodeKind::Max);
    g.port(p_split, 2, view_z, 0);
    let zmin = g.c(0.001);
    g.port(zmin, 0, view_z, 1);
    // Размер пикселя в метрах на дистанции view_z (по X):
    // 2·view_z·tanY·aspect / dims.x.
    let dims_x = g.n(SgNodeKind::SplitVec2);
    g.port(dims, 0, dims_x, 0);
    let fov = g.n(SgNodeKind::FovTan);
    let aspect = g.n(SgNodeKind::CameraAspect);
    let two_z = g.op2(SgNodeKind::Multiply, 2.0, view_z);
    let two_z_fov = g.op2(SgNodeKind::Multiply, two_z, fov);
    let tan_aspect = g.op2(SgNodeKind::Multiply, two_z_fov, aspect);
    let pixel_world = g.op2(SgNodeKind::Divide, tan_aspect, dims_x);
    // Нормаль — порт 0 GBuffer1Load (view-space).
    let gb = g.n(SgNodeKind::Gbuffer1Load);
    g.port(pix, 0, gb, 0);
    let world = g.op2(SgNodeKind::WorldFromDepth, uv, depth);
    let d1 = g.n(SgNodeKind::Dot);
    g.port(world, 0, d1, 0);
    let basis_a = g.n(SgNodeKind::ConstantColor {
        value: [0.9873, 0.1618, 0.5492],
    });
    g.port(basis_a, 0, d1, 1);
    let d2 = g.n(SgNodeKind::Dot);
    g.port(world, 0, d2, 0);
    let basis_b = g.n(SgNodeKind::ConstantColor {
        value: [0.3998, 0.8341, 0.2743],
    });
    g.port(basis_b, 0, d2, 1);
    let noise_xy = g.op2(SgNodeKind::CombineVec2, d1, d2);
    let noise = g.op1(SgNodeKind::Hash12, noise_xy);
    let radius = g.n(SgNodeKind::ParamScalar {
        name: "radius".into(),
    });
    let effect_radius = g.op2(SgNodeKind::Multiply, radius, 1.457);
    let falloff_range = g.op2(SgNodeKind::Multiply, effect_radius, 0.615);
    let falloff_from = g.op2(SgNodeKind::Subtract, effect_radius, falloff_range);
    let falloff_mul = g.op2(SgNodeKind::Divide, -1.0, falloff_range);
    let falloff_frac = g.op2(SgNodeKind::Divide, falloff_from, falloff_range);
    let falloff_add = g.op2(SgNodeKind::Add, falloff_frac, 1.0);
    let t_min = g.op2(SgNodeKind::Multiply, 1.3, pixel_world);
    let pw_max = g.op2(SgNodeKind::Max, pixel_world, 0.00001);
    let ss_radius = g.op2(SgNodeKind::Divide, effect_radius, pw_max);
    let dims_m1 = g.op2(SgNodeKind::Subtract, dims, 1.0);
    let strength = g.n(SgNodeKind::ParamScalar {
        name: "strength".into(),
    });

    let s = Shared {
        dims,
        p_view,
        view_vec,
        noise,
        n_view: gb,
        effect_radius,
        falloff_mul,
        falloff_add,
        t_min,
        dims_m1,
    };

    let mut visibility: Option<u64> = None;
    for k in 0..9 {
        let contrib = slice(&mut g, &s, k);
        visibility = Some(match visibility {
            None => contrib,
            Some(acc) => g.op2(SgNodeKind::Add, acc, contrib),
        });
    }
    let vis = visibility.unwrap();

    // Финал: нормировка, игровое усиление, фейд дальнего поля, степень.
    let v_norm = g.op2(SgNodeKind::Divide, vis, 9.0);
    let v0 = g.clamp01(v_norm);
    let v0_inv = g.op1(SgNodeKind::OneMinus, v0);
    let v0_str = g.op2(SgNodeKind::Multiply, v0_inv, strength);
    let v0_clamped = g.clamp01(v0_str);
    let v1 = g.op1(SgNodeKind::OneMinus, v0_clamped);
    let fade_raw = g.op2(SgNodeKind::Subtract, 10.0, ss_radius);
    let fade_div = g.op2(SgNodeKind::Divide, fade_raw, 100.0);
    let fade_clamped = g.clamp01(fade_div);
    let fade = g.op2(SgNodeKind::Multiply, fade_clamped, 0.5);
    let v2_sum = g.op2(SgNodeKind::Add, v1, fade);
    let v2 = g.clamp01(v2_sum);
    let v2_pow = g.op2(SgNodeKind::Power, v2, 2.2);
    let v3 = g.op2(SgNodeKind::Max, v2_pow, 0.03);
    let shaded = g.vec4(v3, v3, v3, 1.0);
    let sky = g.vec4(1.0, 1.0, 1.0, 1.0);
    let out = g.sel(shaded, sky, is_sky);
    let output = g.n(SgNodeKind::ComputeOutput);
    g.port(out, 0, output, 0);

    g.assemble(
        "GTAO main (порт shaders/gtao.wgsl, SG15d)",
        vec![
            SgParam {
                name: "radius".into(),
                default: SgParamValue::Scalar(0.5),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
            SgParam {
                name: "strength".into(),
                default: SgParamValue::Scalar(4.0),
                is_static: false,
                range: None,
                exposed: true,
                options: None,
                desc: None,
                sampler: None,

                count: None,
                array_defaults: Vec::new(),
            },
        ],
    )
}

/// Edge-aware 3×3 денойз (порт denoise_core): веса граней из глубины,
/// диагонали приглушены, центр держит beta (параметр).
fn gtao_denoise(name: &str, beta_default: f32) -> ShaderGraph {
    let mut g = Gb::new();
    let pix = g.n(SgNodeKind::PixelCoord);
    let z_load = g.op1(SgNodeKind::DepthLoad, pix);
    let z_c = g.op1(SgNodeKind::LinearDepth, z_load);
    let center_v = g.op1(SgNodeKind::ChainLoad, pix);
    let center_r = g.n(SgNodeKind::SplitVec4);
    g.port(center_v, 0, center_r, 0);
    let beta = g.n(SgNodeKind::ParamScalar {
        name: "beta".into(),
    });

    let offsets: [(f32, f32); 8] = [
        (-1.0, -1.0),
        (0.0, -1.0),
        (1.0, -1.0),
        (-1.0, 0.0),
        (1.0, 0.0),
        (-1.0, 1.0),
        (0.0, 1.0),
        (1.0, 1.0),
    ];
    let mut sum: Option<u64> = None;
    let mut wsum: Option<u64> = None;
    for (dx, dy) in offsets {
        let off = g.n(SgNodeKind::ConstantVec2 { value: [dx, dy] });
        let npix = g.op2(SgNodeKind::Add, pix, off);
        let ao_v = g.op1(SgNodeKind::ChainLoad, npix);
        let ao_r = g.n(SgNodeKind::SplitVec4);
        g.port(ao_v, 0, ao_r, 0);
        let zn_load = g.op1(SgNodeKind::DepthLoad, npix);
        let zn = g.op1(SgNodeKind::LinearDepth, zn_load);
        let dz_raw = g.op2(SgNodeKind::Subtract, zn, z_c);
        let dz = g.op1(SgNodeKind::Abs, dz_raw);
        let zc_max = g.op2(SgNodeKind::Max, z_c, 0.001);
        let dz_rel = g.op2(SgNodeKind::Divide, dz, zc_max);
        let dz_norm = g.op2(SgNodeKind::Divide, dz_rel, 0.025);
        let edge_raw = g.op2(SgNodeKind::Subtract, 1.25, dz_norm);
        let edge = g.clamp01(edge_raw);
        let diag = g.c(if dx != 0.0 && dy != 0.0 {
            0.5 * 0.85
        } else {
            1.0
        });
        let w = g.op2(SgNodeKind::Multiply, diag, edge);
        let wao = g.op2(SgNodeKind::Multiply, w, ao_r);
        sum = Some(match sum {
            None => wao,
            Some(acc) => g.op2(SgNodeKind::Add, acc, wao),
        });
        wsum = Some(match wsum {
            None => w,
            Some(acc) => g.op2(SgNodeKind::Add, acc, w),
        });
    }
    let beta_center = g.op2(SgNodeKind::Multiply, beta, center_r);
    let sum_all = g.op2(SgNodeKind::Add, sum.unwrap(), beta_center);
    let wsum_all = g.op2(SgNodeKind::Add, wsum.unwrap(), beta);
    let wsum_max = g.op2(SgNodeKind::Max, wsum_all, 0.0001);
    let ao = g.op2(SgNodeKind::Divide, sum_all, wsum_max);
    let out = g.vec4(ao, ao, ao, 1.0);
    let output = g.n(SgNodeKind::ComputeOutput);
    g.port(out, 0, output, 0);
    g.assemble(
        name,
        vec![SgParam {
            name: "beta".into(),
            default: SgParamValue::Scalar(beta_default),
            is_static: false,
            range: None,
            exposed: true,
            options: None,
            desc: None,
            sampler: None,

            count: None,
            array_defaults: Vec::new(),
        }],
    )
}

fn main() {
    let dir = std::path::Path::new("assets/shader_graphs");
    std::fs::create_dir_all(dir).expect("создание каталога ассетов");
    let demos = [
        ("gtao_graph.gsg", gtao_graph()),
        (
            "gtao_denoise_a.gsg",
            gtao_denoise("GTAO денойз (промежуточный, beta/5)", 1.2 / 5.0),
        ),
        (
            "gtao_denoise_b.gsg",
            gtao_denoise("GTAO денойз (финальный)", 1.2),
        ),
    ];
    for (name, graph) in &demos {
        let text = graph.to_gsg_string().expect("сериализация");
        std::fs::write(dir.join(name), &text).expect("запись");
        println!("{}: {} байт, {} нод", name, text.len(), graph.nodes.len());
    }
}
