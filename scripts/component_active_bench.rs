//! P2 active-load probes. Same file on both revisions; --cfg legacy skips the new dirty API.
//! EXE isolated_project warmup samples. Audio is extraction only, not device playback.
use graphon_app::{asset_ids::AssetRegistry, scene::SceneData, world::World};
use std::{hint::black_box, path::Path, time::Instant};

fn measure(case: &str, total: usize, active: usize, warm: usize, n: usize, mut run: impl FnMut()) {
    for _ in 0..warm {
        run();
    }
    let mut times = Vec::with_capacity(n);
    for _ in 0..n {
        let start = Instant::now();
        run();
        times.push(start.elapsed().as_nanos());
    }
    for (frame, elapsed) in times.into_iter().enumerate() {
        println!("{case},{total},{active},{frame},{elapsed}");
    }
}

fn main() {
    let a: Vec<_> = std::env::args().collect();
    std::env::set_current_dir(&a[1]).unwrap();
    let warm = a[2].parse().unwrap();
    let n = a[3].parse().unwrap();
    let assets = AssetRegistry::scan_read_only(Path::new("assets"));
    let demo = SceneData::demo();
    let mut base = demo.audio[0].clone();
    base.buffer = "procedural:ping".into();
    base.parent = None;
    println!("section,objects,active,frame,ns");
    for amount in [1, 100, 1000] {
        let mut scene = SceneData::empty();
        scene.audio = (0..amount)
            .map(|i| {
                let mut e = base.clone();
                e.id = 1 + i as u64;
                e.name = format!("source{i}");
                e
            })
            .collect();
        let mut world = World::from_scene_in(&scene, &assets);
        world.start_play();
        assert_eq!(world.audio_frame().emitters.len(), amount);
        measure(
            "audio_gather_enabled_sources",
            amount,
            amount,
            warm,
            n,
            || {
                let frame = world.audio_frame();
                assert_eq!(frame.emitters.len(), amount);
                black_box(frame);
            },
        );
    }
    {
        let amount = 1000usize;
        let total = 10000usize;
        let mut object = demo.objects[0].clone();
        object.mesh = "cube".into();
        object.physics = None;
        object.parent = None;
        object.behavior_graph.clear();
        let mut scene = SceneData::empty();
        scene.objects = (0..total)
            .map(|i| {
                let mut o = object.clone();
                o.id = i as u64 + 1;
                o.name = format!("object{i}");
                o
            })
            .collect();
        scene.audio = (0..amount)
            .map(|i| {
                let mut e = base.clone();
                e.id = total as u64 + 1 + i as u64;
                e.parent = Some(total as u64 - i as u64);
                e.name = format!("attached{i}");
                e
            })
            .collect();
        let mut world = World::from_scene_in(&scene, &assets);
        world.start_play();
        world.update(1.0 / 60.0);
        assert_eq!(world.instances.len(), total);
        assert_eq!(world.audio_frame().emitters.len(), amount);
        measure(
            "audio_gather_attached_sources",
            total,
            amount,
            warm,
            n,
            || {
                let frame = world.audio_frame();
                assert_eq!(frame.emitters.len(), amount);
                black_box(frame);
            },
        );
    }
    #[cfg(not(legacy))]
    {
        let mut base = demo.objects[0].clone();
        base.mesh = "cube".into();
        base.physics = None;
        base.parent = None;
        base.behavior_graph.clear();
        // Runtime objects are static; only the selected tail owners author an Interactable.
        for (total, dirty) in [
            (1usize, 1usize),
            (1000, 1),
            (10000, 1),
            (1000, 100),
            (1000, 1000),
        ] {
            let mut scene = SceneData::empty();
            scene.objects = (0..total)
                .map(|i| {
                    let mut o = base.clone();
                    o.id = 1 + i as u64;
                    o.interactable = (i + dirty >= total).then(Default::default);
                    o
                })
                .collect();
            let mut world = World::from_scene_in(&scene, &assets);
            world.start_play();
            world.update(1.0 / 60.0);
            let mut enabled = true;
            measure(
                "registry_dirty_interactable_owners",
                total,
                dirty,
                warm,
                n,
                || {
                    enabled = !enabled;
                    for i in total - dirty..total {
                        let owner = &mut world.instances[i];
                        owner.interactable.as_mut().unwrap().enabled = enabled;
                        let id = owner.id;
                        world.sync_object_components(id);
                    }
                },
            );
        }
    }
}
