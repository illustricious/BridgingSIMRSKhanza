use crate::config::Config;
use anyhow::{Context, Result, bail, ensure};
use sha2::{Digest, Sha256};
use std::{
    cell::RefCell,
    env,
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError},
    thread,
    time::{Duration, Instant},
};

/// Batas waktu satu query; query macet tidak boleh menahan putaran dan kunci pengiriman.
fn query_timeout() -> Duration {
    let seconds = env::var("SIMRS_DB_TIMEOUT_DETIK")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|n| n.clamp(30, 3600))
        .unwrap_or(300);
    Duration::from_secs(seconds)
}

/// Seperti `wait_with_output`, tetapi client dihentikan bila melewati `limit`.
fn wait_with_deadline(mut child: Child, limit: Duration) -> Result<std::process::Output> {
    fn drain(stream: Option<impl Read + Send + 'static>) -> thread::JoinHandle<Vec<u8>> {
        thread::spawn(move || {
            let mut buffer = Vec::new();
            if let Some(mut stream) = stream {
                let _ = stream.read_to_end(&mut buffer);
            }
            buffer
        })
    }
    let stdout = drain(child.stdout.take());
    let stderr = drain(child.stderr.take());
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() >= limit {
            let _ = child.kill();
            let _ = child.wait();
            let _ = stdout.join();
            let _ = stderr.join();
            bail!(
                "Query MariaDB melewati batas {} detik dan dihentikan (atur SIMRS_DB_TIMEOUT_DETIK)",
                limit.as_secs()
            );
        }
        thread::sleep(Duration::from_millis(20));
    };
    Ok(std::process::Output {
        status,
        stdout: stdout.join().unwrap_or_default(),
        stderr: stderr.join().unwrap_or_default(),
    })
}

fn option_file(config: &Config) -> Result<tempfile::NamedTempFile> {
    let port = config
        .get("PORT")?
        .parse::<u16>()
        .context("PORT bukan angka yang valid")?;
    ensure!(port > 0, "PORT harus lebih dari nol");
    // MariaDB membaca password dari berkas temporer privat, sehingga password
    // tidak muncul di daftar argumen proses atau di environment.
    let mut options =
        tempfile::NamedTempFile::new().context("Gagal membuat berkas opsi MariaDB sementara")?;
    writeln!(options, "[client]")?;
    for (option, key) in [
        ("host", "HOST"),
        ("user", "USER"),
        ("password", "PAS"),
        ("database", "DATABASE"),
    ] {
        let value = config.get(key)?;
        ensure!(!value.contains('\0'), "{key} berisi karakter NUL");
        let value = value
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n")
            .replace('\r', "\\r")
            .replace('\t', "\\t");
        writeln!(options, "{option}=\"{value}\"")?;
    }
    writeln!(options, "port={port}")?;
    options.flush()?;
    Ok(options)
}

fn defaults_arg(options: &tempfile::NamedTempFile) -> std::ffi::OsString {
    let mut defaults = std::ffi::OsString::from("--defaults-file=");
    defaults.push(options.path());
    defaults
}

/// Bawaan tanpa TLS untuk server Khanza yang tidak mendukung TLS. `otomatis`
/// menggunakan TLS bila tersedia tanpa memeriksa sertifikat; `wajib` memeriksanya.
fn tls_args(mode: Option<&str>, ca: Option<&OsStr>) -> Result<Vec<OsString>> {
    match mode.map(str::trim).unwrap_or("") {
        "" | "mati" => Ok(vec!["--skip-ssl".into()]),
        "otomatis" => Ok(vec!["--skip-ssl-verify-server-cert".into()]),
        "wajib" => {
            let mut args: Vec<OsString> = vec!["--ssl".into(), "--ssl-verify-server-cert".into()];
            if let Some(ca) = ca.filter(|ca| !ca.is_empty()) {
                ensure!(
                    Path::new(ca).is_file(),
                    "Berkas SIMRS_DB_TLS_CA tidak ditemukan"
                );
                let mut option = OsString::from("--ssl-ca=");
                option.push(ca);
                args.push(option);
            }
            Ok(args)
        }
        _ => bail!("SIMRS_DB_TLS harus mati, otomatis, atau wajib"),
    }
}

fn tls_from_env() -> Result<Vec<OsString>> {
    let mode = env::var_os("SIMRS_DB_TLS");
    let mode = mode
        .as_deref()
        .map(|mode| mode.to_str().context("SIMRS_DB_TLS tidak terbaca"))
        .transpose()?;
    tls_args(mode, env::var_os("SIMRS_DB_TLS_CA").as_deref())
}

fn mariadb(options: &tempfile::NamedTempFile, tls: &[OsString]) -> Command {
    // Paket Windows boleh membawa klien dan DLL-nya di folder EXE.
    #[cfg(windows)]
    let program = env::current_exe().ok().and_then(|exe| {
        let path = exe.parent()?.join("mariadb.exe");
        path.is_file().then_some(path)
    });
    #[cfg(not(windows))]
    let program: Option<std::path::PathBuf> = None;
    let mut command = Command::new(program.as_deref().unwrap_or_else(|| Path::new("mariadb")));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW: tidak membuka console tiap query.
    }
    // --defaults-file harus menjadi opsi pertama.
    command
        .arg(defaults_arg(options))
        .args([
            "--protocol=tcp",
            "--connect-timeout=10",
            "--default-character-set=utf8mb4",
            "--batch",
            "--raw",
        ])
        .args(tls);
    command
}

/// Sebab kegagalan dari stderr client. Pesan aslinya tidak diteruskan karena bisa memuat
/// nama pengguna, alamat database, dan data query.
fn explain(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    if text.contains("unknown option") || text.contains("unknown variable") {
        return "client mariadb tidak mengenal opsi yang dipakai; periksa versinya".into();
    }
    let Some(line) = text.lines().find(|line| line.starts_with("ERROR ")) else {
        return "client mariadb tidak memberi keterangan".into();
    };
    let code = line
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse::<u32>().ok())
        .unwrap_or(0);
    let why = match code {
        2026 if line.contains("does not support") => "server database tidak mendukung TLS",
        2026 => "sambungan TLS ditolak; periksa sertifikat server dan berkas CA",
        2002 | 2003 => "server database tidak terjangkau; periksa alamat, port, dan firewall",
        2005 => "nama host database tidak dikenal",
        2006 | 2013 => "sambungan ke database terputus",
        1040 => "server database kehabisan koneksi",
        1044 | 1049 => "database tidak ada atau akun tidak berhak membukanya",
        1045 => "login database ditolak; periksa pengguna, kata sandi, dan syarat TLS akun",
        1130 => "server database menolak komputer ini; izinkan host akunnya",
        1142 | 1143 => "akun database tidak berhak atas tabel atau kolom itu",
        1054 => "kolom tidak ada di database",
        1062 => "data dengan kunci yang sama sudah ada",
        1146 => "tabel tidak ada di database",
        1205 | 1213 => "baris sedang dikunci proses lain",
        _ => "ditolak server database",
    };
    format!("{why} (galat MariaDB {code})")
}

fn client(config: &Config, sql: &str, names: bool) -> Result<std::process::Output> {
    client_with(config, sql, names, &tls_from_env()?)
}

/// Sesi client MariaDB yang dipakai ulang selama query beruntun di satu thread, supaya
/// tidak menjalankan proses `mariadb` dan login ulang untuk tiap query.
///
/// Akhir hasil tiap query ditandai dua pernyataan: `SELECT 'simrs_selesai_<acak>'` di stdout dan
/// query ke tabel yang tidak ada (berisi penanda yang sama) yang galatnya muncul di stderr.
/// Dengan `--force` client tetap jalan setelah galat, sehingga galat query (bila ada) selalu
/// terbaca di stderr sebelum penanda itu.
struct Session {
    key: String,
    child: Child,
    input: ChildStdin,
    out: Receiver<Vec<u8>>,
    err: Receiver<Vec<u8>>,
    used: Instant,
    _options: tempfile::NamedTempFile,
}

/// Sesi yang menganggur selama ini ditutup; koneksi lama bisa sudah diputus server.
const IDLE: Duration = Duration::from_secs(60);

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Membaca baris dari stream client di thread terpisah (tanpa akhiran CR/LF).
fn lines(stream: impl Read + Send + 'static) -> Receiver<Vec<u8>> {
    let (send, receive) = mpsc::channel();
    thread::spawn(move || {
        let mut reader = BufReader::new(stream);
        loop {
            let mut line = Vec::new();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    while line.last().is_some_and(|b| matches!(b, b'\n' | b'\r')) {
                        line.pop();
                    }
                    if send.send(line).is_err() {
                        break;
                    }
                }
            }
        }
    });
    receive
}

/// Identitas koneksi: sesi dibuat ulang bila pengaturan database berubah.
fn session_key(config: &Config, tls: &[OsString]) -> Result<String> {
    let mut hash = Sha256::new();
    for key in ["HOST", "PORT", "DATABASE", "USER", "PAS"] {
        hash.update(config.get(key)?.as_bytes());
        hash.update([0]);
    }
    for arg in tls {
        hash.update(arg.to_string_lossy().as_bytes());
        hash.update([0]);
    }
    Ok(hash.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn new_marker() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let seed = format!(
        "{}|{}|{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or_default()
    );
    Sha256::digest(seed.as_bytes())
        .iter()
        .take(12)
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// Gangguan protokol (client mati, batas waktu): sesi harus dibuang. Galat SQL biasa tidak.
enum Failure {
    Broken(anyhow::Error),
    Sql(String),
}

fn receive(
    channel: &Receiver<Vec<u8>>,
    deadline: Instant,
    err: &Receiver<Vec<u8>>,
) -> std::result::Result<Vec<u8>, Failure> {
    let wait = deadline.saturating_duration_since(Instant::now());
    match channel.recv_timeout(wait) {
        Ok(line) => Ok(line),
        Err(RecvTimeoutError::Timeout) => Err(Failure::Broken(anyhow::anyhow!(
            "Query MariaDB melewati batas waktu dan dihentikan (atur SIMRS_DB_TIMEOUT_DETIK)"
        ))),
        Err(RecvTimeoutError::Disconnected) => {
            // Client keluar: ambil keterangan galatnya bila sempat ditulis.
            let mut stderr = Vec::new();
            let until = Instant::now() + Duration::from_millis(500);
            while let Ok(line) = err.recv_timeout(until.saturating_duration_since(Instant::now())) {
                stderr.extend_from_slice(&line);
                stderr.push(b'\n');
            }
            Err(Failure::Broken(anyhow::anyhow!(
                "Client MariaDB berhenti: {}",
                explain(&stderr)
            )))
        }
    }
}

/// Membaca hasil satu query sampai penanda di stdout dan stderr.
fn exchange(
    out: &Receiver<Vec<u8>>,
    err: &Receiver<Vec<u8>>,
    marker: &str,
    limit: Duration,
) -> std::result::Result<Vec<u8>, Failure> {
    let deadline = Instant::now() + limit;
    let done = format!("simrs_selesai_{marker}");
    let mut stdout = Vec::new();
    loop {
        let line = receive(out, deadline, err)?;
        if line == done.as_bytes() {
            break;
        }
        stdout.extend_from_slice(&line);
        stdout.push(b'\n');
    }
    let (_, idle) = mpsc::channel();
    let mut stderr = Vec::new();
    loop {
        let line = receive(err, deadline, &idle)?;
        if String::from_utf8_lossy(&line).contains(marker) {
            break;
        }
        stderr.extend_from_slice(&line);
        stderr.push(b'\n');
    }
    if String::from_utf8_lossy(&stderr)
        .lines()
        .any(|l| l.starts_with("ERROR "))
    {
        return Err(Failure::Sql(explain(&stderr)));
    }
    Ok(stdout)
}

impl Session {
    fn open(config: &Config, key: String, tls: &[OsString]) -> Result<Self> {
        let options = option_file(config)?;
        let mut child = mariadb(&options, tls)
            .args([
                "--skip-column-names",
                "--force",
                "--unbuffered",
                "--skip-reconnect",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("Gagal menjalankan client mariadb yang tersedia di PATH")?;
        let input = child.stdin.take().context("Stdin MariaDB tidak tersedia")?;
        let out = lines(
            child
                .stdout
                .take()
                .context("Stdout MariaDB tidak tersedia")?,
        );
        let err = lines(
            child
                .stderr
                .take()
                .context("Stderr MariaDB tidak tersedia")?,
        );
        Ok(Self {
            key,
            child,
            input,
            out,
            err,
            used: Instant::now(),
            _options: options,
        })
    }

    fn run(&mut self, sql: &str, limit: Duration) -> std::result::Result<Vec<u8>, Failure> {
        let marker = new_marker();
        // SQL dapat berisi data pasien; tetap lewat stdin, tidak tampak di daftar proses.
        let sent = (|| -> std::io::Result<()> {
            self.input.write_all(sql.as_bytes())?;
            write!(
                self.input,
                ";\nSELECT 'simrs_selesai_{marker}';\nSELECT 1 FROM simrs_penanda_{marker};\n"
            )?;
            self.input.flush()
        })();
        if let Err(error) = sent {
            return Err(Failure::Broken(
                anyhow::Error::new(error).context("Gagal mengirim query ke client MariaDB"),
            ));
        }
        let result = exchange(&self.out, &self.err, &marker, limit);
        self.used = Instant::now();
        result
    }
}

/// Query lewat sesi tetap thread ini; sesi dibuka ulang bila belum ada, menganggur, rusak,
/// atau pengaturan database berubah. Kegagalan protokol tidak diulang otomatis karena
/// pernyataan tulis mungkin sudah dijalankan server.
fn session_query(config: &Config, sql: &str) -> Result<Vec<u8>> {
    // Sesi tetap hanya bila SIMRS_DB_SESI=1. Bawaan: satu proses client per query, karena di
    // server asli sesi memunculkan galat 1146 palsu (8 Des 2026, penyebab belum dipastikan).
    if std::env::var("SIMRS_DB_SESI")
        .map(|v| v.trim() != "1")
        .unwrap_or(true)
    {
        return Ok(client(config, sql, false)?.stdout);
    }
    let tls = tls_from_env()?;
    let key = session_key(config, &tls)?;
    SESSION.with(|cell| {
        let mut slot = cell.borrow_mut();
        if slot
            .as_ref()
            .is_some_and(|s| s.key != key || s.used.elapsed() > IDLE)
        {
            *slot = None;
        }
        if slot.is_none() {
            *slot = Some(Session::open(config, key, &tls)?);
        }
        let session = slot.as_mut().expect("sesi baru dibuka");
        match session.run(sql, query_timeout()) {
            Ok(output) => Ok(output),
            Err(Failure::Sql(why)) => bail!("Query MariaDB gagal: {why}"),
            Err(Failure::Broken(error)) => {
                *slot = None;
                Err(error)
            }
        }
    })
}

fn client_with(
    config: &Config,
    sql: &str,
    names: bool,
    tls: &[OsString],
) -> Result<std::process::Output> {
    let options = option_file(config)?;
    let mut command = mariadb(&options, tls);
    if !names {
        command.arg("--skip-column-names");
    }
    // SQL dapat berisi data pasien; kirim lewat stdin agar tidak tampak di daftar proses.
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Gagal menjalankan client mariadb yang tersedia di PATH")?;
    let written = (|| -> std::io::Result<()> {
        let mut input = child.stdin.take().expect("stdin dipasang piped");
        input.write_all(sql.as_bytes())?;
        input.write_all(b";\n")
    })();
    let output = wait_with_deadline(child, query_timeout())?;
    ensure!(
        output.status.success(),
        "Query MariaDB gagal: {}",
        explain(&output.stderr)
    );
    written.context("Gagal mengirim query ke client MariaDB")?;
    Ok(output)
}

/// Kunci advisory MariaDB yang juga dipakai service .NET lama. Mematikan client
/// melepas kunci ketika proses berhenti atau koneksi terputus.
pub struct NamedLock {
    child: Child,
    _stdin: ChildStdin,
    _options: tempfile::NamedTempFile,
}

impl Drop for NamedLock {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn acquire_lock(config: &Config, name: &str) -> Result<Option<NamedLock>> {
    ensure!(
        !name.is_empty()
            && name.len() <= 64
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'),
        "Nama kunci MariaDB tidak valid"
    );
    let options = option_file(config)?;
    let mut child = mariadb(&options, &tls_from_env()?)
        .args([
            "--skip-column-names",
            // Client tetap hidup untuk menahan kunci. Tanpa ini jawaban GET_LOCK
            // tertahan di buffer stdout dan read_line menunggu selamanya.
            "--unbuffered",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Gagal menjalankan client mariadb untuk kunci pengiriman")?;
    let mut input: ChildStdin = child.stdin.take().context("Stdin MariaDB tidak tersedia")?;
    let output = child
        .stdout
        .take()
        .context("Stdout MariaDB tidak tersedia")?;
    let mut output = BufReader::new(output);
    let mut errors = child
        .stderr
        .take()
        .context("Stderr MariaDB tidak tersedia")?;
    // Client yang gagal tersambung bisa sudah keluar sebelum query ditulis.
    let asked = writeln!(input, "SELECT GET_LOCK({}, 0);", text(name)).and_then(|()| input.flush());
    let mut result = String::new();
    if asked.is_ok() {
        output
            .read_line(&mut result)
            .context("Tidak mendapat jawaban kunci MariaDB")?;
    }
    let mut lock = NamedLock {
        child,
        _stdin: input,
        _options: options,
    };
    // Hanya "0" yang berarti dipegang pengirim lain. Client yang keluar tanpa jawaban
    // (database tidak terjangkau, login ditolak) atau NULL harus dilaporkan sebagai gagal.
    match result.trim() {
        "1" => Ok(Some(lock)),
        "0" => Ok(None),
        answer => {
            // Tanpa jawaban berarti client sedang keluar sesudah menulis galatnya.
            if !answer.is_empty() {
                let _ = lock.child.kill();
            }
            let mut stderr = Vec::new();
            let _ = errors.read_to_end(&mut stderr);
            bail!(
                "Kunci pengiriman MariaDB gagal diambil: {}",
                explain(&stderr)
            )
        }
    }
}

pub fn query(config: &Config, sql: &str) -> Result<String> {
    // Kolom yang tidak di-HEX juga bisa berisi byte non-UTF-8; jangan gagalkan satu tahap.
    Ok(String::from_utf8_lossy(&session_query(config, sql)?).into_owned())
}

pub fn query_with_names(config: &Config, sql: &str) -> Result<String> {
    let output = client(config, sql, true)?;
    String::from_utf8(output.stdout).context("Keluaran MariaDB bukan UTF-8")
}

pub fn execute(config: &Config, sql: &str) -> Result<()> {
    session_query(config, sql).map(|_| ())
}

/// SQL literal aman untuk payload layanan: dikodekan sebagai byte hex UTF-8 sehingga
/// tanda kutip, baris baru, dan karakter kendali tidak pernah masuk sebagai sintaks.
pub fn text(value: &str) -> String {
    let hex = value
        .as_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!("CONVERT(X'{hex}' USING utf8mb4)")
}

pub fn from_hex(text: &str) -> Result<String> {
    ensure!(
        text.is_ascii() && text.len().is_multiple_of(2),
        "Kolom HEX MariaDB tidak valid"
    );
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    // Kolom Khanza lama bisa ber-charset latin1 / berisi byte non-UTF-8 (mis. ketikan dari
    // aplikasi Windows). Dulu ini membuat SATU baris rusak menggagalkan seluruh tahap tiap
    // putaran. Byte yang bukan UTF-8 sah dibaca sebagai latin1 (satu byte = satu karakter).
    Ok(match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => error.into_bytes().into_iter().map(char::from).collect(),
    })
}

#[cfg(test)]
mod hex_tests {
    #[test]
    fn invalid_utf8_column_is_read_as_latin1_instead_of_failing() {
        assert_eq!(super::from_hex("C3A9").unwrap(), "é");
        // 0xE9 sendirian (latin1 "é") bukan UTF-8 sah.
        assert_eq!(super::from_hex("4AE9").unwrap(), "Jé");
        assert!(super::from_hex("ZZ").is_err());
    }
}

#[cfg(test)]
mod session_tests {
    use super::*;

    fn feed(lines: &[&str]) -> Receiver<Vec<u8>> {
        let (send, receive) = mpsc::channel();
        for line in lines {
            send.send(line.as_bytes().to_vec()).unwrap();
        }
        receive
    }

    #[test]
    fn rows_until_marker_and_clean_stderr_is_success() {
        let out = feed(&["414243\t31", "simrs_selesai_m1", "lebih"]);
        let err =
            feed(&["ERROR 1146 (42S02) at line 3: Table 'db.simrs_penanda_m1' doesn't exist"]);
        let result = exchange(&out, &err, "m1", Duration::from_secs(1));
        assert_eq!(result.ok().unwrap(), b"414243\t31\n");
        // Sisa keluaran tetap di saluran untuk query berikutnya.
        assert_eq!(out.recv().unwrap(), b"lebih");
    }

    #[test]
    fn sql_error_before_marker_is_reported_and_session_kept() {
        let out = feed(&["simrs_selesai_m2"]);
        let err = feed(&[
            "ERROR 1062 (23000) at line 1: Duplicate entry",
            "ERROR 1146 (42S02) at line 3: Table 'db.simrs_penanda_m2' doesn't exist",
        ]);
        match exchange(&out, &err, "m2", Duration::from_secs(1)) {
            Err(Failure::Sql(why)) => assert!(why.contains("1062")),
            _ => panic!("galat SQL harus terbaca"),
        }
    }

    #[test]
    fn silent_client_times_out_and_dead_client_is_broken() {
        let (_keep, out) = mpsc::channel::<Vec<u8>>();
        let err = feed(&[]);
        assert!(matches!(
            exchange(&out, &err, "m3", Duration::from_millis(50)),
            Err(Failure::Broken(_))
        ));
        let (gone, out) = mpsc::channel::<Vec<u8>>();
        drop(gone);
        let (tell, err) = mpsc::channel();
        tell.send(b"ERROR 1045 (28000): Access denied".to_vec())
            .unwrap();
        drop(tell);
        match exchange(&out, &err, "m4", Duration::from_secs(1)) {
            Err(Failure::Broken(e)) => assert!(e.to_string().contains("1045")),
            _ => panic!("client mati harus membuang sesi"),
        }
    }
}
