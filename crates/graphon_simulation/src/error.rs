use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SimulationError {
    ZeroId {
        kind: &'static str,
    },
    InvalidConfig {
        field: &'static str,
        min: u64,
        max: u64,
        actual: u64,
    },
    InvalidDelta,
    TimeOverflow,
}

impl fmt::Display for SimulationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ZeroId { kind } => write!(f, "{kind} must be nonzero"),
            Self::InvalidConfig {
                field,
                min,
                max,
                actual,
            } => write!(
                f,
                "simulation.{field}: expected {min}..={max}, got {actual}"
            ),
            Self::InvalidDelta => f.write_str("simulation delta must be finite and nonnegative"),
            Self::TimeOverflow => f.write_str("simulation clock capacity exceeded"),
        }
    }
}

impl std::error::Error for SimulationError {}

impl From<crate::InvalidEntityId> for SimulationError {
    fn from(_: crate::InvalidEntityId) -> Self {
        Self::ZeroId { kind: "AgentId" }
    }
}
