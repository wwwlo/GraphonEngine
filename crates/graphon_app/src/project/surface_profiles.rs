//! Profile identity is independent of its display name. Old projects keep
//! name bindings until an author explicitly edits the catalog or a binding.
use super::{ProjectSettings, SurfaceDefinition, SurfaceSoundSet};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SurfaceEvent {
    Walk,
    Run,
    Land,
    Impact,
}

#[derive(Clone, Copy, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct SurfacePhysics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub friction: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restitution: Option<f32>,
}

impl SurfacePhysics {
    fn is_empty(&self) -> bool {
        self.friction.is_none() && self.restitution.is_none()
    }
    fn inherit(&mut self, parent: Self) {
        self.friction = self
            .friction
            .or(parent.friction.filter(|v| v.is_finite() && *v >= 0.0));
        self.restitution = self
            .restitution
            .or(parent.restitution.filter(|v| (0.0..=1.0).contains(v)));
    }
}

fn zero(uid: &u64) -> bool {
    *uid == 0
}

#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct SurfaceProfile {
    #[serde(default, skip_serializing_if = "zero")]
    pub uid: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_uid: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub aliases: Vec<String>,
    /// Set bits include intentional silence (an empty local sound set).
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub sound_overrides: BTreeSet<SurfaceEvent>,
    #[serde(default, skip_serializing_if = "SurfaceSoundSet::is_default")]
    pub impact: SurfaceSoundSet,
    #[serde(default, skip_serializing_if = "SurfacePhysics::is_empty")]
    pub physics: SurfacePhysics,
}

impl SurfaceProfile {
    pub(super) fn is_empty(&self) -> bool {
        *self == Self::default()
    }
}

impl SurfaceDefinition {
    pub fn binding_key(&self) -> String {
        if self.profile.uid == 0 {
            self.name.clone()
        } else {
            format!("surface:{:016x}", self.profile.uid)
        }
    }
    pub fn sound(&self, event: SurfaceEvent) -> &SurfaceSoundSet {
        match event {
            SurfaceEvent::Walk => &self.walk,
            SurfaceEvent::Run => &self.run,
            SurfaceEvent::Land => &self.land,
            SurfaceEvent::Impact => &self.profile.impact,
        }
    }
    pub fn sound_mut(&mut self, event: SurfaceEvent) -> &mut SurfaceSoundSet {
        match event {
            SurfaceEvent::Walk => &mut self.walk,
            SurfaceEvent::Run => &mut self.run,
            SurfaceEvent::Land => &mut self.land,
            SurfaceEvent::Impact => &mut self.profile.impact,
        }
    }
}

fn unique<T>(mut matches: impl Iterator<Item = T>) -> Option<T> {
    let first = matches.next()?;
    matches.next().is_none().then_some(first)
}

impl ProjectSettings {
    pub fn surface_definition(&self, reference: &str) -> Option<&SurfaceDefinition> {
        Self::lookup_surface(&self.surfaces, reference)
    }

    pub fn lookup_surface<'a>(
        surfaces: &'a [SurfaceDefinition],
        reference: &str,
    ) -> Option<&'a SurfaceDefinition> {
        if reference.is_empty() {
            return None;
        }
        if let Some(hex) = reference
            .strip_prefix("surface:")
            .filter(|hex| hex.len() == 16 && hex.bytes().all(|c| c.is_ascii_hexdigit()))
        {
            let uid = u64::from_str_radix(hex, 16).ok()?;
            return (uid != 0)
                .then(|| unique(surfaces.iter().filter(|s| s.profile.uid == uid)))
                .flatten();
        }
        unique(
            surfaces.iter().filter(|s| {
                s.name == reference || s.profile.aliases.iter().any(|a| a == reference)
            }),
        )
    }

    fn surface_by_uid(&self, uid: u64) -> Option<&SurfaceDefinition> {
        if uid == 0 {
            return None;
        }
        unique(self.surfaces.iter().filter(|s| s.profile.uid == uid))
    }

    /// On-demand bounded walk only on a real sound/contact/body creation.
    /// Even a completely overridden child fails closed on a malformed chain.
    fn walk_profile<'a>(
        &'a self,
        mut surface: &'a SurfaceDefinition,
        mut visit: impl FnMut(&'a SurfaceDefinition),
    ) -> Option<()> {
        for _ in 0..self.surfaces.len() {
            visit(surface);
            let Some(parent) = surface.profile.base_uid else {
                return Some(());
            };
            surface = self.surface_by_uid(parent)?;
        }
        None
    }

    pub fn resolved_surface_sound(
        &self,
        reference: &str,
        event: SurfaceEvent,
    ) -> Option<&SurfaceSoundSet> {
        self.sound_source(reference, event).map(|s| s.sound(event))
    }

    pub(super) fn sound_source(
        &self,
        reference: &str,
        event: SurfaceEvent,
    ) -> Option<&SurfaceDefinition> {
        let mut result = None;
        self.walk_profile(self.surface_definition(reference)?, |s| {
            if result.is_none()
                && (s.profile.base_uid.is_none() || s.profile.sound_overrides.contains(&event))
            {
                result = Some(s);
            }
        })?;
        result
    }

    /// Legacy implicit empty sets use project default. An explicit silent override does not.
    pub(crate) fn playback_surface_sound<'a>(
        &'a self,
        reference: &'a str,
        event: SurfaceEvent,
    ) -> Option<(&'a str, &'a SurfaceSoundSet)> {
        if let Some(source) = self.sound_source(reference, event) {
            let set = source.sound(event);
            if !set.clips.is_empty()
                || source.profile.sound_overrides.contains(&event)
                || reference == self.default_surface
            {
                return Some((reference, set));
            }
        }
        self.resolved_surface_sound(&self.default_surface, event)
            .map(|s| (self.default_surface.as_str(), s))
    }

    pub fn resolved_surface_physics(&self, reference: &str) -> Option<SurfacePhysics> {
        let mut result = SurfacePhysics::default();
        self.walk_profile(self.surface_definition(reference)?, |s| {
            result.inherit(s.profile.physics)
        })?;
        Some(result)
    }

    pub(crate) fn ensure_surface_uid(&mut self, index: usize) -> u64 {
        if self.surfaces[index].profile.uid == 0 {
            loop {
                let uid = crate::asset_ids::new_uid();
                if uid != 0 && !self.surfaces.iter().any(|s| s.profile.uid == uid) {
                    self.surfaces[index].profile.uid = uid;
                    break;
                }
            }
        }
        self.surfaces[index].profile.uid
    }

    /// Preserve aliases for unopened scenes as well as currently loaded users.
    pub fn rename_surface(&mut self, index: usize, new_name: &str) -> Result<(), &'static str> {
        let new_name = new_name.trim();
        let surface = self.surfaces.get(index).ok_or("Профиль не найден")?;
        if surface.name == new_name {
            return Ok(());
        }
        if new_name.is_empty() || new_name.starts_with("surface:") {
            return Err("Недопустимое имя поверхности");
        }
        if self.surfaces.iter().enumerate().any(|(i, s)| {
            i != index && (s.name == new_name || s.profile.aliases.iter().any(|a| a == new_name))
        }) {
            return Err("Имя или псевдоним уже занят");
        }
        self.ensure_surface_uid(index);
        let s = &mut self.surfaces[index];
        s.profile.aliases.retain(|a| a != new_name);
        let old = std::mem::replace(&mut s.name, new_name.to_owned());
        if !old.is_empty() && !s.profile.aliases.contains(&old) {
            s.profile.aliases.push(old);
        }
        Ok(())
    }

    pub fn set_surface_parent(
        &mut self,
        child: usize,
        parent: Option<usize>,
    ) -> Result<(), &'static str> {
        let node = self.surfaces.get(child).ok_or("Профиль не найден")?;
        let base = match parent {
            None => None,
            Some(i) => {
                let parent = self.surfaces.get(i).ok_or("Базовый профиль не найден")?;
                let mut cycle = false;
                if self
                    .walk_profile(parent, |p| cycle |= std::ptr::eq(p, node))
                    .is_none()
                    || cycle
                {
                    return Err("Цикл или отсутствующая база в цепочке наследования");
                }
                if parent.profile.uid != 0 && self.surface_by_uid(parent.profile.uid).is_none() {
                    return Err("Неоднозначный UID базового профиля");
                }
                Some(self.ensure_surface_uid(i))
            }
        };
        if self.surfaces[child].profile.base_uid != base {
            self.ensure_surface_uid(child);
            let s = &mut self.surfaces[child];
            if s.profile.base_uid.is_none() && base.is_some() {
                for event in [
                    SurfaceEvent::Walk,
                    SurfaceEvent::Run,
                    SurfaceEvent::Land,
                    SurfaceEvent::Impact,
                ] {
                    if !SurfaceSoundSet::is_default(s.sound(event)) {
                        s.profile.sound_overrides.insert(event);
                    }
                }
            }
            s.profile.base_uid = base;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
