# Sound Synthesis & Audio Visualization

Honest scope note first: WebGPU cannot output audio — the Web Audio API owns the sound card, and it runs on the CPU. What this file covers is the **GPU side of audio**: waveform/spectrum math for visualization, and additive synthesis math used to drive visuals in sync with sound.

## Use cases

- Oscilloscopes and spectrograms of a live audio stream
- Waveform-driven effects (bass → camera shake, onset → flash)
- Visual "synthesizer" scenes — oscillators as animation sources

## Core idea

Audio arrives in the shader as a **texture**: JS extracts time-domain samples (`AnalyserNode.getFloatTimeDomainData`) or FFT bins (`getFloatFrequencyData`) into an `r32float`/`rgba8unorm` texture each frame. The shader samples it like any 1D signal. Synthesis (math that *generates* waveforms) is equally useful purely visually.

## Implementation — visualization

```wgsl
@group(0) @binding(0) var<uniform> U : Uniforms;
@group(0) @binding(1) var audioTex : texture_2d<f32>;    // 1×N or N×1: time-domain or FFT bins
@group(0) @binding(2) var smp : sampler;

// Oscilloscope: x = time within the buffer, y = amplitude
fn oscilloscope(uv: vec2f, thickness: f32) -> f32 {
    let wave = textureSampleLevel(audioTex, smp, vec2f(uv.x, 0.5), 0.0).r;   // [-1, 1]
    let d = abs(uv.y - 0.5 - wave * 0.4);                  // ADJUST: 0.4 = vertical scale
    return 1.0 - smoothstep(thickness, thickness * 2.0, d);
}

// Spectrum: x = frequency bin (log-spaced sounds better), y = magnitude
fn spectrum(uv: vec2f) -> f32 {
    let bin = exp2(uv.x * 10.0) / 1024.0;                  // log frequency axis, ADJUST range
    let mag = textureSampleLevel(audioTex, smp, vec2f(clamp(bin, 0.0, 1.0), 0.5), 0.0).r;
    return smoothstep(uv.y - 0.01, uv.y, mag * 2.0);       // bar under the curve
}

// Level meters — the "beat" primitives. Compute in one pass, reuse everywhere:
fn bandLevel(low: f32, high: f32) -> f32 {                 // average level of a frequency band
    var sum = 0.0;
    const N = 8;
    for (var i = 0; i < N; i++) {
        let x = mix(low, high, f32(i) / f32(N - 1));
        sum += textureSampleLevel(audioTex, smp, vec2f(x, 0.5), 0.0).r;
    }
    return sum / f32(N);
}
// bass   = bandLevel(0.0, 0.05);  mids = bandLevel(0.05, 0.3);  highs = bandLevel(0.3, 1.0)
```

JS side (once per frame, ~10 lines on top of the [harness](../reference/webgpu-harness.md)):

```js
const actx = new AudioContext();
await actx.audioWorklet.addModule('player.js');           // or: an <audio> element as source
const analyser = actx.createAnalyser();
analyser.fftSize = 1024;
// per frame:
const bins = new Float32Array(analyser.frequencyBinCount);
analyser.getFloatFrequencyData(bins);                     // dB scale — remap: (v + 100) / 100
device.queue.writeBuffer(audioBuf, 0, bins);              // → r32float texture via staging copy
```

## Implementation — synthesis math (as an animation source)

```wgsl
// Additive synth: nothing stops you from "playing" math
fn sawtooth(phase: f32) -> f32 { return 2.0 * fract(phase) - 1.0; }
fn square(phase: f32) -> f32  { return select(-1.0, 1.0, fract(phase) < 0.5); }
fn triangle(phase: f32) -> f32 { return 2.0 * abs(sawtooth(phase)) - 1.0; }

// A chord driving a visual: A minor 440/523.25/659.25 Hz
fn chord(t: f32) -> f32 {
    return 0.3 * (sin(6.2831853 * 440.0 * t)
                + sin(6.2831853 * 523.25 * t)
                + sin(6.2831853 * 659.25 * t)) / 3.0;
}

// ADSR envelope — attack/decay/sustain/release, the shape of "notes"
fn adsr(t: f32, a: f32, d: f32, s: f32, r: f32, noteLen: f32) -> f32 {
    if (t < a) { return t / a; }
    if (t < a + d) { return 1.0 - (1.0 - s) * (t - a) / d; }
    if (t < noteLen) { return s; }
    return s * max(1.0 - (t - noteLen) / r, 0.0);
}
```

## Full template

Self-contained "visual synthesizer" — no audio input needed: a chord's additive waves drawn as an oscilloscope with spectrum-style bars, driven purely by `U.time_frame.x`:

```wgsl
struct Uniforms { resolution: vec4f, mouse: vec4f, time_frame: vec4f }
@group(0) @binding(0) var<uniform> U : Uniforms;

fn sawtooth(phase: f32) -> f32 { return 2.0 * fract(phase) - 1.0; }

fn chord(t: f32) -> f32 {
    return (sin(6.2831853 * 110.0 * t)
          + 0.7 * sawtooth(55.0 * t)                    // sub octave
          + 0.5 * sin(6.2831853 * 164.81 * t)) / 2.2;   // E3
}

fn adsr(t: f32, noteLen: f32) -> f32 {
    let a = 0.05; let d = 0.2; let s = 0.6; let r = 0.4;  // ADJUST: envelope shape
    let tc = t % (noteLen + r);
    if (tc < a) { return tc / a; }
    if (tc < a + d) { return 1.0 - (1.0 - s) * (tc - a) / d; }
    if (tc < noteLen) { return s; }
    return s * max(1.0 - (tc - noteLen) / r, 0.0);
}

@fragment
fn fs_main(@builtin(position) pos: vec4f) -> @location(0) vec4f {
    let res    = U.resolution.xy;
    let fragPx = pos.xy;
    let f      = vec2f(fragPx.x, res.y - fragPx.y);
    let uv     = vec2f(fragPx.x / res.x, f.y / res.y);    // y-up 0..1

    let t = U.time_frame.x;
    let env = adsr(t, 0.8);
    let wave = chord(t - 0.3 * uv.x) * env;               // 0.3 = time window across screen

    let trace = 1.0 - smoothstep(0.004, 0.012, abs(uv.y - 0.5 - wave * 0.35));
    // harmonic bars underneath: n-th harmonic amplitude ∝ 1/n
    var bars = 0.0;
    for (var n = 1; n <= 8; n++) {
        let amp = env / f32(n * n);
        let x0 = (f32(n) - 0.35) / 9.0;
        let x1 = (f32(n) - 0.05) / 9.0;
        let inBar = step(x0, uv.x) * step(uv.x, x1);
        bars += inBar * step(uv.y, amp * 0.4) * 0.5;
    }

    var col = vec3f(0.05, 0.06, 0.09);
    col += vec3f(0.2, 0.9, 0.7) * trace;
    col += vec3f(0.9, 0.5, 0.25) * bars;
    return vec4f(pow(col, vec3f(1.0 / 2.2)), 1.0);
}
```

## Variants

- **Scrolling spectrogram**: shift the history texture by one texel per frame ([multipass-buffer](multipass-buffer.md) feedback), draw the new FFT column at the edge.
- **Reactive scenes**: feed `bandLevel` outputs through a small uniform (`bass, mids, highs` packed in one `vec4f`) into any 3D scene — pump camera FOV, light intensity, or SDF displacement with the bass.
- **True audio synthesis on GPU**: possible (render PCM samples to a texture, stream out) but architecturally awkward — the Web Audio API + Worklets own this job; don't fight it.
- **Smoothed beat detection**: `envelope = max(envelope * 0.96, level)` per frame in a tiny feedback pass — punchy without full onset detection.

## Performance

- Everything here is 1–8 texture fetches + ALU — negligible. The cost lives JS-side (FFT), which is also where the audio stack already is.
- Upload the audio texture every frame regardless of silence (cheap, keeps the pipeline simple).

## Combine with

- [multipass-buffer](multipass-buffer.md) — spectrogram history, smoothing passes
- [harness](../reference/webgpu-harness.md) — the texture add-on for binding audioTex
- [color-palette](color-palette.md) — levels driving palette phase
- [camera-effects](camera-effects.md) — bass-reactive DOF/FOV
