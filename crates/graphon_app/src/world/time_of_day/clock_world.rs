//! Scene-owned authored settings and runtime-only clock lifecycle.
//! Rendering, editor preview and saves never advance the gameplay clock.
use super::time_of_day::{clock::CivilDateTime, TimeOfDaySettings};
use super::World;

impl World {
    pub fn set_time_of_day_settings(&mut self, settings: TimeOfDaySettings) -> bool {
        if self.playing || self.time_of_day == settings || !settings.is_valid() {
            return false;
        }
        let clock_changed = self.time_of_day.clock != settings.clock;
        self.time_of_day = settings;
        if clock_changed {
            self.reset_time_of_day_preview();
        } else {
            // Observer / profile changes start a new lighting history, but retain
            // the editor's inspection instant instead of jumping to scene start.
            self.time_state.seek(self.time_state.utc_micros());
        }
        self.touch();
        true
    }

    pub fn preview_time_of_day(&mut self, utc: i64) -> bool {
        if self.playing {
            return false;
        }
        self.time_state.seek(utc);
        true
    }

    pub fn preview_time_of_day_local(&mut self, local: CivilDateTime) -> bool {
        local
            .to_utc_micros(self.time_of_day.clock.utc_offset_minutes)
            .is_some_and(|utc| self.preview_time_of_day(utc))
    }

    pub fn reset_time_of_day_preview(&mut self) {
        if !self.playing {
            self.time_state = self.time_of_day.clock.initial_state();
        }
    }

    pub fn set_time_of_day_preview_playing(&mut self, running: bool) -> bool {
        if self.playing || self.time_state.preview_playing == running {
            return false;
        }
        self.time_state.preview_playing = running;
        self.time_state.paused = !running;
        true
    }

    pub fn time_of_day_preview_playing(&self) -> bool {
        !self.playing && self.time_state.preview_playing
    }

    pub fn seek_time_of_day(&mut self, utc: i64) -> bool {
        if !self.playing {
            return false;
        }
        self.time_state.seek(utc);
        true
    }

    /// Runtime-only pause. Committed ticks continue to be consumed while paused;
    /// resuming never interprets the paused interval as calendar debt.
    pub fn set_time_of_day_paused(&mut self, paused: bool) -> bool {
        if !self.playing || self.time_state.paused == paused {
            return false;
        }
        self.time_state.paused = paused;
        true
    }

    pub fn set_time_of_day_speed(&mut self, speed: f64) -> bool {
        self.playing && self.time_state.set_speed(speed)
    }

    fn committed_calendar_source(&self) -> Option<u128> {
        self.simulation_session
            .as_ref()
            .filter(|s| s.gameplay_enabled())
            .map(|s| s.living.runtime().clock().elapsed_micros())
    }

    pub(super) fn bind_time_of_day_source(&mut self) {
        let committed = self.committed_calendar_source();
        self.time_state.bind_committed_source(committed);
    }

    pub(super) fn advance_debug_calendar(&mut self) {
        let previous = self.time_state.utc_micros();
        self.time_state.step(0., self.committed_calendar_source());
        let current = self.time_state.utc_micros();
        self.time_state.events.defer(previous, current);
    }

    pub(super) fn tick_time_of_day(&mut self, dt: f32) {
        if self.playing {
            let previous = self.time_state.utc_micros();
            self.time_state.step(dt, self.committed_calendar_source());
            self.dispatch_time_of_day_interval(previous, self.time_state.utc_micros());
        } else if self.time_state.preview_playing {
            self.time_state.step(dt, None);
        }
    }
}

#[cfg(test)]
#[path = "clock_world_tests.rs"]
mod tests;
