# Protokol Logitech HID++ (driver `logitech`)

Label: **[TERBUKTI]** = tertulis di dokumen/kode resmi Logitech. **[PEMBANDING]** = dari proyek open source
(kernel Linux, Solaar, libratbag), dipakai untuk deteksi/parsing saja. **[DUGAAN]** = belum ada bukti resmi.

Belum ada satu byte pun dikirim ke perangkat Logitech dari PC ini (PC ini tidak punya mouse Logitech).
Semua pekerjaan statis, 2026-12-15 (S10 ditambahkan di putaran kedua hari yang sama).

## Sumber

| # | Sumber | Isi | Status |
|---|---|---|---|
| S1 | `github.com/Logitech/cpg-docs` (repo resmi Logitech, commit f9107a4, 2020) | struktur paket HID++ 2.0, report 0x10/0x11, IRoot 0x0000, daftar ID fitur | resmi |
| S2 | Folder Google Drive Logitech "hidpp20 public" (`0BxbRzx7vEV7eWmgwazJ3NUFfQ28`, ditautkan dari S1) | PDF per fitur, lihat di bawah | resmi |
| S3 | `logitech_hidpp_2.0_specification_draft_2012-06-04.pdf` (S2, juga di lekensteyn.nl) | IRoot, IFeatureSet, 0x0003, 0x0005, 0x1000, **log transaksi asli Logitech di receiver C52B** | resmi |
| S4 | `logitech_hidpp10_specification_for_Unifying_Receivers.pdf` (S2/lekensteyn.nl, "(C) Logitech") | format HID++ 1.0, device index, error 0x8F, notifikasi 0x40/0x41 | resmi |
| S5 | `logitech_hidpp_hid_vendor_collection_usages.pdf` (S2) | usage page/usage collection HID++ (legacy FF00, modern FF43) | resmi |
| S6 | `x0000_root_v2.pdf`, `x0005_device_type_and_name_v2.pdf` (S2) | getFeature, getProtocolVersion, nama & tipe device | resmi |
| S7 | `x2202_extendedadjustabledpi_v0.pdf` (S2) | DPI baca/tulis, rentang DPI | resmi |
| S8 | `x8060_report_rate_v0.pdf`, `x8061_adjustablereportrate_v0.pdf` (S2) | polling rate baca/tulis | resmi |
| S9 | Linux `drivers/hid/hid-logitech-dj.c` ("Copyright (c) 2011 Logitech"), `hid-logitech-hidpp.c`, `hid-ids.h` | daftar PID receiver & mouse kabel, format error HID++ 2.0 | pembanding |
| S10 | Logi Options+ offline installer resmi (`download01.logi.com/.../optionsplus/logioptionsplus_installer_offline.exe`, 807 597 720 byte, Last-Modified 3 Des 2026) → `logioptionsplus_agent.exe` (73 202 328 byte) | kode C++ `devio::Feature2201AdjustableDPI`, `devio::Feature1004UnifiedBattery`, `devio::Feature1001BatteryVoltage` | resmi (analisis statis) |

Installer resmi G HUB (`lghub_installer.exe`, 71 MB, dari download01.logi.com) diunduh dan dicek statis: isinya hanya
bootstrapper WiX yang mengunduh payload saat dijalankan, tidak ada kode HID++. Sudah dihapus.

### Cara S10 dibaca (statis, tidak diinstal/dijalankan)

Installer → resource RCDATA 201 = ZIP (237 file `.depot`) → `logioptionsplus.depot` (header 8 byte + JSON daftar file,
lalu tiap file `u32 panjang + isi` tanpa kompresi) → `logioptionsplus_agent.exe`. Disassembly dengan capstone, kelas dicari
lewat RTTI MSVC (`.?AVFeature2201AdjustableDPI@devio@@` → vtable). Semua unduhan sudah dihapus.

Pola pemanggilan yang dipakai Options+ untuk tiap fungsi HID++ 2.0 (dikalibrasi dengan fitur yang sudah ada dokumennya):
`obj = this - 0xB8; obj->vtbl[0x10](obj, edx = nomor fungsi, r8 = vector parameter, r9 = vector balasan)`.
Kalibrasi: `devio::Feature1000BatteryUnifiedLeveStatus::GetBatteryLevelStatus` (0x140B7DB70) memanggilnya dengan
`edx = 0` dan membaca balasan `[0] level, [1] next level, [2] status`, sama persis dengan dokumen resmi S3.
`vtbl[0x70]` (0x140BD3990 untuk 0x2201) mengambil info fitur dari tabel getFeature dan mengembalikan nilai terakhirnya,
yaitu **versi fitur** (getFeature byte 2, S6).

## Transport (Windows)

- **[TERBUKTI S4/S1]** Paket: `report id | device index | sub id / feature index | ...`. Short = report `0x10`, 7 byte
  (termasuk ID). Long = report `0x11`, 20 byte.
- **[TERBUKTI S5]** Collection HID++:
  - legacy: usage page `0xFF00`, usage `0x0001` (short) dan `0x0002` (long);
  - modern: usage page `0xFF43`, usage `0xNN01` / `0xNN02` / `0xNN04`, `NN` = bitmap tipe report yang ada
    (bit0 short, bit1 long, bit2 very long `0x12`, 64 byte).
  Di Windows tiap collection = path sendiri, jadi driver membuka collection short dan long terpisah.
- **[TERBUKTI S4]** "The length of the response is not linked to the length of the command": request short bisa dijawab
  long. Log asli Logitech (S3) menunjukkan persis itu (`10 02 00 1E ...` dijawab `11 02 00 1E ...`). Jadi driver membaca
  balasan dari kedua collection.
- **[TERBUKTI S4]** Device index: receiver `0xFF`, device di receiver `0x01..0x06` (Unifying). **[TERBUKTI S1]** `0xFF`
  juga untuk device kabel.
- **[TERBUKTI S3]** Software ID 4 bit di byte 3 (bawah), dikembalikan apa adanya; `0` = notifikasi. Driver memakai `0x0A`.

## Error

- **[TERBUKTI S4]** HID++ 1.0: `10 ix 8F <subid> <addr> <err> 00`. Kode: 1 invalid subid, 8 unknown device,
  9 resource error, dst.
- **[TERBUKTI S3]** Log Logitech: ping ke slot kosong receiver C52B dijawab `10 01 8F 00 10 09 00`.
- **[PEMBANDING S9]** HID++ 2.0: `11 ix FF <feature idx> <fn|sw> <err> ...`. Hanya dipakai untuk mengenali balasan error
  (tidak mengirim apa pun).

## Deteksi & ping

- **[PEMBANDING S9]** PID receiver: Unifying `C52B`, `C532`; Nano `C534`; Lightspeed `C539`, `C53A` (Powerplay), `C53F`,
  `C541`, `C543`, `C545`, `C547`, `C54D`; Bolt `C548`. Mouse kabel (mouse wireless via kabel USB): `C081` G900,
  `C082` G403, `C086` G903, `C087` G703, `C088` G Pro, `C08A` MX Vertical, `C08D` G502 Lightspeed, `C090` G703 Hero,
  `C091` G903 Hero, `C094` Pro X Superlight, `C095` G502 X Plus, `C098` G502 X Lightspeed, `C09A` G Pro 2 Lightspeed,
  `C09B` Pro X Superlight 2. (Deteksi hanya mendaftar path; tidak mengirim.)
- **[TERBUKTI S3/S6]** Ping = IRoot `getProtocolVersion(0, 0, pingData)`: `10 ix 00 1<sw> 00 00 <ping>`. Jawaban
  `[protocolNum, targetSw, pingData]`; protocolNum ≥ 2 = HID++ 2.0. Device HID++ 1.0 menjawab error 0x8F.
  Logitech sendiri memindai device index dengan ping (log S3: `10 00..08 00 10 00 00 AA`). Driver hanya ping 1..6
  (receiver) atau 0xFF (kabel). Ping data diganti tiap kali (S6: "random nonzero value").
- **[TERBUKTI S3/S6]** `getFeature(featureId)`: `10 ix 00 0<sw> <id MSB> <id LSB> 00` → `[index, type, version]`,
  index 0 = tidak ada. Log S3: `10 02 00 0E 00 03 00` → `11 02 00 0E 03 00 ...`.
- **[TERBUKTI S4]** Notifikasi receiver: `10 ix 41 r0 r1 r2 r3` device connection (r1 bit6 = link tidak tersambung),
  `10 ix 40 ...` disconnection. Driver memakainya untuk status "merespon".

## Fitur yang dipakai

| Fitur | Fungsi | Frame | Status |
|---|---|---|---|
| 0x0005 nama & tipe | 0 getDeviceNameCount, 1 getDeviceName(charIndex), 2 getDeviceType | baca | [TERBUKTI S3/S6] |
| 0x1000 baterai | 0 GetBatteryLevelStatus → `[level %, next level, status]`; event 0 sama | baca | [TERBUKTI S3] |
| 0x2202 Extended Adjustable DPI | 1 getSensorCapabilities(0), 2 getSensorDpiRanges(0, X, reqIdx), 5 getSensorDpiParameters(0), **6 setSensorDpiParameters(0, dpiX, dpiY, lod)**; event 0 | baca + tulis | [TERBUKTI S7] |
| 0x8060 Report Rate | 0 GetReportRateList (bit n = n+1 ms), 1 GetReportRate (ms), **2 SetReportRate(ms)** | baca + tulis | [TERBUKTI S8] |
| 0x8061 Extended Adjustable Report Rate | 1 getActualReportRateList, 2 getReportRate(connType), **3 setReportRate(code)**; event 0 | baca + tulis | [TERBUKTI S8] |
| 0x2201 Adjustable DPI (dipakai kalau 0x2202 tidak ada) | 1 GetSensorDPIList(0), 2 GetSensorDPI(0), **3 SetSensorDPI(0, dpi MSB, dpi LSB)** | baca + tulis | [TERBUKTI S10] |
| 0x1004 Unified Battery (dipakai kalau 0x1000 tidak ada) | 1 GetStatus → persen | baca | [TERBUKTI S10] |

Detail yang dipakai kode:
- 0x0005 tipe: 0 keyboard, 1 remote, 2 numpad, **3 mouse**, 4 trackpad, **5 trackball**, 6 presenter, 7 receiver ...
  Driver hanya mengambil tipe 3 dan 5.
- 0x1000 status: 0 discharging, 1 recharging, 2 final stage, 3 complete, 4 slow, 5..7 error. Level 0 = tidak diketahui.
- 0x2202 nilai DPI 16 bit MSB dulu, 1..57343. Rentang: nilai, lalu `111x xxxx xxxx xxxx` = step ke nilai berikutnya,
  `0x0000` = akhir; satu nilai bisa terbelah di dua balasan (contoh resmi). Payload balasan getSensorDpiRanges:
  `sensorIdx, direction, reqIdx, ranges(13 byte)`. setSensorDpiParameters: `sensorIdx, dpiX(2), dpiY(2), lod`;
  dpiY wajib 0 kalau Y tidak didukung (flags bit0 dari getSensorCapabilities); hanya berlaku di **host mode**,
  error NOT_ALLOWED (5) kalau device sedang di mode onboard profile. lod: 0 tidak didukung, 1 LOW, 2 MEDIUM, 3 HIGH
  (dokumen S7); dipilih user kalau flags bit1 (lodSupported) menyala, selain itu ditulis balik seperti dibaca.
- 0x8060 "This function can be called only in host mode". 0x8061: code 0=125 Hz, 1=250, 2=500, 3=1 k, 4=2 k, 5=4 k,
  6=8 k; connType 0 kabel, 1 Lightspeed; "values can be lost after power cycle" (tidak permanen).

Contoh frame yang diuji di `logitech.rs` (test `frames_match_logitech_log`, `documented_layouts`, `dpi_ranges_from_doc`, `options_plus_frames`):

```
ping dev 2 (log S3)          10 02 00 10 00 00 AA
getProtocolVersion (log S3)  10 02 00 1E 00 00 AA  ->  11 02 00 1E 02 00 AA 00..
getFeature 0x0003 (log S3)   10 02 00 0E 00 03 00  ->  11 02 00 0E 03 00 ..
slot kosong (log S3)         10 01 00 10 00 00 AA  ->  10 01 8F 00 10 09 00
set DPI 1600 (layout S7)     11 FF <fi> 6A 00 06 40 00 00 <lod> 00..
set 1 kHz 0x8061 (S8)        10 01 <fi> 3A 03 00 00
set 1 ms 0x8060 (S8)         10 01 <fi> 2A 01 00 00
```

## Yang TIDAK dikirim (whitelist menolaknya)

- getFeature untuk fitur di luar `FEATURES` (tabel di atas + 0x1B04, 0x2110, 0x2111, 0x2121, 0x2230, 0x8100, 0x19B0), jadi DFU
  (0x00C0..0x00D0), pindah host (0x1814), pairing (register receiver 0xB2), reset, kalibrasi DPI, LED DPI tidak pernah
  bisa disentuh.
- 0x8100 hanya fn 1 (mode) dan fn 2 (baca mode). Fungsi yang menyentuh memori profil (fn 5..9) dan ganti profil (fn 3) ditolak.
- 0x1B04: tombol kiri (80) dan kanan (81) tidak pernah diubah; hanya remap native, tanpa divert; fn 4 ke atas ditolak.
- Register HID++ 1.0 receiver: tidak ada akses sama sekali (tidak perlu untuk v1).
- 0x2201 GetSensorCount (fn 0), SetSensorDPI bentuk 4 byte (dengan `dpiLevel`), 0x1004 fn 0 / fn 2, dan seluruh 0x1001:
  tidak dikirim (lihat di bawah).

## Detail S10 (Options+ agent)

### 0x2201 Adjustable DPI [TERBUKTI S10]

Alamat di `logioptionsplus_agent.exe` (image base 0x140000000), dicocokkan dengan string log masing-masing fungsi:

| Fungsi Options+ | Alamat | Nomor fungsi | Parameter | Balasan yang dibaca |
|---|---|---|---|---|
| GetSensorCount | 0x140BD3AC0 | 0 | – | `[0]` = jumlah sensor |
| GetSensorDPIList(index) | 0x140BD3C10 | 1 | `[index]` | `[0]` harus = index; lalu pasangan u16 MSB dulu mulai `[1]`: `0x0000` = akhir, byte tinggi `0xE0` = step (byte rendah), selain itu nilai DPI; berhenti juga di ujung payload |
| GetSensorDPI(index) | 0x140BD3E70 | 2 | `[index]` | `[1..3]` = DPI sekarang (MSB dulu), minimal 3 byte |
| GetDefaultDPI(index) | 0x140BD4010 | 2 | `[index]` | `[3..5]` = DPI default |
| SetSensorDPI(index, dpi[, dpiLevel]) | 0x140BD41E0 | 3 | versi fitur < 2: `[index, dpi MSB, dpi LSB]`; versi ≥ 2: `[index, dpi MSB, dpi LSB, dpiLevel]` | – |

Driver memakai sensor 0 saja dan hanya bentuk 3 byte; whitelist menolak SetSensorDPI kalau versi 0x2201 ≥ 2 (arti
`dpiLevel` belum diketahui). Frame: `10 ix fi 1A 00 00 00` (list), `10 ix fi 2A 00 00 00` (get),
`10 ix fi 3A 00 06 40` (set 1600).

### 0x1004 Unified Battery [TERBUKTI S10, sebagian]

Kelas `devio::Feature1004UnifiedBattery`, vtable antarmuka (subobject +0xB8) 0x1433C7838:

| Method | Alamat | Nomor fungsi | Balasan yang dibaca |
|---|---|---|---|
| (kapabilitas) | 0x140B800C0 | 0 | `[0]`, `[1]`, dan `[2]` kalau versi fitur ≥ 3 |
| (status) | 0x140B80240 | 1 | `[0]` state of charge %, `[1]` bitmap level (bit0→0, bit1→1, bit2→2, bit3→3), `[2]` ChargingStatus, `[3]` ExternalPowerStatus, `[4]` FastCharging (versi ≥ 4), `[5]` RemovableBattery (versi ≥ 5) |
| (tanpa parameter/balasan) | 0x140B80460 | 2 | – |

Nama enum dari RTTI binder: `BatteryLevel, ChargingStatus, ExternalPowerStatus, FastChargingStatus, RemovableBatteryStatus`.
Driver hanya memakai fn 1 dan byte `[0]` (persen, 1..100). **[DUGAAN]** arti tiap nilai ChargingStatus belum ditemukan di
kode pemakai, jadi status "mengisi" dari 0x1004 belum dipakai.

Audit 2026-12-15 (B, Logitech), tanpa byte baru:
- "Mengisi" = mouse di kabel: `with_cable` meng-OR-kan kabel ke baterai 0x1004 dan 0x1000 (bacaan dan event 0x1000).
- Saat di receiver, `plug_changed` juga memperhatikan PID kabel Logitech (daftar `WIRED`) yang baru masuk dan sudah punya
  koleksi HID++: worker reconnect, kabel dicoba dulu. PID kabel yang sudah dicoba saat connect tidak dihitung lagi sampai
  dicabut (tidak ada loop reconnect).
- Event 0x1004 (software id 0, fungsi apa pun): layout payload-nya belum terbukti, jadi event hanya memicu GetStatus
  (fn 1, sudah di whitelist) lagi di `pump`.
- `rate_idx` 0 di permintaan = KEEP: polling tidak dicek, tidak ditulis, tidak dibandingkan saat read-back.
- connect tanpa mouse: `State.error` berisi alasan (`Miss`: interface HID++ tidak ada / tidak bisa dibuka / hanya
  keyboard / "receiver ada, mouse tidak menjawab (tidur?)"). Kalau mouse Logitech sedang tampil terhubung, connect
  mengembalikan `Failed` (tetap terhubung, tidak merespon) supaya tidak muncul "Mouse terputus" palsu; selain itu `Absent`.
- read_all / apply tanpa balasan sama sekali: "mouse tidak menjawab (tidur?)", bukan "butuh fitur HID++ 0x2201".

### 0x1001 Battery Voltage [TERBUKTI S10, tidak dipakai]

`devio::Feature1001BatteryVoltage` 0x140B7EED0: fn 0, balasan `[0..2]` = milivolt (MSB dulu), `[2]` bit7, bit4, bit3 dan
bit0..2 disimpan sebagai field terpisah (arti belum ditemukan). Mengubah milivolt ke persen butuh tabel per mouse
(folder Logitech S2 punya contoh "240 mAh battery - soc conversion table.txt" untuk satu jenis baterai), jadi 0x1001 tidak
dikirim di v1.

### Polling rate mouse lama

Options+ hanya punya 0x8060 dan 0x8061 (string `Feature8060ReportRate`, `Feature8061ExtendedAdjustableReportRate`); keduanya
sudah dipakai. Tidak ada fitur polling lain yang ditemukan.

## Pemetaan ke model Wispmouse

- DPI aktif = 1 stage (`dpi_count 1`, `active_stage 1`, `dpi[0]`), stage lain 0.
- `rate_idx` = code 0x8061 + 1 untuk `[125, 250, 500, 1000, 2000, 4000, 8000]`; daftar per koneksi dibaca dari mouse (0x8061 fungsi 1
  dengan parameter koneksi, cadangan fungsi 0). 8000 Hz hanya kalau mouse sendiri menyebutnya, dan tidak pernah untuk model
  yang belum dikenal; 0 = tidak diketahui. Rate yang tidak ada di
  daftar device ditolak sebelum dikirim.
- `Firmware.model` = nama dari 0x0005, `max_dpi` = nilai tertinggi rentang 0x2202 (atau daftar 0x2201).
- Caps dibuat per mouse dari jawaban mouse itu sendiri (`Can` → `caps_for`): arah scroll, tombol, dan tiap extra hanya
  muncul kalau fiturnya dilaporkan. Semua mouse tetap ber-id `logitech`, jadi extra dari preset mouse Logitech lain
  yang tidak ada di mouse ini dilewati, bukan error.
- Macro, autoclick onboard, lampu, profil onboard, reset: tidak ada. `verified: false` sampai dites di mouse Logitech asli.

## Putaran 3 (2026-12-16): fitur Options+ yang disimpan di mouse

Sumber: S10 (unduhan yang sama, sha256 `d26fb48f5ea0c219d3657fa51c7e9ec0f24d0562f61a4eed4b6159acb0540b8e`), statis saja.
Alamat di `logioptionsplus_agent.exe`. Belum ada satu byte pun dikirim ke mouse Logitech asli.

### Frame yang dipakai driver [TERBUKTI S10]

| Fitur | Baca | Tulis | Nilai |
|---|---|---|---|
| 0x2110 SmartShift | fn 0 → `[mode, autoDisengage]` (0x140BCB040) | fn 1 `[mode, autoDisengage]` (0x140BCB170, penulis setting 0x1411761E0) | mode 1 = bebas (freespin), 2 = bergerigi (ratchet) |
| 0x2111 SmartShift + kekuatan | fn 0 → `[bit0 kekuatan bisa diatur, default autoDisengage, default kekuatan, maks]` (0x140BCB6E0); fn 1 → `[mode, autoDisengage, kekuatan]` (0x140BCB850) | fn 2, 3 byte yang sama (0x140BCB990, penulis 0x141190120) | kekuatan 1..100 |
| 0x2121 HiRes wheel | fn 0 → `[pengali, flags, ratchet/putaran, diameter]`, flags bit0 priority, bit1 rate, bit2 ratchet switch, **bit3 bisa dibalik**, bit4 analytics (0x140BCD0F0 + log 0x141169660); fn 1 → `[bit0 diverted, bit1 hi-res, bit2 terbalik, bit3 analytics; priority; rate]` | fn 2, 3 byte yang sama | "Natural" = terbalik 1 (0x141226340 → 0x14116B710 → 0x14116AE30) |
| 0x2230 Angle snapping | fn 0 → `[1 = nyala]` (0x140BD7810) | fn 1 `[0/1]` (0x140BD7950) | |
| 0x8100 mode profil | fn 2 → `[mode]` | fn 1 `[mode]` | 1 = onboard, 2 = host |
| 0x19B0 Haptic | fn 0 (`[2] == 1` → daftar level 25/50/75/100); fn 1 → `[bit0 nyala, bit1 hemat daya; level]` | fn 2, 2 byte yang sama (`_apply_haptic_config` 0x1412BC7B0) | |
| 0x1B04 Special keys | fn 0 jumlah; fn 1 (idx) → `[cid u16, task u16, flags, posisi, grup, gmask, flags2 bit0 = raw XY]`; fn 2 (cid) → `[cid u16, flags bit0 = diverted, remap u16, flags2]` | fn 3 `[cid u16, 0x02 (+0x20 kalau raw XY), target u16, 0x08]` (`_remap` 0x1411BCA60) | kembali ke fungsi asli = target cid itu sendiri (`_undivert` 0x1411BD490) |

- SmartShift: 0xFF = mati. Sensitivitas Options+ 0..100 % → `speed = round(persen * -46 / 100) + 50`, jadi 0 % = 50 dan
  100 % = 4. Wispmouse menawarkan ke-47 nilai itu dengan label persennya (test `smartshift_percent`).
- CID bernama di Options+ (0x14123A220): 80 Left, 81 Right, 82 Wheel, 83 Back, 86 Forward, 195 Thumb, 196 Top, 253 Change
  pointer speed. Wispmouse mengubah slot tengah/back/forward saja, dengan lima target 80, 81, 82, 83, 86.
- **[DUGAAN, hanya mempersempit]** grup/gmask: tombol hanya ditawari target yang bit grupnya (`1 << (grup - 1)`) ada di gmask
  tombol itu. Belum terlihat Options+ memeriksa ini; kalau tafsirnya salah, pilihan yang muncul kurang atau ditolak mouse,
  dan read-back menangkapnya.
- Semua tulisan = baca dulu, ubah satu field, tulis, baca balik. Nilai yang tidak dikenal tampil "?" dan tidak ditulis.
- `fresh_settings` membaca mouse tepat sebelum perubahan dari jendela/tray; `device::rebase` mengambil field yang tidak disentuh
  user dari bacaan itu, dan `apply_settings` memakai bacaan yang sama (maks. 1 s) sebagai pembanding, jadi field itu tidak
  ditulis. Preset/riwayat (tanpa bacaan segar) menulis semua nilainya. Tombol: `key_plan` dibandingkan dengan yang tampil.
- Setelah mouse tidur atau link berubah (balasan hilang, notifikasi 0x40/0x41): setting dan tombol dibaca ulang SEKALI di tick
  baterai berikutnya (`refresh_model`, atau ping untuk mouse tanpa fitur baterai), event `Reread`, tanpa tulisan.
- Arah scroll yang gagal dibaca = tidak diketahui: `scroll_reverse` hilang dari caps sampai terbaca lagi dan tidak ditulis;
  `Settings` memakai arah terakhir yang terbaca di sambungan ini.
- `read_all` berhenti setelah satu permintaan tanpa balasan yang diikuti ping tanpa balasan (mouse tidur); State lama
  dipertahankan. Kalau ping dijawab, hanya permintaan itu yang dilewati.
- Mode host ditulis sebelum DPI/LOD/polling, mode onboard paling akhir.
- Tombol: isi asli dicadangkan ke `mouse-backup/logitech-tombol-*.json` sebelum tulisan pertama; kalau gagal, semua tombol
  di rencana itu dikembalikan. Tombol yang sedang di-divert (dipegang Options+/G HUB) tampil "?" dan tidak ditulis.
- Setting yang hilang: hanya polling 0x8061 yang terdokumentasi ("can be lost after power cycle or right after leaving the
  host mode", S8), jadi pindah ke mode onboard juga bisa menghapusnya. **[DUGAAN]** untuk remap, SmartShift, arah scroll,
  haptic, DPI, LOD, dan angle snapping: belum ada bukti hilang atau tersimpan. **[DUGAAN]** Options+ menulis ulang settingnya
  saat mouse tersambung: tidak ada alamat kode yang dicatat, jangan jadi dasar rancangan. Perlu tes per field di mouse asli.
- Belum terbukti: membaca nomor unit (0x0003) dan tanda "baru dinyalakan" (calon: 0x1D4B). Dokumen resminya ada di S2
  (`x0003_device_information_v4.pdf`, `x1d4b_wireless_device_status_v0.pdf`), isinya belum dicatat.

### Fitur resmi Options+ untuk mouse yang didukung

Dari `devices_initial.json` (47 entri mouse) dan `default_configurations.json` (teks biasa). 54 dari 55 file
`data/devices/*.json` terenkripsi dan sengaja tidak dibuka.

| Fitur | Mouse | Di Wispmouse |
|---|---|---|
| Baterai, DPI | semua | ada |
| SmartShift, sensitivitas, mode roda, kekuatan gerigi | keluarga MX Master, MX Anywhere 3 | ada |
| Arah scroll | mouse dengan 0x2121 yang bisa dibalik | ada |
| Haptic | MX Master 4 | ada (nyala, level) |
| Tombol tengah/back/forward | semua | ada, antar fungsi tombol mouse |
| Tombol gesture (195), SmartShift (196), DPI (253), tilt (91/93), Ergo (237), POP (264) | tertentu | belum: tidak ada slot/nama tombolnya di model Wispmouse |
| Roda jempol: arah, kecepatan | MX Master, M650, MX Anywhere 3 | belum, lihat bawah |
| Easy-Switch (0x1814) | multi-host | tidak: memindahkan mouse ke komputer lain |

### Dikerjakan aplikasi PC, bukan disimpan di mouse (dicatat saja)

Profil per aplikasi, Smart Actions/macro, tombol → shortcut keyboard/buka aplikasi, gesture (tombol di-divert), kecepatan roda
dan smooth scrolling, scroll roda jempol, Action Ring, Flow, precision mode (MX Ergo), kecepatan pointer Windows.

### Terbukti sebagian, sengaja tidak dibuat

| Fitur | Yang diketahui | Yang kurang |
|---|---|---|
| 0x8100 isi profil (stage DPI, tombol, macro, lampu) | nomor fungsi baca/tulis memori | layout memori tidak ada di Options+; perlu G HUB atau dokumen resmi |
| 0x8070 / 0x8071 RGB | nomor fungsi | id efek dan parameter |
| 0x8040 kecerahan | fn 1 baca u16, fn 2 tulis u16 | rentang dan arti nilainya |
| 0x2150 roda jempol | fn 1 status, fn 2 `[divert, terbalik]` | Options+ selalu memakai divert 1; efek `[0, 1]` tanpa aplikasi tidak terbukti |
| 0x2205 pointer scaling | fn 0/1 u16 | rentang nilai |
| 0x19C0 force button | sebagian frame | rentang per mouse |
| 0x19B0 hemat daya | bit1 | bit kapabilitasnya; nilainya dipertahankan |
| 0x8090, 0x2005 | nomor fungsi | arti nilainya |

### Test

Byte persis dan whitelist: `options_plus_feature_frames`, `remap_frames`, `button_choices_follow_the_mouse`,
`smartshift_percent`, `caps_follow_the_mouse`. Alur lengkap dengan mouse tiruan (`tests::Fake`, hanya di test):
`simulated_mouse_settings`, `simulated_mouse_modes_and_stale_values`, `simulated_mouse_buttons`, `simulated_plain_mouse`,
`unread_scroll_is_never_written`, `changes_from_elsewhere_stay`, `full_read_stops_when_the_mouse_sleeps`.

## Putaran 4 (2026-12-22): port dari OpenMouse

Sumber: OpenMouse mouse-protocol (AGPL-3.0). `@7f0c253`: `src/logitech/index.ts`, `src/drivers/vendors.ts` (daftar id),
`src/drivers/logitech/hidpp.ts` (`isSupported`). `@f9aa90b`: `hidpp.ts` `onDpiStageChange` (event tombol DPI).

- Id baru (kabel: G203/G102, G302/G303/G402/G502, G Pro, G403/G703/G705, MX518, G502 X, Superlight 2 DEX,
  PRO X 2 Superstrike; receiver Nano/Lightspeed tambahan). Daftarnya di `WIRED` dan `RECEIVERS`.
- Family: perangkat 046D yang tidak terdaftar dengan koleksi HID++ (FF00 / FF43) ditanya lewat ping (baca saja); hanya
  mouse (device type 3/5, atau punya fitur DPI) yang dibuka. Bootloader (0AD0/2/3/6) dan receiver C542 tidak pernah dibuka.
  Bukan mouse = ditanya lagi setelah 60 s. Model belum dikenal: hanya DPI, polling, LOD; tulisan dibaca balik dan
  dikembalikan kalau berbeda; `verified: false`.
- Tombol DPI di mouse (mode onboard): 0x8100 event 1 `[ix, fi, 0x10, stage]` → DPI dibaca sekali lewat 0x2202/0x2201,
  popup muncul kalau berubah. Tidak ada tulisan. OpenMouse menangkapnya dari G402 kabel; di sini belum dites di mouse asli.

## Putaran 5 (2026-12-22): charging, baterai tegangan, stage DPI onboard

Sumber: OpenMouse mouse-protocol (AGPL-3.0) `@f9aa90b`: `src/logitech/index.ts`, `src/drivers/logitech/hidpp.ts`,
`src/drivers/logitech/onboard-profiles.ts` (+ test dump C094 format 4 dan Superlight 2 format 7). Belum dites di mouse asli.

- 0x1004 byte [2]: 0 pakai, 1 mengisi, 2 mengisi lambat, 3 penuh, 4 gangguan. 1..3 = mengisi.
- 0x1001 fn 0: `[mV, mV, flags]`, bit 7 mengisi, bit 0..1 == 2 penuh. 0x1F20 fn 0: bit 0 valid, bit 1 mengisi. Persen dari
  kurva tegangan = perkiraan. Urutan: 0x1000, 0x1004, 0x1001, 0x1F20.
- 0x8100 (hanya baca, saat mode onboard): getInfo (fn 0), getOnboardMode (2), getCurrentProfile (4), memoryRead (5: sektor
  pengguna, 16 byte), getCurrentDpiIndex (0xB). Stage ditampilkan hanya kalau format 2..8/10, sektor ada di directory
  dan CRC-16/CCITT-FALSE cocok; kalau tidak, satu DPI seperti dulu. Format 6..8: stage 5 byte mulai 0x04; lainnya 2 byte
  mulai 0x03. Slot kosong / FFFF bukan stage.
- setCurrentDpiIndex (0xC): pindah stage aktif, tidak disimpan. Nilai dan jumlah stage belum bisa diubah
  (`dpi_readonly`): itu butuh tulis flash, hanya lewat "Simpan permanen" di versi berikutnya.
- memoryAddrWrite / memoryWrite / memoryWriteEnd (6, 7, 8) dan setCurrentProfile (3) tetap ditolak whitelist.
- C094 lewat kabel: 0xFF bisa menjawab tanpa sensor (OpenMouse `hidpp.ts` resolveDeviceIndex, dikonfirmasi di PRO X
  Superlight asli). Sekarang 0xFF hanya dipakai kalau ada fitur DPI; kalau tidak, dicoba index 1.
- Kalau stage tidak terbaca saat mode onboard, aplikasi menampilkan langkah yang gagal (fungsi, format profil, ukuran
  sektor, CRC) supaya bisa disalin pemilik mouse.

## Putaran 6 (2026-12-22): hasil audit

- Model tak dikenal (`unknown`) tidak membaca profil: satu DPI, tidak dikunci.
- Pembacaan stage tidak dijawab tetapi ping dijawab: satu DPI seperti dulu, profil tidak dibaca lagi sampai connect
  berikutnya. Ping juga tidak dijawab = tidur, State tidak diubah.
- Preset satu DPI yang pindah ke "Dari PC" dari mode onboard: DPI preset ditulis sesudah pindah (dibandingkan dengan DPI
  sensor, bukan stage 1). Kembali ke onboard dengan daftar stage: stage aktifnya dipilih lagi.
- Persen dari tegangan lebih kasar lagi saat mengisi (tegangan naik).
- DPI live saat onboard: OpenMouse (`hidpp.ts` ensureHostControl) menyebut mouse yang dicolok kabel menerima tulis
  0x2201 saat masih onboard; lewat receiver ia pindah ke host dulu. Tidak ada bukti khusus C094. Kunci tetap dipakai.

## Putaran 7 (2026-12-22): laporan Logitech (hanya baca)

Command Tauri `mouse_report` (dulu `logitech_report`; `Cmd::Report`, `Driver::diagnose`), hanya dari klik user. Isi: versi, koneksi, PID,
model (0x0005), index + versi fitur, baterai mentah + hasil, DPI sensor, mode, getInfo, profil & slot DPI aktif,
directory, sektor profil aktif (hex) + CRC.

- Tambahan whitelist: getFeature untuk 0x8070, 0x8071, 0x8090, 0x8110 saja; fungsi fitur itu tidak pernah dikirim.
- Tidak ikut: serial, unit id, path perangkat, nama user; byte nama profil (0xA0..0xCF) diganti "..".
- Format profil di luar 2..8/10: letak nama tidak diketahui, hanya byte 0x000..0x09F yang ditulis.
- Satu jawaban hilang = satu baris "tidak dijawab"; ping juga tidak dijawab = laporan berhenti.

## Putaran 8 (2026-12-22): simpan stage DPI ke profil (format 4, Superlight)

Ditawarkan hanya untuk profil format 4 pada PID C094 atau "PRO X Wireless" di receiver C547 (`Logitech::writable`).
Cap `save_permanent` + `stages_on_save`; `dpi_readonly` tetap, jadi Terapkan, preset dan aturan per-aplikasi tidak
menulis flash. Ditulis hanya dari "Simpan permanen di mouse" (`Driver::save_draft`).
**Belum pernah dicoba menulis di mouse asli**; yang terbukti di mouse teman hanya membaca.

Field (OpenMouse `encodeDpiStages`): byte 0x01 stage bawaan, 0x02 stage shift (indeks slot 0..4), 0x03.. lima DPI
u16 LE, slot tidak dipakai = 0. CRC-16/CCITT-FALSE di 2 byte terakhir. Byte lain dibiarkan seperti dibaca.

| Fungsi 0x8100 | Frame | Parameter |
|---|---|---|
| 6 memoryAddrWrite | long | 0, sektor, 0, 0, panjang u16 BE |
| 7 memoryWrite | long | 16 byte (sisa potongan terakhir 0xFF) |
| 8 memoryWriteEnd | short | - |

Whitelist: fn 6/7/8 hanya lolos selama `write_sector` (`Feats::write` = nomor sektor pengguna 1..jumlahSektor-1).
Sektor 0 (directory), sektor ROM, offset selain 0, fn 3, factory reset, DFU, pairing tetap ditolak.

Urutan: baca ulang profil (CRC wajib benar; beda dari yang ditampilkan = batal) → cek nilai terhadap daftar DPI mouse
(0x2201) → tolak baterai < 15% atau tidak terbaca → cadangan `mouse-backup/logitech-profil-*.json` → tulis → baca balik.
Yang dibaca balik yang menentukan, bukan balasan tulis: sama dengan yang ditulis = berhasil (lalu setCurrentDpiIndex ke
stage aktif, karena mouse menyimpan nomor slot lama walau stage-nya sudah dihapus); sama dengan isi lama = utuh; lain =
tulis lagi isi lama dan baca balik. Mouse tidak menjawab: ditunggu beberapa detik (ping), lalu dibaca lagi; tetap diam =
hasil dilaporkan tidak diketahui.

Balasan fn 6/7/8 ditunggu sampai 6000 ms (`FLASH_TIMEOUT`, sama dengan OpenMouse), perintah lain 800 ms.

Sumber: OpenMouse mouse-protocol @f9aa90b, `src/drivers/logitech/hidpp.ts` (writeProfileSector, writeActiveProfile),
`src/drivers/logitech/onboard-profiles.ts` (encodeDpiStages, validateDpiStagePlan).

## Putaran 9 (2026-12-22): tombol, G-Shift, macro, nama dan profil aktif (format 4, Superlight)

Syarat sama dengan Putaran 8, ditambah mouse tanpa 0x1B04. Cap `buttons_on_save`; isi profil dikirim ke jendela lewat
`State.stored` (rev, nama, profil aktif/nonaktif, lapis G-Shift) dan kembali sebagai `Draft`. Hanya Simpan permanen yang
menulis. **Belum pernah dicoba menulis di mouse asli**; sektor selain 1 milik mouse teman belum pernah dibaca.

### Record tombol (4 byte; utama 0x20.., G-Shift 0x60..; 5 record pertama = kiri, kanan, tengah, belakang, depan)

| Record | Arti |
|---|---|
| 80 01 00 mm | tombol mouse (mm = 01 kiri, 02 kanan, 04 tengah, 08 back, 10 forward) |
| 80 02 mod key | tombol keyboard + modifier HID |
| 80 03 hi lo | consumer usage (media) |
| 90 ff 00 00 | 03 DPI+, 04 DPI-, 05 putar DPI, 06 DPI bawaan, 07 DPI shift, 08/09/0A profil, 0B G-Shift |
| 00 ss 00 00 | macro di sektor ss |
| FF FF FF FF | nonaktif |

Record yang tidak diubah dibiarkan byte demi byte. Lapis utama wajib menyisakan satu Klik kiri.

### Macro (macro format 1)

`43 mod key` tekan, `44 mod key` lepas, `40 hi lo` jeda ms, `02` ulang selama ditahan, `FF` selesai; sisa FF, CRC di
akhir. Hanya ditawarkan dan ditulis bila getInfo byte 2 (macro format) = 1; mouse teman melaporkan 1. Hanya tombol keyboard (klik mouse di dalam macro tidak terbukti di sumber). Mode: sekali dan tahan. Toggle tidak
bisa disimpan. **Sequence belum dibuat**: macro aplikasi hanya punya satu daftar event.

Sektor tujuan: nomor di atas jumlah profil dan di bawah jumlah sektor, tidak ada di directory, tidak ditunjuk tombol
profil mana pun (aktif atau tidak), dan kosong atau macro lama tulisan aplikasi (dicocokkan dengan
`logitech-macro.json`). Sektor yang sedang ditunjuk tidak pernah ditimpa. Slot macro aplikasi yang sama = satu sektor.
Kalau directory atau salah satu profil terdaftar tidak cocok CRC-nya (dan tidak kosong), tidak ada sektor yang bisa
dibuktikan kosong: simpan macro ditolak.

### Nama, profil aktif

- Nama: UTF-16LE di 0xA0..0xCF, maksimal 23 unit; kosong = FF. Karakter di luar BMP (emoji) ditolak.
- Aktif/nonaktif: **dimatikan di v1.0.7** (`DIRECTORY_WRITES = false`; draft yang mengubahnya ditolak, izin sektor 0
  tidak pernah dibuka). Aplikasi hanya menampilkan profil mana yang aktif dan memilih di antara yang aktif. Kodenya tetap
  ada: byte ke-3 entri directory (sektor 0), CRC dihitung ulang. Ditolak bila CRC directory tidak cocok,
  profil yang diaktifkan CRC-nya tidak sah, atau profil yang sedang dipakai dinonaktifkan.
  Byte-nya sama dengan OpenMouse setDirectoryEnabled, tapi OpenMouse sendiri mencatat urutan tulisnya **belum
  diverifikasi di hardware** (komentar setProfileEnabled). Jangan dianggap terbukti di mouse.
- Pindah profil: fn 3 setCurrentProfile (volatile), hanya ke profil yang aktif, lewat grant `Feats::choose`.

Whitelist: fn 6/7/8 hanya untuk satu sektor yang sedang diizinkan (`Feats::write`, tidak pernah 0); directory punya izin
sendiri (`Feats::directory`). Sektor ROM (byte tinggi bukan 0) tidak pernah bisa ditulis.

`State.stored.rev` = nomor sektor profil + CRC isi profil dan flag aktif directory. Draft dengan rev berbeda dari bacaan
baru ditolak sebelum menulis apa pun.

Urutan tulis: sektor macro, directory (kalau dinyalakan), profil (terakhir); semua dicadangkan dulu, tiap sektor ditulis lalu dibaca balik.
Kalau satu langkah gagal, semua sektor yang sudah ditulis dikembalikan dengan urutan terbalik, dan pesan menyebut sektor
yang belum terkonfirmasi. Satu pengecualian: kalau isi profil tidak diketahui (mouse diam), sektor macro baru dibiarkan,
supaya tombol tidak menunjuk sektor kosong.

### Cadangan dan cara mengembalikannya

Setiap sektor yang akan ditulis dicadangkan dulu ke `%APPDATA%\com.wispmouse\mouse-backup\logitech-profil-<waktu>.json`:

    {"mouse": "logitech", "model": "PRO X Wireless", "time": ..., "sector": 1, "bytes": "0101009001..."}

`bytes` = seluruh sektor (255 byte untuk Superlight) dalam hex, termasuk CRC di dua byte terakhir. Isi yang sama tidak
dicadangkan dua kali. Pesan error menyebut path cadangannya.

Aplikasi belum punya tombol "kembalikan cadangan". Dengan tangan (**belum pernah dicoba di mouse asli**; perlu izin pemilik
mouse, mouse menyala dan baterai cukup, Wispmouse dan G HUB ditutup):

1. Baca dulu sektor itu (fn 5) dan bandingkan. Sama dengan cadangan = tidak perlu menulis.
2. Kirim ke interface vendor receiver (usage page 0xFF00). Contoh untuk Superlight di Lightspeed (device index 01,
   0x8100 di index 07), sektor `ss`:
   - `11 01 07 6A 00 ss 00 00 00 FF` + sepuluh byte 00 (alamat, panjang 255)
   - 16 kali `11 01 07 7A` + 16 byte berikutnya dari `bytes` (potongan terakhir 15 byte + `FF`)
   - `10 01 07 8A 00 00 00` (selesai)
   Tunggu balasan tiap frame, sampai 6 detik. Balasan `8F` atau `FF` = ditolak: berhenti.
3. Baca lagi seluruh sektor dan bandingkan byte demi byte.

Kalau lebih dari satu sektor: profil (sektor 1..5) dulu, baru sektor macro. Jangan menulis sektor 0 atau sektor ROM. Kalau
ragu, tulis ulang profilnya lewat G HUB: hasilnya profil G HUB, bukan salinan persis cadangan.

Sumber: OpenMouse @f9aa90b, `onboard-profiles.ts` (ACTION_RECORDS, encodeButtonAssignment, encodeMacroSector,
encodeProfileName, setDirectoryEnabled, isBlankSector), `hidpp.ts` (writeActiveProfile, setCurrentProfile,
setProfileEnabled).

## Putaran 10 (2026-12-22): nama model

Nama yang tampil diambil dari tabel `MODELS`, dicari berurutan:

1. id produk dari **0x0003 getDeviceInfo (fn 0)**: byte 6 = jalur yang dimiliki mouse (0x01 Bluetooth, 0x02 Bluetooth LE,
   0x04 nirkabel, 0x08 USB), byte 7..12 = satu id dua byte per jalur, berurutan. Superlight 1: `0C`, `40 93 C0 94 00 00`.
   Byte 1..4 (unit id, unik per mouse) dibuang, tidak disimpan, tidak masuk laporan. fn 2 (nomor seri) tetap ditolak.
2. PID mouse sendiri, kalau lewat kabel atau Bluetooth (PID receiver tidak pernah dipakai).
3. "PRO X Wireless" tanpa id produk = PRO X Superlight. Kalau id-nya terbaca tapi tidak dikenal, nama aslinya yang tampil.
4. Selain itu: nama yang disebut mouse sendiri (0x0005), apa adanya.

Superlight 1 memang menyebut dirinya "PRO X Wireless". `writable()` dan cadangan tetap memakai nama asli itu, bukan nama
tampilan; dikenali namanya tidak membuka simpan ke memori. Superlight 2 SE, G304/G305, G502 Hero SE dan MX Master 3/3S for Mac
berbagi id dengan model lain, jadi dibedakan dari nama aslinya (`VARIANTS`).

`caps.models` = model yang punya sesuatu untuk diatur (DPI 0x2201/0x2202 atau tombol 0x1B04), ditambah satu baris umum. Model
yang hanya dikenali namanya (M150, M185 lama, M215, M310, M325, M345, M515, M525, M545, M560) tidak masuk daftar itu.
Semuanya belum dites di mouse asli oleh aplikasi ini (`verified: false`).

Bluetooth: PID B0xx lewat jalur "Logitech tak terdaftar" (pengaturan dasar saja). Dulu tertulis "Kabel USB" dan dianggap
sedang dicas; sekarang "Bluetooth".

Tidak dipakai karena belum pasti: C077 (libratbag: MX Vertical, usb.ids hanya "Mouse"), 4091 (mouse tanpa nama jelas),
PRO X 3 Superstrike dan G PRO 2 Lightspeed nirkabel (id nirkabelnya tidak ditemukan). Mouse HID++ 1.0 (G500, G700, M570
lama, dst.) tidak didukung driver ini.

Sumber (fakta id dan nama saja): laporan perangkat Solaar (`docs/devices` dan laporan di issue-nya), libratbag
`data/devices`, tabel Linux `hid-logitech-hidpp`, usb.ids, OpenMouse @f9aa90b (`src/logitech/index.ts`, `hidpp.ts`
readIdentity). G HUB tidak perlu dibongkar untuk ini.

## Putaran 11 (2026-12-24): G PRO Wireless dan G703 (format 3)

Dari dua laporan Wispmouse 1.0.10 milik teman (keduanya lewat kabel, mode onboard):

| | G PRO Wireless (C088, nirkabel 4079) | G703 (C087, nirkabel 4070) |
|---|---|---|
| Nama sendiri | `G Pro Wireless Gaming Mouse` | `G703 Wired/Wireless Gaming Mouse` |
| getInfo 0x8100 | `01 03 01 05 01 08 10 00 FF`: 5 profil, 8 tombol, 16 sektor x 255 byte | `01 03 01 03 01 06 10 01 00`: 3 profil, 6 tombol, 16 sektor x 256 byte |
| Angle snapping 0x2230 | tidak ada | ada |
| 0x1B04, 0x8061, 0x8071, 0x1004 | tidak ada | tidak ada |

Mouse yang boleh ditulis memorinya ada di satu tabel, `BOARDS` (logitech.rs): PID kabelnya, atau di belakang receiver
Lightspeed nama sendiri DAN id produk 0x0003 yang memuat PID itu; format dan jumlah tombol juga harus cocok. G703 Hero (C090)
tidak ikut: id dan formatnya lain.

### Sektor profil format 3

Sama dengan format 4 untuk bagian yang dipakai: byte 0 polling dalam ms, 1 stage bawaan, 2 stage shift, 3..12 lima DPI
(u16 LE, 0 = kosong), 0x20 tombol, 0x60 G-Shift, 0xA0 nama, CRC-16 di dua byte terakhir (juga saat sektornya 256 byte).
Byte 0x11 (angle snapping bawaan) dan 0xE6 ke atas tidak disentuh. Macro format 1, sama dengan Superlight.

Urutan record: kiri, kanan, tengah, belakang, depan, tombol DPI, lalu (G PRO Wireless saja) belakang kanan dan depan kanan.
Byte ke-4 record DPI tidak berarti: tombol DPI G703 aslinya `90 05 00 08`. Record yang tidak diubah tetap byte aslinya.

### Polling ikut profil

Selama mode onboard, 0x8060 SetReportRate ditolak (error 0x02), jadi polling diubah di byte 0 profil lewat "Simpan permanen"
(`Onboard::rate_on_save`). Terapkan, tray, preset, dan hemat baterai tidak menyentuhnya. Di "Dari PC" polling diatur langsung.

### Lampu di profil

Dua record 11 byte: 0xD0 logo, 0xDB lampu DPI.

| Efek | Record |
|---|---|
| Mati | `00` x 11 |
| Statis | `01 R G B 00..` |
| Spectrum | `03 00 00 00 00 00 periodeHi periodeLo kecerahan 00 00` |
| Breathing | `0A R G B periodeHi periodeLo bentuk kecerahan 00 00 00` |

Kecerahan 0 = 100 %. Periode dalam ms; kecepatan 1..7 = 20000, 12000, 8000 (bawaan), 5000, 3000, 2000, 1000. Efek dipakai
bersama, warna sendiri-sendiri; kalau kedua record berbeda, nilainya tampil "?" dan byte-nya dibiarkan sampai diubah. Efek yang
tidak dikenal tidak disentuh. Hanya ditulis dari tombol simpan di tab Lampu (`Draft::light`, `Onboard::light_on_save`).
0x8070 (lampu langsung) tidak dipakai.

Sesudah menulis polling atau lampu, profil yang sama dipilih ulang (0x8100 fn 3, tidak menulis memori) supaya langsung berlaku,
lalu stage yang tadi aktif dipilih lagi. Kalau ditolak, simpanannya tetap sah dan berlaku saat mouse dinyalakan lagi.

### Baterai 0x1001

Tegangan yang terbaca tapi di bawah kurva (G703: 3497 mV sambil dicas) sekarang tampil 1 %, bukan "?". Di bawah 2500 mV =
bukan bacaan. Saat dicas, status 1 atau 2 = penuh.

Belum dicoba di mouse asli oleh aplikasi ini. OpenMouse sudah menulis dan mengembalikan DPI, nama, dan polling di satu G703 asli.

Sumber: OpenMouse @da38edb (record lampu, letaknya, byte polling, uji tulis G703). Fakta saja: libratbag, Solaar, Piper.

### Mode PC (laporan teman 2026-12-27, G PRO Wireless, Wispmouse 1.0.13)

Mouse yang ditinggal G HUB dalam mode PC (getOnboardMode = 2) menjawab getCurrentProfile `00 00`: tidak ada profil yang jalan.
Memorinya tetap terbaca (directory: 5 profil, hanya profil 1 aktif). Laporan mouse dulu membaca sektor 0 (directory) sebagai
profil; sekarang membaca profil aktif pertama dari directory, dan menulis apakah G HUB (`lghub.exe`, `lghub_agent.exe`) berjalan.

Di mode PC jendela hanya punya satu DPI dan polling; tombol, macro, lampu, profil, dan stage tampil sesudah "Pakai memori mouse"
(setOnboardMode 1). Kalau sesudah itu mouse masih menjawab profil 0, profil aktif pertama dipilih (fn 3, `start_profile`).
Belum dicoba di mouse asli.
