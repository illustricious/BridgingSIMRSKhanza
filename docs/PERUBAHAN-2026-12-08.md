# Perubahan 8 Desember 2026 — Rust mandiri: sapuan semua riwayat, pengaman, efisiensi

## Perilaku baru

| Bagian | Sekarang |
|---|---|
| Encounter selesai | Encounter yang di SATUSEHAT sudah `finished` tidak pernah di-PUT, supaya data lama tidak diubah massal. Kunjungan yang di jurnal sudah SELESAI/SUDAH_SELESAI tidak dibaca ulang. |
| Diagnosa (Condition) | Bila ditolak "Code not found: 'X'", dikirim ulang sekali dengan kode induk WHO (R10.49 → R10.4). Jurnal: `kode:X` / `induk:X>Y`. Kesan klinis memakai kode yang diterima. |
| Sapuan semua riwayat | Tiap putaran SATUSEHAT, sesudah backlog selesai: 4 halaman × 250 kunjungan lintas tanggal (cursor `sapuan-cursor.txt`), tahap sama dengan putaran harian: Encounter, klinis inti, katalog 1, radiologi, katalog 2–4. Data ber-ID di Khanza tidak dikirim lagi; yang pernah ditolak tetap dilewati. |
| Radiologi | Order yang kunjungannya belum ber-Encounter dibuatkan Encounter dulu (syarat sama: Sudah Bayar, NIK valid, Location ter-mapping). Sapuan riwayat hanya mengirim study yang ACSN-nya sudah sama dengan order — ACSN di PACS **tidak** diubah untuk data lama. |
| Mapping otomatis | Bisa dimatikan. Mapping radiologi mencatat nilai sebelum/sesudah ke `riwayat-mapping-radiologi.jsonl` dan melaporkan jumlah baris yang benar-benar berubah. Mapping poli mencatat `Aksi` dan `Sebelum`. Nama pemeriksaan yang belum ada di kamus dicatat di log. |
| Database | Satu query dibatasi 300 detik (client dihentikan bila lewat). Kunjungan bertanggal/jam rusak dilewati, tidak menghentikan putaran. |
| Jadwal | 00:00 menyapu 7 hari; 06/09/12/15/18 dan startup hanya hari ini. Data yang lebih lama dikejar sapuan semua riwayat. |
| Efisiensi | Pencarian NIK Patient/Practitioner yang tidak ditemukan diingat selama satu putaran (tidak GET berulang per data). Tabel katalog yang sudah ada tidak dicek ulang tiap tahap. Mapping poli otomatis cukup sekali sehari bila berhasil (`mapping-poli-tanggal.txt`). |
| Koneksi database | Bawaan tetap satu proses `mariadb` per query. Sesi client tetap per thread hanya dengan `SIMRS_DB_SESI=1` (uji coba; di server asli memunculkan galat 1146 palsu). Nama kolom katalog dibaca sekali per resource. Galat SQL tetap dilaporkan per query; kegagalan sesi tidak diulang otomatis karena perintah tulis mungkin sudah dijalankan. |
| Halaman sapuan gagal | Tidak maju; setelah 3 kali gagal berturut-turut dilewati sampai siklus berikutnya. Login gagal/berhenti tidak dihitung. |

## Perintah baru

```sh
sudo systemctl stop simrs-bridging
sudo -u <user-service> /opt/simrs-bridging/bridging ulang NO_RAWAT
sudo systemctl start simrs-bridging
```

`ulang NO_RAWAT` membuka data klinis, Encounter, dan ServiceRequest kunjungan itu yang terakhir berstatus DITOLAK / NIK tidak ditemukan, untuk dicoba pada putaran berikutnya. Tidak mengirim apa pun saat itu. Data yang ditahan karena hasil kirimnya tidak pasti tidak disentuh (pakai `tahan`).

## Variabel lingkungan (`/etc/default/simrs-bridging`)

| Variabel | Bawaan | Arti |
|---|---|---|
| `SIMRS_SAPUAN_SEMUA` | nyala | `0` mematikan sapuan semua riwayat |
| `SIMRS_SAPUAN_MULAI` | kosong (semua) | Batas bawah tanggal daftar, `YYYY-MM-DD` |
| `SIMRS_SAPUAN_HALAMAN` | 4 | Halaman 250 kunjungan per putaran (1–40) |
| `SIMRS_SELESAI_HALAMAN` | 4 | Sama, untuk backlog Encounter selesai |
| `SIMRS_AUTOMAP_POLI` | nyala | `0` mematikan mapping Location poli otomatis (perintah `mapping-poli` tetap ada) |
| `SIMRS_AUTOMAP_RADIOLOGI` | nyala | `0` mematikan mapping LOINC radiologi otomatis |
| `SIMRS_DB_TIMEOUT_DETIK` | 300 | Batas waktu satu query (30–3600) |
| `SIMRS_DB_SESI` | mati | `1` menyalakan sesi client tetap (uji coba). Di server asli sesi memunculkan galat 1146 palsu di semua tahap; bawaan kembali satu proses `mariadb` per query sampai penyebabnya dipastikan. |

## Yang perlu diperhatikan saat pertama dipasang

- Sapuan semua riwayat akan mengirim data lama yang belum pernah terkirim, termasuk Encounter kunjungan lama yang memenuhi syarat. Bila tidak dikehendaki, isi `SIMRS_SAPUAN_MULAI`.
- Satu siklus penuh = jumlah kunjungan ÷ 1.000 putaran (≈6 putaran/hari). Naikkan `SIMRS_SAPUAN_HALAMAN` bila perlu lebih cepat, dengan memperhatikan rate-limit.
- Diagnosa lama yang dulu ditolak dan punya kode induk mendapat satu kesempatan lagi (dua POST per diagnosa pada percobaan itu).
- Belum diuji ke server SATUSEHAT/Orthanc/MariaDB asli; tes otomatis hanya logika lokal.
