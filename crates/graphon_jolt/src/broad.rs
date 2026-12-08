//! Динамическое AABB-дерево broad phase (по мотивам Jolt Tree:
//! вставка по min-cost спуску, листья = прокси тел, жирные боксы
//! с запасом, чтобы апдейт не дергал дерево каждый шаг).
//!
//! Дерево однопоточное, детерминированное: результаты обходов собираются
//! в Vec и сортируются по (a, b) до narrow phase.

use crate::math::Aabb;
use crate::mesh::ray_hits_aabb;
use glam::Vec3;

const NULL: u32 = u32::MAX;

/// Запас «жирного» бокса: скорость до которой апдейт листа — редкость.
const FAT_MARGIN: f32 = 0.05;

#[derive(Clone, Copy)]
struct Node {
    aabb: Aabb,
    parent: u32,
    /// Лист: индекс тела. Внутренний: левый ребёнок.
    child1: u32,
    /// Внутренний: правый ребёнок (у листа не используется).
    child2: u32,
    is_leaf: bool,
}

impl Node {
    fn leaf(body: u32) -> Self {
        Self {
            aabb: Aabb::invalid(),
            parent: NULL,
            child1: body,
            child2: NULL,
            is_leaf: true,
        }
    }
    fn internal() -> Self {
        Self {
            aabb: Aabb::invalid(),
            parent: NULL,
            child1: NULL,
            child2: NULL,
            is_leaf: false,
        }
    }
}

/// Дерево прокси. Тело ↔ лист 1:1 (лист хранит индекс тела).
pub struct BroadTree {
    nodes: Vec<Node>,
    free: Vec<u32>,
    root: u32,
}

impl Default for BroadTree {
    fn default() -> Self {
        Self::new()
    }
}

impl BroadTree {
    pub fn new() -> Self {
        Self {
            nodes: Vec::new(),
            free: Vec::new(),
            root: NULL,
        }
    }

    fn alloc(&mut self, node: Node) -> u32 {
        if let Some(i) = self.free.pop() {
            self.nodes[i as usize] = node;
            i
        } else {
            self.nodes.push(node);
            (self.nodes.len() - 1) as u32
        }
    }

    /// Вставить тело с текущим (уже «жирным» не нужно — делаем сами) боксом.
    pub fn insert(&mut self, body: u32, aabb: Aabb) -> u32 {
        let fat = aabb.expanded(FAT_MARGIN);
        let leaf = self.alloc(Node::leaf(body));
        self.nodes[leaf as usize].aabb = fat;

        if self.root == NULL {
            self.root = leaf;
            return leaf;
        }

        // Спуск по минимальному приросту площади (Jolt: descent heuristic).
        let mut best = self.root;
        loop {
            if self.nodes[best as usize].is_leaf {
                break;
            }
            let n = &self.nodes[best as usize];
            let area = n.aabb.surface_area();
            let combined = Aabb::union(&n.aabb, &fat).surface_area();
            let cost = 2.0 * combined;
            let inheritance = 2.0 * (combined - area);
            let cost1 = self.descend_cost(n.child1, &fat, cost, inheritance);
            let cost2 = self.descend_cost(n.child2, &fat, cost, inheritance);
            best = if cost1 < cost2 { n.child1 } else { n.child2 };
        }

        // Новый внутренний узел между best и листом.
        let sibling = best;
        let parent_old = self.nodes[sibling as usize].parent;
        let new_aabb = Aabb::union(&self.nodes[sibling as usize].aabb, &fat);
        let internal = self.alloc(Node::internal());
        {
            let n = &mut self.nodes[internal as usize];
            n.child1 = sibling;
            n.child2 = leaf;
            n.parent = parent_old;
            n.aabb = new_aabb;
        }
        self.nodes[sibling as usize].parent = internal;
        self.nodes[leaf as usize].parent = internal;

        if parent_old != NULL {
            let p = &mut self.nodes[parent_old as usize];
            if p.child1 == sibling {
                p.child1 = internal;
            } else {
                p.child2 = internal;
            }
        } else {
            self.root = internal;
        }

        // Восход: пересобрать боксы по пути к корню. ВАЖНО: начинаем
        // с РОДИТЕЛЯ нового внутреннего узла — его собственный бокс
        // уже корректен (union при создании), и refit(internal) уходил
        // бы в break-оптимизацию, не поднимаясь к предкам: после
        // перепривязки их боксы протухали (root ymax отставал от
        // листьев — aabb_traverse терял пары, обнаружено В2-10).
        self.refit(self.nodes[internal as usize].parent);
        leaf
    }

    fn descend_cost(&self, node: u32, fat: &Aabb, cost: f32, inheritance: f32) -> f32 {
        let n = &self.nodes[node as usize];
        if n.is_leaf {
            let combined = Aabb::union(&n.aabb, fat).surface_area();
            cost + combined - n.aabb.surface_area()
        } else {
            let combined = Aabb::union(&n.aabb, fat).surface_area();
            inheritance + combined - n.aabb.surface_area()
        }
    }

    fn refit(&mut self, from: u32) {
        let mut cur = from;
        while cur != NULL {
            let n = &self.nodes[cur as usize];
            if n.is_leaf {
                cur = n.parent;
                continue;
            }
            let a = self.nodes[n.child1 as usize].aabb;
            let b = self.nodes[n.child2 as usize].aabb;
            let new_aabb = Aabb::union(&a, &b);
            if new_aabb == self.nodes[cur as usize].aabb {
                break; // выше ничего не изменится
            }
            self.nodes[cur as usize].aabb = new_aabb;
            cur = self.nodes[cur as usize].parent;
        }
    }

    /// Удалить лист. false — не нашли.
    pub fn remove(&mut self, leaf: u32) -> bool {
        if leaf as usize >= self.nodes.len() || !self.nodes[leaf as usize].is_leaf {
            return false;
        }
        let parent = self.nodes[leaf as usize].parent;
        if parent == NULL {
            self.root = NULL;
        } else {
            let grand = self.nodes[parent as usize].parent;
            let sibling = if self.nodes[parent as usize].child1 == leaf {
                self.nodes[parent as usize].child2
            } else {
                self.nodes[parent as usize].child1
            };
            self.nodes[sibling as usize].parent = grand;
            if grand == NULL {
                self.root = sibling;
            } else {
                let g = &mut self.nodes[grand as usize];
                if g.child1 == parent {
                    g.child1 = sibling;
                } else {
                    g.child2 = sibling;
                }
            }
            self.nodes[parent as usize] = Node::internal();
            self.free.push(parent);
            self.refit(grand);
        }
        self.nodes[leaf as usize] = Node::leaf(NULL);
        self.free.push(leaf);
        true
    }

    /// Обновить бокс листа (если старый «жирный» покрывает новый —
    /// дерево не трогаем). Возвращает true, если дерево изменилось.
    pub fn update(&mut self, leaf: u32, aabb: Aabb) -> bool {
        let node = &self.nodes[leaf as usize];
        debug_assert!(node.is_leaf);
        if node.aabb.contains_point(aabb.min) && node.aabb.contains_point(aabb.max) {
            return false;
        }
        let body = node.child1;
        self.remove(leaf);
        self.insert(body, aabb);
        true
    }

    /// Все пары тел, чьи боксы пересекаются. Дедупликация по
    /// (min, max) индексов; порядок пар отсортирован — детерминизм.
    pub fn collect_pairs(&self, bodies_with_bounds: &[(u32, Aabb)]) -> Vec<(u32, u32)> {
        let mut pairs = Vec::new();
        if self.root == NULL {
            return pairs;
        }
        for &(i, aabb) in bodies_with_bounds {
            let mut stack = vec![self.root];
            while let Some(ni) = stack.pop() {
                let n = &self.nodes[ni as usize];
                if !n.aabb.overlaps(&aabb) {
                    continue;
                }
                if n.is_leaf {
                    let j = n.child1;
                    if j != i {
                        pairs.push(if i < j { (i, j) } else { (j, i) });
                    }
                } else {
                    stack.push(n.child1);
                    stack.push(n.child2);
                }
            }
        }
        pairs.sort_unstable();
        pairs.dedup();
        pairs
    }

    /// Обход лучом: f(индекс тела) -> продолжать ли.
    pub fn ray_traverse(
        &self,
        origin: Vec3,
        dir: Vec3,
        max_t: f32,
        mut f: impl FnMut(u32) -> bool,
    ) {
        if self.root == NULL {
            return;
        }
        let mut stack = vec![self.root];
        while let Some(ni) = stack.pop() {
            let n = &self.nodes[ni as usize];
            if !ray_hits_aabb(origin, dir, &n.aabb, max_t) {
                continue;
            }
            if n.is_leaf {
                if !f(n.child1) {
                    return;
                }
            } else {
                stack.push(n.child1);
                stack.push(n.child2);
            }
        }
    }

    /// Fused-обход четырьмя лучами. Дерево broad phase обходится один
    /// раз; на каждом узле хранится 4-битная маска лучей, чьи интервалы
    /// пересекают AABB. Это основной hot path raycast-подвески: четыре
    /// колеса не создают четыре независимых обхода дерева.
    pub fn ray_traverse4(
        &self,
        origins: [Vec3; 4],
        dirs: [Vec3; 4],
        max_t: [f32; 4],
        mut f: impl FnMut(u32, u8) -> bool,
    ) {
        if self.root == NULL {
            return;
        }
        let mut index = self.root;
        loop {
            let node = &self.nodes[index as usize];
            let mask = (0..4).fold(0_u8, |mask, ray| {
                mask | (u8::from(ray_hits_aabb(
                    origins[ray],
                    dirs[ray],
                    &node.aabb,
                    max_t[ray],
                )) << ray)
            });
            if mask != 0 {
                if !node.is_leaf {
                    // Child bounds are contained in the parent. Walk right
                    // first, preserving the previous equal-distance hit order.
                    index = node.child2;
                    continue;
                }
                if !f(node.child1, mask) {
                    return;
                }
            }
            loop {
                let parent = self.nodes[index as usize].parent;
                if parent == NULL {
                    return;
                }
                let branch = &self.nodes[parent as usize];
                if branch.child2 == index {
                    index = branch.child1;
                    break;
                }
                index = parent;
            }
        }
    }

    /// Обход боксом (запросы форм: персонаж, рейкасты-подобные).
    /// Тестовый дамп всех узлов (индекс, leaf, aabb, parent, children).
    #[cfg(test)]
    pub fn debug_dump(&self) -> Vec<(u32, bool, Aabb, u32, u32, u32)> {
        self.nodes
            .iter()
            .enumerate()
            .map(|(i, n)| (i as u32, n.is_leaf, n.aabb, n.parent, n.child1, n.child2))
            .collect()
    }

    pub fn aabb_traverse(&self, aabb: &Aabb, mut f: impl FnMut(u32) -> bool) {
        if self.root == NULL {
            return;
        }
        let mut stack = vec![self.root];
        while let Some(ni) = stack.pop() {
            let n = &self.nodes[ni as usize];
            if !n.aabb.overlaps(aabb) {
                continue;
            }
            if n.is_leaf {
                if !f(n.child1) {
                    return;
                }
            } else {
                stack.push(n.child1);
                stack.push(n.child2);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::Vec3;

    fn box_at(x: f32, y: f32, z: f32, half: f32) -> Aabb {
        Aabb::new(
            Vec3::new(x - half, y - half, z - half),
            Vec3::new(x + half, y + half, z + half),
        )
    }

    #[test]
    fn insert_remove_pairs() {
        let mut t = BroadTree::new();
        let a = t.insert(0, box_at(0.0, 0.0, 0.0, 1.0));
        let b = t.insert(1, box_at(3.0, 0.0, 0.0, 1.0));
        let c = t.insert(2, box_at(100.0, 0.0, 0.0, 1.0));
        let d = t.insert(3, box_at(3.5, 0.0, 0.0, 1.0));

        let bodies = [
            (0, box_at(0.0, 0.0, 0.0, 1.0)),
            (1, box_at(3.0, 0.0, 0.0, 1.0)),
        ];
        let pairs = t.collect_pairs(&bodies);
        // 0 и 1 не пересекаются; листья жирные — пар с 3 возможны, но
        // вопрос корректности: соседние b(1) и d(3) дают пару (1,3).
        assert!(
            pairs.contains(&(1, 3)),
            "жирные боксы b и d пересекаются: {pairs:?}"
        );
        assert!(
            !pairs.iter().any(|&p| p.0 == 2 || p.1 == 2),
            "c далеко: {pairs:?}"
        );

        assert!(t.remove(a));
        assert!(t.remove(c));
        let pairs = t.collect_pairs(&bodies);
        assert!(pairs.contains(&(1, 3)));
        assert!(!pairs.contains(&(0, 1)));

        assert!(t.remove(b));
        assert!(t.remove(d));
        assert_eq!(t.root, NULL);
    }

    #[test]
    fn update_keeps_tree_when_fat_covers() {
        let mut t = BroadTree::new();
        let leaf = t.insert(0, box_at(0.0, 0.0, 0.0, 1.0));
        // Малое смещение внутри жирного запаса — дерево не меняется.
        assert!(!t.update(leaf, box_at(0.01, 0.0, 0.0, 1.0)));
        // Большой скачок — перестроение (leaf хендл меняется, т.к.
        // remove+insert; адаптер запрашивает лист через маппинг мира).
        assert!(t.update(leaf, box_at(50.0, 0.0, 0.0, 1.0)));
        let pairs = t.collect_pairs(&[(0, box_at(50.0, 0.0, 0.0, 1.0))]);
        assert!(pairs.is_empty());
    }

    #[test]
    fn ray_traverse_visits_expected_leaves() {
        let mut t = BroadTree::new();
        let _a = t.insert(0, box_at(0.0, 0.0, 0.0, 1.0));
        let _b = t.insert(1, box_at(0.0, 10.0, 0.0, 1.0));
        // Луч до t=6: проходит бокс a (вход t=4, выход t=6), до b не долетает.
        let mut hits = Vec::new();
        t.ray_traverse(Vec3::new(0.0, -5.0, 0.0), Vec3::Y, 6.0, |i| {
            hits.push(i);
            true
        });
        assert!(hits.contains(&0));
        assert!(!hits.contains(&1), "b за пределами max_t");
    }
}

#[cfg(test)]
mod refit_regression_tests {
    use super::*;

    /// В2-10: после последовательных insert'ов с перепривязкой боксы
    /// внутренних узлов обязаны содержать все листья (иначе
    /// aabb_traverse теряет пары на частичных пересечениях).
    #[test]
    fn insert_reparent_refits_ancestors() {
        let mut t = BroadTree::new();
        let leaves: Vec<u32> = (0..5u32)
            .map(|i| {
                t.insert(
                    i,
                    Aabb::new(
                        Vec3::new(0.4 * i as f32, 0.0, -1.0),
                        Vec3::new(0.4 * i as f32 + 0.4, 0.25 * (i + 1) as f32, 1.0),
                    ),
                )
            })
            .collect();
        // Корень обязан перекрывать самый высокий лист (ymax 1.25).
        let root = t.root;
        let root_aabb = t.nodes[root as usize].aabb;
        for &l in &leaves {
            let la = t.nodes[l as usize].aabb;
            assert!(
                root_aabb.min.x <= la.min.x
                    && root_aabb.min.y <= la.min.y
                    && root_aabb.max.x >= la.max.x
                    && root_aabb.max.y >= la.max.y,
                "корень обязан содержать лист {l}"
            );
        }
        // Запрос, пересекающий верхнюю часть высокого листа, обязан его видеть.
        let mut found = Vec::new();
        t.aabb_traverse(
            &Aabb::new(Vec3::new(1.7, 1.2, -0.2), Vec3::new(2.1, 2.0, 0.2)),
            |idx| {
                found.push(idx);
                true
            },
        );
        assert!(found.contains(&4), "traverse нашёл лист 4: {found:?}");
    }
}
