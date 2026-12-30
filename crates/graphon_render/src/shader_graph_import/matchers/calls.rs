//! Вызовы функций: SampleNormal (normalize), select, any/all, ноды-
//! параметры (sg_param_x/rgb), унарные полиморфные/типизированные по
//! таблицам, бинарные/тернарные по таблицам портов, точечные огни,
//! вызовы .gsf (sg_fn_*/fn_defs), слой материала.
use super::*;

/// Скелет выражения луча пробы экрана (SG52): dir должен совпадать с
/// эмиссией кодогена бит-в-бит — `normalize((frame.view * vec4f(
/// dielectric_refract(unit_rd, N, (1.0 / ior)), 0.0)).xyz)` для преломления
/// и `…reflect(unit_rd, N)…` для отражения. Возвращает (режим, нормаль,
/// значение ior-порта). Нормаль — ребро (Ref) или дефолт `geom_n` (Raw;
/// порт на дефолте). eta — `(1.0 / ior)` (порт на дефолте)
/// или `(1.0 / <литерал>)` (export-режим инлайнит константную ноду —
/// восстанавливаем её, значение не теряется). Настройки пробы SG50 не
/// восстанавливаются.
fn probe_dir_shape(dir: &Rhs) -> Option<(crate::shader_graph::SgProbeMode, ProbeNormal, PortVal)> {
    let Rhs::Call(name, args) = dir else {
        return None;
    };
    if name != "normalize" || args.len() != 1 {
        return None;
    }
    let Rhs::Comp(inner, comp) = &args[0] else {
        return None;
    };
    if comp != "xyz" {
        return None;
    }
    let Rhs::Bin(op, view, ctor) = &**inner else {
        return None;
    };
    if op != "*" || view.render() != "frame.view" {
        return None;
    }
    let Rhs::Ctor(cn, ca) = &**ctor else {
        return None;
    };
    if cn != "vec4f" || ca.len() != 2 || ca[1].render() != "0.0" {
        return None;
    }
    let Rhs::Call(fn_name, fa) = &ca[0] else {
        return None;
    };
    match (fn_name.as_str(), fa.as_slice()) {
        ("glass_refract", [a, n, ior, side]) => {
            if a.render() != "unit_rd" || side.render() != "exiting" {
                return None;
            }
            Some((
                crate::shader_graph::SgProbeMode::Refract,
                probe_normal(n)?,
                probe_ior_value(ior)?,
            ))
        }
        ("dielectric_refract", [a, n, eta]) => {
            if a.render() != "unit_rd" {
                return None;
            }
            let normal = probe_normal(n)?;
            let ior = probe_ior(eta)?;
            Some((crate::shader_graph::SgProbeMode::Refract, normal, ior))
        }
        ("reflect", [a, n]) => {
            if a.render() != "unit_rd" {
                return None;
            }
            let normal = probe_normal(n)?;
            // ior у Reflect-режима не читается — порт остаётся на дефолте.
            Some((
                crate::shader_graph::SgProbeMode::Reflect,
                normal,
                PortVal::Free,
            ))
        }
        _ => None,
    }
}

/// Нормаль луча пробы: sg-ссылка (подключённый порт) или дефолт `geom_n`.
enum ProbeNormal {
    Ref(u64, u32),
    Default,
}

fn probe_normal(n: &Rhs) -> Option<ProbeNormal> {
    match n {
        Rhs::Ref(nn, np) => Some(ProbeNormal::Ref(*nn, *np)),
        Rhs::Raw(s) if s == "geom_n" => Some(ProbeNormal::Default),
        _ => None,
    }
}

/// eta преломления: `(1.0 / ior)` (порт на дефолте) или `(1.0 / <литерал>)`.
fn probe_ior_value(ior: &Rhs) -> Option<PortVal> {
    match ior {
        Rhs::Raw(s) if s == "ior" => Some(PortVal::Free),
        Rhs::Lit(v) => Some(PortVal::ConstScalar(v.parse().ok()?)),
        Rhs::Ref(n, p) => Some(PortVal::Edge(*n, *p)),
        _ => None,
    }
}

fn probe_ior(eta: &Rhs) -> Option<PortVal> {
    let Rhs::Bin(iop, il, ir) = eta else {
        return None;
    };
    if iop != "/" || il.render() != "1.0" {
        return None;
    }
    probe_ior_value(ir)
}

/// Плоский мировой луч фолбэка color-строки: `dielectric_refract(unit_rd,
/// N, (1.0 / ior))` или `reflect(unit_rd, N)` (без view-обёртки). Нормаль
/// сверяется по форме (Ref или дефолт geom_n), но в граф не идёт — ребро
/// несёт uv-строка.
fn probe_world_dir_shape(dir: &Rhs) -> Option<crate::shader_graph::SgProbeMode> {
    let Rhs::Call(name, fa) = dir else {
        return None;
    };
    match (name.as_str(), fa.as_slice()) {
        ("glass_refract", [a, n, ior, side]) => {
            if a.render() != "unit_rd" || side.render() != "exiting" {
                return None;
            }
            probe_normal(n)?;
            probe_ior_value(ior)?;
            Some(crate::shader_graph::SgProbeMode::Refract)
        }
        ("dielectric_refract", [a, n, eta]) => {
            if a.render() != "unit_rd" {
                return None;
            }
            probe_normal(n)?;
            probe_ior(eta)?;
            Some(crate::shader_graph::SgProbeMode::Refract)
        }
        ("reflect", [a, n]) => {
            if a.render() != "unit_rd" {
                return None;
            }
            probe_normal(n)?;
            Some(crate::shader_graph::SgProbeMode::Reflect)
        }
        _ => None,
    }
}

/// Матчер строк пробы экрана (SG52) — вызывается ДО extract_calls_inner:
/// эмиссия содержит normalize/reflect, которые иначе разобрались бы на
/// отдельные ноды. Две формы:
///   uv:    `let sgN_1 = screen_probe(p_view, <dir>);`
///   color: `let sgN_0 = select(textureSampleLevel(scene_color,
///          linear_sampler, sgN_1, <lod>).rgb, miss_radiance(<dir>),
///          sgN_1.x < 0.0);`
/// LOD — литерал `0.0` (прежняя форма, дефолтный roughness) либо выражение
/// `clamp(R, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u)` — вход
/// roughness подключён (размытие проб). R — sg-ссылка или литерал
/// (bind_slot), roughness-порт (индекс 2) ноды дополняется/патчится.
pub(crate) fn match_probe_let(
    im: &mut BlockParse,
    r: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    // uv-строка: создаёт ноду с ребром нормали.
    if let Rhs::Call(name, args) = r {
        if name == "screen_probe" && args.len() == 2 && args[0].render() == "p_view" {
            let Some((mode, normal, ior)) = probe_dir_shape(&args[1]) else {
                return im.err(format!(
                    "screen_probe: луч не из эмиссии кодогена: {}",
                    args[1].render()
                ));
            };
            let normal = match normal {
                ProbeNormal::Ref(nn, np) => {
                    let (n, p) = im.resolve(nn, np);
                    PortVal::Edge(n, p)
                }
                ProbeNormal::Default => PortVal::Free,
            };
            let ior = match ior {
                PortVal::Edge(n, p) => {
                    let (n, p) = im.resolve(n, p);
                    PortVal::Edge(n, p)
                }
                other => other,
            };
            return Ok(Some(Matched {
                kind: SgNodeKind::ScreenProbe { mode },
                in_ports: vec![normal, ior],
                out_port: 1,
                out_ty: (false, 2),
            }));
        }
    }
    if let Rhs::Call(name, args) = r {
        let port = match (name.as_str(), args.as_slice()) {
            ("glass_probe_hit", [Rhs::Ref(id, 1)]) => Some((*id, 2)),
            ("glass_probe_distance", [Rhs::Ref(id, 1), pos]) if pos.render() == "p_view" => {
                Some((*id, 3))
            }
            _ => None,
        };
        if let Some((id, out_port)) = port {
            if let Some((_, kind @ SgNodeKind::ScreenProbe { .. }, _)) =
                im.nodes.iter().find(|(nid, _, _)| *nid == id)
            {
                return Ok(Some(Matched {
                    kind: kind.clone(),
                    in_ports: Vec::new(),
                    out_port,
                    out_ty: (false, 1),
                }));
            }
            return im.err("screen probe result without probe");
        }
    }
    // color-строка: второй порт той же ноды (входы игнорируются мержем).
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    if name != "select" || args.len() != 3 {
        return Ok(None);
    }
    let Rhs::Comp(s0, s0c) = &args[0] else {
        return Ok(None);
    };
    let Rhs::Call(sn, sa) = &**s0 else {
        return Ok(None);
    };
    if s0c != "rgb" || sn != "textureSampleLevel" || sa.len() != 4 {
        return Ok(None);
    }
    if sa[0].render() != "scene_color" || sa[1].render() != "linear_sampler" {
        return Ok(None);
    }
    // LOD-аргумент: 0.0 — прежняя форма; clamp-выражение — roughness-вход.
    let rough = match probe_lod_shape(&sa[3]) {
        ProbeLod::Zero => None,
        ProbeLod::Rough(term) => Some(term),
        ProbeLod::NotLod => return Ok(None),
    };
    let Rhs::Ref(un, up) = &sa[2] else {
        return Ok(None);
    };
    if *up != 1 {
        return Ok(None);
    }
    let Rhs::Call(mn, ma) = &args[1] else {
        return Ok(None);
    };
    if !matches!(mn.as_str(), "miss_radiance" | "miss_refract_radiance") || ma.len() != 1 {
        return Ok(None);
    }
    let Some(mode) = probe_world_dir_shape(&ma[0]) else {
        return Ok(None);
    };
    let Rhs::Bin(cop, cl, cr) = &args[2] else {
        return Ok(None);
    };
    let Rhs::Comp(cd, cdc) = &**cl else {
        return Ok(None);
    };
    if cop != "<" || cdc != "x" || cd.render() != format!("sg{un}_1") || cr.render() != "0.0" {
        return Ok(None);
    }
    // Roughness-вход (порт 2) читается из LOD-аргумента: патчим ноду,
    // созданную uv-строкой (или создаём с дефолтными normal/ior — голая
    // color-строка рукописного WGSL, как и раньше, принимается).
    if let Some(term) = rough {
        let slot = im.bind_slot(&term, "0.0", false)?;
        if let Some(node) = im.nodes.iter_mut().find(|(nid, _, _)| *nid == *un) {
            node.2.resize(3, PortVal::Free);
            node.2[2] = slot;
        } else {
            im.nodes.push((
                *un,
                SgNodeKind::ScreenProbe { mode },
                vec![PortVal::Free, PortVal::Free, slot],
            ));
        }
    }
    Ok(Some(Matched {
        kind: SgNodeKind::ScreenProbe { mode },
        in_ports: Vec::new(),
        out_port: 0,
        out_ty: (false, 3),
    }))
}

enum ProbeLod {
    /// Литерал `0.0` — прежняя чёткая форма.
    Zero,
    /// `clamp(R, 0.0, 1.0) * f32(textureNumLevels(scene_color) - 1u)` —
    /// терм R верхнеуровневым выражением (bind_slot разбирает ссылку/
    /// литерал; дефолт совпал бы с Zero-формой и сюда не доходит).
    Rough(Rhs),
    /// Не форма пробы — матчер отказывается (диспетчер идёт дальше).
    NotLod,
}

fn probe_lod_shape(r: &Rhs) -> ProbeLod {
    probe_lod_shape_tex(r, "scene_color")
}

/// LOD-форма для заданной текстуры: `clamp(R, 0.0, 1.0) *
/// f32(textureNumLevels({tex}) - 1u)` — общий вид ScreenProbe (scene_color)
/// и «Планарного отражения» (planar_reflect_tex, Э5).
fn probe_lod_shape_tex(r: &Rhs, tex: &str) -> ProbeLod {
    if r.render() == "0.0" {
        return ProbeLod::Zero;
    }
    let Rhs::Bin(op, l, rr) = r else {
        return ProbeLod::NotLod;
    };
    if op != "*" {
        return ProbeLod::NotLod;
    }
    let Rhs::Call(cn, ca) = &**l else {
        return ProbeLod::NotLod;
    };
    if cn != "clamp" || ca.len() != 3 || ca[1].render() != "0.0" || ca[2].render() != "1.0" {
        return ProbeLod::NotLod;
    }
    // Правая половина: `f32(textureNumLevels({tex}) - 1u)` — строго
    // структурно (render() добавил бы свои скобки биномам).
    let Rhs::Call(fn2, fa2) = &**rr else {
        return ProbeLod::NotLod;
    };
    if fn2 != "f32" || fa2.len() != 1 {
        return ProbeLod::NotLod;
    }
    let Rhs::Bin(mop, ml, mr) = &fa2[0] else {
        return ProbeLod::NotLod;
    };
    if mop != "-" || ml.render() != format!("textureNumLevels({tex})") || mr.render() != "1u" {
        return ProbeLod::NotLod;
    }
    ProbeLod::Rough(ca[0].clone())
}

/// Лhs промежуточной строки планар-эмиссии (Этап 5): `sg{id}_{p|uv|ok}`.
/// Финальная строка (`sgN_0`) — обычная sg-ссылка, здесь не участвует.
/// Нужен parse_block'у: такие lhs не финалы и не sg-ссылки.
pub(crate) fn planar_prelude_lhs(lhs: &str) -> bool {
    let Some(rest) = lhs.strip_prefix("sg") else {
        return false;
    };
    let id_s = ["_p", "_uv", "_ok"]
        .iter()
        .find_map(|s| rest.strip_suffix(s));
    matches!(id_s, Some(d) if !d.is_empty() && d.chars().all(|c| c.is_ascii_digit()))
}

/// Матчер ноды «Планарное отражение» (Этап 5 плана отражений; Этап 9
/// доработки — вход «Смещение» искажает uv, выход «Вес» для микса с
/// фолбэком) — вызывается из parse_let ДО parse_sg_ref: промежуточные let'ы
/// эмиссии (`sgN_p`, `sgN_uv`, `sgN_ok`, `sgN_1`) не являются sg-ссылками,
/// а финальная `sgN_0 = select(...)` распалась бы на бином/сэмпл/вызовы.
/// Форма строк фиксирована кодогеном (codegen::planar_lines):
///   p:   `let sgN_p = planar_params.view_proj * vec4f(in.world, 1.0);`
///   uv:  `let sgN_uv = sgN_p.xy / sgN_p.w * vec2f(0.5) + vec2f(0.5) + {offset};`
///   ok:  `let sgN_ok = planar_params.enabled > 0.5 && sgN_p.w > 0.0 &&
///         all(sgN_uv >= vec2f(0.0)) && all(sgN_uv <= vec2f(1.0));`
///   w:   `let sgN_1 = select(0.0, 1.0, sgN_ok);`
///   out: `let sgN_0 = select(vec3f(0.0),
///         textureSampleLevel(planar_reflect_tex, material_sampler,
///         sgN_uv, 0.0).rgb, sgN_ok);`
/// Строки идут подряд (p → uv → ok → w → out); на out-строке нода встаёт
/// в граф. Старая форма без `+ {offset}` и без строки w принимается
/// (обратная совместимость графов Этапа 5). Возвращает Ok(false), если lhs
/// не из эмиссии (диспетчер идёт дальше).
pub(crate) fn match_planar_let(
    im: &mut BlockParse,
    lhs: &str,
    r: &Rhs,
) -> Result<bool, SgImportError> {
    let Some(rest) = lhs.strip_prefix("sg") else {
        return Ok(false);
    };
    // Суффикс = стадия прелюдии; «_0» — финальная строка (нода), «_1» —
    // вес (Этап 9). Порядок важен: «_ok» раньше «_1»/«_0» не конфликтует
    // (суффиксы разные), но «_p» проверяем до «_0»/«_1» — идентификаторы
    // цифровые.
    let (id_s, stage) = if let Some(d) = rest.strip_suffix("_p") {
        (d, 0u8)
    } else if let Some(d) = rest.strip_suffix("_uv") {
        (d, 1u8)
    } else if let Some(d) = rest.strip_suffix("_ok") {
        (d, 2u8)
    } else if let Some(d) = rest.strip_suffix("_1") {
        // Вес — только в контексте начатой планар-эмиссии (иначе sgN_1 —
        // чужой выход ноды, дальше по диспетчеру).
        match im.pending_planar.get(&d.parse().unwrap_or(u64::MAX)) {
            Some(4) => (d, 4u8),
            _ => return Ok(false),
        }
    } else if let Some(d) = rest.strip_suffix("_0") {
        (d, 3u8)
    } else {
        return Ok(false);
    };
    if id_s.is_empty() || !id_s.chars().all(|c| c.is_ascii_digit()) {
        return Ok(false);
    }
    let id: u64 = id_s.parse().unwrap();
    let expected = if stage == 3 {
        // Финал без прелюдии — чужой sgN_0, не наш случай.
        match im.pending_planar.get(&id) {
            Some(s) if *s == 3 => 3,
            _ => return Ok(false),
        }
    } else {
        // Прелюдия идёт подряд (p → uv → ok → w); повтор той же стадии —
        // битая эмиссия, сверка формы ниже даст ошибку с текстом.
        stage
    };
    if let Err(why) = match expected {
        0 => planar_shape_p(r)
            .then_some(())
            .ok_or_else(|| "форма p".to_string()),
        1 => planar_shape_uv(id, r)
            .then_some(())
            .ok_or_else(|| "форма uv".to_string()),
        2 => planar_shape_ok(id, r),
        4 => planar_shape_weight(id, r)
            .then_some(())
            .ok_or_else(|| "форма веса".to_string()),
        _ => planar_shape_final(id, r)
            .then_some(())
            .ok_or_else(|| "форма select".to_string()),
    } {
        return im.err(format!(
            "планар-эмиссия: «{lhs} = {}» не совпала с формой стадии {expected}: {why}",
            r.render()
        ));
    }
    // Этап 9: вход «Смещение» читается из uv-строки — sg-ссылка даёт ребро,
    // vec2f-литерал — ConstVec2, дефолт/старое выражение — Free.
    if expected == 1 {
        let slot = match planar_offset_term(id, r) {
            Some(term) => im.bind_slot(term, "vec2f(0.0)", false)?,
            None => crate::shader_graph_import::PortVal::Free,
        };
        im.pending_planar_offset.insert(id, slot);
    }
    if expected == 3 {
        im.pending_planar.remove(&id);
        let mut ports = im
            .pending_planar_offset
            .remove(&id)
            .map(|p| vec![p])
            .unwrap_or_default();
        // Э5: roughness-вход (порт 1) читается из LOD-аргумента финальной
        // строки. Порты вектором по индексу: rough без offset требует
        // Free-заглушку на месте offset (иначе ребро встанет не в тот порт).
        if let Some(term) = planar_rough_term(id, r) {
            if ports.is_empty() {
                ports.push(crate::shader_graph_import::PortVal::Free);
            }
            ports.push(im.bind_slot(&term, "0.0", false)?);
        }
        im.outs.insert((id, 0), (false, 3));
        // Этап 9: выход «Вес» (индекс 1) эмитится перед финалом.
        im.outs.insert((id, 1), (false, 3));
        im.nodes.push((id, SgNodeKind::PlanarReflection, ports));
    } else if expected == 4 {
        im.pending_planar.insert(id, 3);
    } else {
        im.pending_planar.insert(id, expected + 1);
    }
    Ok(true)
}

pub(crate) fn raw_is(r: &Rhs, path: &str) -> bool {
    flatten_raw(r).as_deref() == Some(path)
}

/// p: `planar_params.view_proj * vec4f(in.world, 1.0)`.
fn planar_shape_p(r: &Rhs) -> bool {
    let Rhs::Bin(op, l, rr) = r else {
        return false;
    };
    op == "*"
        && (raw_is(l, "planar_params.view_proj") || l.render() == "sg_planar_vp(object)")
        && matches!(&**rr, Rhs::Ctor(name, args) if name == "vec4f"
            && args.len() == 2
            && raw_is(&args[0], "in.world")
            && args[1].render() == "1.0")
}

/// uv (Этап 5): `sgN_p.xy / sgN_p.w * vec2f(0.5) + vec2f(0.5)`.
/// uv (Этап 9 доработки): то же плюс `+ {offset}` — смещение волн;
/// слагаемое произвольной формы (выход подключённого узла графа).
fn planar_shape_uv(id: u64, r: &Rhs) -> bool {
    let Rhs::Bin(op, l, _rr) = r else {
        return false;
    };
    if op != "+" {
        return false;
    }
    // Этап 9: базовая форма в левой части, справа — offset.
    if planar_shape_uv_base(id, l) {
        return true;
    }
    // Этап 5: старая форма без смещения (обратная совместимость).
    planar_shape_uv_base(id, r)
}

/// Третье слагаемое uv (Этап 9): `base + {offset}` — смещение волн.
/// None — старая форма без смещения (обратная совместимость).
fn planar_offset_term<'a>(id: u64, r: &'a Rhs) -> Option<&'a Rhs> {
    let Rhs::Bin(op, l, rr) = r else {
        return None;
    };
    if op != "+" {
        return None;
    }
    planar_shape_uv_base(id, l).then_some(&**rr)
}

/// Базовая форма uv: `sgN_p.xy / sgN_p.w * vec2f(0.5) + vec2f(0.5)`.
fn planar_shape_uv_base(id: u64, r: &Rhs) -> bool {
    let half = |r: &Rhs| {
        matches!(r, Rhs::Ctor(name, args) if name == "vec2f"
            && args.len() == 1 && args[0].render() == "0.5")
    };
    let Rhs::Bin(op, l, rr) = r else {
        return false;
    };
    if op != "+" || !half(rr) {
        return false;
    }
    // Current top-left viewport convention; also recognize older exports,
    // whose texture-space conversion used a positive scale on both axes.
    let scale = |r: &Rhs| {
        half(r)
            || matches!(r, Rhs::Ctor(name, args) if name == "vec2f"
            && args.len() == 2 && args[0].render() == "0.5" && args[1].render() == "-0.5")
    };
    let div = format!("sg{id}_p.xy");
    let div_w = format!("sg{id}_p.w");
    matches!(&**l, Rhs::Bin(op2, l2, r2) if op2 == "*" && scale(r2)
        && matches!(&**l2, Rhs::Bin(op3, l3, r3) if op3 == "/"
            && raw_is(l3, &div) && raw_is(r3, &div_w)))
}

/// w (Этап 9 доработки — выход «Вес»): `select(0.0, 1.0, sgN_ok)`.
fn planar_shape_weight(id: u64, r: &Rhs) -> bool {
    let Rhs::Call(name, args) = r else {
        return false;
    };
    name == "select"
        && args.len() == 3
        && args[0].render() == "0.0"
        && args[1].render() == "1.0"
        && raw_is(&args[2], &format!("sg{id}_ok"))
}

/// ok: `planar_params.enabled > 0.5 && sgN_p.w > 0.0 &&
///     all(sgN_uv >= vec2f(0.0)) && all(sgN_uv <= vec2f(1.0))`.
fn planar_shape_ok(id: u64, r: &Rhs) -> Result<(), String> {
    // Цепочка && лево-ассоциативна — собираем условия с конца; хвост —
    // само первое условие (сравнение, не &&).
    let mut conds = Vec::new();
    let mut cur = r;
    while let Rhs::Bin(op, l, rr) = cur {
        if op != "&&" {
            break;
        }
        conds.push(&**rr);
        cur = l;
    }
    conds.push(cur);
    conds.reverse();
    if conds.len() != 4 {
        return Err(format!("условий {}, ожидалось 4", conds.len()));
    }
    let uv = format!("sg{id}_uv");
    let p_w = format!("sg{id}_p.w");
    let cmp_lit = |r: &Rhs, path: &str, op: &str, lit: &str| matches!(r, Rhs::Bin(o, l, rr) if o == op && raw_is(l, path) && rr.render() == lit);
    let all_cmp = |r: &Rhs, path: &str, op: &str, lit: &str| {
        matches!(r, Rhs::Call(name, args) if name == "all" && args.len() == 1
            && matches!(&args[0], Rhs::Bin(o, l, rr) if o == op
                && raw_is(l, path)
                && matches!(&**rr, Rhs::Ctor(cn, ca) if cn == "vec2f"
                    && ca.len() == 1 && ca[0].render() == lit)))
    };
    let checks: [(bool, &str); 4] = [
        (
            cmp_lit(conds[0], "planar_params.enabled", ">", "0.5")
                || matches!(conds[0], Rhs::Bin(op,l,r) if op == ">" && matches!(l.render().as_str(), "sg_planar_enabled(object)" | "sg_planar_receiver_enabled(object, in.world)") && r.render() == "0.5"),
            "enabled > 0.5",
        ),
        (cmp_lit(conds[1], &p_w, ">", "0.0"), "p.w > 0.0"),
        (all_cmp(conds[2], &uv, ">=", "0.0"), "uv >= 0"),
        (all_cmp(conds[3], &uv, "<=", "1.0"), "uv <= 1"),
    ];
    for (ok, what) in checks {
        if !ok {
            return Err(format!(
                "условие «{what}»: фактически {}",
                conds[checks.iter().position(|(b, _)| !b).unwrap_or(0)].render()
            ));
        }
    }
    Ok(())
}

/// out: `select(vec3f(0.0), textureSampleLevel(planar_reflect_tex,
/// material_sampler, sgN_uv, 0.0).rgb, sgN_ok)`.
fn planar_shape_final(id: u64, r: &Rhs) -> bool {
    let Rhs::Call(name, args) = r else {
        return false;
    };
    if name != "select" || args.len() != 3 {
        return false;
    }
    if !matches!(&args[0], Rhs::Ctor(name, a) if name == "vec3f"
        && a.len() == 1 && a[0].render() == "0.0")
    {
        return false;
    }
    let Rhs::Comp(sample, comp) = &args[1] else {
        return false;
    };
    if comp != "rgb" {
        return false;
    }
    let Rhs::Call(sn, sa) = &**sample else {
        return false;
    };
    let uv = format!("sg{id}_uv");
    if sn == "sg_planar_sample" {
        return sa.len() == 3 && raw_is(&sa[0], "object") && raw_is(&sa[1], &uv);
    }
    if sn != "textureSampleLevel"
        || sa.len() != 4
        || !raw_is(&sa[0], "planar_reflect_tex")
        || !raw_is(&sa[1], "material_sampler")
        || !raw_is(&sa[2], &uv)
    {
        return false;
    }
    // LOD (Э5): 0.0 — прежняя чёткая форма; clamp-выражение —
    // roughness-вход (мип-цепочка зеркала).
    !matches!(planar_lod_shape(&sa[3]), ProbeLod::NotLod)
}

/// LOD-аргумент финальной строки планар-эмиссии (Э5) — общая форма пробы
/// с текстурой planar_reflect_tex.
fn planar_lod_shape(r: &Rhs) -> ProbeLod {
    probe_lod_shape_tex(r, "planar_reflect_tex")
}

/// Roughness-терм из финальной строки (None — прежняя форма LOD 0.0).
fn planar_rough_term(id: u64, r: &Rhs) -> Option<Rhs> {
    let Rhs::Call(name, args) = r else {
        return None;
    };
    if name != "select" || args.len() != 3 {
        return None;
    }
    let Rhs::Comp(sample, comp) = &args[1] else {
        return None;
    };
    if comp != "rgb" {
        return None;
    }
    let Rhs::Call(sn, sa) = &**sample else {
        return None;
    };
    let uv = format!("sg{id}_uv");
    if sn == "sg_planar_sample" && sa.len() == 3 && raw_is(&sa[0], "object") && raw_is(&sa[1], &uv) {
        return (sa[2].render() != "0.0").then(|| sa[2].clone());
    }
    if sn != "textureSampleLevel" || sa.len() != 4 || !raw_is(&sa[2], &uv) {
        return None;
    }
    match planar_lod_shape(&sa[3]) {
        ProbeLod::Rough(term) => Some(term),
        _ => None,
    }
}

pub(crate) fn match_call(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    if name == "sg_material_normal" {
        if let Some(m) = match_sample_normal(im, r)? {
            return Ok(Some(m));
        }
    }
    let glass = match (name.as_str(), args.as_slice()) {
        ("glass_dielectric_fresnel", [rd, _, _, side])
            if rd.render() == "unit_rd" && side.render() == "exiting" =>
        {
            Some((SgNodeKind::GlassFresnel, &args[1..3]))
        }
        ("glass_safe_scene_uv", [_, frag]) if frag.render() == "in.pos" => {
            Some((SgNodeKind::DepthSafeScreenUv, &args[..1]))
        }
        ("glass_transmittance", [_, _, _, _, pos, side])
            if pos.render() == "p_view" && side.render() == "exiting" =>
        {
            match args[3].render().as_str() {
                "0.0" => Some((SgNodeKind::GlassTransmission, &args[..3])),
                "1.0" => Some((SgNodeKind::GlassCameraTransmittance, &args[..3])),
                "2.0" => Some((SgNodeKind::GlassReflectionTransmittance, &args[..3])),
                _ => Some((SgNodeKind::GlassTransmittance, &args[..4])),
            }
        }
        ("glass_entering", [side]) if side.render() == "exiting" => {
            Some((SgNodeKind::GlassEntering, &args[..0]))
        }
        _ => None,
    };
    if let Some((kind, explicit_args)) = glass {
        let in_ports = explicit_args
            .iter()
            .zip(kind.inputs())
            .map(|(arg, port)| im.bind_slot(arg, &port.default, port.ty.is_bool()))
            .collect::<Result<Vec<_>, _>>()?;
        let out_ty = fixed_out(&kind);
        return Ok(Some(Matched {
            kind,
            in_ports,
            out_port: 0,
            out_ty,
        }));
    }
    // Older serialized/generated code redundantly normalized the semantic result.
    if name == "normalize" && args.len() == 1 {
        if let Some(m) = match_sample_normal(im, &args[0])? {
            return Ok(Some(m));
        }
        // Направление взгляда (SG26b): нода без входов, эмиссия —
        // normalize(frame.camera_pos.xyz - in.world).
        if args[0].render() == "(frame.camera_pos.xyz - in.world)" {
            return Ok(Some(Matched {
                kind: SgNodeKind::ViewDirection,
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 3),
            }));
        }
    }
    if name == "select" && args.len() == 3 {
        let dom = dom_of(im, &[&args[0], &args[1]]);
        if dom.0 {
            return im.err::<Option<Matched>>("select над булевыми");
        }
        let a = im.bind_slot(unwrap_to(&args[0], dom.1, false), "0.0", false)?;
        let b = im.bind_slot(unwrap_to(&args[1], dom.1, false), "1.0", false)?;
        let cond = im.bind_slot(&args[2], "false", true)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::Select,
            in_ports: vec![a, b, cond],
            out_port: 0,
            out_ty: dom,
        }));
    }
    if (name == "any" || name == "all") && args.len() == 1 {
        let (b, w) = im.slot_ty(&args[0]);
        if !b || w == 1 {
            return im.err::<Option<Matched>>(format!("{name} над скаляром"));
        }
        let x = im.bind_slot(&args[0], "false", true)?;
        return Ok(Some(Matched {
            kind: if name == "any" {
                SgNodeKind::Any
            } else {
                SgNodeKind::All
            },
            in_ports: vec![x],
            out_port: 0,
            out_ty: (true, 1),
        }));
    }
    // Ноды-параметры (SG8): чтение uniform-страницы. Имена не живут
    // в коде — слот → p00… (сортировка p00…p15 совпадает со слотами).
    if name == "sg_param_x" && args.len() == 1 {
        if let Rhs::Lit(slot) = &args[0] {
            return Ok(Some(Matched {
                kind: SgNodeKind::ParamScalar {
                    name: param_name(slot),
                },
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 1),
            }));
        }
    }
    if name == "sg_param_xy" && args.len() == 1 {
        if let Rhs::Lit(slot) = &args[0] {
            return Ok(Some(Matched {
                kind: SgNodeKind::ParamVec2 {
                    name: param_name(slot),
                },
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 2),
            }));
        }
    }
    if name == "sg_param_xyz" && args.len() == 1 {
        if let Rhs::Lit(slot) = &args[0] {
            return Ok(Some(Matched {
                kind: SgNodeKind::ParamVec3 {
                    name: param_name(slot),
                },
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 3),
            }));
        }
    }
    if name == "sg_param_rgb" && args.len() == 1 {
        if let Rhs::Lit(slot) = &args[0] {
            return Ok(Some(Matched {
                kind: SgNodeKind::ParamColor {
                    name: param_name(slot),
                },
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 3),
            }));
        }
    }
    // Нода-массив (42f): чтение элемента с динамическим индексом —
    // sg_param_arr(слот, выражение, размер). Кламп индекса восстанавливает
    // кодоген; размер едет в count параметра (страница: строки слота
    // подряд — слоты последующих параметров считаются по count).
    if name == "sg_param_arr" && args.len() == 3 {
        if let (Rhs::Lit(slot), Rhs::Lit(cnt)) = (&args[0], &args[2]) {
            let pname = param_name(slot);
            let Ok(cnt) = cnt.parse::<u8>() else {
                return im.err::<Option<Matched>>(format!("неканонический размер «{cnt}»"));
            };
            im.array_counts.insert(pname.clone(), cnt);
            let idx = im.bind_slot(&args[1], "0.0", false)?;
            return Ok(Some(Matched {
                kind: SgNodeKind::ParamArray { name: pname },
                in_ports: vec![idx],
                out_port: 0,
                out_ty: (false, 1),
            }));
        }
    }
    // Унарные полиморфные (доминирующая ширина).
    const UNARY_POLY: &[(&str, SgNodeKind)] = &[
        ("sqrt", SgNodeKind::Sqrt),
        ("exp", SgNodeKind::Exp),
        ("exp2", SgNodeKind::Exp2),
        ("log", SgNodeKind::Log),
        ("log2", SgNodeKind::Log2),
        ("inverseSqrt", SgNodeKind::InverseSqrt),
        ("sign", SgNodeKind::Sign),
        ("ceil", SgNodeKind::Ceil),
        ("round", SgNodeKind::Round),
        ("trunc", SgNodeKind::Trunc),
        ("atan", SgNodeKind::Atan),
        ("asin", SgNodeKind::Asin),
        ("acos", SgNodeKind::Acos),
        ("abs", SgNodeKind::Abs),
        ("fract", SgNodeKind::Fract),
        ("floor", SgNodeKind::Floor),
        ("sin", SgNodeKind::Sin),
        ("cos", SgNodeKind::Cos),
        ("tan", SgNodeKind::Tan),
        ("normalize", SgNodeKind::Normalize),
        ("saturate", SgNodeKind::Saturate),
        ("dpdx", SgNodeKind::Dpdx),
        ("dpdy", SgNodeKind::Dpdy),
        ("fwidth", SgNodeKind::Fwidth),
    ];
    for (n, k) in UNARY_POLY {
        if name == *n && args.len() == 1 {
            let dom = dom_of(im, &[&args[0]]);
            let x = im.bind_slot(unwrap_to(&args[0], dom.1, false), "0.0", false)?;
            return Ok(Some(Matched {
                kind: k.clone(),
                in_ports: vec![x],
                out_port: 0,
                out_ty: dom,
            }));
        }
    }
    // Унарные типизированные.
    const UNARY_TYPED: &[(&str, SgNodeKind, Ty)] = &[
        ("length", SgNodeKind::Length, (false, 1)),
        ("hash12", SgNodeKind::Hash12, (false, 1)),
        ("oct_decode", SgNodeKind::OctDecode, (false, 3)),
        ("oct_normal_world", SgNodeKind::OctNormalWorld, (false, 3)),
        ("tonemap_aces", SgNodeKind::AcesTonemap, (false, 3)),
        ("apply_grade", SgNodeKind::Grade, (false, 3)),
        ("project_to_uv", SgNodeKind::ProjectToUv, (false, 2)),
    ];
    for (n, k, ty) in UNARY_TYPED {
        if name == *n && args.len() == 1 {
            let port = k.inputs()[0].clone();
            let x = im.bind_slot(
                unwrap_to(&args[0], port.ty.width() as u8, false),
                &port.default,
                false,
            )?;
            return Ok(Some(Matched {
                kind: k.clone(),
                in_ports: vec![x],
                out_port: 0,
                out_ty: *ty,
            }));
        }
    }
    // Shadow Attenuation v2: world + normal. Старый экспорт с одним
    // аргументом тоже принимаем — normal остаётся Free и возьмёт дефолт
    // geom_n при регенерации.
    if name == "sg_custom_shadow" && (args.len() == 1 || args.len() == 2) {
        let ports = SgNodeKind::ShadowAtten.inputs();
        let world = im.bind_slot(
            unwrap_to(&args[0], ports[0].ty.width() as u8, false),
            &ports[0].default,
            false,
        )?;
        let normal = if let Some(arg) = args.get(1) {
            im.bind_slot(
                unwrap_to(arg, ports[1].ty.width() as u8, false),
                &ports[1].default,
                false,
            )?
        } else {
            PortVal::Free
        };
        return Ok(Some(Matched {
            kind: SgNodeKind::ShadowAtten,
            in_ports: vec![world, normal],
            out_port: 0,
            out_ty: (false, 1),
        }));
    }

    // Бинарные/тернарные — по собственным таблицам портов.
    const NARY: &[(&str, SgNodeKind)] = &[
        ("min", SgNodeKind::Min),
        ("max", SgNodeKind::Max),
        ("pow", SgNodeKind::Power),
        ("step", SgNodeKind::Step),
        ("dot", SgNodeKind::Dot),
        ("distance", SgNodeKind::Distance),
        ("atan2", SgNodeKind::Atan2),
        ("cross", SgNodeKind::Cross),
        ("reflect", SgNodeKind::Reflect),
        ("edge_fade", SgNodeKind::EdgeFade),
        ("point_light_falloff", SgNodeKind::PointLightFalloff),
        ("sg_sample_irradiance", SgNodeKind::SampleIrradiance),
        ("sg_sample_screen_gi", SgNodeKind::SampleScreenGi),
        ("sg_contact_shadow", SgNodeKind::ContactShadowAtten),
        ("sg_vgsf_raw", SgNodeKind::RawShadowAtten),
        ("sg_vgsf_variance", SgNodeKind::ShadowVariance),
        ("sg_vgsf_penumbra", SgNodeKind::ShadowPenumbra),
        ("sg_vgsf_hit_distance", SgNodeKind::ShadowHitDistance),
        ("sg_vgsf_confidence", SgNodeKind::ShadowHistoryConfidence),
        ("sg_sample_directional_gi", SgNodeKind::SampleDirectionalGi),
        ("sg_gi_dominant_direction", SgNodeKind::GiDominantDirection),
        ("sg_gi_directionality", SgNodeKind::GiDirectionality),
        ("sg_gi_confidence", SgNodeKind::GiConfidence),
        ("sg_sample_apv_gi", SgNodeKind::SampleApvGi),
        ("sg_sample_ssr", SgNodeKind::SampleSsr),
        ("world_pos", SgNodeKind::WorldFromDepth),
        ("view_pos", SgNodeKind::ViewFromDepth),
        ("sky_radiance", SgNodeKind::SkyRadiance),
        ("fresnel_schlick", SgNodeKind::FresnelSchlickVec),
        ("apply_vignette", SgNodeKind::Vignette),
        ("mix", SgNodeKind::Lerp),
        ("smoothstep", SgNodeKind::SmoothStep),
        ("clamp", SgNodeKind::Clamp),
    ];
    for (n, k) in NARY {
        if name == *n && args.len() == k.inputs().len() {
            let poly = is_poly(k);
            let dom = dom_of(im, &args.iter().collect::<Vec<_>>());
            let mut in_ports = Vec::new();
            for (a, p) in args.iter().zip(k.inputs()) {
                let bound = if poly && !p.ty.is_bool() {
                    im.bind_slot(unwrap_to(a, dom.1, false), &p.default, false)?
                } else {
                    im.bind_slot(a, &p.default, p.ty.is_bool())?
                };
                in_ports.push(bound);
            }
            let out_ty = if poly {
                if matches!(
                    k,
                    SgNodeKind::Dot | SgNodeKind::Distance | SgNodeKind::Length
                ) {
                    (false, 1)
                } else {
                    dom
                }
            } else {
                fixed_out(k)
            };
            return Ok(Some(Matched {
                kind: k.clone(),
                in_ports,
                out_port: 0,
                out_ty,
            }));
        }
    }
    // Точечный огонь — плоское имя из special-case парсера; строки
    // с одним id мержатся в parse_let.
    if args.len() == 1 {
        if let Some((port, out_ty)) = match name.as_str() {
            "pl_pos" => Some((0u32, (false, 3u8))),
            "pl_radius" => Some((1, (false, 1))),
            "pl_color" => Some((2, (false, 3))),
            "pl_dir" => Some((3, (false, 3))),
            "pl_kind" => Some((4, (false, 1))),
            "pl_cone" => Some((5, (false, 2))),
            _ => None,
        } {
            let idx = im.bind_slot(&args[0], "0.0", false)?;
            return Ok(Some(Matched {
                kind: SgNodeKind::PointLightByIndex,
                in_ports: vec![idx],
                out_port: port,
                out_ty,
            }));
        }
    }
    // Спот-затухание: spot_factor(point_lights[idx], L) — struct-аргумент
    // приходит синтетическим pl_ref из lex.
    if name == "spot_factor" && args.len() == 2 {
        if let Rhs::Call(r, inner) = &args[0] {
            if r == "pl_ref" && inner.len() == 1 {
                let idx = im.bind_slot(&inner[0], "0.0", false)?;
                let l = im.bind_slot(&args[1], "vec3f(0.0)", false)?;
                return Ok(Some(Matched {
                    kind: SgNodeKind::SpotAtten,
                    in_ports: vec![idx, l],
                    out_port: 0,
                    out_ty: (false, 1),
                }));
            }
        }
    }
    // Тень точечного: sg_point_shadow(W, N, point_lights[idx], material_sampler).
    if name == "sg_point_shadow" && args.len() == 4 {
        if let Rhs::Call(r, inner) = &args[2] {
            if r == "pl_ref" && inner.len() == 1 && args[3].render() == "material_sampler" {
                let idx = im.bind_slot(&inner[0], "0.0", false)?;
                let w = im.bind_slot(&args[0], "in.world", false)?;
                let n = im.bind_slot(&args[1], "in.normal", false)?;
                return Ok(Some(Matched {
                    kind: SgNodeKind::PointShadowAtten,
                    in_ports: vec![idx, w, n],
                    out_port: 0,
                    out_ty: (false, 1),
                }));
            }
        }
    }
    // Reflection-проба: pcode приходит из surface Object или скрытого
    // параметра .gsf и не является пользовательским пином.
    if name == "sg_sample_reflection_probe"
        && args.len() == 5
        && matches!(&args[4], Rhs::Call(code, inner) if code == "sg_reflection_probe_code"
            && inner.len() == 1
            && (raw_is(&inner[0], "object.params6.w")
                || raw_is(&inner[0], crate::shader_graph::SG_FN_OBJECT_PARAMS6W)))
    {
        let world = im.bind_slot(&args[0], "in.world", false)?;
        let normal = im.bind_slot(&args[1], "geom_n", false)?;
        let view = im.bind_slot(
            &args[2],
            "normalize(frame.camera_pos.xyz - in.world)",
            false,
        )?;
        let roughness = im.bind_slot(&args[3], "object.params.x", false)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::SampleReflectionProbe,
            in_ports: vec![world, normal, view, roughness],
            out_port: 0,
            out_ty: (false, 3),
        }));
    }
    // Вызов функции (SG19): единственный выход — сразу let sg{id}_0.
    if let Some(base) = name.strip_prefix("sg_fn_") {
        return Ok(Some(im.fn_call_matched(base, args, 0, None)?));
    }
    // Слой материала (SG19c): let X = i32(object.info.w + 0.5);
    if name == "i32"
        && args.len() == 1
        && args[0].render().replace(' ', "") == "(object.info.w+0.5)"
    {
        return Ok(Some(Matched {
            kind: SgNodeKind::MaterialLayer,
            in_ports: Vec::new(),
            out_port: 0,
            out_ty: (false, 1),
        }));
    }
    // Вызов функции рукописного шейдера (SG19c): имя без префикса —
    // поиск в определениях исходника (triplanar(…) и т.п.).
    if im.fn_defs.contains_key(name) {
        return Ok(Some(im.fn_call_matched(name, args, 0, None)?));
    }
    im.err(r.render())
}

pub(crate) fn fixed_out(k: &SgNodeKind) -> Ty {
    match k {
        SgNodeKind::Cross | SgNodeKind::Reflect => (false, 3),
        SgNodeKind::WorldFromDepth
        | SgNodeKind::ViewFromDepth
        | SgNodeKind::SkyRadiance
        | SgNodeKind::FresnelSchlickVec
        | SgNodeKind::Vignette
        | SgNodeKind::SampleIrradiance
        | SgNodeKind::SampleScreenGi
        | SgNodeKind::SampleDirectionalGi
        | SgNodeKind::GiDominantDirection
        | SgNodeKind::SampleApvGi
        | SgNodeKind::SampleSsr
        | SgNodeKind::GlassTransmittance
        | SgNodeKind::GlassTransmission
        | SgNodeKind::GlassCameraTransmittance
        | SgNodeKind::GlassReflectionTransmittance => (false, 3),
        SgNodeKind::DepthSafeScreenUv => (false, 2),
        _ => (false, 1),
    }
}
