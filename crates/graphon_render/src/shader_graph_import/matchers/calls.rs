//! Вызовы функций: SampleNormal (normalize), select, any/all, ноды-
//! параметры (sg_param_x/rgb), унарные полиморфные/типизированные по
//! таблицам, бинарные/тернарные по таблицам портов, точечные огни,
//! вызовы .gsf (sg_fn_*/fn_defs), слой материала.
use super::*;

pub(crate) fn match_call(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    if name == "normalize" && args.len() == 1 {
        if let Some(m) = match_sample_normal(im, &args[0])? {
            return Ok(Some(m));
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
        ("sg_custom_shadow", SgNodeKind::ShadowAtten, (false, 1)),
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
    // Точечный огонь — плоское имя из special-case парсера; три строки
    // с одним id мержатся в parse_let.
    if args.len() == 1 {
        if let Some((port, out_ty)) = match name.as_str() {
            "pl_pos" => Some((0u32, (false, 3u8))),
            "pl_radius" => Some((1, (false, 1))),
            "pl_color" => Some((2, (false, 3))),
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
    // Вызов функции (SG19): единственный выход — сразу let sg{id}_0.
    if let Some(base) = name.strip_prefix("sg_fn_") {
        return Ok(Some(im.fn_call_matched(base, args, 0, None)?));
    }
    // Слой материала (SG19c): let X = i32(object.info.w + 0.5);
    if name == "i32" && args.len() == 1 && args[0].render().replace(' ', "") == "(object.info.w+0.5)"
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
        | SgNodeKind::Vignette => (false, 3),
        _ => (false, 1),
    }
}
