# Validating and debugging YAML files

A workflow, one-liners, and an error-message decoder. Order matters: parse → types → lint → query. "It parsed" is the weakest check in YAML; the strong checks are about types and duplicates.

## Setup (once)

```bash
pip install pyyaml ruamel.yaml yamllint
# yq — single binary, mikefarah/yq v4: https://github.com/mikefarah/yq
```

Beware: two unrelated tools are called `yq`. This file uses **mikefarah/yq** (Go, jq-like). The other one (kislyuk/yq, pip) is a jq wrapper — same queries, different flags.

## 1. Does it parse?

```bash
python -c "import yaml,sys; yaml.safe_load(open(sys.argv[1], encoding='utf-8'))" file.yml && echo OK
```

- Multi-document file: `yaml.safe_load_all` (returns a generator).
- Never call `yaml.load` without a `Loader` — it builds arbitrary Python objects from tags; PyYAML ≥ 6 refuses to let you.
- An empty file "parses" to `None` — not an error. A file of only comments too.

## 2. What types did I actually get?

The single most useful debugging snippet — prints every leaf's repr and Python type:

```bash
python - file.yml <<'EOF'
import sys, yaml
def walk(v, path="$"):
    if isinstance(v, dict):
        for k, x in v.items(): walk(x, f"{path}.{k}")
    elif isinstance(v, list):
        for i, x in enumerate(v): walk(x, f"{path}[{i}]")
    else:
        print(f"{path}: {v!r}  ({type(v).__name__})")
walk(yaml.safe_load(open(sys.argv[1], encoding="utf-8")))
EOF
```

Suspect anything `bool` that should be a string (`no`, `on`), `float` where a version should be (`1.1`), `int` where a phone/zip should be, `datetime` where a date-string should be. Full tables: [type-resolution.md](type-resolution.md).

## 3. Lint: yamllint

```bash
yamllint file.yml
yamllint -d relaxed file.yml   # style-only rules off, real errors stay
```

Which default rule catches which real bug:

| Rule | Catches |
|---|---|
| `truthy` | `yes/no/on/off` used as booleans or strings — the Norway problem |
| `key-duplicates` | silently-overwriting duplicate keys |
| `indentation` | inconsistent nesting (only *consistency* — not correctness) |
| `trailing-spaces` | invisible content corruption in `\|` block scalars |
| `new-line-at-end-of-file` | POSIX-text expectations |
| `document-start` / `comments-indentation` / `line-length` | style; silence with `-d relaxed` or config |

Project config (`.yamllint.yaml`):

```yaml
extends: default
rules:
  line-length: {max: 120}
  document-start: disable
  indentation: {spaces: 2}
```

## 4. Query and transform: yq

```bash
yq '.services.web.image' compose.yml          # extract
yq '.env[] | select(.name == "PATH")' f.yml   # filter
yq -o=json '.' in.yml > out.json              # YAML → JSON
yq -P '.' in.json > out.yml                   # JSON → YAML
diff <(yq -o=json '.' a.yml) <(yq -o=json '.' b.yml)   # normalized diff (ignores style)
yq '. *= load("override.yml")' base.yml       # deep-merge override into base
yq -i '.replicas = 3' deployment.yml          # in-place edit
yq ea '.spec' a.yml b.yml                     # evaluate ALL documents across files
```

Note: yq rewrites the file when saving — comments and quoting style do not survive. For comment-preserving edits use ruamel.yaml.

## 5. Decode the error message

| Message (PyYAML wording; libyaml words it slightly differently) | Meaning | Fix |
|---|---|---|
| `found character that cannot start any token` | Tab in a line's leading whitespace | Replace tabs with spaces in indentation |
| `found a tab character that violates indentation` | Same, libyaml's wording | Same |
| `mapping values are not allowed here` | A `: ` inside a plain scalar value (`a: b: c`) | Quote the value |
| `did not find expected key` / `bad indentation of a mapping entry` | Sibling at a mismatched column; continuation line not deeper than its key | Align siblings; check the previous line |
| `while scanning a quoted scalar ... found unexpected end of stream` | Unclosed quote, usually a literal `'` inside a single-quoted string | Double it (`''`) or switch to double quotes |
| `did not find expected ',' or '}'` | Flow collection `[…]`/`{…}` with an unquoted `,[]{}` or `: ` inside an element | Quote the element |
| `could not find expected ':'` | Plain scalar where a key was expected (often an unindented leftover line) | Check indentation of the reported line |
| `found undefined alias` | `*alias` with no matching earlier `&anchor` (typo or forward reference) | Define the anchor before the alias |
| `expected a single document in the stream` | Multiple `---` documents | `yaml.safe_load_all`, or split the file |
| `could not determine a constructor for the tag ...` | Custom `!tag` in `safe_load` | Use a loader that knows the tag |
| (none — later key just wins) | Duplicate key | See below |

## 6. Silent-wrongness checklist

Parse success proves nothing about these:

- **Duplicate keys** — `yamllint` (`key-duplicates`), or ruamel: `DuplicateKeyError` in round-trip mode:
  ```bash
  python -c "from ruamel.yaml import YAML; YAML(typ='rt').load(open('f.yml'))" && echo OK
  ```
- **Tabs anywhere** — legal in values, fatal in indentation; look at line starts:
  ```bash
  grep -nP '^\t*' file.yml | grep -P '\t'
  ```
- **BOM** — a UTF-8 BOM (`EF BB BF`) at the start chokes some parsers: `head -c 3 file.yml | od -An -tx1`.
- **`key:` vs `key: null` vs absent key** — three different values; grep `: *$` for the empty ones before diffing.
- **Same key at two nesting levels** — usually a mis-indented block; the file is valid, the structure isn't what the author saw.
- **Dialect drift** — the same file under Python and under a 1.2-core parser yields different values ([type-resolution.md](type-resolution.md)); run the type-printing snippet under *each* consumer's parser, not just PyYAML.
- **CRLF line endings** — legal, but they end up inside block scalars and trip exact-match comparisons; `file file.yml` shows them.

## 7. Beyond the language

These check *semantics* of specific formats — out of scope here, one step each:

- GitHub Actions → `actionlint`
- Kubernetes → `kubeconform`
- Ansible → `ansible-lint`

Syntax-layer debugging always comes first; a schema error on line 40 can be a tab on line 37.
