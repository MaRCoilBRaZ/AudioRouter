# Audio Router

Audio Router is a Windows 10/11 audio routing utility designed to capture system audio via VB-CABLE (`CABLE Output`) using WASAPI and forward it simultaneously to multiple real output devices.

**Status:** Phase 0: command-line prototypes (`ar-engine` reusable core library + `ar-proto` validation CLI).

## Build & Test

```powershell
cargo build --workspace
cargo test --workspace
```

## Subcommands (`ar-proto`)

### `devices`
List active (or `--all` including disabled/unplugged/not-present) render and capture endpoints with formats, periods, states, default role flags (`C` Console, `M` Multimedia, `X` Communications), and IDs.

```powershell
cargo run -p ar-proto -- devices
cargo run -p ar-proto -- devices --all
```

### `tone`
Play a deterministic test tone (`sine`, `click`, or `beep`) on a render device using an MMCSS-boosted shared-mode event-driven stream. Output level is clamped to at most `-6 dBFS`.

```powershell
cargo run -p ar-proto -- tone --device "CABLE Input" --kind sine --freq 1000 --level-db -20 --seconds 8
```

### `capture`
Capture 32-bit float audio from a capture endpoint, reporting per-interval peak/RMS levels, silent packets, discontinuities, optional endpoint volume, optional 32-bit float WAV recording, and clock drift (ppm vs QPC).

```powershell
cargo run -p ar-proto -- capture --device "CABLE Output" --seconds 5 --interval-ms 500
cargo run -p ar-proto -- capture --device "CABLE Output" --seconds 5 --show-volume "CABLE Input" --wav capture.wav
```

### `default`
Inspect, set, restore, or round-trip test Windows default audio endpoints using `IPolicyConfig` with JSON backup at `%APPDATA%\AudioRouter\proto-default-backup.json`.

```powershell
cargo run -p ar-proto -- default get
cargo run -p ar-proto -- default set "CABLE Input" --role all
cargo run -p ar-proto -- default restore
cargo run -p ar-proto -- default test "CABLE Input" --hold-seconds 5
```

### `volume`
Inspect or control endpoint volume/mute via `IAudioEndpointVolume`, simulate global volume keys via `SendInput`, or watch volume changes.

```powershell
cargo run -p ar-proto -- volume get "CABLE Input"
cargo run -p ar-proto -- volume set "CABLE Input" 75
cargo run -p ar-proto -- volume mute "CABLE Input" on
cargo run -p ar-proto -- volume key up --times 2 --interval-ms 150
cargo run -p ar-proto -- volume watch "CABLE Input" --seconds 30 --interval-ms 100
```

### `multi`
Route one source (`cable` capture or deterministic QPC-paced `tone`) simultaneously to 1..10 render devices with per-output latency offset (`0..1000 ms`), per-output volume (`0..100%`), optional `--follow-volume` master gain, adaptive PI resampling for clock drift correction, CSV telemetry logging, and an optional `--interactive` terminal UI. Use release builds (`--release`) for real audio runs.

```powershell
# Cable source to two outputs with per-output latency offsets and volumes
cargo run --release -p ar-proto -- multi --source cable --source-device "CABLE Output" --out "Realtek,offset=120,vol=80" --out "NVIDIA,offset=0,vol=100" --interactive

# Tone click test to virtual cable
cargo run --release -p ar-proto -- multi --source tone --tone-kind click --out "CABLE Input" --seconds 10

# Silent drift measurement with CSV logging (DSP pipeline active, zeros written at final output)
cargo run --release -p ar-proto -- multi --source cable --out "Realtek" --silent --seconds 60 --log proto-logs/drift.csv

# Follow Windows master volume/mute of "CABLE Input" while routing cable audio
cargo run --release -p ar-proto -- multi --source cable --source-device "CABLE Output" --follow-volume "CABLE Input" --out "Realtek,offset=40" --interactive
```

## Safety

- **Audible playback (`tone`, `multi`)**: `tone` and `multi` play audio directly to the selected render device(s); `multi` is audible unless `--silent` is passed. Always target `"CABLE Input"` or `"CABLE In 16ch"` when testing silently; targeting real speakers or headphones produces audible sound (without `--silent`). With `--source cable`, `multi` automatically refuses outputs sharing the same parenthesized device suffix as the capture source to prevent feedback loops.
- **System-modifying commands**:
  - `default set`, `default test`, and `default restore` modify the Windows default output device across system roles (with backup/restore).
  - `volume set`, `volume mute`, and `volume key` modify Windows endpoint volume/mute state (and `volume key` affects whichever endpoint Windows currently routes volume keys to).
- **Read-only commands**: `devices`, `default get`, `volume get`, `volume watch`, and `capture` do not alter system settings.

## License

GPL-3.0. See [LICENSE](LICENSE). The `IPolicyConfig` vtable layout is adapted from [com-policy-config](https://github.com/sidit77/com-policy-config) (MIT).
