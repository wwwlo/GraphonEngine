//! Relative visual weights, shared by graph editors. Units are multiples of
//! the graph's nominal wire thickness; pin sizes and shader data are unchanged.

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum WireDataClass {
    Bool,
    Float,
    Vec2,
    Vec3,
    Vec4,
    Entity,
    Texture,
    Sampler,
    Matrix,
    Exec,
    String,
}

impl WireDataClass {
    pub(crate) const fn width_scale(self) -> f32 {
        match self {
            Self::Bool => 0.80,
            Self::Float => 1.0,
            Self::Vec2 => 1.16,
            Self::Vec3 => 1.33,
            Self::Vec4 => 1.50,
            Self::Entity => 1.65,
            Self::Texture => 1.80,
            Self::Sampler => 1.12,
            Self::Matrix => 1.90,
            Self::Exec => 2.0,
            Self::String => 1.22,
        }
    }
}
