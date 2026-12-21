use super::*;
use crate::{editor::test_session, texture_picker::tests::Harness};
use egui::{Event, Modifiers, PointerButton, Pos2};

struct GraphUi {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    previews: crate::content_browser::PreviewStore,
    docked: bool,
    textures: egui::TexturesDelta,
}

impl Drop for GraphUi {
    fn drop(&mut self) {
        self.textures.clear();
    }
}

impl GraphUi {
    fn new(docked: bool, zoom: f32) -> Self {
        let mut session = test_session();
        session.shader_editor_open = true;
        session.shader_editing = Some(String::new());
        session.shader_panel.ensure_blank();
        for row in [
            "{name: Gain, default: 0.25, range: [0.0, 1.0], desc: keep-me}",
            "{name: Mask, default: {path: '', tiling: [2.0, 3.0], offset: [0.25, 0.5]}}",
            "{name: Offset, default: [0.2, 0.4]}",
            "{name: USE_FOAM, default: true, is_static: true}",
        ] {
            session
                .shader_panel
                .params
                .push(serde_yaml_ng::from_str(row).unwrap());
        }
        let ctx = Harness::new().0;
        ctx.set_zoom_factor(zoom);
        Self {
            ctx,
            session,
            world: World::new(),
            previews: Default::default(),
            docked,
            textures: egui::TexturesDelta::default(),
        }
    }

    fn frame(&mut self, mods: Modifiers, events: Vec<Event>) -> egui::FullOutput {
        let events = std::iter::once(Event::ModifiersChanged(mods))
            .chain(events)
            .collect();
        let mut out = self.ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    Pos2::ZERO,
                    egui::vec2(1280.0, 720.0),
                )),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    show_core(
                        ui,
                        &mut self.world,
                        &mut self.session,
                        &self.previews,
                        self.docked,
                    );
                });
            },
        );
        self.textures
            .append(std::mem::take(&mut out.textures_delta));
        out
    }

    fn idle(&mut self) -> egui::FullOutput {
        self.frame(Modifiers::NONE, vec![])
    }

    fn settle(&mut self) -> egui::FullOutput {
        self.idle();
        self.idle();
        self.idle()
    }

    fn left(&mut self, pos: Pos2, pressed: bool, mods: Modifiers) {
        self.frame(
            mods,
            vec![
                Event::PointerMoved(pos),
                Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: mods,
                },
            ],
        );
    }

    fn click(&mut self, pos: Pos2, mods: Modifiers) -> egui::FullOutput {
        self.left(pos, true, mods);
        self.left(pos, false, mods);
        self.idle()
    }

    fn canvas(&self) -> egui::Rect {
        self.session.shader_panel.canvas_view.unwrap().1
    }

    fn action(&self, out: &egui::FullOutput, label: &str) -> Pos2 {
        text_in(out, label, |pos| pos.x > self.canvas().right())
            .unwrap_or_else(|| panic!("нет видимой кнопки Blackboard «{label}»"))
    }

    fn row(out: &egui::FullOutput, name: &str) -> Pos2 {
        Harness::text(out, name)
            .unwrap_or_else(|| panic!("нет цельной видимой строки Blackboard «{name}»"))
    }
}

/// A clipped glyph is not enough for layout acceptance.
fn text_in(out: &egui::FullOutput, value: &str, contains: impl Fn(Pos2) -> bool) -> Option<Pos2> {
    out.shapes.iter().find_map(|s| match &s.shape {
        egui::epaint::Shape::Text(t) if t.galley.job.text == value => {
            let rect = egui::Rect::from_min_size(t.pos, t.galley.size());
            (contains(rect.center()) && s.clip_rect.expand(0.5).contains_rect(rect))
                .then_some(rect.center())
        }
        _ => None,
    })
}

#[test]
fn blackboard_selection_drag_spawns_a_batch_with_one_undo() {
    let mut ui = GraphUi::new(true, 1.0);
    let list = ui.settle();
    let gain = GraphUi::row(&list, "Gain");
    let graph_before = ui.session.shader_panel.model().to_gsg_string().unwrap();
    let details = ui.click(gain, Modifiers::NONE);
    assert!(
        text_in(&details, "Значение по умолчанию", |pos| pos.x
            < ui.canvas().left())
        .is_some(),
        "Properties must be edited in Details instead of inside the list"
    );
    let shift = Modifiers {
        shift: true,
        ..Modifiers::NONE
    };
    let ctrl = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    let selected = ui.click(GraphUi::row(&details, "Offset"), shift);
    assert!(Harness::text(&selected, "Выбрано свойств: 3").is_some());
    let selected = ui.click(GraphUi::row(&selected, "Mask"), ctrl);
    assert!(Harness::text(&selected, "Выбрано свойств: 2").is_some());
    let selected = ui.click(GraphUi::row(&selected, "Mask"), ctrl);
    assert!(Harness::text(&selected, "Выбрано свойств: 3").is_some());
    assert!(
        !ui.session.shader_panel.dirty,
        "selection is not a graph edit"
    );

    let target = ui.canvas().center();
    let gain = GraphUi::row(&selected, "Gain");
    ui.left(gain, true, Modifiers::NONE);
    ui.frame(
        Modifiers::NONE,
        vec![Event::PointerMoved(gain - egui::vec2(12.0, 0.0))],
    );
    assert!(
        egui::DragAndDrop::has_payload_of_type::<crate::sg_blackboard::DragProperties>(&ui.ctx),
        "Blackboard row must claim the real pointer drag before it reaches the canvas"
    );
    ui.frame(Modifiers::NONE, vec![Event::PointerMoved(target)]);
    ui.left(target, false, Modifiers::NONE);
    let graph = ui.session.shader_panel.model();
    assert!(graph
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::ParamScalar { name } if name == "Gain")));
    assert!(graph.nodes.iter().any(|n| matches!(&n.kind, SgNodeKind::TextureAssetParameter { name, legacy_clamp: None } if name == "Mask")));
    assert!(graph
        .nodes
        .iter()
        .any(|n| matches!(&n.kind, SgNodeKind::ParamVec2 { name } if name == "Offset")));
    assert!(!graph.nodes.iter().any(|n| matches!(
        n.kind,
        SgNodeKind::ParamTexture { .. } | SgNodeKind::SampleTexture { .. }
    )));
    ui.session.undo(&mut ui.world);
    assert_eq!(
        ui.session.shader_panel.model().to_gsg_string().unwrap(),
        graph_before
    );
    ui.session.redo(&mut ui.world);
    assert_eq!(
        ui.session.shader_panel.model().to_gsg_string().unwrap(),
        graph.to_gsg_string().unwrap()
    );
}

#[test]
fn blackboard_copy_paste_duplicate_keep_metadata_and_node_clipboard_separate() {
    let mut ui = GraphUi::new(true, 1.0);
    let list = ui.settle();
    let gain = GraphUi::row(&list, "Gain");
    let list = ui.click(gain, Modifiers::NONE);
    let copy = ui.action(&list, "Копировать");
    let list = ui.click(copy, Modifiers::NONE);
    assert!(
        !ui.session.shader_panel.dirty,
        "copy must not edit the graph"
    );
    let paste = ui.action(&list, "Вставить");
    let list = ui.click(paste, Modifiers::NONE);
    assert_eq!(ui.session.shader_panel.params.len(), 5);
    let duplicate = ui.action(&list, "Дублировать");
    ui.click(duplicate, Modifiers::NONE);
    let params = &ui.session.shader_panel.params;
    assert_eq!(params.len(), 6);
    let candidates: Vec<_> = params
        .iter()
        .filter(|p| p.desc.as_deref() == Some("keep-me"))
        .collect();
    assert_eq!(candidates.len(), 3);
    for p in candidates {
        assert_eq!(p.default, shader_graph::SgParamValue::Scalar(0.25));
        assert_eq!(p.range, Some([0.0, 1.0]));
    }
    ui.session.undo(&mut ui.world);
    assert_eq!(ui.session.shader_panel.params.len(), 5);
    ui.session.undo(&mut ui.world);
    assert_eq!(ui.session.shader_panel.params.len(), 4);
}

#[test]
fn blackboard_compact_list_and_selected_details_stay_visible_docked_and_floating() {
    for zoom in [1.0, 1.35] {
        for docked in [true, false] {
            let mut ui = GraphUi::new(docked, zoom);
            let list = ui.settle();
            let gain = GraphUi::row(&list, "Gain");
            assert!(Harness::text(&list, "Properties").is_some());
            assert!(Harness::text(&list, "Keywords / Static Parameters").is_some());
            for label in ["Копировать", "Вставить", "Дублировать", "Удалить"]
            {
                ui.action(&list, label);
            }
            assert!(text_in(&list, "слайдер", |pos| pos.x > ui.canvas().right()).is_none());
            let details = ui.click(gain, Modifiers::NONE);
            for label in ["Значение по умолчанию", "Описание"] {
                assert!(
                    text_in(&details, label, |pos| pos.x < ui.canvas().left()).is_some(),
                    "{label} clipped (dock {docked}, zoom {zoom})"
                );
            }
        }
    }
}

#[test]
fn blackboard_delete_previews_and_removes_readers_and_wires_in_root_and_nested_scope() {
    use graphon_render::shader_graph::{SgEdge, SgFnPin, SgSubgraph};
    let mut ui = GraphUi::new(true, 1.0);
    let mut model = ui.session.shader_panel.model();
    let pin = SgFnPin {
        name: "result".into(),
        ty: "f32".into(),
        default: "0.5".into(),
    };
    let reader = |id| {
        SgNode::new(
            id,
            [50.0, 60.0],
            SgNodeKind::ParamScalar {
                name: "Gain".into(),
            },
        )
    };
    model.nodes.push(reader(9));
    model.nodes.push(SgNode::new(
        10,
        [60.0, 210.0],
        SgNodeKind::Subgraph {
            name: "Nested".into(),
            sub: 10,
            inputs: vec![],
            outputs: vec![pin.clone()],
        },
    ));
    model.edges.push(SgEdge {
        from_node: 9,
        from_port: 0,
        to_node: 1,
        to_port: 1,
    });
    model.subgraphs.push(SgSubgraph {
        id: 10,
        name: "Nested".into(),
        nodes: vec![
            reader(11),
            SgNode::new(12, [200.0, 60.0], SgNodeKind::SubOut { pins: vec![pin] }),
        ],
        edges: vec![SgEdge {
            from_node: 11,
            from_port: 0,
            to_node: 12,
            to_port: 0,
        }],
    });
    let text = model.to_gsg_string().unwrap();
    ui.session.shader_panel.load_from(model, "");
    let list = ui.settle();
    let list = ui.click(GraphUi::row(&list, "Gain"), Modifiers::NONE);
    let action = ui.action(&list, "Удалить");
    let confirm = ui.click(action, Modifiers::NONE);
    assert!(Harness::text(&confirm, "Удалить 1 свойств, 2 узлов и 2 связей?").is_some());
    let cancel = Harness::text(&confirm, "Отмена").unwrap();
    ui.click(cancel, Modifiers::NONE);
    assert_eq!(
        ui.session.shader_panel.model().to_gsg_string().unwrap(),
        text
    );
    assert!(!ui.session.shader_panel.dirty);
    let confirm = ui.click(action, Modifiers::NONE);
    let remove = Harness::text(&confirm, "Удалить связи и свойства").unwrap();
    ui.click(remove, Modifiers::NONE);
    let model = ui.session.shader_panel.model();
    assert!(!model.params.iter().any(|p| p.name == "Gain"));
    assert!(!model.nodes.iter().any(|n| n.id == 9));
    assert!(!model.subgraphs[0].nodes.iter().any(|n| n.id == 11));
    assert!(model.subgraphs[0].edges.is_empty() && model.edges.is_empty());
    assert!(model.nodes.iter().any(|n| n.id == 10));
    let (_, error) = ui.session.shader_panel.generated();
    assert!(error.is_none(), "generated after deletion: {error:?}");
    ui.session.undo(&mut ui.world);
    assert_eq!(
        ui.session.shader_panel.model().to_gsg_string().unwrap(),
        text
    );
}

#[test]
fn blackboard_delete_protects_material_pass_overrides() {
    use crate::{
        graphon_material::{GraphonMaterial, GraphonMaterialPass},
        scene::GesRef,
    };
    let mut ui = GraphUi::new(true, 1.0);
    let rel = "shader_graphs/__scratch_blackboard_only.gsg";
    let mut model = ui.session.shader_panel.model();
    model.kind = SgKind::MaterialPass;
    ui.session.shader_panel.load_from(model, rel);
    ui.session.shader_editing = Some(rel.to_string());
    let mut mat = GraphonMaterial::default();
    let mut pass = GraphonMaterialPass::new("Preview");
    pass.shader = Some(GesRef {
        uid: 0,
        path: rel.into(),
    });
    pass.params
        .insert("Gain".into(), shader_graph::SgParamValue::Scalar(0.75));
    mat.passes.push(pass);
    ui.world.materials.insert(51, mat.clone());
    let list = ui.settle();
    let list = ui.click(GraphUi::row(&list, "Gain"), Modifiers::NONE);
    let action = ui.action(&list, "Удалить");
    let blocked = ui.click(action, Modifiers::NONE);
    assert!(blocked.shapes.iter().any(|c| match &c.shape {
        egui::epaint::Shape::Text(t) => t.galley.job.text.contains("переопределения"),
        _ => false,
    }));
    assert!(!ui.session.shader_panel.dirty);
    assert_eq!(ui.session.shader_panel.params.len(), 4);
    assert_eq!(ui.world.materials[&51], mat);
}

#[test]
#[ignore = "hardware offscreen Shader Graph acceptance, set GRAPHON_BLACKBOARD_CAPTURE"]
fn blackboard_inspector_production_offscreen() {
    let output = std::env::var_os("GRAPHON_BLACKBOARD_CAPTURE")
        .map(std::path::PathBuf::from)
        .expect("set GRAPHON_BLACKBOARD_CAPTURE to a scratch PNG");
    let mut ui = GraphUi::new(false, 1.0);
    crate::editor::fonts::install(&ui.ctx);
    let list = ui.settle();
    let out = ui.click(GraphUi::row(&list, "Mask"), Modifiers::NONE);
    assert!(text_in(&out, "Значение по умолчанию", |pos| pos
        .x
        < ui.canvas().left())
    .is_some());

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, wgpu::DeviceType::Cpu);
    println!("Offscreen UI adapter: {:?}", adapter.get_info());
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
    let [width, height] = [1280u32, 720u32];
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let texture = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("Shader Graph UI acceptance"),
        size: wgpu::Extent3d {
            width,
            height,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = texture.create_view(&Default::default());
    let mut renderer = egui_wgpu::Renderer::new(&device, format, Default::default());
    let jobs = ui.ctx.tessellate(out.shapes, out.pixels_per_point);
    for (id, deltas) in &ui.textures.set {
        for delta in deltas {
            renderer.update_texture(&device, &queue, *id, delta);
        }
    }
    let stride = width * 4; // 1280 × RGBA is already a multiple of 256.
    let read = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: u64::from(stride) * u64::from(height),
        usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    let screen = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [width, height],
        pixels_per_point: out.pixels_per_point,
    };
    let pre = renderer.update_buffers(&device, &queue, &mut encoder, &jobs, &screen);
    {
        let mut pass = encoder
            .begin_render_pass(&wgpu::RenderPassDescriptor {
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            })
            .forget_lifetime();
        renderer.render(&mut pass, &jobs, &screen);
    }
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &read,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit(pre.into_iter().chain([encoder.finish()]));
    let slice = read.slice(..);
    let (send, receive) = std::sync::mpsc::channel();
    slice.map_async(wgpu::MapMode::Read, move |result| {
        let _ = send.send(result);
    });
    device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
    receive.recv().unwrap().unwrap();
    image::save_buffer(
        output,
        &slice.get_mapped_range().unwrap(),
        width,
        height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

#[test]
fn blackboard_property_rename_updates_readers_and_compiles_then_undoes() {
    let mut ui = GraphUi::new(true, 1.0);
    let mut model = ui.session.shader_panel.model();
    model.nodes.push(SgNode::new(
        9,
        [20.0, 40.0],
        SgNodeKind::ParamScalar {
            name: "Gain".into(),
        },
    ));
    model.edges.push(shader_graph::SgEdge {
        from_node: 9,
        from_port: 0,
        to_node: 1,
        to_port: 2,
    });
    let text = model.to_gsg_string().unwrap();
    ui.session.shader_panel.load_from(model, "");
    let list = ui.settle();
    let details = ui.click(GraphUi::row(&list, "Gain"), Modifiers::NONE);
    let name = text_in(&details, "Gain", |pos| pos.x < ui.canvas().left()).unwrap();
    ui.click(name, Modifiers::NONE);
    let mods = Modifiers {
        ctrl: true,
        command: true,
        ..Modifiers::NONE
    };
    ui.frame(
        mods,
        vec![Event::Key {
            key: egui::Key::A,
            physical_key: Some(egui::Key::A),
            pressed: true,
            repeat: false,
            modifiers: mods,
        }],
    );
    let details = ui.frame(Modifiers::NONE, vec![Event::Text("Intensity".into())]);
    assert_eq!(
        ui.session.shader_panel.params[0].name, "Gain",
        "apply is explicit"
    );
    let apply = Harness::text(&details, "Применить имя").unwrap();
    ui.click(apply, Modifiers::NONE);
    let model = ui.session.shader_panel.model();
    assert_eq!(model.params[0].name, "Intensity");
    assert!(model
        .nodes
        .iter()
        .any(|node| matches!(&node.kind, SgNodeKind::ParamScalar { name } if name == "Intensity")));
    let (_, error) = ui.session.shader_panel.generated();
    assert!(error.is_none(), "generated after rename: {error:?}");
    ui.session.undo(&mut ui.world);
    assert_eq!(
        ui.session.shader_panel.model().to_gsg_string().unwrap(),
        text
    );
}
