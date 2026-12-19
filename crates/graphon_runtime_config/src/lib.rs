//! Typed process options shared by the engine libraries and the editor.
//! The editor installs a boot snapshot before creating the world/device.
//! Standalone command-line tools have no editor profile and retain env input.
//! No consumer needs to write to the process environment.

use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{OnceLock, RwLock};

mod catalog;
pub use catalog::Key;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Apply {
    Restart,
    Hot,
    NextUse,
    Existing,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    Cpu,
    Device,
    Ray,
    Light,
    Scene,
    Tools,
    Diagnostics,
}

impl Category {
    pub const ALL: [Self; 7] = [
        Self::Cpu,
        Self::Device,
        Self::Ray,
        Self::Light,
        Self::Scene,
        Self::Tools,
        Self::Diagnostics,
    ];
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cpu => "CPU и потоки",
            Self::Device => "Устройство и память",
            Self::Ray => "Трассировка",
            Self::Light => "Свет и эффекты",
            Self::Scene => "Сцена и растительность",
            Self::Tools => "Импорт и сборка игры",
            Self::Diagnostics => "Диагностика",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum SwitchSyntax {
    Numeric,
    Words,
    Audio,
    NonZero,
    Present,
}

#[derive(Clone, Copy, Debug)]
pub enum TextSyntax {
    Affinity,
    StageList,
}

#[derive(Clone, Copy, Debug)]
pub enum Kind {
    Switch(SwitchSyntax),
    Integer { min: u32, max: u32 },
    Float { min: f32, max: f32 },
    Choice(&'static [&'static str]),
    Text(TextSyntax),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Value {
    Bool(bool),
    Integer(u32),
    Float(f32),
    Text(Cow<'static, str>),
    Auto,
    #[serde(skip_serializing)]
    Invalid(serde::de::IgnoredAny),
}

impl Value {
    pub fn label(&self) -> Cow<'_, str> {
        match self {
            Self::Bool(true) => Cow::Borrowed("Вкл."),
            Self::Bool(false) => Cow::Borrowed("Выкл."),
            Self::Integer(value) => Cow::Owned(value.to_string()),
            Self::Float(value) => Cow::Owned(value.to_string()),
            Self::Text(value) if value.is_empty() || value == "off" => Cow::Borrowed("Выкл."),
            Self::Text(value) if value == "auto" => Cow::Borrowed("Авто"),
            Self::Text(value) => Cow::Borrowed(value),
            Self::Auto => Cow::Borrowed("Авто"),
            Self::Invalid(_) => Cow::Borrowed("Некорректное значение"),
        }
    }
}

#[derive(Debug)]
pub struct Spec {
    pub env: &'static str,
    pub category: Category,
    pub apply: Apply,
    pub kind: Kind,
    pub default: Value,
    pub label: &'static str,
    pub explanation: &'static str,
}

impl Spec {
    fn validate(&self, value: Value) -> Option<Value> {
        match (self.kind, value) {
            (Kind::Switch(_), Value::Bool(value)) => Some(Value::Bool(value)),
            (Kind::Integer { min, max }, Value::Integer(value)) => {
                if self.env == Key::FoliageShadowMin.spec().env && value == 0 {
                    return None;
                }
                Some(Value::Integer(value.clamp(min, max)))
            }
            (Kind::Float { min, max }, Value::Float(value)) if value.is_finite() => {
                let below_hard_lower_bound = matches!(
                    self.env,
                    "GRAPHON_ANIM_LOD_NEAR"
                        | "GRAPHON_ANIM_LOD_MID"
                        | "GRAPHON_GESK_RESAMPLE"
                        | "GRAPHON_GESK_KEY_TOLERANCE"
                ) && value < min;
                (!below_hard_lower_bound).then(|| Value::Float(value.clamp(min, max)))
            }
            (Kind::Float { .. }, Value::Integer(value)) => {
                self.validate(Value::Float(value as f32))
            }
            (Kind::Choice(choices), Value::Text(value)) => choices
                .iter()
                .find(|&&candidate| candidate == value)
                .map(|&choice| Value::Text(Cow::Borrowed(choice))),
            (Kind::Text(syntax), Value::Text(value)) => {
                let trimmed = value.trim();
                let valid = trimmed.is_empty()
                    || match syntax {
                        TextSyntax::Affinity => parse_affinity(trimmed).is_some(),
                        TextSyntax::StageList => {
                            trimmed.len() <= 1024
                                && trimmed.split(',').all(|item| {
                                    item.trim().bytes().all(|c| {
                                        c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_'
                                    })
                                })
                        }
                    };
                valid.then(|| Value::Text(Cow::Owned(trimmed.to_owned())))
            }
            (_, Value::Auto) if self.default == Value::Auto => Some(Value::Auto),
            _ => None,
        }
    }

    fn from_env(&self, raw: &OsStr) -> Option<Value> {
        let raw = raw.to_str()?;
        let value = match self.kind {
            Kind::Switch(syntax) => Value::Bool(match (syntax, raw) {
                (SwitchSyntax::Present, _) => true,
                (SwitchSyntax::NonZero, s) => s != "0",
                (SwitchSyntax::Audio, s) if s.trim().eq_ignore_ascii_case("off") => false,
                (SwitchSyntax::Audio, s) if s.trim().eq_ignore_ascii_case("on") => true,
                (SwitchSyntax::Numeric | SwitchSyntax::Words, "0") => false,
                (SwitchSyntax::Numeric | SwitchSyntax::Words, "1") => true,
                (SwitchSyntax::Words, "false" | "off") => false,
                (SwitchSyntax::Words, "true" | "on") => true,
                _ => return None,
            }),
            Kind::Integer { .. } => {
                Value::Integer(raw.trim().parse::<u64>().ok()?.min(u64::from(u32::MAX)) as u32)
            }
            Kind::Float { .. } => Value::Float(raw.trim().parse().ok()?),
            Kind::Choice(_) if self.env == "GRAPHON_RT_PREWARM" && raw == "1" => {
                Value::Text(Cow::Borrowed("triangles"))
            }
            Kind::Choice(choices) => {
                // Canonical choices are static; readers never allocate for these.
                let choice = choices.iter().copied().find(|&choice| choice == raw)?;
                Value::Text(Cow::Borrowed(choice))
            }
            Kind::Text(_) => Value::Text(Cow::Owned(raw.to_owned())),
        };
        self.validate(value)
    }
}

/// Only user overrides, never values supplied by the launching process.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[serde(transparent)]
pub struct Overrides(BTreeMap<String, Value>);

impl<'de> Deserialize<'de> for Overrides {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Section {
            Map(BTreeMap<String, Value>),
            Invalid(serde::de::IgnoredAny),
        }
        let raw = match Section::deserialize(deserializer)? {
            Section::Map(raw) => raw,
            Section::Invalid(_) => BTreeMap::new(),
        };
        let mut settings = Self::default();
        for (name, value) in raw {
            if let Some(&key) = Key::ALL.iter().find(|key| key.spec().env == name) {
                let _ = settings.set(key, value);
            }
        }
        Ok(settings)
    }
}

impl Overrides {
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn get(&self, key: Key) -> Option<Value> {
        self.0.get(key.spec().env).cloned()
    }

    pub fn set(&mut self, key: Key, value: Value) -> Result<(), &'static str> {
        let spec = key.spec();
        if spec.apply == Apply::Existing {
            return Err("Измените существующую настройку в редакторе.");
        }
        let value = spec.validate(value).ok_or("Недопустимое значение.")?;
        if value == spec.default {
            self.reset(key);
        } else {
            self.0.insert(spec.env.to_owned(), value);
        }
        Ok(())
    }

    pub fn reset(&mut self, key: Key) {
        self.0.remove(key.spec().env);
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Source {
    Default,
    Saved,
    Environment,
    Constrained,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Effective {
    pub source: Source,
    pub value: Value,
}

impl Effective {
    fn default_for(key: Key) -> Self {
        Self {
            source: Source::Default,
            value: key.spec().default.clone(),
        }
    }

    fn resolve(key: Key, prefs: &Overrides, external: Option<&Value>) -> Self {
        if let Some(value) = external {
            Self {
                source: Source::Environment,
                value: value.clone(),
            }
        } else if let Some(value) = prefs.get(key) {
            Self {
                source: Source::Saved,
                value,
            }
        } else {
            Self::default_for(key)
        }
    }
}

struct Entry {
    external: Option<Value>,
    env_present: bool,
    startup: Effective,
    mutable: Option<RwLock<Effective>>,
}

const PARALLEL_BIT: u8 = 0x80;

pub struct RuntimeConfig {
    // One coherent, lock-free render policy per frame. Counts are validated 1..=8.
    encoding: AtomicU8,
    entries: Box<[Entry]>,
}

impl RuntimeConfig {
    pub fn with_env(prefs: &Overrides, mut read: impl FnMut(&str) -> Option<OsString>) -> Self {
        let mut entries: Box<[_]> = Key::ALL
            .iter()
            .map(|&key| {
                let raw = read(key.spec().env);
                let external = raw.as_deref().and_then(|value| key.spec().from_env(value));
                let startup = Effective::resolve(key, prefs, external.as_ref());
                let live = matches!(key.spec().apply, Apply::Hot | Apply::NextUse);
                Entry {
                    external,
                    env_present: raw.is_some(),
                    mutable: live.then(|| RwLock::new(startup.clone())),
                    startup,
                }
            })
            .collect();

        let near = entries[Key::ProxyNearFirst as usize].startup.clone();
        let threaded = entries[Key::ProxyThreaded as usize].startup.clone();
        if let Some((key, effective)) = constrained_proxy(near, threaded) {
            entries[key as usize].startup = effective;
        }
        let ranges = match entries[Key::EncodeThreads as usize].startup.value {
            Value::Integer(n) => n as u8,
            _ => unreachable!(),
        };
        let parallel = entries[Key::ParallelEncode as usize].startup.value == Value::Bool(true);
        Self {
            entries,
            encoding: AtomicU8::new(ranges | if parallel { PARALLEL_BIT } else { 0 }),
        }
    }

    pub fn encoding_policy(&self) -> (usize, bool) {
        let bits = self.encoding.load(Ordering::Relaxed);
        (usize::from(bits & !PARALLEL_BIT), bits & PARALLEL_BIT != 0)
    }

    pub fn current(&self, key: Key) -> Effective {
        let entry = &self.entries[key as usize];
        entry.mutable.as_ref().map_or_else(
            || entry.startup.clone(),
            |value| value.read().unwrap_or_else(|e| e.into_inner()).clone(),
        )
    }

    pub fn invalid_environment(&self, key: Key) -> bool {
        let entry = &self.entries[key as usize];
        entry.env_present && entry.external.is_none()
    }

    pub fn external(&self, key: Key) -> Option<Value> {
        self.entries[key as usize].external.clone()
    }

    pub fn is_pending(&self, key: Key, prefs: &Overrides) -> bool {
        if key.spec().apply != Apply::Restart {
            return false;
        }
        let requested =
            |key| Effective::resolve(key, prefs, self.entries[key as usize].external.as_ref());
        let next = match key {
            Key::ProxyNearFirst | Key::ProxyThreaded => constrained_proxy(
                requested(Key::ProxyNearFirst),
                requested(Key::ProxyThreaded),
            )
            .filter(|(constrained, _)| *constrained == key)
            .map_or_else(|| requested(key), |(_, next)| next),
            _ => requested(key),
        };
        self.current(key).value != next.value
    }

    /// Does not update the boot snapshot and never writes to the OS environment.
    pub fn apply_live(&self, key: Key, prefs: &Overrides) -> bool {
        let entry = &self.entries[key as usize];
        if entry.external.is_some() {
            return false;
        }
        let Some(value) = &entry.mutable else {
            return false;
        };
        let resolved = Effective::resolve(key, prefs, None);
        let mut current = value.write().unwrap_or_else(|e| e.into_inner());
        match (key, &resolved.value) {
            (Key::EncodeThreads, Value::Integer(n)) => {
                let _ = self
                    .encoding
                    .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                        Some((old & PARALLEL_BIT) | *n as u8)
                    });
            }
            (Key::ParallelEncode, Value::Bool(true)) => {
                self.encoding.fetch_or(PARALLEL_BIT, Ordering::Relaxed);
            }
            (Key::ParallelEncode, Value::Bool(false)) => {
                self.encoding.fetch_and(!PARALLEL_BIT, Ordering::Relaxed);
            }
            _ => {}
        }
        *current = resolved;
        true
    }
}

fn constrained_proxy(near: Effective, threaded: Effective) -> Option<(Key, Effective)> {
    if near.value != Value::Bool(true) || threaded.value != Value::Bool(true) {
        return None;
    }
    // Explicit env wins conflicting saved settings. Same-source conflicts
    // prefer the threaded traversal, which has a different ABI.
    let suppressed = if near.source == Source::Environment && threaded.source != Source::Environment
    {
        Key::ProxyThreaded
    } else {
        Key::ProxyNearFirst
    };
    Some((
        suppressed,
        Effective {
            source: Source::Constrained,
            value: Value::Bool(false),
        },
    ))
}

static EDITOR_RUNTIME: OnceLock<RuntimeConfig> = OnceLock::new();

pub fn install_editor(prefs: &Overrides) -> &'static RuntimeConfig {
    EDITOR_RUNTIME.get_or_init(|| RuntimeConfig::with_env(prefs, |name| std::env::var_os(name)))
}

pub fn editor_runtime() -> Option<&'static RuntimeConfig> {
    EDITOR_RUNTIME.get()
}

impl Key {
    pub fn current(self) -> Effective {
        editor_runtime().map_or_else(
            || Effective::resolve(self, &Overrides::default(), self.external().as_ref()),
            |config| config.current(self),
        )
    }

    /// An alias for an existing editor control only overrides it when supplied
    /// explicitly by the launching process; the normal UI remains canonical.
    pub fn external(self) -> Option<Value> {
        if let Some(config) = editor_runtime() {
            config.external(self)
        } else {
            std::env::var_os(self.spec().env)
                .as_deref()
                .and_then(|raw| self.spec().from_env(raw))
        }
    }

    pub fn externally_present(self) -> bool {
        editor_runtime().map_or_else(
            || std::env::var_os(self.spec().env).is_some(),
            |config| config.entries[self as usize].external.is_some(),
        )
    }

    pub fn enabled(self) -> bool {
        matches!(self.current().value, Value::Bool(true))
    }

    pub fn integer(self) -> Option<u32> {
        match self.current().value {
            Value::Integer(value) => Some(value),
            _ => None,
        }
    }

    pub fn number(self) -> Option<f32> {
        match self.current().value {
            Value::Float(value) => Some(value),
            _ => None,
        }
    }

    pub fn text(self) -> Cow<'static, str> {
        match self.current().value {
            Value::Text(value) => value,
            _ => Cow::Borrowed(""),
        }
    }
}

/// Windows affinity accepts core indices/ranges in one 64-core process group.
/// Used at the prefs boundary and by the OS caller, with the same grammar.
pub fn parse_affinity(spec: &str) -> Option<u64> {
    let mut mask = 0u64;
    for part in spec.split(',') {
        let (lo, hi) = if let Some((a, b)) = part.trim().split_once('-') {
            (a.trim().parse::<u32>().ok()?, b.trim().parse::<u32>().ok()?)
        } else {
            let core = part.trim().parse::<u32>().ok()?;
            (core, core)
        };
        if hi < lo || hi >= 64 {
            return None;
        }
        for core in lo..=hi {
            mask |= 1 << core;
        }
    }
    (mask != 0).then_some(mask)
}

#[cfg(test)]
mod tests;
