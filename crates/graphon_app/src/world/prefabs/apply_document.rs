//! Apply a typed authoring delta to the source document, retaining unmodeled fields.
use serde_yaml_ng::Value;

pub(super) fn write_revision(
    original: &[u8],
    base: &crate::scene::SceneData,
    after: &crate::scene::SceneData,
    assets: &crate::asset_ids::AssetRegistry,
) -> Result<(Vec<u8>, crate::scene::SceneData), String> {
    let parse = |e: serde_yaml_ng::Error| format!("Apply: {e}");
    let mut raw = serde_yaml_ng::from_slice::<Value>(original).map_err(parse)?;
    if raw
        .get("instance_files")
        .is_some_and(|v| !v.as_sequence().is_some_and(Vec::is_empty))
    {
        return Err("Apply не публикует префабы с внешними GEI-файлами".into());
    }
    let old = serde_yaml_ng::to_value(base.to_ges(Some(assets))).map_err(parse)?;
    let new = serde_yaml_ng::to_value(after.to_ges(Some(assets))).map_err(parse)?;
    if old == new {
        return Ok((original.to_vec(), base.clone()));
    }
    merge(&mut raw, &old, &new)?;
    let wire = serde_yaml_ng::to_string(&raw).map_err(parse)?;
    let doc: crate::scene::GesDocument = serde_yaml_ng::from_str(&wire).map_err(parse)?;
    crate::scene::SceneData::validate_prefab_document_ids(&doc)?;
    let scene = crate::scene::SceneData::from_ges(doc, assets)?;
    Ok((wire.into_bytes(), scene))
}

fn has_extra_fields(raw: &Value, schema: &Value) -> bool {
    match (raw, schema) {
        (Value::Mapping(r), Value::Mapping(s)) => r
            .iter()
            .any(|(k, v)| s.get(k).is_none_or(|f| has_extra_fields(v, f))),
        (Value::Sequence(r), Value::Sequence(s)) => {
            r.len() != s.len() || r.iter().zip(s).any(|(v, f)| has_extra_fields(v, f))
        }
        (Value::Mapping(_) | Value::Sequence(_), _) => true,
        _ => false,
    }
}

fn merge(raw: &mut Value, old: &Value, new: &Value) -> Result<(), String> {
    if old == new {
        return Ok(());
    }
    if let (Value::Mapping(r), Value::Mapping(a), Value::Mapping(b)) = (&mut *raw, old, new) {
        for (k, v) in a {
            match (b.get(k), r.get_mut(k)) {
                (Some(n), Some(cur)) => merge(cur, v, n)?,
                (None, Some(cur)) if has_extra_fields(cur, v) => {
                    return Err(format!(
                        "Apply: поле {k:?} содержит дополнительные данные; источник сохранён"
                    ));
                }
                (None, _) => {
                    r.remove(k);
                }
                (Some(n), None) if n != v => {
                    r.insert(k.clone(), n.clone());
                }
                _ => {}
            }
        }
        for (k, v) in b.iter().filter(|(k, _)| !a.contains_key(k)) {
            if let Some(cur) = r.get_mut(k) {
                if cur != v {
                    return Err(format!(
                        "Apply: исходное поле {k:?} не представлено в редакторе"
                    ));
                }
            } else {
                r.insert(k.clone(), v.clone());
            }
        }
        return Ok(());
    }
    if let (Value::Sequence(r), Value::Sequence(a), Value::Sequence(b)) = (&mut *raw, old, new) {
        let id = |v: &Value| v.get("id").and_then(Value::as_u64);
        if a.iter().chain(b).all(|n| id(n).is_some()) && r.iter().all(|n| id(n).is_some()) {
            // Reparenting removes a subtree here and inserts canonical nodes into
            // another list; it must not discard extension fields unknown to SceneData.
            // Reject removal or relocation of opaque authored data before publication.
            for entry in r.iter().filter(|n| !b.iter().any(|e| id(e) == id(n))) {
                if let Some(base) = a.iter().find(|e| id(e) == id(entry)) {
                    if has_extra_fields(entry, base) {
                        return Err(format!(
                            "Apply: узел {:?} содержит непредставимые авторские данные; перенос или удаление отменены",
                            id(entry)
                        ));
                    }
                }
            }
            for target in b {
                let key = id(target);
                if let Some(base) = a.iter().find(|n| id(n) == key) {
                    let entry = r
                        .iter_mut()
                        .find(|n| id(n) == key)
                        .ok_or("Apply: неполный список исходных ID")?;
                    merge(entry, base, target)?;
                } else {
                    r.push(target.clone());
                }
            }
            r.retain(|n| !a.iter().any(|e| id(e) == id(n)) || b.iter().any(|e| id(e) == id(n)));
            return Ok(());
        }
        if r.len() == a.len() && a.len() == b.len() {
            for ((cur, base), target) in r.iter_mut().zip(a).zip(b) {
                merge(cur, base, target)?;
            }
            return Ok(());
        }
        if *r != *a {
            return Err(
                "Apply: список с дополнительными авторскими данными изменён; источник сохранён"
                    .into(),
            );
        }
    }
    if has_extra_fields(raw, old) {
        return Err("Apply: непредставимые авторские данные; источник сохранён".into());
    }
    *raw = new.clone();
    Ok(())
}

impl super::World {
    /// Stage edits and instance Apply use the same lossless-by-field source merge.
    pub(crate) fn write_stage_revision(
        original: &[u8],
        base: &crate::scene::SceneData,
        after: &crate::scene::SceneData,
        reg: &crate::asset_ids::AssetRegistry,
    ) -> Result<Vec<u8>, String> {
        write_revision(original, base, after, reg).map(|(bytes, _)| bytes)
    }
}
