# Protokol mouse Razer (driver `driver/razer.rs`)

Status: **beta, belum dites di mouse asli** (`verified: false`). Tanggal analisis 2026-12-15; perbaikan audit
(model terbukti vs terdeteksi saja, cek per perubahan, batas 1000 Hz) 2026-12-15. PC pengembang tidak punya
mouse Razer; tidak ada byte yang dikirim ke perangkat mana pun.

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
  terblokir).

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
  menyisakan hanya profil 1). Driver memakai profil 1 (openrazer juga: `VARSTORE = 0x01`).
- Keenam mouse V4 di Synapse Web punya `supportedFeature.highSpeedPollingRate: true` dan `pollingRate: false`, jadi
  mereka memakai `00 C0 / 00 40`. Mouse lama memakai `00 85 / 00 05` (PEMBANDING: openrazer `set_polling_rate` dan
  `set_polling_rate2` sama dengan dua command ini). Karena tidak ada mouse terbukti yang memakai `00 85 / 00 05`, driver
  tidak mengirim command polling klasik sama sekali.
- Daftar Hz high-speed **per model** tidak tercatat saat analisis. Driver membatasi ke 125 / 250 / 500 / 1000 Hz
  (kode 64 / 32 / 16 / 8) sampai daftar itu dibaca ulang dari konfigurator; 2000 / 4000 Hz belum ditawarkan, 8000 Hz
  tidak pernah.
- **Synapse desktop sedang memakai mouse**: `checkDriverMode()` membaca Get Device Mode; mode 3 (Driver_Mode) →
  Synapse Web menampilkan "device in use". Driver memakai cek yang sama dan menolak menulis saat mode 3.

## Yang dikirim driver (`allowed()` / `allowed_for()`)

Hanya ke model **terbukti** (`razer::PROVEN`, lihat Daftar PID). Mouse lain (`razer::OTHER`) tidak dikirimi apa pun.

Pendaftaran di `driver/mod.rs` (`all()`): `Razer::new(&PROVEN)` tepat setelah Logitech, `Razer::new(&OTHER)` paling
akhir dari semua driver (terdeteksi saja: tersambung tanpa mengirim apa pun, jadi tidak boleh menutupi mouse yang bisa
diatur driver lain).

- Baca: firmware, device mode, polling high-speed profil 1, DPI profil 1, baterai id 0, charging id 0.
  Argumen lain harus 0.
- Tulis: DPI profil 1 dengan X = Y, 100..max DPI model itu (`allowed_for`, maks 50000), Z = 0; polling high-speed
  profil 1 kode 8/16/32/64 (1000/500/250/125 Hz). **Tidak pernah kode 1 = 8000 Hz**, juga belum 2 / 4 (4000 / 2000 Hz).
- Header wajib: status 0, transaction id 0..30, byte 2..4 = 0, CRC benar, byte 89 = 0.
- Tidak pernah: polling klasik (`00 85 / 00 05`), Set Device Mode (`00 04`), serial (`00 02`), reset (`00 0B`),
  DPI stage (`04 06`), profil onboard, macro, lighting, pairing, firmware/DFU.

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
4. Baca (Get DPI tanpa balasan sama sekali = "mouse tidak menjawab (tidur?)", bukan "04 85 tidak dijawab"): device mode, DPI, polling high-speed, baterai (kalau status 5, mouse dianggap tanpa baterai dan tidak ditanya
   lagi). Device mode yang tidak terjawab = "tidak diketahui": pesan "Synapse memegang mouse" yang sudah tampil tidak
   dihapus.
5. Tulis (`apply_settings`), semua di dalam satu apply:
   - baca DPI dan polling dulu. Polling yang tidak terjawab (selain status 5) = apply ditolak, **tidak ada yang
     ditulis**, termasuk DPI. Status 5 = mouse tanpa polling high-speed: DPI boleh, polling tidak.
   - permintaan selalu target penuh (Apply di jendela, preset, undo, profil per-app dan restore-nya, reset) dan
     ditulis apa adanya: yang ditulis hanya nilai yang berbeda dari bacaan mouse **di apply yang sama**. Tidak ada
     lagi perbandingan dengan snapshot State lama (itu membuat preset / undo / restore hanya tertulis sebagian, dan
     refresh di latar bisa membuat snapshot lebih baru dari permintaan). Nilai yang sama dengan bacaan itu (mis.
     polling 8000 Hz / tidak diketahui, DPI off-step dari Synapse) tidak dicek dan tidak ditulis.
   - perubahan satu field dari tray (stage / polling) dan battery saver: worker memulai dari `fresh_settings()`, yang
     untuk model terbukti membaca DPI dan polling high-speed lagi (bacaan yang sudah di whitelist), memasukkannya ke
     State kalau beda (DPI beda = event tombol DPI), lalu hanya field itu yang diganti. Bacaan yang tidak terjawab =
     `None` dan worker memakai State. Model terdeteksi saja: `None`, tidak ada yang dikirim.
   - yang diubah dicek: DPI 100..max model kelipatan 50; indeks polling 1..4; scroll / debounce / extras ditolak.
   - `rate_idx` 0 di permintaan = KEEP (jendela menampilkan polling tidak diketahui sebagai 0): polling dibiarkan, jadi
     perubahan DPI saja tidak ditolak.
   - kalau ada yang ditulis: Get Device Mode harus terjawab dan bukan 3 (driver mode); tidak terjawab = tolak.
   - tulis DPI dan/atau polling, lalu baca ulang dan bandingkan yang ditulis.
6. Pindah dari dongle ke kabel hanya kalau kabel **mouse yang sama** (nama model sama) masuk dan tidak sedang
   ditandai gagal (langkah 2: sampai dicabut, atau 45 detik kalau koleksinya belum ada).

## Model data

- 1 DPI aktif (seperti Logitech), `rates_hz = [125, 250, 500, 1000]` (lihat batas Hz di atas). Mouse yang sedang
  2000 / 4000 / 8000 Hz tampil "tidak diketahui" (rate_idx 0); DPI tetap bisa diubah, dan memilih salah satu dari
  125..1000 Hz menulis rate itu.
- Batas DPI per model dari DeviceInfo Synapse Web: 50000, Viper V4 HyperSpeed 33000. `CAPS.dpi_max` = 33000 (angka
  terendah, hanya dipakai sebelum model diketahui). `dpi_step` 50 (langkah slider Synapse Web untuk 4 dari 6 model).
- `buttons / macros / onboard_autoclick / reset: false`, `extras: []`.
- Model terdeteksi saja (`razer-other`): `settings: false`, `battery: false`, tanpa polling; hanya nama dan kabel /
  dongle yang tampil.

## Daftar PID

125 PID dalam dua model, tanpa tumpang tindih (`usb_ids` tiap Caps = PID-nya sendiri):

- **Terbukti** (`razer::PROVEN`, Caps id `razer`, 10 PID): konfigurator Synapse Web dibaca untuk mouse ini.
  DeathAdder V4 Pro 0x00BE / 0x00BF, Basilisk V4 Pro 0x00E2 / 0x00E3, Viper V4 Pro 0x00E5 / 0x00E6, DeathAdder V4 Pro
  Carbon Fiber 0x00EF / 0x00F0, Viper V4 HyperSpeed 0xB005, DeathAdder V4 HyperSpeed 0xB007. PID dongle Synapse Web
  cocok dengan openrazer (DeathAdder V4 Pro, Viper V4 Pro).
- **Terdeteksi saja** (`razer::OTHER`, Caps id `razer-other`, 115 PID): sisanya, hanya dari openrazer
  `razermouse_driver.h` (PEMBANDING). Tidak ada command yang dikirim, tidak juga Get Firmware; device tidak dibuka.

Dikeluarkan dari keduanya: 0x00B3 HyperPolling dongle (cmdSteer 0xE0), 0x0095 Orochi V2 Bluetooth.

## Belum terbukti / sengaja tidak dipakai

- Event perangkat (tombol DPI, baterai) datang di koleksi lain sebagai input report 5 (`hardwareEventReportID`);
  parser-nya belum dianalisis. Sementara DPI dibaca ulang tiap battery tick (`refresh_model`) dan sebelum perubahan
  satu field (`fresh_settings`); mouse tanpa baterai
  (status 5) membaca ulang DPI di `read_battery` sendiri, paling sering tiap 25 detik, karena worker hanya memanggil
  `refresh_model` setelah ada bacaan baterai.
- DPI stage (`04 86 / 04 06`, 80 byte) terbukti formatnya, tapi tidak dipakai di v1.
- Mouse lama (sebelum ~2015) memakai command DPI 1 byte (`04 01`, openrazer) dan transaction id lain (0x3F / 0x1F).
  Mouse itu sekarang terdeteksi saja, jadi tidak ada yang dikirim; perlu bukti dari software resmi per model dulu.
- Daftar Hz high-speed per model (untuk membuka 2000 / 4000 Hz): perlu dibaca ulang dari keenam konfigurator.
- Nama exe Synapse 4 desktop tidak ada di installer (bootstrapper); deteksi lewat driver mode sebagai gantinya.
