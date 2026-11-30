macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }
macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    bpjs,
    config::{AP, Config},
    database,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;

const ROOMS: &str =
    "SELECT HEX(CONVERT(m.kode_kelas_aplicare USING utf8mb4)),
       HEX(CONVERT(m.kd_bangsal USING utf8mb4)), HEX(CONVERT(IFNULL(b.nm_bangsal, '') USING utf8mb4)),
       COUNT(k.kd_kamar), COUNT(CASE WHEN k.status = 'KOSONG' THEN k.kd_kamar END)
FROM aplicare_ketersediaan_kamar m
INNER JOIN bangsal b ON b.kd_bangsal = m.kd_bangsal
LEFT JOIN kamar k ON k.kd_bangsal = m.kd_bangsal AND k.kelas = m.kelas AND k.statusdata = '1'
GROUP BY m.kode_kelas_aplicare, m.kd_bangsal, m.kelas, b.nm_bangsal
ORDER BY m.kd_bangsal, m.kode_kelas_aplicare";

struct Room {
    class: String,
    code: String,
    name: String,
    capacity: u64,
    available: u64,
}

fn from_hex(text: &str) -> Result<String> {
    ensure!(
        text.is_ascii() && text.len().is_multiple_of(2),
        "Kolom HEX tidak valid"
    );
    let bytes = (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(String::from_utf8(bytes)?)
}

fn rooms(result: &str) -> Result<Vec<Room>> {
    result
        .lines()
        .map(|line| {
            let fields: Vec<_> = line.split('\t').collect();
            let [class, code, name, capacity, available] = fields.as_slice() else {
                bail!("Format hasil query kamar tidak valid");
            };
            Ok(Room {
                class: from_hex(class)?,
                code: from_hex(code)?,
                name: from_hex(name)?,
                capacity: capacity.parse()?,
                available: available.parse()?,
            })
        })
        .collect()
}

pub fn run(config: &Config, simulate: bool) -> Result<()> {
    let account = bpjs::Account::load(config, AP)?;
    let result = database::query(
        config,
        &format!("SELECT HEX(IFNULL(kode_ppk, '')) FROM setting LIMIT 1;\n{ROOMS}"),
    )?;
    let (provider, rows) = result.split_once('\n').context("Kode PPK tidak tersedia")?;
    let provider = from_hex(provider.trim_end_matches('\r'))?;
    let provider = provider.trim();
    ensure!(
        !provider.is_empty() && provider.bytes().all(|b| b.is_ascii_alphanumeric()),
        "Kode PPK pada tabel setting tidak valid"
    );
    let rooms = rooms(rows)?;
    if simulate {
        for room in &rooms {
            println!(
                "SIMULASI {} ({}): kapasitas {}, tersedia {}",
                room.code, room.class, room.capacity, room.available
            );
        }
        println!("Simulasi Aplicare selesai. {} baris kamar.", rooms.len());
        return Ok(());
    }
    let path = format!("/rest/bed/update/{provider}");
    let mut sent = 0;
    let mut failed = 0;
    for room in &rooms {
        if crate::stopping() {
            break;
        }
        let payload = json!({
            "kodekelas": room.class, "koderuang": room.code, "namaruang": room.name,
            "kapasitas": room.capacity.to_string(), "tersedia": room.available.to_string(),
            "tersediapria": room.available.to_string(), "tersediawanita": room.available.to_string(),
            "tersediapriawanita": room.available.to_string()
        });
        let (status, body) = bpjs::post(&account, &path, &payload, Duration::from_secs(15))?;
        let accepted = (200..300).contains(&status)
            && serde_json::from_str::<Value>(&body)
                .ok()
                .and_then(|body| {
                    body.pointer("/metadata/message")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .map(str::to_owned)
                })
                .as_deref()
                == Some("Data berhasil diupdate.");
        if accepted {
            sent += 1;
        } else {
            failed += 1;
            eprintln!(
                "BPJS menolak ruang {} ({}) — HTTP {status}",
                room.code, room.class
            );
            if matches!(status, 401 | 403 | 429 | 500..=599) {
                break;
            }
        }
    }
    println!(
        "Aplicare memperbarui {sent} dari {} baris kamar",
        rooms.len()
    );
    ensure!(failed == 0, "Pembaruan Aplicare gagal pada {failed} baris");
    Ok(())
}
