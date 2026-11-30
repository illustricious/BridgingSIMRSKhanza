//! Perintah `tahan`: data yang hasil kirimnya tidak pasti tidak dikirim lagi sampai
//! operator mengeceknya di SATUSEHAT lalu memutuskan di sini. Riwayat hanya ditambah.

use crate::{
    delivery::{self, CLINICAL_HISTORY, Journal, MANUAL, Record},
    radiology,
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Local};
use std::{fmt::Write, path::Path};

const RADIOLOGY: &str = "radiologi|";

fn local(time: &str) -> String {
    DateTime::parse_from_rfc3339(time)
        .map(|t| t.with_timezone(&Local).format("%d-%m-%Y %H:%M").to_string())
        .unwrap_or_else(|_| "waktu tidak tercatat".into())
}

/// Dikutip untuk shell Linux, karena kunci memuat `|` dan spasi.
fn quoted(key: &str) -> String {
    format!("'{}'", key.replace('\'', "'\\''"))
}

pub(super) fn list(folder: &Path) -> Result<String> {
    let mut clinical = delivery::read_history(&folder.join(CLINICAL_HISTORY))?
        .into_values()
        .filter(Record::held)
        .collect::<Vec<_>>();
    clinical.sort_by(|a, b| (&a.no_rawat, &a.key).cmp(&(&b.no_rawat, &b.key)));
    let studies = radiology::held_studies(folder)?;
    let mut out = format!(
        "Folder data: {}\nData ditahan: {}",
        folder.display(),
        clinical.len() + studies.len()
    );
    for record in &clinical {
        let state = if record.status == "TERKIRIM_GAGAL_SIMPAN" {
            format!("ID {} menunggu disimpan", record.fhir_id)
        } else {
            record.status.clone()
        };
        let key = quoted(&record.key);
        write!(
            out,
            "\n\n{}  {}  {state}  {}\n  bridging-rust tahan isi {key} ID_SATUSEHAT\n  bridging-rust tahan lepas {key}",
            record.no_rawat,
            record.label,
            local(&record.time)
        )?;
    }
    for study in &studies {
        write!(
            out,
            "\n\nRadiologi ACSN {}  {}  {}\n  bridging-rust tahan lepas {}",
            study.acsn,
            study.status,
            local(&study.time),
            quoted(&format!("{RADIOLOGY}{}", study.acsn))
        )?;
    }
    if !clinical.is_empty() || !studies.is_empty() {
        out.push_str(
            "\n\nCek dulu di SATUSEHAT, hentikan service, lalu pilih:\n\
             \x20 sudah ada  : isi    (ID disimpan ke Khanza, tidak dikirim ulang)\n\
             \x20 belum ada  : lepas  (dikirim ulang)",
        );
    }
    Ok(out)
}

/// Data klinis yang sedang ditahan dengan kunci ini.
fn held(folder: &Path, key: &str) -> Result<(Journal, Record)> {
    let path = folder.join(CLINICAL_HISTORY);
    // Diperiksa dulu supaya kunci yang salah tidak membuat atau mengubah berkas.
    let record = delivery::read_history(&path)?
        .remove(key)
        .filter(Record::held)
        .with_context(|| {
            format!(
                "Tidak ada data ditahan dengan kunci itu di {}",
                folder.display()
            )
        })?;
    let record = Record {
        attempt: delivery::attempt_id(key),
        http_status: None,
        fhir_id: String::new(),
        issue: String::new(),
        ..record
    };
    Ok((Journal::open(&path)?, record))
}

const NEXT_ROUND: &str = "pada putaran berikutnya yang mencakup tanggal registrasinya. \
Untuk tanggal lama: sekali --modul satusehat --tanggal YYYY-MM-DD";

pub(super) fn release(folder: &Path, key: &str) -> Result<String> {
    if let Some(acsn) = key.strip_prefix(RADIOLOGY) {
        radiology::release_study(folder, acsn)?;
        return Ok(format!("Study {acsn} dilepas; diproses lagi {NEXT_ROUND}."));
    }
    let (mut journal, mut record) = held(folder, key)?;
    journal.write(&mut record, "DILEPAS")?;
    Ok(format!(
        "{} {} dilepas; dikirim ulang {NEXT_ROUND}.",
        record.no_rawat, record.label
    ))
}

pub(super) fn fill(folder: &Path, key: &str, id: &str) -> Result<String> {
    ensure!(
        !key.starts_with(RADIOLOGY),
        "ID radiologi tidak disimpan lewat perintah ini; gunakan tahan lepas"
    );
    // Kolom ID di Khanza varchar(40); ID SATUSEHAT berbentuk UUID.
    ensure!(
        (1..=40).contains(&id.len())
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.')
            && id.bytes().any(|b| b.is_ascii_digit()),
        "ID SATUSEHAT tidak valid (huruf, angka, titik, atau strip; paling panjang 40)"
    );
    let (mut journal, mut record) = held(folder, key)?;
    record.fhir_id = id.into();
    record.issue = MANUAL.into();
    journal.write(&mut record, "TERKIRIM_GAGAL_SIMPAN")?;
    Ok(format!(
        "{} {}: ID {id} akan disimpan ke Khanza {NEXT_ROUND}.\n\
         ID tidak dicocokkan ke SATUSEHAT; pastikan sudah benar.",
        record.no_rawat, record.label
    ))
}

#[cfg(test)]
mod tests;
