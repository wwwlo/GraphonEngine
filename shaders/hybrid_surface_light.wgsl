// Shade the winner already returned by the shared exact/accelerated query.
fn hybrid_hit_light(c:HybridCandidate,ro:vec3f,rd:vec3f)->vec3f {
    let p=ro+c.t*rd;
    let n=hybrid_normal(c.primitive,c.face,p,rd);
    let m=proxy_material(c.primitive);
    return proxy_direct_light(ProxyHit(c.t,n,m.albedo_metal.rgb,m.emissive.rgb,c.primitive),p);
}
