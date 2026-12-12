//! Regional path queries and local collision-avoidance steering.
use crate::{LocalAnchor, LocalNavLink, LocalPath, NavigationGraph, RegionNavBake};
use glam::Vec3;
use graphon_simulation::{PersistentEntityId as AgentId, PortalId, RegionId, SimulationTick};
use std::collections::BTreeMap;
fn local_path(
    nav: &crate::NavMeshData,
    from: [f32; 3],
    to: [f32; 3],
    quantum: u64,
    speed: f32,
) -> Option<LocalPath> {
    let from = Vec3::from_array(from);
    let to = Vec3::from_array(to);
    let path = crate::find_path(nav, from, to)?;
    if path.first()?.distance(from) > 2. || path.last()?.distance(to) > 2. {
        return None;
    }
    let length = path
        .windows(2)
        .map(|p| f64::from(p[0].distance(p[1])))
        .sum::<f64>();
    let ticks = (length / f64::from(speed) * 1_000_000. / quantum as f64).ceil();
    if !ticks.is_finite() || ticks > (u64::MAX / 1000) as f64 {
        return None;
    }
    Some(LocalPath {
        points: path.into_iter().map(|p| p.to_array()).collect(),
        travel_ticks: ticks as u64,
    })
}
/// Authoring bake: explicit portal markers are snapped onto the authored
/// .genav. Only complete paths become hierarchical edges.
pub fn bake_region_portals(
    graph: &NavigationGraph,
    region: RegionId,
    nav: &crate::NavMeshData,
    quantum: u64,
) -> RegionNavBake {
    let portals: Vec<_> = graph.portals().collect();
    let mut anchors = Vec::new();
    for p in &portals {
        if p.from == region {
            anchors.push((LocalAnchor::Exit(p.id), p.exit));
        }
        if p.to == region {
            anchors.push((LocalAnchor::Entry(p.id), p.entry));
        }
    }
    let mut links = Vec::new();
    for (from, position) in anchors {
        for p in &portals {
            if p.from == region {
                if let Some(path) = local_path(nav, position, p.exit, quantum, 2.) {
                    links.push(LocalNavLink {
                        from,
                        to: p.id,
                        path,
                    });
                }
            }
        }
    }
    RegionNavBake { region, links }
}
pub fn start_paths(
    graph: &NavigationGraph,
    region: RegionId,
    position: [f32; 3],
    nav: &crate::NavMeshData,
    quantum: u64,
) -> BTreeMap<PortalId, LocalPath> {
    graph
        .portals()
        .filter(|p| p.from == region)
        .filter_map(|p| Some((p.id, local_path(nav, position, p.exit, quantum, 2.)?)))
        .collect()
}
#[derive(Clone, Debug)]
pub struct OnlinePath {
    pub portal: PortalId,
    pub points: Vec<Vec3>,
    pub cursor: usize,
    pub last_replan: SimulationTick,
    pub detour: Option<OnlineDetour>,
    pub stalled_seconds: f32,
    pub preferred_side: f32,
    pub needs_replan: bool,
}
/// Transient local steering state. The same side convention relative to
/// each agent's own direction makes head-on traffic pass on opposite sides.
#[derive(Clone, Copy)]
pub struct OnlineNeighbour {
    pub id: AgentId,
    pub region: RegionId,
    pub position: Vec3,
    pub radius: f32,
    pub half_height: f32,
}
#[derive(Clone, Debug)]
pub struct OnlineDetour {
    pub points: [Vec3; 2],
    pub cursor: usize,
}
pub fn horizontal(v: Vec3) -> Vec3 {
    Vec3::new(v.x, 0., v.z)
}

fn clear_detour_segment(nav: &crate::NavMeshData, a: Vec3, b: Vec3) -> bool {
    let Some(path) = crate::find_path(nav, a, b) else {
        return false;
    };
    let (Some(first), Some(last)) = (path.first(), path.last()) else {
        return false;
    };
    if horizontal(*first - a).length() > 0.15 || horizontal(*last - b).length() > 0.15 {
        return false;
    }
    let length = path
        .windows(2)
        .map(|p| horizontal(p[1] - p[0]).length())
        .sum::<f32>();
    length <= horizontal(b - a).length() + 0.12
}

fn segment_clear_of_agents(
    a: Vec3,
    b: Vec3,
    me: OnlineNeighbour,
    neighbours: &[OnlineNeighbour],
) -> bool {
    let step = horizontal(b - a);
    let len2 = step.length_squared();
    neighbours
        .iter()
        .filter(|other| {
            other.id != me.id
                && other.region == me.region
                && (other.position.y - me.position.y).abs()
                    <= me.half_height + other.half_height + me.radius + other.radius
        })
        .all(|other| {
            let offset = horizontal(other.position - a);
            let t = if len2 > 1e-8 {
                (offset.dot(step) / len2).clamp(0., 1.)
            } else {
                0.
            };
            let clearance = (me.radius + other.radius) * 1.2 + 0.12;
            let closest = (offset - step * t).length();
            // An already touching NPC must be allowed to move away.
            closest >= clearance
                || (t <= 0.001 && horizontal(other.position - b).length() > offset.length() + 0.05)
        })
}

pub fn choose_online_detour(
    nav: &crate::NavMeshData,
    me: OnlineNeighbour,
    target: Vec3,
    neighbours: &[OnlineNeighbour],
    preferred_side: f32,
) -> Option<OnlineDetour> {
    let forward = horizontal(target - me.position).normalize_or_zero();
    if forward.length_squared() < 0.5 {
        return None;
    }
    let right = Vec3::new(-forward.z, 0., forward.x);
    let blocker = neighbours
        .iter()
        .filter_map(|other| {
            if other.id == me.id
                || other.region != me.region
                || (other.position.y - me.position.y).abs()
                    > me.half_height + other.half_height + me.radius + other.radius
            {
                return None;
            }
            let relative = horizontal(other.position - me.position);
            let along = relative.dot(forward);
            let clearance = (me.radius + other.radius) * 1.4 + 0.20;
            if along < 0. || along > clearance + 1.1 || relative.dot(right).abs() >= clearance {
                return None;
            }
            Some((other, along, clearance))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.0.id.cmp(&b.0.id)))?;
    let (other, along, clearance) = blocker;
    for side in [preferred_side, -preferred_side] {
        let lateral =
            (clearance + horizontal(other.position - me.position).dot(right).abs() + 0.35) * side;
        let first = me.position + right * lateral;
        let second = first + forward * (along + clearance + 0.45);
        let Some(first_nav) = crate::snap_to_navmesh(nav, first) else {
            continue;
        };
        let Some(second_nav) = crate::snap_to_navmesh(nav, second) else {
            continue;
        };
        if horizontal(first_nav - first).length() > 0.12
            || horizontal(second_nav - second).length() > 0.12
        {
            continue;
        }
        if (first_nav.y - me.position.y).abs() > 0.5 || (second_nav.y - first_nav.y).abs() > 0.5 {
            continue;
        }
        if !segment_clear_of_agents(me.position, first_nav, me, neighbours)
            || !segment_clear_of_agents(first_nav, second_nav, me, neighbours)
        {
            continue;
        }
        if clear_detour_segment(nav, me.position, first_nav)
            && clear_detour_segment(nav, first_nav, second_nav)
        {
            return Some(OnlineDetour {
                points: [first_nav, second_nav],
                cursor: 0,
            });
        }
    }
    None
}
