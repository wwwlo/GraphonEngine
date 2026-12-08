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
    pub fn is_one_way(&self) -> bool { *self == Self::OneWay }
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
    pub fn is_on_commit(&self) -> bool { *self == Self::OnCommit }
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
    pub last_version: Option<u64>,
}

impl UiCompiledBinding {
    pub fn compile(spec: UiBindingSpec, target: UiValue) -> Result<Self, String> {
        let element = spec.path.split('.').next().unwrap_or("").to_string();
        if spec.source.trim().is_empty() || element.is_empty() || spec.path == element {
            return Err(format!("invalid UI binding '{}' -> '{}'", spec.source, spec.path));
        }
        Ok(Self { spec, element, target, last_version: None })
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

    pub fn convert_input(&self, value: UiValue, source_type: UiVmType) -> Result<UiVmValue, String> {
        UiVmValue::from_ui(value, source_type)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct UiBindingWrite {
    pub owner: u64,
    pub source: String,
    pub value: UiVmValue,
}
