// Legacy APV bindings for light/trace. Shared sampling math also serves
// the directional hybrid apply, where group 1 is already occupied.
#import "probe_sampling.wgsl"

@group(1) @binding(10) var<uniform> probe_table: ProbeTable;
@group(1) @binding(11) var<storage, read> probe_sh: array<f32>;
