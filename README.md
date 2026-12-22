# SIMRS Bridging

Service Rust untuk SATUSEHAT, Mobile JKN dan Aplicare. GUI .NET tersedia terpisah. Program mengirim data sungguhan; hentikan pengirim lain pada modul yang sama sebelum mulai.

## Linux

Ekstrak paket, letakkan `database.xml` di samping `pasang-rust.sh`, lalu jalankan:

```sh
sudo sh pasang-rust.sh
sudo journalctl -u simrs-bridging -f -o cat
```

Installer membutuhkan systemd, sudo dan klien `mariadb`; ia memeriksa XML serta `SELECT 1` sebagai akun service, lalu langsung meng-*enable* dan menyalakan service (ikut nyala saat server boot) dan memastikan service aktif. Untuk mengatur modul dulu sebelum mengirim: `sudo SIMRS_PASANG_SAJA=1 sh pasang-rust.sh`, `sudo simrs-bridging modul ...`, lalu `sudo systemctl enable --now simrs-bridging`. Pemasangan pertama membuat `/etc/default/simrs-bridging` berisi bawaan aman (`SIMRS_DB_SESI=0`); berkas itu tidak ditimpa saat update. XML disalin ke `/etc/simrs-bridging/database.xml`. Pada pembaruan tanpa argumen, konfigurasi terpasang dipertahankan; untuk menggantinya berikan path XML sebagai argumen. Jika service lama sedang berjalan, hentikan sebelum memasang.

Data dan jurnal baru berada di `/var/lib/simrs-bridging-baru`; jangan hapus jurnal setelah service mulai mengirim, karena diperlukan untuk menghindari pengiriman ulang pada hasil yang tidak pasti. Untuk menonaktifkan warna pada service, tambahkan `NO_COLOR=1` ke `/etc/default/simrs-bridging` dan restart service. Mode DICOM bawaan adalah direct; atur `SIMRS_DICOM_SEND_MODE=router` di file yang sama untuk router.

## Windows

Letakkan `database.xml` di samping `BridgingSIMRSKhanza.exe`. Pasang klien MariaDB atau simpan `mariadb.exe` dan dependensinya di folder EXE. Tanpa argumen aplikasi menjalankan modul yang aktif. Folder data baru: `%USERPROFILE%\.config\SimrsBridging`. `--config`, `SIMRS_KHANZA_XML`, dan `SIMRS_BRIDGING_DATA` dapat mengubah lokasi.

## Jadwal WIB

SATUSEHAT memproses hari ini saat mulai dan pada 06:00, 09:00, 12:00, 15:00, 18:00, serta tujuh hari pada 00:00. Data yang lebih lama dikejar sapuan semua riwayat bertahap tiap putaran (lihat docs/PERUBAHAN-2026-12-08.md). Antrean berjalan tiap 5 menit dan Aplicare tiap 15 menit setelah sukses. Putaran gagal dicoba ulang.

Perintah `tahan daftar`, `tahan isi`, dan `tahan lepas` menangani hasil kiriman yang tidak pasti; periksa hasil di SATUSEHAT sebelum melepas penahanan. Jangan menjalankan pengirim lain bersamaan.

Rust belum diuji end-to-end terhadap server produksi. Lihat `docs/AUDIT.md` untuk batas pengujian.

## Backlog selesai dan mapping poli (2 Desember 2026)

Service kini juga memindai backlog selesai lintas tanggal, maksimal 1.000 kunjungan per putaran dengan cursor persisten. Jadwal WIB tetap sama. Mapping poli yang kosong dapat diisi otomatis dari Location aktif yang identifier dan organisasinya sudah terverifikasi; resource Location baru tidak dibuat otomatis.

Perintah baru: `mapping-poli` (preview), `mapping-poli --simpan`, `selesai backlog` (mengirim), dan `selesai ulang NO_RAWAT` (membuka retry penolakan tertentu). Petunjuk, batas fitur dan format poli-location.json ada di [panduan fitur](docs/FITUR-2026-12-02.md). Source dan EXE baru belum diuji terhadap database/API produksi.

Perilaku penulisan lokasi poli/radiologi, perbedaannya dengan mapping BPJS, bukti audit dan batas rollback dijelaskan dalam [dokumentasi auto-mapping](docs/PERILAKU-AUTO-MAPPING-2026-12-07.md). Rollback service tidak mengembalikan tabel MariaDB.
