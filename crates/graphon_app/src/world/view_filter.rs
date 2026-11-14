//! Редакторская видимость сущностей: глаз аутлайнера (для типов без
//! in-scene `enabled`), изоляция выделения (solo) и единая точка проверки
//! `visible_in_editor` для рендера/пикинга/значков.
//!
//! Семантика сознательно как у Scene Visibility в Unity: состояние живёт
//! только в редакторе (runtime-поля World, не сериализуются, сцену грязной
//! не делают), действует и в Play редактора, на standalone-сборки не влияет.
//! In-scene `enabled` (объекты) не трогаем — он сериализуется в .ges.

use super::*;

impl World {
    /// Видимость сущности в редакторе: собственный in-scene `enabled`
    /// (только у объектов) ∧ редакторское скрытие (каскад по предкам) ∧
    /// изоляция. Свет/звук/камеры/вольюмы in-scene `enabled` не имеют —
    /// для них глаз пишет только `editor_hidden`.
    pub fn visible_in_editor(&self, id: u64) -> bool {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            if !o.enabled {
                return false;
            }
        }
        if let Some(keep) = &self.isolated {
            if !keep.contains(&id) {
                return false;
            }
        }
        // Каскад: скрытый предок скрывает поддерево. Гвард от циклов —
        // глубина иерархии разумна, 64 — потолок с запасом.
        let mut cur = Some(id);
        for _ in 0..64 {
            let Some(x) = cur else { return true };
            if self.editor_hidden.contains(&x) {
                return false;
            }
            cur = self.parent_of_id(x);
        }
        true
    }

    /// Тоггл редакторской видимости (глаз аутлайнера для не-объектных типов;
    /// у объектов глаз пишет in-scene `enabled`, сюда не идёт). Сцену грязной
    /// не делает (как в Unity), undo не пишется.
    pub fn set_editor_hidden(&mut self, id: u64, hidden: bool) {
        if hidden {
            self.editor_hidden.insert(id);
        } else {
            self.editor_hidden.remove(&id);
        }
    }

    /// Родитель сущности любого типа по id (None — корень или id не найден).
    pub(crate) fn parent_of_id(&self, id: u64) -> Option<u64> {
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(if let Some(x) = self.$vec.iter().find(|x| x.id == id) {
                    return x.parent;
                })*
            };
        }
        scan!(
            instances,
            groups,
            cameras,
            lights,
            emitters,
            particles,
            decals,
            post_volumes,
            fog_volume_nodes
        );
        None
    }

    /// Все потомки сущности (по цепочкам parent всех пулов; порядок —
    /// обход в ширину). Для изоляции: keep = выделенные + их потомки.
    pub(crate) fn descendants_of(&self, id: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut queue = vec![id];
        while let Some(cur) = queue.pop() {
            macro_rules! scan {
                ($($vec:ident),*) => {
                    $(for x in &self.$vec {
                        if x.parent == Some(cur) {
                            out.push(x.id);
                            queue.push(x.id);
                        }
                    })*
                };
            }
            scan!(
                instances,
                groups,
                cameras,
                lights,
                emitters,
                particles,
                decals,
                post_volumes,
                fog_volume_nodes
            );
        }
        out
    }

    /// Включить изоляцию от опорных сущностей: видимы только они и их
    /// потомки. None — снять изоляцию. Сцену грязной не делает.
    pub fn set_isolation(&mut self, seeds: Option<&[u64]>) {
        let Some(seeds) = seeds else {
            self.isolated = None;
            return;
        };
        let mut keep: std::collections::HashSet<u64> = seeds.iter().copied().collect();
        for &s in seeds {
            for d in self.descendants_of(s) {
                keep.insert(d);
            }
        }
        self.isolated = Some(keep);
    }
}
