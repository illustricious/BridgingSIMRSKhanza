//! Perintah `pindah-riwayat`: membawa riwayat kiriman dan berkas mapping dari folder data
//! bridging .NET saat cutover, supaya data yang sudah dikirim, ditolak, atau ditahan tetap
//! diperlakukan sama. Folder asal tidak diubah.

use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use serde_json::Value;
use std::{
    collections::HashSet,
    fs::{self, OpenOptions},
    io::ErrorKind,
    path::Path,
};

const HISTORIES: [&str; 6] = [
    "riwayat-encounter.jsonl",
    "riwayat-klinis.jsonl",
    "riwayat-selesai.jsonl",
    "riwayat-radiologi.jsonl",
    "riwayat-servicerequest.jsonl",
    "riwayat-mapping.jsonl",
];
/// Penanda antrean onsite dan farmasi yang tidak punya kolom di Khanza.
const SENT: &str = "antrean-terkirim.txt";
/// Berkas yang boleh diedit operator; yang sudah ada tidak ditimpa.
const SETTINGS: [&str; 2] = ["kamus-mapping-radiologi.tsv", "alergi-satusehat.json"];
const NET_LOCK: &str = "bridging.lock";
const BACKUP: &str = "sebelum-pindah";

fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("Gagal membaca {}", path.display())),
    }
}

/// Mengganti isi berkas secara utuh; isi lama dicadangkan sekali.
fn replace(path: &Path, content: &[u8]) -> Result<()> {
    let name = path.file_name().context("Nama berkas tidak valid")?;
    let sibling = |suffix: &str| {
        let mut other = name.to_owned();
        other.push(format!(".{suffix}"));
        path.with_file_name(other)
    };
    if let Some(old) = read(path)?
        && !old.is_empty()
        && !sibling(BACKUP).exists()
    {
        fs::write(sibling(BACKUP), old)?;
    }
    fs::write(sibling("baru"), content)?;
    fs::rename(sibling("baru"), path)?;
    Ok(())
}

fn lines(content: &[u8]) -> impl Iterator<Item = &[u8]> {
    content
        .split(|b| *b == b'\n')
        .map(|line| line.strip_suffix(b"\r").unwrap_or(line))
        .filter(|line| !line.is_empty())
}

fn joined<'a>(lines: impl IntoIterator<Item = &'a [u8]>) -> Vec<u8> {
    lines
        .into_iter()
        .flat_map(|line| line.iter().chain(b"\n").copied())
        .collect()
}

/// Gabungan dua riwayat urut waktu, karena catatan terakhir tiap data yang berlaku.
/// Baris yang tidak utuh dibuang dan baris yang sama persis hanya sekali.
fn merge_history(source: &[u8], target: &[u8]) -> Vec<u8> {
    let mut seen = HashSet::new();
    let mut rows = lines(source)
        .chain(lines(target))
        .filter(|line| seen.insert(*line))
        .filter_map(|line| {
            let row = serde_json::from_slice::<Value>(line).ok()?;
            let time = row
                .get("Time")
                .and_then(Value::as_str)
                .and_then(|t| DateTime::parse_from_rfc3339(t).ok());
            Some((time, line))
        })
        .collect::<Vec<_>>();
    rows.sort_by_key(|row| row.0);
    joined(rows.into_iter().map(|row| row.1))
}

pub(crate) fn run(from: &Path, to: &Path) -> Result<String> {
    ensure!(from.is_dir(), "Folder asal tidak ada: {}", from.display());
    fs::create_dir_all(to)?;
    ensure!(
        fs::canonicalize(from)? != fs::canonicalize(to)?,
        "Folder asal sama dengan folder data Rust"
    );
    // Service .NET memegang berkas ini selama hidup.
    let _net_lock = match OpenOptions::new()
        .read(true)
        .write(true)
        .open(from.join(NET_LOCK))
    {
        Ok(file) => {
            file.try_lock()
                .context("Bridging .NET masih berjalan; hentikan dulu")?;
            Some(file)
        }
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e).context("Kunci bridging .NET tidak bisa diperiksa"),
    };
    let mut report = Vec::new();
    for name in HISTORIES {
        let Some(source) = read(&from.join(name))? else {
            continue;
        };
        let path = to.join(name);
        let target = read(&path)?.unwrap_or_default();
        // Dijalankan ulang tidak mengubah urutan yang sudah benar.
        let content = if source.starts_with(&target) {
            source
        } else if target.starts_with(&source) {
            target.clone()
        } else {
            merge_history(&source, &target)
        };
        if content != target {
            replace(&path, &content)?;
        }
        report.push(format!("{name}: {} catatan", lines(&content).count()));
    }
    if let Some(source) = read(&from.join(SENT))? {
        let path = to.join(SENT);
        let target = read(&path)?.unwrap_or_default();
        let mut seen = HashSet::new();
        let content = joined(
            lines(&target)
                .chain(lines(&source))
                .filter(|line| seen.insert(*line)),
        );
        if content != target {
            replace(&path, &content)?;
        }
        report.push(format!("{SENT}: {} penanda", seen.len()));
    }
    for name in SETTINGS {
        let Some(source) = read(&from.join(name))? else {
            continue;
        };
        let path = to.join(name);
        if path.exists() {
            report.push(format!("{name}: sudah ada, dibiarkan"));
        } else {
            replace(&path, &source)?;
            report.push(format!("{name}: disalin"));
        }
    }
    ensure!(
        !report.is_empty(),
        "Tidak ada riwayat bridging di {}",
        from.display()
    );
    Ok(format!(
        "Dipindahkan dari {} ke {}:\n  {}",
        from.display(),
        to.display(),
        report.join("\n  ")
    ))
}

#[cfg(test)]
mod tests;
