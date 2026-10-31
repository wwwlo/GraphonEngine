# GraphonEngine — правила для агента

## Сборка

- **Собирать DEBUG (`cargo build`), НЕ release.** Релизная сборка тяжёлая
  (wgpu/winit целиком, 15–30 мин) и не нужна для проверки правок.
  `cargo build --release` — только по явной просьбе пользователя.
- cargo в PATH Git Bash может отсутствовать — shim'и в `~/.cargo/bin` не
  полные; использовать toolchain-напрямую:
  `export PATH="/c/Users/Lis/.rustup/toolchains/stable-x86_64-pc-windows-msvc/bin:$PATH"`.
- Смоки и тесты запускать через `cargo test -p <крейт> --lib [-- <фильтр>]`.

## UI (egui 0.36)

- Любая правка раскладки (панель/окно/ScrollArea/секция) — со страж-тестом
  видимости по скиллу `egui-layout-guard` (оба варианта: док + плавающее
  окно; опорные подписи — снизу сгиба).
