// Запекание объёма световых проб (APV этап 1): один тред = одна проба,
// серийный цикл по равномерным направлениям сферы (фибоначчи), трассировка
// по мировому BVH статики (Möller–Trumbore, ПЛОСКИЙ обход узлов без стека),
// шейдинг попадания (emissive + солнце с теневым лучом + точечные NEE с
// теневым лучом + 1 отскок) и проекция радианса на SH L2 со свёрткой
// косинусным ядром (факторы Ramamoorthi: π, 2π/3, π/4 — фолдятся в записанные
// коэффициенты; выборка E(n) = 4π·Σ c_i·Y_i(n), см. probes.wgsl).
// Валидация/сдвиг проб из геометрии и dilation — на CPU (тот же TriBvh,
// probes/bake.rs); тут чистая равномерная сетка.
//
// ГЛАВНАЯ ЛОВУШКА (бисект probe_volume_smoke 2026-11-02): Rust писал
// параметры плоским Vec<f32>, а поля здесь объявлены были u32 — биты f32
// читались как u32 (8.0f = 0x41000000 ≈ 1e9), цикл лучей гнал ~миллиард
// итераций и «вешал» GPU. Поля params — f32, конвертация u32(x+0.5).
// Конструктивно шейдер сознательно консервативен (if-цепочки вместо
// switch, плоский обход BVH без стека, константные границы циклов с
// warp-uniform break) — работает, проверено смоуком; упрощать под
// «драйверный баг» не стоит без перепроверки.
//
// Sky is the selected environment from the submitted bake frame.

const PI: f32 = 3.14159265;

// f32-поля вместо u32: Rust пишет буфер плоским Vec<f32> (биты f32!) —
// объявление u32 читало мусор (8.0f = 0x41000000 как u32 ≈ 1e9, цикл лучей
// гнал миллиард итераций и вешал GPU; бисект probe_volume_smoke 2026-11-02).
struct BakeParams {
    probe_count: f32,
    rays_per_probe: f32,
    bounce: f32,
    tri_count: f32,
    dims: vec4f,      // xyz = число проб по осям
    origin: vec4f,    // xyz = позиция пробы (0,0,0)
    spacing: vec4f,   // xyz = шаг сетки
    sun_dir: vec4f,   // xyz = к солнцу, w = есть-ли-солнце (1/0)
    sun_color: vec4f, // rgb × интенсивность
    light_count: f32,
    pad0: f32,
    pad1: f32,
    sky_gain: f32, // negative: procedural, otherwise selected equirect gain
};

struct BakeLight {
    pos: vec4f,   // xyz = позиция, w = радиус
    color: vec4f, // rgb × интенсивность
};

struct BvhTri {
    a: vec4f,
    b: vec4f,
    c: vec4f,
    albedo: vec4f,   // xyz = альбедо поверхности
    emissive: vec4f, // xyz = emissive (albedo × интенсивность)
};

@group(0) @binding(0) var<uniform> params: BakeParams;
@group(0) @binding(1) var<storage, read> lights: array<BakeLight>;
@group(0) @binding(2) var<storage, read> proxies: array<vec4f>;
@group(0) @binding(3) var<storage, read> bvh_tris: array<BvhTri>;
@group(0) @binding(4) var<storage, read_write> out_sh: array<f32>;

@group(0) @binding(5) var apv_sky_tex: texture_2d<f32>;
@group(0) @binding(6) var apv_sky_sampler: sampler;

fn sky_bake(dir: vec3f) -> vec3f {
    let overlay_on=night_optics.data[7].x>0.;
    let distant=celestial_space(dir,0.015,0.);
    if params.sky_gain < 0.0 {
        return sky_gradient(dir)*select(1.,night_optics.data[7].y,overlay_on)+distant; // Direct analytic sun is sampled separately.
    }
    let texel=sky_texel(apv_sky_tex,apv_sky_sampler,dir);
    return texel.rgb*params.sky_gain+distant*select(1.,texel.a,night_optics.data[7].w>0.);
}

// === Трассировка: мировой BVH, Möller–Trumbore ============================
// Плоский обход ВСЕХ узлов: без стека (см. консерватизм в шапке). Цена
// линейна по узлам, для оффлайн-бейка приемлема.

const T_SCENE: f32 = 200.0;
const BAKE_END: u32 = 0xffffffffu;
// Optional wide path. The default stackless binary path is kept intact
// for low-limit adapters and legacy bake buffers.
fn trace_wide_bake(ro:vec3f,rd:vec3f,limit:f32,tree:vec4u,binary_slots:u32)->vec2f {
    var best=min(limit,T_SCENE);
    var primitive=-1.0;
    var stack:array<u32,80>;
    stack[0]=tree.x;
    var sp=1u;
    while sp>0u {
        sp-=1u;
        let current=stack[sp];
        if current>=binary_slots || binary_slots-current<3u {continue;}
        let n=proxies[current];
        let h=proxies[current+1u];
        if rt_box_entry(ro,rd,n.xyz,h.xyz,1e-4,best)<0.0 {continue;}
        let count=bitcast<u32>(proxies[current+2u].x);
        if count==0u {
            let children=rt_wide_children(0u,tree,current,ro,rd,1e-4,best);
            if children.valid && sp+children.count<=80u {
                for(var k=children.count;k>0u;k-=1u) {
                    stack[sp]=children.nodes[k-1u];sp+=1u;
                }
                continue;
            }
            let left=current+3u;
            if left>=binary_slots || binary_slots-left<3u {continue;}
            let right=bitcast<u32>(proxies[left].w);
            if right<=left || right>=binary_slots || binary_slots-right<3u {continue;}
            let l=rt_box_entry(ro,rd,proxies[left].xyz,proxies[left+1u].xyz,1e-4,best);
            let r=rt_box_entry(ro,rd,proxies[right].xyz,proxies[right+1u].xyz,1e-4,best);
            // Push only hits, far first; the wide stack fits depth <=30.
            if l>=0.0 && r>=0.0 {
                stack[sp]=select(left,right,l<=r);sp+=1u;
                stack[sp]=select(right,left,l<=r);sp+=1u;
            } else if l>=0.0 || r>=0.0 {
                stack[sp]=select(right,left,l>=0.0);sp+=1u;
            }
            continue;
        }
        let first=bitcast<u32>(h.w);
        for(var k=0u;k<count;k+=1u) {
            let tri=bitcast<vec4u>(proxies[first+k]);
            let hit=rt_triangle(ro,rd,proxies[tri.x].xyz,proxies[tri.y].xyz,proxies[tri.z].xyz,1e-4,best);
            if hit.x>0.0 {best=hit.x;primitive=f32(tri.w);}
        }
    }
    return select(vec2f(-1.0),vec2f(best,primitive),primitive>=0.0);
}
fn trace_limit(ro: vec3f, rd: vec3f, limit: f32) -> vec2f {
    let binary_slots=bitcast<u32>(params.pad1);
    if RT_WIDE_ENABLED && binary_slots>0u {
        let tree=rt_wide_tree(0u,binary_slots,bitcast<u32>(params.pad0));
        if tree.y!=0u {return trace_wide_bake(ro,rd,limit,tree,binary_slots);}
    }
    var best=min(limit,T_SCENE);
    var primitive=-1.0;
    var current=bitcast<u32>(params.pad0);
    let slots=arrayLength(&proxies);
    // Exact same preorder/escape-node layout as the runtime BLAS.
    while(current!=BAKE_END && current<slots && slots-current>=3u){
        let n=proxies[current];
        let h=proxies[current+1u];
        let count=bitcast<u32>(proxies[current+2u].x);
        let escape=bitcast<u32>(n.w);
        if(rt_box_entry(ro,rd,n.xyz,h.xyz,1e-4,best)<0.0){current=escape;continue;}
        if(count==0u){current+=3u;continue;}
        let first=bitcast<u32>(h.w);
        for(var k=0u;k<count;k+=1u){
            let tri=bitcast<vec4u>(proxies[first+k]);
            let hit=rt_triangle(ro,rd,proxies[tri.x].xyz,proxies[tri.y].xyz,proxies[tri.z].xyz,1e-4,best);
            if(hit.x>0.0){best=hit.x;primitive=f32(tri.w);}
        }
        current=escape;
    }
    return select(vec2f(-1.0),vec2f(best,primitive),primitive>=0.0);
}
fn trace(ro:vec3f,rd:vec3f)->vec2f {return trace_limit(ro,rd,T_SCENE);}

fn direct_light(p: vec3f, n: vec3f, albedo: vec3f, emissive: vec3f) -> vec3f {
    var rad = emissive;
    let shadow_origin = p + n * 0.01;
    if (params.sun_dir.w > 0.5) {
        let l = params.sun_dir.xyz;
        var vis = 1.0;
        if (trace(shadow_origin, l).x >= 0.0) {
            vis = 0.0;
        }
        rad += albedo / PI * params.sun_color.rgb * max(dot(n, l), 0.0) * vis;
    }
    for (var j = 0u; j < 32u; j++) {
        if (j >= u32(params.light_count + 0.5)) {
            break;
        }
        let pl = lights[j];
        let to_light = pl.pos.xyz - p;
        let dist = length(to_light);
        let r = pl.pos.w;
        if (dist < r) {
            let l = to_light / max(dist, 1.0e-5);
            let ndotl = dot(n, l);
            if (ndotl > 0.0) {
                var vis = 1.0;
                if (trace_limit(shadow_origin, l, dist - 0.01).x >= 0.0) {
                    vis = 0.0;
                }
                // Линейный фоллауф как в point_light_falloff (common.wgsl):
                // сила = (1 - (d/r)²)² до радиуса.
                let k = 1.0 - (dist / r) * (dist / r);
                rad += albedo / PI * ndotl * pl.color.rgb * k * k * vis;
            }
        }
    }
    return rad;
}

// Радианс вдоль первичного луча: попадание — прямой свет (+1 отскок),
// промах — небо.
fn radiance(ro: vec3f, rd: vec3f, ray_k: u32) -> vec3f {
    let hit = trace(ro, rd);
    if (hit.x < 0.0) {
        return sky_bake(rd);
    }
    let tri = bvh_tris[u32(hit.y + 0.5)];
    let n_geo = normalize(cross(tri.b.xyz - tri.a.xyz, tri.c.xyz - tri.a.xyz));
    let p = ro + rd * hit.x;
    var n = n_geo;
    if (dot(n, rd) > 0.0) {
        n = -n; // нормаль к источнику луча (двусторонняя геометрия)
    }
    var rad = direct_light(p, n, tri.albedo.xyz, tri.emissive.xyz);
    if (params.bounce > 0.5) {
        // Вторичный луч: следующее фибоначчи-направление, повёрнутое к
        // нормали (косинус-полусфера аппроксимируется отражением от плоскости).
        var d2 = fib_dir(ray_k + 1u, u32(params.rays_per_probe + 0.5) + 7u);
        if (dot(d2, n) < 0.0) {
            d2 = reflect(d2, n);
            if (dot(d2, n) < 0.0) { d2 = n; }
        }
        let p2 = p + n * 0.01;
        let h2 = trace(p2, d2);
        var inrad = vec3f(0.0);
        if (h2.x >= 0.0) {
            let t2 = bvh_tris[u32(h2.y + 0.5)];
            let n2 = normalize(cross(t2.b.xyz - t2.a.xyz, t2.c.xyz - t2.a.xyz));
            var nn2 = n2;
            if (dot(nn2, d2) > 0.0) { nn2 = -nn2; }
            inrad = direct_light(p2 + d2 * h2.x, nn2, t2.albedo.xyz, t2.emissive.xyz);
        } else {
            inrad = sky_bake(d2);
        }
        rad += tri.albedo.xyz / PI * inrad;
    }
    return rad;
}

// === SH L2 ==================================================================
// Порядок коэффициентов — тот же, что в probe.rs/probes.wgsl:
// [Y00, Y1-1(y), Y10(z), Y11(x), Y2-2(xy), Y2-1(yz), Y20(3z²-1), Y21(xz), Y22(x²-y²)].
// if-цепочка вместо switch (консерватизм из шапки; switch ни при чём —
// корень был в чтении params).
fn sh2_y(i: u32, d: vec3f) -> f32 {
    if (i == 0u) { return 0.282095; }
    if (i == 1u) { return 0.488603 * d.y; }
    if (i == 2u) { return 0.488603 * d.z; }
    if (i == 3u) { return 0.488603 * d.x; }
    if (i == 4u) { return 1.092548 * d.x * d.y; }
    if (i == 5u) { return 1.092548 * d.y * d.z; }
    if (i == 6u) { return 0.315392 * (3.0 * d.z * d.z - 1.0); }
    if (i == 7u) { return 1.092548 * d.x * d.z; }
    return 0.546274 * (d.x * d.x - d.y * d.y);
}

// Косинусное ядро по полосам (Ramamoorthi): l=0 → π, l=1 → 2π/3, l=2 → π/4.
fn sh2_kernel(i: u32) -> f32 {
    if (i == 0u) { return PI; }
    if (i < 4u) { return 2.0 * PI / 3.0; }
    return PI / 4.0;
}

// Равномерное направление сферы (фибоначчи).
fn fib_dir(k: u32, n: u32) -> vec3f {
    let g = 2.3999632; // золотой угол
    let y = 1.0 - 2.0 * (f32(k) + 0.5) / f32(n);
    let r = sqrt(max(0.0, 1.0 - y * y));
    let th = g * f32(k);
    return vec3f(r * cos(th), y, r * sin(th));
}

@compute @workgroup_size(64)
fn cs_bake(@builtin(global_invocation_id) gid: vec3u) {
    let probe = gid.x;
    if (probe >= u32(params.probe_count + 0.5)) {
        return;
    }
    let nx = u32(params.dims.x + 0.5);
    let ny = u32(params.dims.y + 0.5);
    let x = probe % nx;
    let y = (probe / nx) % ny;
    let z = probe / (nx * ny);
    let pos = params.origin.xyz
        + params.spacing.xyz * vec3f(f32(x), f32(y), f32(z));

    // Константная граница + break (см. шапку): n_rays теперь читается
    // корректно, break по warp-uniform условию (uniform — все треды
    // согласны).
    var acc: array<vec3f, 9>;
    let n_rays = u32(params.rays_per_probe + 0.5);
    for (var k = 0u; k < 512u; k++) {
        if (k >= n_rays) {
            break;
        }
        let d = fib_dir(k, n_rays);
        let rad = radiance(pos, d, k);
        for (var i = 0u; i < 9u; i++) {
            acc[i] += rad * (sh2_y(i, d) * sh2_kernel(i));
        }
    }
    let inv_n = 1.0 / f32(n_rays);
    for (var i = 0u; i < 9u; i++) {
        let c = acc[i] * inv_n;
        let base = probe * 27u + i * 3u;
        out_sh[base] = c.r;
        out_sh[base + 1u] = c.g;
        out_sh[base + 2u] = c.b;
    }
}
