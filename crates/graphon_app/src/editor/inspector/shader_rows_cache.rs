//! One immutable Inspector schema, never an entity snapshot or editable material.
use graphon_render::shader_graph::SgParam;
use std::{collections::HashMap, sync::Arc};

#[derive(Default)]
pub(crate) struct ShaderRowsCache {
    entry: Option<Entry>,
    pub(super) revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Scope {
    pub scene: u64,
    pub object: u64,
    pub surface: u32,
    pub shader: u64,
}

struct Entry {
    scope: Scope,
    saved: Arc<[SgParam]>,
    live: Option<Box<[SgParam]>>,
    rows: Arc<[SgParam]>,
}

impl ShaderRowsCache {
    pub(super) fn resolve(
        &mut self,
        scope: Scope,
        saved: &[SgParam],
        live: Option<&[SgParam]>,
    ) -> Arc<[SgParam]> {
        // A graph can be edited BEFORE saving (no scene/renderer revision). Compare
        // actual schemas; no per-frame allocation or quadratic merge on a hit.
        // This also handles scenes replaced with the same UID and same generation.
        if let Some(e) = &self.entry {
            if e.scope == scope && e.saved.as_ref() == saved && e.live.as_deref() == live {
                return Arc::clone(&e.rows);
            }
        }
        let base: Arc<[SgParam]> = Arc::from(saved);
        let rows = if live.is_none() && saved.iter().all(|p| p.exposed) {
            Arc::clone(&base)
        } else {
            merge(saved, live.unwrap_or_default())
        };
        self.revision = self.revision.wrapping_add(1);
        self.entry = Some(Entry {
            scope,
            saved: base,
            live: live.map(Into::into),
            rows: Arc::clone(&rows),
        });
        rows
    }
}

fn merge(saved: &[SgParam], live: &[SgParam]) -> Arc<[SgParam]> {
    let mut result: Vec<&SgParam> = saved.iter().filter(|p| p.exposed).collect();
    if !live.is_empty() {
        let mut positions = HashMap::with_capacity(result.len() + live.len());
        for (i, p) in result.iter().copied().enumerate() {
            positions.entry(p.name.as_str()).or_insert(i);
        }
        for p in live {
            if let Some(i) = positions.get(p.name.as_str()) {
                result[*i] = p;
            } else {
                positions.insert(p.name.as_str(), result.len());
                result.push(p);
            }
        }
    }
    result.into_iter().cloned().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn param(name: &str, value: f32) -> SgParam {
        serde_yaml_ng::from_str(&format!("{{name: {name}, default: {value:.2}}}")).unwrap()
    }
    #[test]
    fn bounded_schema_hits_reuse_and_content_changes_invalidate() {
        let mut c = ShaderRowsCache::default();
        let k = Scope {
            scene: 1,
            object: 2,
            surface: 0,
            shader: 10,
        };
        let mut base = vec![param("a", 1.), param("hidden", 2.)];
        base[1].exposed = false;
        let mut live = vec![param("a", 3.), param("extra", 4.)];
        let old = c.resolve(k, &base, Some(&live));
        assert_eq!(&*old, live.as_slice());
        assert!(Arc::ptr_eq(&old, &c.resolve(k, &base, Some(&live))));
        // The renderer generation is unchanged on an unsaved Blackboard edit.
        live[0].range = Some([0., 8.]);
        let edited = c.resolve(k, &base, Some(&live));
        assert_eq!(edited[0].range, Some([0., 8.]));
        assert!(!Arc::ptr_eq(&old, &edited));
        let closed = c.resolve(k, &base, None);
        assert_eq!(&closed[..], &base[..1]);
        base[0] = param("renamed", 5.);
        let hot = c.resolve(k, &base, None);
        assert_eq!(hot[0], base[0]);
        for scope in [
            Scope { scene: 3, ..k },
            Scope { object: 4, ..k },
            Scope { surface: 1, ..k },
            Scope { shader: 11, ..k },
        ] {
            let other = c.resolve(scope, &base, None);
            assert!(!Arc::ptr_eq(&other, &hot));
            assert!(Arc::ptr_eq(&other, &c.resolve(scope, &base, None)));
            assert_eq!(other[0], base[0]);
        }
        // Unloaded asset, then redo/repair at the same UID and previous contents.
        assert!(c.resolve(k, &[], None).is_empty());
        assert_eq!(&c.resolve(k, &base, None)[..], &base[..1]);
    }
}
