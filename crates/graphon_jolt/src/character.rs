//! Виртуальный персонаж-капсула (по мотивам Jolt CharacterVirtual:
//! тела у персонажа в мире нет — коллизии проверяются запросами,
//! движение идёт субшагами с разрешением проникновений).
//!
//! v1: базовый move_capsule (субшаги + выталкивание, grounded по
//! n.y < −0.5). В2-10: CharacterSettings — лимит уклона (круче ≠
//! ground, скольжение получается естественно из выталкивания),
//! step-up при blocked-ходьбе, stick-to-floor на спусках. Crouch —
//! снаружи: вызывающий меняет half_height, resolve в начале хода
//! освобождает/поджимает капсулу (тест crouch_under_ceiling).

use glam::Vec3;

use crate::math::Aabb;
use crate::narrow::capsule_vs_body;
use crate::shapes::Shape;
use crate::world::{BodyId, PhysicsSystem};

/// Настройки персонажа (В2-10).
#[derive(Clone, Copy, Debug)]
pub struct CharacterSettings {
    /// Максимальный уклон опоры в радианах: поверхности круче не
    /// считаются «землёй» — персонаж не grounded и скользит вниз
    /// (выталкивание проецирует движение на плоскость склона).
    pub max_slope_angle: f32,
    /// Высота ступеньки, на которую капсула поднимается при blocked-
    /// ходьбе (0 — step-up выключен).
    pub max_step_height: f32,
    /// Тянуться вниз после хода, чтобы не отрываться от пола на
    /// спусках/ступеньках вниз.
    pub stick_to_floor: bool,
    /// Насколько вниз тянуться (м), когда stick_to_floor включён.
    pub stick_distance: f32,
}

impl Default for CharacterSettings {
    fn default() -> Self {
        Self {
            max_slope_angle: 50.0f32.to_radians(),
            max_step_height: 0.0,
            stick_to_floor: false,
            stick_distance: 0.3,
        }
    }
}

/// Результат хода персонажа (В2-10).
#[derive(Clone, Copy, Debug)]
pub struct CharacterMove {
    /// Фактический сдвиг за вызов.
    pub delta: Vec3,
    /// Стоит на поверхности с уклоном ≤ max_slope_angle.
    pub grounded: bool,
    /// Нормаль опоры (конвенция «из капсулы в тело»: для пола
    /// смотрит вниз, n.y ≈ −1). ZERO в воздухе.
    pub ground_normal: Vec3,
    /// Тело опоры (носитель/платформа).
    pub ground_body: Option<BodyId>,
    /// Сработал step-up в этом вызове.
    pub stepped: bool,
    /// Восходящее движение остановлено потолком.
    pub hit_ceiling: bool,
}

/// Контакт капсулы с миром в рабочем виде.
struct Contact {
    /// Нормаль «из капсулы в тело».
    n: Vec3,
    /// Глубина проникновения (м).
    pen: f32,
    body: BodyId,
}

impl PhysicsSystem {
    /// Движение персонажа: желаемый сдвиг за кадр (включая гравитацию —
    /// её в desired кладёт зовущий, как в rapier-обёртке) → фактический
    /// сдвиг + флаг «стоит на земле». exclude — собственное тело
    /// сущности (исключается из запросов, иначе капсула упирается
    /// сама в себя). Прежний контракт v1: без step-up и stick,
    /// лимит уклона 50°.
    pub fn move_capsule(
        &self,
        exclude: Option<BodyId>,
        pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        dt: f32,
    ) -> (Vec3, bool) {
        let m = self.move_capsule_ex(
            exclude,
            pos,
            desired,
            radius,
            half_height,
            dt,
            &CharacterSettings::default(),
        );
        (m.delta, m.grounded)
    }

    /// В2-10: движение с настройками персонажа (лимит уклона,
    /// step-up, stick-to-floor). Ступеньки вверх обрабатываются
    /// после основного хода (blocked-разворот: вверх → вперёд → вниз),
    /// спуски — добором вниз с резолвом. Оба пути требуют, чтобы
    /// опора результата была проходимой (уклон ≤ max_slope_angle).
    #[allow(clippy::too_many_arguments)]
    pub fn move_capsule_ex(
        &self,
        exclude: Option<BodyId>,
        mut pos: Vec3,
        desired: Vec3,
        radius: f32,
        half_height: f32,
        _dt: f32,
        settings: &CharacterSettings,
    ) -> CharacterMove {
        let slope_cos = settings.max_slope_angle.cos();
        let start = pos;
        let start_ground = self
            .resolve_pose(pos, radius, half_height, exclude, slope_cos)
            .1;

        // Основной ход: субшаги + выталкивание (как v1, но с учётом
        // лимита уклона при классификации опоры).
        let dist = desired.length();
        let substeps = if dist > 1e-9 {
            ((dist / (radius * 0.5)).ceil() as usize).clamp(1, 16)
        } else {
            1
        };
        // Итоговый grounded копится ТОЛЬКО из контактов после хода:
        // посев стартовой опорой (или контактами до хода) «прилипал»
        // ещё на кадр после отрыва — граф по IsGrounded гасил скорость
        // прыжка на втором кадре (пик вырастал на один кадр и падал).
        let step = desired / substeps as f32;
        let mut ground: Option<(Vec3, BodyId)> = None;
        let mut hit_ceiling = false;
        for _ in 0..substeps {
            // Ста́тическое трение опоры: на проходимой поверхности
            // гравитационную составляющую шага съедает опора — шаг
            // идёт горизонтально, а выталкивание по нормали склона
            // само поднимает капсулу. Иначе (полный 3D-шаг + резолв)
            // гравитация в 0.16 м/кадр против наклона разрешалась
            // нормалью со сдвигом назад — персонаж скользил вниз
            // пандуса, куда замысел шёл вверх. Прыжок (step.y > 0)
            // трение не гасит. Контакт до хода — только для трения,
            // в grounded не идёт.
            let cur = self
                .resolve_pose(pos, radius, half_height, exclude, slope_cos)
                .1;
            let mv = if cur.is_some() && step.y <= 0.0 {
                Vec3::new(step.x, 0.0, step.z)
            } else {
                step
            };
            pos += mv;
            let (p, g) = self.resolve_pose(pos, radius, half_height, exclude, slope_cos);
            if step.y > 0.0
                && p.y < pos.y - 1e-5
                && self.has_ceiling_contact(p, radius, half_height, exclude)
            {
                hit_ceiling = true;
            }
            pos = p;
            if g.is_some() {
                ground = g;
            }
        }

        // Step-up: были на земле, горизонтальный ход заблокирован
        // (прогресс < 60% желаемого), не прыгаем (desired.y ≤ 0.1).
        let mut stepped = false;
        if settings.max_step_height > 1e-4 && start_ground.is_some() && desired.y <= 0.1 {
            let h_des = Vec3::new(desired.x, 0.0, desired.z);
            let h_len = h_des.length();
            if h_len > 1e-4 {
                let h_dir = h_des / h_len;
                let progress = (pos - start).dot(h_dir);
                if progress < h_len * 0.6 {
                    if let Some(p2) = self.try_step_up(
                        start,
                        h_des,
                        radius,
                        half_height,
                        exclude,
                        settings.max_step_height,
                        slope_cos,
                    ) {
                        pos = p2;
                        stepped = true;
                        let (p, g) =
                            self.resolve_pose(pos, radius, half_height, exclude, slope_cos);
                        pos = p;
                        ground = g.or(ground);
                    }
                }
            }
        }

        // Stick-to-floor: шли по земле и не прыгаем — добираем вниз,
        // чтобы не отрываться на спусках/краях ступеней.
        if settings.stick_to_floor && start_ground.is_some() && desired.y <= 0.0 {
            let saved = pos;
            let mut p = pos;
            let k = 4;
            for _ in 0..k {
                p -= Vec3::Y * (settings.stick_distance / k as f32);
                let (np, g) = self.resolve_mode(p, radius, half_height, exclude, slope_cos, true);
                p = Vec3::new(saved.x, np.y, saved.z);
                if g.is_some() {
                    ground = g;
                }
            }
            let (p2, g2) = self.resolve_pose(p, radius, half_height, exclude, slope_cos);
            p = Vec3::new(saved.x, p2.y, saved.z);
            if g2.is_some() {
                ground = g2;
            }
            if ground.is_some() && (p - saved).y < -1e-6 {
                pos = p;
            }
        }

        let (pos, ground) = {
            let (p, g) = self.resolve_pose(pos, radius, half_height, exclude, slope_cos);
            (p, g.or(ground))
        };
        CharacterMove {
            delta: pos - start,
            grounded: ground.is_some(),
            ground_normal: ground.map(|(n, _)| n).unwrap_or(Vec3::ZERO),
            ground_body: ground.map(|(_, b)| b),
            stepped,
            hit_ceiling,
        }
    }

    /// Можно ли изменить высоту капсулы без пересечений. При росте центр
    /// поднимается так, чтобы ступни остались на месте. Запрос чистый:
    /// позиция и состояние опоры не изменяются.
    pub fn can_resize_capsule(
        &self,
        exclude: Option<BodyId>,
        pos: Vec3,
        radius: f32,
        current_half_height: f32,
        target_half_height: f32,
    ) -> bool {
        if !pos.is_finite()
            || !radius.is_finite()
            || !current_half_height.is_finite()
            || !target_half_height.is_finite()
            || radius <= 0.0
            || current_half_height < 0.0
            || target_half_height < 0.0
        {
            return false;
        }
        if target_half_height <= current_half_height {
            return true;
        }
        let target = pos + Vec3::Y * (target_half_height - current_half_height);
        !self
            .capsule_query(target, radius, target_half_height, exclude)
            .into_iter()
            .any(|c| c.pen > 1e-4)
    }

    /// Потолок в skin-запросе после восходящего шага. Нормаль контакта
    /// направлена из капсулы в тело, поэтому у потолка n.y положителен.
    fn has_ceiling_contact(
        &self,
        pos: Vec3,
        radius: f32,
        half_height: f32,
        exclude: Option<BodyId>,
    ) -> bool {
        self.capsule_query(pos + Vec3::Y * 0.02, radius, half_height, exclude)
            .into_iter()
            .any(|c| c.pen > 0.0 && c.n.y > 0.5)
    }

    /// Выталкивание капсулы из мира (до 4 итераций): каждая итерация
    /// сдвигает позу против нормали проникновения. Возвращает позу и
    /// проходимую опору (контакт с n.y ≤ −cos(max_slope)).
    ///
    /// Детект опоры идёт с прижатием вниз на skin (0.02): после резолва
    /// прошлого кадра капсула парит ровно над полом и реального контакта
    /// нет — без skin-запроса step-up/stick никогда не срабатывали бы.
    /// Классификация только по walkable-нормалям: боковые касания
    /// прижатой капсулы (край ступеньки) опорой не считаются.
    fn resolve_pose(
        &self,
        pos: Vec3,
        radius: f32,
        half_height: f32,
        exclude: Option<BodyId>,
        slope_cos: f32,
    ) -> (Vec3, Option<(Vec3, BodyId)>) {
        self.resolve_mode(pos, radius, half_height, exclude, slope_cos, false)
    }

    /// Режим floors_only: выталкивание ТОЛЬКО от горизонтальных
    /// поверхностей (n.y ≤ −0.7). Для вертикального спуска step-up и
    /// stick-пробы: диагональные нормали кромок ступеней иначе
    /// «отравляли» посадку (капсула зависала на ребре между гранями).
    fn resolve_mode(
        &self,
        mut pos: Vec3,
        radius: f32,
        half_height: f32,
        exclude: Option<BodyId>,
        slope_cos: f32,
        floors_only: bool,
    ) -> (Vec3, Option<(Vec3, BodyId)>) {
        let mut ground: Option<(Vec3, BodyId)> = None;
        for c in self.capsule_query(pos - Vec3::Y * 0.02, radius, half_height, exclude) {
            if c.pen > 0.0 && c.n.y <= -slope_cos {
                let better = ground.is_none_or(|(gn, _)| c.n.y < gn.y);
                if better {
                    ground = Some((c.n, c.body));
                }
            }
        }
        for _ in 0..4 {
            // Контакты рассчитаны для ОДНОЙ позиции. Суммирование
            // нескольких точек одной плоской грани (например, двух
            // торцов лежащей капсулы) выталкивало персонажа дважды
            // и отбрасывало его от стены на 5–10 см за шаг.
            // Разрешаем самое глубокое проникновение, затем заново
            // запрашиваем manifold в обновлённой позиции (Gauss–Seidel).
            let hits = self.capsule_query(pos, radius, half_height, exclude);
            let deepest = hits
                .iter()
                .filter(|c| c.pen > 0.0 && (!floors_only || c.n.y <= -0.7))
                .max_by(|a, b| a.pen.total_cmp(&b.pen));
            if let Some(c) = deepest {
                pos -= c.n * c.pen;
            } else {
                break;
            }
        }
        (pos, ground)
    }

    /// Попытка подъёма на ступеньку: вверх на max_step_height →
    /// горизонтально на весь сдвиг → вниз с резолвом. Принимаем,
    /// только если приземлились на проходимую опору, реально поднялись
    /// и не поднялись выше ступеньки (с допуском на slop). Без нижней
    /// границы обход стены на том же уровне пола принимался за step-up.
    #[allow(clippy::too_many_arguments)]
    fn try_step_up(
        &self,
        from: Vec3,
        horiz: Vec3,
        radius: f32,
        half_height: f32,
        exclude: Option<BodyId>,
        step_height: f32,
        slope_cos: f32,
    ) -> Option<Vec3> {
        // Вверх.
        let (up, _) = self.resolve_pose(
            from + Vec3::Y * step_height,
            radius,
            half_height,
            exclude,
            slope_cos,
        );
        // Горизонтально. Минимальный шаг вперёд — radius + 2·skin: с
        // однокадровым сдвигом (мм) капсула приземлялась краем нижней
        // сферы на ребро ступени и скатывалась обратно (проверено
        // трассировкой). Максимум — желаемый сдвиг, если он больше.
        let fwd_dist = horiz.normalize_or_zero() * horiz.length().max(radius + 0.04);
        let (fwd, _) = self.resolve_pose(up + fwd_dist, radius, half_height, exclude, slope_cos);
        // Вниз субшагами с резолвом. Шаг мелкий (step/8) и остановка
        // сразу после нахождения опоры: крупные шаги загоняли капсулу
        // боком в верхнюю кромку ступени, и выталкивание сдвигало её
        // вбок (stepup-трассировка: fin съезжал по x, ground терялся).
        let mut down = fwd;
        let mut ground = None;
        for _ in 0..8 {
            down -= Vec3::Y * (step_height / 8.0);
            // Спуск строго вертикально и только по горизонтальным
            // поверхностям: кромки ступеней с диагональными нормалями
            // иначе сдвигали капсулу вбок/вверх и посадка «зависала».
            let (p, g) = self.resolve_mode(
                Vec3::new(fwd.x, down.y, fwd.z),
                radius,
                half_height,
                exclude,
                slope_cos,
                true,
            );
            down = p;
            if g.is_some() {
                ground = g;
                break;
            }
        }
        let (fin, g_last) = self.resolve_pose(down, radius, half_height, exclude, slope_cos);
        ground = g_last.or(ground);
        ground?;
        let rise = (fin - from).y;
        if rise > 1e-3 && rise <= step_height + 0.02 {
            Some(fin)
        } else {
            None
        }
    }

    /// Проникновения вертикальной капсулы в мир: (normal из капсулы
    /// в тело, глубина, тело). Обход детерминированный (индексы
    /// отсортированы).
    fn capsule_query(
        &self,
        pos: Vec3,
        radius: f32,
        half_height: f32,
        exclude: Option<BodyId>,
    ) -> Vec<Contact> {
        let aabb = Aabb::new(
            pos + Vec3::new(-radius, -half_height - radius, -radius),
            pos + Vec3::new(radius, half_height + radius, radius),
        );
        let mut indices: Vec<u32> = Vec::new();
        self.tree().aabb_traverse(&aabb, |idx| {
            indices.push(idx);
            true
        });
        indices.sort_unstable();
        indices.dedup();
        let mut hits = Vec::new();
        // Слои коллизий (ПР3): капсула видит слои строки матрицы своего
        // тела (exclude). Без собственного тела — все слои.
        let mask = exclude.map_or(0xFFFF, |e| {
            self.bodies()
                .get(e.0 as usize)
                .map_or(0xFFFF, |b| self.layer_mask_of(b.collision_layer))
        });
        for idx in indices {
            if Some(BodyId(idx)) == exclude {
                continue;
            }
            let body = &self.bodies()[idx as usize];
            if !body.alive {
                continue;
            }
            if (1u16 << body.collision_layer) & mask == 0 {
                continue;
            }
            let capsule = Shape::Capsule {
                half_height,
                radius,
            };
            for p in capsule_vs_body(
                &capsule,
                pos,
                &body.shape,
                body.position,
                body.rotation,
                body.is_sensor,
            ) {
                hits.push(Contact {
                    n: p.normal,
                    pen: p.penetration,
                    body: BodyId(idx),
                });
            }
        }
        hits
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::body::{BodySettings, MotionType};
    use glam::Quat;

    const DT: f32 = 1.0 / 60.0;

    fn add_box(
        ps: &mut PhysicsSystem,
        pos: Vec3,
        half: Vec3,
        rot: Quat,
        motion: MotionType,
    ) -> BodyId {
        ps.add_body(BodySettings {
            position: pos,
            rotation: rot,
            shape: Shape::Box { half },
            motion_type: motion,
            friction: 0.2,
            restitution: 0.0,
            mass_override: None,
            user_id: 1,
            collision_layer: 0,
            layer_mask: 0xFFFF,
            is_sensor: false,
        })
    }

    /// Пол 10×0.2×10 верхом на y=0.
    fn world_with_floor() -> PhysicsSystem {
        let mut ps = PhysicsSystem::new(Vec3::new(0.0, -9.81, 0.0));
        add_box(
            &mut ps,
            Vec3::new(0.0, -0.1, 0.0),
            Vec3::new(5.0, 0.1, 5.0),
            Quat::IDENTITY,
            MotionType::Static,
        );
        ps
    }

    #[test]
    fn capsule_walks_on_floor_and_stops() {
        // Пол 10×0.2×10 верхом на y=0 (как в тестах rapier-обёртки).
        let ps = world_with_floor();
        // Персонаж падает под гравитацией на пол: желаемый сдвиг кадра
        // (как в rapier-обёртке — зовущий сам считает v·dt).
        let dt = 1.0 / 60.0;
        let mut pos = Vec3::new(0.0, 3.0, 0.0);
        let mut grounded = false;
        for _ in 0..120 {
            let (d, g) = ps.move_capsule(None, pos, Vec3::new(0.0, -9.81 * dt, 0.0), 0.4, 0.5, dt);
            pos += d;
            grounded = g;
        }
        // Пол на y=0: низ капсулы = pos.y − 0.5 − 0.4 ≈ 0 → pos.y ≈ 0.9.
        assert!(grounded, "персонаж на земле");
        assert!((pos.y - 0.9).abs() < 0.1, "стоп в полу: y = {pos}");
        // Шаг вперёд по X не блокируется.
        let before = pos;
        let (d, _) = ps.move_capsule(
            None,
            pos,
            Vec3::new(2.0 * (1.0 / 60.0), 0.0, 0.0),
            0.4,
            0.5,
            1.0 / 60.0,
        );
        pos += d;
        assert!(
            pos.x > before.x + 0.02,
            "ходьба работает: dx = {}",
            pos.x - before.x
        );
    }

    /// Прыжок: шаг вверх с пола — капсула отрывается (grounded=false на
    /// кадре ухода), подъём не гасится. Регрессия: старая опора «прилипала»
    /// к grounded ещё на кадр, граф-хозяин гасил скорость прыжка.
    #[test]
    fn jump_leaves_ground_immediately() {
        let ps = world_with_floor();
        let pos = Vec3::new(0.0, 0.9, 0.0); // стоим на полу
        let (d, g) = ps.move_capsule(None, pos, Vec3::new(0.0, 4.5 * DT, 0.0), 0.4, 0.5, DT);
        assert!(!g, "отрыв: grounded на кадре прыжка");
        assert!(d.y > 4.0 * DT, "подъём не съеден: dy = {}", d.y);
        // Контроль: стоять (гравитационный шаг) — grounded сохраняется.
        let (_d, g) = ps.move_capsule(None, pos, Vec3::new(0.0, -9.81 * DT, 0.0), 0.4, 0.5, DT);
        assert!(g, "стояние: grounded");
    }

    #[test]
    fn ceiling_stops_jump_and_is_not_reported_by_horizontal_move() {
        let mut ps = world_with_floor();
        add_box(
            &mut ps,
            Vec3::new(0.0, 1.14, 0.0),
            Vec3::new(2.0, 0.1, 2.0),
            Quat::IDENTITY,
            MotionType::Static,
        );
        let pos = Vec3::new(0.0, 0.5, 0.0);
        let desired = Vec3::new(0.0, 0.2, 0.0);
        let m = ps.move_capsule_ex(
            None,
            pos,
            desired,
            0.2,
            0.3,
            DT,
            &CharacterSettings::default(),
        );
        assert!(m.hit_ceiling, "прыжок упёрся в потолок");
        assert!(m.delta.y < desired.y, "подъём ограничен: {:?}", m.delta);

        let horizontal = ps.move_capsule_ex(
            None,
            pos + m.delta,
            Vec3::new(0.05, 0.0, 0.0),
            0.2,
            0.3,
            DT,
            &CharacterSettings::default(),
        );
        assert!(
            !horizontal.hit_ceiling,
            "горизонтальный контакт с потолком — не восходящий удар"
        );
    }

    #[test]
    fn can_resize_capsule_preserves_feet_and_checks_ceiling() {
        let mut ps = world_with_floor();
        add_box(
            &mut ps,
            Vec3::new(0.0, 1.2, 0.0),
            Vec3::new(1.5, 0.1, 1.0),
            Quat::IDENTITY,
            MotionType::Static,
        );
        let crouched = Vec3::new(0.0, 0.45, 0.0);
        assert!(!ps.can_resize_capsule(None, crouched, 0.2, 0.25, 0.5));
        assert!(ps.can_resize_capsule(None, crouched, 0.2, 0.25, 0.25));
        assert!(ps.can_resize_capsule(None, crouched, 0.2, 0.5, 0.25));
        assert!(
            ps.can_resize_capsule(None, Vec3::new(3.0, 0.45, 0.0), 0.2, 0.25, 0.5),
            "вне потолка вставание разрешено"
        );
        assert_eq!(crouched, Vec3::new(0.0, 0.45, 0.0), "запрос чистый");
    }

    /// Полоса ступеней 0.25 м (глубина 0.4, ширина 2) от x=0.
    fn add_stairs(ps: &mut PhysicsSystem, count: usize, step_h: f32) {
        for i in 0..count {
            let h = step_h * (i + 1) as f32;
            add_box(
                ps,
                Vec3::new(0.4 * i as f32 + 0.2, h / 2.0, 0.0),
                Vec3::new(0.2, h / 2.0, 1.0),
                Quat::IDENTITY,
                MotionType::Static,
            );
        }
    }

    /// Step-up: капсула радиуса 0.2 не забирается на ступень 0.25
    /// сама (радиус < высоты), с max_step_height = 0.3 проходит все
    /// 4 ступени.
    #[test]
    fn step_up_climbs_stairs() {
        let mut ps = world_with_floor();
        add_stairs(&mut ps, 4, 0.25);
        let walk = |ps: &PhysicsSystem, settings: &CharacterSettings| {
            let mut pos = Vec3::new(-0.6, 0.55, 0.0); // низ капсулы ~0.05
            let mut stepped_frames = 0;
            let mut max_y = pos.y;
            // 120 кадров: все ступени пройдены за ~45, до края пола (x=5) не дойти.
            for _ in 0..120 {
                let m = ps.move_capsule_ex(
                    None,
                    pos,
                    Vec3::new(2.0 * DT, -9.81 * DT, 0.0),
                    0.2,
                    0.3,
                    DT,
                    settings,
                );
                pos += m.delta;
                max_y = max_y.max(pos.y);
                if m.stepped {
                    stepped_frames += 1;
                }
            }
            (pos, stepped_frames, max_y)
        };
        // Без step-up: упирается в первую ступень.
        let (p_no, s_no, _y_no) = walk(&ps, &CharacterSettings::default());
        assert!(
            p_no.x < 0.3,
            "без step-up ступень блокирует: x = {}",
            p_no.x
        );
        assert_eq!(s_no, 0);
        // С step-up: проходит все четыре (верх x≈1.6, y≈1.05).
        // Stick-to-floor включён: иначе между ступенями персонаж
        // сходит на пол (трение опоры гасит вертикаль шага целиком).
        let mut with_step = CharacterSettings::default();
        with_step.max_step_height = 0.3;
        with_step.stick_to_floor = true;
        with_step.stick_distance = 0.35;
        let (p_yes, s_yes, y_max) = walk(&ps, &with_step);
        assert!(p_yes.x > 1.5, "с step-up ступени пройдены: x = {}", p_yes.x);
        assert!(
            y_max > 1.4,
            "персонаж поднялся наверх (топ 1.0 + капсула 0.5): max y = {y_max}"
        );
        assert!(s_yes >= 4, "step-up срабатывал на каждой ступени: {s_yes}");
    }

    /// Лимит уклона: пандус 40°. С лимитом 50° персонаж поднимается
    /// (grounded почти всегда); с лимитом 30° пандус «крутой» —
    /// grounded пропадает и персонаж скользит вниз, не поднимаясь.
    #[test]
    fn slope_limit_walks_or_slides() {
        let ramp = |limit_deg: f32| {
            let mut ps = world_with_floor();
            // Пандус 40°: доска длиной 4, толщиной 0.2, центр поднят
            // так, чтобы низ стыковался с полом у x=0.
            let ang = 40.0f32.to_radians();
            let board_len = 4.0f32;
            let center = Vec3::new(
                board_len / 2.0 * ang.cos(),
                board_len / 2.0 * ang.sin(),
                0.0,
            );
            add_box(
                &mut ps,
                center,
                Vec3::new(board_len / 2.0, 0.1, 1.0),
                Quat::from_axis_angle(Vec3::Z, ang),
                MotionType::Static,
            );
            let mut settings = CharacterSettings::default();
            settings.max_slope_angle = limit_deg.to_radians();
            let mut pos = Vec3::new(-0.5, 0.35, 0.0);
            let mut grounded_frames = 0;
            for _ in 0..300 {
                let m = ps.move_capsule_ex(
                    None,
                    pos,
                    Vec3::new(1.5 * DT, -9.81 * DT, 0.0),
                    0.2,
                    0.3,
                    DT,
                    &settings,
                );
                pos += m.delta;
                if m.grounded {
                    grounded_frames += 1;
                }
            }
            (pos, grounded_frames)
        };
        let (p_walk, g_walk) = ramp(50.0);
        assert!(
            p_walk.x > 2.0,
            "с лимитом 50° пандус пройден: x = {}",
            p_walk.x
        );
        assert!(g_walk > 250, "grounded на пандусе: {g_walk}/300");
        let (p_slide, _g_slide) = ramp(30.0);
        // 40° круче лимита 30°: не поднялся, не удержался на склоне.
        assert!(
            p_slide.x < 0.5,
            "с лимитом 30° скользим вниз: x = {}",
            p_slide.x
        );
        assert!(
            p_slide.y < 1.2,
            "с лимитом 30° высота не набрана: y = {}",
            p_slide.y
        );
    }

    /// Stick-to-floor: спуск со ступеней вниз. Без stick капсула
    /// отрывается на каждом крае (кадры airborne); со stick
    /// (distance 0.35 > ступень 0.3) остаётся на земле почти всегда.
    #[test]
    fn stick_to_floor_holds_on_descent() {
        let descend = |stick: bool| {
            let mut ps = world_with_floor();
            // Три уступа вниз по 0.3 каждые 0.5 м, старт сверху.
            for i in 0..3 {
                let top = 1.0 - 0.3 * i as f32;
                add_box(
                    &mut ps,
                    Vec3::new(0.25 + 0.5 * i as f32, top / 2.0, 0.0),
                    Vec3::new(0.25, top / 2.0, 1.0),
                    Quat::IDENTITY,
                    MotionType::Static,
                );
            }
            let mut settings = CharacterSettings::default();
            if stick {
                settings.stick_to_floor = true;
                settings.stick_distance = 0.35;
            }
            // Старт стоя на первой платформе (топ y=1.0, центр x=0.25).
            let mut pos = Vec3::new(0.25, 1.51, 0.0);
            let mut airborne = 0;
            for _ in 0..180 {
                let m = ps.move_capsule_ex(
                    None,
                    pos,
                    Vec3::new(1.5 * DT, -9.81 * DT, 0.0),
                    0.2,
                    0.3,
                    DT,
                    &settings,
                );
                pos += m.delta;
                if !m.grounded {
                    airborne += 1;
                }
            }
            airborne
        };
        let air_free = descend(false);
        let air_stick = descend(true);
        assert!(
            air_stick < air_free,
            "stick-to-floor режет отрывы: {air_stick} vs {air_free}"
        );
        assert!(
            air_free >= 3,
            "контрольный прогон реально отрывается: {air_free}"
        );
        assert!(air_stick <= 2, "почти всегда на земле: {air_stick}/180");
    }

    /// Наследование движения платформы: kinematic-платформа едет +X,
    /// персонаж стоит. ground_body отчёта хода указывает платформу —
    /// вызывающий (app-слой) добавляет её frame_delta к позиции,
    /// персонаж едет вместе (тот же механизм, что ground_delta).
    #[test]
    fn moving_platform_carries_character() {
        let mut ps = world_with_floor();
        // Платформа: верх на y=0.2, едет +X со скоростью 1 м/с.
        let plat = add_box(
            &mut ps,
            Vec3::new(0.0, 0.1, 0.0),
            Vec3::new(0.5, 0.1, 0.5),
            Quat::IDENTITY,
            MotionType::Kinematic,
        );
        let mut pos = Vec3::new(0.0, 0.75, 0.0);
        // Оседаем на платформу.
        for _ in 0..90 {
            let m = ps.move_capsule_ex(
                None,
                pos,
                Vec3::new(0.0, -9.81 * DT, 0.0),
                0.2,
                0.3,
                DT,
                &CharacterSettings::default(),
            );
            pos += m.delta;
        }
        assert!(pos.y < 0.85, "осел на платформу: y = {}", pos.y);
        let mut rel_x = pos.x;
        for _ in 0..90 {
            // Платформа едет: kinematic-поза на следующий шаг.
            let plat_pos = ps.body(plat).unwrap().position;
            ps.set_kinematic_pose(
                plat,
                plat_pos + Vec3::new(1.0 * DT, 0.0, 0.0),
                Quat::IDENTITY,
            );
            ps.step(DT);
            // Наследование, как в app-слое: персонаж на носителе
            // получает его прирост позы за шаг.
            let carry = ps.body_frame_delta(plat).unwrap_or(Vec3::ZERO);
            let m = ps.move_capsule_ex(
                None,
                pos,
                carry + Vec3::new(0.0, -9.81 * DT, 0.0),
                0.2,
                0.3,
                DT,
                &CharacterSettings::default(),
            );
            assert!(m.grounded, "едет на платформе");
            assert_eq!(m.ground_body, Some(plat), "опора — платформа");
            pos += m.delta;
            rel_x = pos.x - ps.body(plat).unwrap().position.x;
        }
        assert!(
            rel_x.abs() < 0.08,
            "относительное положение на платформе: {rel_x}"
        );
    }

    /// Crouch: коридор с потолком на y=1.1. Стоя (капсула 1.0 высотой
    /// от ног до 1.6) не пройти, пригнувшись (half_height 0.25,
    /// высота 0.9) — проход; попытка выпрямиться под потолком жмёт
    /// капсулу вниз без проникновения.
    #[test]
    fn crouch_walks_under_ceiling() {
        let mut ps = world_with_floor();
        // Коридор: стены по бокам не нужны — только потолок x∈[0,3].
        add_box(
            &mut ps,
            Vec3::new(1.5, 1.1 + 0.1, 0.0),
            Vec3::new(1.5, 0.1, 1.0),
            Quat::IDENTITY,
            MotionType::Static,
        );
        // Стоя: не проходит (прижимает к полу, x остаётся малым).
        let mut pos = Vec3::new(-0.5, 0.9, 0.0);
        for _ in 0..120 {
            let m = ps.move_capsule_ex(
                None,
                pos,
                Vec3::new(2.0 * DT, -9.81 * DT, 0.0),
                0.2,
                0.5,
                DT,
                &CharacterSettings::default(),
            );
            pos += m.delta;
        }
        assert!(pos.x < 0.6, "стоя потолок не пройти: x = {}", pos.x);
        // Пригнувшись: проходит коридор.
        let mut pos = Vec3::new(-0.5, 0.55, 0.0);
        for _ in 0..240 {
            let m = ps.move_capsule_ex(
                None,
                pos,
                Vec3::new(2.0 * DT, -9.81 * DT, 0.0),
                0.2,
                0.25,
                DT,
                &CharacterSettings::default(),
            );
            pos += m.delta;
        }
        assert!(pos.x > 2.5, "пригнувшись коридор пройден: x = {}", pos.x);
        assert!(
            pos.y - 0.25 - 0.2 < 1.1 + 0.01,
            "капсула не проникает в потолок: верх = {}",
            pos.y + 0.25 + 0.2
        );
    }
}
