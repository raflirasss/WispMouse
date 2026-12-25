# Menambah driver mouse baru

Wispmouse bicara ke mouse lewat lapisan driver di `app/src-tauri/src/driver/`. Worker HID (`device.rs`) tidak
tahu apa-apa soal protokol: ia hanya mengatur waktu (reconnect, battery tick, cek app resmi), antrean command,
dan `State`. Semua yang khas satu mouse ada di file drivernya.

## Langkah

1. **Kumpulkan bukti dulu** (lihat aturan keamanan di bawah): VID/PID kabel + dongle, interface (MI_xx),
   usage page, format frame, dan setiap command yang mau dikirim. Sumbernya capture dari mouse asli atau kode
   software resmi (analisis statis, tidak dijalankan). Catat di `docs/`.
2. **Buat `driver/<nama>.rs`**:
   - `pub static CAPS: Caps`: kemampuan mouse (batas DPI, daftar Hz, debounce, tombol, macro, baterai, nama exe
     app resmi, VID/PID). UI membaca ini untuk menyembunyikan kontrol yang tidak ada.
   - `struct` yang memegang handle HID (`hid::Device`), lalu `impl Driver` untuk struct itu. Method wajibnya
     `connect`, `is_open`, `release`, `plug_changed`, `read_all`, `read_battery`, `pump`, `apply_settings`.
     `apply_buttons` dan `upload_macro` punya default "belum didukung".
   - Whitelist frame (`allowed(frame)`) dicek tepat sebelum setiap write, sama seperti `protocol::allowed`.
   - Test: frame yang dibangun harus sama byte-per-byte dengan bukti (capture/kode resmi).
3. **Daftarkan** di `driver::all()` (`driver/mod.rs`), satu baris.
4. `Caps.verified = false` sampai dites di mouse asli. Daftar "mouse yang didukung" lalu memberi label *beta*.

## Model data bersama

- `protocol::Settings`: `rate_idx` adalah indeks (mulai 1) ke `caps.rates_hz`, bukan kode wire. Driver
  menerjemahkan sendiri ke byte mouse-nya.
- Tetap untuk sementara: 6 stage DPI (`[u16; 6]`) dan 8 tombol (`[Button; 8]`, encoding 4 byte gaya YJX).
  Mouse dengan jumlah lain atau encoding tombol berbeda perlu langkah berikut di audit (Vec + enum `Action`).
- Macro, autoclicker onboard, dan reset pabrik di `commands/` masih memakai codec Spirit, jadi hanya aktif kalau
  `caps.macros` / `caps.onboard_autoclick` / `caps.reset` bernilai true.
- Setting khas mouse (LOD, motion sync, angle snap, ripple, sleep, mode sensor, dst.) masuk `Settings.extras`
  (kunci → nilai wire) dan dijelaskan di `caps.extras` (label + pilihan). Panel "Sensor" di jendela muncul sendiri.
  Panggil `driver::check_settings` di awal `apply_settings`: ia menolak DPI/stage/rate/debounce/extras di luar caps.
- Mouse tanpa remap tombol (`caps.buttons = false`) diberi tombol bawaan sebagai pengganti oleh worker, jadi preset,
  undo, dan jendela tetap jalan. Tombol itu tidak pernah ditulis ke mouse.
- Beberapa mouse satu keluarga cukup satu driver dengan `Model` per mouse: lihat `driver/compx.rs`
  (Spirit Pro 3395, IRIS, AERO).
- Mouse yang tombol DPI-nya tidak terdengar oleh driver (tidak ada event) mengisi `fresh_settings`: baca ulang
  setting tepat sebelum ganti stage/polling dari tray atau battery saver, supaya stage yang dipilih di mouse tidak
  tertimpa. `Ok(None)` = pakai State, `Err` = mouse tidak menjawab, perubahan dibatalkan. `apply_settings` sendiri
  selalu menulis target apa adanya (preset, undo, profil aplikasi, reset), dibandingkan dengan bacaan di apply itu.
  Contoh: `driver/razer.rs`, `driver/steelseries.rs`.
- Batas nilai di caps: `debounce_opts` (daftar debounce tetap), `dpi_ranges` (langkah DPI per rentang), `max_stages`
  (jumlah stage asli; 0 untuk "terdeteksi saja"). `check_settings` memakainya. Batas yang hanya berlaku untuk mouse /
  koneksi saat ini (model dalam satu keluarga, kabel vs dongle, dibaca dari mouse) diisi driver ke `State.limits`
  (`rates_hz` = subset dari `caps.rates_hz`), dan `State.battery_none = true` untuk mouse tanpa baterai. Worker
  mengosongkan keduanya sebelum tiap `connect`. Mouse yang menyimpan nilai yang tidak bisa ditampilkan (8000 Hz, stage 7/8)
  memakai 0 = "tidak diketahui, biarkan"; validasi lewat salinan seperti `for_check` di `compx_brands.rs`.
- Driver "terdeteksi saja" (`caps.settings = false`, tidak mengirim apa pun) didaftarkan paling akhir di `all()`:
  connect-nya selalu berhasil, jadi kalau di depan ia bisa menutupi mouse lain yang bisa diatur.
- Mouse yang berbagi VID/PID dibedakan dari nama produk HID (`hid::find_named`). Contohnya Spirit / NOVA Ergo v2 /
  ATLAS Lite di A8A4/A8A5:2255, lihat `spirit::yjx_family`.
- **Connect yang tidak diam.** Kalau PID-nya ada tapi driver tidak bisa memakainya (collection konfigurasi tidak
  ada, model CID/MID belum didukung, receiver ada tapi mouse tidak menjawab), isi alasannya ke `State.error` lalu
  kembalikan `Connect::Absent` (atau `Failed`), seperti `dell::scan_note`. Jangan kembalikan Absent tanpa alasan.
  Aturan worker (`Worker::connect` di `device/connect.rs`): error yang diubah sebuah driver dalam putaran connect tanpa mouse
  terbuka dianggap *error scan* milik driver itu. Error itu tetap tampil selama salah satu USB id driver itu masih
  tercolok (driver boleh melewati putaran, misalnya backoff 30 detik Dell, atau mengisinya lagi), dan hilang kalau
  id itu dicabut (atau dipegang app resmi), kalau ada mouse yang berhasil connect, atau kalau error lain
  menggantikannya. Driver yang berhasil connect dan tidak menyentuh `error` ikut menghapus error lama. Error dari
  tempat lain (write gagal) tidak disentuh. Putaran dengan `Failed` dan tanpa mouse terbuka membuat
  `responding = false`.
- **Baterai dan charging.** Isi `Battery.charging` dari flag mouse kalau mouse mengirimnya. Worker dan semua pembaca
  (popup, tray, riwayat baterai, poll 30 detik) memakai `State::charging()` = flag itu ATAU (`cable` dan ada bacaan
  baterai dan bukan `battery_none`), jadi kabel sudah otomatis dihitung mengisi. Bacaan dengan `percent: None`
  memakai persen terakhir yang diketahui. `read_battery` yang None di battery tick (setelah koneksi ini pernah
  memberi bacaan) membuat `responding = false` untuk mouse dengan `caps.battery && caps.settings`.

## Report tanpa ID (jangan sampai terbaca geser satu byte)

Bug di 1.0.11 dan sebelumnya: Viper V3 Pro menjawab setiap pertanyaan, tapi aplikasi bilang "tidur". Untuk feature report
tanpa ID (report ID 0), Windows menaruh satu byte `00` di depan data, tapi tidak menghitungnya di jumlah byte yang ia
laporkan. Jawaban jadi terpotong satu byte dan driver membacanya bergeser. Razer, GearHub, Angry Miao, G-Wolves, Pwnage,
Lamzu, Pulsar XS-1, SPIRIT Pro 3950, Inno X3 Pro, dan Corsair lama kena semua. Mouse tiruan di tes driver tidak
menunjukkannya, karena tes itu tidak lewat `hid.rs`.

Yang dijamin `hid.rs` sekarang, untuk semua driver:

- `get_feature(id)`: byte pertama selalu ID (`00` kalau tanpa ID), lalu data lengkap.
- `read_timeout`: sama, byte pertama selalu ID. Buffer driver harus muat `caps.in_len` byte, jangan dikira-kira.
- `write`, `write_report`, `set_feature`: diisi nol sampai panjang yang diminta Windows (yang kependekan ditolak, kode 87).
- Koleksi mouse dan keyboard (page 1, usage 2 / 6) dipegang Windows: buka dengan `open_shared`, dan hanya feature report
  yang bisa.

**Test wajib** untuk driver yang membaca feature report 0 (`get_feature(0)`, juga kalau 0 itu datang dari konstanta seperti
`R_SHORT` di `thermaltake.rs`): mouse tiruannya dicolokkan di balik `hid.rs` dengan
`replay::feature_mouse`, lalu `replay::whole_app` menyambung, membaca, dan mengubah satu DPI lewat aplikasi lengkap. Contoh:
`gearhub::tests::answers_through_windows`. Tanpa test itu, `every_driver_without_report_ids_is_tested_through_windows` gagal.
Mouse dengan report ber-ID atau input report bisa memakai `replay::made`, yang meniru aturan Windows yang sama.

## Pindah kabel ↔ dongle (jangan sampai harus tutup aplikasi)

Bug lama di banyak merk: selesai dicas pakai kabel, mouse di dongle tidak terbaca sampai Wispmouse ditutup total. Worker
(`device.rs`) sekarang menjamin ini untuk semua driver, tanpa kerja tambahan:

- Setiap koneksi baru mulai tanpa setting. Selama setting belum terbaca di koneksi itu, worker terus membaca ulang dan
  tiap 3 kali gagal membuka mouse dari awal. Kabar lain (baterai, tombol DPI) tidak dihitung sebagai "sudah terbaca".
- Alat yang dicabut selalu dilepas, walaupun `plug_changed` drivernya tidak melihatnya.
- Driver yang panic tidak mematikan pembaca mouse: semuanya dilepas dan dimulai lagi, letaknya masuk laporan mouse.

Yang tetap tugas driver, karena worker tidak bisa mengetahuinya:

1. **Tolak balasan kosong.** Selama mouse belum tersambung ke dongle, banyak receiver membalas blok berisi `00` atau `FF`
   semua. Periksa balasannya (header, checksum, DPI dan stage masuk akal) sebelum mengisi `State.settings`; yang sudah
   ada di State dianggap benar dan tidak dibaca lagi. Contoh: `noir::check_reply`, `protocol::parse_settings`.
2. **Bacaan gagal** = `responding = false` dan alasan di `State.error`. Bacaan berhasil = `error = None`.
3. **Jeda sendiri** (misalnya "jangan tanya lagi selama 30 detik") harus dihapus di `forget_waits`.
4. **Test wajib**: mouse terbaca, `release`, balasan kosong (`00` dan `FF`), lalu balasan normal dengan DPI lain. Setelah
   langkah kosong `State.settings` tidak boleh berisi balasan itu. Contoh: `ajazz_yjx::tests::back_from_the_cable`.
5. Sebelum bilang selesai ke pemilik mouse, minta mereka mencoba: cas pakai kabel, cabut, kembali ke dongle, tanpa menutup
   Wispmouse.

## Dua mouse atau lebih yang nyambung

Pengguna memilih mouse di kiri atas jendela (`device/mice.rs`). Driver tidak perlu tahu: semua pencarian alat lewat `hid.rs`,
dan di sana alat milik mouse lain disembunyikan (`hid::see`). Yang perlu dijaga:

1. Cari alat hanya lewat fungsi `hid.rs` (`present*`, `collections`, `find_*`, `pids_of`), jangan daftar sendiri.
2. Kalau membuka alat dengan `CreateFileW` sendiri, panggil `hid::note_opened(path)`. Tanpa itu worker tidak tahu alat mana
   yang sedang dipakai driver.
3. `connect` dan `read_all` juga dijalankan sebentar untuk mouse yang tidak dipilih, dengan driver baru. Keduanya hanya boleh
   membaca, dan data `static` harus dibedakan per path.

## Fitur yang otomatis ikut (tanpa kerja driver)

Statistik klik/jarak (VID/PID dari `caps.usb_ids`), popup DPI/baterai/terhubung, notifikasi baterai, battery
saver (kalau mouse punya 1000 dan 500 Hz), tray, autoclicker software, tes double-click, preset & profil aplikasi.

## Aturan keamanan (wajib)

- Jangan kirim command yang belum terbukti dari capture atau kode software resmi.
- Polling: `caps.rates_hz` = yang terbaik yang bisa dipakai modelnya, `limits.rates_hz` = yang bisa sekarang (kabel / receiver ini),
  `limits.rates_need_dongle` = yang baru bisa dengan receiver 4K/8K-nya (`None` kalau tidak tahu). 8000 Hz ditulis paling
  belakang di daftar dan hanya untuk model yang penulisannya terbukti; driver sendiri menolak rate di luar batas itu.
- Jangan pernah kirim firmware/DFU/flash, pairing dongle, factory reset firmware, atau mode 8K yang belum terbukti.
- Fase identifikasi read-only. Sebelum write pertama ke mouse baru, tunjukkan byte persis dan minta konfirmasi.
- Catat setting lama sebelum mengubah (read-back + riwayat undo sudah otomatis lewat worker).
