# Audit fungsional bridging Rust dibanding GUI C# — 2 Desember 2026

## Kesimpulan dan batas bukti

Ada penghalang nyata di source yang dapat menjelaskan Encounter selesai dan sebagian radiologi tidak terkirim otomatis. Penyebab per pasien belum bisa dipastikan tanpa log HTTP, jurnal service yang benar dan pemeriksaan database. Audit ini tidak mengirim resource, tidak mengubah mapping/database/PACS dan tidak mengubah source aplikasi.

Target Rust: working tree `Bridging/rust/bridging-rust`, HEAD `756de8f`, branch main. Ada 37 file berubah/dihapus belum di-commit (2.542 penghapusan baris) sebelum audit. Pembanding C#: `Bridging/csharp/src/SimrsGramedika.Radiologi`. Source di disk belum tentu sama dengan executable yang sedang dipakai. Nomor baris di bawah merujuk source lokal saat audit.

Cakupan: pemilihan kunjungan, Encounter/Condition/Encounter selesai, katalog klinis, Location poli, ServiceRequest/radiologi/DICOM, retry/jurnal, keamanan operasional dan kesenjangan pengujian. Ini audit source terarah lintas alur SATUSEHAT, bukan bukti seluruh integrasi BPJS/FHIR benar, bukan pentest server atau pemeriksaan CVE dependency terkini. Tidak ada jumlah backlog pasien yang diklaim karena database operasional tidak diquery.

## Perbedaan yang terverifikasi

| Aspek | Rust sekarang | GUI C# |
|---|---|---|
| Kandidat selesai | Sudah Bayar, ID Encounter ada, minimal satu Condition tersimpan, ranap sudah pulang | Syarat inti sama: EncounterFinish.Evaluate |
| Rentang otomatis | Startup hari ini; slot siang 2 hari; tengah malam 7 hari, berdasarkan tanggal registrasi | Bisa memilih rentang tanggal; ReadVisitsAsync juga berdasarkan tanggal registrasi. C# juga tidak otomatis menyelesaikan semua ranap lama |
| Urutan | Encounter → core klinis → katalog tahap 1–4 → selesai → radiologi | Encounter → klinis tahap 1 → radiologi → tahap 2–4 → selesai |
| Retry penolakan selesai | Ditolak + fingerprint sama dilewati, belum ada override khusus selesai | Pengiriman pasien terpilih memakai RetryRejected=true; tidak semua tombol GUI otomatis me-retry penolakan |
| Rincian error selesai | Body PUT dibuang; Issue hampir selalu kosong | SatuSehatClient.WriteAsync menampilkan diagnostics/details/expression ke callback Rejected |
| Mapping poli SATUSEHAT | Hanya membaca tabel mapping lokal | Juga hanya membaca tabel lokal; AutoMapping.cs khusus LOINC radiologi |
| Pilih gambar ambigu | Dilewati; sebagian tanpa alasan per study | Daftar/manual, penjelasan pasangan, opsi kirim pilihan |
| Banyak ServiceRequest untuk ACSN sama | Gagal jika beberapa ID ditemukan pada halaman pertama | Pencarian radiologi memilih terbaru melalui _sort=-_lastUpdated&_count=1; lebih toleran, tetapi bukan bukti data gandanya aman |
| Folder jurnal Windows | ~/.config/SimrsBridging | ApplicationData/SimrsGramedikaRadiologi (biasanya %APPDATA%) |
| Koneksi SQL | Client mariadb eksternal, tidak ada deadline query keseluruhan | MySqlConnector; query terkait memakai timeout 60 detik |

## Temuan prioritas

### F01 — Tinggi: ranap lama dan data yang dilengkapi belakangan keluar dari jendela otomatis

Bukti: Rust src/satusehat.rs:482 menyaring rp.tgl_registrasi BETWEEN; src/schedule.rs:17–19 hanya 1/2/7 hari. `clinical_finish::read` hanya menerima daftar kunjungan tersebut.

Contoh: pasien daftar 20 November, pulang dan bayar 2 Desember. Slot 7 hari pada 2 Desember dimulai 26 November: pasien tidak dibaca, walaupun sudah siap finished. Hal sama berlaku pada diagnosa, hasil lab, resep atau mapping yang dilengkapi setelah kunjungan keluar dari jendela. Radiologi memiliki window tanggal permintaan dan StudyDate tersendiri, sehingga tidak seluruhnya identik dengan kunjungan.

Perbaikan: backlog persisten berbasis status pending dan peristiwa perubahan/pulang/bayar, jangan hanya tanggal daftar. Batasi batch, bukan umur data. GUI dapat berhasil ketika operator memilih rentang lebih luas; ini hipotesis penyebab kejadian, bukan kepastian tanpa log.

### F02 — Tinggi: kegagalan tahap awal memblokir selesai dan radiologi

Bukti: src/satusehat.rs:781–791 menggunakan `?` berurutan. Core/katalog/selesai yang mengembalikan Err membuat tahap berikutnya tidak dijalankan. Seluruh putaran SATUSEHAT satu thread; kemandirian thread di scheduler hanya antar SATUSEHAT, Antrean dan Aplicare.

C# juga berhenti pada beberapa kegagalan tahap klinis, tetapi radiologi diletakkan lebih awal dan grup dapat dimatikan. Jangan menyimpulkan C# kebal terhadap blokir ini.

Perbaikan: isolasi job selesai dan radiologi dari resource lain yang tidak menjadi dependensinya, tetap hentikan bersama saat autentikasi gagal. Catat status tiap tahap dan alasan yang belum tercapai.

### F03 — Tinggi: urutan Rust membuat dependensi hasil radiologi terlambat satu putaran atau lebih

Bukti: Rust katalog 1–4 sebelum radiology::run; C# Bridge.cs: tahap radiologi sebelum katalog 2–4. Resource `spesimen-radiologi-1/2` pada resources/satusehat-resource.json tahap 2 membutuhkan id_servicerequest; bacaan radiologi tahap 3 menunggu id_specimen.

Jika ServiceRequest baru dibuat di akhir putaran Rust, spesimen/hasil sudah terlewati sebelumnya. Pada putaran berikutnya mungkin berhasil, tetapi jika kunjungan sudah keluar dari window F01 bisa tertunda tanpa batas. Bukan berarti semua gambar DICOM memerlukan Specimen: itu dependensi jalur spesimen/bacaan/laporan.

### F04 — Tinggi: penolakan selesai bisa terkunci tanpa alasan yang dapat ditindaklanjuti

Bukti: src/clinical_finish.rs:291–292 menolak retry DITOLAK dengan fingerprint sama; :335 memakai `(http, _)`, membuang OperationOutcome. Fingerprint :162 hanya ID Encounter, waktu selesai dan daftar ID Condition, tidak menyertakan display, rank atau payload remote.

Koreksi display/rank atau perbaikan resource remote belum tentu membuka retry. GET Encounter 404 juga dicatat DITOLAK dan dapat tidak dicek lagi saat data remote kemudian tersedia. C# juga punya suppression, tetapi Runner.cs mengaktifkan RetryRejected untuk pasien pilihan; Rust belum punya perintah setara untuk selesai. `tahan lepas` bukan override DITOLAK selesai.

Perbaikan: simpan error tersanitasi beserta expression, fingerprint payload relevan yang deterministik, dan retry eksplisit per kunjungan setelah verifikasi. Jangan menghapus semua jurnal sebagai jalan pintas.

### F05 — Sedang: kandidat tidak memenuhi syarat hilang dari statistik selesai

Bukti: src/clinical_finish.rs:61 membuang belum bayar/ID kosong, :137 membuang diagnosis.is_empty. Counter waiting baru bertambah untuk ranap belum pulang. “0 diperbarui, 0 menunggu” tidak berarti tidak ada backlog.

Kedua implementasi memerlukan diagnosa yang sudah mempunyai id_condition, bukan sekadar diagnosa di diagnosa_pasien. C# Board/Evaluate menampilkan alasan menunggu lebih jelas. Minimal satu Condition cukup pada keduanya; tidak memastikan semua diagnosa sudah terkirim.

### F06 — Sedang: status selesai lokal permanen walaupun referensi berubah

Bukti: clinical_finish.rs:291 status SELESAI/SUDAH_SELESAI selalu dilewati tanpa membandingkan fingerprint. C# EncounterFinish.Evaluate juga sama. ID Encounter diganti/koreksi diagnosa setelah selesai tidak otomatis diperbarui.

Perbaikan: pisahkan “pernah finished” dari “payload terakhir telah disinkronkan”, cocokkan ID/version dan delta diagnosa yang relevan.

### F07 — Tinggi: auto-mapping poli belum ada; satu mapping kosong memutus rantai Encounter

Bukti: src/satusehat.rs:481 join satu_sehat_mapping_lokasi_ralan; send_encounters melewati id_lokasi kosong. C# SatuSehatEncounter.cs membaca tabel yang sama, AutoMapping.cs hanya radiologi. Mapping BPJS poli adalah kamus berbeda, tidak sama dengan Location SATUSEHAT.

Tidak boleh memakai sembarang Location atau nama mirip. Mapping harus mengacu tempat pelayanan yang benar pada organisasi yang benar. Untuk ranap, source ini juga tetap memakai mapping lokasi ralan dari poli registrasi, bukan resolver lokasi kamar/bangsal ranap. Ini kesenjangan semantik bersama dengan C#, bukan bukti server pasti menolak.

### F08 — Sedang: auto-mapping radiologi tidak memperbaiki baris yang sudah ada tetapi kosong

Bukti: src/radiology.rs:303 INSERT IGNORE. Jika primary key kd_jenis_prw sudah ada dengan code kosong, insert tidak mengganti apa pun; program masih mencetak jumlah rows.len sebagai “ditambahkan”. C# MySqlStore mendeteksi DuplicateKey dan memberi pesan DOBEL.

Perbaikan: klasifikasikan absent/empty/valid/conflict. Update hanya baris kosong terverifikasi, laporkan jumlah affected rows yang sebenarnya, audit perubahan. Mapping terisi yang salah tetap perlu verifikasi.

### F09 — Tinggi: mapping LOINC otomatis bukan mapping sampel

Bukti: apply_mapping memasukkan sampel_code/sampel_system/sampel_display kosong. Katalog spesimen radiologi meminta sampel_code dan sampel_system; bacaan/laporan menunggu spesimen. Gambar dapat berhasil tetapi jalur spesimen/hasil tidak maju. Hal pengosongan sampel juga ada pada C# AutoMapping.

Ini tidak membenarkan mengarang kode sampel untuk radiografi. Verifikasi kebutuhan profil/use case setiap pemeriksaan, atau ubah jalur pelaporan sesuai profil yang tepat setelah dikonfirmasi.

### F10 — Sedang: order dan study bisa tidak bertemu karena window/identitas

Bukti: radiology.rs:148 membaca order from-3 sampai to; Orthanc::find sekitar :532 mencari StudyDate hanya from sampai to dan PatientID sama persis dengan no_rm.

Study di luar tanggal, PatientID tanpa nol depan/spasi berbeda, study belum stabil (jeda 3 menit), ACSN lebih dari 16 karakter, lebih dari satu order/study belum berpasangan: tidak otomatis dikirim. Sebagian ini pengaman yang memang perlu dipertahankan. GUI memberi alat pemilihan/penjelasan; Rust tidak mempunyai padanan lengkap.

Perbaikan: laporkan seluruh unmatched dengan reason code; normalisasi identitas hanya melalui aturan unik yang disahkan. Jangan fuzzy-match pasien, jangan otomatis memilih salah satu dari dua study.

### F11 — Tinggi: ada state radiologi yang dilewati tetapi tidak terlihat di tahan daftar

Bukti: daftar pengecualian pasangan radiology.rs:1386 berbeda dari pengecualian queue :1434 dan image_held sekitar :941. Contoh IMAGINGSTUDY_ADA dilewati queue tetapi tidak termasuk image_held; SERVICEREQUEST_TIDAK_ADA menghalangi auto-pair saat perlu rename tetapi bukan state yang dapat dilepas lewat tahan.

State seperti IMAGINGSTUDY_ADA perlu dinilai relevansinya pada jurnal lama/migrasi. Keberadaan ImagingStudy saja tidak membuktikan semua instance sudah terunggah. Perbaikan: satu state machine dan antrean rekonsiliasi bersama, jelaskan semua state yang memblokir.

### F12 — Tinggi: lookup ServiceRequest ganda dapat membuat Rust gagal sementara GUI terlihat berhasil

Bukti: Api::lookup satusehat.rs:308 menolak lebih dari satu ID; read_service_request memakai lookup tersebut. C# DirectSatuSehat.FindServiceRequestAsync memilih terbaru. Jangan memperbaiki dengan sekadar memilih ID pertama: periksa subject, Encounter, organisasi, status, ACSN dan instance yang terkait.

Catatan positif: source Rust saat ini sudah tidak meng-cache hasil lookup kosong. Dugaan bug negative cache versi lama TIDAK berlaku pada source ini.

### F13 — Tinggi: pemulihan ServiceRequest terpisah dari jurnal klinis generik

Bukti: radiology.rs:322 load_service_states mengabaikan MULAI; :1146 TERKIRIM_GAGAL_SIMPAN menyimpan issue database tetapi tidak mempertahankan ID pada outcome baru. Request exception dicatat GAGAL_KONEKSI meski POST mungkin sudah mencapai server. Putaran berikutnya mencoba lookup ACSN, namun itu bukan jaminan exactly-once saat indeks pencarian terlambat. hold.rs hanya menjangkau jurnal klinis generik dan jurnal gambar, bukan jurnal ServiceRequest/Encounter selesai.

Perbaikan: gunakan delivery journal yang konsisten untuk POST ServiceRequest, tahan hasil ambigu, simpan ID hasil POST sebelum operasi SQL dan sediakan rekonsiliasi yang dapat ditindaklanjuti.

### F14 — Tinggi: batas pembuktian identitas saat memasangkan resource remote

Bukti: send_direct membaca ServiceRequest lewat identifier ACSN lalu imaging_payload mengambil subject/encounter resource tersebut. Tidak ada perbandingan eksplisit subject remote dengan hasil lookup NIK pasien order lokal pada jalur ini. Match PatientID lokal saja tidak memvalidasi isi ServiceRequest remote.

Jika identifier remote salah terasosiasi, gambar berisiko dirujukkan ke resource pasien/Encounter yang salah. Ini risiko integritas dari source, belum direproduksi pada data RS. C# juga membangun payload dari referensi ServiceRequest. Tambahkan pemeriksaan lintas identitas dan hentikan pasangan yang tidak konsisten.

### F15 — Tinggi: perubahan ACSN menghapus sumber PACS

Bukti: radiology.rs Orthanc::modify_accession memakai KeepSource=false. Modifikasi menghasilkan study/UID baru dan sumber dapat dihapus sebelum seluruh pengiriman selesai. Jika lanjutannya gagal atau hasil rename tidak pasti, recovery perlu mengetahui study baru. Rust sudah melakukan sebagian preflight sebelum rename (lebih baik daripada urutan C# DirectSatuSehat yang memodifikasi lebih awal).

Perbaikan: kebijakan backup/preservasi sumber, jurnal old/new study+UID, validasi seluruh pasangan, serta recovery teruji. Tidak melakukan modifikasi PACS dalam audit ini.

### F16 — Sedang: error data/konfigurasi bisa menghasilkan service tampak sehat

Bukti: clinical_catalog.rs:118 file alergi tidak ada/rusak menjadi mapping kosong; :611 fetch_items gagal dicatat lalu continue. Banyak missing required hanya menambah waiting tanpa reason per item. Secara scheduler putaran bisa Ok dan baru mencoba lagi pada slot berikutnya.

Perbaikan: laporan per tahap yang membedakan data kosong, menunggu dependency, invalid schema, rejected, held, retry; alarm backlog dan oldest pending. Fallback ICD induk juga belum diterapkan pada Rust: clinical_core membaca kolom induk lalu tidak memasukkannya ke Item, sementara C# SatuSehatClient mempunyai penanganan UnknownCodeIssue. Diagnosa ditolak dapat menghalangi F05.

### F17 — Sedang: status angka pencapaian tidak sama dengan status remote

SELESAI di jurnal bukan daftar status seluruh Encounter remote. ID ServiceRequest tersimpan bukan bukti masih ada di environment yang sedang dipakai. DITERIMA_ROUTER bukan bukti sudah diterima SATUSEHAT. DIUNGGAH_SATUSEHAT adalah hasil pengiriman saat itu, belum audit berkala atas semua instance. Perlu rekonsiliasi terpisah.

### F18 — Tinggi: folder jurnal berubah dan migrasi di working tree dihapus

Bukti: main.rs:98 default kini .config/SimrsBridging; SettingsStore.cs memakai ApplicationData/SimrsGramedikaRadiologi; unit Linux memakai /var/lib/simrs-bridging-baru. Git diff menunjukkan src/migrate.rs dan command pindah-riwayat dihapus belum di-commit.

Beralih binary/user/folder bisa kehilangan konteks penolakan, hold, ID belum tersimpan atau mapping alergi, meskipun ID yang sudah tersimpan di DB masih ada. Tidak berarti semua data pasti dobel. Sebelum cutover tentukan satu folder yang benar dan migrasikan state secara terverifikasi; tidak mengubah folder produksi dalam audit ini.

### F19 — Sedang: deadline query dan stop service tidak memadai

Bukti: database.rs:101 hanya connect-timeout 10; :172 wait_with_output tanpa deadline. Unit deploy/simrs-bridging.service TimeoutStopSec=120. Orthanc agent timeout 300 detik, FHIR 40 detik per request dan backoff bisa lebih lama.

Query macet dapat menahan satu tahap/lock; SIGTERM dapat berakhir hard-kill sebelum putaran selesai. Tambahkan deadline query, supervisi proses child dan uji SIGTERM saat unggah/pencatatan ID. C# mempunyai timeout query; tetap perlu uji shutdown runtime.

### F20 — Sedang: proteksi data dan HTTP perlu dibedakan

DB default --skip-ssl; otomatis tidak verifikasi sertifikat. URL Orthanc mengizinkan HTTP dengan Basic Auth. HTTPS BPJS/SATUSEHAT memakai verifikasi sertifikat dan redirect dimatikan: ini kontrol positif, bukan celah yang ditemukan.

Password XML memakai kunci AES kompatibilitas Khanza yang tertanam, bukan perlindungan terhadap orang yang memperoleh file dan source. Jurnal/log memuat pengenal kunjungan; batasi akses dan cadangkan. `tahan isi` tidak mencocokkan ID remote, sehingga keputusan operator salah dapat merusak referensi. Belum ada bukti eksploitasi atau kebocoran di jaringan RS.

### F21 — Sedang: lookup Encounter sebelum POST mempunyai batas pencarian

Bukti: find_encounter membaca maksimal 20 halaman berdasarkan subject lalu memfilter identifier lokal. Jika belum ditemukan setelah limit, fungsi mengembalikan None dan jalur dapat POST. Pasien dengan banyak resource/tautan pagination yang tidak dikenali berisiko Encounter lama tidak ditemukan. Gunakan identifier tepat, verifikasi subject, dan bedakan lookup tuntas dari terpotong. Jangan menyebut cek pra-POST sebagai jaminan anti-duplikasi mutlak.

### F22 — Tinggi: pengujian regresi aktual hilang

Audit menjalankan cargo +stable-x86_64-pc-windows-gnullvm test --locked --offline: sukses tetapi **running 0 tests**. Clippy all-targets -D warnings lulus. Git diff menunjukkan seluruh file tes/modul tes dihapus. Tidak dapat menggunakan klaim 38/72/73 tes sesi lama untuk build ini. Tidak ada uji API asli, local database, systemd, atau binary C# dalam audit ini.

## Syarat selesai yang perlu dicocokkan ke kasus aktual

1. Binary/service yang benar, folder data benar, rentang tanggal mencakup tanggal REGISTRASI.
2. reg_periksa bukan Batal; status_bayar persis Sudah Bayar.
3. satu_sehat_encounter.id_encounter ada dan menunjuk resource di environment/organisasi yang sedang dipakai.
4. Minimal satu diagnosa mempunyai pasangan satu_sehat_condition menurut no_rawat, kd_penyakit dan status.
5. Ranap memiliki kamar_inap.tgl_keluar/jam_keluar dan stts_pulang bukan '-' atau 'Pindah Kamar'. Ralan memakai nota_jalan; tanpa nota, keduanya fallback waktu daftar, bukan bukti jam pelayanan selesai yang sebenarnya.
6. Tahap sebelum selesai tidak terhenti; jurnal tidak mengunci DITOLAK yang sama; GET/PUT diterima remote.

## Rancangan auto-mapping poli yang layak

Ini rancangan, belum diimplementasikan atau dijalankan.

- Inventarisasi poli tanpa mapping, jumlah kunjungan terdampak dan kode lokasi internal yang disahkan. Poli pelayanan tidak selalu identik dengan satu ruangan fisik; tentukan relasi yang benar terlebih dahulu.
- Gunakan organization + identifier lokasi internal stabil untuk mencari Location, baca semua halaman yang diperlukan dan verifikasi managingOrganization, active/status, lokasi induk dan unit sebenarnya.
- Satu kecocokan terverifikasi: rencanakan pengisian mapping lokal. Nol: siapkan payload registrasi Location dengan metadata lengkap; jangan otomatis membuat duplikat hanya karena nama berbeda. Lebih dari satu: konflik, perlu diputuskan.
- Sebelum POST, simpan niat kirim; jika respons ambigu lakukan rekonsiliasi; jangan POST ulang membabi buta. Setelah menerima ID, verifikasi resource lalu simpan mapping dengan audit trail. Existing valid mapping tidak ditimpa.
- Sediakan preview/simulasi dan daftar konflik. Mapping BPJS dibuat lewat pipeline referensi BPJS sendiri, bukan menyalin ID Location SATUSEHAT. Mapping LOINC/sampel memerlukan validasi pemeriksaan, tidak ditebak dari singkatan semata.

Dasar resmi: [resource Location](https://satusehat.kemkes.go.id/platform/docs/id/fhir/resources/location/) menyatakan struktur lokasi dikirim memakai POST dan identifier memakai namespace organisasi + kode internal lokasi. [API Location](https://satusehat.kemkes.go.id/platform/docs/id/api-catalogue/onboardings/apis/location/) menyediakan pencarian identifier/nama/organisasi dan detail ID. Rekomendasi algoritme rekonsiliasi di atas adalah rancangan audit, bukan kutipan atau jaminan platform.

## Urutan perbaikan

P0: pulihkan pengujian terpisah tanpa menimpa perubahan pengguna; buat diagnostik alasan per tahap/item dan simpan OperationOutcome selesai; inventarisasi backlog dari tanggal registrasi lama.

P1: job backlog selesai independen, retry rejected yang terarah, tata ulang radiologi sebelum dependensinya, state machine/jurnal seragam dan rekonsiliasi resource lintas identitas.

P2: auto-mapping Location terverifikasi, perbaikan mapping kosong yang tidak menimpa mapping valid, klasifikasi unmatched study, penyatuan/migrasi folder state, timeout dan shutdown teruji.

Sebelum menyatakan penyebab kasus pengguna: cocokkan log yang disensor, status HTTP, tanggal registrasi/pulang dan environment tujuan. File `tools/audit-backlog-readonly.sql` menyediakan hitungan agregat lokal; belum dieksekusi dan tidak membaca status remote. Jangan menghapus ID, jurnal atau mengulang seluruh POST sebagai langkah diagnosis.

## Bukti jurnal lokal yang ditemukan setelah penelusuran source

Dibaca secara read-only dan diringkas tanpa menyalin identitas pasien. Setiap hitungan menggunakan status BARIS TERAKHIR per NoRawat/Key/ACSN pada file masing-masing. Bukan total attempt, bukan pasien unik lintas file, bukan angka backlog remote, dan belum diketahui apakah file merupakan state aktif, arsip, atau campuran pengujian. Folder Linux produksi belum dibaca.

| Folder | Jurnal | Ringkasan status terakhir |
|---|---|---|
| %APPDATA%/SimrsGramedikaRadiologi | selesai | 4.620 SELESAI; 136 SUDAH_SELESAI; 2 DITOLAK HTTP 400 issue=value |
| %APPDATA%/SimrsGramedikaRadiologi | radiologi | 88 DIUNGGAH_SATUSEHAT; 6 DITERIMA_ROUTER; 35 GAGAL_UNGGAH HTTP 409; 28 IMAGINGSTUDY_ADA |
| %APPDATA%/SimrsGramedikaRadiologi | klinis | 114.042 TERKIRIM; 61 DITOLAK; 2 MULAI. Penolakan: 14 issue kode:385057009, 24 structure, 23 value (semuanya HTTP 400) |
| ~/.config/SimrsGramedikaRadiologi | selesai | 28 SELESAI |
| ~/.config/SimrsGramedikaRadiologi | radiologi | 1 DIUNGGAH_SATUSEHAT; 1 GAGAL_PERSIAPAN; 2 GAGAL_UNGGAH HTTP 409 |

Folder ~/.config/SimrsBridging (DEFAULT source Rust sekarang) TIDAK DITEMUKAN saat audit. Ini memperkuat kebutuhan memeriksa folder/binary aktif; tidak membuktikan service Linux tidak berjalan atau datanya hilang. Variabel SIMRS_BRIDGING_DATA bisa mengubah folder default. Tidak ada JSON malformed yang ditemukan pada file-file jurnal yang diringkas; pemeriksaan ini bukan verifikasi integritas seluruh isi riwayat.

### F23 — Sedang: kegagalan unggah HTTP 409 tidak cukup rinci, dan deteksi sukses terlalu permisif untuk body rusak

Bukti: radiology.rs::classify_upload sekitar :901 dan C# DirectSatuSehat.ClassifyUpload sama-sama menerima “instance already exists” atau FailedSOPSequence yang seluruh FailureReason=0x0111 sebagai duplikat yang aman. HTTP 409 lain menjadi DITOLAK lalu GAGAL_UNGGAH. Tidak benar mengganti semua 409 menjadi sukses: 409 bisa membawa kegagalan per-instance yang berbeda. Jurnal gambar hanya menyimpan status/http, bukan body/FailureReason, sehingga akar 35 kegagalan GUI dan 2 kegagalan di folder lama tidak dapat ditentukan dari jurnal itu.

Sebaliknya, HTTP 2xx dengan JSON tidak terbaca/tidak mempunyai FailedSOPSequence saat ini dapat dianggap DIUNGGAH karena daftar failure kosong; isi success sequence belum diwajibkan oleh classifier. Ini risiko false-positive dari source, belum direproduksi ke server asli. Perlu validator respons sesuai kontrak endpoint, simpan alasan kegagalan DICOM tersanitasi, dan cek SOPInstanceUID sebelum keputusan sukses/duplikat/retry.

Tidak mengubah atau menghapus jurnal tersebut. Informasi di bagian ini menambahkan bukti operasional lokal pada temuan source; dugaan penyebab per pasien tetap memerlukan pencocokan log/binary/environment.
