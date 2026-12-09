use bytemuck::{Pod, Zeroable};

/// WGSL vec4 and vec2 storage records; padding is explicit.
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct Float4(pub [f32; 4]);
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct Uint4(pub [u32; 4]);
#[repr(C, align(8))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct Uint2(pub [u32; 2]);
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Pod, Zeroable)]
pub struct TetDmInv(pub [Float4; 3]);

pub type PositionMass = Float4;
pub type RestPositionLayer = Float4;
pub type VelocityPin = Float4;
pub type Face = Uint4;
pub type FaceDmInv = Float4;
pub type Hinge = Uint4;
pub type Edge = Uint2;
pub type Tet = Uint4;
pub type TetMaterial = Float4;
pub type PinTarget = Float4;
pub type ContactPair = Uint2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct DispatchArgs {
    pub x: u32,
    pub y: u32,
    pub z: u32,
    pub pad: u32,
}
#[repr(C, align(16))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Pod, Zeroable)]
pub struct ContactDispatch {
    pub vt: DispatchArgs,
    pub ee: DispatchArgs,
}
impl ContactDispatch {
    pub const VT_OFFSET: u64 = 0;
    pub const EE_OFFSET: u64 = 16;
    pub fn from_counts(
        vt: u32,
        ee: u32,
        max_vt: u32,
        max_ee: u32,
        limit: u32,
    ) -> Result<Self, &'static str> {
        fn args(count: u32, max: u32, limit: u32) -> Result<DispatchArgs, &'static str> {
            let x = count.min(max).div_ceil(64);
            if x > limit {
                return Err("dispatch limit");
            }
            Ok(DispatchArgs {
                x,
                y: 1,
                z: 1,
                pad: 0,
            })
        }
        Ok(Self {
            vt: args(vt, max_vt, limit)?,
            ee: args(ee, max_ee, limit)?,
        })
    }
}
