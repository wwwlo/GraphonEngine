use super::*;
use crate::texture_picker::tests::Harness;

struct Fixture {
    name: String,
    path: PathBuf,
}

impl Fixture {
    fn new(case: &str) -> Self {
        let name = format!("__sg_project_picker_{case}_{}", std::process::id());
        let path = base_assets().join(&name);
        std::fs::create_dir(&path).unwrap();
        Self { name, path }
    }

    fn key(&self, tail: &str) -> String {
        format!("assets/{}/{tail}", self.name)
    }

    fn path(&self, tail: &str) -> PathBuf {
        let path = self.path.join(tail);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        path
    }

    fn png(&self, tail: &str) {
        let file = std::fs::File::create(self.path(tail)).unwrap();
        let mut png = png::Encoder::new(file, 8, 8);
        png.set_color(png::ColorType::Rgba);
        png.set_depth(png::BitDepth::Eight);
        png.write_header()
            .unwrap()
            .write_image_data(&[127; 8 * 8 * 4])
            .unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for _ in 0..10 {
            match std::fs::remove_dir_all(&self.path) {
                Ok(()) => return,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        if !std::thread::panicking() {
            panic!("could not clean up {:?}", self.path);
        }
    }
}

fn press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

fn choose(
    h: &Harness,
    caption: &str,
    query: &str,
    label: &str,
    select: bool,
    mut draw: impl FnMut(&mut egui::Ui),
) {
    let closed = h.frame(vec![], &mut draw);
    h.click(Harness::text(&closed, caption).unwrap(), &mut draw);
    let found = h.frame(vec![egui::Event::Text(query.to_string())], &mut draw);
    let label = Harness::text(&found, label).expect("виден точный путь подходящего файла");
    h.click(label, &mut draw);
    h.frame(
        vec![press(if select {
            egui::Key::Enter
        } else {
            egui::Key::Escape
        })],
        &mut draw,
    );
}

#[test]
fn sg_texture_picker_click_loads_only_selected_color_and_normal_sources() {
    let mut world = World::new();
    let fixture = Fixture::new("role");
    let a = "a/same.png";
    let b = "b/same.png";
    fixture.png(a);
    fixture.png(b);
    use graphon_render::shader_graph::{SgNode, SgNodeKind, SgTexType};

    let mut panel = crate::shader_graph_panel::PanelState::default();
    panel.ensure_blank();
    let cases = [
        (a, SgTexType::Default, false),
        (a, SgTexType::Default, true),
        (b, SgTexType::Normal, true),
    ];
    for (i, (tail, ty, accept)) in cases.into_iter().enumerate() {
        let path = String::new();
        let kind = SgNodeKind::ConstantTexture {
            path,
            ty,
            clamp: false,
            mip: Default::default(),
            sampler: Default::default(),
            space: Default::default(),
        };
        let widget = panel
            .snarl
            .insert_node(egui::Pos2::ZERO, SgNode::new(10 + i as u64, [0.0; 2], kind));
        panel.selected = vec![widget.0];
        let h = Harness::new();
        let query = format!("{}/{}", fixture.name, tail);
        let mut changed = false;
        choose(&h, "—", &query, &query, accept, |ui| {
            crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
        });
        let SgNodeKind::ConstantTexture { path, .. } = &panel.snarl[widget].kind else {
            unreachable!();
        };
        assert_eq!(changed, accept);
        if !accept {
            assert!(path.is_empty());
            assert!(flush(&h.0, &mut world).is_empty());
            assert!(!world.texture_registered(&fixture.key(a)));
            assert!(!world.texture_registered(&fixture.key(b)));
            assert!(crate::asset_ids::read_meta(&fixture.path.join(a)).is_none());
            assert!(crate::asset_ids::read_meta(&fixture.path.join(b)).is_none());
            assert!(!fixture
                .path
                .join("a")
                .join(crate::asset_ids::RUNTIMES_DIR)
                .exists());
            assert!(!fixture
                .path
                .join("b")
                .join(crate::asset_ids::RUNTIMES_DIR)
                .exists());
            continue;
        }
        assert_eq!(path, &fixture.key(tail));
        assert!(
            !world.texture_registered(path),
            "select schedules only the selected source"
        );
        let errors = flush(&h.0, &mut world);
        assert!(errors.is_empty(), "{errors:?}");
        let library = if ty == SgTexType::Normal {
            &world.textures_data
        } else {
            &world.textures
        };
        assert!(library.id_of(path).is_some());
        if ty == SgTexType::Default {
            assert!(!world.texture_registered(&fixture.key(b)));
            assert!(crate::asset_ids::read_meta(&fixture.path.join(b)).is_none());
        }
    }
    let (a, b) = (fixture.key(a), fixture.key(b));
    assert!(world.textures.id_of(&a).is_some() && world.textures_data.id_of(&a).is_none());
    assert!(world.textures_data.id_of(&b).is_some() && world.textures.id_of(&b).is_none());
}

#[test]
fn sg_texture_picker_refresh_discovers_additions_and_removals_without_import() {
    let fixture = Fixture::new("refresh");
    fixture.png("old.png");
    let world = World::new();
    let mut key = String::new();
    let h = Harness::new();
    let mut draw = |ui: &mut egui::Ui| {
        pick_path(
            ui,
            egui::Id::new("sg_refresh_guard"),
            &world,
            &mut key,
            Target::Color,
            Options::required("Список проекта"),
        );
    };
    let closed = h.frame(vec![], &mut draw);
    h.click(Harness::text(&closed, "Список проекта").unwrap(), &mut draw);
    let list = h.frame(vec![egui::Event::Text(fixture.name.clone())], &mut draw);
    assert!(Harness::text(&list, "old.png").is_some());
    std::fs::remove_file(fixture.path.join("old.png")).unwrap();
    fixture.png("new.png");
    let still_cached = h.frame(vec![], &mut draw);
    assert!(Harness::text(&still_cached, "new.png").is_none());
    let refresh = Harness::text(&still_cached, "↻ Обновить").unwrap();
    h.click(refresh, &mut draw);
    let updated = h.frame(vec![], &mut draw);
    assert!(Harness::text(&updated, "old.png").is_none());
    assert!(Harness::text(&updated, "new.png").is_some());
    assert!(!world.texture_registered(&fixture.key("new.png")));
    assert!(crate::asset_ids::read_meta(&fixture.path.join("new.png")).is_none());
}

#[test]
fn sg_texture_picker_click_loads_only_selected_equirect() {
    use image::{codecs::hdr::HdrEncoder, Rgb};

    let mut world = World::new();
    let fixture = Fixture::new("hdri");
    for name in ["chosen.hdr", "untouched.hdr"] {
        HdrEncoder::new(std::fs::File::create(fixture.path(name)).unwrap())
            .encode(&[Rgb([1., 2., 4.]); 4], 2, 2)
            .unwrap();
    }
    let h = Harness::new();
    let mut selected = String::new();
    let query = format!("{}/chosen.hdr", fixture.name);
    choose(&h, "Выбор HDRI", &query, &query, true, |ui| {
        pick_path(
            ui,
            egui::Id::new("sg_env_guard"),
            &world,
            &mut selected,
            Target::Environment,
            Options::required("Выбор HDRI"),
        );
    });
    assert!(world.env_names().is_empty());
    assert_eq!(selected, fixture.key("chosen.hdr"));
    let errors = flush(&h.0, &mut world);
    assert!(errors.is_empty(), "{errors:?}");
    assert_eq!(world.env_names(), vec![selected]);
}

#[test]
fn sg_texture_picker_filter_distinguishes_sampler_load_depth_and_msaa() {
    use TextureViewDimension::*;
    let slot = |ty: &str| Target::Free(GraphImageBinding::parse(ty).unwrap());
    assert!(slot("texture_2d<f32>").accepts(Source::Image2d));
    assert!(!slot("texture_3d<f32>").accepts(Source::Image2d));
    assert!(slot("texture_3d<f32>").accepts(Source::Typed(TextureFormat::R8Unorm, D3)));
    assert!(slot("texture_2d<u32>").accepts(Source::Typed(TextureFormat::R32Uint, D2)));
    assert!(!slot("texture_2d<i32>").accepts(Source::Typed(TextureFormat::R32Uint, D2)));
    assert!(slot("texture_2d_array<f32>").accepts(Source::Scalar(TextureFormat::R16Unorm, D2Array)));
    assert!(!slot("texture_2d<f32>").accepts(Source::Scalar(TextureFormat::R16Unorm, D2Array)));
    assert!(!slot("texture_2d<f32>").accepts(Source::Grass));
    assert!(slot("texture_cube<f32>").accepts(Source::Typed(TextureFormat::Rgba8Unorm, Cube)));
    assert!(
        !slot("texture_cube_array<f32>").accepts(Source::Typed(TextureFormat::Rgba8Unorm, Cube))
    );
    for name in [
        "texture_depth_2d",
        "texture_multisampled_2d<f32>",
        "texture_depth_multisampled_2d",
    ] {
        assert!(
            !slot(name).accepts(Source::Typed(TextureFormat::Rgba8Unorm, D2)),
            "{name}"
        );
    }
    let ty = Source::Typed(TextureFormat::R32Float, D2);
    assert!(
        !slot("texture_2d<f32>").accepts(ty),
        "R32Float not filterable on the baseline device"
    );
    let load_only = Target::Free(GraphImageBinding {
        dimension: D2,
        sample: wgpu::TextureSampleType::Float { filterable: false },
        multisampled: false,
    });
    assert!(load_only.accepts(ty));
    assert!(load_only.accepts(Source::Image2d));
    assert!(!Target::Normal.accepts(Source::Typed(TextureFormat::R8Uint, D2)));
    assert!(Target::Environment.accepts(Source::Equirect));
    assert!(!Target::Environment.accepts(Source::Typed(TextureFormat::Rgba8Unorm, Cube)));
}

const VOLUME_KTX2: &[u8] = include_bytes!("../../../../assets/textures/free_graph_volume.ktx2");

#[test]
fn sg_texture_picker_shows_unloaded_project_volume() {
    use graphon_render::shader_graph::{SgKind, SgResource, SgResourceClass};

    let mut world = World::new();
    let fixture = Fixture::new("visible");
    let file = "free_graph_volume.ktx2";
    std::fs::write(fixture.path(file), VOLUME_KTX2).unwrap();
    let key = fixture.key(file);
    let mut panel = crate::shader_graph_panel::PanelState::default();
    let mut graph = graphon_render::ShaderGraph::code_shell(SgKind::Free);
    graph.resources.push(SgResource {
        name: "volume".into(),
        class: SgResourceClass::SampledTexture,
        ty: "texture_3d<f32>".into(),
        group: 1,
        binding: 0,
        min_size: 0,
        values: Vec::new(),
        texture: String::new(),
        imported: false,
    });
    panel.load_from(graph, "");
    let h = Harness::new();
    let mut changed = false;
    let mut draw =
        |ui: &mut egui::Ui| crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
    let closed = h.frame(vec![], &mut draw);
    h.click(Harness::text(&closed, "—").unwrap(), &mut draw);
    let found = h.frame(vec![egui::Event::Text(file.into())], &mut draw);
    assert!(Harness::text(&found, file).is_some());
    assert!(!changed);
    assert!(!world.texture_registered(&key));
}

fn selected_volume_graph() -> (graphon_render::ShaderGraph, std::sync::Arc<GraphTexture>) {
    let mut world = World::new();
    let fixture = Fixture::new("typed");
    let matching = fixture.path("source.ktx2");
    let untouched = fixture.path("duplicate.ktx2");
    std::fs::write(&matching, VOLUME_KTX2).unwrap();
    std::fs::write(&untouched, VOLUME_KTX2).unwrap();
    fixture.png("source.png");
    let mut graph = graphon_render::ShaderGraph::from_gsg_str(include_str!(
        "../../../../assets/shader_graphs/examples/free_graph_volume.gsg"
    ))
    .unwrap();
    graph.resources[0].texture = "load:".into();
    let mut panel = crate::shader_graph_panel::PanelState::default();
    panel.load_from(graph, "");
    let h = Harness::new();
    let mut changed = false;
    let query = format!("{}/source", fixture.name);
    choose(
        &h,
        "—",
        &query,
        &format!("{}/source.ktx2", fixture.name),
        true,
        |ui| {
            crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
        },
    );
    let selected = fixture.key("source.ktx2");
    assert!(changed);
    assert_eq!(
        panel.base.as_ref().unwrap().resources[0].texture,
        format!("load:{selected}")
    );
    assert!(!world.texture_registered(&selected));
    assert!(crate::asset_ids::read_meta(&matching).is_none());
    assert!(crate::asset_ids::read_meta(&untouched).is_none());
    let errors = flush(&h.0, &mut world);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(
        world.textures_data.id_of(&selected).is_none(),
        "no legacy slot for typed volume"
    );
    assert!(!world.texture_registered(&fixture.key("duplicate.ktx2")));
    assert!(!world.texture_registered(&fixture.key("source.png")));
    assert!(crate::asset_ids::read_meta(&untouched).is_none());
    let (asset, _) = world.textures_data.graph_asset(&selected).unwrap();
    let native = asset.graph_texture.as_ref().unwrap().clone();
    assert_eq!(native.dimension, TextureViewDimension::D3);
    assert_eq!(native.size.depth_or_array_layers, 2);
    (panel.base.take().unwrap(), native)
}

#[test]
fn sg_texture_picker_click_registers_native_only() {
    let (_, native) = selected_volume_graph();
    assert_eq!(&native.levels[0][..16], &[32; 16]);
    assert_eq!(&native.levels[0][16..], &[224; 16]);
}

#[test]
#[ignore = "hardware Vulkan smoke: existing Free Graph fixture after an editor pick"]
fn sg_texture_picker_selected_native_volume_gpu() {
    use wgpu::*;
    let (graph, native) = selected_volume_graph();
    let mut desc = InstanceDescriptor::new_without_display_handle();
    desc.backends = Backends::VULKAN;
    let instance = Instance::new(desc);
    let a = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        force_fallback_adapter: false,
        ..Default::default()
    }))
    .unwrap();
    let info = a.get_info();
    assert_ne!(info.device_type, DeviceType::Cpu);
    eprintln!("hardware_gpu=true {info:?}");
    let (d, q) = pollster::block_on(a.request_device(&DeviceDescriptor::default())).unwrap();

    // Compile the checked-in graph nodes (no added Custom WGSL).
    let src = graphon_render::shader_graph_universal::free_source(&graph, &[]).unwrap();
    let shader = d.create_shader_module(ShaderModuleDescriptor {
        label: None,
        source: ShaderSource::Wgsl(src.into()),
    });
    let pipeline = d.create_compute_pipeline(&ComputePipelineDescriptor {
        label: None,
        layout: None,
        module: &shader,
        entry_point: Some(&graph.entry),
        compilation_options: Default::default(),
        cache: None,
    });
    let volume = native
        .view(
            &d,
            &q,
            GraphImageBinding::from_resource(&graph.resources[0]).unwrap(),
        )
        .unwrap();
    let size = Extent3d {
        width: 32,
        height: 8,
        depth_or_array_layers: 1,
    };
    let output = d.create_texture(&TextureDescriptor {
        label: None,
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: TextureDimension::D2,
        format: TextureFormat::Rgba8Unorm,
        usage: TextureUsages::STORAGE_BINDING | TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let output_view = output.create_view(&Default::default());
    let empty = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(0),
        entries: &[],
    });
    let group = d.create_bind_group(&BindGroupDescriptor {
        label: None,
        layout: &pipeline.get_bind_group_layout(1),
        entries: &[
            BindGroupEntry {
                binding: 0,
                resource: BindingResource::TextureView(&volume),
            },
            BindGroupEntry {
                binding: 1,
                resource: BindingResource::TextureView(&output_view),
            },
        ],
    });
    let row = COPY_BYTES_PER_ROW_ALIGNMENT;
    let buffer = d.create_buffer(&BufferDescriptor {
        label: None,
        size: u64::from(row * size.height),
        usage: BufferUsages::COPY_DST | BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = d.create_command_encoder(&Default::default());
    {
        let mut pass = encoder.begin_compute_pass(&Default::default());
        pass.set_pipeline(&pipeline);
        pass.set_bind_group(0, &empty, &[]);
        pass.set_bind_group(1, &group, &[]);
        pass.dispatch_workgroups(4, 1, 1);
    }
    encoder.copy_texture_to_buffer(
        output.as_image_copy(),
        TexelCopyBufferInfo {
            buffer: &buffer,
            layout: TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(row),
                rows_per_image: None,
            },
        },
        size,
    );
    q.submit([encoder.finish()]);
    let view = buffer.slice(..);
    let (tx, rx) = std::sync::mpsc::channel();
    view.map_async(MapMode::Read, move |r| tx.send(r).unwrap());
    d.poll(PollType::wait_indefinitely()).unwrap();
    rx.recv().unwrap().unwrap();
    let output = view.get_mapped_range().unwrap();
    for y in 0..size.height {
        for x in 0..size.width {
            let at = (y * row + x * 4) as usize;
            assert_eq!(output[at], if x < 16 { 32 } else { 224 }, "texel {x},{y}");
        }
    }
}

#[test]
fn sample_texture_asset_picker_rejects_array_and_loads_only_confirmed_r16_2d() {
    use graphon_render::shader_graph::{SgNode, SgNodeKind, SgTextureObj};
    let fixture = Fixture::new("object_2d");
    let (a, b) = ("two_d.ktx2", "array.ktx2");
    let d2 = crate::blue_noise::codec::encode_scalar_ktx2(2, 2, 0, 2, &[0; 8]).unwrap();
    let array = crate::blue_noise::codec::encode_scalar_ktx2(2, 2, 1, 2, &[0; 8]).unwrap();
    std::fs::write(fixture.path(a), d2).unwrap();
    std::fs::write(fixture.path(b), array).unwrap();
    fixture.png("neighbor.png");
    let target = Target::Asset2d { data: true };
    let mut world = World::new();
    let candidates = catalog(&world, target);
    assert!(candidates.contains(&fixture.key(a)));
    assert!(!candidates.contains(&fixture.key(b)));
    let mut panel = crate::shader_graph_panel::PanelState::default();
    panel.ensure_blank();
    let node = panel.snarl.insert_node(
        egui::Pos2::ZERO,
        SgNode::new(
            72,
            [0.; 2],
            SgNodeKind::TextureAsset2D {
                path: String::new(),
                role: SgTextureObj::MaterialData,
            },
        ),
    );
    panel.selected = vec![node.0];
    let h = Harness::new();
    let query = format!("{}/{}", fixture.name, a);
    let mut changed = false;
    choose(&h, "Выбрать Texture 2D", &query, &query, true, |ui| {
        crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
    });
    let SgNodeKind::TextureAsset2D { path, role } = &panel.snarl[node].kind else {
        unreachable!()
    };
    assert_eq!(path, &fixture.key(a));
    assert_eq!(*role, SgTextureObj::MaterialData);
    assert!(changed);
    assert!(!world.texture_registered(path));
    let errors = flush(&h.0, &mut world);
    assert!(errors.is_empty(), "{errors:?}");
    let id = world.textures_data.id_of(path).unwrap();
    assert!(world
        .textures_data
        .asset(id as usize)
        .is_material_texture_2d());
    assert!(world.textures.id_of(path).is_none());
    assert!(!world.texture_registered(&fixture.key(b)));
    assert!(!world.texture_registered(&fixture.key("neighbor.png")));
}

#[test]
fn unified_mip_editor_array_picker_assigns_only_true_ktx2_array() {
    use graphon_render::shader_graph::{SgNode, SgNodeKind, SgTextureObj};
    let fixture = Fixture::new("material_array");
    for (name, layers) in [("plain.ktx2", 0), ("one.ktx2", 1), ("two.ktx2", 2)] {
        let bytes = vec![3; 2 * 2 * 2 * layers.max(1) as usize];
        std::fs::write(
            fixture.path(name),
            crate::blue_noise::codec::encode_scalar_ktx2(2, 2, layers, 2, &bytes).unwrap(),
        )
        .unwrap();
    }
    fixture.png("plain.png");
    let mut world = World::new();
    for data in [true, false] {
        let target = Target::Asset2dArray { data };
        let candidates = catalog(&world, target);
        for (name, expected) in [
            ("plain.png", false),
            ("plain.ktx2", false),
            ("one.ktx2", true),
            ("two.ktx2", true),
        ] {
            assert_eq!(
                candidates.contains(&fixture.key(name)),
                expected,
                "{data}: {name}"
            );
            assert!(!world.texture_registered(&fixture.key(name)));
        }
        assert!(!target.accepts(Source::Typed(
            TextureFormat::R8Unorm,
            TextureViewDimension::D3
        )));
        assert!(!target.accepts(Source::Typed(
            TextureFormat::R32Uint,
            TextureViewDimension::D2Array
        )));
    }
    let mut panel = crate::shader_graph_panel::PanelState::default();
    panel.ensure_blank();
    let node = panel.snarl.insert_node(
        egui::Pos2::ZERO,
        SgNode::new(
            73,
            [0.; 2],
            SgNodeKind::TextureArrayAsset {
                path: String::new(),
                role: SgTextureObj::MaterialData,
            },
        ),
    );
    panel.selected = vec![node.0];
    let h = Harness::new();
    let query = format!("{}/one.ktx2", fixture.name);
    let mut changed = false;
    choose(
        &h,
        "Выбрать 2D-массив",
        &query,
        &query,
        true,
        |ui| {
            crate::sg_details::details_ui(ui, &mut world, &mut panel, &mut changed);
        },
    );
    let key = fixture.key("one.ktx2");
    assert!(changed);
    assert!(
        matches!(&panel.snarl[node].kind, SgNodeKind::TextureArrayAsset {path, ..} if path == &key)
    );
    assert!(!world.texture_registered(&key));
    let errors = flush(&h.0, &mut world);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(world
        .textures_data
        .graph_asset(&key)
        .is_some_and(|(texture, _)| texture.is_material_texture_2d_array()));
    assert!(world.textures.id_of(&key).is_none());
    assert!(!world.texture_registered(&fixture.key("two.ktx2")));
}

#[test]
fn sg_picker_drag_checks_target_and_loads_only_the_dropped_key() {
    use crate::content_browser::DragAsset;
    let fixture = Fixture::new("drop");
    fixture.png("selected.png");
    fixture.png("other.png");
    let key = fixture.key("selected.png");
    for (target, accept) in [(Target::Environment, false), (Target::Color, true)] {
        let mut world = World::new();
        let h = Harness::new();
        let rel = format!("{}/selected.png", fixture.name);
        let mut path = String::new();
        let mut draw = |ui: &mut egui::Ui| {
            egui::DragAndDrop::set_payload(
                ui.ctx(),
                DragAsset {
                    key: key.clone(),
                    label: "selected.png".into(),
                    rel: rel.clone(),
                    kind: AssetKind::Texture,
                },
            );
            pick_path(
                ui,
                egui::Id::new("sg_drop"),
                &world,
                &mut path,
                target,
                Options::optional("Select", "Clear"),
            );
        };
        let frame = h.frame(vec![], &mut draw);
        let pos = Harness::text(&frame, "Select").unwrap();
        h.click(pos, &mut draw);
        assert!(!texture_picker::is_open(&h.0));
        assert_eq!(path, if accept { key.as_str() } else { "" });
        assert!(!world.texture_registered(&key));
        assert_eq!(loading(&h.0, &key), accept);
        assert!(flush(&h.0, &mut world).is_empty());
        assert_eq!(world.textures.id_of(&key).is_some(), accept);
        assert!(!world.texture_registered(&fixture.key("other.png")));
        if accept {
            request_literal_texture(&h.0, &world, &key, true);
            assert!(loading(&h.0, &key));
            assert!(flush(&h.0, &mut world).is_empty());
            assert!(world.textures_data.id_of(&key).is_some());
        }
    }
}
