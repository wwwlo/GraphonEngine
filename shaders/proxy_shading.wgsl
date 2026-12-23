// Шейдинг прокси-попаданий — общий код GI (gi_trace.wgsl) и SSR-фолбэка
// (ssr_fallback.wgsl): ближайшее попадание по прокси-сцене с нормалью и
// материалом (hit_proxies) и физическая подсветка точки попадания —
// emissive + NEE солнца + NEE огней + полусферный ambient
// (proxy_direct_light). Построчный паритет с direct_light патhtrace.wgsl
// (иначе GI расходится с эталоном на одних и тех же поверхностях).
// Вынесено из gi_trace.wgsl планом отражений Этап 3 (2026-11-22): до этого
// SSR-фолбэк дублировал трассировку, но брал для оффскрин-попадания голое
// небо вместо зашейженного объекта.
//
// Подключается:   #import "proxy_shading.wgsl"
// Зависит от proxies.wgsl (буфер сцены, proxy_trace_id, proxy_material,
// proxy_visible) — импортёр обязан подключить и его (include-once).

#import "common.wgsl"
#import "proxies.wgsl"

// Огни — та же uniform-раскладка, что в light.wgsl/pathtrace.wgsl (bgl_frame).
@group(0) @binding(1) var<uniform> point_lights: array<PointLight, 32>;

const PI: f32 = 3.14159265;

struct ProxyHit {
    t: f32,
    n: vec3f,
    albedo: vec3f,
    emissive: vec3f,
    id: u32,
}

// Ближайшее попадание по прокси-сцене (мир); t ≤ 0 — промах. Нормали и
// материалы — те же формулы, что в pathtrace.wgsl. Прозрачные прокси луч
// не трассирует насквозь: стекло подсвечивается как обычная поверхность
// своим direct_light.
fn hit_proxies(ro: vec3f, rd: vec3f) -> ProxyHit {
    return hit_proxies_bounded(ro, rd, 1e30);
}

fn hit_proxies_bounded(ro: vec3f, rd: vec3f, max_distance: f32) -> ProxyHit {
    var hit_id: u32;
    let t = proxy_trace_id_bounded(ro, rd, max_distance, &hit_id);
    if (t < 0.0) {
        return ProxyHit(-1.0, vec3f(0.0), vec3f(0.0), vec3f(0.0), 0u);
    }
    let mat=proxy_material(hit_id);
    return ProxyHit(t,proxy_hit_normal(hit_id,ro+rd*t,rd),mat.albedo_metal.rgb,mat.emissive.rgb,hit_id);
}

// Both the proxy path tracer and GI/SSR use the same mixed sphere/OBB IDs.
fn proxy_hit_normal(hit_id:u32,p:vec3f,rd:vec3f)->vec3f {
    let spheres=u32(proxies[0].x);
    var n:vec3f;
    if hit_id<spheres {
        let sph=proxies[1u+hit_id];
        n=(p-sph.xyz)/sph.w;
    } else {
        let base=1u+spheres+(hit_id-spheres)*4u;
        let tile=proxy_terrain_tile(base);
        if tile!=0u {
            let tn=terrain_normal(tile,p);
            return select(tn,-tn,dot(tn,rd)>0.0);
        }
        let inv=mat4x4f(proxies[base],proxies[base+1u],proxies[base+2u],proxies[base+3u]);
        let lp=(inv*vec4f(p,1.0)).xyz;
        var axis=select(0u,1u,abs(lp.y)>abs(lp.x));
        if abs(lp.z)>abs(lp[axis]) {axis=2u;}
        var local=vec3f(0.0);
        local[axis]=select(-1.0,1.0,lp[axis]>0.0);
        n=normalize((transpose(inv)*vec4f(local,0.0)).xyz);
    }
    return select(n,-n,dot(n,rd)>0.0);
}

// Прямая подсветка точки прокси-попадания: emissive + NEE солнца + NEE огней +
// полусферный ambient — построчно то же direct_light, что в pathtrace.wgsl
// (константы ambient — эталон pathtrace.rs, не frame).
// Irradiance from a punctual emitter. Traversal returns true for a blocker,
// not for visibility. Use the actual emitter endpoint after the origin bias.
fn proxy_punctual_incident(surface:vec3f,n:vec3f,shadow_origin:vec3f,pl:PointLight)->vec3f {
    let v=pl.pos_radius.xyz-surface;
    let dist=length(v);
    if !(dist>0.0 && dist<pl.pos_radius.w) {return vec3f(0.0);}
    let l=v/dist;
    let cosine=max(dot(n,l),0.0);
    if cosine<=0.0 {return vec3f(0.0);}
    let ray=pl.pos_radius.xyz-shadow_origin;
    let limit=length(ray);
    if limit>0.01 && proxy_visible(shadow_origin,ray/limit,limit) {return vec3f(0.0);}
    return cosine*pl.color.rgb*point_light_falloff(dist,pl.pos_radius.w)*spot_factor(pl,l);
}

fn proxy_direct_light(hit: ProxyHit, surface: vec3f) -> vec3f {
    var result = hit.emissive;

    let n = hit.n;
    let shadow_origin = surface + n * 0.01;

    if (frame.sun_dir.w > 0.0) {
        let l = normalize(frame.sun_dir.xyz);
        let ndotl = max(dot(n, l), 0.0);
        // Back-facing surfaces cannot contribute, so skip the shadow BVH.
        if (ndotl > 0.0 && !proxy_visible(shadow_origin, l, 1e30)) {
            result += (hit.albedo / PI) * frame.sun_color.rgb * frame.sun_dir.w * ndotl;
        }
    }

    let num_lights = u32(frame.params.w + 0.5);
    for (var j = 0u; j < num_lights; j++) {
        result += (hit.albedo / PI) * proxy_punctual_incident(surface,n,shadow_origin,point_lights[j]);
    }

    let hemi = mix(
        vec3f(0.32, 0.26, 0.20) * 0.08,
        vec3f(0.34, 0.46, 0.66) * 0.12,
        n.y * 0.5 + 0.5,
    );
    result += hemi * hit.albedo;
    return result;
}
