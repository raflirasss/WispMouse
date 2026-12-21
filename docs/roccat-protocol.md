# Protokol ROCCAT (driver `roccat` dan `roccat_kone_xp`)

Label: **[TERBUKTI]** = kode + test OpenMouse dan diuji OpenMouse di hardware. **[CAPTURE]** = byte dari
`captures/` OpenMouse. **[TIDAK DIPAKAI]** = ada di sumber tapi tidak dikirim Wispmouse.

Belum ada satu byte pun dikirim ke mouse ROCCAT dari PC ini. Semua dari OpenMouse (lihat Sumber); test Rust memakai
transport tiruan (`Sim`).

VID `0x1E7D` (ROCCAT GmbH, sekarang Turtle Beach). OpenMouse memakai VID yang sama untuk kedua mouse.

Dua protokol yang berbeda total, jadi dua file driver:

| Driver | Mouse | USB id | Collection | Bentuk frame |
|---|---|---|---|---|
| `roccat` (caps `roccat-kone-pro-air`) | Kone Pro Air lewat dongle Stellar Wireless | `1E7D:2C8E` | interface 2, `0xFF00` / `0x0001` | output report 64 byte tanpa nomor |
| `roccat` | Kone Pro Air lewat kabel | `1E7D:2C92` | interface 1, `0xFF13` / `0x0001` | sama |
| `roccat_kone_xp` (caps `roccat-kone-xp`) | Kone XP (kabel) | `1E7D:2C8B` | interface 3, `0xFF01` / `0x0001` | feature report bernomor |

Kedua driver tidak pernah membuka collection milik yang lain: PID dan usage page-nya beda (registry OpenMouse baris
330-337 memakai pemisahan yang sama). Interface 1 Kone XP (`0xFF00` / 1, 64 byte) mirip channel Kone Pro Air, tapi
PID 2C8B ada di daftar driver, jadi family Kone Pro Air (yang hanya mencoba id yang tidak terdaftar) tidak menyentuhnya.

## Kone Pro Air (`driver/roccat.rs`) [TERBUKTI]

### Transport

Output report ID 0, 64 byte data, sisa nol. Balasan datang sebagai input report di interface yang sama; mouse juga
mengirim report sendiri (fungsi tombol, `90 07 ...`), jadi balasan dicocokkan dari dua byte pertamanya.

```text
byte 0   90 = baca, 10 = tulis
byte 1   command
byte 2   panjang payload
byte 3   nomor blok untuk 10 50, selain itu 00
byte 4…  payload
```

Tulis dijawab `<op> <cmd> 03 00 ec ac` (diterima) atau `ec fa <kode>` (ditolak). Kode `03` = jawaban untuk `90 00`
kosong; `0d` = mouse tidur (dongle yang menjawab). Saat mouse tidur/mati, baca info dijawab dongle `90 00 39 00` +
nol: Wispmouse menampilkan "mouse tidak menjawab", bukan setting nol.

### Frame yang dikirim (whitelist `allowed`, dicek tepat sebelum setiap kirim)

| Frame | Arti |
|---|---|
| `90 00` | sinkron, sekali setelah membuka; dijawab `ec fa 03` |
| `90 00 04 00 18 25 51 32` | info perangkat + blok 0 profil terpilih (= profil aktif) |
| `90 11` | tabel profil: 5 entri × 5 byte, byte 0 ≠ 0 = slot dipakai |
| `90 0a` | baterai |
| `10 11 06 00 <p> <entri>` | entri tabel profil `p`, ditulis persis seperti dibaca, sebelum blok 0 |
| `10 50 14 00 <20 byte>` | tulis blok 0 (byte 0 = profil tujuan) |
| `10 03 01 00 <p>` | jadikan profil `p` (1-5) yang aktif |

Whitelist blok 0: profil 1-5, kode polling 0-3, angle 0/1, stage aktif 0-4 dan menyala, tiap stage 0 atau ≤ 380 unit
(19000 DPI), lift-off 06/07/08, bit 7 byte 16 nol, debounce ≤ 10. Entri tabel hanya untuk slot yang dipakai.

### Jawaban info (panjang payload `0x26`)

Firmware mouse di byte 5-6 (`04 20` = 4.32), blok 0 byte 0-18 di byte 10-28, firmware dongle di 30-31 (`00 00` lewat
kabel), blok 0 byte 19 (debounce) di byte 41.

### Blok 0: sensor dan DPI

| Byte | Arti | Di Wispmouse |
|---|---|---|
| 0 | nomor profil 1-5 | `State.profile` |
| 1 | polling: `00` 1000 Hz, `01` 500, `02` 250, `03` 125 | `rate_idx` = 4 - kode |
| 2 | angle snapping | extra `angle_snap` |
| 3 | stage aktif (0-based, nomor slot) | `active_stage` |
| 4-13 | 5 stage, u16 little-endian, satuan 50 DPI (50-19000); `0` = stage mati | `dpi`, `dpi_count` |
| 14 | lift-off: `06` rendah, `07` tinggi, `08` hasil kalibrasi | extra `lod` (06/07; 08 tampil "?" dan tidak pernah ditulis) |
| 15 | flag AUTO per stage; dihapus untuk stage yang dimatikan | dijaga |
| 16 | tidak diketahui; bit 7 bisa menyala saat dibaca, software resmi menulisnya nol | ditulis dengan bit 7 nol |
| 17 | LED time-out (menit) | dijaga |
| 18 | efek setelah time-out | dijaga |
| 19 | debounce 0-10 ms | `debounce_ms` |

Stage di jendela = slot yang menyala, urut slot. Jumlah stage sama: nilai baru masuk ke slot yang menyala sekarang.
Jumlah berubah: stage 1..n masuk slot 1..n, slot sisanya dimatikan (DPI 0, flag AUTO dihapus).

### Urutan tulis (seperti OpenMouse `writeProfile`)

1. Baca info (blok 0 profil aktif) dan tabel profil; profil yang tidak dipakai ditolak.
2. Ubah hanya field yang diminta; byte lain tetap seperti dibaca. Tidak ada perubahan = tidak ada yang dikirim.
3. Tulis entri tabel (seperti dibaca), lalu blok 0; masing-masing harus dijawab `ec ac`. Ditolak = tidak ada yang
   berubah.
4. Baca info lagi: blok 0 harus sama persis dengan yang ditulis. Beda → blok lama ditulis kembali dan dibaca lagi;
   pesan error menyebut apakah pengembalian terkonfirmasi. Tulisan diterima tapi tidak bisa dibaca ulang → error
   "baca ulang mouse", tanpa mengembalikan secara buta (tulisan yang bagus bisa terhapus).

Request yang tidak dijawab dikirim lagi maksimal 2 kali (semua request menyetel nilai absolut); jeda 40 ms setelah
setiap tulis (software resmi 60-90 ms). Mouse menyimpan tulisan langsung: tidak ada "save", setting tidak hilang saat
mouse mati.

Debounce: software resmi dan OpenMouse menulisnya ke semua profil yang dipakai (dengan `10 13` memilih profil lain).
Wispmouse menulis hanya profil aktif, jadi `10 13` tidak pernah dikirim; setiap profil menyimpan debounce sendiri.

### Ganti profil

`10 03 01 00 <p>`, lalu baca info: profilnya harus `p`. Kalau tidak, profil lama diaktifkan lagi. Slot yang tidak
dipakai (byte 0 entri tabel = 0) ditolak sebelum apa pun dikirim. Caps: 5 profil.

### Baterai

`90 0a` → `90 0a 04 00 …`: persen di byte 10 (di atas 100 = tidak diketahui), `01` di byte 6 = sedang mengisi, `01` di
byte 4 = daya dari kabel. Mouse tidur → `ec fa 0d`, tidak ada angka.

### Family (mouse ROCCAT lain di protokol ini)

`family()` = `(1E7D, FF00)` dan `(1E7D, FF13)`. Untuk id ROCCAT yang tidak terdaftar di driver mana pun dan punya
collection itu (usage 1), Wispmouse hanya mengirim `90 00` dan baca info (keduanya baca). Dibuka hanya kalau jawabannya
info yang valid (panjang `0x26`, blok 0 lolos whitelist, ada stage yang menyala); selain itu dilepas (`Absent`).
Mouse seperti itu memakai `CAPS_BASIC` (`roccat-basic`, "model belum dikenal"): DPI 50-16000 (dibatasi di bawah 19000
karena sensornya tidak diketahui), polling 125-1000, lift-off, debounce; tanpa angle snapping, profil, baterai,
tombol, lampu; `verified: false`. Contoh: Kone Pro kabel (`2C8F`, disebut OpenMouse sebagai "same Swarm family" tapi
tidak diklaim).

## Kone XP (`driver/roccat_kone_xp.rs`)

### Transport [TERBUKTI]

Feature report bernomor di `0xFF01` / 1. Panjang total termasuk byte ID:

| ID | Panjang | Pakai |
|---|---|---|
| `0x04` | 4 | SET: pilih record `<profil 0-4> 80 00`; GET: ack, status di byte 1 (`01` ok, `02` error, `03` sibuk) |
| `0x05` | 4 | profil aktif `05 04 <profil 0-4> <xx>` (hanya dibaca) |
| `0x06` | 174 | setting profil terpilih |
| `0x09` | 9 | firmware, byte 2 = 109 → "1.09" (hanya GET; **SET = factory reset**) |

Setiap SET diikuti GET 0x04 tiap 150 ms sampai byte 1 = `01` (maks. 20 kali). Record 0x06: byte 1 = panjang (`ae`),
byte 2 = profil, dua byte terakhir = checksum (jumlah 16-bit semua byte lain termasuk ID, little-endian). Record yang
panjang, profil atau checksum-nya tidak cocok tidak pernah dipakai.

Host yang membaca ke buffer lebih besar (Chrome di Linux: 1043 byte; Windows: panjang feature report terpanjang
collection ini, juga 1043) mendapat byte 1 = byte rendah panjang yang diminta (`0x13`). `normalise` memotong ke panjang
report dan memperbaiki byte 1 hanya dari dua nilai itu; checksum lalu memastikan isinya.

### Record 0x06 (offset dengan ID di 0) [TERBUKTI]

| Offset | Arti |
|---|---|
| `0x05` | mask stage menyala (bit i = stage i) |
| `0x06` | stage aktif (slot, 0-based) |
| `0x07` | 5 word X (DPI / 50), 50-19000 |
| `0x11` | 5 word Y; software resmi hanya menulis X, Y bisa basi |
| `0x1b` | angle snapping bit 0 (dibaca OpenMouse, tidak ditulis → tidak dipakai Wispmouse) |
| `0x1d` | polling: `0` 125 Hz, `1` 250, `2` 500, `3` 1000 (diukur di hardware; urutannya kebalikan Kone Pro Air) |
| `0xac` | checksum |

### Urutan tulis

GET 05 → select + ack + GET 06 (profil aktif) → salinan yang hanya mengganti mask, stage aktif, word X (dan word Y
dari stage yang X-nya berubah, seperti konexp), kode polling, checksum → SET 06 (173 byte setelah ID) → ack → baca
lagi, harus sama byte per byte. Beda → record lama ditulis kembali, dibaca lagi. SET atau ack gagal → error "tidak
terkonfirmasi, baca ulang mouse", tanpa pengembalian buta (OpenMouse juga begitu: arti status `02` belum diuji).

Whitelist: SET hanya `0x04` dengan `<p<5> 80 00` dan `0x06` yang lolos validasi (panjang, checksum, mask 1-0x1f, stage
aktif menyala, DPI stage menyala ≥ 50, semua word ≤ 380, polling ≤ 3). GET hanya `04 05 06 09`.

Jumlah stage berubah: mask jadi `2^n - 1`, stage 1..n masuk slot 1..n; X slot yang dimatikan tetap.

### Family

Kosong. Satu-satunya baca tanpa SET adalah 0x05 (4 byte) dan 0x09 (9 byte); keduanya tidak membuktikan susunan 0x06
model lain, dan membaca 0x06 butuh SET 04. Kone XP Air (`2CB2` / `2CB6`) menurut OpenMouse produk lain dan tidak diklaim.

## Caps

| | `roccat-kone-pro-air` | `roccat-basic` | `roccat-kone-xp` |
|---|---|---|---|
| verified | true (OpenMouse: dongle + kabel, FW mouse 4.32 / dongle 4.19) | false | false (lihat bawah) |
| DPI | 50-19000 / 50 | 50-16000 / 50 | 50-19000 / 50 |
| stage | 5, jumlah bisa diubah | 5, jumlah tetap | 5, jumlah bisa diubah |
| polling | 125/250/500/1000 | sama | sama |
| debounce | 0-10 ms | 0-10 ms | - |
| extras | `lod` (Rendah/Tinggi), `angle_snap` | `lod` | - |
| baterai | ya | tidak | tidak (kabel) |
| profil | 5 | - | - (hanya profil aktif yang ditulis) |
| tombol, macro, lampu, simpan permanen | tidak | tidak | tidak |
| official_app / official_exe | None (dokumen OpenMouse menyebut "ROCCAT Swarm" tapi tidak nama prosesnya) | | |

Kone XP `verified: false`: OpenMouse mengujinya di Linux (hidraw dan Chrome). Di Windows `Device::set_feature`
memanjangkan setiap SET ke panjang feature report terpanjang (1043 byte); itu belum pernah dicoba di mouse ini.
Read-back tetap melindungi setiap tulisan.

## Capture yang dicek

- `captures/roccat-kone-pro-air/` (Windows, node-hid, dongle 2C8E): enumerasi interface cocok (interface 2 =
  `0xFF00`/1, tanpa feature report). Halaman info `90 00 26 00 00 04 20 00 92 2c …` dari sesi 2026-10-16 di-decode
  dengan susunan di atas (test `capture_pages_decode`): stage 400/800/1050/1600/3200, polling di b11 (perubahan UI
  1000 → 125 Hz mengubah tepat byte itu, `03`), lift-off `06` di b24. Kesimpulan capture lama ("tulis diterima tapi
  tidak dipakai") **tidak berlaku**: tulisan blok 0 di sana dijawab `ec fa 04` (ditolak), `10 50 14` adalah tulisan
  blok 0 kosong, bukan query, dan "commit tail" `10 50 18 04` menulis blok tombol Easy-Shift kosong. Ketiganya ditolak
  whitelist Wispmouse. Catatan baterai: capture punya `90 0a 04 00 00 14 01 00 44 0b 1c` (byte 10 = 28 %, byte 6 =
  `01`); status pengisian saat itu tidak dicatat, jadi tidak bertentangan dengan susunan konectl/OpenMouse.
- `captures/roccat-kone-xp/kone-xp-fw109-2026-12-05.json`: semua record 0x06 kelima profil lolos checksum dan
  di-decode (test `captured_records_check_and_decode`); patch stage dan polling dari record p1 hanya mengubah offset
  yang diharapkan. `chrome-oversized-reads-2026-12-05.json`: baca 0x09 1043 byte dengan byte 1 `0x13` dinormalisasi
  sama dengan baca tepat (test `reads_are_normalised`).

## Yang tidak dibuat dan alasannya

- **Lampu Kone Pro Air** (blok 1, `90 01` / `10 50 0b 01`): terbukti dan bisa dibaca, tapi dua zona dengan warna
  sendiri dan efek bersama tidak cocok dengan model `Light` Wispmouse (warna per stage DPI). AIMO dan indikator baterai
  juga dibaca balik dengan warna lain. Tidak dikirim, whitelist menolaknya.
- **Debounce ke semua profil** (`10 13` pilih profil): hanya profil aktif yang ditulis (lihat atas).
- **Tombol Kone XP** (0x07, 30 entri, terbukti di hardware): 15 tombol fisik + lapisan Easy-Shift tidak cocok dengan 8
  slot tombol Wispmouse tanpa pemetaan baru; ditunda. Select `90` ditolak whitelist.
- **Ganti profil Kone XP** (`SET 05 04 <p> 05` dari konexp): tidak dibuat/diuji OpenMouse; byte 3 unit uji terbaca `02`,
  bukan `05`. Tidak dikirim.
- **Angle snapping Kone XP** (0x1b): dibaca OpenMouse, tidak pernah ditulis. Tidak ditampilkan.
- **Tombol/macro Kone Pro Air, lift-off kalibrasi, LED time-out, hemat energi, pairing**: tidak ada di OpenMouse.
- **Firmware, DFU, bootloader, factory reset (SET 09 Kone XP), pairing, radio, 8000 Hz**: tidak pernah.

## Sumber

OpenMouse `mouse-protocol` (AGPL-3.0), commit `7f0c253`, dibaca saja:

- `src/roccat/index.ts`, `src/roccat/index.test.ts` (codec Kone Pro Air + vektor byte)
- `src/drivers/roccat/hid.ts`, `src/drivers/roccat/hid.test.ts` (urutan baca/tulis, read-back, rollback, `fakeMouse`)
- `src/roccat/kone-xp.ts`, `src/roccat/kone-xp.test.ts` (codec Kone XP + vektor)
- `src/drivers/roccat/kone-xp-hid.ts` (transaksi tulis, ack)
- `src/drivers/registry.ts` baris 330-337, `src/drivers/vendors.ts` (filter VID/PID/usage page)
- `docs/roccat-kone-pro-air-testing.md`, `docs/roccat-kone-xp-testing.md`, `README.md`
- `captures/roccat-kone-pro-air/*`, `captures/roccat-kone-xp/*`

Sumber yang dirujuk OpenMouse (tidak dibaca langsung di sini): catatan protokol konectl (Bl4ckspell7) untuk Kone Pro
Air; konexp (cakebomb999, GPL-3.0-or-later, v0.2.0) dan OpenRGB `RoccatKoneXPController` untuk Kone XP.

Kedua file driver diawali baris lisensi `// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: ...`.
