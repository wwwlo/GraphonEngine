#import "sky_selected.wgsl"
// The unmodified legacy update/lookup requires neither a Hybrid arena nor a clipmap.
fn ac_placement_witness(p:vec3f)->bool {return false;}
fn ac_tile_invalid(tile:u32)->bool {return false;}
fn ac_segment_tile(tile:u32,o:vec3f,d:vec3f,far:f32)->bool {return terrain_occluded(tile,o,d,0.,far);}
fn ac_overflow_visible(o:vec3f,delta:vec3f)->bool {return false;}
fn ac_incident(o:vec3f,d:vec3f,limit:f32)->vec4f {
    let hit=hit_proxies_bounded(o,d,limit);
    if hit.t>0. {return vec4f(proxy_direct_light(hit,o+hit.t*d),1);}
    return vec4f(selected_sky_radiance(d,0.),1);
}
fn ac_receiver_in_sphere(p:vec3f)->bool {return false;}
