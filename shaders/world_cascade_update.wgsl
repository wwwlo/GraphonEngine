#import "world_cascade.wgsl"
@group(1) @binding(13) var<storage, read_write> table: WsTable;

// Broad phase only: reject an object only on an axis proving separation.
fn ws_may_overlap(id:u32, center:vec3f)->bool {
    let ns=u32(proxies[0].x);
    let half=WS_WIDTH*0.5+0.002;
    if id<ns {
        let s=proxies[1u+id];
        // Spheres in the production Proxy trace return *entry* roots only.
        // A cell strictly inside a sphere cannot contain such a root. Keep
        // a padded shell, including thin/tangent and roundoff-border cases.
        let delta=abs(center-s.xyz);
        let nearest=max(delta-vec3f(half),vec3f(0));
        let farthest=delta+vec3f(half);
        let eps=0.001+0.00002*s.w;
        return length(nearest)<=s.w+eps && length(farthest)>=s.w-eps;
    }
    let b=1u+ns+(id-ns)*4u;
    if proxy_terrain_tile(b)!=0u {return proxy_terrain_bounds_overlap(b,center,half);}
    let m=mat4x4f(proxies[b],proxies[b+1u],proxies[b+2u],proxies[b+3u]);
    let local=(m*vec4f(center,1.0)).xyz;
    let ext=(abs(m[0].xyz)+abs(m[1].xyz)+abs(m[2].xyz))*half;
    return all(abs(local)<=vec3f(0.501)+ext);
}
fn ws_collect(key:vec3i, epoch:i32)->WsCell {
    var c:WsCell; c.tag=vec4i(key,epoch); c.info=vec4u(0,WS_NONE,WS_NONE,WS_NONE);
    let center=(vec3f(key)+0.5)*WS_WIDTH;
    let h=proxies[0];
    if h.z==0.0 {return c;}
    let base=1u+u32(h.x)+4u*u32(h.y);
    var stack:array<u32,48>; stack[0]=0u; var len=1u;
    let extent=vec3f(WS_WIDTH*0.5+0.002);
    while len>0u {
        len--; let idx=stack[len];
        let a=proxies[base+idx*2u]; let b=proxies[base+idx*2u+1u];
        if any(center+extent<a.xyz) || any(center-extent>b.xyz) {continue;}
        if a.w<0.0 {
            let ids=vec4u(proxies[base+idx*2u+2u]);
            for(var k=0u;k<u32(b.w);k++){
                let id=ids[k];
                if !ws_may_overlap(id,center) {continue;}
                if c.info.w==WS_NONE && id>=u32(h.x) {c.info.w=id;}
                if c.info.x>=WS_LIMIT {
                    c.info.x=WS_LIMIT+1u;
                    if c.info.w!=WS_NONE || PROXY_MEDIAN_RANKS {len=0u;break;}
                    continue;
                }
                c.ids[c.info.x]=id;c.info.x++;
            }
        }else{
            if len+2u>48u {c.tag.w=0;return c;}
            stack[len]=u32(b.w);stack[len+1u]=proxy_left_child(idx,a.w);len+=2u;
        }
    }
    let down=vec3f(0,-1,0);
    let donor=ws_trace_cell(c,center,down,WS_WIDTH);
    if donor.t>0.0 && donor.id>=u32(h.x) {
        c.info.y=donor.id; c.normal=vec4f(donor.n,0);
        let hemi=mix(vec3f(0.32,0.26,0.20)*0.08,vec3f(0.34,0.46,0.66)*0.12,donor.n.y*0.5+0.5);
        c.radiance=vec4f(donor.emissive+hemi*donor.albedo,0);
        if frame.sun_dir.w>0.0 && dot(donor.n,frame.sun_dir.xyz)>0.0 {
            var id:u32;
            let surface=center+down*donor.t;
            if proxy_trace_id(surface + donor.n*0.01, normalize(frame.sun_dir.xyz), &id)>0.0 {c.info.z=id;}
        }
    }
    return c;
}
@compute @workgroup_size(64)
fn update_ws(@builtin(global_invocation_id) tid:vec3u) {
    // At most 256 of 4096 slots visited per frame; world coordinates, not
    // camera-relative coordinates, own the slot across a camera movement.
    let slot=tid.x*16u+table.header.y;
    let xyz=vec3u(slot&15u,(slot>>4u)&15u,slot>>8u);
    let lo=ws_min();
    let cell=lo+vec3i((xyz-bitcast<vec3u>(lo))&vec3u(15));
    let tag=vec4i(cell,bitcast<i32>(table.header.x));
    if all(table.cells[slot].tag==tag) {return;}
    table.cells[slot]=ws_collect(cell,tag.w);
}
