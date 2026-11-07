//! Построение островов: connected components по графу контактов и
//! джойнтов (union-find; детерминированный обход по индексам тел).
//! Острова без динамических тел не строятся (решать там нечего).

use crate::body::Body;
use crate::narrow::ContactManifold;

/// Номер острова для тела: находим корень с path halving.
fn find(parent: &mut [u32], mut x: u32) -> u32 {
    while parent[x as usize] != x {
        parent[x as usize] = parent[parent[x as usize] as usize];
        x = parent[x as usize];
    }
    x
}

fn union(parent: &mut [u32], a: u32, b: u32) {
    let ra = find(parent, a);
    let rb = find(parent, b);
    if ra != rb {
        // Детерминированный выбор корня: меньший индекс.
        if ra < rb {
            parent[rb as usize] = ra;
        } else {
            parent[ra as usize] = rb;
        }
    }
}

/// Острова — списки индексов тел (только динамических), отсортированные
/// по индексу; сами острова отсортированы по минимальному индексу.
pub fn build_islands(
    bodies: &[Body],
    manifolds: &[ContactManifold],
    joints: &[(u32, u32)],
) -> Vec<Vec<u32>> {
    let n = bodies.len();
    let mut parent: Vec<u32> = (0..n as u32).collect();
    for m in manifolds {
        let a = &bodies[m.body_a as usize];
        let b = &bodies[m.body_b as usize];
        if a.motion_type.is_dynamic() && b.motion_type.is_dynamic() {
            union(&mut parent, m.body_a, m.body_b);
        }
    }
    for &(a, b) in joints {
        if bodies[a as usize].motion_type.is_dynamic()
            && bodies[b as usize].motion_type.is_dynamic()
        {
            union(&mut parent, a, b);
        }
    }

    // Группировка по корню (динамические тела, индексный порядок).
    let mut roots: Vec<u32> = Vec::new();
    let mut members: Vec<Vec<u32>> = Vec::new();
    for (i, body) in bodies.iter().enumerate() {
        if !body.motion_type.is_dynamic() {
            continue;
        }
        let r = find(&mut parent, i as u32);
        match roots.iter().position(|&x| x == r) {
            Some(k) => members[k].push(i as u32),
            None => {
                roots.push(r);
                members.push(vec![i as u32]);
            }
        }
    }
    // Детерминированный порядок островов: по первому члену (он минимален
    // в списке, т.к. обход индексный).
    let mut order: Vec<usize> = (0..members.len()).collect();
    order.sort_by_key(|&k| members[k][0]);
    let mut members = members;
    order
        .into_iter()
        .map(|k| std::mem::take(&mut members[k]))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::{Body, BodySettings, MotionType};
    use crate::shapes::Shape;
    use glam::{Quat, Vec3};

    fn body(i: usize, mt: MotionType) -> Body {
        Body::new(BodySettings {
            position: Vec3::ZERO,
            rotation: Quat::IDENTITY,
            shape: Shape::Sphere { radius: 0.5 },
            motion_type: mt,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: i as u64,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    #[test]
    fn islands_split_and_order() {
        let bodies = vec![
            body(0, MotionType::Dynamic),
            body(1, MotionType::Dynamic),
            body(2, MotionType::Static),
            body(3, MotionType::Dynamic),
            body(4, MotionType::Dynamic),
        ];
        // Контакты: 0–1 (один остров), 3–4 (второй); 2 статик не участвует.
        let mk = |a: u32, b: u32| ContactManifold {
            is_sensor: false,
            retained: false,
            body_a: a,
            body_b: b,
            points: Vec::new(),
            friction: 0.2,
            restitution: 0.0,
        };
        let manifolds = vec![mk(0, 1), mk(3, 4)];
        let joints: Vec<(u32, u32)> = vec![];
        let islands = build_islands(&bodies, &manifolds, &joints);
        assert_eq!(islands.len(), 2);
        assert_eq!(islands[0], vec![0, 1]);
        assert_eq!(islands[1], vec![3, 4]);
    }

    #[test]
    fn joint_connects_island() {
        let bodies = vec![
            body(0, MotionType::Static),
            body(1, MotionType::Dynamic),
            body(2, MotionType::Dynamic),
        ];
        let joints = vec![(0, 1), (1, 2)];
        let manifolds = vec![];
        let islands = build_islands(&bodies, &manifolds, &joints);
        assert_eq!(islands.len(), 1);
        assert_eq!(islands[0], vec![1, 2]);
    }
}
