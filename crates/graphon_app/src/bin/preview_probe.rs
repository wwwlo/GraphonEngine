//! Зонд 3D-превью Content Browser (этап 9c): рендер [`Renderer::render_preview`]
//! для процедурного куба и тестового кристалла в PNG — визуальная проверка
//! пайплайна превью без окна:
//! `cargo run -p graphon_app --bin preview_probe`.

use graphon_app::gltf::load_gltf_mesh;
use graphon_render::mesh::{MeshId, MeshLibrary};
use graphon_render::Renderer;

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        ..Default::default()
    }))
    .expect("нет GPU-адаптера");
    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("preview probe device"),
        // Лимиты — desktop_limits() (5-MRT GBuffer + текстуры композита).
        required_limits: graphon_gfx::desktop_limits(&adapter),
        ..Default::default()
    }))
    .expect("нет устройства");

    // Библиотека как в мире: процедурные + кристалл из ассетов.
    let mut library = MeshLibrary::procedural();
    let crystal = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join("assets/meshes/crystal.gltf");
    let crystal_id = if crystal.exists() {
        let (cpu, _surfaces, _morphs) =
            load_gltf_mesh(crystal.to_str().unwrap(), Some("Crystal")).expect("кристалл");
        library.push("file:assets/meshes/crystal.gltf#Crystal".into(), cpu)
    } else {
        log::warn!("кристалла нет — только процедурные");
        MeshId(0)
    };

    let mut renderer = Renderer::new(
        &device,
        wgpu::TextureFormat::Bgra8UnormSrgb,
        (128, 128),
        1.0,
    );
    for (id, name) in [(MeshId::CUBE, "cube"), (crystal_id, "crystal")] {
        let rgba = renderer
            .render_preview(&device, &queue, &library, id)
            .unwrap_or_else(|| panic!("превью {name}: нет результата"));
        // Кадр не пустой: есть пиксели, отличные от фона очистки (0.13..0.16).
        let varied = rgba
            .chunks_exact(4)
            .filter(|p| p[0] > 60 || p[0] < 25)
            .count();
        assert!(
            varied > 200,
            "превью {name}: похоже на пустой фон ({varied} px)"
        );
        save_png(&format!("artifacts/preview_{name}.png"), &rgba, 128, 128);
        log::info!("превью {name}: ок, {varied} px не-фона");
    }
}

/// RGBA8 → PNG (без BGRA: цель превью — Rgba8UnormSrgb).
fn save_png(path: &str, rgba: &[u8], w: u32, h: u32) {
    if let Some(dir) = std::path::Path::new(path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let file = std::fs::File::create(path).expect("создать файл");
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header()
        .expect("png header")
        .write_image_data(rgba)
        .expect("png данные");
}
