// Legacy fallback (also used by SH). A hit on the screen never enters this function.
fn ssrtgi_tile_work()->vec3u {return vec3u(0);}
fn ssrtgi_world_miss(screen_miss:TraceHit,ro:vec3f,rd:vec3f,dir:vec3f,limit:f32)->GiRayResult {
    var hit=screen_miss;
    if GI_WORLD_CASCADE && (u32(frame.ssrtgi_filter.w)&1u)!=0u {
        let cell = ws_cell(ro);
        if PT_AUDIT_PAGE == 6u {audit_world.x++;}
        if ws_in_window(cell) {
            let cached = gi_world.cells[ws_slot(cell)];
            let current=all(cached.tag == vec4i(cell, bitcast<i32>(gi_world.header.x)));
            if PT_AUDIT_PAGE == 7u {
                audit_world_coverage=vec4u(1u,u32(current),u32(current && cached.info.x>WS_LIMIT),select(0u,cached.info.x,current));
            }
            if current {
                if PT_AUDIT_PAGE == 6u && cached.info.x <= WS_LIMIT {audit_world.y++;}
                let found = ws_trace_cell(cached, ro, rd, limit);
                if found.t > 0.0 {
                    hit.source = HIT_PROXY;
                    hit.dist = found.t;
                    if PT_AUDIT_PAGE == 6u {audit_world.z++;}
                    let surface = ro + rd * found.t;
                    let reuse=ws_reuse_radiance(cached, found, surface);
                    if PT_AUDIT_PAGE == 8u {
                        // Diagnostic only. Compare the selected ID, distance bits and
                        // raw RGB before the GI knee/accumulation, on the very same ray.
                        let reference=hit_proxies_bounded(ro,rd,limit);
                        var expected=vec3f(0);
                        if reference.t>0.0 {expected=proxy_direct_light(reference,ro+rd*reference.t);}
                        var actual=cached.radiance.xyz;
                        if !reuse {actual=proxy_direct_light(found,surface);}
                        audit_world_verify=vec4u(1u,u32(reference.t<=0.0 || reference.id!=found.id),
                            u32(bitcast<u32>(reference.t)!=bitcast<u32>(found.t)),u32(any(actual!=expected)));
                    }
                    if reuse {
                        if PT_AUDIT_PAGE == 6u {audit_world.w++;}
                        return GiRayResult(hit, cached.radiance.xyz);
                    }
                    return GiRayResult(hit, proxy_direct_light(found, surface));
                }
            }
        }
    }
    let proxy = hit_proxies_bounded(ro, rd, limit);
    if proxy.t > 0.0 {
        hit.source = HIT_PROXY;
        hit.dist = proxy.t;
        return GiRayResult(hit, proxy_direct_light(proxy, ro + rd * proxy.t));
    }
    // Sky transport is evaluated only on actual misses.
    return GiRayResult(hit, selected_sky_radiance(dir, 0.0));
}
