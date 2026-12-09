use graphon_deform::sdf::{SdfMesh,SdfResolution,OpenMeshPolicy,SdfAsset,MESH_TO_SDF,VOXEL_SDF};

const V:[[f32;3];4]=[[0.,0.,0.],[1.,0.,0.],[0.,1.,0.],[0.,0.,1.]];
const F:[[u32;3];4]=[[0,2,1],[0,1,3],[0,3,2],[1,2,3]];
#[test]
fn memory_sizes() {
    for (r,bytes) in [(SdfResolution::R32,262144),(SdfResolution::R64,2097152),(SdfResolution::R128,16777216),(SdfResolution::R256,134217728)] {assert_eq!(r.bytes(),bytes);}
}
#[test]
fn closed_and_open_policy() {
    let a=SdfMesh::prepare(&V,&F,SdfResolution::R32,0.1,OpenMeshPolicy::Reject).unwrap();
    assert!(a.signed);
    assert!(SdfMesh::prepare(&V,&F[..3],SdfResolution::R32,0.1,OpenMeshPolicy::Reject).is_err());
    let b=SdfMesh::prepare(&V,&F[..3],SdfResolution::R32,0.1,OpenMeshPolicy::UnsignedShell).unwrap();
    assert!(!b.signed);assert_ne!(a.key,b.key);
    assert_ne!(a.key,SdfMesh::prepare(&V,&F,SdfResolution::R64,0.1,OpenMeshPolicy::Reject).unwrap().key);
}
#[test]
fn asset_roundtrip_and_corruption() {
    let m=SdfMesh::prepare(&V,&F,SdfResolution::R32,0.1,OpenMeshPolicy::Reject).unwrap();
    let a=SdfAsset{bounds:m.bounds,resolution:m.resolution,signed:m.signed,key:m.key,texels:vec![0;m.resolution.bytes() as usize]};
    let mut bytes=a.encode().unwrap();
    let b=SdfAsset::decode(&bytes).unwrap();
    assert_eq!(a.key,b.key);assert_eq!(a.texels,b.texels);
    *bytes.last_mut().unwrap()=1;
    assert!(SdfAsset::decode(&bytes).is_err());
}
#[test]
fn shaders_validate() {
    for source in [MESH_TO_SDF,VOXEL_SDF] {
        let module=naga::front::wgsl::parse_str(source).unwrap();
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(),naga::valid::Capabilities::all()).validate(&module).unwrap();
    }
}
