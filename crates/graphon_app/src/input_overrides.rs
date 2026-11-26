//! Per-user оверрайды ребиндинга: `%APPDATA%\graphon\input_overrides.yaml`.
//! Слой поверх ассета .geim: менеджер ввода работает с картой, к которой
//! применены оверрайды (`apply`). Проектный файл ассета при ребиндинге не
//! трогается — дефолты общие, оверрайды личные. Читаются и в player.exe
//! (тот же менеджер), UI захвата живёт только в редакторе.
//!
//! `GRAPHON_INPUT=off` — чтение/запись выключены (смоки), `=<путь>` —
//! подмена расположения (тесты). Мутации — eager-save в окне «Ввод».

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::input::Binding;
use crate::input_map::InputMapAsset;

/// Привязки стороны оси из чистого ассета (без оверрайдов).
fn asset_side<'a>(asset: &'a InputMapAsset, name: &str, positive: bool) -> Option<&'a [Binding]> {
    let ax = asset.axis(name)?;
    Some(if positive {
        ax.positive.as_slice()
    } else {
        ax.negative.as_slice()
    })
}

/// Оверрайды всех карт: ключ — путь ассета относительно корня assets
/// (тот же rel, что в браузере: "input/default.geim").
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InputOverrides {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub maps: BTreeMap<String, InputMapOverride>,
}

/// Оверрайды одной карты. Пустой список привязок = действие/ось отвязаны
/// (переопределяет дефолт ассета полностью).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct InputMapOverride {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub actions: BTreeMap<String, Vec<Binding>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub axes: BTreeMap<String, AxisOverride>,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct AxisOverride {
    /// None — сторона не переопределена (дефолт ассета).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub positive: Option<Vec<Binding>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub negative: Option<Vec<Binding>>,
}

impl InputOverrides {
    /// Загрузка; файла нет или он битый — пусто (не ошибка).
    pub fn load() -> Self {
        match Self::config_path() {
            Some(path) => Self::load_from(&path).unwrap_or_default(),
            None => Self::default(),
        }
    }

    /// Тихая запись (недоступный диск не должен ронять UI).
    /// `GRAPHON_INPUT=off` — no-op.
    pub fn save(&self) {
        if let Some(path) = Self::config_path() {
            if let Err(e) = self.save_to(&path) {
                log::warn!("оверрайды ввода не сохранены: {e}");
            }
        }
    }

    pub fn load_from(path: &std::path::Path) -> Option<Self> {
        let text = std::fs::read_to_string(path).ok()?;
        serde_yaml_ng::from_str(&text).ok()
    }

    pub fn save_to(&self, path: &std::path::Path) -> Result<(), String> {
        if self.maps.is_empty() {
            // Пустые оверрайды — как отсутствующие: файл убираем, а не
            // пишем пустую карту (история git/дифы чище).
            if path.exists() {
                let _ = std::fs::remove_file(path);
            }
            return Ok(());
        }
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        }
        let body = serde_yaml_ng::to_string(self).map_err(|e| e.to_string())?;
        std::fs::write(path, body).map_err(|e| format!("{}: {e}", path.display()))
    }

    /// Путь оверрайдов: `%APPDATA%\graphon\input_overrides.yaml`, фолбэк —
    /// `~/.graphon_input_overrides.yaml`. `GRAPHON_INPUT=off` — None
    /// (чтение и запись выключены), `=<путь>` — этот путь.
    fn config_path() -> Option<PathBuf> {
        if let Some(v) = std::env::var_os("GRAPHON_INPUT") {
            if v == "off" {
                return None;
            }
            return Some(PathBuf::from(v));
        }
        if let Some(appdata) = std::env::var_os("APPDATA") {
            return Some(
                PathBuf::from(appdata)
                    .join("graphon")
                    .join("input_overrides.yaml"),
            );
        }
        std::env::var_os("USERPROFILE")
            .or_else(|| std::env::var_os("HOME"))
            .map(|home| PathBuf::from(home).join(".graphon_input_overrides.yaml"))
    }

    /// Эффективная карта: дефолты ассета, к которым применены оверрайды
    /// этой карты. Оверрайд действия/оси, которых в ассете уже нет
    /// (переименованы), пропускается — не воскрешает старые имена.
    pub fn apply(&self, map_rel: &str, asset: &InputMapAsset) -> InputMapAsset {
        let mut map = asset.clone();
        let Some(over) = self.maps.get(map_rel) else {
            return map;
        };
        for (name, bindings) in &over.actions {
            if let Some(act) = map.actions.iter_mut().find(|a| a.name == *name) {
                act.bindings = bindings.clone();
            }
        }
        for (name, ax_over) in &over.axes {
            if let Some(ax) = map.axes.iter_mut().find(|a| a.name == *name) {
                if let Some(pos) = &ax_over.positive {
                    ax.positive = pos.clone();
                }
                if let Some(neg) = &ax_over.negative {
                    ax.negative = neg.clone();
                }
            }
        }
        map
    }

    /// Переопределено ли действие (для метки ● в окне «Ввод»).
    pub fn action_overridden(&self, map_rel: &str, name: &str) -> bool {
        self.maps
            .get(map_rel)
            .is_some_and(|m| m.actions.contains_key(name))
    }

    pub fn axis_overridden(&self, map_rel: &str, name: &str) -> bool {
        self.maps
            .get(map_rel)
            .is_some_and(|m| m.axes.contains_key(name))
    }

    fn map_over_mut(&mut self, map_rel: &str) -> &mut InputMapOverride {
        self.maps.entry(map_rel.to_string()).or_default()
    }

    /// Записать привязки действия (пустой список = отвязать).
    pub fn set_action_bindings(&mut self, map_rel: &str, name: &str, bindings: Vec<Binding>) {
        self.map_over_mut(map_rel)
            .actions
            .insert(name.to_string(), bindings);
    }

    /// Сброс оверрайда действия: возврат к дефолту ассета.
    pub fn reset_action(&mut self, map_rel: &str, name: &str) {
        let mut empty = false;
        if let Some(m) = self.maps.get_mut(map_rel) {
            m.actions.remove(name);
            empty = m.actions.is_empty() && m.axes.is_empty();
        }
        if empty {
            self.maps.remove(map_rel);
        }
    }

    pub fn set_axis_side(
        &mut self,
        map_rel: &str,
        name: &str,
        positive: bool,
        bindings: Vec<Binding>,
    ) {
        let ax = self
            .map_over_mut(map_rel)
            .axes
            .entry(name.to_string())
            .or_default();
        if positive {
            ax.positive = Some(bindings);
        } else {
            ax.negative = Some(bindings);
        }
    }

    /// Привязки стороны оси с учётом оверрайда (окно показывает эффективные).
    /// Cow: при оверрайде список взят из self (не из asset), и ссылаться на
    /// asset-лифтайм в обеих ветках нельзя.
    pub fn effective_axis_side<'a>(
        &'a self,
        map_rel: &str,
        asset: &'a InputMapAsset,
        name: &str,
        positive: bool,
    ) -> std::borrow::Cow<'a, [Binding]> {
        match self.maps.get(map_rel).and_then(|m| m.axes.get(name)) {
            Some(ax) => {
                let side = if positive { &ax.positive } else { &ax.negative };
                match side {
                    Some(v) => std::borrow::Cow::Borrowed(v.as_slice()),
                    None => {
                        std::borrow::Cow::Borrowed(asset_side(asset, name, positive).unwrap_or(&[]))
                    }
                }
            }
            None => std::borrow::Cow::Borrowed(asset_side(asset, name, positive).unwrap_or(&[])),
        }
    }

    pub fn reset_axis(&mut self, map_rel: &str, name: &str) {
        let mut empty = false;
        if let Some(m) = self.maps.get_mut(map_rel) {
            m.axes.remove(name);
            empty = m.actions.is_empty() && m.axes.is_empty();
        }
        if empty {
            self.maps.remove(map_rel);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use winit::keyboard::KeyCode;

    fn b(key: KeyCode) -> Binding {
        Binding::Key(key)
    }

    #[test]
    fn overrides_round_trip_file() {
        let mut o = InputOverrides::default();
        o.set_action_bindings("input/default.geim", "jump", vec![b(KeyCode::KeyF)]);
        o.set_axis_side(
            "input/default.geim",
            "move_forward",
            true,
            vec![b(KeyCode::ArrowUp)],
        );
        let dir = std::env::temp_dir().join("ge_overrides_rt");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("input_overrides.yaml");
        o.save_to(&path).unwrap();
        let back = InputOverrides::load_from(&path).unwrap();
        assert_eq!(o, back);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Оверрайд перекрывает ассет; пустой список = отвязка; сброс = дефолт.
    #[test]
    fn apply_layering() {
        let asset = InputMapAsset::default_map();
        let mut o = InputOverrides::default();
        o.set_action_bindings("input/default.geim", "jump", vec![b(KeyCode::KeyF)]);
        let eff = o.apply("input/default.geim", &asset);
        assert_eq!(eff.action("jump").unwrap().bindings, vec![b(KeyCode::KeyF)]);

        o.set_action_bindings("input/default.geim", "fire", vec![]);
        let eff = o.apply("input/default.geim", &asset);
        assert!(eff.action("fire").unwrap().bindings.is_empty());

        o.reset_action("input/default.geim", "jump");
        o.reset_action("input/default.geim", "fire");
        assert!(o.maps.is_empty(), "пустая карта вычищается");
        let eff = o.apply("input/default.geim", &asset);
        assert_eq!(
            eff.action("jump").unwrap().bindings,
            asset.action("jump").unwrap().bindings
        );
    }

    /// Оверрайды другой карты не смешиваются; неизвестное имя пропускается.
    #[test]
    fn apply_scoped_and_tolerant() {
        let asset = InputMapAsset::default_map();
        let mut o = InputOverrides::default();
        o.set_action_bindings("input/other.geim", "jump", vec![b(KeyCode::KeyF)]);
        o.set_action_bindings("input/default.geim", "ghost", vec![b(KeyCode::KeyG)]);
        let eff = o.apply("input/default.geim", &asset);
        assert_eq!(
            eff.action("jump").unwrap().bindings,
            asset.action("jump").unwrap().bindings,
            "чужая карта не влияет"
        );
        assert!(
            eff.action("ghost").is_none(),
            "неизвестное имя не воскресает"
        );
    }

    /// Ось: переопределяется только указанная сторона.
    #[test]
    fn axis_side_partial() {
        let asset = InputMapAsset::default_map();
        let mut o = InputOverrides::default();
        o.set_axis_side(
            "input/default.geim",
            "move_forward",
            true,
            vec![b(KeyCode::ArrowUp)],
        );
        let eff = o.apply("input/default.geim", &asset);
        let ax = eff.axis("move_forward").unwrap();
        assert_eq!(ax.positive, vec![b(KeyCode::ArrowUp)]);
        assert_eq!(ax.negative, asset.axis("move_forward").unwrap().negative);
    }

    /// effective_axis_side: оверрайд → ассет → пусто.
    #[test]
    fn effective_side_fallback() {
        let asset = InputMapAsset::default_map();
        let o = InputOverrides::default();
        let pos = o.effective_axis_side("input/default.geim", &asset, "move_forward", true);
        assert_eq!(
            &*pos,
            asset.axis("move_forward").unwrap().positive.as_slice()
        );
        let none = o.effective_axis_side("input/default.geim", &asset, "ghost", true);
        assert!(none.is_empty());
    }
}
