//! `ulang NO_RAWAT`: izinkan data yang pernah DITOLAK / NIK tidak ditemukan dicoba lagi
//! (setara tombol "Kirim" per pasien di versi .NET). Tidak mengirim apa pun sekarang;
//! hanya menambah catatan ULANG_DIMINTA di riwayat, dipakai putaran berikutnya.
//! Data yang ditahan karena hasilnya tidak pasti TIDAK disentuh (pakai `tahan`).
use crate::{config::Config, database};
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
};

const RETRY: &str = "ULANG_DIMINTA";

fn rejected(status: &str) -> bool {
    crate::delivery::rejected(status)
}

/// Menambah ULANG_DIMINTA untuk setiap kunci (`key_field`) yang dipilih `wanted` dan status
/// terakhirnya penolakan. Mengembalikan jumlah kunci yang dibuka.
fn reopen(path: &Path, key_field: &str, wanted: impl Fn(&Value) -> bool) -> Result<usize> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e).context("Riwayat tidak bisa dibaca"),
    };
    let mut last: HashMap<String, Value> = HashMap::new();
    for line in text.lines() {
        let Ok(row) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let Some(key) = row.get(key_field).and_then(Value::as_str) else {
            continue;
        };
        // MULAI terakhir berarti percobaan terputus: kunci itu tidak dibuka (urusan `tahan`).
        if key.is_empty() {
            continue;
        }
        last.insert(key.to_owned(), row);
    }
    let mut lines = Vec::new();
    for row in last.into_values() {
        let status = row.get("Status").and_then(Value::as_str).unwrap_or("");
        if !rejected(status) || !wanted(&row) {
            continue;
        }
        let mut row = row;
        row["Status"] = Value::from(RETRY);
        row["Time"] = Value::from(Utc::now().to_rfc3339());
        lines.push(serde_json::to_string(&row)?);
    }
    if lines.is_empty() {
        return Ok(0);
    }
    let mut file = OpenOptions::new().append(true).open(path)?;
    if !text.is_empty() && !text.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    for line in &lines {
        file.write_all(line.as_bytes())?;
        file.write_all(b"\n")?;
    }
    file.sync_data()?;
    Ok(lines.len())
}

/// ACSN order radiologi kunjungan ini, untuk membuka penolakan ServiceRequest.
fn acsn_of(config: &Config, no_rawat: &str) -> Result<Vec<String>> {
    let sql = format!(
        "SELECT HEX(CONCAT(REPLACE(pr.noorder,'PR',''),ppr.kd_jenis_prw)) FROM permintaan_radiologi pr \
         JOIN permintaan_pemeriksaan_radiologi ppr ON ppr.noorder=pr.noorder WHERE pr.no_rawat={}",
        database::text(no_rawat)
    );
    database::query(config, &sql)?
        .lines()
        .filter(|l| !l.is_empty())
        .map(database::from_hex)
        .collect()
}

pub(crate) fn command(config: &Config, folder: &Path, no_rawat: &str) -> Result<()> {
    let no = no_rawat.trim();
    ensure!(!no.is_empty(), "NO_RAWAT kosong");
    let clinical = reopen(
        &folder.join(crate::delivery::CLINICAL_HISTORY),
        "Key",
        |r| r.get("NoRawat").and_then(Value::as_str) == Some(no),
    )?;
    let encounter = reopen(&folder.join("riwayat-encounter.jsonl"), "NoRawat", |r| {
        r.get("NoRawat").and_then(Value::as_str) == Some(no)
    })?;
    let acsn = acsn_of(config, no)?;
    let service = reopen(&folder.join("riwayat-servicerequest.jsonl"), "Acsn", |r| {
        r.get("Acsn")
            .and_then(Value::as_str)
            .is_some_and(|a| acsn.iter().any(|x| x == a))
    })?;
    println!(
        "{no}: dibuka untuk dicoba lagi pada putaran berikutnya — klinis {clinical}, Encounter {encounter}, ServiceRequest {service}. Tidak ada yang dikirim sekarang."
    );
    if clinical + encounter + service == 0 {
        println!("Tidak ada data DITOLAK/NIK tidak ditemukan untuk kunjungan ini.");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_rejected_rows_of_that_visit_are_reopened() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("k.jsonl");
        let rows = [
            r#"{"Key":"a","NoRawat":"X","Status":"DITOLAK","Fingerprint":"f"}"#,
            r#"{"Key":"b","NoRawat":"X","Status":"TERKIRIM"}"#,
            r#"{"Key":"c","NoRawat":"X","Status":"HASIL_TIDAK_PASTI"}"#,
            r#"{"Key":"d","NoRawat":"Y","Status":"DITOLAK"}"#,
            r#"{"Key":"e","NoRawat":"X","Status":"NIK_PASIEN_TIDAK_DITEMUKAN"}"#,
            r#"{"Key":"e","NoRawat":"X","Status":"MULAI"}"#,
        ];
        fs::write(&path, rows.join("\n")).unwrap();
        let n = reopen(&path, "Key", |r| r["NoRawat"] == "X").unwrap();
        assert_eq!(n, 1);
        let history = crate::delivery::read_history(&path).unwrap();
        assert_eq!(history["a"].status, RETRY);
        assert_eq!(history["a"].fingerprint, "f");
        assert_eq!(history["e"].status, "MULAI");
        assert_eq!(history["b"].status, "TERKIRIM");
        assert_eq!(history["c"].status, "HASIL_TIDAK_PASTI");
        assert_eq!(history["d"].status, "DITOLAK");
        // Kedua kali tidak ada yang dibuka lagi.
        assert_eq!(reopen(&path, "Key", |r| r["NoRawat"] == "X").unwrap(), 0);
    }
}
