# Protokol SteelSeries (driver `steelseries`)

Label: **[TERBUKTI]** = tertulis di kode resmi SteelSeries GG. **[PEMBANDING]** = rivalcfg (open source, bukan resmi),
cocok dengan GG. **[DUGAAN]** = belum ada bukti resmi, tidak dipakai untuk command.

Belum ada satu byte pun dikirim ke mouse SteelSeries dari PC ini. Semua pekerjaan statis, 2026-12-15.

## Sumber

| # | Sumber | Isi | Status |
|---|---|---|---|
| S1 | Installer resmi `SteelSeriesGG125.0.0Setup.exe` (dari `steelseries.com/gg/downloads/gg/latest/windows` → `engine.steelseriescdn.com`, 438 336 504 byte, SHA-256 `dab8c301…f1b134c`) | seluruh GG | resmi |
| S2 | S1 → `apps/engine/deviceSpecifications/*.edevice` (489 file) | definisi per perangkat (Lisp): VID/PID, usage page, struct HID byte per byte, konversi nilai | resmi |
| S3 | S1 → `apps/engine/SteelSeriesEngine.exe` (Go 1.24.3, `github.com/steelseries/engine`, SHA-256 `0a01c576…645c81ab`) | pembuka S2 (`pkg/utils/fileencryption.DecryptDeviceFile`) | resmi |
| S4 | S1 → `resources/app.asar` → `/render/*.js` (UI GG, webpack) | tabel Hz ↔ kode polling, rentang DPI per mouse | resmi |
| S5 | `github.com/flozz/rivalcfg` (clone 2026-12-15) | PID, frame Prime (`61 …`, `5D 01..04`), baterai 0x92 | pembanding |

### Cara S1–S4 dibaca (statis, tidak diinstal/dijalankan)

1. S1 adalah installer NSIS dengan kompresi LZMA solid. Blok data di-dekompres dengan `lzma` Python (raw LZMA1),
   nama file diambil dari entri `EW_EXTRACTFILE` / `SetOutPath` di header NSIS. 3 395 file.
2. File `.edevice` berisi blok `-----BEGIN DESCRIPTOR-----` base64 = pesan OpenPGP simetris (paket SKESK v4,
   AES-128, S2K iterated+salted SHA-256, lalu SEIPD). S3 membukanya dengan `golang.org/x/crypto/openpgp`; passphrase-nya
   adalah dua literal string di `fileencryption.DecryptDeviceFile.func1` yang digabung `runtime.concatbyte2`
   (dicari lewat tabel fungsi pclntab Go + LEA rip-relative). Passphrase sengaja tidak dicatat di repo.
   Hasil dekripsi: 489 file teks Lisp, misalnya `(device prime-id (usage-page 0xffc0) ...)`.
3. UI GG (S4): file `.asar` diurai dari header JSON-nya; modul webpack dipetakan lewat tabel
   `"./<device>/configuration": <id>` (contoh `./aerox_3_wireless_gen2/configuration` = modul 25310,
   `./prime/configuration` = 17533 → 74843 → 98871).

Semua unduhan dan hasil ekstraksi sudah dihapus dari scratchpad.

## Transport (Windows) [TERBUKTI S2]

- VID `0x1038`. Interface konfigurasi: top-level collection usage page `0xFFC0`, usage `0x0001` (semua file mouse di
  bawah). Event spontan (tombol DPI, baterai) datang di "sync interface" terpisah (`0xFFC1` / `0xFF00`), tidak dibuka.
- Report ID 0, output report 64 byte data (`(chunk HIDIO 65 payload)` = 1 byte report ID + 64), sisa diisi nol.
- Balasan dibaca sebagai input report di interface yang sama. Struct `incoming` GG selalu diawali `report_id` (0).
- Nilai `uint16` di struct = little-endian (contoh balik: `arctis-9-tx` menukar byte sendiri untuk big-endian; rivalcfg
  juga LE).
- Lewat dongle, command tulis memakai `(write-op op)` = `op | device-identifier-mask`; mask = `0x40` di semua file
  `*_dongle`, `0x00` di file `*_mouse` (kabel).
- Jeda antar command (`time-between-commands`): Prime 10–30 ms (driver memakai 30), Aerox 3 Wireless Gen 2 80 ms.

## Grup 1: Prime kabel (`prime_base.edevice`) — baca + tulis

Mouse: Prime `182E`, Prime+ `182C`, Prime Rainbow Six `182A` (meng-include `prime`), Prime Neo Noir `1856`.

| Command | Frame (setelah report ID 0) | Balasan | Status |
|---|---|---|---|
| baca DPI `read_batch_resolution` | `E1` | `00 count active r1 r2 r3 r4 r5` (r = u16 LE, unit 50 DPI) | TERBUKTI S2 |
| baca polling `read_polling_rate` | `DD` | `00 level` | TERBUKTI S2 |
| tulis DPI `batch_resolution` | `61 count(1..5) active(0..4) r1..r5` (u16 LE, r1 1..0x168, lainnya 0..0x168) | tidak ada | TERBUKTI S2, sama dengan S5 (`61 01 00 02 00` = 100 DPI) |
| tulis polling `polling_rate` | `5D level(1..4)` | tidak ada | TERBUKTI S2, sama dengan S5 |

- DPI = r × 50: `batch_resolution` mengirim `(* 50 r)` ke driver SSE; UI (S4 modul 74843) `resolution_scale_factor=50,
  min_resolution=1, max_resolution=360` → 50..18000 kelipatan 50. [TERBUKTI]
- Level polling → Hz: UI modul 98871 (dipakai `./prime/configuration`): `4 → 125, 3 → 250, 2 → 500, lainnya → 1000`.
  [TERBUKTI S4, sama dengan S5]
- Balasan baca di struct GG tidak menggemakan byte command (beda dengan event sync yang membawa `E1`/`DD` di byte 1).
  Driver memvalidasi isi balasan dengan ketat (count 1..5, active < count, nilai ≤ 0x168, level 1..4), jadi balasan
  yang ternyata menggemakan command ditolak, bukan dibaca salah.
- Mencocokkan balasan (tanpa byte command, tanpa report ID): setiap input report dicek dengan parser-nya; report yang
  bukan jawaban dilewati dan driver terus menunggu sampai batas waktu (600 ms), bukan mengambil report pertama yang
  byte 0-nya 0. Balasan DPI selalu punya stage 1 ≥ 1 di byte 3..5; balasan polling yang diisi nol (`00 level 00 …`)
  tidak pernah. Karena balasan DPI dengan 1..4 stage juga lolos parser polling, baca polling hanya menerima report yang
  **bukan** balasan DPI yang sah. (Kalau balasan polling asli ternyata berisi sampah yang terbaca sebagai DPI, baca
  gagal dan tidak ada yang ditulis: arah gagalnya aman.)
- Sisa balasan lama dibuang tepat sebelum setiap frame dikirim (setelah jeda antar command), dan kalau sebuah baca
  baru berhasil pada percobaan ulang, balasan percobaan sebelumnya ditunggu dan dibuang (≤ 600 ms), supaya balasan `E1`
  yang terlambat tidak dibaca sebagai balasan `DD`.
- Tidak dipakai: `save_to_flash` `59 00`, `fw_version_mouse` `90 00`, tombol `5A`/`DB`, onboard `read_onboard_settings`,
  lampu, OLED, macro.

## Grup 2: Aerox 3 Wireless Gen 2 (`aerox_3_wireless_gen2_shared.edevice`) — baca + tulis + baterai

Kabel `1892` (mask 0x00), dongle `1890` (mask 0x40). Bluetooth tidak didukung.

| Command | Frame | Balasan | Status |
|---|---|---|---|
| baca DPI `read_batch_xy_resolution` | `AD` (tanpa mask) | `00 AD count index [x u16, y u16, lod u8] ×5` | TERBUKTI S2 |
| baca polling `read_polling_rate` | `AB` (tanpa mask) | `00 AB wireless(0..5) wired(2..5)` | TERBUKTI S2 |
| baterai `read_battery_status` | `92` (tanpa mask) | `00 92 status persen` (0xFF = error) | TERBUKTI S2 |
| tulis DPI `batch_xy_resolution` | `2D|mask count(1..5) index(0..4) [x y lod] ×5` | `00 2D|mask err` | TERBUKTI S2 |
| tulis polling `polling_rate` | `2B|mask wireless wired`, lalu tunggu 300 ms | `00 2B|mask err` | TERBUKTI S2 |

- x/y = DPI asli (UI modul 25310: `allowedLevels` 50..26000 kelipatan 50). Driver menampilkan x; stage yang diubah
  ditulis x = y; stage lain dan byte lift-off ditulis ulang persis seperti dibaca. [TERBUKTI S4]
- Kode polling (UI modul 25310): wireless `0 = 4000, 1 = 2000, 2 = 1000, 3 = 500, 4 = 250, 5 = 125 Hz`; wired hanya
  `2..5` (1000..125). Tidak ada 8000 Hz untuk mouse ini. Lewat dongle driver mengubah `wireless` saja, lewat kabel
  `wired` saja; nilai yang lain ditulis ulang seperti dibaca. [TERBUKTI S4]
- Baterai: `send_battery_status` meneruskan `battery_value` sebagai persen dan `battery_status` sebagai `charging`.
  Driver: persen = byte 3, mengisi = byte 2 ≠ 0. Arti persis tiap nilai `battery_status` belum ada di S2 [DUGAAN kecil,
  hanya tampilan].
- Tidak dipakai: `save_to_flash` `11 00`, Bluetooth pairing, firmware, tombol, lampu, akselerasi, angle snapping, dll.

## Grup 3: wireless lama — baterai saja (`aerox_3_wireless_shared`, `aerox_9_wireless_shared`, `prime_wireless_shared`)

| Mouse | Kabel | Dongle |
|---|---|---|
| Aerox 3 Wireless | 183A | 1838 |
| Aerox 3 Wireless Dragon Lore | 187A | 1878 |
| Aerox 5 Wireless (+ Destiny 2, Diablo IV) | 1854, 185E, 1862 | 1852, 185C, 1860 |
| Aerox 9 Wireless (+ WOW) | 185A, 1876 | 1858, 1874 |
| Prime Wireless | 1842 | 1840 |
| Prime Mini Wireless (include `prime_wireless_shared`) | 184A | 1848 |

- Baterai: kirim `92|mask` (`D2` lewat dongle). Balasan `00 92|mask status`; `00 40 ..` = dongle tidak sampai ke mouse
  (diabaikan). `status` bit 7 = mengisi, bit 0..6 = level 2..21 → persen `(level - 1) × 5`
  (`send_battery_status`, komentar GG: "level-raw is between 2 and 21"). [TERBUKTI S2, sama dengan S5]
- DPI/polling grup ini **tidak dipakai**: GG hanya punya perintah tulis (`2D` kode sensor TrueMove Air, `2B` nilai 0..3)
  dan tidak punya perintah baca polling, jadi Wispmouse tidak bisa menampilkan nilai yang sedang aktif.
  (Prime Wireless punya `E1` baca DPI berformat u16, tapi tulisnya kode u8; satuannya belum jelas.)

## Grup 4: lainnya — terdeteksi saja

Semua mouse lain di S2 (PID diambil dari `(device <nama>-id …)`, ID bootloader dan Bluetooth dibuang), misalnya Rival 3
`1824`, Rival 3 Gen 2 `1870`, Rival 5 `183C`, Aerox 3 `1836`, Aerox 5 `1850`, Prime Mini `184D`, Sensei Ten `1832`,
Rival 600/650/710, Kinzu v3, Sensei / Rival Pro `1880/1882`. Daftar lengkap: `DETECT_IDS` di `driver/steelseries.rs`.
Tidak ada command yang dikirim. Penyebab: tiap generasi punya struct sendiri dan banyak yang tidak punya perintah baca:

| Generasi | Tulis DPI | Baca DPI | Baca polling |
|---|---|---|---|
| Aerox 3 / Prime Mini kabel | `2D` kode TrueMove Core | tidak ada (hanya event sync `AD`) | `AB` |
| Rival 3 | `0B 00` (`set_all_resolution`, kode u8) | `1B 00` | `04 00` (polling tulis juga `04 00 …`; report 33 byte) |
| Rival 3 Wireless | `write-op 0x20` (`batch_cpi_op`) | `read-op 0x20` (u16) | `read-op 0x17` |
| Rival 3 Gen 2 | `34` (`batch_xy_resolution`) | tidak ada | `read-op 0x2B` |
| Rival 3 Wireless Gen 2 | `2C` | `AC` | `read-op 0x17` |
| Rival 100/300/310/500/600/700, Sensei lama | `resolution_1/2` | tidak ada | tidak ada |

(`read-op` / `write-op` = op dengan mask baca/tulis per file; nilainya harus dibaca per mouse sebelum dipakai.)

Kandidat berikutnya (bukti sudah ada di S2, tinggal ditulis): Rival 3 (`1B`/`04`), Rival 3 Wireless, Rival 3 Wireless
Gen 2 (`AC`), Sensei/Rival Pro (`read_batch_xy_resolution`, `read_batch_polling_and_report_rate`).

## State yang basi (tombol DPI di mouse)

Tombol DPI mengganti stage di mouse dan event-nya datang lewat sync interface (`0xFFC1`), yang tidak dibuka. Jadi
`State.settings` bisa basi.

- Perubahan satu field (stage / polling dari tray, battery saver: `Cmd::SetStage` / `Cmd::SetRate`) dimulai dari
  `fresh_settings`: Prime dan Aerox 3 Wireless Gen 2 membaca mouse saat itu juga (frame baca yang sama: Prime `E1`/`DD`,
  Gen 2 `AD`/`AB`), menaruh hasilnya di State bila beda, lalu worker mengubah satu field itu saja. Jadi stage yang
  dipilih lewat tombol DPI tidak ditulis balik. Baca gagal = `None`, worker memakai State (bisa basi; diterima).
  Model battery-only dan detect-only mengembalikan `None` tanpa mengirim apa pun.
- Semua apply lain (Apply di jendela, preset / ApplyAll, undo, profil per-app dan pemulihannya, reset ke default)
  mengirim target LENGKAP, dan target itu ditulis apa adanya. Tidak ada lagi penggabungan dengan snapshot State lama
  (`merge` dihapus: target lengkap jadi hanya sebagian ditulis, dan refresh di latar bisa membuat snapshot lebih baru
  dari permintaan).
- Setiap apply tetap membaca mouse dulu (`cur`) di apply yang sama, lalu hanya menulis field yang berbeda dari bacaan
  itu (`plan_prime` / `plan_gen2`). Read-back dibandingkan dengan permintaan yang sudah divalidasi
  (`read_back_ok`: jumlah stage, stage aktif, polling, DPI tiap stage yang dipakai).
- Baca ulang berkala tetap ada, paling sering tiap 30 s: Gen 2 lewat `refresh_model` (detak baterai worker, hanya
  setelah baterai terbaca); Prime tidak punya baterai, jadi `read_battery`-nya menjalankan baca ulang itu lalu tetap
  mengembalikan "tidak ada baterai". Baca gagal tidak mengubah apa-apa.
- Akibat yang diterima: stage yang diganti lewat tombol DPI baru masuk State pada baca ulang berikutnya (atau saat
  `fresh_settings` / apply berikutnya). `watch.rs` (`on_state`) menampilkan popup "Stage N" setiap kali
  `State.settings.active_stage` berubah, jadi popup itu bisa baru muncul hingga 30 s (interval baca ulang) setelah
  tombol ditekan.

## Yang sengaja tidak pernah dikirim

`save_to_flash` (Prime `59`, lainnya `11`): menulis flash onboard. Tanpa ini perubahan berlaku sampai mouse mati /
dicabut, sama seperti GG men-deploy tanpa "save" (`standard_post_deploy save-to-flash = 0`). Juga tidak: firmware
(`fw_update`, `SSFWFIZZ`, bootloader PID), pairing/Bluetooth, reset, tombol, macro, lampu, OLED, 8000 Hz.

## Official app

GG menjalankan `SteelSeriesEngine.exe`, yang memegang interface HID mouse. Selama proses itu jalan Wispmouse menjauh
(`official_exe`), supaya frame tidak bertabrakan.
