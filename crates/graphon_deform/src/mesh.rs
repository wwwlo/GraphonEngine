use crate::topology::DeformableTopology;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeformableMesh {
    pub rest_positions: Vec<[f32; 3]>,
    pub topology: DeformableTopology,
}

impl DeformableMesh {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.rest_positions.is_empty() || self.rest_positions.len() > u32::MAX as usize {
            return Err("invalid vertex count");
        }
        if self.rest_positions.iter().flatten().any(|v| !v.is_finite()) {
            return Err("nonfinite rest position");
        }
        self.topology.validate(self.rest_positions.len())
    }
}
