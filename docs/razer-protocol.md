# Protokol mouse Razer (driver `driver/razer.rs` + `driver/razer_keys.rs` + `driver/razer_om.rs`)

Status: **beta, belum dites di mouse asli** (`verified: false`). Analisis pertama 2026-12-15; fitur lengkap per model
(stage DPI, 2000/4000 Hz, sleep, hemat daya, LOD, tombol, dan untuk Basilisk profil, lampu, macro, roda) 2026-12-16.
PC pengembang tidak punya mouse Razer; tidak ada byte yang dikirim ke perangkat mana pun. Yang sudah diuji hanya
terhadap mouse tiruan di memori (`tests::Sim`).

Label bukti:
- **TERBUKTI**: dibaca dari kode software resmi Razer (analisis statis, tidak dijalankan).
- **PEMBANDING**: openrazer (driver Linux komunitas). Hanya untuk mencocokkan dan untuk daftar PID.
- **DUGAAN**: belum ada bukti; tidak dipakai untuk mengirim apa pun.

## Sumber

1. **Razer Synapse Web** (resmi, `https://synapse.razer.com/`, beta Jan 2026, WebHID). Dashboard
   `dashboard/entry-main.js` + `dashboard/AvailableDevices.json`, lalu konfigurator per mouse
   `https://synapse.razer.com/products/<pid desimal>/static/js/main.<hash>.js` (~2,8 MB, webpack, React). Diunduh dengan
   curl ke scratchpad, dibaca sebagai teks (grep / potongan string dengan node), **tidak dijalankan**. Konfigurator yang
   diambil: 190 (DeathAdder V4 Pro), 229 (Viper V4 Pro), 226 (Basilisk V4 Pro), 239 (DeathAdder V4 Pro Carbon Fiber),
   45063 (DeathAdder V4 HyperSpeed), 45061 (Viper V4 HyperSpeed). Semuanya memakai lapisan HID yang sama.
2. **Installer Razer Synapse 4** (`https://rzr.to/synapse-4-pc-download` → `dl.razerzone.com/drivers/Synapse4/
   RazerSynapseInstaller.exe`, 14,9 MB). Hanya bootstrapper .NET (DotNetZip self-extractor → `RazerInstaller.exe` +
   DLL installer). Tidak berisi kode protokol mouse. Satu temuan berguna: `dongleV2.json` menandai PID 164 (0x00A4) dan
   179 (0x00B3, HyperPolling dongle) dengan `"cmdSteer":224` (0xE0), artinya dongle itu butuh routing transaction id yang
   tidak kita buktikan → keduanya **tidak** didukung.
3. **openrazer** `driver/razercommon.h`, `razerchromacommon.c`, `razermouse_driver.h` (PEMBANDING).

Semua unduhan sudah dihapus dari scratchpad setelah analisis.

## Lapisan transport (TERBUKTI, `rzDevice25`)

Konfigurator membuat device lewat `rzDeviceDynamicClass.init(DeviceInfo.rzDeviceClassName ?? "rzDevice25", ...)`.
Keenam mouse tidak punya `rzDeviceClassName`, jadi semuanya `rzDevice25` (kelas ini juga dipakai Synapse 4 desktop:
cabang `isElectron` di kode yang sama).

- **Koleksi HID**: `WebRzDevice.isFeatureReportDevice` memilih koleksi tunggal dengan `usagePage` / `usage` dari
  DeviceConfig; untuk mouse ini `{usagePage: 1, usage: 2}` = Generic Desktop / Mouse, dengan feature report.
  Di Windows koleksi mouse dipegang OS, jadi tidak bisa dibuka read/write; harus dibuka dengan akses 0 (seperti hidapi),
  feature report tetap jalan. Driver juga mensyaratkan panjang feature report 91 byte.
- **Report**: ID 0, `reportLength = 91` (ID + 90 byte).
- **Kirim**: `device.sendFeatureReport(0, frame)`, tunggu `sleepTimeBetweenOutIn` (5 ms), lalu
  `device.receiveFeatureReport(0)`. Kalau balasan 91 byte, byte pertama (report ID) dibuang.
- **Frame 90 byte** (`_createDataSend`):

  | byte | isi |
  |---|---|
  | 0 | status = 0 |
  | 1 | transaction id: `_getTransactionId()` mengembalikan 0..30 lalu kembali ke 0 (`31 === id && (id = 0), id++`) |
  | 2..4 | 0 (remaining packets, protocol type) |
  | 5 | data size (`header[0]`, atau packetSize kalau diberikan) |
  | 6 | command class (`header[1]`) |
  | 7 | command id (`header[2]`) |
  | 8..87 | argumen, paling banyak `data size` byte |
  | 88 | CRC = XOR byte 2..87 (`_calculateChecksum`: `for (n = 2; n < 88; n++) t ^= e[n]`) |
  | 89 | 0 |

- **Balasan** (`_getUSBTransferInResult`): harus sama transaction id (byte 1), class (6), id (7); kalau tidak, kirim
  ulang. `data = bytes[8 .. 8 + bytes[5]]`. Status byte 0: `0` new command (kirim ulang), `1` busy (baca lagi setelah
  `sleepTimeBetweenIn`), `2` sukses, `3` failed (kirim ulang), `4` timeout (kirim ulang), `5` command not supported
  (berhenti, tidak dikirim ulang).
- **Waktu**: `init(..., claimInterface, 0, 5, 5, 10, 10)` di Synapse Web → 5 ms out→in, 10 ms antar-baca, 10 kali baca.
  Driver: 5 ms, 10 ms, 10 kali baca, kirim ulang maks 3 kali (default Synapse 20; dibatasi supaya worker tidak lama
  terblokir). Bedanya dari Synapse: jawaban lama dan status 0 dibaca lagi, bukan langsung dikirim ulang (`razer::talk`,
  dipakai dua driver). Sampai mouse menjawab, bacaan masih berisi yang sebelumnya, jadi kirim ulang cepat bisa habis
  sebelum jawaban pertama datang.

PEMBANDING: openrazer `struct razer_report` sama persis (status, transaction_id, remaining_packets BE16, protocol_type,
data_size, command_class, command_id, arguments[80], crc, reserved) dan CRC-nya juga XOR byte 2..87. Bedanya openrazer
memakai transaction id tetap per mouse (0xFF / 0x3F / 0x1F); kita ikut Synapse.

Catatan: ada juga kelas `rzDevice40` (report ID 2, 64 byte, transaction id = counter | tipe device << 5) untuk perangkat
yang menyebutnya di `rzDeviceClassName`. Tidak ada mouse di Synapse Web yang memakainya; driver ini tidak memakainya.

## Command (TERBUKTI, header `[size, class, id]` dari tabel konstanta Synapse Web)

| Fungsi | Header | Argumen | Balasan (data) | Modul webpack |
|---|---|---|---|---|
| Get Firmware Version | `02 00 81` | – | `[major, minor]` | 11880 / 38287 |
| Get Device Mode | `02 00 84` | – | `[mode, param]`; mode 3 = Driver_Mode | 11880 / 85189 |
| Get Device Polling Period | `01 00 85` | – | `[code]` | 11880 / 38287 `L`, `v` (tidak dipakai driver) |
| Set Device Polling Period | `01 00 05` | `[code]` | idem | 38287 `M` (tidak dipakai driver) |
| Get USB High Speed Polling Period | `02 00 C0` | `[profileId]` | `[profileId, code]` | 38287 `x`, `Y` |
| Set USB High Speed Polling Period | `02 00 40` | `[profileId, code]` | idem | 38287 `j` |
| Get Profile Active DPI Setting | `07 04 85` | `[profileId]` | `[profileId, X hi, X lo, Y hi, Y lo, Z hi, Z lo]` | 3339 / 87878 `l`, `c` |
| Set Profile Active DPI Setting | `07 04 05` | `[profileId, X hi, X lo, Y hi, Y lo, Z hi, Z lo]` (Z default 0) | idem | 87878 `d` |
| Get Battery Level | `02 07 80` | `[batteryId]` | `[batteryId, level]`, persen = `floor(level / 255 * 100)` | 59737 / 50488 `c` |
| Get Device Charging Status | `02 07 84` | `[batteryId]` | `[batteryId, status]` | 59737 / 50488 `S` |

Kode polling klasik (`xN`): 1000 Hz = 1, 500 = 2, 333 = 3, 250 = 4, 200 = 5, 125 = 8, 100 = 10.
Kode high-speed (`Mt`): 8000 Hz = 1, 4000 = 2, 2000 = 4, 1000 = 8, 500 = 16, 250 = 32, 125 = 64.
Status charging (`eD`): 0 NoCharge_BatteryFull, 1 Charging, 2 ChargingFailed, 3 ForeignObjectDetection, 4 FastCharging,
5 FullCharging, 6 ReachChargingLimit.
Driver: mengisi = status 1 / 4, **atau** mouse di kabelnya sendiri (`with_cable`), juga saat Get Charging tidak terjawab.

Cara Synapse Web memakainya:
- Baterai: `getChargingStatus(0)` dan `getBatteryLevel(0)` (batteryId 0); level mentah 255 ditampilkan sebagai -1
  (tidak ada bacaan). Hanya 255 yang berarti "tidak ada bacaan"; level mentah 0..2 = 0 % (baterai habis), driver
  menampilkannya sebagai 0 %.
- DPI dan high-speed polling memakai `currentProfile.id` = slot profil onboard aktif. Profil 1 selalu ada (`resetDevice`
  menyisakan hanya profil 1). Driver memakai profil 1 di mouse satu slot (openrazer juga: `VARSTORE = 0x01`) dan profil yang sedang aktif di Basilisk.
- Keenam mouse V4 di Synapse Web punya `supportedFeature.highSpeedPollingRate: true` dan `pollingRate: false`, jadi
  mereka memakai `00 C0 / 00 40`. Mouse lama memakai `00 85 / 00 05` (PEMBANDING: openrazer `set_polling_rate` dan
  `set_polling_rate2` sama dengan dua command ini). Karena tidak ada mouse terbukti yang memakai `00 85 / 00 05`, driver
  tidak mengirim command polling klasik sama sekali.
- Daftar Hz **per model** (dibaca 2026-12-16): keenam konfigurator menawarkan 125, 500, 1000, 2000, 4000 dan 8000 Hz,
  baik lewat kabel (`POLLING_RATE`) maupun dongle (`POLLING_RATE_WIRELESS` / `HYPER_POLLING_RATE`; semua model punya
  `isDongleHyperpollingDevice: true`). 250 Hz tidak ada di daftar. Driver menawarkan semuanya, kecuali 8000 Hz di dua mouse HyperSpeed
  (B005, B007): belum ada bukti receiver bawaannya benar-benar jalan di 8000 Hz.
- **Synapse desktop sedang memakai mouse**: `checkDriverMode()` membaca Get Device Mode; mode 3 (Driver_Mode) →
  Synapse Web menampilkan "device in use". Driver memakai cek yang sama dan menolak menulis saat mode 3.

## Command fitur (TERBUKTI, 2026-12-16)

`p` = id profil onboard aktif (selalu 1 di mouse satu slot). Ukuran `n+..` = `packetSizeSet`, menggantikan byte 5.

| Fungsi | Baca | Tulis | Data |
|---|---|---|---|
| Stage DPI | `50 04 86` `[p]` | `7n+3 04 06` | `[p, aktif (1..n), n, n × (id, X, Y, Z)]`, 16-bit BE, Z = 0, n maks 5. Synapse menulis `04 05` (DPI aktif) dulu, lalu tabel. Mengubah jumlah stage = tabel baru dengan id 0..n-1 |
| Sleep | `02 07 83` | `02 07 03` | detik 16-bit BE; slider 1..15 menit |
| Hemat daya (low power) | `01 07 81` | `01 07 01` | baca `floor(v*100/255)`, tulis `ceil(persen*255/100)`; 5..100 % per 5. Synapse menandainya tidak aktif di atas 1000 Hz |
| Smart tracking | `03 0B 83` `[0,4]` | `03 0B 03` | `[0, 4, 1]` = nyala |
| Lift-off | `04 0B 8B` `[0,4]` | `04 0B 0B` | `[0, 4, mode, jarak]`; mode 1 simetris, jarak 0..2 = rendah/sedang/tinggi; mode 4 asimetris (tabel `0A 0B 85/05`) |
| Koreksi sudut | `03 0B 94` `[p]` | `03 0B 14` | `[p, nyala, sudut]`, -44..44, negatif = +256 |
| Lampu dongle | `03 07 95` | `03 07 15` | 3 × (0 mati, 1 baterai, 2 sinyal, 3 polling, 4 stage DPI) |
| Redup otomatis | `03 07 93` `[p]` | `03 07 13` | `[p, nyala, 0 = 50 % / 1 = 25 %]` |
| Tombol | `0A 02 8C` `[p, id, layer]` | `0A 02 0C` | `[p, id, layer, fungsi, ukuran, d0..d4]`; layer 0 normal, 1 HyperShift |
| Profil | `50 05 81` daftar `[n, id..]`, `01 05 84` aktif | `01 05 04` `[id]` | id bisa tidak berurutan; profil ke-n di Wispmouse = urutan di daftar |
| Bagian lampu | `50 0F 80` | – | rekaman 5 byte, byte 0 = id bagian |
| Efek lampu | `50 0F 82` `[p, 0]` | `6+3n 0F 02` | `[p, bagian, efek, flags, rate, n, n × RGB]`, ditulis ke setiap bagian |
| Kecerahan | `03 0F 84` `[p, 0]` | `03 0F 04` | `[p, bagian, v]`; baca `ceil(v*100/255)`, tulis `floor(persen*255/100)`; mati = 0 |
| Mode roda | `02 02 B0` `[p]` | `02 02 30` | 0 bergerigi, 1 bebas, 2 bergerigi halus |
| Akselerasi roda | `02 02 96` `[p]` | `02 02 16` | 0/1 |
| Smart-Reel | `50 02 97` `[p]` | `50 02 17` | 0/1 |
| Macro: jumlah, daftar id, memori | `02 06 80`, `2n+4 06 8B` `[offset]`, `0E 06 8E` | – | memori: `[id maks 2, total 4, bebas 4, bisa didaur 4]` |
| Macro: ukuran / alokasi / hapus | `06 06 88` `[id]` | `06 06 08` `[id, ukuran 4]`, `02 06 03` `[id]` | |
| Macro: data | `n+7 06 89` `[id, offset 4, n]` | `n+7 06 09` | maks 72 byte per potong |
| Macro: nama | `n+6 06 8C` `[id, offset 2]` | `n+6 06 0C` `[id, offset 2, 250, data]` | maks 64 byte per potong |

**Fungsi tombol**: 0 mati; 1 tombol mouse `[id]` (1 kiri, 2 kanan, 3 tengah, 4 back, 5 forward, 9/10 scroll atas/bawah,
104/105 scroll kiri/kanan); 2 keyboard `[modifier, HID]` (modifier saja = `[bit, 0]`); 3 macro N kali `[id 2, kali]`;
4 macro selama ditahan; 5 macro toggle; 6 DPI (`[1]` naik, `[2]` turun, `[6]` ganti stage, `[7]` ganti mundur,
`[5, X, Y]` clutch); 7 profil (`[4]` / `[5]` berikutnya / sebelumnya); 10 media `[usage BE]`; 11 klik dua kali `[1]`;
12 HyperShift; 13/14 turbo; 18 mode roda `[1]`.

**Efek** (Basilisk): statis `1,0,0,1,RGB`; breathing `2,0,0,n` (n = 0 acak, 1 atau 2 warna); spectrum `3,0,0,0`;
gelombang `4,arah 1/2,33,0`; reaktif `5,0,durasi 1..3,1,RGB`.

**Macro**: `01 key` tekan, `02 key` lepas, `08 mask` tombol mouse yang sedang ditahan, `11 ms` / `12 hi lo` jeda. Blok nama
250 byte: GUID 16, jumlah item u32 LE, nama 100, ekstra 16, nol. Urutan: alokasi, nama, data. Memori per macro =
`ceil((data + 256) / 256) * 256`. Catatan: penulis Synapse Web punya bug di klik tengah (bit 4 dipasang lalu dihapus
lagi); pembacanya memakai bit 4 = tengah, dan itu yang dipakai driver.

**Batas panel Synapse (chunk 4017 / 4369 / 1775, dibaca 2026-12-16)**: macro di tombol hanya "sekali" atau 1..99 kali. "Selama
ditahan" (fungsi 4) dan "toggle" (fungsi 5) ada di encoder bersama, tapi panel mouse ini tidak menawarkannya, jadi driver
tidak menulisnya (tampil "Kustom"). "Ganti mode roda" tidak ditawarkan di slot scroll atas/bawah. Aksi DPI di scroll tidak
dibatasi.

## Fitur per model

| | DeathAdder V4 Pro / Carbon / HyperSpeed, Viper V4 Pro | Viper V4 HyperSpeed | Basilisk V4 Pro |
|---|---|---|---|
| `Model` / caps id | `PROVEN` / `razer` | `VIPER_HS` / `razer-viper-hs` | `BASILISK` / `razer-basilisk` |
| Stage DPI 1..5, maks | 50000 | 33000 | 50000 |
| 125..4000 Hz, sleep, hemat daya, LOD | ya | ya | ya |
| Tombol kanan, tengah, 2 samping, scroll atas/bawah | ya | ya | ya + paddle jempol (slot 5) |
| Lampu dongle | ya (hanya lewat dongle) | – | – |
| Koreksi sudut | – | ya | – |
| Profil onboard, lampu, macro, roda, redup otomatis | – | – | ya |

## Fitur resmi yang sengaja tidak dibuat

- Pairing, firmware, reset / "defrag" macro, buat / hapus / ganti nama profil: dilarang.
- Lift-off asimetris dan tabelnya, layer HyperShift, turbo: tidak ada padanannya di jendela. Nilai seperti itu tampil "?" /
  "Kustom" dan tidak ditulis ulang.
- Dynamic Sensitivity (kurva akselerasi, Viper V4 HyperSpeed): kurva, bukan satu nilai.
- Ambang Smart-Reel dan tingkat akselerasi roda: rentang nilainya tidak ditemukan di kode.
- Basilisk: tombol DPI atas/bawah, tombol profil, dan tilt roda (id 11, 12, 14, 52, 53) tidak bisa diatur, karena
  kontrak tombol Wispmouse hanya 8 slot. Isinya ikut dicadangkan.
- Koreksi sudut di model selain Viper V4 HyperSpeed: command-nya ada, tapi konfigurator model itu tidak menawarkannya.
- Macro "selama ditahan" dan "toggle": ada di encoder, tidak ditawarkan panel Basilisk.
- DPI clutch hanya 400 / 800 / 1600; nilai lain tampil "Kustom".

## Yang dikirim driver (`allowed()`)

Bagian ini untuk `razer.rs`: hanya ke model **terbukti**, dan `razer::OTHER` tidak dikirimi apa pun (mouse lain dipegang
`razer_om.rs`, lihat di bawah). Pendaftaran di `driver/mod.rs`: `PROVEN`, `VIPER_HS`, `BASILISK` tepat setelah Logitech,
lalu model `razer_om`; `razer_om::UNKNOWN` di bagian driver keluarga; `OTHER` paling akhir.

- Setiap frame dicek per model, tepat sebelum dikirim: command hanya ada kalau model itu punya fiturnya, nilai hanya yang
  ditawarkan Synapse, profil hanya yang aktif, id profil dan bagian lampu hanya yang disebut mouse.
- Header wajib: status 0, transaction id 0..30, byte 2..4 = 0, CRC benar, byte 89 = 0, argumen sisa 0.
- Tombol kiri dan layer HyperShift tidak pernah ditulis. Macro hanya id `0x5700..0x5707` dengan GUID Wispmouse; macro
  buatan Synapse tidak pernah dihapus atau ditimpa.
- `undo`: satu frame yang persis sama dengan yang baru dibaca boleh dikirim kembali saat perubahan gagal di tengah (nilai
  lama bisa di luar daftar kita). Tidak berlaku untuk polling.
- Tidak pernah: polling klasik (`00 85 / 00 05`), Set Device Mode (`00 04`), serial (`00 02`), reset (`00 0B`), profil
  `05 02 / 05 03 / 05 0B`, pairing, firmware/DFU.

Tombol dan lampu: isi asli profil itu (semua tombol, efek, kecerahan) disimpan ke `mouse-backup/` sebelum tulisan pertama;
tanpa file cadangan tidak ada yang ditulis. Macro tidak butuh cadangan, karena hanya slot milik Wispmouse yang ditulis.

Urutan driver (model terbukti):
1. `pids_of(0x1532)` ∩ PID model; kabel dulu, baru dongle.
2. Koleksi page 1 / usage 2 dengan feature report 91 byte; buka akses 0 (`hid::Device::open_shared`). PID kabel yang
   gagal dipakai diingat, supaya tidak memicu reconnect tiap scan 4 detik:
   - gagal dibuka / error I/O: sampai kabel dicabut;
   - koleksi 91 byte belum ada (tertangkap saat Windows masih menambahkan koleksinya): hanya 45 detik
     (`NO_PATH_RETRY`), lalu dicoba lagi, supaya kabel yang sebenarnya bisa dipakai tidak diabaikan sampai dicabut.
3. Get Firmware sebagai tanda hidup (dongle dengan mouse tidur tetap dianggap terhubung, worker mem-probe).
   PID terbukti yang tidak punya koleksi 91 byte (mis. dongle HyperSpeed B005 / B007 yang didaftar Windows berbeda):
   `Absent` dengan `State.error` "mouse Razer terdeteksi, tapi interface 91 byte tidak ditemukan" (tidak lagi diam).
4. Baca (firmware dan stage DPI tanpa balasan sama sekali = "mouse tidak menjawab (tidur?)"): device mode, profil aktif, stage DPI, polling, setting lain, tombol, lampu, baterai (kalau status 5, mouse dianggap tanpa baterai dan tidak ditanya
   lagi). Device mode yang tidak terjawab = "tidak diketahui": pesan "Synapse memegang mouse" yang sudah tampil tidak
   dihapus.
5. Tulis (`apply_settings`), semua di dalam satu apply:
   - Basilisk: profil aktif dibaca dulu. Kalau tombol profil di mouse sudah menggantinya, apply ditolak dan semuanya dibaca ulang.
   - baca stage, polling, dan semua setting. Satu saja tidak terjawab (selain status 5) = apply ditolak, **tidak ada yang
     ditulis**. Status 5 = fitur itu tidak ada di firmware mouse ini: tidak ditampilkan dan tidak ditulis.
   - permintaan selalu target penuh dan ditulis apa adanya: hanya nilai yang berbeda dari bacaan **di apply yang sama**.
     Nilai yang sama (mis. 250 Hz, DPI off-step, X ≠ Y dari Synapse) tidak dicek dan tidak diubah.
   - `rate_idx` 0 = KEEP; extra yang tidak ada di permintaan dibiarkan. Lampu dongle diabaikan saat memakai kabel.
   - semua frame dicek ke whitelist sebelum yang pertama dikirim; Get Device Mode harus terjawab dan bukan 3.
   - tulis, baca ulang, bandingkan. Gagal di tengah atau tidak cocok = nilai lama dikembalikan.
   - perubahan satu field dari tray dan battery saver dimulai dari `fresh_settings()` (bacaan baru).
6. Pindah dari dongle ke kabel hanya kalau kabel **mouse yang sama** (nama model sama) masuk dan tidak sedang
   ditandai gagal (langkah 2: sampai dicabut, atau 45 detik kalau koleksinya belum ada).

## Model data

- Koreksi sudut memakai key `angle_fix`, bukan `angle` (slider bersama mouse lain, tanpa pilihan "Mati").
- `button_labels` diisi; slot 5 kosong kecuali di Basilisk (paddle).

- 1..5 stage DPI (jumlahnya bisa diubah), `rates_hz = [125, 500, 1000, 2000, 4000, 8000]` (HyperSpeed sampai 4000). Mouse di 250 Hz tampil "tidak
  diketahui" (rate_idx 0) dan setting lain tetap bisa diubah.
- `dpi_step` 50 (langkah slider Synapse Web untuk 4 dari 6 model); batas atas per model dari DeviceInfo.
- Extra yang nilainya tidak ada di pilihan (mis. sleep 90 detik) tidak dimasukkan ke `Settings.extras` (tampil "?").
- Model terdeteksi saja (`razer-other`): hanya nama dan kabel / dongle yang tampil.

## Daftar PID

125 PID dalam empat model, tanpa tumpang tindih (`usb_ids` tiap Caps = PID-nya sendiri):

- **Terbukti** (`razer::PROVEN`, `VIPER_HS`, `BASILISK`, 10 PID): konfigurator Synapse Web dibaca untuk mouse ini.
  DeathAdder V4 Pro 0x00BE / 0x00BF, Basilisk V4 Pro 0x00E2 / 0x00E3, Viper V4 Pro 0x00E5 / 0x00E6, DeathAdder V4 Pro
  Carbon Fiber 0x00EF / 0x00F0, Viper V4 HyperSpeed 0xB005, DeathAdder V4 HyperSpeed 0xB007. PID dongle Synapse Web
  cocok dengan openrazer (DeathAdder V4 Pro, Viper V4 Pro).
- **Terdeteksi saja** (`razer::OTHER`, Caps id `razer-other`, 115 PID): daftar openrazer `razermouse_driver.h`
  (PEMBANDING). 112 di antaranya sekarang dipegang `razer_om.rs`; `OTHER` hanya tersisa untuk 0x0013, 0x0016, 0x0029, dan
  sebagai cadangan kalau `razer_om` tidak menemukan koleksi 91 byte (tidak ada command yang dikirim).

Dikeluarkan dari keduanya: 0x00B3 HyperPolling dongle (cmdSteer 0xE0), 0x0095 Orochi V2 Bluetooth.

## Belum terbukti / sengaja tidak dipakai

- Event perangkat (tombol DPI, baterai) datang di koleksi lain sebagai input report 5 (`hardwareEventReportID`);
  parser-nya belum dianalisis. Sementara stage DPI (dan profil Basilisk) dibaca ulang tiap battery tick (`refresh_model`) dan sebelum perubahan
  satu field (`fresh_settings`); mouse tanpa baterai
  (status 5) membaca ulang DPI di `read_battery` sendiri, paling sering tiap 25 detik, karena worker hanya memanggil
  `refresh_model` setelah ada bacaan baterai.
- Mouse lama (sebelum ~2015) memakai command DPI 1 byte (`04 01`, openrazer) dan transaction id lain (0x3F / 0x1F).
  Yang tidak didukung OpenMouse (0x0013, 0x0016, 0x0029) terdeteksi saja, jadi tidak ada yang dikirim.
- Nama exe Synapse 4 desktop tidak ada di installer (bootstrapper); deteksi lewat driver mode sebagai gantinya.
- Perlu dicek di mouse asli: arah skala `speed` efek reaktif (dianggap durasi 1 = paling cepat), jumlah profil yang disebut
  Basilisk (caps menyediakan 5 posisi; konfigurator menyebut 4 slot), dan jeda setelah ganti profil.

## Mouse dari OpenMouse (`driver/razer_om.rs`)

Sumber: OpenMouse (AGPL-3.0) commit `f9aa90b`: `src/razer/devices.ts`, `src/razer/codec.ts`, `src/drivers/razer/hid.ts`,
`viper-hid.ts`, `viper-mini-hid.ts`, `cobra-hid.ts`; lift-off dua tinggi, rotasi, kurva dan 8000 Hz dari commit `da38edb`.
**Belum ada satu pun yang diuji di mouse asli** (`verified: false`).

**Waktu menjawab** (`pace_of`): openrazer menunggu per produk sebelum membaca: 0,6 ms untuk mouse kabel, 31 ms untuk
kebanyakan wireless, 59,9 ms untuk 00C1, 00B8, 009F dan beberapa lain, 400 ms untuk 0062, 0094, 0095, 00E0. Sampai v1.0.10
driver ini membaca setelah 20 ms dan menganggap jawaban yang belum siap sebagai hilang, jadi menyerah setelah 60 ms: laporan
Viper V3 Pro (00C1) yang tersambung tapi "tidak menjawab" (2026-12-24). Sekarang tunggu sesuai tabel itu, lalu baca lagi tiap
20 ms sampai 10 kali. OpenMouse menunggu 100 ms per bacaan di mouse yang sama. Setelah menulis polling lewat dongle: jeda
150 ms, karena radionya putus sebentar.

Transportnya sama (feature report 90 byte, `razer::frame` / `parse_reply`), bedanya transaction id tetap per PID
(0x1F / 0x3F / 0xFF; id salah = mouse diam) dan command / argumennya milik OpenMouse. Koleksi kontrol: koleksi mana pun
dengan feature report 91 byte (mouse page 1 / usage 2 dulu, lalu page vendor).

| Command (size, class, id) | Isi |
|---|---|
| `2 00 81` / `2 00 84` | firmware / device mode (hanya dibaca) |
| `7 04 85` `[store]` / `7 04 05` `[store, X, Y, 0]` | DPI aktif (big endian) |
| `26h 04 86` `[store]` / `26h 04 06` `[store, aktif, jumlah, (id, X, Y, 0)*]` | tabel stage |
| `1 00 85` / `1 00 05` `[1000/hz]` | polling klasik, paling tinggi 1000 Hz |
| `2 00 C0` `[0]` / `2 00 40` `[0, 8000/hz]` (+ `[1, kode]` id 1F di 00B2, 00C1) | polling baru, paling tinggi 4000 Hz; 8000 Hz (kode 1) hanya di 00C1 |
| `2 07 80` / `2 07 84` | baterai / sedang mengisi |
| `2 07 83` / `2 07 03` | tidur setelah (detik) |
| `2 07 81` / `2 07 01` `[raw, 0]` | hemat daya (raw = persen x 255 / 100) |
| `5 0B 85` / `4 0B 0B` `[0, 4, 1, level]` | lift-off (00A5, 00A6, 00B8, 00C0, 00C1); jawaban `[_, _, level, angkat - 1, taruh - 1]` |
| `4 0B 0B` `[0, 4, 4, 1]` lalu `10 0B 05` `[0, 4, angkat - 1, taruh - 1, 0...]` | mode Asimetris (00A5, 00A6, 00C0, 00C1); tanpa yang pertama ditolak (status 3). Cadangan: `[0, 4, 4, 0]`, atau `3 0B 03` `[0, 4, 1]` + `[0, 4, 4, 1]`. Menulis level = kembali ke mode biasa |
| `4 0B 8B` `[0, 4]` | mode lift-off `[0, 4, mode, level]`, 4 = Asimetris (dari kode Synapse Web untuk V4; di V3 Pro hanya nilai 4 yang dipercaya) |
| `3 0B 94` `[1]` / `3 0B 14` `[1, nyala, sudut]` | Mouse Rotation, -44..44 (00C0, 00C1; perintah dari Synapse Web V4, 0B/94 dijawab V3 Pro) |
| `2 0B 90` / `2 0B 10` `[1, nyala]`, `2 0B 91` / `2 0B 11` `[1, kurva]` | Dynamic Sensitivity: 0 Klasik, 1 Natural, 2 Lompat, 3 kurva sendiri (hanya dibaca). Dari OpenMouse di Basilisk V4 Pro; 0B/90 dan 0B/91 dijawab V3 Pro |
| `1 07 90` / `1 07 10` `[1..3]` id FF | lampu receiver 00C1: koneksi, baterai, baterai lemah (openrazer) |
| `2 02 94/96/97` / `2 02 14/16/17` | mode roda, akselerasi, Smart-Reel (keluarga Basilisk V3) |
| `3 0F 84` / `3 0F 04` `[1, zona, nilai]` | kecerahan lampu (0099, 00CB: zona 1 dan 4) |
| `3 03 83` / `3 03 03` `[1, 5, nilai]` | kecerahan lampu (004C) |
| `10 02 8C` / `10 02 0C` `[1, kontrol, 0, rekaman 7 byte]` | tombol (00C0, 00C1, 00B8: tulis id 0x10; 008A: id 0x1F) |

| Caps id | Mouse | Fitur |
|---|---|---|
| `razer-om-wired` | 48 PID berkabel lama dan baru | DPI + stage, polling; 0078, 00A3: satu nilai DPI |
| `razer-om` | 52 PID wireless (termasuk dock 00A4) | + baterai, tidur, hemat daya |
| `razer-viper-v2-pro` | 00A5, 00A6 | + lift-off dan mode Asimetris, jumlah stage; polling sampai 1000 Hz |
| `razer-viper-v3` | 00C0, 00C1 | + rotasi, kurva sensitivitas, lampu receiver, semua tombol kecuali kiri; 8000 Hz di 00C1 |
| `razer-viper-v3-hs` | 00B8 | + lift-off, jumlah stage, tombol seperti V3 Pro; polling sampai 1000 Hz |
| `razer-viper-mini` | 008A | satu nilai DPI, polling, tombol (termasuk tombol keyboard) |
| `razer-basilisk-pro` | 00AA, 00AB, 00CC, 00CD, 00D6, 00D7 | baterai, tidur, hemat daya, roda scroll |
| `razer-basilisk-v3` | 0099, 00CB | roda scroll, kecerahan lampu |
| `razer-diamondback` | 004C | kecerahan lampu |
| `razer-unknown` | PID Razer yang tidak ada di daftar mana pun | DPI, polling 125/500/1000, baterai (baca) |

**Mouse yang belum dikenal** (`razer_om::UNKNOWN`): hanya PID yang tidak didaftar driver mana pun, punya koleksi mouse dan
feature report 91 byte. Dikenali dengan bacaan saja: Get Firmware dicoba di id 1F, FF, 3F, lalu DPI harus terbaca 100..50000
(keyboard Razer tidak punya DPI). Gagal = dibiarkan 60 detik. Batas DPI 16000, atau nilai yang sudah ada di mouse kalau
lebih tinggi. 00B3 dan 0095 tidak pernah dibuka.

**Aturan tulis**: semua setting dibaca ulang dulu (satu tidak terjawab = tidak ada yang ditulis; yang memang tidak dijawab
sejak mouse dibaca, misalnya rotasi di firmware lama, dilewati dan disembunyikan di jendela), hanya yang diubah yang
ditulis, dibaca ulang, dan dikembalikan kalau tidak cocok. Ditolak selama device mode = 3 (Synapse). Setiap frame dicek
`razer_om::allowed()`. Stage yang tidak diubah ditulis kembali apa adanya; jumlah stage hanya bisa diubah di Viper V2 Pro
dan keluarga V3 (openrazer menulis jumlah berapa pun di sana), id stage baru melanjutkan dari id pertama. Tombol kiri tidak
pernah ditulis; isi semua tombol disimpan ke `mouse-backup/` sebelum tulisan pertama. Hemat daya tidak ditulis di
atas 1000 Hz.

**Sengaja tidak didukung**:
- 00B3 (HyperPolling dongle), 0095 (Orochi V2 Bluetooth), 0013 / 0016 / 0029 (lebih tua dari report 90 byte).
- 8000 Hz selain di dongle Viper V3 Pro (OpenMouse juga mendaftarnya untuk 0091, 00B2, 009F).
- Efek lampu (tidak bisa dibaca balik, jadi tidak bisa diverifikasi atau dikembalikan); hanya kecerahan.
- Menggambar kurva Dynamic Sensitivity sendiri (250 titik): kurva yang sudah ada di mouse dibiarkan.
- Macro onboard, HyperShift, dan kalibrasi mousepad di Viper V3: belum ada perintah yang terbukti.
- Tombol Naga (21 kontrol, jendela hanya 8 slot).
- Serial (`00 02` / `00 82`), ganti device mode, pairing, firmware/DFU.
