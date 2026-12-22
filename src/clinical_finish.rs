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
    let mut diagnoses = c
        .diagnoses
        .iter()
        .map(|d| (&d.id, &d.display, d.rank))
        .collect::<Vec<_>>();
    diagnoses.sort();
    let joined = json!([
        visit.id_encounter,
        c.end,
        c.status_lanjut,
        visit.tanggal,
        visit.jam,
        diagnoses
    ])
    .to_string();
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
                        "SELESAI" | "SUDAH_SELESAI" | "DITOLAK" | "ULANG_DIMINTA"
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
    ensure!(
        resource.is_object()
            && resource["resourceType"] == "Encounter"
            && resource["id"] == c.encounter,
        "Resource Encounter atau ID tidak cocok"
    );
    let already_finished = resource.get("status").and_then(Value::as_str) == Some("finished");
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
    if !already_finished
        && let Some(previous) = history.last_mut()
        && previous.pointer("/period").is_some()
    {
        previous["period"]["end"] = json!(end);
    }
    if !already_finished {
        history.push(json!({"status":"finished","period":{"start":end,"end":end}}));
    }
    if !resource.get("diagnosis").is_some_and(Value::is_array) {
        resource["diagnosis"] = json!([]);
    }
    let diagnoses = resource["diagnosis"]
        .as_array_mut()
        .context("diagnosis Encounter tidak valid")?;
    let mut ordered = c.diagnoses.clone();
    ordered.sort_by(|a, b| a.rank.cmp(&b.rank).then(a.id.cmp(&b.id)));
    let previous = diagnoses.clone();
    let mut merged = Vec::new();
    let mut owned = std::collections::HashSet::new();
    for d in ordered {
        let reference = format!("Condition/{}", d.id);
        if !owned.insert(reference.clone()) {
            continue;
        }
        let mut item=previous.iter().find(|v|v.pointer("/condition/reference").and_then(Value::as_str)==Some(reference.as_str())).cloned().unwrap_or_else(||json!({"use":{"coding":[{"system":"http://terminology.hl7.org/CodeSystem/diagnosis-role","code":"DD","display":"Discharge diagnosis"}]}}));
        item["condition"] = json!({"reference":reference,"display":d.display});
        merged.push(item);
    }
    // Pertahankan diagnosis remote lain; jangan menghapus resource yang dibuat pengirim lain.
    merged.extend(previous.into_iter().filter(|v| {
        !v.pointer("/condition/reference")
            .and_then(Value::as_str)
            .is_some_and(|r| owned.contains(r))
    }));
    for (i, item) in merged.iter_mut().enumerate() {
        item["rank"] = json!(i + 1);
    }
    *diagnoses = merged;
    Ok(resource)
}

/// Satu siklus memindai paling banyak 1.000 kunjungan lintas tanggal, dalam halaman 250.
/// Cursor persisten memberi giliran ke kunjungan lain; halaman gagal tidak dilewati.
pub(super) fn run_backlog(
    config: &crate::config::Config,
    api: &mut Api,
    folder: &Path,
) -> Result<()> {
    sweep_backlog(
        folder,
        |cursor| {
            let filter = format!(
                "rp.status_bayar='Sudah Bayar' AND COALESCE(e.id_encounter,'')<>'' AND rp.no_rawat>{} AND rp.tgl_registrasi<={}",
                database::text(cursor),
                database::text(&crate::schedule::now().date().to_string())
            );
            crate::satusehat::rows_where(config, &filter, "LIMIT 250")
        },
        |visits| run(config, api, visits, folder),
    )
}

fn sweep_backlog(
    folder: &Path,
    fetch: impl FnMut(&str) -> Result<Vec<Visit>>,
    mut send: impl FnMut(&[Visit]) -> Result<()>,
) -> Result<()> {
    // Halaman yang gagal tidak dilewati: Err menghentikan putaran tanpa memajukan cursor.
    crate::backlog::sweep(
        folder,
        "selesai-cursor.txt",
        crate::backlog::pages_from_env("SIMRS_SELESAI_HALAMAN", 4),
        fetch,
        |v| v.no_rawat.as_str(),
        |visits| send(visits).map(|()| crate::backlog::Page::Done),
    )
}

pub(super) fn command(config: &crate::config::Config, folder: &Path, args: &[&str]) -> Result<()> {
    if let ["ulang", no] = args {
        ensure!(!no.trim().is_empty(), "NO_RAWAT kosong");
        let path = folder.join("riwayat-selesai.jsonl");
        let old = journal(&path)?
            .remove(*no)
            .context("Tidak ada hasil selesai/ditolak untuk kunjungan ini")?;
        ensure!(
            old.status == "DITOLAK",
            "Ulang hanya untuk hasil DITOLAK; bukan status selesai"
        );
        append(
            &path,
            &Outcome {
                time: Utc::now().to_rfc3339(),
                status: "ULANG_DIMINTA".into(),
                ..old
            },
        )?;
        println!("{no}: retry diizinkan pada sapuan backlog berikutnya; tidak mengirim sekarang.");
        return Ok(());
    }
    ensure!(
        args == ["backlog"],
        "Pakai: selesai backlog | selesai ulang NO_RAWAT"
    );
    let Some(_lock) = database::acquire_lock(config, "simrs_gramedika_satusehat")? else {
        bail!("Pengirim SATUSEHAT lain masih aktif");
    };
    run_backlog(config, &mut Api::new(config)?, folder)
}

/// Unevaluated network failures propagate: PUT can safely be retried after GET on next pass.
fn finish_remote(
    c: &Candidate,
    visit: &Visit,
    mut request: impl FnMut(&str, &str, Option<&Value>) -> Result<(u16, Value)>,
) -> Result<(&'static str, u16, String)> {
    let path = format!("/Encounter/{}", c.encounter);
    let (http, resource) = request("GET", &path, None)?;
    if http != 200 {
        let status = match http {
            401 | 403 => "AUTENTIKASI_GAGAL",
            404 => "BELUM_ADA_REMOTE",
            400..=499 if http != 429 => "DITOLAK",
            _ => "LAYANAN_GAGAL",
        };
        return Ok((status, http, crate::satusehat::issue_summary(&resource)));
    }
    if matches!(
        resource["status"].as_str(),
        Some("cancelled" | "entered-in-error")
    ) {
        return Ok(("DITOLAK", http, "dibatalkan".into()));
    }
    // Sama dengan versi .NET: Encounter yang sudah finished di SATUSEHAT (oleh service
    // Khanza, GUI, atau putaran lain) tidak pernah ditulis ulang. Sapuan backlog membaca
    // seluruh riwayat, jadi PUT di sini akan mengubah massal Encounter lama.
    if resource["status"] == "finished" {
        return Ok(("SUDAH_SELESAI", http, String::new()));
    }
    let payload = match apply(resource.clone(), c, visit) {
        Ok(payload) => payload,
        Err(_) => {
            return Ok((
                "DITOLAK",
                http,
                "Payload/waktu/ID Encounter tidak valid; periksa data sumber".into(),
            ));
        }
    };
    let (http, body) = request("PUT", &path, Some(&payload))?;
    let status = match http {
        200..=299 => "SELESAI",
        401 | 403 => "AUTENTIKASI_GAGAL",
        400..=499 if http != 429 => "DITOLAK",
        _ => "LAYANAN_GAGAL",
    };
    Ok((
        status,
        http,
        if (200..300).contains(&http) {
            String::new()
        } else {
            crate::satusehat::issue_summary(&body)
        },
    ))
}
fn run(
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
    let mut rejected = 0usize;
    for visit in visits {
        if visit.status_bayar != "Sudah Bayar" || visit.id_encounter.is_empty() {
            waiting += 1;
            println!(
                "{} selesai menunggu: pembayaran atau ID Encounter belum tersedia",
                visit.no_rawat
            );
        }
    }
    for c in candidates {
        if crate::stopping() {
            break;
        }
        if c.status_lanjut == "Ranap" && c.end.is_empty() {
            waiting += 1;
            println!(
                "{} selesai menunggu: status pulang belum lengkap",
                c.no_rawat
            );
            continue;
        }
        if c.diagnoses.is_empty() {
            waiting += 1;
            println!(
                "{} selesai menunggu: belum ada ID Condition yang cocok",
                c.no_rawat
            );
            continue;
        }
        let Some(visit) = lookup.get(c.no_rawat.as_str()) else {
            continue;
        };
        let fp = fingerprint(&c, visit);
        // Selesai tetap selesai (seperti .NET): perubahan data lokal sesudahnya tidak
        // memicu GET/PUT ulang. Penolakan hanya diulang bila datanya berubah.
        if previous.get(&c.no_rawat).is_some_and(|o| {
            matches!(o.status.as_str(), "SELESAI" | "SUDAH_SELESAI")
                || (o.status == "DITOLAK" && o.fingerprint == fp)
        }) {
            if let Some(o) = previous.get(&c.no_rawat)
                && o.status == "DITOLAK"
            {
                rejected += 1;
                println!(
                    "{} selesai ditolak sebelumnya: HTTP {:?}, {}; pakai selesai ulang NO_RAWAT setelah koreksi",
                    c.no_rawat, o.http_status, o.issue
                );
            }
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
        let (status, http, issue) = finish_remote(&c, visit, |method, path, body| {
            api.request(method, path, body)
        })?;
        outcome.status = status.into();
        outcome.http_status = Some(http);
        outcome.issue = issue;
        if status == "SELESAI" {
            sent += 1;
        }
        outcome.time = Utc::now().to_rfc3339();
        append(&path, &outcome)?;
        if outcome.status == "DITOLAK" {
            rejected += 1;
        }
        println!(
            "{} Encounter selesai: {} HTTP {:?} {}",
            c.no_rawat, outcome.status, outcome.http_status, outcome.issue
        );
        if matches!(
            outcome.status.as_str(),
            "LAYANAN_GAGAL" | "AUTENTIKASI_GAGAL"
        ) {
            bail!("Pembaruan Encounter selesai gagal ({})", outcome.status);
        }
    }
    println!("Encounter selesai: {sent} diperbarui, {waiting} menunggu, {rejected} ditolak.");
    Ok(())
}

#[cfg(test)]
mod regression_tests {
    use super::*;
    fn visit() -> Visit {
        Visit {
            no_rawat: "UJI/1".into(),
            tanggal: "2026-10-01".into(),
            jam: "08:00:00".into(),
            status_lanjut: "Ranap".into(),
            kd_poli: "INT".into(),
            nama_pasien: "Buatan".into(),
            nik_pasien: String::new(),
            nama_dokter: String::new(),
            nik_dokter: String::new(),
            nama_poli: String::new(),
            id_lokasi: "loc".into(),
            id_encounter: "enc-1".into(),
            status_bayar: "Sudah Bayar".into(),
        }
    }
    fn candidate() -> Candidate {
        Candidate {
            no_rawat: "UJI/1".into(),
            encounter: "enc-1".into(),
            status_lanjut: "Ranap".into(),
            end: "2026-12-02 10:00:00".into(),
            diagnoses: vec![Diagnosis {
                id: "dx-1".into(),
                display: "Uji".into(),
                rank: 1,
            }],
        }
    }
    fn resource() -> Value {
        json!({"resourceType":"Encounter","id":"enc-1","status":"arrived","period":{"start":"2026-10-01T08:00:00+07:00"},"statusHistory":[{"status":"arrived","period":{"start":"2026-10-01T08:00:00+07:00"}}]})
    }
    #[test]
    fn old_admission_can_finish_with_actual_discharge_time() {
        let mut calls = Vec::new();
        let result = finish_remote(&candidate(), &visit(), |method, _, body| {
            calls.push(method.to_owned());
            if method == "GET" {
                Ok((200, resource()))
            } else {
                let p = body.unwrap();
                assert_eq!(p["status"], "finished");
                assert_eq!(p["period"]["end"], "2026-12-02T10:00:00+07:00");
                assert_eq!(
                    p["diagnosis"][0]["condition"]["reference"],
                    "Condition/dx-1"
                );
                Ok((200, json!({})))
            }
        })
        .unwrap();
        assert_eq!(result.0, "SELESAI");
        assert_eq!(calls, ["GET", "PUT"]);
    }
    #[test]
    fn missing_remote_can_be_retried_without_permanent_rejection() {
        assert_eq!(
            finish_remote(&candidate(), &visit(), |_, _, _| Ok((404, json!({}))))
                .unwrap()
                .0,
            "BELUM_ADA_REMOTE"
        );
    }
    #[test]
    fn rejection_keeps_expression_but_not_patient_diagnostics() {
        let result=finish_remote(&candidate(),&visit(),|m,_,_|if m=="GET"{Ok((200,resource()))}else{Ok((400,json!({"issue":[{"code":"value","expression":["Encounter.period.end"],"diagnostics":"RAHASIA PASIEN"}]})))}).unwrap();
        assert_eq!(result.0, "DITOLAK");
        assert!(result.2.contains("Encounter.period.end"));
        assert!(!result.2.contains("RAHASIA"));
    }
    #[test]
    fn finished_resource_is_not_put_twice() {
        let done = apply(resource(), &candidate(), &visit()).unwrap();
        let result = finish_remote(&candidate(), &visit(), |m, _, _| {
            assert_eq!(m, "GET");
            Ok((200, done.clone()))
        })
        .unwrap();
        assert_eq!(result.0, "SUDAH_SELESAI");
    }
    #[test]
    fn finished_remote_is_never_rewritten_even_if_local_data_differs() {
        let mut c = candidate();
        let done = apply(resource(), &c, &visit()).unwrap();
        c.diagnoses.push(Diagnosis {
            id: "dx-2".into(),
            display: "Uji 2".into(),
            rank: 2,
        });
        c.end = "2026-12-05 09:00:00".into();
        let result = finish_remote(&c, &visit(), |m, _, _| {
            assert_eq!(m, "GET", "Encounter finished tidak boleh di-PUT");
            Ok((200, done.clone()))
        })
        .unwrap();
        assert_eq!(result.0, "SUDAH_SELESAI");
    }
    #[test]
    fn khanza_finished_without_diagnosis_is_left_alone() {
        let mut khanza = resource();
        khanza["status"] = json!("finished");
        khanza["period"]["end"] = json!("2026-10-01T08:00:00+07:00");
        let result = finish_remote(&candidate(), &visit(), |m, _, _| {
            assert_eq!(m, "GET");
            Ok((200, khanza.clone()))
        })
        .unwrap();
        assert_eq!(result.0, "SUDAH_SELESAI");
    }
    #[test]
    fn wrong_encounter_id_never_puts() {
        let mut wrong = resource();
        wrong["id"] = json!("other");
        assert_eq!(
            finish_remote(&candidate(), &visit(), |m, _, _| {
                assert_eq!(m, "GET");
                Ok((200, wrong.clone()))
            })
            .unwrap()
            .0,
            "DITOLAK"
        );
    }
    #[test]
    fn fingerprint_is_stable_and_changes_with_rank_display() {
        let mut c = candidate();
        let first = fingerprint(&c, &visit());
        c.diagnoses[0].rank = 2;
        assert_ne!(fingerprint(&c, &visit()), first);
        c.diagnoses[0].rank = 1;
        c.diagnoses[0].display = "Koreksi".into();
        assert_ne!(fingerprint(&c, &visit()), first);
        c.diagnoses.push(Diagnosis {
            id: "dx-2".into(),
            display: "Uji".into(),
            rank: 3,
        });
        let fp = fingerprint(&c, &visit());
        c.diagnoses.reverse();
        assert_eq!(fingerprint(&c, &visit()), fp);
    }
    #[test]
    fn explicit_retry_overrides_rejection_in_journal() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("history.jsonl");
        let mut o = Outcome {
            time: String::new(),
            no_rawat: "UJI/1".into(),
            status: "DITOLAK".into(),
            http_status: Some(400),
            fingerprint: "same".into(),
            issue: String::new(),
        };
        append(&path, &o).unwrap();
        o.status = "ULANG_DIMINTA".into();
        append(&path, &o).unwrap();
        assert_eq!(journal(&path).unwrap()["UJI/1"].status, "ULANG_DIMINTA");
    }
}

#[cfg(test)]
mod backlog_cursor_tests {
    use super::*;
    fn page(last: &str) -> Vec<Visit> {
        let v = Visit {
            no_rawat: last.into(),
            tanggal: "2026-01-01".into(),
            jam: "08:00:00".into(),
            status_lanjut: "Ralan".into(),
            kd_poli: String::new(),
            nama_pasien: String::new(),
            nik_pasien: String::new(),
            nama_dokter: String::new(),
            nik_dokter: String::new(),
            nama_poli: String::new(),
            id_lokasi: String::new(),
            id_encounter: "enc".into(),
            status_bayar: "Sudah Bayar".into(),
        };
        vec![v; 250]
    }
    #[test]
    fn failed_page_does_not_advance_persistent_cursor() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("selesai-cursor.txt");
        fs::write(&path, "before").unwrap();
        let result = sweep_backlog(
            temp.path(),
            |c| {
                assert_eq!(c, "before");
                Ok(page("after"))
            },
            |_| anyhow::bail!("koneksi putus"),
        );
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "before");
    }
    #[test]
    fn batch_is_bounded_and_resumes_after_last_successful_page() {
        let temp = tempfile::tempdir().unwrap();
        let mut fetched = 0;
        sweep_backlog(
            temp.path(),
            |cursor| {
                assert_eq!(
                    cursor,
                    if fetched == 0 {
                        String::new()
                    } else {
                        format!("p{fetched}")
                    }
                );
                fetched += 1;
                Ok(page(&format!("p{fetched}")))
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(fetched, 4);
        assert_eq!(
            fs::read_to_string(temp.path().join("selesai-cursor.txt")).unwrap(),
            "p4"
        );
        sweep_backlog(
            temp.path(),
            |cursor| {
                assert_eq!(cursor, "p4");
                Ok(Vec::new())
            },
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(temp.path().join("selesai-cursor.txt")).unwrap(),
            ""
        );
    }
}
