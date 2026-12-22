use crate::{
    database,
    delivery::{self, IdStore, ParentCode, Prepared, Sender},
    satusehat::{Api, NIK_SYSTEM, Visit},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDate, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

#[derive(Clone)]
struct Item {
    group: &'static str,
    label: &'static str,
    resource: &'static str,
    table: &'static str,
    id_col: &'static str,
    no: String,
    status: String,
    code: String,
    date: String,
    time: String,
    value: String,
    staff_nik: String,
    staff_name: String,
    complaint: String,
    examination: String,
    id: String,
    priority: i32,
    /// Diagnosa: kode induk WHO dan namanya, dipakai bila SATUSEHAT tidak mengenal `code`
    /// (mis. R10.49 dari ICD-10 IM menjadi R10.4). Kosong bila tidak ada.
    parent_code: String,
    parent_name: String,
}
#[derive(Clone, Copy)]
struct Vital {
    column: &'static str,
    label: &'static str,
    suffix: &'static str,
    code: &'static str,
    display: &'static str,
    unit: Option<&'static str>,
    ucum: &'static str,
    ranap: bool,
}
const VITALS: [Vital; 10] = [
    Vital {
        column: "suhu_tubuh",
        label: "Suhu",
        suffix: "suhu",
        code: "8310-5",
        display: "Body temperature",
        unit: Some("degree Celsius"),
        ucum: "Cel",
        ranap: true,
    },
    Vital {
        column: "nadi",
        label: "Nadi",
        suffix: "nadi",
        code: "8867-4",
        display: "Heart rate",
        unit: Some("beats/minute"),
        ucum: "/min",
        ranap: true,
    },
    Vital {
        column: "respirasi",
        label: "Respirasi",
        suffix: "respirasi",
        code: "9279-1",
        display: "Respiratory rate",
        unit: Some("breaths/minute"),
        ucum: "/min",
        ranap: true,
    },
    Vital {
        column: "tensi",
        label: "Tensi",
        suffix: "tensi",
        code: "35094-2",
        display: "Blood pressure panel",
        unit: None,
        ucum: "",
        ranap: true,
    },
    Vital {
        column: "spo2",
        label: "SpO2",
        suffix: "spo2",
        code: "59408-5",
        display: "Oxygen saturation",
        unit: Some("percent saturation"),
        ucum: "%",
        ranap: true,
    },
    Vital {
        column: "gcs",
        label: "GCS",
        suffix: "gcs",
        code: "9269-2",
        display: "Glasgow coma score total",
        unit: None,
        ucum: "{score}",
        ranap: true,
    },
    Vital {
        column: "kesadaran",
        label: "Kesadaran",
        suffix: "kesadaran",
        code: "67775-7",
        display: "Level of responsiveness",
        unit: None,
        ucum: "",
        ranap: true,
    },
    Vital {
        column: "tinggi",
        label: "Tinggi badan",
        suffix: "tb",
        code: "8302-2",
        display: "Body height",
        unit: Some("centimeter"),
        ucum: "cm",
        ranap: true,
    },
    Vital {
        column: "berat",
        label: "Berat badan",
        suffix: "bb",
        code: "29463-7",
        display: "Body Weight",
        unit: Some("kilogram"),
        ucum: "kg",
        ranap: true,
    },
    Vital {
        column: "lingkar_perut",
        label: "Lingkar perut",
        suffix: "lp",
        code: "8280-0",
        display: "Waist Circumference at umbilicus by Tape measure",
        unit: Some("centimeter"),
        ucum: "cm",
        ranap: false,
    },
];

/// Tabel Khanza tempat ID Observation tiap tanda vital disimpan.
fn vital_table(suffix: &str) -> &'static str {
    match suffix {
        "suhu" => "satu_sehat_observationttvsuhu",
        "nadi" => "satu_sehat_observationttvnadi",
        "respirasi" => "satu_sehat_observationttvrespirasi",
        "tensi" => "satu_sehat_observationttvtensi",
        "spo2" => "satu_sehat_observationttvspo2",
        "gcs" => "satu_sehat_observationttvgcs",
        "kesadaran" => "satu_sehat_observationttvkesadaran",
        "tb" => "satu_sehat_observationttvtb",
        "bb" => "satu_sehat_observationttvbb",
        "lp" => "satu_sehat_observationttvlp",
        _ => unreachable!("tanda vital tanpa tabel"),
    }
}

fn list(values: &[String]) -> String {
    values
        .iter()
        .map(|v| database::text(v))
        .collect::<Vec<_>>()
        .join(",")
}
fn hex(s: &str) -> Result<String> {
    database::from_hex(s)
}
fn fields(line: &str, n: usize) -> Result<Vec<String>> {
    let raw = line.split('\t').collect::<Vec<_>>();
    ensure!(raw.len() == n, "Kolom kueri resource klinis tidak sesuai");
    raw.iter().map(|s| hex(s)).collect()
}
fn date_time(date: &str, time: &str) -> String {
    let Ok(d) = NaiveDate::parse_from_str(date, "%Y-%m-%d") else {
        return String::new();
    };
    let Ok(t) = NaiveTime::parse_from_str(time, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(time, "%H:%M"))
    else {
        return String::new();
    };
    let local = d.and_time(t);
    let zone: Tz = "Asia/Jakarta".parse().unwrap();
    zone.from_local_datetime(&local)
        .single()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&local))
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}
fn read(config: &crate::config::Config, visits: &[Visit]) -> Result<Vec<Item>> {
    let mut out = Vec::new();
    if visits.is_empty() {
        return Ok(out);
    }
    for chunk in visits.chunks(250) {
        let sql_ids = list(&chunk.iter().map(|v| v.no_rawat.clone()).collect::<Vec<_>>());
        let sql = format!(
            r#"SELECT HEX(d.no_rawat),HEX(d.status),HEX(d.kd_penyakit),HEX(IFNULL(r.nm_penyakit,'')),HEX(CAST(d.prioritas AS CHAR)),HEX(IFNULL(s.id_condition,'')),HEX(IFNULL(i.kd_penyakit,'')),HEX(IFNULL(i.nm_penyakit,''))
            FROM diagnosa_pasien d LEFT JOIN penyakit r ON r.kd_penyakit=d.kd_penyakit
            LEFT JOIN satu_sehat_condition s ON s.no_rawat=d.no_rawat AND s.kd_penyakit=d.kd_penyakit AND s.status=d.status
            LEFT JOIN penyakit i ON i.kd_penyakit=CASE WHEN LENGTH(d.kd_penyakit)>5 THEN SUBSTR(d.kd_penyakit,1,5) WHEN LENGTH(d.kd_penyakit)=5 AND TRIM(r.nm_penyakit) LIKE '%(IM)' THEN SUBSTR(d.kd_penyakit,1,3) END AND TRIM(i.nm_penyakit) NOT LIKE '%(IM)'
            WHERE d.no_rawat IN ({sql_ids})"#
        );
        for row in database::query(config, &sql)?
            .lines()
            .filter(|l| !l.is_empty())
        {
            let c = fields(row, 8)?;
            out.push(Item {
                group: "Diagnosa",
                label: "Diagnosa",
                resource: "Condition",
                table: "satu_sehat_condition",
                id_col: "id_condition",
                no: c[0].clone(),
                status: c[1].clone(),
                code: c[2].clone(),
                date: String::new(),
                time: String::new(),
                value: c[3].clone(),
                staff_nik: String::new(),
                staff_name: String::new(),
                complaint: String::new(),
                examination: String::new(),
                id: c[5].clone(),
                priority: c[4].parse().unwrap_or(1),
                parent_code: c[6].trim().into(),
                parent_name: c[7].trim().into(),
            });
        }
        let sql = format!(
            r#"SELECT HEX(d.no_rawat),HEX(d.status),HEX(d.kode),HEX(IFNULL(r.deskripsi_panjang,'')),HEX(CAST(d.prioritas AS CHAR)),HEX(IFNULL(s.id_procedure,''))
            FROM prosedur_pasien d LEFT JOIN icd9 r ON r.kode=d.kode LEFT JOIN satu_sehat_procedure s ON s.no_rawat=d.no_rawat AND s.kode=d.kode AND s.status=d.status WHERE d.no_rawat IN ({sql_ids})"#
        );
        for row in database::query(config, &sql)?
            .lines()
            .filter(|l| !l.is_empty())
        {
            let c = fields(row, 6)?;
            out.push(Item {
                group: "Tindakan",
                label: "Tindakan",
                resource: "Procedure",
                table: "satu_sehat_procedure",
                id_col: "id_procedure",
                no: c[0].clone(),
                status: c[1].clone(),
                code: c[2].clone(),
                date: String::new(),
                time: String::new(),
                value: c[3].clone(),
                staff_nik: String::new(),
                staff_name: String::new(),
                complaint: String::new(),
                examination: String::new(),
                id: c[5].clone(),
                priority: c[4].parse().unwrap_or(1),
                parent_code: String::new(),
                parent_name: String::new(),
            });
        }
        let mut kinds: Vec<(
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            &'static str,
            bool,
        )> = vec![
            (
                "Rencana tindak lanjut",
                "CarePlan",
                "satu_sehat_careplan",
                "id_careplan",
                "rtl",
                "",
                true,
            ),
            (
                "Kesan klinis",
                "ClinicalImpression",
                "satu_sehat_clinicalimpression",
                "id_clinicalimpression",
                "penilaian",
                "impression",
                true,
            ),
        ];
        for v in VITALS {
            kinds.push((
                v.label,
                "Observation",
                vital_table(v.suffix),
                "id_observation",
                v.column,
                "vital",
                v.ranap,
            ));
        }
        for (label, resource, table, id_col, column, kind, ranap_too) in kinds {
            let statuses: &[&str] = if column.is_empty() {
                &[""]
            } else if ranap_too {
                &["Ralan", "Ranap"]
            } else {
                &["Ralan"]
            };
            for status in statuses {
                let source_status = if status.is_empty() { "Ralan" } else { *status };
                let id_name = id_col;
                let extra = if kind == "impression" {
                    "HEX(IFNULL(x.keluhan,'')),HEX(IFNULL(x.pemeriksaan,''))"
                } else {
                    "'', ''"
                };
                let sql = format!(
                    "SELECT HEX(x.no_rawat),HEX('{source_status}'),HEX(IFNULL(DATE_FORMAT(x.tgl_perawatan,'%Y-%m-%d'),'')),HEX(IFNULL(TIME_FORMAT(x.jam_rawat,'%H:%i:%s'),'')),HEX(IFNULL(x.{column},'')),HEX(IFNULL(pg.no_ktp,'')),HEX(IFNULL(pg.nama,'')),{extra},HEX(IFNULL(s.{id_name},'')) FROM pemeriksaan_{} x LEFT JOIN pegawai pg ON pg.nik=x.nip LEFT JOIN {} s ON s.no_rawat=x.no_rawat AND s.tgl_perawatan=x.tgl_perawatan AND s.jam_rawat=x.jam_rawat AND s.status='{source_status}' WHERE x.no_rawat IN ({sql_ids}) AND TRIM(IFNULL(x.{column},'')) NOT IN ('','-')",
                    source_status.to_lowercase(),
                    table
                );
                for row in database::query(config, &sql)?
                    .lines()
                    .filter(|l| !l.is_empty())
                {
                    let c = fields(row, 10)?;
                    out.push(Item {
                        group: if resource == "Observation" {
                            "Tanda vital"
                        } else if resource == "CarePlan" {
                            "CarePlan"
                        } else {
                            "Kesan klinis"
                        },
                        label,
                        resource,
                        table,
                        id_col,
                        no: c[0].clone(),
                        status: c[1].clone(),
                        code: if kind == "vital" {
                            column.into()
                        } else {
                            String::new()
                        },
                        date: c[2].clone(),
                        time: c[3].clone(),
                        value: c[4].clone(),
                        staff_nik: c[5].trim().into(),
                        staff_name: c[6].clone(),
                        complaint: c[7].clone(),
                        examination: c[8].clone(),
                        id: c[9].clone(),
                        priority: 1,
                        parent_code: String::new(),
                        parent_name: String::new(),
                    });
                }
            }
        }
    }
    Ok(out)
}

fn coding(system: &str, code: &str, display: &str) -> Value {
    json!({"coding":[{"system":system,"code":code,"display":display}]})
}
fn clean_text(v: &str) -> String {
    v.trim()
        .replace("\r\n", "<br>")
        .replace(['\r', '\n'], "<br>")
        .replace('\t', " ")
}
fn visit_map(visits: &[Visit]) -> HashMap<String, &Visit> {
    visits.iter().map(|v| (v.no_rawat.clone(), v)).collect()
}
/// Kolom kunci tabel Khanza yang menyimpan ID satu data.
fn key_columns(item: &Item) -> Vec<(&'static str, &str)> {
    let mut keys = vec![("no_rawat", item.no.as_str())];
    match item.group {
        "Diagnosa" => keys.push(("kd_penyakit", &item.code)),
        "Tindakan" => keys.push(("kode", &item.code)),
        _ => keys.extend([
            ("tgl_perawatan", item.date.as_str()),
            ("jam_rawat", item.time.as_str()),
        ]),
    }
    keys.push(("status", &item.status));
    keys
}
/// Kunci riwayat kirim, sama dengan versi .NET.
fn journal_key(item: &Item) -> String {
    std::iter::once(item.table)
        .chain(key_columns(item).into_iter().map(|(_, value)| value))
        .collect::<Vec<_>>()
        .join("|")
}
/// Isi yang menentukan sidik data, urutannya sama dengan versi .NET.
fn fingerprint_content(item: &Item, v: &Visit, org: &str) -> String {
    // Versi .NET tidak mengisi kode untuk data pemeriksaan.
    let code = match item.group {
        "Diagnosa" | "Tindakan" => item.code.as_str(),
        _ => "",
    };
    let mut content = [
        v.nik_pasien.as_str(),
        &v.id_encounter,
        item.staff_nik.trim(),
        code,
        item.value.trim(),
        &item.complaint,
        &item.examination,
        org,
    ]
    .join("|");
    if item.code == "kesadaran" {
        content.push_str("|format-2");
    }
    // Diagnosa yang dulu ditolak sebelum ada cadangan kode induk mendapat satu kesempatan lagi.
    if has_parent(item) {
        content.push_str("|induk-v1");
    }
    content
}
/// Diagnosa yang punya kode induk WHO berbeda dan bernama.
fn has_parent(item: &Item) -> bool {
    item.group == "Diagnosa"
        && !item.parent_code.is_empty()
        && !item.parent_name.is_empty()
        && item.parent_code != item.code
}
/// Diagnosa yang diterima SATUSEHAT memakai kode induk, menurut catatan kirimnya.
fn accepted_as(item: &Item, issue: Option<&str>) -> Item {
    let mut stored = item.clone();
    if let Some(note) = issue.and_then(|i| i.strip_prefix(delivery::PARENT_ISSUE))
        && let Some((original, parent)) = note.split_once('>')
        && original == item.code
        && parent == item.parent_code
        && !item.parent_name.is_empty()
    {
        stored.code = item.parent_code.clone();
        stored.value = item.parent_name.clone();
    }
    stored
}
fn save(config: &crate::config::Config, item: &Item, id: &str) -> Result<()> {
    let (mut columns, mut values): (Vec<_>, Vec<_>) = key_columns(item)
        .into_iter()
        .map(|(column, value)| (column, database::text(value)))
        .unzip();
    columns.push(item.id_col);
    values.push(database::text(id));
    database::execute(
        config,
        &format!(
            "INSERT INTO {} ({}) VALUES ({})",
            item.table,
            columns.join(","),
            values.join(",")
        ),
    )
}
struct Store<'a> {
    config: &'a crate::config::Config,
    item: &'a Item,
}
impl IdStore for Store<'_> {
    fn existing(&self) -> Result<String> {
        let conditions = key_columns(self.item)
            .into_iter()
            .map(|(column, value)| format!("{column}={}", database::text(value)))
            .collect::<Vec<_>>()
            .join(" AND ");
        Ok(database::query(
            self.config,
            &format!(
                "SELECT IFNULL({},'') FROM {} WHERE {conditions}",
                self.item.id_col, self.item.table
            ),
        )?
        .trim()
        .to_owned())
    }
    fn save(&self, id: &str) -> Result<()> {
        save(self.config, self.item, id)
    }
}
fn quantity(value: &str) -> Option<f64> {
    value.trim().replace(',', ".").parse().ok()
}
fn positive(value: &str) -> Option<f64> {
    quantity(value).filter(|n| n.is_finite() && *n > 0.0)
}
fn payload(
    item: &Item,
    v: &Visit,
    patient: &str,
    practitioner: &str,
    org: &str,
    condition: Option<&Item>,
) -> Result<Value> {
    let encounter = format!("Encounter/{}", v.id_encounter);
    let when = if item.date.is_empty() {
        date_time(&v.tanggal, &v.jam)
    } else {
        date_time(&item.date, &item.time)
    };
    let patient_ref = format!("Patient/{patient}");
    ensure!(
        !matches!(item.resource, "Condition" | "Procedure") || !item.value.trim().is_empty(),
        "Nama untuk kode ini tidak ada di tabel referensi Khanza"
    );
    let mut out = json!({"resourceType":item.resource});
    match item.resource {
        "Condition" => {
            out["clinicalStatus"] = coding(
                "http://terminology.hl7.org/CodeSystem/condition-clinical",
                "active",
                "Active",
            );
            out["category"] = json!([coding(
                "http://terminology.hl7.org/CodeSystem/condition-category",
                "encounter-diagnosis",
                "Encounter Diagnosis"
            )]);
            out["code"] = coding("http://hl7.org/fhir/sid/icd-10", &item.code, &item.value);
            out["subject"] = json!({"reference":patient_ref,"display":v.nama_pasien});
            out["encounter"] = json!({"reference":encounter,"display":format!("Diagnosa pasien {} selama kunjungan/dirawat dari tanggal {} {} sampai {} {}",v.nama_pasien,v.tanggal,v.jam,v.tanggal,v.jam)});
        }
        "Procedure" => {
            out["status"] = json!("completed");
            out["category"] = json!({"coding":[{"system":"http://snomed.info/sct","code":"103693007","display":"Diagnostic procedure"}],"text":"Diagnostic procedure"});
            out["code"] = coding("http://hl7.org/fhir/sid/icd-9-cm", &item.code, &item.value);
            out["subject"] = json!({"reference":patient_ref,"display":v.nama_pasien});
            out["encounter"] = json!({"reference":encounter,"display":format!("Prosedur kepada {} selama kunjungan/dirawat dari tanggal {} sampai {}",v.nama_pasien,when,when)});
            out["performedPeriod"] = json!({"start":when,"end":when});
        }
        "CarePlan" => {
            out["identifier"] = json!([{"system":format!("http://sys-ids.kemkes.go.id/careplan/{org}"),"value":v.no_rawat}]);
            out["title"] = json!("Instruksi Medik dan Keperawatan Pasien");
            out["status"] = json!("active");
            out["category"] = json!([if item.status == "Ranap" {
                coding("http://snomed.info/sct", "736353004", "Inpatient care plan")
            } else {
                coding(
                    "http://snomed.info/sct",
                    "736271009",
                    "Outpatient care plan",
                )
            }]);
            out["intent"] = json!("plan");
            out["description"] = json!(clean_text(&item.value));
            out["subject"] = json!({"reference":patient_ref,"display":v.nama_pasien});
            out["encounter"] = json!({"reference":encounter,"display":format!("Kunjungan {} pada tanggal {} dengan nomor kunjungan {}",v.nama_pasien,v.tanggal,v.no_rawat)});
            out["created"] = json!(when);
            out["author"] = json!({"reference":format!("Practitioner/{practitioner}"),"display":item.staff_name});
        }
        "ClinicalImpression" => {
            let condition = condition.context("Diagnosis belum terkirim; kesan klinis menunggu")?;
            out["status"] = json!("completed");
            let description = [clean_text(&item.complaint), clean_text(&item.examination)]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect::<Vec<_>>()
                .join(", ");
            if !description.is_empty() {
                out["description"] = json!(description);
            }
            out["subject"] = json!({"reference":patient_ref});
            out["encounter"] = json!({"reference":encounter});
            out["effectiveDateTime"] = json!(when);
            out["date"] = json!(when);
            out["assessor"] = json!({"reference":format!("Practitioner/{practitioner}")});
            out["summary"] = json!(clean_text(&item.value));
            out["finding"] = json!([{"itemCodeableConcept":coding("http://hl7.org/fhir/sid/icd-10",&condition.code,&condition.value),"itemReference":{"reference":format!("Condition/{}",condition.id)}}]);
            out["prognosisCodeableConcept"] = json!([coding(
                "http://terminology.kemkes.go.id/CodeSystem/clinical-term",
                "PR000001",
                "Prognosis"
            )]);
        }
        "Observation" => {
            let vital = VITALS
                .iter()
                .find(|v| v.column == item.code)
                .or_else(|| VITALS.iter().find(|v| v.label == item.label))
                .context("Jenis tanda vital tidak ditemukan")?;
            let consciousness = vital.column == "kesadaran";
            out["status"] = json!("final");
            out["category"] = json!([coding(
                "http://terminology.hl7.org/CodeSystem/observation-category",
                if consciousness { "exam" } else { "vital-signs" },
                if consciousness { "Exam" } else { "Vital Signs" }
            )]);
            out["code"] = if vital.column == "tensi" {
                json!({"coding":[{"system":"http://loinc.org","code":vital.code,"display":vital.display}],"text":"Blood pressure systolic & diastolic"})
            } else {
                coding("http://loinc.org", vital.code, vital.display)
            };
            out["subject"] = json!({"reference":patient_ref});
            out["performer"] = json!([{"reference":format!("Practitioner/{practitioner}")}]);
            let place = if item.status == "Ranap" {
                "Rawat Inap"
            } else {
                "Rawat Jalan/IGD"
            };
            out["encounter"] = json!({"reference":encounter,"display":format!("Pemeriksaan Fisik {} di {}, Pasien {} Pada Tanggal {} Jam {}",vital.label,place,v.nama_pasien,item.date,item.time)});
            out["effectiveDateTime"] = json!(when);
            out["issued"] = json!(when);
            if consciousness {
                let (code, display) = match item.value.trim() {
                    "Compos Mentis" | "Alert" => ("248234008", "Mentally alert"),
                    "Somnolence" | "Voice" => ("300202002", "Response to voice"),
                    "Sopor" | "Pain" => ("450847001", "Responds to pain"),
                    "Coma" | "Unresponsive" => ("422768004", "Unresponsive"),
                    "Confusion" => ("130987000", "Acute confusion"),
                    "Delirium" => ("2776000", "Delirium"),
                    _ => bail!("Tingkat kesadaran tidak memiliki kode SATUSEHAT"),
                };
                out["valueCodeableConcept"] = json!({"coding":[{"system":"http://snomed.info/sct","code":code,"display":display}],"text":item.value.trim()});
            } else if vital.column == "tensi" {
                let parts = item.value.split('/').collect::<Vec<_>>();
                ensure!(parts.len() == 2, "Format tensi tidak valid");
                out["component"] = json!([{"code":coding("http://loinc.org","8480-6","Systolic blood pressure"),"valueQuantity":{"value":positive(parts[0]).context("Nilai sistolik tidak valid")?,"unit":"mmHg","system":"http://unitsofmeasure.org","code":"mm[Hg]"}},{"code":coding("http://loinc.org","8462-4","Diastolic blood pressure"),"valueQuantity":{"value":positive(parts[1]).context("Nilai diastolik tidak valid")?,"unit":"mmHg","system":"http://unitsofmeasure.org","code":"mm[Hg]"}}]);
            } else {
                let value = positive(&item.value).context("Nilai tanda vital tidak valid")?;
                let unit = vital.unit;
                out["valueQuantity"] = json!({"value":value,"unit":unit,"system":"http://unitsofmeasure.org","code":vital.ucum});
                if unit.is_none() {
                    out["valueQuantity"].as_object_mut().unwrap().remove("unit");
                }
            }
        }
        _ => bail!("Resource klinis Rust belum didukung: {}", item.resource),
    }
    Ok(out)
}

pub fn run(
    config: &crate::config::Config,
    api: &mut Api,
    visits: &[Visit],
    org: &str,
    folder: &Path,
) -> Result<()> {
    let items = read(config, visits)?;
    let visits = visit_map(visits);
    let mut conditions: HashMap<(String, String), Item> = HashMap::new();
    let mut sender = Sender::open(folder)?;
    let mut seen = HashSet::new();
    let mut ordered = items;
    ordered.sort_by_key(|i| {
        (
            match i.group {
                "Diagnosa" => 0,
                "Tindakan" => 1,
                "Tanda vital" => 2,
                "CarePlan" => 3,
                "Kesan klinis" => 4,
                _ => 5,
            },
            i.priority,
        )
    });
    for item in ordered {
        if crate::stopping() {
            break;
        }
        if !seen.insert((
            item.table,
            item.no.clone(),
            item.status.clone(),
            item.code.clone(),
            item.date.clone(),
            item.time.clone(),
        )) {
            continue;
        }
        if !item.id.is_empty() {
            if item.group == "Diagnosa" {
                // Kesan klinis merujuk kode yang benar-benar diterima SATUSEHAT.
                let stored = accepted_as(&item, sender.last_issue(&journal_key(&item)));
                conditions
                    .entry((item.no.clone(), item.status.clone()))
                    .or_insert(stored);
            }
            continue;
        }
        let Some(v) = visits.get(&item.no) else {
            continue;
        };
        if v.id_encounter.is_empty() {
            sender.tally.waiting += 1;
            continue;
        }
        if item.group == "Tanda vital"
            && item.code != "kesadaran"
            && item.value.split('/').all(|p| {
                p.trim().is_empty() || p.trim() == "-" || quantity(p).is_some_and(|n| n == 0.0)
            })
        {
            continue;
        }
        let needs_staff =
            item.group == "Tanda vital" || item.group == "CarePlan" || item.group == "Kesan klinis";
        // NIK petugas kosong/salah format: dibiarkan, tidak dicari dan tidak dicatat.
        if needs_staff && !crate::satusehat::valid_nik(&item.staff_nik) {
            sender.tally.waiting += 1;
            continue;
        }
        let condition = if item.group == "Kesan klinis" {
            conditions.get(&(item.no.clone(), item.status.clone()))
        } else {
            None
        };
        let key = journal_key(&item);
        let content = fingerprint_content(&item, v, org);
        let delivery = sender.deliver(
            api,
            &delivery::Item {
                key: &key,
                no_rawat: &item.no,
                label: item.label,
                resource: item.resource,
                content: &content,
            },
            &Store {
                config,
                item: &item,
            },
            |api| {
                let Some(patient) =
                    api.lookup("Patient", &format!("{NIK_SYSTEM}|{}", v.nik_pasien))?
                else {
                    return Ok(Prepared::NikNotFound("NIK_PASIEN_TIDAK_DITEMUKAN"));
                };
                let practitioner = if needs_staff {
                    let identifier = format!("{NIK_SYSTEM}|{}", item.staff_nik);
                    let Some(id) = api.lookup("Practitioner", &identifier)? else {
                        return Ok(Prepared::NikNotFound("NIK_PETUGAS_TIDAK_DITEMUKAN"));
                    };
                    id
                } else {
                    String::new()
                };
                // Data yang belum bisa dibentuk menunggu perbaikan atau diagnosanya.
                let Ok(main) = payload(&item, v, &patient, &practitioner, org, condition) else {
                    return Ok(Prepared::Waiting);
                };
                if has_parent(&item) {
                    let mut parent = item.clone();
                    parent.code = item.parent_code.clone();
                    parent.value = item.parent_name.clone();
                    if let Ok(fallback) = payload(&parent, v, &patient, &practitioner, org, None) {
                        return Ok(Prepared::WithParent(
                            main,
                            ParentCode {
                                code: item.code.clone(),
                                parent: item.parent_code.clone(),
                                payload: fallback,
                            },
                        ));
                    }
                }
                Ok(Prepared::Ready(main))
            },
        )?;
        if item.group == "Diagnosa"
            && let Some(id) = delivery.id()
        {
            let mut stored = accepted_as(&item, sender.last_issue(&key));
            stored.id = id.into();
            conditions
                .entry((item.no.clone(), item.status.clone()))
                .or_insert(stored);
        }
    }
    sender.summary("Diagnosa, tindakan, tanda vital, CarePlan, dan kesan SATUSEHAT");
    Ok(())
}

#[cfg(test)]
mod parent_code_tests {
    use super::*;

    fn diagnosis(code: &str, parent: &str, parent_name: &str) -> Item {
        Item {
            group: "Diagnosa",
            label: "Diagnosa",
            resource: "Condition",
            table: "satu_sehat_condition",
            id_col: "id_condition",
            no: "UJI/1".into(),
            status: "Ralan".into(),
            code: code.into(),
            date: String::new(),
            time: String::new(),
            value: "Nyeri perut (IM)".into(),
            staff_nik: String::new(),
            staff_name: String::new(),
            complaint: String::new(),
            examination: String::new(),
            id: String::new(),
            priority: 1,
            parent_code: parent.into(),
            parent_name: parent_name.into(),
        }
    }

    #[test]
    fn parent_is_used_only_when_different_and_named() {
        assert!(has_parent(&diagnosis(
            "R10.49",
            "R10.4",
            "Other abdominal pain"
        )));
        assert!(!has_parent(&diagnosis(
            "R10.4",
            "R10.4",
            "Other abdominal pain"
        )));
        assert!(!has_parent(&diagnosis("R10.49", "R10.4", "")));
        assert!(!has_parent(&diagnosis("R10.49", "", "")));
    }

    #[test]
    fn impression_refers_to_code_actually_accepted() {
        let item = diagnosis("R10.49", "R10.4", "Other abdominal pain");
        let parent = accepted_as(&item, Some("induk:R10.49>R10.4"));
        assert_eq!(
            (parent.code.as_str(), parent.value.as_str()),
            ("R10.4", "Other abdominal pain")
        );
        let original = accepted_as(&item, Some(""));
        assert_eq!(original.code, "R10.49");
        // Catatan untuk kode lain tidak boleh mengubah diagnosa ini.
        assert_eq!(accepted_as(&item, Some("induk:A09.0>A09")).code, "R10.49");
    }

    #[test]
    fn previously_rejected_diagnosis_with_parent_gets_new_fingerprint() {
        let v = crate::satusehat::Visit {
            no_rawat: "UJI/1".into(),
            tanggal: "2026-12-01".into(),
            jam: "08:00:00".into(),
            status_lanjut: "Ralan".into(),
            kd_poli: "INT".into(),
            nama_pasien: String::new(),
            nik_pasien: String::new(),
            nama_dokter: String::new(),
            nik_dokter: String::new(),
            nama_poli: String::new(),
            id_lokasi: String::new(),
            id_encounter: "enc".into(),
            status_bayar: String::new(),
        };
        let with = fingerprint_content(&diagnosis("R10.49", "R10.4", "x"), &v, "org");
        let without = fingerprint_content(&diagnosis("R10.49", "", ""), &v, "org");
        assert_ne!(with, without);
        assert!(without.ends_with("|org"));
    }
}
