# OSD — On-Screen Display for theOS

**OSD** is a lightweight, high-performance on-screen display system for [theOS](https://github.com/hytalo-bassi/theos), providing contextual visual feedback for user actions with minimal resource overhead. It displays system events (volume, brightness, keyboard layout changes) with customizable materials, themes, and dynamic icon support.

Part of the **theOS ecosystem**, OSD integrates with `theos-sessiond` for dynamic control while maintaining zero hard dependencies on the session manager.

## Features

- **Four Material Systems**: `solid`, `transparent`, `blur` (with compositor backdrop blur), and experimental `glass`
- **Dynamic Icon Protocol (DIP)**: Custom themed icons with granular collection support
- **Low Resource Footprint**: minimal CPU usage
- **Wayland Native**: Full support for layer-shell, background blur protocols (`ext-background-effect`)
- **System Integration**: Displays volume, brightness, and keyboard layout changes
- **Configuration-Driven**: YAML configuration with runtime control via `theosctl`

## Screenshots

### Material Comparison

Each material shown with volume, brightness, and keyboard layout content:

**Solid Material** — Opaque, high-contrast panel

**Transparent Material** — Wallpaper visible through content

**Blur Material** — Frosted glass with compositor backdrop blur

**Glass Material** — Liquid glass simulation (gradient, specular rim, glow)

## Project Purpose

OSD provides **simple, fast system visual feedback** through:

1. **CLI-driven display**: Direct command invocation for volume, brightness, keyboard events
2. **Dynamic control**: Material and position changes via `theosctl` without restarting
3. **Session integration**: Uses `theos-sessiond` configuration snapshots for fast, synchronized updates
4. **Compositor-aware rendering**: Leverages Wayland protocols for native effects (backdrop blur, layer positioning)

**Dependency note**: OSD does not require `theos-sessiond` to function. It reads the optional high-speed configuration snapshot at `$XDG_RUNTIME_DIR/sessiond/snapshot-config.json` when available, enabling dynamic control from the session manager. Without it, OSD uses local `~/.config/osd/config.yaml`.

## Installation

### Requirements

- **Linux** (any distribution)
- **Wayland compositor** (Niri, Sway, etc.)
- **Rust toolchain** (1.89+)
- **System libraries**: libcairo2, libpango-1.0, libwayland-client

### Dependencies

Debian/Ubuntu:
```bash
sudo apt install libcairo2-dev libpango-1.0-dev libwayland-dev
```

Fedora/RHEL:
```bash
sudo dnf install cairo-devel pango-devel wayland-devel
```

Arch:
```bash
sudo pacman -S cairo pango wayland
```

### Build and Install

```bash
git clone https://github.com/hytalo-bassi/osd
cd osd

# Build release binary
cargo build --release

# Install to ~/.local/bin (or /usr/local/bin)
mkdir -p ~/.local/bin
cp target/release/osd ~/.local/bin/

# Verify installation
osd --version
```

### Verification

Test basic functionality:
```bash
# Display volume OSD
osd volume 75

# Display brightness OSD
osd brightness 50

# Display keyboard layout
osd keyboard-layout US "English (US)"
```

## Configuration

### File Location

- **User config**: `~/.config/osd/config.yaml`
- **Session snapshot** (optional): `$XDG_RUNTIME_DIR/sessiond/snapshot-config.json` (updated dynamically by `theos-sessiond`)

Configuration precedence, lowest to highest:

1. Built-in defaults
2. `~/.config/osd/config.yaml`
3. `config.osd.*` values from the sessiond snapshot
4. `config.ui.*` system-wide tokens (`accent`, `foreground`, `muted`, `background`, `border`)

The snapshot always includes every schema default. OSD treats a snapshot value
equal to the built-in default as "not overridden", so a YAML setting stays
effective until the matching `config.osd.*` key is changed through `theosctl`.
Changes apply on the next OSD display event.

### Basic Example

```yaml
# Panel material (default: solid)
material: glass

# Colors
colors:
  background: "#1A1D24"
  foreground: "#E6E8EF"
  primary: "#89B4FA"
  secondary: "#A6ADC8"
  border: "#313543"
  shadow: "none"  # or "#00000066" for drop shadow

# Display timing
timer:
  duration_ms: 1200

# Position (centered at top)
position:
  horizontal: center
  vertical: top
  y: 40

# Level (volume/brightness) panel
level:
  width: 280
  height: 220
  padding: 20
  radius: 28
  icon_size: 24
  slider:
    height: 6
    gap: 16

# Icon theme (Dynamic Icon Protocol)
icon:
  size: 42
  theme: "theos-default"  # or custom path
```

See `config.example.yaml` for all available options.

### Changing Configuration at Runtime

OSD ships its sessiond schema (`schemas/config.osd.json`). `make install`
copies it to `$(XDG_DATA_HOME:-~/.local/share)/theos/schemas.d/config.osd.json`.
After installing or changing the schema, restart `theos-sessiond` (or run
`theosctl config reload` when only values changed) so the namespace is loaded.

Inspect the namespace and its current values:

```bash
theosctl schema show config.osd
theosctl get config.osd --all
```

Set any field using its dotted path. Values are validated against the schema
(type, range, pattern) before they are stored:

```bash
# Material: solid, transparent, blur, glass
theosctl set config.osd.material glass

# Colors
theosctl set config.osd.colors.background "#1A1D24"
theosctl set config.osd.colors.primary "#89B4FA"

# Geometry and position
theosctl set config.osd.geometry.width 320
theosctl set config.osd.geometry.height 110
theosctl set config.osd.position.vertical bottom
theosctl set config.osd.position.y 24

# Typography
theosctl set config.osd.typography.family "DejaVu Sans"
theosctl set config.osd.typography.acronym_size 34.0

# Level panel (flattened sub-objects use underscores)
theosctl set config.osd.level.slider_height 8
theosctl set config.osd.level.text_size 18.0

# Remove an override and return to the schema/default value
theosctl reset config.osd.material
```

`theosctl set` rejects values that violate the schema, for example
`geometry.width` below 80 or an unknown `material` name. `level.slider`,
`level.text`, and `level.brightness` are represented as flat second-level
keys (`level.slider_height`, `level.text_size`, `level.brightness_warm`)
because sessiond's D-Bus schema depth limit cannot encode a third nested
object; the YAML file keeps the nested `level:` structure.

Via configuration file:
```yaml
# Edit ~/.config/osd/config.yaml
material: "blur"  # Options: solid, transparent, blur, glass
```

Changes take effect on the next OSD display event.

## Usage

### Display Content

Volume (0-100):
```bash
osd volume 75
osd volume 0 --muted
```

Brightness (0-100):
```bash
osd brightness 50
```

Keyboard layout (identifier and name):
```bash
osd keyboard-layout BR "Português (Brasil)"
osd keyboard-layout US "English (US)"
osd keyboard-layout DE "Deutsch"
```

### Common Workflows

**Desktop Environment Integration**

Bind to keyboard shortcuts in your Wayland compositor:

Niri (`~/.config/niri/config.kdl`):
```kdl
bind "Super+Page_Down" { spawn "osd" "volume" "5"; }
bind "Super+Page_Up"   { spawn "osd" "volume" "95"; }
bind "Super+Home"      { spawn "osd" "brightness" "50"; }
```

Sway (`~/.config/sway/config`):
```
bindsym XF86AudioLowerVolume exec osd volume 10
bindsym XF86AudioRaiseVolume exec osd volume 90
bindsym XF86MonBrightnessDown exec osd brightness 20
bindsym XF86MonBrightnessUp exec osd brightness 100
```

**Custom Configuration per OSD Type**

Create separate config files:
```bash
# ~/.config/osd/material-blur.yaml
material: blur
# ... other settings

# Use with:
osd --config ~/.config/osd/material-blur.yaml volume 50
```

**Dynamic Icon Themes**

Configure custom icon collections via DIP:
```yaml
icon:
  theme: "my-custom-theme"  # Loads from $XDG_DATA_DIRS/icons/my-custom-theme
  size: 32
```

## Architecture

```
┌─ OSD (Wayland Client) ────────────────────────────────┐
│                                                        │
│  ┌─ CLI Layer ────────────────────────────────────┐   │
│  │ Argument parsing (volume/brightness/keyboard) │   │
│  └────────────────────────────────────────────────┘   │
│                           ↓                            │
│  ┌─ Configuration ─────────────────────────────────┐  │
│  │ YAML config + session snapshot resolution      │  │
│  └────────────────────────────────────────────────┘  │
│                           ↓                            │
│  ┌─ Content Factory ───────────────────────────────┐  │
│  │ Create content objects (Level/Keyboard)        │  │
│  └────────────────────────────────────────────────┘  │
│                           ↓                            │
│  ┌─ Renderer ──────────────────────────────────────┐  │
│  │ Cairo-based rendering with material dispatch   │  │
│  │ ├─ Material Paint (solid/transparent/blur)     │  │
│  │ ├─ Icon Rendering (DIP-aware)                  │  │
│  │ ├─ Text Layout (Pango)                         │  │
│  │ └─ Geometry Computation                        │  │
│  └────────────────────────────────────────────────┘  │
│                           ↓                            │
│  ┌─ Wayland Surface ───────────────────────────────┐  │
│  │ Layer-shell, opaque regions, blur requests     │  │
│  │ ├─ Background Blur (ext-background-effect)     │  │
│  │ ├─ Opaque Regions (compositor optimization)    │  │
│  │ └─ Input Regions (non-interactive)             │  │
│  └────────────────────────────────────────────────┘  │
│                           ↓                            │
│          Wayland Compositor (Niri/Sway/KDE)          │
└─────────────────────────────────────────────────────┘
```

**Key Design Decisions:**

- **No background service**: OSD is purely event-driven; each invocation creates a temporary surface
- **Minimal dependencies**: Only Cairo, Pango, and Wayland libraries; no DBus, Systemd, or session manager required
- **Material abstraction**: All content types (volume, brightness, keyboard) use the same material pipeline
- **Compositor-aware**: Uses layer-shell for overlay positioning, opaque regions for optimization, and optional blur protocol

## Development

### Setup

```bash
cd theOS/osd

# Install development dependencies
cargo fetch

# Run tests
cargo test

# Format code
cargo fmt

# Static analysis (must pass)
cargo clippy --all-targets -- -D warnings
```

### Build Variants

Debug build (fast iteration):
```bash
cargo build
```

Release build (optimized):
```bash
cargo build --release
```

### Project Structure

```
osd/
├── src/
│   ├── main.rs              # CLI entry point, argument parsing
│   ├── config.rs            # YAML parsing, Material enum
│   ├── color.rs             # Color parsing and utilities
│   ├── osd.rs               # Wayland surface lifecycle, blur protocol
│   ├── renderer/
│   │   ├── mod.rs           # Renderer struct, frame building
│   │   ├── geometry.rs      # Layout computation, rectangles
│   │   ├── text.rs          # Pango text rendering
│   │   ├── panel.rs         # Material paint passes (solid/blur/glass)
│   │   ├── draw.rs          # Cairo primitives (rounded rects, borders)
│   │   ├── icon.rs          # Icon rendering
│   │   ├── surface.rs       # Surface and buffer utilities
│   │   └── content/         # Content types
│   │       ├── level_layout.rs    # Volume/brightness layout
│   │       ├── keyboard_layout.rs # Keyboard layout
│   │       └── components.rs      # Shared UI components
│   ├── icons/
│   │   ├── prepare.rs       # DIP icon preparation and SVG handling
│   │   └── raster.rs        # Icon rasterization
│   └── keyboard_layout.rs   # Keyboard database (XKB layout matching)
├── Cargo.toml
├── config.example.yaml
└── README.md
```

## Troubleshooting

**OSD not appearing**

1. Verify Wayland is running: `echo $WAYLAND_DISPLAY`
2. Check configuration: `osd --config /dev/null volume 50`
3. Test without custom config: `osd volume 50`
4. Check logs: `osd volume 50 2>&1 | head -20`

**Gray background visible**

- Ensure `shadow: "none"` or use a transparent color (e.g., `"#00000000"`)
- Verify material is not set to `transparent` unintentionally

**Blur not working**

- Confirm compositor supports `ext-background-effect` protocol (Niri 26.04+)
- Some compositors need layer-rule definitions
- Fallback frosted tint will render regardless
- Check compositor logs for protocol support

**Icons not displaying**

- Verify icon theme path: `ls ~/.local/share/icons/theos-default`
- Check DIP collection name in config: `icon.theme: "theos-default"`
- Use built-in keyboard icon as fallback: set `icon.path: ""`

## License

MIT License. See [LICENSE](LICENSE) file.

## Related Projects

- [theOS](https://github.com/hytalo-bassi/theOS) — In-construction modular reactive desktop environment.
- [theos-sessiond](https://github.com/hytalo-bassi/sessiond) — `theosctl` provider. Canonical, hot-reloadable D-Bus session configuration system and protocol.

## Contributing

Contributions welcome. Please ensure:
- Tests pass: `cargo test`
- Code is formatted: `cargo fmt`
- Linting passes: `cargo clippy -- -D warnings`
- Changes are documented in commit messages

For detailed contribution guidelines, see [CONTRIBUTING.md](CONTRIBUTING.md).
