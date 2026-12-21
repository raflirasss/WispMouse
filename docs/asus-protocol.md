# Protokol ASUS ROG / TUF (driver `asus`)

Label: **[TERBUKTI-HW]** = OpenMouse mengirimnya ke mouse asli dan membacanya kembali (`verified: true` atau catatan
hardware). **[KODE]** = ada di codec + test OpenMouse, belum diuji di hardware. **[DITINGGAL]** = sengaja tidak dibuat.

Belum ada satu byte pun dikirim ke mouse ASUS dari PC ini. Semua frame berasal dari OpenMouse (port statis); test
memakai mouse simulasi (`tests::Sim`, meniru `FakeAsusMouse` OpenMouse).

## Sumber

| # | Sumber | Isi |
|---|---|---|
| S1 | OpenMouse `mouse-protocol` (AGPL-3.0) @7f0c253, `src/asus/index.ts` | codec: frame baca/tulis, decoder balasan |
| S2 | idem `src/asus/devices.ts` | tabel per PID (stage, DPI, step, fitur, `verified`) |
| S3 | idem `src/asus/omni.ts` | receiver ROG Omni 0B05:1ACE: pair list, firmware |
| S4 | idem `src/drivers/asus/hid.ts` + `hid.test.ts` | urutan kirim/simpan/baca-balik, retry `FF AA`, vektor byte |
| S5 | idem `docs/asus-harpe-ace-mini.md` | catatan hardware Harpe Ace Mini (kabel + Omni) |
| S6 | idem `docs/asus-gladius-ii-testing.md` | catatan hardware Gladius II P502 (berkas terpotong di commit ini, hanya transport) |

Lisensi: berkas `driver/asus.rs` diawali baris "Ported from OpenMouse ... (AGPL-3.0) @7f0c253". S1 sendiri memuat layout
blok setting (indeks/offset field mengikuti jumlah stage) dari libratbag (`src/asus.c`, `src/driver-asus.c`):

> Copyright (C) 2021 Kyoken, kyoken@kyoken.ninja
>
> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated
> documentation files (the "Software"), to deal in the Software without restriction, including without limitation the
> rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit
> persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice (including the next paragraph) shall be included in all copies
> or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
> WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
> COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
> OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

OpenMouse tidak punya capture ASUS di `captures/` (dicek: tidak ada folder `asus-*`). Bukti hardware hanya S5/S6 dan
komentar `verified` di S2.

## Transport

| Jalur | Usage page | Report ID | Data | Isi |
|---|---|---|---|---|
| Mouse kabel / PID sendiri | `0xFF01`, usage 1 | 0 | 64 byte | semua command di bawah |
| Receiver Omni `1ACE` sendiri | `0xFF02`, usage 1 | 1 | 63 byte | pair list `A0 00 00 00`, firmware `A1 01 00 00` |
| Mouse lewat Omni | lihat catatan | dari pair list (mouse = 3) | 63 byte | command mouse yang sama |

- Request = command + nol sampai panjang report. Balasan datang sebagai input report di report ID yang sama dan
  meng-echo 3 byte pertama request (2 byte untuk `12 03`, `12 06`, `12 07`, `50 03`, `51 35 ff`, `A0`, `A1`).
- `FF AA` = mouse tidur / di luar jangkauan / menolak. Frame pertama setelah idle sering tetap dijalankan, jadi dikirim
  sekali lagi setelah 40 ms; `FF AA` kedua = ditolak. [TERBUKTI-HW S5]
- Tunggu balasan 1000 ms (`RESPONSE_TIMEOUT_MS`).
- **Omni, collection mouse:** S5 menulis paired mouse ada di `0xFF02`; receiver simulasi di `hid.test.ts` menaruh report 3
  di collection `0xFF01`. WebHID menyembunyikan beda ini (satu device = satu interface). Di Windows tiap top-level
  collection punya path sendiri, jadi driver mencoba collection `0xFF02` lalu `0xFF01` dengan baca `12 00` (read-only); yang
  menjawab dipakai. Report ID yang bukan milik collection ditolak Windows, tidak sampai ke device.

## Command

`s` = jumlah stage DPI model (2 atau 4). Field setelah tabel DPI: rate `s+0`, debounce `s+1`, snapping `s+2`.

| Command | Frame | Balasan / arti | Status |
|---|---|---|---|
| baca profil | `12 00` | byte 10 profil (0-based), 11 stage aktif (1-based), 14..16 firmware BCD (patch, minor, major; hanya Mini) | TERBUKTI-HW (Gladius II, Mini) |
| baca blok setting | `12 04 00` | DPI u16 LE di `4+2i` (`(v+1)*step`), lalu rate/debounce/snap tiap 2 byte mulai `4+2s`; Mini: angle i16 di `4+2s+6` | TERBUKTI-HW |
| baca DPI X/Y | `12 04 02` | X di `4+4i`, Y di `6+4i` (model `xy`) | TERBUKTI-HW (Mini) |
| baca warna stage | `12 04 03` | RGB di `4+3i` (model `colors`) | KODE; dikirim balik apa adanya |
| baca lift-off | `12 06` | byte 7: 0 rendah, 1 tinggi | TERBUKTI-HW |
| baca baterai / daya | `12 07` | 4 persen (0 = tidur, tanpa level), 5 kode tidur, 6 peringatan %, 7-8 mV, 9 charging, 10 jenis baterai, 11 efek penuh | TERBUKTI-HW (Mini) |
| DPI stage | `51 31 <i> 00 <dpi/step-1 LE16> [r g b]` | warna stage ikut di model `colors` | TERBUKTI-HW |
| stage aktif | `51 31 09 00 <i+1>` | | TERBUKTI-HW |
| polling | `51 31 <s> 00 <idx>` | idx 0..3 = 125/250/500/1000 Hz | TERBUKTI-HW |
| debounce | `51 31 <s+1> 00 <ms/4-1>` | 12..32 ms tiap 4; baca: raw 2..7 | TERBUKTI-HW (Gladius II) |
| angle snapping | `51 31 <s+2> 00 <0/1>` | | TERBUKTI-HW |
| angle tuning | `51 31 0b 00 <i16 LE>` | -20..20°, selector tetap `0b` | TERBUKTI-HW (Mini) |
| lift-off | `51 35 ff 00 ff <0/1>` | juga me-reset kalibrasi permukaan (sama seperti Gear Link) | TERBUKTI-HW |
| halaman daya | `51 37 00 00 <tidur> 00 <peringatan> <jenis> <efek>` | tidur 0..4 = 1/2/3/5/10 mnt, `ff` = tidak pernah; peringatan 0/10..50 | TERBUKTI-HW (Mini) |
| ganti profil | `50 02 <idx>` | | TERBUKTI-HW (Mini) |
| simpan | `50 03` | OpenMouse mengirimnya setelah setiap tulis; tanpa ini nilai "live but not stored" (hidup sampai mouse mati). Wispmouse mengirimnya HANYA dari tombol "Simpan permanen di mouse" | TERBUKTI-HW |

Alur tulis (S4 tanpa simpan): baca semua → tulis satu nilai (live) → baca semua lagi. Nilai lain dari yang diminta →
nilai lama ditulis balik (tanpa `50 03`, rollback tidak menambah tulis ke flash), lalu Err; langkah berikutnya tidak ditulis. Frame balik (nilai lama) juga harus lolos
whitelist, kalau tidak nilai baru tidak ditulis sama sekali. Jenis baterai tidak dibandingkan saat baca-balik halaman daya
(mouse bisa menjawab 0 untuk baterai isi ulang, S5) dan selalu ditulis balik seperti terbaca, begitu juga efek penuh.

## Model dan caps

| caps id | Model | PID (0B05:) | Stage | DPI | Debounce | Lift-off | Baterai | Profil | Lain | verified |
|---|---|---|---|---|---|---|---|---|---|---|
| `asus-gladius2` | ROG Gladius II | 1845 | 2 | 100–12000 /100 | 12–32 | ya | – | 3 | | **ya** |
| `asus-tuf-m5` | TUF Gaming M5 | 1898 | 2 | 100–6200 /100 | 12–32 | – | – | 3 | | tidak |
| `asus-tuf-m3` | TUF Gaming M3 | 1910 | 4 | 100–7000 /100 | 12–32 | – | – | 1 (tanpa ganti profil) | | tidak |
| `asus-strix-impact3` | ROG Strix Impact III | 1A88 | 4 | 100–12000 /50 | – | – | – | 3 | | tidak |
| `asus-harpe-ace` | ROG Harpe Ace Aim Lab Edition; ROG Gladius III Wireless AimPoint | 1A92, 1A94 (wireless); 1A70, 1A72 (wireless); Omni 1ACE | 4 | 50–36000 /50 | 12–32 | ya | ya | 5 | DPI X/Y, warna stage | tidak |
| `asus-harpe-ace-mini` | ROG Harpe Ace Mini (P716) | 1B63 (kabel), 1B65 (wireless); Omni 1ACE | 4 | 50–42000 /50 | – | ya | ya | 5 | angle tuning, tidur, peringatan baterai, firmware | **ya** |

- Polling semua model: 125/250/500/1000 Hz. Nilai di mouse di luar itu (2000+ dari booster) tampil sebagai `rate_idx` 0
  dan dibiarkan.
- Extras: `lod` (0 Rendah, 1 Tinggi), `angle_snap` (toggle), Mini: `angle_tune` (slider, dibatasi ±20), `sleep` (1, 2, 3,
  5, 10 mnt, 0 = tidak pernah), `low_battery` (0, 10..50 %). Nilai di luar daftar tidak ditampilkan dan tidak ditulis.
- `official_app` / `official_exe`: None. OpenMouse menyebut Armoury Crate dan Gear Link, tetapi tidak nama prosesnya.
- Simpan: apply, ganti profil, dan rollback hanya live. `50 03` keluar sekali dari `save_to_mouse` (tombol "Simpan permanen di mouse", `save_permanent: true`): baca ulang mouse, tolak bila beda dengan State, cadangan ke `mouse-backup`, lalu `50 03`. `exchange` menolak `50 03` di luar itu (test `save_only_from_the_button`). Pengecualian "tanpa `50 03` tidak ada state live" tidak berlaku: catatan hardware Mini menyebut nilai tetap live tapi tidak tersimpan.
- `family()` kosong (lihat bawah).

### Harpe Ace Mini

Kabel `1B63` dan `1B65` (dibuka langsung bila PID itu muncul dengan collection `0xFF01`) memakai frame di atas. Lewat
receiver ROG Omni, driver membaca pair list `A0 00 00 00` di report 1 (`0xFF02`): slot dengan PID `1B65` di report 3 =
Mini, lalu semua command mouse lewat report 3 (63 byte). Firmware receiver (`A1 01`, byte 4..6) tampil di
`Firmware.receiver`. Debounce tidak ada di model ini (Gear Link tidak punya kontrol maupun baca untuknya, S5).

### Receiver ROG Omni (0B05:1ACE)

Dipakai bersama keyboard ASUS (Azoth, Strix Scope II, Falchion). Driver Harpe Ace dan Harpe Ace Mini sama-sama
mencantumkan `1ACE` (muncul sebagai SHARED), dan masing-masing hanya mengambilnya kalau pair list memuat mouse-nya sendiri
di report 3. Receiver tanpa mouse kita: dilepas, `Connect::Absent`, dan baru ditanya lagi setelah 60 detik atau bila
daftar PID 0B05 yang tercolok berubah. Ke receiver hanya dikirim dua baca itu (`omni_allowed`).

## Family (`family()`)

Kosong, sengaja. VID `0B05` dipakai juga oleh keyboard, motherboard, headset ASUS, dan keyboard ROG lewat Omni memakai
keluarga command yang sama (`12`/`50`/`51`). Tidak ada baca read-only yang menyebut jumlah stage DPI atau step DPI, padahal
keduanya menentukan letak field rate/debounce/snap dan skala DPI: model tak dikenal dengan step 50 vs 100 akan lolos
baca-balik dengan DPI dua kali lipat yang salah, dan field polling model 2-stage = stage DPI ke-3 di model 4-stage.
OpenMouse sendiri juga hanya mengklaim PID di tabelnya (`AsusHidClient.isSupported`). Jadi tidak ada identify yang aman.

## Whitelist

`Model::allowed` menerima hanya: baca milik model itu (`12 00`, `12 04 00`, `12 04 02/03` bila xy/warna, `12 06` bila
lift-off, `12 07` bila baterai), `50 03`, dan frame yang persis sama dengan keluaran builder dari nilai dalam rentang model
(DPI di rentang/step, stage ada, rate 0..3, debounce hanya model debounce, snap 0/1, angle ±20 hanya Mini, lift-off 0/1,
halaman daya hanya Mini dengan kode di daftar Gear Link, profil < jumlah profil bila > 1). `omni_allowed` hanya
`A0 00 00 00` dan `A1 01 00 00`. Test `whitelist_refuses_forbidden_frames` dan `factory_reset_never_reaches_the_mouse`.

## Ditinggal [DITINGGAL]

| Fitur | Alasan |
|---|---|
| Factory reset / "reset all profiles" (`50 04`, `51 36 00 00 01`) | dilarang; tidak ada builder, whitelist menolak (ada test) |
| Pairing mode, unpair, reboot receiver (`A2 00`, `A2 01`, `B0 00 "reset"`) | dilarang (pairing / receiver) |
| Kalibrasi permukaan (`51 35 01 00 ff`) | hanya [captured], hasilnya tidak bisa dibaca |
| Remap tombol (`51 21`) | tidak ada command baca (S5: "write-only") |
| Lampu (`51 28`, `51 42` sync) | model zona/efek ASUS tidak cocok dengan lampu DPI Wispmouse; sync tidak bisa dibaca |
| Warna lampu stage DPI sebagai lampu | hanya ikut dikirim balik saat DPI ditulis; tidak ditawarkan sebagai kontrol |
| Polling 2000/4000/8000 Hz, baca booster `7D 20 02` | butuh receiver ROG 8K + booster, tidak pernah diuji OpenMouse; 8000 dilarang |
| Debounce Mini (`51 31 05`) | tidak ada di Gear Link, tidak ada baca |
| Serial `12 12 02` | tidak perlu |
| ROG Gladius II Core (`18DD`) | S2: "no public DPI data", stage/step/max ditebak dari TUF M5 |
| Mouse tak dikenal lewat Omni, keyboard di Omni | hanya PID tabel di report mouse 3 |
| Makro, kombinasi modifier | dijalankan software di PC (Companion), bukan di mouse (S5) |
