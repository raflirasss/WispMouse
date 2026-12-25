# Protokol SteelSeries (driver `steelseries`)

Label: **[TERBUKTI]** = tertulis di kode resmi SteelSeries GG. **[PEMBANDING]** = rivalcfg (open source, bukan resmi),
cocok dengan GG. **[DUGAAN]** = belum ada bukti resmi, tidak dipakai untuk command.

Belum ada satu byte pun dikirim ke mouse SteelSeries dari PC ini. Semua pekerjaan statis: DPI, polling, baterai
2026-12-15; tombol, lift-off, lampu, dan setting lain 2026-12-16 (installer yang sama, SHA-256 sama).

## Sumber

| # | Sumber | Isi | Status |
|---|---|---|---|
| S1 | Installer resmi `SteelSeriesGG125.0.0Setup.exe` (dari `steelseries.com/gg/downloads/gg/latest/windows` → `engine.steelseriescdn.com`, 438 336 504 byte, SHA-256 `dab8c301…f1b134c`) | seluruh GG | resmi |
| S2 | S1 → `apps/engine/deviceSpecifications/*.edevice` (489 file) | definisi per perangkat (Lisp): VID/PID, usage page, struct HID byte per byte, konversi nilai | resmi |
| S3 | S1 → `apps/engine/SteelSeriesEngine.exe` (Go 1.24.3, `github.com/steelseries/engine`, SHA-256 `0a01c576…645c81ab`) | pembuka S2 (`pkg/utils/fileencryption.DecryptDeviceFile`) | resmi |
| S4 | S1 → `resources/app.asar` → `/render/*.js` (UI GG, webpack) | tabel Hz ↔ kode polling, rentang DPI per mouse | resmi |
| S5 | `github.com/flozz/rivalcfg` (clone 2026-12-15) | PID, frame Prime (`61 …`, `5D 01..04`), baterai 0x92 | pembanding |
| S6 | Installer resmi `SteelSeriesGG126.0.0Setup.exe` (2026-12-25, SHA-256 `45c4291c…40182d`, tanda tangan GN Hearing A/S): `rival-700.edevice`, `rival_710.edevice`, `common_lighting`, `fancy_lighting_engine`, UI, dan firmware resmi 0.114 kedua mouse | Rival 700 / 710 | resmi |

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
  bawah). Event spontan (tombol DPI, baterai) datang di "sync interface" terpisah (`0xFFC1` / `0xFF00`). Interface itu
  dibuka hanya untuk didengar (lihat "State yang basi"); tidak ada yang dikirim ke sana.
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
- Tidak dipakai: `save_to_flash` `59 00`, `fw_version_mouse` `90 00`, onboard `read_onboard_settings`, wheel `5C`,
  macro `5E`/`DE`, warna/efek lampu `60`/`62`/`11`, `lighting_enable` `6C`/`EC`, gambar OLED `64`.

### Tombol Prime [TERBUKTI S2, posisi balasan: lihat catatan]

| Command | Frame | Balasan |
|---|---|---|
| baca `read_button_mappings` | feature report 643 byte: `DB` | feature report: `00 record×6` |
| tulis (`write_button_mappings`) | `5B record×5 30 00 00 00 00` | tidak ada |

- Record = `function key1 key2 key3 key4` (lihat "Record tombol"). Record ke-6 = tombol DPI di bawah mouse; GG selalu
  menulisnya sebagai CPI (`30`), jadi tidak bisa diubah dan whitelist menolak isi lain.
- Catatan: struct balasan GG untuk `DB` tidak menyebut posisi byte. Baca feature lain di Prime (`83`) melewati 1 byte
  report ID lalu langsung data, jadi driver hanya menerima tabel di posisi itu, dan hanya kalau ke-6 record memakai
  function yang dikenal dan record ke-6 persis `30 00 00 00 00`. Kalau tidak cocok, tombol tampil tidak terbaca dan tidak
  ada yang bisa ditulis. **Perlu dites di mouse asli.**
- Wheel: hanya ada tulis (`5C`), tidak ada baca, jadi tidak dibuat.

### Setting lain Prime [TERBUKTI S2]

| Setting (key) | Model | Baca → balasan | Tulis | Nilai |
|---|---|---|---|---|
| Kecerahan lampu (`light`) | semua Prime | `DF` → `00 level u16` | `5F level u16` | 0..256 (ditawarkan 0/64/128/192/256) |
| Lift-off kustom (`lod_custom`) | Prime+ | `EB` → `00 x` | `6B x` | 0/1 |
| Lift-off distance (`lod`) | Prime+ | `E3` → `00 x` | `63 x` | 0..7 (GG: Low .. High) |
| Kecerahan layar OLED (`oled`) | Prime+ | `E7` → `00 x` | `67 x` | 0..100 |

Di GG slider lift-off mati selama "lift-off kustom" mati. Balasan Prime tidak menyebut command-nya, jadi sisa byte
setelah nilai harus nol; kalau satu baca gagal, sisa balasan dibuang dulu (600 ms) sebelum baca berikutnya.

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
- Byte `lod` tiap stage: `0` = 1 mm, `1` = 2 mm (modul 25310 `lift_off_distance_in_mm: 0===x?1:2`). Driver menampilkan satu
  nilai kalau semua stage yang dipakai sama, dan menulis nilai baru ke semua stage itu. Kalau berbeda tiap stage:
  tampil "?" dan dibiarkan.
- 4000 Hz: UI GG mematikan pilihan ini selama mode stabilitas wireless (`95` → `00 95 redundancy smoothing`) menyala.
  Driver membaca `95` dulu dan menolak kalau redundancy ≠ 0. `15` (tulis) tidak dibuat: setting radio.
- Tidak dipakai: `save_to_flash` `11 00`, `restore_factory_default` `91 05`, Bluetooth `3F`, pairing `3A`/`3B`, firmware,
  serial `B0`, stabilitas wireless `15`, warna lampu langsung `21`/`22`.

### Tombol Gen 2 [TERBUKTI S2, S4]

Baca `AA` (tanpa mask) → `00 AA record×8`; tulis `2A|mask record×8` → `00 2A|mask err`. Urutan: tombol 1..6, scroll atas,
scroll bawah (bawaan function `01 02 03 04 05 30 31 32`). Definisi menyebut macro `71` "not supported on this device".

### Setting lain Gen 2 [TERBUKTI S2, rentang S4 modul 25310]

Baca tanpa mask, tulis dengan mask. Satu command memuat beberapa field: driver membaca, mengganti field yang diubah saja,
menulis, lalu membaca balik. Field di luar rentang GG = tampil "?" dan command-nya tidak ditulis.

| Command | Baca → balasan | Tulis | Setting (key) |
|---|---|---|---|
| `lighting_settings` | `A3 00` → `00 A3 b idle smart 00 dim u32` | `23\|mask` + 8 byte yang sama | `light` 0..15 (idle = ceil(b/2), seperti GG), `light_smart` 0/1, `light_dim` 0..20 menit per 30 dtk (ms, 0 = mati) |
| `high_efficiency_mode` | `A8` → `00 A8 mode rate timeout u32 auto limit` | `28\|mask` + 8 byte, tunggu 400 ms | `low_power` 0/1, `low_power_rate` 3/4/5 = 500/250/125 Hz, `sleep` 1..20 menit (ms), `low_power_auto` mati / 5..20 % |
| `scroll_jump` | `96` → `00 96 on ms u16` | `16\|mask on ms` | `scroll_jump` mati / 100..1500 ms per 100 |
| `angle_snapping` | `97 02` → `00 97 02 level u8` | `17\|mask 02 level u32 03 00 00 00` | `angle_snap` 0..10 |
| `mouse_rotation` | `97 00` → `00 97 00 on derajat f32` | `17\|mask 00 on f32` | `angle_tune` −30..+30°, 0 = mati (GG menerima −180..180) |
| `acceleration` | `97 01` → `00 97 01 on [speed u16, ×100 u16]×10` | `17\|mask 01 on` + 10 pasang | `accel` 0/1; kurva dibiarkan seperti di mouse, menyalakan ditolak kalau ada pengali 0 |

Beberapa tooltip GG untuk fitur ini menulis "GG needs to be running": GG juga mengirimnya ke driver Windows-nya sendiri
(`api-write SSE`), di samping frame HID di atas. Efek frame HID saja perlu dicek di mouse asli.

## Jumlah stage DPI (Prime dan Gen 2) [TERBUKTI S2, S4]

`count` 1..5 bisa diubah (`stages_editable`), frame-nya sama dengan tulis DPI. Stage yang baru dipakai tanpa nilai memakai DPI
yang masih tersimpan di mouse, atau DPI stage terakhir kalau isinya tidak sah. Di Gen 2 lift-off-nya ikut stage terakhir.

## Record tombol (`key_mapping`, sama untuk Prime dan Gen 2) [TERBUKTI S2, S4]

`function u8, key_codes[4]`:

| function | Arti | key_codes |
|---|---|---|
| `00` | nonaktif | nol |
| `01..05` | klik kiri, kanan, tengah, tombol 4 (back), tombol 5 (forward) | diabaikan (GG membiarkan sisa lama) |
| `30` | ganti stage DPI | diabaikan |
| `31` / `32` | scroll atas / bawah | diabaikan |
| `51` | keyboard | maksimal 3 modifier (`E0..E7`) lalu 1 tombol, sisanya nol |
| `61` | media | `E2` mute, `B5` next, `CD` play/pause, `B6` prev, `E9` vol+, `EA` vol−, lalu nol |
| `06..08`, `33`/`34` (tilt), `62` (META), `71` (macro, Prime) | dikenal GG, tidak ditawarkan untuk mouse ini | tampil "Kustom", dibiarkan |

Sumber S4: modul 96747 (`sixButtonActions`), 76273 (media), 29262/86737 (keyboard, `NewerMaxKeyActionModifiers=3`), 25594
(urutan tombol). Slot yang tidak diubah ditulis ulang byte per byte seperti dibaca. Sebelum tulisan pertama ke tombol atau
setting lain, isi mouse disimpan ke `mouse-backup`; kalau baca balik tidak cocok, isi lama ditulis kembali.

## Macro: tidak dibuat

- Gen 2: definisinya menyatakan tidak didukung.
- Prime: data 1280 byte (`5E` tulis, `DE` baca), tapi formatnya dibuat di dalam engine (`convert-onboard-macro-bindings`,
  fungsi Go) dan `read_macro_data` di definisi Prime memakai `read-macro-data-chunk-specifiers` yang tidak pernah
  didefinisikan untuk Prime. Baca tidak terbukti, jadi tidak ada cadangan dan baca balik yang bisa dipercaya.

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
Rival 600/650, Kinzu v3, Sensei / Rival Pro `1880/1882`. Daftar lengkap: `DETECT_IDS` di `driver/steelseries.rs`.
Tidak ada command yang dikirim. Penyebab: tiap generasi punya struct sendiri dan banyak yang tidak punya perintah baca:

| Generasi | Tulis DPI | Baca DPI | Baca polling |
|---|---|---|---|
| Aerox 3 / Prime Mini kabel | `2D` kode TrueMove Core | tidak ada (hanya event sync `AD`) | `AB` |
| Rival 3 | `0B 00` (`set_all_resolution`, kode u8) | `1B 00` | `04 00` (polling tulis juga `04 00 …`; report 33 byte) |
| Rival 3 Wireless | `write-op 0x20` (`batch_cpi_op`) | `read-op 0x20` (u16) | `read-op 0x17` |
| Rival 3 Gen 2 | `34` (`batch_xy_resolution`) | tidak ada | `read-op 0x2B` |
| Rival 3 Wireless Gen 2 | `2C` | `AC` | `read-op 0x17` |
| Rival 100/300/310/500/600, Sensei lama | `resolution_1/2` | tidak ada | tidak ada |

(`read-op` / `write-op` = op dengan mask baca/tulis per file; nilainya harus dibaca per mouse sebelum dipakai.)

Kandidat berikutnya (bukti sudah ada di S2, tinggal ditulis): Rival 3 (`1B`/`04`), Rival 3 Wireless, Rival 3 Wireless
Gen 2 (`AC`), Sensei/Rival Pro. Yang terakhir paling lengkap: `sensei_rival_pro_shared` punya perintah baca untuk DPI,
polling, tombol, sleep, click response, akselerasi, scroll jump, motion sync, hemat daya, dan indikator LED.

## Grup 5: Rival 700 / 710 (`driver/steelseries_rival700.rs`) [TERBUKTI S6]

Belum pernah dicoba di mouse asli. `1038:1700` dan `1038:1730`, hanya kabel. `rival_710.edevice` memakai isi
`rival-700.edevice`, dan firmware 0.114 keduanya hanya beda PID. Bootloader (`1701`, `1731`) tidak pernah dibuka.

**Transport:** interface 0, page `0xFFC0` usage 1, tanpa report ID: output 32 byte, input 32, feature 578. Frame =
`cmd selector …`; selector 0 = yang sedang dipakai mouse, 1 = salinan edit. **Balasan tidak menyebut perintahnya**, dan
sisa byte-nya bekas balasan sebelumnya: satu permintaan pada satu waktu, antrean dikosongkan dulu, isi harus masuk akal.

| Perintah (output) | Isi |
|---|---|
| `14 sel` → `level`; `04 0 level` | polling: 1/2/3/4 = 1000/500/250/125 Hz |
| `13 sel level sensor` → `res dcpi`; `03 0 level res dcpi sensor` | DPI level 1/2. DPI = 100 + 100 × res (res 0..119), dikali 2 kalau dcpi = `AA`. Yang dipakai: 100..12000 (kelipatan 100), 12200..16000 (kelipatan 200) |
| `60 00` → sensor | `42` = PMW3360 (kedua mouse ini). Mouse menyimpan DPI per jenis sensor; `33` dan `3D` ditolak karena skalanya lain |
| `16 00` → level aktif; `06 00 level` | **Tulisnya hanya dari firmware**: GG tidak pernah mengirim `06`. Sesudahnya DPI level itu ditulis ulang |
| `10 00` → minor, major | versi firmware |
| `34 sel` / `33 0` + 2 × 5 byte | scroll atas, scroll bawah |
| `93 sel` / `92 0` + 7 × `[00 fungsi 00 00]` | getaran per tombol: 0, 1, 4, 7, 10, 12, 15, 24, 27, 47, 53 |
| `90 00 FF FF` | semua tombol memicu lampu reaktif |
| `08 00` | mainkan lampu dari awal; GG mengirimnya setelah tiap perubahan |
| `09 00` | simpan yang sedang dipakai ke flash, selalu ke profil 1; tanpa balasan, kira-kira 1 detik |
| `72 n` | muat profil tersimpan n (0..4) ke salinan edit; GG melakukannya untuk kelimanya tiap start. Yang dipakai mouse tidak berubah |
| `71 n` | tulis salinan edit ke profil tersimpan n (GG: 1..4); tanpa balasan, kira-kira 1 detik |
| `70 n` | mouse pindah ke profil tersimpan n. **Hanya dari firmware**, GG tidak pernah mengirimnya; fungsinya sama dengan menu di mouse. Diabaikan selama simpan berjalan |
| `74 sel` → 24 byte | nama profil. `73` (tulis nama) tidak dipakai |

| Perintah (feature) | Isi |
|---|---|
| `32 sel` / `31 0` + 7 × 5 byte | kiri, kanan, tengah, belakang, depan, samping ke-3 (bawaan 6), DPI (`30`) |
| `15 sel zona` / `05 0 zona` + 161 byte | lampu, zona 0 logo, 1 roda |
| `81 sel i` / `80 0 i` + 512 byte | memori macro, 10 potong = 5120 byte |
| `54 sel` / `51 sel` + 576 byte | gambar layar 128 × 36: baris demi baris, 8 titik per byte, paling kiri = bit tertinggi, 1 = menyala. Langsung tampil |

- **Report dari mouse sendiri:** `AA 55 F0 level` = tombol DPI, `AA 55 FF …`. Keduanya bukan balasan.
- **Lampu:** 10 byte elemen (RGB awal, RGB reaksi, waktu reaksi u16, nomor efek, mode) + 151 byte efek. Mode 0 efek,
  1 menyala, 8 reaktif. Efek = 16 bagian `[dR dG dB 0 ticks_lo ticks_hi berikutnya 0]`, delta = 16 × selisih / ticks
  dipotong ke arah nol; lalu warna awal × 16 (3 × u16), `FF 00`, titik tengah, skala, jumlah bagian, total ticks, arah.
  1 tick = 10 ms, satu putaran 33..3000. Napas = tiap warna turun ke hitam lalu naik.
  Efek yang tidak dipakai tetap tersimpan, jadi gradien buatan GG kembali saat "Pelangi" dipilih lagi.
- **Macro:** kepala `77 jenis len_lo len_hi 01 ulang 0F 00` (len = jumlah event), event 4 byte: tombol mouse
  `00 mask 00 tekan`, keyboard `02 kode 01 tekan`, jeda `04 00 lo hi` (ms). Jenis 1 sekali, 2 beberapa kali, 3 selama
  ditahan, 4 nyala/mati. Tombolnya `71 00 00 off_lo off_hi`, off = byte / 4. GG menolak kalau semuanya ≥ 5120 byte.
  Macro buatan GG di tombol lain tidak diubah; hanya letaknya yang bisa pindah.
- **Profil:** 5 profil di flash, tiap profil punya setting, tombol, lampu, getaran, macro, gambar, dan nama sendiri;
  level DPI yang aktif bukan bagian profil. Tidak ada perintah yang memberi tahu profil mana yang dipakai. Driver
  mencarinya lewat nama (nama ikut termuat bersama profil, bawaannya "Config 1".."Config 5"), dan lewat isinya kalau ada
  nama yang sama (`Rival700::locate`). Tetap tidak ketahuan = jendela menampilkan "?", dan simpan masuk ke profil 1.
  Setelah mouse dicabut, yang dipakai kembali ke profil yang dipilih di menu mouse.
- **Simpan permanen:** ke profil yang sedang dipakai. Profil 1: `09 00`. Profil 2..5 seperti GG: `72 n`, isi salinan edit
  dengan yang beda (selector 1, namanya tetap), baca ulang salinannya, `71 n`, tunggu 1 detik. Lalu `72 n` dan dibandingkan,
  termasuk gambarnya. Isi lama profil itu dicadangkan dulu.
- **Tidak bisa dibuat:** akselerasi dan angle snapping. GG menjalankannya di driver Windows milik SteelSeries. Firmware
  hanya menulis register sensor `0F 1B 63 2E 3B 50 39 20 24 10 3A 13`; register angle snap PMW3360 (`42`) tidak pernah disentuh,
  jadi tidak ada perintah USB yang bisa menyalakannya.
- **Tidak dibuat:** `50` (hanya menampilkan gambar, tidak tersimpan) dan gambar bergerak: GG mengalirkannya dari PC terus-menerus.
- **Tidak pernah dikirim:** `01 02 0B 0F 11 12 17 1A 1B 1C 1F 40 52 53 58 59 61 62 8E 8F 94 95 F0 FF`.

## State yang basi (tombol DPI di mouse)

- **Popup tombol DPI tepat waktu:** sync interface (`0xFFC1`) dibuka hanya untuk didengar. Report yang byte 1-nya
  (setelah report ID 0) adalah command baca DPI / polling (Prime `E1`/`DD`, Gen 2 `AD`/`AB`, lewat dongle tanpa bit `0x40`)
  langsung memicu baca ulang dengan frame baca yang terbukti. Isi report itu sendiri tidak diurai, karena formatnya
  belum terbukti. Stage yang berubah = `Event::DpiButton` (popup). Report lain (baterai) diabaikan.
- **Kalau interface itu tidak bisa dibuka** (atau firmware tidak mengirim report itu): stage yang diganti lewat tombol
  DPI baru masuk State di baca ulang berkala (tiap 30 s), dan itu TANPA popup (`Event::Reread`), supaya tidak ada popup
  yang terlambat. Belum dites di mouse asli, jadi popup tepat waktu belum terbukti.
- Baca ulang berkala dan `fresh_settings` (sebelum perubahan satu field dari tray / battery saver / jendela) memakai
  `Event::Reread`: tanpa popup, tidak masuk riwayat. Baca gagal = error, tidak ada yang ditulis.
- Setiap apply membaca mouse dulu di apply yang sama dan hanya menulis field yang beda dari bacaan itu.

## Simpan permanen di mouse (beta) [TERBUKTI S2, GG 125.0.0]

Tanpa ini perubahan berlaku sampai mouse mati / dicabut. GG sama: ia men-deploy dulu, lalu `standard_post_deploy`
mengirim `save_to_flash` sekali kalau permintaannya membawa `saveToFlash`, lalu menunggu `post-deploy-sleep-length`.

| Model | Frame (setelah report ID 0) | Balasan | Jeda |
|---|---|---|---|
| Prime, Prime+, Prime Neo Noir, Prime Rainbow Six (`prime_base`) | `59 00` | tidak ada | 200 ms |
| Aerox 3 Wireless Gen 2 lewat kabel (`aerox_3_wireless_gen2_shared`) | `11 00` ("0 = All profiles") | `11 err` (0 = berhasil) | 100 ms |
| Aerox 3 Wireless Gen 2 lewat dongle | **tidak dibuat** | | |

- Lewat dongle tidak dibuat: frame simpan dikirim tanpa bit dongle `0x40`, padahal `11 00` tanpa bit itu juga dipakai GG
  untuk menyimpan profil dongle sendiri (`start_dongle_pairing`). Jadi belum terbukti apa yang tersimpan; Wispmouse
  meminta kabel.
- Hanya dari tombol "Simpan permanen di mouse" (`save_to_mouse`): tidak pernah otomatis (bukan dari apply, preset,
  aturan aplikasi, hemat daya, atau undo), supaya flash tidak aus.
- Sebelum menyimpan: mouse dibaca ulang (setting, semua grup, tombol). Kalau isinya beda dari yang tampil, tidak ada yang
  disimpan dan State menampilkan isi mouse. Lalu isi mouse dicadangkan ke `mouse-backup`, dan baru satu frame itu dikirim.
- Frame simpan tidak ada di `allowed`: hanya lolos selama `save_to_mouse` berjalan, dan hanya bentuk persis di atas.

## Yang sengaja tidak pernah dikirim

Firmware (`fw_update`, `SSFWFIZZ`, bootloader PID), pairing/Bluetooth,
reset pabrik, stabilitas wireless (radio), macro dan warna/efek lampu selain Rival 700 / 710 (tidak ada perintah baca; GG
mengalirkannya dari PC), 8000 Hz.

## Official app

GG menjalankan `SteelSeriesEngine.exe`, yang memegang interface HID mouse. Selama proses itu jalan Wispmouse menjauh
(`official_exe`), supaya frame tidak bertabrakan.
