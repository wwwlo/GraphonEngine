import io, subprocess, os, sys
# временный тест-печатник добавляем, гоняем, сохраняем, удаляем — одним скриптом
tests = "crates/graphon_render/src/shader_graph/tests.rs"
s = io.open(tests, encoding="utf-8").read()
assert "tmp_rebless_shadow_golden" not in s
tmp_test = '''

/// TEMP: перегенерация golden после правки шаблона (удалить).
#[test]
fn tmp_rebless_shadow_golden() {
    let g = ShaderGraph {
        version: SG_VERSION,
        kind: SgKind::Surface,
        name: "golden-shadow".into(),
        params: Vec::new(),
        consts: Vec::new(),
        nodes: vec![
            n(1, 0.0, 0.0, SgNodeKind::ObjectAlbedo),
            n(2, 0.0, 0.0, SgNodeKind::Uv),
            n(3, 0.0, 0.0, SgNodeKind::SplitVec2),
            n(4, 0.0, 0.0, SgNodeKind::SurfaceOutput),
        ],
        edges: vec![e(1, 0, 4, 0), e(2, 0, 3, 0), e(3, 0, 4, 6)],
        resources: Vec::new(),
        entry: String::new(),
        entry_param_ty: String::new(),
        entry_result_ty: String::new(),
        imports: Vec::new(),
        entry_workgroup: [0; 3],
        entry_args: Vec::new(),
        structs: Vec::new(),
        subgraphs: Vec::new(),
        render_state: SgRenderState::default(),
    };
    let src = shadow_fragment_source(
        SG_SHADOW_WGSL,
        &g,
        &BTreeMap::new(),
        &NoFnSource,
        &SgCustomParams::default(),
    )
    .unwrap();
    println!("===BLESS-BEGIN===");
    println!("{src}");
    println!("===BLESS-END===");
}
'''
io.open(tests, "w", encoding="utf-8", newline="\n").write(s + tmp_test)
env = dict(os.environ)
env["PATH"] = "/c/Users/Lis/.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin:" + env.get("PATH", "")
r = subprocess.run(
    ["cargo", "test", "-p", "graphon_render", "--lib", "tmp_rebless", "--", "--nocapture"],
    capture_output=True, text=True, env=env,
)
out = r.stdout + r.stderr
i0 = out.index("===BLESS-BEGIN===")
i1 = out.index("===BLESS-END===")
body = out[i0 + len("===BLESS-BEGIN==="):i1]
body = body.strip("\n") + "\n"
io.open("crates/graphon_render/tests/golden/sg_shadow_min.wgsl", "w", encoding="utf-8", newline="\n").write(body)
io.open(tests, "w", encoding="utf-8", newline="\n").write(s)
print("blessed", len(body))
