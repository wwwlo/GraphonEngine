//! Reusable, versioned vehicle asset. A .gevc file owns physical tuning;
//! .geb owns only controls, execution schedule and the asset reference.
use crate::model::{BgNode, BgParamValue};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct VehicleConfig {
    pub version: u32,
    /// Mass in kg, applied to the live chassis body by the physics bridge.
    pub mass_kg: f32,
    /// Geometry is in unscaled chassis-local metres.
    pub wheelbase: f32,
    pub front_track: f32,
    pub rear_track: f32,
    /// Same stable parameter names as the legacy vehicle-controller node.
    /// This covers tire, suspension, steering, engine, gearbox, differential,
    /// brakes, ABS/TCS/ESC, chassis and aerodynamic curves.
    pub parameters: BTreeMap<String, BgParamValue>,
}

impl VehicleConfig {
    /// Round-trip preserving all typed settings and the schema version.
    pub fn to_yaml(&self) -> Result<String, String> {
        serde_yaml_ng::to_string(self).map_err(|error| error.to_string())
    }

    pub fn parse(source: &str) -> Result<Self, String> {
        let config: Self = serde_yaml_ng::from_str(source).map_err(|e| e.to_string())?;
        if config.version != 1 {
            return Err(format!(
                "unsupported VehicleConfig version {}",
                config.version
            ));
        }
        if !config.mass_kg.is_finite() || !(1.0..=100_000.0).contains(&config.mass_kg) {
            return Err("mass_kg must be between 1 and 100000 kg".into());
        }
        for (name, value) in [
            ("wheelbase", config.wheelbase),
            ("front_track", config.front_track),
            ("rear_track", config.rear_track),
        ] {
            if !value.is_finite() || !(0.3..=20.0).contains(&value) {
                return Err(format!("{name} must be between 0.3 and 20 metres"));
            }
        }
        if config.parameters.is_empty() {
            return Err("VehicleConfig parameters must not be empty".into());
        }
        for (name, value) in &config.parameters {
            if name.starts_with("input.") || name == "config.asset" {
                return Err(format!(
                    "{name} belongs in the Behavior graph, not VehicleConfig"
                ));
            }
            if match value {
                BgParamValue::F32(v) => !v.is_finite(),
                BgParamValue::Vec3(v) => v.iter().any(|f| !f.is_finite()),
                _ => false,
            } {
                return Err(format!("{name} contains a nonfinite value"));
            }
        }
        Ok(config)
    }

    /// Build the same compiled node configuration as legacy authored params.
    /// No visual/command parameters are inherited from the asset.
    pub fn applied_to(&self, node: &BgNode) -> BgNode {
        let mut result = node.clone();
        result
            .params
            .retain(|name, _| name.starts_with("input.") || name == "config.asset");
        result.params.extend(self.parameters.clone());
        result
    }

    /// Don't quietly run a different wheelbase/track than the authored asset.
    pub fn check_wheel_geometry(&self, wheel_positions: [[f32; 3]; 4]) -> Result<(), String> {
        let front_z = (wheel_positions[0][2] + wheel_positions[1][2]) * 0.5;
        let rear_z = (wheel_positions[2][2] + wheel_positions[3][2]) * 0.5;
        let actual_base = (front_z - rear_z).abs();
        let actual_front = (wheel_positions[0][0] - wheel_positions[1][0]).abs();
        let actual_rear = (wheel_positions[2][0] - wheel_positions[3][0]).abs();
        for (label, authored, actual) in [
            ("wheelbase", self.wheelbase, actual_base),
            ("front_track", self.front_track, actual_front),
            ("rear_track", self.rear_track, actual_rear),
        ] {
            if (authored - actual).abs() > 0.01 {
                return Err(format!(
                    "{label}={authored} differs from wheel mounts ({actual})"
                ));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_roundtrip_and_reject_bad_mass() {
        let data = "version: 1\nmass_kg: 25.0\nwheelbase: 2.3\nfront_track: 1.8\nrear_track: 1.8\nparameters:\n  wheel_lf.radius: 0.3\n  tire.friction: 1.2\n";
        let cfg = VehicleConfig::parse(data).unwrap();
        let saved = cfg.to_yaml().unwrap();
        let reloaded = VehicleConfig::parse(&saved).unwrap();
        assert_eq!(reloaded.parameters, cfg.parameters);
        assert_eq!(reloaded.mass_kg, cfg.mass_kg);
        assert_eq!(cfg.mass_kg, 25.0);
        assert!(cfg
            .check_wheel_geometry([
                [-0.9, 0.0, -1.15],
                [0.9, 0.0, -1.15],
                [-0.9, 0.0, 1.15],
                [0.9, 0.0, 1.15],
            ])
            .is_ok());
        assert!(cfg.check_wheel_geometry([[0.0; 3]; 4]).is_err());
        assert!(VehicleConfig::parse(&data.replace("25.0", "nan")).is_err());
    }
}
