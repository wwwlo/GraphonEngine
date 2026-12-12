//! Data-driven, deterministic and inspectable goal selection.
use crate::{AgentId, AssetUid, NeedKind, NeedsState, SimulationTick};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum ScoreCurve {
    Linear,
    Square,
    Inverse,
    Step(f32),
    SmoothStep,
}
impl ScoreCurve {
    fn evaluate(self, raw: f32) -> f32 {
        let v = raw.clamp(0.0, 1.0);
        match self {
            Self::Linear => v,
            Self::Square => v * v,
            Self::Inverse => 1.0 - v,
            Self::Step(t) => {
                if v >= t {
                    1.0
                } else {
                    0.0
                }
            }
            Self::SmoothStep => v * v * (3.0 - 2.0 * v),
        }
    }
    fn valid(self) -> bool {
        !matches!(self, Self::Step(t) if !t.is_finite() || !(0.0..=1.0).contains(&t))
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ScoreSource {
    Need(NeedKind),
    Context(AssetUid),
    Trait(AssetUid),
    Threat,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Consideration {
    pub source: ScoreSource,
    pub curve: ScoreCurve,
    pub weight: f32,
    #[serde(default)]
    pub required_minimum: Option<f32>,
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalDefinition {
    pub id: AssetUid,
    pub base: f32,
    pub weight: f32,
    #[serde(default)]
    pub considerations: Vec<Consideration>,
    #[serde(default)]
    pub emergency: bool,
    #[serde(default)]
    pub cooldown_ticks: u64,
    #[serde(default)]
    pub min_commit_ticks: u64,
    #[serde(default)]
    pub inertia: f32,
}
impl GoalDefinition {
    pub fn valid(&self) -> bool {
        self.base.is_finite()
            && (0.0..=1.0).contains(&self.base)
            && self.weight.is_finite()
            && self.weight >= 0.0
            && self.inertia.is_finite()
            && self.inertia >= 0.0
            && self.considerations.iter().all(|c| {
                c.curve.valid()
                    && c.weight.is_finite()
                    && c.weight >= 0.0
                    && c.required_minimum
                        .is_none_or(|v| v.is_finite() && (0.0..=1.0).contains(&v))
            })
    }
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UtilityContext {
    pub factors: BTreeMap<AssetUid, f32>,
    pub traits: BTreeMap<AssetUid, f32>,
    pub threat: f32,
}
impl UtilityContext {
    pub fn valid(&self) -> bool {
        self.threat.is_finite()
            && (0.0..=1.0).contains(&self.threat)
            && self
                .factors
                .values()
                .chain(self.traits.values())
                .all(|v| v.is_finite() && (0.0..=1.0).contains(v))
    }
}
#[derive(Clone, Debug, PartialEq)]
pub struct ScoreDetail {
    pub goal: AssetUid,
    pub score: f32,
    pub factors: Vec<(ScoreSource, f32, f32)>,
    pub blocked: bool,
    pub cooldown: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveGoal {
    pub id: AssetUid,
    pub since: SimulationTick,
}
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct UtilityCheckpoint {
    pub active: BTreeMap<AgentId, ActiveGoal>,
    pub cooldown_until: BTreeMap<(AgentId, AssetUid), SimulationTick>,
}
#[derive(Clone, Debug, Default)]
pub struct UtilitySelector {
    active: BTreeMap<AgentId, ActiveGoal>,
    cooldown_until: BTreeMap<(AgentId, AssetUid), SimulationTick>,
    scores: BTreeMap<AgentId, Vec<ScoreDetail>>,
}
impl UtilitySelector {
    pub fn current(&self, agent: AgentId) -> Option<ActiveGoal> {
        self.active.get(&agent).copied()
    }
    pub fn diagnostics(&self, agent: AgentId) -> &[ScoreDetail] {
        self.scores.get(&agent).map_or(&[], Vec::as_slice)
    }
    pub fn evaluate(
        &mut self,
        agent: AgentId,
        tick: SimulationTick,
        definitions: &[GoalDefinition],
        needs: Option<&NeedsState>,
        context: &UtilityContext,
        mut available: impl FnMut(AssetUid) -> bool,
    ) -> Option<AssetUid> {
        if !context.valid() {
            return self.active.get(&agent).map(|g| g.id);
        }
        let old = self.active.get(&agent).copied();
        let mut details = Vec::new();
        let mut best: Option<(AssetUid, f32, bool)> = None;
        for def in definitions {
            if !def.valid() {
                continue;
            }
            let mut blocked = !available(def.id);
            let cooldown = self
                .cooldown_until
                .get(&(agent, def.id))
                .is_some_and(|until| *until > tick);
            if cooldown && old.map(|g| g.id) != Some(def.id) {
                blocked = true;
            }
            let mut score = (def.base * def.weight).max(0.0);
            let mut factors = Vec::new();
            for consideration in &def.considerations {
                let raw = match consideration.source {
                    ScoreSource::Need(need) => needs
                        .and_then(|n| n.urgency.get(&need).copied())
                        .unwrap_or(0.0),
                    ScoreSource::Context(key) => context.factors.get(&key).copied().unwrap_or(0.0),
                    ScoreSource::Trait(key) => context.traits.get(&key).copied().unwrap_or(0.0),
                    ScoreSource::Threat => context.threat,
                };
                if consideration.required_minimum.is_some_and(|min| raw < min) {
                    blocked = true;
                }
                let scored = consideration.curve.evaluate(raw) * consideration.weight;
                factors.push((consideration.source.clone(), raw, scored));
                score *= scored;
            }
            if old.map(|g| g.id) == Some(def.id) && !def.emergency {
                score += def.inertia;
            }
            if old.is_some_and(|g| {
                g.id == def.id && tick.get().saturating_sub(g.since.get()) < def.min_commit_ticks
            }) {
                score += def.inertia.max(1.0);
            }
            if !blocked
                && best.is_none_or(|(id, s, emergency)| {
                    (def.emergency && !emergency)
                        || (def.emergency == emergency && (score > s || score == s && def.id < id))
                })
            {
                best = Some((def.id, score, def.emergency));
            }
            details.push(ScoreDetail {
                goal: def.id,
                score,
                factors,
                blocked,
                cooldown,
            });
        }
        details.sort_by_key(|d| d.goal);
        self.scores.insert(agent, details);
        let selected = best.map(|(id, _, _)| id);
        if selected != old.map(|g| g.id) {
            if let Some(previous) = old {
                if let Some(def) = definitions.iter().find(|d| d.id == previous.id) {
                    self.cooldown_until.insert(
                        (agent, previous.id),
                        SimulationTick::new(tick.get().saturating_add(def.cooldown_ticks)),
                    );
                }
            }
            if let Some(id) = selected {
                self.active.insert(agent, ActiveGoal { id, since: tick });
            } else {
                self.active.remove(&agent);
            }
        }
        selected
    }
    pub fn clear(&mut self, agent: AgentId) {
        self.active.remove(&agent);
        self.scores.remove(&agent);
        self.cooldown_until.retain(|(id, _), _| *id != agent);
    }
    pub fn checkpoint(&self) -> UtilityCheckpoint {
        UtilityCheckpoint {
            active: self.active.clone(),
            cooldown_until: self.cooldown_until.clone(),
        }
    }
    pub fn restore(saved: UtilityCheckpoint, now: SimulationTick) -> Option<Self> {
        if saved.active.values().any(|g| g.since > now) {
            return None;
        }
        Some(Self {
            active: saved.active,
            cooldown_until: saved.cooldown_until,
            scores: BTreeMap::new(),
        })
    }
}
