//! Матчеры узлов: match_let (арифметика/вектора/сэмплинг/логика), texture_family, verify (этап R4: механический вынос из shader_graph_import.rs без изменения логики).
use super::*;

pub(crate) fn match_let(im: &mut BlockParse, r: &Rhs) -> Result<Matched, SgImportError> {
    // false/true — any/all либо and/or с несвязанными входами: регенерация
    // любого варианта даст тот же литерал.
    if let Rhs::BoolLit(b) = r {
        // true — And/Or с несвязанными входами, false — Any/All: регенерация
        // любого варианта даст тот же литерал.
        let (kind, in_ports) = if *b {
            (SgNodeKind::And, vec![PortVal::Free, PortVal::Free])
        } else {
            (SgNodeKind::Any, vec![PortVal::Free])
        };
        return Ok(Matched {
            kind,
            in_ports,
            out_port: 0,
            out_ty: (true, 1),
        });
    }
    // Голый литерал (SG23: `let h = 0.0;` — десахаринг var/накопителей):
    // узел-константа, финальные значения_read поднимут её в цепочку.
    if let Rhs::Lit(s) = r {
        let v: f32 = s.parse().map_err(|_| SgImportError::UnsupportedConstruct {
            line: im.line,
            text: format!("неканонический литерал «{s}»"),
        })?;
        return Ok(Matched {
            kind: SgNodeKind::ConstantScalar { value: v },
            in_ports: Vec::new(),
            out_port: 0,
            out_ty: (false, 1),
        });
    }
    // Сырые атрибуты (путь парсер собирает через Comp) — входные ноды.
    if let Some(s) = flatten_raw(r) {
        let (kind, w) = match s.as_str() {
            "in.uv" => (SgNodeKind::Uv, 2),
            "in.world" => (SgNodeKind::WorldPos, 3),
            "in.normal" => (SgNodeKind::Normal, 3),
            "in.tangent" => (SgNodeKind::TangentWorld, 3),
            // Vertex-стадия (SG18c): локалы vs-функции.
            "vs_pos" => (SgNodeKind::VertexPosition, 3),
            "vs_nrm" => (SgNodeKind::VertexNormal, 3),
            "vs_tan" => (SgNodeKind::VertexTangent, 3),
            "vs_col" | "vertex_color" | "in.color" => (SgNodeKind::VertexColor, 4),
            "frame.params.x" => (SgNodeKind::Time, 1),
            // Прелюд sky-бейка: направление текселя (класс Sky).
            "sg_sky_dir" => (SgNodeKind::SkyDir, 3),
            "object.albedo.rgb" => (SgNodeKind::ObjectAlbedo, 3),
            "object.params.x" => (SgNodeKind::ObjectRoughness, 1),
            "object.params.y" => (SgNodeKind::ObjectMetalness, 1),
            "object.params.z" => (SgNodeKind::ObjectEmissive, 1),
            "frame.sun_dir.xyz" => (SgNodeKind::SunDirection, 3),
            "frame.ambient_sky.rgb" => (SgNodeKind::AmbientSky, 3),
            "frame.ambient_ground.rgb" => (SgNodeKind::AmbientGround, 3),
            "frame.camera_pos.xyz" => (SgNodeKind::CameraPos, 3),
            "frame.fog.z" => (SgNodeKind::FovTan, 1),
            "frame.misc.z" => (SgNodeKind::CameraAspect, 1),
            "frame.params.w" => (SgNodeKind::NumPointLights, 1),
            _ => {
                // Аргумент функции как источник (SG19, тело .gsf):
                // `let sg{id}_0 = wp;` — нода FunctionInput уже стоит в графе.
                if let Some((_, ty)) = im.fn_args.get(s.as_str()) {
                    let kind = SgNodeKind::FunctionInput {
                        name: s.clone(),
                        ty: ty.clone(),
                        default: String::new(),
                    };
                    return Ok(Matched {
                        kind,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: pin_ty(ty),
                    });
                }
                // Именованная константа с доступом к компоненте (SG22e):
                // «низ.x» — как у Ref-ветки: одиночный компонент → SplitVec
                // ширины типа константы (несколько компонент сливаются в одну
                // ноду по id; лишние выходы регенерации — алиасы, нормализация
                // round-trip их сбрасывает), многосимвольная маска → свизл.
                if let Some((name, mask)) = s.split_once('.') {
                    if let Some(&ty) = im.named_consts.get(name) {
                        if mask.len() == 1 {
                            if "xyzw".contains(mask) {
                                let kind = match ty.width() {
                                    2 => SgNodeKind::SplitVec2,
                                    3 => SgNodeKind::SplitVec3,
                                    _ => SgNodeKind::SplitVec4,
                                };
                                let out_port = "xyzw".find(mask).unwrap_or(0) as u32;
                                return Ok(Matched {
                                    kind,
                                    in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                                    out_port,
                                    out_ty: (false, 1),
                                });
                            }
                        } else if mask.len() <= 4 && mask.chars().all(|c| "xyzw".contains(c)) {
                            return Ok(Matched {
                                kind: SgNodeKind::Swizzle {
                                    mask: mask.to_string(),
                                },
                                in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                                out_port: 0,
                                out_ty: (false, mask.len() as u8),
                            });
                        }
                    }
                }
                return im.err(s.clone());
            }
        };
        return Ok(Matched {
            kind,
            in_ports: Vec::new(),
            out_port: 0,
            out_ty: (false, w),
        });
    }
    // Цвет солнца: (frame.sun_color.rgb * frame.sun_dir.w) — пути парсер
    // собирает как цепочки Comp, сплющиваем.
    if let Rhs::Bin(op, a, b) = r {
        if op == "*" {
            if let (Some(x), Some(y)) = (flatten_raw(a), flatten_raw(b)) {
                if x == "frame.sun_color.rgb" && y == "frame.sun_dir.w" {
                    return Ok(Matched {
                        kind: SgNodeKind::SunColor,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 3),
                    });
                }
            }
        }
    }
    // Equirect-окружение (SG26f): sg_env_sample(dir, LAYER) → запечённая
    // нода (путь в WGSL не живёт — как у BakedTexture: слой 0 даёт
    // сериализуемую SampleCubemap с пустым путём).
    if let Rhs::Call(name, args) = r {
        if name == "sg_env_sample" && args.len() == 2 {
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
            return Ok(Matched {
                kind,
                in_ports: vec![dir],
                out_port: 0,
                out_ty: (false, 3),
            });
        }
    }
    // Голый 4-арг textureSample без свизла (SG23): локал держит rgb-выход
    // (порт 0). Чтение «.a» поверх такого локала даст naga-ошибку — канон
    // (свизл на вызове) остаётся предпочтительным.
    if let Rhs::Call(name, args) = r {
        if name == "textureSample" && args.len() == 4 {
            return texture_family(im, args, 0);
        }
    }
    // Свизлы поверх вызовов/ссылок.
    if let Rhs::Comp(e, mask) = r {
        if let Rhs::Call(name, args) = &**e {
            if name == "textureSample" && args.len() == 4 {
                let out_port = match mask.as_str() {
                    "rgb" => 0u32,
                    "a" => 1,
                    _ => return im.err(format!("свизл «{mask}» у сэмпла")),
                };
                return texture_family(im, args, out_port);
            }
            if name == "textureSampleLevel" && args.len() == 4 && mask == "rgb" {
                let uv = im.bind_slot(&args[2], "in.uv", false)?;
                let (kind, in_ports) = if args[3].render() == "0.0" {
                    (SgNodeKind::SceneColor, vec![uv])
                } else {
                    let lvl = im.bind_slot(&args[3], "0.0", false)?;
                    (SgNodeKind::SampleTextureLevel, vec![uv, lvl])
                };
                return Ok(Matched {
                    kind,
                    in_ports,
                    out_port: 0,
                    out_ty: (false, 3),
                });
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
                    return Ok(Matched {
                        kind: SgNodeKind::Gbuffer1Load,
                        in_ports: vec![pix],
                        out_port,
                        out_ty: if out_port == 0 {
                            (false, 3)
                        } else {
                            (false, 1)
                        },
                    });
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
                    return Ok(Matched {
                        kind: SgNodeKind::PyramidLoad,
                        in_ports: vec![pix, level],
                        out_port: 0,
                        out_ty: (false, 1),
                    });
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
                return Ok(Matched {
                    kind,
                    in_ports,
                    out_port,
                    out_ty: (false, 1),
                });
            }
            return Ok(Matched {
                kind: SgNodeKind::Swizzle { mask: mask.clone() },
                in_ports,
                out_port: 0,
                out_ty: (false, mask.len() as u8),
            });
        }
    }
    // Глубина и её сырая загрузка.
    if let Rhs::Call(name, args) = r {
        // Линеаризация готового значения (SG15d) — не загрузка по uv.
        if name == "linear_depth" && args.len() == 1 && depth_load_uv(&args[0]).is_none() {
            let d = im.bind_slot(&args[0], "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::LinearDepth,
                in_ports: vec![d],
                out_port: 0,
                out_ty: (false, 1),
            });
        }
        if name == "linear_depth" && args.len() == 1 {
            if let Some(uv) = depth_load_uv(&args[0]) {
                let uvv = im.bind_slot(&uv, "in.uv", false)?;
                return Ok(Matched {
                    kind: SgNodeKind::SceneDepth,
                    in_ports: vec![uvv],
                    out_port: 0,
                    out_ty: (false, 1),
                });
            }
        }
        if name == "textureLoad" && args.len() == 3 {
            if let Some(uv) = depth_load_uv(r) {
                let uvv = im.bind_slot(&uv, "in.uv", false)?;
                return Ok(Matched {
                    kind: SgNodeKind::TextureLoad,
                    in_ports: vec![uvv],
                    out_port: 0,
                    out_ty: (false, 1),
                });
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
                return Ok(Matched {
                    kind,
                    in_ports: vec![pix],
                    out_port: 0,
                    out_ty: (false, w),
                });
            }
        }
        // Число уровней пирамиды (SG15b).
        if name == "f32" && args.len() == 1 {
            if let Rhs::Call(n2, a2) = &args[0] {
                if n2 == "textureNumLevels" && a2.len() == 1 && a2[0].render() == "g_depth_pyramid"
                {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureLevels,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 1),
                    });
                }
            }
        }
    }
    // Размер кадра и сборка векторов.
    if let Rhs::Ctor(name, args) = r {
        if name == "vec2f" && args.len() == 1 {
            if let Rhs::Call(c, ca) = &args[0] {
                if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "scene_color" {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureDimensions,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 2),
                    });
                }
            }
            // Размер кадра в compute (SG15b): размер с текстуры глубины.
            if let Rhs::Call(c, ca) = &args[0] {
                if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "g_depth" {
                    return Ok(Matched {
                        kind: SgNodeKind::TextureDimensions,
                        in_ports: Vec::new(),
                        out_port: 0,
                        out_ty: (false, 2),
                    });
                }
            }
            // Пиксель вызова (SG15b): vec2f(gid.xy).
            if flatten_raw(&args[0]).as_deref() == Some("gid.xy") {
                return Ok(Matched {
                    kind: SgNodeKind::PixelCoord,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 2),
                });
            }
            return im.err(r.render());
        }
        let (kind, names, w) = match (name.as_str(), args.len()) {
            ("vec2f", 2) => (SgNodeKind::CombineVec2, vec!["x", "y"], 2u8),
            ("vec3f", 3) => (SgNodeKind::CombineVec3, vec!["x", "y", "z"], 3),
            ("vec4f", 4) => (SgNodeKind::CombineVec4, vec!["x", "y", "z", "w"], 4),
            // Целочисленное приведение одноарг-конструктором (SG23c):
            // текст конверсии сохраняет нода Cast. Одноарг vecNf (сплат)
            // сюда не доходит — bind_slot связывает его насквозь.
            ("vec2i" | "vec2u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 2),
            ("vec3i" | "vec3u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 3),
            ("vec4i" | "vec4u", 1) => (SgNodeKind::Cast { ty: name.clone() }, Vec::new(), 4),
            _ => return im.err(r.render()),
        };
        let mut in_ports = Vec::new();
        for a in args {
            in_ports.push(im.bind_slot(a, "0.0", false)?);
        }
        let _ = names;
        return Ok(Matched {
            kind,
            in_ports,
            out_port: 0,
            out_ty: (false, w),
        });
    }
    // SampleNormal (точная форма).
    if let Rhs::Call(name, args) = r {
        if name == "normalize" && args.len() == 1 {
            if let Some(m) = match_sample_normal(im, &args[0])? {
                return Ok(m);
            }
        }
        if name == "select" && args.len() == 3 {
            let dom = dom_of(im, &[&args[0], &args[1]]);
            if dom.0 {
                return im.err::<Matched>("select над булевыми");
            }
            let a = im.bind_slot(unwrap_to(&args[0], dom.1, false), "0.0", false)?;
            let b = im.bind_slot(unwrap_to(&args[1], dom.1, false), "1.0", false)?;
            let cond = im.bind_slot(&args[2], "false", true)?;
            return Ok(Matched {
                kind: SgNodeKind::Select,
                in_ports: vec![a, b, cond],
                out_port: 0,
                out_ty: dom,
            });
        }
        if (name == "any" || name == "all") && args.len() == 1 {
            let (b, w) = im.slot_ty(&args[0]);
            if !b || w == 1 {
                return im.err::<Matched>(format!("{name} над скаляром"));
            }
            let x = im.bind_slot(&args[0], "false", true)?;
            return Ok(Matched {
                kind: if name == "any" {
                    SgNodeKind::Any
                } else {
                    SgNodeKind::All
                },
                in_ports: vec![x],
                out_port: 0,
                out_ty: (true, 1),
            });
        }
        // Ноды-параметры (SG8): чтение uniform-страницы. Имена не живут
        // в коде — слот → p00… (сортировка p00…p15 совпадает со слотами).
        if name == "sg_param_x" && args.len() == 1 {
            if let Rhs::Lit(slot) = &args[0] {
                return Ok(Matched {
                    kind: SgNodeKind::ParamScalar {
                        name: param_name(slot),
                    },
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 1),
                });
            }
        }
        if name == "sg_param_rgb" && args.len() == 1 {
            if let Rhs::Lit(slot) = &args[0] {
                return Ok(Matched {
                    kind: SgNodeKind::ParamColor {
                        name: param_name(slot),
                    },
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 3),
                });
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
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports: vec![x],
                    out_port: 0,
                    out_ty: dom,
                });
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
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports: vec![x],
                    out_port: 0,
                    out_ty: *ty,
                });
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
                return Ok(Matched {
                    kind: k.clone(),
                    in_ports,
                    out_port: 0,
                    out_ty,
                });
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
                return Ok(Matched {
                    kind: SgNodeKind::PointLightByIndex,
                    in_ports: vec![idx],
                    out_port: port,
                    out_ty,
                });
            }
        }
        // Вызов функции (SG19): единственный выход — сразу let sg{id}_0.
        if let Some(base) = name.strip_prefix("sg_fn_") {
            return im.fn_call_matched(base, &args, 0, None);
        }
        // Слой материала (SG19c): let X = i32(object.info.w + 0.5);
        if name == "i32"
            && args.len() == 1
            && args[0].render().replace(' ', "") == "(object.info.w+0.5)"
        {
            return Ok(Matched {
                kind: SgNodeKind::MaterialLayer,
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 1),
            });
        }
        // Вызов функции рукописного шейдера (SG19c): имя без префикса —
        // поиск в определениях исходника (triplanar(…) и т.п.).
        if im.fn_defs.contains_key(name) {
            return im.fn_call_matched(name, &args, 0, None);
        }
        return im.err(r.render());
    }
    // Биномы: 1−x, mod, Френель, Remap, сравнения, логика, арифметика.
    if let Rhs::Bin(op, a, b) = r {
        if op == "-" && a.render() == "1.0" {
            let x = im.bind_slot(b, "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::OneMinus,
                in_ports: vec![x],
                out_port: 0,
                out_ty: im.slot_ty(b),
            });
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
                                    return Ok(Matched {
                                        kind: SgNodeKind::Mod,
                                        in_ports: vec![pa, pb],
                                        out_port: 0,
                                        out_ty: dom,
                                    });
                                }
                            }
                        }
                    }
                }
            }
        }
        if op == "+" {
            if let Some(m) = match_fresnel(im, a, b)? {
                return Ok(m);
            }
        }
        if let Some(m) = match_remap(im, r)? {
            return Ok(m);
        }
        if let Some(c) = cmp_kind(op) {
            let dom = dom_of(im, &[a, b]);
            if dom.0 {
                return im.err::<Matched>("сравнение булевых");
            }
            let pa = im.bind_slot(unwrap_to(a, dom.1, false), "0.0", false)?;
            let pb = im.bind_slot(unwrap_to(b, dom.1, false), "0.0", false)?;
            return Ok(Matched {
                kind: SgNodeKind::Compare { op: c },
                in_ports: vec![pa, pb],
                out_port: 0,
                out_ty: (true, dom.1),
            });
        }
        if op == "&&" || op == "||" {
            let dom = dom_of(im, &[a, b]);
            if !dom.0 {
                return im.err::<Matched>(format!("«{op}» над не-булевыми"));
            }
            let pa = im.bind_slot(unwrap_to(a, dom.1, true), "true", true)?;
            let pb = im.bind_slot(unwrap_to(b, dom.1, true), "true", true)?;
            return Ok(Matched {
                kind: if op == "&&" {
                    SgNodeKind::And
                } else {
                    SgNodeKind::Or
                },
                in_ports: vec![pa, pb],
                out_port: 0,
                out_ty: dom,
            });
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
        return Ok(Matched {
            kind,
            in_ports: vec![pa, pb],
            out_port: 0,
            out_ty: dom,
        });
    }
    if let Rhs::Not(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "false", true)?;
        return Ok(Matched {
            kind: SgNodeKind::Not,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        });
    }
    // Битовое отрицание (SG23c): ~x — как Not, но с числовым дефолтом.
    if let Rhs::BNot(x) = r {
        let t = im.slot_ty(x);
        let px = im.bind_slot(x, "0.0", false)?;
        return Ok(Matched {
            kind: SgNodeKind::BitwiseNot,
            in_ports: vec![px],
            out_port: 0,
            out_ty: t,
        });
    }
    im.err(r.render())
}

/// SampleNormal: normalize(pow(sample.rgb, vec3f(0.4545…)) * 2.0 − vec3f(1.0)).
pub(crate) fn match_sample_normal(im: &mut BlockParse, arg: &Rhs) -> Result<Option<Matched>, SgImportError> {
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
        kind: SgNodeKind::SampleNormal,
        in_ports: vec![uv],
        out_port: 0,
        out_ty: (false, 3),
    }))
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

/// textureSample(material_tex, {sampler}, U, СЛОЙ) — вид по аргументу слоя.
pub(crate) fn texture_family(
    im: &mut BlockParse,
    args: &[Rhs],
    out_port: u32,
) -> Result<Matched, SgImportError> {
    let uv = im.bind_slot(&args[2], "in.uv", false)?;
    let layer = &args[3];
    let kind = if layer.render() == "i32((object.info.w + 0.5))" {
        SgNodeKind::SampleTexture
    } else if let Rhs::Call(n, a) = layer {
        // i32(sg_params.data[i].x + 0.5) — текстурный параметр.
        if n == "i32" && a.len() == 1 {
            if let Rhs::Bin(op, p, half) = &a[0] {
                if op == "+" && half.render() == "0.5" {
                    if let Rhs::Call(pn, pa) = &**p {
                        if pn == "sg_param_x" && pa.len() == 1 {
                            if let Rhs::Lit(slot) = &pa[0] {
                                let kind = SgNodeKind::ParamTexture {
                                    name: param_name(slot),
                                    // Флаг clamp из сгенерированного WGSL не
                                    // восстанавливается (SG26e) — дефолт.
                                    clamp: false,
                                };
                                return Ok(Matched {
                                    kind,
                                    in_ports: vec![uv],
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
            kind: SgNodeKind::SampleTextureLayer,
            in_ports: vec![uv, bound],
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
                clamp: false,
            }
        } else {
            SgNodeKind::BakedTexture {
                layer: layer_num,
                clamp: false,
            }
        }
    } else {
        return im.err(layer.render());
    };
    Ok(Matched {
        kind,
        in_ports: vec![uv],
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

// ─── Верификация ─────────────────────────────────────────────────────────

/// Строка-алиас свёрнутого StaticSwitch: `let sgA_0 = sgB_C;`.
pub(crate) fn is_alias_line(l: &str) -> bool {
    let Some(rest) = l.trim().strip_prefix("let ") else {
        return false;
    };
    let Some((lhs, rhs)) = rest.split_once(" = ") else {
        return false;
    };
    let Some(rhs) = rhs.strip_suffix(';') else {
        return false;
    };
    parse_sg_ref(lhs).is_some() && parse_sg_ref(rhs).is_some()
}

pub(crate) fn normalize(s: &str) -> String {
    s.lines()
        .filter(|l| !is_alias_line(l))
        // Sidecar дефолтов пинов: у экспорта и регенерации он одинаков;
        // протухшие строки (узел удалён руками) не должны ронять импорт.
        .filter(|l| !l.trim_start().starts_with("// graphon-default:"))
        // Шапки графов и функций (SG19): имя/путь не структурны — при
        // импорте путь вызова «fn:имя» отличается от реального .gsf.
        .map(|l| {
            let t = l.trim_start();
            if t.starts_with("// Шейдер-граф")
                || t.starts_with("// Функция ")
                || t.starts_with("// Тело функции")
            {
                "// SG"
            } else {
                l
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn verify(
    kind: SgKind,
    g: &ShaderGraph,
    src: &str,
    fns: &dyn shader_graph::SgFnSource,
) -> Result<(), SgImportError> {
    let (tpl, _) = shader_graph::template_for(kind)
        .map_err(|reason| SgImportError::Inconsistent { reason })?;
    // Регенерация экспортным путём (SG17a): импорт работает с кодом
    // «Экспорт в .wgsl», где константы-слоты инлайнятся литералами.
    let regenerated = shader_graph::fragment_source_export(tpl, g, fns).map_err(|e| {
        SgImportError::Inconsistent {
            reason: format!("регенерация: {e}"),
        }
    })?;
    // Строки сверяются КАК МНОЖЕСТВО: порядок эмиссии задаётся Кана по id,
    // а константные ноды (инлайнятся без let) в коде ids не оставляют —
    // их восстановленные id сдвигают порядок, не содержимое.
    let mut a: Vec<String> = normalize(src).lines().map(str::to_string).collect();
    let mut b: Vec<String> = normalize(&regenerated)
        .lines()
        .map(str::to_string)
        .collect();
    a.sort();
    b.sort();
    if a != b {
        let pairs: Vec<String> = (0..3)
            .filter_map(|i| {
                let (x, y) = (a.get(i), b.get(i));
                match (x, y) {
                    (Some(x), Some(y)) if x != y => Some(format!("«{x}» ↔ «{y}»")),
                    (Some(x), None) => Some(format!("лишняя в src: «{x}»")),
                    (None, Some(y)) => Some(format!("нет в src: «{y}»")),
                    _ => None,
                }
            })
            .collect();
        let diff = if pairs.is_empty() {
            format!("строк: {} ↔ {}", a.len(), b.len())
        } else {
            pairs.join(" | ")
        };
        return Err(SgImportError::Inconsistent { reason: diff });
    }
    Ok(())
}

