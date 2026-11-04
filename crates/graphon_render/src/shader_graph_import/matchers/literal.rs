//! Литералы: булевы (any/all либо and/or с несвязанными входами) и
//! скалярные константы.
use super::*;

/// false/true — any/all либо and/or с несвязанными входами: регенерация
/// любого варианта даст тот же литерал.
pub(crate) fn match_bool_lit(
    im: &mut BlockParse,
    r: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::BoolLit(b) = r else {
        return Ok(None);
    };
    // true — And/Or с несвязанными входами, false — Any/All: регенерация
    // любого варианта даст тот же литерал.
    let (kind, in_ports) = if *b {
        (SgNodeKind::And, vec![PortVal::Free, PortVal::Free])
    } else {
        (SgNodeKind::Any, vec![PortVal::Free])
    };
    Ok(Some(Matched {
        kind,
        in_ports,
        out_port: 0,
        out_ty: (true, 1),
    }))
}

/// Голый литерал (SG23: `let h = 0.0;` — десахаринг var/накопителей):
/// узел-константа, финальные значения_read поднимут её в цепочку.
pub(crate) fn match_scalar_lit(
    im: &mut BlockParse,
    r: &Rhs,
) -> Result<Option<Matched>, SgImportError> {
    let Rhs::Lit(s) = r else {
        return Ok(None);
    };
    let v: f32 = s.parse().map_err(|_| SgImportError::UnsupportedConstruct {
        line: im.line,
        text: format!("неканонический литерал «{s}»"),
    })?;
    Ok(Some(Matched {
        kind: SgNodeKind::ConstantScalar { value: v },
        in_ports: Vec::new(),
        out_port: 0,
        out_ty: (false, 1),
    }))
}
