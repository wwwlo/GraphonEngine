//! Матчеры узлов: match_let (арифметика/вектора/сэмплинг/логика),
//! texture_family, verify (этап R4: механический вынос из
//! shader_graph_import.rs; этап R12: разбиение match_let на семейные
//! матчеры — порядок проверок в match_let сохранён, логика не менялась).
//!
//! Каждый семейный матчер возвращает `Ok(None)`, если конструкция не его
//! случай (диспетчер идёт дальше по цепочке), `Ok(Some(m))` — узел
//! построен, `Err` — конструкция распознана, но битая.
use super::*;

mod binop;
mod calls;
mod ctor;
mod depth;
mod literal;
mod raw;
mod sampling;
mod verify;

pub(crate) use binop::*;
pub(crate) use calls::*;
pub(crate) use ctor::*;
pub(crate) use depth::*;
pub(crate) use literal::*;
pub(crate) use raw::*;
pub(crate) use sampling::*;
pub(crate) use verify::*;

pub(crate) fn match_let(im: &mut BlockParse, r: &Rhs) -> Result<Matched, SgImportError> {
    // Порядок проверок = исходному порядку ветвей старого монолитного
    // match_let: литералы → сырые атрибуты → биномы (в т.ч. цвет солнца) →
    // окружение → сэмплы → свизлы → глубина → сборка векторов → вызовы →
    // отрицание. Родные конструкции (Rhs-варианты) непересекающиеся, так
    // что сворачивание одновариантных ветвей в семейные матчеры порядок
    // не меняет.
    if let Some(m) = literal::match_bool_lit(im, r)? {
        return Ok(m);
    }
    if let Some(m) = literal::match_scalar_lit(im, r)? {
        return Ok(m);
    }
    if let Some(m) = raw::match_raw(im, r)? {
        return Ok(m);
    }
    if let Some(m) = binop::match_binop(im, r)? {
        return Ok(m);
    }
    if let Some(m) = sampling::match_env_sample(im, r)? {
        return Ok(m);
    }
    if let Some(m) = sampling::match_texture_sample(im, r)? {
        return Ok(m);
    }
    if let Some(m) = sampling::match_comp(im, r)? {
        return Ok(m);
    }
    if let Some(m) = depth::match_depth(im, r)? {
        return Ok(m);
    }
    if let Some(m) = ctor::match_ctor(im, r)? {
        return Ok(m);
    }
    if let Some(m) = calls::match_call(im, r)? {
        return Ok(m);
    }
    if let Some(m) = binop::match_not(im, r)? {
        return Ok(m);
    }
    im.err(r.render())
}
