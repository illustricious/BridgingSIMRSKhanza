macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    database,
    delivery::{self, IdStore, Prepared, Sender},
    satusehat::{Api, NIK_SYSTEM, Visit},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDateTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::Deserialize;
use serde_json::{Map, Number, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs,
    path::Path,
};

const RESOURCE_DATA: &str = include_str!("../resources/satusehat-resource.json");

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Spec {
    #[allow(dead_code)]
    name: String,
    group: String,
    stage: u8,
    label: String,
    table: String,
    id_column: String,
    existing: String,
    keys: Vec<[String; 2]>,
    practitioner: String,
    sql: String,
    template: Value,
    required: Vec<String>,
    wait_column: String,
    wait_unless_empty: String,
    #[allow(dead_code)]
    wait_text: String,
}

#[derive(Clone)]
struct RowItem {
    no_rawat: String,
    data: HashMap<String, String>,
}

fn safe_identifier(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}
fn quote_identifier(s: &str) -> Result<String> {
    ensure!(safe_identifier(s), "Nama kolom/table resource tidak aman");
    Ok(format!("`{s}`"))
}
fn sql_list(values: &[String]) -> String {
    values
        .iter()
        .map(|v| database::text(v))
        .collect::<Vec<_>>()
        .join(",")
}
/// Nama kolom kueri katalog. Hanya bergantung pada teks kueri definisinya, jadi dibaca sekali
/// per proses (bukan tiap potongan kunjungan): pembacaan header butuh client terpisah.
fn column_names(config: &crate::config::Config, template: &str) -> Result<Vec<String>> {
    static KNOWN: std::sync::Mutex<Option<HashMap<String, Vec<String>>>> =
        std::sync::Mutex::new(None);
    if let Some(names) = KNOWN
        .lock()
        .ok()
        .and_then(|known| known.as_ref().and_then(|k| k.get(template).cloned()))
    {
        return Ok(names);
    }
    // Daftar kosong cukup: LIMIT 0 di bawah hanya membaca bentuk kolom.
    let sql = template.replace("/*DAFTAR*/", "''");
    // Client batch tidak mencetak header untuk hasil kosong. LEFT JOIN ini selalu
    // menghasilkan satu baris, sehingga nama kolom tersedia walau datanya belum ada.
    let header = database::query_with_names(
        config,
        &format!(
            "SELECT _ss_meta.* FROM (SELECT 1) AS _ss_one LEFT JOIN \
             (SELECT * FROM ({sql}) AS _ss_source LIMIT 0) AS _ss_meta ON 1=1"
        ),
    )?;
    let names = header
        .lines()
        .next()
        .unwrap_or("")
        .split('\t')
        .map(|s| s.trim().to_ascii_lowercase())
        .collect::<Vec<_>>();
    if names.is_empty() || names[0].is_empty() {
        bail!("Kolom kueri SATUSEHAT tidak ditemukan");
    }
    if let Ok(mut known) = KNOWN.lock() {
        known
            .get_or_insert_with(HashMap::new)
            .insert(template.to_owned(), names.clone());
    }
    Ok(names)
}

fn cells(
    config: &crate::config::Config,
    template: &str,
    sql: &str,
) -> Result<(Vec<String>, Vec<Vec<String>>)> {
    let names = column_names(config, template)?;
    let projections = names
        .iter()
        .map(|n| {
            Ok(format!(
                "HEX(COALESCE(CAST(_ss_rows.{} AS CHAR),''))",
                quote_identifier(n)?
            ))
        })
        .collect::<Result<Vec<_>>>()?
        .join(",");
    let output = database::query(
        config,
        &format!("SELECT {projections} FROM ({sql}) AS _ss_rows"),
    )?;
    let mut result = Vec::new();
    for line in output.lines().filter(|s| !s.is_empty()) {
        let fields = line.split('\t').collect::<Vec<_>>();
        ensure!(
            fields.len() == names.len(),
            "Kolom keluaran resource SATUSEHAT tidak sesuai"
        );
        result.push(
            fields
                .iter()
                .map(|f| database::from_hex(f))
                .collect::<Result<Vec<_>>>()?,
        );
    }
    Ok((names, result))
}

fn load_specs() -> Result<Vec<Spec>> {
    serde_json::from_str(RESOURCE_DATA).context("Katalog resource SATUSEHAT Rust rusak")
}

fn load_allergies(path: &Path) -> Vec<HashMap<String, String>> {
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<Value>(&text) else {
        return Vec::new();
    };
    root.get("alergi")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|a| {
            let mut out = HashMap::new();
            for (src, dst) in [
                ("keyword", "keyword"),
                ("category", "@alergi_category"),
                ("coding_system", "@alergi_coding_system"),
                ("coding_code", "@alergi_coding_code"),
                ("coding_display", "@alergi_coding_display"),
                ("text", "@alergi_text"),
            ] {
                out.insert(dst.to_owned(), a.get(src)?.as_str()?.trim().to_owned());
            }
            (out.get("keyword").is_some_and(|s| !s.is_empty())
                && out
                    .get("@alergi_coding_code")
                    .is_some_and(|s| !s.is_empty()))
            .then_some(out)
        })
        .collect()
}

/// "3x1" = 3 kali sehari takaran 1. Angka bersatuan (500 mg), rentang (1-2) dan
/// bentuk lain yang tidak jelas menghasilkan kosong, sehingga hanya teks aslinya dikirim.
fn signa(text: &str) -> (String, String) {
    let chars = text.to_lowercase().chars().collect::<Vec<_>>();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let spaces = |mut i: usize| {
        while at(i).is_whitespace() {
            i += 1;
        }
        i
    };
    let digits = |mut i: usize| {
        while at(i).is_ascii_digit() {
            i += 1;
        }
        i
    };
    let number = |from: usize, to: usize| {
        chars[from..to]
            .iter()
            .collect::<String>()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
    };
    // Yang mengikuti takaran dan membuatnya tidak jelas.
    let unclear = |end: usize| {
        let i = spaces(end);
        matches!(at(i), '-' | '/')
            || at(i).is_ascii_digit()
            || (matches!(at(i), '.' | ',') && at(i + 1).is_ascii_digit())
            || ["mg", "mcg", "ml", "gr", "g", "cc", "iu"]
                .iter()
                .any(|unit| {
                    let n = unit.len();
                    unit.chars().enumerate().all(|(k, c)| at(i + k) == c)
                        && !(at(i + n).is_alphanumeric() || at(i + n) == '_')
                })
    };
    // Pecahan "a/b" mulai di `from`: (akhir, nilai).
    let fraction = |from: usize| -> Option<(usize, f64)> {
        let top_end = digits(from);
        let slash = spaces(top_end);
        if top_end == from || at(slash) != '/' {
            return None;
        }
        let bottom = spaces(slash + 1);
        let end = digits(bottom);
        let (top, below) = (number(from, top_end)?, number(bottom, end)?);
        (below > 0.0).then(|| (end, top / below))
    };
    for start in 0..chars.len() {
        let previous = if start == 0 { '\0' } else { at(start - 1) };
        if !at(start).is_ascii_digit()
            || previous.is_ascii_digit()
            || matches!(previous, '.' | ',' | '/')
        {
            continue;
        }
        let frequency_end = digits(start);
        let times = spaces(frequency_end);
        if frequency_end - start > 2 || !matches!(at(times), 'x' | '×') {
            continue;
        }
        let from = spaces(times + 1);
        let whole_end = digits(from);
        if whole_end == from {
            continue;
        }
        // Bentuk campuran "1 1/2".
        let mixed_from = spaces(whole_end);
        let mixed = (mixed_from > whole_end)
            .then(|| fraction(mixed_from))
            .flatten()
            .and_then(|(end, part)| Some((end, number(from, whole_end)? + part)));
        let decimal_end =
            if matches!(at(whole_end), '.' | ',') && at(whole_end + 1).is_ascii_digit() {
                digits(whole_end + 1)
            } else {
                whole_end
            };
        let plain = number(from, decimal_end).map(|value| (decimal_end, value));
        let Some((_, dose)) = [mixed, fraction(from), plain]
            .into_iter()
            .flatten()
            .find(|(end, _)| !unclear(*end))
        else {
            continue;
        };
        let frequency = number(start, frequency_end).unwrap_or(0.0) as u32;
        let dose = format!("{dose:.4}")
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_owned();
        return if (1..=24).contains(&frequency) && dose != "0" {
            (frequency.to_string(), dose)
        } else {
            (String::new(), String::new())
        };
    }
    (String::new(), String::new())
}

/// Isian alergi yang berarti "tidak ada alergi".
fn no_allergy(text: &str) -> bool {
    let lower = text.trim().to_lowercase();
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let starts = [
        "tidak",
        "tdk",
        "tak",
        "belum",
        "nihil",
        "disangkal",
        "negatif",
        "no",
    ];
    !lower.chars().any(word)
        || starts.iter().any(|start| {
            lower
                .strip_prefix(start)
                .is_some_and(|rest| !rest.chars().next().is_some_and(word))
        })
        || lower.contains("disangkal")
        || lower.match_indices("tidak").any(|(i, found)| {
            let rest = &lower[i + found.len()..];
            rest.starts_with(char::is_whitespace) && rest.trim_start().starts_with("ada")
        })
}

fn free_text(value: &str) -> String {
    value
        .trim()
        .replace("\r\n", "<br>")
        .replace(['\r', '\n'], "<br>")
        .replace('\t', " ")
}

fn computed(
    spec: &Spec,
    row: &mut HashMap<String, String>,
    allergies: &[HashMap<String, String>],
) -> bool {
    let rule = row
        .get("aturan_pakai")
        .filter(|s| !s.is_empty())
        .or_else(|| row.get("aturan"))
        .cloned()
        .unwrap_or_default();
    let (frequency, dose) = signa(&rule);
    row.insert("@frekuensi".into(), frequency);
    row.insert("@takaran".into(), dose);
    row.insert(
        "@status_obat".into(),
        if row.get("status").map(String::as_str) == Some("0") {
            "inactive"
        } else {
            "active"
        }
        .into(),
    );
    let allergy = row
        .get("alergi")
        .cloned()
        .unwrap_or_default()
        .trim()
        .to_owned();
    // Nomor dosis imunisasi hanya bila aturannya memuat tepat satu angka.
    let aturan = row.get("aturan").cloned().unwrap_or_default();
    let mut numbers = aturan
        .split(|c: char| !c.is_ascii_digit())
        .filter(|part| !part.is_empty());
    let dose_number = match (numbers.next(), numbers.next()) {
        (Some(only), None) if only.parse::<u32>().is_ok_and(|n| n > 0) => only.to_owned(),
        _ => String::new(),
    };
    row.insert("@dosis_ke".into(), dose_number);
    if spec.group == "Alergi" {
        if no_allergy(&allergy) {
            return false;
        }
        if let Some(matched) = allergies.iter().find(|m| {
            m.get("keyword")
                .is_some_and(|k| allergy.to_lowercase().contains(&k.to_lowercase()))
        }) {
            for (k, v) in matched {
                row.insert(k.clone(), v.clone());
            }
        }
    }
    if row.get("nilai").is_some_and(|v| !v.trim().is_empty()) {
        let value = row.get("nilai").cloned().unwrap_or_default();
        let unit = row.get("satuan").cloned().unwrap_or_default();
        let range = row.get("nilai_rujukan").cloned().unwrap_or_default();
        let note = row.get("keterangan").cloned().unwrap_or_default();
        let note = if note.trim().is_empty() {
            String::new()
        } else {
            format!(", Keterangan : {note}")
        };
        row.insert(
            "@hasil_lab".into(),
            free_text(&format!(
                "Hasil Lab : {value} {unit}, Nilai Rujukan : {range}{note}"
            )),
        );
    }
    true
}

/// False bila data harus menunggu: isian wajib kosong, alergi belum ada di file
/// mapping, atau resource induknya (mis. Specimen) belum terkirim.
fn can_send(spec: &Spec, row: &HashMap<String, String>) -> bool {
    let filled = |name: &str| {
        row.get(&name.to_ascii_lowercase())
            .is_some_and(|value| !value.trim().is_empty())
    };
    spec.required.iter().all(|name| filled(name))
        && (spec.group != "Alergi" || filled("@alergi_category"))
        && (spec.wait_column.is_empty()
            || filled(&spec.wait_column)
            || !filled(&spec.wait_unless_empty))
}

fn template_value(
    node: &Value,
    key: &str,
    row: &HashMap<String, String>,
    org: &str,
    patient: &str,
    practitioner: &str,
) -> Option<Value> {
    match node {
        Value::Object(object) => {
            let mut out = Map::new();
            for (k, v) in object {
                if let Some(v) = template_value(v, k, row, org, patient, practitioner) {
                    out.insert(k.clone(), v);
                }
            }
            if (key == "repeat" && out.get("frequency").is_none())
                || (key == "doseQuantity" && out.get("value").is_none())
                || out.is_empty()
            {
                None
            } else {
                Some(Value::Object(out))
            }
        }
        Value::Array(array) => {
            let out = array
                .iter()
                .filter_map(|v| template_value(v, key, row, org, patient, practitioner))
                .collect::<Vec<_>>();
            (!out.is_empty()).then_some(Value::Array(out))
        }
        Value::String(text) => {
            // Nama penanda tidak peka huruf besar/kecil; kunci baris selalu huruf kecil.
            let column = |name: &str| {
                row.get(&name.to_ascii_lowercase())
                    .map(String::as_str)
                    .unwrap_or("")
            };
            if text.starts_with("{{#") && text.ends_with("}}") {
                let value = column(&text[3..text.len() - 2]).trim().replace(',', ".");
                let number = value.parse::<f64>().ok()?;
                // FHIR menolak 3.0 pada isian bilangan bulat seperti frequency.
                if number.fract() == 0.0 && number.abs() < i64::MAX as f64 {
                    return Some(Value::Number((number as i64).into()));
                }
                return Number::from_f64(number).map(Value::Number);
            }
            let mut output = String::new();
            let mut rest = text.as_str();
            let mut missing = false;
            while let Some(start) = rest.find("{{") {
                output.push_str(&rest[..start]);
                rest = &rest[start + 2..];
                let Some(end) = rest.find("}}") else {
                    output.push_str("{{");
                    break;
                };
                let marker = &rest[..end];
                rest = &rest[end + 2..];
                let value = if marker == "org" {
                    org.to_owned()
                } else if marker == "patient" {
                    patient.to_owned()
                } else if marker == "practitioner" {
                    practitioner.to_owned()
                } else if let Some(name) = marker.strip_prefix("teks:") {
                    free_text(column(name))
                } else if let Some(names) = marker.strip_prefix("waktu:") {
                    // Satu kolom datetime, atau kolom tanggal dan jam terpisah.
                    local_time(&names.split(':').map(column).collect::<Vec<_>>().join(" "))
                } else {
                    column(marker).trim().to_owned()
                };
                missing |= value.is_empty();
                output.push_str(&value);
            }
            output.push_str(rest);
            if (key == "reference" && missing) || output.trim().is_empty() {
                None
            } else {
                Some(Value::String(output))
            }
        }
        Value::Null => None,
        _ => Some(node.clone()),
    }
}
fn local_time(value: &str) -> String {
    let Ok(local) = NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M:%S")
        .or_else(|_| NaiveDateTime::parse_from_str(value.trim(), "%Y-%m-%d %H:%M"))
    else {
        return String::new();
    };
    let zone: Tz = "Asia/Jakarta".parse().unwrap();
    zone.from_local_datetime(&local)
        .single()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&local))
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string()
}
fn item_key(spec: &Spec, row: &HashMap<String, String>) -> String {
    let mut values = vec![spec.table.clone()];
    for pair in &spec.keys {
        let value = if pair[1].starts_with('\'') && pair[1].ends_with('\'') {
            pair[1].trim_matches('\'').to_owned()
        } else {
            row.get(&pair[1].to_ascii_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        values.push(value);
    }
    values.join("|")
}
fn save_id(
    config: &crate::config::Config,
    spec: &Spec,
    row: &HashMap<String, String>,
    id: &str,
) -> Result<()> {
    let table = quote_identifier(&spec.table)?;
    let id_col = quote_identifier(&spec.id_column)?;
    let mut columns = Vec::new();
    let mut values = Vec::new();
    for pair in &spec.keys {
        let column = quote_identifier(&pair[0])?;
        let value = if pair[1].starts_with('\'') && pair[1].ends_with('\'') {
            pair[1].trim_matches('\'').to_owned()
        } else {
            row.get(&pair[1].to_ascii_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        columns.push(column);
        values.push(database::text(&value));
    }
    columns.push(id_col);
    values.push(database::text(id));
    database::execute(
        config,
        &format!(
            "INSERT INTO {table} ({}) VALUES ({})",
            columns.join(","),
            values.join(",")
        ),
    )
}

fn fetch_items(
    config: &crate::config::Config,
    specs: &[Spec],
    index: usize,
    visits: &[Visit],
) -> Result<Vec<RowItem>> {
    let spec = &specs[index];
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for chunk in visits.chunks(250) {
        let raws = chunk.iter().map(|v| v.no_rawat.clone()).collect::<Vec<_>>();
        let list = sql_list(&raws);
        let sql = spec.sql.replace("/*DAFTAR*/", &list);
        let (names, rows) = cells(config, &spec.sql, &sql)?;
        for values in rows {
            let mut data = names.iter().cloned().zip(values).collect::<HashMap<_, _>>();
            let no = data.get("ss_rawat").cloned().unwrap_or_default();
            if no.is_empty() {
                continue;
            }
            if let Some(visit) = chunk.iter().find(|v| v.no_rawat == no) {
                data.insert("no_rawat".into(), no.clone());
                data.insert("id_encounter".into(), visit.id_encounter.clone());
            }
            if !data
                .get(&spec.existing.to_ascii_lowercase())
                .unwrap_or(&String::new())
                .is_empty()
            {
                continue;
            }
            let key = item_key(spec, &data);
            if !seen.insert(key.clone()) {
                continue;
            }
            out.push(RowItem { no_rawat: no, data });
        }
    }
    Ok(out)
}

fn table_exists(config: &crate::config::Config, spec: &Spec) -> Result<bool> {
    // Tabel yang sudah terbukti ada diingat selama proses hidup; yang belum ada tetap dicek
    // ulang (bisa dibuat belakangan oleh pembaruan Khanza).
    static KNOWN: std::sync::Mutex<Option<HashSet<String>>> = std::sync::Mutex::new(None);
    if KNOWN
        .lock()
        .ok()
        .is_some_and(|known| known.as_ref().is_some_and(|k| k.contains(&spec.table)))
    {
        return Ok(true);
    }
    let sql = format!(
        "SELECT COUNT(*) FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name={}",
        database::text(&spec.table)
    );
    let exists = database::query(config, &sql)?.trim() == "1";
    if exists && let Ok(mut known) = KNOWN.lock() {
        known
            .get_or_insert_with(HashSet::new)
            .insert(spec.table.clone());
    }
    Ok(exists)
}

struct Store<'a> {
    config: &'a crate::config::Config,
    spec: &'a Spec,
    row: &'a HashMap<String, String>,
}

impl IdStore for Store<'_> {
    fn existing(&self) -> Result<String> {
        lookup_existing(self.config, self.spec, self.row)
    }
    fn save(&self, id: &str) -> Result<()> {
        save_id(self.config, self.spec, self.row, id)
    }
}

pub fn run_stage(
    config: &crate::config::Config,
    api: &mut Api,
    visits: &[Visit],
    org: &str,
    folder: &Path,
    stage: u8,
) -> Result<()> {
    let specs = load_specs()?;
    let allergies = load_allergies(&folder.join("alergi-satusehat.json"));
    let mut sender = Sender::open(folder)?;
    let lookup: HashMap<_, _> = visits.iter().map(|v| (v.no_rawat.as_str(), v)).collect();
    for (index, spec) in specs.iter().enumerate().filter(|(_, s)| s.stage == stage) {
        if crate::stopping() {
            break;
        }
        if !table_exists(config, spec)? {
            eprintln!(
                "{} dilewati: tabel {} tidak tersedia",
                spec.label, spec.table
            );
            continue;
        }
        let items = match fetch_items(config, &specs, index, visits) {
            Ok(items) => items,
            Err(error) => {
                eprintln!("{} tidak dapat dibaca: {error:#}", spec.label);
                continue;
            }
        };
        let resource = spec
            .template
            .get("resourceType")
            .and_then(Value::as_str)
            .context("Template SATUSEHAT tanpa resourceType")?;
        let template = spec.template.to_string();
        let needs_patient = template.contains("{{patient}}");
        let needs_encounter = template.contains("{{id_encounter}}");
        for mut item in items {
            if crate::stopping() {
                break;
            }
            let visit = lookup
                .get(item.no_rawat.as_str())
                .context("Kunjungan resource tidak ditemukan")?;
            if !computed(spec, &mut item.data, &allergies) {
                continue;
            }
            if !can_send(spec, &item.data) || (needs_encounter && visit.id_encounter.is_empty()) {
                sender.tally.waiting += 1;
                continue;
            }
            let nik = item
                .data
                .get(&spec.practitioner.to_ascii_lowercase())
                .cloned()
                .unwrap_or_default();
            let needs_practitioner = !spec.practitioner.is_empty();
            // NIK petugas kosong/salah format: dibiarkan, tidak dicari ke SATUSEHAT dan tidak
            // dicatat (dulu GET-nya dijawab HTTP 400 dan menghentikan seluruh putaran).
            if needs_practitioner && !crate::satusehat::valid_nik(&nik) {
                sender.tally.waiting += 1;
                continue;
            }
            let key = item_key(spec, &item.data);
            let content = item
                .data
                .iter()
                .collect::<BTreeMap<_, _>>()
                .into_iter()
                .map(|(column, value)| format!("{column}={value}"))
                .chain([visit.nik_pasien.clone(), org.to_owned()])
                .collect::<Vec<_>>()
                .join("|");
            sender.deliver(
                api,
                &delivery::Item {
                    key: &key,
                    no_rawat: &item.no_rawat,
                    label: &spec.label,
                    resource,
                    content: &content,
                },
                &Store {
                    config,
                    spec,
                    row: &item.data,
                },
                |api| {
                    let patient = if needs_patient {
                        let identifier = format!("{NIK_SYSTEM}|{}", visit.nik_pasien);
                        let Some(id) = api.lookup("Patient", &identifier)? else {
                            return Ok(Prepared::NikNotFound("NIK_PASIEN_TIDAK_DITEMUKAN"));
                        };
                        id
                    } else {
                        String::new()
                    };
                    let practitioner = if needs_practitioner {
                        let identifier = format!("{NIK_SYSTEM}|{nik}");
                        let Some(id) = api.lookup("Practitioner", &identifier)? else {
                            return Ok(Prepared::NikNotFound("NIK_PETUGAS_TIDAK_DITEMUKAN"));
                        };
                        id
                    } else {
                        String::new()
                    };
                    let payload = template_value(
                        &spec.template,
                        "",
                        &item.data,
                        org,
                        &patient,
                        &practitioner,
                    );
                    Ok(payload.map_or(Prepared::Waiting, Prepared::Ready))
                },
            )?;
        }
    }
    sender.summary("Resource klinis SATUSEHAT");
    Ok(())
}
fn lookup_existing(
    config: &crate::config::Config,
    spec: &Spec,
    row: &HashMap<String, String>,
) -> Result<String> {
    let table = quote_identifier(&spec.table)?;
    let id = quote_identifier(&spec.id_column)?;
    let mut conditions = Vec::new();
    for pair in &spec.keys {
        let column = quote_identifier(&pair[0])?;
        let value = if pair[1].starts_with('\'') && pair[1].ends_with('\'') {
            pair[1].trim_matches('\'').to_owned()
        } else {
            row.get(&pair[1].to_ascii_lowercase())
                .cloned()
                .unwrap_or_default()
        };
        conditions.push(format!("{column}={}", database::text(&value)));
    }
    Ok(database::query(
        config,
        &format!(
            "SELECT IFNULL({id},'') FROM {table} WHERE {}",
            conditions.join(" AND ")
        ),
    )?
    .trim()
    .to_owned())
}
