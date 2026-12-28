use super::*;
use graphon_render::shader_graph::ShaderGraph;
#[test]
fn unified_mip_editor_array_index_is_not_the_texture_or_lod() {
    use crate::texture_picker::tests::Harness;
    for zoom in [1.0, 2.0] {
        let mut world = World::new();
        let mut panel = PanelState::default();
        let kind = SgNodeKind::SampleTextureArray {
            mip: SgMipMode::Standard,
        };
        let inputs = kind.inputs();
        let target = panel
            .snarl
            .insert_node(egui::Pos2::ZERO, SgNode::new(1, [0.; 2], kind));
        let sources = [
            (
                "texture",
                SgNodeKind::TextureArrayParameter {
                    name: "Frames".into(),
                },
            ),
            ("index", SgNodeKind::ConstantScalar { value: 3.0 }),
            (
                "sampler",
                SgNodeKind::SamplerState {
                    filter: Default::default(),
                    wrap: Default::default(),
                    aniso: Default::default(),
                },
            ),
        ];
        let mut expected = Vec::new();
        for (counter, (name, kind)) in sources.into_iter().enumerate() {
            let input = inputs.iter().position(|p| p.name == name).unwrap();
            let source = panel.snarl.insert_node(
                egui::Pos2::ZERO,
                SgNode::new(counter as u64 + 2, [0.; 2], kind),
            );
            let from = egui_snarl::OutPinId {
                node: source,
                output: 0,
            };
            let to = egui_snarl::InPinId {
                node: target,
                input,
            };
            assert!(crate::shader_graph_panel::port_match(
                &panel.snarl,
                &panel.snarl.out_pin(from),
                &panel.snarl.in_pin(to)
            ));
            panel.snarl.connect(from, to);
            expected.push((from, name));
        }
        let h = Harness::new();
        h.0.set_zoom_factor(zoom);
        let mut changed = false;
        let mut draw =
            |ui: &mut egui::Ui| details_node_ui(ui, &mut world, &mut panel, target, &mut changed);
        h.frame(vec![], &mut draw);
        let f = h.frame(vec![], &mut draw);
        assert!(Harness::text(&f, "Array Index").is_some());
        let menu = h.click(
            Harness::text(&f, SgMipMode::Standard.label()).unwrap(),
            &mut draw,
        );
        h.click(
            Harness::text(&menu, SgMipMode::Gradient.label()).unwrap(),
            &mut draw,
        );
        assert!(changed);
        let ports = panel.snarl[target].kind.inputs();
        assert!(ports.iter().any(|p| p.name == "ddx"));
        assert!(ports.iter().any(|p| p.name == "ddy"));
        let wires = panel.snarl.wires().collect::<Vec<_>>();
        assert_eq!(wires.len(), 3);
        for (from, name) in expected {
            assert!(wires.iter().any(|(out, to)| *out == from
                && to.node == target
                && ports[to.input].name == name));
        }
    }
}

#[test]
fn unified_mip_editor_raw_sampler_modes_follow_the_actual_stage() {
    use crate::texture_picker::tests::Harness;
    use shader_graph::SgSampleView;
    let mut panel = PanelState::default();
    panel.load_from(ShaderGraph::code_shell(SgKind::Free), "");
    let add = |panel: &mut PanelState, id, kind| {
        panel
            .snarl
            .insert_node(egui::Pos2::ZERO, SgNode::new(id, [0.; 2], kind))
    };
    let sample = add(
        &mut panel,
        51,
        SgNodeKind::SampleImage {
            view: SgSampleView::D3,
            mip: SgMipMode::Lod,
        },
    );
    let unused = add(
        &mut panel,
        52,
        SgNodeKind::SampleImage {
            view: SgSampleView::D2,
            mip: SgMipMode::Lod,
        },
    );
    let vertex = add(&mut panel, 53, SgNodeKind::FreeVertexOutput);
    panel.snarl.connect(
        egui_snarl::OutPinId {
            node: sample,
            output: 0,
        },
        egui_snarl::InPinId {
            node: vertex,
            input: 0,
        },
    );
    let stages = FreeMipStages::for_panel(&panel);
    assert!(stages.explicit_only(sample));
    assert!(!stages.explicit_only(unused));
    panel.base.as_mut().unwrap().entry_workgroup = [8, 8, 1];
    assert!(FreeMipStages::for_panel(&panel).explicit_only(unused));
    let mut world = World::new();
    let mut changed = false;
    for zoom in [1.0, 2.0] {
        let h = Harness::new();
        h.0.set_zoom_factor(zoom);
        let mut draw =
            |ui: &mut egui::Ui| details_node_ui(ui, &mut world, &mut panel, unused, &mut changed);
        h.frame(vec![], &mut draw);
        let f = h.frame(vec![], &mut draw);
        let menu = h.click(
            Harness::text(&f, SgMipMode::Lod.label()).unwrap(),
            &mut draw,
        );
        assert!(Harness::text(&menu, SgMipMode::Gradient.label()).is_some());
        assert!(Harness::text(&menu, SgMipMode::Standard.label()).is_none());
        assert!(Harness::text(&menu, SgMipMode::Bias.label()).is_none());
    }
}

#[test]
fn unified_mip_editor_blackboard_creates_array_reader_without_default_asset() {
    use crate::texture_picker::tests::Harness;
    for (host, zoom) in [(SgKind::Surface, 1.0), (SgKind::MaterialPass, 2.0)] {
        let mut world = World::new();
        let mut panel = PanelState::default();
        panel.ensure_blank();
        panel.kind = host;
        panel.canvas_view = Some((
            egui::emath::TSTransform::IDENTITY,
            egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 720.0)),
        ));
        panel
            .params
            .push(serde_yaml_ng::from_str("{name: Layers, default: {path: ''}}").unwrap());
        panel.blackboard.select_for_test(0);
        let harness = Harness::new();
        harness.0.set_zoom_factor(zoom);
        let mut changed = false;
        let mut draw = |ui: &mut egui::Ui| details_ui(ui, &mut world, &mut panel, &mut changed);
        harness.frame(vec![], &mut draw);
        let frame = harness.frame(vec![], &mut draw);
        let button = Harness::text(&frame, "На граф: Texture 2D Array")
            .expect("visible array reader action");
        harness.click(button, &mut draw);
        assert!(changed);
        assert!(panel.snarl.nodes().any(|n| matches!(&n.kind,
                SgNodeKind::TextureArrayParameter { name } if name == "Layers")));
        assert_eq!(panel.params.len(), 1);
    }
}

#[test]
fn unified_mip_editor_function_handles_are_inputs_not_returns() {
    use crate::texture_picker::tests::Harness;
    let h = Harness::new();
    for output in [true, false] {
        let mut ty = "f32".to_string();
        let mut draw = |ui: &mut egui::Ui| {
            let id = egui::Id::new(("signature_ui_test", output));
            if output {
                function_output_type_combo(id, ui, &mut ty);
            } else {
                function_type_combo(id, ui, &mut ty);
            }
        };
        let frame = h.frame(vec![], &mut draw);
        let menu = h.click(Harness::text(&frame, "f32").unwrap(), &mut draw);
        assert!(Harness::text(&menu, "Texture2DArray").is_some());
        for raw in FILTERING_GPU_PIN_TYPES {
            assert_eq!(
                Harness::text(&menu, raw).is_some(),
                !output,
                "{raw}: output={output}"
            );
        }
        h.click(Harness::text(&menu, "Texture2DArray").unwrap(), &mut draw);
        assert_eq!(ty, "Texture2DArray");
    }
}

#[test]
fn unified_mip_editor_details_click_preserves_input_meaning_at_both_scales() {
    use crate::texture_picker::tests::Harness;
    for zoom in [1.0, 2.0] {
        let harness = Harness::new();
        harness.0.set_zoom_factor(zoom);
        let mut panel = PanelState::default();
        let mut world = World::new();
        let mut changed = false;
        let source = panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(41, [0.; 2], SgNodeKind::ConstantScalar { value: 2.0 }),
        );
        let target = panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                42,
                [0.; 2],
                SgNodeKind::NormalFromHeight {
                    mip: SgMipMode::Lod,
                },
            ),
        );
        let inputs = panel.snarl[target].kind.inputs();
        let lod = inputs.iter().position(|p| p.name == "lod").unwrap();
        let offset = inputs.iter().position(|p| p.name == "offset").unwrap();
        let out = egui_snarl::OutPinId {
            node: source,
            output: 0,
        };
        for input in [offset, lod] {
            panel.snarl.connect(
                out,
                egui_snarl::InPinId {
                    node: target,
                    input,
                },
            );
        }
        panel.snarl[target]
            .defaults
            .insert("lod".into(), "4.0".into());
        panel.snarl[target]
            .defaults
            .insert("strength".into(), "3.0".into());

        let mut draw = |ui: &mut egui::Ui| {
            details_node_ui(ui, &mut world, &mut panel, target, &mut changed);
        };
        harness.frame(vec![], &mut draw);
        let frame = harness.frame(vec![], &mut draw);
        let selector = Harness::text(&frame, SgMipMode::Lod.label()).expect("LOD selector visible");
        let menu = harness.click(selector, &mut draw);
        let bias = Harness::text(&menu, SgMipMode::Bias.label()).expect("Bias choice visible");
        harness.click(bias, &mut draw);
        assert_eq!(panel.snarl[target].kind.mip_mode(), SgMipMode::Bias);
        assert!(
            changed,
            "changing mip mode must mark the graph dirty at {zoom}x"
        );
        assert_eq!(
            panel.snarl.wires().collect::<Vec<_>>(),
            vec![(
                out,
                egui_snarl::InPinId {
                    node: target,
                    input: offset
                }
            )],
            "LOD must not become bias because they shared a numerical port"
        );
        let defaults = &panel.snarl[target].defaults;
        assert_eq!(defaults.get("strength").map(String::as_str), Some("3.0"));
        assert!(
            !defaults.contains_key("lod"),
            "removed input must not keep an orphan override"
        );
    }
}

#[test]
fn unified_mip_editor_sampler_details_changes_and_only_offers_valid_presets() {
    use crate::texture_picker::tests::Harness;
    for zoom in [1.0, 2.0] {
        let mut world = World::new();
        let mut panel = PanelState::default();
        let target = panel.snarl.insert_node(
            egui::Pos2::ZERO,
            SgNode::new(
                1,
                [0.; 2],
                SgNodeKind::SamplerState {
                    filter: SgSmpFilter::Linear,
                    wrap: SgSmpWrap::Repeat,
                    aniso: SgSmpAniso::None,
                },
            ),
        );
        let mut changed = false;
        let h = Harness::new();
        h.0.set_zoom_factor(zoom);
        let mut draw =
            |ui: &mut egui::Ui| details_node_ui(ui, &mut world, &mut panel, target, &mut changed);
        h.frame(vec![], &mut draw);
        let f = h.frame(vec![], &mut draw);
        let menu = h.click(Harness::text(&f, "Выкл").unwrap(), &mut draw);
        assert!(Harness::text(&menu, "x16").is_none());
        let f = h.click(Harness::text(&menu, "Выкл").unwrap(), &mut draw);
        let menu = h.click(Harness::text(&f, "Linear").unwrap(), &mut draw);
        let f = h.click(Harness::text(&menu, "Trilinear").unwrap(), &mut draw);
        let menu = h.click(Harness::text(&f, "Выкл").unwrap(), &mut draw);
        let f = h.click(Harness::text(&menu, "x16").unwrap(), &mut draw);
        let menu = h.click(Harness::text(&f, "Repeat").unwrap(), &mut draw);
        h.click(Harness::text(&menu, "Mirror").unwrap(), &mut draw);
        assert!(changed);
        assert!(matches!(
            panel.snarl[target].kind,
            SgNodeKind::SamplerState {
                filter: SgSmpFilter::Trilinear,
                wrap: SgSmpWrap::Mirror,
                aniso: SgSmpAniso::None
            }
        ));
    }
}

#[test]
fn retired_texture_triplanar_details_uses_typed_resource_for_new_material_nodes() {
    use crate::texture_picker::tests::Harness;
    for zoom in [1.0, 2.0] {
        for (host, path, typed) in [
            (SgKind::Surface, "", true),
            (SgKind::MaterialPass, "", true),
            (
                SgKind::Surface,
                "assets/textures/blue_noise_classic.png",
                false,
            ),
            (SgKind::Glass, "", false),
        ] {
            let h = Harness::new();
            h.0.set_zoom_factor(zoom);
            let mut world = World::new();
            let mut panel = PanelState::default();
            panel.kind = host;
            let kind = SgNodeKind::TriplanarTexture {
                path: path.into(),
                clamp: false,
                mip: Default::default(),
                sampler: None,
            };
            let id = panel
                .snarl
                .insert_node(egui::Pos2::ZERO, SgNode::new(1, [0.0, 0.0], kind));
            let mut changed = false;
            let mut draw =
                |ui: &mut egui::Ui| details_node_ui(ui, &mut world, &mut panel, id, &mut changed);
            h.frame(vec![], &mut draw);
            let f = h.frame(vec![], &mut draw);
            assert_eq!(
                Harness::text(&f, "Подключите Texture 2D").is_some(),
                typed,
                "{host:?} {path:?} zoom={zoom}"
            );
            // The common project picker replaces the old raw "Путь" field;
            // it must remain visible for legacy literal triplanar nodes.
            assert_eq!(
                Harness::text(&f, "Текстура").is_some(),
                !typed,
                "{host:?} {path:?} zoom={zoom}"
            );
            if !typed {
                let name = if path.is_empty() {
                    "альбедо материала"
                } else {
                    path.rsplit('/').next().unwrap()
                };
                let caption = crate::sg_blackboard::clip_middle(name, 20);
                assert!(
                    Harness::text(&f, &caption).is_some(),
                    "the selected asset or material albedo fallback must be visible: {host:?}, {zoom}x"
                );
            }
            assert!(Harness::text(&f, "Путь").is_none());
            assert!(
                Harness::text(&f, "Кламп UV").is_some(),
                "existing sampler settings remain visible"
            );
        }
    }
}
