use super::{scene_with_camera, World};
use crate::scene::{CameraPostEntry, GesRef};
use graphon_render::shader_graph::SgParamValue;
use std::collections::BTreeMap;

const UID: u64 = 0xcafe;
const GRAPH_PATH: &str = "shader_graphs/camera_post_fixture.gsg";

fn post_entry(gain: f32) -> CameraPostEntry {
    CameraPostEntry {
        graph: GesRef {
            uid: UID,
            path: GRAPH_PATH.into(),
        },
        params: BTreeMap::from([("gain".into(), SgParamValue::Scalar(gain))]),
    }
}

fn fixture() -> World {
    let mut scene = scene_with_camera();
    let mut sibling = scene.cameras[0].clone();
    sibling.id = 101;
    scene.cameras.push(sibling);
    let mut w = World::from_scene_in(&scene, &crate::asset_ids::AssetRegistry::empty());
    let graph = graphon_render::ShaderGraph::from_gsg_str(
        "version: 1\nkind: post\nname: test\nparams:\n  - {name: gain, default: 1.0, exposed: true}\nnodes:\n  - {id: 1, pos: [0.0, 0.0], kind: post-output}\n",
    ).unwrap();
    w.shader_graphs.insert(UID, graph);
    w.shader_graph_paths.insert(UID, GRAPH_PATH.into());
    w.post_graph_uids = vec![UID];
    w.post_sg_params.insert(UID, post_entry(2.0).params);
    w.cameras[0].post_stack = vec![post_entry(3.0)];
    w.cameras[1].post_stack = vec![post_entry(4.0)];
    w
}

fn gains(w: &World) -> (Vec<f32>, bool) {
    let snapshot = w.extract(1.0, 60.0, 0.1, 200.0);
    (
        snapshot
            .post_graphs
            .iter()
            .map(|g| g.params_page[0])
            .collect(),
        snapshot.reset_history,
    )
}

#[test]
fn actual_view_selects_camera_stack_in_editor_and_play() {
    let mut w = fixture();
    w.set_active_camera(Some(1));
    assert_eq!(
        gains(&w).0,
        [2.0],
        "editor navigation is not the active Play camera"
    );
    w.view_camera = Some(100);
    assert_eq!(gains(&w), (vec![2.0, 3.0], true));
    assert_eq!(gains(&w), (vec![2.0, 3.0], false));
    w.start_play();
    assert_eq!(gains(&w), (vec![2.0, 4.0], true));
    assert!(w.activate_play_camera(100));
    assert_eq!(gains(&w), (vec![2.0, 3.0], true));
    assert_eq!(gains(&w), (vec![2.0, 3.0], false));
}

#[test]
fn post_slots_do_not_deduplicate_and_wrong_uids_never_use_stale_paths() {
    let mut w = fixture();
    w.view_camera = Some(100);
    let mut missing = post_entry(9.0);
    missing.graph.uid = 99;
    let mut legacy_path = post_entry(5.0);
    legacy_path.graph.uid = 0;
    w.cameras[0].post_stack = vec![post_entry(2.0), missing, legacy_path, post_entry(2.0)];
    assert_eq!(gains(&w).0, [2.0, 2.0, 5.0, 2.0]);
    w.camera_post_unavailable.insert(UID);
    assert_eq!(
        gains(&w).0,
        [2.0],
        "camera residency must not disable the global assignment"
    );
    w.camera_post_unavailable.remove(&UID);
    w.shader_graphs.get_mut(&UID).unwrap().kind = graphon_render::SgKind::Surface;
    assert!(
        gains(&w).0.is_empty(),
        "wrong kind after reload must not participate"
    );
    w.shader_graphs.get_mut(&UID).unwrap().kind = graphon_render::SgKind::Post;
    assert_eq!(gains(&w).0, [2.0, 2.0, 5.0, 2.0]);
}

#[test]
fn camera_budget_does_not_consume_global_slots_or_discard_authored_entries() {
    let mut w = fixture();
    w.view_camera = Some(100);
    w.post_graph_uids = vec![UID; 16];
    w.cameras[0].post_stack = (0..17).map(|i| post_entry(i as f32)).collect();
    let (page, _) = gains(&w);
    assert_eq!(&page[..16], &[2.0; 16]);
    assert_eq!(&page[16..], &(0..16).map(|i| i as f32).collect::<Vec<_>>());
    assert_eq!(
        w.cameras[0].post_stack.len(),
        17,
        "retain excess for authoring"
    );
}

#[test]
fn post_param_sweeps_find_both_camera_owners_without_mutating_other_shaders() {
    let mut w = fixture();
    let mut unrelated = post_entry(10.0);
    unrelated.graph.uid = 99;
    w.cameras[1].post_stack.push(unrelated);
    assert_eq!(w.sg_param_rename_sweep(UID, "gain", "power"), 3);
    assert_eq!(
        w.cameras[0].post_stack[0].params["power"],
        SgParamValue::Scalar(3.0)
    );
    assert_eq!(
        w.cameras[1].post_stack[0].params["power"],
        SgParamValue::Scalar(4.0)
    );
    assert_eq!(w.sg_param_remove_sweep(UID, "power"), 3);
    assert!(w.cameras[0].post_stack[0].params.is_empty());
    assert_eq!(
        w.cameras[1].post_stack[1].params["gain"],
        SgParamValue::Scalar(10.0)
    );
}

#[test]
fn timeline_preview_cuts_restore_global_and_local_assignments_on_rewind_and_stop() {
    use crate::sequence::{CutKey, SeqTrack, SequenceAsset, SEQ_VERSION};
    let mut w = fixture();
    w.view_camera = Some(100);
    let cut = SequenceAsset {
        autoplay: true,
        version: SEQ_VERSION,
        bindings: BTreeMap::new(),
        takes: Vec::new(),
        name: "camera-post cut".into(),
        duration: 4.0,
        tracks: vec![SeqTrack::CameraCut {
            keys: vec![CutKey {
                t: 1.0,
                camera: 101,
            }],
        }],
    };
    assert_eq!(gains(&w).0, [2.0, 3.0]);
    w.sequence_scrub_begin(&cut, 0);
    w.sequence_scrub_asset(&cut, 0, 0.0, 2.0);
    assert_eq!(gains(&w), (vec![2.0, 4.0], true));
    w.sequence_scrub_asset(&cut, 0, 2.0, 0.5);
    assert_eq!(gains(&w), (vec![2.0, 3.0], true));
    w.sequence_scrub_end();
    assert_eq!(gains(&w).0, [2.0, 3.0]);
}

#[test]
fn camera_type_change_falls_back_to_new_defaults_without_losing_authored_overrides() {
    let mut w = fixture();
    w.view_camera = Some(100);
    let params = &mut w.shader_graphs.get_mut(&UID).unwrap().params;
    let mut static_param = params[0].clone();
    static_param.name = "mode".into();
    static_param.is_static = true;
    static_param.default = SgParamValue::Bool(false);
    params.push(static_param);
    let stale_value = SgParamValue::Color([9.0, 0.5, 0.5, 1.0]);
    let authored = BTreeMap::from([
        ("gain".into(), stale_value.clone()),
        ("mode".into(), stale_value),
    ]);
    w.cameras[0].post_stack[0].params.clone_from(&authored);
    let snapshot = w.extract(1.0, 60.0, 0.1, 200.0);
    assert_eq!(snapshot.post_graphs[1].params_page[0], 1.0);
    assert_eq!(
        snapshot.post_graphs[1].statics["mode"],
        SgParamValue::Bool(false)
    );
    assert_eq!(w.cameras[0].post_stack[0].params, authored);
    assert_eq!(snapshot.post_graphs[0].params_page[0], 2.0);
}
