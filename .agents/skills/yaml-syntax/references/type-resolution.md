# Scalar type resolution: why "it's just text" lies

A **plain** scalar's type is guessed from its spelling by the parser — the file has no say. **Quoted and block scalars are always strings**; an explicit tag overrides everything. The guessing rules differ between YAML 1.1 and the 1.2 core schema, and your parser — not your file — decides which rules apply. This is the root of every "the value changed between two tools" mystery.

## How resolution works

1. Parser reads a scalar. Quoted (`'…'`, `"…"`) or block (`|`, `>`)? → string. Done.
2. Plain? → the parser matches its implicit-resolution regexes: null, then bool, then int, then float, then (1.1) timestamp.
3. Matched → typed value. No match → string.
4. Explicit tag (`!!str`, `!!int`) beats everything.

## YAML 1.1 resolution (PyYAML, ruamel, libyaml, Psych, go-yaml v2)

| Type | Plain scalars that resolve | Examples |
|---|---|---|
| null | `~`, `null`, `Null`, `NULL`, empty | `key:` → null |
| bool | `yes/no`, `true/false`, `on/off` in case variants (go-yaml v2 also bare `y`/`n`/`Y`/`N`) | `no` → false, `On` → true |
| int | decimal with `_` separators, `0`-prefixed **octal**, `0x` hex, `0b` binary, **sexagesimal** `h:mm[:ss]` | `010` → 8, `1_000` → 1000, `1:30` → 90 |
| float | decimal/exponent, `.inf`/`.nan` variants, sexagesimal floats, `_` | `1.10` → 1.1, `.INF` → inf |
| timestamp | `yyyy-mm-dd` and full ISO datetimes | `2024-01-15` → a date/datetime *object* (PyYAML, Psych) |
| else | — | string |

## YAML 1.2 core schema (js-yaml ≥3, serde_yaml 0.9+, go-yaml v3)

| Type | Plain scalars that resolve | Examples |
|---|---|---|
| null | `~`, `null`, `Null`, `NULL`, empty | — |
| bool | `true/false` in case variants **only** | `no` → string `"no"` |
| int | `[-+]?[0-9]+`, `0o` octal, `0x` hex | `010` → 10, `1_000` → string |
| float | decimal/exponent, `.inf`, `.nan` | — |
| else | — | string (no timestamps, no sexagesimal) |

## The casualty list

Values written plain, and what they become:

| Written | 1.1 parser | 1.2 parser | Real-world casualty |
|---|---|---|---|
| `no`, `on`, `off` | `false`/`true`/`false` | string | country codes, feature-flag-like words |
| `1.10` | float `1.1` | float `1.1` | versions compare wrong: `1.10 == 1.1` |
| `010` | int `8` | int `10` | zip/postal codes, zero-padded IDs |
| `1:30` | int `90` | string | durations, `mm:ss` values |
| `12:34:56` | int `45296` | string | times of day |
| `+4912345678` | int `4912345678` | int `4912345678` | phone numbers: leading `+` gone |
| `2024-01-15` | date object | string | date strings vs dates in templates |
| `1_000` | int `1000` | string | human-formatted numbers |
| `12345678901234567890` | big int (1.1) / float or precision-lost (JS) | same | IDs > 2⁵³ in JavaScript |

Not every trap needs both columns: `1.10` is the classic *within one parser* bug — the value is a float the moment it parses, and the trailing zero is unrecoverable.

Forcing a string: quotes (`"1.10"`), tag (`!!str 1.10`), or a block scalar. Forcing a number that got quoted: remove the quotes or `!!int "42"`.

## Dialect cheat sheet

| Parser | Flavor | `no` → | `010` → | `1:30` → | Timestamps | Merge `<<` | Notes |
|---|---|---|---|---|---|---|---|
| PyYAML (Python) | 1.1 | false | 8 | 90 | `date`/`datetime` | yes | `yaml.load` needs a `Loader` arg since 6.0 |
| ruamel.yaml (Python) | 1.1 | false | 8 | 90 | `date`/`datetime` | yes | round-trips comments/quotes; errors on duplicate keys |
| libyaml (C, via bindings) | 1.1 | false | 8 | 90 | tag only, no auto-objects | raw events | low-level: consumers apply resolution themselves |
| Psych (Ruby) | 1.1 | false | 8 | 90 | `Time` | yes | — |
| go-yaml v2 | 1.1 | false | 8 | 90 | no | yes | also bare `y`/`n` → bool |
| go-yaml v3 | 1.2-style | string | 10 | string | only when decoding into `time.Time` | yes | — |
| js-yaml ≥3 (JS) | 1.2 core | string | 10 | string | no | yes | DEFAULT_SCHEMA |
| serde_yaml (Rust) | 1.2 core | string | 10 | string | no | **no** — literal `<<` key | archived 2024; forks `serde_yaml_ng`, `serde_yml` continue |

The practical divide: **Python/Ruby/C tooling and old Go code see 1.1; modern JS/Rust/Go-v3 see 1.2.** A YAML file shared between, say, a Python linter and a Rust service can legitimately produce two different value sets.

## Practical rules

1. **Quote everything that is a string by coincidence, not by choice**: versions, phones, IDs, zips, dates-as-strings, two-letter country codes.
2. **Write booleans as `true`/`false`** even when every current consumer is 1.1 — it survives dialect shifts.
3. For **cross-language files, assume the strictest consumer (1.2 core)** and quote aggressively.
4. When a value "looks wrong", **print its resolved type** before touching anything (snippet in [validation.md](validation.md)) — half the time the file is fine and the reader is in the wrong dialect.
5. In diffs and migrations, remember `key:` (null), `key: ""` (empty string) and an absent key are three different things.
