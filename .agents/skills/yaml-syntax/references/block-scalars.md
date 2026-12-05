# Block scalars: `|` and `>`

Block scalars are the only reliable way to put multi-line text into YAML — quoted scalars fold their line breaks into spaces. This file is the complete decision guide: header syntax, folding, chomping, indentation, worked examples with exact resulting strings, and the classic bugs.

## Header syntax

```
(| or >)(indent indicator digit, optional)(chomping indicator, optional)(comment)
```

All of these are legal: `|`, `|-`, `|+`, `|2`, `|2-`, `>`, `>-`, `>+`, `>- # comment`. The digit may be `1`–`9`. A space is required after `|`/`>` only when more indicators follow.

- `|` **literal** — every newline in the source is kept.
- `>` **folded** — single newlines between ordinary lines become spaces.
- Result is **always a string**, regardless of content.

## Literal `|`

```yaml
script: |
  set -euo pipefail
  echo "building"
  make all
```

→ `"set -euo pipefail\necho \"building\"\nmake all\n"` — exactly the source lines, one trailing newline (chomping, below). Use `|` for shell scripts, code, SQL, certificates, anything newline-significant.

## Folded `>`

Folding rules, in order:

1. A line break between two **non-empty lines at the content indentation** becomes a single space.
2. A **blank line** becomes one `\n`; N consecutive blank lines become N `\n`s.
3. **More-indented lines** (deeper than the content indentation) keep their own line breaks — breaks before and after them are *not* folded, and their extra indentation is literal.

```yaml
folded: >
  Mark told
  stories.

  Long ones.
```

→ `"Mark told stories.\nLong ones.\n"`

```yaml
poem: >
  Two roads
    diverged
  in a wood.
```

→ `"Two roads\n  diverged\nin a wood.\n"` — the more-indented line keeps its break on both sides. This hybrid is the intended use of `>` for text that embeds preformatted lines.

Use `>` for prose (README paragraphs, descriptions) where the source's wrapping should not dictate the output's.

## Chomping: what happens at the end

The trailing-newline policy. With content lines `a` then `b`:

| Header | Result | Meaning |
|---|---|---|
| `\|` (clip, default) | `"a\nb\n"` | one trailing `\n` if the content ends with a non-empty line |
| `\|-` (strip) | `"a\nb"` | no trailing newline, ever |
| `\|+` (keep) | `"a\nb\n\n\n"` | every trailing newline kept (for two trailing blank lines) |

The same applies to `>`: `>-` on a three-line paragraph yields `"a b c"` with no trailing newline — handy for a long single-line value written readably.

Default clip is what almost everyone wants (POSIX text files end with a newline); reach for `-` when the string is concatenated or compared elsewhere and the newline would corrupt it, for `+` essentially never.

## Indentation

The content indentation is **set by the first non-empty line** — every following line must be indented at least that deep, and whatever exceeds it is literal content:

```yaml
snippet: |2
    keep me indented
  flush left
```

The digit `2` declares the content indentation explicitly, so line 1 (4 spaces deep) keeps 2 extra spaces: → `"  keep me indented\nflush left\n"`. Without the digit, the first line would set indentation to 4 and the leading spaces would vanish: `"keep me indented\nflush left\n"`.

The explicit digit is required when:

- the first non-empty content line itself starts with spaces (embedded YAML/JSON/code), or
- the content begins with blank lines (they precede the line that would set indentation).

Blank lines never set or count toward indentation; a line of only spaces counts as blank.

Tabs as the *indentation* of a block-scalar line are still illegal; tabs after the indentation are content and fine.

## Worked matrix

Source content is always `a␤b` plus two trailing blank lines unless noted:

```yaml
clip: |
  a
  b

strip: |-
  a
  b

keep: |+
  a
  b


folded: >
  a
  b

folded_strip: >-
  a
  b
```

Results: `clip` → `"a\nb\n"` · `strip` → `"a\nb"` · `keep` → `"a\nb\n\n\n"` · `folded` → `"a b\n"` · `folded_strip` → `"a b"`.

## Recipes

**Shell step in GitHub Actions** (the canonical `|` case):

```yaml
steps:
  - run: |
      set -euo pipefail
      echo "building"
      make all
```

All script lines share one indentation column; the default clip gives the runner a properly newline-terminated script.

**Readable one-liner** (`>-`): a long command or sentence folded to a single string without a trailing newline:

```yaml
description: >-
  This single sentence spans
  several source lines but becomes
  one line with no trailing newline.
```

**Embedding YAML inside YAML** (e.g. a config template in a chart): use `|` plus an explicit indent indicator so the inner file's own indentation survives verbatim:

```yaml
values: |4
    inner:
      key: value
```

**File content that must not end with a newline** (exact-bytes config): `|-`.

## Common bugs

- **Lines deeper than the first content line** silently become literal indentation — the output "suddenly" has leading spaces. Fix: align all content lines, or use the explicit digit.
- **Wrong `|` vs `>`**: folded `>` turns a script's newlines into spaces, producing garbage one-liners; literal `|` in prose produces broken lines everywhere the text is re-wrapped. Scripts → `|`, prose → `>`.
- **A trailing space on the header line** (`key: | `) is fine only if a comment follows; otherwise keep headers clean.
- **Trailing spaces inside `|` content** are preserved literally and invisible in most editors — a classic "why is there a space at EOL" bug; yamllint's `trailing-spaces` rule catches them.
- **Chomping surprises in diffs**: switching `|` to `|-` changes the string by one byte that many diff/CI systems surface as a full-value change.
- **Empty block scalar** (`key: |` with nothing) is `""`, not null — different from an absent key and from `key:` (null). Pick deliberately.
