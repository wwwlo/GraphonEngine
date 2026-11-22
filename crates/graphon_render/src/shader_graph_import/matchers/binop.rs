//! Биномы и отрицания: цвет солнца, 1−x, mod, Френель, Remap, сравнения,
//! логика &&/||, арифметика/битовые операции; Not и битовое отрицание.
use super::*;

pub(crate) fn match_binop(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op, a, b) = r else {
        return Ok(None);
    };
    // Цвет солнца: (frame.sun_color.rgb * frame.sun_dir.w) — пути парсер
    // собирает как цепочки Comp, сплющиваем.
    if op == "*" {
        if let (Some(x), Some(y)) = (flatten_raw(a), flatten_raw(b)) {
            if x == "frame.sun_color.rgb" && y == "frame.sun_dir.w" {
                return Ok(Some(Matched {
                    kind: SgNodeKind::SunColor,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 3),
                }));
            }
        }
    }
    // Экранные UV (SG26b): (in.pos.xy * frame.viewport.zw) — нода без
    // входов; без матчера сворачивается в полиморфный Multiply со
    // scalar-выходом и ломает round-trip сплатом соседних биномов
    // (water.gsg, экранное смещение refraction).
    if op == "*" {
        if let (Some(x), Some(y)) = (flatten_raw(a), flatten_raw(b)) {
            if (x == "in.pos.xy" && y == "frame.viewport.zw")
                || (x == "frame.viewport.zw" && y == "in.pos.xy")
            {
                return Ok(Some(Matched {
                    kind: SgNodeKind::ScreenPosition,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 2),
                }));
            }
        }
    }
    if op == "-" && a.render() == "1.0" {
        let x = im.bind_slot(b, "0.0", false)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::OneMinus,
            in_ports: vec![x],
            out_port: 0,
            out_ty: im.slot_ty(b),
        }));
    }
    if op == "-" {
        if let Rhs::Bin(op2, bb, f) = &**b {
            if op2 == "*" {
                if let Rhs::Call(fname, fa) = &**f {
                    if fname == "floor" && fa.len() == 1 {
                        if let Rhs::Bin(op3, aa, ab) = &fa[0] {
                            if op3 == "/" && same(a, aa) && same(bb, ab) {
                                let dom = dom_of(im, &[a, bb]);
                                let pa =
                                    im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
                                let pb =
                                    im.bind_slot(unwrap_to(bb, dom.1, false), "1.0", false)?;
                                return Ok(Some(Matched {
                                    kind: SgNodeKind::Mod,
                                    in_ports: vec![pa, pb],
                                    out_port: 0,
                                    out_ty: dom,
                                }));
                            }
                        }
                    }
                }
            }
        }
    }
    if op == "+" {
        if let Some(m) = match_fresnel(im, a, b)? {
            return Ok(Some(m));
        }
    }
    if let Some(m) = match_remap(im, r)? {
        return Ok(Some(m));
    }
    if let Some(c) = cmp_kind(op) {
        let dom = dom_of(im, &[a, b]);
        if dom.0 {
            return im.err("сравнение булевых");
        }
        let pa = im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
        let pb = im.bind_slot(unwrap_to(b, dom.1, false), "0.0", false)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::Compare { op: c },
            in_ports: vec![pa, pb],
            out_port: 0,
            out_ty: (true, dom.1),
        }));
    }
    if op == "&&" || op == "||" {
        let dom = dom_of(im, &[a, b]);
        if !dom.0 {
            return im.err(format!("«{op}» над не-булевыми"));
        }
        let pa = im.bind_slot(unwrap_to(a, dom.1, true), "true", true)?;
        let pb = im.bind_slot(unwrap_to(b, dom.1, true), "true", true)?;
        return Ok(Some(Matched {
            kind: if op == "&&" {
                SgNodeKind::And
            } else {
                SgNodeKind::Or
            },
            in_ports: vec![pa, pb],
            out_port: 0,
            out_ty: dom,
        }));
    }
    let kind = match op.as_str() {
        "+" => SgNodeKind::Add,
        "-" => SgNodeKind::Subtract,
        "*" => SgNodeKind::Multiply,
        "/" => SgNodeKind::Divide,
        "%" => SgNodeKind::Rem,
        "&" => SgNodeKind::BitAnd,
        "|" => SgNodeKind::BitOr,
        "^" => SgNodeKind::BitXor,
        "<<" => SgNodeKind::ShiftLeft,
        ">>" => SgNodeKind::ShiftRight,
        _ => return im.err(r.render()),
    };
    let dom = dom_of(im, &[a, b]);
    let pa = im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
    let pb = im.bind_slot(unwrap_to(b, dom.1, false), "0.0", false)?;
    Ok(Some(Matched {
        kind,
        in_ports: vec![pa, pb],
        out_port: 0,
        out_ty: dom,
    }))
}

/// Отрицания: логическое !x и битовое ~x (SG23c — как Not, но с
/// числовым дефолтом).
pub(crate) fn match_not(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    if let Rhs::Not(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "false", true)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::Not,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        }));
    }
    if let Rhs::BNot(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "0.0", false)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::BitwiseNot,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        }));
    }
    Ok(None)
}

/// Френель: (f0 + (1.0 − f0) · pow(1.0 − saturate(cos), 5.0|vecNf(5.0)));
/// ширина фиксируется обёрткой пятёрки. None — не френель (обычный Add).
pub(crate) fn match_fresnel(im: &mut BlockParse, a: &Rhs, b: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op, m1, m2) = b else {
        return Ok(None);
    };
    if op != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, one, f0b) = &**m1 else {
        return Ok(None);
    };
    if op2 != "-" || one.render() != "1.0" || !same(a, f0b) {
        return Ok(None);
    }
    let Rhs::Call(pw, pargs) = &**m2 else {
        return Ok(None);
    };
    if pw != "pow" || pargs.len() != 2 {
        return Ok(None);
    }
    let Rhs::Bin(op3, one2, sat) = &pargs[0] else {
        return Ok(None);
    };
    if op3 != "-" || one2.render() != "1.0" {
        return Ok(None);
    }
    if one2.render() != "1.0" {
        return Ok(None);
    }
    let Rhs::Call(sname, sargs) = &**sat else {
        return Ok(None);
    };
    if sname != "saturate" || sargs.len() != 1 {
        return Ok(None);
    }
    let dom_w: u8 = match &pargs[1] {
        Rhs::Lit(s) if s == "5.0" => 1,
        Rhs::Ctor(cname, ca)
            if ca.len() == 1 && ca[0].render() == "5.0" && cname.starts_with("vec") =>
        {
            cname
                .trim_start_matches("vec")
                .trim_end_matches('f')
                .parse()
                .unwrap_or(1)
        }
        _ => return Ok(None),
    };
    let cos = im.bind_slot(unwrap_to(&sargs[0], dom_w, false), "1.0", false)?;
    let f0 = im.bind_slot(unwrap_to(a, dom_w, false), "0.04", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::Fresnel,
        in_ports: vec![cos, f0],
        out_port: 0,
        out_ty: (false, dom_w),
    }))
}

/// Remap: ((x − in_min) / max(in_max − in_min, 1e-5)) · (out_max − out_min) + out_min
pub(crate) fn match_remap(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op0, add_a, add_b) = r else {
        return Ok(None);
    };
    if op0 != "+" {
        return Ok(None);
    }
    let Rhs::Bin(op1, mul_a, mul_b) = &**add_a else {
        return Ok(None);
    };
    if op1 != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, div_a, div_b) = &**mul_a else {
        return Ok(None);
    };
    if op2 != "/" {
        return Ok(None);
    }
    let Rhs::Bin(op3, x, in_min) = &**div_a else {
        return Ok(None);
    };
    if op3 != "-" {
        return Ok(None);
    }
    let Rhs::Call(mx, margs) = &**div_b else {
        return Ok(None);
    };
    if mx != "max" || margs.len() != 2 || margs[1].render() != "1e-5" {
        return Ok(None);
    }
    let Rhs::Bin(op4, in_max, in_min2) = &margs[0] else {
        return Ok(None);
    };
    if op4 != "-" || !same(in_min, in_min2) {
        return Ok(None);
    }
    let Rhs::Bin(op5, out_max, out_min) = &**mul_b else {
        return Ok(None);
    };
    if op5 != "-" {
        return Ok(None);
    }
    if !same(add_b, out_min) {
        return Ok(None);
    }
    let dom = dom_of(im, &[x, in_min, in_max, out_max, out_min]);
    let px = im.bind_slot(unwrap_to(x, dom.1, false), "0.0", false)?;
    let pimin = im.bind_slot(unwrap_to(in_min, dom.1, false), "0.0", false)?;
    let pimax = im.bind_slot(unwrap_to(in_max, dom.1, false), "1.0", false)?;
    let pomax = im.bind_slot(unwrap_to(out_max, dom.1, false), "1.0", false)?;
    let pomin = im.bind_slot(unwrap_to(out_min, dom.1, false), "0.0", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::Remap,
        in_ports: vec![px, pimin, pimax, pomax, pomin],
        out_port: 0,
        out_ty: dom,
    }))
}
