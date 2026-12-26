//! Read old, engine-generated Surface WGSL without rewriting authored shaders.
//! Only the complete old palette ABI is recognized. The normal strict
//! template matcher and round-trip verifier still check everything else.
const DENSE_HELPERS: &str = include_str!("legacy_skin_helpers.wgsl");
const OLD_IMPORTS: &str = "#import \"objects.wgsl\"";
const NEW_IMPORTS: &str = "#import \"objects.wgsl\"\n#import \"skin_palette.wgsl\"\n#import \"skin_palette_history.wgsl\"";
const OLD_READ: &str =
    "    let base = u32(object.info.y);\n    let skin = skin_matrix(base, in.joints, in.weights);";
const NEW_READ: &str = "    let slots = skin_joint_slots(object.info.y, in.joints, in.weights);\n    let skin = skin_matrix(slots, in.weights);";
const OLD_HISTORY: &str = "prev_skin_matrix(base, in.joints, in.weights)";
const NEW_HISTORY: &str = "prev_skin_matrix(slots, in.weights)";

pub(super) fn upgrade(src: String) -> String {
    if !src.contains(OLD_HISTORY) {
        return src;
    }
    let helpers = DENSE_HELPERS.replace("\r\n", "\n");
    if ![OLD_IMPORTS, &helpers, OLD_READ, OLD_HISTORY]
        .iter()
        .all(|s| src.matches(*s).count() == 1)
    {
        return src;
    }
    src.replacen(OLD_IMPORTS, NEW_IMPORTS, 1)
        .replacen(&helpers, "", 1)
        .replacen(OLD_READ, NEW_READ, 1)
        .replacen(OLD_HISTORY, NEW_HISTORY, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn old_surface_skin_export_reimports_but_custom_joint_reads_stay_authored() {
        let modern = include_str!("../../tests/golden/surface_min.wgsl").replace("\r\n", "\n");
        let before = "// Кастомные интерполяторы шейдер-графа";
        let old = modern
            .replacen(NEW_IMPORTS, OLD_IMPORTS, 1)
            .replacen(NEW_READ, OLD_READ, 1)
            .replacen(NEW_HISTORY, OLD_HISTORY, 1)
            .replacen(
                before,
                &format!("{}{before}", DENSE_HELPERS.replace("\r\n", "\n")),
                1,
            );
        assert!(old.contains("return skin_mats[base + joints.x]"));
        assert_eq!(upgrade(old.clone()), modern);
        crate::shader_graph_import::wgsl_to_graph_full(&old)
            .expect("exact exported Surface template");
        let changed = old.replacen(
            "skin_mats[base + joints.x]",
            "skin_mats[base + joints.y]",
            1,
        );
        assert_eq!(upgrade(changed.clone()), changed);
        assert!(crate::shader_graph_import::wgsl_to_graph_full(&changed).is_err());
    }
}
