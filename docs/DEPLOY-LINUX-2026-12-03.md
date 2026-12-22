# Mengganti service Linux aktif dari Windows — 3 Desember 2026

Jalankan dari folder source Rust lokal (source terbaru dari sesi ini, bukan clone GitHub lama):

```powershell
.\tools\Update-LinuxService.ps1 -ServerHost IP_SERVER -UserSsh USER_LINUX
```

Ganti IP_SERVER dan USER_LINUX dengan server yang benar. Untuk nama service lama simrs-bridging-rust, tambahkan `-ServiceName simrs-bridging-rust`; default simrs-bridging. Port SSH lain: `-Port 2222`.

Script mengirim source, menjalankan tes dan build Linux asli di server, lalu menjalankan pergantian service melalui sudo. Password SSH/sudo dimasukkan lewat OpenSSH, tidak disimpan dalam script. Ketika service baru dinyalakan, pengiriman sungguhan langsung dapat berjalan, termasuk backlog selesai dan auto-mapping terverifikasi.

Prasyarat server: Rust/Cargo dengan dukungan edition 2024, compiler C, python3, MariaDB client, systemd, sudo dan runuser. Akun SSH perlu hak sudo. Dependensi Cargo yang belum di-cache membutuhkan akses registry dari server. Script tidak memasang toolchain atau paket OS secara otomatis. Gunakan server yang sudah dipakai bridging, bukan mesin database yang kebetulan berbeda.

## Yang dipertahankan

- Nama service, status enable saat boot, User/Group, hardening dan EnvironmentFile unit lama.
- XML dan folder data efektif yang dibaca dari proses service lama (SIMRS_KHANZA_XML dan SIMRS_BRIDGING_DATA harus path absolut yang ada).
- Jurnal, mapping, status hold dan pengaturan modul pada folder data yang sama. Tidak pindah ke folder default baru atau mengaktifkan semua modul diam-diam.
- Binary/unit lama tidak ditimpa. Binary baru di /opt/simrs-bridging-releases/TIMESTAMP dan unit memakai drop-in 90-bridging-upgrade.conf.

XML/data hanya dibaca dari proses target, bukan seluruh environment, dan hanya variabel bridging terpilih yang disimpan ke backup privat. Script membaca override --config dari proses lama dan mempertahankan pilihan --modul pada unit baru. Service target harus aktif saat mulai. Jika environment tersebut belum ada, setel unit service dengan lokasi yang benar dahulu; tidak mengambil folder lama/GUI secara otomatis.

## Backup dan rollback

Sebelum mengganti: validasi ELF/arsitektur, fitur binary, config cek, SELECT 1 dan modul sebagai akun service. Service lama masih hidup saat pemeriksaan. Setelah dihentikan tertib, XML, unit/drop-in, wrapper dan folder jurnal dicadangkan ke /var/backups/simrs-bridging/TIMESTAMP (root saja).

Jika start/health check proses baru gagal, rollback otomatis mengembalikan drop-in dan wrapper lama serta menyalakan service lama. Bila perlu manual:

```sh
sudo sh /var/backups/simrs-bridging/TIMESTAMP/rollback.sh
```

Rollback mempertahankan jurnal yang terbaru. Jangan memulihkan snapshot jurnal lama secara membabi buta: data yang sudah diterima SATUSEHAT tidak bisa dibatalkan dengan mengganti executable. Jika rollback sendiri gagal, script menampilkan lokasi backup untuk pemeriksaan operator.

Pemeriksaan akhir memastikan service aktif sesudah 10 detik dan MainPID menunjuk binary baru. Ini health check proses, bukan bukti seluruh payload diterima API. Periksa `sudo journalctl -u simrs-bridging -f -o cat`, state hold dan satu kasus terkontrol. Tidak ada tes pengiriman produksi otomatis saat preflight.

## Jika sudah berada di server

Dari source terbaru yang telah disalin:

```sh
cargo test --locked
sh tools/package-linux.sh
sudo sh deploy/ganti-service-linux.sh target/release/bridging-rust simrs-bridging
```

Installer/package biasa `pasang-rust.sh` tetap terpisah. Untuk penggantian service yang sedang berjalan gunakan ganti-service-linux.sh supaya state efektif dan backup dipertahankan.

Script dibuat di Windows dan belum dijalankan terhadap server/systemd asli dari sesi ini. Detail hasil pemeriksaan statis ada di handover. Pengiriman hanya berlangsung setelah pengguna menjalankan command deploy pada server yang dipilih.

## Hasil pemeriksaan sesi 3 Desember

PowerShell AST parser untuk Update-LinuxService.ps1 lulus. Mencoba bash -n melalui Git Bash pada Windows ditolak sandbox (NtCreateDirectoryObject access denied), jadi sintaks shell/Python dan systemd belum terbukti dijalankan lokal. Script remote mewajibkan python3 tools/validate-deploy.py (AST seluruh heredoc Python + sh -n), kemudian cargo test dan build sebelum ada penghentian service. Drop-in baru juga menetapkan KillMode=mixed dan TimeoutStopSec=900 agar lebih memberi waktu berhenti tertib dibanding unit lama 120 detik. Tidak menjalankan SSH, SCP atau deploy ke server nyata dalam sesi ini.

Pengaman argumen: upgrade otomatis menerima Rust jalan, --config dan --modul yang dikenal. Override XML dibaca dari proses dan dipertahankan sebagai environment; --modul dipertahankan dalam ExecStart. Wrapper/runtime lain atau opsi yang tidak dikenal tetap ditolak sebelum service dihentikan.

## Perbaikan preflight setelah error exit 1

Pemeriksaan command -v berantai yang menyembunyikan tool gagal diganti dengan deploy/preflight-linux.sh. Skrip menampilkan OK/HILANG untuk setiap dependensi, versi Cargo/Rust, saran tindakan spesifik, dan deteksi systemd aktif. PATH mencakup ~/.cargo/bin dan lokasi sbin. Preflight dikirim sebagai file agar tidak bergantung quoting multiline shell Windows. Mode pemeriksaan saja:

```powershell
.\tools\Update-LinuxService.ps1 -ServerHost <IP-SERVER> -UserSsh <USER-SSH> -CheckOnly
```

Tidak memasang dependency atau menghentikan service. Hapus -CheckOnly untuk build dan upgrade setelah seluruh pemeriksaan lulus. Script hanya diperiksa AST PowerShell/LF di Windows; pemeriksaan server sesungguhnya tetap membutuhkan login SSH dari terminal pengguna.

## Revisi troubleshooting otomatis

Skrip PowerShell menyimpan seluruh keluaran build/deploy ke deploy-logs/bridging-upgrade-UUID.log di folder proyek. Pesan error akhir menampilkan baris penyebab yang ditemukan, bukan hanya pesan pembungkus. File log lokal dapat dibaca agen pada sesi berikutnya tanpa menyalin log manual. Jangan mempublikasikan folder ini; *.log diabaikan Git.

Installer menandai fase kegagalan, mendeteksi satu unit bridging aktif dari dua nama yang didukung, membaca --config dan --modul proses lama, serta menggunakan StateDirectory tunggal sebagai sumber folder data bila environment data tidak ada. Jika metadata tetap tidak pasti, installer berhenti alih-alih memilih folder sembarang. systemctl status tidak mencetak baris jurnal pasien.

Build native kini disimpan di ~/.cache/simrs-bridging-builds/HASH berdasarkan hash isi Cargo.toml/Cargo.lock/src/resources. Cache hanya dipakai setelah tes/build sebelumnya berhasil dan checksum binary cocok. Perubahan installer saja tidak memaksa kompilasi Rust ulang setelah cache pertama tersedia. Perubahan source Rust mengubah hash.

Uji lokal: PowerShell AST lulus; helper Invoke-Logged diuji terhadap proses native exit 0 dan exit 7, memastikan output, exit code dan ringkasan akar error tersimpan. SSH langsung dari lingkungan agen ditolak (Permission denied), sehingga server tidak diubah di sesi ini. Shell/Python tetap divalidasi di server sebelum penggantian.

Sudo logging: prompt sudo menggunakan SSH terminal langsung. Wrapper Bash run-upgrade-logged.sh merekam output installer di server dengan pipefail, lalu PowerShell mengambil file itu otomatis ke deploy-logs. Dengan begitu prompt password tanpa newline tidak tertahan oleh pipeline logging Windows. Native exit code installer tetap dipertahankan walaupun pengambilan log berhasil. Wrapper/worker ikut divalidasi sintaks sebelum deploy. Revisi hanya di file lokal; akses SSH agen ke server ditolak lingkungan.
