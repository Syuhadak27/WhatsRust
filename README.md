# whatRust

Klien desktop WhatsApp Web berbasis **Rust + CEF (Chromium Embedded Framework)**. Ringan, native, dan tanpa Electron/Tauri.

[![Release](https://img.shields.io/github/v/release/Syuhadak27/WhatsRust?display_name=tag)](https://github.com/Syuhadak27/WhatsRust/releases/latest)
[![Platform](https://img.shields.io/badge/platform-macOS%20(Intel%20Ventura)-informational)](https://github.com/Syuhadak27/WhatsRust/releases/latest)

> **Tidak resmi / tidak berafiliasi dengan WhatsApp atau Meta.** whatRust hanya memuat antarmuka resmi `https://web.whatsapp.com` di dalam webview/CEF dan menambahkan fitur desktop.

## Preview

| | | |
|---|---|---|
| ![Preview 1](images/preview-1.png) | ![Preview 2](images/preview-2.png) | ![Preview 3](images/preview-3.png) |

## Fitur

- **Native macOS app (CEF)** — berjalan sebagai app desktop, bukan wrapper Electron.
- **Tray system** — ikon tray, show/hide, reload, quit, badge unread.
- **Tombol Settings** — bisa dibuka dari menu tray (`Settings...`) dan dari gear di header WhatsApp (single-window mode).
- **Notifikasi native** — notifikasi OS untuk pesan masuk.
- **Pengaturan suara notifikasi** — toggle notifikasi/suara notifikasi dari settings.
- **Swipe to reply** — gesture geser kiri/kanan pada pesan untuk reply (bridge command `swipe_reply`).
- **Sesi persisten** — data login disimpan di direktori data aplikasi OS.
- **Akses kamera/mikrofon** — izin media diizinkan untuk origin WhatsApp Web (voice note/call).
- **Hide to tray / start minimized** — bisa diatur dari settings.
- **DMG macOS dengan drag-to-Applications** — paket rilis menyertakan shortcut `Applications` untuk instalasi drag & drop.

## Pengaturan (Settings)

Settings dibuka di window/app yang sama (navigasi ke halaman settings lokal), lalu bisa kembali ke WhatsApp lewat tombol back.

Pengaturan dasar yang saat ini disimpan oleh backend CEF:
- `close_to_tray`
- `start_minimized`
- `notifications`
- `notification_sound`
- `hide_app_banner`
- `page_overlays`

## Build (Pengembang)

### Prasyarat
- Rust stable
- CEF binary yang sesuai (lihat workflow release)
- macOS untuk target DMG yang saat ini disediakan workflow

### Build lokal

```bash
cd src-tauri
cargo build --release
```

> Catatan: build membutuhkan CEF framework/binary yang sesuai environment.

## Struktur Proyek

```text
src-tauri/
  src/
    main.rs          # entry point CEF
    app.rs           # event loop winit, tray actions, navigation
    browser.rs       # CEF handlers, JS shim/injection
    bridge.rs        # command bridge dari JS ke Rust
    config.rs        # settings app
    notifications.rs # notifikasi native
    tray.rs          # tray icon/menu
    paths.rs         # path data/config/cache/settings-ui
settings-ui/         # UI settings lokal
.github/workflows/   # CI/release
images/              # screenshot README
```

## Release / CI

Workflow release (`.github/workflows/release.yml`) membuild DMG macOS (Intel/Ventura target workflow) dan memaketkan:
- `whatRust.app`
- CEF framework
- helper app CEF
- `settings-ui` (resource)
- DMG dengan symlink `Applications` (drag & drop install)

Version app diambil dari `src-tauri/Cargo.toml` (atau tag `v*` saat release tag).

## Lisensi

Lihat file [LICENSE](LICENSE).
