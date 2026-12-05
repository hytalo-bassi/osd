# osd

A lightning-fast, lightweight native Wayland OSD (On-Screen Display) for keyboard layout, volume, and brightness notifications.

`osd` displays a transient, elegantly styled panel featuring a stateful icon, percentage or layout information, and smooth fade or slide transitions. It is designed to be invoked instantly from compositor keybinds without leaving background daemons or idle processes behind.

![Example panel](docs/preview.png)

## Features

- **Pure Wayland Native:** Uses `wl_shm` and `zwlr_layer_shell_v1` directly—no GTK, Qt, Electron, or X11 dependencies.
- **High-Performance Rendering:** Cairo and Pango rendering with absolute pixel sizes and full HiDPI/scaling support.
- **Rich Visuals:** Rounded panels, configurable borders, drop shadows, and built-in fallback glyphs.
- **Dynamic Icons:** Full support for Dynamic Icon Protocol (DIP) SVG collections with vector scaling and parameter binding.
- **Smooth Animations:** Buffer-alpha fading and layer-shell margin slide transitions.
- **Zero Idle Footprint:** Event-driven `poll(2)` loop with a single `timerfd`. The server automatically exits as soon as notifications fade out.
- **Secure Singleton IPC:** Fast Unix socket communication with strict permission enforcement (`0700`/`0600`), peer-UID validation, bounded payloads, and automatic stale socket recovery.
- **Flexible Configuration:** Comprehensive YAML configuration with sensible defaults for every property.
- **Desktop Integration:** Optional automatic color inheritance from `theos-sessiond` (`config.ui`) or explicit local color overrides.

---

## Requirements

### Runtime
- A Wayland compositor supporting `zwlr_layer_shell_v1` (such as Niri, Sway, Hyprland, or River).
- Cairo, Pango, fontconfig, and at least one system font.
- `XDG_RUNTIME_DIR` set to a private per-user runtime directory.

### Build Dependencies
- Rust 1.89 or newer.
- `pkg-config` and development headers for Wayland, Cairo, and Pango.

#### Installing Build Dependencies
- **Arch Linux:**
  ```sh
  sudo pacman -S --needed base-devel pkgconf wayland cairo pango
  ```
- **Debian / Ubuntu:**
  ```sh
  sudo apt install build-essential pkg-config libwayland-dev libcairo2-dev libpango1.0-dev
  ```
- **Fedora:**
  ```sh
  sudo dnf install gcc pkgconf-pkg-config wayland-devel cairo-devel pango-devel
  ```

---

## Installation

Build the release binary (optimized for size and speed):

```sh
cargo build --release
```

Install the binary and default configuration:

```sh
install -Dm755 target/release/osd ~/.local/bin/osd
mkdir -p ~/.config/osd
install -m644 config.example.yaml ~/.config/osd/config.yaml
```

Ensure `~/.local/bin` is included in your `PATH`. There is no systemd service or background daemon required.

---

## Usage

```text
Usage:
  osd [OPTIONS] keyboard-layout <ACRONYM> <FULL_NAME>
  osd [OPTIONS] volume <0-100> [--muted]
  osd [OPTIONS] brightness <0-100>
  osd --help
  osd --version

Options:
  -c, --config <PATH>   Use an alternate configuration file
  -h, --help            Print this help
  -V, --version         Print version information
```

### Examples

```sh
# Keyboard layout notification
osd keyboard-layout BR "Português (Brasil)"

# Volume notification (unmuted or muted)
osd volume 73
osd volume 0 --muted

# Display brightness notification
osd brightness 40

# Using a custom configuration file
osd --config ~/.config/osd/hidpi.yaml brightness 85
```

`volume` and `brightness` accept percentages between `0` and `100`. Volume and brightness share a clean vertical layout featuring a dynamic icon, a progress slider, and centered percentage text.

---

## Configuration

Configuration is loaded from `$XDG_CONFIG_HOME/osd/config.yaml` (falling back to `~/.config/osd/config.yaml`). If the file is missing, built-in defaults are used. Malformed properties safely fall back individually with a warning.

See [`config.example.yaml`](config.example.yaml) for a fully annotated reference. Key sections include:

- **`colors`**: Background, foreground, primary accent, secondary text, border, and shadow.
- **`typography`**: Font family, font sizes, and weights.
- **`icon`**: Custom icon paths or Dynamic Icon Protocol (DIP) collection themes (`theme` / `theme_path`).
- **`geometry`**: Panel dimensions, padding, corner radius, and spacing.
- **`position`**: Horizontal and vertical alignment (`left`, `center`, `right`, `top`, `bottom`), explicit coordinates, and target monitor (`focused` or output name).
- **`animation`**: Transition kind (`fade`, `slide`, `none`) and duration.
- **`timer`**: Visibility duration in milliseconds before fade-out.
- **`level`**: Slider dimensions, text sizing, and brightness warm color tint.

### Desktop Color Integration
When running in a supported desktop environment, `osd` automatically synchronizes its color palette with `theos-sessiond` (`config.ui`) so your accent and background colors remain consistent across your workspace without manual duplication. Local color overrides in your configuration take precedence over session tokens.

---

## Compositor Integration (e.g., Niri)

To display notifications when changing keyboard layouts, volume, or brightness, bind the action keys in your compositor configuration.

### Niri Keybindings (`~/.config/niri/config.kdl`)

**Keyboard Layout Switching:**
```kdl
Mod+Space {
    switch-layout "next"
    spawn "osd" "keyboard-layout" "BR" "Português (Brasil)"
}
```
*(Or use a small wrapper script like `examples/niri-layout-osd.sh` if your compositor manages multiple layouts dynamically).*

**Audio & Brightness Keys:**
```kdl
XF86AudioRaiseVolume  { spawn-sh "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%+; ~/.local/bin/niri-volume-osd" }
XF86AudioLowerVolume  { spawn-sh "wpctl set-volume @DEFAULT_AUDIO_SINK@ 5%-; ~/.local/bin/niri-volume-osd" }
XF86MonBrightnessUp   { spawn-sh "brightnessctl set +5%; ~/.local/bin/niri-brightness-osd" }
XF86MonBrightnessDown { spawn-sh "brightnessctl set 5%-; ~/.local/bin/niri-brightness-osd" }
```
*(Helper scripts for querying live mixer/brightness values are provided in the `examples/` directory).*

---

## Security & Reliability

- **Strict Permissions:** Runtime sockets and locks are created with `0700` and `0600` permissions.
- **Peer Validation:** Connections are verified via `SO_PEERCRED` to reject unauthorized UIDs.
- **Input Sanitization:** IPC messages and SVG assets are strictly bounded, UTF-8 validated, and sandbox-checked against path traversal and external resource inclusion.
- **Crash Recovery:** Automatic stale socket cleanup and `flock` serialization prevent race conditions during rapid notifications.

---

## Testing

Run unit and integration tests:

```sh
cargo test
```

Live Wayland integration and stress tests can be run in an isolated headless/nested session:

```sh
OSD_LIVE_TESTS=1 cargo test --test live -- --test-threads=1
```

---

## Uninstallation

```sh
rm -f ~/.local/bin/osd ~/.local/bin/niri-layout-osd
rm -f ~/.config/osd/config.yaml
rmdir ~/.config/osd 2>/dev/null || true
```

---

## License

MIT.
