---
name: yaml-syntax
description: Справочник по YAML-синтаксису — модель данных, резолюция типов (Norway problem — no/yes/on/off превращаются в false/true, версии 1.10 → 1.1, octal, sexagesimal), кавычки, block-скаляры | и > с чомпингом, якоря/алиасы/merge, диалекты YAML 1.1 vs 1.2 (PyYAML, js-yaml, serde_yaml, go-yaml), валидация и отладка файлов (yamllint, yq, python). Применять при любом создании и правке .yaml/.yml — GitHub Actions, docker-compose, k8s, ansible, CI-конфиги — при ошибках парсера («mapping values are not allowed here», таб в отступе), при значениях не того типа, при многострочных строках и отступах, при «два инструмента парсят файл по-разному» — даже если слово YAML не произнесено.
---

# YAML Syntax & Debugging

Working reference for writing and debugging YAML: the data model, scalar type resolution (the #1 source of silent bugs), quoting, block scalars, anchors, and a validation workflow. Dialect differences between parsers (YAML 1.1 vs 1.2) are first-class here, because "valid YAML" often parses to *different values* in PyYAML, js-yaml, and serde_yaml.

## How to use this skill

1. Writing a multi-line string (script in `run:`, embedded config, prose)? Read [references/block-scalars.md](references/block-scalars.md) — never guess `|` vs `>` and the chomping indicator.
2. A value came out the wrong type (`no` → `false`, `1.10` → `1.1`, `010` → `8`, a date became a datetime object)? Read [references/type-resolution.md](references/type-resolution.md).
3. Parser threw an error, or the file silently parses wrong? Check the **Debugging table** below, then [references/validation.md](references/validation.md).
4. Anything else about the language (indentation, quoting, flow style, anchors, tags)? Read [references/syntax.md](references/syntax.md).

## The data model in 30 seconds

A YAML file is a tree. Every node is one of exactly three kinds:

- **scalar** — one value: `42`, `hello`, `true`, `~` (null)
- **sequence** — ordered list: `- item`, or `[a, b]` in flow style
- **mapping** — key → value pairs: `key: value`, or `{a: b}`

Nesting happens only through indentation (block style) or brackets (flow style). Indentation is *structure*, not formatting: siblings must sit at the same column, a child sits deeper — that is the entire grammar. Two consequences:

- Tabs are illegal in indentation, spaces only (trap #1).
- The file carries no schema: every scalar's *type* is guessed from its spelling (traps #2, #3). Quoted and block scalars are always strings — that's the escape hatch.

## Top 10 traps

1. **Tabs in indentation are illegal.** A tab in a line's leading whitespace kills the parse: `found character that cannot start any token` (PyYAML) or `found a tab character that violates indentation` (libyaml). Tabs *inside* a value are fine — the rule is about indentation only.

2. **`no` / `yes` / `on` / `off` are booleans — in YAML 1.1.** PyYAML, libyaml, Ruby Psych and go-yaml v2 load `no` as `false` (the Norway problem: country code NO). Modern js-yaml, serde_yaml 0.9+ and go-yaml v3 follow the 1.2 core schema where only `true`/`false` are booleans. Same file, different tools, different values. Always write `true`/`false`.

3. **Scalars that look like data silently change type.** `1.10` → float `1.1` (trailing zero gone), `010` → `8` in 1.1 octal but `10` in 1.2, `1:30` → `90` (1.1 sexagesimal), `+4912345678` → integer (the `+` vanishes), `2024-01-15` → a `date`/`datetime` object in PyYAML/Psych. Quote versions, phone numbers, zip codes, IDs, dates-as-strings. Full tables: [references/type-resolution.md](references/type-resolution.md).

4. **A plain scalar ends at `: ` and at ` #`.** `url: http://example.com` is fine (colon not followed by space); `msg: warning: disk full` is an error (`mapping values are not allowed here`); `key: value # comment` drops everything from `#`. Quote values containing `: ` or ` #`.

5. **Block scalars differ in more ways than `|` vs `>`.** Folding (`>`), chomping (`-` / `+` / default clip) and the indentation rule (set by the first non-empty line — deeper lines keep their extra spaces) each cause vanishing or extra newlines. Never guess: [references/block-scalars.md](references/block-scalars.md).

6. **`key:` (empty) ≠ null ≠ missing key.** All three look alike in YAML dumps but behave differently downstream (`.get()` defaults, patch/merge semantics, diff noise). Pick one spelling deliberately.

7. **Duplicate keys are silently overwritten** by PyYAML, older kubectl and friends — no error, last one wins. js-yaml and go-yaml v3 do error. Hand-merges and JSON→YAML conversions are where duplicates breed. Detection: [references/validation.md](references/validation.md).

8. **Anchors are references, not copies — depending on the loader.** In PyYAML, `*x` deserializes to the *same object*: mutate through one alias, all change. Merge keys `<<: *anchor` are a 1.1 feature; serde_yaml 0.9+ treats `<<` as a literal string key. No forward references: an alias must point to an already-parsed node. Details: [references/syntax.md](references/syntax.md).

9. **A file may hold several documents** separated by `---`. `yaml.safe_load` refuses to pick one (`expected a single document in the stream`), while kubectl and friends apply all of them. Know which behavior your consumer has.

10. **Quoting styles are not interchangeable.** Single quotes: no escapes, backslashes literal, `''` for a quote character. Double quotes: `\n`, `\t`, `\uXXXX` work. Both may span lines — and the line break *folds into a space*, so a long quoted string quietly loses its newlines. Use a block scalar for multi-line content.

## Recipes

### Quote or not?

Quote a scalar when:

- it must be a string but its spelling suggests another type: `version: "1.10"`, `mode: "on"`, `zip: "02134"`, `expires: "2024-01-15"`;
- it contains `: ` or ` #`, starts with an indicator character (`- ? : , [ ] { } # & * ! | > ' " % @ \`), or has leading/trailing spaces (plain scalars are stripped);
- it is a key that must stay textual but looks numeric: `1: a` makes integer key `1`, write `"1": a`.

Plain is fine for words, identifiers, paths, `v1.2` (starts with a letter), `http://host/path` (no `: `, no ` #`).

Style: prefer single quotes when no escaping is needed (only rule: double the `'`); use double quotes when you need `\n`, `\t`, `\uXXXX`. When generating YAML programmatically, quote aggressively — it is cheaper than debugging type resolution.

### Which block scalar?

| You want | Use |
|---|---|
| Newlines preserved exactly (shell scripts, code) | `\|` literal |
| Prose: single newlines become spaces | `>` folded |
| No trailing newline at all | append `-`: `\|-`, `>-` |
| Exactly one trailing newline (default) | nothing: `\|`, `>` |
| Keep all trailing blank lines | append `+` |
| First content line starts with spaces, or content begins with blank lines | explicit indent: `\|2` |

Worked examples with exact resulting strings: [references/block-scalars.md](references/block-scalars.md).

### JSON ↔ YAML, one command each

```bash
yq -o=json '.' file.yml   # YAML → JSON
yq -P '.' file.json       # JSON → YAML
```

No yq? Python one-liners in [references/validation.md](references/validation.md).

## Debugging table

| Symptom | Likely cause | Read |
|---|---|---|
| `found character that cannot start any token` / `found a tab character...` | Tab in indentation | syntax.md |
| `mapping values are not allowed here` | Unquoted `: ` inside a plain value (`a: b: c`) | syntax.md |
| `did not find expected key` / `bad indentation of a mapping entry` | Sibling indent mismatch, or list not aligned as intended | syntax.md |
| `while scanning a quoted scalar ... unexpected end of stream` | Unclosed quote, often a `'` inside a single-quoted string | syntax.md |
| `did not find expected ',' or '}'` | Flow collection with unquoted `,[]{}` or `: ` inside a plain element | syntax.md |
| Value has the wrong type (bool / number / date) | Implicit resolution — quote it or tag `!!str` | type-resolution.md |
| Line breaks appear or vanish in a long value | Block scalar folding/chomping, or a quoted scalar folded silently | block-scalars.md |
| Later key wins, no error | Duplicate key silently overwritten | validation.md |
| `expected a single document in the stream` | File has multiple `---` documents; use `safe_load_all` | syntax.md |
| Valid file, two tools disagree about a value | YAML 1.1 vs 1.2 parser dialect | type-resolution.md |

## Validation workflow

Details and one-liners: [references/validation.md](references/validation.md).

1. Parse check: `python -c "import yaml,sys; yaml.safe_load(open(sys.argv[1], encoding='utf-8'))" file.yml`
2. Lint: `yamllint file.yml` — the `truthy` rule catches trap #2, `key-duplicates` catches trap #7.
3. Query and normalize: `yq '.services.web.image' file.yml`.
4. Never trust "it parsed" — parse success says nothing about *types*. Print resolved types for suspicious values before editing.

## File map

```
SKILL.md                    ← you are here
references/
  syntax.md                 full grammar: documents, indentation, mappings/sequences,
                            scalar flavors, flow style, comments, anchors/aliases/merge, tags
  block-scalars.md          | and > complete guide: folding, chomping, indent indicators,
                            worked examples with exact resulting bytes, common bugs
  type-resolution.md        resolution tables for YAML 1.1 vs 1.2 core, per-parser dialect
                            differences (PyYAML, Psych, go-yaml, js-yaml, serde_yaml)
  validation.md             parse/lint/query one-liners, yamllint rules and config,
                            error-message decoding, silent-wrongness checklist
```
