# Windows

Klik dua kali BridgingSIMRSKhanza.exe untuk menjalankan semua modul yang aktif. database.xml diambil dari folder EXE, bukan working directory PowerShell/shortcut. --config dan SIMRS_KHANZA_XML tetap tersedia sebagai override.

Prasyarat: koneksi database, konfigurasi Khanza yang valid, serta client MariaDB. Pasang client di PATH atau simpan mariadb.exe beserta DLL yang diperlukan di folder EXE. Paket bridge sendiri tidak membundel client tersebut. Tidak perlu Java/.NET. Program berjalan dalam console, bukan GUI atau Windows Service.

Sebelum klik, hentikan pengirim Khanza/.NET untuk modul yang sama. SATUSEHAT menyapu hari ini saat startup, lalu 00:00/06:00/09:00/12:00/15:00/18:00 WIB. Tengah malam menyapu tujuh hari; slot lain dua hari. Retry 5-30 menit dapat berjalan di luar slot; tidak ada jadwal tetap 01:00.

```powershell
.\BridgingSIMRSKhanza.exe --help
.\BridgingSIMRSKhanza.exe config cek
.\BridgingSIMRSKhanza.exe cek
.\BridgingSIMRSKhanza.exe modul
.\BridgingSIMRSKhanza.exe --config 'D:\Khanza\setting\database.xml' jalan
```

Ctrl+C meminta penghentian tertib; jangan langsung menutup console atau mematikan proses saat kiriman berjalan. Data default di %USERPROFILE%\.config\SimrsGramedikaRadiologi; SIMRS_BRIDGING_DATA menggantinya. Cadangkan jurnal, lindungi XML dan folder data. TLS database diatur lewat SIMRS_DB_TLS=wajib dan SIMRS_DB_TLS_CA; bawaan tanpa TLS.

Error startup tanpa argumen ditahan sampai Enter. Jika koneksi database/API gagal saat putaran berjalan, pesan dicatat dan putaran dicoba lagi. Lihat README dan docs/AUDIT.md untuk pemulihan data ditahan dan batas pengujian.
