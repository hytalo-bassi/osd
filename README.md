# osd

A small, native Wayland OSD for keyboard-layout, volume, and brightness
notifications.

`osd` draws a transient rounded panel with an icon, a layout acronym, and the
full layout name. It is the `osd/` package of the theOS monorepo; commands in
this README run from this directory unless stated otherwise. It is designed to
be called from a compositor keybind:

```sh
osd keyboard-layout BR "Português (Brasil)"
```

The first invocation becomes a short-lived layer-shell server. Later
invocations send their content to that server over a private Unix socket and
exit immediately. The server resets its timer on every update, shows the latest
layout, and exits as soon as the notification has faded out. There is no
daemon, no polling loop, and no idle process left behind.

![Example panel](docs/preview.png)

## Features

- Native Wayland: `wl_shm` + `zwlr_layer_shell_v1`, no GTK/Qt/Electron/X11.
- Cairo/Pango rendering with absolute pixel sizes and HiDPI buffer scale.
- Rounded panel, optional border and soft shadow, built-in keyboard glyph.
- Optional custom PNG or SVG icon (SVG is rasterized in-process with `resvg`).
- Fade animation in buffer alpha; slide animation via layer-shell margins.
- Event-driven `poll(2)` loop with a single `timerfd`; no busy waiting.
- Singleton IPC with secure permissions, peer-UID checks, bounded messages,
  acknowledgements, and stale-socket recovery after a crash.
- YAML configuration with defaults for every field.
- Session-wide colour tokens from `theos-sessiond` (`config.ui`), with local
  per-component colour overrides.
- Pure Rust apart from the system Wayland/Cairo/Pango libraries and the D-Bus
  client used for the optional token read.

## Requirements

Runtime:

- A Wayland compositor that implements `zwlr_layer_shell_v1`
  (wlr-layer-shell). Niri is the tested compositor.
- Cairo and Pango shared libraries, plus fontconfig and at least one font.
- `XDG_RUNTIME_DIR` set to a private per-user runtime directory.

Build:

- Rust 1.89 or newer (required by the `zbus` client; the project was built
  with Rust 1.100).
- `pkg-config` and the development headers for Wayland, Cairo, and Pango.
- Optional: a running `theos-sessiond` for session-wide `config.ui` colours.

Arch Linux:

```sh
sudo pacman -S --needed base-devel pkgconf wayland cairo pango
# plus rustup or the `rust` package
```

Debian/Ubuntu:

```sh
sudo apt install build-essential pkg-config libwayland-dev libcairo2-dev libpango1.0-dev
```

Fedora:

```sh
sudo dnf install gcc pkgconf-pkg-config wayland-devel cairo-devel pango-devel
```

## Build

```sh
cargo build --release
```

The release profile uses `opt-level = "z"`, full LTO, one codegen unit,
symbol stripping, and `panic = "abort"`.

## Install

```sh
install -Dm755 target/release/osd ~/.local/bin/osd
mkdir -p ~/.config/osd
install -m644 config.example.yaml ~/.config/osd/config.yaml
```

Make sure `~/.local/bin` is in `PATH`. There is no systemd unit: the process is
transient by design.

## Usage

```text
Usage:
  osd [OPTIONS] keyboard-layout <ACRONYM> <FULL_NAME>
  osd [OPTIONS] volume <0-100>
  osd [OPTIONS] brightness <0-100>
  osd --help
  osd --version

Options:
  -c, --config <PATH>   Use an alternate configuration file
  -h, --help            Print this help
  -V, --version         Print version information
```

Examples:

```sh
osd keyboard-layout BR "Português (Brasil)"
osd keyboard-layout US "English (US)"
osd volume 73
osd brightness 40
osd --config ~/.config/osd/hidpi.yaml keyboard-layout DE "German"
```

`volume` and `brightness` take a single `0-100` percentage. Values above 100
(over-volume) are clamped; non-numeric or negative values are a usage error.
Both share one vertical layout: a large stateful icon on top (a sun that grows
rays for brightness, a speaker that gains wave arcs for volume), a thin slider
whose filled portion tracks the percentage, and the real percentage centered
underneath.

The acronym and full name are trimmed, must be non-empty, must not contain
control characters, and are length-limited. Long names are ellipsized at the
end rather than overflowing the panel.

Logging goes to stderr through the [`log`](https://docs.rs/log) facade. Debug
builds default to `debug`; release builds default to `info`. Set `RUST_LOG` to
override the level (`error`, `warn`, `info`, `debug`, `trace`, or `off`), for
example `RUST_LOG=debug` to print lifecycle and timing diagnostics from a
release build.

## Configuration

The default path is `$XDG_CONFIG_HOME/osd/config.yaml`, falling back to
`~/.config/osd/config.yaml`. A missing file is not an error; all defaults are
used. Malformed fields produce a warning and fall back to that field's default.

See [`config.example.yaml`](config.example.yaml) for the complete annotated
schema. The main sections are:

- `colors`: background, foreground, primary, secondary, border, optional shadow.
- `typography`: font family, pixel sizes, weights.
- `icon.path`: optional PNG/SVG; empty or `none` uses the built-in glyph.
- `icon.theme` / `icon.theme_path`: optional Dynamic Icon Protocol collection
  name or explicit directory. Empty or `none` selects `theos-default` through
  the documented discovery order (`theme_path`, `$THEOS_ICON_PATH`, XDG
  config/data directories).
- `geometry`: panel size, padding, corner radius, icon container/size, spacing.
- `position`: `horizontal` (`left|center|right`), `vertical`
  (`top|center|bottom`), `x`, `y`, and `monitor` (`focused` or an output name).
- `animation`: `kind` (`fade|slide|none`) and `duration_ms`.
- `timer.duration_ms`: how long the OSD remains visible after the latest update.
- `level`: volume/brightness layout (size, radius, icon, slider, percent text,
  and the brightness `warm` tint). The slider `fill` inherits
  `config.ui.accent` exactly like `colors.primary`.

`position.anchor` is accepted as a legacy alias for `position.vertical`.

Slide falls back to fade when the OSD is vertically centered or when there is
no vertical travel distance, so it never draws identical frames.

### Dynamic icons

Phase 1 provides a renderer-independent `IconService` for Dynamic Icon Protocol
collections: theme discovery, manifest-backed resolution, bounded prepared-icon
and raster caches, atomic parameter updates, and a template state backend. It is
not yet wired into the renderer. The template backend regenerates SVG text and
reparses it through `usvg` on a raster-cache miss; this is a documented Phase 1
deviation from DIP §7.4's "normal updates MUST NOT re-parse SVG XML" rule.

### Session-wide colours

When a process becomes the OSD server it reads `config.ui` from
`theos-sessiond` with one bounded `GetSnapshot` call (500 ms). Colours resolve
as:

1. a distinct local `colors.*` value;
2. the matching session-wide token;
3. the built-in default.

A local value equal to the built-in default counts as unset, so an unchanged
`config.example.yaml` still inherits session-wide colours. The mapping is
`primary` ← `accent`, `foreground` ← `foreground`, `secondary` ← `muted`,
`background` ← `background`, and `border` ← `border`.

Global tokens come only from sessiond; a `ui:` block in the OSD file is
ignored. If sessiond is absent, the namespace is unset, or the read times out,
the local colours and defaults are used and a warning is printed on stderr.

The OSD is transient: it reads tokens once per server start. Changing a token
with `theosctl set` does not repaint an overlay that is already visible; the
next notification picks up the new value without restarting any long-lived
process. See [`docs/ui-tokens.md`](../docs/ui-tokens.md) for the full token
map and change recipes.

## Niri integration

Niri does not provide a synchronous layout-change callback to a keybind, so the
simplest approach is to run the layout switch and then query the new layout in a
one-shot helper.

Install the example helper:

```sh
install -Dm755 examples/niri-layout-osd.sh ~/.local/bin/niri-layout-osd
```

Add a bind to `~/.config/niri/config.kdl`:

```kdl
Mod+Space {
    switch-layout "next"
    spawn-sh "sleep 0.03; exec ~/.local/bin/niri-layout-osd"
}
```

The helper runs `niri msg keyboard-layouts`, extracts the current layout, picks
an acronym, and calls `osd`. If you only cycle between two known layouts, you
can skip the helper:

```kdl
Mod+Space {
    switch-layout "next"
    spawn "osd" "keyboard-layout" "BR" "Português (Brasil)"
}
```

See [`examples/niri-config.kdl`](examples/niri-config.kdl).

For volume and brightness, install the value-reading helpers and bind the media
keys (the helpers read the live value after the change, then call `osd`):

```sh
install -Dm755 examples/niri-volume-osd.sh     ~/.local/bin/niri-volume-osd
install -Dm755 examples/niri-brightness-osd.sh ~/.local/bin/niri-brightness-osd
```

```kdl
XF86AudioRaiseVolume  { spawn-sh "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+; ~/.local/bin/niri-volume-osd" }
XF86AudioLowerVolume  { spawn-sh "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-; ~/.local/bin/niri-volume-osd" }
XF86MonBrightnessUp   { spawn-sh "brightnessctl set +5%; ~/.local/bin/niri-brightness-osd" }
XF86MonBrightnessDown { spawn-sh "brightnessctl set 5%-; ~/.local/bin/niri-brightness-osd" }
```

See [`examples/niri-config.kdl`](examples/niri-config.kdl).

You can also drive `osd` from any other layout watcher or script; it only needs
the two arguments and a Wayland session.

## How it works

- `src/cli.rs`, `src/keyboard_layout.rs`: argument parsing and content limits.
- `src/config.rs`: YAML schema, defaults, validation, path expansion.
- `src/ipc.rs`: framed Unix-socket protocol, singleton lock, ACK, stale cleanup,
  peer credentials.
- `src/renderer/`: generic rendering pipeline: Cairo drawing helpers, geometry
  and stack layout, icons, panel backgrounds, and Pango text blocks, plus cheap
  alpha compositing into shared memory.
- `src/renderer/content/`: type-erased notification content and content-specific
  layout and rendering for keyboard layouts and volume/brightness levels.
- `src/icons/`: PNG loading through Cairo, SVG parsing/rasterization through
  `resvg`, aspect-preserving scaling.
- `src/osd.rs`: layer-shell surface, output/scale selection, shm buffer pool,
  timerfd/poll event loop, fade/slide state machine.
- `src/animation.rs`: interruptible eased animation sampling.
- `src/wayland.rs`: isolated `unsafe` for `mmap`/`munmap`, `memfd_create`,
  `timerfd`, and `poll`.

The panel is rendered once into an offscreen ARGB32 image whenever the content
or scale changes. Fade frames only composite that image with a different alpha,
so text is not reshaped at 60 fps. Released shm buffers are reused from a small
pool, keeping animation memory flat.

Core Wayland has no surface-opacity request, so fade is implemented by
compositing the panel into the shm buffer with a per-frame alpha multiplier.
Slide uses layer-shell margins and does not reallocate buffers.

## Security

- The runtime directory `$XDG_RUNTIME_DIR/osd` is created `0700`; the socket and
  lock file are `0600`.
- The server checks `SO_PEERCRED` and rejects connections from other UIDs.
- Messages are length-prefixed, bounded (1 KiB total), UTF-8 validated, and
  content-validated before use.
- Stale cleanup refuses to delete anything that is not a Unix socket.
- An exclusive `flock` serializes bind/stale-cleanup races between invocations.
- The only D-Bus use is a client-side, time-bounded `config.ui` snapshot read;
  the OSD exposes no D-Bus service and starts no watcher.
- No network access, no shell execution, no configuration-driven commands.

## Measured performance

Measurements on Arch Linux, Niri 26.04, Wayland, one 1366x768 output at scale 1,
Rust 1.100, release profile as above. These are single-machine numbers, not a
benchmark suite.

| Measurement | Result |
| --- | --- |
| Release binary | 1,928,648 bytes (1.84 MiB), stripped |
| IPC socket ready | ~9.5 ms median (8.4–9.7 ms over 10 runs) |
| First frame submitted | ~37 ms median (36–41 ms over 3 runs) |
| Client when server is running | ~10–11 ms wall, ~10 ms CPU, ~9 MiB max RSS |
| Server, one 1.2 s notification | ~1.82 s wall, ~19.3 MiB max RSS |
| Server RSS while visible | ~13 MiB baseline; ~18.6 MiB after 130 updates |
| 100 concurrent updates | 431 ms total wall, 0 failures, 1 layer surface |
| 200 sequential stress updates | < 10 s (about 2 s), 1 layer surface, clean exit |

The first frame is slower than later frames because each invocation loads
Pango/fontconfig caches; the client fast path is roughly 10 ms.

## Testing

Unit tests cover CLI parsing, content validation, configuration parsing and
validation, session-wide token decoding/precedence, color parsing, IPC
framing/ACK/singleton/stale recovery, animation sampling, timerfd behavior,
renderer layout/inputs/HiDPI, custom icon loading, and alpha compositing.

```sh
cargo test
```

Process-level CLI tests run without a compositor. Live Wayland integration and
stress tests are opt-in because they create a real surface:

```sh
OSD_LIVE_TESTS=1 cargo test --test live -- --test-threads=1
OSD_LIVE_TESTS=1 cargo test --test live stress_200 -- --ignored --test-threads=1
```

The live tests use a temporary `XDG_RUNTIME_DIR` and an absolute
`WAYLAND_DISPLAY` path, so they never talk to your real OSD socket. They verify
singleton delivery, timer reset, stale-socket recovery, concurrent updates, one
layer surface, and socket cleanup on exit.

## Compatibility and limitations

- Requires `zwlr_layer_shell_v1`. Niri is tested. Sway, Hyprland, river, and
  other wlroots-style compositors are expected to work but were not tested here.
- GNOME Shell/Mutter does not provide wlr-layer-shell; `osd` will report that
  the protocol is unavailable.
- KDE Plasma support depends on the Plasma/KWin version and its layer-shell
  implementation; it was not tested.
- X11 and XWayland are not supported.
- The OSD is informational only: it has an empty input region and never takes
  pointer or keyboard focus.
- Content is a single acronym and a single full name; there are no multi-line
  or rich-text layouts.
- Fonts come from fontconfig/Pango. If a configured family is missing, Pango
  falls back to an available font.
- There is no built-in layout-change watcher; invoke `osd` from a keybind,
  script, or your own watcher.
- The IPC socket path must fit the Unix-socket limit (about 100 bytes); the
  program reports a clear error if `$XDG_RUNTIME_DIR` is too deep.

## Uninstall

```sh
rm -f ~/.local/bin/osd ~/.local/bin/niri-layout-osd
rm -f ~/.config/osd/config.yaml
rmdir ~/.config/osd 2>/dev/null || true
```

No service or state directory remains.

## License

MIT.
