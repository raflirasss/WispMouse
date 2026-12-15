# Wispmouse

Aplikasi tray Windows yang ringan untuk mouse. Tujuan akhirnya: satu app untuk **semua mouse**, didukung bertahap
lewat driver per mouse. Driver pertama dan yang sudah lengkap: **Press Play Spirit V2 Wireless**, sebagai pengganti
app resmi untuk setting sehari-hari: info baterai, ganti stage DPI dan polling dari tray, plus jendela pengaturan
lengkap.

Dulu bernama *Spirit Tray*. Setting, preset, statistik, dan autostart dari versi lama dipindahkan otomatis saat
Wispmouse pertama kali dijalankan.

Dibuat dengan Rust + Tauri 2. Ikon tray, komunikasi ke mouse, dan autostart semuanya Rust murni. Jendela pengaturan
memakai WebView2 (bawaan Windows 11) dan hanya dibuat saat dibuka, lalu dihapus dari memori saat ditutup.

## Fitur

- **Ikon tray** menampilkan angka baterai (atau stage DPI aktif). Warnanya kuning ≤ 40 %, merah ≤ 20 %, biru saat mengisi.
- **Tooltip** berisi model, mode koneksi, baterai, stage, DPI, dan Hz.
- **Menu klik kanan**: ganti stage DPI, ganti polling rate, pilih angka yang tampil di ikon, autostart, dan keluar.
- **Klik kiri** membuka jendela pengaturan:
  - 6 nilai DPI dan stage aktif
  - polling rate 125/250/500/1000 Hz
  - debounce 0–20 ms
  - arah scroll
  - remap tombol kanan, tengah, dan dua tombol samping
  - ekspor/impor profil JSON
- **Notifikasi tombol DPI**: saat tombol DPI di mouse ditekan, tray langsung ikut berubah tanpa polling.
- **Jalan otomatis** saat Windows mulai. Dinyalakan pada run pertama, bisa dimatikan dari menu tray atau jendela
  pengaturan. Tidak butuh admin karena memakai `HKCU\…\Run`.
- **Hemat baterai mouse**: baterai dicek tiap 90 detik saja. Kalau mouse sleep, app menunggu tanpa error.
- **Tidak bentrok dengan app SPIRIT resmi**: kalau app resmi sedang terbuka, Wispmouse melepas device dan menunggu.
- **Charging terdeteksi** lewat kabel Type-C, charging dock, dan charger HP (dock/charger lewat notifikasi baterai
  dari mouse, dongle harus tercolok). Ada popup saat mulai dicas dan saat penuh.
- **Preset & profil per aplikasi**: preset dipasang otomatis saat aplikasi tertentu aktif.
- **Hemat baterai otomatis**: di 20 % polling turun 1000 → 500 Hz, lalu kembali saat dicas.
- **Pengingat ngecas** sekali sehari pada jam pilihan, kalau baterai di bawah 30 %.
- **Riwayat setting + Urungkan**: setting sebelum tiap perubahan dicatat (30 terakhir) dan bisa dipulihkan.
- **Statistik**: klik dan jarak gerak mouse per hari lewat Raw Input (hanya mouse Spirit, tanpa hook, tanpa delay),
  plus statistik baterai (pemakaian per hari, jumlah cas, terakhir dicas).
- **Tes double-click** untuk mendeteksi switch yang chattering, sebagai panduan memilih debounce.
- **Autoclicker** dua mode: *software* (hotkey, hold/toggle, interval jam–ms sampai 1 ms, kiri/kanan/tengah,
  single/double, N kali, posisi tetap; lewat `SendInput`, tanpa hook) dan *onboard* (macro di slot 10 mouse,
  dipasang ke tombol mouse, hold/toggle, sampai ±500 klik/detik, jalan tanpa app).
- **Ringan**: di tray hanya ±5 MB RAM dan ±0,1 % CPU. Lihat [Pemakaian RAM & CPU](#pemakaian-ram--cpu).

## Pemakaian RAM & CPU

Diukur dengan Task Manager di Windows 11, release build 15 Desember 2026, mouse tersambung lewat dongle.

| Kondisi | RAM | CPU | Proses |
|---|---|---|---|
| **Di tray (jendela ditutup)**, kondisi sehari-hari | **5,3 MB** | **0,1 %** | 1 (Wispmouse) |
| **Jendela pengaturan terbuka** | 146,2 MB | 5,0 % (saat diukur) | 8 (Wispmouse + WebView2) |

Kenapa di tray bisa sekecil itu:

- **Jendela pengaturan dihapus total saat ditutup.** WebView2 (mesin tampilan jendela) baru dibuat saat jendela
  dibuka dan dimatikan lagi saat ditutup. Begitu jendela ditutup, semua proses WebView2 hilang dan RAM kembali ke ±5 MB.
- **Bagian yang selalu jalan ditulis dengan Rust murni**: ikon tray, komunikasi ke mouse, popup, statistik, dan
  pengingat. Tanpa runtime berat dan tanpa browser di latar.
- **Tidak ada polling yang boros.** Baterai dicek tiap 90 detik, perubahan DPI dari mouse datang lewat notifikasi,
  dan statistik memakai salinan input dari Windows (Raw Input), bukan hook.

Dari 146 MB saat jendela terbuka, aplikasinya sendiri hanya ±5 MB. Sisanya WebView2: tampilan (±63 MB),
GPU (±38 MB), manager (±26 MB), dan beberapa proses kecil lainnya. Itu ukuran normal WebView2 di Windows 11, dan
semuanya dilepas lagi begitu jendela ditutup.

## Model yang didukung

| Mode | VID:PID | Status |
|---|---|---|
| Dongle 2.4 GHz | `A8A5:2255` | diuji di device (firmware mouse 227 / receiver 273, sensor 3315) |
| Kabel USB | `A8A4:2255` | protokol sama, belum diuji langsung |

Mouse lain dengan chip YJX yang sama mungkin ikut terdeteksi, tapi tidak didukung dan tidak diuji.

## Pemakaian

1. Jalankan `wispmouse.exe` (hasil build, lihat di bawah).
2. Ikon muncul di tray. Kalau tersembunyi, klik panah `^` di taskbar lalu seret ikonnya keluar supaya selalu terlihat.
3. Klik kiri untuk membuka pengaturan. Ubah setting lalu tekan **Terapkan** (atau Ctrl+Enter). App menulis ke
   mouse, membaca balik, dan memberi tahu kalau hasilnya tidak cocok.

Profil yang diekspor tersimpan di folder Downloads (`wispmouse-profile-<waktu>.json`). Profil lama
(`spirit-profile-*.json`) tetap bisa diimpor.

## Build dari source

Yang dibutuhkan: Rust (rustup, toolchain stable-msvc), Visual Studio Build Tools (C++), Node.js, dan WebView2.

```powershell
cd app
npm install
npx tauri build
```

Hasilnya `app\src-tauri\target\release\wispmouse.exe`, satu file tanpa installer.

Untuk mode pengembangan (hot reload UI): `npx tauri dev`.

Unit test protokol memakai balasan asli dari mouse sebagai fixture:

```powershell
cd app\src-tauri
cargo test
```

## Struktur

```
app/src-tauri/src/protocol.rs  frame, checksum, encode/decode, whitelist, validasi (murni, ada unit test)
app/src-tauri/src/device.rs    thread HID: koneksi ulang, antrean request, notifikasi DPI, cek baterai
app/src-tauri/src/tray.rs      ikon tray (angka digambar sendiri), tooltip, menu
app/src-tauri/src/main.rs      command untuk UI, autostart, single instance
app/src/                       UI jendela pengaturan (TypeScript tanpa framework)
proto/                         prototipe Python + hidapi (riset Fase 4)
docs/                          catatan RE dan dokumentasi protokol
```

## Keamanan

App ini **hanya** mengirim command yang terbukti di device selama riset (lihat `docs/notes.md`):

- baca: `03` firmware, `30` baterai, `0E` setting, `08` tombol
- tulis: `0F` blok setting (read-modify-write, byte yang tidak dikenal dipertahankan), `22` DPI live,
  `23` polling, `09` tombol

Upload macro (`0D` + commit `10`, format dari Hub resmi) hanya dipakai oleh autoclicker onboard, dan hanya lolos
whitelist kalau bentuk frame-nya persis seperti buatan Hub. Semua frame lain ditolak oleh whitelist di `protocol.rs`.
Firmware update, DFU, pairing, factory reset, 8K mode, dan lighting **tidak pernah** dikirim.

## Disclaimer

Proyek ini tidak resmi dan tidak berafiliasi dengan Press Play atau pembuat chip. Protokolnya hasil reverse
engineering dari software resmi. Walaupun hanya command yang sudah terbukti yang dikirim, risiko tetap ada:
pemakaian sepenuhnya tanggung jawab pengguna. Exe hasil build tidak ditandatangani, jadi Windows SmartScreen bisa
memunculkan peringatan saat pertama dijalankan.
