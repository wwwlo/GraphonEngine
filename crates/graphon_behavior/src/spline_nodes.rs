//! Scene spline data nodes over BgHost.
//!
//! The actual spline implementation lives in graphon_app; the Behavior core
//! only sees world-space samples through the host trait.

use std::sync::Arc;

use crate::cx::{own_or, EvalCx};
use crate::host::BgSplineSample;
use crate::model::{data_in, data_out, BgNode, BgPort, BgType, BgValue};
use crate::registry::{BgNodeAccess, BgNodeCategory, BgNodeDef, BgWorldFields};

const ACCESS: BgNodeAccess = BgNodeAccess {
    reads_world: true,
    main_thread_only: true,
    barrier: true,
    read_fields: BgWorldFields::SPLINE.union(BgWorldFields::TRANSFORM),
    ..BgNodeAccess::LOCAL
};

const SPLINE_IN: &[BgPort] = &[data_in("сплайн", BgValue::Entity(0))];
const SAMPLE_DISTANCE_IN: &[BgPort] = &[
    data_in("сплайн", BgValue::Entity(0)),
    data_in("дистанция", BgValue::F32(0.0)),
];
const SAMPLE_NORMALIZED_IN: &[BgPort] = &[
    data_in("сплайн", BgValue::Entity(0)),
    data_in("t", BgValue::F32(0.0)),
];
const CLOSEST_IN: &[BgPort] = &[
    data_in("сплайн", BgValue::Entity(0)),
    data_in("точка", BgValue::Vec3([0.0; 3])),
];

const LENGTH_OUT: &[BgPort] = &[data_out("длина", BgType::F32)];
const SAMPLE_OUT: &[BgPort] = &[
    data_out("позиция", BgType::Vec3),
    data_out("касательная", BgType::Vec3),
    data_out("вправо", BgType::Vec3),
    data_out("вверх", BgType::Vec3),
    data_out("дистанция", BgType::F32),
    data_out("t", BgType::F32),
    data_out("масштаб", BgType::F32),
    data_out("roll", BgType::F32),
];
const CLOSEST_OUT: &[BgPort] = &[
    data_out("позиция", BgType::Vec3),
    data_out("касательная", BgType::Vec3),
    data_out("дистанция", BgType::F32),
    data_out("t", BgType::F32),
    data_out("до кривой", BgType::F32),
];

fn entity(cx: &mut EvalCx, port: u32) -> u64 {
    own_or(cx.self_id, cx.eval_in_entity(port))
}

fn sample_value(sample: BgSplineSample, port: u32) -> Option<BgValue> {
    match port {
        0 => Some(BgValue::Vec3(sample.position.to_array())),
        1 => Some(BgValue::Vec3(sample.tangent.to_array())),
        2 => Some(BgValue::Vec3(sample.right.to_array())),
        3 => Some(BgValue::Vec3(sample.up.to_array())),
        4 => Some(BgValue::F32(sample.distance)),
        5 => Some(BgValue::F32(sample.normalized)),
        6 => Some(BgValue::F32(sample.scale)),
        7 => Some(BgValue::F32(sample.roll)),
        _ => None,
    }
}

#[derive(Clone, Copy)]
struct ScalarSampleCache {
    revision: u64,
    entity: u64,
    input_bits: u32,
    sample: BgSplineSample,
}

#[derive(Clone, Copy)]
struct ClosestSampleCache {
    revision: u64,
    entity: u64,
    point_bits: [u32; 3],
    sample: BgSplineSample,
    distance_to_curve: f32,
}

pub struct SplineLength;

impl BgNodeDef for SplineLength {
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn kind_id(&self) -> &'static str {
        "spline-length"
    }
    fn title(&self) -> &'static str {
        "Сплайн: длина"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        SPLINE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        LENGTH_OUT
    }
    fn eval_out(&self, _node: &BgNode, _port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let id = entity(cx, 0);
        match cx.host.spline_length(id) {
            Some(length) => Some(BgValue::F32(length)),
            None => {
                cx.rt.warn_once(
                    "spline-length",
                    format!("сплайн: сущность {id} не содержит spline"),
                );
                Some(BgValue::F32(0.0))
            }
        }
    }
}

pub struct SplineSampleDistance;

impl BgNodeDef for SplineSampleDistance {
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn kind_id(&self) -> &'static str {
        "spline-sample-distance"
    }
    fn title(&self) -> &'static str {
        "Сплайн: точка по дистанции"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        SAMPLE_DISTANCE_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SAMPLE_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let id = entity(cx, 0);
        let distance = cx.eval_in_f32(1);
        let revision = cx.host.spline_revision(id);
        let input_bits = distance.to_bits();
        let cached = (revision != 0)
            .then(|| cx.payload::<ScalarSampleCache>().copied())
            .flatten()
            .filter(|cache| {
                cache.revision == revision
                    && cache.entity == id
                    && cache.input_bits == input_bits
            });
        let sample = if let Some(cache) = cached {
            cache.sample
        } else {
            let sample = match cx.host.spline_sample_distance(id, distance) {
                Some(sample) => sample,
                None => {
                    cx.rt.warn_once(
                        "spline-distance",
                        format!("сплайн: сущность {id} не содержит spline"),
                    );
                    BgSplineSample::default()
                }
            };
            if revision != 0 {
                cx.set_payload(ScalarSampleCache {
                    revision,
                    entity: id,
                    input_bits,
                    sample,
                });
            }
            sample
        };
        sample_value(sample, port)
    }
}

pub struct SplineSampleNormalized;

impl BgNodeDef for SplineSampleNormalized {
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn kind_id(&self) -> &'static str {
        "spline-sample-normalized"
    }
    fn title(&self) -> &'static str {
        "Сплайн: точка по t"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        SAMPLE_NORMALIZED_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        SAMPLE_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let id = entity(cx, 0);
        let normalized = cx.eval_in_f32(1);
        let revision = cx.host.spline_revision(id);
        let input_bits = normalized.to_bits();
        let cached = (revision != 0)
            .then(|| cx.payload::<ScalarSampleCache>().copied())
            .flatten()
            .filter(|cache| {
                cache.revision == revision
                    && cache.entity == id
                    && cache.input_bits == input_bits
            });
        let sample = if let Some(cache) = cached {
            cache.sample
        } else {
            let sample = match cx.host.spline_sample_normalized(id, normalized) {
                Some(sample) => sample,
                None => {
                    cx.rt.warn_once(
                        "spline-normalized",
                        format!("сплайн: сущность {id} не содержит spline"),
                    );
                    BgSplineSample::default()
                }
            };
            if revision != 0 {
                cx.set_payload(ScalarSampleCache {
                    revision,
                    entity: id,
                    input_bits,
                    sample,
                });
            }
            sample
        };
        sample_value(sample, port)
    }
}

pub struct SplineClosestPoint;

impl BgNodeDef for SplineClosestPoint {
    fn access(&self) -> BgNodeAccess {
        ACCESS
    }
    fn kind_id(&self) -> &'static str {
        "spline-closest-point"
    }
    fn title(&self) -> &'static str {
        "Сплайн: ближайшая точка"
    }
    fn category(&self) -> BgNodeCategory {
        BgNodeCategory::Data
    }
    fn inputs(&self) -> &'static [BgPort] {
        CLOSEST_IN
    }
    fn outputs(&self) -> &'static [BgPort] {
        CLOSEST_OUT
    }
    fn eval_out(&self, _node: &BgNode, port: u32, cx: &mut EvalCx) -> Option<BgValue> {
        let id = entity(cx, 0);
        let p = cx.eval_in_vec3(1);
        let revision = cx.host.spline_revision(id);
        let point_bits = p.map(f32::to_bits);
        let cached = (revision != 0)
            .then(|| cx.payload::<ClosestSampleCache>().copied())
            .flatten()
            .filter(|cache| {
                cache.revision == revision
                    && cache.entity == id
                    && cache.point_bits == point_bits
            });
        let (sample, to_curve) = if let Some(cache) = cached {
            (cache.sample, cache.distance_to_curve)
        } else {
            let (sample, to_curve) =
                match cx.host.spline_closest(id, glam::Vec3::from_array(p)) {
                    Some(value) => value,
                    None => {
                        cx.rt.warn_once(
                            "spline-closest",
                            format!("сплайн: сущность {id} не содержит spline"),
                        );
                        (BgSplineSample::default(), 0.0)
                    }
                };
            if revision != 0 {
                cx.set_payload(ClosestSampleCache {
                    revision,
                    entity: id,
                    point_bits,
                    sample,
                    distance_to_curve: to_curve,
                });
            }
            (sample, to_curve)
        };
        match port {
            0 => Some(BgValue::Vec3(sample.position.to_array())),
            1 => Some(BgValue::Vec3(sample.tangent.to_array())),
            2 => Some(BgValue::F32(sample.distance)),
            3 => Some(BgValue::F32(sample.normalized)),
            4 => Some(BgValue::F32(to_curve)),
            _ => None,
        }
    }
}

pub fn spline_defs() -> Vec<Arc<dyn BgNodeDef>> {
    vec![
        Arc::new(SplineLength),
        Arc::new(SplineSampleDistance),
        Arc::new(SplineSampleNormalized),
        Arc::new(SplineClosestPoint),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{BgEvent, BgFrame, BgHost};
    use crate::model::{BehaviorGraph, BgValue};
    use crate::runtime::BgRuntime;
    use std::cell::Cell;

    #[derive(Default)]
    struct Host {
        revision: Cell<u64>,
        distance_calls: Cell<u32>,
    }

    impl BgHost for Host {
        fn post_event(&mut self, _ev: BgEvent) {}
        fn entity_position(&self, _id: u64) -> Option<glam::Vec3> {
            None
        }
        fn spline_revision(&self, id: u64) -> u64 {
            if id == 7 {
                self.revision.get()
            } else {
                0
            }
        }
        fn spline_length(&self, id: u64) -> Option<f32> {
            (id == 7).then_some(12.0)
        }
        fn spline_sample_distance(&self, id: u64, distance: f32) -> Option<BgSplineSample> {
            self.distance_calls
                .set(self.distance_calls.get().saturating_add(1));
            (id == 7).then_some(BgSplineSample {
                position: glam::Vec3::new(distance, 1.0, 2.0),
                tangent: glam::Vec3::X,
                right: glam::Vec3::Z,
                up: glam::Vec3::Y,
                distance,
                normalized: distance / 12.0,
                scale: 1.0,
                roll: 0.0,
            })
        }
        fn translate(&mut self, _id: u64, _delta: glam::Vec3) {}
        fn rotate_deg(&mut self, _id: u64, _delta_deg: glam::Vec3) {}
        fn set_enabled(&mut self, _id: u64, _on: bool) {}
        fn set_position(&mut self, _id: u64, _pos: glam::Vec3) {}
        fn camera_look_at(&mut self, _eye: glam::Vec3, _at: glam::Vec3) {}
        fn move_character(
            &mut self,
            _id: u64,
            _delta: glam::Vec3,
            _radius: f32,
            _half_height: f32,
            _dt: f32,
        ) -> Option<bool> {
            None
        }
        fn spawn_script_object(
            &mut self,
            _mesh: &str,
            _pos: glam::Vec3,
            _collider: bool,
            _script: Option<&str>,
            _params: &std::collections::BTreeMap<String, BgValue>,
        ) -> u64 {
            0
        }
        fn spawn_light(
            &mut self,
            _pos: glam::Vec3,
            _color: glam::Vec3,
            _intensity: f32,
            _radius: f32,
        ) -> u64 {
            0
        }
        fn destroy_entity(&mut self, _id: u64) {}
        fn behavior_plan(&mut self, _path: &str) -> Option<Arc<crate::compile::BgPlan>> {
            None
        }
    }

    #[test]
    fn defs_are_registered_with_expected_ports() {
        let defs = spline_defs();
        assert_eq!(defs.len(), 4);
        assert_eq!(defs[0].kind_id(), "spline-length");
        assert_eq!(defs[1].outputs().len(), 8);
        assert!(defs.iter().all(|d| d.access().main_thread_only));
    }

    #[test]
    fn host_contract_returns_world_space_sample() {
        let host = Host::default();
        assert_eq!(host.spline_length(7), Some(12.0));
        let sample = host.spline_sample_distance(7, 3.0).unwrap();
        assert_eq!(sample.position, glam::Vec3::new(3.0, 1.0, 2.0));
        assert_eq!(sample.normalized, 0.25);
    }

    #[test]
    fn multi_output_sample_reuses_host_result_until_revision_changes() {
        let mut graph = BehaviorGraph::new("spline-cache");
        graph.nodes.push(BgNode {
            id: 1,
            pos: [0.0, 0.0],
            kind: "spline-sample-distance".into(),
            params: Default::default(),
        });
        let plan = graph.compile(&crate::core_registry()).unwrap();
        let mut rt = BgRuntime::from_graph(&graph);
        let frame = BgFrame {
            dt: 1.0 / 60.0,
            play_time: 0.0,
            root_plan_uid: plan.plan_uid,
            input: &crate::testutil::IDLE,
            events: &[],
            trace: false,
            debug: None,
        };
        let host = Host::default();
        host.revision.set(11);

        for port in [0, 1, 4, 7] {
            crate::cx::eval_out(&plan, &mut rt, &frame, &host, 7, 1, port).unwrap();
        }
        assert_eq!(
            host.distance_calls.get(),
            1,
            "все output pins одного read должны делить sample"
        );

        host.revision.set(12);
        crate::cx::eval_out(&plan, &mut rt, &frame, &host, 7, 1, 0).unwrap();
        assert_eq!(
            host.distance_calls.get(),
            2,
            "смена transform/geometry revision обязана инвалидировать cache"
        );
    }
}
