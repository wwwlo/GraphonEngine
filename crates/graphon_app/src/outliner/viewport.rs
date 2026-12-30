//! Logical tree rows are distinct from their egui widgets. A scroll operation
//! only submits the viewport; the full ID order stays available for Shift-click.
use super::*;

pub(super) struct TreeDrag {
    grabbed: u64,
    ids: Vec<u64>,
    members: HashSet<u64>,
    owner: Option<u32>,
    allowed: bool,
    can_detach: bool,
    common_parent: Option<u64>,
    // A changed model invalidates the drag, rather than reusing a stable ID
    // for a different scene's object. The actual command also rechecks live data.
    revision: u64,
    scene_version: u64,
}
impl TreeDrag {
    pub(super) fn begin(
        world: &World,
        s: &EditorSession,
        model: &HierarchyRows,
        grabbed: u64,
    ) -> Self {
        let ids = moved_ids(world, s, grabbed);
        let owner = s.scene_of_entity(grabbed);
        let allowed = !ids.is_empty()
            && ids.iter().all(|v| {
                !s.locked.contains(v)
                    && world.link_of(*v).is_none()
                    && s.scene_of_entity(*v) == owner
            });
        let parent = |v| model.parent_of(world, v);
        let first = parent(grabbed);
        let mut common_parent = first;
        let mut can_detach = false;
        for &v in &ids {
            let p = parent(v);
            can_detach |= p.is_some();
            if p != first {
                common_parent = None;
            }
        }
        let members = ids.iter().copied().collect();
        Self {
            grabbed,
            ids,
            members,
            owner,
            allowed,
            can_detach,
            common_parent,
            revision: model.revision,
            scene_version: world.scene_version,
        }
    }
    pub(super) fn can_hover(
        &self,
        world: &World,
        s: &EditorSession,
        model: &HierarchyRows,
        target: Option<(u64, DropMode)>,
    ) -> bool {
        if world.playing
            || !self.allowed
            || model.revision != self.revision
            || world.scene_version != self.scene_version
            || !self.members.is_disjoint(&s.locked)
        {
            return false;
        }
        let Some((id, zone)) = target else {
            return self.can_detach;
        };
        if self.members.contains(&id)
            || s.locked.contains(&id)
            || world.link_of(id).is_some()
            || s.scene_of_entity(id) != self.owner
        {
            return false;
        }
        if zone == DropMode::Into && self.common_parent == Some(id) {
            return false;
        }
        let mut p = if zone == DropMode::Into {
            Some(id)
        } else {
            model.parent_of(world, id)
        };
        if p.is_some_and(|id| world.link_of(id).is_some()) {
            return false;
        }
        let mut seen = HashSet::new();
        while let Some(id) = p {
            if self.members.contains(&id) || !seen.insert(id) {
                return false;
            }
            p = model.parent_of(world, id);
        }
        true
    }
}
use crate::tree_controls::TreeAction;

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
    visible_ids: Option<HashSet<u64>>,
    rows: Vec<Row>,
    selection_order: Vec<u64>,
    visible_index: HashMap<u64, usize>,
    revision: u64,
    world_row: Option<usize>,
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
    fn parent_of(&self, world: &World, id: u64) -> Option<u64> {
        if let Some(Row::Entity { flat, .. }) = self.row_index(id).map(|i| self.rows[i]) {
            return self.flat[flat].parent;
        }
        world.parent_of_id(id)
    }
    fn row_index(&self, id: u64) -> Option<usize> {
        self.visible_index.get(&id).copied()
    }
    /// Entity-only interval for Shift selection. The World row is selectable
    /// but is not an entity, including in an additive scene in the middle.
    pub(super) fn selection_range(&self, first: u64, last: u64) -> Option<&[u64]> {
        let entity_index = |id| {
            self.row_index(id)
                .map(|row| row - usize::from(self.world_row.is_some_and(|world| world < row)))
        };
        let a = entity_index(first)?;
        let b = entity_index(last)?;
        self.selection_order.get(a.min(b)..=a.max(b))
    }
    fn cursor_at(&self, i: usize) -> Cursor {
        match self.rows[i] {
            Row::World => Cursor::World,
            Row::Entity { flat, .. } => Cursor::Entity(self.flat[flat].id),
        }
    }
    fn cursor_index(&self, cursor: Cursor) -> Option<usize> {
        match cursor {
            Cursor::World => self.world_row,
            Cursor::Entity(id) => self.row_index(id),
        }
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
        // Gameplay components can change without altering the hierarchy.
        let interaction = interaction_filter(world, &self.flat, query);
        let filter_by_name = interaction.is_none() && !query.is_empty();
        let visible_ids = if let Some(mut matches) = interaction {
            if let Some(visible) = camera {
                matches.retain(|id| visible.contains(id));
            }
            Some(matches)
        } else {
            camera
        };
        if !topology_dirty && !visibility_dirty && visible_ids == self.visible_ids {
            return;
        }
        self.revision = self.revision.wrapping_add(1);
        self.visible_ids = visible_ids;
        self.query.clear();
        self.query.push_str(query);
        self.expanded.clone_from(&outliner.expanded);
        self.active_scene = session.active_scene;
        self.scene_handles.clear();
        self.scene_handles
            .extend(session.scenes.iter().map(|s| s.handle));
        self.rows.clear();
        self.selection_order.clear();
        self.visible_index.clear();
        self.world_row = None;
        let needle = query.to_lowercase();
        let mut stack = Vec::new();
        for &handle in &self.scene_handles {
            if handle == self.active_scene {
                self.world_row = Some(self.rows.len());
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
                    || self
                        .visible_ids
                        .as_ref()
                        .is_some_and(|c| !c.contains(&flat.id))
                {
                    continue;
                }
                if filter_by_name {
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
                self.visible_index.insert(flat.id, self.rows.len());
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
    let mut root_drop = false;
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
                session.outliner.cursor = Some(Cursor::Entity(id));
            }
            let keyboard_reveal = dispatch(ui, world, session, model);
            if let Some(i) = keyboard_reveal {
                ui.scroll_to_rect_animation(
                    row_rect(i, h),
                    None,
                    egui::style::ScrollAnimation::none(),
                );
            }
            if let Some(id) = reveal {
                if let Some(i) = model.row_index(id).filter(|_| keyboard_reveal.is_none()) {
                    ui.scroll_to_rect(row_rect(i, h), None);
                }
                if session.reveal_entity == Some(id) {
                    session.reveal_entity = None;
                }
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
                if session.outliner.cursor == Some(model.cursor_at(i)) {
                    TreeFocus::existing(focus_id()).paint_cursor(ui, row_rect(i, h));
                }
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
                            model,
                        );
                    }
                }
            }
            let footer = row_rect(model.rows.len(), 48.0);
            let blank = Rect::from_min_max(
                egui::pos2(origin.x, footer.top()),
                egui::pos2(
                    origin.x + width,
                    ui.clip_rect().bottom().max(footer.bottom()),
                ),
            );
            if let Some(drag) = egui::DragAndDrop::payload::<TreeDrag>(ui.ctx()) {
                root_drop =
                    ui.rect_contains_pointer(blank) && drag.can_hover(world, session, model, None);
                if root_drop {
                    DropMode::Into.paint(ui, blank.intersect(ui.clip_rect()));
                }
            }
            if ui.is_rect_visible(footer)
                && ui
                    .interact(footer, ui.id().with("empty_tree"), Sense::click())
                    .clicked()
            {
                session.clear_entity_selection();
                session.extra_selected.clear();
                session.outliner.cursor = None;
                TreeFocus::existing(focus_id()).claim(ui);
            }
        });
    // The source widget may no longer be submitted after scrolling during a drag.
    // Finish once, after the target row has been hit-tested, using stable entity IDs.
    if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary))
        && egui::DragAndDrop::has_payload_of_type::<TreeDrag>(ui.ctx())
    {
        if let Some(drag) = egui::DragAndDrop::take_payload::<TreeDrag>(ui.ctx()) {
            if EditorSession::entity_slot_of_id(world, drag.grabbed).is_none()
                || session.locked.contains(&drag.grabbed)
            {
                return;
            }
            let ids = &drag.ids;
            match session.outliner.drop_target.take() {
                Some(t) if t != drag.grabbed => {
                    let mode = session.outliner.drop_mode.take().unwrap_or(DropMode::Into);
                    drop_at(world, session, ids, t, mode);
                }
                None if root_drop && drop_allowed(world, session, ids, None) => {
                    reparent_many(world, session, ids, None)
                }
                _ => {}
            }
        }
    }
}
fn dispatch(
    ui: &egui::Ui,
    world: &mut World,
    session: &mut EditorSession,
    model: &HierarchyRows,
) -> Option<usize> {
    let focus = TreeFocus::new(ui, focus_id());
    if session.outliner.renaming.is_some() || !focus.active(ui) {
        return None;
    }
    let current = || {
        session
            .outliner
            .cursor
            .and_then(|id| model.cursor_index(id))
            .or_else(|| session.anchor_id(world).and_then(|id| model.row_index(id)))
            .or_else(|| {
                if session.world_selected() {
                    model.cursor_index(Cursor::World)
                } else {
                    None
                }
            })
    };
    if !world.playing && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::F2)) {
        let index = current()?;
        if let Cursor::Entity(id) = model.cursor_at(index) {
            if !session.locked.contains(&id) {
                start_rename(world, session, id);
            }
        }
        return Some(index);
    }
    let key = focus.input(ui, true)?;
    let action = key.resolve_indexed(
        model.rows.len(),
        current(),
        |i| match model.rows[i] {
            Row::World => 0,
            Row::Entity { depth, .. } => depth,
        },
        |i| match model.rows[i] {
            Row::World => None,
            Row::Entity { flat, .. } => (!model.children[flat].is_empty()
                && (model.query.is_empty() || key.key != egui::Key::ArrowLeft))
                .then(|| !model.query.is_empty() || model.expanded.contains(&model.flat[flat].id)),
        },
        |i| match model.rows[i] {
            Row::World => None,
            Row::Entity { flat, .. } => model.flat[flat].parent.and_then(|id| model.row_index(id)),
        },
    )?;
    let i = match action {
        TreeAction::Select(i, _) | TreeAction::SetOpen(i, _) | TreeAction::Activate(i) => i,
    };
    let cursor = model.cursor_at(i);
    session.outliner.cursor = Some(cursor);
    match (action, cursor) {
        (TreeAction::Select(_, mode), Cursor::World) => {
            if mode == SelectionMode::Replace {
                session.select_world();
            }
        }
        (TreeAction::Select(_, mode), Cursor::Entity(id)) => {
            if let Row::Entity { flat, .. } = model.rows[i] {
                navigation::select(world, session, model.flat[flat].node, id, mode, model);
            }
        }
        (TreeAction::SetOpen(_, open), Cursor::Entity(id)) => {
            if session.outliner.search.trim().is_empty() {
                if open {
                    session.outliner.expanded.insert(id);
                } else {
                    session.outliner.expanded.remove(&id);
                }
            }
        }
        (TreeAction::Activate(_), Cursor::Entity(id)) => {
            if let Row::Entity { flat, .. } = model.rows[i] {
                navigation::activate(world, session, model.flat[flat].node, id);
            }
        }
        (TreeAction::Activate(_), Cursor::World) => session.select_world(),
        _ => {}
    }
    Some(i)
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
    fn drag_preview_rejects_replaced_topology_and_live_locks_before_commit() {
        let scene = crate::scene::SceneData::demo();
        let mut world = World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.reset_scenes("tree.ges".into(), &scene, &world);
        let ids: Vec<_> = world
            .instances
            .iter()
            .filter(|v| v.parent.is_none())
            .map(|v| v.id)
            .take(2)
            .collect();
        let (source, target) = (ids[0], ids[1]);
        let mut model = HierarchyRows::default();
        let vp = Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.));
        model.refresh(&world, &session, vp);
        let drag = TreeDrag::begin(&world, &session, &model, source);
        let onto = Some((target, DropMode::Into));
        assert!(drag.can_hover(&world, &session, &model, onto));
        session.locked.insert(source);
        assert!(!drag.can_hover(&world, &session, &model, onto));
        session.locked.clear();
        // A visibility/topology replacement can occur with unchanged entity IDs.
        session.outliner.search = "unlikely-name".into();
        model.refresh(&world, &session, vp);
        assert!(!drag.can_hover(&world, &session, &model, onto));
        session.outliner.search.clear();
        model.refresh(&world, &session, vp);
        let renewed = TreeDrag::begin(&world, &session, &model, source);
        world.touch();
        assert!(!renewed.can_hover(&world, &session, &model, onto));
    }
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
    fn escape_filter_reveals_nested_rows_and_tracks_component_edits() {
        let scene = crate::scene::SceneData::demo();
        let mut world = World::from_scene(&scene);
        let mut session = crate::editor::test_session();
        session.reset_scenes("tree.ges".into(), &scene, &world);
        let parent = world.instances[0].id;
        let child = world.instances[1].id;
        world.instances[0].parent = None;
        world.instances[1].parent = Some(parent);
        world.instances[1].interactable = Some(crate::scene::Interactable {
            kind: crate::scene::InteractionKind::Pickup,
            ..Default::default()
        });
        session.outliner.search = "@pickup".into();
        let mut model = HierarchyRows::default();
        let viewport = Rect::from_min_size(Pos2::ZERO, vec2(1280., 720.));
        model.refresh(&world, &session, viewport);
        assert_eq!(model.selection_order, [parent, child]);
        world.instances[1].interactable = None;
        model.refresh(&world, &session, viewport);
        assert!(model.selection_order.is_empty());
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
                m.visible_ids.as_ref(),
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
