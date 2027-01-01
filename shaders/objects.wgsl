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
    params2: vec4f,     // transmission, ior, z = «не рисовать indirect»
                        // (SG2 + секции 41c + base_pass=false — отсев для cs_cull),
                        // w = cast_shadows базового прохода
    bounds: vec4f,      // center.xyz, radius — консервативная сфера куллинга
    info: vec4f,        // x = индекс меша, y = база палитры скиннинга (этап 13c),
                        // z = transparent (1 = forward-пасс), w = слой альбедо-текстуры
    params3: vec4f,     // x = слой normal-карты (data-массив), y = слой MR-карты
                        // (G=roughness, B=metalness, glTF), z = слой emissive-карты
                        // (material-массив), w = порог среза альфы (листва)
    params4: vec4f,     // x = индекс секции меша (41c; тени — per-section),
                        // y = LOD-уровень (49c), z = принудительный уровень (0/1)
                        // или переход SLOD: -t вход, -1-t выход,
                        // w = хэш id объекта (битовый паттерн f32, stage.rs)
                        // — маска G-буфера / валидация истории pathtracer'а
    params5: vec4f,     // x = объект двигался между кадрами РЕНДЕРЕРА (1/0 —
                        // окклюзионный куллинг его не тестирует; трекинг по
                        // object_id на стороне stage, world-side prev_model —
                        // собственность velocity). y/z — тесселяция (44/45).
                        // w = материал — шейдер-граф (SG2): cs_shadow_cull
                        // отсекает такие от теневых списков (их тень рисуют
                        // CPU-бакеты shadow_graph_draws). НЕ params2.z — тот
                        // взводится и у секционированных не-SG (41c), которые
                        // в тенях кастуют обычным путём через списки
    params6: vec4f,     // x = render_path (0 = deferred/gbuffer, 1 = forward —
                        // cs_cull компактит такие в третий регион списков;
                        // shading делает пасс forward_lit поверх gi_applied,
                        // gbuffer рисует их masked-заливкой depth/velocity/mask).
                        // y = alpha_mode (0 = cutoff-порог params3.w, 1 = hashed
                        // alpha test Wyman'17 scaled — хэш-порог из
                        // alpha_hash.wgsl; действует на обоих путях, deferred
                        // и forward, тени честат тот же флаг).
                        // z = fade_distance mesh blend в метрах (0 = выкл):
                        // depth-fade покрытия у пересечения с чужой геометрией;
                        // fade-инстанс discard'ится в fs_prepass (копия
                        // prepass-глубины — его scene-z). w — резерв.
};
