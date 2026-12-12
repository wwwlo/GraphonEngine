use crate::{RegionId, ResidencyState};
use serde::{Deserialize, Serialize};

/// Region representation budget. A pending region load counts against the
/// in-flight limit even if its IO has completed but the owner has not attached it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct StreamingBudget {
    pub max_in_flight: usize,
    pub max_loads_per_frame: usize,
    pub max_attaches_per_frame: usize,
    pub max_unloads_per_frame: usize,
}
impl Default for StreamingBudget {
    fn default() -> Self {
        Self {
            max_in_flight: 8,
            max_loads_per_frame: 2,
            max_attaches_per_frame: 2,
            max_unloads_per_frame: 1,
        }
    }
}
impl StreamingBudget {
    pub fn valid(self) -> bool {
        self.max_in_flight > 0
            && self.max_in_flight <= 1024
            && self.max_loads_per_frame > 0
            && self.max_attaches_per_frame > 0
            && self.max_attaches_per_frame <= 1024
            && self.max_loads_per_frame <= 1024
            && self.max_unloads_per_frame <= 1024
            && self.max_unloads_per_frame > 0
    }
}
#[derive(Clone, Copy, Debug)]
pub struct StreamingInput {
    pub region: RegionId,
    pub state: ResidencyState,
    pub distance: f32,
    pub load_distance: f32,
    pub unload_distance: f32,
    pub pinned: bool,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamingRequest {
    Cancel(RegionId),
    Load(RegionId),
    Unload(RegionId),
}

/// CPU policy only: no mutation of the registry until the adapter accepts a request.
/// Cancel first, then unload, then prioritize pinned and nearest loads.
pub fn plan_streaming(
    inputs: &mut [StreamingInput],
    budget: StreamingBudget,
    in_flight: usize,
    out: &mut Vec<StreamingRequest>,
) {
    out.clear();
    if !budget.valid() {
        return;
    }
    inputs.sort_unstable_by(|a, b| {
        b.pinned
            .cmp(&a.pinned)
            .then_with(|| a.distance.total_cmp(&b.distance))
            .then_with(|| a.region.cmp(&b.region))
    });
    let valid = |i: &StreamingInput| {
        i.distance.is_finite()
            && i.distance >= 0.0
            && i.load_distance.is_finite()
            && i.unload_distance.is_finite()
            && i.load_distance >= 0.0
            && i.unload_distance > i.load_distance
    };
    let mut cancelled = 0usize;
    for i in inputs.iter().filter(|i| valid(i)) {
        if i.state == ResidencyState::Loading && !i.pinned && i.distance > i.unload_distance {
            out.push(StreamingRequest::Cancel(i.region));
            cancelled += 1;
        }
    }
    for i in inputs
        .iter()
        .rev()
        .filter(|i| {
            valid(i)
                && i.state == ResidencyState::Loaded
                && !i.pinned
                && i.distance > i.unload_distance
        })
        .take(budget.max_unloads_per_frame)
    {
        out.push(StreamingRequest::Unload(i.region));
    }
    let slots = budget
        .max_in_flight
        .saturating_sub(in_flight.saturating_sub(cancelled));
    for i in inputs
        .iter()
        .filter(|i| {
            valid(i)
                && i.state == ResidencyState::Unloaded
                && (i.pinned || i.distance <= i.load_distance)
        })
        .take(slots.min(budget.max_loads_per_frame))
    {
        out.push(StreamingRequest::Load(i.region));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn input(id: u64, state: ResidencyState, distance: f32, pinned: bool) -> StreamingInput {
        StreamingInput {
            region: RegionId::new(id).unwrap(),
            state,
            distance,
            load_distance: 10.,
            unload_distance: 20.,
            pinned,
        }
    }
    #[test]
    fn bounded_priority_and_hysteresis() {
        use ResidencyState::*;
        let mut i = [
            input(1, Unloaded, 5., false),
            input(2, Unloaded, 100., true),
            input(3, Loaded, 25., false),
            input(4, Loading, 30., false),
            input(5, Loaded, 15., false),
            input(6, Loaded, 80., true),
        ];
        let mut out = Vec::new();
        let budget = StreamingBudget {
            max_in_flight: 1,
            max_loads_per_frame: 1,
            max_attaches_per_frame: 1,
            max_unloads_per_frame: 1,
        };
        plan_streaming(&mut i, budget, 1, &mut out);
        let id = |v| RegionId::new(v).unwrap();
        assert_eq!(
            out,
            [
                StreamingRequest::Cancel(id(4)),
                StreamingRequest::Unload(id(3)),
                StreamingRequest::Load(id(2))
            ]
        );
        plan_streaming(&mut i, budget, 2, &mut out);
        assert_eq!(out.len(), 2);
    }
}
