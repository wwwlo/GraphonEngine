//! Import UI interaction, persisted source metadata and hardware hot reload.
use super::*;

const GL_LABEL: &str = "OpenGL (+Y)";
const DX_LABEL: &str = "DirectX (−Y)";
static NEXT_NORMAL_FIXTURE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

struct NormalImportPanel {
    ctx: egui::Context,
    session: EditorSession,
    world: World,
    root: PathBuf,
    rel: String,
    docked: bool,
    scale: f32,
    time: f64,
}

impl NormalImportPanel {
    fn new(docked: bool, scale: f32, quality: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "graphon-normal-source-ui-{}-{}",
            std::process::id(),
            NEXT_NORMAL_FIXTURE.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();
        let rel = "fixture_normal.png".to_string();
        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, 8, 8);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()
                .unwrap()
                .write_image_data(&[153u8, 217, 214, 231].repeat(64))
                .unwrap();
        }
        let source = root.join(&rel);
        std::fs::write(&source, &png_bytes).unwrap();
        let settings = crate::texture_import::TextureSettings {
            preset: "normal".into(),
            resolution: "original".into(),
            quality: quality.into(),
            // Deliberately stale legacy color metadata; the normal is linear.
            srgb: Some(true),
            ..Default::default()
        };
        let asset = texture_import::apply_import_settings(&source, &rel, &settings).unwrap();
        let mut world = World::new();
        std::sync::Arc::make_mut(&mut world.textures_data).set_graph_asset(asset);
        let ctx = egui::Context::default();
        crate::editor::fonts::install(&ctx);
        let mut session = crate::editor::test_session();
        session.browser.texture_import_query = "OpenGL".into();
        Self {
            ctx,
            session,
            world,
            root,
            rel,
            docked,
            scale,
            time: 0.0,
        }
    }

    fn source(&self) -> PathBuf {
        self.root.join(&self.rel)
    }

    fn runtime(&self) -> PathBuf {
        let source = self.source();
        let uid = crate::asset_ids::read_meta(&source).unwrap().uid;
        texture_import::runtime_gtex_path(&source, uid)
    }

    fn frame(&mut self, events: Vec<egui::Event>) -> Vec<(String, Rect)> {
        self.time += 0.1;
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(
                egui::Pos2::ZERO,
                vec2(1280.0 / self.scale, 720.0 / self.scale),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        raw.viewports
            .entry(egui::ViewportId::ROOT)
            .or_default()
            .native_pixels_per_point = Some(self.scale);
        let mut full = self.ctx.run_ui(raw, |ui| {
            let mut draw = |ui: &mut egui::Ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        texture_settings_ui_in(
                            ui,
                            &mut self.world,
                            &mut self.session,
                            &self.root,
                            &self.rel,
                        );
                    });
            };
            if self.docked {
                egui::Panel::right("source_selector_dock")
                    .exact_size(240.0)
                    .show(ui, draw);
            } else {
                egui::Window::new("Параметры")
                    .default_pos(egui::pos2(16.0, 12.0))
                    .default_size(vec2(250.0, 310.0))
                    .show(ui.ctx(), &mut draw);
            }
        });
        full.textures_delta.clear();
        full.shapes
            .iter()
            .filter_map(|s| {
                let egui::epaint::Shape::Text(t) = &s.shape else {
                    return None;
                };
                let rect = Rect::from_min_size(t.pos, t.galley.size());
                s.clip_rect
                    .expand(0.5)
                    .contains_rect(rect)
                    .then(|| (t.galley.job.text.clone(), rect))
            })
            .collect()
    }

    fn labels(&mut self) -> Vec<(String, Rect)> {
        for _ in 0..4 {
            self.frame(Vec::new());
        }
        self.frame(Vec::new())
    }

    /// Small floating windows deliberately scroll the normal settings body:
    /// assert the controls are actually reachable, not merely allocated.
    fn reveal(&mut self, label: &str) -> egui::Pos2 {
        let find = |labels: &[(String, Rect)]| {
            labels
                .iter()
                .find(|(t, _)| t == label)
                .map(|(_, rect)| rect.center())
        };
        let mut labels = self.labels();
        if let Some(center) = find(&labels) {
            return center;
        }
        for direction in [-1.0, 1.0] {
            for _ in 0..4 {
                let pointer = labels
                    .iter()
                    .find(|(text, _)| text != "Параметры")
                    .expect("visible scroll-area content")
                    .1
                    .center();
                self.frame(vec![egui::Event::PointerMoved(pointer)]);
                self.frame(vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Point,
                    delta: vec2(0.0, direction * 180.0),
                    modifiers: egui::Modifiers::NONE,
                    phase: egui::TouchPhase::Move,
                }]);
                labels = self.labels();
                if let Some(center) = find(&labels) {
                    return center;
                }
            }
        }
        panic!(
            "unreachable choice {label:?} ({},{}x): {labels:?}",
            self.docked, self.scale
        );
    }

    fn click(&mut self, label: &str) {
        let center = self.reveal(label);
        self.frame(vec![egui::Event::PointerMoved(center)]);
        for pressed in [true, false] {
            self.frame(vec![egui::Event::PointerButton {
                pos: center,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
    }

    fn draft_invert_g(&self) -> bool {
        self.session.browser.tex_draft.as_ref().unwrap().1.invert_g
    }
}

impl Drop for NormalImportPanel {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

#[test]
fn normal_source_selector_visible_and_searchable_docked_floating_1x_2x() {
    for (docked, scale) in [(true, 1.0), (false, 1.0), (true, 2.0), (false, 2.0)] {
        let mut panel = NormalImportPanel::new(docked, scale, "none");
        for query in [
            "OpenGL",
            "DirectX",
            "Normal Map",
            "нормал",
            "нормаль",
            "конвенция",
            "Инвертировать G",
        ] {
            panel.session.browser.texture_import_query = query.into();
            let labels = panel.labels();
            for label in [GL_LABEL, DX_LABEL] {
                assert!(
                    labels.iter().any(|(t, _)| t == label),
                    "{docked} {scale}x query={query:?}: missing {label:?}; labels={labels:?}"
                );
            }
            assert!(!labels.iter().any(|(t, _)| t == "Инвертировать G (нормаль)"));
        }
        panel.click(DX_LABEL);
        assert!(
            panel.draft_invert_g(),
            "click changed draft {docked} {scale}x"
        );
        assert!(
            !texture_import::tex_settings_of(&panel.source()).invert_g,
            "draft is not yet persisted"
        );
        // A short window may require a scroll to the footer; the actual
        // controls still have to be present, clickable and transaction-safe.
        panel.reveal("Применить и реимпорт");
        panel.click("Отменить правки");
        assert!(!panel.draft_invert_g(), "cancel in {docked} {scale}x");
        assert!(!texture_import::tex_settings_of(&panel.source()).invert_g);

        panel.click(DX_LABEL);
        panel.click("Применить и реимпорт");
        assert!(
            texture_import::tex_settings_of(&panel.source()).invert_g,
            "apply in {docked} {scale}x"
        );
        assert!(panel.session.browser.texture_import_error.is_none());
        println!(
            "normal source UI: docked={docked} ppp={scale}, seven searches, cancel + apply passed"
        );
    }
}

#[test]
fn normal_source_selector_apply_cancel_reload_preserves_uid_and_layer() {
    let mut panel = NormalImportPanel::new(true, 1.0, "none");
    let source = panel.source();
    let initial_source = std::fs::read(&source).unwrap();
    let meta = crate::asset_ids::meta_path_of(&source);
    let initial_meta = std::fs::read(&meta).unwrap();
    let initial = crate::asset_ids::read_meta(&source).unwrap();
    let runtime = panel.runtime();
    let initial_runtime = std::fs::read(&runtime).unwrap();
    let layer = panel.world.textures_data.id_of(&panel.rel).unwrap();
    let generation = panel.world.textures_data.generation(layer as usize);
    panel.click(DX_LABEL);
    assert!(panel.draft_invert_g());
    assert_eq!(std::fs::read(&meta).unwrap(), initial_meta);
    assert_eq!(std::fs::read(&runtime).unwrap(), initial_runtime);
    panel.click("Отменить правки");
    assert!(!panel.draft_invert_g());
    assert_eq!(std::fs::read(&meta).unwrap(), initial_meta);
    assert_eq!(std::fs::read(&runtime).unwrap(), initial_runtime);
    assert_eq!(
        panel.world.textures_data.generation(layer as usize),
        generation
    );

    panel.click(DX_LABEL);
    panel.click("Применить и реимпорт");
    let reloaded = crate::asset_ids::read_meta(&source).unwrap();
    assert_eq!(reloaded.uid, initial.uid);
    let settings = texture_import::tex_settings_of(&source);
    assert!(settings.invert_g && !settings.effective_srgb());
    assert!(texture_import::tex_runtime_fresh(
        &reloaded, &settings, &runtime
    ));
    let image = crate::tex_codec::read_gtex(&runtime).unwrap();
    assert!(image.invert_g && !image.srgb);
    for mip in image.levels {
        assert!(mip.data.chunks_exact(4).all(|p| p == [153, 38, 214, 231]));
    }
    assert_eq!(panel.world.textures_data.id_of(&panel.rel), Some(layer));
    assert_ne!(
        panel.world.textures_data.generation(layer as usize),
        generation
    );
    assert_eq!(std::fs::read(&source).unwrap(), initial_source);
    assert!(panel.session.browser.texture_import_error.is_none());

    // Reopening the settings reads the persisted legacy flag, not transient UI state.
    panel.session.browser.tex_draft = None;
    panel.session.browser.texture_inspection = None;
    panel.labels();
    assert!(panel.draft_invert_g());
    panel.click(GL_LABEL);
    panel.click("Применить и реимпорт");
    assert!(!texture_import::tex_settings_of(&source).invert_g);
    assert_eq!(std::fs::read(&runtime).unwrap(), initial_runtime);
    assert_eq!(
        crate::asset_ids::read_meta(&source).unwrap().uid,
        initial.uid
    );
}

#[test]
fn normal_source_selector_only_for_editable_normal_images() {
    let mut panel = NormalImportPanel::new(true, 1.0, "none");
    let source = panel.source();
    let mut settings = texture_import::tex_settings_of(&source);
    settings.preset = "mask".into();
    assert!(crate::asset_ids::set_tex_settings(&source, &settings));
    panel.session.browser.tex_draft = None;
    panel.session.browser.texture_inspection = None;
    let labels = panel.labels();
    assert!(!labels.iter().any(|(t, _)| t == GL_LABEL || t == DX_LABEL));
    // A direct KTX2 stays a raw native image, with no conversion control.
    panel.rel = "native_normal.ktx2".into();
    let raw = crate::blue_noise::codec::encode_scalar_ktx2(4, 4, 0, 1, &[42; 16]).unwrap();
    std::fs::write(panel.source(), &raw).unwrap();
    let labels = panel.labels();
    assert!(
        labels.iter().any(|(t, _)| t.contains(GL_LABEL)),
        "read-only +Y advice: {labels:?}"
    );
    assert!(!labels
        .iter()
        .any(|(t, _)| t == DX_LABEL || t == "Применить и реимпорт"));
    assert_eq!(std::fs::read(panel.source()).unwrap(), raw);
    assert!(!crate::asset_ids::meta_path_of(&panel.source()).exists());
}

#[test]
#[ignore = "requires hardware Vulkan with BC texture support"]
fn normal_source_selector_hot_reimport_vulkan() {
    use graphon_render::resources::{FrameResources, TextureRole};
    use graphon_render::textures::TextureLibrary;
    use wgpu::*;

    let mut instance = InstanceDescriptor::new_without_display_handle();
    instance.backends = Backends::VULKAN;
    let instance = Instance::new(instance);
    let adapter = pollster::block_on(instance.request_adapter(&RequestAdapterOptions {
        power_preference: PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .unwrap();
    assert_ne!(adapter.get_info().device_type, DeviceType::Cpu);
    let (device, queue) = pollster::block_on(adapter.request_device(&DeviceDescriptor {
        required_features: Features::TEXTURE_COMPRESSION_BC,
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .unwrap();

    // Actual resident resource, sampled with the same semantic normal
    // decoder as the renderer. Read all four cooked mip levels.
    let read = |res: &FrameResources, layer: u32, format: TextureFormat| -> Vec<[f32; 4]> {
        let loc = res
            .native_texture_location(TextureRole::Data, layer)
            .unwrap();
        assert_eq!(loc.format, format);
        assert_eq!(loc.mip_count, 4);
        let shader = format!(
            r#"
{}
@group(0) @binding(0) var tex:texture_2d_array<f32>;
@group(0) @binding(1) var<storage,read_write> normals:array<vec4f,4>;
@compute @workgroup_size(1) fn normal_probe() {{
for (var m=0i; m<4i; m+=1i) {{
    let raw=textureLoad(tex,vec2i(0),{layer},m);
    normals[m]=vec4f(graphon_tangent_decode(raw.rgb,{bc5}),raw.a);
}}
}}
"#,
            include_str!("../../../../shaders/alpha_hash.wgsl"),
            layer = loc.layer,
            bc5 = format == TextureFormat::Bc5RgUnorm
        );
        let module = device.create_shader_module(ShaderModuleDescriptor {
            label: Some("normal source UI readback"),
            source: ShaderSource::Wgsl(shader.into()),
        });
        let pipeline = device.create_compute_pipeline(&ComputePipelineDescriptor {
            label: None,
            layout: None,
            module: &module,
            entry_point: Some("normal_probe"),
            compilation_options: Default::default(),
            cache: None,
        });
        let buffer = |usage| {
            device.create_buffer(&BufferDescriptor {
                label: None,
                size: 64,
                usage,
                mapped_at_creation: false,
            })
        };
        let output = buffer(BufferUsages::STORAGE | BufferUsages::COPY_SRC);
        let readback = buffer(BufferUsages::COPY_DST | BufferUsages::MAP_READ);
        let bind = device.create_bind_group(&BindGroupDescriptor {
            label: None,
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                BindGroupEntry {
                    binding: 0,
                    resource: BindingResource::TextureView(
                        res.native_texture_pool_view(loc.pool).unwrap(),
                    ),
                },
                BindGroupEntry {
                    binding: 1,
                    resource: output.as_entire_binding(),
                },
            ],
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        {
            let mut pass = encoder.begin_compute_pass(&Default::default());
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.dispatch_workgroups(1, 1, 1);
        }
        encoder.copy_buffer_to_buffer(&output, 0, &readback, 0, 64);
        queue.submit([encoder.finish()]);
        let slice = readback.slice(..);
        slice.map_async(MapMode::Read, |r| r.unwrap());
        device.poll(PollType::wait_indefinitely()).unwrap();
        let mapped = slice.get_mapped_range().unwrap();
        mapped
            .chunks_exact(16)
            .map(|row| {
                std::array::from_fn(|i| {
                    f32::from_le_bytes(row[i * 4..i * 4 + 4].try_into().unwrap())
                })
            })
            .collect()
    };

    for (quality, format) in [
        ("normal", TextureFormat::Bc5RgUnorm),
        ("none", TextureFormat::Rgba8Unorm),
    ] {
        let mut panel = NormalImportPanel::new(true, 1.0, quality);
        let normal = panel
            .world
            .textures_data
            .graph_asset(&panel.rel)
            .unwrap()
            .0
            .clone();
        panel.world.textures = std::sync::Arc::new(TextureLibrary::with_white_layer());
        let mut data = TextureLibrary::with_white_layer();
        data.set_graph_asset(normal);
        panel.world.textures_data = std::sync::Arc::new(data);
        let layer = panel.world.textures_data.id_of(&panel.rel).unwrap();
        let generation = panel.world.textures_data.generation(layer as usize);
        let mut res = FrameResources::new(
            &device,
            TextureFormat::Bgra8UnormSrgb,
            (32, 32),
            (32, 32),
            Default::default(),
        );
        res.ensure_textures(
            &device,
            &queue,
            &panel.world.textures,
            &panel.world.textures_data,
        );
        assert!(res
            .checked_texture_descriptor(TextureRole::Data, layer, generation)
            .is_some());
        let gl = read(&res, layer, format);
        panel.click(DX_LABEL);
        panel.click("Применить и реимпорт");
        let dx_generation = panel.world.textures_data.generation(layer as usize);
        assert_ne!(dx_generation, generation);
        res.upload_texture_layers_subset(
            &device,
            &queue,
            &panel.world.textures,
            &panel.world.textures_data,
            &[],
            &[layer as usize],
        );
        assert!(res
            .checked_texture_descriptor(TextureRole::Data, layer, generation)
            .is_none());
        assert!(res
            .checked_texture_descriptor(TextureRole::Data, layer, dx_generation)
            .is_some());
        let dx = read(&res, layer, format);
        for (a, b) in gl.iter().zip(&dx) {
            assert!(
                a[1] > 0.68 && b[1] < -0.68,
                "GL/DX signed sample {a:?} {b:?}"
            );
            assert!(
                (a[1] + b[1]).abs() < 0.02
                    && (a[0] - b[0]).abs() < 0.02
                    && (a[2] - b[2]).abs() < 0.02
            );
            assert!(a.iter().chain(b).all(|x| x.is_finite()));
        }
        panel.click(GL_LABEL);
        panel.click("Применить и реимпорт");
        res.upload_texture_layers_subset(
            &device,
            &queue,
            &panel.world.textures,
            &panel.world.textures_data,
            &[],
            &[layer as usize],
        );
        assert!(res
            .checked_texture_descriptor(TextureRole::Data, layer, dx_generation)
            .is_none());
        assert_eq!(
            read(&res, layer, format),
            gl,
            "conversion applied to original source only"
        );
        println!("{:?}: format={format:?} id={layer} generation {generation}→{dx_generation}→{} 4 mips GL={gl:?} DX={dx:?}",
            adapter.get_info(),panel.world.textures_data.generation(layer as usize));
    }
}

#[path = "normal_bc_gpu_tests.rs"]
mod bc_scalar_gpu;
