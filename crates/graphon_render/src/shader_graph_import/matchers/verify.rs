//! Верификация round-trip: нормализация строк и сверка регенерации.
use super::*;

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
    previous_shadow: bool,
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
    // Older, exactly recognized shadow headers did not generate the receiver
    // initializer. Verify all other content, including custom graph inputs.
    let regenerated = if previous_shadow {
        regenerated.replacen(shader_graph::SG_SHADOW_RECEIVER_INIT, "", 1)
    } else {
        regenerated
    };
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
        let pairs: Vec<String> = if a.len() == b.len() {
            // Равные длины: первая позиционная разница точнее головы.
            a.iter()
                .zip(b.iter())
                .enumerate()
                .filter(|(_, (x, y))| x != y)
                .take(6)
                .map(|(i, (x, y))| format!("[{i}] «{x}» ↔ «{y}»"))
                .collect()
        } else {
            (0..6)
                .filter_map(|i| {
                    let (x, y) = (a.get(i), b.get(i));
                    match (x, y) {
                        (Some(x), Some(y)) if x != y => Some(format!("«{x}» ↔ «{y}»")),
                        (Some(x), None) => Some(format!("лишняя в src: «{x}»")),
                        (None, Some(y)) => Some(format!("нет в src: «{y}»")),
                        _ => None,
                    }
                })
                .collect()
        };
        let diff = if pairs.is_empty() {
            // Both inputs are sorted. Preserve multiplicity: an extra copy of
            // an otherwise equal line is still a round-trip mismatch.
            let (mut missing, mut extra) = (Vec::new(), Vec::new());
            let (mut i, mut j) = (0, 0);
            while i < a.len() || j < b.len() {
                match (a.get(i), b.get(j)) {
                    (Some(x), Some(y)) if x == y => {
                        i += 1;
                        j += 1;
                    }
                    (Some(x), y) if y.is_none_or(|line| x < line) => {
                        if missing.len() < 6 {
                            missing.push(x);
                        }
                        i += 1;
                    }
                    (_, Some(y)) => {
                        if extra.len() < 6 {
                            extra.push(y);
                        }
                        j += 1;
                    }
                    _ => break,
                }
            }
            format!(
                "строк: {} ↔ {}; отсутствует: {missing:?}; добавлено: {extra:?}",
                a.len(),
                b.len()
            )
        } else {
            pairs.join(" | ")
        };
        return Err(SgImportError::Inconsistent { reason: diff });
    }
    Ok(())
}
