// Both stock capture cameras reverse screen winding (reflection or cubemap X).
// In Off mode flip the raw raster face; specialized one-sided normals are logical.
@fragment
fn fs_pbr_capture(in: VsOutForward, @builtin(front_facing) ff: bool) -> @location(0) vec4f {
    return fs_forward_impl(in, !ff, 1.0);
}
