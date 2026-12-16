// Populate existing Shader Graph camera/shadow draw slots with GPU Object IDs.
// Each command describes a contiguous tile/local-ID interval.
struct Span {
    first_object: u32,
    first_candidate: u32,
    output_word: u32,
    count: u32,
};
@group(0) @binding(0) var<storage, read> spans: array<Span>;
@group(0) @binding(1) var<storage, read_write> draw_lists: array<u32>;

@compute @workgroup_size(64)
fn cs_scatter_graph_indices(@builtin(global_invocation_id) id: vec3u) {
    // The host dispatches exactly N rows in y; each row is at most 256 entries.
    let command = spans[id.y];
    if (id.x >= command.count) { return; }
    draw_lists[command.output_word + id.x] =
        command.first_object + command.first_candidate + id.x;
}
