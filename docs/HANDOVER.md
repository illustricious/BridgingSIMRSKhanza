# Handover — BridgingSIMRSKhanza

30 November 2026 WIB. Crate di Bridging/rust/bridging-rust kini repository Git mandiri dengan branch main.

Perubahan: tanpa argumen menjalankan jalan; XML default di folder binary; Windows menahan error startup sampai Enter; client MariaDB dapat ditempatkan di folder EXE; child MariaDB tanpa popup; SQL melalui stdin; pembacaan jurnal Encounter gagal secara eksplisit; jadwal/log/tanggal memakai WIB; jadwal SATUSEHAT 00/06/09/12/15/18; sapuan 7 hari dipindah dari 01:00 ke 00:00. Startup hari ini dan retry 5-30 menit dipertahankan. Deploy systemd, README, NOTICE, packaging dan CI berada di repo sendiri.

Verifikasi source final: 38 tes non-socket lulus, 14 tes database ignored, 21 tes socket dikecualikan setelah gagal pada run penuh awal karena Windows 10013 (sandbox melarang koneksi loopback). clippy all-targets dengan -D warnings dan fmt check lulus. Build memakai stable-x86_64-pc-windows-gnullvm; default MSVC tidak mempunyai link.exe. Jangan menyebut suite penuh lulus.

Hasil Windows: dist/BridgingSIMRSKhanza-windows-x64/BridgingSIMRSKhanza.exe. Tidak disertakan database.xml/kredensial operasional, mariadb.exe atau DLL-nya. Source tetap memakai nama crate/binary internal bridging-rust untuk kompatibilitas deployment; binary paket Windows diberi nama BridgingSIMRSKhanza.exe.

Linux: deploy/pasang-rust.sh dan unit simrs-bridging-rust.service siap untuk dibangun melalui tools/package-linux.sh pada Linux. WSL di sesi ini ditolak E_ACCESSDENIED; belum ada build Linux baru atau uji service Linux. Jangan gunakan binary publish lama sebagai hasil terbaru.

Publikasi diminta public, akun illustricious, nama BridgingSIMRSKhanza. Connector login berhasil, tetapi get_repo menjawab 404 dan connector tidak menyediakan create repository. gh di sandbox gagal DNS api.github.com. Computer Use dihentikan karena URL browser Windows tidak dapat dipastikan; tidak ada repo dibuat lewat browser. Script tools/publish-github.ps1 siap dijalankan pada terminal dengan akses GitHub untuk create public repo dan push commit lokal. Jika repo sudah dibuat di luar sesi, periksa remote sebelum menjalankan script.

Laporan temuan terbuka: docs/AUDIT.md. Khususnya deadline query database, timeout stop systemd vs upload, risiko POST 500, validasi layanan asli dan asal lisensi. Tidak ada cutover/perubahan server RS pada sesi ini.

Smoke EXE final lulus: --help, config cek membaca XML buatan di folder EXE dari working directory berbeda, dan tanpa argumen masuk jalur service serta menahan error XML hilang sampai Enter. Tidak ada koneksi database/API pada smoke. Ukuran EXE 3.909.120 byte (sekitar 3,73 MiB).
