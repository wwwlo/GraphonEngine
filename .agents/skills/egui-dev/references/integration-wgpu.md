# Интеграция egui 0.36 + winit/wgpu (без eframe)

Источники: docs.rs [egui 0.36.2](https://docs.rs/egui/0.36.2), [egui-winit 0.36.2](https://docs.rs/egui-winit/0.36.2), [egui-wgpu 0.36.2](https://docs.rs/egui-wgpu/0.36.2).

## Роли крейтов

- **egui-winit::State** — «Handles the integration between egui and a winit Window»; рекомендация доков — один State на окно/viewport. Живёт там, куда приходят winit-события.
- **egui::Context** — построение UI и тесселяция.
- **egui_wgpu::Renderer** — рисование UI-примитивов в wgpu-пасс.

## egui-winit::State

```rust
pub fn new(
    egui_ctx: Context,                          // свой Context (клон)
    viewport_id: ViewportId,                    // обычно ViewportId::ROOT
    display_target: &dyn HasDisplayHandle,      // окно
    native_pixels_per_point: Option<f32>,
    theme: Option<Theme>,
    max_texture_side: Option<usize>,
) -> Self;
```

Методы (все задокументированы):

- `on_window_event(&mut self, window, &WindowEvent) -> EventResponse` — вызывать на каждое событие; результат накапливается во внутреннем `egui_input`.
- `take_egui_input(&mut self, window) -> RawInput` — достаёт накопленный ввод; сам заполняет `time` и `screen_rect`, но **не** заполняет `RawInput::viewports` — для мультиокон вызвать `update_viewport_info`.
- `handle_platform_output(&mut self, window, PlatformOutput)` — обновляет курсор, пишет в клипборд, открывает URL, обновляет IME.
- Доступ к состоянию: `egui_input()`/`egui_input_mut() -> &mut RawInput` (ручная правка ввода до пасса), `egui_ctx()`.
- Прочее: `set_max_texture_side`, `on_mouse_motion((f64, f64)) -> bool` (raw mouse motion), `is_pointer_in_window()`, `is_any_pointer_button_down()`, `clipboard_text`/`set_clipboard_text`, `allow_ime`, accesskit-методы.

## Кадр UI (Context)

```rust
pub fn run_ui(&self, new_input: RawInput, run_ui: impl FnMut(&mut Ui)) -> FullOutput;
```

- Замыкание получает `&mut Ui` (Ui deref'ится в Context).
- Альтернатива: `begin_pass(RawInput)` + `end_pass() -> FullOutput`; доки: «It is usually better to use run_ui» (поддержка мультипасс-layout через `request_discard`).
- Метода `run` на странице Context 0.36 нет.

```rust
pub fn tessellate(&self, shapes: Vec<ClippedShape>, pixels_per_point: f32) -> Vec<ClippedPrimitive>;
```

## FullOutput — контракт интеграции

| Поле | Что делать |
|---|---|
| `platform_output: PlatformOutput` | скормить `State::handle_platform_output` |
| `textures_delta: TexturesDelta` | **применить `set` до рисования, `free` — после** (доки FullOutput) |
| `shapes: Vec<ClippedShape>` | → `tessellate(shapes, pixels_per_point)` |
| `pixels_per_point: f32` | передать в tessellate и в ScreenDescriptor |
| `viewport_output` | мультиоконность: создать/закрыть нативные окна по мапе |

## TexturesDelta

- `set: HashMap<TextureId, SmallVec<[ImageDelta; 1]>>` — новые/изменённые текстуры («Apply before painting»); дельты приходят **кусочками** — применить все.
- `free: HashSet<TextureId>` — «Textures to free after painting».
- `clear()` — очистить после применения. Реализует `Drop`; документированной паники на Drop в доках нет.
- `load_texture` — «only call this ONCE… NOT in your main GUI code» (не immediate-safe).

## egui_wgpu::Renderer (0.36: paint() больше нет)

```rust
let mut renderer = egui_wgpu::Renderer::new(
    &device,
    output_color_format,   // «preferably gamma-space Rgba8Unorm or Bgra8Unorm»
    RendererOptions::default(),
);
```

Кадр:

```rust
// 1) текстуры
for (id, deltas) in &full.textures_delta.set {
    for delta in deltas { renderer.update_texture(&device, &queue, *id, delta); }
}
for id in &full.textures_delta.free { renderer.free_texture(id); }
full.textures_delta.clear();

// 2) загрузка геометрии: ОБЯЗАТЕЛЬНО до render (иначе паника).
//    Возвращает CommandBuffer'ы пользовательских колбэков — их надо засабмитить.
let user_cmds = renderer.update_buffers(&device, &queue, &mut encoder, &prims, &screen);

// 3) рисование: требуется RenderPass<'static>
let mut rpass = encoder.begin_render_pass(&desc).forget_lifetime(); // wgpu::RenderPass::forget_lifetime
renderer.render(&mut rpass, &prims, &screen);
drop(rpass);
queue.submit([user_cmds, vec![encoder.finish()]].concat());
```

```rust
pub struct ScreenDescriptor {
    pub size_in_pixels: [u32; 2],   // физические пиксели
    pub pixels_per_point: f32,      // HiDPI-фактор
}
```

`RendererOptions` (все поля, по докам):

- `msaa_samples: u32` — степень двойки; 0/1 = выключено (по умолчанию). Нужно в основном при встраивании 3D.
- `depth_stencil_format: Option<TextureFormat>` — по умолчанию `None`: «egui doesn't need depth/stencil».
- `dithering: bool` — по умолчанию `true`; убирает бандинг, предполагает sRGB-выход.
- `predictable_texture_filtering: bool` — по умолчанию `false`; софт-фильтрация для предсказуемых снапшотов; есть константа `RendererOptions::PREDICTABLE`.

### Текстуры

- `update_texture(device, queue, id, &ImageDelta)` / `free_texture(&id)` / `texture(&id) -> Option<&wgpu::Texture>`.
- Нативная wgpu-текстура → `TextureId`: `register_native_texture(device, &TextureView, FilterMode)` — **формат обязан быть `Rgba8Unorm`**, `compare` сэмплера игнорируется. Вариант с полным дескриптором — `register_native_texture_with_sampler_options`. Обновление существующего id — `update_egui_texture_from_wgpu_texture(_with_sampler_options)`.

### Кастомный рендер в egui-пассе

```rust
impl egui_wgpu::CallbackTrait for MyCallback {  // trait CallbackTrait: Send + Sync
    // ОБЯЗАТЕЛЬНЫЙ метод:
    fn paint(&self, info: PaintCallbackInfo,
             render_pass: &mut wgpu::RenderPass<'static>,
             resources: &egui_wgpu::CallbackResources) { /* draw-команды */ }
    // с дефолтами (возвращают Vec<CommandBuffer>):
    // fn prepare(&self, device, queue, screen, egui_encoder, resources) -> Vec<CommandBuffer>
    // fn finish_prepare(&self, device, queue, screen, egui_encoder, resources) -> Vec<CommandBuffer>
}

// Вставка в UI (0.36: new_paint_callback, не new_paint):
let paint_cb = egui_wgpu::Callback::new_paint_callback(rect, MyCallback { .. });
ui.painter().add(paint_cb);
```

- Порядок command buffers из `prepare` = порядку `Shape::Callback` в списке фигур; они возвращаются из `update_buffers`.
- Общие ресурсы колбэков — поле `Renderer::callback_resources: CallbackResources`.

## Координаты и масштаб

- Все координаты egui — **points** (логические пиксели), origin в верхнем левом углу (`RawInput` доки). Разделение points→pixels — через `pixels_per_point` в RawInput/FullOutput/ScreenDescriptor.
- Поверхностный формат: доки Renderer рекомендуют гамма-пространственный `Rgba8Unorm`/`Bgra8Unorm` — конверсия гаммы происходит внутри шейдеров egui-wgpu.
