# YAML syntax reference

The full grammar a working engineer needs: documents, indentation, collections, scalar flavors, flow style, comments, anchors and merge keys, tags. Type resolution is covered separately in [type-resolution.md](type-resolution.md); multi-line block scalars in [block-scalars.md](block-scalars.md).

## Documents and streams

A file (stream) is one or more **documents**, each a single root node, separated by markers:

- `---` — starts a document. Optional before the first one; convention (and yamllint's `document-start` rule) puts it at the top of CI/config files.
- `...` — explicitly ends a document; rarely needed.
- Directives, if any, sit before the first `---`: `%YAML 1.2` (a version *claim*, parsers mostly ignore it) and `%TAG !e! tag:example.com,2000:` (tag shorthand).

```yaml
%YAML 1.2
---
kind: one
---
kind: two
```

Consumers differ: `yaml.safe_load` refuses multi-document streams (`expected a single document in the stream`) — use `yaml.safe_load_all`. kubectl and many CI runners apply every document. Know your consumer before writing a multi-doc file.

## Indentation

- **Spaces only.** A tab in a line's leading whitespace is a parse error. Tabs are legal *inside* scalar content, after the indentation.
- Nodes at the same nesting level sit at the same column; a child is indented deeper. Indentation is relative per construct — there is no fixed step, but pick one (2 spaces is convention) and stay consistent.
- The one deliberate exception: a block sequence under a mapping key may sit at the **same** column as its key:

```yaml
services:
- one
- two          # same column as `services` — legal
```

  Indented lists (`services:\n  - one`) are the more common style; don't mix both in one file.
- Comment lines (`# ...`) may sit at any indentation without breaking structure.

## Mappings

`key: value` — colon must be followed by a space (in block context). A mapping entry with nothing after the colon has a null value: `key:` ≠ `"key"` as a value.

- Keys can technically be any YAML node; in practice they are scalars. Keys are case-sensitive strings (or numbers/booleans if you let them be — `1: a` creates integer key `1`; quote `"1"` to keep it textual).
- Keys must be unique within one mapping. Many parsers silently overwrite duplicates instead of erroring — see validation.md.
- Complex (multi-line) keys exist but are rare; know them when reading:

```yaml
? [a, complex, key]
: value
```

- Empty collections: `{}` is an empty mapping, `[]` is an empty sequence.

## Sequences

`- item`, one dash per entry, items at a consistent column. Sequences nest freely:

```yaml
containers:
  - name: web
    image: nginx      # mapping entries continue at a deeper column than the dash
    ports:
      - 80
  - name: db
    image: postgres
matrix:
  - - 1
    - 2              # sequence of sequences
```

A mapping entry is allowed directly after the dash: `- name: web` — the entry's remaining keys align under the first key.

## Scalars: the four flavors

Every scalar is written one of four ways, and the flavor decides both its *type* and how line breaks behave:

| Flavor | Example | Type | Line breaks |
|---|---|---|---|
| plain | `hello`, `1.5`, `no` | guessed from spelling | may span lines, folds to spaces |
| single-quoted | `'hello'` | always string | may span lines, folds to spaces |
| double-quoted | `"a\nb"` | always string | may span lines, folds to spaces |
| block | `\|`, `>` | always string | controlled explicitly |

### Plain

No quotes. Restrictions: cannot be empty; cannot start with an indicator character (`- ? : , [ ] { } # & * ! | > ' " % @ \``); ends at `: ` (colon+space) and at ` #` (space+hash); leading/trailing whitespace is stripped.

`http://example.com` is a legal plain scalar — the colon is not followed by a space, and `#` is not preceded by one. `key: a: b` is a parse error, and `key: value # note` silently ends the value at `#`.

A plain scalar may continue on the next line at a deeper indent — and **folds into one line with single spaces**:

```yaml
description: this long text
  continues here
```

→ `"this long text continues here"`. If you wanted the line break, this is a bug, not style.

### Single-quoted

Only one escape rule: a quote character doubles (`'it''s'` → `it's`). Backslashes are literal: `'C:\path'` is unchanged. May span lines; the break folds to a space.

### Double-quoted

Full escape set: `\n \t \r \0 \a \b \v \f \e \" \\ \/`, `\x41`, `\u0041`, `\U00000041`, plus `\ ` and `\<TAB>` for explicit whitespace. May span lines; the break folds to a space — a long quoted string silently loses its newlines. Use a block scalar instead.

### Block

`|` (literal) and `>` (folded) with chomping and indentation indicators — the single most error-prone corner of the language: [block-scalars.md](block-scalars.md).

## Comments

`#` starts a comment at the beginning of a line or after whitespace, to end of line. Inside quoted scalars a `#` is just content. Comments have no representation in the parsed data — they survive only in round-trip parsers (ruamel.yaml) or are destroyed by rewrite tools (yq, most `yaml.dump` calls).

## Flow style

JSON-like: `[a, b, c]`, `{a: 1, b: 2}`, freely nestable. Useful for short values on one line (`env: [a, b]`); hard to read beyond that.

- In flow context, plain scalars additionally may not contain `,` `[` `]` `{` — quote anything with punctuation.
- **JSON is almost a subset of YAML 1.2**, but not of YAML 1.1: `{"a":"b"}` (no space after the colon) is rejected by strict 1.1 parsers. Modern files mostly work; old parsers choke.

## Anchors, aliases, merge keys

Anchors name a node; aliases reuse it:

```yaml
base: &defaults
  retries: 3
  timeout: 30

service:
  <<: *defaults        # merge key: splice the anchored mapping in
  timeout: 60          # local keys win over merged ones

list_reuse:
  endpoints: *defaults # alias as a plain value: same node referenced
```

Facts that matter:

- **No forward references**: the anchor must appear *before* the alias (document order = parse order).
- **Reference, not copy**: PyYAML deserializes aliases to the same Python object — mutating one alias mutates all of them. Other loaders copy values. Write configs that are correct under *copy* semantics; the identity behavior is then only a pleasant surprise, never a bug.
- **Recursive anchors** (`a: &x {b: *x}`) are legal; several loaders fail or hang on them. Avoid.
- **`<<` is a YAML 1.1 feature.** PyYAML, ruamel, Psych, go-yaml v2/v3 and js-yaml apply it; serde_yaml 0.9+ does not — it surfaces a literal `<<` string key. In 1.2 the formal route is the `!!merge` tag; in practice, prefer duplication or tooling (yq `*=`) when a consumer doesn't support merges.

## Tags

An explicit tag pins a node's type, bypassing guessing:

```yaml
version: !!str 1.10     # string "1.10", not float 1.1
exact: !!int "42"       # int 42
blob: !!binary aGVsbG8= # base64 → bytes
stamp: !!timestamp 2024-01-15
```

Common standard tags: `!!str !!int !!float !!bool !!null !!seq !!map !!binary !!timestamp`. Custom tags (`!MyType`, verbatim `!<tag:example.com,2000:app/type>`) are for object-mapping loaders; `safe_load` rejects them (`could not determine a constructor`).

`!!str` is the alternative to quotes for forcing a string — useful mid-pipeline where quoting is awkward; quotes remain the everyday answer.

## Reading checklist

When you open an unfamiliar YAML file, the things that actually predict parsing trouble are: tabs in the leading whitespace, unquoted values that look like numbers/booleans/dates, `: ` or ` #` inside plain values, `|` vs `>` choices with chomping, `<<` merges in a consumer that may not support them, and multiple `---` documents. Check those first.
