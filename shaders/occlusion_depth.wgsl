// Appended to the built-in mesh module. Reuse its exact vertex entry
// points and alpha helpers; hashed coverage uses only its phase-invariant opaque core; fade is not an occluder.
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
    // Fade depends on scene depth and cannot enter the conservative Hi-Z.
    // Hashed alpha is allowed only through its phase-invariant opaque core.
    if (object.params6.z > 0.0) {
        discard;
    }
    occlusion_alpha_cut(object, alpha);
}
