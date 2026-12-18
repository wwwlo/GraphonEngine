//! Сэмплинг: окружение (sg_env_sample), textureSample (голый и со
//! свизлом), textureSampleLevel, compute-загрузки (textureLoad по
//! пикселю); SampleNormal; семейство texture_family.
use super::*;
// SG46: codegen emits a linear normal texture as several projections of the
// *same* textureSample(material_data_tex, ...). Reconstruct every projection
// as one typed texture node before recursive call extraction, otherwise the
// normalize output becomes a distinct node kind from its alpha/RGBA outputs.
fn find_data_sample(r: &Rhs) -> Option<&[Rhs]> {
    match r {
        Rhs::Call(name, args)
            if name == "textureSample"
                && args.len() == 4
                && args[0].render() == "material_data_tex" =>
        {
            Some(args)
        }
        Rhs::Call(_, args) | Rhs::Ctor(_, args) => args.iter().find_map(find_data_sample),
        Rhs::Bin(_, left, right) => find_data_sample(left).or_else(|| find_data_sample(right)),
        Rhs::Comp(inner, _) | Rhs::Not(inner) | Rhs::BNot(inner) => find_data_sample(inner),
        _ => None,
    }
}

pub(crate) fn match_data_normal_texture(
    im: &mut BlockParse,
    rhs: &Rhs,
    port: u32,
) -> Result<Option<Matched>, SgImportError> {
    let shape_ok = match (port, rhs) {
        (0, Rhs::Call(name, _)) => name == "normalize",
        (1, Rhs::Comp(_, mask)) => mask == "a",
        (2, Rhs::Ctor(name, _)) => name == "vec4f",
        (3, Rhs::Comp(_, mask)) => mask == "r",
        (4, Rhs::Comp(_, mask)) => mask == "g",
        (5, Rhs::Comp(_, mask)) => mask == "b",
        _ => false,
    };
    if !shape_ok {
        return Ok(None);
    }
    let Some(args) = find_data_sample(rhs) else {
        return Ok(None);
    };
    // Only literal layers are constant/baked textures. Dynamic normal layers
    // require explicit support for their own node representation.
    if !matches!(&args[3], Rhs::Lit(_)) {
        return Ok(None);
    }
    let mut matched = texture_family(im, args, port)?;
    match &mut matched.kind {
        SgNodeKind::ConstantTexture { ty, .. } | SgNodeKind::BakedTexture { ty, .. } => {
            *ty = crate::shader_graph::SgTexType::Normal;
        }
        _ => return Ok(None),
    }
    matched.out_ty = match port {
        0 => (false, 3),
        2 => (false, 4),
        _ => (false, 1),
    };
    Ok(Some(matched))
}

/// Equirect-окружение (SG26f): sg_env_sample(dir, LAYER) → запечённая
/// нода (путь в WGSL не живёт — как у BakedTexture: слой 0 даёт
/// сериализуемую SampleCubemap с пустым путём).
pub(crate) fn match_env_sample(
    im: &mut BlockParse,
    r: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    if name != "sg_env_sample" || args.len() != 2 {
        return Ok(None);
    }
    let dir = im.bind_slot(&args[0], "vec3f(0.0, 1.0, 0.0)", false)?;
    let Rhs::Lit(l) = &args[1] else {
        return im.err(r.render());
    };
    let layer: u32 = l.parse().map_err(|_| SgImportError::UnsupportedConstruct {
        line: 0,
        text: format!("слой окружения не литерал: {l}"),
    })?;
    let kind = if layer == 0 {
        SgNodeKind::SampleCubemap {
            path: String::new(),
        }
    } else {
        SgNodeKind::BakedCubemap { layer }
    };
    Ok(Some(Matched {
        kind,
        in_ports: vec![dir],
        out_port: 0,
        out_ty: (false, 3),
    }))
}

/// Голый 4-арг textureSample без свизла (SG23): локал держит rgb-выход
/// (порт 0). Чтение «.a» поверх такого локала даст naga-ошибку — канон
/// (свизл на вызове) остаётся предпочтительным.
pub(crate) fn match_texture_sample(
    im: &mut BlockParse,
    r: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Call(name, args) = r else {
        return Ok(None);
    };
    if name == "textureSample" && args.len() == 4 {
        return Ok(Some(texture_family(im, args, 0)?));
    }
    Ok(match_material_mip(im, name, args, 2)?)
}

/// Свизлы поверх вызовов/ссылок: сэмплы (rgb/a), textureSampleLevel,
/// compute-textureLoad (GBuffer1/пирамида), SplitVec/Swizzle по Ref.
pub(crate) fn match_comp(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Comp(e, mask) = r else {
        return Ok(None);
    };
    if let Rhs::Call(name, args) = &**e {
        // Материальный сэмпл с явным LOD/Bias/Gradient (5/6 аргументов):
        // мип-режим — часть ноды (SG14 branch/asset round-trip).
        if matches!(
            name.as_str(),
            "textureSampleLevel" | "textureSampleBias" | "textureSampleGrad"
        ) && args.len() >= 5
            && args[0].render() == "material_tex"
        {
            let out_port = match mask.as_str() {
                "rgb" => 0u32,
                "a" => 1,
                "r" => 3,
                "g" => 4,
                "b" => 5,
                _ => return im.err(format!("свизл «{mask}» у сэмпла")),
            };
            return Ok(match_material_mip(im, name, args, out_port)?);
        }
        if name == "textureSample" && args.len() == 4 {
            let out_port = match mask.as_str() {
                "rgb" => 0u32,
                "a" => 1,
                // SG46c: r/g/b — отдельные выходные пины (как в TEX_OUTS);
                // rgba у сэмпла не бывает — голый вызов (порт 2) матчит
                // match_texture_sample (SG23).
                "r" => 3,
                "g" => 4,
                "b" => 5,
                _ => return im.err(format!("свизл «{mask}» у сэмпла")),
            };
            return Ok(Some(texture_family(im, args, out_port)?));
        }
        if name == "textureSampleLevel" && args.len() == 4 && mask == "rgb" {
            let uv = im.bind_slot(&args[2], "in.uv", false)?;
            let (kind, in_ports) = if args[3].render() == "0.0" {
                (SgNodeKind::SceneColor, vec![uv])
            } else {
                let lvl = im.bind_slot(&args[3], "0.0", false)?;
                (SgNodeKind::SampleTextureLevel, vec![uv, lvl])
            };
            return Ok(Some(Matched {
                kind,
                in_ports,
                out_port: 0,
                out_ty: (false, 3),
            }));
        }
        // Compute-ноды (SG15b): textureLoad по пикселю с компонентой.
        if name == "textureLoad" && args.len() == 3 {
            if args[0].render() == "g_normal_rough" {
                let out_port = match mask.as_str() {
                    "xyz" => 0u32,
                    "w" => 1,
                    _ => return im.err(format!("свизл «{mask}» у GBuffer1")),
                };
                let Some(pix) = pixel_arg(args) else {
                    return im.err(r.render());
                };
                let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
                return Ok(Some(Matched {
                    kind: SgNodeKind::Gbuffer1Load,
                    in_ports: vec![pix],
                    out_port,
                    out_ty: if out_port == 0 {
                        (false, 3)
                    } else {
                        (false, 1)
                    },
                }));
            }
            if args[0].render() == "g_depth_pyramid" && mask == "x" {
                let Some(pix) = pixel_arg(args) else {
                    return im.err(r.render());
                };
                let pix = im.bind_slot(pix, "vec2f(gid.xy)", false)?;
                let Some(level) = pyramid_level(args) else {
                    return im.err(r.render());
                };
                let level = im.bind_slot(&level, "0.0", false)?;
                return Ok(Some(Matched {
                    kind: SgNodeKind::PyramidLoad,
                    in_ports: vec![pix, level],
                    out_port: 0,
                    out_ty: (false, 1),
                }));
            }
        }
    }
    if let Rhs::Ref(n, p) = &**e {
        let (rn, rp) = im.resolve(*n, *p);
        let (_, w) = im.ty_of(rn, rp);
        let in_ports = vec![PortVal::Edge(rn, rp)];
        if mask.len() == 1 {
            let kind = match w {
                2 => SgNodeKind::SplitVec2,
                3 => SgNodeKind::SplitVec3,
                _ => SgNodeKind::SplitVec4,
            };
            let out_port = "xyzw".find(mask).unwrap_or(0) as u32;
            return Ok(Some(Matched {
                kind,
                in_ports,
                out_port,
                out_ty: (false, 1),
            }));
        }
        return Ok(Some(Matched {
            kind: SgNodeKind::Swizzle { mask: mask.clone() },
            in_ports,
            out_port: 0,
            out_ty: (false, mask.len() as u8),
        }));
    }
    Ok(None)
}

/// SampleNormal: normalize(pow(sample.rgb, vec3f(0.4545…)) * 2.0 − vec3f(1.0)).
pub(crate) fn match_sample_normal(
    im: &mut BlockParse,
    arg: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Bin(op, a, b) = arg else {
        return Ok(None);
    };
    if op != "*" {
        return Ok(None);
    }
    let Rhs::Bin(op2, c, d) = &**b else {
        return Ok(None);
    };
    if op2 != "-" || c.render() != "2.0" || d.render() != "vec3f(1.0)" {
        return Ok(None);
    }
    let Rhs::Call(p, pa) = &**a else {
        return Ok(None);
    };
    if p != "pow" || pa.len() != 2 || pa[1].render() != "vec3f(0.4545454545454545)" {
        return Ok(None);
    }
    let Rhs::Comp(s, m) = &pa[0] else {
        return Ok(None);
    };
    if m != "rgb" {
        return Ok(None);
    }
    let Rhs::Call(ts, ta) = &**s else {
        return Ok(None);
    };
    if ts != "textureSample" || ta.len() != 4 {
        return Ok(None);
    }
    let uv = im.bind_slot(&ta[2], "in.uv", false)?;
    Ok(Some(Matched {
        kind: SgNodeKind::SampleNormal {
            mip: Default::default(),
        },
        in_ports: vec![uv],
        out_port: 0,
        out_ty: (false, 3),
    }))
}

/// Сэмплер из WGSL-имени в textureSample (SG28): пресет таблицы → хинт,
/// clamp-вариант класса → clamp-флаг, общий material_sampler → нейтрально.
/// Возвращается к node/параметру как было — регенерация печатает то же имя.
pub(crate) fn sampler_of_name(name: &str) -> (bool, Option<SgSamplerHint>) {
    if name == "material_sampler_clamp" {
        return (true, None);
    }
    for p in crate::shader_graph::SG_PRESETS {
        if p.name == name {
            return (
                false,
                Some(SgSamplerHint {
                    filter: p.filter,
                    wrap: p.wrap,
                    aniso: p.aniso,
                }),
            );
        }
    }
    (false, None)
}

/// textureSample(material_tex, {sampler}, U, СЛОЙ) — вид по аргументу слоя.
pub(crate) fn texture_family(
    im: &mut BlockParse,
    args: &[Rhs],
    out_port: u32,
) -> Result<Matched, SgImportError> {
    texture_family_mip(
        im,
        args,
        out_port,
        crate::shader_graph::SgMipMode::Standard,
        &[],
    )
}

/// `textureSampleLevel/Bias/Grad(material_tex, …)` — материальный сэмпл с
/// явным мип-режимом. `extra` — порты мип-режима (lod | bias | ddx,ddy).
fn match_material_mip(
    im: &mut BlockParse,
    name: &str,
    args: &[Rhs],
    out_port: u32,
) -> Result<Option<Matched>, SgImportError> {
    use crate::shader_graph::SgMipMode;
    let (mip, need) = match name {
        "textureSampleLevel" => (SgMipMode::Lod, 5),
        "textureSampleBias" => (SgMipMode::Bias, 5),
        "textureSampleGrad" => (SgMipMode::Gradient, 6),
        _ => return Ok(None),
    };
    if args.len() != need || args[0].render() != "material_tex" {
        return Ok(None);
    }
    Ok(Some(texture_family_mip(
        im,
        args,
        out_port,
        mip,
        &args[4..],
    )?))
}

/// Общая часть `texture_family` с мип-режимом и его портами.
fn texture_family_mip(
    im: &mut BlockParse,
    args: &[Rhs],
    out_port: u32,
    mip: crate::shader_graph::SgMipMode,
    extra: &[Rhs],
) -> Result<Matched, SgImportError> {
    let uv = im.bind_slot(&args[2], "in.uv", false)?;
    let layer = &args[3];
    // Сэмплер (SG28): имя в коде — пресет хинта / clamp-вариант / общий.
    let (clamp, hint) = sampler_of_name(&args[1].render());
    let mut mip_extra: Vec<PortVal> = Vec::new();
    if mip != crate::shader_graph::SgMipMode::Standard {
        // Порт «sampler» (1) не подключён — Free; дальше порты мип-режима.
        mip_extra.push(PortVal::Free);
        for e in extra {
            mip_extra.push(im.bind_slot(e, "0.0", false)?);
        }
    }
    let kind = if layer.render() == "i32((object.info.w + 0.5))" {
        SgNodeKind::SampleTexture {
            mip,
            ty: Default::default(),
            space: Default::default(),
        }
    } else if let Rhs::Call(n, a) = layer {
        // i32(sg_params.data[i].x + 0.5) — текстурный параметр.
        if n == "i32" && a.len() == 1 {
            if let Rhs::Bin(op, p, half) = &a[0] {
                if op == "+" && half.render() == "0.5" {
                    if let Rhs::Call(pn, pa) = &**p {
                        if pn == "sg_param_x" && pa.len() == 1 {
                            if let Rhs::Lit(slot) = &pa[0] {
                                // Хинт декларации параметра едет в таблицу
                                // (assemble ставит его в SgParam.sampler);
                                // clamp-флаг ноды — из имени сэмплера.
                                if let Some(h) = hint {
                                    im.param_samplers.insert(param_slot(slot).unwrap_or(0), h);
                                }
                                let kind = SgNodeKind::ParamTexture {
                                    name: param_name(slot),
                                    clamp,
                                    mip,
                                };
                                let mut ports = vec![uv];
                                ports.extend(mip_extra.clone());
                                return Ok(Matched {
                                    kind,
                                    in_ports: ports,
                                    out_port,
                                    out_ty: if out_port == 0 {
                                        (false, 3)
                                    } else {
                                        (false, 1)
                                    },
                                });
                            }
                        }
                    }
                }
            }
        }
        return im.err(layer.render());
    } else if matches!(layer, Rhs::Raw(_)) || matches!(layer, Rhs::Ref(..)) {
        let bound = im.bind_slot(layer, "0", false)?;
        return Ok(Matched {
            kind: SgNodeKind::SampleTextureLayer { mip },
            in_ports: {
                let mut ports = vec![uv, bound];
                ports.extend(mip_extra.clone());
                ports
            },
            out_port,
            out_ty: if out_port == 0 {
                (false, 3)
            } else {
                (false, 1)
            },
        });
    } else if let Rhs::Lit(l) = layer {
        let layer_num: u32 = l.parse().unwrap_or(0);
        if layer_num == 0 {
            // Незапечённая ConstantTexture (белый слой 0) и BakedTexture{0}
            // дают один и тот же код — восстанавливаем сериализуемую.
            SgNodeKind::ConstantTexture {
                path: String::new(),
                clamp,
                mip,
                sampler: hint,
                // Тип/пространство при обратном импорте теряются.
                ty: Default::default(),
                space: Default::default(),
            }
        } else {
            SgNodeKind::BakedTexture {
                layer: layer_num,
                clamp,
                mip,
                sampler: hint,
                ty: Default::default(),
                space: Default::default(),
            }
        }
    } else {
        return im.err(layer.render());
    };
    let mut in_ports = vec![uv];
    in_ports.extend(mip_extra);
    Ok(Matched {
        kind,
        in_ports,
        out_port,
        out_ty: if out_port == 0 {
            (false, 3)
        } else {
            (false, 1)
        },
    })
}

/// vec2i(X) внутри compute-textureLoad (SG15b): X или None.
pub(crate) fn pixel_arg(load_args: &[Rhs]) -> Option<&Rhs> {
    let Rhs::Ctor(ct, ca) = &load_args[1] else {
        return None;
    };
    (ct == "vec2i" && ca.len() == 1).then(|| &ca[0])
}

/// Уровень мипа из textureLoad(g_depth_pyramid, vec2i(P), u32(max(L, 0.0))).
pub(crate) fn pyramid_level(load_args: &[Rhs]) -> Option<Rhs> {
    let Rhs::Call(n, a) = &load_args[2] else {
        return None;
    };
    if n != "u32" || a.len() != 1 {
        return None;
    }
    let Rhs::Call(n2, a2) = &a[0] else {
        return None;
    };
    if n2 != "max" || a2.len() != 2 || a2[1].render() != "0.0" {
        return None;
    }
    Some(a2[0].clone())
}
