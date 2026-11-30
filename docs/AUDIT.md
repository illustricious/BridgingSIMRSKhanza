# Audit source BridgingSIMRSKhanza

Tanggal: 30 November 2026 (WIB). Audit berfokus pada startup/config, scheduler, koneksi database, jurnal pengiriman, pemisahan modul, keamanan publikasi dan packaging. Ini bukan sertifikasi kesesuaian seluruh payload FHIR/BPJS atau audit dependency terhadap advisory terbaru.

## Temuan dan tindakan

| Tingkat | Temuan | Status |
|---|---|---|
| Tinggi | SQL membawa data kunjungan melalui --execute sehingga terlihat di argumen proses | Diperbaiki: SQL dikirim melalui stdin; password tetap melalui file opsi sementara |
| Tinggi | Pembacaan jurnal Encounter memakai lines().flatten() dan mengabaikan kegagalan open/read; riwayat dapat dianggap kosong atau loop berulang pada kegagalan baca | Diperbaiki: hanya NotFound dianggap riwayat baru, kegagalan lain menghentikan putaran; tes missing file, directory dan UTF-8 invalid lulus |
| Sedang | Jadwal memakai waktu OS tetapi payload memakai WIB | Diperbaiki: scheduler, rentang tanggal dan log memakai Asia/Jakarta |
| Sedang | Startup tanpa argumen berhenti di bantuan dan XML bergantung working directory | Diperbaiki: default jalan, database.xml di folder executable; override tetap tersedia; error startup tanpa argumen pada Windows menunggu Enter |
| Sedang | Paket Rust belum mandiri sebagai repository; deploy berada di parent directory | Diperbaiki: deploy, skrip packaging, dokumentasi dan workflow disertakan dalam crate |
| Sedang | Klien MariaDB tetap dependensi eksternal | Didokumentasikan: Windows mencari mariadb.exe di folder binary dahulu, lalu PATH; tidak ada popup console tambahan dari query |
| Sedang | Default koneksi database tanpa TLS | Dipertahankan untuk kompatibilitas; opsi wajib + CA tersedia. Pengujian jaringan database sesi ini belum dapat dijalankan |
| Sedang | Query database belum memiliki deadline keseluruhan; connect-timeout tidak membatasi query yang macet | Masih terbuka; query macet dapat menunda putaran dan penghentian service |
| Sedang | TimeoutStopSec systemd 120 detik lebih pendek daripada timeout unggah radiologi 300 detik dan kemungkinan retry HTTP | Masih terbuka; SIGTERM mengikuti flag, tetapi hard timeout dapat memotong kiriman. Verifikasi penghentian Linux dan evaluasi TimeoutStopSec sebelum cutover |
| Sedang | Tidak semua status POST 5xx diperlakukan tidak pasti: 502/504 ditahan, status lain seperti 500 dapat dicoba lagi | Masih terbuka; penerimaan upstream saat 500 perlu diuji. Jangan mengklaim exactly-once |
| Sedang | Lock lokal/advisory tidak diikuti semua pengirim Khanza | Kendala operasional: hentikan pengirim lain untuk modul yang sama |
| Sedang | Log/jurnal mengandung pengenal kunjungan; baris JSON rusak bisa dilewati oleh beberapa pembaca jurnal | Masih perlu backup, akses terbatas, dan pemantauan integritas; perbaikan Encounter bukan validasi seluruh JSON jurnal |
| Sedang | Asal lisensi template/mapping dan source turunan belum dipastikan | NOTICE disertakan; tidak menetapkan MIT/Apache secara sepihak |
| Rendah | Peringatan lint, termasuk lifetime eksplisit dan if bertingkat | Dirapikan; clippy --all-targets -- -D warnings lulus pada Windows gnullvm |

## Perilaku jadwal final

SATUSEHAT 00:00 (7 hari), 06:00/09:00/12:00/15:00/18:00 (2 hari), selalu WIB. Startup tetap menyapu hari ini. Retry 5-30 menit tetap aktif; tidak ada slot tetap 01:00. Retry/startup dapat berlangsung pada jam lain. Antrean tiap 5 menit, Aplicare tiap 15 menit setelah sukses.

Tidak ada penyimpanan slot jadwal ke disk untuk replay setelah mati. Ketika service baru dimulai tepat di suatu slot, sapuan startup hari ini berjalan lalu slot berikutnya dipilih. Jika membutuhkan tujuh hari pada restart tepat tengah malam, jalankan sapuan manual rentang tersebut.

## Bukti pengujian sesi ini

- Toolchain Windows MSVC default gagal karena link.exe tidak tersedia; memakai toolchain stable-x86_64-pc-windows-gnullvm yang sudah terpasang.
- cargo fmt --check dan cargo clippy --locked --offline --all-targets -- -D warnings: lulus pada source final.
- Uji penuh awal: 37 lulus, 21 gagal, 14 ignored. Semua 21 gagal melibatkan koneksi ke server HTTP tiruan; sandbox melarang socket client (Windows error 10013). Ini tidak membuktikan tes tersebut lulus di lingkungan normal.
- Uji final subset tanpa socket: hasil dicatat pada handover; 21 tes socket sengaja dikecualikan, bukan dihapus/dijadikan ignored. Tes database tetap ignored.
- Tes regresi: seluruh enam slot dan rollover tengah malam; tidak ada slot tetap 01:00; modul lambat tidak menghalangi modul lain; default XML di folder binary; riwayat Encounter tidak terbaca menjadi error.
- Build release Windows dan smoke check CLI tanpa mengakses database/API asli: hasil di handover.
- WSL ditolak dengan Wsl/E_ACCESSDENIED. Binary Linux terbaru, instalasi systemd dan SIGTERM Linux belum diverifikasi. Binary Linux lama tidak dipaketkan sebagai hasil baru.
- GitHub Actions disiapkan untuk Windows/Linux. Workflow belum dijalankan: repo remote belum dibuat karena konektivitas CLI terblokir dan connector tidak memiliki create repository.
- Tidak ada pengiriman ke database RS, BPJS/SATUSEHAT atau Orthanc asli dalam sesi ini. Tidak ada perubahan server produksi.

## Sebelum dipakai operasional

Jalankan seluruh tes pada host yang mengizinkan loopback, lalu 14 tes integrasi memakai MariaDB sementara + skema Khanza lokal. Bangun Linux dan uji installer/systemd/SIGTERM, termasuk saat upload. Validasi tiap jenis resource yang digunakan pada lingkungan layanan tujuan. Konfirmasi mapping klinis dan lisensi asal. Jangan cutover hanya berdasarkan build atau subset tes ini.
