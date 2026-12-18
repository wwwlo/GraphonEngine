//! Глубина: линеаризация готового значения (linear_depth), загрузка по
//! uv (SceneDepth/TextureLoad), сырая compute-загрузка (DepthLoad/
//! ChainLoad), число уровней пирамиды (textureNumLevels).
use super::*;
/// Reconstruct depth-fade as one node before the importer recursively lowers
/// its two nested linear_depth() calls into synthetic nodes. Otherwise those
/// temporary IDs can collide with legitimate vertex-stage Shader Graph IDs.
pub(crate) fn match_depth_fade(
    im: &mut BlockParse,
    rhs: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = rhs else {
        return Ok(None);
    };
    if name != "smoothstep" || args.len() != 3 || args[0].render() != "0.0" {
        return Ok(None);
    }
    let Rhs::Call(max_name, max_args) = &args[1] else {
        return Ok(None);
    };
    if max_name != "max" || max_args.len() != 2 || max_args[1].render() != "1e-5" {
        return Ok(None);
    }
    let Rhs::Bin(op, scene, surface) = &args[2] else {
        return Ok(None);
    };
    if op != "-"
        || scene.render() != "linear_depth(textureLoad(g_depth, vec2i(in.pos.xy), 0))"
        || surface.render() != "linear_depth(in.pos.z)"
    {
        return Ok(None);
    }
    let width = im.bind_slot(&max_args[0], "0.1", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::DepthFade,
        in_ports: vec![width],
        out_port: 0,
        out_ty: (false, 1),
    }))
}

pub(crate) fn match_depth(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    // Линеаризация готового значения (SG15d) — не загрузка по uv.
    if name == "linear_depth" && args.len() == 1 && depth_load_uv(&args[0]).is_none() {
        let d = im.bind_slot(&args[0], "0.0", false)?;
        return Ok(Some(Matched {
            kind: SgNodeKind::LinearDepth,
            in_ports: vec![d],
            out_port: 0,
            out_ty: (false, 1),
        }));
    }
    if name == "linear_depth" && args.len() == 1 {
        if let Some(uv) = depth_load_uv(&args[0]) {
            let uvv = im.bind_slot(&uv, "in.uv", false)?;
            return Ok(Some(Matched {
                kind: SgNodeKind::SceneDepth,
                in_ports: vec![uvv],
                out_port: 0,
                out_ty: (false, 1),
            }));
        }
    }
    if name == "textureLoad" && args.len() == 3 {
        if let Some(uv) = depth_load_uv(r) {
            let uvv = im.bind_slot(&uv, "in.uv", false)?;
            return Ok(Some(Matched {
                kind: SgNodeKind::TextureLoad,
                in_ports: vec![uvv],
                out_port: 0,
                out_ty: (false, 1),
            }));
        }
        // Compute (SG15b): сырая глубина и вход цепочки — по пикселю.
        if args[2].render() == "0" {
            let (kind, w) = match args[0].render().as_str() {
                "g_depth" => (SgNodeKind::DepthLoad, 1u8),
                "chain_in" => (SgNodeKind::ChainLoad, 4),
                _ => return im.err(r.render()),
            };
            let Some(pix) = pixel_arg(args) else {
                return im.err(r.render());
            };
            let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
            return Ok(Some(Matched {
                kind,
                in_ports: vec![pix],
                out_port: 0,
                out_ty: (false, w),
            }));
        }
    }
    // Число уровней пирамиды (SG15b).
    if name == "f32" && args.len() == 1 {
        if let Rhs::Call(n2, a2) = &args[0] {
            if n2 == "textureNumLevels" && a2.len() == 1 && a2[0].render() == "g_depth_pyramid" {
                return Ok(Some(Matched {
                    kind: SgNodeKind::TextureLevels,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 1),
                }));
            }
        }
    }
    Ok(None)
}

/// textureLoad(g_depth, vec2i(U · vec2f(textureDimensions(g_depth))), 0) → U.
pub(crate) fn depth_load_uv(r: &Rhs) -> Option<Rhs> {
    let Rhs::Call(n, load) = r else { return None };
    let load = match (n.as_str(), load.len()) {
        ("textureLoad", 3) => load,
        ("linear_depth", 1) => match &load[0] {
            Rhs::Call(n2, a2) if n2 == "textureLoad" && a2.len() == 3 => a2,
            _ => return None,
        },
        _ => return None,
    };
    let Rhs::Ctor(ct, ca) = &load[1] else {
        return None;
    };
    if ct != "vec2i" || ca.len() != 1 {
        return None;
    }
    let Rhs::Bin(mop, uv, dims) = &ca[0] else {
        return None;
    };
    if mop != "*" {
        return None;
    }
    let Rhs::Ctor(dt, da) = &**dims else {
        return None;
    };
    if dt != "vec2f" || da.len() != 1 || da[0].render() != "textureDimensions(g_depth)" {
        return None;
    }
    if load[2].render() != "0" {
        return None;
    }
    Some((**uv).clone())
}
