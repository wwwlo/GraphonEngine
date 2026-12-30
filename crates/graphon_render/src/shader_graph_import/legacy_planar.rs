//! Migrate only the exact P1/P2 indexed capture header and generated receiver
//! test before strict round-trip verification, including metadata-tagged exports.
use crate::shader_graph::{SG_PLANAR_DECLS, SG_PLANAR_DECLS_GLASS};

pub(super) fn upgrade(src: String) -> String {
    if !src.contains("fn sg_planar_slot(") || src.contains("fn sg_planar_receiver_enabled(") {
        return src;
    }
    for current in [SG_PLANAR_DECLS, SG_PLANAR_DECLS_GLASS] {
        let old = current
            .replace(include_str!("../shader_graph/planar_receiver.wgsl"), "")
            .replace("    bounds: array<mat2x4f, 4>,\n", "")
            .replace("mip_count: u32, bounded: u32,", "mip_count: u32, _pad: u32,")
            .replace("\r\n", "\n");
        if !src.contains(&old) { continue; }
        let upgraded = src.replacen(&old, &current.replace("\r\n", "\n"), 1);
        let mut result = String::with_capacity(upgraded.len());
        for line in upgraded.split_inclusive('\n') {
            let code = line.trim();
            let id = code.strip_prefix("let sg")
                .and_then(|s| s.split_once("_ok = sg_planar_enabled(object) > 0.5 && sg"))
                .and_then(|(id, _)| id.parse::<u64>().ok());
            if let Some(id) = id {
                let expected = format!("let sg{id}_ok = sg_planar_enabled(object) > 0.5 && sg{id}_p.w > 0.0 && all(sg{id}_uv >= vec2f(0.0)) && all(sg{id}_uv <= vec2f(1.0));");
                if code == expected {
                    result.push_str(&line.replacen("sg_planar_enabled(object)",
                        "sg_planar_receiver_enabled(object, in.world)", 1));
                    continue;
                }
            }
            result.push_str(line);
        }
        return result;
    }
    src
}
