# Protokol mouse Noir (driver `driver/noir.rs`)

Status: **beta, belum dites di mouse asli** (`verified: false`). Analisis 2026-12-15. Tidak ada byte yang dikirim ke
perangkat mana pun; installer resmi tidak diinstal dan tidak dijalankan, web configurator hanya dibaca sebagai teks.
Semua unduhan sudah dihapus dari scratchpad setelah analisis.

Label bukti:
- **TERBUKTI**: dibaca dari software resmi Noir (analisis statis).
- **PEMBANDING**: dari driver Wispmouse lain dengan keluarga protokol yang sama.
- **DUGAAN**: belum ada bukti; tidak dipakai untuk mengirim apa pun.

## Sumber

Halaman resmi `https://www.noirgear.com/pages/software`, kategori **Mouse** (9 kartu). Unduhan hanya dari host yang
ditautkan langsung oleh halaman itu (Google Drive, `noirgear.yjx2012.com` / `cdn.yjx2012.com`).

| Kartu | Paket resmi | Isi |
|---|---|---|
| Noir E1, Noir S1 | Configurator `https://noirgear.yjx2012.com/` (Next.js, WebHID) | chunk `515-e3455940c7e5a94f.js` (API perangkat), `app/detail/page-24e29d32f9ed6e97.js` (UI), config `524.bb85e9344342a740.js` (S1, `mouse_info_mouseproduct`), `721.09427c7aa7aec937.js` (E1, `mouse_zh22_e1`) |
| Noir M1 | `Noir M1 Software.exe` (Drive `1rkhzxh8…`) | Inno Setup 5.3.3: `OemDrv.exe` (JM03, MFC), `Cfg.ini`, `text.xml` |
| Noir M1 Lite | `Noir_Noir M1 Lite_v1.0.0.4_2024.01.04_setup.exe` | Inno Setup 6.1: .NET `Mouse Drive Beta.exe` 1.0.0.4 + `HIDUsb.dll` (pdb `HIDUsbTest - V10`), `Config.ini` (base64) |
| Noir M1-NEX | `Noir_Noir M1 Nex_v1.0.0.4_2024.06.12_setup.exe` | sama dengan M1 Lite, tetapi `HIDUsb.dll` pdb `HIDUsbTest - V11` (2024-01-04), Config.ini lain |
| Neo Melo | (hanya manual book) | tidak ada software |
| Noir M2 | `Noir M2 Driver V1.1.11.exe` | Inno Setup 6.1 (LZMA2): app MFC "GamingMouse_MDZ" + `KeyboardHook.dll` |
| Noir M2 Pro & M2 Mg | `Noir M2 Pro & M2 Mg 20240617_19_09_07_Ver1.0.0.0.exe` | 7z SFX: .NET `DriverCore.exe` ("XviFWProtocol", HidSharp), `Config/xvi_models.xlsx`, `Config/Noir_M2_Pro|Noir_M2_Mg/Language.ini` |
| Noir M2-NEX | `M2-NEX-V1.2.3.zip` → `M2-NEX-V1.2.3.exe` | Inno Setup 6.1: `DeviceDriver.exe` + `YJXUI.dll` (YJX), XML perangkat |

Cara bongkar: blok `zlb\x1a` Inno dibuka dengan modul `lzma` Python (LZMA1 untuk 5.3.3 / M1, M1 Lite dan M1-NEX, LZMA2 untuk M2,
M2-NEX); 7z M2 Pro dengan `py7zr` (venv scratchpad); exe dengan transform "CallInstructionOptimized" Inno
dibalik dulu (M1: tanpa flip byte tinggi, M2: dengan flip), lalu `dumpbin /DISASM` (VS Build Tools yang sudah ada).
REA (`inspect_artifact`) dipakai untuk inventaris; REA tidak membuka format Inno, jadi isinya dibongkar dengan skrip.

## Ringkasan per mouse

| Mouse | VID:PID | Interface | Keluarga | Wispmouse |
|---|---|---|---|---|
| Noir E1 | A8A4:? (kabel), A8A5:? (2.4G) | page 0xFF01 usage 0x10, nama "NOIR E1" | YJX (web configurator) | **bisa diatur**: `noir-yjx` |
| Noir S1 | A8A4:? (kabel), A8A5:? (2.4G) | page 0xFF01 usage 0x10, nama "NOIR S1" | YJX (web configurator) | **bisa diatur**: `noir-yjx` |
| Noir M1 | 25A7:FA7B, 25A7:FA7C | FF02/2 feature + FF01/0 input (PEMBANDING Inno X1) | OemDrv / JM03 (Compx) | **tidak diklaim** (milik `inno.rs`), usulan di `noir.md` |
| Noir M1 Lite | 3554:F500 (mouse), 3554:F501 (dongle) | `mi_01&col05` (Interfaceid=1, Deviceid=5) | "Mouse Drive Beta" (Compx, chip BK2535) | **configurable** di `fantech.rs` (`noir-m1lite`), transport terbukti, belum dites |
| Noir M1-NEX | 3554:F500, 3554:F501 | sama | sama | **configurable** di `fantech.rs` (`noir-m1nex`), transport terbukti, belum dites |
| Noir M2 | 04F3:026E, 04F3:026F | panjang input 32 / output 10 | ELAN, app MDZ | terdeteksi saja: `noir-other` |
| Noir M2 Pro | 2023:F036 (kabel), 2023:F038 (wireless) | MI_02 | "Xvi" (.NET DriverCore) | terdeteksi saja: `noir-other` |
| Noir M2 Mg | 373E:0005 (kabel), 373E:0006 (wireless) | MI_02 | "Xvi" | terdeteksi saja: `noir-other` |
| Noir M2-NEX | A8A4:2255 (USB), A8A5:2255 (2.4G) | MI_02 | YJX (app native) | **tidak diklaim** (ID Spirit / NOVA / ATLAS), lihat bentrok |
| Neo Melo | – | – | – | tidak ada software, tidak dimasukkan |

---

## Noir E1 / Noir S1 (`NoirYjx`, caps `noir-yjx`)

### Identitas (TERBUKTI, chunk 515)

- Filter perangkat: `requestDevice({filters:[{usagePage:65281,usage:16}]})`, lalu `productName.includes(id)` dengan
  daftar model `[{id:"NOIR S1",displayName:"Noir S1",configFile:"mouse_info_mouseproduct"},{id:"NOIR E1",
  displayName:"Noir E1",configFile:"mouse_zh22_e1"}]`.
- VID mouse: `43172` (0xA8A4), `43173` (0xA8A5), `14391` (0x3837, dipakai model lain vendor: G3 V2, A7e).
  `getConnectMode`: VID 43172 = "有线连接" (kabel), selain itu 2.4G. Nama di daftar mendapat akhiran " 2.4g" untuk 43173.
- **PID tidak pernah dicek** untuk E1/S1. Wispmouse mencari semua PID di A8A4/A8A5 (`hid::pids_of`) dan mencocokkan
  nama produk (tidak peka huruf besar/kecil). `usb_ids` = A8A4/A8A5:**2255** adalah **DUGAAN** (PID keluarga YJX dan PID
  M2-NEX dari vendor yang sama); hanya menentukan kapan `connect()` dicoba (`device.rs::maybe_present`).

### Transport (TERBUKTI)

- Tulis: `hid_write(t)` dengan `t = Array(65)`, `t[0] = 0` = report ID, lalu `sendReport(t[0], t.slice(1))`
  → output report ID 0, 64 byte. Di Wispmouse frame = `t[1..65]` (`Device::write_report(0, frame)`).
- Baca: `readP()` (input report, data tanpa report ID), batas tunggu 500 ms (`Promise.race(.., 500)`).
  Di Windows report ID 0 ada di depan dan dibuang (`strip`). Balasan diawali `AA <cmd>`.
- Tidak ada checksum kecuali di potongan macro (`55 0D`); frame lain dibuat langsung sebagai array konstan.

### Perintah (TERBUKTI; indeks = frame tanpa report ID)

| Fungsi app | Frame | Balasan | Wispmouse |
|---|---|---|---|
| getMouseConfigInfo | `55 0E A5 0B 30 01 01 01` | `AA 0E ..` blok setting | kirim |
| setMouseConfigData | `55 0F AE 0A 2F 01 01 01 00` + field | (dibaca lalu diabaikan) | kirim, hanya dari bacaan |
| getBatteryInfo | `55 30 A5 0B 2E 01 01 01` | `AA 30`: [8] level, [9] charge_flag | kirim |
| getVersionInfo | `55 03` | digit ASCII di [23], [24], [25] → "x.y.z" | kirim |
| getMouseKeys | `55 08 A5 0B 2C` | `AA 08`, 6 record di [8..32] | kirim |
| setMouseKeys | `55 09 A5 22 2C 00 00 00` + 10 record | (tidak dibaca app) | kirim, hanya dari bacaan |
| resetAllMouseKeys | `55 09 ..` dengan tombol bawaan | | **tidak** |
| setLightMode | `55 21 00 00 03 .. [10]=mode` | | **tidak** |
| setMacro | `55 0D 00 ck len offLo offHi 00 data`, lalu `55 10 A5 22 00 00 00 05` | (tidak dibaca app) | kirim |
| getMacroData `[6,12,..]`, resetMacroData `[6,15,4]` | format frame lain, tidak dipakai halaman | | **tidak** |
| event DPI | dari mouse: `AA FA`, [8]=0x10 → stage [9] (1-based), rate [10] | | dibaca |
| event lampu / status | `AA FA` [8]=0x11; `AA ED` [8] | | diabaikan |

### Blok setting (TERBUKTI, getMouseConfigInfo / setMouseConfigData)

Balasan `t` (tanpa report ID) dan frame tulis memakai **offset yang sama** (app menulis `t[k+1]` di buffer yang berisi
report ID): `light_mode = t[9]` ↔ `w[10] = light_mode` dst.

| Offset | Field app | Arti | Wispmouse |
|---|---|---|---|
| 9 | light_mode | lampu | tetap |
| 10 | report_rate + 1 | 1/2/3/4 = 125/250/500/1000 Hz (UI `{label:"125",value:0}`..`{label:"1000",value:3}`) | baca/tulis, **hanya lewat 2.4G** |
| 11 | dpi_count (dpi_flag) | jumlah stage | baca saja |
| 12 | dpi_index + 1 | stage aktif (1-based) | baca/tulis |
| 13..24 | dpi1..dpi6 | u16 little endian (`l=e=>255&e`, `u=e=>e>>8`) | baca/tulis stage aktif |
| 48 | scroll_flag | 0 maju / 1 mundur (UI "forwardDirection"/"reverseDirection") | baca/tulis |
| 49 | lod_value | 1 / 2 mm (panel model lain) | tetap |
| 50 | sensor_flag | bit 16 = line correction (panel E1/S1 tidak menampilkannya) | tetap |
| 51 | key_respond | debounce (panel model lain, 0..20) | tetap |
| 52 | sleep_light | menit (panel model lain) | tetap |
| 53 | highspeed_mode | | tetap |
| 54 | wakeup_flag<<4 \| move_light_flag | | tetap |
| lain | – | app menulis **0** | 0 (sama dengan app) |

- Bacaan dianggap kosong kalau byte 13..15 semua 0 atau semua 0xFF (app memakai default). Wispmouse: tidak ada tulis.
- `validateDpiValue`: baca 50..50000. UI DPI: min 200, max 12000, `step:50` (slider dan input).
- Panel E1/S1 (`tn`, karena nama bukan "G7 Pro"/"G3 V2 Pro") hanya punya **polling** dan **arah scroll**; polling
  hanya ditampilkan untuk 2.4G, kabel menampilkan satu pilihan tetap "1000". DPI dan stage aktif dari halaman DPI.
  LOD, debounce, sleep, motion sync dsb ada di panel `td` (G7 Pro / G3 V2 Pro), **bukan** E1/S1.

### Tombol (TERBUKTI, chunk 515 modul 4827/5608 + halaman detail; ditambah 2026-12-16)

- Record 4 byte `type code1 code2 code3`, urutan kiri, kanan, tengah, back, forward, DPI. Record 7..10 di frame tulis
  selalu `21 38 01 00`, `21 38 FF 00`, `21 AA 00 00`, `21 61 00 00`.
- Saat membaca, type 0 atau 255 = record kosong: app memakai tombol bawaan (`20 01`, `20 02`, `20 04`, `20 08`, `20 10`,
  `21 55`). Wispmouse sama, tetapi tabel yang seluruhnya 0 ditolak.
- Klik kiri dikunci app (`leftBtnNoChange`). `keysLayout` E1 berisi 5 tombol (tanpa tombol DPI), S1 berisi 6. Di
  Wispmouse tombol DPI E1 ditolak dengan pesan.
- Nilai: klik `20 bit`, scroll `21 38 01` / `21 38 FF`, stage DPI `21 55` (nama lain `F0 01 03`), DPI + `F0 01 01`, DPI −
  `F0 01 02`, media dan browser `30 usageLo usageHi`, keyboard `10 mods usage 00` (Ctrl 1, Shift 2, Alt 4, Win 8),
  nonaktif `20 00 00 00`. Kode Wispmouse untuk nonaktif (`00 00 00 00`) diterjemahkan driver, karena type 0 di mouse ini
  berarti kosong.
- PrintScreen, Menu dan F13..F24 tidak ada di daftar tombol app, jadi ditolak.

### Macro (TERBUKTI, setMacro)

- Tombol macro `70 slot 00 type`: 0 sekali, 2 selama ditahan, 3 sampai tombol lain ditekan (mode 4 Wispmouse).
  Type 4 (sampai tombol yang sama) hanya tampil untuk firmware ≥ 2.0.0 (`hasMacroType4`); firmware E1/S1 terbaru yang
  dikenal app 1.5.0, jadi mode itu tidak ditawarkan.
- Isi memori: 32 offset u16 LE (64 byte), `00 00 80 00` (macro kosong, offset 64), lalu event mulai 68:
  `jedaLo jedaHi jenis|turun<<6|terakhir<<7 kode`. Jenis 1 modifier (kode = bit `1 << (usage & 15)`), 2 tombol, 3 mouse
  (1 kiri, 2 kanan, 4 tengah, 8 back, 16 forward). Jeda 0 ditulis 2; halaman membatasi jeda 1..16000 ms.
- Dikirim per 56 byte, `ck` = jumlah byte dari `len`, lalu commit. Tiap frame menunggu balasan paling lama 500 ms dan
  lanjut walau tidak dijawab (sama dengan `readP`).
- App membolehkan 32 macro tanpa batas event. Wispmouse: 10 macro, 200 event per macro, total 2048 byte (495 event),
  karena offset app `2048*t + ..` menunjukkan satu bank 2048 byte. Batas firmware sendiri tidak diketahui.
  Perhitungan: 64 (offset) + 4 (macro kosong) + 495 × 4 = 2048. Web resmi tidak memeriksa ukuran apa pun: daftar 32
  macro tanpa batas event dikirim utuh dengan offset u16 (`56*e`), jadi yang bisa dikirimnya jauh lebih besar dan batas
  Wispmouse selalu lebih ketat. Ini tidak membuktikan kapasitas firmware; bank 2048 byte tetap kesimpulan.
- Tidak ada baca memori macro yang terbukti: menyimpan macro mengganti semuanya, tanpa cadangan dan tanpa baca balik.

### Yang tidak ada untuk E1/S1 di app resmi

Lampu (`setLightMode` tidak pernah dipanggil halaman), LOD, debounce, sleep, profil onboard (profil app hanya disimpan
di browser dan dikirim ulang sebagai setting + tombol).

### Yang dikirim Wispmouse (whitelist `allowed()`)

- Empat frame baca persis: settings, tombol, battery, version.
- Tombol: header dan empat record konstan persis; enam record harus sama dengan tabel yang baru dibaca, kecuali tombol
  yang boleh diubah, dan hanya ke pilihan app (`buttons_write_ok`).
- Macro: potongan kelipatan 56 di dalam 2048 byte dengan check byte benar, dan commit persis.
- Tulis: header persis `55 0F AE 0A 2F 01 01 01 00`; rate 1..4; jumlah stage 1..6; stage aktif 1..jumlah; DPI stage
  aktif 50..50000 (`validateDpiValue`, yang juga ditulis balik app apa adanya); scroll 0/1; byte 25..47 dan 55..63 nol.
- Sebelum tulis: frame harus sama dengan frame "tanpa perubahan" dari bacaan terakhir, kecuali rate, stage aktif,
  DPI stage yang dipakai, scroll (`only_fields_changed`); DPI yang **berubah** harus 200..12000 kelipatan 50 (nilai
  halaman). Frame yang ditolak = error biasa, koneksi tidak diputus.
- DPI tersimpan di luar 200..12000 / kelipatan 50 tampil 0 (= biarkan) dan ditulis balik persis seperti dibaca
  (`for_check` mengganti 0 hanya untuk `check_settings`).

### Alur aman

- `connect`: semua koleksi FF01/0x10 di A8A4/A8A5 yang namanya "NOIR E1"/"NOIR S1", kabel dulu; path yang tidak
  menjawab dilewati kecuali yang terakhir. Driver ini tidak difilter di `device.rs` (UNFILTERED) dan dicoba paling
  dulu tiap putaran connect: `scan` memakai satu listing path (`hid::present_ids`); tanpa apa pun di A8A4/A8A5 tidak
  ada device yang dibuka/di-query. Perangkat lain di A8A4/A8A5 hanya dibuka query-only untuk nama produk; frame hanya
  ke path bernama "NOIR E1"/"NOIR S1".
- `apply_buttons`: baca setting dan tombol → cadangan ke `mouse-backup/noir-yjx-profilx-<waktu>.json` (sekali per koneksi,
  gagal = tidak menulis) → tulis → 100 ms → baca balik; tidak cocok = tabel lama ditulis balik.
- `read_all`: battery → setting → versi → tombol. Kabel: `State.limits.rates_hz` = hanya rate tersimpan.
- `apply_settings`: **selalu** bacaan baru di apply itu (lampu dsb. bisa berubah di mouse tanpa event yang dipakai,
  dan seluruh frame ditulis balik) → `check_settings` → `patch` (hanya field yang berbeda) → whitelist + cocok
  dengan bacaan → tulis → 100 ms → baca ulang, bandingkan.
- Tombol DPI terdengar (`AA FA`), bacaan terakhir dibuang. Event tombol yang tercatat sebelum balasan setting
  digantikan stage/rate dari balasan itu, jadi State tidak kembali ke stage lama sesudah baca ulang. Stage di atas
  jumlah stage mouse tidak memunculkan popup DPI (audit 2026-12-15).
- Baterai (audit 2026-12-15): level 0 = tidak diketahui (level terakhir dipakai saat mengisi, kalau tidak bacaan
  dibuang); kabel tercolok (`State.cable`, dari kehadiran path kabel, bukan path yang dibuka) atau catatan D0 dari
  chip YJX (`AA FA .. [8]=D0 [9]=persen [10]=mengisi`, terbukti di Spirit, chip sama; belum dicapture dari E1/S1)
  = mengisi.

### Bentrok

- **A8A4/A8A5:2255** (kalau E1/S1 memakai PID itu) = Spirit / NOVA Ergo v2 / ATLAS Lite. `spirit::yjx_family`
  mengembalikan `"spirit"` untuk nama lain, jadi **Spirit akan mengambil Noir E1/S1** dan bisa menulis frame Spirit
  kalau `NoirYjx` tidak didaftarkan **sebelum** `spirit::Spirit` di `all()`. Lihat usulan di `noir.md`.

---

## Noir M1 (OemDrv / JM03), tidak diklaim

- `Cfg.ini` [OPT]: `Title=NOIR M1`, `Appdir=JM03`, `VID=0x25A7`, `PID=0xFA7B`, `PID2=0xFA7C`, `Debounce=4`.
  [DEV_1]: `CID=0x1d`, `MID=0x01`, `Sensor=0x3370`, `ShowLOD=1`, `DM=7`, `DPIRANGE=50,10000,50,10100,19000,100`,
  `DPI=800,1600,2000,2400,3200,5000,19000`, `DEFLEVEL=1`, `KM=12`, `DR=0x1000`.
- `OemDrv.exe` build lain dari Inno X1 (pdb `\v10\Debug\OemDrv.pdb`, mutex `MUTEX_JM_WIRELESS`, string `CheckPsd: cid=%x,
  mid=%x`, `GetProfile (0x0C~0x2B) (DPI)(x y mul crc)`, `SendCMD`), impor `HidD_SetFeature` + `ReadFile` → transport
  sama dengan Inno X1 (PEMBANDING `inno.rs`: feature 8 di FF02/2, input 9 di FF01/0, CheckPsd).
- **Encoder PAW3370 (TERBUKTI di build M1, 0x40B960)**: ≤ 10000 → `dpi/50 − 1`, m = 0; ≤ 19000 → `dpi/100 − 1`, m = 2;
  ≤ 20000 → `(dpi/2)/50 − 1`, m = 1; ≤ 38000 → `(dpi/2)/100 − 1`, m = 3. Tabel DPI app 0x3370 (0x40B733..): 50..10000
  per 50, 10100..19000 per 100, 19200..38000 per 200. Sama dengan temuan Fantech untuk build OemDrv mereka.
- Tidak didaftarkan di `noir.rs`: `inno.rs` membuka 25A7:FA7B/FA7C lebih dulu dan menandai CID/MID lain "model
  tidak dikenal". Usulan: tambah `(0x1D, 0x01, "Noir M1")` ke `inno::MODELS` bersama codec PAW3370.

## Noir M1 Lite / M1-NEX ("Mouse Drive Beta"), di `fantech.rs` (`noir-m1lite`, `noir-m1nex`)

Config.ini base64, prefiks `Company` ("Noir") untuk VID/PID dan `DriveName` untuk CID (cara Fantech):

| Kunci | M1 Lite | M1-NEX |
|---|---|---|
| DriveName | Noir M1 Lite | Noir M1 Nex |
| VID / M_PID / D_PID | 3554 / F500 / F501 | 3554 / F500 / F501 |
| Interfaceid / Deviceid | 1 / 5 | 1 / 5 |
| CID | `Noir M1 Lite22` → **22** (desimal, = 0x16) | `Noir M1 Nex22` → **22** |
| MID | 1 | 2 |
| Sensor | `MzMyNQ==` = **3325** | `MzMxMQ==` = **3311** |
| MM / DM / D4M | BK2535 / BK2481 / CH32V305 | sama |
| DPIRange | 200,5000,100, 5200,10000,200, 0x11 | 50,10000,50, 10100,12000,100, 0x22 |
| DPIMaxGrade | 7 | 7 |
| KeyDebounceTime | 12 | 8 |
| ShowBatteryValue | 0 | 1 |

- `driver_sensor.h` di paket Noir: tabel `SENSOR_3325_DPI_*` 200..5000 (49 nilai), `SENSOR_3311_DPI_*` 50..10000
  (200 nilai), sama dengan tabel Fantech. Rentang atas (5200..10000 flag 0x11, 10100..12000 flag 0x22) tidak punya
  entri tabel sendiri, tetapi encoder app resmi (`DPIControl.ValueToDPI`, IL 204..267 dan 283..441) menanganinya:
  bila `SensorDPI.DPIex` = 0x22/0x11 dan DPI > `Max[0]`, flag = DPIex, DPI dibagi 2, lalu dicari di tabel yang sama
  (`DPIList` → `DPIValueList`); record = `[kode, kode, DPIex, 0x55 − (kode+kode+DPIex)]` (HIDUsb 0x10005A2F, panjang 3
  untuk checksum, ditulis 4 byte lewat 0x100053A0 = `08 07 00 aH aL 04 …`). Contoh: Nex 12000 → 6000 →
  `SENSOR_3311_DPI_6000`, flag 0x22; Lite 10000 → 5000 → `SENSOR_3325_DPI_5000`, flag 0x11. Jadi rentang atas
  **terbukti dari kode resmi** dan dipakai di `fantech.rs` (`DpiExt`, `Group::encode_dpi` / `decode_dpi`):
  Nex 50..10000/50 + 10100..12000/100, Lite 200..5000/100 + 5200..10000/200 (langkah = DPIRange Config.ini).
  Record yang tidak persis buatan encoder (flag lain, kode di bawah rentang atas, check salah) dibaca KEEP (0) dan
  ditolak whitelist grup (`Group::allows`). Grup Fantech tidak berubah (tanpa `DpiExt`).

### Transport M1-NEX / M1 Lite, dibongkar (Desember 2026)

Unduhan ulang dari kartu "Noir M1-NEX" dan "Noir M1 Lite" di halaman software (Google Drive yang ditautkan
langsung): `zlb\x1a` di 0xCE000 ternyata **LZMA1** (props `5D`, dict 8 MiB), bukan LZMA2. Filter
CallInstructionOptimized Inno 6 dihitung dari awal chunk (bukan awal file). Disassembly x86 dengan `dumpbin`, app
.NET dengan REA `inspect_managed_members`.

| | M1-NEX | M1 Lite |
|---|---|---|
| HIDUsb.dll x86 | pdb `HIDUsbTest - V11`, timestamp 2024-01-04, 99328 B (juga build x64 V11) | pdb `HIDUsbTest - V10`, 2023-08-10, 97280 B (juga x64 V10) |
| Mouse Drive Beta.exe | 1.0.0.4, MVID de6b6684-…-6b659e7d3b81 | 1.0.0.4, MVID e535b931-…-04ec71ba85b4 |

V11 Noir **bukan** build yang sama dengan V11 Fantech (alamat ekspor lain, mis. CS_ProtocolDataUpdate 0x10005580
vs 0x10006D40 di docs/fantech-protocol.md), jadi semua dicek ulang di DLL Noir sendiri. Alamat = V11 Nex
(V10 Lite dalam kurung). Semua cocok dengan `fantech.rs`:

- **Path**: app memanggil `FindHidDevicesByDeviceId(VID, PID, Interfaceid, Deviceid)` (FormMain.OnUsbChangedEvent
  IL 0..153 → GetDriveInfo IL 131..142) dengan nilai Config.ini 1 / 5; DLL menyusun
  `vid_%ls&pid_%ls&mi_%02d&col%02d` (string 0x10013508, dipakai 0x10008505 (0x10008805)) → `mi_01&col05`. DLL tidak
  mengimpor HidP_GetCaps: **usage page tidak dicek** sama sekali, hanya path.
- **Satu path**: `UsbServer.Start(deviceString, deviceString, cb)` (FormMain.DeviceConnect IL 242..274, sama di
  Lite). DLL membuka path itu dua kali: tulis sinkron (CreateFileW 0x1000C5FE) dan baca overlapped (0x1000C720).
- **Report**: WriteFile 0x11 byte dari antrean +3 (0x1000C9A9 (0x1000C679)), ReadFile 0x11 byte (0x1000C799 /
  0x1000CBB8 (0x1000C469 / 0x1000C888)). `HidD_SetFeature` hanya dipakai di kode upgrade (0x1000EB85, 0x1000F3FB).
- **Checksum**: 0x1000A960 (0x1000A770) = `0x55 − sum(byte start..end)`; frame memakai panjang 16 → byte [16].
- **Balasan**: diterima bila checksum benar dan reply[1] == cmd permintaan (0x1000C182..0x1000C188); untuk 0x07
  seluruh 17 byte harus sama dengan yang dikirim (0x1000C190..0x1000C1B1). 0x0A = event status (0x1000BF98).
  Waktu tunggu 1000 ms, maks 5 kirim, jeda ≥ 8 clock antar tulis (Fantech V11: 100 ms × 3, tidak memengaruhi
  Wispmouse).
- **Frame**: online `08 03` (0x1000B283), baterai `08 04` (0x1000B2F3), baca `08 08 00 aH aL len≤10`
  (0x1000B03B), ReadAllFlashData 0..0xC0 (0x1000B100), tulis `08 07 00 aH aL len data` (0x100053FC). CheckPsd
  `08 01 00 00 00 08 r r r r` (0x1000AA50..0x1000AAB9): r = `rand() % 256` (Fantech: `% 100 + 1`); frame Wispmouse
  (`inno::req_check_psd`) termasuk rentang itu.
- **Flash**: MouseConfigParser 0x10004DA0: polling pair @0, jumlah stage @2, stage aktif @4 (< jumlah), lalu
  pair @6, @8 …; record DPI 8 × 4 byte mulai 0x0C (0x10005190..0x100051B7).
- **CID desimal**: DriveConfig.GetDriveConfig IL 211..320: base64 → hapus DriveName → `Int32.Parse` → 22;
  GetDeviceInfo IL 131..179 membandingkan `DeviceInfo.CID` / `MID` dengan Config.ini.

Kesimpulan: transport M1-NEX dan M1 Lite **terbukti sama** dengan yang dipakai `fantech.rs`. `verified` tetap
`false` karena di `Caps` artinya "dites di mouse asli"; itu menunggu uji baca-saja di M1 Nex teman user.

## Noir M2 (ELAN), terdeteksi saja

- App MFC "GamingMouse_MDZ" (`E:\mdz\VC Project\Gaming Mouse\`, `config\config.ini`, `\GamingMouseData20240305A`).
- Setelah `HidD_GetAttributes`: VID **0x04F3**, PID **0x026E** atau **0x026F** (0x430069, 0x430286, 0x430446,
  0x430692, 0x430AC2). Pada 0x430086/0x43009D handle dipilih dari `InputReportByteLength == 0x20` dan
  `OutputReportByteLength == 0x0A`. Mana yang dongle tidak terlihat.
- Impor `HidD_SetFeature`, `HidD_GetFeature`, `WriteFile`, `ReadFile`. Perintah belum dianalisis.
- Catatan: 0x04F3 = VID ELAN; PID ini bisa saja dipakai mouse ELAN lain (nama "Noir M2" bisa salah).

## Noir M2 Pro / M2 Mg ("Xvi"), terdeteksi saja

`Config/xvi_models.xlsx` (sheet XVI):

| Model | Kabel VID:PID | Kabel bootloader | Wireless VID:PID | Wireless bootloader | MI | Polling kabel | Polling wireless |
|---|---|---|---|---|---|---|---|
| Noir M2 Mg | 373E:0005 | 373E:B005 | 373E:0006 | 373E:B006 | MI02 | 125;500;1000;2000;4000;8000 | sama |
| Noir M2 Pro | 2023:F036 | 2023:F035 | 2023:F038 | 2023:F037 | MI02 | 125;500;1000 | 125;500;1000;2000;4000 |

PID bootloader **sengaja tidak** dimasukkan. Protokol: `DriverCore.exe` .NET (`XviFWProtocol`, HidSharp, feature
report, `GetCmdLength`, `SetFeature`/`GetFeature`), belum didekompilasi.

## Noir M2-NEX (YJX native), tidak diklaim

XML di `DeviceDriver.exe`: `<mouse name="M2-NEX" device_type="101">`, mode 0 USB `VID_A8A4&PID_2255&MI_02`, mode 1
2.4G `VID_A8A5&PID_2255&MI_02`. App memanggil `HidD_GetProductString`; nama produk HID M2-NEX belum terbukti.
**Bentrok**: ID sama dengan Spirit / NOVA Ergo v2 / ATLAS Lite; `spirit::yjx_family` memberi nama yang tidak dikenal
ke Spirit (atau NOVA kalau dongle bernama "2.4G Wireless Mouse"). Protokol app native belum dianalisis.

## Belum terbukti

- PID E1/S1; nama produk HID persisnya (app: `includes("NOIR E1")`, Wispmouse tidak peka huruf besar/kecil).
- Apakah mouse membalas frame tulis (app membaca satu report sesudahnya tapi tidak memakainya).
- Arti byte 2..8 balasan dan byte 3/4 header (`0B 30`, `0A 2F`, `0B 2E`): disalin persis, tidak dihitung.
- Arti level baterai (dianggap persen 0..100) dan `charge_flag` (1 = mengisi).
- Protokol M2, M2 Pro / Mg, M2-NEX.
