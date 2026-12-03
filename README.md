# DjMixScripter

Offline, script-driven DJ set mixer. A `.mix` script places FLAC tracks on decks along a
bars-and-beats timeline and automates EQ, filters, FX and tempo; the engine renders the set to
one 24-bit FLAC with a `.cue` sheet and tracklist. A Tauri + Svelte desktop app edits the same
script both ways.

Developed on both **macOS** and **Linux**; keep both working.

Design docs: [feasibility](docs/FEASIBILITY.md), [backend](docs/BACKEND_DESIGN.md),
[GUI](docs/GUI_DESIGN.md), [design language](docs/DESIGN_LANGUAGE.md).

## Prerequisites

Both platforms need **Rust 1.85+** (via [rustup](https://rustup.rs)), **Node.js 20+**,
`pkg-config`, and **librubberband 3.0 or newer** (the R3 time-stretch engine).

rustup installs `cargo` into `~/.cargo/bin`. If a new shell can't find it, run
`source "$HOME/.cargo/env"` (or add that line to your shell profile).

### macOS

```sh
xcode-select --install          # C toolchain, if not already installed
brew install pkgconf rubberband node
```

### Linux

The desktop app needs Tauri's WebKitGTK prerequisites; preview playback needs the ALSA headers.
See [Tauri's Linux prerequisites](https://v2.tauri.app/start/prerequisites/#linux) for other
distributions.

Debian / Ubuntu (Ubuntu 24.04 or newer: older releases ship Rubber Band 2.x):

```sh
sudo apt install build-essential pkg-config librubberband-dev libasound2-dev \
  libwebkit2gtk-4.1-dev libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev
```

Fedora:

```sh
sudo dnf install rubberband-devel alsa-lib-devel pkgconf-pkg-config \
  webkit2gtk4.1-devel openssl-devel libappindicator-gtk3-devel librsvg2-devel libxdo-devel
sudo dnf group install c-development
```

Arch:

```sh
sudo pacman -S --needed base-devel pkgconf rubberband alsa-lib \
  webkit2gtk-4.1 openssl appmenu-gtk-module libappindicator-gtk3 librsvg xdotool
```

## Build, test, run

```sh
npm --prefix ui ci
npm --prefix ui run build          # the desktop app embeds ui/dist; build it before mix-tauri
cargo test --workspace

cargo run --release -p mix-tauri   # desktop app
cargo run --release -p mix-cli -- check examples/my_set.mix
cargo run --release -p mix-cli -- render examples/my_set.mix   # -> exports/my_set/
```

Rebuild `ui/dist` after changing anything under `ui/`. The tests synthesize their own audio, so
they need nothing in `examples/` or `songs/`.

## Writing a mix

A song's effects go inside its `play` block, timed on the song's own beat grid (beats from its
first downbeat, the same scale as `cue_in`). They stay with the song when it is moved, trimmed,
split or looped, in the script or in the app:

```hcl
track silence "../songs/Silence.flac" {}

timeline {
  play silence on deck B at bar 15.1 {
    cue_in = 0b
    duration = 168b

    set eq.low = 0% at 0b
    ramp fader from 0% at 0b to 100% at 32b curve s_curve
    ramp eq.low from 0% at 39b to 100% at 40b curve linear
  }
}
```

An effect lasts from its first point to its last; outside them the parameter is back to
normal. A fade-out that should stay out therefore ends where the song ends.

Tempo, crossfader and bus automation and transition templates belong to the whole mix and go
outside songs. See [the DSL section](docs/BACKEND_DESIGN.md#5-custom-dsl--bidirectional-sync-mix-dsl)
for the full syntax.

## Desktop app at a glance

- Drag a clip to move it (in time or to another deck); its effects come along.
- Pick an effect in the Inspector, then click a lane to add keyframes; they join the song under
  them. `Esc` (or clicking the effect again) deselects it, so clicks select and move songs.
- `Shift+Drag` across the lanes clears the effects lying wholly inside the window.
- Side wheel, `Shift+Wheel` or a trackpad swipe pans from anywhere in the arrangement; the
  wheel zooms over the lanes.
- Drag the Inspector's right edge to resize it.
- Every edit is undoable (`Ctrl+Z` / `Ctrl+Shift+Z`, or `Cmd` on macOS) and is saved to the `.mix`
  only if it compiles.

## Working across machines

- `examples/`, `exports/` and `songs/` are local and git-ignored. Track paths in a `.mix` are
  resolved relative to the script, and the app writes them that way, so a project opens on
  either machine as long as the songs sit in the same place relative to the script
  (e.g. `examples/set.mix` -> `../songs/track.flac`).
- Track analysis (BPM, downbeat, key, loudness) is cached per file content in
  `~/.cache/djmixscripter/` on both platforms; it is recomputed automatically when the
  analyzer changes.
- Preview playback opens the output device at the rate it is already running at and resamples
  the mix to it, so it behaves the same under CoreAudio and ALSA/PipeWire.
