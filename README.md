<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/headers/roadbed-dark.png">
    <source media="(prefers-color-scheme: light)" srcset="https://raw.githubusercontent.com/Lamproom/brand/main/headers/roadbed-light.png">
    <img alt="Roadbed" src="https://raw.githubusercontent.com/Lamproom/brand/main/headers/roadbed-dark.png" width="100%">
  </picture>
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Arch-x86__64-88c0d0" alt="Arch Linux: x86_64">
  <img src="https://img.shields.io/badge/base-Niri_26.12-81a1c1" alt="Based on Niri 26.12">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0--or--later-b48ead" alt="GPL-3.0-or-later license"></a>
</p>

Roadbed (`LR-23`) is a Wayland compositor forked from [Niri](https://github.com/niri-wm/niri) `v26.12` for the [Lamproom](https://github.com/Lamproom) desk. It keeps Niri's scrollable-tiling core, explicit sync, and config format, and puts the Lamproom-specific primitives in seven workspace crates behind narrow hooks.

## Crates

- `crates/roadbed-proto`: seven `zlr_*_v1` Wayland XML protocols (`wayland-scanner` server + client bindings) plus the `0600` `$XDG_RUNTIME_DIR/roadbed-shell.sock` security gate (`SO_PEERCRED` + `wp_security_context_v1` rejection).
- `crates/roadbed-siding`: offscreen Siding workspaces with synthetic 30/60/120 Hz frame-callback pacing, focus-steal immunity, single-use spawn tokens, XWayland real-PID correlation, and single-drawer mutex + non-swallowing click-outside dismissal.
- `crates/roadbed-trust`: Trusted Attention overlay plane above `Layer::Overlay` with session nonces, hardware-only input grabs (blocking virtual keyboard and virtual pointer), and capture-plane redaction + exact tiled window screen rects.
- `crates/roadbed-oled`: per-output dwell tracking, bounded integer micro-shift, atomic KMS solid-black blanking that keeps DisplayPort links alive, and active idle-inhibitor reporting.
- `crates/roadbed-pbp`: Picture-by-Picture virtual span modes (`dual`, `span-32x9`, `focus-center-rails`), EDID and physical-mm overrides, and atomic multi-output transactions with rollback.
- `crates/roadbed-tracks`: project and Waybill-bound Track registry plus `desk`, `game`, and `safe` session profiles.
- `crates/roadbed-fx`: 25-node hierarchical animation tree, Bezier and spring curves, per-namespace `no_anim` rules, `LayerExitSnapshot` exit transitions, focus choreography, and four GLSL fragment shaders (superellipse squircle clip, rotating border angle, shadow `ignore_window`, blur `ignore_alpha`).

## Compatibility and fallback

- Existing `~/.config/niri/config.kdl` files load and validate unchanged when `~/.config/roadbed/config.kdl` does not exist.
- Roadbed exports both `ROADBED_SOCKET` and `NIRI_SOCKET` pointing to its IPC socket so Niri-compatible tools keep working.
- Privileged `zlr_*_v1` globals are advertised only on `ROADBED_SHELL_SOCKET` (`0600`, same-UID `SO_PEERCRED`, non-sandboxed clients). Normal Wayland clients on `WAYLAND_DISPLAY` never see them.
- `lamproom-roadbed-bin` installs `/usr/bin/roadbed` alongside `/usr/bin/niri`. In `depot`, `profiles.safe` always runs stock `/usr/bin/niri`.

## Install

On Arch Linux with `paru` configured for `Lamproom/pkgbuilds`:

```sh
paru -Sy --pkgbuilds
paru -S lamproom-roadbed-bin
```

Validate a config without starting a session:

```sh
roadbed validate -c ~/.config/niri/config.kdl
roadbed validate -c /usr/share/doc/lamproom-roadbed-bin/examples/roadbed.kdl
```

## Development

```sh
git config core.hooksPath .githooks
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked --exclude niri-visual-tests
```

## License

GPL-3.0-or-later, matching upstream Niri. See [LICENSE](LICENSE).
