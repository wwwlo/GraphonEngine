// Автоэкспозиция (Eye Adaptation, Beautify): замер средней яркости экрана
// (512 регулярных проб), адаптация к key-значению с раздельными скоростями
// и клампами. Состояние — storage-буфер (adapted живёт между кадрами);
// композит читает adapted, когда post.exposure.x > AUTO_EXPOSURE_THRESHOLD
// (snapshot.rs — единый порог для пасса и ветки композита).

#import "common.wgsl"

struct ExposureState {
    adapted: f32, // текущая экспозиция (инициализация 1.0)
    pad0: f32,
    pad1: f32,
    pad2: f32,
}

@group(1) @binding(0) var src: texture_2d<f32>;
@group(1) @binding(1) var lin: sampler;
@group(1) @binding(2) var<storage, read_write> state: ExposureState;

var<workgroup> lum_shared: array<f32, 64>;
var<workgroup> w_shared: array<f32, 64>;

@compute @workgroup_size(64)
fn cs_exposure(@builtin(global_invocation_id) gid: vec3u) {
    // 64 потока × 8 проб: аддитивная последовательность золотого сечения —
    // проба покрывает экран равномерно без текстур шума.
    let thread = f32(gid.x);
    var sum = 0.0;
    var wsum = 0.0;
    for (var i = 0u; i < 8u; i++) {
        let k = thread * 8.0 + f32(i) + 0.5;
        let uv = vec2f(fract(k * 0.7548776662), fract(k * 0.5698402909));
        let c = textureSampleLevel(src, lin, uv, 0.0).rgb;
        let l = dot(c, vec3f(0.2126, 0.7152, 0.0722));
        // Замер: полный кадр или центрально-взвешенный (post.exposure.z).
        var w = 1.0;
        if (post.exposure.z > 0.5) {
            w = saturate(1.4 - length(uv - 0.5));
        }
        sum += l * w;
        wsum += w;
    }
    lum_shared[gid.x] = sum;
    w_shared[gid.x] = wsum;
    workgroupBarrier();

    // Редукция потоком 0 (64 элемента — один поток, сетка крошечная).
    if (gid.x == 0u) {
        var total = 0.0;
        var wtotal = 0.0;
        for (var i = 0u; i < 64u; i++) {
            total += lum_shared[i];
            wtotal += w_shared[i];
        }
        let avg = max(total / max(wtotal, 1e-6), 1e-6);
        // key / avg — целевая экспозиция; адаптация экспонентой по dt.
        let goal = post.exposure.y / avg;
        let speed = select(post.adapt.z, post.adapt.w, goal < state.adapted);
        if frame.dither.y > 1.5 {
            state.adapted = clamp(goal,post.adapt.x,post.adapt.y);
            return;
        }
        let alpha = 1.0 - exp(-max(speed, 1e-4) * max(post.exposure.w, 1e-4));
        var next = state.adapted + (goal - state.adapted) * alpha;
        next = clamp(next, post.adapt.x, post.adapt.y);
        state.adapted = next;
    }
}
