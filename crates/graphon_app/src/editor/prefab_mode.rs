//! A Prefab Stage owns its world. The scene being edited stays alive, unchanged,
//! including its additive membership, open tools, undo stack and editor camera.
use super::{EditorSession, GuardAction, PendingGuard};
use crate::{
    asset_ids::AssetRegistry,
    scene::{GesPatch, GesRef, SceneData},
    world::{prefab_graph as graph, World},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};

pub(super) struct PrefabStage {
    original: Box<EditorSession>,
    world: Box<World>,
    draft: Draft,
}

struct Draft {
    root: PathBuf,
    source: GesRef,
    bytes: Arc<[u8]>,
    deps: BTreeMap<String, Arc<[u8]>>,
    view: SceneData,
    packed: bool,
    base: Option<GesRef>,
    nested_projection: bool,
}

impl Draft {
    fn open(root: &Path, rel: &str, origin: &World) -> Result<(Self, World), String> {
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let source = GesRef {
            uid: origin.assets.uid_of(rel).unwrap_or(0),
            path: rel.into(),
        };
        let revision = graph::resolve_at(&origin.assets, &root, &source)?;
        let base = graph::variant_base(&revision.source_bytes)?;
        let nested_projection = base.is_none() && graph::is_composite(&revision.source_bytes)?;
        // A mod's shadowing source must never be written into base assets.
        if let Some(m) = crate::asset_mounts::active() {
            if revision.dependencies.keys().any(|key| m.is_mod_file(key)) {
                return Err(
                    "Префаб переопределён модом: источник доступен только для чтения".into(),
                );
            }
        }
        let mut world = World::from_scene_in(&revision.template, &origin.assets);
        world.apply_render_prefs(&origin.render_prefs());
        world.project = origin.project.clone();
        world.project_path = origin.project_path.clone();
        // Empty by design: global shortcuts must not persist a stage camera or
        // directory as the last scene. Its display name lives on the session.
        world.scene_path.clear();
        let mut view = SceneData::from_world(&world);
        view.prefab_packed = revision.template.prefab_packed;
        Ok((
            Self {
                root,
                source,
                bytes: revision.source_bytes,
                deps: revision.dependencies,
                packed: view.prefab_packed,
                view,
                base,
                nested_projection,
            },
            world,
        ))
    }

    fn save(&mut self, world: &World) -> Result<(), String> {
        let reg = &world.assets;
        let actual_rel = reg
            .path_of(self.source.uid)
            .filter(|_| self.source.uid != 0)
            .unwrap_or(&self.source.path);
        if actual_rel != self.source.path || !self.deps.contains_key(actual_rel) {
            return Err(
                "Исходный префаб перемещён. Перечитайте Prefab Mode перед сохранением".into(),
            );
        }
        if crate::asset_mounts::active()
            .is_some_and(|m| self.deps.keys().any(|key| m.is_mod_file(key)))
        {
            return Err("Один из источников переопределён модом; сохранение отменено".into());
        }
        if graph::resolve_at(reg, &self.root, &self.source)?.dependencies != self.deps {
            return Err("Источник или его зависимость изменились на диске. Обновите Prefab Mode перед сохранением".into());
        }
        let mut edited = SceneData::from_world(world);
        edited.camera = self.view.camera.clone(); // orbiting the stage is not an asset edit.
        edited.prefab_packed = self.packed;
        if !edited.scatter_fields.is_empty() || !self.view.scatter_fields.is_empty() {
            return Err(
                "Префабы с внешними данными расселения нельзя перезаписывать в Prefab Mode".into(),
            );
        }
        let candidate = if self.base.is_some() {
            self.variant_revision(reg, &edited)?
        } else {
            // A resolved nested hierarchy is a display projection, not the
            // author's source document. Never serialize its materialized IDs.
            if self.nested_projection && self.view != edited {
                return Err("Вложенный префаб открыт для просмотра. Для правки откройте исходный префаб или создайте вариант".into());
            }
            World::write_stage_revision(&self.bytes, &self.view, &edited, reg)?
        };
        let checked = graph::resolve_revision_at(reg, &self.root, &self.source, &candidate)?;
        if checked
            .dependencies
            .iter()
            .any(|(path, bytes)| path != actual_rel && self.deps.get(path) != Some(bytes))
        {
            return Err("Зависимость изменилась во время сохранения; перечитайте префаб".into());
        }
        {
            let other = World::from_scene_in(&checked.template, reg);
            let restored = SceneData::from_world(&other);
            if restored.to_ges(Some(reg)).nodes != edited.to_ges(Some(reg)).nodes
                || checked.template.prefab_packed != self.packed
            {
                return Err(
                    "Сохранённая структура не воспроизводит правку. Источник не изменён".into(),
                );
            }
        }
        let path = crate::asset_ids::checked_index_path(&self.root, &self.source.path)
            .ok_or("Недопустимый путь к префабу")?;
        if candidate.as_slice() != &*self.bytes {
            crate::scene::gei::replace_checked(&path, &self.bytes, &candidate)?;
        }
        self.bytes = checked.source_bytes;
        self.deps = checked.dependencies;
        self.view = edited;
        Ok(())
    }

    fn variant_revision(&self, reg: &AssetRegistry, edited: &SceneData) -> Result<Vec<u8>, String> {
        let mut patches = Vec::new();
        macro_rules! fields {
            ($kind:ident,$diff:path) => {{
                let before = self
                    .view
                    .$kind
                    .iter()
                    .map(|n| (n.id, n))
                    .collect::<BTreeMap<_, _>>();
                for node in &edited.$kind {
                    if let Some(old) = before.get(&node.id) {
                        for (prop, value) in $diff(old, node) {
                            patches.push(GesPatch::Set {
                                node: node.id,
                                prop,
                                value,
                            });
                        }
                    }
                }
            }};
        }
        fields!(objects, crate::scene::diff_object);
        fields!(lights, crate::scene::diff_light);
        fields!(groups, crate::scene::diff_group);
        fields!(decals, crate::scene::diff_decal);
        fields!(audio, crate::scene::diff_audio);
        fields!(particles, crate::scene::diff_particles);
        let mut proof = self.view.clone();
        proof.apply_spawn_patches(&patches, reg)?;
        proof.prefab_packed = self.packed;
        if proof != *edited {
            return Err("Изменение не представимо переопределением варианта. Откройте базовый префаб; файл не изменён".into());
        }
        let mut bytes = self.bytes.to_vec();
        for p in &patches {
            bytes = graph::write_variant_property(&bytes, p)?
                .ok_or("Источник больше не является вариантом")?;
        }
        if self.packed != self.view.prefab_packed {
            let mut raw: serde_yaml_ng::Value =
                serde_yaml_ng::from_slice(&bytes).map_err(|e| e.to_string())?;
            raw["scene"]["prefab_packed"] = serde_yaml_ng::Value::Bool(self.packed);
            bytes = serde_yaml_ng::to_string(&raw)
                .map_err(|e| e.to_string())?
                .into_bytes();
        }
        Ok(bytes)
    }
}

impl EditorSession {
    pub fn in_prefab_stage(&self) -> bool {
        self.prefab_stage.is_some()
    }
    pub(super) fn block_stage_scene_command(&mut self) -> bool {
        if self.in_prefab_stage() {
            self.add_toast(
                crate::toast::Kind::Warn,
                "Сначала выйдите из Prefab Mode в сцену",
            );
            true
        } else {
            false
        }
    }
    pub(crate) fn request_prefab_stage(&mut self, rel: &str) {
        if !self.block_stage_scene_command() {
            self.pending_prefab_open = Some(rel.to_owned());
        }
    }
    pub(super) fn poll_prefab_stage(&mut self, world: &mut World) {
        let Some(rel) = self.pending_prefab_open.take() else {
            return;
        };
        let m = crate::asset_mounts::active();
        let root = m
            .as_ref()
            .map_or_else(|| Path::new(crate::asset_ids::ASSETS_ROOT), |m| m.base());
        if let Err(e) = self.enter_prefab_stage(world, root, &rel) {
            self.add_toast(crate::toast::Kind::Error, e);
        }
    }
    fn enter_prefab_stage(
        &mut self,
        world: &mut World,
        root: &Path,
        rel: &str,
    ) -> Result<(), String> {
        if self.in_prefab_stage()
            || world.playing
            || self.sequence_editor.preview
            || self.pending_guard.is_some()
        {
            return Err("Завершите текущий режим перед открытием Prefab Mode".into());
        }
        let (draft, stage_world) = Draft::open(root, rel, world)?;
        let mut next = Box::new(super::empty_editor_session());
        next.apply_ui_settings(&self.ui_snapshot(), &self.viewport_snapshot(), false, false);
        next.window = self.window.clone();
        next.window_prefs = self.window_prefs.clone();
        next.editor_cam = self.editor_cam.clone();
        next.hotkey_rebinds = self.hotkey_rebinds.clone();
        next.browser.settings = self.browser.settings.clone();
        next.browser.settings.transient = true;
        next.visible = true;
        next.outliner.open = true;
        next.details.open = true;
        next.reset_scenes(draft.source.path.clone(), &draft.view, &stage_world);
        let mut old_world = Box::new(stage_world);
        std::mem::swap(&mut old_world.asset_db, &mut world.asset_db);
        std::mem::swap(&mut *old_world, world);
        std::mem::swap(&mut *next, self);
        self.prefab_stage = Some(Box::new(PrefabStage {
            original: next,
            world: old_world,
            draft,
        }));
        Ok(())
    }
    pub(super) fn leave_prefab_stage(&mut self, world: &mut World) {
        if let Some(mut stage) = self.prefab_stage.take() {
            std::mem::swap(&mut stage.world.asset_db, &mut world.asset_db);
            stage.world.assets = world.assets.clone();
            // Routing belongs to the user, not to the temporary prefab world.
            stage.original.wire_routing = self.wire_routing;
            stage.original.wire_typed = self.wire_typed;
            stage.original.wire_arrows = self.wire_arrows;
            std::mem::swap(&mut *stage.original, self);
            std::mem::swap(&mut *stage.world, world);
            world.queue_all_prefab_reloads();
        }
    }
    pub(crate) fn restore_clean_prefab_before_quit(&mut self, world: &mut World) {
        if self.in_prefab_stage() && !self.any_dirty() && self.pending_guard.is_none() {
            self.leave_prefab_stage(world);
        }
    }
    pub(super) fn save_prefab_stage(&mut self, world: &World) -> bool {
        if world.playing || self.sequence_editor.preview {
            return false;
        }
        let Some(stage) = self.prefab_stage.as_mut() else {
            return false;
        };
        match stage.draft.save(world) {
            Ok(()) => {
                self.active_scene_mut().dirty = false;
                self.add_toast(crate::toast::Kind::Success, "Префаб сохранён");
                true
            }
            Err(e) => {
                self.add_toast(crate::toast::Kind::Error, e);
                false
            }
        }
    }
    pub(super) fn reload_prefab_stage(&mut self, world: &mut World) {
        let Some(stage) = self.prefab_stage.as_ref() else {
            return;
        };
        let source = &stage.draft.source;
        let rel = world
            .assets
            .path_of(source.uid)
            .filter(|_| source.uid != 0)
            .unwrap_or(&source.path);
        match Draft::open(&stage.draft.root, rel, world) {
            Err(e) => self.add_toast(crate::toast::Kind::Error, e),
            Ok((draft, mut fresh)) => {
                std::mem::swap(&mut fresh.asset_db, &mut world.asset_db);
                *world = fresh;
                self.clear_entity_selection();
                self.extra_selected.clear();
                self.undo.clear();
                self.redo.clear();
                self.gizmo_drag = None;
                self.reset_scenes(draft.source.path.clone(), &draft.view, world);
                self.prefab_stage.as_mut().unwrap().draft = draft;
            }
        }
    }
    fn stage_action(&mut self, world: &mut World, action: GuardAction) {
        if self.any_dirty() {
            self.pending_guard = Some(PendingGuard { action });
        } else {
            match action {
                GuardAction::LeavePrefab => self.leave_prefab_stage(world),
                GuardAction::ReloadPrefab => self.reload_prefab_stage(world),
                _ => unreachable!(),
            }
        }
    }
    pub(super) fn prefab_stage_toolbar(
        &mut self,
        ui: &mut egui::Ui,
        world: &mut World,
    ) -> Option<egui::Rect> {
        let dirty = self.any_dirty();
        let stage = self.prefab_stage.as_mut()?;
        let mut leave = false;
        let mut save = false;
        let mut reload = false;
        let mut changed = false;
        let response=egui::Panel::top("prefab_stage_toolbar").resizable(false).show(ui,|ui|{
            ui.horizontal_wrapped(|ui|{
                leave=ui.button("← В сцену").clicked();
                ui.strong("Prefab Mode");
                let name=Path::new(&stage.draft.source.path).file_name().unwrap_or_default().to_string_lossy();
                ui.label(format!("{name}{}",if dirty{" *"}else{""})).on_hover_text(&stage.draft.source.path);
                if let Some(base)=&stage.draft.base {ui.label("Вариант").on_hover_text(&base.path);}
                if stage.draft.nested_projection {
                    ui.label("Только просмотр").on_hover_text("Откройте вложенный источник или создайте вариант, чтобы редактировать свойства.");
                }
                save=ui.add_enabled(!stage.draft.nested_projection,egui::Button::new("Сохранить")).clicked();
                reload=ui.button("Перечитать").on_hover_text("Заново открыть сохранённую версию источника").clicked();
                changed=ui.add_enabled(!stage.draft.nested_projection,egui::Checkbox::new(&mut stage.draft.packed,"Packed Prefab")).on_hover_text("Объединить совместимые статические меши для GPU Instancing. Остальное рисуется обычным путём.").changed();
            });
        });
        if changed {
            self.mark_dirty();
        }
        if save {
            self.save_prefab_stage(world);
        }
        if leave {
            self.stage_action(world, GuardAction::LeavePrefab);
        }
        if reload {
            self.stage_action(world, GuardAction::ReloadPrefab);
        }
        Some(response.response.rect)
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;
    use std::{fs, path::PathBuf};
    fn fixture() -> (PathBuf, EditorSession, World) {
        let root = std::env::temp_dir().join(format!(
            "graphon-stage-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::write(
            root.join("house.gesp"),
            include_bytes!("../../../../assets/prefabs/house.gesp"),
        )
        .unwrap();
        let data = SceneData::empty();
        let world = World::from_scene(&data);
        let mut session = super::super::test_session();
        session.scene_path = "original.ges".into();
        session.reset_scenes("original.ges".into(), &data, &world);
        session.active_scene_mut().dirty = true;
        (root, session, world)
    }
    #[test]
    fn stage_edits_source_only_and_restores_dirty_origin() {
        let (root, mut s, mut w) = fixture();
        let serial = w.scene_serial;
        let old_view = w.editor_camera_prefs();
        s.enter_prefab_stage(&mut w, &root, "house.gesp").unwrap();
        assert_ne!(w.scene_serial, serial);
        w.instances[0].name = "Roof revisited".into();
        s.active_scene_mut().dirty = true;
        s.save_scene(&w);
        assert!(fs::read_to_string(root.join("house.gesp"))
            .unwrap()
            .contains("Roof revisited"));
        assert!(!s.any_dirty());
        s.leave_prefab_stage(&mut w);
        assert_eq!(s.scene_path, "original.ges");
        assert_eq!(w.scene_serial, serial);
        assert_eq!(w.editor_camera_prefs(), old_view);
        assert!(s.any_dirty());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn wire_routing_survives_exit_from_isolated_prefab_stage() {
        use crate::editor_settings::WireRoutingStyle;
        let (root, mut session, mut world) = fixture();
        session.wire_routing = WireRoutingStyle::Organic;
        session.wire_arrows = false;
        session.enter_prefab_stage(&mut world, &root, "house.gesp").unwrap();
        assert_eq!(session.wire_routing, WireRoutingStyle::Organic);
        assert!(session.wire_typed && !session.wire_arrows);
        session.wire_routing = WireRoutingStyle::Bus;
        session.wire_arrows = true;
        session.wire_typed = false;
        session.leave_prefab_stage(&mut world);
        assert_eq!(session.ui_snapshot().wire_routing, WireRoutingStyle::Bus);
        assert!(!session.wire_typed && session.wire_arrows);
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn conflicting_source_change_cannot_be_overwritten_by_ctrl_s() {
        let (root, mut s, mut w) = fixture();
        s.enter_prefab_stage(&mut w, &root, "house.gesp").unwrap();
        fs::write(root.join("house.gesp"), b"external revision").unwrap();
        w.instances[0].name = "changed".into();
        s.active_scene_mut().dirty = true;
        s.save_scene(&w);
        assert_eq!(
            fs::read(root.join("house.gesp")).unwrap(),
            b"external revision"
        );
        assert!(s.any_dirty());
        s.new_scene(&mut w);
        assert!(s.in_prefab_stage());
        assert_eq!(w.instances[0].name, "changed");
        s.leave_prefab_stage(&mut w);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn variant_stage_publishes_overrides_not_expanded_nodes_and_checks_base_revision() {
        let (root, mut session, mut world) = fixture();
        let base = crate::scene::GesRef {
            uid: 0,
            path: "house.gesp".into(),
        };
        let variant = super::graph::variant_bytes(&base, &[]).unwrap();
        fs::write(root.join("variant.gesp"), variant).unwrap();
        let base_bytes = fs::read(root.join("house.gesp")).unwrap();
        session
            .enter_prefab_stage(&mut world, &root, "variant.gesp")
            .unwrap();
        world.instances[0].name = "Edited in variant only".into();
        assert!(session.save_prefab_stage(&world));
        let path = root.join("variant.gesp");
        let saved = fs::read(&path).unwrap();
        let raw: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&saved).unwrap();
        assert!(raw["prefab_variant"]["patches"]
            .as_sequence()
            .is_some_and(|p| !p.is_empty()));
        assert!(raw["nodes"].as_sequence().is_none_or(Vec::is_empty));
        assert_eq!(fs::read(root.join("house.gesp")).unwrap(), base_bytes);
        let mut external = base_bytes;
        external.extend_from_slice(b"\n# external base revision\n");
        fs::write(root.join("house.gesp"), external).unwrap();
        world.instances[0].name = "Stale base should fail".into();
        assert!(!session.save_prefab_stage(&world));
        assert_eq!(fs::read(&path).unwrap(), saved);
        session.reload_prefab_stage(&mut world);
        assert!(world
            .instances
            .iter()
            .any(|o| o.name == "Edited in variant only"));
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn nested_stage_refuses_to_flatten_a_child() {
        let (root, mut session, mut world) = fixture();
        let mut doc = SceneData::empty().to_ges(None);
        let mut instance = crate::scene::GesNode::bare(
            64,
            "linked",
            crate::scene::GesKind::Instance,
            Default::default(),
        );
        instance.instance = Some(crate::scene::GesInstance {
            source: crate::scene::GesRef {
                uid: 0,
                path: "house.gesp".into(),
            },
            patches: vec![],
        });
        doc.nodes.push(instance);
        let bytes = serde_yaml_ng::to_string(&doc).unwrap().into_bytes();
        fs::write(root.join("nested.gesp"), &bytes).unwrap();
        session
            .enter_prefab_stage(&mut world, &root, "nested.gesp")
            .unwrap();
        world.instances[0].name = "No flattened child".into();
        assert!(!session.save_prefab_stage(&world));
        assert_eq!(fs::read(root.join("nested.gesp")).unwrap(), bytes);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn quit_restores_origin_then_guards_its_own_unsaved_edits() {
        let (root, mut session, mut world) = fixture();
        let serial = world.scene_serial;
        let old_source = fs::read(root.join("house.gesp")).unwrap();
        session
            .enter_prefab_stage(&mut world, &root, "house.gesp")
            .unwrap();
        assert!(
            world.scene_path.is_empty(),
            "a transient stage cannot own saved bookmarks"
        );
        assert!(session.browser.settings.transient);
        world.instances[0].name = "Unsaved".into();
        session.mark_dirty();
        session.pending_guard = Some(PendingGuard {
            action: GuardAction::Quit,
        });
        session.resolve_guard(&mut world, false); // discard stage, not original
        assert!(!session.in_prefab_stage());
        assert_eq!(world.scene_serial, serial);
        assert!(matches!(
            session.pending_guard.as_ref().map(|g| &g.action),
            Some(GuardAction::Quit)
        ));
        assert!(!session.quit_confirmed);
        assert!(session.any_dirty());
        session.cancel_guard();
        assert_eq!(session.scene_path, "original.ges");
        assert_eq!(fs::read(root.join("house.gesp")).unwrap(), old_source);
        session
            .enter_prefab_stage(&mut world, &root, "house.gesp")
            .unwrap();
        session.restore_clean_prefab_before_quit(&mut world);
        assert!(!session.in_prefab_stage());
        assert!(session.any_dirty());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn toolbar_back_click_prompts_and_cancel_retains_scratch_edits() {
        let (root, mut session, mut world) = fixture();
        session
            .enter_prefab_stage(&mut world, &root, "house.gesp")
            .unwrap();
        world.instances[0].name = "Pending".into();
        session.mark_dirty();
        let ctx = egui::Context::default();
        let mut frame = |events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(360., 350.),
                )),
                events,
                ..Default::default()
            };
            let mut out = ctx.run_ui(raw, |ui| {
                session.prefab_stage_toolbar(ui, &mut world);
            });
            let buttons: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| {
                    if let egui::Shape::Text(t) = &s.shape {
                        let r = egui::Rect::from_min_size(t.pos, t.galley.size());
                        if s.clip_rect.contains(r.center()) {
                            return Some((t.galley.job.text.clone(), r.center()));
                        }
                    }
                    None
                })
                .collect();
            out.textures_delta.clear();
            buttons
        };
        frame(vec![]);
        let labels = frame(vec![]);
        for name in [
            "Prefab Mode",
            "house.gesp *",
            "Сохранить",
            "Перечитать",
            "Packed Prefab",
        ] {
            assert!(
                labels.iter().any(|(s, _)| s == name),
                "missing {name}: {labels:?}"
            );
        }
        let pos = labels.iter().find(|(s, _)| s == "← В сцену").unwrap().1;
        for pressed in [true, false] {
            frame(vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]);
        }
        assert!(matches!(
            session.pending_guard.as_ref().map(|g| &g.action),
            Some(GuardAction::LeavePrefab)
        ));
        session.cancel_guard();
        assert!(session.in_prefab_stage() && session.any_dirty());
        assert_eq!(world.instances[0].name, "Pending");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn reparent_does_not_discard_opaque_fields_in_removed_subtree() {
        let (root, mut session, mut world) = fixture();
        let path = root.join("house.gesp");
        let before = fs::read(&path).unwrap();
        let mut raw: serde_yaml_ng::Value = serde_yaml_ng::from_slice(&before).unwrap();
        raw["nodes"][0]["children"][0]["vendor_marker"] = "untouched".into();
        let opaque = serde_yaml_ng::to_string(&raw).unwrap().into_bytes();
        fs::write(&path, &opaque).unwrap();

        session
            .enter_prefab_stage(&mut world, &root, "house.gesp")
            .unwrap();
        let i = world.instances.iter().position(|o| o.id == 102).unwrap();
        world.set_parent(i, None).unwrap();
        session.mark_dirty();
        assert!(!session.save_prefab_stage(&world));
        assert_eq!(fs::read(&path).unwrap(), opaque);
        assert!(session.any_dirty());

        // With no opaque subtree, the same operation must be allowed.
        fs::write(&path, &before).unwrap();
        session.reload_prefab_stage(&mut world);
        let i = world.instances.iter().position(|o| o.id == 102).unwrap();
        world.set_parent(i, None).unwrap();
        session.mark_dirty();
        assert!(session.save_prefab_stage(&world));
        let raw: serde_yaml_ng::Value =
            serde_yaml_ng::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert!(raw["nodes"]
            .as_sequence()
            .unwrap()
            .iter()
            .any(|n| n["id"].as_u64() == Some(102)));
        assert!(!session.any_dirty());
        session.leave_prefab_stage(&mut world);
        fs::remove_dir_all(root).unwrap();
    }
}
