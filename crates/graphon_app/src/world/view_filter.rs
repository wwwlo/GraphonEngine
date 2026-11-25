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
        // Каскад: скрытый предок скрывает поддерево. Обход с visited-вектором
        // (v2: кап 64 снят; данные-цикл прекращает подъём — трактуется
        // как видимый).
        let mut cur = Some(id);
        let mut seen: Vec<u64> = Vec::new();
        while let Some(x) = cur {
            if self.editor_hidden.contains(&x) {
                return false;
            }
            if seen.contains(&x) {
                return true; // цикл в данных: выше предков нет
            }
            seen.push(x);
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
            fog_volume_nodes,
            reflection_probe_nodes
        );
        None
    }

    /// Существует ли сущность с таким id (любой из 9 пулов).
    pub(crate) fn entity_exists(&self, id: u64) -> bool {
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(if self.$vec.iter().any(|x| x.id == id) {
                    return true;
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
            fog_volume_nodes,
            reflection_probe_nodes
        );
        false
    }

    /// Общее число сущностей всех 9 пулов (кап для обходов иерархии).
    pub(crate) fn total_entities(&self) -> usize {
        self.instances.len()
            + self.groups.len()
            + self.cameras.len()
            + self.lights.len()
            + self.emitters.len()
            + self.particles.len()
            + self.decals.len()
            + self.post_volumes.len()
            + self.fog_volume_nodes.len()
            + self.reflection_probe_nodes.len()
    }

    /// Явный порядок детей родителя (None — корни) с фильтром (v2): записи
    /// child_order, живые по фактическому родству, затем остальные дети в
    /// порядке пулов. Полный снимок для реордера/undo.
    pub(crate) fn resolved_child_order(&self, parent: Option<u64>) -> Vec<u64> {
        let mut actual: Vec<u64> = Vec::new();
        macro_rules! scan {
            ($($vec:ident),*) => {
                $(for x in &self.$vec {
                    if x.parent == parent {
                        actual.push(x.id);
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
            fog_volume_nodes,
            reflection_probe_nodes
        );
        let explicit: &[u64] = match parent {
            Some(p) => self
                .child_order
                .by_parent
                .get(&p)
                .map(|v| v.as_slice())
                .unwrap_or(&[]),
            None => &self.child_order.roots,
        };
        let mut out: Vec<u64> = explicit
            .iter()
            .copied()
            .filter(|id| actual.contains(id))
            .collect();
        for id in actual {
            if !out.contains(&id) {
                out.push(id);
            }
        }
        out
    }

    /// Все потомки сущности (по цепочкам parent всех пулов; порядок —
    /// обход в глубину). Для изоляции: keep = выделенные + их потомки.
    /// visited-сет: данные-цикл не зацикливает обход.
    pub(crate) fn descendants_of(&self, id: u64) -> Vec<u64> {
        let mut out = Vec::new();
        let mut queue = vec![id];
        let mut seen: std::collections::HashSet<u64> = std::collections::HashSet::new();
        seen.insert(id);
        while let Some(cur) = queue.pop() {
            macro_rules! scan {
                ($($vec:ident),*) => {
                    $(for x in &self.$vec {
                        if x.parent == Some(cur) && seen.insert(x.id) {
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
                fog_volume_nodes,
                reflection_probe_nodes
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
