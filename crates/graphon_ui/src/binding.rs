//! Compiled binding targets. Views contain only paths and property metadata;
//! actual gameplay values live in a typed ViewModel.
use crate::view_model::{UiVmType, UiVmValue};
use crate::UiValue;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiBindingMode {
    #[default]
    OneWay,
    TwoWay,
    OneTime,
}

impl UiBindingMode {
    pub fn is_one_way(&self) -> bool {
        *self == Self::OneWay
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UiBindingTrigger {
    #[default]
    OnCommit,
    PropertyChanged,
    OnFocusLost,
}

impl UiBindingTrigger {
    pub fn is_on_commit(&self) -> bool {
        *self == Self::OnCommit
    }
}

#[derive(Clone, Debug)]
pub struct UiBindingSpec {
    pub owner: u64,
    pub source: String,
    /// Full path, including the '#entity/' prefix for entity canvases.
    pub path: String,
    pub mode: UiBindingMode,
    pub trigger: UiBindingTrigger,
}

#[derive(Clone, Debug)]
pub(crate) struct UiCompiledBinding {
    pub spec: UiBindingSpec,
    pub element: String,
    pub target: UiValue,
    pub last_generation: Option<u64>,
    pub last_version: Option<u64>,
}

impl UiCompiledBinding {
    pub fn compile(spec: UiBindingSpec, target: UiValue) -> Result<Self, String> {
        let element = spec.path.split('.').next().unwrap_or("").to_string();
        if spec.source.trim().is_empty() || element.is_empty() || spec.path == element {
            return Err(format!(
                "invalid UI binding '{}' -> '{}'",
                spec.source, spec.path
            ));
        }
        Ok(Self {
            spec,
            element,
            target,
            last_generation: None,
            last_version: None,
        })
    }

    pub fn accepts_event(&self, kind: crate::UiEventKind, path: &str) -> bool {
        if self.spec.mode != UiBindingMode::TwoWay || self.element != path {
            return false;
        }
        match self.spec.trigger {
            UiBindingTrigger::OnCommit => kind == crate::UiEventKind::Change,
            UiBindingTrigger::PropertyChanged => {
                matches!(kind, crate::UiEventKind::Input | crate::UiEventKind::Change)
            }
            UiBindingTrigger::OnFocusLost => kind == crate::UiEventKind::FocusLost,
        }
    }

    pub fn convert_input(
        &self,
        value: UiValue,
        source_type: UiVmType,
    ) -> Result<UiVmValue, String> {
        UiVmValue::from_ui(value, source_type)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiBindingWrite {
    pub owner: u64,
    pub source: String,
    pub value: UiVmValue,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::UiEventKind;

    #[test]
    fn two_way_triggers_only_accept_the_configured_event() {
        let mut spec = UiBindingSpec {
            owner: 42,
            source: "value".into(),
            path: "#42/slider.slider.value".into(),
            mode: UiBindingMode::TwoWay,
            trigger: UiBindingTrigger::OnCommit,
        };
        let binding = UiCompiledBinding::compile(spec.clone(), UiValue::F32(0.0)).unwrap();
        assert!(binding.accepts_event(UiEventKind::Change, "#42/slider"));
        assert!(!binding.accepts_event(UiEventKind::Input, "#42/slider"));
        assert!(!binding.accepts_event(UiEventKind::Change, "#42/other"));
        spec.trigger = UiBindingTrigger::PropertyChanged;
        let binding = UiCompiledBinding::compile(spec.clone(), UiValue::F32(0.0)).unwrap();
        assert!(binding.accepts_event(UiEventKind::Input, "#42/slider"));
        spec.trigger = UiBindingTrigger::OnFocusLost;
        let binding = UiCompiledBinding::compile(spec.clone(), UiValue::F32(0.0)).unwrap();
        assert!(binding.accepts_event(UiEventKind::FocusLost, "#42/slider"));
        assert!(!binding.accepts_event(UiEventKind::Change, "#42/slider"));
        spec.mode = UiBindingMode::OneWay;
        let binding = UiCompiledBinding::compile(spec, UiValue::F32(0.0)).unwrap();
        assert!(!binding.accepts_event(UiEventKind::FocusLost, "#42/slider"));
    }

    #[test]
    fn binding_modes_and_triggers_keep_legacy_defaults() {
        assert_eq!(UiBindingMode::default(), UiBindingMode::OneWay);
        assert_eq!(UiBindingTrigger::default(), UiBindingTrigger::OnCommit);
        let mode: UiBindingMode = serde_yaml_ng::from_str("two_way").unwrap();
        let trigger: UiBindingTrigger = serde_yaml_ng::from_str("on_focus_lost").unwrap();
        assert_eq!(mode, UiBindingMode::TwoWay);
        assert_eq!(trigger, UiBindingTrigger::OnFocusLost);
    }
}
