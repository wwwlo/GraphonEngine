//! Профилирование шага (В2-12): разбивка `PhysicsSystem::step` по фазам
//! (время, мкс) + счётчики нагрузки (пары, manifold'ы, точки контактов,
//! острова). Собирается только в `step_profile` — горячий путь `step`
//! несёт одну лишнюю ветку `Option` на фазу.

/// Разбивка одного шага по фазам и счётчики нагрузки.
///
/// Фазы — в порядке выполнения; `*_us` — время фазы в микросекундах.
/// `total_us` меряется снаружи фаз (включает frozen-путь и накладные
/// расходы), поэтому `phase_sum_us()` ≤ `total_us`.
#[derive(Clone, Copy, Debug, Default)]
pub struct StepStats {
    /// Кинематик-позы + интеграция скоростей (гравитация, силы канала).
    pub integrate_us: f64,
    /// Обновление AABB-дерева + сбор пар broad phase.
    pub broad_us: f64,
    /// Narrow phase: manifold'ы пар.
    pub narrow_us: f64,
    /// Острова (union-find), пробуждение контактами.
    pub islands_us: f64,
    /// Подготовка контактов (warm start) + актуаторы джойнтов.
    pub prepare_us: f64,
    /// Солвер скоростей по островам.
    pub solve_velocity_us: f64,
    /// Счётчики сна и засыпание островов.
    pub sleep_us: f64,
    /// События Started/Stopped.
    pub events_us: f64,
    /// Интеграция поз (+ CCD-откат против мешей).
    pub integrate_pos_us: f64,
    /// Позиционный проход по островам.
    pub solve_position_us: f64,
    /// Финал: frame_delta, кэш warm starting, derived.
    pub finalize_us: f64,
    /// Весь шаг целиком (меряется в `step_profile` вокруг `step_impl`).
    pub total_us: f64,

    /// Пар broad phase после фильтра слоёв.
    pub pairs: usize,
    /// Manifold'ов узкой фазы.
    pub manifolds: usize,
    /// Контактных точек, ушедших в солвер.
    pub contact_points: usize,
    /// Островов всего.
    pub islands: usize,
    /// Бодрствующих островов (решались в солвере).
    pub active_islands: usize,
    /// Живых динамических тел не во сне.
    pub active_bodies: usize,
    /// Событий контактов за шаг.
    pub events: usize,
    /// Шаг прошёл frozen-путём (все спят, сцена не менялась).
    pub frozen: bool,
}

impl StepStats {
    /// Сумма фазовых времён (≤ total_us).
    pub fn phase_sum_us(&self) -> f64 {
        self.integrate_us
            + self.broad_us
            + self.narrow_us
            + self.islands_us
            + self.prepare_us
            + self.solve_velocity_us
            + self.sleep_us
            + self.events_us
            + self.integrate_pos_us
            + self.solve_position_us
            + self.finalize_us
    }

    /// Запись времени фазы по индексу (0..11 — порядок полей выше).
    pub(crate) fn set_phase(&mut self, idx: usize, elapsed: std::time::Duration) {
        let us = elapsed.as_micros() as f64;
        match idx {
            0 => self.integrate_us = us,
            1 => self.broad_us = us,
            2 => self.narrow_us = us,
            3 => self.islands_us = us,
            4 => self.prepare_us = us,
            5 => self.solve_velocity_us = us,
            6 => self.sleep_us = us,
            7 => self.events_us = us,
            8 => self.integrate_pos_us = us,
            9 => self.solve_position_us = us,
            10 => self.finalize_us = us,
            _ => debug_assert!(false, "неизвестная фаза {idx}"),
        }
    }

    /// Накопление усредняемых полей (бенч-раннер складывает шаги серий).
    /// Времена складываются, счётчики — тоже (усреднение через `scale`).
    pub fn add_assign(&mut self, o: &StepStats) {
        self.integrate_us += o.integrate_us;
        self.broad_us += o.broad_us;
        self.narrow_us += o.narrow_us;
        self.islands_us += o.islands_us;
        self.prepare_us += o.prepare_us;
        self.solve_velocity_us += o.solve_velocity_us;
        self.sleep_us += o.sleep_us;
        self.events_us += o.events_us;
        self.integrate_pos_us += o.integrate_pos_us;
        self.solve_position_us += o.solve_position_us;
        self.finalize_us += o.finalize_us;
        self.total_us += o.total_us;
        self.pairs += o.pairs;
        self.manifolds += o.manifolds;
        self.contact_points += o.contact_points;
        self.islands += o.islands;
        self.active_islands += o.active_islands;
        self.active_bodies += o.active_bodies;
        self.events += o.events;
    }

    /// Деление накопленного на число шагов (усреднение серии).
    pub fn scale(&mut self, k: f64) {
        self.integrate_us *= k;
        self.broad_us *= k;
        self.narrow_us *= k;
        self.islands_us *= k;
        self.prepare_us *= k;
        self.solve_velocity_us *= k;
        self.sleep_us *= k;
        self.events_us *= k;
        self.integrate_pos_us *= k;
        self.solve_position_us *= k;
        self.finalize_us *= k;
        self.total_us *= k;
        self.pairs = (self.pairs as f64 * k) as usize;
        self.manifolds = (self.manifolds as f64 * k) as usize;
        self.contact_points = (self.contact_points as f64 * k) as usize;
        self.islands = (self.islands as f64 * k) as usize;
        self.active_islands = (self.active_islands as f64 * k) as usize;
        self.active_bodies = (self.active_bodies as f64 * k) as usize;
        self.events = (self.events as f64 * k) as usize;
    }
}
