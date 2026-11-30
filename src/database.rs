use crate::config::Config;
use anyhow::{Context, Result, bail, ensure};
use std::{
    env,
    ffi::{OsStr, OsString},
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, ChildStdin, Command, Stdio},
};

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
    let output = child.wait_with_output()?;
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
    let output = client(config, sql, false)?;
    String::from_utf8(output.stdout).context("Keluaran MariaDB bukan UTF-8")
}

pub fn query_with_names(config: &Config, sql: &str) -> Result<String> {
    let output = client(config, sql, true)?;
    String::from_utf8(output.stdout).context("Keluaran MariaDB bukan UTF-8")
}

pub fn execute(config: &Config, sql: &str) -> Result<()> {
    let _ = client(config, sql, false)?;
    Ok(())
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
    String::from_utf8(bytes).context("Kolom MariaDB bukan UTF-8")
}

#[cfg(test)]
pub(crate) mod tests;
