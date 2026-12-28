# Log temuan: Press Play Spirit V2 Wireless

Label: **[TERBUKTI]** = dilihat langsung dari device/capture/kode. **[DUGAAN]** = belum diverifikasi.

Belum ada satu byte pun yang dikirim ke mouse/dongle. Semua langkah sejauh ini read-only.

---

## Fase 1: Identifikasi perangkat (2026-12-14)

### Tool
- Python 3.15.2, venv di `.venv/`, paket `hidapi` (cython-hidapi). Tanpa driver/admin.
- `proto/enumerate.py`: list interface HID (read-only).
- `proto/descriptors.py`: dump report descriptor + HidP caps (read-only, handle query-only).
- `proto/listen.py`: baca input report vendor secara pasif (tidak mengirim apa pun).
- Dump mentah: `docs/raw/phase1-dongle-*.txt`.

### Mode dongle 2.4 GHz [TERBUKTI]
| Field | Nilai |
|---|---|
| VID:PID | `A8A5:2255` |
| Manufacturer string | `YJX-CHIP` |
| Product string | `USB Receiver` |
| Serial | `D1K_260622u273_A7eV1` |
| bcdDevice | `0x0273` |
| Composite | 3 interface (MI_00, MI_01, MI_02) |

### Mode kabel USB-C [TERBUKTI, dicolok langsung 2026-12-14]
| Field | Nilai |
|---|---|
| VID:PID | `A8A4:2255` (VID beda 1 dari dongle) |
| Manufacturer string | `YJX-CHIP` |
| Product string | `SPIRIT` |
| Serial | `YJX-260630V227` |
| bcdDevice | `0x0227` |
| Layout interface | sama: MI_00 (Col01-04), MI_01 (Col01-05), MI_02 |

- Dump: `docs/raw/phase1-wired-*.txt`.
- Saat mouse dicolok kabel, `A8A5` tidak muncul di enumerasi (dongle dicabut, atau [DUGAAN] receiver hilang dari bus/ tidak aktif saat mode kabel).
- **Descriptor semua collection identik dengan dongle** (report ID, ukuran, usage page sama). Beda kosmetik saja: MI_02 LogMax ditulis `25 FF` (kabel) vs `26 FF 00` (dongle); urutan usage di System Control MI_00 Col03 tertukar (0x82/0x81).
- [DUGAAN] A8A4 = mouse, A8A5 = receiver. Karena layout sama persis, receiver kemungkinan meneruskan command vendor apa adanya ke mouse; perbedaan mungkin di byte header/target (perlu dibuktikan di Fase 3).
- [DUGAAN] `260622` / `260630` di serial = tanggal build firmware (2026-06-22 dongle, 2026-06-30 mouse). `u273`/`V227` cocok dengan bcdDevice.
- `1D57:FA60` (tidak present) dan `0C45:8006` (SONIX "M87 wired keyboard") bukan target.

### Interface dongle A8A5:2255 [TERBUKTI]
Ukuran byte dari `HidP_GetCaps` termasuk byte report ID. Tidak ada feature report sama sekali di semua collection.

| Iface/Col | Usage page / usage | Report ID | Input | Output | Fungsi |
|---|---|---|---|---|---|
| MI_00 Col01 | 0x0001 / 0x02 Mouse | 0x02 | 9 | - | Mouse: 16 tombol, X/Y 16-bit, wheel, AC Pan |
| MI_00 Col02 | 0x000C Consumer | 0x03 | 5 | - | Media key |
| MI_00 Col03 | 0x0001 / 0x80 System ctl | 0x04 | 2 | - | Power/sleep key |
| MI_00 Col04 | **0xFFA5 / 0x88** | 0x09 | 2 | - | Vendor, input 1 byte saja |
| MI_01 Col01 | 0x0001 / 0x06 Keyboard | 0x01 | 9 | 2 | Keyboard (untuk macro/remap ke tombol keyboard) |
| MI_01 Col02 | 0x000C Consumer | 0x03 | 3 | - | Media key |
| MI_01 Col03 | 0x0001 / 0x80 System ctl | 0x04 | 2 | - | |
| MI_01 Col04 | **0xFF05 / 0x02** | 0x0A | 64 | - | Vendor, input-only 63 byte |
| MI_01 Col05 | **0xFF06 / 0x02** | 0x0B | 64 | 64 | Vendor, in+out 63 byte |
| MI_02 | **0xFF01 / 0x10** | (tanpa ID) | 65 | 65 | Vendor, in+out 64 byte, interface sendiri |

Kandidat jalur konfigurasi (semua [DUGAAN] sampai ada capture/kode):
- **MI_02 (0xFF01)**: in/out 64 byte tanpa report ID, interface khusus. Kandidat terkuat untuk command config.
- **MI_01 Col05 (0xFF06, ID 0x0B)**: in/out 63 byte. Kandidat kedua.
- **MI_01 Col04 (0xFF05, ID 0x0A)**: input-only, kemungkinan notifikasi (status/baterai/event).
- **MI_00 Col04 (0xFFA5, ID 0x09)**: input 1 byte, kemungkinan event kecil (mis. DPI berubah/koneksi).

Catatan WebHID: karena tidak ada feature report, nanti pakai `sendReport()` + event `inputreport`, bukan `sendFeatureReport()`. Filter WebHID pakai `usagePage` 0xFF01/0xFF06.

### Observasi lain
- Listener pasif 8 detik saat idle: tidak ada input report spontan di 4 collection vendor.
- Semua collection (termasuk mouse) bisa dibaca descriptor-nya lewat hidapi tanpa admin.

### TODO Fase 1
- [x] Colok mode kabel, dump descriptor A8A4:2255.

---

## Fase 2: Prior art (2026-12-14)

### Chip: YJX-CHIP, turnkey OEM China [TERBUKTI dari banyak sumber]
`A8A5:2255` (receiver) / `A8A4:2255` (kabel) dipakai banyak mouse white-label: MCHOSE G7 / G7 Pro, Ajazz AJ139 V2,
Smailwolf RS7, EWEADN G5, HeiJiShe PAW3311, VIPERADE X12, dll. Jadi VID/PID saja tidak cukup untuk identifikasi
model; perlu product string / versi firmware.

Prior art yang relevan:
- **rs7-linux** (github.com/JoaoBoscoDuarte/rs7-linux): configurator Python lengkap untuk Smailwolf RS7 (chip dan
  VID/PID sama, MI_02 0xFF01, 64 byte). Diverifikasi di hardware: info, baterai, DPI, polling, LOD, debounce, sleep,
  lighting, remap tombol, macro. Sumbernya: driver Windows + WebHID vendor.
- **g5moused** (github.com/NB-Group/g5moused): catatan protokol EWEADN G5, keluarga yang sama (cmd 0x0E/0x0F/0x08/0x30).
  Menyebut A8A4 juga dipakai sebagai receiver pengganti di unit baru, jadi A8A4 tidak selalu berarti kabel.

### Software resmi Press Play [TERBUKTI]
- Halaman driver sekarang mempromosikan **Press Play Hub**, `https://hub.pressplayid.com`: configurator **WebHID**
  resmi (Chrome/Edge/Opera, kabel atau dongle 2.4G). Model yang terdaftar termasuk "Spirit 3311 & 3315".
- Daftar unduhan .exe (SPIRIT Software dsb.) tidak ikut terbaca oleh fetcher (dirender di client). Tidak diunduh.
- **Bundle JS Hub dianalisis statis** (hanya dibaca sebagai teks, tidak dijalankan, tidak di-commit karena kode milik
  Press Play). File `assets/useDevices-BdE2awtr.js`, sha256 `0048c77f…df969`, diambil 2026-12-14.
- Hub punya driver `spirit` ("Press Play Spirit"): filter **A8A4:2255 + A8A5:2255**, usagePage **0xFF01**, reportId 0,
  `sendReport` (output), `verified: true`. **Ini software yang benar untuk mouse kita.**
- Hub memilih model dari versi firmware mouse: `mouse == "227"` → **Spirit 3315** (max 16000 DPI),
  `"220"` → **Spirit 3311** (max 12000 DPI). bcdDevice mode kabel kita = `0x0227`, serial `…V227`.
  [DUGAAN kuat] Spirit V2 Wireless = varian **3315 (PAW3315)**. Dikonfirmasi lewat command FW (0x03) di Fase 4.

### Protokol Spirit dari kode Hub [TERBUKTI dari kode resmi, belum diuji di device kita]
Transport: MI_02 / usagePage 0xFF01, `sendReport(0, 64 byte)`, balasan via input report 64 byte. Satu request
aktif dalam satu waktu (balasan dicocokkan lewat `d[1]` = cmd).

Frame request (64 byte):
```
d[0]=0x55  d[1]=cmd  d[2]=type  d[3]=chk  d[4..63]=payload
chk = sum(d[4..53]) & 0xFF   (50 byte payload pertama; byte payload ke-50 = baterai, tidak ikut checksum)
type: READ=0xA5, WRITE=0xAE, PLAIN=0x00
reply: d[0]=0xAA, d[1]=cmd (echo). Hub memvalidasi checksum reply settings/button.
notify: AA FA … d[8]==0x10 → DPI stage aktif = d[9]-1 (dikirim mouse saat tombol DPI ditekan)
```

| cmd | nama di Hub | type | payload request | Keterangan |
|---|---|---|---|---|
| 0x03 | FW | PLAIN | - | versi: nama `YJX.co.mouse`, kode mouse (220/227), receiver, build date |
| 0x30 | HELLO | READ | `2E` | baterai: `d[8]`=persen (0/>100 = invalid), `d[9]`=1 charging |
| 0x0E | RD_SET | READ | `2E` | baca blok setting (reply `d[4]`==0x2E) |
| 0x0F | WR_SET | WRITE | 60 byte blok setting | tulis setting (Hub: read-modify-write dari `raw`) |
| 0x08 | RD_BTN | READ | `20 00 00 <profile>` | 8 entri × 4 byte mulai `d[8]`, `FF FF FF FF` = default |
| 0x09 | WR_BTN | **READ** | `20 00 00 <profile>` + 8×4 byte | tulis tabel tombol per profil (0..4) |
| 0x22 | DPI_LIVE | WRITE | `03 00 00 00 00 00 <stage> <dpi_lo> <dpi_hi>` | terapkan DPI stage aktif seketika |
| 0x23 | RATE | WRITE | `03 00 00 00 00 00 <rateIdx>` | terapkan polling rate |
| 0x0D | BULK_WR | PLAIN, chk=0 | `<len> <off_lo> <off_hi> 00` + ≤56 byte | upload pool macro (4224 byte) |
| 0x10 | COMMIT | READ, chk=0x22 | - | commit macro |

Blok setting (offset relatif payload `d[4+i]`; absolut = +4):
| payload | abs | field |
|---|---|---|
| 0 | 4 | magic 0x2E |
| 3,4 | 7,8 | profil aktif (activateProfile set keduanya) |
| 6 | 10 | polling: 1=125, 2=250, 3=500, 4=1000 Hz |
| 7 | 11 | jumlah DPI stage (Hub selalu 6) |
| 8 | 12 | stage aktif (1..6) |
| 9..20 | 13..24 | 6 × DPI u16 LE (100..16000 step 100; 3311: max 12000) |
| 21..38 | 25..42 | 6 × RGB warna per stage (Hub: `perStageColor: host`) |
| 44 | 48 | arah scroll (0/1) |
| 47 | 51 | debounce (ms) |
| 43,45,46,48,49 | 47,49,50,52,53 | Unknown menurut Hub (di RS7: 49 = LOD, 50 = flag sensor, 52 = sleep, 53 = e-sports) |
| 50 | 54 | baterai (tidak ikut checksum) |

Urutan `writeAll` di Hub: macro → WR_BTN per profil → WR_SET → DPI_LIVE → RATE, jeda 30–50 ms.

Fitur Spirit yang diaktifkan Hub: DPI (6 stage), polling 125–1000, debounce, arah scroll, 5 profil, remap 8 tombol,
macro (10 slot, 200 event). **Dimatikan Hub**: lighting, LOD, sleep, motion sync, ripple, angle snap.
[DUGAAN] LOD/sleep mungkin ada di offset yang sama dengan RS7, tapi karena Hub tidak memakainya, statusnya TIDAK
TERBUKTI untuk Spirit. Jangan ditulis tanpa bukti tambahan.

### Hal yang dihindari
- Bundle Hub juga berisi driver model lain (mis. keluarga Spirit Pro DSED) dengan command `FLASH_WRITE`, `PAIR`,
  `CLEAR_SETTING`, `CIDMID_WRITE`. Itu protokol lain, **tidak relevan dan tidak boleh dikirim**.
- 8K activator dan tool firmware: tidak disentuh.

### Fase 3A: Installer Windows resmi (2026-12-14) [TERBUKTI, analisis statis via REA, tidak dijalankan]
- File: `Downloads\Press Play SPIRIT Gaming Mouse-V1.2.2.exe` (diunduh user), 5.039.976 byte,
  sha256 `1507740d…4186e9`. Salinan kerja di scratchpad `spirit-sw/`.
- VersionInfo: "Press Play SPIRIT Gaming Mouse Setup" v1.2.2. Belum terinstal di PC.
- Authenticode valid, signer **深圳市永佳盛科技有限公司** (Shenzhen Yongjiasheng Technology, EV GlobalSign, sertifikat
  2025-03-19 s/d 2026-03-20). [DUGAAN kuat] Ini vendor "YJX/YJS" pembuat chip. Jadi software Press Play = rebrand
  software OEM YJX (g5moused juga menyebut channel web driver `yjs`).
- REA: PE32 x86 Delphi (section `.itext`, `.didata`), overlay terkompresi 4.174.600 byte diawali `zlb\x1a`.
  Marker: `Inno Setup Setup Data (6.1.0) (u)`, jadi installer **Inno Setup 6.1.0 Unicode**.
- REA tidak bisa unpack Inno. (Tidak jadi dibutuhkan: user menginstal software-nya sendiri.)

### Fase 3A: Software terinstal (2026-12-14) [TERBUKTI, statis, app tidak dijalankan]
- Lokasi: `C:\Program Files (x86)\Press Play SPIRIT Gaming Mouse 1.2\`. Native C++/MFC x86:
  `Press Play SPIRIT Gaming Mouse.exe` (sha256 `ae5fdd43…0878`), `YJXUI.dll` (UI), `config.xml`, `language\*.lan`,
  SQLite tertanam untuk config lokal (tabel `t_configdata`, `t_key_macro_data`, …). App belum pernah dijalankan,
  belum ada DB/log.
- `config.xml`: device_type 101, mode 0 USB `VID_A8A4&PID_2255&MI_02`, mode 1 2.4G `VID_A8A5&PID_2255&MI_02`.
- Tool: REA (`inspect_pe_imports`, `inspect_pe_overlay`, `inspect_artifact`). Engine decompiler REA (Ghidra/IDA/Hopper)
  tidak tersedia di host ini, jadi analisis per fungsi memakai Capstone + pefile (di `.venv`). Script ada di `tools/re/`.
- Import statis HID.DLL hanya GetAttributes/GetPreparsedData/GetCaps/FreePreparsedData. Namun exe juga me-resolve
  `HidD_SetFeature`, `HidD_GetFeature`, dll. secara dinamis lewat GetProcAddress (global `0x56f540..0x56f564`).
  - `HidD_SetFeature` dipanggil di 1 tempat (`0x43bd57`, fungsi `0x43bc90`): feature report `0x51` 21 byte, lalu
    `IOCTL_HID_GET_FEATURE`, untuk membaca **versi firmware** di label UI. Device kita tidak punya feature report,
    jadi jalur ini tidak relevan dan **tidak dipakai**.
  - `HidD_GetFeature` di-resolve tapi tidak pernah dipanggil langsung.
- Jalur utama: fungsi kirim `0x43bb50` (objek device global `0x56eef0`). Alurnya: hitung checksum
  `buf[4]=sum(buf[5..64])`, WriteFile 65 byte (`0x43e0d0`), ReadFile timeout 1 s (`0x43e1a0`), sukses jika
  `r[0]==0xAA`, maksimal 3 percobaan. Device type >200 ("Nodic") ditolak.
- Frame yang direkonstruksi dari immediate di exe: `03`, `30`, `0E`, `08`, `0F`, `09`, `22`, `23`, `0D`, `10`, `21`,
  semuanya cocok dengan Hub. `d[7]` = indeks profil aktif.
- Detail lengkap ada di `docs/protocol.md`.

---

## Fase 4: Prototype Python (2026-12-14)

### Read pertama ke device (disetujui user), via dongle A8A5 [TERBUKTI di device kita]
Script: `proto/read_settings.py` (+ `proto/spirit.py`, whitelist hanya 4 command baca). Backup:
`docs/backup/20261214-140724-dongle.json` (berisi raw hex semua balasan = setting asli untuk restore).

| Command | Hasil |
|---|---|
| `03` versi | `YJX.co.mouse`, mouse `227` → **Spirit 3315 TERBUKTI**, receiver `273`, build "Jun 22 2026 10:10:14" / "Apr 7 2026 14:36:16" |
| `30` baterai | 44 %, tidak charging |
| `0E` setting | 1000 Hz, 6 stage, stage aktif 3, DPI 400/800/1600/3200/6400/12000, debounce 8 ms, scroll normal |
| `08` tombol p0 | default: L `20 01`, R `20 02`, M `20 04`, Back `20 08`, Fwd `20 10`, DPI `21 55`, wheel `21 38 01` / `21 38 FF` |

- Semua balasan `AA <cmd>` langsung, tanpa notifikasi lain. Dongle meneruskan ke mouse dengan benar.
- Checksum balasan setting `0x3C` cocok dengan dua rumus (byte p50 = 0 saat ini). Fixture RS7 hanya cocok dengan
  rumus Hub 50 byte, jadi mouse kemungkinan menghitung checksum reply tanpa byte p50.
- DPI/stage persis sama dengan `getDefaults()` Spirit di Hub, artinya mouse masih di setting pabrik.
- Byte tak dikenal di blok setting: p5=0x06, p45=0x01, p46=0x30, p48=0x14, p49=0x01. [DUGAAN, mapping RS7]
  p45=LOD 1 mm, p46=flag sensor (0x10 angle snap + 0x20 motion sync), p48=sleep 20 menit, p49=e-sports on.
  Masuk akal tapi BELUM terbukti. Jangan ditulis.

### Write pertama (disetujui user), via dongle [TERBUKTI di device kita]
- Script `proto/write_dpi_stage1.py`. Pengaman: blok saat ini harus sama dengan backup, dan frame harus identik
  dengan hex yang disetujui (`Spirit.write_approved`, hanya `0x0F/0xAE`).
- Dikirim: `00 55 0f ae a0 2e 00 00 00 00 06 04 06 03 f4 01 …` (DPI stage 1 400 → 500, stage aktif tidak berubah).
- Balasan: mouse meng-echo seluruh frame dengan header `AA 0F AE a0 …`, artinya write diterima.
- Read-back `0x0E`: **hanya `dpi[0]` berubah (400 → 500)**, semua field lain termasuk byte tak dikenal tetap sama.
  Checksum reply `0xA0`.
- Kesimpulan: `0x0F` WRITE dengan blok read-modify-write **berfungsi**. Rumus checksum 60 byte diterima mouse.
- **Persistensi TERBUKTI**: setelah mouse dimatikan/dinyalakan (dilaporkan user, mode dongle), read
  `0x0E` masih `dpi[0]=500`, blok identik dengan read-back setelah write (backup `20261214-141819-dongle.json`).
  Setting tersimpan di flash mouse.
- Belum dicek: tampilan di app SPIRIT, dan jalur kabel (A8A4).
- Restore tersedia: `python proto/write_dpi_stage1.py --restore` (frame asli, butuh persetujuan terpisah).

### Write kedua (disetujui user), via dongle [TERBUKTI]
- `proto/write_block.py debounce_ms 10 --approved …` (script generik: cek blok = backup terakhir, frame = hex
  disetujui, hanya field dengan offset terbukti).
- Debounce 8 → 10 ms. Echo `AA 0F AE a2 …`, read-back: hanya `debounce_ms` berubah. Backup
  `20261214-141927-dongle-after-debounce_ms.json`.

### Write ketiga (disetujui user), via dongle [TERBUKTI di read-back, efek fisik menunggu konfirmasi user]
- `write_block.py scroll_reversed 1`. Echo `AA 0F AE a3 …`, read-back: hanya `scroll_reversed` False → True.
  Backup `20261214-142016-dongle-after-scroll_reversed.json`.
- Frame restore (scroll normal) = frame write debounce sebelumnya: `55 0f ae a2 … 00 01 30 0a 14 01 …`.
- **Efek fisik TERBUKTI**: user konfirmasi scroll terbalik. Lalu restore (disetujui) dikirim, read-back
  `scroll_reversed` True → False. Backup `20261214-142050-dongle-after-scroll_reversed.json`.

### Persiapan polling rate [EXE + HUB, belum dikirim]
- Exe `0x42b8a1`: frame `00 55 23 AE | chk 03 00 00 | profil | 00 00 | rate` dengan rate = `_wtoi(report_rate)`.
  Jadi `d[4]=03, d[7]=profil, d[10]=rate`, identik dengan Hub `[3,0,0,0,0,0,rateIdx]`.
- Urutan Hub `writeAll`: `0x0F` (blok dengan p6=rateIdx), lalu `0x22`, lalu `0x23`. Untuk ganti rate saja: `0x0F` lalu `0x23`.

### Write keempat: polling rate 1000 → 500 Hz (disetujui user) [TERBUKTI di read-back]
- `write_block.py rate_idx 3 --approved <0x0F> --apply <0x23>`. `0x23` sekarang ada di `WRITE_ALLOWED`.
- `0x0F` echo `AA 0F AE a1 …`. `0x23` dikirim `55 23 ae 06 03 00 00 00 00 00 03 …`, echo `AA 23 AE 06 …`,
  artinya **command 0x23 diterima mouse**.
- Read-back: hanya `rate_idx` 4 → 3 (1000 → 500 Hz). Backup `20261214-142321-dongle-after-rate_idx.json`.
- **Efek fisik TERBUKTI**: user konfirmasi tes polling sekitar 500 Hz. Restore 1000 Hz (A+B) dikirim, read-back OK.

### Izin blanket (2026-12-14)
User memberi izin untuk semua write tes tanpa konfirmasi per write. Tetap berlaku: hanya command yang terbukti
dari kode resmi, frame dicek terhadap hex yang ditulis manual, read-back, dan restore. Firmware/pairing/reset tetap dilarang.

### Write kelima & keenam (`proto/test_remaining.py`) [TERBUKTI di read-back]
- Stage aktif 3 → 2: `0x0F` (p8=2) lalu `0x22` `55 22 ae 28 03 00 00 00 00 00 02 20 03`, keduanya echo AA.
  Read-back `active_stage=2`. Dikembalikan ke stage 3 (`0x22 … 03 40 06`), read-back OK.
  Layout `0x22` dari exe `0x42b75e`: `d[4]=3, d[7]=profil, d[10]=stage(1-based), d[11..12]=DPI LE`.
- Remap tombol profil 0: Back `20 08` → Forward `20 10` via `0x09` (type **A5**)
  `55 09 a5 0f 20 00 00 00 …`, echo AA, read-back `0x08` menunjukkan tabel baru. Dikembalikan ke default, read-back OK.
  Tabel default yang di-hardcode exe (`0x42b3c0`) identik dengan yang dibaca dari mouse.
- Efek fisik remap tidak diuji (hanya read-back, karena dikembalikan langsung).

### Restore ke setting pabrik
- Blok setting dari backup pertama ditulis via `0x0F` (`55 0f ae 3c …`). Read akhir
  `20261214-142641-dongle.json`: **settings, tombol p0, dan firmware IDENTIK byte per byte** dengan
  `20261214-140724-dongle.json`. Mouse kembali ke kondisi awal.

### Status read/write (CHECKPOINT 4)
| Setting | Read | Write | Command |
|---|---|---|---|
| Versi firmware | ✅ | n/a | `03` |
| Baterai | ✅ | n/a | `30` |
| Nilai DPI per stage | ✅ | ✅ persisten | `0F` |
| Stage DPI aktif | ✅ | ✅ | `0F` + `22` |
| Polling rate | ✅ | ✅ efek fisik dikonfirmasi | `0F` + `23` |
| Debounce | ✅ | ✅ | `0F` |
| Arah scroll | ✅ | ✅ efek fisik dikonfirmasi | `0F` |
| Tabel tombol (profil 0) | ✅ | ✅ read-back | `08` / `09` |
| Jumlah stage DPI | ✅ | belum diuji (Hub selalu 6) | |
| Macro | belum | belum (`0D` + `10`, tidak bisa read-back) | |
| Profil 1..4 | belum | belum | |
| LOD / sleep / sensor flags / lighting | dugaan | tidak (tidak dipakai Hub) | |
| Jalur kabel A8A4 | belum diuji di device | | |

## Fase 5: app tray (Rust + Tauri 2)

Keputusan user (2026-12-14): ganti web app WebHID dengan app desktop, supaya bisa autostart, punya ikon tray, dan
toggle cepat. Pakai Rust supaya ringan. Rust 1.100.1 dipasang via rustup (user-level, SHA256 installer dicocokkan
dengan rust-lang.org).

- `app/src-tauri/src/protocol.rs`: port dari `proto/spirit.py`. Whitelist 8 pasangan (cmd, type) yang terbukti.
  7 unit test memakai balasan asli mouse dan frame write yang terbukti diterima (byte-identik).
- `device.rs`: satu thread HID, reconnect tiap 3 detik, baterai tiap 90 detik, notifikasi `AA FA` untuk tombol DPI.
  App melepas device kalau `Press Play SPIRIT Gaming Mouse.exe` sedang jalan.
- Write: baca blok → validasi → `0F` → `22` (kalau stage/DPI aktif berubah) → `23` (kalau rate berubah) → read-back
  dibandingkan. Remap tombol hanya slot 1–4.
- Hasil uji (release, dongle): state terbaca benar (FW 227/273, baterai 44%, setting pabrik). RAM privat ~2–5 MB di
  tray tanpa jendela. Jendela pengaturan terbuka: WebView2 6 proses, ~195 MB privat. Setelah ditutup, semua proses
  WebView2 hilang. Single-instance OK. Exe 6,6 MB.
- Belum diuji end-to-end lewat app: write dari menu tray/jendela (frame sama dengan yang diuji di Fase 4, dicek unit
  test), autostart di registry asli, mode kabel.

### Baterai naik-turun (diselidiki 2026-12-14) [TERBUKTI di device]
- Parser kita sama dengan Hub (`cf`: `percent=r[8]`, `charging=r[9]==1`, 0 atau >100 = tidak valid).
- Dongle: 5 kali baca berturut-turut stabil di `3e` (62 %). Naik dari 44 % karena sebelumnya dicas lewat kabel.
- Kabel (A8A4, mode dev): selalu `percent=100, charging=0` selama dicas. Ini bukan level sebenarnya.
- Penyebab "kadang tinggi kadang rendah": app v0.1 memilih path mana saja yang ditemukan duluan, sehingga bergantian
  antara kabel (100) dan dongle (nilai asli).
- Perbaikan v0.2: utamakan dongle (jatuh ke kabel kalau dongle diam), `cable` = interface A8A4 ada = sedang mengisi,
  level disembunyikan saat dibaca lewat kabel, dan kenaikan < 10 poin saat discharge diabaikan (level dihitung dari
  tegangan, yang naik sedikit saat mouse diam).
- Jalur kabel juga TERBUKTI untuk read (FW, setting, tombol terbaca lewat A8A4 di mode dev).

### v0.2: fitur tambahan
- Preset (disimpan di prefs.json), menu tray "Preset", tab "Preset & aplikasi".
- Profil per aplikasi: thread tiap 1 detik membaca exe foreground (Win32). Setelah aplikasi aktif 3 detik, preset
  dipasang, dan setting sebelumnya dikembalikan saat pindah. Jeda 3 detik supaya Alt+Tab cepat tidak menulis flash.
- Popup native Win32/GDI (tanpa WebView), muncul 1,8 detik untuk perubahan stage/polling, charging, dan baterai
  lemah 20 %/10 % (sekali per ambang per siklus).
- Riwayat baterai (battery.json, 30 hari): tersimpan saat berubah dan heartbeat tiap 10 menit. Perkiraan sisa waktu
  dihitung dari laju turun sejak terakhir dicas, hanya selama app jalan (jeda > 15 menit tidak dihitung). Butuh ≥ 1 jam dan
  turun ≥ 3 poin.
- Ikon tray menampilkan petir biru saat mengisi.
- Menu tray hanya dibuat ulang kalau isinya berubah. Dugaan penyebab "Keluar" tidak berfungsi: menu diganti saat
  sedang terbuka, sehingga kliknya hilang.

### Baterai saat charging (2026-12-14) [TERBUKTI di device]
- Kabel + dongle sama-sama tercolok, baca `30` lewat dua jalur: dongle `r[8]=0x50` (80 %), kabel `0x64` (100 %).
  Sebelum dicas, dongle 62 %. Jadi **dongle tetap menjawab saat dicas dan memberi level asli**, sedangkan kabel selalu 100.
- Flag charging `r[9]` tetap 0 di dua jalur, jadi status mengisi diambil dari ada tidaknya interface kabel (A8A4).
- Tidak ada indikator "penuh" dari mouse (Hub juga tidak punya). v0.3 memakai level 100 % lewat dongle saat kabel
  tercolok sebagai tanda penuh. Popup 6 detik, bisa dimatikan. Saat charging, baterai dicek tiap 30 detik.

### Kabel + dongle bersamaan: dongle mengirim placeholder FF (2026-12-14) [TERBUKTI di device] ⚠️
- `proto/compare_paths.py` (hanya read): lewat **dongle**, saat kabel juga tercolok, `0E` dibalas
  `2e 00 00 00 00 06 04 06 03 ff ff …` (semua DPI 0xFFFF, debounce 0xFF, byte tak dikenal 0xFF, checksum valid), dan `08`
  dibalas semua `ff ff ff ff`. Firmware dan baterai tetap normal.
- Lewat **kabel**, setting dan tombol benar (sama dengan backup pabrik). Baterai lewat kabel 79 %, sama dengan dongle,
  dan p50 di blok setting juga 79. Sebelumnya kabel pernah melaporkan 100 % saat dongle bilang 80 %.
- Risiko di v0.3: app membaca setting lewat dongle. Kalau sebuah preset terpasang di kondisi itu, byte FF yang tidak
  dikenal bisa ikut tertulis ke flash. Tidak terjadi, karena tidak ada write selama kondisi itu.
- Perbaikan v0.3.1: (1) `parse_settings` menolak blok yang tidak masuk akal (dpi_count 6, stage 1..6, rate 1..4,
  DPI 50..26000, debounce ≤ 50, seperti `lf()` di Hub), dan `parse_buttons` menolak entri `ff ff ff ff`. Blok yang ditolak
  tidak pernah dipakai untuk write. (2) Kalau kabel ada, setting dan write lewat kabel, dongle dibuka terpisah hanya
  untuk baterai. Kabel 100 % dianggap tidak diketahui, nilai < 100 dipakai.

### Charging dock (2026-12-14) [TERBUKTI di device]
- Dock resmi (pressplayid.com): kontak magnetik, slot dongle ("USB dongle bypass"), input 5V 1A. Mouse menyalakan
  LED pink saat dicas.
- Saat mouse di dock tidak ada perangkat USB baru (diff PnP kosong), dan balasan `30` tetap `r[9]=0`.
- `proto/listen.py` (pasif, tanpa mengirim apa pun) menangkap **notifikasi baterai** di MI_02/0xFF01:
  `aa fa a5 <chk> 38 00 00 00 d0 <persen> <charging>`. Contoh: ditaruh `d0 4f 01` (79 %, mengisi), naik `d0 55 01`
  (85 %), diangkat `d0 55 00`. Muncul tiap kali mouse ditaruh atau diangkat (diulang 3 kali, konsisten).
- Persen langsung naik saat ditaruh (79 → 85), karena dihitung dari tegangan saat dicas.
- v0.3.2: `Notify::Battery` (r[8]=0xD0) memakai flag charging dari notifikasi (`dock_charging`), dan ini juga
  dipakai untuk pembacaan `30` berikutnya. Batasan: kalau app baru dibuka saat mouse sudah di dock, status mengisi
  baru muncul pada notifikasi berikutnya.
- Dikonfirmasi user: deteksi dock jalan (angka biru di tray). Charging lewat **charger HP** juga terdeteksi lewat
  notifikasi yang sama. Untuk semua mode tanpa kabel ke PC, dongle tetap harus tercolok di laptop.

### Macro lewat PC (1.0.14, `pcmacro.rs`, halaman `pages/macro.ts` + `pages/pctrigger.ts`)

Wispmouse memutar macro sendiri dengan `SendInput`; tidak ada yang dikirim ke mouse. Jadi bisa di mouse tanpa memori macro,
dan di mouse yang keyboard-nya tidak dijalankan Windows (`keys_blocked`). Disimpan di `prefs.pc_macros` (satu daftar untuk
semua mouse, 10 slot, 500 event, jeda sampai 60 detik), bawaan mati.

- Pemicu keyboard dibaca dengan `GetAsyncKeyState` dan tetap menjalankan fungsinya. Tombol tengah dan samping ditahan oleh
  hook `WH_MOUSE_LL` di thread sendiri; hook hanya ada selama tombol mouse jadi pemicu dan macro boleh jalan. Klik buatan
  program (`LLMHF_INJECTED`) dibiarkan lewat, termasuk Back/Forward Dell yang diambil alih Wispmouse: itu tidak bisa jadi pemicu.
- Istirahat (tidak memutar, tidak menahan tombol): jendela Wispmouse di depan, layar terkunci, program yang namanya tidak
  bisa dibaca, dan game di `REST_IN` (aturannya melarang macro). Tambah game di sana dan di teks halaman Macro.
- Berhenti: pemicu (dilepas atau ditekan lagi), Ctrl+Alt+Esc, pengaturan berubah, aplikasi ditutup. Semua tombol yang masih
  tertekan selalu dilepas; kalau Windows menolak (layar terkunci) dicoba lagi sampai berhasil.
- Batas Windows: aplikasi yang jalan sebagai administrator tidak menerima input dari Wispmouse biasa.
- Tes dengan tombol sungguhan (F23/F24): `cargo test pc_macro_for_real -- --ignored --nocapture`.

### Macro onboard Spirit [TERBUKTI dari kode resmi Hub `useDevices-BdE2awtr.js`, BELUM diuji di device]
Dibaca ulang 2026-12-14 (statis, Hub tidak dihubungkan ke mouse). Macro disimpan **di mouse**: 10 slot, maks 200
event per slot, jeda 0–255 ms per event (batas Hub; exe menulis u16, lihat di bawah).
- **Pool** 4224 byte. `pool[slot*2..+2]` = offset u16 LE awal slot; data mulai di offset 64.
  Tiap event 4 byte: `[delay_ms, 0, type, code]`. `type`: KEY_MOD=1 (code 224–231), KEY=2 (HID usage), MOUSE=3
  (code 1 kiri, 2 kanan, 4 tengah, 8 mundur, 16 maju), WHEEL=4; `|0x40` = down (press), `|0x80` = event terakhir
  slot. Slot kosong = satu event `[0,0,0x80,0]`. Jeda event = setelah event itu.
- **Upload**: pool[0..used] dipotong per 56 byte → frame `0x0D` type PLAIN, `d[3]=0` (bukan checksum), payload
  `<len> <off_lo> <off_hi> 00` + data; jeda 30 ms antar frame. Lalu **commit** `0x10` type READ, `d[3]=0x22`, payload
  kosong. Upload selalu **menimpa semua 10 slot**. Tidak ada command baca macro (tidak bisa backup/read-back).
- **Pasang ke tombol** (lewat `0x09` seperti biasa): `[0x70, slot(0-9), count, mode]`. mode 0 = COUNT (ulang
  `count` 1–255 kali), 2 = HOLD (ulang selama ditahan), 3 = UNTIL_CLICK (toggle: ulang sampai tombol ditekan lagi),
  count = 1 untuk mode 2/3.
- **Remap tombol ke tombol keyboard** (tanpa macro): `[0x10, modifier_bits, hid_usage, 0]`, modifier: 1 Ctrl,
  2 Shift, 4 Alt, 8 Win. Contoh Hub: Screenshot `[0x10, 8, 70, 0]`.
  Dicek ulang 2026-12-14 (statis): `Vf={DISABLED:0,KEYBOARD:16,...}`, encoder `[Vf.KEYBOARD, mods, usage, 0]`,
  modifier `mf` bit 1 Ctrl / 2 Shift / 4 Alt / 8 Win. Contoh lain Hub: My Computer `[0x10, 8, 8, 0]` (Win+E).
  Dipakai app untuk menu "Tombol keyboard…".
- **Scroll (WHEEL) di dalam macro: BELUM TERBUKTI, jangan dipakai.** Dibaca ulang 2026-12-14 (statis, situs Hub dibuka
  di browser hanya untuk membaca daftar file JS, tidak connect ke mouse):
  - Encoder Spirit (`useDevices-BdE2awtr.js`): `case 'wheel': return WHEEL|64` (selalu flag 0x40, satu event tanpa
    pasangan lepas), byte code = `e.code & 255` apa adanya: tidak ada pemetaan arah/jumlah.
  - Editor macro (`MacroView-kSnuF0Vm.js`) **tidak pernah membuat** event wheel: tombol sisip hanya "Insert Mouse Button"
    dan "Insert Keyboard", rekaman hanya keyboard. Wheel hanya muncul di label tampilan: `code===1 ? 'Wheel Up' :
    'Wheel Down'`. Jadi nilai code untuk scroll bawah tidak pernah dihasilkan oleh software resmi.
  - Kesimpulan: format scroll-di-macro tidak punya bukti dari kode resmi yang benar-benar mengirimnya, dan belum diuji
    di device. Tetap ditahan (aturan keselamatan no. 1).
- Urutan `writeAll` Hub: macro (upload + commit) → `0x09` per profil → `0x0F` → `0x22` → `0x23`.
- App resmi juga menyimpan macro di SQLite lokalnya (`t_key_macro_data`), bukan dibaca dari mouse.
- **Macro tersimpan tapi tidak mengetik di PC user (2026-12-27).** Tombol 4 di Spirit 3315 asli terbaca `[0x70, 0, 1, 0]`, jadi
  simpan dan pasang sampai ke mouse. Tombol keyboard dari mouse keluar lewat keyboard HID miliknya sendiri (MI_01 Col01), dan di
  PC itu Windows tidak menjalankannya: kebijakan `DenyDeviceIDs` dari 2026-12-15 (obat bocoran Win+[ / Win+]), kode masalah 28.
  Remap ke tombol keyboard kena juga. Klik mouse lewat MI_00 Col01, jadi seharusnya tidak kena (belum dicoba).
  Sejak 1.0.14 app mengeceknya tiap kali mouse dibuka (`hid::keyboard_blocked` -> `State.keys_blocked`) dan memberi tahu di
  halaman Macro dan Fungsi tombol. Memutar macro di mouse asli **tetap belum terbukti untuk driver mana pun**.
- **Upload macro dijawab mouse (TERBUKTI, diuji di Spirit 3315 asli lewat kabel, 2026-12-27).** Tiap frame `0D` dibalas `AA 0D 00 <sum>`
  + salinan utuh byte 4..63, commit `10` dibalas `AA 10 A5 00` + nol, semuanya dalam 2 ms. Dicoba dua cara dengan isi yang sama:
  cara Hub (`d[3]=0`, commit `22`) dan cara exe (`d[3]` = jumlah byte 4..63), jawabannya identik: byte pengecek **tidak dicek** mouse
  (cocok dengan catatan rs7-linux). Tabel tombol dan setting tidak berubah.
- **Exe resmi** (program utama di dalam `Press Play SPIRIT Gaming Mouse-V1.2.2.exe`, sha256 `ae5fdd43…`, dibaca statis): fungsi kirim `0x43bb50` menunggu
  jawaban `AA` sampai 1 detik dan mengirim ulang (total 3 kali). Pembuat pool `0x42ad20..0x42b04b`: jeda **u16 LE** (bukan 1 byte),
  jeda 0 di antara event diganti 10 ms, modifier = usage E0..E7 dengan type 1 (`0x43e2b0`), commit `0x42b2a6` payload nol.
  Jadi format kita sama dengan exe. Bedanya: sampai 1.0.13 app tidak menunggu jawaban, sehingga potongan yang hilang di jalan
  (dongle) tidak ketahuan dan app tetap bilang "tersimpan". Sejak 1.0.14 `protocol::send_macro` menunggu, mengirim ulang, dan
  melapor kalau gagal, untuk semua mouse chip ini (Spirit, NOVA Ergo v2, ATLAS Lite, Noir, AJAZZ). Di empat yang terakhir jawaban
  belum pernah dilihat, dan di Spirit lewat dongle juga belum: kalau frame pertama tidak dijawab sama sekali, app lanjut seperti
  dulu (mouse tetap harus menjawab baca setting sebelum dan sesudahnya). Jeda Spirit sekarang sampai 16000 ms.
- Format macro yang dibandingkan lagi dengan sumber resmi / terbuka dan **cocok** (2026-12-27): Logitech (opcode dan record tombol
  sama dengan libratbag `hidpp20.h`), Compx / ATK / VXE, Rexus dan Inno, AJAZZ AJ199 Max (sama dengan proyek aj199), Rival 700/710,
  Razer. Mouse-mouse itu membaca balik macro yang ditulis atau menunggu jawaban.

### Enumerasi HID lambat (2026-12-14)
- Di laptop user, `hid.enumerate()` tanpa filter butuh **60 detik**. Ada device yang lambat ditanya namanya.
  Dengan filter VID/PID mouse hanya ~0,01 detik.
- Akibat di v0.2 awal: `HidApi::new()` dan scan tiap 4 detik memakai enumerasi penuh, sehingga app tampil "tidak
  terhubung" dan worker macet.
- Ternyata crate `hidapi` 2.6.7 (versi terbaru) tetap memanggil `add_devices(0, 0)` di `HidApi::new()` walaupun
  discovery dimatikan, jadi tetap 60 detik. Diukur: `new()` = 60,1 detik, `add_devices(vid, pid)` = 12–18 ms.
- Perbaikan akhir: crate `hidapi` dibuang dan diganti `src/hid.rs` (Win32: SetupDi hanya membaca daftar path,
  lalu yang dibuka hanya path dengan VID/PID mouse + `mi_02`, dan usage page 0xFF01 dicek via HidP_GetCaps; I/O
  overlapped). Hasil: data penuh terbaca dalam **1,8 detik** setelah app start.

### Perbedaan RS7 vs Spirit (Hub)
- Read setting: RS7 kirim payload `2F 01 01 00 00`, Hub kirim `2E`. Pakai versi Hub.
- Checksum: RS7 sum(d[4:64]), Hub sum(d[4:54]). Pakai versi Hub.
- Offset DPI/polling/scroll/debounce sama persis.

### Beban CPU (diukur 2026-12-28, 1.0.13 lawan 1.0.14) [TERBUKTI di PC ini, monitor 200 Hz]
- Jendela terbuka dan diam: 1.0.13 makan sekitar satu core penuh (proses GPU 55 % + renderer 48 %). Sebabnya satu animasi tanpa akhir, denyut di nomor stage DPI aktif: satu animasi `infinite` memaksa jendela digambar ulang di setiap frame monitor. Versi "GPU saja" (opacity di `::after`) tetap 49 %. Tanpa animasi yang jalan: 1 %.
- Aturan: yang diam di layar bergerak beberapa kali lalu berhenti. `infinite` hanya untuk saat user sedang melakukan sesuatu (rekam macro, panduan laporan, pilih tombol) dan pratinjau lampu, yang berhenti saat jendela lain di depan.
- Di tray, mouse diam: tiga perempat CPU dipakai nada penjaga audio (thread `sound` + thread winmm), bukan pembaca mouse. Sekarang nadanya satu gelombang yang diulang Windows (`Out::rest`), 29,6 -> 11,7 Mcycle/s. Rekaman process loopback: tidak ada bunyi tik; bunyi popup rata-rata 15 ms lebih lambat (144 lawan 129 ms).
- Tidak diubah: daftar HID tiap detik (3,7 Mcycle, 0,2 % core) karena perbaikan kabel -> dongle bergantung padanya; cek app resmi tiap 15 detik (37 Mcycle).
- `audiodg.exe` (layanan audio Windows) memakai sekitar 8 % core selama nada itu berjalan; hanya Wispmouse yang membuka audio saat diukur. Itu harga audio yang tidak boleh tidur.
