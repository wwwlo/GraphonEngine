//! Validate lazy compilation on actual frames and persistent SH handles.
use super::{DebugView, Device, Queue, Renderer, SIZE};
use graphon_render::snapshot::RenderSnapshot;

pub(super) fn fixture(
    device: &Device,
    queue: &Queue,
    renderer: &mut Renderer,
    target: &wgpu::TextureView,
    mut snapshot: RenderSnapshot,
) {
    std::env::set_var("GRAPHON_TRIANGLE_GI", "1");
    std::env::set_var("GRAPHON_RTAO", "0");
    snapshot.debug_view = DebugView::Final;
    snapshot.gi_enabled = false;
    snapshot.probe_gi = false;
    snapshot.directional_gi_enabled = false;
    snapshot.ssr_enabled = false;
    snapshot.indirect_enabled = false;
    snapshot.ssao.enabled = false;
    snapshot.taa_enabled = false;
    renderer.set_directional_sh_enabled(false);
    assert_eq!(renderer.ray_pipeline_counts(), [0, 0]);
    let render = |renderer: &mut Renderer, snapshot: &RenderSnapshot| {
        queue.submit(renderer.render_batched(device, queue, snapshot, target, SIZE, false));
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    };

    let start = std::time::Instant::now();
    render(renderer, &snapshot);
    assert_eq!(
        renderer.ray_pipeline_counts()[1],
        0,
        "inactive RT must not compile"
    );
    println!(
        "RT disabled first frame: {:.2} ms, pipelines {:?}",
        start.elapsed().as_secs_f64() * 1000.0,
        renderer.ray_pipeline_counts()
    );

    snapshot.gi_enabled = true;
    snapshot.directional_gi_enabled = true;
    snapshot.directional_gi.resolution_divisor = 4;
    renderer.set_directional_sh_enabled(true);
    render(renderer, &snapshot);
    assert_eq!(
        renderer.ray_pipeline_counts()[1],
        1,
        "only active SH triangle pipeline"
    );
    assert!(renderer.readback_source("gi_sh_0").is_some());
    let counts = renderer.ray_pipeline_counts();

    // Resolution changes recreate textures, not trace pipelines.
    snapshot.directional_gi.resolution_divisor = 2;
    render(renderer, &snapshot);
    assert_eq!(renderer.ray_pipeline_counts(), counts);

    snapshot.gi_enabled = false;
    snapshot.directional_gi_enabled = false;
    renderer.set_directional_sh_enabled(false);
    render(renderer, &snapshot);
    assert!(renderer.readback_source("gi_sh_0").is_none());
    snapshot.gi_enabled = true;
    snapshot.directional_gi_enabled = true;
    renderer.set_directional_sh_enabled(true);
    render(renderer, &snapshot);
    assert_eq!(
        renderer.ray_pipeline_counts(),
        counts,
        "SH reenable reuses pipeline"
    );

    let start = std::time::Instant::now();
    let workers = renderer.prewarm_ray_pipelines(device, true);
    assert_eq!(workers.len(), 4);
    for worker in workers {
        worker.join().expect("RT prewarm worker");
    }
    assert_eq!(renderer.ray_pipeline_counts()[1], 5);
    assert!(renderer.prewarm_ray_pipelines(device, true).is_empty());
    println!(
        "RT prewarm remaining variants: {:.2} ms",
        start.elapsed().as_secs_f64() * 1000.0
    );
    println!("RT lazy pipelines and prewarm: PASS");
}
