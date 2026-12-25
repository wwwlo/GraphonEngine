// Scene-linear optical streak. UV origin top-left; angle clockwise on screen.
struct Uniforms {
    direction: vec4f, // base stride in UV; output dimensions
    extract: vec4f,   // threshold, soft-knee half width
    tint_gain: vec4f,
};
@group(0) @binding(0) var<uniform> u: Uniforms;
@group(0) @binding(1) var src: texture_2d<f32>;
@group(0) @binding(2) var linear_clamp: sampler;
@group(0) @binding(3) var sun: texture_2d<f32>;

struct Vertex { @builtin(position) pos: vec4f, @location(0) @interpolate(flat) scale: f32 };
@vertex fn vs(@builtin(vertex_index) n:u32, @builtin(instance_index) level:u32) -> Vertex {
    let uv=vec2f(f32((n<<1u)&2u),f32(n&2u));
    return Vertex(vec4f(uv*2.-1.,0.,1.), f32(1u<<level));
}

fn highlight(c:vec3f)->vec3f {
    let br=max(max(c.x,c.y),c.z);
    let threshold=u.extract.x;
    let knee=u.extract.y;
    let d=clamp(br-threshold+knee,0.,2.*knee);
    let contribution=max(br-threshold, d*d/max(4.*knee,1e-8));
    return c*(contribution/max(br,1e-8));
}

@fragment fn fs_extract(v:Vertex)->@location(0) vec4f {
    let dims=textureDimensions(src);
    let out_size=vec2u(u.direction.zw);
    let dest=vec2u(v.pos.xy);
    // Integer partition covers all input texels, even when width/height is odd.
    // Filter *after* applying the knee so a narrow highlight cannot disappear
    // because surrounding dark texels pulled its average below the threshold.
    let lo=dest*dims/out_size;
    let hi=(dest+vec2u(1u))*dims/out_size;
    var c=vec3f(0.);
    for(var y=lo.y; y<hi.y; y++){
        for(var x=lo.x; x<hi.x; x++){
            c+=highlight(max(vec3f(0.),textureLoad(src,vec2i(vec2u(x,y)),0).rgb));
        }
    }
    let area=(hi.x-lo.x)*(hi.y-lo.y);
    // Remain finite in both R11G11B10 and RGBA16F.
    return vec4f(min(vec3f(64000.),c*(u.tint_gain.rgb/f32(max(1u,area)))),1.);
}

fn sample_black(uv:vec2f)->vec3f {
    // Zero-border bilinear including fractional coverage within half a texel
    // of the image boundary. No optional sampler border-color feature required.
    let size=u.direction.zw;
    let p=uv*size;
    let support=clamp(p+0.5,vec2f(0.),vec2f(1.))*clamp(size+0.5-p,vec2f(0.),vec2f(1.));
    return textureSampleLevel(src,linear_clamp,uv,0.).rgb*(support.x*support.y);
}

fn blur(v:Vertex)->vec3f {
    let step=u.direction.xy*v.scale;
    let uv=v.pos.xy/u.direction.zw;
    let center=textureLoad(src,vec2i(v.pos.xy),0).rgb;
    var c=6.*center;
    c+=4.*(sample_black(uv-step)+sample_black(uv+step));
    c+=sample_black(uv-2.*step)+sample_black(uv+2.*step);
    return c/16.;
}

@fragment fn fs_blur(v:Vertex)->@location(0) vec4f {
    return vec4f(blur(v),1.);
}
@fragment fn fs_save_sun(v:Vertex)->@location(0) vec4f {
    return vec4f(clamp(textureLoad(src,vec2i(v.pos.xy),0).rgb,vec3f(0.),u.extract.zzw),1.);
}
@fragment fn fs_combine(v:Vertex)->@location(0) vec4f {
    return vec4f(min(u.extract.zzw,blur(v)+textureLoad(sun,vec2i(v.pos.xy),0).rgb),1.);
}
