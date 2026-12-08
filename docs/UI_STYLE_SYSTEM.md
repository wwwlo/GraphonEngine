# UI Style System — Iterations A+B

GraphonEngine retains its original `.gui` data model, event routing,
Behavior references, animation paths and retained `graphon_ui` renderer.

## Iteration A — Style Core

- Project style assets: `assets/ui_styles/*.gstyle` (YAML version 1).
- Tokens: `color`, `number`, `dimension`, `opacity`, `font`,
  `texture`, `radius`, `spacing`, `glass`; typed aliases with cycle
  detection.
- Named classes, component variants, local overrides and style links
  stored in a `style` metadata component of an ordinary `.gui` element.
- Resolution takes place once per document rebuild after fragments and
  canvases are merged, before localization, font loading, layout and bake.
  Original `.gui` fields and Undo snapshots remain unmodified.
- A per-rebuild stylesheet cache avoids repeated I/O; styles are never
  resolved on the rendering frame path. UI Preview resolves a transient
  copy. The asset watcher rebuilds active UI when a valid `.gstyle` is saved.

## Iteration B — Semantic, size and state variants

Semantic and size variants are separate maps inside the `style` component:

```yaml
- name: start
  components:
    - style:
        sheet: ui_styles/default.gstyle
        classes: [rounded]
        variants: { button: primary }
        size_variants: { button: large }
        disabled: false
        selected: false
        overrides:
          button.text_color: [1, 1, 1, 1]
    - button: { text: "Start" }
```

`variants` changes appearance and `size_variants` changes widget
presentation parameters (such as font size, corner radius or header/row
height). Fixed Transform2D offsets remain authoritative if explicitly
provided; no automatic size mutation is performed by a style rule.

The default style asset defines `button: primary/secondary/danger` and
`button: small/medium/large`. It also provides semantic variants and/or
size presets for GlassPanel, Panel, TextInput, Dropdown, Tabs, CheckBox,
RadioButton, Slider and ProgressBar.

Add the following to `.gstyle` to define persistent and interactive states:

```yaml
sizes:
  button:
    small:
      button.size: 12.0
      button.corner_radius: 7.0

states:
  checkbox:
    checked:
      checkbox.check: [0.2, 0.48, 0.95, 1.0]
  button:
    disabled:
      button.normal: [0.22, 0.25, 0.30, 0.55]

variant_states:
  button:
    primary:
      focused:
        button.normal: [0.35, 0.62, 1.0, 1.0]
      pressed:
        button.normal: [0.12, 0.31, 0.78, 1.0]
```

**Supported visual states:** `normal`, `hover`, `pressed`,
`focused`, `disabled`, `selected`, `checked`. Resolution order
on an element: normal → checked → selected → focused → hover → pressed →
disabled. Unspecified fields retain their original colors. Component
and variant state rules are compiled into typed RGBA fields at document
rebuild; the rendering path only applies cached colors to the already
existing element clone.

**State rules are paint-only.** State-dependent changes to text content,
interactive value, layout, font size, asset paths or event routing are
rejected with diagnostics. For legacy widgets, a state rule targeting
`button.normal` is redirected to the active `hover` or `pressed`
visual slot while in that state; this preserves existing hover/press
fallbacks. A missing disabled palette falls back to visibly muted colors.

### Disabled behavior

Setting `style.disabled: true` excludes an element and its descendants
from pointer hits, click/change interaction, keyboard/gamepad focus,
slider drag, text editing and wheel input. `UiRuntime::set_property`
and `get_property` support `<element>.style.disabled` and
`<element>.style.selected` as boolean values. Disabling an active
element immediately evicts transient focus, hover, press, drag and edit
state, preventing late events on mouse release.

`selected` is a persistent visual flag that can be used with any styled
element; CheckBox and RadioButton additionally expose `checked` based
on their live runtime value. Tabs and Dropdown expose selected visuals
from their current active item.

### Inspector

Select an element with a `Style` component in UI Editor. The Inspector
provides stylesheet path, classes, semantic and size variant names for
each supported component on that element, plus Disabled and Selected
checkboxes. You can switch these without changing widget content,
hierarchy, Behavior references or animation tracks. Advanced searchable
style pickers and per-property source inspection remain in Iteration C.

### Tests

- `cargo test --locked -p graphon_ui --lib style::tests::`
- `cargo test --locked -p graphon_ui --lib style_disabled_`
- `cargo test --locked -p graphon_ui --lib disabled_container_`
- `cargo check --locked -p graphon_app`
- `cargo fmt --all -- --check`

The tests cover stylesheet parsing and typed token aliases, static
precedence, variant and size composition, transient state colors,
disabled reentrancy, parent-container blocking, absence of late input
events, and preservation of textual content and authoring data.

Demo: `assets/ui/style_system_demo.gui`.
