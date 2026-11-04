//! Сборка векторов: размер кадра (textureDimensions), пиксель вызова
//! (vec2f(gid.xy)), CombineVecN, целочисленное приведение одноарг-
//! конструктором (Cast).
use super::*;

pub(crate) fn match_ctor(im: &mut BlockParse, r: &Rhs) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Ctor(name, args) = r else {
        return Ok(None);
    };
    if name == "vec2f" && args.len() == 1 {
        if let Rhs::Call(c, ca) = &args[0] {
            if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "scene_color" {
                return Ok(Some(Matched {
                    kind: SgNodeKind::TextureDimensions,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 2),
                }));
            }
        }
        // Размер кадра в compute (SG15b): размер с текстуры глубины.
        if let Rhs::Call(c, ca) = &args[0] {
            if c == "textureDimensions" && ca.len() == 1 && ca[0].render() == "g_depth" {
                return Ok(Some(Matched {
                    kind: SgNodeKind::TextureDimensions,
                    in_ports: Vec::new(),
                    out_port: 0,
                    out_ty: (false, 2),
                }));
            }
        }
        // Пиксель вызова (SG15b): vec2f(gid.xy).
        if flatten_raw(&args[0]).as_deref() == Some("gid.xy") {
            return Ok(Some(Matched {
                kind: SgNodeKind::PixelCoord,
                in_ports: Vec::new(),
                out_port: 0,
                out_ty: (false, 2),
            }));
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
    Ok(Some(Matched {
        kind,
        in_ports,
        out_port: 0,
        out_ty: (false, w),
    }))
}
