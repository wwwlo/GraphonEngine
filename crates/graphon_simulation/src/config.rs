use crate::SimulationError as AlifeError;
use serde::{Deserialize, Serialize};

/// Authoring values. Convert to SimulationConfig before use by the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SimulationSettings {
    pub enabled: bool,
    pub seed: u64,
    pub tick_micros: u64,
    pub max_catch_up_ticks: u32,
    pub max_work_per_tick: u32,
    #[serde(rename = "max_active_entities", alias = "max_active_agents")]
    pub max_active_agents: u32,
    pub max_materializations_per_frame: u32,
}

impl Default for SimulationSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            seed: 0,
            tick_micros: 100_000,
            max_catch_up_ticks: 8,
            max_work_per_tick: 4096,
            max_active_agents: 64,
            max_materializations_per_frame: 8,
        }
    }
}

/// Validated immutable settings for a Play session. Deserialization uses the
/// same validation as programmatic creation; malformed data cannot bypass it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "SimulationSettings", into = "SimulationSettings")]
pub struct SimulationConfig(SimulationSettings);

impl Default for SimulationConfig {
    fn default() -> Self {
        Self(SimulationSettings::default())
    }
}

impl SimulationConfig {
    pub fn try_new(settings: SimulationSettings) -> Result<Self, AlifeError> {
        check_range("tick_micros", settings.tick_micros, 1_000, 60_000_000)?;
        check_range(
            "max_catch_up_ticks",
            u64::from(settings.max_catch_up_ticks),
            1,
            1024,
        )?;
        check_range(
            "max_work_per_tick",
            u64::from(settings.max_work_per_tick),
            1,
            1_000_000,
        )?;
        check_range(
            "max_active_agents",
            u64::from(settings.max_active_agents),
            1,
            1_000_000,
        )?;
        check_range(
            "max_materializations_per_frame",
            u64::from(settings.max_materializations_per_frame),
            1,
            u64::from(settings.max_active_agents),
        )?;
        Ok(Self(settings))
    }

    pub const fn settings(self) -> SimulationSettings {
        self.0
    }

    pub const fn is_enabled(&self) -> bool {
        self.0.enabled
    }

    pub const fn seed(&self) -> u64 {
        self.0.seed
    }

    pub const fn tick_micros(&self) -> u64 {
        self.0.tick_micros
    }

    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

impl TryFrom<SimulationSettings> for SimulationConfig {
    type Error = AlifeError;

    fn try_from(settings: SimulationSettings) -> Result<Self, Self::Error> {
        Self::try_new(settings)
    }
}

impl From<SimulationConfig> for SimulationSettings {
    fn from(config: SimulationConfig) -> Self {
        config.settings()
    }
}

fn check_range(field: &'static str, actual: u64, min: u64, max: u64) -> Result<(), AlifeError> {
    if (min..=max).contains(&actual) {
        Ok(())
    } else {
        Err(AlifeError::InvalidConfig {
            field,
            min,
            max,
            actual,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_disabled_and_valid() {
        let config = SimulationConfig::default();
        assert!(!config.is_enabled());
        assert!(config.is_default());
        assert_eq!(config.tick_micros(), 100_000);
        assert_eq!(
            SimulationConfig::try_new(config.settings()).unwrap(),
            config
        );
    }

    #[test]
    fn config_round_trip_and_defaults() {
        let config: SimulationConfig = serde_yaml_ng::from_str("enabled: true\nseed: 42").unwrap();
        assert!(config.is_enabled());
        assert_eq!(config.seed(), 42);
        assert_eq!(config.tick_micros(), 100_000);
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert_eq!(
            serde_yaml_ng::from_str::<SimulationConfig>(&yaml).unwrap(),
            config
        );
    }

    #[test]
    fn invalid_config_reports_field_and_bounds() {
        let error = SimulationConfig::try_new(SimulationSettings {
            tick_micros: 0,
            ..Default::default()
        })
        .unwrap_err();
        assert_eq!(
            error,
            AlifeError::InvalidConfig {
                field: "tick_micros",
                min: 1_000,
                max: 60_000_000,
                actual: 0,
            }
        );
        assert!(error.to_string().contains("simulation.tick_micros"));
    }

    #[test]
    fn serde_cannot_bypass_validation() {
        for yaml in [
            "tick_micros: -1",
            "tick_micros: .nan",
            "tick_micros: .inf",
            "tick_micros: 60000001",
            "max_catch_up_ticks: 0",
            "max_catch_up_ticks: 1025",
            "max_work_per_tick: 0",
            "max_active_agents: 0",
            "max_materializations_per_frame: 65",
            "max_materializations_per_frame: 0",
            "unknown_setting: true",
        ] {
            assert!(
                serde_yaml_ng::from_str::<SimulationConfig>(yaml).is_err(),
                "{yaml}"
            );
        }
    }
}
