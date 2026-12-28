use super::{dump_texture, Renderer, SceneCameraPrefs, World};
use graphon_app::{editor_settings::EditorSettings, world::GiMode};
use graphon_render::snapshot::{DirectionalGiSettings, RenderSnapshot, SsrtgiSettings};
use std::path::Path;

#[derive(Debug, serde::Deserialize)]
struct LiveControl {
    quality: Option<SsrtgiSettings>,
    temporal: Option<bool>,
    sh_divisor: Option<u32>,
}

pub(super) struct Fixture {
    first: SceneCameraPrefs,
    cut: Option<SceneCameraPrefs>,
    live: Option<LiveControl>,
    original_sh: DirectionalGiSettings,
}

impl Fixture {
    pub(super) fn configure(world: &mut World, path: &str, change: &str, raster: bool) -> Self {
        let file = std::env::var_os("GRAPHON_SETTINGS")
            .expect("pass a copy of the editor settings with the saved camera bookmarks");
        assert!(Path::new(&file).is_file(), "GRAPHON_SETTINGS must exist");
        let prefs = EditorSettings::load();
        let bookmarks = prefs.scene_bookmarks.get(path).expect("no scene bookmarks");
        let first = bookmarks[0].expect("no first editor camera bookmark");
        let cut =
            (change == "cut").then(|| bookmarks[1].expect("no second editor camera bookmark"));
        world.apply_editor_camera_prefs(&first);
        world.apply_render_prefs(&prefs.render);
        world.editor_cam_near = prefs.editor_cam.near.max(0.001);
        world.editor_cam_far = prefs.editor_cam.far.max(prefs.editor_cam.near + 0.1);
        let expected = if raster { GiMode::Off } else { GiMode::Ssrtgi };
        assert_eq!(world.gi_mode, expected, "terrain fixture GI preference");
        let live = std::env::var_os("TRANSPORT_SSRTGI_PIVOT_CONFIG").map(|path| {
            assert!(!raster, "RGB settings pivots require the SSRTGI fixture");
            assert_eq!(
                change, "static",
                "only independent static controls can share a pivot"
            );
            let yaml = std::fs::read_to_string(path).expect("SSRTGI pivot settings YAML");
            serde_yaml_ng::from_str(&yaml).expect("valid SSRTGI pivot settings")
        });
        Self {
            first,
            cut,
            live,
            original_sh: world.directional_gi,
        }
    }

    pub(super) fn has_live_controls(&self) -> bool {
        self.live.is_some()
    }

    pub(super) fn apply_controls(&self, world: &mut World, frame: u32, pivot: u32) -> bool {
        let Some(live) = &self.live else {
            return false;
        };
        if frame == pivot {
            if let Some(quality) = live.quality {
                world.ssrtgi = quality.sanitized();
            }
            if let Some(enabled) = live.temporal {
                world.gi_accum_enabled = enabled;
            }
            if let Some(divisor) = live.sh_divisor {
                assert!(matches!(divisor, 1 | 2 | 4 | 8));
                world.directional_gi.resolution_divisor = divisor;
                world.gi_mode = GiMode::DirectionalSh;
                return true;
            }
        } else if frame == pivot + 1 && live.sh_divisor.is_some() {
            world.gi_mode = GiMode::Ssrtgi;
            world.directional_gi = self.original_sh;
        }
        false
    }

    pub(super) fn pan(&self, world: &mut World, step: u32) {
        let mut pose = self.first;
        pose.yaw += 0.018 * step as f32;
        pose.pos[0] += 0.12 * step as f32;
        world.apply_editor_camera_prefs(&pose);
    }

    pub(super) fn cut(&self, world: &mut World) {
        world.apply_editor_camera_prefs(&self.cut.expect("cut requires second bookmark"));
    }

    pub(super) fn record(&self, manifest: &mut String, world: &World) {
        use std::fmt::Write as _;
        writeln!(manifest, "first_bookmark={:?}", self.first).unwrap();
        writeln!(manifest, "cut_bookmark={:?}", self.cut).unwrap();
        writeln!(manifest, "ssrtgi_pivot={:?}", self.live).unwrap();
        writeln!(manifest, "view_params={:?}", world.view_params()).unwrap();
    }
}

/// Diagnostic edits are made only to the extracted snapshot, never to project assets.
pub(super) fn world_cascade_fixture(s: &mut RenderSnapshot, change: &str, after: bool) {
    if change == "ws-sun" && after {
        let sun = s.sun.as_mut().expect("terrain sun");
        sun.dir_to_light = glam::vec3(-0.74, 0.28, -0.6).normalize();
        sun.color = glam::vec3(1.0, 0.25, 0.06);
    }
    if change == "ws-wall" {
        use graphon_render::mesh::MeshId;
        let mut wall = s
            .instances
            .iter()
            .find(|i| !i.transparent && i.skin_base == 0)
            .unwrap()
            .clone();
        wall.object_id = 0xfed0123;
        wall.mesh = MeshId::CUBE;
        wall.sectioned = false;
        wall.section = 0;
        wall.material = Default::default();
        wall.material.albedo = glam::vec3(0.9, 0.08, 0.07);
        let pos = s.camera.position
            + s.camera.inv_view.transform_vector3(glam::vec3(
                if after { 1.8 } else { 0.0 },
                0.0,
                -3.0,
            ));
        wall.model = glam::Mat4::from_scale_rotation_translation(
            glam::vec3(3.0, 2.0, 0.04),
            glam::Quat::IDENTITY,
            pos,
        );
        wall.prev_model = wall.model;
        s.instances.push(wall);
    }
}

pub(super) fn validate(s: &RenderSnapshot, directional_pivot: bool, raster: bool) {
    assert!(
        s.gi_enabled != raster
            && s.directional_gi_enabled == directional_pivot
            && !s.indirect_enabled
            && !s.probe_gi
            && s.render_scale == 1.0
            && !s.ray_backend.uses_triangles(),
        "fixture requires its selected GI mode, Proxy BVH and native render scale"
    );
}

pub(super) fn capture(
    d: &wgpu::Device,
    q: &wgpu::Queue,
    r: &Renderer,
    output: &Path,
    i: u32,
    screen: &wgpu::Texture,
    audit: bool,
) {
    let (gi, fmt, size) = r
        .readback_source("gi irradiance")
        .expect("no SSRTGI output");
    assert_eq!(fmt, wgpu::TextureFormat::Rgba16Float);
    dump_texture(d, q, &gi, &output.join(format!("{i:04}-gi")));
    if !audit {
        let (hdr, _, _) = r
            .readback_source("fogged")
            .expect("no final pre-tonemap HDR");
        dump_texture(d, q, &hdr, &output.join(format!("{i:04}-hdr")));
        let (depth, _, _) = r.readback_source("depth").expect("no scene depth");
        dump_texture(d, q, &depth, &output.join(format!("{i:04}-depth")));
        if std::env::var_os("TRANSPORT_MOTION_GUIDES").is_some() {
            for (resource, name) in [
                ("gbuffer1", "normal"),
                ("material mask", "mask"),
                ("velocity", "velocity"),
            ] {
                let (texture, _, _) = r
                    .readback_source(resource)
                    .expect("motion validation guide");
                dump_texture(d, q, &texture, &output.join(format!("{i:04}-{name}")));
            }
        }
        dump_texture(d, q, screen, &output.join(format!("{i:04}-screen")));
    }
    println!("SSRTGI_CAPTURE frame={i} size={size:?} audit={audit}");
}

pub(super) fn extents(r: &Renderer) -> ((u32, u32), (u32, u32)) {
    let (_, _, gbuffer_size) = r.readback_source("gbuffer0").expect("no G-buffer");
    let (_, _, gi_size) = r
        .readback_source("gi irradiance")
        .expect("no SSRTGI output");
    assert_eq!(gbuffer_size, (2560, 1440));
    (gbuffer_size, gi_size)
}
