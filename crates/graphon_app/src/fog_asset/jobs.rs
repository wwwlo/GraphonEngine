//! One job per editor; snapshots retain Arc mesh storage. Never join a previous worker on the frame thread.
use super::*;
use crate::{fog_bake, world::FogVolumeNode};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc::{self, Receiver, TryRecvError},
    Arc,
};
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum FogBakeStatus {
    Missing,
    Running { done: usize, total: usize },
    Ready,
    Stale,
    Error(String),
}
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    serial: u64,
    session: u64,
    node: u64,
    marker: u64,
    uid: u64,
    revision: u64,
}
impl Key {
    fn new(w: &World, id: u64, session: u64) -> Result<Self, String> {
        let n = w
            .fog_volume_nodes
            .iter()
            .find(|n| n.id == id && n.medium.mode == FogMediumMode::BakedVolume)
            .ok_or("baked fog node no longer exists")?;
        Ok(Self {
            serial: w.scene_serial,
            session,
            node: id,
            marker: fog_bake::marker(w, id),
            uid: n.medium.bake.baked_uid,
            revision: n.medium.bake.baked_fingerprint,
        })
    }
}
enum Complete {
    Staged(Staged),
    Publish(Staged),
    Checked(bool),
}
#[derive(Default)]
struct Control {
    cancel: AtomicBool,
    done: AtomicUsize,
    total: AtomicUsize,
}
struct Active {
    key: Key,
    read_only: bool,
    control: Arc<Control>,
    rx: Receiver<Result<Complete, String>>,
}
impl Drop for Active {
    fn drop(&mut self) {
        self.control.cancel.store(true, Ordering::Relaxed);
    }
}
impl Active {
    fn spawn(
        key: Key,
        read_only: bool,
        f: impl FnOnce(&Control) -> Result<Complete, String> + Send + 'static,
    ) -> Result<Self, String> {
        let control = Arc::new(Control::default());
        let worker = control.clone();
        let (tx, rx) = mpsc::sync_channel(1);
        std::thread::Builder::new()
            .name("fog-field".into())
            .spawn(move || {
                let _ = tx.send(f(&worker));
            })
            .map_err(|e| e.to_string())?;
        Ok(Self {
            key,
            read_only,
            control,
            rx,
        })
    }
}
pub(crate) struct FogBakeJobs {
    root: PathBuf,
    active: Option<Active>,
    retiring: Vec<Active>,
    checked: HashMap<u64, (Key, bool)>,
    errors: HashMap<u64, String>,
    stamp: Option<(u64, u64, u64, u64)>,
    pending: Vec<Key>,
    scene: Option<(u64, u64)>,
}
impl Default for FogBakeJobs {
    fn default() -> Self {
        Self::in_root(Path::new(asset_ids::ASSETS_ROOT))
    }
}
impl FogBakeJobs {
    pub(crate) fn in_root(root: &Path) -> Self {
        Self {
            root: root.into(),
            active: None,
            retiring: Vec::new(),
            checked: HashMap::new(),
            errors: HashMap::new(),
            stamp: None,
            pending: Vec::new(),
            scene: None,
        }
    }
    fn reap(&mut self) {
        self.retiring
            .retain(|a| matches!(a.rx.try_recv(), Err(TryRecvError::Empty)));
    }
    fn retire_active(&mut self) {
        if let Some(a) = self.active.take() {
            a.control.cancel.store(true, Ordering::Relaxed);
            self.retiring.push(a);
        }
    }
    fn scope(&mut self, w: &World, session: u64) {
        self.reap();
        let scene = (w.scene_serial, session);
        if self.scene != Some(scene) {
            self.retire_active();
            self.checked.clear();
            self.errors.clear();
            self.pending.clear();
            self.stamp = None;
            self.scene = Some(scene);
        }
    }
    pub(crate) fn start(&mut self, w: &World, id: u64, session: u64) -> Result<(), String> {
        self.scope(w, session);
        if self.active.as_ref().is_some_and(|a| !a.read_only) {
            return Err("another fog bake is running".into());
        }
        let key = Key::new(w, id, session)?;
        let b = &w
            .fog_volume_nodes
            .iter()
            .find(|n| n.id == id)
            .unwrap()
            .medium
            .bake;
        check_bake_budget(w, id, b.resolution, render_format(b.format))?;
        self.retire_active();
        if self.retiring.len() >= 2 {
            return Err("Fog cancellation still finishing; retry shortly".into());
        }
        let snap = fog_bake::snapshot(w, id)?;
        let root = self.root.clone();
        self.errors.remove(&id);
        self.active = Some(Active::spawn(key, false, move |c| {
            let input = snap.expand_with_cancel(&c.cancel)?;
            let out = fog_bake::bake(
                &input,
                fog_bake::DEFAULT_BUDGET,
                &c.cancel,
                |done, total| {
                    c.done.store(done, Ordering::Relaxed);
                    c.total.store(total.max(1), Ordering::Relaxed);
                },
            )?;
            let size = input.resolution;
            let format = render_format(input.format);
            drop(input);
            for s in &out.warnings {
                log::warn!("fog field {}: {}", key.node, s);
            }
            let f = codec::encode(1, out.fingerprint, size, format, &out.density)?;
            drop(out);
            if c.cancel.load(Ordering::Relaxed) {
                return Err("cancelled".into());
            }
            Staged::new(&root, f).map(Complete::Staged)
        })?);
        Ok(())
    }
    pub(crate) fn cancel(&mut self, id: u64) {
        if self.active.as_ref().is_some_and(|a| a.key.node == id) {
            self.retire_active();
            self.stamp = None;
        }
    }
    pub(crate) fn clear(&mut self, w: &mut World, id: u64) {
        self.cancel(id);
        self.errors.remove(&id);
        self.checked.remove(&id);
        if let Some(n) = w.fog_volume_nodes.iter_mut().find(|n| n.id == id) {
            n.medium.bake.baked_uid = 0;
            n.medium.bake.baked_fingerprint = 0;
            n.field = None;
            w.touch();
        }
    }
    pub(crate) fn status(&self, w: &World, id: u64) -> FogBakeStatus {
        if let Some(a) = self
            .active
            .as_ref()
            .filter(|a| a.key.node == id && !a.read_only)
        {
            return FogBakeStatus::Running {
                done: a.control.done.load(Ordering::Relaxed),
                total: a.control.total.load(Ordering::Relaxed).max(1),
            };
        }
        if let Some(e) = self.errors.get(&id) {
            return FogBakeStatus::Error(e.clone());
        }
        let Some(n) = w.fog_volume_nodes.iter().find(|n| n.id == id) else {
            return FogBakeStatus::Missing;
        };
        if n.medium.bake.baked_uid == 0 {
            return FogBakeStatus::Missing;
        }
        if n.field.is_none() {
            return FogBakeStatus::Error("поле не найдено или повреждено".into());
        }
        if self.checked.get(&id).is_some_and(|(k, ok)| {
            *ok && k.uid == n.medium.bake.baked_uid && k.revision == n.medium.bake.baked_fingerprint
        }) {
            FogBakeStatus::Ready
        } else {
            FogBakeStatus::Stale
        }
    }
    pub(crate) fn poll(&mut self, w: &mut World, session: u64) -> Vec<(u64, FogVolumeNode)> {
        self.scope(w, session);
        let mut undo = Vec::new();
        if let Some(result) = self.active.as_ref().and_then(|a| match a.rx.try_recv() {
            Ok(x) => Some(x),
            Err(TryRecvError::Disconnected) => Some(Err("fog worker disconnected".into())),
            Err(TryRecvError::Empty) => None,
        }) {
            let a = self.active.take().unwrap();
            let key = a.key;
            let current = Key::new(w, key.node, session).ok();
            if current == Some(key) {
                let result = result.and_then(|out| match out {
                    Complete::Checked(ok) => {
                        self.checked.insert(key.node, (key, ok));
                        Ok(())
                    }
                    Complete::Staged(stage) => {
                        let snap = fog_bake::snapshot(w, key.node)?;
                        self.active = Some(Active::spawn(key, false, move |c| {
                            let input = snap.expand_with_cancel(&c.cancel)?;
                            if fog_bake::fingerprint(&input) != stage.field.revision {
                                return Err(
                                    "fog bake input changed; previous field retained".into()
                                );
                            }
                            Ok(Complete::Publish(stage))
                        })?);
                        Ok(())
                    }
                    Complete::Publish(stage) => {
                        check_bake_budget(w, key.node, stage.field.size, stage.field.format)?;
                        let f = stage.publish(&self.root, &mut w.assets)?;
                        let n = w
                            .fog_volume_nodes
                            .iter_mut()
                            .find(|n| n.id == key.node)
                            .unwrap();
                        let before = n.clone();
                        n.medium.bake.baked_uid = f.uid;
                        n.medium.bake.baked_fingerprint = f.revision;
                        let saved = Key {
                            uid: f.uid,
                            revision: f.revision,
                            ..key
                        };
                        n.field = Some(f);
                        w.touch();
                        self.checked.insert(key.node, (saved, true));
                        self.errors.remove(&key.node);
                        undo.push((key.node, before));
                        Ok(())
                    }
                });
                if let Err(e) = result {
                    if a.read_only {
                        self.checked.insert(key.node, (key, false));
                    }
                    self.errors.insert(key.node, e);
                }
            } else if !a.read_only && current.is_some() {
                self.errors.insert(
                    key.node,
                    "источники изменились; предыдущее поле сохранено".into(),
                );
            }
            self.stamp = None;
        }
        let stamp = (
            w.scene_serial,
            session,
            w.scene_version,
            w.sg_graph_revision(),
        );
        if self.stamp != Some(stamp) {
            self.stamp = Some(stamp);
            self.pending.clear();
            self.checked
                .retain(|id, _| w.fog_volume_nodes.iter().any(|n| n.id == *id));
            for n in w
                .fog_volume_nodes
                .iter()
                .filter(|n| n.medium.mode == FogMediumMode::BakedVolume && n.field.is_some())
            {
                let Ok(key) = Key::new(w, n.id, session) else {
                    continue;
                };
                if self.checked.get(&n.id).is_none_or(|(old, _)| *old != key) {
                    self.checked.remove(&n.id);
                    self.pending.push(key);
                }
            }
        }
        if self.active.is_none() && self.retiring.len() < 2 {
            while let Some(k) = self.pending.pop() {
                let Ok(snap) = fog_bake::snapshot(w, k.node) else {
                    self.checked.insert(k.node, (k, false));
                    continue;
                };
                match Active::spawn(k, true, move |c| {
                    let input = snap.expand_with_cancel(&c.cancel)?;
                    Ok(Complete::Checked(
                        fog_bake::fingerprint(&input) == k.revision,
                    ))
                }) {
                    Ok(a) => {
                        self.active = Some(a);
                        break;
                    }
                    Err(e) => {
                        self.errors.insert(k.node, e);
                        self.checked.insert(k.node, (k, false));
                    }
                }
            }
        }
        undo
    }
}
