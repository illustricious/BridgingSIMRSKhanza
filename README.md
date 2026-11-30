# SIMRS Bridging

Service Rust untuk SATUSEHAT, Mobile JKN dan Aplicare. GUI .NET tersedia terpisah. Program mengirim data sungguhan; hentikan pengirim lain pada modul yang sama sebelum mulai.

## Linux

Ekstrak paket, letakkan `database.xml` di samping `pasang-rust.sh`, lalu jalankan:

```sh
sudo sh pasang-rust.sh
sudo simrs-bridging modul
sudo systemctl enable --now simrs-bridging
sudo journalctl -u simrs-bridging -f -o cat
```

Installer membutuhkan systemd, sudo dan klien `mariadb`; ia memeriksa XML serta `SELECT 1` sebagai akun service. Pemasangan pertama tidak menyalakan service. XML disalin ke `/etc/simrs-bridging/database.xml`. Pada pembaruan tanpa argumen, konfigurasi terpasang dipertahankan; untuk menggantinya berikan path XML sebagai argumen. Jika service lama sedang berjalan, hentikan sebelum memasang.

Data dan jurnal baru berada di `/var/lib/simrs-bridging-baru`; jangan hapus jurnal setelah service mulai mengirim, karena diperlukan untuk menghindari pengiriman ulang pada hasil yang tidak pasti. Untuk menonaktifkan warna pada service, tambahkan `NO_COLOR=1` ke `/etc/default/simrs-bridging` dan restart service. Mode DICOM bawaan adalah direct; atur `SIMRS_DICOM_SEND_MODE=router` di file yang sama untuk router.

## Windows

Letakkan `database.xml` di samping `BridgingSIMRSKhanza.exe`. Pasang klien MariaDB atau simpan `mariadb.exe` dan dependensinya di folder EXE. Tanpa argumen aplikasi menjalankan modul yang aktif. Folder data baru: `%USERPROFILE%\.config\SimrsBridging`. `--config`, `SIMRS_KHANZA_XML`, dan `SIMRS_BRIDGING_DATA` dapat mengubah lokasi.

## Jadwal WIB

SATUSEHAT memproses hari ini saat mulai, dua hari pada 06:00, 09:00, 12:00, 15:00, 18:00, dan tujuh hari pada 00:00. Antrean berjalan tiap 5 menit dan Aplicare tiap 15 menit setelah sukses. Putaran gagal dicoba ulang.

Perintah `tahan daftar`, `tahan isi`, dan `tahan lepas` menangani hasil kiriman yang tidak pasti; periksa hasil di SATUSEHAT sebelum melepas penahanan. Jangan menjalankan pengirim lain bersamaan.

Rust belum diuji end-to-end terhadap server produksi. Lihat `docs/AUDIT.md` untuk batas pengujian.
