//! Анимация: env-клипы, сэмплер Animator, play/stop, скин-инстансы.
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

impl World {
    /// Плейбек-переключатели из env (этап 13d; вызывается только из new()).
    /// GRAPHON_ANIM=0 — весь скин в бинд-позу; GRAPHON_ANIM_CLIP=Имя —
    /// играть названный клип вместо первого (фототесты, A/B).
    pub(crate) fn apply_anim_env(&mut self) {
        if std::env::var("GRAPHON_ANIM").as_deref() == Ok("0") {
            for animator in &mut self.animators {
                animator.controller.stop_all(0.0);
            }
            return;
        }
        let Ok(name) = std::env::var("GRAPHON_ANIM_CLIP") else { return };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            match skin.clips.iter().position(|c| c.name.eq_ignore_ascii_case(name)) {
                Some(idx) => {
                    animator.controller.stop_all(0.0);
                    animator.controller.play(idx, 0.0);
                }
                None => log::warn!("GRAPHON_ANIM_CLIP «{name}»: клип не найден"),
            }
        }
    }

    /// Детерминированная поза для фототестов: время всех активных клипов = t
    /// (луп сам wrap'ит). GRAPHON_ANIM_TIME в screenshot-бине.
    pub fn seek_anim(&mut self, t: f32) {
        for animator in &mut self.animators {
            let Some(skin) = self.meshes.skin_of(animator.mesh) else { continue };
            let indices: Vec<usize> =
                animator.controller.active_clips().iter().map(|c| c.clip).collect();
            for idx in indices {
                animator.controller.set_time(idx, t);
            }
            animator.controller.update(&skin.clips, 0.0);
        }
    }

    /// Скин-объекты для панели «Анимация»: (индекс инстанса, меш).
    pub fn skinned_instances(&self) -> Vec<(usize, MeshId)> {
        self.instances
            .iter()
            .enumerate()
            .filter(|(_, o)| self.meshes.skin_of(o.instance.mesh).is_some())
            .map(|(i, o)| (i, o.instance.mesh))
            .collect()
    }

    /// Контроллер аниматора инстанса (панель «Анимация»).
    pub fn animator_mut(&mut self, instance: usize) -> Option<&mut AnimationController> {
        self.animators
            .iter_mut()
            .find(|a| a.instance == instance)
            .map(|a| &mut a.controller)
    }

    /// Панель: играть клип (прочие активные гасятся с тем же фейдом).
    pub fn play_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let others: Vec<usize> = animator
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != clip)
            .collect();
        for from in others {
            animator.controller.stop(from, fade);
        }
        animator.controller.play(clip, fade);
    }

    /// Панель: погасить клип.
    pub fn stop_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) {
            animator.controller.stop(clip, fade);
        }
    }
}
