macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }
macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    config::{Config, SATU},
    database,
    satusehat::{Api, NIK_SYSTEM},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::Digest;
use std::{
    collections::{HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{Read, Write},
    path::Path,
    time::Duration,
};

const ACNS: &str = "http://sys-ids.kemkes.go.id/acsn/";
const DCM: &str = "http://dicom.nema.org/resources/ontology/DCM";
const DEFAULT_DICOM_PATH: &str = "/dicom/v1/dicomWeb/studies";
const MAPPING: &str = include_str!("../resources/kamus-mapping-radiologi.tsv");

#[derive(Clone, Debug)]
struct Order {
    noorder: String,
    kd_jenis: String,
    pemeriksaan: String,
    no_rawat: String,
    no_rm: String,
    nama_pasien: String,
    tanggal: String,
    has_service_request: bool,
    jam: String,
    encounter: String,
    nik_pasien: String,
    nik_dokter: String,
    nama_dokter: String,
    map_code: String,
    map_system: String,
    map_display: String,
    diagnosis: String,
}

impl Order {
    fn acsn(&self) -> String {
        format!("{}{}", self.noorder.replace("PR", ""), self.kd_jenis)
    }
    fn acsn_valid(&self) -> bool {
        let value = self.acsn();
        !value.is_empty()
            && value.len() <= 16
            && value
                .bytes()
                .all(|b| (b' '..=b'~').contains(&b) && b != b'\\')
    }
}

#[derive(Clone, Debug)]
struct Study {
    id: String,
    patient: String,
    accession: String,
    date: String,
    stable: bool,
}

#[derive(Clone)]
struct Instance {
    id: String,
    sop_uid: String,
    sop_class: String,
    number: Option<i64>,
    image_type: String,
}
#[derive(Clone)]
struct Series {
    uid: String,
    number: Option<i64>,
    modality: String,
    description: String,
    date: String,
    time: String,
    instances: Vec<Instance>,
}
struct StudyInfo {
    uid: String,
    date: String,
    time: String,
    description: String,
    series: Vec<Series>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ImageOutcome {
    attempt: String,
    time: String,
    acsn: String,
    study_id: String,
    status: String,
    http_status: Option<u16>,
    #[serde(default)]
    fhir_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ServiceOutcome {
    attempt: String,
    time: String,
    acsn: String,
    status: String,
    http_status: Option<u16>,
    fingerprint: String,
    #[serde(default)]
    service_request_id: String,
    #[serde(default)]
    issue: String,
}

fn decode_rows(output: &str, columns: usize) -> Result<Vec<Vec<String>>> {
    output
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| {
            let values = line.split('\t').collect::<Vec<_>>();
            ensure!(
                values.len() == columns,
                "Bentuk hasil query radiologi tidak valid"
            );
            values.into_iter().map(database::from_hex).collect()
        })
        .collect()
}

fn hx(expr: &str) -> String {
    format!("HEX(COALESCE(CAST(({expr}) AS CHAR),''))")
}

/// Order yang dibaca: rentang tanggal permintaan, atau semua order kunjungan tertentu (sapuan).
enum Scope<'a> {
    Window(NaiveDate, NaiveDate),
    Visits(&'a [String]),
}

fn read_orders(config: &Config, scope: &Scope) -> Result<Vec<Order>> {
    let filter = match scope {
        Scope::Window(from, to) => format!(
            "pr.tgl_permintaan BETWEEN {} AND {}",
            database::text(
                &(*from - chrono::Duration::days(3))
                    .format("%Y-%m-%d")
                    .to_string()
            ),
            database::text(&to.format("%Y-%m-%d").to_string())
        ),
        Scope::Visits([]) => return Ok(Vec::new()),
        Scope::Visits(ids) => format!("pr.no_rawat IN ({})", crate::satusehat::sql_list(ids)),
    };
    let cols = [
        "pr.noorder",
        "ppr.kd_jenis_prw",
        "IFNULL(j.nm_perawatan,'')",
        "pr.no_rawat",
        "rp.no_rkm_medis",
        "IFNULL(p.nm_pasien,'')",
        "DATE_FORMAT(pr.tgl_permintaan,'%Y-%m-%d')",
        "IFNULL(ss.id_servicerequest,'')",
        "IFNULL(TIME_FORMAT(pr.jam_permintaan,'%H:%i:%s'),'00:00:00')",
        "IFNULL(e.id_encounter,'')",
        "IFNULL(p.no_ktp,'')",
        "IFNULL(pg.no_ktp,'')",
        "IFNULL(pg.nama,'')",
        "IFNULL(mr.code,'')",
        "IFNULL(mr.system,'')",
        "IFNULL(mr.display,'')",
        "IFNULL(pr.diagnosa_klinis,'')",
    ];
    let select = cols.iter().map(|c| hx(c)).collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT {select} FROM permintaan_radiologi pr \
         JOIN permintaan_pemeriksaan_radiologi ppr ON ppr.noorder=pr.noorder \
         JOIN reg_periksa rp ON rp.no_rawat=pr.no_rawat \
         LEFT JOIN pasien p ON p.no_rkm_medis=rp.no_rkm_medis \
         LEFT JOIN pegawai pg ON pg.nik=rp.kd_dokter \
         LEFT JOIN satu_sehat_encounter e ON e.no_rawat=rp.no_rawat \
         LEFT JOIN satu_sehat_mapping_radiologi mr ON mr.kd_jenis_prw=ppr.kd_jenis_prw \
         LEFT JOIN jns_perawatan_radiologi j ON j.kd_jenis_prw=ppr.kd_jenis_prw \
         LEFT JOIN satu_sehat_servicerequest_radiologi ss ON ss.noorder=ppr.noorder AND ss.kd_jenis_prw=ppr.kd_jenis_prw \
         WHERE {filter} \
         ORDER BY rp.no_rkm_medis,pr.noorder,ppr.kd_jenis_prw"
    );
    decode_rows(&database::query(config, &sql)?, cols.len())?
        .into_iter()
        .map(|r| {
            Ok(Order {
                noorder: r[0].clone(),
                kd_jenis: r[1].clone(),
                pemeriksaan: r[2].clone(),
                no_rawat: r[3].clone(),
                no_rm: r[4].clone(),
                nama_pasien: r[5].clone(),
                tanggal: r[6].clone(),
                has_service_request: !r[7].trim().is_empty(),
                jam: r[8].clone(),
                encounter: r[9].clone(),
                nik_pasien: r[10].trim().to_owned(),
                nik_dokter: r[11].trim().to_owned(),
                nama_dokter: r[12].clone(),
                map_code: r[13].trim().to_owned(),
                map_system: r[14].trim().to_owned(),
                map_display: r[15].trim().to_owned(),
                diagnosis: r[16].trim().to_owned(),
            })
        })
        .collect()
}

fn normalize_name(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_uppercase()
}

fn valid_loinc(code: &str) -> bool {
    let Some((left, check)) = code.split_once('-') else {
        return false;
    };
    if left.is_empty()
        || left.len() > 7
        || check.len() != 1
        || !left.bytes().all(|b| b.is_ascii_digit())
        || !check.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let digits = left
        .bytes()
        .rev()
        .enumerate()
        .map(|(i, b)| {
            let n = (b - b'0') as usize;
            if i % 2 == 0 {
                let doubled = n * 2;
                doubled / 10 + doubled % 10
            } else {
                n
            }
        })
        .sum::<usize>();
    (10 - digits % 10) % 10 == check.parse::<usize>().unwrap_or(99)
}

/// Kamus di folder data boleh diedit operator; tanpa berkas itu dipakai bawaan program.
fn mapping_dictionary(folder: &Path) -> Result<String> {
    match fs::read_to_string(folder.join("kamus-mapping-radiologi.tsv")) {
        Ok(text) => Ok(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(MAPPING.to_owned()),
        Err(e) => Err(e).context("Kamus mapping radiologi tidak bisa dibaca"),
    }
}

/// Isi baris mapping radiologi untuk kode tindakan ini: None bila belum ada barisnya.
fn mapping_rows(config: &Config, kinds: &[&str]) -> Result<HashMap<String, [String; 3]>> {
    if kinds.is_empty() {
        return Ok(HashMap::new());
    }
    let list = kinds
        .iter()
        .map(|k| database::text(k))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!(
        "SELECT {},{},{},{} FROM satu_sehat_mapping_radiologi WHERE kd_jenis_prw IN ({list})",
        hx("kd_jenis_prw"),
        hx("IFNULL(code,'')"),
        hx("IFNULL(`system`,'')"),
        hx("IFNULL(display,'')")
    );
    Ok(decode_rows(&database::query(config, &sql)?, 4)?
        .into_iter()
        .map(|r| (r[0].clone(), [r[1].clone(), r[2].clone(), r[3].clone()]))
        .collect())
}

/// Mengisi mapping LOINC dari kamus untuk tindakan yang belum berkode, mencatat nilai
/// sebelum/sesudah ke riwayat-mapping-radiologi.jsonl. Mengembalikan jumlah baris yang benar-benar berubah.
fn apply_mapping(config: &Config, orders: &[Order], words: &str, folder: &Path) -> Result<usize> {
    let mut dictionary = HashMap::new();
    let mut conflicts = HashSet::new();
    for line in words.lines().filter(|l| !l.starts_with('#')) {
        let parts = line.split('\t').collect::<Vec<_>>();
        if parts.len() < 3 {
            continue;
        }
        let name = normalize_name(parts[0].trim_start_matches('\u{feff}'));
        let code = parts[1].trim();
        let display = parts[2].trim();
        if name.is_empty() || !valid_loinc(code) || display.is_empty() || display.len() > 80 {
            continue;
        }
        if dictionary
            .get(&name)
            .is_some_and(|previous: &(String, String)| previous.0 != code)
        {
            conflicts.insert(name.clone());
        }
        dictionary.insert(name, (code.to_owned(), display.to_owned()));
    }
    for conflict in conflicts {
        dictionary.remove(&conflict);
    }
    let missing = orders
        .iter()
        .filter(|o| !o.has_service_request && o.map_code.is_empty())
        .map(|o| (o.kd_jenis.as_str(), normalize_name(&o.pemeriksaan)))
        .collect::<HashSet<_>>();
    let mut rows = Vec::new();
    let mut kinds = Vec::new();
    let mut unknown = HashSet::new();
    for (kind, name) in missing {
        let Some((code, display)) = dictionary.get(&name) else {
            unknown.insert(format!("{name} ({kind})"));
            continue;
        };
        kinds.push(kind);
        rows.push(format!(
            "({}, {}, 'http://loinc.org', {}, '', '', '')",
            database::text(kind),
            database::text(code),
            database::text(display)
        ));
    }
    let mut unknown = unknown.into_iter().collect::<Vec<_>>();
    unknown.sort();
    for name in unknown {
        eprintln!("Belum ada di kamus mapping radiologi: {name}");
    }
    if rows.is_empty() {
        return Ok(0);
    }
    let before = mapping_rows(config, &kinds)?;
    let sql = format!(
        "INSERT INTO satu_sehat_mapping_radiologi(kd_jenis_prw,code,`system`,display,sampel_code,sampel_system,sampel_display) VALUES {} ON DUPLICATE KEY UPDATE display=IF(COALESCE(code,'')='' AND COALESCE(`system`,'') IN ('','http://loinc.org'),VALUES(display),display), `system`=IF(COALESCE(code,'')='' AND COALESCE(`system`,'') IN ('','http://loinc.org'),VALUES(`system`),`system`), code=IF(COALESCE(code,'')='' AND COALESCE(`system`,'')='http://loinc.org',VALUES(code),code)",
        rows.join(",")
    );
    database::execute(config, &sql)?;
    let after = mapping_rows(config, &kinds)?;
    let mut changed = 0;
    for kind in kinds {
        let old = before.get(kind);
        let new = after.get(kind);
        if old == new {
            continue;
        }
        changed += 1;
        let fields = |row: Option<&[String; 3]>| {
            row.map(
                |[code, system, display]| json!({"Code":code,"System":system,"Display":display}),
            )
            .unwrap_or(Value::Null)
        };
        // Bukti perubahan untuk pemulihan: nilai lama (null = baris baru) dan nilai baru.
        append(
            &folder.join("riwayat-mapping-radiologi.jsonl"),
            &json!({"Time":Utc::now().to_rfc3339(),"KdJenisPrw":kind,"Aksi":if old.is_none() {"INSERT"} else {"UPDATE"},"Sebelum":fields(old),"Sesudah":fields(new)}),
        )?;
    }
    Ok(changed)
}

fn save_service_request(config: &Config, order: &Order, id: &str) -> Result<()> {
    database::execute(
        config,
        &format!(
            "INSERT INTO satu_sehat_servicerequest_radiologi(noorder,kd_jenis_prw,id_servicerequest) VALUES({},{},{})",
            database::text(&order.noorder),
            database::text(&order.kd_jenis),
            database::text(id)
        ),
    )
}

fn load_service_states(path: &Path) -> Result<HashMap<String, ServiceOutcome>> {
    let mut states = HashMap::new();
    match fs::File::open(path) {
        Ok(file) => {
            for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
                let line = line?;
                if let Ok(row) = serde_json::from_str::<ServiceOutcome>(&line)
                    && !row.acsn.is_empty()
                    && row.status != "MULAI"
                {
                    states.insert(row.acsn.clone(), row);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(states)
}

fn load_image_states(path: &Path) -> Result<HashMap<String, ImageOutcome>> {
    let mut states = HashMap::new();
    match fs::File::open(path) {
        Ok(file) => {
            for line in std::io::BufRead::lines(std::io::BufReader::new(file)) {
                let line = line?;
                if let Ok(row) = serde_json::from_str::<ImageOutcome>(&line)
                    && !row.acsn.is_empty()
                {
                    states.insert(row.acsn.clone(), row);
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(states)
}

fn append<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    let parent = path
        .parent()
        .context("Lokasi jurnal radiologi tidak valid")?;
    fs::create_dir_all(parent)?;
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut file, value)?;
    file.write_all(b"\n")?;
    file.sync_data()?;
    Ok(())
}

fn fingerprint(order: &Order, org: &str) -> String {
    let raw = format!(
        "{}|{}|{}|{}|{}|{org}",
        order.nik_pasien, order.nik_dokter, order.encounter, order.map_system, order.map_code
    );
    sha2::Sha256::digest(raw.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<String>()[..16]
        .to_owned()
}

fn valid_nik(value: &str) -> bool {
    value.len() == 16
        && value.bytes().all(|b| b.is_ascii_digit())
        && value.bytes().any(|b| b != value.as_bytes()[0])
        && value[..2]
            .parse::<u8>()
            .is_ok_and(|n| (11..=94).contains(&n))
}

fn plausible_mapping(order: &Order) -> bool {
    if order.map_code != "36572-6" {
        return true;
    }
    let name = order.pemeriksaan.to_uppercase();
    (name.contains("THORAX") || name.contains("CHEST") || name.contains("DADA"))
        && ![
            "USG", "THORAXCO", "THORACAL", "THEROCAL", "LUMBAL", "LUMBSL",
        ]
        .iter()
        .any(|part| name.contains(part))
}

fn local_time(date: &str, time: &str, zone: Tz) -> Result<String> {
    let date = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .context("Tanggal order radiologi tidak valid")?;
    let time = NaiveTime::parse_from_str(time, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(time, "%H:%M"))
        .context("Jam order radiologi tidak valid")?;
    let local = date.and_time(time);
    let zoned = zone
        .from_local_datetime(&local)
        .single()
        .context("Waktu lokal ambigu atau tidak tersedia")?;
    Ok(zoned.to_rfc3339())
}

struct Orthanc {
    base: String,
    modality: String,
    authorization: Option<String>,
    agent: ureq::Agent,
}

impl Orthanc {
    fn new(config: &Config) -> Result<Option<Self>> {
        let raw = config.optional("URLORTHANC")?;
        if raw.is_empty() {
            return Ok(None);
        }
        let port = config
            .get("PORTORTHANC")?
            .parse::<u16>()
            .context("PORTORTHANC bukan port yang valid")?;
        ensure!(port > 0, "PORTORTHANC harus lebih dari nol");
        let mut url: url::Url = raw.parse().context("URLORTHANC tidak valid")?;
        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.username().is_empty()
                && url.password().is_none()
                && url.query().is_none()
                && url.fragment().is_none(),
            "URLORTHANC harus HTTP/HTTPS tanpa kredensial, query, atau fragmen"
        );
        if url.port().is_none() {
            url.set_port(Some(port))
                .map_err(|_| anyhow::anyhow!("PORTORTHANC tidak valid"))?;
        }
        let mut path = url.path().to_owned();
        for marker in [
            "/ui/",
            "/app/",
            "/orthanc-explorer",
            "/stone-webviewer",
            "/osimis-viewer",
        ] {
            if let Some(index) = path.to_ascii_lowercase().find(marker) {
                path.truncate(index);
                break;
            }
        }
        path = path.trim_end_matches('/').to_owned();
        for suffix in ["/ui", "/app"] {
            if path.to_ascii_lowercase().ends_with(suffix) {
                path.truncate(path.len() - suffix.len());
            }
        }
        url.set_path(&path);
        let base = url.as_str().trim_end_matches('/').to_owned();
        let user = config.optional("USERORTHANC")?;
        let pass = config.optional("PASSORTHANC")?;
        let authorization = (!user.is_empty() || !pass.is_empty())
            .then(|| format!("Basic {}", STANDARD.encode(format!("{user}:{pass}"))));
        Ok(Some(Self {
            base,
            modality: "DICOMROUTER".into(),
            authorization,
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(10))
                .timeout(Duration::from_secs(300))
                .build(),
        }))
    }

    fn request(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Vec<u8>)> {
        ensure!(
            path.starts_with('/') && !path.contains(".."),
            "Path Orthanc tidak valid"
        );
        let url = format!("{}{}", self.base, path);
        let mut req = match method {
            "GET" => self.agent.get(&url),
            "POST" => self.agent.post(&url),
            _ => bail!("Method Orthanc tidak dikenal"),
        };
        if let Some(auth) = &self.authorization {
            req = req.set("Authorization", auth);
        }
        let response = if let Some(payload) = body {
            req.send_json(payload)
        } else {
            req.call()
        };
        let (status, response) = match response {
            Ok(r) => (r.status(), r),
            Err(ureq::Error::Status(s, r)) => (s, r),
            Err(e) => bail!("Koneksi Orthanc gagal: {e}"),
        };
        let mut bytes = Vec::new();
        response.into_reader().read_to_end(&mut bytes)?;
        Ok((status, bytes))
    }

    fn json(&self, method: &str, path: &str, body: Option<&Value>) -> Result<(u16, Value)> {
        let (status, bytes) = self.request(method, path, body)?;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).context("Respons JSON Orthanc tidak valid")?
        };
        Ok((status, value))
    }

    fn safe_id(id: &str) -> bool {
        !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-')
    }

    fn find(&self, patient: &str, from: NaiveDate, to: NaiveDate) -> Result<Vec<Study>> {
        let mut query = serde_json::Map::new();
        query.insert(
            "StudyDate".into(),
            json!(format!("{}-{}", from.format("%Y%m%d"), to.format("%Y%m%d"))),
        );
        if !patient.is_empty() {
            query.insert("PatientID".into(), json!(patient));
        }
        let body = json!({"Level":"Study","Expand":true,"Query":Value::Object(query)});
        let (status, result) = self.json("POST", "/tools/find", Some(&body))?;
        ensure!(
            (200..300).contains(&status) && result.is_array(),
            "Pencarian study Orthanc gagal (HTTP {status})"
        );
        let now = Utc::now().naive_utc();
        let mut studies = Vec::new();
        for row in result.as_array().unwrap() {
            let id = row.get("ID").and_then(Value::as_str).unwrap_or("");
            if !Self::safe_id(id) {
                continue;
            }
            let tag = |group: &str, key: &str| {
                row.pointer(&format!("/{group}/{key}"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            };
            let patient_id = row
                .pointer("/PatientMainDicomTags/PatientID")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if !patient.is_empty() && patient_id != patient {
                continue;
            }
            let mut stable = row.get("IsStable").and_then(Value::as_bool) != Some(false);
            if let Some(updated) = row
                .get("LastUpdate")
                .and_then(Value::as_str)
                .and_then(|x| NaiveDateTime::parse_from_str(x, "%Y%m%dT%H%M%S").ok())
                && now - updated < chrono::Duration::minutes(3)
            {
                stable = false;
            }
            studies.push(Study {
                id: id.to_owned(),
                patient: patient_id,
                accession: tag("MainDicomTags", "AccessionNumber"),
                date: tag("MainDicomTags", "StudyDate"),
                stable,
            });
        }
        Ok(studies)
    }

    fn study_info(&self, study_id: &str) -> Result<StudyInfo> {
        ensure!(Self::safe_id(study_id), "ID study Orthanc tidak valid");
        let (_, study) = self.get_json(&format!("/studies/{study_id}"))?;
        let (_, series_list) = self.get_json(&format!("/studies/{study_id}/series"))?;
        let mut series = Vec::new();
        for s in series_list
            .as_array()
            .context("Daftar series Orthanc tidak valid")?
        {
            let sid = s.get("ID").and_then(Value::as_str).unwrap_or("");
            ensure!(Self::safe_id(sid), "ID series Orthanc tidak valid");
            let (_, instances_json) = self.get_json(&format!("/series/{sid}/instances"))?;
            let mut instances = Vec::new();
            for i in instances_json
                .as_array()
                .context("Daftar instance Orthanc tidak valid")?
            {
                let iid = i.get("ID").and_then(Value::as_str).unwrap_or("");
                ensure!(Self::safe_id(iid), "ID instance Orthanc tidak valid");
                let (status, class) = self.request(
                    "GET",
                    &format!("/instances/{iid}/metadata/SopClassUid"),
                    None,
                )?;
                ensure!(
                    status == 200,
                    "Orthanc gagal membaca SOP Class instance (HTTP {status})"
                );
                let sop_class = String::from_utf8_lossy(&class)
                    .trim_matches(['\0', ' ', '\r', '\n'])
                    .to_owned();
                let (status, image_type) =
                    self.request("GET", &format!("/instances/{iid}/content/0008-0008"), None)?;
                // ImageType tidak wajib; jawaban galat Orthanc jangan ikut menjadi judul.
                let image_type = if status == 200 {
                    String::from_utf8_lossy(&image_type)
                        .trim_matches(['\0', ' ', '\r', '\n'])
                        .to_owned()
                } else {
                    String::new()
                };
                instances.push(Instance {
                    id: iid.into(),
                    sop_uid: tag(i, "SOPInstanceUID"),
                    sop_class,
                    number: num(tag(i, "InstanceNumber")),
                    image_type,
                });
            }
            series.push(Series {
                uid: tag(s, "SeriesInstanceUID"),
                number: num(tag(s, "SeriesNumber")),
                modality: tag(s, "Modality"),
                description: tag(s, "SeriesDescription"),
                date: tag(s, "SeriesDate"),
                time: tag(s, "SeriesTime"),
                instances,
            });
        }
        Ok(StudyInfo {
            uid: tag(&study, "StudyInstanceUID"),
            date: tag(&study, "StudyDate"),
            time: tag(&study, "StudyTime"),
            description: tag(&study, "StudyDescription"),
            series,
        })
    }

    fn get_json(&self, path: &str) -> Result<(u16, Value)> {
        let (status, value) = self.json("GET", path, None)?;
        ensure!(status == 200, "Orthanc menolak {path} (HTTP {status})");
        Ok((status, value))
    }

    fn modify_accession(
        &self,
        study_id: &str,
        acsn: &str,
    ) -> Result<(String, String, Option<u16>)> {
        ensure!(
            Self::safe_id(study_id) && !acsn.is_empty() && acsn.len() <= 16,
            "ACSN atau ID study tidak valid"
        );
        let payload = json!({"Replace":{"AccessionNumber":acsn},"KeepSource":true});
        let (status, body) = self.json(
            "POST",
            &format!("/studies/{study_id}/modify"),
            Some(&payload),
        )?;
        if !(200..300).contains(&status) {
            return Ok(("GAGAL_UBAH_ACSN".into(), study_id.into(), Some(status)));
        }
        let id = body.get("ID").and_then(Value::as_str).unwrap_or("");
        if Self::safe_id(id) {
            Ok(("ACSN_DIUBAH".into(), id.into(), Some(status)))
        } else {
            Ok((
                "TIDAK_PASTI_UBAH_ACSN".into(),
                study_id.into(),
                Some(status),
            ))
        }
    }

    fn send_router(&self, study_id: &str) -> Result<(String, Option<u16>)> {
        ensure!(Self::safe_id(study_id), "ID study Orthanc tidak valid");
        let payload = json!({"Resources":[study_id],"Synchronous":true});
        let (status, body) = self.json(
            "POST",
            &format!("/modalities/{}/store", self.modality),
            Some(&payload),
        )?;
        if !(200..300).contains(&status) {
            return Ok(("GAGAL_KIRIM".into(), Some(status)));
        }
        let failed = body
            .get("FailedInstancesCount")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        let count = body.get("InstancesCount").and_then(Value::as_i64);
        if failed > 0 || count == Some(0) {
            Ok(("GAGAL_KIRIM".into(), Some(status)))
        } else {
            Ok(("DITERIMA_ROUTER".into(), Some(status)))
        }
    }

    fn instance_file(&self, id: &str) -> Result<Vec<u8>> {
        ensure!(Self::safe_id(id), "ID instance Orthanc tidak valid");
        let (status, bytes) = self.request("GET", &format!("/instances/{id}/file"), None)?;
        ensure!(
            (200..300).contains(&status),
            "Orthanc gagal membaca file instance (HTTP {status})"
        );
        Ok(bytes)
    }
}

fn tag(row: &Value, key: &str) -> String {
    row.pointer(&format!("/MainDicomTags/{key}"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned()
}
fn num(s: String) -> Option<i64> {
    s.parse().ok()
}
fn valid_uid(uid: &str) -> bool {
    !uid.is_empty()
        && uid.len() <= 64
        && !uid.starts_with('.')
        && !uid.contains("..")
        && uid.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

fn started(date: &str, time: &str, zone: Tz) -> Option<String> {
    let date = NaiveDate::parse_from_str(date.trim(), "%Y%m%d").ok()?;
    let digits = time.trim().split('.').next().unwrap_or("");
    let (h, m, s) = match digits.len() {
        6.. => (&digits[0..2], &digits[2..4], &digits[4..6]),
        4..=5 => (&digits[0..2], &digits[2..4], "00"),
        2..=3 => (&digits[0..2], "00", "00"),
        _ => ("00", "00", "00"),
    };
    let time = NaiveTime::from_hms_opt(h.parse().ok()?, m.parse().ok()?, s.parse().ok()?)?;
    let dt = date.and_time(time);
    Some(zone.from_local_datetime(&dt).single()?.to_rfc3339())
}

fn imaging_payload(
    info: &StudyInfo,
    service: &Value,
    org: &str,
    acsn: &str,
    id: Option<&str>,
) -> Result<Value> {
    ensure!(
        valid_uid(&info.uid) && !info.series.is_empty(),
        "Study tidak memiliki UID/series DICOM yang valid"
    );
    let patient = ref_id(service, "subject");
    ensure!(
        !patient.is_empty(),
        "ServiceRequest tidak mempunyai referensi Patient"
    );
    let encounter = ref_id(service, "encounter");
    let service_id = service.get("id").and_then(Value::as_str).unwrap_or("");
    let mut modalities = Vec::new();
    let mut total = 0usize;
    let mut sorted = info.series.clone();
    sorted.sort_by(|a, b| {
        a.number
            .unwrap_or(i64::MAX)
            .cmp(&b.number.unwrap_or(i64::MAX))
            .then(a.uid.cmp(&b.uid))
    });
    let mut series = Vec::new();
    for s in sorted {
        ensure!(
            valid_uid(&s.uid) && !s.instances.is_empty(),
            "Series DICOM tidak valid"
        );
        let mut instances = s.instances.clone();
        instances.sort_by(|a, b| {
            a.number
                .unwrap_or(i64::MAX)
                .cmp(&b.number.unwrap_or(i64::MAX))
                .then(a.sop_uid.cmp(&b.sop_uid))
        });
        let instance_json = instances.iter().map(|i| {
            ensure!(valid_uid(&i.sop_uid) && valid_uid(&i.sop_class), "SOP UID DICOM tidak valid");
            let mut item=json!({"uid":i.sop_uid,"sopClass":{"system":"urn:ietf:rfc:3986","code":format!("urn:oid:{}",i.sop_class)},"title":if i.image_type.is_empty(){"ORIGINAL\\PRIMARY"}else{&i.image_type}});
            if let Some(n)=i.number { item["number"]=json!(n); }
            Ok(item)
        }).collect::<Result<Vec<_>>>()?;
        total += instance_json.len();
        if !s.modality.is_empty() && !modalities.contains(&s.modality) {
            modalities.push(s.modality.clone());
        }
        let mut series_item = json!({"uid":s.uid,"description":if s.description.is_empty(){"No Description"}else{&s.description},"numberOfInstances":instance_json.len(),"instance":instance_json});
        if !s.modality.is_empty() {
            series_item["modality"] = json!({"system":DCM,"code":s.modality});
        }
        if let Some(n) = s.number {
            series_item["number"] = json!(n);
        }
        if let Some(date) = started(&s.date, &s.time, chrono_tz::Asia::Jakarta) {
            series_item["started"] = json!(date);
        }
        series.push(series_item);
    }
    let mut payload = json!({"resourceType":"ImagingStudy","status":"available","identifier":[
        {"use":"usual","type":{"coding":[{"system":"http://terminology.hl7.org/CodeSystem/v2-0203","code":"ACSN"}]},"system":format!("{ACNS}{org}"),"value":acsn},
        {"system":"urn:dicom:uid","value":format!("urn:oid:{}",info.uid)}],
        "subject":{"reference":format!("Patient/{patient}")},"description":if info.description.is_empty(){"No Description"}else{&info.description},
        "modality":modalities.iter().map(|m|json!({"system":DCM,"code":m})).collect::<Vec<_>>(),"numberOfSeries":series.len(),"numberOfInstances":total,"series":series});
    if let Some(id) = id {
        payload["id"] = json!(id);
    }
    if !encounter.is_empty() {
        payload["encounter"] = json!({"reference":format!("Encounter/{encounter}")});
    }
    if !service_id.is_empty() {
        payload["basedOn"] = json!([{"reference":format!("ServiceRequest/{service_id}")}]);
    }
    if let Some(date) = started(&info.date, &info.time, chrono_tz::Asia::Jakarta) {
        payload["started"] = json!(date);
    }
    Ok(payload)
}

fn ref_id(resource: &Value, property: &str) -> String {
    resource
        .get(property)
        .and_then(|x| x.get("reference"))
        .and_then(Value::as_str)
        .unwrap_or("")
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_owned()
}

fn service_identity_matches(service: &Value, patient: &str, encounter: &str) -> bool {
    !patient.is_empty()
        && !encounter.is_empty()
        && service["resourceType"] == "ServiceRequest"
        && service
            .pointer("/subject/reference")
            .and_then(Value::as_str)
            == Some(format!("Patient/{patient}").as_str())
        && service
            .pointer("/encounter/reference")
            .and_then(Value::as_str)
            == Some(format!("Encounter/{encounter}").as_str())
}

fn service_payload(
    order: &Order,
    patient: &str,
    practitioner: &str,
    org: &str,
    zone: Tz,
) -> Result<Value> {
    let acsn = order.acsn();
    let mut payload = json!({"resourceType":"ServiceRequest","identifier":[{"system":format!("{ACNS}{org}"),"value":acsn}],"status":"active","intent":"order",
        "category":[{"coding":[{"system":"http://snomed.info/sct","code":"363679005","display":"Imaging"}]}],
        "code":{"coding":[{"system":order.map_system,"code":order.map_code,"display":order.map_display}],"text":order.pemeriksaan},
        "subject":{"reference":format!("Patient/{patient}")},"encounter":{"reference":format!("Encounter/{}",order.encounter),"display":format!("Permintaan {} atas nama pasien {} No.RM {} No.Rawat {}, pada tanggal {} {}",order.pemeriksaan,order.nama_pasien,order.no_rm,order.no_rawat,order.tanggal,order.jam)},
        "authoredOn":local_time(&order.tanggal,&order.jam,zone)?,"requester":{"reference":format!("Practitioner/{practitioner}"),"display":order.nama_dokter},
        "performer":[{"reference":format!("Organization/{org}"),"display":"Ruang Radiologi/Petugas Radiologi"}]});
    if !order.diagnosis.is_empty() {
        payload["reasonCode"] = json!([{"text":order.diagnosis}]);
    }
    Ok(payload)
}

fn dicom_url(config: &Config, api: &Api) -> Result<String> {
    let fhir: url::Url = api.fhir_url().parse()?;
    let custom = config.optional("SATUSEHATDICOMURL")?;
    let mut target: url::Url = if custom.trim().is_empty() {
        fhir.clone()
    } else {
        custom.parse().context("SATUSEHATDICOMURL tidak valid")?
    };
    ensure!(
        target.scheme() == "https"
            && target.host_str() == fhir.host_str()
            && target.port_or_known_default() == fhir.port_or_known_default()
            && target.username().is_empty()
            && target.password().is_none()
            && target.query().is_none()
            && target.fragment().is_none(),
        "URL unggah DICOM harus HTTPS pada host SATUSEHAT yang sama"
    );
    if custom.trim().is_empty() {
        target.set_path(DEFAULT_DICOM_PATH);
    }
    Ok(target.to_string().trim_end_matches('/').to_owned())
}

/// Evaluasi respons per SOP Instance, bukan HTTP status saja.
fn classify_upload(status: u16, body: &str, expected: &str) -> String {
    if matches!(status, 401 | 403) {
        return "AUTENTIKASI_GAGAL".into();
    }
    let json = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let root = if let Some(a) = json.as_array() {
        a.first().filter(|_| a.len() == 1).unwrap_or(&Value::Null)
    } else {
        &json
    };
    let sequence = |tag: &str| {
        root.pointer(&format!("/{tag}/Value"))
            .and_then(Value::as_array)
    };
    let matches_uid =
        |r: &&Value| r.pointer("/00081155/Value/0").and_then(Value::as_str) == Some(expected);
    let failures = sequence("00081198")
        .into_iter()
        .flatten()
        .filter(matches_uid)
        .collect::<Vec<_>>();
    let duplicate = !failures.is_empty()
        && failures
            .iter()
            .all(|r| r.pointer("/00081197/Value/0").and_then(Value::as_i64) == Some(0x0111));
    if duplicate && ((200..300).contains(&status) || status == 409) {
        return "SUDAH_ADA".into();
    }
    if !(200..300).contains(&status) {
        return if matches!(status, 400 | 404 | 409 | 412 | 413 | 415 | 422) {
            "DITOLAK"
        } else {
            "LAYANAN_GAGAL"
        }
        .into();
    }
    if !failures.is_empty() {
        return "DITOLAK".into();
    }
    if sequence("00081199")
        .into_iter()
        .flatten()
        .any(|r| matches_uid(&r))
    {
        return "DIUNGGAH".into();
    }
    "RESPONS_TIDAK_PASTI".into()
}

fn upload_summary(body: &str) -> String {
    let root = serde_json::from_str::<Value>(body).unwrap_or(Value::Null);
    let root = if let Some(a) = root.as_array() {
        a.first().unwrap_or(&Value::Null)
    } else {
        &root
    };
    let codes = root
        .pointer("/00081198/Value")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.pointer("/00081197/Value/0").and_then(Value::as_u64))
        .map(|c| format!("0x{c:04X}"))
        .take(10)
        .collect::<Vec<_>>();
    if codes.is_empty() {
        "tanpa FailureReason DICOM yang dapat dibaca".into()
    } else {
        format!("FailureReason={}", codes.join(","))
    }
}
const IMAGE_HISTORY: &str = "riwayat-radiologi.jsonl";

/// Status yang membuat study tidak dikirim lagi sampai dilepas operator.
fn image_held(status: &str) -> bool {
    matches!(
        status,
        "MULAI"
            | "HASIL_TIDAK_PASTI"
            | "ACSN_DIUBAH"
            | "TIDAK_PASTI_UBAH_ACSN"
            | "IMAGINGSTUDY_ADA"
    )
}

pub(super) struct HeldStudy {
    pub(super) acsn: String,
    pub(super) status: String,
    pub(super) time: String,
}

pub(super) fn held_studies(folder: &Path) -> Result<Vec<HeldStudy>> {
    let mut held = load_image_states(&folder.join(IMAGE_HISTORY))?
        .into_values()
        .filter(|row| image_held(&row.status))
        .map(|row| HeldStudy {
            acsn: row.acsn,
            status: row.status,
            time: row.time,
        })
        .collect::<Vec<_>>();
    held.sort_by(|a, b| a.acsn.cmp(&b.acsn));
    Ok(held)
}

/// Membolehkan study yang ditahan dikirim lagi.
pub(super) fn release_study(folder: &Path, acsn: &str) -> Result<()> {
    let path = folder.join(IMAGE_HISTORY);
    let states = load_image_states(&path)?;
    let row = states
        .get(acsn)
        .filter(|row| image_held(&row.status))
        .with_context(|| format!("Tidak ada study ditahan dengan ACSN {acsn}"))?;
    // Baris yang terpotong tidak boleh menyatu dengan catatan baru.
    if fs::read(&path)?.last().is_some_and(|b| *b != b'\n') {
        OpenOptions::new()
            .append(true)
            .open(&path)?
            .write_all(b"\n")?;
    }
    save_image_outcome(&path, acsn, &row.study_id, "DILEPAS", None, "")
}

fn save_image_outcome(
    path: &Path,
    acsn: &str,
    study_id: &str,
    status: &str,
    http: Option<u16>,
    id: &str,
) -> Result<()> {
    append(
        path,
        &ImageOutcome {
            attempt: uuid_like(),
            time: Utc::now().to_rfc3339(),
            acsn: acsn.into(),
            study_id: study_id.into(),
            status: status.into(),
            http_status: http,
            fhir_id: id.into(),
        },
    )
}
/// Penanda percobaan berbentuk GUID supaya riwayatnya terbaca versi .NET.
fn uuid_like() -> String {
    crate::delivery::attempt_id("radiologi")
}

fn run_service_requests(
    config: &Config,
    api: &mut Api,
    orders: &[Order],
    org: &str,
    path: &Path,
    zone: Tz,
) -> Result<()> {
    let previous = load_service_states(path)?;
    let mut patients: HashMap<String, Option<String>> = HashMap::new();
    let mut practitioners: HashMap<String, Option<String>> = HashMap::new();
    let mut visited = HashSet::new();
    for order in orders.iter().filter(|o| !o.has_service_request) {
        if crate::stopping() {
            break;
        }
        if !visited.insert((order.noorder.clone(), order.kd_jenis.clone())) {
            continue;
        }
        let reason = if !order.acsn_valid() {
            Some("ACSN tidak valid")
        } else if order.encounter.is_empty() {
            Some("Encounter belum tercatat")
        } else if order.map_code.is_empty() || order.map_system.is_empty() {
            Some("mapping pemeriksaan radiologi belum lengkap")
        } else if !valid_nik(&order.nik_pasien) {
            Some("NIK pasien tidak valid")
        } else if !valid_nik(&order.nik_dokter) {
            Some("NIK dokter tidak valid")
        } else if !plausible_mapping(order) {
            Some("mapping pemeriksaan tidak sesuai nama pemeriksaan")
        } else {
            None
        };
        if let Some(reason) = reason {
            eprintln!("ServiceRequest {} dilewati: {reason}", order.acsn());
            continue;
        }
        let acsn = order.acsn();
        let fingerprint = fingerprint(order, org);
        let mut outcome = ServiceOutcome {
            attempt: uuid_like(),
            time: Utc::now().to_rfc3339(),
            acsn: acsn.clone(),
            status: "MULAI".into(),
            http_status: None,
            fingerprint: fingerprint.clone(),
            service_request_id: String::new(),
            issue: String::new(),
        };
        append(path, &outcome)?;
        let fail = |status: &str, issue: &str| ServiceOutcome {
            status: status.into(),
            issue: issue.into(),
            time: Utc::now().to_rfc3339(),
            ..outcome.clone()
        };
        if previous.get(&acsn).is_some_and(|p| {
            p.fingerprint == fingerprint
                && matches!(
                    p.status.as_str(),
                    "NIK_PASIEN_TIDAK_DITEMUKAN" | "NIK_DOKTER_TIDAK_DITEMUKAN" | "DITOLAK"
                )
        }) {
            eprintln!(
                "ServiceRequest {acsn} dilewati: sebelumnya ditolak atau NIK tidak ditemukan dan data belum berubah"
            );
            continue;
        }
        let result = (|| -> Result<(String, u16, String)> {
            let patient = if let Some(id) = patients.get(&order.nik_pasien) {
                id.clone()
            } else {
                let id = api.lookup("Patient", &format!("{NIK_SYSTEM}|{}", order.nik_pasien))?;
                patients.insert(order.nik_pasien.clone(), id.clone());
                id
            };
            let Some(patient) = patient else {
                return Ok(("NIK_PASIEN_TIDAK_DITEMUKAN".into(), 0, String::new()));
            };
            let practitioner = if let Some(id) = practitioners.get(&order.nik_dokter) {
                id.clone()
            } else {
                let id = api.lookup(
                    "Practitioner",
                    &format!("{NIK_SYSTEM}|{}", order.nik_dokter),
                )?;
                practitioners.insert(order.nik_dokter.clone(), id.clone());
                id
            };
            let Some(practitioner) = practitioner else {
                return Ok(("NIK_DOKTER_TIDAK_DITEMUKAN".into(), 0, String::new()));
            };
            if let Some(id) = api.lookup_acsn("ServiceRequest", org, &acsn)? {
                return Ok(("SUDAH_ADA_DI_SATUSEHAT".into(), 200, id));
            }
            let payload = service_payload(order, &patient, &practitioner, org, zone)?;
            let (status, body) = api.request("POST", "/ServiceRequest", Some(&payload))?;
            if (200..300).contains(&status) {
                let id = body
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .context("SATUSEHAT tidak mengembalikan ID ServiceRequest")?;
                return Ok(("TERKIRIM".into(), status, id.to_owned()));
            }
            Ok((
                if matches!(status, 401 | 403) {
                    "AUTENTIKASI_GAGAL".into()
                } else if (400..500).contains(&status) && status != 429 {
                    "DITOLAK".into()
                } else {
                    format!("LAYANAN_GAGAL_{status}")
                },
                status,
                body.pointer("/issue/0/code")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            ))
        })();
        match result {
            Ok((status, http, value))
                if status == "TERKIRIM" || status == "SUDAH_ADA_DI_SATUSEHAT" =>
            {
                match save_service_request(config, order, &value) {
                    Ok(()) => {
                        outcome.status = status;
                        outcome.http_status = Some(http);
                        outcome.service_request_id = value;
                    }
                    Err(error) => {
                        outcome = fail("TERKIRIM_GAGAL_SIMPAN", "database");
                        append(path, &outcome)?;
                        return Err(error.context(
                            "ServiceRequest sudah dibuat tetapi ID gagal dicatat di Khanza",
                        ));
                    }
                }
            }
            Ok((status, http, issue)) => {
                outcome = fail(&status, &issue);
                if http > 0 {
                    outcome.http_status = Some(http);
                }
            }
            Err(error) => {
                outcome = fail("GAGAL_KONEKSI", "");
                append(path, &outcome)?;
                return Err(error.context(format!("ServiceRequest {acsn} gagal")));
            }
        }
        append(path, &outcome)?;
        if matches!(
            outcome.status.as_str(),
            "TERKIRIM" | "SUDAH_ADA_DI_SATUSEHAT"
        ) {
            println!("ServiceRequest {acsn} {}", outcome.status);
        } else {
            eprintln!(
                "ServiceRequest {acsn}: {}{}",
                outcome.status,
                outcome
                    .http_status
                    .map(|code| format!(" (HTTP {code})"))
                    .unwrap_or_default()
            );
        }
        if outcome.status.starts_with("LAYANAN_GAGAL") || outcome.status == "AUTENTIKASI_GAGAL" {
            bail!("Pengiriman ServiceRequest dihentikan ({})", outcome.status);
        }
    }
    Ok(())
}

/// Membaca ServiceRequest ber-ACSN ini; None bila belum ada di SATUSEHAT.
fn read_service_request(api: &mut Api, org: &str, acsn: &str) -> Result<Option<Value>> {
    let Some(id) = api.lookup_acsn("ServiceRequest", org, acsn)? else {
        return Ok(None);
    };
    let (status, service) = api.request("GET", &format!("/ServiceRequest/{id}"), None)?;
    ensure!(
        status == 200,
        "Gagal membaca ServiceRequest (HTTP {status})"
    );
    Ok(Some(service))
}

/// Belum ada yang dikirim ke SATUSEHAT, jadi study ini boleh dicoba lagi di putaran berikutnya.
fn not_ready(acsn: &str, error: anyhow::Error) -> (String, Option<u16>) {
    eprintln!("Radiologi {acsn} belum bisa dikirim: {error:#}");
    ("GAGAL_PERSIAPAN".into(), None)
}

/// Err berarti hasilnya tidak pasti (PACS atau SATUSEHAT mungkin sudah berubah); pemanggil
/// menahan study itu. Kegagalan yang pasti belum mengubah SATUSEHAT dikembalikan sebagai status.
fn send_direct(
    api: &mut Api,
    orthanc: &Orthanc,
    study: &Study,
    order: &Order,
    org: &str,
    url: &str,
    journal: &Path,
) -> Result<(String, Option<u16>)> {
    let acsn = order.acsn();
    let mut study_id = study.id.clone();
    let rename = study.accession != acsn;
    // Semua yang bisa gagal diperiksa dulu, sebelum nomor di PACS diubah.
    let prepared = (|| -> Result<_> {
        let Some(service) = read_service_request(api, org, &acsn)? else {
            return Ok(None);
        };
        let expected_patient = api
            .lookup("Patient", &format!("{NIK_SYSTEM}|{}", order.nik_pasien))?
            .context("NIK pasien tidak ditemukan saat verifikasi gambar")?;
        ensure!(
            service_identity_matches(&service, &expected_patient, &order.encounter),
            "Patient/Encounter ServiceRequest tidak cocok dengan order lokal; gambar tidak dikirim"
        );
        let info = orthanc.study_info(&study_id)?;
        imaging_payload(&info, &service, org, &acsn, None)?;
        Ok(Some((service, info)))
    })();
    let (service, mut info) = match prepared {
        Ok(Some(ready)) => ready,
        // Study yang belum bernomor dibiarkan bisa dipasangkan lagi.
        Ok(None) if rename => {
            return Ok(not_ready(
                &acsn,
                anyhow::anyhow!(
                    "ID ServiceRequest ada di Khanza, tetapi tidak ditemukan di SATUSEHAT berdasarkan ACSN; periksa ID, ACSN, dan organisasi sebelum membuat ulang"
                ),
            ));
        }
        Ok(None) => return Ok(("SERVICEREQUEST_TIDAK_ADA".into(), None)),
        Err(error) => return Ok(not_ready(&acsn, error)),
    };
    if rename {
        let (status, id, http) = orthanc.modify_accession(&study_id, &acsn)?;
        study_id = id;
        save_image_outcome(journal, &acsn, &study_id, &status, http, "")?;
        if status != "ACSN_DIUBAH" {
            return Ok((status, http));
        }
        // Orthanc membuat study baru dengan UID baru.
        info = match orthanc.study_info(&study_id) {
            Ok(info) => info,
            Err(error) => return Ok(not_ready(&acsn, error)),
        };
    }
    let prepared = api
        .lookup_acsn("ImagingStudy", org, &acsn)
        .and_then(|existing| {
            let payload = imaging_payload(&info, &service, org, &acsn, existing.as_deref())?;
            Ok((existing, payload))
        });
    let (existing, payload) = match prepared {
        Ok(ready) => ready,
        Err(error) => return Ok(not_ready(&acsn, error)),
    };
    let method = if existing.is_some() { "PUT" } else { "POST" };
    let path = existing
        .as_ref()
        .map(|id| format!("/ImagingStudy/{id}"))
        .unwrap_or_else(|| "/ImagingStudy".into());
    let (status, body) = api.request(method, &path, Some(&payload))?;
    if !(200..300).contains(&status) {
        return Ok((
            if matches!(status, 401 | 403) {
                "AUTENTIKASI_GAGAL"
            } else {
                "GAGAL_IMAGINGSTUDY"
            }
            .into(),
            Some(status),
        ));
    }
    let fhir_id = body
        .get("id")
        .and_then(Value::as_str)
        .or(existing.as_deref())
        .context("ID ImagingStudy kosong")?
        .to_owned();
    for series in &info.series {
        for instance in &series.instances {
            // Belum lengkap: dicoba lagi nanti; gambar yang sudah masuk dikenali sebagai sudah ada.
            if crate::stopping() {
                return Ok(("DIHENTIKAN".into(), None));
            }
            let bytes = orthanc.instance_file(&instance.id)?;
            let (status, body) = api.upload_dicom(url, &fhir_id, &bytes)?;
            let result = classify_upload(status, &body, &instance.sop_uid);
            if !matches!(result.as_str(), "DIUNGGAH" | "SUDAH_ADA") {
                append(
                    &journal.with_file_name("riwayat-upload-dicom.jsonl"),
                    &json!({"Time":Utc::now().to_rfc3339(),"Acsn":acsn,"HttpStatus":status,"Status":result,"Issue":upload_summary(&body)}),
                )?;
                eprintln!(
                    "Radiologi {acsn}: HTTP {status}, {result}; {}",
                    upload_summary(&body)
                );
                if result == "RESPONS_TIDAK_PASTI" {
                    return Ok(("HASIL_TIDAK_PASTI".into(), Some(status)));
                }
                return Ok((
                    if matches!(result.as_str(), "AUTENTIKASI_GAGAL") {
                        result
                    } else {
                        "GAGAL_UNGGAH".into()
                    },
                    Some(status),
                ));
            }
        }
    }
    save_image_outcome(
        journal,
        &acsn,
        &study_id,
        "DIUNGGAH_SATUSEHAT",
        Some(200),
        &fhir_id,
    )?;
    Ok(("DIUNGGAH_SATUSEHAT".into(), Some(200)))
}

/// `allow_rename`: boleh memasangkan study yang ACSN-nya beda lalu mengubah ACSN di PACS.
/// Sapuan riwayat lama hanya mengirim study yang ACSN-nya sudah sama dengan order.
fn run_inner(
    config: &Config,
    scope: &Scope,
    folder: &Path,
    org: &str,
    orthanc: &Orthanc,
    api: &mut Api,
    allow_rename: bool,
) -> Result<()> {
    let service_journal = folder.join("riwayat-servicerequest.jsonl");
    let image_journal = folder.join(IMAGE_HISTORY);
    let zone = chrono_tz::Asia::Jakarta;
    let mut orders = read_orders(config, scope)?;
    if orders.is_empty() {
        return Ok(());
    }
    if crate::backlog::enabled("SIMRS_AUTOMAP_RADIOLOGI") {
        let mapped = apply_mapping(config, &orders, &mapping_dictionary(folder)?, folder)?;
        if mapped > 0 {
            orders = read_orders(config, scope)?;
            eprintln!(
                "Mapping radiologi: {mapped} baris berubah (lihat riwayat-mapping-radiologi.jsonl); hasil dibaca ulang."
            );
        }
    }
    // Seperti versi .NET: order yang kunjungannya belum ber-Encounter (mis. tanggal daftar di
    // luar rentang putaran) dibuatkan Encounter dulu, dengan syarat yang sama.
    let mut without = orders
        .iter()
        .filter(|o| !o.has_service_request && o.encounter.is_empty())
        .map(|o| o.no_rawat.clone())
        .collect::<Vec<_>>();
    without.sort();
    without.dedup();
    if !without.is_empty() {
        crate::satusehat::send_encounters_for(config, api, &without, org, folder)?;
        orders = read_orders(config, scope)?;
    }
    run_service_requests(config, api, &orders, org, &service_journal, zone)?;
    orders = read_orders(config, scope)?;
    let (from, to) = match scope {
        Scope::Window(from, to) => (*from, *to),
        Scope::Visits(_) => {
            let today = crate::schedule::now().date();
            let first = orders
                .iter()
                .filter_map(|o| NaiveDate::parse_from_str(&o.tanggal, "%Y-%m-%d").ok())
                .min()
                .unwrap_or(today);
            (first, today)
        }
    };
    let mut studies = Vec::new();
    let patients = orders
        .iter()
        .filter(|o| !o.no_rm.is_empty())
        .map(|o| o.no_rm.clone())
        .collect::<HashSet<_>>();
    for patient in patients {
        if crate::stopping() {
            return Ok(());
        }
        studies.extend(orthanc.find(&patient, from, to)?);
    }
    let mut states = load_image_states(&image_journal)?;
    let mut sent = 0usize;
    let mut queue = Vec::<(&Study, &Order)>::new();
    for study in &studies {
        let patient_orders = orders
            .iter()
            .filter(|o| o.no_rm == study.patient)
            .collect::<Vec<_>>();
        let exact = patient_orders
            .iter()
            .find(|o| o.acsn() == study.accession)
            .copied();
        let selected = if let Some(order) = exact {
            Some(order)
        } else if !allow_rename {
            None
        } else {
            let patient_studies = studies
                .iter()
                .filter(|s| s.patient == study.patient)
                .collect::<Vec<_>>();
            let open_orders = patient_orders
                .iter()
                .copied()
                .filter(|o| {
                    o.has_service_request
                        && o.acsn_valid()
                        && !states.get(&o.acsn()).is_some_and(|s| {
                            matches!(
                                s.status.as_str(),
                                "DIUNGGAH_SATUSEHAT"
                                    | "DITERIMA_ROUTER"
                                    | "TERKIRIM"
                                    | "IMAGINGSTUDY_ADA"
                                    | "HASIL_TIDAK_PASTI"
                                    | "TIDAK_PASTI_UBAH_ACSN"
                                    | "ACSN_DIUBAH"
                                    | "MULAI"
                            )
                        })
                })
                .filter(|o| patient_studies.iter().all(|s| s.accession != o.acsn()))
                .collect::<Vec<_>>();
            let open_studies = patient_studies
                .iter()
                .filter(|s| patient_orders.iter().all(|o| o.acsn() != s.accession))
                .collect::<Vec<_>>();
            let order_date = open_orders
                .first()
                .map(|order| order.tanggal.replace('-', ""));
            if open_orders.len() == 1
                && open_studies.len() == 1
                && study.stable
                && order_date
                    .as_deref()
                    .is_some_and(|date| study.date.as_str() >= date)
            {
                Some(open_orders[0])
            } else {
                None
            }
        };
        let Some(order) = selected else {
            if !allow_rename {
                // Sapuan riwayat: study tanpa ACSN yang sama memang tidak diproses otomatis.
                continue;
            }
            eprintln!(
                "Study {} menunggu: pasangan order tidak unik, ACSN/tanggal tidak cocok atau status ditahan; periksa manual",
                study.id
            );
            continue;
        };
        let acsn = order.acsn();
        if !order.has_service_request
            || !order.acsn_valid()
            || order.no_rm != study.patient
            || !study.stable
        {
            eprintln!(
                "Radiologi {acsn} menunggu: ServiceRequest/ACSN/PatientID/stabilitas study belum memenuhi syarat"
            );
            continue;
        }
        if states.get(&acsn).is_some_and(|s| {
            matches!(
                s.status.as_str(),
                "DIUNGGAH_SATUSEHAT"
                    | "DITERIMA_ROUTER"
                    | "TERKIRIM"
                    | "IMAGINGSTUDY_ADA"
                    | "HASIL_TIDAK_PASTI"
                    | "ACSN_DIUBAH"
                    | "MULAI"
            )
        }) {
            continue;
        }
        queue.push((study, order));
    }
    let mut counts = HashMap::<String, usize>::new();
    for (_, order) in &queue {
        *counts.entry(order.acsn()).or_default() += 1;
    }
    let duplicates = counts
        .into_iter()
        .filter_map(|(acsn, count)| (count > 1).then_some(acsn))
        .collect::<HashSet<_>>();
    for acsn in &duplicates {
        eprintln!("Radiologi {acsn} dilewati: ACSN cocok dengan lebih dari satu study.");
    }
    queue.retain(|(_, order)| !duplicates.contains(&order.acsn()));
    let mode = std::env::var("SIMRS_DICOM_SEND_MODE").unwrap_or_else(|_| "direct".into());
    ensure!(
        matches!(mode.as_str(), "direct" | "router"),
        "SIMRS_DICOM_SEND_MODE harus direct atau router"
    );
    let direct = mode == "direct";
    let dicom_url = if direct {
        Some(dicom_url(config, api)?)
    } else {
        None
    };
    for (study, order) in queue {
        if crate::stopping() {
            break;
        }
        let acsn = order.acsn();
        save_image_outcome(&image_journal, &acsn, &study.id, "MULAI", None, "")?;
        let result = if direct {
            send_direct(
                api,
                orthanc,
                study,
                order,
                org,
                dicom_url.as_deref().expect("URL DICOM sudah divalidasi"),
                &image_journal,
            )
        } else if study.accession != acsn {
            match orthanc.modify_accession(&study.id, &acsn) {
                Ok((s, _new_id, h)) if s != "ACSN_DIUBAH" => Ok((s, h)),
                Ok((_, new_id, _)) => orthanc.send_router(&new_id),
                Err(error) => Err(error),
            }
        } else {
            orthanc.send_router(&study.id)
        };
        let (status, http) = match result {
            Ok(result) => result,
            Err(error) => {
                save_image_outcome(
                    &image_journal,
                    &acsn,
                    &study.id,
                    "HASIL_TIDAK_PASTI",
                    None,
                    "",
                )?;
                return Err(error.context(format!("Pengiriman study {acsn} terhenti")));
            }
        };
        if status != "DIUNGGAH_SATUSEHAT" {
            save_image_outcome(&image_journal, &acsn, &study.id, &status, http, "")?;
        } else {
            sent += 1;
        }
        states.insert(
            acsn.clone(),
            ImageOutcome {
                attempt: uuid_like(),
                time: Utc::now().to_rfc3339(),
                acsn,
                study_id: study.id.clone(),
                status: status.clone(),
                http_status: http,
                fhir_id: String::new(),
            },
        );
        if !matches!(
            status.as_str(),
            "DIUNGGAH_SATUSEHAT"
                | "DITERIMA_ROUTER"
                | "SERVICEREQUEST_TIDAK_ADA"
                | "GAGAL_PERSIAPAN"
                | "DIHENTIKAN"
                | "GAGAL_IMAGINGSTUDY"
                | "GAGAL_UNGGAH"
                | "GAGAL_KIRIM"
                | "GAGAL_UBAH_ACSN"
        ) {
            bail!("Pengiriman radiologi dihentikan ({status})");
        }
    }
    println!("Radiologi SATUSEHAT: {sent} study dikirim.");
    Ok(())
}

pub fn run(
    config: &Config,
    from: NaiveDate,
    to: NaiveDate,
    folder: &Path,
    api: &mut Api,
) -> Result<()> {
    let org = config.get(SATU[4])?;
    ensure!(
        !org.is_empty() && org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "IDSATUSEHAT tidak valid"
    );
    let Some(orthanc) = Orthanc::new(config)? else {
        eprintln!("Orthanc belum dikonfigurasi; pengiriman radiologi dilewati.");
        return Ok(());
    };
    run_inner(
        config,
        &Scope::Window(from, to),
        folder,
        &org,
        &orthanc,
        api,
        true,
    )
}

/// Radiologi untuk kunjungan tertentu (sapuan semua riwayat). ACSN di PACS tidak diubah.
pub fn run_for_visits(
    config: &Config,
    no_rawat: &[String],
    folder: &Path,
    api: &mut Api,
) -> Result<()> {
    let org = config.get(SATU[4])?;
    ensure!(
        !org.is_empty() && org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "IDSATUSEHAT tidak valid"
    );
    let Some(orthanc) = Orthanc::new(config)? else {
        return Ok(());
    };
    run_inner(
        config,
        &Scope::Visits(no_rawat),
        folder,
        &org,
        &orthanc,
        api,
        false,
    )
}

#[cfg(test)]
mod upload_regression_tests {
    use super::*;
    fn failed(code: u32) -> String {
        json!({"00081198":{"vr":"SQ","Value":[{"00081155":{"vr":"UI","Value":["1.2.3"]},"00081197":{"vr":"US","Value":[code]}}]}}).to_string()
    }
    #[test]
    fn duplicate_is_not_same_as_generic_409() {
        assert_eq!(classify_upload(409, &failed(0x0111), "1.2.3"), "SUDAH_ADA");
        assert_eq!(classify_upload(409, &failed(0x0122), "1.2.3"), "DITOLAK");
        assert_eq!(classify_upload(409, "conflict", "1.2.3"), "DITOLAK");
        assert_eq!(
            classify_upload(401, &failed(0x0111), "1.2.3"),
            "AUTENTIKASI_GAGAL"
        );
    }
    #[test]
    fn malformed_2xx_cannot_be_counted_as_uploaded() {
        for body in ["<html>error</html>", "{}", "[]"] {
            assert_eq!(classify_upload(200, body, "1.2.3"), "RESPONS_TIDAK_PASTI");
        }
        assert_eq!(classify_upload(200, &failed(0xA900), "1.2.3"), "DITOLAK");
    }
    #[test]
    fn success_requires_the_requested_instance() {
        let body =
            json!({"00081199":{"vr":"SQ","Value":[{"00081155":{"vr":"UI","Value":["1.2.3"]}}]}})
                .to_string();
        assert_eq!(classify_upload(200, &body, "1.2.3"), "DIUNGGAH");
        assert_eq!(classify_upload(200, &body, "9.8.7"), "RESPONS_TIDAK_PASTI");
        assert_eq!(
            classify_upload(200, &failed(0x0111), "9.8.7"),
            "RESPONS_TIDAK_PASTI"
        );
    }
    #[test]
    fn failure_summary_is_safe_and_actionable() {
        assert_eq!(upload_summary(&failed(0xA900)), "FailureReason=0xA900");
        assert!(!upload_summary("PRIVATE PATIENT TEXT").contains("PRIVATE"));
    }
    #[test]
    fn legacy_imagingstudy_state_is_visible_for_reconciliation() {
        assert!(image_held("IMAGINGSTUDY_ADA"));
        assert!(!image_held("DIUNGGAH_SATUSEHAT"));
    }
    #[test]
    fn service_request_must_belong_to_both_patient_and_encounter() {
        let s = json!({"resourceType":"ServiceRequest","subject":{"reference":"Patient/p1"},"encounter":{"reference":"Encounter/e1"}});
        assert!(service_identity_matches(&s, "p1", "e1"));
        assert!(!service_identity_matches(&s, "p2", "e1"));
        assert!(!service_identity_matches(&s, "p1", "e2"));
        assert!(!service_identity_matches(&s, "p1", ""));
    }
}
