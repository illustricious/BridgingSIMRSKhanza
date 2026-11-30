# BridgingSIMRSKhanza

Bridging SIMRS Khanza berbasis Rust untuk SATUSEHAT, BPJS Mobile JKN/Antrean dan Aplicare. Berjalan di Windows dan Linux tanpa Java atau .NET. Membaca database.xml Khanza langsung, termasuk dekripsi konfigurasi kompatibel Khanza.

## Fitur unggulan

| Fitur | Perilaku |
|---|---|
| Windows klik langsung | Tanpa argumen menjalankan service di console; database.xml dicari di folder executable, terlepas dari current working directory shortcut |
| Linux systemd | Unit service, akun terbatas, restart otomatis, log journal dan penghentian SIGTERM |
| SATUSEHAT | Encounter, resource klinis/katalog, penutupan Encounter, ServiceRequest dan radiologi Orthanc/DICOMweb |
| Antrean Mobile JKN | Pengiriman antrean dan task ID berdasarkan catatan database; retry jaringan dan jeda penolakan |
| Aplicare | Pembaruan ketersediaan tempat tidur setiap 15 menit |
| Modul independen | SATUSEHAT, antrean dan Aplicare berjalan pada thread terpisah; modul bisa dinyalakan/dimatikan |
| Pemulihan kiriman | Jurnal sebelum POST, simpan ulang ID tanpa POST ulang, hasil tidak pasti ditahan untuk pemeriksaan operator |
| Perlindungan pengirim ganda | Lock lokal dan advisory lock MariaDB; pengirim Khanza lain tetap harus dihentikan secara operasional |
| Konfigurasi rahasia | Password database melalui file sementara; query melalui stdin; HTTPS layanan eksternal memeriksa sertifikat |
| Migrasi | Impor riwayat dari bridging .NET dengan perintah pindah-riwayat |

Status: proof of concept. Lihat [audit](docs/AUDIT.md) untuk bukti pengujian dan batasannya. Pengiriman Rust ke layanan asli dan Linux systemd belum diverifikasi dalam sesi ini. Dukungan source bukan jaminan penerimaan semua payload oleh layanan tujuan.

## Windows

1. Siapkan BridgingSIMRSKhanza.exe dan salin database.xml Khanza ke folder yang sama.
2. Pasang client MariaDB di PATH, atau letakkan mariadb.exe beserta DLL dependensinya di folder EXE. Binary bridging tidak menyertakan client database.
3. Hentikan pengirim lain untuk modul yang sama, lalu klik dua kali EXE. Console menampilkan status; tutup dengan Ctrl+C dan tunggu selesai.

Semua modul aktif secara default jika belum ada pengaturan modul. EXE tanpa argumen mengirim data sungguhan. Jika XML tidak terbaca, pesan gagal ditahan sampai Enter pada Windows. Jangan menaruh database.xml di repository.

```powershell
.\BridgingSIMRSKhanza.exe --help
.\BridgingSIMRSKhanza.exe config cek
.\BridgingSIMRSKhanza.exe cek
.\BridgingSIMRSKhanza.exe modul matikan antrean
.\BridgingSIMRSKhanza.exe sekali --modul aplicare --simulasi
.\BridgingSIMRSKhanza.exe jalan
```

Urutan konfigurasi: --config PATH, lalu SIMRS_KHANZA_XML, lalu database.xml di folder binary. Override relatif mengikuti working directory pemanggil. Folder data default tetap ~/.config/SimrsGramedikaRadiologi agar riwayat lama dikenali; SIMRS_BRIDGING_DATA dapat menggantinya. Cadangkan folder ini sebelum pindah komputer. Detail: [WINDOWS.md](WINDOWS.md).

## Jadwal WIB (Asia/Jakarta)

| Modul | Jadwal | Rentang |
|---|---|---|
| SATUSEHAT | 06:00, 09:00, 12:00, 15:00, 18:00 | Hari ini dan kemarin |
| SATUSEHAT | 00:00 | Tujuh hari termasuk hari ini |
| SATUSEHAT startup | Sekali ketika service mulai | Hari ini |
| Antrean/task ID | Tiap 5 menit sesudah putaran | Hari ini |
| Aplicare | Tiap 15 menit sesudah sukses | Ketersediaan terkini |

Tidak ada jadwal tetap 01:00. Retry SATUSEHAT setelah gagal tetap 5-30 menit atau slot terdekat; retry/startup dapat berlangsung di luar jam tetap. Jadwal serta tanggal sapuan memakai WIB walaupun OS UTC. Slot yang terlewat selama proses mati tidak disimpan untuk replay; startup menyapu hari ini. Kiriman lama dapat diproses dengan sekali --tanggal atau --dari/--sampai.

## Linux/systemd

```sh
cargo build --locked --release
sh tools/package-linux.sh
cd dist/bridging-rust-linux-x64
sudo sh pasang-rust.sh /path/database.xml
sudo bridging-rust modul
sudo systemctl enable --now simrs-bridging-rust
sudo journalctl -u simrs-bridging-rust -f
```

Pasang client MariaDB sebelum instalasi. Installer memeriksa XML dan SELECT 1 sebagai akun service; instalasi pertama tidak menyalakan service sendiri. Update: sudo sh pasang-rust.sh tanpa argumen untuk mempertahankan konfigurasi.

Service memakai /etc/simrs-bridging-rust/database.xml dan /var/lib/simrs-bridging-rust. File /etc/default/simrs-bridging-rust dapat mengatur SIMRS_DB_TLS dan opsi lain. Jangan jalankan bersamaan dengan pengirim .NET atau service Khanza modul yang sama. Unit berkonflik dengan simrs-bridging.service.

## Data ditahan dan migrasi

```sh
sudo bridging-rust tahan daftar
sudo systemctl stop simrs-bridging-rust
# Cek hasil di SATUSEHAT sebelum memilih salah satu:
sudo bridging-rust tahan isi 'KUNCI' ID_SATUSEHAT
# atau, hanya jika benar-benar belum ada:
sudo bridging-rust tahan lepas 'KUNCI'
sudo systemctl start simrs-bridging-rust
```

`isi` menyimpan ID tanpa POST ulang, tetapi operator bertanggung jawab mencocokkan ID. Radiologi hanya mendukung `lepas`. Untuk data lama, jalankan sekali --modul satusehat --tanggal YYYY-MM-DD saat service berhenti. Jangan hapus jurnal untuk mengatasi penahanan: itu dapat menyebabkan duplikasi.

Migrasi dari .NET: hentikan pengirim lama, jalankan `bridging-rust pindah-riwayat /var/lib/simrs-bridging`, atur modul, lalu nyalakan service Rust. Pengaturan jadwal/modul .NET tidak ikut dipindah. Riwayat Rust tidak otomatis dikembalikan ke .NET.

## Build dan pengujian

```sh
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo build --locked --release
```

Windows build: `powershell -File tools/package-windows.ps1`. Pada PC tanpa MSVC tetapi memiliki toolchain gnullvm, tambahkan `-Toolchain stable-x86_64-pc-windows-gnullvm`.

Tes integrasi database memakai MariaDB sementara dan skema Khanza lokal: `tools/uji-database.ps1 -MariaDb C:\path\bin -Skema C:\path\sik.sql`. Data buatan saja; skema/database rumah sakit tidak dipublikasikan. Workflow GitHub menguji Windows dan Linux serta menghasilkan artefak binary; statusnya baru dapat dinilai setelah workflow benar-benar dijalankan.

## Batas operasional

Koneksi database default tanpa TLS demi kompatibilitas server lama. Gunakan SIMRS_DB_TLS=wajib dan SIMRS_DB_TLS_CA untuk verifikasi sertifikat; otomatis memakai TLS bila tersedia tanpa verifikasi. HTTPS eksternal terpisah dari pengaturan ini. Jurnal dan log memuat pengenal kunjungan: batasi akses dan backup. Tidak ada GUI, Windows Service, task-loket, editor konfigurasi, atau jaminan exactly-once lintas sistem.

Proyek ini bukan produk resmi BPJS Kesehatan/Kementerian Kesehatan. Untuk publikasi source, lihat [NOTICE.md](NOTICE.md) mengenai asal template dan penetapan lisensi.
