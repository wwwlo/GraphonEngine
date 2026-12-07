//! Portable deterministic-state probe for Linux/Windows CI.
//! Compares bitwise state hashes; does not claim that cross-platform
//! lockstep is guaranteed without wider architecture/compiler testing.
use graphon_jolt::{scenes, PhysicsSystem};

fn simulate(name: &str, threads: usize, mut world: PhysicsSystem, frames: usize) {
    world.set_threads(threads);
    for _ in 0..frames {
        world.step(scenes::DT);
    }
    println!("{name}/threads={threads}/hash={:016x}", world.state_hash());
}

fn main() {
    for threads in [1, 2] {
        simulate("box_stack", threads, scenes::box_stack(3, 5), 120);
        simulate("ragdoll_row", threads, scenes::ragdoll_row(8), 180);
        simulate("hull_stress", threads, scenes::hull_stress(24), 90);
        simulate("compound_stress", threads, scenes::compound_stress(16), 90);
        simulate("joint_chain", threads, scenes::joint_chain(32), 120);
    }
}
