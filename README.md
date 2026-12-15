# whatRust

Klien desktop WhatsApp Web berbasis **Rust + CEF (Chromium Embedded Framework)**. Ringan, native, dan tanpa Electron/Tauri.

[![Release](https://img.shields.io/github/v/release/Syuhadak27/WhatsRust?display_name=tag)](https://github.com/Syuhadak27/WhatsRust/releases/latest)
[![Platform](https://img.shields.io/badge/platform-macOS%20(Intel%20Ventura)-informational)](https://github.com/Syuhadak27/WhatsRust/releases/latest)

> **Tidak resmi / tidak berafiliasi dengan WhatsApp atau Meta.** whatRust hanya memuat antarmuka resmi `https://web.whatsapp.com` di dalam CEF dan menambahkan fitur desktop.

## Preview

| | | |
|---|---|---|
| ![Preview 1](images/preview-1.png) | ![Preview 2](images/preview-2.png) | ![Preview 3](images/preview-3.png) |

## Platform yang didukung

| Platform | Status |
|---|---|
| macOS (Intel, Ventura+) | **Dirilis** — DMG di GitHub Releases (`install.sh`) |
| Windows | Kode ada (`cfg(windows)`), CI menjalankan test JS; **belum ada artefak rilis** — build dari source |
| Linux | Kode ada, Flatpak **eksperimental** dan manual (lihat `flatpak/README.md`); build dari source |

## Fitur

- **Native app (CEF)** — berjalan sebagai app desktop sungguhan, bukan wrapper Electron. Sandbox Chromium aktif secara default.
- **Multi-akun** — setiap akun punya profil CEF sendiri; mengganti akun me-restart app ke profil tersebut. Akun bisa dibuka di jendela terpisah (instance kedua, Windows).
- **Tray system** — ikon tray + klik kiri untuk show/hide, menu (Settings/Reload/Quit), badge unread dengan angka di tooltip.
- **Settings** — dari menu tray, gear di header WhatsApp, atau `whatrust --settings`. Semua preferensi UI benar-benar disimpan di backend.
- **Notifikasi native** — toast OS dengan foto pengirim, gating fokus jendela, jam tenang (quiet hours), dan penghormatan terhadap app lock; hasil pengiriman tercatat di halaman Diagnóstico.
- **App lock (password)** — lock screen saat launch/hide/idle; password disimpan sebagai hash SHA-256 ber-salt. Ini hanya mengunci akses ke jendela, **tidak** mengenkripsi data di disk dan tidak ada unlock biometrik di build ini.
- **Swipe to reply** — gesture geser pada pesan membuka menu pesan WhatsApp dan memilih Reply/Responder.
- **Drag-and-drop & paste gambar** — file yang di-drop atau di-paste dari clipboard di-stream ke composer WhatsApp dengan routing media/dokumen yang benar.
- **Downloads** — folder tujuan bisa dipilih, toast selesai dengan Open/Show in folder.
- **Zoom** — Ctrl/Cmd + `+`/`-`/`0` dan Ctrl+wheel, tersimpan per profil.
- **Proxy** — HTTP/SOCKS5 per aplikasi (berlaku setelah restart; UI menandainya).
- **Hotkey global via CLI** — kaitkan pintasan OS ke `whatrust --toggle` untuk show/hide dari mana saja; `--show`, `--hide`, `--settings`, `--blur`, `--quit` juga tersedia. Instans kedua tidak pernah dibuat — perintah diteruskan ke instans yang berjalan.
- **Sesi persisten** — data login disimpan di direktori data aplikasi OS.
- **Akses kamera/mikrofon** — izin media hanya untuk origin persis `web.whatsapp.com` (voice note/call).
- **Backup settings** — ekspor/impor preferensi + daftar akun (tanpa login dan tanpa password lock).
- **DMG macOS dengan drag-to-Applications** — paket rilis menyertakan shortcut `Applications` untuk instalasi drag & drop, plus `SHA256SUMS`.

## Pengaturan (Settings)

Settings dibuka di window yang sama (navigasi ke halaman settings lokal), lalu bisa kembali ke WhatsApp lewat tombol back. Membuka Settings memuat ulang halaman WhatsApp saat kembali, jadi posisi scroll/draf tidak dipertahankan.

Semua field yang ditampilkan UI disimpan backend (`src-tauri/src/config.rs`): perilaku jendela, notifikasi (termasuk quiet hours dan suara), penampilan (zoom, banner, overlay, ikon kustom, folder download), jaringan (proxy), pintasan, autostart, dan bahasa. Field yang tidak dikenal build ini dipertahankan apa adanya saat save, tidak dibuang.

Keamanan bridge: command hanya diterima dari origin `https://web.whatsapp.com` dan dari halaman lokal app (settings/lock), skrip injeksi hanya masuk ke origin tersebut, dan isolasi situs Chromium tetap aktif.

## Build (Pengembang)

### Prasyarat

- Rust 1.90+ (stable), CMake, dan Ninja (`cef-dll-sys` mem-build wrapper CEF dengannya)
- Binary CEF yang cocok dengan crate `cef` 151.8.1, diunduh dan diekstrak oleh CI (lihat `.github/workflows/check.yml`); untuk build lokal, unduh `cef_binary_151.3.24+g2384915+chromium-151.0.7922.174_<platform>_minimal.tar.bz2` dari cef-builds, ekstrak, tulis `archive.json` dengan `sha1` arsipnya di dalamnya, lalu set `CEF_PATH` ke direktori hasil ekstrak.

### Build lokal

```bash
cd src-tauri
cargo build --release          # butuh CEF_PATH (lihat di atas)
```

Tanpa CEF yang cocok, `cargo check`/`cargo build` akan gagal di `cef-dll-sys` — itu masalah lingkungan, bukan kode. Test frontend tidak butuh CEF:

```bash
node --test settings-ui/*.test.mjs src-tauri/resources/*.test.mjs
```

## Struktur Proyek

```text
src-tauri/
  src/
    main.rs          # entry point CEF, single-instance, flag kontrol CLI
    app.rs           # event loop winit, tray actions, navigation, drop streaming
    browser.rs       # CEF handlers, transport bridge, injeksi script
    bridge.rs        # command bridge dari JS ke Rust (+ balasan nilai)
    config.rs        # schema settings, akun, dan lock
    notifications.rs # notifikasi native + gating
    tray.rs          # tray icon/menu
    paths.rs         # path data/config/cache/profil, lock instance
    util.rs          # URL host checks, base64, SHA-256, waktu lokal
    helper.rs        # entry point sub-proses CEF (macOS helper apps)
    icons.rs         # ikon tray
    mac.rs           # integrasi macOS (Dock visibility)
    window_state.rs  # parser judul -> jumlah unread
  resources/         # bridge.js (injeksi halaman WhatsApp), media/privacy/integration/upsell
settings-ui/         # UI settings + lock lokal
.github/workflows/   # CI/release
flatpak/             # manifest Flatpak (eksperimental)
images/              # screenshot README
```

## Release / CI

Workflow release (`.github/workflows/release.yml`) membuild DMG macOS (Intel/Ventura) dan memaketkan:
- `whatRust.app`
- CEF framework
- helper app CEF
- `settings-ui` (resource)
- DMG dengan symlink `Applications` (drag & drop install) + `SHA256SUMS`

Workflow `check` menjalankan `node --test` untuk semua test frontend dan `cargo check` di macOS. Workflow `smoke-windows` menjalankan test JS di Windows. Workflow Flatpak manual-only sampai build-nya terverifikasi penuh (lihat `flatpak/README.md`).

Versi app diambil dari `src-tauri/Cargo.toml` (atau tag `v*` saat release tag).

## Lisensi

Lihat file [LICENSE](LICENSE).
