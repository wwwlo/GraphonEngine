# UI Style System — Iteration A (Style Core)

This implementation extends the existing .gui retained UI model without a
schema version bump or changing the rendering pipeline.

## Authoring

Style sheets live beneath assets/ (default: ui_styles/default.gstyle).
A style sheet is YAML with three maps:

- tokens: typed literal values or aliases using ref
- classes: named maps of component.property -> literal or {token: name}
- variants: component -> variant -> property map

Token types: color, number, dimension, opacity, font, texture, radius,
spacing, glass. Values resolve to existing UI field types: RGBA (linear),
f32 or string. Aliases require matching declared token types, and cycles
are rejected. Invalid values and references produce diagnostics; the
affected component keeps its original value.

To bind a visual element, add a style metadata component before or after
its drawable component:

    - name: play
      components:
        - style:
            sheet: ui_styles/default.gstyle
            classes: [rounded]
            variants: { button: primary }
            overrides:
              button.text_color: [1, 1, 1, 1]
        - button: { text: "Play" }

An empty sheet selects ui_styles/default.gstyle. Style metadata is kept
in the serialized source, including clipboard, fragment expansion and
undo snapshots. The style component itself neither renders nor reacts
to user input.

Static precedence: component defaults / serialized authored data,
then component variant, ordered classes (later wins), and local overrides.
Play/Behavior/animation changes apply to the resolved runtime after this
static stage. Only visual field names can be styled; text content and
widget values cannot be overridden through styles.

## Runtime integration

World::rebuild_ui merges canvases, expands fragments, then calls the style
resolver on the merged runtime copy. The resolver caches each .gstyle load
per rebuild; it does not run per frame. Localization, font collection,
layout and GPU bake observe the resolved values. Interactive UI Preview
does the same on a transient copy; the authoring runtime and saved YAML
retain the original links and values.

Changes to .gstyle files are recognized by the asset watcher. A valid
style asset change rebuilds active affected UI; a malformed change is
reported and does not replace the current runtime frame.

## Editor scope

Iteration A adds the Style metadata component to the Inspector with
sheet and class editing. Variant and override editing currently uses
the .gui source; the planned Style-aware Inspector belongs to Iteration C.
The non-Preview authoring canvas still shows authored base values.
Use Preview to see resolved styles.

## Testing

Core unit tests in graphon_ui::style verify sheet roundtrip, alias
resolution, cycle/type errors, cascade precedence, non-destructive
author data, bad assets and rejection of nonvisual style properties.
Run: cargo test -p graphon_ui

Demo: assets/ui/style_system_demo.gui
