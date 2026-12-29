// Test-only surface patch. Production code supplies both sg_spom_trace and the
// generation-checked descriptor-table/physical-pool lookup. All dimensions in m.
@group(0) @binding(3) var colors: texture_2d_array<f32>;
@group(0) @binding(6) var masks: texture_2d_array<f32>;
@group(0) @binding(4) var sm: sampler;

@vertex fn vs_main(@builtin(vertex_index) i: u32) -> @builtin(position) vec4f {
    let p = array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3));
    return vec4f(p[i],0.5,1.0);
}
struct Results { @location(0) point: vec4f, @location(1) masks: vec4f }
@fragment fn fs_main(@builtin(position) p: vec4f) -> Results {
    let test = u32(p.x)/16u;
    let d = (p.xy - vec2f(f32(test*16u) + 8.5, 8.5)) / 128.0;
    var uv = vec2f(0.25,0.5) + d;
    var world = vec3f(d,0);
    var n = vec3f(0,0,1);
    var eye = vec3f(.6,0,.8);
    var light = vec3f(0,0,1);
    var h = sg_resource_ref_2d(DATA_ID,1u);
    var st = vec4f(1,0,0,0.125);
    var relief = vec4f(0.2,.5,.1,.75);
    var edge = vec4f(0,.1,.4,0);
    var channel = 0.0;
    switch test {
        case 1u: { st.w = .375; } // H=.25+.5*u, analytic root
        case 2u: { uv.x = .25-d.x; }
        case 3u: { eye = vec3f(1,0,.0001); }
        case 4u: { relief.x = 0.0; }
        case 5u: { h.w ^= 1u; }
        case 6u: { h.x = 0xffffffffu; }
        case 7u, 8u: { uv.x += .74; edge.x = select(0.,1.,test == 7u); }
        case 9u: { st = vec4f(5,0,3,.125); edge.x=1.; }
        case 10u, 11u, 19u: { // Right-hand occluding ridge on otherwise low surface
            uv.x += .05; st.w = .625; eye = vec3f(0,0,1);
            light = vec3f(select(.8,-.8,test == 11u),0,.6); relief.x=.24;
            if test == 19u { relief.w=0.; }
        }
        case 12u, 13u: {
            st.w=.875; eye=vec3f(1,0,.05); edge.w=1.;
            if test == 13u {
                let angle=3.*d.x;
                n=vec3f(sin(angle),0,cos(angle));
                world=vec3f(n.x/3.,d.y,(n.z-1.)/3.);
            }
        }
        case 14u: { h=sg_resource_ref_2d(COLOR_ID,0u); channel=3.; }
        case 15u: { world.x *= 2.0; }
        case 16u: { relief.x=bitcast<f32>(0x7fc00000u); }
        case 17u: { uv.y=.5; }
        case 18u: { uv.x+=.10; st=vec4f(2,0,1,.375); } // repeated ramp, nonzero displacement
        default: {}
    }
    let hit = sg_spom_trace(h,sm,uv,st,world,n,eye,light,
        relief,vec4f(8,32,5,24),vec4f(0,0,1,1),edge,channel);
    return Results(vec4f(hit.uv,hit.depth,hit.ray_offset),
                   vec4f(hit.coverage,hit.visibility,0.,1.));
}
