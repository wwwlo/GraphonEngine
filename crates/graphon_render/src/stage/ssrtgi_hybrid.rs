//! SSRTGI consumer lifecycle: choose one published scene per frame, independently of
//! P0.4 explicit query clients. An acceleration page is never a scene publication.
use super::{HybridGeometry, HybridSceneState, RenderSnapshot, Renderer};
use wgpu::Device;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SsrtgiHybridPhase {
    #[default]
    Disabled,
    /// Waiting for an authoritative terrain source. The configured legacy fallback is used.
    LegacyPending,
    /// No valid geometry or pipeline for this device. The configured legacy fallback is used.
    LegacyUnavailable,
    Exact,
    Clipmap,
}

#[derive(Clone, Debug, Default)]
pub struct SsrtgiHybridStatus {
    pub phase: SsrtgiHybridPhase,
    pub source_generation: u64,
    pub terrain: bool,
    /// A matching Ambient Cube update/lookup specialization is bound.
    pub ambient_cube: bool,
    /// A compact + indirect pair is planned; actual count may be zero.
    pub ambient_update_planned: bool,
    pub borrowed_arena: bool,
    /// This subsystem patched Frame.gi_accum.y this frame (excludes ordinary camera cuts).
    pub history_reset: bool,
    pub reason: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum HistoryScene {
    #[default]
    Legacy,
    Waiting {
        scene: u64,
        generation: u64,
        proxies: u64,
    },
    Exact {
        scene: u64,
        generation: u64,
        proxies: u64,
        field: Option<[u8; 32]>,
    },
}

#[derive(Default)]
pub(super) struct Route {
    previous: Option<HistoryScene>,
    previous_ambient: bool,
    pub status: SsrtgiHybridStatus,
}

impl Route {
    fn publish(&mut self, scene: HistoryScene, mut status: SsrtgiHybridStatus) {
        status.history_reset = self
            .previous
            .map_or(scene != HistoryScene::Legacy, |old| old != scene);
        self.previous = Some(scene);
        self.status = status;
    }
    pub fn publish_ambient(&mut self, ready: bool) -> bool {
        let changed = self.previous_ambient != ready;
        self.previous_ambient = ready;
        self.status.ambient_cube = ready;
        self.status.history_reset |= changed;
        changed
    }
    pub fn abort(&mut self) {
        self.previous_ambient = false;
        self.previous = None;
        self.status = Default::default();
    }
}

pub(crate) fn requested(s: &RenderSnapshot) -> bool {
    s.ssrtgi_rgb_active()
        && s.ssrtgi.proxy_fallback
        && !s.ray_backend.uses_triangles()
        && graphon_runtime_config::Key::SsrtgiHybrid.enabled()
}

impl Renderer {
    /// Diagnostic only: a counter and a command may be copied after the GI pass.
    /// No map, wait or GPU-to-CPU feedback is part of ordinary rendering.
    pub fn ssrtgi_miss_queue_debug_buffers(&self) -> Option<(&wgpu::Buffer, &wgpu::Buffer)> {
        self.resources.ssrtgi_miss_queue.debug_buffers()
    }
    pub fn ssrtgi_miss_queue_status(
        &self,
    ) -> &crate::resources::ssrtgi_miss_queue::SsrtgiMissQueueStatus {
        &self.resources.ssrtgi_miss_queue.status
    }
    pub(super) fn prepare_ssrtgi_miss_queue(&mut self, d: &Device, s: &RenderSnapshot) {
        let r = &mut self.resources;
        let enabled = graphon_runtime_config::Key::SsrtgiMissQueue.enabled();
        let eligible = s.ssrtgi_rgb_active()
            && s.debug_view.scene_view() == crate::DebugView::Final
            && graphon_runtime_config::Key::SsrtgiAudit.text().as_ref() == "off";
        let inputs = r.ssrtgi_hybrid.ready().filter(|_| eligible).map(|p| {
            crate::resources::ssrtgi_miss_queue::Inputs {
                frame: &r.bgl_frame,
                screen: &r.bgl_gi_trace,
                compute_frame: &r.bgl_frame_compute,
                geometry: p.layout,
                cache: p.cache,
                ambient: p.ambient.is_some(),
            }
        });
        r.ssrtgi_miss_queue.prepare(
            d,
            enabled,
            inputs,
            r.rt.gi_tex.size(),
            s.ssrtgi.sanitized().rays_per_texel,
        );
    }

    pub fn ssrtgi_hybrid_status(&self) -> &SsrtgiHybridStatus {
        &self.ssrtgi_hybrid_state.status
    }

    /// QA only: capture the shared fragment result before temporal filtering or YCoCg packing.
    /// No extra allocation or copy in ordinary rendering. Use readback_source("SSRTGI fresh").
    pub fn set_ssrtgi_fresh_capture(&mut self, capture: bool) {
        self.resources.ssrtgi_hybrid.capture_requested = capture;
        if !capture {
            self.resources.ssrtgi_hybrid.capture = None;
        }
    }

    /// A frame-local consumer may borrow the already-uploaded arena. Explicit P0.4
    /// clients still get their promised immutable arena+object provenance.
    pub(super) fn prepare_hybrid_provider(
        &mut self,
        d: &Device,
        s: &RenderSnapshot,
        requested: bool,
        proxy_key: u64,
        current_frame_proxy_published: bool,
        uploads: &mut super::upload_ring::FrameUploads,
    ) -> bool {
        let terrain = self.terrain_sdf.has_sources();
        let borrowed = requested
            && current_frame_proxy_published
            && (!terrain
                || (self.terrain_sdf.status.ready
                    && self
                        .terrain_sdf
                        .current_buffer(&self.resources.gi_proxy_buffer)));
        let private = requested && !borrowed && !self.hybrid_scene.requires_exact_source();
        self.ssrtgi_provider.select_mode(if private {
            HybridGeometry::ExactTerrain
        } else {
            HybridGeometry::Disabled
        });
        // Explicit standalone contexts retain their requested geometry. Share an explicit
        // ExactTerrain arena, but never let a diagnostic ProxyReference enter production GI.
        if self.hybrid_scene.enabled() {
            self.hybrid_scene.proxy_key(s, Some(proxy_key));
            self.hybrid_scene
                .prepare(d, s, proxy_key, &self.terrain_sdf, None);
        }
        if self.ssrtgi_provider.enabled() {
            self.ssrtgi_provider.proxy_key(s, Some(proxy_key));
            self.ssrtgi_provider
                .prepare(d, s, proxy_key, &self.terrain_sdf, Some(uploads));
        }
        borrowed
    }

    pub(super) fn prepare_ssrtgi_route(
        &mut self,
        d: &Device,
        s: &RenderSnapshot,
        requested: bool,
        borrowed: bool,
        proxy_key: u64,
    ) {
        let rt = &mut self.resources;
        rt.ssrtgi_hybrid.prepare_capture(d, rt.rt.gi_tex.size());
        if !requested {
            rt.ssrtgi_hybrid.unbind();
            self.ssrtgi_hybrid_state
                .publish(HistoryScene::Legacy, Default::default());
            return;
        }
        let terrain = self.terrain_sdf.has_sources();
        let clip_wanted = terrain && graphon_runtime_config::Key::SdfClipmap.enabled();
        rt.ssrtgi_hybrid.prewarm(
            d,
            &rt.bgl_frame,
            &rt.bgl_gi_trace,
            clip_wanted,
            s.ambient_cube_active(),
        );
        let generation = if terrain {
            self.terrain_sdf.generation()
        } else {
            0
        };
        let field = terrain
            .then(|| self.terrain_sdf.prepared.as_ref().map(|p| p.field.key))
            .flatten();
        let mut status = SsrtgiHybridStatus {
            terrain,
            source_generation: generation,
            ..Default::default()
        };
        let waiting = HistoryScene::Waiting {
            scene: s.scene_serial,
            generation,
            proxies: proxy_key,
        };
        let provider = if self.hybrid_scene.requires_exact_source() {
            &self.hybrid_scene
        } else {
            &self.ssrtgi_provider
        };
        let geom = if borrowed {
            Some(&rt.gi_proxy_buffer)
        } else {
            provider.arena()
        };
        let Some(arena) = geom else {
            rt.ssrtgi_hybrid.unbind();
            status.phase = SsrtgiHybridPhase::LegacyPending;
            if let HybridSceneState::Unavailable(reason) = provider.state() {
                status.phase = SsrtgiHybridPhase::LegacyUnavailable;
                status.reason = Some(reason.clone());
            }
            self.ssrtgi_hybrid_state.publish(waiting, status);
            return;
        };
        let key = field.map_or(0, |digest| {
            u64::from_le_bytes(digest[..8].try_into().unwrap())
        });
        let cache = self.sdf_clipmap.matching(generation, field);
        match rt
            .ssrtgi_hybrid
            .bind(d, arena, cache, key, s.ambient_cube_active())
        {
            Ok((accelerated, note)) => {
                status.phase = if accelerated {
                    SsrtgiHybridPhase::Clipmap
                } else {
                    SsrtgiHybridPhase::Exact
                };
                status.borrowed_arena = borrowed;
                status.reason = note;
                self.ssrtgi_hybrid_state.publish(
                    HistoryScene::Exact {
                        scene: s.scene_serial,
                        generation,
                        proxies: proxy_key,
                        field,
                    },
                    status,
                );
            }
            Err(error) => {
                rt.ssrtgi_hybrid.unbind();
                use crate::resources::ssrtgi_hybrid::NotReady;
                match error {
                    NotReady::Compiling => {
                        status.phase = SsrtgiHybridPhase::LegacyPending;
                    }
                    NotReady::Unavailable(reason) => {
                        status.phase = SsrtgiHybridPhase::LegacyUnavailable;
                        status.reason = Some(reason);
                    }
                }
                self.ssrtgi_hybrid_state.publish(waiting, status);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_effective_ambient_routing_patches_history() {
        let mut r = Route::default();
        for (ready, reset) in [
            (false, false),
            (true, true),
            (true, false),
            (false, true),
            (false, false),
        ] {
            r.publish(HistoryScene::Legacy, Default::default());
            assert_eq!(r.publish_ambient(ready), reset);
            assert_eq!(r.status.history_reset, reset);
        }
    }
    #[test]
    fn history_uses_published_geometry_not_cache_residency() {
        let mut r = Route::default();
        let exact = HistoryScene::Exact {
            scene: 7,
            generation: 2,
            proxies: 91,
            field: Some([3; 32]),
        };
        let waiting = HistoryScene::Waiting {
            scene: 7,
            generation: 3,
            proxies: 91,
        };
        let status = |phase| SsrtgiHybridStatus {
            phase,
            ..Default::default()
        };
        for (src, phase, reset) in [
            (HistoryScene::Legacy, SsrtgiHybridPhase::Disabled, false),
            (exact, SsrtgiHybridPhase::Exact, true),
            (exact, SsrtgiHybridPhase::Clipmap, false),
            (exact, SsrtgiHybridPhase::Exact, false),
            (waiting, SsrtgiHybridPhase::LegacyPending, true),
            (waiting, SsrtgiHybridPhase::LegacyPending, false),
            (
                HistoryScene::Exact {
                    scene: 7,
                    generation: 3,
                    proxies: 91,
                    field: Some([4; 32]),
                },
                SsrtgiHybridPhase::Exact,
                true,
            ),
            (HistoryScene::Legacy, SsrtgiHybridPhase::Disabled, true),
        ] {
            r.publish(src, status(phase));
            assert_eq!(r.status.history_reset, reset);
        }
        r.abort();
        r.publish(exact, status(SsrtgiHybridPhase::Clipmap));
        assert!(
            r.status.history_reset,
            "discarded publication must not validate old radiance"
        );
    }
}
