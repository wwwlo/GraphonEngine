//! Navigation for the editor eye only. Play and authored CameraNodes never use its velocity or lens.
use super::{
    World,
    camera::{FOV_DEG, camera_dir},
};
use crate::editor_settings::{EditorCamPrefs, EditorNavigationPrefs};
use glam::Vec3;

#[derive(Default, Debug)]
pub(crate) struct EditorCameraController {
    // When zero, adoption of an old bookmark infers the orbit distance from the current view.
    pub(super) distance: f32,
    pub(super) ortho_size: f32,
    pub(super) inherited_fov: Option<f32>,
    pub(super) inherited_clip: Option<[f32; 2]>,
    pub(super) roll: f32,
    pub(super) cut: std::cell::Cell<bool>,
    velocity: Vec3,
}

impl EditorCameraController {
    pub(super) fn snapshot(&self) -> Option<EditorNavigationPrefs> {
        (self.distance > 0.0
            || self.ortho_size > 0.0
            || self.inherited_fov.is_some()
            || self.roll != 0.0)
            .then_some(EditorNavigationPrefs {
                distance: self.distance,
                ortho_half_height: self.ortho_size,
                inherited_fov: self.inherited_fov,
                inherited_clip: self.inherited_clip,
                roll: self.roll,
            })
    }
    pub(super) fn restore(&mut self, snapshot: Option<EditorNavigationPrefs>) {
        *self = Self::default();
        self.cut.set(true);
        if let Some(v) = snapshot {
            if v.distance.is_finite() {
                self.distance = v.distance.clamp(0.0, 1e6);
            }
            if v.ortho_half_height.is_finite() {
                self.ortho_size = v.ortho_half_height.clamp(0.0, 1e6);
            }
            self.inherited_fov = v
                .inherited_fov
                .filter(|f| f.is_finite() && *f > 0.0 && *f < 180.0);
            self.inherited_clip = v
                .inherited_clip
                .filter(|[n, f]| n.is_finite() && f.is_finite() && *n > 0.0 && f > n);
            if v.roll.is_finite() {
                self.roll = v.roll;
            }
        }
    }

    fn displace(&mut self, desired: Vec3, dt: f32, prefs: EditorCamPrefs) -> Vec3 {
        let dt = dt.clamp(0.0, 0.1);
        if !prefs.fly_easing {
            self.velocity = desired;
            return desired * dt;
        }
        let time = if desired.length_squared() < self.velocity.length_squared() {
            prefs.braking_time
        } else {
            prefs.acceleration_time
        }
        .clamp(0.005, 2.0);
        let old = self.velocity;
        let change = -(-dt / time).exp_m1();
        self.velocity += (desired - old) * change;
        // Exact integral of exponential convergence: independent of frame partition.
        desired * dt + (old - desired) * (time * change)
    }
}

impl World {
    pub(crate) fn stop_editor_motion(&mut self) {
        self.navigation.velocity = Vec3::ZERO;
    }
    pub(crate) fn is_editor_orthographic(&self) -> bool {
        self.navigation.ortho_size > 0.0
    }
    pub(crate) fn begin_editor_navigation(&mut self) {
        if self.playing {
            return;
        }
        // Take over the viewed camera at its actual pose rather than jumping back to the last free camera.
        if let Some(c) = self
            .view_camera
            .take()
            .and_then(|id| self.cameras.iter().find(|c| c.id == id))
        {
            let (pos, yaw, pitch, roll) = super::camera::camera_pose_decompose(c.transform);
            self.free_cam = true;
            self.free_cam_pos = pos;
            self.free_cam_yaw = yaw;
            self.free_cam_pitch = pitch;
            self.navigation.restore(None);
            self.navigation.roll = roll;
            self.navigation.inherited_fov = Some(c.fov);
            self.navigation.inherited_clip = Some([c.near, c.far]);
            if matches!(c.projection, crate::scene::CamProjection::Orthographic) {
                self.navigation.ortho_size = c.ortho_size.max(0.01);
            }
        }
        self.enable_free_camera();
        if self.navigation.distance <= 0.0 {
            self.navigation.distance = self
                .free_cam_pos
                .distance(self.camera_target)
                .clamp(0.1, 1e6);
        }
    }
    pub(super) fn editor_basis(&self) -> (Vec3, Vec3, Vec3) {
        let f = camera_dir(self.free_cam_yaw, self.free_cam_pitch);
        let r = Vec3::new(-self.free_cam_yaw.sin(), 0.0, self.free_cam_yaw.cos());
        let rotation = glam::Quat::from_axis_angle(f, self.navigation.roll);
        (f, rotation * r, rotation * r.cross(f))
    }
    pub(crate) fn fly_editor(&mut self, axes: Vec3, dt: f32, boost: bool, prefs: EditorCamPrefs) {
        let (f, r, _) = self.editor_basis();
        let desired = (r * axes.x + Vec3::Y * axes.y + f * axes.z).normalize_or_zero()
            * prefs.speed.clamp(0.05, 1000.0)
            * if boost {
                prefs.boost.clamp(1.0, 32.0)
            } else {
                1.0
            };
        self.free_cam_pos += self.navigation.displace(desired, dt, prefs);
    }
    pub(crate) fn orbit_editor(&mut self, dx: f32, dy: f32) {
        let pivot = self.free_cam_pos + self.editor_basis().0 * self.navigation.distance;
        self.rotate_camera(dx, dy);
        self.free_cam_pos = pivot - self.editor_basis().0 * self.navigation.distance;
    }
    pub(crate) fn dolly_editor(&mut self, log_scale: f32) {
        self.begin_editor_navigation();
        let old = self.navigation.distance;
        let scale = log_scale.clamp(-12.0, 12.0).exp();
        self.navigation.distance = (old * scale).clamp(0.02, 1e6);
        self.free_cam_pos += self.editor_basis().0 * (old - self.navigation.distance);
        if self.is_editor_orthographic() {
            self.navigation.ortho_size = (self.navigation.ortho_size * scale).clamp(0.01, 1e6);
        }
    }
    pub(crate) fn pan_editor_pixels(&mut self, dx: f32, dy: f32, height: f32) {
        self.begin_editor_navigation();
        let half = if self.is_editor_orthographic() {
            self.navigation.ortho_size
        } else {
            self.navigation.distance
                * (self
                    .navigation
                    .inherited_fov
                    .unwrap_or(FOV_DEG)
                    .to_radians()
                    * 0.5)
                    .tan()
        };
        let units = 2.0 * half / height.max(1.0);
        self.pan_camera(-dx * units, dy * units);
    }
    pub(crate) fn pan_editor_plane(&mut self, right: f32, up: f32) {
        let (_, r, u) = self.editor_basis();
        self.free_cam_pos += right * r + up * u;
    }
    pub(crate) fn reset_editor_focus(&mut self) {
        self.begin_editor_navigation();
        self.navigation.distance = if self.is_editor_orthographic() {
            self.navigation.ortho_size / (self.view_params().0.to_radians() * 0.5).tan()
        } else {
            self.free_cam_pos.distance(self.camera_target)
        }
        .clamp(0.1, 1e6);
        self.stop_editor_motion();
    }
    pub(crate) fn editor_lens_label(&self) -> Option<String> {
        self.navigation.inherited_fov.map(|fov| {
            format!(
                "FOV {:.1}° · крен {:.1}°",
                fov,
                self.navigation.roll.to_degrees()
            )
        })
    }
    pub(crate) fn sync_editor_clip(&mut self, near: f32, far: f32) {
        if self.editor_cam_near != near || self.editor_cam_far != far {
            self.navigation.inherited_clip = None;
            self.editor_cam_near = near;
            self.editor_cam_far = far;
            self.navigation.cut.set(true);
        }
    }
    pub(crate) fn set_editor_projection(&mut self, ortho: bool) {
        self.begin_editor_navigation();
        if ortho == self.is_editor_orthographic() {
            return;
        }
        self.navigation.cut.set(true);
        self.navigation.ortho_size = if ortho {
            (self.navigation.distance
                * (self
                    .navigation
                    .inherited_fov
                    .unwrap_or(FOV_DEG)
                    .to_radians()
                    * 0.5)
                    .tan())
            .max(0.01)
        } else {
            0.0
        };
    }
    pub(crate) fn editor_axis_view(&mut self, direction: Vec3) {
        self.begin_editor_navigation();
        let pivot = self.free_cam_pos + self.editor_basis().0 * self.navigation.distance;
        self.set_editor_projection(true);
        self.navigation.cut.set(true);
        self.navigation.roll = 0.0;
        self.free_cam_yaw = if direction.y.abs() > 0.99 {
            -std::f32::consts::FRAC_PI_2
        } else {
            direction.z.atan2(direction.x)
        };
        self.free_cam_pitch = direction.y.asin();
        self.free_cam_pos = pivot - direction * self.navigation.distance;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn world() -> World {
        World::from_scene(&crate::scene::SceneData::demo())
    }
    fn pivot(w: &World) -> Vec3 {
        w.free_cam_pos + w.editor_basis().0 * w.navigation.distance
    }
    #[test]
    fn editor_camera_orbit_pan_and_dolly_share_focus() {
        let mut w = world();
        let c = Vec3::new(1.0, 2.0, -3.0);
        w.focus_camera_on(c, 2.0);
        let d = w.navigation.distance;
        w.orbit_editor(0.74, 0.2);
        assert!(pivot(&w).abs_diff_eq(c, 2e-5));
        assert!((w.camera_position().distance(c) - d).abs() < 2e-5);
        w.dolly_editor(-0.5);
        assert!(pivot(&w).abs_diff_eq(c, 2e-5));
        let p = w.camera_position();
        w.pan_editor_pixels(18.0, 30.0, 800.0);
        assert!((pivot(&w) - c).abs_diff_eq(w.camera_position() - p, 2e-5));
        assert!(w.editor_basis().0.dot(w.camera_position() - p).abs() < 2e-5);
    }
    #[test]
    fn editor_camera_all_six_axes_projection_and_parallel_picking() {
        let mut w = world();
        w.begin_editor_navigation();
        let c = pivot(&w);
        for dir in [
            Vec3::X,
            Vec3::NEG_X,
            Vec3::Y,
            Vec3::NEG_Y,
            Vec3::Z,
            Vec3::NEG_Z,
        ] {
            w.editor_axis_view(dir);
            let (_, view, proj) = w.camera(1.6, 50.0, 0.1, 100.0);
            let ndc = (proj * view).project_point3(c);
            assert!(
                ndc.is_finite() && ndc.truncate().length() < 0.00005,
                "{dir:?} {ndc:?}"
            );
            let (o1, d1) = w.screen_ray((200.0, 190.0), (800, 500), 50.0, 0.1, 100.);
            let (o2, d2) = w.screen_ray((600.0, 330.0), (800, 500), 50.0, 0.1, 100.);
            assert!(o1.distance(o2) > 0.1 && d1.dot(d2) > 0.99999 && d1.dot(dir) > 0.99999);
            let saved = w.editor_camera_prefs();
            w.reset_camera_view();
            w.apply_editor_camera_prefs(&saved);
            assert_eq!(saved, w.editor_camera_prefs());
        }
        w.set_editor_projection(false);
        assert_eq!(w.camera(1.6, 50.0, 0.1, 100.0).2.w_axis.w, 0.0);
    }
    #[test]
    fn editor_camera_fly_normalized_and_easing_timestep_invariant() {
        let cam = EditorCamPrefs::default();
        let mut w = world();
        w.set_free_camera(Vec3::ZERO, Vec3::new(0.01, 1.0, 0.0));
        w.fly_editor(Vec3::new(1.0, 1.0, 1.0), 0.05, true, cam);
        assert!((w.camera_position().length() - cam.speed * cam.boost * 0.05).abs() < 1e-5);
        let mut c1 = EditorCameraController::default();
        let mut c2 = EditorCameraController::default();
        let smooth = EditorCamPrefs {
            fly_easing: true,
            ..cam
        };
        for v in [Vec3::X * 4.0, Vec3::ZERO] {
            let single = c1.displace(v, 0.08, smooth);
            let split = (0..8).map(|_| c2.displace(v, 0.01, smooth)).sum::<Vec3>();
            assert!(single.abs_diff_eq(split, 1e-6));
        }
    }
}
