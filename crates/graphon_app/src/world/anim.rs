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
                    animator.controller.play_on(0, idx, 0.0);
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
            animator.controller.seek(t);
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

    /// Контроллер базового слоя инстанса (панель «Анимация», этап 30a).
    pub fn animator_mut(&mut self, instance: usize) -> Option<&mut AnimationController> {
        let animator = self
            .animators
            .iter_mut()
            .find(|a| a.instance == instance)?;
        animator.controller.layer_mut(0).map(|l| &mut l.controller)
    }

    /// Панель: играть клип на базовом слое (прочие активные НА БАЗОВОМ
    /// слое гасятся с тем же фейдом; верхние слои не трогаются).
    pub fn play_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) else {
            return;
        };
        let Some(base) = animator.controller.layer_mut(0) else { return };
        let others: Vec<usize> = base
            .controller
            .active_clips()
            .iter()
            .map(|c| c.clip)
            .filter(|&c| c != clip)
            .collect();
        for from in others {
            base.controller.stop(from, fade);
        }
        base.controller.play(clip, fade);
    }

    /// Панель: погасить клип везде, где он играет.
    pub fn stop_clip(&mut self, instance: usize, clip: usize, fade: f32) {
        if let Some(animator) = self.animators.iter_mut().find(|a| a.instance == instance) {
            animator.controller.stop_clip_everywhere(clip, fade);
        }
    }

    /// Текущий плейбек как стартовые слои сцены (Ctrl+S, этап 30c): на
    /// каждом слое с играющими клипами — верхний по весу. Нет аниматора
    /// или ничего не играет — None (при загрузке сработает автоплей).
    pub fn animation_snapshot(&self, instance: usize) -> Option<crate::scene::GesAnim> {
        let animator = self.animators.iter().find(|a| a.instance == instance)?;
        let skin = self.meshes.skin_of(animator.mesh)?;
        let mut layers = Vec::new();
        for layer in animator.controller.layers() {
            let Some(top) = layer
                .controller
                .active_clips()
                .iter()
                .filter(|a| a.weight > 1e-4)
                .max_by(|a, b| a.weight.total_cmp(&b.weight))
            else {
                continue;
            };
            let Some(clip) = skin.clips.get(top.clip) else { continue };
            layers.push(crate::scene::GesAnimLayer {
                clip: clip.name.clone(),
                speed: top.speed,
                looping: top.looping,
                fade: 0.5,
            });
        }
        (!layers.is_empty()).then_some(crate::scene::GesAnim { layers })
    }
}
