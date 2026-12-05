---
name: rust-toolchain-path-quirk
description: On this machine cargo is not on PATH — prefix PATH with the rustup
  toolchain bin
metadata:
  node_type: memory
  type: reference
  originSessionId: sess_a4fcf50f-328d-4d8d-95ff-dd170cc2967a
---

`cargo`/`rustc` are NOT on PATH (no `~/.cargo/bin` shims installed). The working toolchain lives at `C:/Users/Lis/.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin` (rustc 1.95.0, 2026). Run cargo as:

```bash
export PATH="/c/Users/Lis/.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin:$PATH"
```

in each Bash call (shell state does not persist). MSVC linking works out of the box. GPU: RTX 4070 Ti; wgpu picks the Vulkan backend by default.

**Full rebuilds additionally need the export above, not just an absolute cargo path**: build scripts (`zerocopy`, `libc`, …) invoke `rustc` as a subprocess and panic with `could not invoke rustc: program not found` if the toolchain bin dir is not on PATH. Calling `cargo.exe` by absolute path alone is enough for cached builds but fails on profile changes / fresh dependency builds. **2026-11-25: clippy уже доступен** (`cargo clippy -p graphon_render --all-targets` реально запускается); старое утверждение «clippy не установлен» устарело. Сам all-targets gate сейчас красный на `approx_constant` в `gsgdump.rs`, `mesh.rs`, `passes/sao.rs`; 2026-11-26 также в `graphon_physics/src/jolt_tests.rs` (`1.4142136`), при этом `cargo clippy -p graphon_physics --lib` зелёный. В `graphon_app --all-targets` 2026-11-26 пофикшено и зелёное (sg_two_sided_smoke.rs:40 `±1.5708` → `FRAC_PI_2`, behavior_graph/tests.rs `3.14159` → `PI`).
