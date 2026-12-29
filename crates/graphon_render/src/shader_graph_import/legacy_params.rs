//! Upgrade the exact 16-property uniform ABI before the ordinary strict export
//! verifier. Metadata, templates, arbitrary identifiers and comments are not
//! declarations of the old ABI. Old parameter-array expressions keep their slot.
use super::{shader_graph, SgImportError, SgKind};

pub(super) fn upgrade(full: String) -> Result<String, SgImportError> {
    const ACCESS: &str = "sg_params.data[";
    if !full.contains("data: array<vec4f, 48>,") {
        return Ok(full);
    }
    // SG exports use group 1 and one of three bindings (3, 4, 5).
    let Some((kind, old)) = [SgKind::Surface, SgKind::Post, SgKind::Glass]
        .into_iter()
        .map(|kind| {
            (
                kind,
                shader_graph::sg_params_decls_with_banks(kind, 1, 16, 32, 48),
            )
        })
        .find(|(_, old)| full.contains(old))
    else {
        return Ok(full);
    };
    let body = full.replacen(&old, &shader_graph::sg_params_decls(kind, 1), 1);
    let mut result = String::with_capacity(body.len());
    for line in body.split_inclusive('\n') {
        let (mut code, comment) = line.split_at(line.find("//").unwrap_or(line.len()));
        while let Some((before, after)) = code.split_once(ACCESS) {
            result.push_str(before);
            result.push_str(ACCESS);
            code = after;
            if before.ends_with(|c: char| c == '_' || c.is_ascii_alphanumeric()) {
                continue;
            }
            // No whitespace/suffix normalization: reproducibility checks must
            // still catch altered text. Only generated literal rows relocate.
            let n = after.bytes().take_while(u8::is_ascii_digit).count();
            if n == 0 {
                continue;
            }
            let (digits, suffix) = after.split_at(n);
            let row = digits.parse::<usize>().ok();
            if suffix.starts_with(" + min(max(i32(") && !matches!(row, Some(0..=15)) {
                return Err(SgImportError::Inconsistent {
                    reason: format!("invalid parameter-array base {digits} in legacy SgParams"),
                });
            }
            if !suffix.starts_with(']') {
                continue;
            }
            let mapped = match row {
                Some(0..=15) => continue,
                Some(i @ 16..=31) => shader_graph::SG_TEX_TRANSFORM_BASE + i - 16,
                Some(i @ 32..=47) => shader_graph::SG_CONST_BASE + i - 32,
                _ => {
                    return Err(SgImportError::Inconsistent {
                        reason: format!("invalid row {digits} in legacy 48-row SgParams"),
                    })
                }
            };
            // Non-canonical literals are not emitted by codegen.
            if digits.starts_with('0') {
                return Err(SgImportError::Inconsistent {
                    reason: format!("non-canonical legacy SgParams index {digits}"),
                });
            }
            result.push_str(&mapped.to_string());
            code = suffix;
        }
        result.push_str(code);
        result.push_str(comment);
    }
    Ok(result)
}
