# Third-party notices

GraphonEngine's independently authored workspace code is declared MIT in Cargo.toml. Third-party components retain their applicable licenses; this file records tinyNeDO and does not replace existing dependency-specific notices.

## tinyNeDO

Copyright 2026 wrong-nebula. Apache License 2.0.
Based on Neural Deformable Optimizer (NeDO) by Jingyu Zhou et al.

- Source: https://github.com/wrong-nebula/tinyNeDO/tree/d191873e9884e951caafde9fc64914d63d9a00c0
- Original NeDO: https://zhoujingyu.com/nedo/ and https://github.com/zhojyu/nedo
- [Original LICENSE](vendor/tinynedo/LICENSE)
- [Original NOTICE](vendor/tinynedo/NOTICE)
- [Pinned revision and weight provenance](vendor/tinynedo/UPSTREAM.md)
- [Porting changes](vendor/tinynedo/PORTING_CHANGES.md)

Stage 1 contains licensing documentation and unmodified upstream v2/v3 weights and manifests for development, imported at the project owner's request under the upstream repository license. Packaged release redistribution of weights remains pending provenance review. When shipping any Apache-derived code in source or binary form, include the full Apache license and readable applicable NOTICE, preserve relevant attribution and mark modified source files. Include the MIT license and copyright notice for independent GraphonEngine code as applicable. Release packaging must explicitly carry these notices; this stage does not change the build/export pipeline. Review other third-party dependencies separately.
