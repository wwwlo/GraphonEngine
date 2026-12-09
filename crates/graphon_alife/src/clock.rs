use crate::{AlifeError, SimulationConfig, SimulationTick};
use serde::{Deserialize, Serialize};
use std::time::Duration;

const NANOS_PER_MICRO: u128 = 1000;
const NANOS_PER_SECOND: f64 = 1_000_000_000.0;
// Keep pending time representable as u64 microseconds plus sub-microsecond remainder.
const MAX_PENDING_NANOS: u128 = u64::MAX as u128 * NANOS_PER_MICRO + 999;

/// Integer-time clock independent of physics and rendering. Accrual and tick
/// consumption are separate: the future scheduler decides how much work to do.
/// Unconsumed elapsed time remains debt rather than being silently dropped.
#[derive(Clone, Debug, PartialEq)]
pub struct WorldClock {
    tick: SimulationTick,
    tick_micros: u64,
    pending_nanos: u128,
    fractional_nanos: f64,
}

/// Save only integer debt and its sub-nanosecond remainder, never wall time.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClockCheckpoint {
    pub tick: SimulationTick,
    pub tick_micros: u64,
    pub pending_micros: u64,
    pub pending_submicro_nanos: u16,
    pub fractional_nanos: f64,
}

impl WorldClock {
    pub fn checkpoint(&self) -> ClockCheckpoint {
        ClockCheckpoint {
            tick: self.tick,
            tick_micros: self.tick_micros,
            pending_micros: (self.pending_nanos / NANOS_PER_MICRO) as u64,
            pending_submicro_nanos: (self.pending_nanos % NANOS_PER_MICRO) as u16,
            fractional_nanos: self.fractional_nanos,
        }
    }

    pub fn restore(config: &SimulationConfig, saved: ClockCheckpoint) -> Result<Self, AlifeError> {
        if saved.tick_micros != config.tick_micros()
            || saved.pending_submicro_nanos >= 1000
            || !saved.fractional_nanos.is_finite()
            || !(0.0..1.0).contains(&saved.fractional_nanos)
        {
            return Err(AlifeError::InvalidDelta);
        }
        Ok(Self {
            tick: saved.tick,
            tick_micros: saved.tick_micros,
            pending_nanos: u128::from(saved.pending_micros) * NANOS_PER_MICRO
                + u128::from(saved.pending_submicro_nanos),
            fractional_nanos: saved.fractional_nanos,
        })
    }

    pub fn new(config: &SimulationConfig) -> Self {
        Self {
            tick: SimulationTick::ZERO,
            tick_micros: config.tick_micros(),
            pending_nanos: 0,
            fractional_nanos: 0.0,
        }
    }

    pub const fn tick(&self) -> SimulationTick {
        self.tick
    }

    pub const fn tick_micros(&self) -> u64 {
        self.tick_micros
    }

    pub fn elapsed_micros(&self) -> u128 {
        u128::from(self.tick.get()) * u128::from(self.tick_micros)
    }

    pub fn pending_ticks(&self) -> u64 {
        // Config enforces at least 1000 microseconds per tick.
        (self.pending_nanos / self.quantum_nanos()) as u64
    }

    pub const fn pending_nanos(&self) -> u128 {
        self.pending_nanos
    }

    /// Fractional nanoseconds retained when using floating-point frame deltas.
    pub const fn fractional_nanos(&self) -> f64 {
        self.fractional_nanos
    }

    /// Preferred input for deterministic tests and recorded replay.
    pub fn accrue(&mut self, elapsed: Duration) -> Result<(), AlifeError> {
        self.pending_nanos = self.checked_pending(elapsed.as_nanos())?;
        Ok(())
    }

    /// Frame-delta adapter. Sub-nanosecond remainder is preserved; exact
    /// replay should pass Duration rather than accumulate binary float error.
    pub fn accrue_seconds(&mut self, seconds: f64) -> Result<(), AlifeError> {
        if !seconds.is_finite() || seconds < 0.0 {
            return Err(AlifeError::InvalidDelta);
        }
        let nanos = seconds * NANOS_PER_SECOND + self.fractional_nanos;
        if !nanos.is_finite() || nanos >= (MAX_PENDING_NANOS + 1) as f64 {
            return Err(AlifeError::TimeOverflow);
        }
        let integral = nanos.floor();
        let pending = self.checked_pending(integral as u128)?;
        self.pending_nanos = pending;
        self.fractional_nanos = nanos - integral;
        Ok(())
    }

    /// Consume exactly one due tick. On overflow leave state unchanged.
    pub fn take_tick(&mut self) -> Result<Option<SimulationTick>, AlifeError> {
        let quantum = self.quantum_nanos();
        if self.pending_nanos < quantum {
            return Ok(None);
        }
        let next = self.tick.checked_next()?;
        self.pending_nanos -= quantum;
        self.tick = next;
        Ok(Some(next))
    }

    fn quantum_nanos(&self) -> u128 {
        u128::from(self.tick_micros) * NANOS_PER_MICRO
    }

    fn checked_pending(&self, added: u128) -> Result<u128, AlifeError> {
        self.pending_nanos
            .checked_add(added)
            .filter(|&value| value <= MAX_PENDING_NANOS)
            .ok_or(AlifeError::TimeOverflow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clock() -> WorldClock {
        WorldClock::new(&SimulationConfig::default())
    }

    #[test]
    fn exact_boundary_and_debt() {
        let mut clock = clock();
        clock.accrue(Duration::from_micros(99_999)).unwrap();
        assert_eq!(clock.take_tick().unwrap(), None);
        clock.accrue(Duration::from_micros(1)).unwrap();
        assert_eq!(clock.take_tick().unwrap(), Some(SimulationTick::new(1)));
        clock.accrue(Duration::from_secs(2)).unwrap();
        assert_eq!(clock.pending_ticks(), 20);
        assert_eq!(clock.take_tick().unwrap(), Some(SimulationTick::new(2)));
        assert_eq!(clock.pending_ticks(), 19);
        assert_eq!(clock.elapsed_micros(), 200_000);
    }

    #[test]
    fn exact_elapsed_is_partition_independent() {
        let mut whole = clock();
        whole.accrue(Duration::from_secs(3)).unwrap();
        let mut split = clock();
        for _ in 0..3000 {
            split.accrue(Duration::from_millis(1)).unwrap();
            while split.take_tick().unwrap().is_some() {}
        }
        while whole.take_tick().unwrap().is_some() {}
        assert_eq!(whole, split);
        assert_eq!(split.tick().get(), 30);
    }

    #[test]
    fn fractional_time_is_not_discarded() {
        let mut clock = clock();
        for _ in 0..4 {
            clock.accrue_seconds(0.25e-9).unwrap();
        }
        assert_eq!(clock.pending_nanos(), 1);
        assert_eq!(clock.fractional_nanos(), 0.0);
    }

    #[test]
    fn invalid_inputs_are_transactional() {
        let mut clock = clock();
        clock.accrue(Duration::from_millis(50)).unwrap();
        let before = clock.clone();
        for seconds in [-1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(clock.accrue_seconds(seconds), Err(AlifeError::InvalidDelta));
            assert_eq!(clock, before);
        }
        assert_eq!(
            clock.accrue_seconds(f64::MAX),
            Err(AlifeError::TimeOverflow)
        );
        assert_eq!(clock.accrue(Duration::MAX), Err(AlifeError::TimeOverflow));
        assert_eq!(clock, before);
    }

    #[test]
    fn tick_overflow_does_not_consume_debt() {
        let mut clock = clock();
        clock.tick = SimulationTick::new(u64::MAX);
        clock.accrue(Duration::from_millis(100)).unwrap();
        let before = clock.clone();
        assert_eq!(clock.take_tick(), Err(AlifeError::TimeOverflow));
        assert_eq!(clock, before);
    }
}
