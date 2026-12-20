# Protokol konfigurasi: Press Play Spirit V2 Wireless (chip YJX)

Status: **Fase 4 selesai (dongle)**. Command `03`, `30`, `0E`, `08` (read) dan `0F`, `22`, `23`, `09` (write) sudah
**TERBUKTI di device kita** via dongle pada 2026-12-14: mouse meng-echo setiap write dengan `AA <cmd>`, read-back
cocok, dan setting persisten. Detail ada di `docs/notes.md`. Jalur kabel, macro, dan profil 1..4 belum diuji. Label:

- **[EXE]**: dibuktikan dari disassembly `Press Play SPIRIT Gaming Mouse.exe` v1.2.2 (sha256 `ae5fdd43…0878`), tidak dijalankan.
- **[HUB]**: dibuktikan dari kode JS resmi Press Play Hub (`useDevices-BdE2awtr.js`, sha256 `0048c77f…f969`).
- **[RS7]**: dari rs7-linux (chip sama, diverifikasi di hardware lain, bukan di mouse kita).
- **[DEV]**: diamati langsung di device kita (Fase 1, read-only).
- **[DUGAAN]**: belum terbukti.

## 1. Transport

| | Kabel USB-C | Dongle 2.4 GHz |
|---|---|---|
| VID:PID | `A8A4:2255` [DEV][EXE `config.xml`] | `A8A5:2255` [DEV][EXE] |
| Interface config | `MI_02`, usage page `0xFF01`, usage `0x10` [DEV][EXE][HUB] | sama |
| Report | tanpa report ID, input 64 + output 64 byte (65 dengan byte ID 0) [DEV] | sama |
| Feature report | **tidak ada** di descriptor [DEV] | sama |

- `config.xml` resmi: `hid_interface="VID_A8A4&PID_2255&MI_02"` (USB) dan `VID_A8A5&PID_2255&MI_02` (2.4G). [EXE]
- Exe menulis via `WriteFile` (overlapped) 65 byte: `00` (report ID) + 64 byte frame, dipadding nol sampai
  `OutputReportByteLength`. Balasan via `ReadFile`, report ID `00` dibuang. [EXE `0x43e0d0`, `0x43e1a0`]
- WebHID: `device.sendReport(0, frame64)` dan event `inputreport`. [HUB]
- **Jalur dongle vs kabel memakai frame yang identik.** Exe tidak membedakan frame per mode. Hub memakai filter dan
  driver yang sama untuk dua VID. [EXE][HUB] Dongle meneruskan ke mouse. Kalau mouse tidak terhubung ke dongle,
  balasan tidak valid (Hub memvalidasi isi blok setting, lalu menampilkan pesan "Mouse is not responding through this device"). [HUB]
- Interface lain (MI_00 Col04 `0xFFA5`, MI_01 Col04/05 `0xFF05`/`0xFF06`) **tidak dipakai** oleh exe maupun Hub
  untuk konfigurasi Spirit. [EXE][HUB]

## 2. Frame

```
d[0]  = 0x55            header request
d[1]  = cmd
d[2]  = type            0xA5 = READ, 0xAE = WRITE, 0x00 = PLAIN
d[3]  = checksum
d[4…63] = payload (60 byte)
```

**Checksum** [EXE `0x43bb50`]: `d[3] = sum(d[4..63]) & 0xFF` (seluruh 60 byte payload, dihitung ulang
oleh fungsi kirim exe untuk setiap frame).
Hub menghitung `sum(d[4..53])` (50 byte, karena byte payload ke-50 berisi baterai di blok setting). [HUB]
Untuk request yang payload-nya nol setelah byte ke-50, kedua rumus hasilnya sama. **Pakai rumus EXE.**
[RS7] menyatakan device tidak memvalidasi checksum. Itu belum diuji di device kita, jadi tetap hitung dengan benar.

**Balasan**: `r[0] = 0xAA`, `r[1] = cmd` (echo). [EXE][HUB] Untuk write (`0F`, `22`, `23`, `09`), mouse
mengembalikan seluruh frame dengan `55` diganti `AA`. [DEV]
Checksum blok setting di balasan kemungkinan `sum(d[4..53])`, tanpa byte p50. [RS7 fixture + HUB]. Di device kita p50
selalu 0, jadi dua rumus belum bisa dibedakan. Decoder sebaiknya menerima keduanya.
Write dengan checksum 60 byte diterima. [DEV]
Exe: tulis, lalu baca dengan timeout 1000 ms, sukses jika `r[0]==0xAA`. Maksimal 3 percobaan (jeda 100 ms, lalu 1000 ms). [EXE]
Hub: cocokkan balasan berdasarkan `r[1]`, satu request aktif dalam satu waktu, timeout 2 s. [HUB]

**Notifikasi spontan**: `AA FA … r[8]==0x10`, berarti stage DPI aktif = `r[9]-1` (tombol DPI ditekan). [HUB]
`AA FA … r[8]==0xD0`: event baterai, `r[9]` = persen, `r[10]` = 1 saat mengisi. Dikirim saat mouse ditaruh atau
diangkat dari charging dock. [DEV, 2026-12-14]

**Catatan jalur**: saat kabel dan dongle sama-sama tercolok, dongle membalas `0E`/`08` dengan placeholder `0xFF`
(DPI, debounce, tombol), jadi setting harus dibaca lewat kabel. Balasan `30` tidak pernah menyalakan flag charging
`r[9]`. Lewat kabel, level kadang terbaca 100 % datar saat dicas. [DEV]

**Profil**: `d[7]` = indeks profil (0..4) pada command READ/WRITE yang per-profil. Exe mengisi dengan profil aktif. [EXE][HUB]

## 3. Command

| cmd | type | Nama | Payload request `d[4..]` | Sumber |
|---|---|---|---|---|
| `0x03` | `00` | Versi firmware | (kosong) | EXE `0x40c652`, HUB |
| `0x30` | `A5` | Baterai | `2E 00 00 <prof>` | EXE `0x42a0fb`, HUB |
| `0x0E` | `A5` | Baca blok setting | `2E 00 00 <prof>` | EXE `0x42a24a`, HUB |
| `0x08` | `A5` | Baca tabel tombol | `20 00 00 <prof>` | EXE `0x42a1a1`, HUB |
| `0x0F` | `AE` | Tulis blok setting | `2E …` (blok 60 byte, read-modify-write) | EXE `0x42c585`, HUB |
| `0x09` | `A5`(!) | Tulis tabel tombol | `20 00 00 <prof>` + 8×4 byte | EXE `0x42b3a3`, HUB |
| `0x22` | `AE` | Terapkan DPI aktif | `03 00 00 00 00 00 <stage> <dpi_lo> <dpi_hi>` | EXE `0x42b75e`, HUB |
| `0x23` | `AE` | Terapkan polling | `03 00 00 00 00 00 <rateIdx>` | EXE `0x42b8a1`, HUB |
| `0x0D` | `00` | Upload pool macro (chunk) | `<len> <off_lo> <off_hi> 00` + ≤56 byte | EXE `0x42b267`, HUB |
| `0x10` | `A5` | Commit macro | (nol) | EXE `0x42b2a6`, HUB |
| `0x21` | `A5` | Lighting mode | `03 00 00 <prof> 00 00 <mode>` | EXE `0x4168f0`. Lihat §4b. **Diuji: di-echo tapi lampu tidak berubah.** |

Detail balasan:
- `0x03`: payload `[4:16]` = `YJX.co.mouse`, `[19:22]` = kode mouse (`227` → 3315, `220` → 3311),
  `[16:19]` = versi receiver, lalu string tanggal build. [HUB][RS7 fixture]
- `0x30`: `r[8]` = baterai % (0 atau >100 = tidak valid), `r[9]` = 1 berarti sedang mengisi. [HUB]
- `0x08`: 8 entri × 4 byte mulai `r[8]`. `FF FF FF FF` = default. [HUB]

## 4. Blok setting (`0x0E` reply / `0x0F` write)

Offset relatif payload (`p[i] = d[4+i]`). [HUB], dan offset absolut cocok dengan [RS7].

| p | d | Field | Nilai |
|---|---|---|---|
| 0 | 4 | magic | `0x2E` |
| 3 | 7 | gema indeks yang diminta | [DEV] |
| 4 | 8 | **profil aktif** (0..4) | Hub `activateProfile` mengisi p3 dan p4; lihat §4c [DEV] |
| 6 | 10 | polling | 1=125, 2=250, 3=500, 4=1000 Hz |
| 7 | 11 | jumlah stage DPI | Hub selalu 6 |
| 8 | 12 | stage aktif | 1..6 |
| 9..20 | 13..24 | 6 × DPI u16 LE | 100..16000 step 100 (Spirit 3315); 3311 max 12000 [HUB] |
| 21..38 | 25..42 | 6 × RGB warna stage | Hub: perStageColor "host" |
| 44 | 48 | arah scroll | 0 normal / 1 terbalik |
| 47 | 51 | debounce | ms |
| 43,45,46,48,49 | 47,49,50,52,53 | tidak diketahui | [RS7]: 49=LOD, 50=flag sensor, 52=sleep, 53=e-sports. **[DUGAAN] untuk Spirit** |
| 50 | 54 | baterai | tidak ikut checksum versi Hub |

Fitur yang dipakai Hub untuk Spirit: DPI, polling, debounce, arah scroll, profil, tombol, macro.
LOD, sleep, lighting, ripple, angle snap, dan motion sync **tidak dipakai Hub**. String UI exe memang menyebut LOD, sleep, dan
lighting, tapi file bahasa itu dipakai bersama banyak produk YJX. Mapping-nya ke Spirit belum terbukti.

## 4b. Lampu (exe v1.2.2 + tes device 2026-12-15): TIDAK bisa diatur di Spirit

- **Mode lampu `0x21`** [EXE `0x4168f0`]: `55 21 A5 chk | 03 00 00 | prof | 00 00 | mode`, sisanya nol, chk dihitung ulang
  oleh `0x43bb50`. `prof` = profil−1 (pola sama dengan `0x22` yang sudah terbukti → `00`).
- Nilai `mode` = item data combo "Lighting Mode" [EXE `0x42f700..0x42f940`, string `language\1033.lan` 531..537]:
  `0` Wave · `1` Neon · `2` Cycling Flash · `3` YOYO Ball · `4` Single Flash · `5` Breathing Loop · `6` Off.
  Default ini software resmi: `light_mode=0`.
- Menu lampu memang **aktif di software resmi Spirit**: flag `[+0x710]` di-set `1` di konstruktor (`0x40cd58`) dan
  combo ditampilkan bila flag ≠ 0 (`0x419b3a`). Hub (software lain) tetap mematikannya.
- Tidak ada parameter kecepatan, kecerahan, atau warna di `0x21`. `brightness`/`speed`/`colorful` hanya muncul di
  ekspor XML `Lightitems` (dipakai bersama produk YJX lain), tidak ditemukan dikirim.
- **Warna per stage DPI** [EXE `0x42bf45..`]: ditulis lewat blok setting `0x0F`, `d[25..42]` = 6 × (R, G, B) dari
  `dpi_groupN_rgb` (COLORREF `0x00BBGGRR`). Default exe: merah `FF0000`, hijau `00FF00`, biru `0000FF`,
  cyan `00FFFF`, ungu `800080`, oranye `FFA500`.
- Di device kita byte `d[25..42]` **terbaca 00** dan app sudah berkali-kali menulis balik 00, tetapi lampu tetap
  berganti warna per stage. Jadi firmware mengabaikan byte ini, atau 00 berarti "warna bawaan". Perlu satu tes.
- Warna/efek saat mengisi daya: **tidak ditemukan** di exe.
- Mode lampu tidak bisa dibaca (tidak ada command baca yang diketahui), jadi state sebelum tes tidak bisa dicatat dari device.
- **Tes device 2026-12-15 (dongle):** `55 21 A5 08 03 00 00 00 00 00 05 …` (Breathing Loop) dibalas echo `AA 21 A5 08 …`, mouse tetap normal, tetapi **lampu tidak berubah**. Namun blok setting sesudahnya berubah: `d[9]` (payload 5) dari `06` → `05`. Di semua 9 backup sebelumnya nilainya `06`. Jadi **`d[9]` = mode lampu yang tersimpan, dan nilai pabrik di mouse ini `6` (Off)**: lampu hanya menyala sebagai indikator DPI dan pink saat dicas. Mode 5 tersimpan tapi tidak terlihat langsung (belum dicek setelah mouse dimatikan/dinyalakan). Setelah mouse dimatikan-nyalakan tetap tidak ada efek, jadi di-restore dengan `55 21 A5 09 … 06`: echo OK, blok kembali identik byte-per-byte dengan backup 14 Des. **Kesimpulan: Spirit menyimpan mode tapi lampunya tidak menampilkan efek.**
- **Tes warna 2026-12-15 (dongle):** `0x0F` dengan blok sama persis kecuali `d[31..33]` = `FF FF FF` (stage 3 putih). Echo `AA 0F AE 39 …` berisi `FF FF FF`, tetapi baca balik `d[25..42]` tetap `00` dan lampu stage 3 **tidak berubah**. Blok di mouse identik dengan backup `docs/backup/20261215-color-test-before.json`, tidak perlu restore. [DEV]
- **Kesimpulan lampu Spirit: tidak bisa diatur** (efek, warna stage, warna charging). Lampu hanya indikator DPI bawaan + pink saat dicas. Backup: `docs/backup/20261215-032716-dongle-before-color.json`. [DEV]

## 4c. Profil onboard (tes device 2026-12-16, dongle, Spirit 3315) [HUB][DEV]

- Pindah profil: `0x0F` dengan blok yang baru dibaca, p3 = p4 = indeks (0..4), lalu tunggu 50 ms. p4 pada balasan `0x0E`
  langsung berubah, apa pun indeks yang diminta.
- **Tabel tombol tersimpan per profil** (`08`/`09` dengan `d[7]` = indeks). Back -> Forward di profil 2 tidak mengubah profil lain.
- **Blok setting dipakai bersama**: DPI stage 1 = 500 yang ditulis di profil 2 terbaca di kelima profil.
- Gema `AA 09` kadang hilang lewat dongle walaupun tabelnya tertulis. Karena itu hasil ditentukan dari baca balik.
- Semua byte dikembalikan. Cadangan: `docs/backup/20261216-080700-dongle-before-profile-test.json`.
- Aksi tambahan dari Hub: polling `F0 02 01/02/03` (naik/turun/putar) dan scroll (slot 6, 7) bisa di-remap, kecuali ke
  aksi DPI atau nonaktif. Byte-nya dari Hub; efek fisiknya **belum diuji**.

## 5. Yang TIDAK boleh dipakai

- **Feature report `0x51` (`HidD_SetFeature` + `IOCTL_HID_GET_FEATURE`)** [EXE `0x43bc90`]: dipakai exe untuk membaca
  versi firmware di keluarga device lain. Descriptor kita tidak punya feature report, jadi jalur ini tidak relevan.
- Command dari driver model lain di bundle Hub (`FLASH_WRITE`, `PAIR`, `CLEAR_SETTING`, `CIDMID_WRITE`, …): protokol
  lain, **dilarang**.
- "Restore Factory Settings", upgrade firmware, dan pairing: tidak ditelusuri dan tidak akan dikirim.
- Command apa pun di luar tabel §3.

## 6. Contoh frame (dihitung, BELUM dikirim)

Ditulis sebagai 65 byte untuk hidapi (`00` report ID di depan). Byte setelah yang tercantum = `00`.

```
FW version  : 00 | 55 03 00 00
Baterai     : 00 | 55 30 A5 2E  2E 00 00 00
Baca setting: 00 | 55 0E A5 2E  2E 00 00 00          (profil 0)
Baca tombol : 00 | 55 08 A5 20  20 00 00 00          (profil 0)
```
Keempat frame ini identik byte per byte antara [EXE] (profil 0) dan [HUB].

Contoh balasan setting dari RS7 (bukan device kita) [RS7 fixture]:
`aa 0e a5 27 2e 01 01 00 00 00 02 06 02 20 03 40 06 60 09 80 0c 00 19 20 4e …`
Artinya: polling idx 2, 6 stage, stage aktif 2, DPI 800/1600/2400/3200/6400/20000.
