// Appended to the built-in mesh module. Reuse its exact vertex entry
// points and alpha helpers; stochastic/fade coverage is not an occluder.
@fragment
fn fs_occlusion_depth(in: VsOutGBuffer) {
    let object = instances[in.obj];
    var alpha = 1.0;
    let layer = i32(object.info.w + 0.5);
    if (!(object.params.w > 0.5 && layer == 0)) {
        let tex = textureSample(material_tex, material_sampler, in.uv, layer);
        alpha = alpha_lod_floor(object, in.uv, tex.a);
    }
    alpha = alpha * in.color.a;
    if (object.params6.z > 0.0 ||
        (object.params6.y > 0.5 && object.params3.w > 0.0)) {
        discard;
    }
    alpha_cut(object, alpha, in.world);
}
