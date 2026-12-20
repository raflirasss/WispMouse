# Protokol mouse Vortex Series: Inno X1, Inno X2 dan lainnya (driver `driver/inno.rs`)

Status: **beta, belum dites di mouse asli** (`verified: false`). Analisis 2026-12-15. PC pengembang tidak punya mouse
Inno; tidak ada byte yang dikirim ke perangkat mana pun, dan installer / app resmi tidak diinstal maupun dijalankan.

Label bukti:
- **TERBUKTI**: dibaca dari software resmi (Cfg.ini, text.xml, atau disassembly `OemDrv.exe`), analisis statis.
- **PEMBANDING**: dari driver Wispmouse lain yang memakai keluarga protokol yang sama (`compx_brands.rs` = ATK V HUB,
  `compx.rs` = Press Play). Dipakai untuk mencocokkan, bukan sebagai satu-satunya bukti untuk mengirim.
- **DUGAAN**: belum ada bukti; tidak dipakai untuk mengirim apa pun, atau dipakai hanya untuk tampilan.

## Sumber

`01KRNAY2F4K2EYK0PB0RKRST2E.zip` dari user (2,3 MB) berisi satu file: `Inno X1 Setup v1.0 20231020.exe`.

- Installer = **Inno Setup 5.3.3 (unicode)**. Tidak ada innoextract di PC ini dan tidak ada yang diunduh, jadi isinya
  dibongkar dengan skrip Python kecil: header `setup-0` (dua blok LZMA1) memberi daftar file, data `setup-1` adalah
  satu stream LZMA1 "solid" (3,7 MB) mulai dari awal overlay (`zlb\x1a`).
- Exe di dalamnya disimpan dengan transform Inno "CallInstructionOptimized" (alamat relatif E8/E9 dijadikan absolut per
  blok 64 KiB, versi 5.2+, tanpa flip byte tinggi). Transform itu dibalik dulu; buktinya: call di `0x40E119` setelah
  dibalik tepat menuju thunk `HidD_SetFeature`.
- Disassembly: `dumpbin /DISASM` dari Visual Studio Build Tools yang sudah terpasang (Ghidra/IDA tidak ada). MFC x86,
  ada string debug yang banyak membantu (`SendCMD`, `WriteEEPROM`, `GetProfile (0x0C~0x2B) (DPI)(x y mul crc)`, ...).

File yang terpasang oleh installer (TERBUKTI, dari `setup-0`): `{app}\OemDrv.exe` (app, 2 MB), `{app}\InitSetup.dll`,
`{app}\Cfg.ini`, `{app}\en\text.xml`, `{app}\sc\text.xml`, `{app}\skins\...` (gambar, `skins\4601\` = CID 46 MID 01),
`{localappdata}\JM03\lang.ini`. PDB path di exe: `d:\OEM\JM\...\OemDrv.pdb`, mutex `MUTEX_JM_WIRELESS`.
Nama exe app resmi: **`OemDrv.exe`** (TERBUKTI). Catatan: nama ini generik, app OEM lain bisa memakai nama yang sama.

Semua hasil ekstraksi dan disassembly sudah dihapus dari scratchpad setelah analisis. Zip milik user tidak disentuh.

## Identitas perangkat (TERBUKTI, Cfg.ini)

| Kunci | Nilai |
|---|---|
| `Title` | Inno X1 (baris lama yang dikomentari: `PHYLINA S450`, jadi template app dipakai juga untuk produk lain) |
| `VID` / `PID` / `PID2` | 0x25A7 / **0xFA7B** / **0xFA7C** |
| `[DEV_1]` | `CID=0x46`, `MID=0x01`, `Sensor=0x3395`, `ShowLOD=1`, `SleepTime=60`, `SleepTimeCheck=1`, `DM=6`, `DPI=400,800,1600,2400,3200,6400`, `DEFLEVEL=1` |
| `[OPT]` | `Debounce=8`, `Sensor3395Max=26000`, tidak ada `DebounceRange` |

Hanya satu model di Cfg.ini. Mana PID kabel dan mana PID dongle **tidak terbukti** (app memperlakukan keduanya sama),
jadi Wispmouse tidak menampilkan teks mode (`State.mode = None`). VID 0x25A7 dipakai banyak OEM, karena itu model
dicek lewat CID/MID sebelum setting dibaca atau ditulis.

## Transport (TERBUKTI)

App mencari dua koleksi HID per perangkat (`FindDev`, struktur per path berisi panjang report, usage page, usage, VID):

| Peran | Usage page / usage | Syarat panjang | Dibuka dengan |
|---|---|---|---|
| perintah (`hCmd`) | **0xFF02 / 2** | FeatureReportByteLength = 17 | `FILE_GENERIC_WRITE` |
| jawaban + event (`hNotify`) | **0xFF01 / 0** | InputReportByteLength = 17 | `FILE_GENERIC_READ`, overlapped |

- Kirim: `HidD_SetFeature(hCmd, buf, 17)` dengan `buf = 08 payload[15..16] ck`, `ck = 0x55 - sum(buf[0..15])`
  (dihitung sebagai dua jumlah genap/ganjil, hasilnya sama). Gagal = coba lagi 3x, jeda 50 ms. **Bukan** output
  report seperti Press Play / ATK (PEMBANDING: mereka `08` output report di FF02 / FF04).
- Terima: thread membaca `hNotify` dengan `ReadFile` 17 byte, **report ID 9**. Byte setelah ID: `cmd status addrHi addrLo
  len data[10] ..`. Jawaban dicocokkan hanya lewat `cmd`; `status` harus 0. Checksum jawaban tidak dicek oleh app.
  Menunggu sampai ~1 s (50 x 20 ms).
- Pasangan koleksi dicocokkan dengan mengirim GetConnectStatus di FF02 lalu melihat koleksi FF01 mana yang menerima
  report dalam 1 s. Wispmouse melakukan hal yang sama (`open_pair`).

## Perintah

| cmd | Nama di app | Payload (setelah ID 8) | Jawaban | Wispmouse |
|---|---|---|---|---|
| 01 | CheckPsd | `01 00 00 00 08 r0 r1 r2 r3 00 ..`, r = `rand() % 100 + 1` | [10] CID, [11] MID (0/0 = gagal) | kirim (TERBUKTI), cek model |
| 02 | TellDrvStatus (1 saat app buka, 0 saat tutup) | `02 00 00 00 01 v` | | **tidak** |
| 03 | GetConnectStatus | `03 00 ..` | [6] online | kirim |
| 04 | GetBattery | `04 00 ..` | [6] level, [7] charging | kirim |
| 07 | WriteEEPROM | `07 00 aH aL len data` (potongan ≤ 10) | status | kirim, hanya field di bawah |
| 08 | ReadEEPROM | `08 00 aH aL len` (≤ 10) | data di [6..] | kirim: 0..189, 0x100..0x1BF (combo), 0x300..0xBFF (macro) |
| 09 | SendCMD 9 (dipanggil saat "restore") | | | **tidak pernah** (reset pabrik) |
| 0A | event dari mouse | | [6] bit, [7] stage, [8] polling, [10] profil | dibaca |
| 0E | GetCurProfile | `0E 00 ..` | [6] profil 0..3 (> 3 diabaikan) | kirim |
| 10 | SetCurProfile (`0x4518F0`) | `10 00 00 00 01 p`, p = 0..3 | status | kirim |
| 0F | perintah profil di app Press Play, tidak dipakai app ini | | | **tidak** |

Indeks jawaban di atas memakai indeks report lengkap (byte 0 = ID 9), sama seperti `compx`.

Event 0A (TERBUKTI dari dispatcher `0x450960`): bit 0 → pesan "stage" dengan byte 7, bit 1 → byte 8 & 0x0F (polling),
bit 2 → byte 10 (profil), bit 7 / 6 / 5 → pesan 4 / 5 / 6 tanpa nilai. Wispmouse: bit 0 = baca ulang stage,
bit 1 / 2 = baca ulang semua setting, bit 6 = baca baterai (**DUGAAN**, mengikuti arti bit 6 di Press Play Compx; hanya
memicu baca).

## Peta flash (TERBUKTI, `GetProfile` / `SetProfile`)

Setiap nilai `[v, 0x55 - v]`. App membaca 181 byte dalam potongan 10 (jadi 0..189), jeda 10 ms.

| Addr | Isi | Nilai di app | Wispmouse |
|---|---|---|---|
| 0x00 | polling | 1 = 1000, 2 = 500, 4 = 250, 8 = 125 Hz; kode lain = profil dianggap rusak | baca/tulis |
| 0x02 | jumlah stage | 1..`DM` (6 untuk X1) | baca/tulis |
| 0x04 | stage aktif (mulai 0) | ≤ 8 | baca/tulis |
| 0x0A | LOD | radio 1 / 2 (default = nilai `ShowLOD` = 1) | baca/tulis |
| 0x0C + 4n | DPI n (8 slot): `[x, y, flags, check]` | lihat bawah | stage 1..6 |
| 0x2C + 4n | warna DPI stage n: `[r, g, b, check]` | | baca/tulis, stage 1..6 |
| 0x4C, 0x4E, 0x50 | lampu DPI: efek, kecerahan, kecepatan | lihat "Lampu DPI" | baca/tulis |
| 0x54, 0x58, 0xA0 | lampu logo / utama | disembunyikan untuk X1 (`ShowMainEffect=0`, logo default 0) | tidak |
| 0x60 + 4n | tombol n (0..5) | lihat "Tombol" | baca/tulis, kecuali tombol kiri |
| 0xA9 | debounce (ms) | 0..30 (`DebounceRange` default 0x1E00), default 8 | baca/tulis |
| 0xAB | motion sync | ditulis app, tapi `ShowMotionSync` default 0 → disembunyikan untuk Inno X1 | tidak |
| 0xAD | sleep (detik / 10) | 10, 30, 60, 300, 600, 900, 1200, 1500, 1800, 2100, 2400 s | baca/tulis |
| 0xAF | angle snapping ("FixLine") | 0/1 | baca/tulis |
| 0xB1 | ripple control | 0/1 | baca/tulis |
| 0xB3 | lampu mati saat bergerak ("移动关灯光", `tc_adv_str23`, tampil bersama sleep) | 0/1 | baca/tulis |
| 0xB5, 0xB7 | (default 6 dan 1, arti tidak diketahui) | | tidak |
| 0x100 + 0x20n, 0x300 + 0x180n | combo key, macro tombol n | lihat "Combo" dan "Macro" | baca/tulis, n = 1..5 |

Label UI (TERBUKTI, `en\text.xml`): "LOD", "Ripple control", "Angle snapping", "Motion sync", "Dormancy time",
"Debounce", "Polling Rate". Label mm untuk LOD tidak ada di text.xml; "1 mm / 2 mm" diambil dari ATK hub
(PEMBANDING, PAW3395).

App menulis **satu field per frame** (`WriteEEPROM(addr, 2)` atau satu record DPI 4 byte), bukan blok seperti ATK hub.
Wispmouse meniru itu persis.

### Record DPI PAW3395 (TERBUKTI)

Penulis per stage (`0x451FC0`, cabang satu stage) dan pembaca (`0x40D590`), sensor 0x3395:
- `code = dpi / 50 - 1` untuk dpi < 26100 (di atasnya `dpi / 100 - 1` dengan bit "mul" = 1; tidak dipakai karena
  `Sensor3395Max=26000`).
- `flags = ((yHi << 2) | mulY) << 4 | (xHi << 2) | mulX`, `check = 0x55 - flags - y - x`.
- Pembaca: `x = lo | (flags & 0x0C) << 6`, `dpi = (x + 1) * 50`, dikali 2 kalau bit mul.
- Tabel DPI app untuk 3395: 50..26000 kelipatan 50.

Ini sama byte-per-byte dengan `compx_brands::Sensor::P3395.encode_dpi` untuk 100..26000 (dites untuk setiap nilai),
jadi encoder itu dipakai ulang. Wispmouse memakai 100..26000: 50 DPI tidak ditampilkan (0 = keep).

Catatan: cabang "semua stage" app (`ebx = 0xFF`) menaruh bit tinggi X tanpa geser 2 (kelihatannya bug vendor untuk
DPI > 12800). Wispmouse hanya memakai cabang satu-stage.

## Tombol, combo, macro, lampu, profil (TERBUKTI, 2026-12-16; codec `driver/inno_keys.rs`)

Semua byte cek = `0x55 - jumlah`. App menulis potongan 10 byte dihitung dari awal blok, jeda 10 ms, tanpa frame pembuka.

**Tombol** (`0x60 + 4n`, encoder `0x410B80`, satu tulisan 4 byte): `[tipe, p1, p2, cek]`. n: 0 kiri, 1 kanan, 2 tengah,
3 back, 4 forward, 5 DPI (Cfg.ini `KM=12` = 6 tombol).

| Record | Arti | | Record | Arti |
|---|---|---|---|---|
| `00 00 00` | nonaktif | | `05 00 00` | combo / media (isi di blok combo) |
| `01 m 00` | klik, m = 1/2/4/8/16 | | `06 n rep` | macro |
| `02 01/02/03 00` | ganti stage / DPI+ / DPI− | | `07 00 00` | ganti polling |
| `04 i n` | fire key, i = 3..255, n = 0 ditahan, 1..3 kali | | `09 00 00` | ganti profil |
| `0A v 00` | kunci DPI, v = DPI / 50 − 1 (daftar app: 100..1100) | | | |

Menu app untuk X1 (`0x415500`) **tidak** punya scroll, klik ganda, atau saklar lampu: record itu tampil "Kustom" dan
tidak pernah ditulis.

**Combo** (`0x100 + 0x20n`, `0x410E20`): `[jumlah, jumlah x [80 tekan | 40 lepas + jenis, lo, hi], cek]`; jenis 0 modifier
(bitmask), 1 tombol, 2 media. Urutan lepas: **modifier dulu, baru tombol** (app Press Play kebalikannya, jadi
`compx_keys` tidak bisa dipakai apa adanya).

**Macro** (`0x300 + 0x180n`, `0x411350`, `0x4117ED`): `[panjang nama byte, nama UTF-16LE 30 byte, jumlah event,
event x [80|40 + jenis, v, 0, jeda hi, jeda lo], cek(jumlah + event), 00 00 00]`, maksimal 70 event; jenis 0 modifier,
1 tombol, 4 tombol mouse. `rep`: 1.. = jumlah ulang, FE = selama ditahan, FF = sampai tombol apa pun ditekan. Mode "tekan
lagi untuk berhenti" tidak ada di app ini. **App selalu menyimpan macro tombol n di blok n** (nomor slot = nomor tombol),
jadi Wispmouse menolak pasangan lain. Boleh dilonggarkan kalau nanti terbukti di mouse asli.

**Lampu DPI** (`0x411CDC`): efek 0 mati, 1 menyala, 2 bernapas; kecerahan level 1..10 =
`10 1E 3C 5A 80 96 B4 D2 E6 FF`; kecepatan 1..5. "Mati" hanya menulis pasangan efek di 0x4C (2 byte), selain itu ketiga
pasangan ditulis sekaligus (6 byte). Tidak ada flag nyala di 0x52 seperti di Spirit Pro.

**Profil**: 4, baca `0E`, ganti `10`. Isi flash yang dibaca setelah itu milik profil aktif.

Alur tulis: model dan mouse sama → profil di mouse = profil yang tampil → dua bacaan sama → cadangan sekali per profil di
`mouse-backup` (`inno-x1-profil{n}-{setting|macro}-{waktu}.json`) → tulis → baca balik → kalau gagal, byte lama
ditulis kembali apa adanya. Dites lewat mouse simulasi (`simulated_mouse`), belum di mouse asli.

Fitur app yang tidak dibuat: fire key dengan angka bebas (hanya beberapa pilihan tetap), macro gerakan kursor (jenis 5),
reset pabrik (`09`, dilarang), DPI pemrosesan gambar / setting
kursor Windows (bukan isi mouse).

**Jumlah stage** (TERBUKTI, 2026-12-16): daftar pilihan di halaman DPI berisi 1..`DM` (`0x407F21`). Saat diganti, app
menulis flag 0x80 = hanya pasangan di 0x02 (`0x40888E`, `0x411FD5`). Stage aktif baru ikut direset kalau
`SyncChangeDpiLevel=1`; X1 tidak memakainya. Wispmouse memindahkan stage aktif ke stage terakhir kalau stage lamanya
tidak dipakai lagi (tulisan 0x04 biasa). Record DPI di luar jumlah itu tidak disentuh.

## Yang dikirim Wispmouse (whitelist `allowed()`)

- `03`, `04`: addr 0, len 0, data nol.
- `01`: addr 0, len 8, 4 byte tantangan 1..100, sisanya nol.
- `0E`: addr 0, len 0. `10`: addr 0, len 1, nilai 0..3.
- `08`: len 1..10, seluruhnya di 0..189, 0x100..0x1BF atau 0x300..0xBFF, data nol.
- `07`: hanya (addr, len) di `FIELDS`: 0x00/2, 0x02/2 (1..6), 0x04/2, 0x0A/2, 0x0C..0x20/4 (stage 1..6), 0xA9/2, 0xAD/2, 0xAF/2,
  0xB1/2, 0xB3/2, ditambah yang dilewatkan `inno_keys::write_allowed` (tombol 1..5, blok combo / macro 1..5, warna stage
  1..6, lampu 0x4C). Isinya dicek: pasangan valid, polling 1/2/4/8, stage < 6, LOD 1/2, debounce ≤ 30, sleep dari daftar,
  toggle 0/1, record DPI harus persis hasil encoder (x = y, 100..26000), sisa frame nol.
- Semua frame lewat `allowed()` tepat sebelum `set_feature` (di `xfer_with`).

## Alur aman

- `connect`: cari pasangan FF02/2 + FF01/0, cocokkan lewat GetConnectStatus.
- `read_all`: online → CheckPsd (CID/MID) → model harus (0x46, 0x01), kalau tidak: terdeteksi saja, tanpa baca setting
  dan tanpa tulis → baterai → image 0..189.
- `fresh_settings`: baca image (untuk ganti stage / polling dari tray, battery saver).
- `apply_settings`: model dikenal → CheckPsd lagi (mouse yang sama) → tolak kalau State basi (event 0A belum
  ditangani atau baca ulang tertunda) → baca image dua kali (atau sekali + bacaan `fresh_settings` < 2 s) dan harus
  sama → `check_settings` → `patch` (bandingkan target dengan bacaan itu, hanya field yang beda) → tulis per field →
  read-back penuh dan bandingkan.
- Nilai yang tidak bisa ditampilkan = 0 (keep): polling selain 125..1000 Hz, stage di luar 6 yang tampil, record DPI
  yang tidak akan kita tulis sendiri. Debounce tidak punya keep (0 ms nilai nyata): nilai tidak valid tampil 8 dan
  hanya ditulis kalau user memilih nilai lain.

## Belum terbukti

- Inno X2: lihat bagian "Inno X2" di bawah (terdeteksi saja).
- Belum ada capture dari mouse asli. Semua di atas dari kode app.
- PID mana dongle / kabel; apakah polling bisa diubah lewat kabel (app tidak membedakan).
- Arti level baterai `[6]` (persen 0..100 diasumsikan seperti Compx; app punya 4 ikon `power1..4`).
- Apakah firmware butuh CheckPsd sebelum perintah lain (Wispmouse tetap mengirimnya, seperti app).
- Usage koleksi FF01 = 0 dibaca dari offset struktur app; kalau Windows melaporkan usage lain, mouse tidak ditemukan
  (aman: tidak ada yang dikirim).
- Arti bit 6 / 7 / 5 event 0A, field 0xB5 / 0xB7.
- Apakah tiap profil punya blok combo dan macro sendiri (cadangan dibuat per profil untuk berjaga-jaga).

---

# Inno X2 / Inno X2 V2 (struct `VortexDetected` = `InnoX2`, caps `CAPS_X2`, id `vortex-other`): terdeteksi saja

Model terpisah dari X1: firmware, chip dan app resmi lain. Tidak ada yang dikirim atau dibaca; mouse hanya tampil
dengan nama lewat kabel.

## Sumber X2

- `01KRNAQWCQ4CNEZQXZHQA4Y8MK.zip` (zip resmi Inno X2 dari vortexseries.net/support/software),
  berisi `Inno X2 Wireless Mouse 20240826/Inno X2 Wireless Mouse.exe` (Inno Setup 6.1.0). Dibongkar statis di scratchpad
  (zlib + transform call E8/E9 Inno 6 dengan flip byte atas), tidak diinstal, tidak dijalankan; hasil bongkaran sudah dihapus.
- File yang dibaca: `{app}\Mouse.exe` (UI DuiLib, pdb `...\G9\3395\Inno X2\Code\Bin\Mouse.pdb`) dan dua salinan identik
  `hiddriver_1.dll` / `hiddriver_2.dll` (ekspor `Set_VIDPID`, `Open_DevMonitor`, `Open_FeatureDevice`, `SetFeature`,
  `GetFeature`, `Hid_Read`, `Hid_Write`). Disassembly dengan dumpbin.
- Pembanding: spec web driver Vortex (`vortex-webdriver-spec.md` di folder catatan bersama, bagian 4 "Ignix V2 / BK HUB")
  dan `driver/atlas3315.rs`.

## Identitas (TERBUKTI, `Mouse.exe` konstruktor 0x407F63)

| Perangkat | VID:PID | Peran | Bukti |
|---|---|---|---|
| Kabel | 1D57:FA61 | app menulis ke sini kalau ada, menampilkan teks charging | `Set_VIDPID(0x1D57, 0xFA61)` pada hiddriver_2 |
| Receiver 2.4 GHz | 1D57:FA60 | event online + baterai, tulis menunggu ACK | `Set_VIDPID(0x1D57, 0xFA60)` pada hiddriver_1 |

Peran kabel/receiver: DUGAAN kuat dari alur app (lihat event di bawah), bukan dari nama.
String `VID&02045E` / `PID&0040` di `Mouse.exe` dipakai jalur Bluetooth LE (GATT); BLE tidak didukung Wispmouse.

## Transport (TERBUKTI, hiddriver.dll)

- Koleksi tulis: usage page **0x000B**, usage 0; `SetFeature(buf, len)` = `HidD_SetFeature` apa adanya, byte 0 = report ID.
- Koleksi event: usage page **0x000A**, usage 0; thread membaca input report dan hanya meneruskan report **3**:
  `03 a b c d` → kode = `b<<8 | a`, nilai = `d<<8 | c`.
- `GetFeature` diekspor tapi **tidak pernah dipanggil** `Mouse.exe`. Tidak ada perintah baca setting.

## Frame tulis app X2 (TERBUKTI ID/panjang, isi sebagian)

| Report | Panjang | Isi | Fungsi app |
|---|---|---|---|
| 0x04 | 0x38 | `04 38 01 ...` blok DPI/sensor | 0x413E50 |
| 0x05 | 0x0F | `05 0F 01 ...` sleep/debounce dll, jumlah 16-bit (big endian) di akhir | 0x413C14 |
| 0x06 | 0x09 | `06 09 01 code ~code`, code 8/4/2/1 = 125/250/500/1000 Hz | 0x413D0F |
| 0x0C | 0x0A | `0C 0A 01 FE 01 FE ...` (dikirim pada kondisi khusus, arti belum jelas) | 0x413BDA |
| 0x09 | 0x40 × 3 | potongan 60 byte, header `09 40 x chunk` (makro/tombol) | 0x4133E0 |
| ? | 0x83, 0x3B | dua blok lain (tombol / lampu, belum dibaca) | 0x414444, 0x414672 |

Lewat receiver app menunggu event ACK 0x5010 (nilai 0 = diterima), sampai 10 kali, 500 ms jeda.

## Event input report 3 (TERBUKTI dari dispatcher 0x413140)

| Kode | Nilai | Arti di app |
|---|---|---|
| 0x1000 | 1..8 | stage DPI aktif (nilai − 1) |
| 0x2000 | 1..8 | indeks polling |
| 0x4010 | byte rendah 0 = mouse offline; byte tinggi 1..10 | status receiver, baterai = nilai × 10 % |
| 0x5010 | 0 | ACK tulis |
| 0x6000 | 1..10 | level baterai (× 10 %) |
| 0x7000 | 0..7 | field profil 0x94C (dipakai di report 05) |
| 0x8000 | 1..5 | belum jelas |

## Keluarga protokol (PEMBANDING)

ID report 04/05/06/0C, polling dengan byte komplemen, jumlah 16-bit big endian, ACK `id 50 status report` dan
koleksi 0x000B/0x000A sama dengan **Beken** (`atlas3315.rs`, Ignix V2 "BK HUB"). Keluarga itu punya baca bertahap
`A0 id len 00 profil 00 00 00` + GetFeature, tapi perintah itu **tidak ada di software X2**, jadi tidak dikirim ke X2.

## Keputusan

- Fitur app resmi X2 (TERBUKTI dari XML antarmukanya, 2026-12-16): 8 stage DPI + warna, polling, lampu (mode, kecerahan,
  kecepatan, warna), tombol (juga klik ganda, fire button, scroll, tilt, combo), macro (ulang n kali / sampai tombol apa pun
  / ditahan), sleep, bangun saat digerakkan, LOD, debounce, ripple, angle snap, motion sync. Profilnya disimpan di PC, bukan
  di mouse. Semuanya hanya bisa ditulis buta: tidak bisa dicadangkan, dibaca balik, atau dikembalikan, jadi syarat `audit-fitur-semua-mouse.md` tidak terpenuhi.
- X2 **terdeteksi saja** (`settings: false`): app resmi hanya menulis blok utuh dari profil lokal dan tidak pernah
  membaca, jadi aturan Wispmouse "tulis hanya setelah baca di apply yang sama" tidak bisa dipenuhi dengan bukti X2 sendiri.
- Zip resmi **Inno X2 V2** (`01KRNAV9E5JMR3KWCXKTGFSHF1.zip`) identik byte-per-byte (sha256 sama) dengan zip Inno X2:
  X2 V2 = mouse yang sama untuk Wispmouse.
- Hanya kabel **FA61** yang diklaim. Receiver **FA60** sama dengan receiver ATLAS 3315 dan Ignix V2. Sejak audit
  2026-12-15 driver ATLAS hanya mengambil FA60 kalau event input report 3 dari mouse itu sendiri membawa deviceId 0x10
  (ATLAS); deviceId lain (X2 / ONI R1 / Ignix V2) atau belum ada event = tidak diklaim, tidak ada yang dikirim, dan
  jendela menampilkan alasannya.
- `official_exe: None`: nama `Mouse.exe` terlalu umum, dan driver ini tidak pernah menulis.

## Inno X2 lain di situs Vortex (bukan hardware ini)

Web driver Vortex menyebut "INNO X2M" / "INNO X2PRO" (dan X2 4K/8K) dengan VID:PID **3151:402A / 402D**, protokol
RongYuan, usage page 0xFFFF. Itu revisi hardware lain dan **tidak** ditangani driver ini (software-nya belum dianalisis).

---

# Mouse Vortex Series lain (dianalisis statis 2026-12-15, zip resmi dari vortexseries.net/support/software)

Semua zip diunduh ke scratchpad atas izin user, dibongkar tanpa diinstal/dijalankan, lalu dihapus.

| Mouse | Zip | App | VID:PID (TERBUKTI) | Keluarga | Di Wispmouse |
|---|---|---|---|---|---|
| ONI R1 | 01KRNB18MEPZ4TBRYM4NH02HDX | `Mouse.exe` + `hiddriver_1/2.dll` (XinMaiGao, pdb `...\M8\3311\AP(ONI R1)`) | 1D57:FA61 kabel, 1D57:FA60 receiver (`Set_VIDPID`, 0x4080A3) | Beken, sama persis dengan Inno X2; hanya menulis, `GetFeature` tidak dipanggil | terdeteksi saja lewat kabel, tampil "Inno X2 / ONI R1" (PID sama, tidak bisa dibedakan tanpa mendengar mouse) |
| ONI X1 | 01KRNAZQYY6H0ZX7F0DHDY9F3D | `OemDrv.exe` "ONI X1 Setup v1.0.3", Cfg.ini `Protocol=3`, `Sensor=0x3311`, `Identify=4d,33,30,30` | 088D:062E kabel, 089D:062F receiver | protokol OemDrv nomor 3, **belum dianalisis** (app memakai HidD_SetFeature/GetFeature) | terdeteksi saja |
| GX770 | 01KRNB3M3FQZDNJNK3ZSC5Y88Z | `OemDrv.exe` "Vortexseries GX770" 2021, `Sensor = 0x3370` | 2EA8:2203 | belum dianalisis (HID lewat DLL kecil dengan Set/GetFeature, Set/GetInputReport) | terdeteksi saja |
| GX107 | 01KRNB210YBNVNXENFJE0RBQKN | `OemDrv.exe` "GX107 Gaming Mouse" v1.0.5, `Sensor = 0x3327` | 258A:0027 | Sinowealth, belum dianalisis | **tidak dimasukkan**: 258A:0027 PID Sinowealth generik, banyak mouse lain memakainya |
| Ignix F1/F3/F5/F7/R1 (+ Pro) | 01KRN8WAZ83QYT8612S113Y1X2 (wakil) | `IGNIX.exe` + 10× `hiddriver.dll` (ZYL, "Code(Query-20251222)") | kabel 1D57:222E dan lain-lain, receiver 1D57:FA60 / FA65 | Beken | dicakup spec web driver (bagian 5); tidak dibuat di sini |
| Lumi G1/G5 | 01KRMYC4R950XXYSDRKXJGH3WY (wakil) | `Lumi.exe` + `hiddriver.dll` (ZYL) | kabel 1D57:222F / 222E, receiver 1D57:FA60 / FA65 | Beken | dicakup spec web driver (bagian 5); tidak dibuat di sini |
| Inno X2 4K/8K, X2M, X3 | 01KRNC7T7V1BRY7FG2JAR9B1NY (wakil) | Electron "VortexSeries_setup_2.1.94" (NSIS + 7z), service native `resources/app/iot_driver.exe` (Rust, hidapi, modul `dj_dev_api`, `dj_hid_device/vender_dev.rs`) | 3151:xxxx (spec web driver) | RongYuan | dicakup spec web driver (bagian 1). report ID dan checksum terbukti dari `iot_driver.exe`, lihat bagian RongYuan di bawah |
| Ignix V2, Ignix Xtreme, Inno X3 Pro | tidak diunduh | | | Beken / Compx / DriverCore | sudah terbukti penuh di spec web driver |

Catatan bentrok: receiver 1D57:FA60 dipakai ATLAS 3315, Ignix V2, Inno X2, ONI R1, Ignix, dan Lumi (receiver Ignix/Lumi
juga FA65). `atlas3315.rs` mengambil FA60 hanya setelah mouse di baliknya mengirim event dengan deviceId 0x10 (ATLAS);
sebelum itu receiver hanya didengar (read-only) dan `State.error` menjelaskan kenapa belum tersambung.

## RongYuan (Inno X2M / X2 PRO / X2 4K-8K / X3, 3151:xxxx): report ID dan checksum (TERBUKTI dari service native)

Sumber: zip resmi `01KRNC7T7V1BRY7FG2JAR9B1NY.zip` → NSIS `VortexSeries_setup_2.1.94(WIN20250517).exe` → 7z →
`resources/app/iot_driver.exe` (Rust x86, hidapi statis; gRPC `127.0.0.1:3814`). Dibaca dengan dumpbin, tidak dijalankan.
Alamat = VA di file itu.

- **Report ID 0, feature report.** Fungsi kirim perangkat HID biasa (0x567FC0, metode ke-1 vtable 0x8E525C) membuat
  buffer baru `[0x00] + data`, lalu memanggil `HidDevice::send_feature_report` (0x703000) → `hid_send_feature_report`
  (0x8B0720) → `HidD_SetFeature` (pointer dari `GetProcAddress`, global 0xA0A3C0). hidapi mengisi nol sampai
  `FeatureReportByteLength` kalau data lebih pendek.
- Jenis perangkat kedua (vtable 0x8E5240, kirim 0x5304C0) memakai `[0x06] + data` lewat `hid_write` (output report 6):
  jalur lain (kemungkinan BLE / keyboard), bukan untuk mouse USB di Wispmouse. DUGAAN untuk perannya.
- **Checksum** (0x569E40..0x56A11F, dipilih dari `checksumtype` permintaan gRPC, byte +0x80 state; flag perangkat byte +0x26):
  - data permintaan disalin ke Vec lalu diisi nol sampai **66 byte** (0x876FC0 dengan 0x42);
  - **BIT7 (0)**: `cs = NOT(jumlah 7 byte)` = `0xFF − sum`; flag == 2: jumlah byte 0..6 → ditulis di byte **7**;
    flag lain: jumlah byte 1..7 → byte 8 (byte 0 tidak dihitung);
  - **BIT8 (1)**: sama, 8 byte: flag == 2: byte 0..7 → byte **8**; flag lain: byte 1..8 → byte 9;
  - **NONE (2)**: tidak diubah.
  - Jadi rumus tebakan spec web driver (`byte7 = 0xFF − sum(byte0..6)`) **terbukti** untuk flag == 2. Arti flag +0x26
    (diisi dari struct info perangkat, 0x52FE3F) belum terbukti; DUGAAN: 2 = mouse / "dangle mouse", cocok dengan frame
    halaman yang memulai perintah di byte 0.
- Belum dibuktikan dari service: cara membaca `id` model (1670 / 1506 / …), baterai dan status online.
