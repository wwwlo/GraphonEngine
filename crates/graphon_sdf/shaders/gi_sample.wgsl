// Shared local-space GI query. Bind a 4-byte dummy storage buffer for dense fields.
// @3 (optional R32Uint) is used only by entry points calling sdf_gi_material.
// signed=false implies surface distance only; it cannot tell air from solid.
struct GiGridParams { grid_min:vec4f, voxel:vec4f, counts:vec4u };
@group(0) @binding(0) var<uniform> sdf_grid:GiGridParams;
@group(0) @binding(1) var sdf_distance:texture_3d<f32>;
@group(0) @binding(2) var<storage,read> sdf_pages:array<u32>;
@group(0) @binding(3) var sdf_material_ids:texture_3d<u32>;
struct SdfFootprint { base:vec3i, valid:u32, weights:vec3f };
struct GiSdfSample { normal:vec3f, distance:f32, safe_step:f32, valid:u32, normal_valid:u32 };
fn sdf_footprint(p:vec3f)->SdfFootprint {
    let n=sdf_grid.counts.x;
    let grid=(p-sdf_grid.grid_min.xyz)/sdf_grid.voxel.xyz;
    let bad=SdfFootprint(vec3i(0),0u,vec3f(0));
    if !all(grid>=vec3f(0)) || !all(grid<=vec3f(f32(n))){return bad;}
    let lattice=grid-0.5;
    let base=clamp(vec3i(floor(lattice)),vec3i(0),vec3i(i32(n)-2));
    let weights=clamp(lattice-vec3f(base),vec3f(0),vec3f(1));
    let side=sdf_grid.counts.y;
    if side==0u {return SdfFootprint(base,1u,weights);}
    let brick=min(vec3u(grid),vec3u(n-1u))/8u;
    let vside=n/8u;
    let index=brick.x+vside*(brick.y+vside*brick.z);
    let page=sdf_pages[index];
    if page==0xffffffffu {return bad;}
    let physical=vec3u(page%side,(page/side)%side,page/(side*side));
    // The full 2x2x2 footprint is in the same page, including its 1-voxel halo.
    return SdfFootprint(vec3i(physical*10u+1u)+base-vec3i(brick*8u),1u,weights);
}
fn sdf_gi_query(p:vec3f)->GiSdfSample{
    let f=sdf_footprint(p);
    if f.valid==0u{return GiSdfSample(vec3f(0),0.0,0.0,0u,0u);}
    var d:array<f32,8>;
    for(var i=0u;i<8u;i++){let offset=vec3i(vec3u(i&1u,(i>>1u)&1u,i>>2u));d[i]=textureLoad(sdf_distance,f.base+offset,0).x;}
    let w=f.weights;
    let x00=mix(d[0],d[1],w.x);let x10=mix(d[2],d[3],w.x);
    let x01=mix(d[4],d[5],w.x);let x11=mix(d[6],d[7],w.x);
    let z0=mix(x00,x10,w.y);let z1=mix(x01,x11,w.y);
    let distance=mix(z0,z1,w.z);
    let grad=vec3f(mix(mix(d[1]-d[0],d[3]-d[2],w.y),mix(d[5]-d[4],d[7]-d[6],w.y),w.z),
                   mix(x10-x00,x11-x01,w.z),z1-z0)/sdf_grid.voxel.xyz;
    let magnitude=length(grad);
    let valid_normal=magnitude>0.25 && magnitude<2.0;
    var normal=vec3f(0);if valid_normal{normal=grad/magnitude;}
    // For a regular signed/unsigned distance function the Lipschitz bound is 1.
    // Each tap lies within one voxel diagonal. Include half quantization and a
    // local-coordinate floating-point allowance. This is NOT a hit epsilon.
    let diag=length(sdf_grid.voxel.xyz);
    let mag=abs(p)+sdf_grid.voxel.xyz*f32(sdf_grid.counts.x);
    let errors=diag+(abs(distance)+diag)*0.000977+0.00000006+max(max(mag.x,mag.y),mag.z)*0.00000382;
    return GiSdfSample(normal,distance,max(distance-errors,0.0),1u,u32(valid_normal));
}
// A uniform neighborhood is an advisory voxel material, NOT an exact triangle hit: a subvoxel detail may be absent from every tap.
// Mixed/unknown taps require refinement; exact hit materials always require source geometry.
fn sdf_gi_material(p:vec3f)->u32 {
    if sdf_grid.counts.w==0u{return 0xffffffffu;}
    let f=sdf_footprint(p); if f.valid==0u{return 0xffffffffu;}
    let id=textureLoad(sdf_material_ids,f.base,0).x;
    for(var i=1u;i<8u;i++){
        let o=vec3i(vec3u(i&1u,(i>>1u)&1u,i>>2u));
        if textureLoad(sdf_material_ids,f.base+o,0).x!=id{return 0xffffffffu;}
    }
    return id;
}
