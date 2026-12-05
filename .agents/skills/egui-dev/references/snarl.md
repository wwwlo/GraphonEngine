# Нодовые графы: egui-snarl 0.12

Источники: docs.rs [SnarlViewer](https://docs.rs/egui-snarl/0.12/egui_snarl/ui/trait.SnarlViewer.html), [Snarl](https://docs.rs/egui-snarl/0.12/egui_snarl/struct.Snarl.html), [PinInfo](https://docs.rs/egui-snarl/0.12/egui_snarl/ui/struct.PinInfo.html). Совместим с egui 0.36.

## Модель

- `Snarl<T>` — граф: узлы `T` + рёбра; доступ по `NodeId` (usize-подобный индекс).
- UI-слой отделён: трейт `SnarlViewer<T>` отдаёт snarl'у заголовки/пины/тело нод и принимает решения о соединениях. **Трейт не dyn-compatible** — храните конкретный тип.
- serde — опциональная фича крейта (blanket `SerializableAny` для элементов).

## SnarlViewer: обязательные методы (5)

```rust
impl SnarlViewer<MyNode> for Viewer {
    fn title(&mut self, node: &MyNode) -> String;
    fn inputs(&mut self, node: &MyNode) -> usize;   // show_input вызовется для 0..inputs()
    fn show_input(&mut self, pin: &InPin, ui: &mut egui::Ui, snarl: &mut Snarl<MyNode>)
        -> impl SnarlPin + 'static;                  // рисует вход, возвращает вид пина
    fn outputs(&mut self, node: &MyNode) -> usize;
    fn show_output(&mut self, pin: &OutPin, ui: &mut egui::Ui, snarl: &mut Snarl<MyNode>)
        -> impl SnarlPin + 'static;
}
```

Пины идентифицируются так: `pin.id.node` (NodeId) + `pin.id.input` / `pin.id.output` (номер порта).

## SnarlViewer: предоставляемые методы (выборочно, все с дефолтами)

- Тело ноды: `has_body` / `show_body(node, inputs: &[InPin], outputs: &[OutPin], ui, snarl)`; `has_footer` / `show_footer`.
- Шапка и оформление: `show_header` (по умолчанию — title), `node_frame`, `header_frame`, `has_node_style`, `apply_node_style`, `node_layout` (раскладка 5 частей ноды: header/body/footer/input pins/output pins), `final_node_rect` (итоговый rect; можно менять позицию ноды).
- Провода: `connect(&mut self, from: &OutPin, to: &InPin, snarl)` — срабатывает при драге провода между пинами (дефолт — соединить); `disconnect(from, to, snarl)`; `drop_outputs(&OutPin, snarl)` / `drop_inputs(&InPin, snarl)` — снять все провода пина; `has_wire_widget` / `show_wire_widget` — виджет на проводе.
- Меню: `has_graph_menu` / `show_graph_menu(pos: Pos2, ui, snarl)` — ПКМ по фону (добавление нод); `has_node_menu` / `show_node_menu` — ПКМ по ноде; `has_dropped_wire_menu` / `show_dropped_wire_menu(pos, ui, src_pins: AnyPins, snarl)` — меню при отпускании провода на пустоте (можно создать ноду и тут же соединить).
- Фон и трансформация: `draw_background(...)` (по умолчанию `BackgroundPattern::draw`); `current_transform(&mut self, to_global: &mut TSTransform, snarl)` — прочитать/переопределить pan-zoom.
- Ховер-попап ноды: `has_on_hover_popup` / `show_on_hover_popup`.

## Snarl: мутации и доступ

```rust
let id = snarl.insert_node(pos, MyNode { .. });      // -> NodeId
let id = snarl.insert_node_collapsed(pos, node);
let node = snarl.remove_node(id);                     // -> T; паника, если нет
snarl.connect(from: OutPinId, to: InPinId) -> bool;   // false, если провод уже есть; паника без нод
snarl.disconnect(from, to) -> bool;
snarl.drop_inputs(pin: InPinId) -> usize;             // снять все входящие, вернуть сколько
snarl.drop_outputs(pin: OutPinId) -> usize;
snarl.open_node(id, open: bool);                      // свернуть/развернуть
snarl.get_node(id) -> Option<&T>;  snarl.get_node_mut(id) -> Option<&mut T>;
snarl.get_node_info(id) -> Option<&Node<T>>;          // + позиция
snarl.nodes() -> NodesIter;  snarl.node_ids();  snarl.nodes_pos();
snarl.wires() -> impl Iterator<Item = (OutPinId, InPinId)>;
snarl.in_pin(id: InPinId) -> InPin;  snarl.out_pin(id: OutPinId) -> OutPin;
// Index<NodeId> / IndexMut<NodeId>
```

## Отрисовка

```rust
let mut viewer = Viewer { .. };
let style = SnarlStyle::default();
snarl.show(&mut viewer, &style, "my_snarl", ui);   // внутри &mut Ui вашей панели
```

Pan/zoom и позиции узлов snarl ведёт сам (persisted по id).

## PinInfo — вид пина (возврат из show_input/show_output)

Конструкторы форм: `PinInfo::circle()`, `triangle()`, `square()`, `star()` (ромба нет). Константные билдеры `self -> Self`:

- `with_shape(PinShape)`, `with_fill(Color32)`, `with_stroke(Stroke)`,
- `with_wire_style(WireStyle)`, `with_wire_color(Color32)` — стиль/цвет провода, растущего из пина;
- поле `position: Option<f32>` — своя вертикальная позиция пина.

Методов `with_label`/`alt` нет — подписи к пинам рисуются содержимым `show_input`/`show_output` (`ui.label(...)`), а тип порта кодируют цветом/формой пина.

## Паттерн

- Валидацию соединений делайте в `connect` (там же — пометка «граф изменился»); `Snarl::connect` возвращает bool и сам следит за дублями проводов.
- Данные нод (`T`) держите сериализуемыми — весь `Snarl<T>` сохраняется как один объект вместе с позициями.
