//! Direct P0.4 renderer query acceptance. No editor or saved scene modifications.
//! Usage: hybrid_trace_bench <scene.ges> <settings-copy> <fresh-out> [smoke|full|recovery|segment]
#[path = "hybrid_trace_bench/gpu.rs"]
mod gpu;
#[path = "hybrid_trace_bench/rays.rs"]
mod rays;
use glam::{Mat4, Vec3};
use graphon_app::{
    asset_ids::{AssetRegistry, ASSETS_ROOT},
    editor_settings::EditorSettings,
    scene::SceneData,
    world::World,
};
use graphon_render::{
    hybrid_trace::{HybridBvhOptions, HybridTraceBackend},
    snapshot::RenderSnapshot,
    stage::{HybridGeometry, HybridSceneState, SdfClipmapPhase},
    Renderer,
};
use graphon_runtime_config::{Key, Value};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use wgpu::{BufferUsages as B, *};
const N: u32 = 4096;
const SIZE: (u32, u32) = (160, 90);

fn buf(d: &Device, n: u64, usage: B) -> Buffer {
    d.create_buffer(&BufferDescriptor {
        label: None,
        size: n,
        usage,
        mapped_at_creation: false,
    })
}

struct Work {
    clean: HybridTraceBackend,
    diagnostics: HybridTraceBackend,
    rays: Buffer,
    hits: Buffer,
    stats: Buffer,
}
impl Work {
    fn new(d: &Device) -> Self {
        let options = HybridBvhOptions::runtime();
        let clean = HybridTraceBackend::new(d, options, false).unwrap();
        let diagnostics = HybridTraceBackend::new(d, options, true).unwrap();
        assert_eq!(clean.acceleration_error(), None);
        assert_eq!(diagnostics.acceleration_error(), None);
        Self {
            clean,
            diagnostics,
            rays: buf(d, N as u64 * 32, B::STORAGE | B::COPY_DST),
            hits: buf(d, N as u64 * 96, B::STORAGE | B::COPY_SRC),
            stats: buf(d, N as u64 * 32, B::STORAGE | B::COPY_SRC),
        }
    }
    fn encode(&self, d: &Device, r: &Renderer, accelerate: bool, diag: bool) -> CommandBuffer {
        let scene = r
            .hybrid_trace_scene()
            .expect("exact representation not ready");
        let s = if accelerate {
            scene
        } else {
            scene.without_clipmap()
        };
        let mut e = d.create_command_encoder(&Default::default());
        let b = if diag { &self.diagnostics } else { &self.clean };
        b.encode(
            d,
            &mut e,
            s,
            &self.rays,
            &self.hits,
            diag.then_some(&self.stats),
            N,
        )
        .unwrap();
        e.finish()
    }
    fn audit(
        &self,
        d: &Device,
        q: &Queue,
        r: &Renderer,
        batch: &[u8],
        out: &Path,
        phase: &str,
        save: bool,
    ) -> String {
        q.write_buffer(&self.rays, 0, batch);
        q.submit([self.encode(d, r, false, false)]);
        let exact = gpu::read_prefix(d, q, &self.hits, self.hits.size());
        q.submit([self.encode(d, r, true, true)]);
        let hybrid = gpu::read_prefix(d, q, &self.hits, self.hits.size());
        let stats = gpu::read_prefix(d, q, &self.stats, self.stats.size());
        q.submit([self.encode(d, r, true, false)]);
        let clean = gpu::read_prefix(d, q, &self.hits, self.hits.size());
        assert!(
            clean == hybrid,
            "counter-free and instrumented Hybrid diverged at {phase}"
        );
        if save {
            for (name, data) in [
                ("rays", batch),
                ("exact", &exact),
                ("hybrid", &hybrid),
                ("diag", &stats),
            ] {
                fs::write(out.join(format!("{phase}-{name}.bin")), data).unwrap();
            }
        }
        let diff = exact
            .chunks_exact(96)
            .zip(hybrid.chunks_exact(96))
            .filter(|(a, b)| a != b)
            .count();
        let invalid = hybrid
            .chunks_exact(96)
            .filter(|v| f32::from_le_bytes(v[12..16].try_into().unwrap()) < -1.)
            .count();
        let mut sums = [0u64; 8];
        let mut ray = [0u32; 8];
        for v in stats.chunks_exact(32) {
            for (j, p) in v.chunks_exact(4).enumerate() {
                let n = u32::from_le_bytes(p.try_into().unwrap());
                sums[j] += n as u64;
                ray[j] += u32::from(n != 0);
            }
        }
        let row = format!(
            "{phase},{diff},{invalid},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            sums[0],
            sums[1],
            sums[2],
            sums[3],
            sums[4],
            sums[5],
            sums[6],
            sums[7],
            ray[0],
            ray[1],
            ray[2],
            ray[3],
            ray[4],
            ray[5],
            ray[6],
            ray[7]
        );
        println!("audit={row}");
        assert_eq!(
            (diff, invalid),
            (0, 0),
            "incorrect hit, see {phase} raw buffers"
        );
        row
    }
    fn time(
        &self,
        d: &Device,
        q: &Queue,
        r: &Renderer,
        phase: &str,
        batch: &[u8],
        timing: &mut fs::File,
        count: u32,
    ) {
        q.write_buffer(&self.rays, 0, batch);
        for i in 0..8 {
            q.submit([self.encode(d, r, i % 2 == 0, false)]);
        }
        d.poll(PollType::wait_indefinitely()).unwrap();
        let set = d.create_query_set(&QuerySetDescriptor {
            label: None,
            ty: QueryType::Timestamp,
            count: count * 2,
        });
        let resolve = buf(d, count as u64 * 16, B::QUERY_RESOLVE | B::COPY_SRC);
        for i in 0..count {
            let on = matches!(i % 4, 1 | 2);
            q.submit([
                gpu::marker(d, &set, 2 * i, true),
                self.encode(d, r, on, false),
                gpu::marker(d, &set, 2 * i + 1, false),
            ]);
            if i % 16 == 15 {
                d.poll(PollType::wait_indefinitely()).unwrap();
            }
        }
        let mut e = d.create_command_encoder(&Default::default());
        e.resolve_query_set(&set, 0..count * 2, &resolve, 0);
        q.submit([e.finish()]);
        let ts = gpu::read_prefix(d, q, &resolve, count as u64 * 16);
        for (i, v) in ts.chunks_exact(16).enumerate() {
            let start = u64::from_le_bytes(v[..8].try_into().unwrap());
            let end = u64::from_le_bytes(v[8..].try_into().unwrap());
            writeln!(
                timing,
                "{phase},{i},{},{:.8}",
                matches!(i % 4, 1 | 2),
                (end - start) as f64 * q.get_timestamp_period() as f64 * 1e-6
            )
            .unwrap();
        }
        timing.flush().unwrap();
    }
}

fn one(r: &mut Renderer, d: &Device, q: &Queue, s: &RenderSnapshot, v: &TextureView) {
    q.submit(r.render_batched(d, q, s, v, SIZE, false));
    d.poll(PollType::wait_indefinitely()).unwrap();
}
/// Refill at a fixed camera after complete loss or a geometry replacement. Probe the
/// very first newly published source as well as complete recovery, independently of timing.
#[allow(clippy::too_many_arguments)]
fn recover(
    r: &mut Renderer,
    d: &Device,
    q: &Queue,
    scene: &RenderSnapshot,
    target: &TextureView,
    w: &Work,
    batch: &[u8],
    out: &Path,
    phase: &str,
    audits: &mut fs::File,
) {
    let mut log = fs::File::create(out.join(format!("{phase}-recovery.csv"))).unwrap();
    writeln!(
        log,
        "frame,wall_ms,has_clip,built,pending,resident0,resident1,resident2"
    )
    .unwrap();
    let start = Instant::now();
    let mut first = true;
    for i in 1..=4_000 {
        one(r, d, q, scene, target);
        let c = r.sdf_clipmap_status();
        let f = c.frame;
        let has = r
            .hybrid_trace_scene()
            .expect("exact source must remain usable while refilling")
            .has_clipmap();
        writeln!(
            log,
            "{i},{},{has},{},{},{},{},{}",
            start.elapsed().as_millis(),
            f.built,
            f.pending,
            f.resident_by_level[0],
            f.resident_by_level[1],
            f.resident_by_level[2]
        )
        .unwrap();
        if has {
            assert_eq!(c.phase, SdfClipmapPhase::Active);
            if first {
                writeln!(
                    audits,
                    "{}",
                    w.audit(d, q, r, batch, out, &format!("{phase}_first"), true)
                )
                .unwrap();
                first = false;
            }
            if f.pending == 0 {
                assert_eq!(f.resident_by_level, [4096; 3]);
                writeln!(
                    audits,
                    "{}",
                    w.audit(d, q, r, batch, out, &format!("{phase}_full"), true)
                )
                .unwrap();
                println!(
                    "{phase}: complete frames={i} wall_ms={}",
                    start.elapsed().as_millis()
                );
                return;
            }
        }
        assert!(start.elapsed().as_secs() < 240);
    }
    panic!("{phase}: residency did not recover");
}
fn move_eye(s: &mut RenderSnapshot, eye: Vec3, view: Mat4, vp: Mat4, delta: Vec3) {
    s.camera.position = eye + delta;
    s.camera.view = view * Mat4::from_translation(-delta);
    s.camera.view_proj = vp * Mat4::from_translation(-delta);
    s.camera.inv_view = s.camera.view.inverse();
    s.camera.inv_view_proj = s.camera.view_proj.inverse();
}
// Inspect the uploaded, variable-stride BVH itself (not CPU configuration).
// Group tables live after the last actual node. They must never be treated as
// leaves, and every range referencing a table must fit that table exactly.
#[derive(Debug, Default)]
struct SegmentLayout {
    legacy_lanes: usize,
    grouped_lanes: usize,
    total_lanes: usize,
    groups: usize,
    trusted_groups: usize,
    reserved_groups: usize,
    group_table_bytes: usize,
    max_group: usize,
}
fn segment_layout(arena: &[u8]) -> SegmentLayout {
    const LEAF_GROUP_TAG: f32 = 70219.0;
    const TABLE_TAG: f32 = 70220.0;
    const TRUSTED_TAG: f32 = 70221.0;
    const FOOTER_TAG: f32 = 70222.0;
    const TABLE_ROWS: usize = 28;
    let get = |row: usize, lane: usize| {
        let start = 16 * row + 4 * lane;
        f32::from_le_bytes(arena[start..start + 4].try_into().unwrap())
    };
    let uint = |v: f32| {
        assert!(v.is_finite() && v >= 0.0 && v == v.trunc());
        v as usize
    };
    let table_tag = |row| {
        let tag = get(row, 3);
        tag == TABLE_TAG || tag == TRUSTED_TAG
    };
    let base = 1 + uint(get(0, 0)) + 4 * uint(get(0, 1));
    let end = base + 2 * uint(get(0, 2));
    assert!(end <= uint(get(0, 3)) && end <= arena.len() / 16);
    let mut result = SegmentLayout::default();
    let mut references = std::collections::BTreeMap::<usize, (usize, u32, u32)>::new();
    // Walk by links, not magic scanning: reserved invalid group slots may have
    // zero tags. The matched benchmark explicitly uses non-threaded BVH.
    let mut stack = vec![base];
    let mut spans = std::collections::BTreeMap::new();
    while let Some(row) = stack.pop() {
        assert!(row + 2 <= end);
        let leaf = get(row, 3) < 0.0;
        assert!(spans.insert(row, if leaf { 4 } else { 2 }).is_none());
        if leaf {
            let count = uint(get(row + 1, 3));
            assert!((1..=4).contains(&count) && row + 4 <= end);
            result.total_lanes += count;
            if get(row + 3, 3) == LEAF_GROUP_TAG {
                let table = base + 2 * uint(-get(row + 3, 0) - 1.0);
                assert!(table + TABLE_ROWS <= end && table_tag(table));
                let shift = uint(get(row + 3, 1));
                let code = uint(get(row + 3, 2));
                let group_count = code % 64;
                let ordinal = code / 64;
                assert!((1..=32).contains(&group_count) && ordinal < 8);
                assert_eq!(group_count, uint(get(table + 1, 3)));
                assert!(shift + count <= group_count);
                let root = base + 2 * uint(get(table + 26, 0));
                let exclusive = base + 2 * uint(get(table + 26, 1));
                assert_eq!(get(table + 26, 3), FOOTER_TAG);
                assert!(root <= row && row + 4 <= exclusive && exclusive <= table);
                let word = uint(get(table + 27, ordinal >> 1));
                assert!(word < 1 << 24);
                let entry = (word >> (12 * (ordinal & 1))) & 4095;
                assert_eq!((entry & 31), (row - root) / 2);
                assert_eq!((entry >> 5) & 31, shift);
                assert_eq!(1 + (entry >> 10), count);
                let leaf_mask = ((1u32 << count) - 1) << shift;
                let entry = references.entry(table).or_insert((group_count, 0, 0));
                assert_eq!(entry.0, group_count);
                assert_eq!(entry.1 & leaf_mask, 0);
                entry.1 |= leaf_mask;
                assert_eq!(entry.2 & (1u32 << ordinal), 0);
                entry.2 |= 1u32 << ordinal;
                result.grouped_lanes += count;
                result.max_group = result.max_group.max(group_count);
            } else {
                result.legacy_lanes += (0..count).filter(|&lane| get(row + 3, lane) < 0.0).count();
            }
        } else {
            let left = base + 2 * uint(get(row, 3).floor());
            let right = base + 2 * uint(get(row + 1, 3));
            assert!(left > row && right > left);
            stack.push(right);
            stack.push(left);
        }
    }
    let mut row = base;
    for (start, width) in spans {
        assert_eq!(row, start);
        row += width;
    }
    result.group_table_bytes = (end - row) * 16;
    while row < end {
        assert!(row + TABLE_ROWS <= end);
        if !table_tag(row) {
            assert_eq!(get(row, 3), 0.0, "unexpected group header");
            assert!(!references.contains_key(&row));
            result.reserved_groups += 1;
        } else {
            let (count, covered, ordinals) = references.remove(&row).expect("orphaned group table");
            let expected = if count == 32 {
                u32::MAX
            } else {
                (1u32 << count) - 1
            };
            assert_eq!(covered, expected, "incomplete uploaded group");
            assert_eq!(count, uint(get(row + 26, 2)));
            assert_eq!(ordinals, (1u32 << ordinals.count_ones()) - 1);
            for axis in 0..3 {
                let lo = get(row, axis);
                let hi = get(row + 1, axis);
                assert!(lo.is_finite() && hi.is_finite() && lo <= hi);
            }
            result.groups += 1;
            if get(row, 3) == TRUSTED_TAG {
                result.trusted_groups += 1;
            }
        }
        row += TABLE_ROWS;
    }
    assert!(references.is_empty());
    assert_eq!(row, end);
    result
}

fn main() {
    let a: Vec<String> = std::env::args().skip(1).collect();
    assert!((3..=4).contains(&a.len()));
    let full = a.get(3).is_some_and(|s| s == "full");
    let segment = a.get(3).is_some_and(|s| s == "segment");
    let recovery = a.get(3).is_some_and(|s| s == "recovery");
    let path = &a[0];
    let out = PathBuf::from(&a[2]);
    assert!(!out.exists(), "fresh output required");
    fs::create_dir_all(&out).unwrap();
    let mut prefs = EditorSettings::load_from(Path::new(&a[1])).unwrap();
    prefs
        .runtime
        .set(Key::SdfClipmap, Value::Bool(false))
        .unwrap();
    graphon_runtime_config::install_editor(&prefs.runtime);
    assert!(
        !Key::SdfClipmap.enabled(),
        "unset external GRAPHON_SDF_CLIPMAP for this bench"
    );
    let registry = AssetRegistry::scan_read_only(Path::new(ASSETS_ROOT));
    let g = SceneData::load(path, &registry).unwrap();
    let mut world = World::from_scene_in(&g, &registry);
    world.apply_render_prefs(&prefs.render);
    world.set_demo_time(1.15);
    world.update(1. / 60.);
    world.view_camera = None;
    if let Some(cam) = prefs.scene_bookmarks.get(path).and_then(|b| b[0]) {
        world.apply_editor_camera_prefs(&cam);
    }
    let (f, near, far) = world.view_params();
    let mut scene = world.extract(16. / 9., f, near, far);
    // Geometry is unchanged. Disable GI/SSR effects: this is a timing of backend queries,
    // not a render graph, GI pass, UI cadence, or PresentMon FPS benchmark.
    scene.gi_enabled = false;
    scene.ssr_enabled = false;
    scene.indirect_enabled = false;
    scene.shadows.contact.enabled = false;
    scene.ssao.enabled = false;
    let eye = scene.camera.position;
    let view = scene.camera.view;
    let vp = scene.camera.view_proj;
    let (d, q, info) = gpu::gpu();
    println!("adapter={info:?} n={N} scene={path} eye={eye:?}");
    let target = d.create_texture(&TextureDescriptor {
        label: Some("hybrid harness"),
        size: Extent3d {
            width: SIZE.0,
            height: SIZE.1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Bgra8UnormSrgb,
        usage: TextureUsages::RENDER_ATTACHMENT | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let target = target.create_view(&Default::default());
    let mut r = Renderer::new(&d, TextureFormat::Bgra8UnormSrgb, SIZE, 1.);
    let w = Work::new(&d);
    let ray_set = rays::Rays::from_snapshot(&scene);
    let batch = ray_set.batch(&scene, N);
    rays::export(&scene, &out);
    let mut audits = fs::File::create(out.join("diagnostics.csv")).unwrap();
    writeln!(audits,"phase,mismatch,invalid,candidates,steps,pruned,refinements,unavailable,ambiguous,near,cap,r_candidate,r_step,r_pruned,r_refine,r_unavailable,r_ambiguous,r_near,r_cap").unwrap();
    let mut perf = fs::File::create(out.join("gpu.csv")).unwrap();
    writeln!(perf, "phase,index,allow_clipmap,gpu_ms").unwrap();
    let mut status = fs::File::create(out.join("motion.csv")).unwrap();
    writeln!(
        status,
        "phase,frame,x,z,built,pending,resident0,resident1,resident2"
    )
    .unwrap();
    r.set_hybrid_trace_geometry(HybridGeometry::ProxyReference);
    one(&mut r, &d, &q, &scene, &target);
    w.time(
        &d,
        &q,
        &r,
        "proxy_reference",
        &batch,
        &mut perf,
        if full { 96 } else { 16 },
    );
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &batch, &out, "proxy_reference", true)
    )
    .unwrap();
    r.set_hybrid_trace_requested(true);
    let begin = Instant::now();
    loop {
        one(&mut r, &d, &q, &scene, &target);
        if matches!(r.hybrid_trace_status(), HybridSceneState::Ready { .. }) {
            break;
        }
        assert!(
            begin.elapsed().as_secs() < 120,
            "source {:?}",
            r.hybrid_trace_status()
        );
    }
    println!(
        "exact_ready={:?} wall_ms={}",
        r.hybrid_trace_status(),
        begin.elapsed().as_millis()
    );
    let bound = r.hybrid_trace_scene().unwrap();
    let arena = gpu::read_prefix(&d, &q, bound.proxies(), bound.proxies().size());
    if segment {
        let enabled = Key::ProxySegmentMasks.enabled();
        let width: usize = Key::ProxySegmentGroup.text().parse().expect("group width");
        let uploaded = segment_layout(&arena);
        let marked = uploaded.legacy_lanes + uploaded.grouped_lanes;
        let total = uploaded.total_lanes;
        println!("segment-v1 enabled={enabled} uploaded_marked={marked} total_lanes={total}");
        assert_eq!(marked > 0, enabled, "requires eligible median-BVH lanes");
        let verified_width = if !enabled {
            assert_eq!(uploaded.groups, 0);
            0
        } else if width == 4 {
            assert_eq!(uploaded.groups, 0);
            width
        } else {
            assert!(uploaded.groups > 0 && uploaded.grouped_lanes > 0);
            assert!(uploaded.max_group <= width && uploaded.max_group > width / 2);
            assert_eq!(uploaded.legacy_lanes, 0);
            width
        };
        println!("segment-v2 verified_width={verified_width} {uploaded:?}");
    }
    fs::write(out.join("exact-arena.bin"), arena).unwrap();
    fs::write(
        out.join("objects.bin"),
        gpu::read_prefix(&d, &q, bound.objects(), bound.objects().size()),
    )
    .unwrap();
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &batch, &out, "absent", true)
    )
    .unwrap();
    prefs
        .runtime
        .set(Key::SdfClipmap, Value::Bool(true))
        .unwrap();
    graphon_runtime_config::editor_runtime()
        .unwrap()
        .apply_live(Key::SdfClipmap, &prefs.runtime);
    let start = Instant::now();
    let mut first = true;
    for i in 0..4000 {
        one(&mut r, &d, &q, &scene, &target);
        let c = r.sdf_clipmap_status();
        if c.phase == SdfClipmapPhase::NoTerrain {
            writeln!(
                audits,
                "{}",
                w.audit(&d, &q, &r, &batch, &out, "no_terrain", true)
            )
            .unwrap();
            return;
        }
        if c.phase == SdfClipmapPhase::Active {
            if first {
                println!("cold={:?}", c.frame);
                first = false;
                writeln!(
                    audits,
                    "{}",
                    w.audit(&d, &q, &r, &batch, &out, "cold", true)
                )
                .unwrap();
                w.time(
                    &d,
                    &q,
                    &r,
                    "cold",
                    &batch,
                    &mut perf,
                    if full { 128 } else { 16 },
                );
            }
            if c.frame.pending == 0 {
                println!("warm frame={i} {:?}", c.frame);
                break;
            }
        } else {
            assert_eq!(c.phase, SdfClipmapPhase::Preparing, "{:?}", c.error);
        }
        assert!(start.elapsed().as_secs() < 240 && i < 3999);
    }
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &batch, &out, "warm", true)
    )
    .unwrap();
    w.time(
        &d,
        &q,
        &r,
        "warm",
        &batch,
        &mut perf,
        if segment {
            512
        } else if full {
            256
        } else {
            32
        },
    );
    if segment {
        // Extended dispatch samples above are free of instrumented counter writes.
        // Cold, absent and warm still have raw per-ray 96-byte records for parity.
        return;
    }
    if full {
        // Counter-free ABBA isolated from the following coverage capture.
        // Compare caps on the exact same fully resident terrain, ray batch and source revision.
        let mut sweep = Work::new(&d);
        for steps in [1, 2, 4, 8] {
            sweep.clean.set_step_budget(steps).unwrap();
            sweep.diagnostics.set_step_budget(steps).unwrap();
            let phase = format!("steps_{steps}");
            sweep.time(&d, &q, &r, &phase, &batch, &mut perf, 128);
            writeln!(
                audits,
                "{}",
                sweep.audit(&d, &q, &r, &batch, &out, &phase, false)
            )
            .unwrap();
        }
    }
    if full {
        // Replace a real nontyped object's complete u64 ID, with deliberately hostile
        // float bit patterns, then restore. Geometry, material, t and barycentric result stay put.
        let baseline = fs::read(out.join("warm-exact.bin")).unwrap();
        let id_of = |h: &[u8]| u64::from_le_bytes(h[36..44].try_into().unwrap());
        if let Some(h) = baseline.chunks_exact(96).find(|h| {
            f32::from_le_bytes(h[12..16].try_into().unwrap()) > 0.
                && h[44..48] == [255; 4]
                && id_of(h) != 0
        }) {
            let from = id_of(h);
            let to = 0xffc00001_7f800001u64;
            let at: Vec<_> = scene
                .instances
                .iter()
                .enumerate()
                .filter(|(_, i)| i.object_id == from)
                .map(|(i, _)| i)
                .collect();
            assert!(!at.is_empty() && !scene.instances.iter().any(|i| i.object_id == to));
            for &i in &at {
                scene.instances[i].object_id = to;
            }
            one(&mut r, &d, &q, &scene, &target);
            writeln!(
                audits,
                "{}",
                w.audit(&d, &q, &r, &batch, &out, "identity_only", true)
            )
            .unwrap();
            let next = fs::read(out.join("identity_only-exact.bin")).unwrap();
            let mut changed = 0usize;
            for (p, n) in baseline.chunks_exact(96).zip(next.chunks_exact(96)) {
                if id_of(p) == from && f32::from_le_bytes(p[12..16].try_into().unwrap()) >= 0. {
                    assert_eq!(id_of(n), to);
                    assert_eq!(&p[..36], &n[..36]);
                    assert_eq!(&p[44..], &n[44..]);
                    changed += 1;
                } else {
                    assert_eq!(p, n);
                }
            }
            println!(
                "identity_only: changed_rays={changed}, slots={}, old={from:x}, new={to:x}",
                at.len()
            );
            assert!(changed > 0);
            for &i in &at {
                scene.instances[i].object_id = from;
            }
            one(&mut r, &d, &q, &scene, &target);
        }
    }

    if full {
        for (stage, speed, xz) in [
            ("axial2", 2., Vec3::X),
            ("axial10", 10., Vec3::X),
            ("diagonal2", 2., Vec3::new(1., 0., 1.).normalize()),
            ("diagonal10", 10., Vec3::new(1., 0., 1.).normalize()),
        ] {
            move_eye(&mut scene, eye, view, vp, Vec3::ZERO);
            for _ in 0..1600 {
                one(&mut r, &d, &q, &scene, &target);
                if r.sdf_clipmap_status().frame.pending == 0 {
                    break;
                }
            }
            let mut active = Vec::new();
            let set = d.create_query_set(&QuerySetDescriptor {
                label: Some("motion updates"),
                ty: QueryType::Timestamp,
                count: 840,
            });
            let wall = Instant::now();
            for i in 1..=420u32 {
                let delta = xz * speed * (i as f32 / 140.);
                move_eye(&mut scene, eye, view, vp, delta);
                r.timestamp_sdf_clipmap_next_frame(&set, 2 * (i - 1));
                one(&mut r, &d, &q, &scene, &target);
                let f = r.sdf_clipmap_status().frame;
                active.push(r.sdf_clipmap_status().encoded);
                writeln!(
                    status,
                    "{stage},{i},{},{},{},{},{},{},{}",
                    delta.x,
                    delta.z,
                    f.built,
                    f.pending,
                    f.resident_by_level[0],
                    f.resident_by_level[1],
                    f.resident_by_level[2]
                )
                .unwrap();
                if i % 70 == 0 {
                    let rays = ray_set.batch(&scene, N);
                    writeln!(
                        audits,
                        "{}",
                        w.audit(&d, &q, &r, &rays, &out, &format!("{stage}-{i}"), i == 420)
                    )
                    .unwrap();
                    if i == 420 {
                        w.time(&d, &q, &r, stage, &rays, &mut perf, 64);
                    }
                }
            }
            println!(
                "path={stage} simulated_fps=140 wall_seconds_including_diagnostics={:.5}",
                wall.elapsed().as_secs_f64()
            );
            let resolve = buf(&d, 420 * 16, B::QUERY_RESOLVE | B::COPY_SRC);
            let mut cmd = d.create_command_encoder(&Default::default());
            cmd.resolve_query_set(&set, 0..840, &resolve, 0);
            q.submit([cmd.finish()]);
            let times = gpu::read_prefix(&d, &q, &resolve, 420 * 16);
            let mut costs = fs::File::create(out.join(format!("{stage}-updates.csv"))).unwrap();
            writeln!(costs, "frame,encoded,update_gpu_ms").unwrap();
            for (i, v) in times.chunks_exact(16).enumerate() {
                let ms = if active[i] {
                    let x = u64::from_le_bytes(v[..8].try_into().unwrap());
                    let y = u64::from_le_bytes(v[8..].try_into().unwrap());
                    (y - x) as f64 * q.get_timestamp_period() as f64 * 1e-6
                } else {
                    0.
                };
                writeln!(costs, "{},{},{:.8}", i + 1, active[i], ms).unwrap();
            }
        }
    }
    move_eye(&mut scene, eye, view, vp, Vec3::X * 192.);
    one(&mut r, &d, &q, &scene, &target);
    println!("cut={:?}", r.sdf_clipmap_status().frame);
    let rays = ray_set.batch(&scene, N);
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &rays, &out, "cut192", true)
    )
    .unwrap();
    w.time(
        &d,
        &q,
        &r,
        "cut192",
        &rays,
        &mut perf,
        if full { 128 } else { 16 },
    );
    move_eye(&mut scene, eye, view, vp, Vec3::ZERO);
    one(&mut r, &d, &q, &scene, &target);
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &batch, &out, "cut_return", true)
    )
    .unwrap();
    if recovery {
        recover(
            &mut r,
            &d,
            &q,
            &scene,
            &target,
            &w,
            &batch,
            &out,
            "cut_recovery",
            &mut audits,
        );
    }
    // Geometry generation and partial GPU residency are different. While the exact source
    // is missing, no scene is offered: stale OBB or a previous field is not an exact result.
    let index = scene
        .instances
        .iter()
        .position(|i| scene.meshes.asset(i.mesh).name.ends_with("#_Terrain.004"))
        .unwrap();
    scene.instances[index].model =
        Mat4::from_translation(Vec3::Y * 0.75) * scene.instances[index].model;
    let begin = Instant::now();
    let mut pending = 0u32;
    for i in 0..1200 {
        move_eye(&mut scene, eye, view, vp, Vec3::X * (i as f32 * 2. / 140.));
        one(&mut r, &d, &q, &scene, &target);
        if r.hybrid_trace_scene().is_ok() {
            break;
        }
        assert!(matches!(r.hybrid_trace_status(), HybridSceneState::Pending));
        pending += 1;
        assert!(begin.elapsed().as_secs() < 120 && i < 1199);
    }
    let ep = out.join("edit-source");
    fs::create_dir(&ep).unwrap();
    rays::export(&scene, &ep);
    let bound = r.hybrid_trace_scene().unwrap();
    fs::write(
        ep.join("exact-arena.bin"),
        gpu::read_prefix(&d, &q, bound.proxies(), bound.proxies().size()),
    )
    .unwrap();
    fs::write(
        ep.join("objects.bin"),
        gpu::read_prefix(&d, &q, bound.objects(), bound.objects().size()),
    )
    .unwrap();
    let edit = rays::Rays::from_snapshot(&scene).batch(&scene, N);
    println!(
        "edit={:?} pending={pending} clip={:?}",
        r.hybrid_trace_status(),
        r.sdf_clipmap_status().phase
    );
    writeln!(
        audits,
        "{}",
        w.audit(&d, &q, &r, &edit, &out, "moving_edit", true)
    )
    .unwrap();
    if recovery {
        recover(
            &mut r,
            &d,
            &q,
            &scene,
            &target,
            &w,
            &edit,
            &out,
            "edit_recovery",
            &mut audits,
        );
    }
    r.set_hybrid_trace_requested(false);
    assert!(r.hybrid_trace_scene().is_err());
    println!("done scene={path} rays_per_batch={N}");
}
