//! End-to-end linear HDR checks. Uses the actual renderer, not a second WGSL kernel.
//! Run FOG_PHYSICAL_QA=1 fog_bands_smoke in an isolated project.
use super::{FAR, FOV_DEG, HEIGHT, NEAR, WIDTH};
use glam::{Mat4, Vec3};
use graphon_app::world::World;
use graphon_render::{
    snapshot::{
        DirectionalSnapshot, FogNoiseMode, FogSkyMode, LightSnapshot, SkyEnvSnapshot, SkySource,
        SpotSnapshot,
    },
    RenderSnapshot, Renderer,
};
use std::{path::Path, sync::mpsc};
const SPAN: f32 = 32.;
const DENSITY: f32 = 0.045;
const ORTHO_HEIGHT: f32 = 8.;

struct Probe<'a> {
    device: &'a wgpu::Device,
    queue: &'a wgpu::Queue,
    renderer: &'a mut Renderer,
    target: &'a wgpu::TextureView,
    out: &'a Path,
}
impl Probe<'_> {
    fn frame(
        &mut self,
        world: &World,
        ortho: bool,
        configure: &impl Fn(&mut RenderSnapshot),
    ) -> Vec<f32> {
        let aspect = WIDTH as f32 / HEIGHT as f32;
        let mut s = world.extract(aspect, FOV_DEG, NEAR, FAR);
        if ortho {
            let b = ORTHO_HEIGHT * 0.5;
            s.camera.proj = Mat4::orthographic_rh(-b * aspect, b * aspect, -b, b, NEAR, FAR);
            s.camera.view_proj = s.camera.proj * s.camera.view;
            s.camera.inv_view_proj = s.camera.view_proj.inverse();
        }
        s.reset_history = true;
        s.fog_enabled = true;
        s.local_fog_enabled = false;
        s.fog.density = DENSITY;
        s.fog.max_distance = SPAN;
        s.fog.height_falloff = 0.;
        s.fog.noise_strength = 0.;
        s.fog.bands.clear();
        s.fog.tint = Vec3::ZERO;
        s.fog.sky_mode = FogSkyMode::Full;
        s.fog.temporal_alpha = 1.;
        s.fog.spatial_filter = false;
        s.fog.wind = [0.; 2];
        s.fog.anisotropy = 0.;
        s.sky_source = SkySource::Hdri(Some(SkyEnvSnapshot {
            key: 43_321,
            width: 2,
            height: 1,
            rgba_f16: std::sync::Arc::new([0, 60].repeat(8)),
        }));
        s.sky_env_intensity = 1.;
        s.sun = None;
        s.lights.clear();
        s.ambient_sky = Vec3::splat(0.5);
        s.ambient_ground = Vec3::splat(0.5);
        s.post.godrays_strength = 1.;
        configure(&mut s);
        let cb = self.renderer.render(
            self.device,
            self.queue,
            &s,
            self.target,
            (WIDTH, HEIGHT),
            false,
        );
        self.queue.submit([cb]);
        let raw = self.read_target("fogged", wgpu::TextureFormat::Rgba16Float);
        let red: Vec<_> = raw
            .chunks_exact(8)
            .map(|p| half::f16::from_le_bytes([p[0], p[1]]).to_f32())
            .collect();
        assert!(raw
            .chunks_exact(2)
            .all(|p| half::f16::from_le_bytes([p[0], p[1]]).is_finite()));
        red
    }
    fn read_target(&self, name: &str, format: wgpu::TextureFormat) -> Vec<u8> {
        let (tex, fmt, size) = self
            .renderer
            .readback_source(name)
            .expect("named render target");
        assert_eq!((fmt, size), (format, (WIDTH, HEIGHT)));
        let pitch = WIDTH * fmt.block_copy_size(None).unwrap();
        assert_eq!(pitch % 256, 0);
        let buf = self.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("fog HDR acceptance"),
            size: (pitch * HEIGHT) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut en = self.device.create_command_encoder(&Default::default());
        let mut src = tex.as_image_copy();
        if format == wgpu::TextureFormat::Depth32Float {
            src.aspect = wgpu::TextureAspect::DepthOnly;
        }
        en.copy_texture_to_buffer(
            src,
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(pitch),
                    rows_per_image: None,
                },
            },
            tex.size(),
        );
        self.queue.submit([en.finish()]);
        let (tx, rx) = mpsc::channel();
        buf.slice(..)
            .map_async(wgpu::MapMode::Read, move |r| tx.send(r).unwrap());
        self.device
            .poll(wgpu::PollType::wait_indefinitely())
            .unwrap();
        rx.recv().unwrap().unwrap();
        let data = buf.slice(..).get_mapped_range().unwrap().to_vec();
        buf.unmap();
        data
    }
    fn beer(&mut self, w: &World, ortho: bool) {
        self.frame(w, ortho, &|s| s.fog_enabled = false);
        let clear = self.frame(w, ortho, &|s| s.fog_enabled = false);
        let fog = self.frame(w, ortho, &|_| {});
        let depth = self.read_target("depth", wgpu::TextureFormat::Depth32Float);
        let mut all = vec![];
        let mut sky = 0;
        let mut geometry = 0;
        let mut grazing = 0;
        for y in (4..HEIGHT - 4).step_by(5) {
            for x in (4..WIDTH - 4).step_by(5) {
                let i = (y * WIDTH + x) as usize;
                let raw = clear[i];
                if raw < 0.035 {
                    continue;
                }
                let d = f32::from_le_bytes(depth[i * 4..i * 4 + 4].try_into().unwrap());
                let z = if ortho {
                    NEAR + d * (FAR - NEAR)
                } else {
                    NEAR * FAR / (FAR - d * (FAR - NEAR))
                };
                if d >= 1. {
                    sky += 1
                } else if z < SPAN {
                    geometry += 1
                }
                let uvx = (x as f32 + 0.5) / WIDTH as f32 * 2. - 1.;
                let uvy = 1. - (y as f32 + 0.5) / HEIGHT as f32 * 2.;
                let tan = (0.5 * FOV_DEG.to_radians()).tan();
                let len = if ortho {
                    1.
                } else {
                    Vec3::new(uvx * WIDTH as f32 / HEIGHT as f32 * tan, uvy * tan, -1.).length()
                };
                if len > 1.23 {
                    grazing += 1;
                }
                let t = (-(z.min(SPAN) - NEAR) * len * DENSITY).exp();
                all.push((fog[i] / raw - t).abs());
            }
        }
        all.sort_by(f32::total_cmp);
        let p99 = all[all.len() * 99 / 100];
        println!("Beer-Lambert ortho={ortho} n={} opaque_partial={geometry} sky={sky} grazing={grazing} |dT| p99={p99:.6} max={:.6}",all.len(),all.last().unwrap());
        assert!(sky > 100 && geometry > 100 && (ortho || grazing > 100) && p99 < 0.012);
    }
    fn near_layers(&mut self, w: &mut World) {
        use graphon_render::snapshot::{FogBandKind, FogBandSnapshot};
        let eye = Vec3::new(100., 50., 50.);
        let look = Vec3::new(0., -1., -0.005).normalize();
        w.set_free_camera(eye, eye + look);
        let clear = center(&self.frame(w, true, &|s| s.fog_enabled = false));
        let expected = (-(2.0_f32 * 0.25 * std::f32::consts::PI.sqrt()) / look.y.abs()).exp();
        let mut worst = 0_f32;
        for d in [1.05, 1.20, 1.35, 1.50, 1.65, 1.80] {
            let frame = self.frame(w, true, &|s| {
                s.fog.max_distance = FAR;
                s.fog.density = 0.;
                s.fog.bands = vec![FogBandSnapshot {
                    kind: FogBandKind::Layer,
                    density: 2.,
                    level: eye.y + d * look.y,
                    softness: 0.25,
                }];
            });
            let trans = center(&frame) / clear;
            worst = worst.max((trans - expected).abs());
            println!("near thin Gaussian z={d:.2}m GPU T={trans:.6}, analytic T={expected:.6}");
        }
        assert!(worst < 0.08, "near-layer worst T error {worst}");
    }

    fn wind_history(&mut self, w: &World) {
        for speed in [0., 200.] {
            let frame = |p: &mut Self, t: f32, dismiss: bool| {
                p.frame(w, true, &|s| {
                    s.time_s = t;
                    s.reset_history = dismiss;
                    s.fog.noise_mode = FogNoiseMode::Volume3d;
                    s.fog.noise_scale = 0.32;
                    s.fog.noise_strength = 1.;
                    s.fog.wind = [speed, 0.];
                    s.fog.temporal_alpha = 0.005;
                })
            };
            for i in 0..5 {
                frame(self, 1. + i as f32 / 60., i == 0);
            }
            frame(self, 1. + 5. / 60., true);
            // Re-arm the history key after explicit reset and establish a known field.
            frame(self, 1. + 5. / 60., false);
            let prev = frame(self, 1. + 5. / 60., false);
            let current = frame(self, 1. + 6. / 60., false);
            let fresh = frame(self, 1. + 6. / 60., true);
            let delta = |a: &[f32], b: &[f32]| {
                a.iter()
                    .zip(b)
                    .map(|(x, y)| (x - y).abs() as f64)
                    .sum::<f64>()
                    / a.len() as f64
            };
            let motion = delta(&prev, &fresh);
            let lag = delta(&current, &fresh);
            println!("3D wind speed={speed}m/s, 60Hz: fresh frame delta={motion:.7}; EMA vs fresh={lag:.7}");
            if speed == 0. {
                assert!(lag < 0.0005)
            } else {
                assert!(
                    motion > 0.004 && lag < motion * 0.2,
                    "advected noise trails the previous world field"
                )
            }
        }
    }

    fn far_baked_layer(&mut self, w: &mut World, eye: Vec3) {
        use graphon_render::snapshot::{FogFieldFormat, FogFieldSnapshot, FogMediumSnapshot};
        w.set_free_camera(eye, eye + Vec3::NEG_Z);
        let clear = center(&self.frame(w, true, &|s| s.fog_enabled = false));
        for nz in [64_u32, 128, 512] {
            let mut bytes = vec![0u8; 4 * nz as usize];
            let center_row = nz as usize / 2 * 4;
            bytes[center_row..center_row + 4].fill(255);
            let field = FogFieldSnapshot {
                uid: 904_312,
                revision: nz as u64,
                format: FogFieldFormat::R8Unorm,
                size: [2, 2, nz],
                scale: 1.,
                data: bytes.into(),
            };
            // One nonzero voxel inside a 40 m box, centered approximately 100 m
            // down a 128 m view. Its trilinear tent integrates to one voxel pitch.
            let expected = (-4.0_f32 * 40. / nz as f32).exp();
            let mut worst = 0_f32;
            for i in 0..9 {
                let frame = self.frame(w, true, &|s| {
                    let center = eye + Vec3::NEG_Z * (100. + i as f32 * 0.4);
                    let transform =
                        Mat4::from_translation(center) * Mat4::from_scale(Vec3::new(30., 30., 40.));
                    s.fog.max_distance = FAR;
                    s.fog_enabled = false;
                    s.local_fog_enabled = true;
                    s.fog_media = vec![FogMediumSnapshot {
                        id: 904_313,
                        world_to_uvw: Mat4::from_translation(Vec3::splat(0.5))
                            * transform.inverse(),
                        tint: Vec3::ZERO,
                        density: 4.,
                        edge: 0.,
                        noise_strength: 0.,
                        field: Some(field.clone()),
                    }];
                });
                let trans = center(&frame) / clear;
                worst = worst.max((trans - expected).abs());
                println!("far one-voxel layer nz={nz} phase={i}/8 HDR T={trans:.6}, analytic T={expected:.6}");
            }
            // A 512-wide field exceeds both the old and new bounded sampling rate.
            // Record its error without implying support for unresolved detail.
            println!("far layer nz={nz}, worst absolute transmittance error {worst:.6}");
            if nz <= 128 {
                assert!(worst < 0.042, "resolved far layer error {worst}");
            }
        }
    }

    fn directional(&mut self, w: &World) {
        let run = |probe: &mut Self, g: f32, sign: f32, on: bool| {
            let rgb = probe.frame(w, true, &|s| {
                s.fog.tint = Vec3::ONE;
                s.fog.anisotropy = g;
                s.ambient_sky = Vec3::ZERO;
                s.ambient_ground = Vec3::ZERO;
                s.sky_source = SkySource::Hdri(None);
                if on {
                    s.sun = Some(DirectionalSnapshot {
                        dir_to_light: Vec3::NEG_Z * sign,
                        color: Vec3::ONE,
                        intensity: 1.,
                        sun_size: 0.,
                    });
                }
            });
            center(&rgb)
        };
        let empty = run(self, 0., 1., false);
        let factor = 1. - (-DENSITY * (SPAN - NEAR)).exp();
        for g in [-0.6_f32, 0., 0.6] {
            for mu in [-1_f32, 1.] {
                let value = run(self, g, mu, true) - empty;
                let phase = (1. - g * g)
                    / (4. * std::f32::consts::PI * (1. + g * g - 2. * g * mu).powf(1.5));
                let expected = factor * phase;
                println!("HG directional g={g} mu={mu} HDR={value:.6} analytical={expected:.6} blank={empty:.6}");
                assert!(
                    (value - expected).abs() < 0.0015 + 0.02 * expected,
                    "actual fog directional source"
                );
            }
        }
    }
    // The surface, local fog and editor gizmo must agree about the same spot axis.
    fn surface_spot(&mut self, w: &mut World) {
        let center_xz = Vec3::new(0., 0., 4.);
        let eye = center_xz + Vec3::Y * 4.;
        w.set_free_camera(eye, center_xz - Vec3::Z * 0.02);
        let sample = |probe: &mut Self, dir: Option<Vec3>| {
            center(&probe.frame(w, true, &|s| {
                s.fog_enabled = false;
                s.sky_source = SkySource::Hdri(None);
                s.ambient_sky = Vec3::ZERO;
                s.ambient_ground = Vec3::ZERO;
                s.lights = vec![LightSnapshot {
                    id: 102,
                    position: eye,
                    contact: [0.; 2],
                    color: Vec3::splat(35.),
                    radius: 25.,
                    cast_shadows: false,
                    spot: dir.map(|dir| SpotSnapshot {
                        dir,
                        angle_deg: 60.,
                        softness: 0.1,
                    }),
                }];
            }))
        };
        let point = sample(self, None);
        let toward = sample(self, Some(Vec3::NEG_Y));
        let away = sample(self, Some(Vec3::Y));
        println!("PBR floor HDR point={point:.7}, spot toward/away {toward:.7}/{away:.7}");
        assert!(point > 0.005 && (toward - point).abs() <= 0.02 * point && away < 0.05 * point);
    }
    fn local_lights(&mut self, w: &World, eye: Vec3) {
        let run = |probe: &mut Self, g: f32, spot: Option<Vec3>| {
            let rgb = probe.frame(w, true, &|s| {
                s.fog.tint = Vec3::ONE;
                s.fog.anisotropy = g;
                s.ambient_sky = Vec3::ZERO;
                s.ambient_ground = Vec3::ZERO;
                s.sky_source = SkySource::Hdri(None);
                // Beyond the end of the fog, almost along every central test ray.
                s.lights = vec![LightSnapshot {
                    id: 101,
                    position: eye + Vec3::NEG_Z * 38.,
                    contact: [0.; 2],
                    color: Vec3::splat(300.),
                    radius: 100.,
                    cast_shadows: false,
                    spot: spot.map(|dir| SpotSnapshot {
                        dir,
                        angle_deg: 60.,
                        softness: 0.1,
                    }),
                }];
            });
            center(&rgb)
        };
        let p = run(self, 0.6, None);
        let isotropic = run(self, 0., None);
        let forward = run(self, 0.6, Some(Vec3::Z));
        let away = run(self, 0.6, Some(Vec3::NEG_Z));
        println!(
            "point HDR g=.6 / g=0 {p:.7}/{isotropic:.7}, spot toward/away {forward:.7}/{away:.7}"
        );
        assert!(
            p > isotropic * 8.
                && isotropic > 0.0001
                && (p - forward).abs() < p * 0.015
                && away < p * 0.01
        );
    }
    fn noise(&mut self, w: &mut World, eye: Vec3) {
        let shot = |p: &mut Self, w: &World, strength: f32, local: bool, mode: FogNoiseMode| {
            let settings = |s: &mut RenderSnapshot| {
                s.fog.noise_strength = strength;
                s.fog.noise_scale = 0.32;
                s.fog.noise_mode = mode;
                s.fog_noise = None;
                if local {
                    use graphon_render::snapshot::FogMediumSnapshot;
                    s.fog_enabled = false;
                    s.local_fog_enabled = true;
                    let transform = Mat4::from_translation(eye + Vec3::NEG_Z * 12.)
                        * Mat4::from_scale(Vec3::new(60., 60., 20.));
                    s.fog_media = vec![FogMediumSnapshot {
                        id: 102,
                        world_to_uvw: Mat4::from_translation(Vec3::splat(0.5))
                            * transform.inverse(),
                        tint: Vec3::ZERO,
                        density: DENSITY,
                        edge: 0.,
                        noise_strength: strength,
                        field: None,
                    }];
                }
            };
            p.frame(w, true, &settings);
            p.frame(w, true, &settings)
        };
        for local in [false, true] {
            let offset = 128;
            w.set_free_camera(eye, eye + Vec3::NEG_Z);
            let off = shot(self, w, 0., local, FogNoiseMode::Auto);
            let zero = shot(self, w, 0., local, FogNoiseMode::Volume3d);
            let a = shot(self, w, 1., local, FogNoiseMode::Volume3d);
            let b_eye = eye + Vec3::Y * ORTHO_HEIGHT * (offset as f32 / HEIGHT as f32);
            w.set_free_camera(b_eye, b_eye + Vec3::NEG_Z);
            let b = shot(self, w, 1., local, FogNoiseMode::Volume3d);
            let mut same = 0.;
            let mut unaligned = 0.;
            let mut differ = 0.;
            let mut delta_off = 0_f32;
            let mut n = 0.;
            for y in (80..HEIGHT - offset - 80).step_by(4) {
                for x in (80..WIDTH - 80).step_by(4) {
                    let i = (y * WIDTH + x) as usize;
                    let j = i + (offset * WIDTH) as usize;
                    same += (a[i] - b[j]).abs();
                    unaligned += (a[i] - b[i]).abs();
                    differ += (a[i] - off[i]).abs();
                    delta_off = delta_off.max((off[i] - zero[i]).abs());
                    n += 1.;
                }
            }
            println!("3D noise local={local} HDR zero_strength_max={delta_off:.6}, enabled_delta={:.6}, Y_variation={:.6}, same_world_alignment={:.6}",differ/n,unaligned/n,same/n);
            assert!(
                delta_off <= 0.0005
                    && differ / n > 0.01
                    && unaligned / n > 0.002
                    && same < unaligned * 0.18
            );
            let pixels: Vec<_> = a
                .iter()
                .flat_map(|v| {
                    let v = (v.clamp(0., 1.) * 255.) as u8;
                    [v, v, v, 255]
                })
                .collect();
            super::write_png(
                &self.out.join(if local {
                    "3d-local-linear.png"
                } else {
                    "3d-global-linear.png"
                }),
                &pixels,
            );
        }
    }
}
fn center(red: &[f32]) -> f32 {
    let mut sum = 0.;
    let mut n = 0.;
    for y in HEIGHT / 2 - 8..HEIGHT / 2 + 8 {
        for x in WIDTH / 2 - 8..WIDTH / 2 + 8 {
            sum += red[(y * WIDTH + x) as usize];
            n += 1.;
        }
    }
    sum / n
}
pub(super) fn run(
    world: &mut World,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    renderer: &mut Renderer,
    target: &wgpu::TextureView,
    out: &Path,
) {
    let mut p = Probe {
        device,
        queue,
        renderer,
        target,
        out,
    };
    p.beer(world, false);
    p.beer(world, true);
    p.near_layers(world);
    p.surface_spot(world);
    let eye = Vec3::new(0., 50., 50.);
    world.set_free_camera(eye, eye + Vec3::NEG_Z);
    p.directional(world);
    p.local_lights(world, eye);
    p.noise(world, eye);
    p.wind_history(world);
    p.far_baked_layer(world, eye);
}
