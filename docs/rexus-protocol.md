# Protokol mouse Rexus (driver `driver/rexus.rs`)

Status: **beta, belum dites di mouse asli** (`verified: false` untuk semua model). Analisis 2026-12-20. Tidak ada byte
yang dikirim ke perangkat mana pun; installer resmi tidak diinstal maupun dijalankan.

Label bukti:
- **TERBUKTI**: dibaca dari software resmi Rexus (Cfg.ini, daftar file installer, disassembly `OemDrv.exe`), statis.
- **PEMBANDING**: dari driver Wispmouse lain dengan keluarga protokol yang sama (`inno.rs` = OemDrv Inno X1,
  `compx_brands.rs`). Dipakai untuk mencocokkan, bukan satu-satunya bukti untuk mengirim.
- **DUGAAN**: belum terbukti; tidak dipakai untuk mengirim apa pun.

## Sumber

Halaman rexus.id/pages/driver (dibaca 2026-12-20). Semua installer mouse Windows diunduh dari MediaFire yang ditautkan
halaman itu ke scratchpad (izin unduh dari user), dibongkar statis lalu dihapus:
- Inno Setup 5.3.3 / 5.5.x / 6.1.0: skrip Python kecil (stream LZMA1/zlib `zlb\x1a`, header `setup-0` untuk daftar
  file, transform call E8/E9 Inno dibalik; buktinya: call `0x40C4BE` menuju thunk `HidD_SetFeature`).
- Disassembly: `dumpbin /DISASM` (VS Build Tools). Ghidra tidak bisa jalan (butuh JDK 25).
- Alamat di bawah = VA di `OemDrv.exe` build Daxa Air IV (`DAXA AIR IV WIRELESS Setup v1.0.exe`) kecuali disebut lain.

## Daftar mouse Rexus dengan software Windows (halaman driver)

| Mouse | Installer / app | VID:PID (TERBUKTI kalau ada) | Keluarga | Di Wispmouse |
|---|---|---|---|---|
| Daxa Air II Wireless | `DAXA AIR II WIRELESS Setup v1.0 20210826`, OemDrv JM03 | 25A7:FA7B / FA7C, skin `0901` + `0902`, PAW3370 | OemDrv JM (Compx) | **`rexus-3370`** |
| Daxa Air III Pro Wireless | `DAXA AIR III WIRELESS Setup v1.0 20210925`, JM03 | 25A7:FA7B / FA7C, skin `0902`, PAW3370 | OemDrv JM | **`rexus-3370`** |
| Daxa Air IV Pro Wireless | `DAXA AIR IV WIRELESS Setup v1.0` (+ pair tool), JM03 | 25A7:FA7B / FA7C, skin `0903` (pair tool: `CID-09_PID-03_REXUS DAXA AIR IV 3370.png`), PAW3370 | OemDrv JM | **`rexus-3370`** |
| Daxa Air Mini Wireless | `Daxa Air Mini Wireless Setup v1.0 20220803`, JM03 | 25A7:FA7B / FA7C, Cfg `CID=0x09 MID=0x04`, skin `0904`, PAW3395 | OemDrv JM | **`rexus-3395`** |
| Daxa Air IV Pro Wireless Gen 2 | `DAXA AIR IV Gen2 Setup v1.0 20220928`, JM03 | 25A7:FA7B / FA7C, skin `0905`, PAW3395 | OemDrv JM | **`rexus-3395`** |
| Daxa Pro Wireless | `REXUS_DAXA Pro Wireless_Setup_v3.1`, OemDrv JM01 v20 (`MUTEX_COMPX_WIRELESS`) | 25A7:FA40 / FA3F, `PSD=0x09`, PAW3335 / PAW3325 | OemDrv JM v20 | tidak (lihat "Ditinggalkan") |
| Daxa Air II Pro Wireless | `REXUS_DAXA_AIR_II_Pro Wireless_Setup_v2.0`, JM01 v20 | 25A7:FA5A / FA59, `PSD=0x09`, PAW3370 | OemDrv JM v20 | tidak |
| Daxa Air, Daxa Air II (kabel), Arsa | OemDrv "LW Mouse v10" | 2EA8:2203, PAW3389 / PAW3327, `PSD=0x0A,0x05` | OemDrv LW | tidak |
| Titanix TX3, TX5 | OemDrv "Beiying Combo-8832" | 258A:1007 (Sinowealth generik), PAW3050 / 5050 / 3325 | OemDrv BY | tidak |
| Daxa Air V | Qt `control.exe` + `HIDUsb.dll` | Cfg (base64): VID 3554, USB_PID F539, Wireless4_PID F53B, CID "78", MID 01, PAW3950 | Compx | tidak (kandidat `compx_brands`) |
| Riva RX-120 | `DeviceDriver.exe` (YJX native) | A8A4:2255 / A8A5:2255 | YJX | tidak (bentrok Spirit) |
| ShagaX RX-130 V3 | `MouseHub.exe` | 248A:5C2E / 5C2F / 5D2E / 5E2E, 249A:5C2F | ? | tidak |
| Titanix TX2 | MFC + skin | 04D9:A09F (Holtek) | Holtek | tidak |
| Titanix TX9 | Qt4 + hidapi | 04D9 (pid a09f / 8008) | Holtek | tidak |
| Titanix TX8, TX10 | `CheckPidVid.dll` + `HidDevice.dll` | tidak dibaca | ? | tidak |
| Titanix TX1, TX7 | app .NET | tidak dibaca | ? | tidak |
| Xierra G20, G23, X18 Rifle, "Gaming mouse 2025" (X8 V3 / X12 V2 / X15 / X16) | app `macroGrp.ini` (Inno 5.5.7) | tidak dibaca | ? | tidak |
| Xierra X8, X9, X11, X12, X13, G10, G11, BARA X17, Warfaction VR3 / VR3 Max | InstallShield (tidak dibongkar) | tidak dibaca | ? | tidak |
| Warfaction VR5 | exe tanpa installer yang dikenal | tidak dibaca | ? | tidak |
| Arka RX-107, Arka II RX-107 (v1, v2), Shaga RX-130 (v1, v2) | Qt (`Gk188`, `MouseSenSor`, hidapi) | tidak dibaca | ? | tidak |
| Arka IV RX-115 | Inno 6.1 | tidak dibaca | ? | tidak |
| Sable RX140 | `Mouse.exe` + `hiddriver.dll` (keluarga Inno X2 / Beken: tulis saja) | BLE `VID&02045E PID&008A` | Beken | tidak |
| Daxa Pro Wireless II | NSIS 2.1.87 (68 MB) | tidak dibaca | ? | tidak |
| QZ Flow (QZ5 / QZ10 / QZ30) | NSIS "Mouse Assistant" | tidak dibaca | ? | tidak |
| Arka V RX-118 (+ JJK), Arka 6, Riva 2 | konfigurator **web** (rexus-arka-v.yjx2012.com, rexus-arka-vi.gxmouse.cn, riva2.xcgaming.net) | tidak dibaca | YJX web (Arka V: host sama dengan Noir E1/S1) | tidak |

Pair tool `Gaming Pro tool V1.83-EN.exe` (Daxa Air IV / Mini, `VidPidConfig.ini`: 33E4:00AA, 3299:4EB7, 260D:1074) adalah
alat pairing: tidak pernah dipakai.

## OemDrv JM03 (driver `rexus.rs`)

Build Rexus JM03 adalah app yang sama dengan Inno X1 (`inno.rs`, docs/inno-protocol.md). Yang dicek ulang di build Rexus:

### Identitas (TERBUKTI)

- Cfg.ini semua model: `VID=0x25A7`, `PID=0xFA7B`, `PID2=0xFA7C`, `Appdir=JM03`.
- CID / MID (TERBUKTI): setiap Cfg.ini punya `[DEV_n]` dengan `CID` / `MID` (dicek ulang 2026-12-20): Air II Wireless
  `DEV_1` 09/01 dan `DEV_2` 09/02, Air III 09/02, Air IV 09/03, Mini 09/04, Air IV Gen2 09/05. Folder skin
  (`{app}\skins\CCMM\...`) dan PNG pair tool `CID-09_PID-03` cocok. 09/02 dipakai dua model PAW3370 yang sama perilakunya.
- Tombol: semua `[DEV_n]` punya `KM=12` (app: jumlah tombol = KM / 2 = 6, `0x4427f0`) dan default `K1..K6` = kiri,
  kanan, tengah, back, forward, ganti stage DPI (record `01 01`, `01 02`, `01 04`, `01 08`, `01 10`, `02 01`), sama
  dengan Inno X1.
- Sensor per model (Cfg.ini `Sensor=`): 0901..0903 PAW3370, 0904..0905 PAW3395.

### Transport (TERBUKTI)

- `SendData` `0x448230`: buffer 17 byte, byte 0 = 8, 16 byte payload, byte 16 = `0x55 - jumlah`, `HidD_SetFeature`
  (thunk `0x562D2A`, IAT `0x5761FC`). Pasangan koleksi dicocokkan dengan `08 03` (GetConnectStatus) di `0x40C47F..`
  dengan `FeatureReportByteLength == 0x11`. Jawaban = input report 9 (sama dengan Inno X1).
- Perintah yang ditunggu jawabannya (pemanggil `0x447960`): 03, 01 (CheckPsd `0x447F93`), 04 (baterai), 07, 08,
  0E (GetCurProfile `0x44857D`), 10 (SetCurProfile `0x4486F0`: `10 00 00 00 01 p`), dan **0F** (`0x4491A0`, arti tidak
  diketahui, tidak pernah dikirim Wispmouse). `SendCMD` `0x448320`: 09 (restore = reset pabrik, **tidak pernah**), 02.

### Peta flash (TERBUKTI, penulis setting `0x40FF27..0x410500`, WriteEEPROM `0x4487D0`)

Sama dengan Inno X1: 0x00 polling (`0x449140`: 1000 Hz = 1, 500 = 2, 250 = 4, 125 = 8), 0x02 jumlah stage, 0x04 stage
aktif, 0x0A LOD, 0x0C + 4n record DPI, 0x2C + 4n warna stage (`0x448CA0`), 0x4C efek / 0x4E kecerahan / 0x50 kecepatan
lampu DPI (efek 0 = hanya pasangan efek, 2 byte; selain itu 6 byte; tabel kecerahan `10 1E 3C 5A 80 96 B4 D2 E6 FF` di
0x5D3570), 0x54 / 0x58 / 0xA0 lampu logo / utama, 0xA9 debounce, 0xAD sleep (detik / 10), 0xAF angle snap, 0xB1 ripple,
0xB3 lampu mati saat bergerak. Debug string UTF-16 "GetProfile (0x00~0x0B)" .. "(0xA9~0xB4)" ada di build ini.

Pilihan app:
- Sleep: 10, 30, 60, 300, 600, 900, 1200, 1500, 1800, 2100, 2400 detik (`0x442B75`, sama di build Mini `0x448764`).
- Debounce: `DebounceRange` default 0x1E00 (build Mini `0x4492C3`) = 0..30 ms; spinner build Air IV berhenti di 30
  (`0x40ACAF`). Nilai awal Cfg: 4 ms (PAW3370), 8 ms (PAW3395).
- `ShowLOD=1` di semua Cfg; LOD 1 / 2 (PEMBANDING Inno X1).
- Tampil default (kunci per-DEV, build Mini `0x44853D..`): polling, ripple, angle snap, debounce, sleep, lampu DPI,
  profil. **Motion sync tidak ada** di build Rexus (kunci `ShowMotionSync` tidak dibaca).
- Profil: 4 (PEMBANDING Inno X1, perintah 0E / 10 TERBUKTI di build ini).

### Record DPI (TERBUKTI)

`[x, y, flags, check]`, `check = 0x55 - flags - y - x`, penulis satu stage `0x448F5D`, semua stage `0x448E28`:
`flags = (mY << 4) | (mX & 0x0F)`.

PAW3370, encoder `0x40B960`:

| DPI | code | m |
|---|---|---|
| 50..10000 | dpi / 50 − 1 | 0 |
| 10001..19000 | dpi / 100 − 1 | 2 |
| 19001..20000 | dpi / 100 − 1 | 1 |
| 20001..38000 | dpi / 200 − 1 | 3 |

Pembaca `0x40BAD6`: `dpi = (code + 1) × (m & 2 ? 100 : 50)`, dikali 2 kalau `m & 1`. Tabel app (`0x40B73D..`):
50..10000 / 50, 10100..19000 / 100, 19200..38000 / 200. Semua Cfg PAW3370 Rexus: `DPIRANGE=50,10000,50,10100,19000,100`,
jadi Wispmouse hanya 50..19000 (dua cabang pertama).

PAW3395: encoder `compx_brands::Sensor::P3395` seperti `inno.rs`, 100..26000 kelipatan 50 (`Sensor3395Max=26000`).

## Bukti REA (Evidence ID)

REA 7.0.0 (`rea:reverse-engineer-anything`) dengan provider **Ghidra 12.2** dijalankan di semua installer dan exe hasil
ekstrak. Ghidra butuh JDK 25: Temurin 25.0.5.1+2 zip resmi (sha256 `849d380a…eb5b`, sama dengan yang dipublikasikan)
diekstrak ke scratchpad dan dipakai lewat `JAVA_HOME` hanya untuk proses REA CLI (tidak diinstal, JDK 21 tidak
disentuh). Evidence ID deterministik (MCP dan CLI memberi ID sama).

**Semua perintah yang dikirim `rexus.rs` cocok dengan dekompilasi REA. Tidak ada yang perlu diubah.**

Dekompilasi:
- Air IV (`air4_OemDrv.exe`, sha256 `b08a3b6d…5e8b664`, PAW3370): `decompile-all` 0x40a000..0x44a000, 680 fungsi,
  manifest `ev_7023dca91693ed715faeb87e2cd3a43cff8b4b48ed377e68f1e4b844b96d9bd0`. Ditambah `decompile` tunggal:
  SendData `ev_70b02962fb7492672ce595cfef5f4303f6f64579d622e241bdcba1f28d92e9c9`, SendCMD
  `ev_325fbad374ac379541df30f4cc8db9b5a40ea33795c2cd45f5b485b2a5932d90`.
- Air IV Gen2 (`gen2_OemDrv.exe`, sha256 `6dc06063…c41b0b`, PAW3395): `decompile-all` 0x401000..0x460000, 1644 fungsi,
  manifest `ev_b08eceac24b1bae7c1fcdaf6f2768d082a000f173b4b5dd96cdee0f0810f57ae`.
- Tabel kecerahan: `read-bytes` 0x5D3570 = `10 1E 3C 5A 80 96 B4 D2 E6 FF`,
  `ev_e8ba6b47e442d6e8b1aeaf2ce4aa2b2c661ad3214597fe37252ae2f896342d1c`.
- Import PE (HID.DLL): Air IV `ev_bc473987796a540922df3ae93b3ba442b806cd92cada4806af4eaf847943c37b`, Mini
  `ev_d1ec15f73fead9d81beb93f50f975137b00fa92c7a07561c31b43c6c2c08e726`, Gen2
  `ev_c0eb462c9eb354f54e8dda1090ea5155035eef6ec9dd9c0c0a113fe523864fa1`.

Per perintah (fungsi Air IV kecuali disebut; sha256 file pseudocode = 16 hex pertama, dari manifest di atas):

| Perintah / klaim | Fungsi REA | Isi yang terbukti | `rexus.rs` |
|---|---|---|---|
| Frame + checksum | `0x448230` SendData (`560e0561…`), `0x4493b0` (`555206f7…`) | report 8, 17 byte, `ck = 0x55 − jumlah byte 0..15`, `HidD_SetFeature`, 3× ulang tiap 50 ms | cocok |
| Tunggu jawaban | `0x447960` (`9e576ab4…`) | 50 × 20 ms sampai byte perintah jawaban = perintah yang dikirim | cocok (timeout sendiri) |
| 01 CheckPsd | `0x447f10` (`a6bbdfb0…`) | `01 00 00 00 08` + 4 byte `rand % 100 + 1`; CID = jawaban[10], MID = [11] (dengan report ID); 0/0 = gagal | cocok |
| 07 tulis flash | `0x4487d0` WriteEEPROM (`a28eb28d…`) | `07 00 aH aL len data`, potongan 10 byte, tunggu jawaban 07 | cocok |
| 0E / 10 profil | `0x448550` (`b0518772…`), `0x4486f0` (`3a3b6f8f…`) | `0E` nol; `10 00 00 00 01 p` | cocok |
| 02 / 09 (SendCMD) | `0x448320` | 09 = restore; **tidak pernah dikirim** | tidak dikirim |
| 0F | `0x4491a0` (`f35dc346…`) | kirim `0F`, hasil = (jawaban[4] == 0); arti tidak diketahui | tidak dikirim |
| Polling 0x00 | `0x449140` (`753cc5f2…`), Gen2 `0x44f6c0` (`c91177fe…`) | 1000 → 1, 500 → 2, 250 → 4, 125 → 8, pasangan `[v, 0x55−v]` | cocok |
| Peta flash | `0x40f960` penulis setting (`37d01d52…`), Gen2 `0x40fa10` (`515f4b35…`) | 0x02 jumlah stage, 0x04 stage aktif, 0x0A LOD, 0xA9 debounce, 0xAD sleep (detik / 10), 0xAF angle snap, 0xB1 ripple, 0xB3 lampu mati saat bergerak, 0x4C/0x54/0x58/0xA0 lampu | cocok |
| Record DPI | `0x448dc0` (`9ac06f3d…`) | `[x, y, (mY << 4) | (mX & 0x0F), 0x55 − flags − y − x]` di 0x0C + 4n, maks 8 stage | cocok |
| Codec PAW3370 | `0x40b820` encoder (`87fce3b4…`), `0x40ba90` pembaca (`64450cce…`) | ≤ 10000: /50 − 1, m 0; ≤ 19000: /100 − 1, m 2; pembaca `(c+1) × (m&2 ? 100 : 50)`, ×2 bila m&1 | cocok |
| Codec PAW3395 | Gen2 `0x40b650` (`04e43966…`), `0x40ba20` (`1f40df70…`), penulis `0x44f2f0` (`38d48200…`), pembaca `0x40e1b0` (`da5caab5…`) | < 26100: /50 − 1; flags `((yHi<<2)|mul)<<4 | (xHi<<2)|mul`; pembaca X = lo | (flags&0x0C)<<6, Y = lo | (flags&0xC0)×4 | cocok (`compx_brands::Sensor::P3395`) |
| Warna stage | `0x448ca0` (`03cf6de4…`) | `[r, g, b, 0x55−r−g−b]` di 0x2C + 4n | cocok |
| Lampu DPI 0x4C | `0x40f960` | efek 0 → `[0, 0x55]`; lain `[e, 0x55−e, BRIGHT[i], 0x55−b, s, 0x55−s]`, BRIGHT di 0x5D3570 | cocok (`inno_keys::light_writes`) |
| Sleep | `0x4427f0` (`4e318237…`) | daftar 10, 30, 60, 300, 600, 900, 1200, 1500, 1800, 2100, 2400 detik | cocok |
| Debounce | `0x40ac90` (`5cd6ec0c…`) | spinner 0..30, ditulis ke 0xA9 | cocok |
| Tombol / macro | `0x40f960` blok "Set Key", `0x449000` (`7a20abc3…`), `0x40ee60` kode tombol (`8ea46ff4…`) | rekaman tombol 0x60 + 4n (16 slot), shortcut `(i+8)×0x20` = 0x100 + 0x20i, macro `(3i+6)×0x80` = 0x300 + 0x180i, mode macro FE / FF / jumlah: **tata letak sama dengan `inno_keys`** | cocok, diaktifkan |
| Kode tombol | `0x40ee60` (Air IV), Gen2 `0x40ef10` (sama, beda nama variabel) | klik `01 m`, nonaktif `00`, DPI `02 01/02/03`, kunci DPI `0A v` (v dari encoder sensor = DPI / 50 − 1), fire `04 kecepatan kali` (dialog 3..255, 0..3), shortcut / media `05`, macro `06 slot FE/FF/n`, polling `07`, profil `09` | cocok dengan `inno_keys::ACTIONS` |
| Blok shortcut | `0x40f100` | `[n, 80|jenis lo hi …, 40|jenis …]`, modifier dilepas lebih dulu; media `02 82 lo hi 42 lo hi` | cocok |
| Blok macro | `0x40f630` (Air IV), Gen2 `0x40f6e0` (identik) | kepala 32 byte (panjang nama, nama UTF-16 ≤ 15 huruf, jumlah event di byte 0x1F), lalu ≤ 70 event `[80/40 | jenis, kode, 0, jeda hi, jeda lo]` | cocok (`MACRO_HEAD` 32, `MACRO_MAX_EVENTS` 70) |

Catatan:
- Gen2 juga punya penulis 0xAB (motion sync, bit 0x2000), tapi app membacanya lewat `ShowMotionSync` (default 0) dan
  Cfg.ini Gen2 tidak punya kunci itu, jadi tetap tersembunyi. Tidak dikirim.
- Cabang "semua stage" penulis DPI Gen2 (`0x44f2f0`, param 0xFF) memasang bit tinggi X tanpa geser 2; cabang satu stage
  dan pembaca memakai `<< 2`. Wispmouse menulis per stage, jadi mengikuti cabang yang cocok dengan pembaca.
- Unknown REA `unk_f9ea301d…5f39` (perintah hanya dari dumpbin) ditutup "verified" (revisi 2, mutasi
  `ev_47ce0fa7…63d5`) dengan bukti yang diimpor ke sesi REA: SendData
  `ev_26cb9212a32b64819da2368770e0f665fbdda2cb736706c59626ec1e427b6e5e`, penulis setting `0x40f960`
  `ev_a6b0523d19b271ac222429e5e2ec3576294639868ff7257565248479c3777440`, encoder PAW3370 `0x40b820`
  `ev_e4df0ec8a8fd6f519c717d7e33a9cf5a13bb0bb53897a8404df1165251910c1c`. Bundle: scratchpad
  `rea\rexus-evidence-bundle-ghidra.json`. Manifest `decompile-all` dikutip saja (CLI tidak bisa menyimpannya sebagai
  bundle).
- Bukti di bagian "Identitas" (VID/PID, CID/MID per model) tetap dari Cfg.ini dan folder skin yang dibuka carver Inno
  sendiri; REA tidak membuka Inno Setup. Daftar Evidence ID inventori per installer: `rexus-rea-ids.tsv` di folder catatan.

## Yang dikirim `rexus.rs` (whitelist `Group::allowed`)

- `03`, `04`, `0E`: addr 0, len 0, data nol. `10`: len 1, profil 0..3. `01`: len 8, 4 byte tantangan 1..100.
- `08`: len 1..10, seluruhnya di 0..189, di blok shortcut 0x100..0x1BF, atau di blok macro 0x300..0xBFF.
- `07`: hanya field setting (satu frame per field, isi dicek: pasangan valid, polling 1/2/4/8, jumlah stage 1..6, stage
  < 6, LOD 1/2, debounce ≤ 30, sleep dari daftar, toggle 0/1, record DPI persis hasil encoder grupnya), warna stage 1..6
  dan lampu DPI 0x4C (2 byte "mati" atau 6 byte efek 1..2 + kecerahan + kecepatan 1..5), dan lewat
  `inno_keys::write_allowed`: record tombol 1..5 (bukan klik kiri), blok shortcut dan macro tombol 1..5.
- Alur tulis sama dengan `inno.rs`: CheckPsd lagi (mouse sama), profil sama, dua bacaan image sama, tulis per field,
  baca balik, kembalikan byte lama kalau gagal. Tombol: blok dulu, lalu record; macro dibandingkan dulu dan hanya ditulis
  kalau beda. Cadangan (`mouse-backup/rexus-*-profil{n}-setting-*.json` untuk image + blok shortcut, `...-macro-*` untuk
  blok macro) sebelum tulisan lampu / tombol / macro pertama per profil.

## Ditinggalkan, dengan alasan

1. **Klik kiri dan scroll** tidak bisa di-remap (sama dengan Inno X1: `inno_keys` tidak pernah menulis tombol 0, scroll
   tidak ada di daftar tombol app).
2. **Lampu utama / logo** (0x54, 0x58, 0xA0, `LedOpt1..7` di Cfg.ini, `ShowMainEffect` default 1): arti `LedOpt` belum
   diurai.
3. **Daxa Pro Wireless (25A7:FA40/FA3F) dan Daxa Air II Pro Wireless (25A7:FA5A/FA59)**: build OemDrv JM01 v20
   (`MUTEX_COMPX_WIRELESS`, `PSD=0x09,0,0,0`, tanpa tabel kecerahan yang sama). Keluarga sama, tapi peta / codec PAW3335 /
   PAW3325 belum dibuktikan.
4. **LW v10 (2EA8:2203)**, **Beiying (258A:1007)**: protokol OemDrv lain, belum dianalisis; 258A:1007 PID Sinowealth generik.
5. Keluarga lain di tabel atas: belum dianalisis (waktu), tidak ada byte yang terbukti.
6. Nilai DPI PAW3370 di atas 19000 (cabang m = 1 / 3): ada di encoder app tapi di luar `DPIRANGE` Rexus.

## Belum terbukti

- Belum ada capture dari mouse asli. CID/MID per nama model dari folder skin (lihat Identitas).
- PID mana dongle / kabel (app tidak membedakan): tidak ada teks mode.
- Arti bit 5..7 event 0A, perintah 0F (REA: hasilnya cuma "jawaban[4] == 0", artinya tidak tertulis di app).
- Persen baterai `[6]` (PEMBANDING Compx).
