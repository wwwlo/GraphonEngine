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

## Iteration C — Visual Authoring

The UI Editor's right sidebar now includes **Style System (.gstyle)** with
four editable tabs. The existing canvas and component editor remain usable.

1. **Tokens** — color/number/dimension/opacity/font/texture/radius/spacing/
   glass tokens, aliases, typed value editors, rename propagation and usage
   counts. Renaming a token updates aliases and all in-sheet rule references.
2. **Classes** — create, rename, delete, and edit multi-component rules
   without writing YAML by hand. Class ordering is authoritative in .gui.
3. **Components** — edit semantic variants, independent size variants,
   shared states, and variant-specific state rules using field pickers.
4. **Themes** — create named token-override maps. Each overridden token must
   retain the base token's type. The default sheet includes light, dark and
   high_contrast examples. The Style Inspector can select a named theme for
   an element. Global runtime theme switching belongs to Iteration D.

Each stylesheet has an independent in-memory undo/redo history and an
explicit **Save .gstyle** action. Existing sheets are never overwritten when
external changes have occurred without an explicit reload. The editor warns
about invalid token aliases and theme types before saving. Dirty style assets
participate in Save All and the close/tab unsaved-changes guard.

### Style-aware Inspector

Select an element, add a Style component (if it has none), and expand
**Style properties / computed**. The inspector displays each styleable
component field, its effective resolved value, and the winning cascade
source: Component default, Variant, Size, Class, or Local override.

You can bind a compatible named token, create/edit a local literal,
reset a local override, choose classes and component variants from their
defined lists, or **Extract** a computed value into a named token. Extract
stages a new token in the style sheet's in-memory editor and adds the
matching binding to the .gui element. Save both files to persist the change.
Style operations never overwrite event handlers, labels, values, Transform2D
anchors, animation tracks or Behavior references.

Multi-selection also supports applying/removing shared classes, common
variants/sizes and Disabled, without having to edit every element.

### Palette and Drag & Drop

- Search by component name, foldable categories (Containers, Controls,
  Indicators, Text, Media), small component thumbnail, favorite toggle.
  Favorites are stored in assets/ui_palette_favorites.yaml.
- Choose one component and its semantic/size presets **before dragging**;
  the drag payload snapshots those choices so subsequent palette changes
  cannot change an active drag operation.
- Drag over Canvas for a ghost preview and container drop outline. Vertical
  and Horizontal LayoutBox parents also show the exact insertion line.
  Optional grid snapping is applied in design coordinates.
- Drop into nested containers using **parent-local** Transform2D offsets.
  Existing layout containers place child widgets in their flow, and reorder
  siblings based on the drop position.
- Palette drag onto a Hierarchy container inserts a child. Drag onto a
  noncontainer row inserts its sibling after the target.
- Escape cancels the egui drag payload; one completed drop creates one
  .gui Undo snapshot, including the style binding.
- Legacy click-to-insert, user templates, hierarchy reparent and regular
  widget editing remain available.

### Verification commands

    cargo fmt --all
    cargo test --locked -p graphon_ui --lib
    cargo test --locked -p graphon_app --lib ui_panel::
    cargo check --locked -p graphon_app

The Style Core/Component Variants implementation has not received a
successful compile run in the current environment; validate the entire
feature branch before merging to master.

## Iteration D — Production Readiness

### Runtime theme switching

The engine builds an \`UiStyleSession\` from the expanded author document
after Canvas merging and fragment expansion. The session compiles and caches
each stylesheet, tracks the elements using it, and retains the original
source. Runtime values never get baked into the saved \`.gui\`.

\`\`\`rust
// World API. Available in Play, and retained across Play/Stop snapshots.
let update = world.set_ui_theme("dark")?;
assert_eq!(world.ui_theme(), "dark");
// Return to authored/default styles:
world.set_ui_theme("")?;
\`\`\`

Per-element \`style.theme\` has priority over the runtime-wide theme. A sheet
without the requested global theme gracefully retains its base tokens.
Unknown theme requests return an error without changing the last good UI.
The UI Editor's **interactive Preview** has a theme dropdown which calls
\`UiRuntime::set_style_theme\` on its own transient state. This does not
mutate the authoring runtime or its Undo history.

### Hot reload and incremental invalidation

\`UiStyleSession\` indexes every compiled stylesheet after nested fragments
have been expanded. Saving a valid \`.gstyle\` updates only its consumers:

- A change to a token resolves aliases and identifies only classes, variants,
  size rules, state rules or overrides that reference changed token values.
- Changed style fields are applied transactionally to affected elements. Live
  widget values, text edits, animation/Behavior writes, focus and press state
  remain unchanged.
- Only typography, dimensions or layout-affecting field updates invalidate
  layout. Paint-only changes mark the frame dirty but retain layout.
- Changed texture/font references load additional image/font resources
  without recreating the existing glyph atlas.
- No per-frame stylesheet parsing or YAML processing is performed; no whole
  world/UI rebuild is needed for an ordinary theme or style asset change.

Invalid assets fail validation before publication. The last valid sheet and
rendered state are retained; diagnostics identify the offending rule/path.
Validation includes unused classes/variants, all named themes, token aliases,
invalid properties, invalid numeric values and paint-only state rules. Only
an explicit \`.gui\` structural change triggers the normal full UI rebuild.

### Legacy migration

Old \`.gui\` files remain supported unchanged, including in-place colors,
existing UI Theme swatches and animation/Behavior paths. The Style Editor
provides explicit migration actions under **Migration: ui_theme.yaml → .gstyle**.

**Import** creates new typed \`legacy.*\` tokens from old RGBA swatches,
idempotently, without overwriting existing tokens. **Bind matching colors**
adds token overrides only to matching styleable fields; original literal
values are preserved in each component as fallbacks. Migration leaves
\`.gui\` at schema version 1. Save both documents after reviewing the diff,
or Undo the migration to revert it. Invalid swatches are rejected and name
collisions receive stable suffixes.

### Production regression coverage

\`\`\`powershell
cargo test --locked -p graphon_ui --lib
cargo check --locked -p graphon_app
cargo test --locked -p graphon_app --lib ui_panel::
cargo fmt --all -- --check
\`\`\`

Automated tests include typed aliases/cycles, semantic and size cascade,
all authored state rules, disabled input/focus, computed style sources,
backward-compatible YAML round trips, migration idempotence, runtime input
preservation across theme switches, invalid hot-reload rollback, nested
fragment style dependencies, and a 1,000-element dependency-filter test.

The dedicated \`.github/workflows/ui-style-system.yml\` workflow executes
the same suite on Windows when GitHub Actions runners are available.
The 1,000-element test checks *work scaling* (only changed dependents are
evaluated), not an absolute duration, so it remains deterministic across
developer machines and CI instances.

**Release gate:** do not merge without a successful full Rust formatter,
core tests, editor integration tests and a local Play/Preview smoke test.
