//! Debug view modes — режимы отладочного вывода (урок Flax: самый дешёвый
//! инструмент отладки рендера, поэтому встроены с первого дня).
//!
//! `Tab` в graphon_app циклит режимы. Пока режим влияет только на лог/шейдер
//! blit-пасса; с фазы 1 каждый режим переключает источник вывода
//! (каналы GBuffer, глубина, LightBuffer и т.д.).

/// Режим отладочного просмотра кадра.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DebugView {
    Final,
    Unlit,
    Depth,
    Normals,
    LightBuffer,
    GBuffer0,
    GBuffer1,
    GBuffer2,
    Ssao,
    Velocity,
    MaterialMask,
    Gi,
    /// Накопленное теневое поле (выход shadow_taa): 0 = тень, 1 = свет.
    ShadowVis,
    /// Каскадные полосы (k→цвет) × затенённость — границы каскадов и тень разом.
    ShadowCascades,
    /// Path-трассировщик (webray-style): прогрессивное накопление, тени и
    /// затенение из light transport. Сходимость при неподвижной камере.
    PathTrace,
    /// SSRTGI-дебаг: класс попадания луча (зелёный = экран, синий = прокси,
    /// красный = небо), тепловой оттенок = дистанция.
    GiHits,
    /// SSRTGI-дебаг: направления косинус-лучей как нормали (базис/шум).
    GiRays,
    /// SSRTGI-дебаг: сырой радианс попадания (Рейнхард-превью) — светлячки
    /// и экранность сэмплинга.
    GiScene,
    /// SSRTGI-дебаг: изолированный вклад GI на полном разрешении (после фильтра).
    GiIndirect,
    /// SSRTGI-дебаг: вклад GI без 3×3-фильтра апсемпла (сравнение с GiIndirect).
    GiRaw,
    /// Изолированный вклад webray-непрямого освещения (фаза 5e): в этом
    /// режиме накопитель pathtrace.wgsl копит только непрямое.
    Indirect,
}

impl DebugView {
    pub const ALL: [DebugView; 21] = [
        DebugView::Final,
        DebugView::Unlit,
        DebugView::Depth,
        DebugView::Normals,
        DebugView::LightBuffer,
        DebugView::GBuffer0,
        DebugView::GBuffer1,
        DebugView::GBuffer2,
        DebugView::Ssao,
        DebugView::Velocity,
        DebugView::MaterialMask,
        DebugView::Gi,
        DebugView::ShadowVis,
        DebugView::ShadowCascades,
        DebugView::PathTrace,
        DebugView::GiHits,
        DebugView::GiRays,
        DebugView::GiScene,
        DebugView::GiIndirect,
        DebugView::GiRaw,
        DebugView::Indirect,
    ];

    pub fn next(self) -> Self {
        let i = Self::ALL.iter().position(|v| *v == self).unwrap_or(0);
        Self::ALL[(i + 1) % Self::ALL.len()]
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DebugView::Final => "final",
            DebugView::Unlit => "unlit",
            DebugView::Depth => "depth",
            DebugView::Normals => "normals",
            DebugView::LightBuffer => "light_buffer",
            DebugView::GBuffer0 => "gbuffer0",
            DebugView::GBuffer1 => "gbuffer1",
            DebugView::GBuffer2 => "gbuffer2",
            DebugView::Ssao => "ssao",
            DebugView::Velocity => "velocity",
            DebugView::MaterialMask => "material_mask",
            DebugView::Gi => "gi",
            DebugView::ShadowVis => "shadow_vis",
            DebugView::ShadowCascades => "shadow_cascades",
            DebugView::PathTrace => "path_trace",
            DebugView::GiHits => "gi_hits",
            DebugView::GiRays => "gi_rays",
            DebugView::GiScene => "gi_scene",
            DebugView::GiIndirect => "gi_indirect",
            DebugView::GiRaw => "gi_raw",
            DebugView::Indirect => "indirect",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::DebugView;

    #[test]
    fn cycles_through_all_modes() {
        let mut v = DebugView::Final;
        for _ in 0..DebugView::ALL.len() {
            v = v.next();
        }
        assert_eq!(v, DebugView::Final);
    }
}
