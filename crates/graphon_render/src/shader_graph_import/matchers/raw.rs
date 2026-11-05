//! Сырые атрибуты (путь парсер собирает через Comp) — входные ноды:
//! uv/нормали/вершинные данные, uniform-кадр, объектные параметры,
//! аргументы функции, именованные константы со свизлом.
use super::*;

pub(crate) fn match_raw(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Some(s) = flatten_raw(r) else {
        return Ok(None);
    };
    let (kind, w) = match s.as_str() {
        "in.uv" => (SgNodeKind::Uv, 2),
        "in.world" => (SgNodeKind::WorldPos, 3),
        "in.normal" => (SgNodeKind::Normal, 3),
        // Varying тангент — vec4f; нода отдаёт xyz (свизл пишется и новый,
        // и рукописный код без него импортируется).
        "in.tangent" | "in.tangent.xyz" => (SgNodeKind::TangentWorld, 3),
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
                return Ok(Some(Matched {
                    kind,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: pin_ty(ty),
                }));
            }
            // Именованная константа с доступом к компоненте (SG22e):
            // «низ.x» — как у Ref-ветви: одиночный компонент → SplitVec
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
                            return Ok(Some(Matched {
                                kind,
                                in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                                out_port,
                                out_ty: (false, 1),
                            }));
                        }
                    } else if mask.len() <= 4 && mask.chars().all(|c| "xyzw".contains(c)) {
                        return Ok(Some(Matched {
                            kind: SgNodeKind::Swizzle {
                                mask: mask.to_string(),
                            },
                            in_ports: vec![PortVal::ConstNamed(name.to_string(), ty)],
                            out_port: 0,
                            out_ty: (false, mask.len() as u8),
                        }));
                    }
                }
            }
            return im.err(s);
        }
    };
    Ok(Some(Matched {
        kind,
        in_ports: Vec::new(),
        out_port: 0,
        out_ty: (false, w),
    }))
}
