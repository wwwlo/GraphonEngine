//! Logical tree rows are distinct from their egui widgets. A scroll operation
//! only submits the viewport; the full ID order stays available for Shift-click.
use super::*;

pub(super) struct TreeDrag(pub u64);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Row {
    World,
    Entity { flat: usize, depth: usize },
}

#[derive(Default)]
pub(super) struct HierarchyRows {
    flat: Vec<FlatNode>,
    // All topology inputs are checked by value: a loaded scene or an undo can reuse
    // scene_version, pool size, indices and even entity IDs.
    details: Vec<NodeKey>,
    explicit_order: crate::scene::HierarchyOrder,
    roots: Vec<usize>,
    children: Vec<Vec<usize>>,
    scene_handles: Vec<u32>,
    active_scene: u32,
    expanded: HashSet<u64>,
    query: String,
    camera: Option<HashSet<u64>>,
    rows: Vec<Row>,
    selection_order: Vec<u64>,
}
#[derive(Default)]
struct NodeKey {
    owner: Option<u32>,
    passes_layer_tag: bool,
    // Empty unless searching. Unfiltered rows always read the live name by slot.
    search_name: String,
}

struct Input<'a> {
    flat: FlatNode,
    name: Option<&'a str>, // decals use their synthesized ID label
    tags: &'a [String],
    layer: Option<u8>,
}
fn visit(world: &World, mut f: impl FnMut(Input<'_>)) {
    macro_rules! name {
        (named, $e:ident) => {
            Some($e.name.as_str())
        };
        (decal, $e:ident) => {
            None
        };
    }
    macro_rules! layer {
        (layered, $e:ident) => {
            Some($e.layer)
        };
        (leaf, $e:ident) => {
            None
        };
    }
    macro_rules! pool {
        ($items:ident,$node:ident,$name:ident,$layer:ident) => {
            for (i, e) in world.$items.iter().enumerate() {
                f(Input {
                    flat: FlatNode {
                        node: OutNode::$node(i),
                        id: e.id,
                        parent: e.parent,
                    },
                    name: name!($name, e),
                    tags: &e.tags,
                    layer: layer!($layer, e),
                });
            }
        };
    }
    pool!(instances, Object, named, layered);
    pool!(groups, Group, named, leaf);
    pool!(cameras, Camera, named, leaf);
    pool!(lights, Light, named, leaf);
    pool!(emitters, Emitter, named, leaf);
    pool!(particles, Particles, named, leaf);
    pool!(decals, Decal, decal, leaf);
    pool!(post_volumes, PostVolume, named, leaf);
    pool!(fog_volume_nodes, FogVolume, named, leaf);
    pool!(reflection_probe_nodes, ReflectionProbe, named, leaf);
}

impl HierarchyRows {
    fn row_index(&self, id: u64) -> Option<usize> {
        self.rows
            .iter()
            .position(|row| matches!(row, Row::Entity { flat, .. } if self.flat[*flat].id == id))
    }

    pub(super) fn refresh(&mut self, world: &World, session: &EditorSession, viewport: Rect) {
        let outliner = &session.outliner;
        let query = outliner.search.trim();
        let mut visibility_dirty = self.query != query
            || self.expanded != outliner.expanded
            || self.active_scene != session.active_scene
            || !self
                .scene_handles
                .iter()
                .copied()
                .eq(session.scenes.iter().map(|s| s.handle));
        let mut topology_dirty = self.explicit_order != world.child_order;
        let mut n = 0;
        visit(world, |input| {
            let f = input.flat;
            let name = if query.is_empty() {
                ""
            } else {
                input.name.unwrap_or("")
            };
            let owner = session.scene_of_entity(f.id);
            let passes = !(input
                .layer
                .zip(outliner.layer_filter)
                .is_some_and(|(a, b)| a != b))
                && outliner
                    .tag_filter
                    .as_ref()
                    .is_none_or(|tag| matches_tag_filter(input.tags, tag));
            if n == self.flat.len() {
                self.flat.push(f);
                self.details.push(NodeKey::default());
                topology_dirty = true;
            } else if self.flat[n] != f {
                self.flat[n] = f;
                topology_dirty = true;
            }
            let key = &mut self.details[n];
            if key.owner != owner || key.passes_layer_tag != passes || key.search_name != name {
                key.owner = owner;
                key.passes_layer_tag = passes;
                if key.search_name != name {
                    key.search_name.clear();
                    key.search_name.push_str(name);
                }
                visibility_dirty = true;
            }
            n += 1;
        });
        if self.flat.len() != n {
            self.flat.truncate(n);
            self.details.truncate(n);
            topology_dirty = true;
        }
        if topology_dirty {
            self.explicit_order.clone_from(&world.child_order);
            (self.roots, self.children) = build_tree(&self.flat, &self.explicit_order);
        }
        // Filter depends on mutable bounds as well as the camera. Never freeze it
        // using a scene-only revision; common unfiltered navigation allocates nothing.
        let camera = outliner.camera_visible_only.then(|| {
            let (fov, near, far) = world.view_params();
            let (_, view, proj) = world.camera(
                viewport.width() / viewport.height().max(1.0),
                fov,
                near,
                far,
            );
            camera_visible_nodes(
                world,
                &self.flat,
                &self.children,
                &self.roots,
                &graphon_render::passes::cull::Frustum::from_view_proj(proj * view),
            )
        });
        if !topology_dirty && !visibility_dirty && camera == self.camera {
            return;
        }
        self.camera = camera;
        self.query.clear();
        self.query.push_str(query);
        self.expanded.clone_from(&outliner.expanded);
        self.active_scene = session.active_scene;
        self.scene_handles.clear();
        self.scene_handles
            .extend(session.scenes.iter().map(|s| s.handle));
        self.rows.clear();
        self.selection_order.clear();
        let needle = query.to_lowercase();
        let mut stack = Vec::new();
        for &handle in &self.scene_handles {
            if handle == self.active_scene {
                self.rows.push(Row::World);
            }
            stack.extend(
                self.roots
                    .iter()
                    .rev()
                    .filter(|&&i| self.details[i].owner == Some(handle))
                    .map(|&i| (i, 0)),
            );
            while let Some((i, depth)) = stack.pop() {
                let key = &self.details[i];
                let flat = self.flat[i];
                if !key.passes_layer_tag
                    || self.camera.as_ref().is_some_and(|c| !c.contains(&flat.id))
                {
                    continue;
                }
                if !needle.is_empty() {
                    let matched = if matches!(flat.node, OutNode::Decal(_)) {
                        world
                            .entity_name(flat.node.slot())
                            .to_lowercase()
                            .contains(&needle)
                    } else {
                        key.search_name.to_lowercase().contains(&needle)
                    };
                    if !matched {
                        continue;
                    }
                }
                self.selection_order.push(flat.id);
                self.rows.push(Row::Entity { flat: i, depth });
                if !needle.is_empty() || self.expanded.contains(&flat.id) {
                    stack.extend(self.children[i].iter().rev().map(|&i| (i, depth + 1)));
                }
            }
        }
    }
}

pub(super) fn show(
    ui: &mut egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    model: &HierarchyRows,
    reveal: Option<u64>,
) {
    let h = ROW_H
        .max(ui.spacing().interact_size.y)
        .max(ui.text_style_height(&egui::TextStyle::Button) + 2.0 * ui.spacing().button_padding.y);
    let pitch = h + ui.spacing().item_spacing.y;
    session.outliner.drop_target = None;
    session.outliner.drop_mode = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show_viewport(ui, |ui, viewport| {
            ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
            let origin = ui.max_rect().min;
            let width = ui.available_width();
            let row_rect = |i: usize, height: f32| {
                Rect::from_min_size(origin + vec2(0., pitch * i as f32), vec2(width, height))
            };
            ui.set_height(pitch * model.rows.len() as f32 + 48.0);
            let start = ((viewport.min.y / pitch).floor() as usize).min(model.rows.len());
            let end = ((viewport.max.y / pitch).ceil() as usize + 1).min(model.rows.len());
            if let Some(id) = reveal {
                if let Some(i) = model.row_index(id) {
                    ui.scroll_to_rect(row_rect(i, h), None);
                }
                session.reveal_entity = None;
            }
            // Scrolling alone must not end an edit. Keep the one focused row
            // alive even when it is outside the clip rectangle.
            let visible = start..end;
            let pinned = session.outliner.renaming.and_then(|id| {
                let row = model.row_index(id);
                if row.is_none() {
                    // The entity disappeared or its branch was hidden.
                    session.outliner.renaming = None;
                }
                row.filter(|i| !visible.contains(i))
            });
            for i in visible.chain(pinned) {
                let row = model.rows[i];
                let key = match row {
                    Row::World => ("world", 0),
                    Row::Entity { flat, .. } => ("entity", model.flat[flat].id),
                };
                let mut item = ui.new_child(
                    egui::UiBuilder::new()
                        .id(ui.id().with(("hierarchy-row", key)))
                        .max_rect(row_rect(i, h)),
                );
                match row {
                    Row::World => draw_world_node(&mut item, session),
                    Row::Entity { flat, depth } => {
                        let f = model.flat[flat];
                        // A context-menu action can remove a pool entry inside this very
                        // frame. Don't dispatch subsequent row actions using shifted slots.
                        if live_id(world, f.node) != Some(f.id) {
                            continue;
                        }
                        draw_node(
                            &mut item,
                            world,
                            session,
                            f.node,
                            f.id,
                            depth,
                            !model.children[flat].is_empty(),
                            &model.selection_order,
                        );
                    }
                }
            }
            let footer = row_rect(model.rows.len(), 48.0);
            if ui.is_rect_visible(footer)
                && ui
                    .interact(footer, ui.id().with("empty_tree"), Sense::click())
                    .clicked()
            {
                session.clear_entity_selection();
                session.extra_selected.clear();
            }
        });
    // The source widget may no longer be submitted after scrolling during a drag.
    // Finish once, after the target row has been hit-tested, using stable entity IDs.
    if ui.input(|i| i.pointer.any_released())
        && egui::DragAndDrop::has_payload_of_type::<TreeDrag>(ui.ctx())
    {
        if let Some(drag) = egui::DragAndDrop::take_payload::<TreeDrag>(ui.ctx()) {
            if EditorSession::entity_slot_of_id(world, drag.0).is_none()
                || session.locked.contains(&drag.0)
            {
                return;
            }
            let ids = moved_ids(world, session, drag.0);
            match session.outliner.drop_target.take() {
                Some(t) if t != drag.0 => {
                    let mode = session.outliner.drop_mode.take().unwrap_or(DropMode::Into);
                    drop_at(world, session, &ids, t, mode);
                }
                None => reparent_many(world, session, &ids, None),
                _ => {}
            }
        }
    }
}
fn live_id(world: &World, node: OutNode) -> Option<u64> {
    macro_rules! id {
        ($f:ident,$i:ident) => {
            world.$f.get($i).map(|v| v.id)
        };
    }
    match node {
        OutNode::Object(i) => id!(instances, i),
        OutNode::Group(i) => id!(groups, i),
        OutNode::Camera(i) => id!(cameras, i),
        OutNode::Light(i) => id!(lights, i),
        OutNode::Emitter(i) => id!(emitters, i),
        OutNode::Particles(i) => id!(particles, i),
        OutNode::Decal(i) => id!(decals, i),
        OutNode::PostVolume(i) => id!(post_volumes, i),
        OutNode::FogVolume(i) => id!(fog_volume_nodes, i),
        OutNode::ReflectionProbe(i) => id!(reflection_probe_nodes, i),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrolling_away_from_rename_keeps_draft_until_escape_or_enter() {
        for docked in [true, false] {
            for (screen, scale) in [(vec2(1280., 720.), 1.), (vec2(1920., 1080.), 2.)] {
                let source = crate::scene::SceneData::demo();
                let mut world = World::from_scene(&source);
                let prototype = world.instances[0].clone();
                world.instances = (0..160)
                    .map(|i| {
                        let mut o = prototype.clone();
                        o.id = 100_000 + i;
                        o.parent = None;
                        o.name = format!("row-{i}");
                        o
                    })
                    .collect();
                let mut session = crate::editor::test_session();
                session.reset_scenes("test.ges".into(), &source, &world);
                session.outliner.open = true;
                session.outliner.docked = docked;
                let ctx = egui::Context::default();
                ctx.all_styles_mut(|s| s.animation_time = 0.);
                let frame =
                    |world: &mut World, session: &mut EditorSession, key: Option<egui::Key>| {
                        let mut raw = egui::RawInput {
                            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, screen)),
                            ..Default::default()
                        };
                        raw.viewports
                            .entry(egui::ViewportId::ROOT)
                            .or_default()
                            .native_pixels_per_point = Some(scale);
                        if let Some(key) = key {
                            raw.events.push(egui::Event::Key {
                                key,
                                physical_key: None,
                                pressed: true,
                                repeat: false,
                                modifiers: egui::Modifiers::NONE,
                            });
                        }
                        let mut out = ctx.run_ui(raw, |ui| {
                            if docked {
                                docked_ui(ui, world, session);
                            } else {
                                float_ui(ui, world, session);
                            }
                        });
                        out.textures_delta.clear();
                        out.shapes
                    };
                for (src, dst, key) in [(0, 159, egui::Key::Escape), (159, 0, egui::Key::Enter)] {
                    let id = world.instances[src].id;
                    for _ in 0..4 {
                        frame(&mut world, &mut session, None);
                    }
                    start_rename(&world, &mut session, id);
                    session.outliner.rename_buf = "draft".into();
                    frame(&mut world, &mut session, None);
                    session.reveal_entity = Some(world.instances[dst].id);
                    for _ in 0..20 {
                        frame(&mut world, &mut session, None);
                    }
                    let shapes = frame(&mut world, &mut session, None);
                    let visible = |name: &str| {
                        shapes.iter().any(|s| {
                        matches!(&s.shape, egui::Shape::Text(t) if t.galley.job.text == name
                            && s.clip_rect.contains_rect(Rect::from_min_size(t.pos, t.galley.size())))
                    })
                    };
                    assert!(
                        visible(&world.instances[dst].name),
                        "dock={docked} scale={scale} dst={dst}"
                    );
                    assert!(!visible("draft"));
                    assert_eq!(session.outliner.renaming, Some(id));
                    assert_eq!(world.instances[src].name, format!("row-{src}"));
                    frame(&mut world, &mut session, Some(key));
                    assert!(session.outliner.renaming.is_none());
                }
                assert_eq!(world.instances[0].name, "row-0");
                assert_eq!(world.instances[159].name, "draft");
                session.undo(&mut world);
                assert_eq!(world.instances[159].name, "row-159");
            }
        }
    }

    #[test]
    fn cached_rows_match_reference_through_reorder_rename_and_scene_replacement() {
        let scene = crate::scene::SceneData::demo();
        let mut world = World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.reset_scenes("first.ges".into(), &scene, &world);
        let ids: Vec<_> = world.instances.iter().map(|o| o.id).collect();
        let mut model = HierarchyRows::default();
        fn check(m: &mut HierarchyRows, w: &World, s: &EditorSession) {
            m.refresh(w, s, Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.)));
            let names = build_name_map(w);
            let q = s.outliner.search.trim();
            let legacy = visible_order(
                w,
                s,
                &m.flat,
                &m.children,
                &m.roots,
                &m.scene_handles,
                &names,
                q,
                !q.is_empty(),
                m.camera.as_ref(),
            );
            assert_eq!(m.selection_order, legacy);
            assert_eq!(m.rows.iter().filter(|r| matches!(r, Row::World)).count(), 1);
        }
        check(&mut model, &world, &session);
        world.instances[1].parent = Some(ids[0]);
        world.instances[2].parent = Some(ids[1]);
        check(&mut model, &world, &session);
        assert!(!model.selection_order.contains(&ids[2]));
        session.outliner.set_expanded_vec(ids[..2].to_vec());
        world.child_order.roots = ids.iter().copied().rev().collect();
        check(&mut model, &world, &session);
        assert!(model.selection_order.contains(&ids[2]));
        session.outliner.search = "rail".into();
        for o in &mut world.instances[..3] {
            o.name = "rAiL".into();
        }
        check(&mut model, &world, &session);
        world.instances[0].name = "Root".into();
        check(&mut model, &world, &session);
        assert!(model.selection_order.is_empty());
        session.outliner.search.clear();
        session.outliner.tag_filter = Some("test".into());
        world.instances[3].tags = vec!["test.branch".into()];
        check(&mut model, &world, &session);
        world.instances.swap(3, 4);
        check(&mut model, &world, &session);
        assert_eq!(model.selection_order, vec![ids[3]]);
        session.outliner.tag_filter = None;
        session.outliner.layer_filter = Some(7);
        world.instances[3].layer = 7;
        check(&mut model, &world, &session);
        session.outliner.layer_filter = None;
        session.outliner.camera_visible_only = true;
        check(&mut model, &world, &session);
        world.instances[3].instance.transform =
            glam::Mat4::from_translation(glam::Vec3::splat(1e6));
        check(&mut model, &world, &session);
        world = World::from_scene(&scene);
        session.reset_scenes("second.ges".into(), &scene, &world);
        check(&mut model, &world, &session);
    }
    #[test]
    fn deep_flatten_and_cycle_tail_are_bounded_and_keep_legacy_order() {
        let n = 20000;
        let mut nodes: Vec<_> = (0..n)
            .map(|i| FlatNode {
                node: OutNode::Group(i),
                id: (i + 1) as u64,
                parent: (i != 0).then_some(i as u64),
            })
            .collect();
        let (roots, children) = build_tree(&nodes, &Default::default());
        assert_eq!(roots, vec![0]);
        assert_eq!(children[n - 2], vec![n - 1]);
        nodes[0].parent = Some(2);
        let (roots, children) = build_tree(&nodes, &Default::default());
        assert_eq!(roots.len(), n);
        assert!(children.iter().all(Vec::is_empty));
    }
}
