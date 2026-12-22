macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }
macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    config::{Config, SATU},
    database,
    delivery::{self, Post, Streak},
};
use anyhow::{Context, Result, bail, ensure};
use chrono::{NaiveDate, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
    thread,
    time::Duration,
};

pub(super) const NIK_SYSTEM: &str = "https://fhir.kemkes.go.id/id/nik";
const ORG_SYSTEM: &str = "http://sys-ids.kemkes.go.id/encounter/";

/// Hasil pemeriksaan sebelum POST Encounter.
enum Prepared {
    Ready(Value),
    Found(String),
    NikNotFound(&'static str),
}

#[derive(Clone)]
pub(super) struct Visit {
    pub(super) no_rawat: String,
    pub(super) tanggal: String,
    pub(super) jam: String,
    pub(super) status_lanjut: String,
    pub(super) kd_poli: String,
    pub(super) nama_pasien: String,
    pub(super) nik_pasien: String,
    pub(super) nama_dokter: String,
    pub(super) nik_dokter: String,
    pub(super) nama_poli: String,
    pub(super) id_lokasi: String,
    pub(super) id_encounter: String,
    pub(super) status_bayar: String,
}
#[derive(Clone)]
pub(super) struct Api {
    fhir: String,
    auth: String,
    client: String,
    secret: String,
    agent: ureq::Agent,
    token: Option<(String, i64)>,
    ids: HashMap<String, Option<String>>,
    /// Jarak antar permintaan sesudah pernah dibatasi; nol selama SATUSEHAT tidak mengeluh.
    gap: Duration,
    calm: u32,
    /// Cara menunggu; diganti saat pengujian.
    sleep: fn(Duration),
    pub(super) auth_failed: bool,
}

/// Jeda (detik) berurutan untuk satu permintaan yang dijawab HTTP 429; habis berarti menyerah.
const LIMIT_WAITS: [u64; 6] = [5, 10, 20, 30, 60, 60];
const GAP_STEP: Duration = Duration::from_millis(100);
const MAX_GAP: Duration = Duration::from_secs(1);

/// Lama menunggu sebelum percobaan berikutnya, mengikuti Retry-After bila lebih lama.
fn limit_wait(attempt: usize, retry_after: Option<&str>, now: i64) -> Option<u64> {
    let least = *LIMIT_WAITS.get(attempt)?;
    let asked = retry_after
        .and_then(|value| {
            value.trim().parse::<u64>().ok().or_else(|| {
                let date = chrono::DateTime::parse_from_rfc2822(value.trim()).ok()?;
                u64::try_from(date.timestamp() - now).ok()
            })
        })
        .unwrap_or(0);
    Some(asked.clamp(least, 120))
}

/// Kegagalan yang perlu dibedakan untuk menentukan boleh tidaknya kiriman diulang.
#[derive(Debug)]
pub(super) enum ApiError {
    /// Permintaan pasti belum sampai ke server.
    NotSent(String),
    /// Kredensial ditolak.
    Auth(u16),
    /// Server menjawab status yang menghentikan pencarian atau autentikasi.
    Http(u16, String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotSent(why) => write!(f, "Tidak dapat menghubungi SATUSEHAT ({why})"),
            Self::Auth(status) => write!(f, "Autentikasi SATUSEHAT gagal (HTTP {status})"),
            Self::Http(status, what) => write!(f, "{what} (HTTP {status})"),
        }
    }
}

impl std::error::Error for ApiError {}

impl Api {
    pub(super) fn new(config: &Config) -> Result<Self> {
        let [fhir_key, auth_key, client_key, secret_key, _] = SATU else {
            unreachable!()
        };
        let fhir = config.get(fhir_key)?;
        let auth = config.optional(auth_key)?;
        let fhir_url: url::Url = fhir
            .parse()
            .map_err(|_| anyhow::anyhow!("URLFHIRSATUSEHAT tidak valid"))?;
        ensure!(
            fhir_url.scheme() == "https"
                && fhir_url.username().is_empty()
                && fhir_url.password().is_none()
                && fhir_url.query().is_none()
                && fhir_url.fragment().is_none(),
            "URLFHIRSATUSEHAT harus HTTPS tanpa kredensial, query, atau fragmen"
        );
        let auth = if auth.trim().is_empty() {
            match fhir_url.host_str().unwrap_or("") {
                "api-satusehat.kemkes.go.id" => "https://api-satusehat.kemkes.go.id/oauth2/v1",
                "api-satusehat.dto.kemkes.go.id" => {
                    "https://api-satusehat.dto.kemkes.go.id/oauth2/v1"
                }
                "api-satusehat-stg.dto.kemkes.go.id" => {
                    "https://api-satusehat-stg.dto.kemkes.go.id/oauth2/v1"
                }
                _ => bail!("URLAUTHSATUSEHAT perlu diisi untuk host FHIR ini"),
            }
            .to_owned()
        } else {
            auth
        };
        let auth_url: url::Url = auth
            .parse()
            .map_err(|_| anyhow::anyhow!("URLAUTHSATUSEHAT tidak valid"))?;
        ensure!(
            auth_url.scheme() == "https"
                && auth_url.username().is_empty()
                && auth_url.password().is_none()
                && auth_url.query().is_none()
                && auth_url.fragment().is_none(),
            "URLAUTHSATUSEHAT harus HTTPS tanpa kredensial, query, atau fragmen"
        );
        let client = config.get(client_key)?;
        let secret = config.get(secret_key)?;
        Ok(Self {
            fhir: fhir.trim_end_matches('/').into(),
            auth: auth.trim_end_matches('/').into(),
            client,
            secret,
            agent: ureq::AgentBuilder::new()
                .redirects(0)
                .timeout_connect(Duration::from_secs(10))
                .timeout(Duration::from_secs(40))
                .build(),
            token: None,
            ids: HashMap::new(),
            gap: Duration::ZERO,
            calm: 0,
            sleep: thread::sleep,
            auth_failed: false,
        })
    }
    /// Dipanggil sebelum POST supaya gangguan autentikasi tidak dianggap kiriman tidak pasti.
    pub(super) fn get_token(&mut self) -> Result<String> {
        if let Some((token, expires)) = &self.token
            && Utc::now().timestamp() < *expires
        {
            return Ok(token.clone());
        }
        let response = self
            .agent
            .post(&format!(
                "{}/accesstoken?grant_type=client_credentials",
                self.auth
            ))
            .send_form(&[
                ("client_id", self.client.as_str()),
                ("client_secret", self.secret.as_str()),
            ]);
        let body = match response {
            Ok(r) => r
                .into_json::<Value>()
                .map_err(|_| ApiError::NotSent("respons autentikasi tidak terbaca".into()))?,
            // Dibatasi atau server bermasalah bukan berarti kredensialnya salah.
            Err(ureq::Error::Status(status @ (429 | 500..=599), _)) => {
                return Err(ApiError::Http(status, "Token SATUSEHAT belum didapat".into()).into());
            }
            Err(ureq::Error::Status(status, _)) => {
                self.auth_failed = true;
                return Err(ApiError::Auth(status).into());
            }
            // Apa pun gangguannya, permintaan FHIR belum dikirim.
            Err(ureq::Error::Transport(e)) => {
                return Err(ApiError::NotSent(e.kind().to_string()).into());
            }
        };
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                ApiError::NotSent("respons autentikasi tidak berisi access_token".into())
            })?
            .to_owned();
        let seconds = body
            .get("expires_in")
            .and_then(|v| {
                v.as_i64()
                    .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
            })
            .unwrap_or(3000)
            .max(30);
        self.token = Some((token.clone(), Utc::now().timestamp() + seconds - 120));
        Ok(token)
    }
    /// Memberi jarak antar permintaan setelah pernah dibatasi.
    fn pace(&self) {
        if !self.gap.is_zero() {
            (self.sleep)(self.gap);
        }
    }

    /// HTTP 429 berarti permintaan ditolak sebelum diproses, jadi aman diulang (termasuk
    /// POST) sesudah menunggu. True bila permintaan harus diulang.
    fn back_off(&mut self, status: u16, retry_after: Option<&str>, limited: &mut usize) -> bool {
        if status != 429 {
            // Lancar lagi: jarak dikurangi pelan-pelan.
            if !self.gap.is_zero() {
                self.calm += 1;
                if self.calm >= 50 {
                    self.gap = self.gap.saturating_sub(GAP_STEP);
                    self.calm = 0;
                }
            }
            return false;
        }
        self.calm = 0;
        self.gap = (self.gap + GAP_STEP).min(MAX_GAP);
        let Some(seconds) = limit_wait(*limited, retry_after, Utc::now().timestamp()) else {
            return false;
        };
        eprintln!("SATUSEHAT membatasi kecepatan kirim (429); menunggu {seconds} detik.");
        for _ in 0..seconds {
            if crate::stopping() {
                return false;
            }
            (self.sleep)(Duration::from_secs(1));
        }
        *limited += 1;
        true
    }

    pub(super) fn request(
        &mut self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<(u16, Value)> {
        ensure!(
            !self.auth_failed,
            "Autentikasi SATUSEHAT gagal; putaran dihentikan"
        );
        let mut renewed = false;
        let mut limited = 0;
        loop {
            self.pace();
            let token = self.get_token()?;
            let url = format!("{}{}", self.fhir, path);
            let request = match method {
                "GET" => self.agent.get(&url),
                "POST" => self.agent.post(&url),
                "PUT" => self.agent.put(&url),
                _ => bail!("HTTP method tidak dikenal"),
            }
            .set("Authorization", &format!("Bearer {token}"))
            .set("Accept", "application/fhir+json");
            let result = match body {
                Some(json) => request.send_json(json),
                None => request.call(),
            };
            let (status, response) = match result {
                Ok(r) => (r.status(), r),
                Err(ureq::Error::Status(code, r)) => (code, r),
                // Hanya jenis gangguan yang dicatat: alamatnya bisa memuat NIK.
                Err(ureq::Error::Transport(e)) => {
                    let kind = e.kind();
                    if matches!(
                        kind,
                        ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed
                    ) {
                        return Err(ApiError::NotSent(kind.to_string()).into());
                    }
                    bail!("Koneksi SATUSEHAT terputus ({kind})")
                }
            };
            if status == 401 && !renewed {
                self.token = None;
                renewed = true;
                continue;
            }
            if self.back_off(status, response.header("Retry-After"), &mut limited) {
                continue;
            }
            if matches!(status, 401 | 403) {
                self.auth_failed = true;
            }
            let value = response.into_json::<Value>().unwrap_or(Value::Null);
            return Ok((status, value));
        }
    }
    pub(super) fn lookup(&mut self, resource: &str, identifier: &str) -> Result<Option<String>> {
        let cache_key = format!("{resource}|{identifier}");
        if let Some(cached) = self.ids.get(&cache_key) {
            return Ok(cached.clone());
        }
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("identifier", identifier)
            .finish();
        let (status, bundle) = self.request("GET", &format!("/{resource}?{query}"), None)?;
        if status != 200 {
            let what = format!("Pencarian {resource} SATUSEHAT gagal");
            return Err(ApiError::Http(status, what).into());
        }
        let entries = bundle
            .get("entry")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut ids = entries
            .iter()
            .filter_map(|e| e.pointer("/resource/id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        ensure!(
            ids.len() <= 1,
            "Pencarian {resource} menemukan beberapa ID; pemeriksaan dihentikan"
        );
        let found = ids.into_iter().next();
        // Hasil kosong ServiceRequest/ImagingStudy dapat berubah setelah POST dalam putaran yang
        // sama. NIK Patient/Practitioner tidak dibuat oleh program ini, jadi "tidak ditemukan"
        // aman diingat selama satu putaran: tidak mengulang GET untuk tiap data pasien yang sama.
        if found.is_some() || matches!(resource, "Patient" | "Practitioner") {
            self.ids.insert(cache_key, found.clone());
        }
        Ok(found)
    }
    pub(super) fn lookup_acsn(
        &mut self,
        resource: &str,
        org: &str,
        acsn: &str,
    ) -> Result<Option<String>> {
        self.lookup(
            resource,
            &format!("http://sys-ids.kemkes.go.id/acsn/{org}|{acsn}"),
        )
    }

    pub(super) fn fhir_url(&self) -> &str {
        &self.fhir
    }

    pub(super) fn upload_dicom(
        &mut self,
        url: &str,
        imaging_study_id: &str,
        file: &[u8],
    ) -> Result<(u16, String)> {
        let target: url::Url = url.parse().context("URL DICOM SATUSEHAT tidak valid")?;
        let fhir: url::Url = self.fhir.parse()?;
        ensure!(
            target.scheme() == "https"
                && target.host_str() == fhir.host_str()
                && target.port_or_known_default() == fhir.port_or_known_default()
                && target.username().is_empty()
                && target.password().is_none()
                && target.query().is_none()
                && target.fragment().is_none()
                && !imaging_study_id.trim().is_empty(),
            "Endpoint DICOM harus HTTPS pada host SATUSEHAT yang sama"
        );
        let mut renewed = false;
        let mut retries = 0_u32;
        let mut limited = 0;
        loop {
            self.pace();
            let token = self.get_token()?;
            let response = self
                .agent
                .post(url)
                .set("Authorization", &format!("Bearer {token}"))
                .set("Accept", "application/dicom+json")
                .set("X-ImagingStudy-ID", imaging_study_id)
                .set("Content-Type", "application/dicom")
                .send_bytes(file);
            let (status, response) = match response {
                Ok(response) => (response.status(), response),
                Err(ureq::Error::Status(status, response)) => (status, response),
                Err(error) => bail!("Unggah DICOM SATUSEHAT gagal: {error}"),
            };
            let retry_after = response.header("Retry-After").map(str::to_owned);
            let body = response.into_string().unwrap_or_default();
            if status == 401 && !renewed {
                self.token = None;
                renewed = true;
                continue;
            }
            if self.back_off(status, retry_after.as_deref(), &mut limited) {
                continue;
            }
            if matches!(status, 401 | 403) {
                self.auth_failed = true;
            }
            if (500..600).contains(&status) && retries < 4 {
                (self.sleep)(Duration::from_secs(2_u64.pow(retries).min(30)));
                retries += 1;
                continue;
            }
            return Ok((status, body));
        }
    }
    fn find_encounter(
        &mut self,
        patient: &str,
        no_rawat: &str,
        org: &str,
    ) -> Result<Option<String>> {
        let query = url::form_urlencoded::Serializer::new(String::new())
            .append_pair("subject", patient)
            .finish();
        let mut path = format!("/Encounter?{query}");
        for _ in 0..20 {
            if path.is_empty() {
                break;
            }
            let (status, bundle) = self.request("GET", &path, None)?;
            if status != 200 {
                return Err(ApiError::Http(status, "Pencarian Encounter gagal".into()).into());
            }
            let entries = bundle
                .get("entry")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            for resource in entries.iter().filter_map(|e| e.get("resource")) {
                let matching = resource
                    .get("identifier")
                    .and_then(Value::as_array)
                    .is_some_and(|ids| {
                        ids.iter().any(|i| {
                            i.get("system").and_then(Value::as_str)
                                == Some(&format!("{ORG_SYSTEM}{org}"))
                                && i.get("value").and_then(Value::as_str) == Some(no_rawat)
                        })
                    });
                if matching && let Some(id) = resource.get("id").and_then(Value::as_str) {
                    return Ok(Some(id.into()));
                }
            }
            path = bundle
                .get("link")
                .and_then(Value::as_array)
                .and_then(|links| {
                    links
                        .iter()
                        .find(|l| l.get("relation").and_then(Value::as_str) == Some("next"))
                })
                .and_then(|l| l.get("url"))
                .and_then(Value::as_str)
                .and_then(|url| url.strip_prefix(&format!("{}/", self.fhir)))
                .map(|p| format!("/{p}"))
                .unwrap_or_default();
        }
        Ok(None)
    }
}

fn rows(config: &Config, from: NaiveDate, to: NaiveDate) -> Result<Vec<Visit>> {
    let from = database::text(&from.to_string());
    let to = database::text(&to.to_string());
    rows_where(
        config,
        &format!("rp.tgl_registrasi BETWEEN {from} AND {to}"),
        "",
    )
}

pub(super) fn rows_where(config: &Config, filter: &str, tail: &str) -> Result<Vec<Visit>> {
    let sql = format!(
        r#"SELECT HEX(rp.no_rawat),DATE_FORMAT(rp.tgl_registrasi,'%Y-%m-%d'),TIME_FORMAT(rp.jam_reg,'%H:%i:%s'),
        HEX(IFNULL(rp.status_lanjut,'')),HEX(IFNULL(rp.kd_poli,'')),HEX(IFNULL(p.nm_pasien,'')),HEX(IFNULL(p.no_ktp,'')),
        HEX(IFNULL(pg.nama,'')),HEX(IFNULL(pg.no_ktp,'')),HEX(IFNULL(pl.nm_poli,'')),HEX(IFNULL(m.id_lokasi_satusehat,'')),
        HEX(IFNULL(e.id_encounter,'')),HEX(IFNULL(rp.status_bayar,''))
      FROM reg_periksa rp LEFT JOIN pasien p ON p.no_rkm_medis=rp.no_rkm_medis LEFT JOIN pegawai pg ON pg.nik=rp.kd_dokter
      LEFT JOIN poliklinik pl ON pl.kd_poli=rp.kd_poli LEFT JOIN satu_sehat_mapping_lokasi_ralan m ON m.kd_poli=rp.kd_poli
      LEFT JOIN satu_sehat_encounter e ON e.no_rawat=rp.no_rawat WHERE rp.stts<>'Batal' AND ({filter}) ORDER BY rp.no_rawat {tail}"#
    );
    let mut visits = Vec::new();
    for line in database::query(config, &sql)?
        .lines()
        .filter(|l| !l.is_empty())
    {
        let c = line.split('\t').collect::<Vec<_>>();
        ensure!(c.len() == 13, "Keluaran kueri SATUSEHAT tidak sesuai");
        let clean = |i: usize| database::from_hex(c[i]);
        // Satu kunjungan bertanggal/jam rusak dilewati, tidak menghentikan seluruh putaran
        // (sapuan semua riwayat bisa bertemu data lama yang tidak lengkap).
        let (Ok(d), Ok(time)) = (
            NaiveDate::parse_from_str(c[1], "%Y-%m-%d"),
            chrono::NaiveTime::parse_from_str(c[2], "%H:%M:%S"),
        ) else {
            eprintln!(
                "{} dilewati: tanggal/jam registrasi tidak valid",
                clean(0).unwrap_or_default()
            );
            continue;
        };
        visits.push(Visit {
            no_rawat: clean(0)?,
            tanggal: d.to_string(),
            jam: time.format("%H:%M:%S").to_string(),
            status_lanjut: clean(3)?,
            kd_poli: clean(4)?,
            nama_pasien: clean(5)?,
            nik_pasien: clean(6)?.trim().into(),
            nama_dokter: clean(7)?,
            nik_dokter: clean(8)?.trim().into(),
            nama_poli: clean(9)?,
            id_lokasi: clean(10)?.trim().into(),
            id_encounter: clean(11)?.trim().into(),
            status_bayar: clean(12)?,
        });
    }
    Ok(visits)
}

/// Daftar no_rawat sebagai SQL literal.
pub(super) fn sql_list(values: &[String]) -> String {
    values
        .iter()
        .map(|v| database::text(v))
        .collect::<Vec<_>>()
        .join(",")
}

/// Kunjungan untuk no_rawat tertentu (yang batal tidak disertakan).
pub(super) fn rows_for(config: &Config, no_rawat: &[String]) -> Result<Vec<Visit>> {
    if no_rawat.is_empty() {
        return Ok(Vec::new());
    }
    rows_where(
        config,
        &format!("rp.no_rawat IN ({})", sql_list(no_rawat)),
        "",
    )
}

/// Encounter untuk kunjungan tertentu, mis. order radiologi yang tanggal daftarnya di luar rentang.
pub(super) fn send_encounters_for(
    config: &Config,
    api: &mut Api,
    no_rawat: &[String],
    org: &str,
    folder: &Path,
) -> Result<()> {
    let visits = rows_for(config, no_rawat)?;
    if visits.iter().all(|v| !v.id_encounter.is_empty()) {
        return Ok(());
    }
    let path = folder.join("riwayat-encounter.jsonl");
    send_encounters(config, api, visits, org, &path, &journal(&path)?)
}
/// Format NIK 16 digit (kode provinsi 11..94, bukan angka seragam). NIK yang salah format
/// tidak dicari ke SATUSEHAT: server menjawab galat, dan dulu itu menghentikan satu putaran.
pub(crate) fn valid_nik(nik: &str) -> bool {
    nik.len() == 16
        && nik.bytes().all(|b| b.is_ascii_digit())
        && nik.bytes().any(|b| b != nik.as_bytes()[0])
        && nik[..2].parse::<u8>().is_ok_and(|n| (11..=94).contains(&n))
}
fn encounter_payload(v: &Visit, patient: &str, practitioner: &str, org: &str) -> Result<Value> {
    let date = NaiveDate::parse_from_str(&v.tanggal, "%Y-%m-%d")?;
    let time = chrono::NaiveTime::parse_from_str(&v.jam, "%H:%M:%S")?;
    let local = date.and_time(time);
    let zone: Tz = "Asia/Jakarta".parse().unwrap();
    let start = zone
        .from_local_datetime(&local)
        .single()
        .map(|local| local.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&local))
        .format("%Y-%m-%dT%H:%M:%S%:z")
        .to_string();
    let (code, display) = if v.kd_poli == "IGDK" {
        ("EMER", "emergency")
    } else if v.status_lanjut == "Ralan" {
        ("AMB", "ambulatory")
    } else {
        ("IMP", "inpatient encounter")
    };
    Ok(
        json!({"resourceType":"Encounter","status":"arrived","class":{"system":"http://terminology.hl7.org/CodeSystem/v3-ActCode","code":code,"display":display},"subject":{"reference":format!("Patient/{patient}"),"display":v.nama_pasien},"participant":[{"type":[{"coding":[{"system":"http://terminology.hl7.org/CodeSystem/v3-ParticipationType","code":"ATND","display":"attender"}]}],"individual":{"reference":format!("Practitioner/{practitioner}"),"display":v.nama_dokter}}],"period":{"start":start},"location":[{"location":{"reference":format!("Location/{}",v.id_lokasi),"display":v.nama_poli}}],"statusHistory":[{"status":"arrived","period":{"start":start,"end":start}}],"serviceProvider":{"reference":format!("Organization/{org}")},"identifier":[{"system":format!("{ORG_SYSTEM}{org}"),"value":v.no_rawat}]}),
    )
}
/// Nama isian sama dengan versi .NET.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "PascalCase", default)]
struct Outcome {
    attempt: String,
    time: String,
    no_rawat: String,
    status: String,
    http_status: Option<u16>,
    fingerprint: String,
    encounter_id: String,
    issue: String,
}
fn fingerprint(v: &Visit, org: &str) -> String {
    let raw = format!(
        "{}|{}|{}|{}|{}|{}|{}",
        v.nik_pasien.trim(),
        v.nik_dokter.trim(),
        v.id_lokasi,
        if v.kd_poli == "IGDK" {
            "EMER"
        } else if v.status_lanjut == "Ralan" {
            "AMB"
        } else {
            "IMP"
        },
        v.tanggal,
        v.jam,
        org
    );
    let hash = Sha256::digest(raw.as_bytes());
    hash.iter()
        .map(|byte| format!("{byte:02X}"))
        .collect::<String>()[..16]
        .to_owned()
}
fn journal(path: &Path) -> Result<HashMap<String, Outcome>> {
    let mut out = HashMap::new();
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(error) => return Err(error).context("Riwayat Encounter tidak bisa dibaca"),
    };
    for line in BufReader::new(file).lines() {
        let line = line.context("Gagal membaca baris riwayat Encounter")?;
        if let Ok(o) = serde_json::from_str::<Outcome>(&line) {
            // MULAI tidak menghapus penolakan sebelumnya.
            if !o.no_rawat.is_empty() && o.status != "MULAI" {
                out.insert(o.no_rawat.clone(), o);
            }
        }
    }
    Ok(out)
}
fn append(path: &Path, o: &Outcome) -> Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    serde_json::to_writer(&mut file, o)?;
    file.write_all(b"\n")?;
    file.sync_data()?;
    Ok(())
}
fn save_encounter(config: &Config, visit: &str, id: &str) -> Result<()> {
    let no = database::text(visit);
    let id = database::text(id);
    database::execute(
        config,
        &format!("INSERT INTO satu_sehat_encounter(no_rawat,id_encounter) VALUES({no},{id})"),
    )
}

fn encounter_id(config: &Config, visit: &str) -> Result<String> {
    let no = database::text(visit);
    Ok(database::query(
        config,
        &format!("SELECT IFNULL(id_encounter,'') FROM satu_sehat_encounter WHERE no_rawat={no}"),
    )?
    .trim()
    .to_owned())
}

/// Pencarian sebelum POST: NIK harus dikenal, dan Encounter ber-no_rawat ini belum ada.
fn prepare_encounter(api: &mut Api, v: &Visit, org: &str) -> Result<Prepared> {
    let Some(patient) = api.lookup("Patient", &format!("{NIK_SYSTEM}|{}", v.nik_pasien))? else {
        return Ok(Prepared::NikNotFound("NIK_PASIEN_TIDAK_DITEMUKAN"));
    };
    let Some(practitioner) =
        api.lookup("Practitioner", &format!("{NIK_SYSTEM}|{}", v.nik_dokter))?
    else {
        return Ok(Prepared::NikNotFound("NIK_DOKTER_TIDAK_DITEMUKAN"));
    };
    if let Some(id) = api.find_encounter(&patient, &v.no_rawat, org)? {
        return Ok(Prepared::Found(id));
    }
    let payload = encounter_payload(v, &patient, &practitioner, org)?;
    api.get_token()?;
    Ok(Prepared::Ready(payload))
}

/// Satu kunjungan yang ditolak dicatat lalu dilewati. Err hanya bila putaran harus berhenti.
fn send_encounters(
    config: &Config,
    api: &mut Api,
    visits: Vec<Visit>,
    org: &str,
    journal_path: &Path,
    previous: &HashMap<String, Outcome>,
) -> Result<()> {
    let mut streak = Streak::default();
    let mut ready = 0;
    let mut saved = 0;
    let mut skipped = 0;
    // Diringkas per putaran: dulu satu baris per kunjungan tiap putaran (±65 ribu baris/minggu)
    // menenggelamkan galat yang sebenarnya.
    let mut bad_nik: Vec<String> = Vec::new();
    let mut no_location: Vec<String> = Vec::new();
    for v in visits {
        if crate::stopping() {
            break;
        }
        if !v.id_encounter.is_empty() {
            continue;
        }
        if !valid_nik(&v.nik_pasien) || !valid_nik(&v.nik_dokter) {
            skipped += 1;
            bad_nik.push(v.no_rawat.clone());
            continue;
        }
        if v.status_bayar != "Sudah Bayar" {
            skipped += 1;
            continue;
        }
        if v.id_lokasi.is_empty() {
            skipped += 1;
            no_location.push(v.no_rawat.clone());
            continue;
        }
        let fp = fingerprint(&v, org);
        if previous
            .get(&v.no_rawat)
            .is_some_and(|o| o.fingerprint == fp && delivery::rejected(&o.status))
        {
            skipped += 1;
            continue;
        }
        // Cek ulang sesaat sebelum kirim: pengirim lain mungkin baru saja menyimpannya.
        if !encounter_id(config, &v.no_rawat)?.is_empty() {
            continue;
        }
        ready += 1;
        let mut outcome = Outcome {
            attempt: delivery::attempt_id(&v.no_rawat),
            time: Utc::now().to_rfc3339(),
            no_rawat: v.no_rawat.clone(),
            status: "MULAI".into(),
            fingerprint: fp,
            ..Outcome::default()
        };
        append(journal_path, &outcome)?;
        let post = match prepare_encounter(api, &v, org) {
            Ok(Prepared::Ready(payload)) => {
                delivery::classify_post(api.request("POST", "/Encounter", Some(&payload)))
            }
            Ok(Prepared::Found(id)) => Post::found(id),
            Ok(Prepared::NikNotFound(status)) => Post::status(status, None),
            Err(error) => {
                eprintln!("{} Encounter belum terkirim: {error:#}", v.no_rawat);
                delivery::failure(&error)
            }
        };
        let mut status = post.status;
        outcome.issue = post.issue;
        outcome.http_status = post.http;
        if let Some(id) = &post.id {
            outcome.encounter_id = id.clone();
            if let Err(error) = save_encounter(config, &v.no_rawat, id) {
                let existing = encounter_id(config, &v.no_rawat).unwrap_or_default();
                if existing.is_empty() {
                    outcome.status = "TERKIRIM_GAGAL_SIMPAN".into();
                    outcome.time = Utc::now().to_rfc3339();
                    append(journal_path, &outcome)?;
                    return Err(
                        error.context("Encounter sudah terkirim tetapi ID gagal dicatat ke Khanza")
                    );
                }
                if &existing != id {
                    eprintln!(
                        "{}: Khanza sudah menyimpan Encounter {existing}; SATUSEHAT juga menerima {id}.",
                        v.no_rawat
                    );
                }
                status = "DOBEL_DENGAN_KHANZA";
            }
            saved += 1;
            println!("{} Encounter terkirim, ID {id}", v.no_rawat);
        } else {
            skipped += 1;
            let http = post
                .http
                .map(|s| format!(" (HTTP {s})"))
                .unwrap_or_default();
            eprintln!("{} Encounter: {status}{http}", v.no_rawat);
        }
        outcome.status = status.into();
        outcome.time = Utc::now().to_rfc3339();
        append(journal_path, &outcome)?;
        streak.record(status, post.http)?;
    }
    for (list, why) in [
        (&bad_nik, "NIK pasien atau dokter tidak valid"),
        (&no_location, "poli belum di-mapping ke Location SATUSEHAT"),
    ] {
        if !list.is_empty() {
            let more = if list.len() > 5 { ", ..." } else { "" };
            eprintln!(
                "{} kunjungan dilewati: {why} ({}{more})",
                list.len(),
                list[..list.len().min(5)].join(", ")
            );
        }
    }
    println!("SATUSEHAT Encounter: {saved}/{ready} terkirim; {skipped} dilewati.");
    Ok(())
}

/// Kode dan path FHIR tanpa diagnostics/details.text yang dapat memuat data pasien.
pub(super) fn issue_summary(body: &Value) -> String {
    let mut result = Vec::new();
    if let Some(issues) = body.get("issue").and_then(Value::as_array) {
        for issue in issues.iter().take(5) {
            let safe = |s: &str| {
                s.chars()
                    .filter(|c| c.is_ascii_alphanumeric() || ".[]_-".contains(*c))
                    .take(160)
                    .collect::<String>()
            };
            let code = issue
                .get("code")
                .and_then(Value::as_str)
                .map(safe)
                .unwrap_or_default();
            let fields = issue
                .get("expression")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(safe)
                .collect::<Vec<_>>()
                .join(",");
            result.push(format!("{code} {fields}").trim().to_owned());
        }
    }
    if result.is_empty() {
        "respons tanpa rincian OperationOutcome".into()
    } else {
        result.join("; ")
    }
}

fn attempt_stage(
    api: &mut Api,
    errors: &mut Vec<String>,
    name: &str,
    run: impl FnOnce(&mut Api) -> Result<()>,
) {
    if crate::stopping() || api.auth_failed {
        return;
    }
    crate::logger::write(false, "satusehat", format_args!("Mulai tahap {name}."));
    if let Err(error) = run(api) {
        eprintln!("Tahap {name} gagal: {error:#}");
        errors.push(name.into());
    }
}

/// Batas bawah tanggal registrasi sapuan semua riwayat (opsional, YYYY-MM-DD).
fn backlog_start() -> Result<Option<NaiveDate>> {
    match std::env::var("SIMRS_SAPUAN_MULAI") {
        Ok(value) if !value.trim().is_empty() => Ok(Some(
            NaiveDate::parse_from_str(value.trim(), "%Y-%m-%d")
                .context("SIMRS_SAPUAN_MULAI harus berformat YYYY-MM-DD")?,
        )),
        _ => Ok(None),
    }
}

/// Satu halaman sapuan: tahap sama dengan putaran harian, tetapi untuk kunjungan lintas tanggal.
/// Tahap yang gagal dicatat; halaman dianggap gagal supaya dicoba lagi. Login gagal atau
/// permintaan berhenti menghentikan sapuan tanpa menghitung kegagalan halaman.
fn run_page(
    config: &Config,
    api: &mut Api,
    visits: &[Visit],
    org: &str,
    folder: &Path,
) -> Result<crate::backlog::Page> {
    let ids = visits
        .iter()
        .map(|v| v.no_rawat.clone())
        .collect::<Vec<_>>();
    if ids.is_empty() {
        return Ok(crate::backlog::Page::Done);
    }
    let mut errors = Vec::new();
    attempt_stage(api, &mut errors, "sapuan Encounter", |api| {
        let path = folder.join("riwayat-encounter.jsonl");
        send_encounters(config, api, visits.to_vec(), org, &path, &journal(&path)?)
    });
    attempt_stage(api, &mut errors, "sapuan klinis inti", |api| {
        crate::clinical_core::run(config, api, &rows_for(config, &ids)?, org, folder)
    });
    attempt_stage(api, &mut errors, "sapuan katalog 1", |api| {
        crate::clinical_catalog::run_stage(config, api, &rows_for(config, &ids)?, org, folder, 1)
    });
    attempt_stage(api, &mut errors, "sapuan radiologi", |api| {
        crate::radiology::run_for_visits(config, &ids, folder, api)
    });
    for stage in 2..=4 {
        attempt_stage(
            api,
            &mut errors,
            &format!("sapuan katalog {stage}"),
            |api| {
                crate::clinical_catalog::run_stage(
                    config,
                    api,
                    &rows_for(config, &ids)?,
                    org,
                    folder,
                    stage,
                )
            },
        );
    }
    ensure!(
        !api.auth_failed,
        "Autentikasi SATUSEHAT gagal; sapuan dihentikan"
    );
    ensure!(!crate::stopping(), "Sapuan dihentikan");
    Ok(if errors.is_empty() {
        crate::backlog::Page::Done
    } else {
        crate::backlog::Page::Failed
    })
}

/// Sapuan semua riwayat kunjungan, berurut no_rawat, beberapa halaman per putaran.
/// Data yang sudah punya ID di Khanza tidak dikirim lagi; yang pernah ditolak tetap dilewati.
fn run_backlog(config: &Config, api: &mut Api, org: &str, folder: &Path) -> Result<()> {
    let start = backlog_start()?;
    let today = crate::schedule::now().date();
    let pages = crate::backlog::pages_from_env("SIMRS_SAPUAN_HALAMAN", 4);
    crate::backlog::sweep(
        folder,
        "sapuan-cursor.txt",
        pages,
        |cursor| {
            let lower = start
                .map(|d| format!(" AND rp.tgl_registrasi>={}", database::text(&d.to_string())))
                .unwrap_or_default();
            let filter = format!(
                "rp.no_rawat>{} AND rp.tgl_registrasi<={}{lower}",
                database::text(cursor),
                database::text(&today.to_string())
            );
            // Halaman diambil dari no_rawat mentah supaya baris rusak tidak menggeser cursor.
            let raw = database::query(
                config,
                &format!(
                    "SELECT HEX(rp.no_rawat) FROM reg_periksa rp WHERE rp.stts<>'Batal' AND {filter} ORDER BY rp.no_rawat LIMIT {}",
                    crate::backlog::PAGE
                ),
            )?;
            raw.lines()
                .filter(|l| !l.is_empty())
                .map(database::from_hex)
                .collect::<Result<Vec<_>>>()
        },
        |no| no.as_str(),
        |ids| {
            let visits = rows_for(config, ids)?;
            run_page(config, api, &visits, org, folder)
        },
    )
}

pub fn run(config: &Config, from: NaiveDate, to: NaiveDate, folder: &Path) -> Result<()> {
    let org = config.get(SATU[4])?;
    ensure!(
        !org.is_empty() && org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
        "IDSATUSEHAT tidak valid"
    );
    let Some(_db_lock) = database::acquire_lock(config, "simrs_gramedika_satusehat")? else {
        println!("Pengiriman SATUSEHAT sedang dikerjakan service lain; putaran dilewati.");
        return Ok(());
    };
    let mut api = Api::new(config)?;
    let mut errors = Vec::new();
    // Mapping poli cukup sekali sehari (berhasil): tiap poli kosong butuh beberapa GET.
    if crate::backlog::enabled("SIMRS_AUTOMAP_POLI") && crate::location_mapping::due_today(folder) {
        attempt_stage(&mut api, &mut errors, "mapping poli", |api| {
            crate::location_mapping::run(config, api, folder, true)?;
            crate::location_mapping::mark_today(folder)
        });
    }
    attempt_stage(&mut api, &mut errors, "Encounter", |api| {
        let path = folder.join("riwayat-encounter.jsonl");
        send_encounters(
            config,
            api,
            rows(config, from, to)?,
            &org,
            &path,
            &journal(&path)?,
        )
    });
    attempt_stage(&mut api, &mut errors, "klinis inti", |api| {
        crate::clinical_core::run(config, api, &rows(config, from, to)?, &org, folder)
    });
    attempt_stage(&mut api, &mut errors, "katalog 1", |api| {
        crate::clinical_catalog::run_stage(config, api, &rows(config, from, to)?, &org, folder, 1)
    });
    // ServiceRequest lebih dulu dari spesimen/bacaan/laporan yang merujuknya.
    attempt_stage(&mut api, &mut errors, "radiologi", |api| {
        crate::radiology::run(config, from, to, folder, api)
    });
    for stage in 2..=4 {
        attempt_stage(&mut api, &mut errors, &format!("katalog {stage}"), |api| {
            crate::clinical_catalog::run_stage(
                config,
                api,
                &rows(config, from, to)?,
                &org,
                folder,
                stage,
            )
        });
    }
    // Selalu mendapat giliran meski resource lain gagal; auth/stop tetap menghentikan seluruh tahap.
    attempt_stage(&mut api, &mut errors, "backlog selesai", |api| {
        crate::clinical_finish::run_backlog(config, api, folder)
    });
    // Paling akhir: data lama yang belum terkirim, lintas tanggal, dibatasi per putaran.
    if crate::backlog::enabled("SIMRS_SAPUAN_SEMUA") {
        attempt_stage(&mut api, &mut errors, "sapuan semua riwayat", |api| {
            run_backlog(config, api, &org, folder)
        });
    }
    ensure!(
        !api.auth_failed,
        "Autentikasi SATUSEHAT gagal; tahap lanjutan tidak dijalankan"
    );
    ensure!(errors.is_empty(), "Tahap gagal: {}", errors.join(", "));
    Ok(())
}

#[cfg(test)]
mod pipeline_regression_tests {
    use super::*;
    fn api() -> Api {
        Api {
            fhir: "https://example.invalid/fhir".into(),
            auth: String::new(),
            client: String::new(),
            secret: String::new(),
            agent: ureq::agent(),
            token: None,
            ids: HashMap::new(),
            gap: Duration::ZERO,
            calm: 0,
            sleep: |_| {},
            auth_failed: false,
        }
    }
    #[test]
    fn resource_failure_does_not_starve_independent_finish() {
        let mut api = api();
        let mut errors = Vec::new();
        let mut finish_ran = false;
        attempt_stage(&mut api, &mut errors, "klinis", |_| {
            anyhow::bail!("Data klinis ditolak")
        });
        attempt_stage(&mut api, &mut errors, "selesai", |_| {
            finish_ran = true;
            Ok(())
        });
        assert!(finish_ran);
        assert_eq!(errors, ["klinis"]);
    }
    #[test]
    fn authentication_failure_stops_all_later_stages() {
        let mut api = api();
        let mut errors = Vec::new();
        attempt_stage(&mut api, &mut errors, "login", |a| {
            a.auth_failed = true;
            anyhow::bail!("HTTP 401")
        });
        attempt_stage(&mut api, &mut errors, "selesai", |_| {
            panic!("Tidak boleh mengirim sesudah auth gagal")
        });
        assert_eq!(errors, ["login"]);
    }
    #[test]
    fn diagnostic_summary_omits_free_text() {
        let v = json!({"issue":[{"code":"structure","expression":["Encounter.diagnosis[0]"],"diagnostics":"NIK PRIVAT","details":{"text":"NAMA PRIVAT"}}]});
        let summary = issue_summary(&v);
        assert!(summary.contains("structure"));
        assert!(summary.contains("Encounter.diagnosis[0]"));
        assert!(!summary.contains("PRIVAT"));
    }
}
