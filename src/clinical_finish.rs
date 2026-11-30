macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    database,
    satusehat::{Api, Visit},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDateTime, TimeZone, Utc};
use chrono_tz::Asia::Jakarta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
};

#[derive(Clone)]
struct Diagnosis {
    id: String,
    display: String,
    rank: i64,
}
#[derive(Clone)]
struct Candidate {
    no_rawat: String,
    encounter: String,
    status_lanjut: String,
    end: String,
    diagnoses: Vec<Diagnosis>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Outcome {
    time: String,
    no_rawat: String,
    status: String,
    http_status: Option<u16>,
    fingerprint: String,
    issue: String,
}

fn hx(expr: &str) -> String {
    format!("HEX(COALESCE(CAST(({expr}) AS CHAR),''))")
}
fn decode(line: &str, n: usize) -> Result<Vec<String>> {
    let cells = line.split('\t').collect::<Vec<_>>();
    ensure!(
        cells.len() == n,
        "Hasil query Encounter selesai tidak valid"
    );
    cells.into_iter().map(database::from_hex).collect()
}

fn read(config: &crate::config::Config, visits: &[Visit]) -> Result<Vec<Candidate>> {
    let eligible = visits
        .iter()
        .filter(|v| v.status_bayar == "Sudah Bayar" && !v.id_encounter.is_empty())
        .map(|v| v.no_rawat.clone())
        .collect::<Vec<_>>();
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let visit_cols = [
        "rp.no_rawat",
        "rp.status_lanjut",
        "IFNULL((SELECT CONCAT(n.tanggal,' ',n.jam) FROM nota_jalan n WHERE n.no_rawat=rp.no_rawat LIMIT 1),'')",
        "IFNULL((SELECT CONCAT(k.tgl_keluar,' ',k.jam_keluar) FROM kamar_inap k WHERE k.no_rawat=rp.no_rawat AND k.stts_pulang NOT IN ('-','Pindah Kamar') AND k.tgl_keluar>'1000-01-01' ORDER BY k.tgl_keluar DESC,k.jam_keluar DESC LIMIT 1),'')",
    ];
    let dx_cols = [
        "d.no_rawat",
        "s.id_condition",
        "IFNULL(p.nm_penyakit,'')",
        "d.prioritas",
    ];
    let lookup = visits
        .iter()
        .map(|v| (v.no_rawat.as_str(), v))
        .collect::<HashMap<_, _>>();
    let mut result = Vec::new();
    for chunk in eligible.chunks(250) {
        let ids = chunk
            .iter()
            .map(|v| database::text(v))
            .collect::<Vec<_>>()
            .join(",");
        let sql = format!(
            "SELECT {} FROM reg_periksa rp WHERE rp.no_rawat IN ({ids})",
            visit_cols
                .iter()
                .map(|x| hx(x))
                .collect::<Vec<_>>()
                .join(",")
        );
        let mut ends = HashMap::<String, (String, String, String)>::new();
        for line in database::query(config, &sql)?
            .lines()
            .filter(|x| !x.is_empty())
        {
            let r = decode(line, 4)?;
            ends.insert(r[0].clone(), (r[1].clone(), r[2].clone(), r[3].clone()));
        }
        let dx_sql = format!(
            "SELECT {} FROM diagnosa_pasien d JOIN satu_sehat_condition s ON s.no_rawat=d.no_rawat AND s.kd_penyakit=d.kd_penyakit AND s.status=d.status LEFT JOIN penyakit p ON p.kd_penyakit=d.kd_penyakit WHERE d.no_rawat IN ({ids})",
            dx_cols.iter().map(|x| hx(x)).collect::<Vec<_>>().join(",")
        );
        let mut diagnoses = HashMap::<String, Vec<Diagnosis>>::new();
        for line in database::query(config, &dx_sql)?
            .lines()
            .filter(|x| !x.is_empty())
        {
            let r = decode(line, 4)?;
            if !r[1].is_empty() {
                diagnoses.entry(r[0].clone()).or_default().push(Diagnosis {
                    id: r[1].clone(),
                    display: r[2].clone(),
                    rank: r[3].parse().unwrap_or(i64::MAX),
                });
            }
        }
        for no in chunk {
            let Some(v) = lookup.get(no.as_str()) else {
                continue;
            };
            let Some((status, ralan_end, ranap_end)) = ends.get(no) else {
                continue;
            };
            let end = if status == "Ranap" {
                ranap_end
            } else {
                ralan_end
            };
            let diagnosis = diagnoses.remove(no).unwrap_or_default();
            if diagnosis.is_empty() {
                continue;
            }
            result.push(Candidate {
                no_rawat: no.clone(),
                encounter: v.id_encounter.clone(),
                status_lanjut: status.clone(),
                end: end.clone(),
                diagnoses: diagnosis,
            });
        }
    }
    Ok(result)
}

fn local_time(value: &str) -> Result<String> {
    let parsed = NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
        .context("Waktu selesai Encounter tidak valid")?;
    Ok(Jakarta
        .from_local_datetime(&parsed)
        .single()
        .context("Waktu selesai Encounter ambigu")?
        .to_rfc3339())
}

fn fingerprint(c: &Candidate, visit: &Visit) -> String {
    let joined = std::iter::once(visit.id_encounter.as_str())
        .chain(std::iter::once(c.end.as_str()))
        .chain(c.diagnoses.iter().map(|d| d.id.as_str()))
        .collect::<Vec<_>>()
        .join("|");
    Sha256::digest(joined.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<String>()[..16]
        .to_owned()
}

fn journal(path: &Path) -> Result<HashMap<String, Outcome>> {
    let mut out = HashMap::new();
    match fs::File::open(path) {
        Ok(f) => {
            for line in BufReader::new(f).lines() {
                if let Ok(value) = serde_json::from_str::<Outcome>(&line?)
                    && matches!(
                        value.status.as_str(),
                        "SELESAI" | "SUDAH_SELESAI" | "DITOLAK"
                    )
                {
                    out.insert(value.no_rawat.clone(), value);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(out)
}

fn append(path: &Path, row: &Outcome) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut f = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut f, row)?;
    f.write_all(b"\n")?;
    f.sync_data()?;
    Ok(())
}

fn apply(mut resource: Value, c: &Candidate, visit: &Visit) -> Result<Value> {
    let start = resource
        .pointer("/period/start")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or(local_time(&format!("{} {}", visit.tanggal, visit.jam))?);
    let end = if c.end.is_empty() {
        format!("{} {}", visit.tanggal, visit.jam)
    } else {
        c.end.clone()
    };
    let mut end = local_time(&end)?;
    if let (Ok(a), Ok(b)) = (
        chrono::DateTime::parse_from_rfc3339(&start),
        chrono::DateTime::parse_from_rfc3339(&end),
    ) && b < a
    {
        end = start.clone();
    }
    resource["status"] = json!("finished");
    resource["period"] = json!({"start":start,"end":end});
    if !resource.get("statusHistory").is_some_and(Value::is_array) {
        resource["statusHistory"] = json!([]);
    }
    let history = resource["statusHistory"]
        .as_array_mut()
        .context("statusHistory Encounter tidak valid")?;
    if let Some(previous) = history.last_mut()
        && previous.pointer("/period").is_some()
    {
        previous["period"]["end"] = json!(end);
    }
    history.push(json!({"status":"finished","period":{"start":end,"end":end}}));
    if !resource.get("diagnosis").is_some_and(Value::is_array) {
        resource["diagnosis"] = json!([]);
    }
    let diagnoses = resource["diagnosis"]
        .as_array_mut()
        .context("diagnosis Encounter tidak valid")?;
    let present = diagnoses
        .iter()
        .filter_map(|d| d.pointer("/condition/reference").and_then(Value::as_str))
        .map(str::to_owned)
        .collect::<std::collections::HashSet<_>>();
    let mut ordered = c.diagnoses.clone();
    ordered.sort_by_key(|d| d.rank);
    for d in ordered {
        if present.contains(&format!("Condition/{}", d.id)) {
            continue;
        }
        let rank = diagnoses.len() + 1;
        diagnoses.push(json!({"condition":{"reference":format!("Condition/{}",d.id),"display":d.display},"use":{"coding":[{"system":"http://terminology.hl7.org/CodeSystem/diagnosis-role","code":"DD","display":"Discharge diagnosis"}]},"rank":rank}));
    }
    Ok(resource)
}

pub fn run(
    config: &crate::config::Config,
    api: &mut Api,
    visits: &[Visit],
    folder: &Path,
) -> Result<()> {
    let candidates = read(config, visits)?;
    let previous = journal(&folder.join("riwayat-selesai.jsonl"))?;
    let lookup = visits
        .iter()
        .map(|v| (v.no_rawat.as_str(), v))
        .collect::<HashMap<_, _>>();
    let path = folder.join("riwayat-selesai.jsonl");
    let mut sent = 0usize;
    let mut waiting = 0usize;
    for c in candidates {
        if crate::stopping() {
            break;
        }
        if c.status_lanjut == "Ranap" && c.end.is_empty() {
            waiting += 1;
            continue;
        }
        let Some(visit) = lookup.get(c.no_rawat.as_str()) else {
            continue;
        };
        let fp = fingerprint(&c, visit);
        if previous.get(&c.no_rawat).is_some_and(|o| {
            matches!(o.status.as_str(), "SELESAI" | "SUDAH_SELESAI")
                || (o.status == "DITOLAK" && o.fingerprint == fp)
        }) {
            continue;
        }
        let mut outcome = Outcome {
            time: Utc::now().to_rfc3339(),
            no_rawat: c.no_rawat.clone(),
            status: "MULAI".into(),
            http_status: None,
            fingerprint: fp.clone(),
            issue: String::new(),
        };
        append(&path, &outcome)?;
        let (status, resource) =
            api.request("GET", &format!("/Encounter/{}", c.encounter), None)?;
        if status != 200 {
            outcome.status = if matches!(status, 401 | 403) {
                "AUTENTIKASI_GAGAL".into()
            } else if (400..500).contains(&status) && status != 429 {
                "DITOLAK".into()
            } else {
                "LAYANAN_GAGAL".into()
            };
            outcome.http_status = Some(status);
            append(&path, &outcome)?;
            if matches!(
                outcome.status.as_str(),
                "LAYANAN_GAGAL" | "AUTENTIKASI_GAGAL"
            ) {
                bail!("Baca Encounter gagal (HTTP {status})");
            }
            continue;
        }
        if resource.get("status").and_then(Value::as_str) == Some("finished") {
            outcome.status = "SUDAH_SELESAI".into();
        } else if matches!(
            resource.get("status").and_then(Value::as_str),
            Some("cancelled" | "entered-in-error")
        ) {
            outcome.status = "DITOLAK".into();
            outcome.issue = "dibatalkan".into();
        } else {
            let payload = apply(resource, &c, visit)?;
            let (http, _) = api.request(
                "PUT",
                &format!("/Encounter/{}", c.encounter),
                Some(&payload),
            )?;
            outcome.http_status = Some(http);
            outcome.status = if (200..300).contains(&http) {
                sent += 1;
                "SELESAI".into()
            } else if matches!(http, 401 | 403) {
                "AUTENTIKASI_GAGAL".into()
            } else if (400..500).contains(&http) && http != 429 {
                "DITOLAK".into()
            } else {
                "LAYANAN_GAGAL".into()
            };
        }
        outcome.time = Utc::now().to_rfc3339();
        append(&path, &outcome)?;
        if matches!(
            outcome.status.as_str(),
            "LAYANAN_GAGAL" | "AUTENTIKASI_GAGAL"
        ) {
            bail!("Pembaruan Encounter selesai gagal ({})", outcome.status);
        }
    }
    println!("Encounter selesai: {sent} diperbarui, {waiting} menunggu status pulang.");
    Ok(())
}

#[cfg(test)]
mod tests;
