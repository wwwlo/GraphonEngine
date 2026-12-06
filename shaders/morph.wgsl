// Morph data is appended after the bone palette in the existing vertex
// storage binding. params6.w low 5 bits remain the reflection-probe code;
// the high bits select a matrix-aligned morph block (zero = none).
fn morph_word(base:u32,word:u32)->vec4f {
    return skin_mats[base+word/4u][word%4u];
}
fn morph_attribute(object:Object,vertex:u32,value:vec3f,previous:bool,channel:u32)->vec3f {
    let base=bitcast<u32>(object.params6.w)>>5u;
    if(base==0u || base>=arrayLength(&skin_mats)){return value;}
    let header=bitcast<vec4u>(morph_word(base,0u));
    if(vertex>=header.x){return value;}
    let row=bitcast<vec4u>(morph_word(base,1u+vertex));
    var delta=vec3f(0.0);
    for(var i=0u;i<row.y;i+=1u){
        let entry=morph_word(base,row.x+2u*i);
        let channel_data=morph_word(base,row.x+2u*i+1u);
        if u32(channel_data.y)==channel { delta+=entry.xyz*select(entry.w,channel_data.x,previous); }
    }
    return value+delta;
}
fn morph_position(object:Object,vertex:u32,position:vec3f,previous:bool)->vec3f {
    return morph_attribute(object,vertex,position,previous,0u);
}
fn morph_normal(object:Object,vertex:u32,normal:vec3f)->vec3f {
    return morph_attribute(object,vertex,normal,false,1u);
}
fn morph_tangent(object:Object,vertex:u32,tangent:vec3f)->vec3f {
    return morph_attribute(object,vertex,tangent,false,2u);
}
