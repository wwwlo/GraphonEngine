//! Move only scene-owned post state between additive tabs. Asset tables have
//! already been merged by additive load: no asset loading or rebaking here.
use super::{LoadedScene, World};
use crate::scene::SceneData;

fn loaded_post_uid(world: &World, key: &str) -> Option<u64> {
    world
        .shader_uid_of(key)
        .or_else(|| world.shader_code_uid_of(key))
        .filter(|&uid| world.shader_kind_of(uid) == Some(graphon_render::SgKind::Post))
}

fn loaded_post_chain(world: &World, scene: &SceneData) -> Vec<u64> {
    let mut ids = Vec::new();
    for uid in scene
        .post_graphs
        .iter()
        .filter_map(|k| loaded_post_uid(world, k))
    {
        if !ids.contains(&uid) {
            ids.push(uid);
        }
    }
    ids
}

fn resolved_params(
    world: &World,
    scene: &SceneData,
) -> std::collections::HashMap<
    u64,
    std::collections::BTreeMap<String, graphon_render::shader_graph::SgParamValue>,
> {
    scene
        .post_params
        .iter()
        .filter_map(|(key, values)| loaded_post_uid(world, key).map(|uid| (uid, values.clone())))
        .collect()
}

impl LoadedScene {
    pub(in crate::editor) fn unresolved_post<'a>(
        &'a self,
        world: &'a World,
    ) -> impl Iterator<Item = &'a str> {
        self.source
            .post_graphs
            .iter()
            .map(String::as_str)
            .filter(move |key| {
                world
                    .shader_uid_of(key)
                    .or_else(|| world.shader_code_uid_of(key))
                    .is_none_or(|id| !world.post_graph_uids.contains(&id))
            })
    }

    /// Rebuild only authored slots explicitly represented by this edit. A file
    /// loaded later by an additive scene was not implicitly removed from this one.
    pub(in crate::editor) fn edited_post_refs(
        &self,
        world: &World,
        before: &[u64],
        after: &[u64],
    ) -> Vec<String> {
        let mut edited = after
            .iter()
            .filter_map(|&uid| world.shader_rel_of(uid))
            .map(|rel| format!("assets/{rel}"));
        let mut seen = std::collections::HashSet::new();
        let mut merged = Vec::new();
        for key in &self.source.post_graphs {
            if let Some(uid) =
                loaded_post_uid(world, key).filter(|id| before.contains(id) || after.contains(id))
            {
                if seen.insert(uid) {
                    merged.extend(edited.next());
                }
            } else {
                merged.push(key.clone());
            }
        }
        merged.extend(edited);
        merged
    }

    /// Called only by an explicit stack edit or its undo/redo. Scene switching,
    /// rescanning and saving cannot infer removal from current residency.
    pub(in crate::editor) fn set_post_refs(&mut self, world: &World, refs: &[String]) {
        use crate::world::graph_rel_key;
        let removed: std::collections::HashSet<_> = self
            .source
            .post_graphs
            .iter()
            .map(|s| graph_rel_key(s))
            .filter(|s| !refs.iter().any(|r| graph_rel_key(r) == *s))
            .collect();
        self.source
            .post_params
            .retain(|key, _| !removed.contains(&graph_rel_key(key)));
        self.source.post_graphs = refs.to_vec();
        self.capture_post(world);
    }

    pub(super) fn capture_post(&mut self, world: &World) {
        self.source.advanced_post = world.advanced_post_state();
        self.source.post_effect_order = world.post.order;
        // An unresolved asset may now exist in the merged asset tables while it
        // is not in this active runtime stack. Its saved overrides remain opaque.
        let mut saved = resolved_params(world, &self.source);
        saved.retain(|uid, p| !p.is_empty() && world.post_graph_uids.contains(uid));
        let active = world
            .post_sg_params
            .iter()
            .filter(|(uid, p)| !p.is_empty() && world.post_graph_uids.contains(uid));
        if saved.len() == active.clone().count()
            && active.into_iter().all(|(uid, p)| saved.get(uid) == Some(p))
        {
            return;
        }
        self.source.post_params.retain(|key, _| {
            loaded_post_uid(world, key).is_none_or(|id| !world.post_graph_uids.contains(&id))
        });
        for &uid in &world.post_graph_uids {
            if let (Some(values), Some(rel)) =
                (world.post_sg_params.get(&uid), world.shader_rel_of(uid))
            {
                if !values.is_empty() {
                    self.source
                        .post_params
                        .insert(format!("assets/{rel}"), values.clone());
                }
            }
        }
    }

    pub(super) fn restore_post(&self, world: &mut World) {
        world.apply_advanced_post(&self.source.advanced_post);
        world.post.order = self.source.post_effect_order;
        world.post_graph_uids = loaded_post_chain(world, &self.source);
        world.post_sg_params = resolved_params(world, &self.source);
    }

    pub(in crate::editor) fn write_post_settings(&mut self, world: &World, scene: &mut SceneData) {
        self.capture_post(world);
        scene.advanced_post.clone_from(&self.source.advanced_post);
        scene.post_effect_order = self.source.post_effect_order;
        scene.post_graphs.clone_from(&self.source.post_graphs);
        scene.post_params.clone_from(&self.source.post_params);
    }
}
