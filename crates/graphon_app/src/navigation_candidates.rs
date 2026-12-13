//! Bounded GPU broad phase for local steering. Exact detour checks stay in navigation.
use crate::simulation_gpu::{
    CandidateBatch, CandidateEntity, CandidateGpuExecutor, CandidateLimits, CandidateResult,
    CandidateStamp,
};
use graphon_navigation::OnlineNeighbour;
use graphon_simulation::{PersistentEntityId, SimulationEpoch, SimulationTick};
use std::sync::{mpsc, Arc, Weak};

pub(crate) struct Request {
    batch: CandidateBatch,
    reply: Reply,
}
struct Reply {
    stamp: CandidateStamp,
    live: Weak<()>,
    tx: mpsc::SyncSender<CandidateResult>,
}

#[derive(Default)]
pub(crate) struct RenderCandidates {
    executor: Option<CandidateGpuExecutor>,
    reply: Option<Reply>,
    disabled: bool,
}
impl RenderCandidates {
    pub fn pump(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        rx: &mpsc::Receiver<Request>,
    ) {
        if let (Some(executor), Some(reply)) = (&mut self.executor, &self.reply) {
            let _ = device.poll(wgpu::PollType::Poll);
            if reply.live.upgrade().is_none() {
                executor.cancel();
            }
            // The simulation owner drops its lease at the tick deadline. Keep
            // polling retired slots until the submission fence releases them.
            if let Some(Ok(result)) = executor.poll(reply.stamp, reply.stamp.tick) {
                let _ = reply.tx.try_send(result);
            }
            if executor.busy() {
                return;
            }
            self.reply = None;
        }
        let Ok(request) = rx.try_recv() else { return };
        if self.disabled || request.reply.live.upgrade().is_none() {
            return;
        }
        if self.executor.is_none() {
            match CandidateGpuExecutor::new(device, CandidateLimits::default()) {
                Ok(executor) => self.executor = Some(executor),
                Err(error) => {
                    self.disabled = true;
                    log::warn!("Navigation GPU unavailable: {error:?}");
                    return;
                }
            }
        }
        let executor = self.executor.as_mut().unwrap();
        match executor.try_submit(device, queue, request.batch) {
            Ok(None) => self.reply = Some(request.reply),
            Ok(Some(result)) => {
                let _ = request.reply.tx.try_send(result);
            }
            Err(_) => {} // Receiver disconnects, steering uses the complete list.
        }
    }
}

struct Snapshot {
    stamp: CandidateStamp,
    entities: Vec<CandidateEntity>,
    _lease: Arc<()>,
    rx: mpsc::Receiver<CandidateResult>,
    result: Option<CandidateResult>,
}
#[derive(Default)]
pub(crate) struct SteeringCandidates {
    pub sender: Option<mpsc::SyncSender<Request>>,
    snapshot: Option<Snapshot>,
    revision: u64,
    scratch: Vec<OnlineNeighbour>,
}

// With radius <= 1, the detour clearance is <= 3 m. Lateral reach <= 6.35,
// forward reach <= 7.55. Including snap and segment clearance the entire test
// fits inside 13 m. Two actors can each move 4 m since submission. Use 24 m
// projected on XZ; the exact vertical, region and NavMesh tests still run.
const SEARCH: f32 = 24.;
fn projected(n: &OnlineNeighbour) -> [f32; 3] {
    [n.position.x, 0., n.position.z]
}
fn covered(old: &CandidateEntity, current: &OnlineNeighbour) -> bool {
    old.id == current.id
        && (0.0..=1.0).contains(&current.radius)
        && glam::Vec3::from_array(old.position)
            .distance_squared(glam::Vec3::from_array(projected(current)))
            <= 16.
}
impl SteeringCandidates {
    pub fn begin(
        &mut self,
        epoch: SimulationEpoch,
        tick: SimulationTick,
        neighbours: &[OnlineNeighbour],
        generation: impl Fn(PersistentEntityId) -> Option<u64>,
    ) {
        let Some(sender) = self.sender.as_ref() else {
            return;
        };
        let limits = CandidateLimits::default();
        if !(32..=limits.max_entities as usize).contains(&neighbours.len()) {
            self.snapshot = None;
            return;
        }
        if let Some(snapshot) = &mut self.snapshot {
            if snapshot.stamp.epoch == epoch
                && tick
                    .get()
                    .checked_sub(snapshot.stamp.tick.get())
                    .is_some_and(|age| age < limits.deadline_ticks)
                && snapshot.entities.len() == neighbours.len()
                && snapshot
                    .entities
                    .iter()
                    .zip(neighbours)
                    .all(|(old, n)| covered(old, n) && generation(n.id) == Some(old.generation))
            {
                if snapshot.result.is_some() {
                    return;
                }
                match snapshot.rx.try_recv() {
                    Ok(result) if result.is_current(snapshot.stamp, &snapshot.entities) => {
                        snapshot.result = Some(result);
                        return;
                    }
                    Err(mpsc::TryRecvError::Empty) => return,
                    _ => {}
                }
            }
        }
        self.snapshot = None;
        let Some(revision) = self.revision.checked_add(1) else {
            return;
        };
        let mut entities = Vec::with_capacity(neighbours.len());
        for n in neighbours {
            let Some(generation) = generation(n.id) else {
                return;
            };
            if !n.position.is_finite() || !(0.0..=1.0).contains(&n.radius) {
                return;
            }
            entities.push(CandidateEntity {
                id: n.id,
                generation,
                position: projected(n),
                radius: n.radius,
            });
        }
        let stamp = CandidateStamp {
            epoch,
            tick,
            revision,
        };
        let batch = CandidateBatch {
            stamp,
            eye: [0.; 3],
            distances: [SEARCH; 3],
            cell_size: SEARCH,
            neighbor_radius: SEARCH,
            entities: entities.clone(),
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let lease = Arc::new(());
        let reply = Reply {
            stamp,
            live: Arc::downgrade(&lease),
            tx,
        };
        if sender.try_send(Request { batch, reply }).is_ok() {
            self.revision = revision;
            self.snapshot = Some(Snapshot {
                stamp,
                entities,
                _lease: lease,
                rx,
                result: None,
            });
        }
    }
    pub fn moved(&mut self, index: usize, n: &OnlineNeighbour) {
        if self
            .snapshot
            .as_ref()
            .is_some_and(|s| !covered(&s.entities[index], n))
        {
            self.snapshot = None;
        }
    }
    pub fn select<'a>(
        &'a mut self,
        me: &OnlineNeighbour,
        neighbours: &'a [OnlineNeighbour],
        side: f32,
    ) -> &'a [OnlineNeighbour] {
        let Some(snapshot) = &self.snapshot else {
            return neighbours;
        };
        let Some(result) = &snapshot.result else {
            return neighbours;
        };
        let Some(index) = neighbours.iter().position(|n| n.id == me.id) else {
            return neighbours;
        };
        let row = &result.rows[index];
        if row.overflow || side.abs() != 1. || !covered(&snapshot.entities[index], me) {
            return neighbours;
        }
        self.scratch.clear();
        for &idx in &row.neighbors {
            let Some(n) = neighbours.get(idx as usize) else {
                return neighbours;
            };
            self.scratch.push(*n);
        }
        &self.scratch
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use graphon_simulation::RegionId;
    fn group(count: u64) -> Vec<OnlineNeighbour> {
        (1..=count)
            .map(|id| OnlineNeighbour {
                id: PersistentEntityId::new(id).unwrap(),
                region: RegionId::new(1).unwrap(),
                position: glam::Vec3::new(id as f32 * 15., 0., 0.),
                radius: 0.5,
                half_height: 1.,
            })
            .collect()
    }
    fn begin(
        cache: &mut SteeringCandidates,
        epoch: SimulationEpoch,
        group: &[OnlineNeighbour],
        generation: u64,
    ) {
        cache.begin(epoch, SimulationTick::new(3), group, |_| Some(generation));
    }
    #[test]
    fn fallback_on_motion_stale_generation_deadline_and_overflow() {
        let mut group = group(70);
        let epoch = SimulationEpoch::allocate();
        let (sender, rx) = mpsc::sync_channel(1);
        let mut cache = SteeringCandidates {
            sender: Some(sender),
            ..Default::default()
        };
        begin(&mut cache, epoch, &group, 1);
        let request = rx.recv().unwrap();
        assert_eq!(cache.select(&group[0], &group, 1.).len(), 70);
        let result = request.batch.cpu(CandidateLimits::default()).unwrap();
        request.reply.tx.send(result).unwrap();
        begin(&mut cache, epoch, &group, 1);
        assert_eq!(cache.select(&group[0], &group, 1.).len(), 1);
        group[2].position.x -= 5.;
        cache.moved(2, &group[2]);
        assert_eq!(cache.select(&group[0], &group, 1.).len(), 70);
        for n in &mut group {
            n.position = glam::Vec3::ZERO;
        }
        begin(&mut cache, epoch, &group, 1);
        let request = rx.recv().unwrap();
        let result = request.batch.cpu(CandidateLimits::default()).unwrap();
        assert!(result.rows[0].overflow);
        request.reply.tx.send(result).unwrap();
        begin(&mut cache, epoch, &group, 1);
        assert_eq!(cache.select(&group[0], &group, 1.).len(), 70);
        begin(&mut cache, epoch, &group, 2);
        assert!(request.reply.live.upgrade().is_none());
        let next = rx.recv().unwrap();
        cache.begin(epoch, SimulationTick::new(5), &group, |_| Some(2));
        assert!(next.reply.live.upgrade().is_none());
    }

    #[test]
    #[ignore = "requires physical GPU"]
    fn navigation_gpu_submission_and_consumer() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter =
            pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions::default()))
                .unwrap();
        assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
        let (device, queue) =
            pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor::default())).unwrap();
        let (sender, rx) = mpsc::sync_channel(1);
        let mut cache = SteeringCandidates {
            sender: Some(sender),
            ..Default::default()
        };
        let mut render = RenderCandidates::default();
        let epoch = SimulationEpoch::allocate();
        let group = group(32);
        let start = std::time::Instant::now();
        loop {
            begin(&mut cache, epoch, &group, 1);
            if let Some(result) = cache.snapshot.as_ref().and_then(|s| s.result.as_ref()) {
                assert_eq!(
                    result.execution,
                    crate::simulation_gpu::CandidateExecution::GpuCompute
                );
                break;
            }
            render.pump(&device, &queue, &rx);
            assert!(start.elapsed().as_secs() < 10);
            std::thread::yield_now();
        }
        let local = cache.select(&group[0], &group, 1.);
        assert_eq!(local.len(), 1);
        assert_eq!(local[0].id, group[1].id);
    }
}
