from pathlib import Path
import re
import sys

# The normal editor and engine libraries. The rest of the checkout (smoke
# binaries, assets, examples, cargo/build.rs, CI, vendor) is not a prefs consumer.
ROOT = Path(__file__).resolve().parents[1]
REGISTRY = ROOT / "crates/graphon_runtime_config/src/catalog.rs"
DOC = ROOT / "docs/RUNTIME_SETTINGS.md"

ENV_READ = re.compile(r'\benv\s*::\s*var(?:_os)?\s*\(\s*(?:"([A-Z][A-Z_0-9]*)"|())')
OUTSIDE_RUNTIME = {"bin", "examples", "tests", "benches"}
TEST_FILES = {"acceptance.rs", "baseline.rs", "conformance.rs", "tests.rs"}

# These still use env directly on purpose. The reference explains each
# classification. Test-only reads embedded in a production module are marked, too.
EXTERNAL = {
    "APPDATA", "HOME", "USERPROFILE", "PATH", "LOCALAPPDATA", "XDG_CACHE_HOME",
    "CARGO", "GRAPHON_BLENDER_PATH",
    "GRAPHON_SETTINGS", "GRAPHON_INPUT", "GRAPHON_PROJECT", "GRAPHON_SCENE",
    "GRAPHON_MODS", "GRAPHON_PANEL", "GRAPHON_ROCKS", "GRAPHON_PLAY",
    "GRAPHON_BUILD_NOW", "GRAPHON_STDIO_SMOKE",
    "GRAPHON_SHADER_FUNCTIONS", "GRAPHON_SHADER_GRAPH", "GRAPHON_POST",
    "GRAPHON_POST_GRAPH", "GRAPHON_COMPUTE_STACK", "GRAPHON_SG_PASS",
    "GRAPHON_SG_COMPUTE", "GRAPHON_ANIM", "GRAPHON_ANIM_CLIP", "GRAPHON_MORPH",
    "GRAPHON_BLESS", "GRAPHON_BLUE_NOISE_CAPTURE", "GRAPHON_AUDIO_DEVICE",
    "GRAPHON_CANDIDATES_GPU_BACKEND",
}

def raw_runtime_reads():
    for path in sorted((ROOT / "crates").glob("*/src/**/*.rs")):
        if path.name in TEST_FILES or path.stem.endswith("_tests"):
            continue
        if OUTSIDE_RUNTIME.intersection(path.relative_to(ROOT / "crates").parts):
            continue
        if "graphon_runtime_config" in path.parts:
            continue
        source = path.read_text(encoding="utf-8-sig")
        constants = dict(re.findall(r'\bconst\s+(\w+)\s*:\s*&str\s*=\s*"([A-Z][A-Z_0-9]*)"', source))
        for match in ENV_READ.finditer(source):
            symbol = re.match(r'(\w+)\s*\)', source[match.end():]) if not match[1] else None
            yield path.relative_to(ROOT), match[1] or (constants.get(symbol[1]) if symbol else None) or "<computed>"

def main():
    if not REGISTRY.is_file():
        print("runtime env settings have no typed engine catalog")
        return 1
    registry = REGISTRY.read_text(encoding="utf-8")
    keys = re.findall(r'^\s*\w+\s*=>\s*\("([A-Z][A-Z_0-9]*)"', registry, re.M)
    reads = list(raw_runtime_reads())
    document = DOC.read_text(encoding="utf-8") if DOC.is_file() else ""
    failures = [
        f"{path.as_posix()}: unmanaged runtime env read {name}"
        for path, name in reads
        if name not in EXTERNAL
    ]
    failures.extend(f"duplicate catalog setting: {key}" for key in sorted(set(keys)) if keys.count(key) != 1)
    failures.extend(f"missing documented scope: {key}" for key in sorted(set(keys) | EXTERNAL) if key not in document)
    if len(keys) < 90:
        failures.append(f"only {len(keys)} catalog keys; recheck the complete inventory")
    for failure in failures:
        print(failure)
    print(f"{len(keys)} typed runtime keys; {len(set(name for _, name in reads))} documented raw launch/platform/test-only keys; {len(failures)} errors")
    return int(bool(failures))

if __name__ == "__main__":
    sys.exit(main())
