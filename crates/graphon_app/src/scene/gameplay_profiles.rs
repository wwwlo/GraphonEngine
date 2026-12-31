//! Shared component configuration (.gcp). A profile identifies its generated
//! .gcs by UID, not by filename. Objects keep only the link and local overrides.
use super::{GameplayFields, GameplaySchemaRegistry, GameplayValue, GesRef};
use crate::asset_ids::{ensure_uid, meta_kind_of, read_meta};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, btree_map::Entry};
use std::fs;
use std::io::Write;
use std::path::Path;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameplayProfile {
    pub schema: GesRef,
    pub component: String,
    #[serde(default)]
    pub values: GameplayFields,
}

fn safe_rel(path: &str) -> bool {
    !path.contains([':', '\\'])
        && path
            .split('/')
            .all(|segment| !matches!(segment, "" | "." | ".."))
}

impl GameplayProfile {
    fn check_identity(&self, name: &str, schema: &GesRef) -> Result<(), String> {
        if self.component != name || self.schema.uid == 0 || self.schema.uid != schema.uid {
            return Err(format!(
                "Профиль не принадлежит компоненту {name} (UID схемы {})",
                schema.uid
            ));
        }
        Ok(())
    }

    pub(crate) fn validate_shared_values(&self) -> Result<(), String> {
        if !safe_rel(&self.schema.path) || !self.schema.path.to_ascii_lowercase().ends_with(".gcs")
        {
            return Err("Недопустимый путь к схеме в профиле .gcp".into());
        }
        for (name, value) in &self.values {
            let mut invalid = !value.valid();
            value.visit_references(&mut |v| match v {
                GameplayValue::Entity(id) => invalid |= *id != 0,
                GameplayValue::Asset(a) => {
                    invalid |= !(a.uid == 0 && a.path.is_empty() || a.uid != 0 && safe_rel(&a.path))
                }
                _ => {}
            });
            if invalid {
                return Err(format!(
                    "Поле {name}: общий профиль не может хранить ссылку на объект сцены, неопределённое число или ассет без UID"
                ));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default)]
pub struct GameplayProfileRegistry {
    // Invalid profiles quarantine their own UID, never other components.
    entries: BTreeMap<u64, Result<(GesRef, GameplayProfile), String>>,
    pub diagnostics: Vec<String>,
}

impl GameplayProfileRegistry {
    pub fn load_dir_with_assets(
        dir: &Path,
        assets: Option<&crate::asset_ids::AssetRegistry>,
    ) -> Result<Self, String> {
        let mut registry = Self::default();
        if !crate::asset_ids::asset_scan_metadata(dir).is_some_and(|m| m.is_dir()) {
            return Ok(registry);
        }
        let root = dir.parent().unwrap_or(dir);
        let mut dirs = vec![dir.to_owned()];
        while let Some(sub) = dirs.pop() {
            for entry in fs::read_dir(&sub).map_err(|e| format!("{}: {e}", sub.display()))? {
                let entry = entry.map_err(|e| e.to_string())?;
                let path = entry.path();
                let Some(kind) = crate::asset_ids::asset_scan_metadata(&path) else {
                    continue;
                };
                if kind.is_dir() {
                    dirs.push(path);
                    continue;
                }
                if !kind.is_file()
                    || !path
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("gcp"))
                {
                    continue;
                }
                let rel = path
                    .strip_prefix(root)
                    .map_err(|e| e.to_string())?
                    .to_string_lossy()
                    .replace('\\', "/");
                if crate::asset_ids::checked_index_path(root, &rel).is_none() {
                    continue;
                }
                let sidecar = crate::asset_ids::meta_path_of(&path);
                let good_uid = match fs::symlink_metadata(&sidecar) {
                    Ok(m) if !crate::asset_ids::is_redirected(&m) && m.is_file() => {
                        read_meta(&path)
                            .filter(|m| m.kind == Some(crate::asset_ids::MetaKind::GameplayProfile))
                            .map(|m| m.uid)
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        assets.and_then(|a| a.packaged_uid_of(&rel))
                    }
                    _ => None,
                };
                let Some(uid) = good_uid.filter(|&v| v != 0) else {
                    registry
                        .diagnostics
                        .push(format!("{rel}: не найден корректный UID профиля"));
                    continue;
                };
                let parsed = fs::read_to_string(&path)
                    .map_err(|e| e.to_string())
                    .and_then(|s| {
                        serde_yaml_ng::from_str::<GameplayProfile>(&s).map_err(|e| e.to_string())
                    })
                    .and_then(|p| {
                        p.validate_shared_values()?;
                        Ok((
                            GesRef {
                                uid,
                                path: rel.clone(),
                            },
                            p,
                        ))
                    })
                    .map_err(|e| format!("{rel}: {e}"));
                match registry.entries.entry(uid) {
                    Entry::Vacant(slot) => {
                        if let Err(err) = &parsed {
                            registry.diagnostics.push(err.clone());
                        }
                        slot.insert(parsed);
                    }
                    Entry::Occupied(mut slot) => {
                        let error = format!("Несколько профилей с UID {uid}");
                        registry.diagnostics.push(error.clone());
                        slot.insert(Err(error));
                    }
                }
            }
        }
        registry.diagnostics.sort();
        Ok(registry)
    }
    fn lookup(&self, link: &GesRef) -> Result<&(GesRef, GameplayProfile), String> {
        // A missing UID must never adopt the asset currently at its old path.
        self.entries
            .get(&link.uid)
            .ok_or_else(|| format!("Не найден профиль с UID {} ({})", link.uid, link.path))?
            .as_ref()
            .map_err(Clone::clone)
    }
}

impl GameplaySchemaRegistry {
    /// A data-only attachment must never start executing code because a project
    /// added a graph-backed asset with the same component name. File moves are
    /// safe; path reuse is not proof of identity.
    pub fn validate_attachment(&self, name: &str, link: Option<&GesRef>) -> Result<(), String> {
        if let Some(reason) = self.diagnostic(name) {
            return Err(reason.to_owned());
        }
        match (self.is_linked(name), link) {
            (false, None) if self.schemas.contains_key(name) => Ok(()),
            (true, Some(saved))
                if saved.uid != 0 && self.schema_ref(name).is_some_and(|s| s.uid == saved.uid) =>
            {
                Ok(())
            }
            (true, None) => Err(format!(
                "{name}: требуется явно привязать тип по UID схемы .gcs"
            )),
            (_, Some(saved)) => Err(format!(
                "{name}: схема с UID {} отсутствует или заменена",
                saved.uid
            )),
            _ => Err(format!("{name}: неизвестный тип компонента .gcs")),
        }
    }
    fn profile_schema(&self, name: &str) -> Result<&GesRef, String> {
        if !self.is_linked(name) {
            return Err(format!(
                "{name}: общий профиль доступен только для компонента с графом"
            ));
        }
        self.schema_ref(name)
            .filter(|r| r.uid != 0)
            .ok_or_else(|| format!("{name}: у схемы .gcs нет однозначного UID"))
    }
    pub fn profile_values(&self, name: &str, link: &GesRef) -> Result<&GameplayFields, String> {
        let (_, profile) = self.profiles.lookup(link)?;
        profile.check_identity(name, self.profile_schema(name)?)?;
        self.resolved_overrides(name, &profile.values)?;
        Ok(&profile.values)
    }
    pub fn profile_choices(&self, name: &str) -> Vec<GesRef> {
        let Ok(schema) = self.profile_schema(name) else {
            return Vec::new();
        };
        let mut choices: Vec<_> = self
            .profiles
            .entries
            .values()
            .filter_map(|entry| {
                let (r, p) = entry.as_ref().ok()?;
                p.check_identity(name, schema).ok()?;
                self.resolved_overrides(name, &p.values).ok()?;
                Some(r.clone())
            })
            .collect();
        choices.sort_by(|a, b| a.path.cmp(&b.path));
        choices
    }
    pub fn effective_fields(
        &self,
        name: &str,
        local: &GameplayFields,
        profile: Option<&GesRef>,
    ) -> Result<GameplayFields, String> {
        let Some(link) = profile else {
            return self.resolved_fields(name, local);
        };
        let (_, p) = self.profiles.lookup(link)?;
        p.check_identity(name, self.profile_schema(name)?)?;
        // Normalize renamed fields separately, before applying instance precedence.
        let mut result = self.resolved_fields(name, &p.values)?;
        result.extend(self.resolved_overrides(name, local)?);
        Ok(result)
    }
    fn authored_profile(
        &self,
        name: &str,
        values: &GameplayFields,
    ) -> Result<GameplayProfile, String> {
        self.resolved_overrides(name, values)?;
        let p = GameplayProfile {
            schema: self.profile_schema(name)?.clone(),
            component: name.into(),
            values: values.clone(),
        };
        p.validate_shared_values()?;
        Ok(p)
    }
    pub fn create_profile(
        &self,
        dir: &Path,
        file_stem: &str,
        name: &str,
        values: &GameplayFields,
    ) -> Result<GesRef, String> {
        let upper = file_stem.to_ascii_uppercase();
        let device = matches!(upper.as_str(), "CON" | "NUL" | "PRN" | "AUX")
            || ["COM", "LPT"].into_iter().any(|prefix| {
                upper.strip_prefix(prefix).is_some_and(|s| {
                    matches!(s, "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9")
                })
            });
        if device
            || file_stem.trim().is_empty()
            || file_stem.trim() != file_stem
            || file_stem.len() > 100
            || !file_stem
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '))
        {
            return Err("Недопустимое имя файла .gcp".into());
        }
        let p = self.authored_profile(name, values)?;
        let contents = serde_yaml_ng::to_string(&p).map_err(|e| e.to_string())?;
        let file_name = format!("{file_stem}.gcp");
        let kind = meta_kind_of(&file_name).ok_or("Не зарегистрирован тип ассета .gcp")?;
        let path = dir.join(&file_name);
        let rel = path
            .strip_prefix(dir.parent().unwrap_or(dir))
            .map_err(|e| e.to_string())?
            .to_string_lossy()
            .replace('\\', "/");
        if fs::symlink_metadata(crate::asset_ids::meta_path_of(&path)).is_ok() {
            return Err(format!("{rel}: .meta уже существует"));
        }
        if !crate::asset_ids::asset_scan_metadata(dir).is_some_and(|m| m.is_dir()) {
            return Err("Недопустимая папка компонентов".into());
        }
        let mut file = fs::File::create_new(&path).map_err(|e| format!("{rel}: {e}"))?;
        let written = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all());
        drop(file);
        if let Err(e) = written {
            let _ = fs::remove_file(&path);
            return Err(e.to_string());
        }
        let Some(uid) = ensure_uid(&path, kind) else {
            let _ = fs::remove_file(&path);
            return Err(format!("{rel}: не удалось создать .meta"));
        };
        Ok(GesRef { uid, path: rel })
    }
    pub fn save_profile(
        &self,
        dir: &Path,
        link: &GesRef,
        name: &str,
        values: &GameplayFields,
    ) -> Result<(), String> {
        let (current, loaded) = self.profiles.lookup(link)?;
        loaded.check_identity(name, self.profile_schema(name)?)?;
        let next = self.authored_profile(name, values)?;
        let root = dir.parent().unwrap_or(dir);
        let src = crate::asset_ids::checked_index_path(root, &current.path)
            .ok_or("Недопустимый путь к ассету")?;
        if !crate::asset_ids::asset_scan_metadata(&crate::asset_ids::meta_path_of(&src))
            .is_some_and(|m| m.is_file())
        {
            return Err("Отсутствует корректный файл .meta ассета".into());
        }
        let path = fs::canonicalize(src).map_err(|e| e.to_string())?;
        if !path.starts_with(fs::canonicalize(dir).map_err(|e| e.to_string())?)
            || read_meta(&path).is_none_or(|m| {
                m.uid != link.uid || m.kind != Some(crate::asset_ids::MetaKind::GameplayProfile)
            })
        {
            return Err("Профиль перемещён или заменён. Обновите список перед записью.".into());
        }
        let previous = fs::read(&path).map_err(|e| e.to_string())?;
        if serde_yaml_ng::from_slice::<GameplayProfile>(&previous)
            .ok()
            .as_ref()
            != Some(loaded)
        {
            return Err("Профиль изменён на диске. Обновите его перед сохранением.".into());
        }
        let bytes = serde_yaml_ng::to_string(&next).map_err(|e| e.to_string())?;
        crate::scene::gei::replace_checked(&path, &previous, bytes.as_bytes())
    }
}

#[cfg(test)]
#[path = "gameplay_profiles_tests.rs"]
mod tests;
