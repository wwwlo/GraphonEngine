//! Device-independent logical playback clocks and source selection.

use std::collections::HashMap;

use glam::Vec3;

use crate::{buffer::region_frames, AudioLibrary, EmitterFrame};

/// Optional per-voice controls; emitter/frame constructors remain compatible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VoicePolicy {
    pub allow_physical: bool,
    pub playing: bool,
    pub paused: bool,
    pub critical: bool,
    /// Higher values receive sources sooner, within the criticality class.
    pub priority: f32,
    /// Zero selects an adaptive interval based on distance/audibility.
    pub spatial_interval_seconds: f64,
    /// Occlusion/EFX cadence is independent of playback and position.
    pub occlusion_interval_seconds: f64,
}

impl Default for VoicePolicy {
    fn default() -> Self {
        Self {
            allow_physical: true,
            playing: true,
            paused: false,
            critical: false,
            priority: 0.0,
            spatial_interval_seconds: 0.0,
            occlusion_interval_seconds: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum PhysicalVoiceState {
    Virtual,
    Playing,
    /// A failed backend operation never counts as applied playback/removal.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq)]
pub struct VoiceStatus {
    pub asset_key: String,
    pub asset_revision: u64,
    /// PCM frame offset relative to the trimmed region (not interleaved samples).
    pub sample_cursor: u64,
    pub finished: bool,
    pub source_allocated: bool,
    pub physical: PhysicalVoiceState,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    SourceAllocated(String),
    SourceRemoved(String),
    BackendFailed { name: String, error: String },
}

/// Portable plain data; the World owns its serialization. No AL object IDs or
/// process-local library revision may cross this boundary.
#[derive(Clone, Debug)]
pub struct VoiceCheckpoint {
    pub emitter: EmitterFrame,
    pub policy: VoicePolicy,
    pub sample_cursor: f64,
    pub sample_rate: u32,
    pub region_start_frame: u64,
    pub region_length_frames: u64,
    pub finished: bool,
    pub waiting_seconds: f64,
    pub retained: bool,
    pub one_shot: Option<OneShotCheckpoint>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OneShotCheckpoint {
    pub group: crate::system::OneShotGroup,
    pub audibility: f32,
    pub sequence: u64,
}

pub(crate) struct LogicalVoice {
    pub emitter: EmitterFrame,
    pub revision: u64,
    pub cursor: f64,
    pub region_start: usize,
    pub length: usize,
    pub frequency: u32,
    pub finished: bool,
    pub waiting_seconds: f64,
    pub spatial_elapsed: f64,
    pub occlusion_elapsed: f64,
    pub physical: PhysicalVoiceState,
}

impl LogicalVoice {
    pub fn from_checkpoint(
        saved: &VoiceCheckpoint,
        library: &AudioLibrary,
    ) -> Result<Self, String> {
        let emitter = &saved.emitter;
        let valid_settings = emitter.pos.is_finite()
            && [
                emitter.gain,
                emitter.pitch,
                emitter.reference_distance,
                emitter.max_distance,
                emitter.send_reverb,
                emitter.send_echo,
                emitter.occlusion,
                emitter.trim.0,
                emitter.trim.1,
                saved.policy.priority,
            ]
            .iter()
            .all(|value| value.is_finite())
            && emitter.pitch > 0.0
            && saved.policy.spatial_interval_seconds.is_finite()
            && saved.policy.spatial_interval_seconds >= 0.0
            && saved.policy.occlusion_interval_seconds.is_finite()
            && saved.policy.occlusion_interval_seconds >= 0.0;
        if emitter.name.is_empty() || emitter.buffer.is_empty() || !valid_settings {
            return Err("invalid checkpoint identity or emitter settings".into());
        }
        if saved.sample_rate == 0
            || saved.region_length_frames == 0
            || !saved.sample_cursor.is_finite()
            || saved.sample_cursor < 0.0
            || saved.sample_cursor > saved.region_length_frames as f64
            || !saved.waiting_seconds.is_finite()
            || saved.waiting_seconds < 0.0
        {
            return Err("invalid checkpoint sample clock".into());
        }
        if let Some(shot) = saved.one_shot {
            if emitter.looping || !shot.audibility.is_finite() {
                return Err("invalid transient one-shot checkpoint".into());
            }
        }
        let mut voice = Self::new(emitter, library);
        if voice.finished {
            return Err(format!(
                "checkpoint asset unavailable or empty: {}",
                emitter.buffer
            ));
        }
        let index = library
            .id_of(&emitter.buffer)
            .expect("resolved checkpoint asset");
        if library.asset(index).channels > 2 {
            return Err("unsupported checkpoint audio channels".into());
        }
        let absolute_seconds =
            (saved.region_start_frame as f64 + saved.sample_cursor) / f64::from(saved.sample_rate);
        voice.cursor =
            (absolute_seconds * f64::from(voice.frequency) - voice.region_start as f64).max(0.0);
        voice.advance(0.0, emitter, VoicePolicy::default());
        if saved.finished {
            if emitter.looping {
                return Err("loop checkpoint cannot be finished".into());
            }
            voice.finished = true;
            voice.cursor = voice.length as f64;
        }
        voice.waiting_seconds = saved.waiting_seconds;
        Ok(voice)
    }

    pub fn new(emitter: &EmitterFrame, library: &AudioLibrary) -> Self {
        let (region_start, length, frequency) =
            library.id_of(&emitter.buffer).map_or((0, 0, 0), |index| {
                let asset = library.asset(index);
                let (start, end) = region_frames(asset, emitter.trim.0, emitter.trim.1);
                (start, end.saturating_sub(start), asset.freq)
            });
        Self {
            emitter: emitter.clone(),
            revision: library.version(),
            cursor: 0.0,
            region_start,
            length,
            frequency,
            finished: length == 0 || frequency == 0,
            waiting_seconds: 0.0,
            spatial_elapsed: f64::INFINITY,
            occlusion_elapsed: f64::INFINITY,
            physical: PhysicalVoiceState::Virtual,
        }
    }

    pub fn sample_cursor(&self) -> u64 {
        (self.cursor + 1e-8).floor() as u64
    }

    pub fn advance(&mut self, delta: f64, emitter: &EmitterFrame, policy: VoicePolicy) {
        let delta = if delta.is_finite() {
            delta.max(0.0)
        } else {
            0.0
        };
        self.spatial_elapsed += delta;
        self.occlusion_elapsed += delta;
        if self.finished || emitter.paused || policy.paused || !policy.playing {
            return;
        }
        let pitch = if emitter.pitch.is_finite() {
            emitter.pitch.max(0.01)
        } else {
            1.0
        };
        self.cursor += delta * f64::from(self.frequency) * f64::from(pitch);
        if emitter.looping {
            self.cursor %= self.length as f64;
        } else if self.cursor >= self.length as f64 {
            self.cursor = self.length as f64;
            self.finished = true;
        }
    }

    pub fn spatial_due(&self, emitter: &EmitterFrame, policy: VoicePolicy, listener: Vec3) -> bool {
        let interval = if policy.spatial_interval_seconds > 0.0 {
            policy.spatial_interval_seconds
        } else if emitter.pos.distance(listener) <= emitter.reference_distance.max(1.0) * 4.0 {
            0.0
        } else if audibility(emitter, listener) > 0.1 {
            0.05
        } else {
            0.2
        };
        self.spatial_elapsed >= interval
    }
}

fn audibility(emitter: &EmitterFrame, listener: Vec3) -> f64 {
    if !emitter.spatial { return f64::from(emitter.gain.max(0.0)); }
    let reference = emitter.reference_distance.max(0.01);
    let distance = emitter.pos.distance(listener).max(reference);
    let attenuation = reference / distance;
    let gain = emitter.gain.max(0.0) * attenuation;
    if gain.is_finite() {
        f64::from(gain)
    } else {
        0.0
    }
}

/// Aging is additive, so an eligible ordinary voice eventually gets a slot
/// within its criticality class. Ties use the stable logical name, never map order.
pub(crate) fn select_voices(
    emitters: &[EmitterFrame],
    voices: &HashMap<String, LogicalVoice>,
    policies: &HashMap<String, VoicePolicy>,
    virtual_emitters: &std::collections::HashSet<String>,
    listener: Vec3,
    capacity: usize,
) -> Vec<String> {
    let mut ranked: Vec<_> = emitters
        .iter()
        .filter_map(|emitter| {
            let voice = voices.get(&emitter.name)?;
            let policy = policies.get(&emitter.name).copied().unwrap_or_default();
            if virtual_emitters.contains(&emitter.name)
                || !policy.allow_physical
                || !policy.playing
                || policy.paused
                || emitter.paused
                || voice.finished
            {
                return None;
            }
            let priority = if policy.priority.is_finite() {
                policy.priority.clamp(-1000.0, 1000.0)
            } else {
                0.0
            };
            let score = f64::from(priority) + audibility(emitter, listener) + voice.waiting_seconds;
            Some((emitter.name.clone(), policy.critical, score))
        })
        .collect();
    ranked.sort_by(|a, b| {
        b.1.cmp(&a.1)
            .then_with(|| b.2.total_cmp(&a.2))
            .then_with(|| a.0.cmp(&b.0))
    });
    ranked.dedup_by(|a, b| a.0 == b.0);
    ranked
        .into_iter()
        .take(capacity)
        .map(|(name, _, _)| name)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AudioLibrary, EmitterFrame};
    use glam::Vec3;

    fn library() -> AudioLibrary {
        let mut library = AudioLibrary::default();
        library.push("clip".into(), vec![0.0; 100], 100, 1);
        library
    }

    #[test]
    fn virtual_clock_keeps_fractional_samples_and_pitch() {
        let library = library();
        let mut emitter = EmitterFrame::neutral("voice".into(), "clip".into(), Vec3::ZERO);
        emitter.pitch = 2.0;
        let mut voice = LogicalVoice::new(&emitter, &library);
        for _ in 0..10 {
            voice.advance(0.001, &emitter, VoicePolicy::default());
        }
        assert_eq!(voice.sample_cursor(), 2);
    }

    #[test]
    fn pause_loop_and_completed_oneshot_have_sample_boundaries() {
        let library = library();
        let mut emitter = EmitterFrame::neutral("voice".into(), "clip".into(), Vec3::ZERO);
        emitter.trim = (0.2, 0.5);
        let mut voice = LogicalVoice::new(&emitter, &library);
        voice.advance(0.4, &emitter, VoicePolicy::default());
        assert_eq!(voice.sample_cursor(), 10);
        let paused = VoicePolicy {
            paused: true,
            ..Default::default()
        };
        voice.advance(1.0, &emitter, paused);
        assert_eq!(voice.sample_cursor(), 10);
        emitter.looping = false;
        voice.advance(1.0, &emitter, VoicePolicy::default());
        assert!(voice.finished);
        voice.advance(1.0, &emitter, VoicePolicy::default());
        assert_eq!(voice.sample_cursor(), 30);
    }

    #[test]
    fn virtual_mask_does_not_consume_the_only_source() {
        let library = library();
        let a = EmitterFrame::neutral("a".into(), "clip".into(), Vec3::ZERO);
        let b = EmitterFrame::neutral("b".into(), "clip".into(), Vec3::ZERO);
        let voices = HashMap::from([
            (a.name.clone(), LogicalVoice::new(&a, &library)),
            (b.name.clone(), LogicalVoice::new(&b, &library)),
        ]);
        let policies = HashMap::from([(
            "a".into(),
            VoicePolicy {
                critical: true,
                ..Default::default()
            },
        )]);
        let mask = std::collections::HashSet::from(["a".into()]);
        let emitters = [a, b];
        assert_eq!(
            select_voices(&emitters, &voices, &policies, &mask, Vec3::ZERO, 1),
            ["b"]
        );
        assert_eq!(
            select_voices(
                &emitters,
                &voices,
                &policies,
                &Default::default(),
                Vec3::ZERO,
                1
            ),
            ["a"]
        );
    }

    #[test]
    fn selection_is_stable_and_aging_prevents_starvation() {
        let library = library();
        let a = EmitterFrame::neutral("a".into(), "clip".into(), Vec3::ZERO);
        let b = EmitterFrame::neutral("b".into(), "clip".into(), Vec3::ZERO);
        let mut voices = std::collections::HashMap::from([
            (a.name.clone(), LogicalVoice::new(&a, &library)),
            (b.name.clone(), LogicalVoice::new(&b, &library)),
        ]);
        let policies = std::collections::HashMap::new();
        assert_eq!(
            select_voices(
                &[b.clone(), a.clone()],
                &voices,
                &policies,
                &Default::default(),
                Vec3::ZERO,
                1
            ),
            vec!["a"]
        );
        voices.get_mut("b").unwrap().waiting_seconds = 20.0;
        assert_eq!(
            select_voices(
                &[a, b],
                &voices,
                &policies,
                &Default::default(),
                Vec3::ZERO,
                1
            ),
            vec!["b"]
        );
    }

    #[test]
    fn critical_and_explicit_virtual_policy_control_selection() {
        let library = library();
        let a = EmitterFrame::neutral("a".into(), "clip".into(), Vec3::ZERO);
        let b = EmitterFrame::neutral("b".into(), "clip".into(), Vec3::ZERO);
        let voices = std::collections::HashMap::from([
            (a.name.clone(), LogicalVoice::new(&a, &library)),
            (b.name.clone(), LogicalVoice::new(&b, &library)),
        ]);
        let mut policies = std::collections::HashMap::from([(
            "b".into(),
            VoicePolicy {
                critical: true,
                ..Default::default()
            },
        )]);
        assert_eq!(
            select_voices(
                &[a.clone(), b.clone()],
                &voices,
                &policies,
                &Default::default(),
                Vec3::ZERO,
                1
            ),
            vec!["b"]
        );
        policies.get_mut("b").unwrap().allow_physical = false;
        assert_eq!(
            select_voices(
                &[a, b],
                &voices,
                &policies,
                &Default::default(),
                Vec3::ZERO,
                1
            ),
            vec!["a"]
        );
    }

    #[test]
    fn distant_position_cadence_is_independent_of_sample_clock() {
        let library = library();
        let emitter =
            EmitterFrame::neutral("voice".into(), "clip".into(), Vec3::new(50.0, 0.0, 0.0));
        let mut voice = LogicalVoice::new(&emitter, &library);
        voice.spatial_elapsed = 0.0;
        voice.advance(0.1, &emitter, VoicePolicy::default());
        assert_eq!(voice.sample_cursor(), 10);
        assert!(!voice.spatial_due(&emitter, VoicePolicy::default(), Vec3::ZERO));
        voice.advance(0.1, &emitter, VoicePolicy::default());
        assert_eq!(voice.sample_cursor(), 20);
        assert!(voice.spatial_due(&emitter, VoicePolicy::default(), Vec3::ZERO));
    }
}
