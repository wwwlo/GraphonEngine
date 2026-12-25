//! One typed catalog for wire values, blending and inspector widgets.
use crate::scene::LocalEffect;
use graphon_render::{
    shader_graph::{SgInt, SgParamValue as Value},
    snapshot::PostSettingsSnapshot as Post,
    SharpenDeblurMode,
};

pub(crate) struct PostField {
    pub effect: LocalEffect,
    pub key: &'static str,
    pub label: &'static str,
    /// Some(neutral) identifies the effect's *output gain*, not a tuning parameter.
    pub neutral: Option<f32>,
    pub read: fn(&Post) -> Value,
    pub write: fn(&mut Post, &Value),
}
fn mode_index(mode: SharpenDeblurMode) -> i32 {
    use SharpenDeblurMode::*;
    match mode {
        Legacy => 0,
        Off => 1,
        Sharpen => 2,
        Deblur => 3,
    }
}
pub(crate) fn mode_value(i: i32) -> SharpenDeblurMode {
    use SharpenDeblurMode::*;
    match i {
        0 => Legacy,
        2 => Sharpen,
        3 => Deblur,
        _ => Off,
    }
}

macro_rules! get_value {
    (Scalar,$v:expr) => {
        Value::Scalar($v)
    };
    (Color,$v:expr) => {
        Value::Vec3($v)
    };
    (Vec2,$v:expr) => {
        Value::Vec2($v)
    };
    (Int,$v:expr) => {
        Value::Int(SgInt($v as i32))
    };
    (Flag,$v:expr) => {
        Value::Bool($v)
    };
    (Mode,$v:expr) => {
        Value::Int(SgInt(mode_index($v)))
    };
}
macro_rules! set_value {
    (Scalar,$dst:expr,$v:ident) => {
        if let Value::Scalar(x) = $v {
            if x.is_finite() {
                $dst = *x;
            }
        }
    };
    (Color,$dst:expr,$v:ident) => {
        if let Value::Vec3(x) = $v {
            if x.iter().all(|n| n.is_finite()) {
                $dst = *x;
            }
        }
    };
    (Vec2,$dst:expr,$v:ident) => {
        if let Value::Vec2(x) = $v {
            if x.iter().all(|n| n.is_finite()) {
                $dst = *x;
            }
        }
    };
    (Int,$dst:expr,$v:ident) => {
        if let Value::Int(SgInt(x)) = $v {
            if *x >= 0 {
                $dst = *x as u32;
            }
        }
    };
    (Flag,$dst:expr,$v:ident) => {
        if let Value::Bool(x) = $v {
            $dst = *x;
        }
    };
    (Mode,$dst:expr,$v:ident) => {
        if let Value::Int(SgInt(x)) = $v {
            if (0..=3).contains(x) {
                $dst = mode_value(*x);
            }
        }
    };
}
macro_rules! field {
    ($fx:ident, $ty:ident, $field:ident $(.$sub:ident)?, $label:literal, $neutral:expr) => {
        PostField { effect:LocalEffect::$fx, key:concat!(stringify!($field) $(,".",stringify!($sub))?), label:$label,
            neutral:$neutral, read: |p|get_value!($ty,p.$field $(.$sub)?),
            write: |p,v|{ set_value!($ty,p.$field $(.$sub)?,v); },
        }
    };
}
pub(crate) const POST_FIELDS: &[PostField] = &[
    field!(Bloom, Scalar, bloom_threshold, "Порог", None),
    field!(Bloom, Scalar, bloom_knee, "Мягкость порога", None),
    field!(Bloom, Scalar, bloom_intensity, "Интенсивность", Some(0.0)),
    field!(Bloom, Scalar, bloom_spread, "Радиус", None),
    field!(
        Flares,
        Scalar,
        anamorphic_intensity,
        "Анаморфная сила",
        Some(0.0)
    ),
    field!(
        Flares,
        Scalar,
        anamorphic_threshold,
        "Анаморфный порог",
        None
    ),
    field!(Flares, Scalar, flare_intensity, "Интенсивность", Some(0.0)),
    field!(Flares, Scalar, flare_ghosts, "Количество бликов", None),
    field!(Flares, Scalar, flare_halo, "Ореол", None),
    field!(Flares, Scalar, flare_occlusion, "Окклюзия", None),
    field!(
        DepthOfField,
        Scalar,
        dof_focus_dist,
        "Дистанция фокуса",
        None
    ),
    field!(DepthOfField, Scalar, dof_range, "Диапазон", None),
    field!(
        DepthOfField,
        Scalar,
        dof_max_coc,
        "Предел размытия",
        Some(0.0)
    ),
    field!(DepthOfField, Scalar, dof_radius, "Радиус", None),
    field!(AutoExposure, Scalar, auto_exposure, "Адаптация", Some(0.0)),
    field!(AutoExposure, Scalar, exposure_key, "Ключ экспозиции", None),
    field!(AutoExposure, Scalar, metering_center, "Вес центра", None),
    field!(AutoExposure, Scalar, exposure_min, "Минимум", None),
    field!(AutoExposure, Scalar, exposure_max, "Максимум", None),
    field!(AutoExposure, Scalar, adapt_speed_up, "Скорость роста", None),
    field!(
        AutoExposure,
        Scalar,
        adapt_speed_down,
        "Скорость спада",
        None
    ),
    field!(ColorGrade, Scalar, saturation, "Насыщенность", Some(1.0)),
    field!(ColorGrade, Scalar, contrast, "Контраст", Some(1.0)),
    field!(ColorGrade, Scalar, temperature, "Температура", Some(0.0)),
    field!(ChromaticAberration, Scalar, ca_strength, "Сила", Some(0.0)),
    field!(Grain, Scalar, grain_intensity, "Интенсивность", Some(0.0)),
    field!(Grain, Scalar, grain_size, "Размер", None),
    field!(Pixelate, Scalar, pixelate, "Размер пикселя", Some(0.0)),
    field!(Vignette, Scalar, vignette_strength, "Сила", Some(0.0)),
    field!(Vignette, Scalar, vignette_roundness, "Округлость", None),
    field!(Vignette, Scalar, vignette_softness, "Мягкость", None),
    field!(Vignette, Color, vignette_color, "Цвет", None),
    field!(Purkinje, Scalar, purkinje, "Сила", Some(0.0)),
    field!(Purkinje, Scalar, purkinje_threshold, "Порог", None),
    field!(Daltonize, Scalar, daltonize, "Сила", Some(0.0)),
    field!(Bands, Scalar, bands, "Ширина", Some(0.0)),
    field!(NightVision, Scalar, night_vision, "Сила", Some(0.0)),
    field!(Thermal, Scalar, thermal, "Сила", Some(0.0)),
    field!(Frame, Scalar, frame_width, "Ширина", Some(0.0)),
    field!(GodRays, Scalar, godrays_strength, "Сила", Some(0.0)),
    field!(
        MotionBlur,
        Scalar,
        motion_blur.shutter_angle,
        "Затвор (°)",
        Some(0.0)
    ),
    field!(
        MotionBlur,
        Scalar,
        motion_blur.max_pixels,
        "Предел размытия",
        None
    ),
    field!(MotionBlur, Int, motion_blur.samples, "Выборки", None),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.focus_distance_m,
        "Дистанция фокуса",
        None
    ),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.focal_length_mm,
        "Фокусное расстояние",
        None
    ),
    field!(BokehDof, Scalar, bokeh_dof.f_number, "Диафрагма", None),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.sensor_width_mm,
        "Ширина сенсора",
        None
    ),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.max_radius_px,
        "Макс. радиус",
        Some(0.0)
    ),
    field!(BokehDof, Int, bokeh_dof.blade_count, "Лепестки", None),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.blade_curvature,
        "Округлость",
        None
    ),
    field!(
        BokehDof,
        Scalar,
        bokeh_dof.blade_rotation_deg,
        "Поворот",
        None
    ),
    field!(BokehDof, Int, bokeh_dof.samples, "Выборки", None),
    field!(
        LocalExposure,
        Scalar,
        local_exposure.strength,
        "Сила",
        Some(0.0)
    ),
    field!(LocalExposure, Scalar, local_exposure.shadows, "Тени", None),
    field!(
        LocalExposure,
        Scalar,
        local_exposure.highlights,
        "Света",
        None
    ),
    field!(LocalExposure, Scalar, local_exposure.detail, "Детали", None),
    field!(
        LocalExposure,
        Scalar,
        local_exposure.max_ev,
        "Предел EV",
        None
    ),
    field!(Lut3d, Scalar, lut3d.intensity, "Интенсивность", Some(0.0)),
    field!(
        Kuwahara,
        Scalar,
        kuwahara.strength,
        "Сила фильтра",
        Some(0.0)
    ),
    field!(Kuwahara, Int, kuwahara.radius, "Радиус", None),
    field!(
        LensDirt,
        Scalar,
        lens_dirt.intensity,
        "Интенсивность",
        Some(0.0)
    ),
    field!(
        LensDistortion,
        Scalar,
        lens_distortion.strength,
        "Сила искажения",
        Some(0.0)
    ),
    field!(
        LensDistortion,
        Scalar,
        lens_distortion.zoom,
        "Масштаб",
        Some(1.0)
    ),
    field!(
        LensDistortion,
        Vec2,
        lens_distortion.center,
        "Оптический центр",
        None
    ),
    field!(
        LensDistortion,
        Flag,
        lens_distortion.auto_crop,
        "Автокадрирование",
        None
    ),
    field!(
        AnamorphicStreaks,
        Scalar,
        anamorphic_streaks.intensity,
        "Интенсивность",
        Some(0.0)
    ),
    field!(
        AnamorphicStreaks,
        Scalar,
        anamorphic_streaks.length_px,
        "Длина",
        None
    ),
    field!(
        AnamorphicStreaks,
        Scalar,
        anamorphic_streaks.threshold,
        "Порог HDR",
        None
    ),
    field!(
        AnamorphicStreaks,
        Scalar,
        anamorphic_streaks.knee,
        "Мягкость порога",
        None
    ),
    field!(
        AnamorphicStreaks,
        Scalar,
        anamorphic_streaks.angle_deg,
        "Угол",
        None
    ),
    field!(
        AnamorphicStreaks,
        Color,
        anamorphic_streaks.tint,
        "Оттенок",
        None
    ),
    field!(
        SharpenDeblur,
        Scalar,
        sharpen_deblur.strength,
        "Сила",
        Some(0.0)
    ),
    field!(
        SharpenDeblur,
        Scalar,
        sharpen_deblur.radius_px,
        "Радиус",
        None
    ),
    field!(
        SharpenDeblur,
        Scalar,
        sharpen_deblur.noise_floor,
        "Порог шума",
        None
    ),
    field!(SharpenDeblur, Mode, sharpen_deblur.mode, "Режим", None),
    field!(Dlaa, Scalar, dlaa_strength, "Сила", Some(0.0)),
    field!(Smaa, Scalar, smaa_threshold, "Порог", None),
    field!(Smaa, Scalar, smaa_strength, "Сила", Some(0.0)),
];
