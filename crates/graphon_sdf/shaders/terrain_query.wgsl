// Relocatable, read-only tiled terrain SDF. All offsets are vec4 relative to tile.
// The enclosing shader supplies the validated global storage array "proxies".
// Distances use binary16 pairs packed losslessly into storage words, not eight
// bytes per voxel or a separate backend-specific sampled texture binding.
struct GeTerrainTri { a:vec3f, b:vec3f, c:vec3f, owner:u32 }
struct GeTerrainColumn { h:f32, top:f32, owner:u32, seen:bool, ambiguous:bool }

fn terrain_header_valid(tile:u32)->bool {
    let n=arrayLength(&proxies);
    if n<6u || tile>n-6u {return false;}
    return proxies[tile+4u].w==8235.0 && proxies[tile].w>0.0 && proxies[tile+2u].w>=1.0;
}
fn ge_terrain_rel(tile:u32,v:f32)->u32 {return u32(i32(tile)+i32(v));}
fn ge_terrain_tri(tile:u32,refs:u32,i:u32)->GeTerrainTri{
    let id=u32(proxies[refs+i/4u][i%4u]);let j=ge_terrain_rel(tile,proxies[tile+2u].x)+3u*id;
    let a=proxies[j];return GeTerrainTri(a.xyz,proxies[j+1u].xyz,proxies[j+2u].xyz,u32(a.w));
}
fn ge_terrain_owns(tile:u32,q:vec2f)->bool {
    let g=proxies[tile];let hi=g.xz+g.w*proxies[tile+1u].x;
    return all(q>=g.xz)&&all(q<hi);
}
fn ge_terrain_segment2(p:vec2f,a:vec2f,b:vec2f)->f32{
    let d=b-a;let v=p-a-d*clamp(dot(p-a,d)/max(dot(d,d),1e-30),0.,1.);return dot(v,v);
}
fn ge_terrain_cross(a:vec2f,b:vec2f)->f32{return a.x*b.y-a.y*b.x;}
fn ge_terrain_add_height(col:GeTerrainColumn,p:vec2f,t:GeTerrainTri)->GeTerrainColumn{
    var out=col;let u=t.b.xz-t.a.xz;let v=t.c.xz-t.a.xz;let w=p-t.a.xz;
    let det=ge_terrain_cross(u,v);
    if abs(det)<=4.7683716e-7*length(u)*length(v){
        let e=(1.+max(abs(p.x),abs(p.y)))*2.3841858e-7;
        if min(ge_terrain_segment2(p,t.a.xz,t.b.xz),min(ge_terrain_segment2(p,t.b.xz,t.c.xz),ge_terrain_segment2(p,t.c.xz,t.a.xz)))<=e*e{out.ambiguous=true;out.top=max(out.top,max(t.a.y,max(t.b.y,t.c.y)));}
        return out;
    }
    let b=ge_terrain_cross(w,v)/det;let c=ge_terrain_cross(u,w)/det;
    if b< -9.536743e-7 || c< -9.536743e-7 || b+c>1.000000954 {return out;}
    let h=t.a.y+b*(t.b.y-t.a.y)+c*(t.c.y-t.a.y);
    out.top=max(out.top,h);if det>0. {out.ambiguous=true;}
    if out.seen{
        if abs(h-out.h)>4.7683716e-7*(1.+max(abs(h),abs(out.h))){out.ambiguous=true;}
        out.owner=min(out.owner,t.owner);
    }else{out.h=h;out.owner=t.owner;out.seen=true;}
    return out;
}
// Compact hardware-independent micro BLAS. The CPU caps each balanced tree
// at <16 levels. A pending sibling is one bit/depth; heap parent/sibling links
// are implicit. This is a near-first bounded stack without private array spills.
struct GeMicroTree { refs:u32, base:u32, nodes:u32, faces:u32 }
struct GeWalk { node:u32, depth:u32, mask:u32, metric:f32 }
struct GeMicroQuery { o:vec3f, inv:vec3f, zero:vec3<bool>, ray_min:f32, mode:u32 }
fn ge_micro_tree(tile:u32,core:bool)->GeMicroTree{
    let t=proxies[tile+5u];let h=proxies[tile+4u];let g=proxies[tile+3u];
    return GeMicroTree(ge_terrain_rel(tile,select(g.x,h.x,core)),ge_terrain_rel(tile,select(t.x,t.z,core)),
        u32(select(t.y,t.w,core)),u32(select(proxies[tile+2u].w,h.y,core)));
}
fn ge_micro_point(p:vec3f,column:bool)->GeMicroQuery{
    return GeMicroQuery(p,vec3f(0.),vec3<bool>(false),0.,select(1u,2u,column));
}
fn ge_micro_ray(o:vec3f,d:vec3f,tmin:f32)->GeMicroQuery{
    let zero=d==vec3f(0.);return GeMicroQuery(o,1./select(d,vec3f(1.),zero),zero,tmin,0u);
}
fn ge_micro_metric(q:GeMicroQuery,lo:vec3f,hi:vec3f)->f32{
    if q.mode==2u{return select(1e30,0.,all(q.o.xz>=lo.xz)&&all(q.o.xz<=hi.xz));}
    if q.mode==1u{let v=max(max(lo-q.o,q.o-hi),vec3f(0.));return dot(v,v);}
    if any(q.zero & ((q.o<lo)|(q.o>hi))){return 1e30;}
    let v=(lo-q.o)*q.inv;let w=(hi-q.o)*q.inv;
    let a=select(min(v,w),vec3f(-1e30),q.zero);let b=select(max(v,w),vec3f(1e30),q.zero);
    let enter=max(q.ray_min,max(a.x,max(a.y,a.z)));return select(1e30,enter,enter<=min(b.x,min(b.y,b.z)));
}
fn ge_micro_node_metric(tree:GeMicroTree,node:u32,q:GeMicroQuery)->f32{
    let i=tree.base+2u*node;return ge_micro_metric(q,proxies[i].xyz,proxies[i+1u].xyz);
}
fn ge_micro_next(w:ptr<function,GeWalk>){
    loop{
        if (*w).depth==0u{(*w).node=0xffffffffu;return;}
        (*w).depth--;let bit=1u<<(*w).depth;let child=(*w).node;
        if ((*w).mask&bit)!=0u{
            (*w).mask^=bit;(*w).node=select(child+1u,child-1u,(child&1u)==0u);(*w).depth++;(*w).metric=-1.;return;
        }
        (*w).node=(child-1u)/2u;
    }
}
fn ge_micro_leaf(w:ptr<function,GeWalk>,tree:GeMicroTree,q:GeMicroQuery,limit:f32)->vec2u{
    if tree.nodes==0u{
        if (*w).node==0xffffffffu{return vec2u(0);}
        (*w).node=0xffffffffu;return vec2u(0u,tree.faces);
    }
    loop{
        if (*w).node==0xffffffffu{return vec2u(0);}
        let node=(*w).node;let j=tree.base+2u*node;
        let lo=proxies[j];let hi=proxies[j+1u];
        var metric=(*w).metric;if metric<0.{metric=ge_micro_metric(q,lo.xyz,hi.xyz);}
        if metric>limit{ge_micro_next(w);continue;}
        if hi.w>0.{let leaf=vec2u(u32(lo.w),u32(hi.w));ge_micro_next(w);return leaf;}
        let l=node*2u+1u;let r=l+1u;
        let ml=ge_micro_node_metric(tree,l,q);let mr=ge_micro_node_metric(tree,r,q);
        if min(ml,mr)>limit{ge_micro_next(w);continue;}
        if max(ml,mr)<=limit{(*w).mask|=1u<<(*w).depth;}
        (*w).node=select(r,l,ml<=mr);(*w).metric=min(ml,mr);(*w).depth++;
    }
    return vec2u(0);
}
fn ge_terrain_column(tile:u32,p:vec3f,donor:bool)->GeTerrainColumn{
    var col=GeTerrainColumn(0.,-3.402823e38,0u,false,false);let tree=ge_micro_tree(tile,true);
    var w=GeWalk(0u,0u,0u,-1.);let q=ge_micro_point(p,true);
    loop{let leaf=ge_micro_leaf(&w,tree,q,0.);if leaf.y==0u{break;}
        for(var i=leaf.x;i<leaf.x+leaf.y;i++){
            col=ge_terrain_add_height(col,p.xz,ge_terrain_tri(tile,tree.refs,i));
            if col.ambiguous&&(!donor||p.y<col.top){return col;}
        }
    }
    return col;
}
fn ge_terrain_distance2(p:vec3f,t:GeTerrainTri)->f32{
    let ab=t.b-t.a;let ac=t.c-t.a;let pa=p-t.a;let pb=p-t.b;let pc=p-t.c;
    let d1=dot(ab,pa);let d2=dot(ac,pa);if d1<=0.&&d2<=0.{return dot(pa,pa);}
    let d3=dot(ab,pb);let d4=dot(ac,pb);if d3>=0.&&d4<=d3{return dot(pb,pb);}
    let vc=d1*d4-d3*d2;
    if vc<=0.&&d1>=0.&&d3<=0.{let v=pa-ab*(d1/(d1-d3));return dot(v,v);}
    let d5=dot(ab,pc);let d6=dot(ac,pc);if d6>=0.&&d5<=d6{return dot(pc,pc);}
    let vb=d5*d2-d1*d6;
    if vb<=0.&&d2>=0.&&d6<=0.{let v=pa-ac*(d2/(d2-d6));return dot(v,v);}
    let va=d3*d6-d5*d4;
    if va<=0.&&(d4-d3)>=0.&&(d5-d6)>=0.{let v=pb-(t.c-t.b)*((d4-d3)/((d4-d3)+(d5-d6)));return dot(v,v);}
    let n=cross(ab,ac);let nd=dot(pa,n);return nd*nd/dot(n,n);
}
fn ge_terrain_lattice(tile:u32,cell:vec3u)->f32{
    let n=u32(proxies[tile+1u].x)+1u;let i=cell.x+n*(cell.z+n*cell.y);
    let at=ge_terrain_rel(tile,proxies[tile+2u].z);
    let word=bitcast<u32>(proxies[at+i/8u][(i/2u)%4u]);let h=(word>>(16u*(i%2u)))&65535u;
    let e=(h>>10u)&31u;let m=h&1023u;let sign=(h&32768u)<<16u;
    // unpack2x16float alone requires a Naga capability on some baseline
    // targets. Integer decode of validated finite IEEE binary16 needs none.
    if e==0u{return select(1.,-1.,sign!=0u)*f32(m)*5.960464477539063e-8;}
    if e==31u{return 0.;}
    return bitcast<f32>(sign|((e+112u)<<23u)|(m<<13u));
}
// Conservative lower bound, including f16 rounding AND the point-to-texel offset.
// A negative height sign never makes a hole or a second floor a solid volume.
fn terrain_safe_step(tile:u32,p:vec3f)->f32{
    if !terrain_header_valid(tile){return 0.;}
    let g=proxies[tile];let d=proxies[tile+1u];
    let cell=vec3u(clamp(round((p-g.xyz)/g.w),vec3f(0.),vec3f(d.x,d.y-1.,d.x)));
    let q=g.xyz+vec3f(cell)*g.w;let err=d.z/1024.+(1.+max(max(abs(q.x),abs(q.y)),abs(q.z)))*4.7683716e-7;
    return max(0.,abs(ge_terrain_lattice(tile,cell))-distance(p,q)-err);
}
// x = signed Euclidean distance truncated to narrow band; y = 0 unknown,
// 1 heightfield, 2 unsigned sheet/hole. Never infer occupancy from an unknown.
fn terrain_distance(tile:u32,p:vec3f)->vec2f{
    if !terrain_header_valid(tile)||!ge_terrain_owns(tile,p.xz){return vec2f(0.);}
    let h=proxies[tile+1u];let refs=ge_terrain_rel(tile,proxies[tile+2u].y);
    var d=h.z*h.z;
    for(var i=0u;i<u32(h.w);i++){d=min(d,ge_terrain_distance2(p,ge_terrain_tri(tile,refs,i)));}
    let c=ge_terrain_column(tile,p,false);let unique=c.seen&&!c.ambiguous;
    return vec2f(select(sqrt(d),-sqrt(d),unique&&p.y<c.h),select(2.,1.,unique));
}
fn terrain_inside(tile:u32,p:vec3f)->bool{
    if !terrain_header_valid(tile)||!ge_terrain_owns(tile,p.xz){return false;}
    let h=proxies[tile+3u];if p.y>h.w{return false;}
    let c=ge_terrain_column(tile,p,false);return c.seen&&!c.ambiguous&&c.owner==u32(h.y)&&p.y<c.h;
}
// Reuse eligibility is not physical occupancy. Unknown interiors under an
// actual upper surface decline cache reuse; a true hole has no such surface.
fn terrain_reuse_blocked(tile:u32,p:vec3f)->bool{
    if !terrain_header_valid(tile)||!ge_terrain_owns(tile,p.xz){return false;}
    let h=proxies[tile+3u];if p.y>h.w{return false;}
    let c=ge_terrain_column(tile,p,true);
    if c.ambiguous{return p.y<c.top;}
    return c.seen&&c.owner==u32(h.y)&&p.y<c.h;
}
fn terrain_near(tile:u32,p:vec3f,radius:f32)->bool{
    if !terrain_header_valid(tile)||radius<0.{return false;}
    let h=proxies[tile+3u];let g=proxies[tile];let width=proxies[tile+1u].x*g.w;
    if any(p.xz<g.xz-radius)||any(p.xz>g.xz+width+radius)||p.y<h.z-radius||p.y>h.w+radius{return false;}
    if terrain_safe_step(tile,p)>radius{return false;}
    let tree=ge_micro_tree(tile,false);let r2=radius*radius;let q=ge_micro_point(p,false);var w=GeWalk(0u,0u,0u,-1.);
    loop{let leaf=ge_micro_leaf(&w,tree,q,r2);if leaf.y==0u{break;}
        for(var i=leaf.x;i<leaf.x+leaf.y;i++){if ge_terrain_distance2(p,ge_terrain_tri(tile,tree.refs,i))<=r2{return true;}}
    }
    return false;
}
fn ge_terrain_slab(lo:f32,hi:f32,o:f32,d:f32,interval:vec2f)->vec2f{
    if d==0.{if o<lo||o>hi{return vec2f(1.,-1.);}return interval;}
    let a=(lo-o)/d;let b=(hi-o)/d;return vec2f(max(interval.x,min(a,b)),min(interval.y,max(a,b)));
}
// Axis-permuted/sheared ray-space edge tests (shared edges include zero).
// Entire triangles are tested; the half-open XZ owner is decided at the true hit.
fn ge_terrain_hit(o:vec3f,d:vec3f,t:GeTerrainTri,lo:f32,hi:f32)->f32{
    let ad=abs(d);let k=select(select(2u,1u,ad.y>=ad.z),0u,ad.x>=max(ad.y,ad.z));
    if ad[k]==0.{return -1.;}
    let i=(k+1u)%3u;let j=(k+2u)%3u;let s=vec2f(d[i],d[j])/d[k];
    let a=t.a-o;let b=t.b-o;let c=t.c-o;
    let aa=vec2f(a[i],a[j])-a[k]*s;let bb=vec2f(b[i],b[j])-b[k]*s;let cc=vec2f(c[i],c[j])-c[k]*s;
    let ea=ge_terrain_cross(bb,cc);let eb=ge_terrain_cross(cc,aa);let ec=ge_terrain_cross(aa,bb);
    if min(ea,min(eb,ec))<0. && max(ea,max(eb,ec))>0.{return -1.;}
    let det=ea+eb+ec;if det==0.{return -1.;}
    let hit=(ea*a[k]+eb*b[k]+ec*c[k])/(det*d[k]);if hit<lo||hit>hi{return -1.;}return hit;
}
// Different material owners may share an edge or a coincident surface. An exact
// same-depth tie belongs to the lower canonical source rank, never two leaves.
fn ge_terrain_owns_hit(tile:u32,o:vec3f,d:vec3f,hit:f32,strict_tie:bool)->bool{
    if !ge_terrain_owns(tile,(o+d*hit).xz){return false;}
    let c=proxies[tile+4u];if c.z<=1.{return true;}
    let rank=u32(proxies[tile+3u].y);if rank==0u{return true;}let tree=ge_micro_tree(tile,true);
    let eps=max(1e-9,abs(hit)*1.1920929e-7);let q=ge_micro_ray(o,d,hit-eps);var w=GeWalk(0u,0u,0u,-1.);
    loop{let leaf=ge_micro_leaf(&w,tree,q,hit+eps);if leaf.y==0u{break;}
        for(var i=leaf.x;i<leaf.x+leaf.y;i++){let t=ge_terrain_tri(tile,tree.refs,i);
            if t.owner<rank {
                let other=ge_terrain_hit(o,d,t,hit-eps,hit+eps);
                // The broad search window is not a depth tie: two actual surfaces can
                // be one float apart. Prefer canonical owner only at exactly equal t.
                if other>=0. && (!strict_tie || other==hit) {return false;}
            }}
    }
    return true;
}
// Shared with diagnostic tests so the reported SDF pruning counts use the
// exact production gate, rather than a reconstruction of its decisions.
fn ge_terrain_span(tile:u32,o:vec3f,d:vec3f,tmin:f32,tmax:f32)->vec3f{
    let g=proxies[tile];let sz=proxies[tile+1u].x*g.w;let h=proxies[tile+3u];
    let pad=(1.+max(max(abs(g.x),abs(g.z)),max(abs(h.z),abs(h.w)))+sz)*4.7683716e-7;
    var span=ge_terrain_slab(g.x-pad,g.x+sz+pad,o.x,d.x,vec2f(tmin,tmax));
    span=ge_terrain_slab(g.z-pad,g.z+sz+pad,o.z,d.z,span);
    span=ge_terrain_slab(h.z,h.w,o.y,d.y,span);
    return vec3f(span,pad);
}
fn ge_terrain_certified_miss(tile:u32,o:vec3f,d:vec3f,span:vec3f)->bool{
    return terrain_safe_step(tile,o+d*span.x)>length(d)*(span.y-span.x)+span.z;
}
struct GeTerrainHit { t:f32, face:u32 }
// Carry the exact intercepted face: a nearest-point query at the reconstructed hit
// can select a different sheet or the adjacent face on an edge.
fn ge_terrain_refine(tile:u32,o:vec3f,d:vec3f,tmin:f32,tmax:f32,start:f32,end:f32,any_hit:bool,open_min:bool)->GeTerrainHit {
    let tree=ge_micro_tree(tile,false);let q=ge_micro_ray(o,d,start);var w=GeWalk(0u,0u,0u,-1.);
    var best=GeTerrainHit(-1.,0xffffffffu);var limit=tmax;
    loop{let leaf=ge_micro_leaf(&w,tree,q,min(limit,end));if leaf.y==0u{break;}
        for(var i=leaf.x;i<leaf.x+leaf.y;i++){
            let face=u32(proxies[tree.refs+i/4u][i%4u]);
            let hit=ge_terrain_hit(o,d,ge_terrain_tri(tile,tree.refs,i),tmin,limit);
            if hit<0. || (open_min && hit<=tmin){continue;}
            if any_hit {
                if open_min {
                    if ge_terrain_owns_hit(tile,o,d,hit,true) {return GeTerrainHit(hit,face);}
                } else if ge_terrain_owns(tile,(o+d*hit).xz) {return GeTerrainHit(hit,face);}
            } else if (!open_min || best.t<0. || hit<best.t || (hit==best.t && face<best.face)) && ge_terrain_owns_hit(tile,o,d,hit,open_min) {
                best=GeTerrainHit(hit,face);limit=hit;
            }
        }
    }
    return best;
}
fn ge_terrain_trace(tile:u32,o:vec3f,d:vec3f,tmin:f32,tmax:f32,any_hit:bool)->f32{
    if !terrain_header_valid(tile)||tmax<tmin{return -1.;}
    let span=ge_terrain_span(tile,o,d,tmin,tmax);if span.x>span.y{return -1.;}
    if ge_terrain_certified_miss(tile,o,d,span){return -1.;}
    return ge_terrain_refine(tile,o,d,tmin,tmax,span.x,span.y,any_hit,false).t;
}
fn terrain_trace(tile:u32,o:vec3f,d:vec3f,tmin:f32,tmax:f32)->f32{return ge_terrain_trace(tile,o,d,tmin,tmax,false);}
fn terrain_occluded(tile:u32,o:vec3f,d:vec3f,tmin:f32,tmax:f32)->bool{return ge_terrain_trace(tile,o,d,tmin,tmax,true)>=0.;}
fn terrain_normal(tile:u32,p:vec3f)->vec3f{
    if !terrain_header_valid(tile){return vec3f(0.,1.,0.);}
    let tree=ge_micro_tree(tile,false);let q=ge_micro_point(p,false);var w=GeWalk(0u,0u,0u,-1.);
    var best=1e29;var normal=vec3f(0.,1.,0.);var best_id=0xffffffffu;
    loop{let leaf=ge_micro_leaf(&w,tree,q,best);if leaf.y==0u{break;}
        for(var i=leaf.x;i<leaf.x+leaf.y;i++){
            let t=ge_terrain_tri(tile,tree.refs,i);let d=ge_terrain_distance2(p,t);let id=u32(proxies[tree.refs+i/4u][i%4u]);
            if d<best || (d==best && id<best_id){best=d;best_id=id;normal=cross(t.b-t.a,t.c-t.a);}
        }
    }
    return normalize(normal);
}
