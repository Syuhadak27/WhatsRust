# Flatpak packaging

The Flatpak application ID is `io.github.karem505.whatRust`.

**Status: experimental.** The manifest (`io.github.karem505.whatRust.yml`)
builds the Rust + CEF application from this checkout with vendored crates
(`cargo-sources.json`, generated from `src-tauri/Cargo.lock`) and the
official CEF binary distribution. Two things still need attention before
this can be published anywhere:

1. The CEF archive source is not SHA-256 pinned yet (see the TODO in the
   manifest). Download the tarball, `sha256sum` it, and fill in `sha256:`.
2. The GitHub Actions workflow (`.github/workflows/flatpak.yml`) is
   **manual-dispatch only** until a full build has been exercised end to
   end. No `.flatpak` bundle is currently attached to releases, so
   `install-flatpak.sh` will tell you to build from source instead.

## Regenerating the Cargo sources

After changing `src-tauri/Cargo.lock`, regenerate `cargo-sources.json`
with flatpak-builder-tools (needs network + `uv`):

```bash
git clone https://github.com/flatpak/flatpak-builder-tools /tmp/flatpak-builder-tools
uv run /tmp/flatpak-builder-tools/cargo/flatpak-cargo-generator.py \
  src-tauri/Cargo.lock -o flatpak/cargo-sources.json
```

## Building locally

```bash
flatpak remote-add --if-not-exists --user flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak install --user flathub org.flatpak.Builder
flatpak run --command=flathub-build org.flatpak.Builder --install \
  --disable-rofiles-fuse --default-branch=stable \
  flatpak/io.github.karem505.whatRust.yml
flatpak run io.github.karem505.whatRust
```

The build needs CMake/Ninja and a C++ toolchain for `cef-dll-sys`
(provided by the GNOME SDK) and uses the `rust-stable` SDK extension for
Cargo. The build itself runs offline against the vendored crates.

## Permission rationale

- `--share=network` — required for `web.whatsapp.com`.
- Wayland/fallback X11, IPC, DRI — CEF windowing and GPU rendering.
- PulseAudio — microphone input and audio playback.
- `--talk-name=org.freedesktop.Notifications` — native OS notifications.
- `--filesystem=xdg-download` — WhatsApp downloads land in the standard
  Downloads folder (or the custom folder chosen in Settings when the
  document portal exports it).

The sandbox deliberately does **not** get
`--talk-name=org.freedesktop.Flatpak`: the app cannot update itself in
the sandbox and should never gain the ability to run host commands.

## Distribution

Once the SHA-256 pin above is in place and a manual workflow run has
produced a bundle, attach `whatRust_x86_64.flatpak` to the matching
GitHub release; `install-flatpak.sh` then installs it user-wide.
