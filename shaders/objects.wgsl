// Инстанс объекта сцены (storage-буфер, раскладка зеркалит snapshot.rs).
// Подключается:   #import "objects.wgsl"
// Импортёры — mesh.wgsl / cull.wgsl / shadow.wgsl (общий uniform Frame им
// не нужен: shadow.wgsl вообще не биндит кадр).

struct Object {
    model: mat4x4f,
    normal_mat: mat4x4f,
    prev_model: mat4x4f, // трансформация прошлого кадра (velocity)
    albedo: vec4f,
    params: vec4f,      // roughness, metalness, emissive_intensity, checker
    params2: vec4f,     // transmission, ior, SG-флаг (z), cast_shadows (w, этап 38a)
    bounds: vec4f,      // center.xyz, radius — консервативная сфера куллинга
    info: vec4f,        // x = индекс меша, y = база палитры скиннинга (этап 13c),
                        // z = transparent (1 = forward-пасс), w = слой альбедо-текстуры
};
