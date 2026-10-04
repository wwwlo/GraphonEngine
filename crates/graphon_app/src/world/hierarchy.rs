//! Иерархия и трансформы: recompute_hierarchy, мировые/локальные
//! матрицы (set_world_transform*), parent/attach (set_parent, reparent).
//!
//! (этап R4: механический вынос из world.rs без изменения логики)

use super::*;

/// Эйлеров поворот YXZ из матрицы (behaviors: Rotate крутит локальный
/// Эйлер). Обёртка над scene::decompose_trs без заёма.
pub(crate) fn decompose_trs_of(m: &Mat4) -> Vec3 {
    let (_, rot, _) = crate::scene::decompose_trs(*m);
    rot
}

/// Id ноды и всех её потомков (для rebuild_prefab_links: add-патчи).
pub(crate) fn collect_node_ids(node: &GesNode, out: &mut Vec<u64>) {
    out.push(node.id);
    for c in &node.children {
        collect_node_ids(c, out);
    }
}


/// TRS-композиция: T · Ry·Rx·Rz · S (эйлеров порядок YXZ — канонический,
/// обратим с [`crate::scene::decompose_trs`]). Компоненты rotation —
/// (x, y, z) в радианах.
pub(crate) fn trs(translation: Vec3, rotation: Vec3, scale: Vec3) -> Mat4 {
    Mat4::from_translation(translation)
        * Mat4::from_rotation_y(rotation.y)
        * Mat4::from_rotation_x(rotation.x)
        * Mat4::from_rotation_z(rotation.z)
        * Mat4::from_scale(scale)
}


impl World {
    /// Мировая матрица родителя объекта `idx` (None — корень, родитель не
    /// найден или сам на себе).
    /// Мировой трансформ структурной сущности по id (объект или пустышка):
    /// резолв родителей, attach звука/частиц, авторинг.
    pub(crate) fn world_transform_of(&self, id: u64) -> Option<Mat4> {
        if let Some(o) = self.instances.iter().find(|o| o.id == id) {
            return Some(o.instance.transform);
        }
        self.groups.iter().find(|g| g.id == id).map(|g| g.transform)
    }

    pub(crate) fn parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let o = self.instances.get(idx)?;
        let p = o.parent?;
        (p != o.id).then(|| ()).and_then(|_| self.world_transform_of(p))
    }

    pub(crate) fn group_parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let g = self.groups.get(idx)?;
        let p = g.parent?;
        (p != g.id).then(|| ()).and_then(|_| self.world_transform_of(p))
    }

    /// Мировая матрица родителя камеры (35a): только объект/пустышка —
    /// сама камера листом иерархии родителем быть не может.
    pub(crate) fn camera_parent_world_of(&self, idx: usize) -> Option<Mat4> {
        let c = self.cameras.get(idx)?;
        let p = c.parent?;
        (p != c.id).then(|| ()).and_then(|_| self.world_transform_of(p))
    }

    /// Композиция мировых трансформов иерархии (этап 10 + 14a + 35a):
    /// ссылка на родителя — по стабильному id (переименования её не ломают).
    /// instance.transform / transform = мир_родителя × local (корни — local
    /// как есть); камеры — лист иерархии (родитель — объект/пустышка,
    /// родителем камеры быть не может — их id в карте резолва отсутствуют).
    /// Вызывается после любой мутации трансформов/структуры; scene_version
    /// НЕ трогает — правки вызывают touch() сами, а update() гоняет это
    /// каждый кадр. prev детей считается от prev родителя (честная velocity
    /// у детей анимированного прыгуна); у корней prev = local (статика).
    /// Прыгун пропускается — его transform/prev пишет update().
    /// Неизвестный родитель и циклы — корень с warn.
    pub fn recompute_hierarchy(&mut self) {
        // Единая иерархия объектов, пустышек И камер (35a): родители могут
        // быть обоих первых видов, поэтому резолв идёт по плоскому списку
        // узлов, а результаты пишутся обратно по kind. Владеющие копии —
        // заёмы нет. Камеры в by_id не попадают: родителем камеры быть
        // не может (лист).
        #[derive(Clone, Copy)]
        enum H {
            Object(usize),
            Group(usize),
        }
        let n_obj = self.instances.len();
        let n_groups = self.groups.len();
        let mut by_id: std::collections::HashMap<u64, H> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| (o.id, H::Object(i)))
            .collect();
        by_id.extend(self.groups.iter().enumerate().map(|(i, g)| (g.id, H::Group(i))));
        struct Node {
            id: u64,
            parent: Option<u64>,
            local: Mat4,
            // Текущие мир/prev: прыгун их сеет в буферы (его матрицы пишет
            // update(), recompute их не трогает — дети композируются от них).
            world0: Mat4,
            prev0: Mat4,
            hopper: bool,
            name_log: String,
        }
        let mut nodes: Vec<Node> = self
            .instances
            .iter()
            .enumerate()
            .map(|(i, o)| Node {
                id: o.id,
                parent: o.parent,
                local: o.local,
                world0: o.instance.transform,
                prev0: o.instance.prev_transform,
                hopper: Some(i) == self.hopper_index,
                name_log: o.name.clone(),
            })
            .collect();
        nodes.extend(self.groups.iter().enumerate().map(|(_i, g)| Node {
            id: g.id,
            parent: g.parent,
            local: g.local,
            world0: g.transform,
            prev0: g.prev_transform,
            hopper: false,
            name_log: g.name.clone(),
        }));
        // Камеры (35a): в общий проход как листья — их id в by_id не
        // попадают, поэтому чьим-то родителем камера стать не может.
        nodes.extend(self.cameras.iter().enumerate().map(|(_i, c)| Node {
            id: c.id,
            parent: c.parent,
            local: c.local,
            world0: c.transform,
            prev0: c.transform,
            hopper: false,
            name_log: c.name.clone(),
        }));
        let total = nodes.len();
        let flat = |h: H| match h {
            H::Object(i) => i,
            H::Group(i) => n_obj + i,
        };
        let mut resolved = vec![false; total];
        let mut worlds = vec![Mat4::IDENTITY; total];
        let mut prevs = vec![Mat4::IDENTITY; total];
        // Родители обрабатываются раньше детей: резолв проходами (родитель
        // готов, только если уже скомпозирован — его мир читают дети).
        for _ in 0..=total {
            let mut progressed = false;
            for i in 0..total {
                if resolved[i] {
                    continue;
                }
                if nodes[i].hopper {
                    // Трансформ/prev прыгуна пишет update() (траектория) —
                    // сеем текущие матрицы: дети композируются от них.
                    worlds[i] = nodes[i].world0;
                    prevs[i] = nodes[i].prev0;
                    resolved[i] = true;
                    progressed = true;
                    continue;
                }
                let (pw, pp, ready) = match nodes[i].parent {
                    None => (None, None, true),
                    Some(p) if p == nodes[i].id => (None, None, true), // сам себе родитель
                    Some(p) => match by_id.get(&p).copied().map(flat) {
                        Some(pi) if resolved[pi] => (Some(worlds[pi]), Some(prevs[pi]), true),
                        Some(_) => (None, None, false), // родитель ещё не готов
                        None => (None, None, true),     // родителя нет — корень
                    },
                };
                if !ready {
                    continue;
                }
                let local = nodes[i].local;
                worlds[i] = pw.map_or(local, |pw| pw * local);
                prevs[i] = pp.map_or(local, |pp| pp * local);
                resolved[i] = true;
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
        // Неразрешённые (цикл A→B→A) — корни: трансформы не должны остаться
        // несинхронизированными с local.
        for i in 0..total {
            if !resolved[i] {
                log::warn!(
                    "«{}»: цикл в иерархии — узел трактуется как корень",
                    nodes[i].name_log
                );
                worlds[i] = nodes[i].local;
                prevs[i] = nodes[i].local;
            }
        }
        for (i, o) in self.instances.iter_mut().enumerate() {
            if Some(i) == self.hopper_index {
                continue; // матрицы прыгуна — собственность update()
            }
            o.instance.transform = worlds[i];
            o.instance.prev_transform = prevs[i];
        }
        for (i, g) in self.groups.iter_mut().enumerate() {
            g.transform = worlds[n_obj + i];
            g.prev_transform = prevs[n_obj + i];
        }
        // Камеры (35a): композированный мир; prev у камеры нет.
        for (i, c) in self.cameras.iter_mut().enumerate() {
            c.transform = worlds[n_obj + n_groups + i];
        }
    }

    /// Мировой трансформ из правки редактора (гизмо, инспектор): переводится
    /// в локальную систему (мир_родителя⁻¹ × мир), дети перекопозируются.
    pub fn set_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(o) = self.instances.get_mut(idx) {
            o.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для пустышки (этап 20): дети (объекты/пустышки) едут вместе.
    pub fn set_group_world_transform(&mut self, idx: usize, world: Mat4) {
        let local = match self.group_parent_world_of(idx) {
            Some(pw) => pw.inverse() * world,
            None => world,
        };
        if let Some(g) = self.groups.get_mut(idx) {
            g.local = local;
        }
        self.recompute_hierarchy();
    }

    /// То же для камеры (этап 21 → 35a): мировой трансформ переводится в
    /// локальную систему родителя, recompute докомпонирует иерархию.
    pub fn set_camera_world_transform(&mut self, idx: usize, world_m: Mat4) {
        let local = match self.camera_parent_world_of(idx) {
            Some(pw) => pw.inverse() * world_m,
            None => world_m,
        };
        if let Some(c) = self.cameras.get_mut(idx) {
            c.local = local;
        }
        self.recompute_hierarchy();
    }

    /// Мульти-применение мировых трансформов (этап 25c): пачка правок
    /// гизмо с ОДНИМ recompute_hierarchy на всех — N вызовов
    /// set_world_transform давали бы N полных пересчётов иерархии за кадр
    /// драга. Предполагается, что предки из пачки в ней же отсутствуют
    /// (фильтр мульти-драга) — порядок пар не важен.
    pub fn set_world_transform_batch(&mut self, items: &[(EntitySlot, Mat4)]) {
        for (slot, m) in items {
            match *slot {
                EntitySlot::Object(i) => {
                    let local = match self.parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(o) = self.instances.get_mut(i) {
                        o.local = local;
                    }
                }
                EntitySlot::Group(i) => {
                    let local = match self.group_parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(g) = self.groups.get_mut(i) {
                        g.local = local;
                    }
                }
                EntitySlot::Camera(i) => {
                    let local = match self.camera_parent_world_of(i) {
                        Some(pw) => pw.inverse() * *m,
                        None => *m,
                    };
                    if let Some(c) = self.cameras.get_mut(i) {
                        c.local = local;
                    }
                }
                // Не-мешевые сущности (этап 26): гизмо несёт чистый перенос —
                // пишется только колонка позиции.
                EntitySlot::Light(i) => {
                    if let Some(l) = self.lights.get_mut(i) {
                        l.position = m.w_axis.truncate();
                    }
                }
                EntitySlot::Emitter(i) => {
                    // attach-эмиттер позицию наследует от хозяина — гизмо его
                    // не рисует; защитная проверка на случай гонки кадров.
                    if let Some(e) = self.emitters.get_mut(i) {
                        if e.attach.is_none() {
                            e.pos = m.w_axis.truncate();
                        }
                    }
                }
                EntitySlot::Particles(i) => {
                    if let Some(p) = self.particles.get_mut(i) {
                        if p.attach.is_none() {
                            p.pos = m.w_axis.truncate();
                        }
                    }
                }
                EntitySlot::Decal(i) => {
                    if let Some(d) = self.decals.get_mut(i) {
                        d.model = *m;
                        d.inv_model = m.inverse();
                    }
                }
            }
        }
        self.recompute_hierarchy();
    }

    /// Отвязка камер-детей удаляемого объекта/пустышки (35a): мировая
    /// запекается в local, parent сбрасывается — камера остаётся на месте.
    pub(crate) fn detach_camera_children(&mut self, id: u64) {
        for c in &mut self.cameras {
            if c.parent == Some(id) {
                c.local = c.transform;
                c.parent = None;
            }
        }
    }

    /// Смена родителя объекта (attach/detach, этап 10 + 14a): мировой
    /// трансформ СОХРАНЯЕТСЯ. Родитель — стабильный id объекта/пустышки.
    pub fn set_parent(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(o) = self.instances.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(o.id, parent)
    }

    /// То же для пустышки (этап 20).
    pub fn set_parent_group(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(g) = self.groups.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(g.id, parent)
    }

    /// То же для камеры (35a): родитель — объект/пустышка, мировой
    /// трансформ сохраняется.
    pub fn set_parent_camera(&mut self, idx: usize, parent: Option<u64>) -> Result<(), String> {
        let Some(c) = self.cameras.get(idx) else {
            return Err("индекс вне сцены".into());
        };
        self.reparent(c.id, parent)
    }

    /// Единый reparent по стабильному id: источник — объект, пустышка ИЛИ
    /// камера (35a); родитель — только объект/пустышка (камера — лист).
    /// Отказы: сам себе родитель, камера в роли родителя, префаб-связанность
    /// любой из сторон, цикл (новый родитель — потомок источника).
    pub(crate) fn reparent(&mut self, id: u64, parent: Option<u64>) -> Result<(), String> {
        let is_object = self.index_of_id(id).is_some();
        let is_camera = !is_object && self.cameras.iter().any(|c| c.id == id);
        let (name, world) = if is_object {
            let o = &self.instances[self.index_of_id(id).expect("проверено")];
            (o.name.clone(), o.instance.transform)
        } else if is_camera {
            let c = self.cameras.iter().find(|c| c.id == id).expect("проверено");
            (c.name.clone(), c.transform)
        } else {
            match self.groups.iter().find(|g| g.id == id) {
                Some(g) => (g.name.clone(), g.transform),
                None => return Err("индекс вне сцены".into()),
            }
        };
        if parent == Some(id) {
            return Err("узел не может быть родителем самому себе".into());
        }
        // Камера — лист иерархии (35a): родителем быть не может.
        if parent.is_some_and(|p| self.cameras.iter().any(|c| c.id == p)) {
            return Err("камера не может быть родителем — только объект или пустышка".into());
        }
        // Префаб-инстансы (14b): структура шаблона не переприкрепляется —
        // только патчи/revert (reparent-патча в 14b нет).
        if self.prefab_links.contains_key(&id)
            || parent.is_some_and(|p| self.prefab_links.contains_key(&p))
        {
            return Err(
                "структуру префаб-инстанса нельзя менять прикреплением — патчи/revert".into(),
            );
        }
        if let Some(p) = parent {
            // Цикл: идти по предкам нового родителя (объекты и пустышки).
            let mut cur = Some(p);
            let mut steps = 0;
            while let Some(cid) = cur {
                if cid == id {
                    return Err(format!("цикл: id {p} — потомок «{name}»"));
                }
                steps += 1;
                if steps > self.instances.len() + self.groups.len() {
                    break;
                }
                cur = self
                    .instances
                    .iter()
                    .find(|x| x.id == cid)
                    .and_then(|x| x.parent)
                    .or_else(|| {
                        self.groups.iter().find(|g| g.id == cid).and_then(|g| g.parent)
                    });
            }
        }
        if is_object {
            let idx = self.index_of_id(id).expect("проверено");
            self.instances[idx].parent = parent;
            self.instances[idx].local = match self.parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else if is_camera {
            let idx = self
                .cameras
                .iter()
                .position(|c| c.id == id)
                .expect("проверено");
            self.cameras[idx].parent = parent;
            self.cameras[idx].local = match self.camera_parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        } else {
            let idx = self
                .groups
                .iter()
                .position(|g| g.id == id)
                .expect("проверено");
            self.groups[idx].parent = parent;
            self.groups[idx].local = match self.group_parent_world_of(idx) {
                Some(pw) => pw.inverse() * world,
                None => world,
            };
        }
        self.recompute_hierarchy();
        self.touch();
        Ok(())
    }

    // ─── Префабы (этап 14b) ──────────────────────────────────────────────
}
