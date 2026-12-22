mod antrean;
mod aplicare;
mod backlog;
mod bpjs;
mod clinical_catalog;
mod clinical_core;
mod clinical_finish;
mod config;
mod database;
mod delivery;
mod hold;
mod location_mapping;
mod logger;
mod modules;
mod radiology;
mod retry;
mod satusehat;
mod schedule;

use anyhow::{Context, Result, bail, ensure};
use chrono::{Duration as ChronoDuration, NaiveDate};
use config::{AP, Config, DB, JKN, ORTHANC, SATU};
use std::{
    env,
    fs::{self, File, OpenOptions},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicBool, Ordering},
};

const HELP: &str = "bridging [--config database.xml] PERINTAH

  config cek                          Periksa kunci XML tanpa menampilkan nilainya
  cek                                 Uji koneksi MariaDB dengan SELECT 1
  sekali --modul aplicare|antrean|satusehat|semua [--simulasi]
                                      Jalankan satu putaran modul
  jalan [--modul aplicare|antrean|satusehat|semua]
                                      Jalankan service; tanpa --modul memakai modul yang aktif
  modul                               Lihat modul yang aktif (bawaan: semua)
  modul nyalakan|matikan NAMA         Atur modul service
  tahan daftar                        Lihat data yang ditahan karena hasil kirimnya tidak pasti
  tahan lepas KUNCI                   Kirim ulang data itu (sudah dicek: belum ada di SATUSEHAT)
  tahan isi KUNCI ID                  Simpan ID tanpa kirim ulang (sudah ada di SATUSEHAT)
  selesai backlog                    Proses backlog selesai lintas tanggal (maks. 1.000 kunjungan)
  selesai ulang NO_RAWAT              Izinkan retry hasil selesai DITOLAK pada sapuan berikutnya
  ulang NO_RAWAT                      Izinkan retry data klinis/Encounter/ServiceRequest yang
                                      DITOLAK atau NIK tidak ditemukan (setelah data diperbaiki)
  mapping-poli [--simpan]             Preview/pasang mapping Location yang sudah terverifikasi

Tanpa argumen: langsung menjalankan service (jalan).
Lokasi default XML: database.xml di folder executable. Bisa diatur lewat SIMRS_KHANZA_XML.
SATUSEHAT juga menjalankan modul klinis, Encounter selesai, dan radiologi.
Atur SIMRS_BRIDGING_DATA untuk menentukan folder lock pengiriman.

Pengaturan lewat variabel lingkungan (mis. /etc/default/simrs-bridging):
  SIMRS_SAPUAN_SEMUA=0          Matikan sapuan semua riwayat (bawaan: nyala)
  SIMRS_SAPUAN_MULAI=YYYY-MM-DD Batas bawah tanggal daftar untuk sapuan semua riwayat
  SIMRS_SAPUAN_HALAMAN=4        Halaman 250 kunjungan per putaran (1-40)
  SIMRS_AUTOMAP_POLI=0          Matikan mapping Location poli otomatis
  SIMRS_AUTOMAP_RADIOLOGI=0     Matikan mapping LOINC radiologi otomatis
  SIMRS_DB_TIMEOUT_DETIK=300    Batas waktu satu query MariaDB (30-3600)
  SIMRS_DB_SESI=1               Uji coba sesi client tetap (bawaan mati: satu proses per query)";

static STOPPING: AtomicBool = AtomicBool::new(false);

/// True sesudah diminta berhenti; putaran tidak memulai kiriman baru.
pub(crate) fn stopping() -> bool {
    STOPPING.load(Ordering::Relaxed)
}

#[cfg(unix)]
extern "C" fn stop(_: libc::c_int) {
    STOPPING.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
fn register_signals() -> Result<()> {
    for signal in [libc::SIGINT, libc::SIGTERM] {
        // Handler hanya menulis satu flag atomik dan tidak mengalokasikan memori.
        let previous = unsafe { libc::signal(signal, stop as *const () as libc::sighandler_t) };
        ensure!(previous != libc::SIG_ERR, "Gagal memasang handler sinyal");
    }
    Ok(())
}

#[cfg(windows)]
extern "system" fn stop_console(event: u32) -> i32 {
    // CTRL_C_EVENT dan CTRL_BREAK_EVENT: minta putaran berhenti dengan tertib.
    if event == 0 || event == 1 {
        STOPPING.store(true, Ordering::Relaxed);
        1
    } else {
        0
    }
}

#[cfg(windows)]
fn register_signals() -> Result<()> {
    #[link(name = "Kernel32")]
    unsafe extern "system" {
        fn SetConsoleCtrlHandler(handler: Option<extern "system" fn(u32) -> i32>, add: i32) -> i32;
    }
    ensure!(
        unsafe { SetConsoleCtrlHandler(Some(stop_console), 1) } != 0,
        "Gagal memasang handler Ctrl+C"
    );
    Ok(())
}

#[cfg(not(any(unix, windows)))]
fn register_signals() -> Result<()> {
    Ok(())
}

fn lock_folder() -> Result<PathBuf> {
    if let Some(path) = env::var_os("SIMRS_BRIDGING_DATA").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    if let Some(path) = env::var_os("XDG_CONFIG_HOME").filter(|path| !path.is_empty()) {
        return Ok(PathBuf::from(path).join("SimrsBridging"));
    }
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .context("Setel SIMRS_BRIDGING_DATA")?;
    Ok(PathBuf::from(home).join(".config/SimrsBridging"))
}

fn lock_for_send() -> Result<File> {
    let folder = lock_folder()?;
    fs::create_dir_all(&folder)
        .with_context(|| format!("Gagal membuat folder data {}", folder.display()))?;
    let path = folder.join("bridging-rust.lock");
    let mut options = OpenOptions::new();
    options.create(true).truncate(false).read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

/// Kunci eksklusif folder data; gagal selama pengirim lain memegangnya.
fn exclusive_lock() -> Result<File> {
    let lock = lock_for_send()?;
    lock.try_lock()
        .context("Pengiriman lain sedang berjalan (bridging-rust.lock)")?;
    Ok(lock)
}

fn held_command(args: &[&str]) -> Result<String> {
    let folder = lock_folder()?;
    // Mengubah riwayat hanya saat tidak ada putaran yang sedang menulisnya.
    let locked = || exclusive_lock().context("Hentikan service dulu, lalu ulangi perintah ini");
    match args {
        ["daftar"] => hold::list(&folder),
        ["lepas", key] => {
            let _lock = locked()?;
            hold::release(&folder, key)
        }
        ["isi", key, id] => {
            let _lock = locked()?;
            hold::fill(&folder, key, id)
        }
        _ => bail!("Pakai: tahan daftar | tahan lepas KUNCI | tahan isi KUNCI ID"),
    }
}

fn check_config(config: &Config) -> Result<()> {
    let mut valid = true;
    for (name, keys) in [
        ("Database", DB),
        ("Aplicare", AP),
        ("Antrean Mobile JKN", JKN),
        ("SATUSEHAT", SATU),
    ] {
        let mut errors = Vec::new();
        for &key in keys {
            let value = if key == "URLAUTHSATUSEHAT" {
                config.optional(key)
            } else {
                config.get(key)
            };
            match value {
                Ok(value)
                    if matches!(key, "PORT" | "PORTORTHANC")
                        && !matches!(value.parse::<u16>(), Ok(1..=65535)) =>
                {
                    errors.push(format!("{key} bukan port yang valid"))
                }
                Ok(_) => {}
                Err(error) => errors.push(error.to_string()),
            }
        }
        if errors.is_empty() {
            println!("{name} — kunci dapat dibaca");
        } else {
            println!("{name} — {}", errors.join(", "));
            valid = false;
        }
    }
    ensure!(
        valid,
        "Pengaturan database, Aplicare, antrean, atau SATUSEHAT belum lengkap"
    );
    let orthanc = config.optional(ORTHANC[0])?;
    if orthanc.is_empty() {
        println!("Radiologi Orthanc — belum diatur (modul radiologi akan dilewati)");
    } else {
        let port = config.get(ORTHANC[1])?;
        ensure!(
            matches!(port.parse::<u16>(), Ok(1..=65535)),
            "PORTORTHANC bukan port yang valid"
        );
        println!("Radiologi Orthanc — kunci dapat dibaca");
    }
    Ok(())
}

fn selected_modules(value: &str) -> Result<Vec<String>> {
    if value == "semua" {
        return Ok(vec![
            "satusehat".into(),
            "antrean".into(),
            "aplicare".into(),
        ]);
    }
    let modules = value.split(',').map(str::to_owned).collect::<Vec<_>>();
    ensure!(
        !modules.is_empty()
            && modules
                .iter()
                .all(|m| matches!(m.as_str(), "aplicare" | "antrean" | "satusehat")),
        "Modul harus aplicare, antrean, satusehat, atau semua"
    );
    ensure!(
        modules
            .iter()
            .collect::<std::collections::HashSet<_>>()
            .len()
            == modules.len(),
        "Nama modul tidak boleh berulang"
    );
    Ok(modules)
}

fn run_module(
    module: &str,
    config: &Config,
    queue_dates: (NaiveDate, NaiveDate),
    satu_dates: (NaiveDate, NaiveDate),
    simulate: bool,
    folder: &Path,
    memory: &mut antrean::Memory,
) -> Result<()> {
    match module {
        "aplicare" => aplicare::run(config, simulate),
        "antrean" => antrean::run(
            config,
            queue_dates.0,
            queue_dates.1,
            simulate,
            folder,
            memory,
        ),
        "satusehat" => satusehat::run(config, satu_dates.0, satu_dates.1, folder),
        _ => bail!("Modul tidak dikenal: {module}"),
    }
}

fn default_config(executable: &Path) -> Result<PathBuf> {
    Ok(executable
        .parent()
        .context("Folder executable tidak ditemukan")?
        .join("database.xml"))
}

fn run() -> Result<ExitCode> {
    let mut arguments = env::args_os().skip(1).collect::<Vec<_>>();
    let path = if let Some(index) = arguments.iter().position(|arg| arg == "--config") {
        ensure!(
            index + 1 < arguments.len() && !arguments[index + 1].is_empty(),
            "--config membutuhkan path XML"
        );
        arguments.remove(index);
        PathBuf::from(arguments.remove(index))
    } else {
        match env::var_os("SIMRS_KHANZA_XML").filter(|value| !value.is_empty()) {
            Some(path) => PathBuf::from(path),
            None => {
                default_config(&env::current_exe().context("Lokasi executable tidak ditemukan")?)?
            }
        }
    };
    if arguments.is_empty() {
        arguments.push("jalan".into());
    }
    let args = arguments
        .iter()
        .map(|arg| arg.to_str().context("Argumen harus UTF-8"))
        .collect::<Result<Vec<_>>>()?;
    if matches!(args[0], "bantuan" | "--help" | "-h") {
        println!("{HELP}");
        return Ok(ExitCode::SUCCESS);
    }
    if args.as_slice() == ["config", "cek"] {
        check_config(&Config::load(&path)?)?;
        return Ok(ExitCode::SUCCESS);
    }
    if args.as_slice() == ["cek"] {
        let output = database::query(&Config::load(&path)?, "SELECT 1")?;
        ensure!(output.trim() == "1", "Respons SELECT 1 tidak valid");
        println!("Koneksi MariaDB berhasil.");
        return Ok(ExitCode::SUCCESS);
    }
    if args[0] == "tahan" {
        println!("{}", held_command(&args[1..])?);
        return Ok(ExitCode::SUCCESS);
    }
    if args[0] == "selesai" {
        let _lock = exclusive_lock().context("Hentikan service sebelum perintah selesai")?;
        return clinical_finish::command(&Config::load(&path)?, &lock_folder()?, &args[1..])
            .map(|()| ExitCode::SUCCESS);
    }
    if args[0] == "ulang" {
        ensure!(args.len() == 2, "Pakai: ulang NO_RAWAT");
        let _lock = exclusive_lock().context("Hentikan service dulu, lalu ulangi perintah ini")?;
        return retry::command(&Config::load(&path)?, &lock_folder()?, args[1])
            .map(|()| ExitCode::SUCCESS);
    }
    if args[0] == "mapping-poli" {
        ensure!(
            args.len() == 1 || args.as_slice() == ["mapping-poli", "--simpan"],
            "Pakai: mapping-poli [--simpan]"
        );
        let _lock = exclusive_lock()?;
        let config = Config::load(&path)?;
        let Some(_db_lock) = database::acquire_lock(&config, "simrs_gramedika_satusehat")? else {
            bail!("Pengirim SATUSEHAT lain masih aktif");
        };
        location_mapping::run(
            &config,
            &mut satusehat::Api::new(&config)?,
            &lock_folder()?,
            args.len() == 2,
        )?;
        return Ok(ExitCode::SUCCESS);
    }
    if args[0] == "modul" {
        println!("{}", modules::command(&lock_folder()?, &args[1..])?);
        return Ok(ExitCode::SUCCESS);
    }
    let service = args[0] == "jalan";
    ensure!(
        service || args[0] == "sekali",
        "Perintah tidak dikenal. Jalankan: bridging bantuan"
    );
    let modules = match args.iter().position(|arg| *arg == "--modul") {
        Some(index) => selected_modules(
            args.get(index + 1)
                .context("--modul membutuhkan nama modul")?,
        )?,
        None if service => modules::enabled(&lock_folder()?)?,
        None => bail!("Perintah ini membutuhkan --modul"),
    };
    ensure!(
        !modules.is_empty(),
        "Tidak ada modul yang aktif. Nyalakan dengan: modul nyalakan NAMA"
    );
    let simulate = args.contains(&"--simulasi");
    ensure!(
        !service || !simulate,
        "--simulasi hanya untuk perintah sekali"
    );
    ensure!(
        !(service
            && args
                .iter()
                .any(|arg| matches!(*arg, "--tanggal" | "--dari" | "--sampai"))),
        "Rentang tanggal hanya berlaku untuk perintah sekali"
    );
    let mut i = 1;
    while i < args.len() {
        match args[i] {
            "--modul" | "--config" => i += 2,
            "--simulasi" => i += 1,
            "--tanggal" | "--dari" | "--sampai" => i += 2,
            value => bail!("Pilihan tidak dikenal: {value}"),
        }
    }
    ensure!(
        !simulate
            || modules
                .iter()
                .all(|m| matches!(m.as_str(), "aplicare" | "antrean")),
        "SATUSEHAT tidak mendukung --simulasi"
    );
    register_signals()?;
    let _lock = if simulate {
        None
    } else {
        Some(exclusive_lock()?)
    };
    let folder = lock_folder()?;
    if !service {
        let today = schedule::now().date();
        let config = Config::load(&path)?;
        let queue_dates = requested_dates(&args, today)?;
        let satu_dates = requested_dates(&args, today - ChronoDuration::days(1))?;
        let mut memory = antrean::Memory::default();
        let mut errors = Vec::new();
        for selected in &modules {
            if stopping() {
                break;
            }
            if let Err(error) = run_module(
                selected,
                &config,
                queue_dates,
                satu_dates,
                simulate,
                &folder,
                &mut memory,
            ) {
                eprintln!("{selected} gagal: {error:#}");
                errors.push(selected.clone());
            }
        }
        ensure!(errors.is_empty(), "Modul gagal: {}", errors.join(", "));
        return Ok(ExitCode::SUCCESS);
    }
    // Kesalahan konfigurasi harus terlihat saat klik EXE, bukan terjebak retry selamanya.
    let _ = Config::load(&path)?;
    println!("BridgingSIMRSKhanza | XML: {}", path.display());
    println!(
        "SATUSEHAT: 00:00 (7 hari), 06:00, 09:00, 12:00, 15:00, 18:00 WIB (hari ini); startup hari ini; retry 5-30 menit; sapuan semua riwayat bertahap tiap putaran."
    );
    logger::write(
        false,
        "sistem",
        format_args!("Service dimulai, modul: {}.", modules.join(", ")),
    );
    schedule::serve(&modules, &STOPPING, |module, round, memory| {
        let today = schedule::now().date();
        let first = today - ChronoDuration::days(round.days - 1);
        let config = Config::load(&path)?;
        run_module(
            module,
            &config,
            (today, today),
            (first, today),
            false,
            &folder,
            memory,
        )
    });
    logger::write(false, "sistem", format_args!("Service berhenti."));
    Ok(ExitCode::SUCCESS)
}

fn requested_dates(args: &[&str], today: NaiveDate) -> Result<(NaiveDate, NaiveDate)> {
    let value = |key: &str| -> Result<Option<NaiveDate>> {
        if let Some(i) = args.iter().position(|a| *a == key) {
            let raw = args
                .get(i + 1)
                .context(format!("{key} membutuhkan tanggal yyyy-mm-dd"))?;
            return Ok(Some(
                NaiveDate::parse_from_str(raw, "%Y-%m-%d").context("Tanggal harus yyyy-mm-dd")?,
            ));
        }
        Ok(None)
    };
    let date = value("--tanggal")?;
    let from = value("--dari")?;
    let to = value("--sampai")?;
    ensure!(
        !(date.is_some() && (from.is_some() || to.is_some())),
        "Gunakan --tanggal atau --dari/--sampai, jangan keduanya"
    );
    let first = date.or(from).or(to).unwrap_or(today);
    let last = date.or(to).unwrap_or(today);
    ensure!(first <= last, "--dari harus sebelum --sampai");
    Ok((first, last))
}

fn main() -> ExitCode {
    match run() {
        Ok(status) => status,
        Err(error) => {
            eprintln!("Gagal: {error:#}");
            #[cfg(windows)]
            if env::args_os().len() == 1 {
                eprintln!("Tekan Enter untuk menutup.");
                let _ = std::io::stdin().read_line(&mut String::new());
            }
            ExitCode::FAILURE
        }
    }
}
