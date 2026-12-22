# Perilaku auto-mapping dan batas pemulihan

Tanggal pemeriksaan: 7 Desember 2026. Lingkup: source Rust lokal pada saat pemeriksaan, beserta pembanding endpoint PHP Khanza `api-bpjsfktl/index.php`. Pemeriksaan statis; tidak menjalankan pengiriman, mengubah database produksi, atau melakukan rollback.

## Temuan utama

Auto-mapping yang ditemukan ada dua: lokasi poli SATUSEHAT dan kode pemeriksaan radiologi SATUSEHAT. Keduanya menulis tabel `satu_sehat_*`, bukan tabel mapping dokter/poli BPJS atau jadwal praktik.

Dugaan sebelumnya bahwa auto-mapping ini mengubah kode dokter/jadwal Mobile JKN perlu dikoreksi: tidak ditemukan jalur tersebut pada source yang diperiksa. Ini belum membuktikan seluruh bridging bebas masalah; gangguan modul antrean, endpoint pendaftaran, konfigurasi, database bersama, atau perbedaan executable server tetap memerlukan log dan pemeriksaan server.

Source lokal mempunyai perubahan yang belum di-commit. HEAD saat pemeriksaan adalah `756de8fa85c57a8ec58cb865e08c5d62bc00a9ff`; HEAD saja bukan identitas seluruh source yang diperiksa. Output upgrade yang diberikan pengguna mencantumkan SHA-256 executable `27623bc2dbe336db8532355a4e6d60d00fee57c23516b52e9e3d754fedb1eb9c`. Belum dilakukan pencocokan executable server dengan hasil build source lokal.

## 1. Data yang disentuh

| Komponen | Input | Perilaku penyimpanan |
| --- | --- | --- |
| Mapping lokasi poli | `poliklinik`, mapping SATUSEHAT, API Location/Organization, alias opsional | Mengisi `satu_sehat_mapping_lokasi_ralan` jika ID lokasi kosong |
| Mapping radiologi | Order radiologi dalam rentang tanggal, nama pemeriksaan, kamus TSV | Mengisi kode, system dan display di `satu_sehat_mapping_radiologi` sesuai syarat |
| Mapping poli BPJS | `maping_poli_bpjs` | Dibaca modul antrean; tidak diubah auto-mapping ini |
| Mapping dokter BPJS | `maping_dokter_dpjpvclaim` | Dibaca modul antrean; tidak diubah auto-mapping ini |
| Jadwal dokter | `jadwal` | Dibaca modul antrean; tidak disinkronkan/diubah auto-mapping ini |

Modul antrean sendiri tetap mempunyai penulisan: status kirim booking/pembatalan dan pencatatan task ID. Jadi seluruh program bukan aplikasi baca saja, meskipun mapping BPJS tidak diubahnya.

## 2. Auto-mapping lokasi poli SATUSEHAT

### Kapan berjalan

Tahap ini berjalan di awal setiap putaran SATUSEHAT sebelum Encounter, dengan `save=true`. Tidak memerlukan perintah manual `--simpan` saat dipanggil oleh service.

Service menjalankan SATUSEHAT saat startup, kemudian pukul 00:00, 06:00, 09:00, 12:00, 15:00 dan 18:00 WIB; kegagalan dapat dijadwalkan ulang 5–30 menit. Query mapping memindai semua poli dengan ID lokasi kosong, tidak dibatasi tanggal kunjungan pada putaran itu.

### Cara mencocokkan

1. Ambil poli tanpa mapping atau dengan `id_lokasi_satusehat` kosong setelah `TRIM`.
2. Tentukan identifier. Default: `kd_poli`. File opsional `poli-location.json` pada folder data dapat mengganti identifier per poli.
3. Cari Location SATUSEHAT dengan pasangan identifier system `http://sys-ids.kemkes.go.id/location/{organisasi-RS}` dan value yang dipilih. Tidak mencocokkan kemiripan nama poli.
4. Hasil harus berupa Bundle dengan tepat satu entry, tanpa halaman lanjutan, dan tanpa total lebih dari satu. Hasil kosong/ganda/tidak lengkap dilewati.
5. Resource harus Location aktif dengan ID dan identifier yang valid. Detail `/Location/{id}` dibaca ulang dan harus cocok.
6. `managingOrganization` diverifikasi lewat resource Organization aktif dan rantai `partOf`, maksimal 10 langkah dengan deteksi siklus, sampai organisasi RS. Organisasi lama yang sudah terisi harus sama dengan kandidat.
7. `satu_sehat_mapping_departemen` harus mempunyai tepat satu baris dengan ID organisasi pengelola itu. Program tidak membuat departemen baru.
8. Bila semua syarat terpenuhi, mapping dapat disimpan. Program tidak membuat atau mengubah resource Location/Organization remote; pencarian mapping memakai GET, dengan autentikasi API sebagaimana diperlukan.

### Apa yang ditulis

Untuk baris baru, program mencoba `INSERT IGNORE` dengan `kd_poli`, `id_organisasi_satusehat`, `id_lokasi_satusehat`; longitude, latitude dan `altittude` diisi string kosong. Untuk baris lama, UPDATE hanya mengisi ID organisasi/lokasi jika lokasi masih kosong dan organisasi kosong atau sama. Koordinat baris lama tidak diubah.

Mapping lokasi yang sudah terisi tidak diganti. Setelah penulisan, program membaca ulang ID lokasi dan memeriksa kecocokannya.

Pada pemeriksaan ulang, source lokal sudah memakai `TRIM` pada SELECT dan kondisi UPDATE untuk ID lokasi. INSERT dan UPDATE tidak dibungkus transaksi eksplisit di fungsi ini. Kegagalan setelah beberapa poli tersimpan tidak membatalkan poli sebelumnya. Kesetaraan source lokal dengan executable server belum diverifikasi.

### Bukti perubahan

Setelah ID lokasi terbaca sesuai, program menambahkan satu baris ke `riwayat-mapping-poli.jsonl` dalam folder data. Field: `Time` (UTC), `Poli`, `Location`, `Organization`, `Status=TERVERIFIKASI`.

Jurnal ini tidak menyimpan nilai sebelum perubahan, tidak membedakan INSERT dengan UPDATE, dan bukan backup database. Database ditulis sebelum jurnal; kegagalan penulisan jurnal bisa meninggalkan perubahan database tanpa baris audit. Kecocokan hasil baca juga tidak membuktikan proses ini satu-satunya penulis bila ada aplikasi lain yang mengubah data bersamaan.

## 3. Auto-mapping radiologi SATUSEHAT

Tahap radiologi menjalankannya setelah membaca order dalam rentang putaran dan sebelum memproses ServiceRequest. Pada source ini tahap dilewati jika Orthanc belum dikonfigurasi.

Kamus dipilih dari `kamus-mapping-radiologi.tsv` dalam folder data; jika file tidak ada, dipakai kamus bawaan executable di `resources/kamus-mapping-radiologi.tsv`.

Aturan pencocokan:

- Nama dinormalisasi menjadi huruf besar, spasi berulang diringkas. Cocok berdasarkan nama normalisasi yang sama, bukan pencarian fuzzy atau tebakan AI.
- Baris kamus harus mempunyai nama, kode LOINC dengan format/check digit valid, dan display tidak kosong sepanjang maksimal 80 byte. Validasi format tidak membuktikan kesesuaian klinis; isi kamus tetap perlu ditinjau pihak yang kompeten.
- Satu nama dengan lebih dari satu kode berbeda dianggap konflik dan dibuang dari kandidat. Jika kodenya sama dengan display berbeda, entri terakhir pada kamus berlaku.
- Kandidat hanya order yang belum mempunyai ID ServiceRequest dan kode mapping masih kosong menurut nilai yang dibaca.
- Baris baru diisi dengan kode, `http://loinc.org`, display, dan field sampel kosong.
- Pada baris lama, kode yang sudah terisi dipertahankan. Pengisian hanya untuk kode kosong dan system kosong atau `http://loinc.org`; field sampel lama dipertahankan.
- Mapping tersimpan per `kd_jenis_prw`, sehingga dapat digunakan kunjungan lain dengan kode tindakan yang sama. Bukan mapping khusus satu pasien.

Log `Mapping radiologi: N kandidat dicocokkan` menghitung kandidat SQL, bukan jumlah baris yang pasti berubah. Setelah itu order dibaca ulang. Tidak ditemukan jurnal before/after khusus perubahan mapping radiologi; jurnal ServiceRequest/upload mencatat proses pengiriman, bukan backup mapping.

## 4. Hubungan dengan Mobile JKN

Modul Rust antrean membaca booking yang sudah ada, mengirim `/antrean/add`, pembatalan, task waktu dan antrean farmasi. Untuk booking Mobile JKN, kode poli/dokter/jam dibaca dari `referensi_mobilejkn_bpjs`. Untuk kunjungan tanpa booking tersebut, mapping BPJS dan jam dibaca dari `maping_poli_bpjs`, `maping_dokter_dpjpvclaim`, dan `jadwal`.

Tidak ditemukan server HTTP penerima pendaftaran Mobile JKN pada source Rust ini. Source PHP Khanza menyediakan jalur pendaftaran pada `api-bpjsfktl/index.php`. Di sana pencarian poli menggabungkan kode poli BPJS, dokter hasil mapping, hari, serta jam mulai dan selesai. Artinya pesan `Poli tidak ditemukan` pada implementasi ini juga dapat muncul saat kombinasi jadwal/dokter tidak cocok, meskipun mapping poli ada. Kuota yang kosong/nol menghasilkan `Pendaftaran ke Poli ini tidak tersedia`.

Ini bukti perilaku source pembanding, bukan konfirmasi bahwa server RS memakai endpoint/versi PHP tersebut. Jika semua dokter gagal, cocokkan waktu kejadian dan respons endpoint pendaftaran; jangan menyimpulkan lokasi SATUSEHAT menjadi penyebab dari istilah "mapping" saja. Rust tidak menyediakan sinkronisasi otomatis jadwal dokter dari/ke BPJS pada implementasi yang diperiksa.

## 5. Bisa direvert?

| Tindakan | Hasil dan batas |
| --- | --- |
| Rollback executable/service | Dapat memakai skrip rollback installer; mengembalikan drop-in/wrapper sebelumnya, bukan isi tabel MariaDB |
| Mengembalikan mapping database | Dapat dipulihkan secara terarah dari snapshot sebelum perubahan, setelah membandingkan baris dan perubahan lain sejak snapshot |
| Hanya mempunyai jurnal mapping poli | Membantu memilih kandidat; tidak cukup untuk pemulihan persis karena nilai lama dan jenis penulisan tidak disimpan |
| Tanpa backup mapping radiologi | Tidak tersedia pemulihan persis otomatis; perlu bukti tambahan seperti audit/binlog yang tersedia atau snapshot independen |
| Menghapus jurnal lokal | Tidak membatalkan SQL dan menghilangkan bukti; bukan metode revert |
| Menghapus mapping yang sudah dipakai kiriman | Tidak membatalkan resource remote atau referensi pada kiriman yang sudah diterima |

Tidak ada perintah `unmap`, `revert-mapping`, maupun sakelar khusus auto-mapping di CLI saat ini. Jika mapping dikosongkan lalu SATUSEHAT dijalankan lagi, kandidat yang masih lolos syarat dapat terisi kembali.

Rollback installer yang dicetak pada upgrade pengguna:

```sh
# Referensi pemulihan service; jangan dijalankan hanya untuk menghapus mapping.
sudo sh /var/backups/simrs-bridging/20261203-085639-1261541/rollback.sh
```

Installer menyimpan XML, informasi unit/wrapper/drop-in dan salinan folder data `data-before`. Ia tidak membuat dump tabel MariaDB. Rollback mempertahankan jurnal aktif dan tidak menyalin `data-before` ke data aktif. Snapshot folder data bukan snapshot database.

### Urutan pemulihan mapping yang dapat dipertanggungjawabkan

1. Simpan snapshot keadaan sekarang beserta jurnal. Identifikasi executable, database, waktu dan baris yang benar-benar berubah.
2. Hentikan sementara penulis terkait, termasuk pengirim SATUSEHAT lain. Perubahan status modul Rust berlaku setelah restart; menonaktifkan SATUSEHAT juga menghentikan kiriman klinis/radiologi, bukan hanya mapping.
3. Bandingkan snapshot sebelum dan sesudah. Bedakan baris baru dengan baris lama yang tadinya kosong; periksa ketergantungan dan perubahan operator lain.
4. Susun pemulihan per primary key dengan pemeriksaan nilai saat ini, bukan penghapusan seluruh tabel. Terapkan transaksi bila engine mendukung. Simpan audit tindakan pemulihan.
5. Periksa kiriman remote yang sudah memakai mapping; pemulihan lokal tidak otomatis mengoreksi kiriman lama.
6. Sebelum menyalakan ulang, tentukan cara mencegah pengisian kembali jika memang dikehendaki: perbaikan identifier/kamus, versi aplikasi yang perilakunya sudah diverifikasi, atau perubahan kode untuk sakelar khusus. Rollback executable tidak menjamin fitur mapping hilang jika versi sebelumnya juga memilikinya.

Dokumen ini tidak menyertakan SQL DELETE/UPDATE pemulihan massal karena nilai sebelum perubahan belum tersedia.

## 6. Pemeriksaan tanpa mengubah mapping

Jalankan SELECT berikut melalui klien database yang sudah digunakan RS. Hasil tidak memerlukan data pasien.

```sql
SELECT kd_poli, id_organisasi_satusehat, id_lokasi_satusehat
FROM satu_sehat_mapping_lokasi_ralan ORDER BY kd_poli;

SELECT kd_jenis_prw, code, `system`, display
FROM satu_sehat_mapping_radiologi ORDER BY kd_jenis_prw;

SELECT j.kd_dokter, d.kd_dokter_bpjs, j.kd_poli, p.kd_poli_bpjs,
       j.hari_kerja, j.jam_mulai, j.jam_selesai, j.kuota
FROM jadwal j
LEFT JOIN maping_dokter_dpjpvclaim d ON d.kd_dokter=j.kd_dokter
LEFT JOIN maping_poli_bpjs p ON p.kd_poli_rs=j.kd_poli
ORDER BY j.hari_kerja, j.kd_poli, j.kd_dokter, j.jam_mulai;
```

Log service dan jurnal mapping poli, sesuai folder yang ditampilkan pada upgrade:

```sh
sudo journalctl -u simrs-bridging --since '2026-12-03 08:50:00 Asia/Jakarta' --no-pager -o cat
sudo tail -n 50 /var/lib/simrs-bridging-baru/riwayat-mapping-poli.jsonl
```

File jurnal yang tidak ada tidak membuktikan tidak pernah ada perubahan, mengingat urutan tulis database lalu jurnal. Log Rust saja juga belum cukup memeriksa permintaan yang ditolak endpoint PHP sebelum booking tercatat.

Preview terarah tersedia dengan `sudo simrs-bridging mapping-poli` tanpa `--simpan`. Perintah memegang lock folder data dan lock pengirim SATUSEHAT; service/pengirim yang memakai lock sama harus berhenti dahulu. Ia melakukan SELECT/GET untuk mapping dan autentikasi API jika diperlukan, sehingga bukan pemeriksaan offline. `sekali --modul satusehat` benar-benar mengirim; `--simulasi` untuk SATUSEHAT ditolak CLI.

## 7. Rujukan implementasi

Nomor baris berlaku saat pemeriksaan; dapat bergeser bila source berubah.

| Bukti | Lokasi source |
| --- | --- |
| Kandidat, validasi, SQL dan audit mapping poli | `src/location_mapping.rs:84` (fungsi `run`), SQL tulis sekitar 194, jurnal sekitar 221 |
| Pemanggilan otomatis dengan simpan aktif | `src/satusehat.rs:844` |
| Preview/manual mapping dan lock | `src/main.rs:312` |
| Normalisasi, kamus dan SQL radiologi | `src/radiology.rs:212` (normalisasi), `249` (kamus), `257` (apply_mapping), `1402` (pemanggilan) |
| Mapping BPJS/jadwal dibaca antrean | `src/antrean.rs:192` |
| Penulisan status booking, batal, task | `src/antrean.rs:449`, `571`, `598` |
| Jadwal putaran dan retry | `src/schedule.rs:15`, `50` |
| Sakelar modul dibaca saat startup | `src/main.rs:344`, `src/modules.rs:51` (fungsi `set`) |
| Backup dan rollback installer | `deploy/ganti-service-linux.sh:99` dan bagian `backup-jurnal` |
| Pencocokan pendaftaran PHP pembanding | `../../../simrs-khanza/api-bpjsfktl/index.php:427`–`453` dari root project Rust (path relatif source) |

Perubahan pada pekerjaan dokumentasi ini hanya menambahkan penjelasan dan tautan README. Tidak ada perubahan perilaku program atau tindakan pada server produksi.
