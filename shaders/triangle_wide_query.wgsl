// Optional wide sidecar begins exactly after the original binary payload.
// Each directory entry names a source BVH2 and its compact wide-node map.
const RT_WIDE_ENABLED: bool = true;
const RT_WIDE_MAGIC: u32 = 0x47525739u;
fn rt_wide_tree(base:u32,length_slots:u32,root:u32)->vec4u {
    if !RT_WIDE_ENABLED || length_slots>=arrayLength(&proxies)-base {
        return vec4u(0u);
    }
    let h=bitcast<vec4u>(proxies[base+length_slots]);
    if h.x!=RT_WIDE_MAGIC || (h.y!=4u && h.y!=8u) || h.w==0u
        || h.w>arrayLength(&proxies)-base-length_slots || h.z>=h.w {
        return vec4u(0u);
    }
    var lo=0u;
    var hi=h.z;
    while lo<hi {
        let mid=lo+(hi-lo)/2u;
        let d=bitcast<vec4u>(proxies[base+length_slots+1u+mid]);
        if d.x<root {lo=mid+1u;} else {hi=mid;}
    }
    if lo>=h.z {return vec4u(0u);}
    let d=bitcast<vec4u>(proxies[base+length_slots+1u+lo]);
    let end=length_slots+h.w;
    if d.x!=root || d.y<3u || root>=length_slots || d.y>(length_slots-root)/3u
        || d.z<length_slots+1u+h.z || d.z>=end || d.w>=end
        || d.w<d.z || (d.y+3u)/4u>d.w-d.z || d.y-1u>end-d.w {
        return vec4u(0u);
    }
    return d;
}
fn rt_wide_word(base:u32,ptr:u32,word:u32)->u32 {
    return bitcast<vec4u>(proxies[base+ptr+word/4u])[word%4u];
}
fn rt_unpack_bounds(value:u32)->vec3f {
    return vec3f(vec3u(value&255u,(value>>8u)&255u,(value>>16u)&255u))/255.0;
}
struct RtWideChildren {
    nodes: array<u32,8>,
    count: u32,
    valid: bool,
}
fn rt_wide_children(base:u32,tree:vec4u,current:u32,ro:vec3f,rd:vec3f,
                    t_min:f32,limit:f32)->RtWideChildren {
    var result:RtWideChildren;
    if tree.y==0u || current<tree.x || (current-tree.x)%3u!=0u {return result;}
    let index=(current-tree.x)/3u;
    if index>=tree.y {return result;}
    let ptr=rt_wide_word(base,tree.z,index);
    let end=tree.w+tree.y-1u;
    if ptr<tree.w || ptr>=end {return result;}
    let count=rt_wide_word(base,ptr,0u);
    if count<2u || count>8u || (1u+3u*count+3u)/4u>end-ptr {return result;}
    let lo=proxies[base+current].xyz;
    let hi=proxies[base+current+1u].xyz;
    let span=hi-lo;
    // Rounding at large translated coordinates and narrow intervals must
    // expand, not shrink, the reconstructed AABB.
    let pad=max(max(abs(lo),abs(hi)),span)*1e-6+vec3f(1e-20);
    var distances:array<f32,8>;
    for(var i=0u;i<count;i+=1u) {
        let word=1u+i*3u;
        let child=rt_wide_word(base,ptr,word);
        if child<=current || (child-tree.x)%3u!=0u || (child-tree.x)/3u>=tree.y {
            return RtWideChildren(result.nodes,0u,false);
        }
        let a=rt_unpack_bounds(rt_wide_word(base,ptr,word+1u));
        let b=rt_unpack_bounds(rt_wide_word(base,ptr,word+2u));
        if any(a>b) {return RtWideChildren(result.nodes,0u,false);}
        let near=rt_box_entry(ro,rd,lo+span*a-pad,lo+span*b+pad,t_min,limit);
        if near<0.0 {continue;}
        // Stable insertion sort of only the hit children, nearest first.
        var j=result.count;
        while j>0u {
            if distances[j-1u]<=near {break;}
            distances[j]=distances[j-1u];
            result.nodes[j]=result.nodes[j-1u];
            j-=1u;
        }
        distances[j]=near;
        result.nodes[j]=child;
        result.count+=1u;
    }
    result.valid=true;
    return result;
}
