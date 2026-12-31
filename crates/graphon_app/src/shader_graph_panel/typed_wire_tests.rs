use super::*;
use egui_snarl::NodeId;

fn add(snarl: &mut Snarl<SgNode>, id: u64, kind: SgNodeKind) -> NodeId {
    snarl.insert_node(egui::Pos2::ZERO, SgNode::new(id, [0.0, 0.0], kind))
}

fn connect(snarl: &mut Snarl<SgNode>, src: NodeId, dst: NodeId) {
    assert!(snarl.connect(
        OutPinId {
            node: src,
            output: 0
        },
        InPinId {
            node: dst,
            input: 0
        },
    ));
}

#[test]
fn typed_wire_reroute_consensus_or_neutral_never_changes_port_acceptance() {
    let mut snarl = Snarl::new();
    let root = add(&mut snarl, 1, SgNodeKind::Reroute);
    let branch = add(&mut snarl, 2, SgNodeKind::Reroute);
    connect(&mut snarl, root, branch);
    assert_eq!(RerouteWireTypes::default().get(&snarl, branch), None);

    let vec3_sink = add(&mut snarl, 3, SgNodeKind::SplitVec3);
    connect(&mut snarl, branch, vec3_sink);
    assert_eq!(
        RerouteWireTypes::default().get(&snarl, branch),
        Some(SgType::Vec3)
    );
    assert_eq!(
        RerouteWireTypes::default().get(&snarl, root),
        Some(SgType::Vec3)
    );
    assert_eq!(reroute_in_type(&snarl, branch), SgType::Scalar);

    let vec2_sink = add(&mut snarl, 4, SgNodeKind::SplitVec2);
    connect(&mut snarl, root, vec2_sink);
    assert_eq!(RerouteWireTypes::default().get(&snarl, branch), None);
    let producer = add(&mut snarl, 5, SgNodeKind::ConstantColor { value: [1.0; 3] });
    connect(&mut snarl, producer, root);
    assert_eq!(
        RerouteWireTypes::default().get(&snarl, branch),
        Some(SgType::Vec3)
    );
    assert_eq!(reroute_in_type(&snarl, branch), SgType::Vec3);
}

#[test]
fn typed_wire_long_reroute_chain_is_resolved_once_per_viewer_without_recursion() {
    let mut snarl = Snarl::new();
    let src = add(&mut snarl, 1, SgNodeKind::ConstantColor { value: [1.0; 3] });
    let mut previous = src;
    let mut nodes = Vec::new();
    for id in 2..2049 {
        let n = add(&mut snarl, id, SgNodeKind::Reroute);
        connect(&mut snarl, previous, n);
        nodes.push(n);
        previous = n;
    }
    let mut frame = RerouteWireTypes::default();
    for &node in nodes.iter().rev().chain(&nodes) {
        assert_eq!(frame.get(&snarl, node), Some(SgType::Vec3));
    }
}

#[test]
fn typed_wire_feedback_cycle_has_no_invented_source_type() {
    let mut snarl = Snarl::new();
    let a = add(&mut snarl, 1, SgNodeKind::Reroute);
    let b = add(&mut snarl, 2, SgNodeKind::Reroute);
    connect(&mut snarl, a, b);
    connect(&mut snarl, b, a);
    assert_eq!(RerouteWireTypes::default().get(&snarl, a), None);
    assert_eq!(reroute_in_type(&snarl, b), SgType::Scalar);
}

#[test]
fn typed_wire_shader_ports_and_reroutes_publish_matching_paint_metadata() {
    let ctx = egui::Context::default();
    let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
        let style = SnarlStyle {
            wire_style: Some(WireStyle::Organic),
            ..Default::default()
        };
        let draw = |pin: SgPin| {
            pin.draw(
                &style,
                ui.style(),
                egui::Rect::from_center_size(egui::pos2(16.0, 16.0), egui::Vec2::splat(10.0)),
                ui.painter(),
            )
        };
        use SgType::*;
        let types = [
            Scalar,
            Bool,
            BoolVec2,
            BoolVec3,
            BoolVec4,
            Vec2,
            Vec3,
            Vec4,
            Matrix4,
            SamplerState,
            TextureAsset2D,
            Texture2DArray,
            TextureArrayRef,
            Image(shader_graph::SgImageType::DepthCube),
        ];
        for ty in types {
            let pin = draw(SgPin::Info(pin_info(ty)));
            let reroute = draw(reroute_pin(Some(ty), -1.0));
            assert_eq!(pin.color, pin_color(ty));
            assert_eq!(reroute.color, pin.color);
            assert_eq!(reroute.width_scale, pin.width_scale);
            assert_eq!(reroute.style, WireStyle::Organic);
        }
        let representative = [
            Bool,
            Scalar,
            Vec2,
            Vec3,
            Vec4,
            TextureAsset2D,
            SamplerState,
            Matrix4,
        ];
        let weights: std::collections::BTreeSet<_> = representative
            .iter()
            .map(|&ty| pin_info(ty).wire_width_scale.unwrap().to_bits())
            .collect();
        assert_eq!(weights.len(), representative.len());
        let neutral = draw(reroute_pin(None, 1.0));
        assert_eq!(neutral.width_scale, 1.0);
        assert_eq!(neutral.color, crate::theme::PIN_SCALAR);
        for bad in [
            None,
            Some(0.0),
            Some(-1.0),
            Some(f32::NAN),
            Some(f32::INFINITY),
        ] {
            let legacy = draw(SgPin::Info(PinInfo {
                wire_width_scale: bad,
                ..Default::default()
            }));
            assert_eq!(legacy.width_scale, 1.0);
        }
    });
    output.textures_delta.clear();
}
