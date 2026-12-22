//! Aturan kirim resource SATUSEHAT: anti-dobel, riwayat, dan kapan putaran harus berhenti.
//! Perilakunya mengikuti versi .NET; nama isian riwayat juga sama.

macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }
macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::satusehat::{Api, ApiError};
use anyhow::{Context, Result, bail};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    path::Path,
};

pub(super) const CLINICAL_HISTORY: &str = "riwayat-klinis.jsonl";
/// Isian `Issue` bila ID diisikan operator lewat perintah `tahan isi`.
pub(super) const MANUAL: &str = "diisi manual";

/// Gangguan sesaat sebanyak ini berturut-turut baru menghentikan putaran.
const MAX_FAILURES_IN_ROW: u32 = 5;

/// Awalan issue bila SATUSEHAT menolak karena kodenya tidak dikenal; diikuti kode itu (sama dengan .NET).
pub(super) const UNKNOWN_CODE: &str = "kode:";
/// Awalan issue untuk kiriman yang berhasil memakai kode induk: "induk:asli>induk" (sama dengan .NET).
pub(super) const PARENT_ISSUE: &str = "induk:";
/// Issue bila kiriman dengan kode induk juga ditolak tanpa keterangan kode.
const PARENT_REJECTED: &str = "induk-ditolak";

/// Kode dari "Code not found: 'X'" pada OperationOutcome, bila ada.
pub(super) fn unknown_code(body: &Value) -> Option<String> {
    const MARK: &str = "Code not found: '";
    let issues = body.get("issue")?.as_array()?;
    issues
        .iter()
        .flat_map(|i| {
            [
                i.get("diagnostics").and_then(Value::as_str),
                i.pointer("/details/text").and_then(Value::as_str),
            ]
        })
        .flatten()
        .find_map(|text| {
            let rest = &text[text.find(MARK)? + MARK.len()..];
            let code = &rest[..rest.find('\'')?];
            (!code.is_empty()
                && code.len() <= 20
                && code
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".+*-".contains(&b)))
            .then(|| code.to_owned())
        })
}

/// Ditolak karena datanya sendiri: tidak diulang sampai datanya berubah.
pub(super) fn rejected(status: &str) -> bool {
    matches!(
        status,
        "DITOLAK"
            | "NIK_PASIEN_TIDAK_DITEMUKAN"
            | "NIK_DOKTER_TIDAK_DITEMUKAN"
            | "NIK_PETUGAS_TIDAK_DITEMUKAN"
    )
}

#[derive(Default)]
pub(super) struct Streak(u32);

impl Streak {
    /// Err bila putaran harus berhenti sesudah hasil ini.
    pub(super) fn record(&mut self, status: &str, http: Option<u16>) -> Result<()> {
        let transient = match status {
            "GAGAL_KONEKSI" | "HASIL_TIDAK_PASTI" => true,
            // 429 sudah ditunggu berkali-kali sebelum sampai di sini.
            "LAYANAN_GAGAL" => http != Some(429),
            "AUTENTIKASI_GAGAL" => false,
            _ => {
                self.0 = 0;
                return Ok(());
            }
        };
        self.0 += 1;
        if !transient || self.0 >= MAX_FAILURES_IN_ROW {
            let http = http.map(|s| format!(", HTTP {s}")).unwrap_or_default();
            bail!("Putaran SATUSEHAT dihentikan ({status}{http})");
        }
        Ok(())
    }
}

/// Hasil satu POST, atau kegagalan sebelum sempat POST.
pub(super) struct Post {
    pub(super) status: &'static str,
    pub(super) http: Option<u16>,
    pub(super) id: Option<String>,
    pub(super) issue: String,
}

impl Post {
    pub(super) fn status(status: &'static str, http: Option<u16>) -> Self {
        Self {
            status,
            http,
            id: None,
            issue: String::new(),
        }
    }

    pub(super) fn found(id: String) -> Self {
        Self {
            id: Some(id),
            ..Self::status("SUDAH_ADA_DI_SATUSEHAT", None)
        }
    }
}

/// Kegagalan sebelum POST: tidak ada yang terkirim, jadi boleh diulang.
pub(super) fn failure(error: &anyhow::Error) -> Post {
    match error.downcast_ref::<ApiError>() {
        Some(ApiError::Auth(status) | ApiError::Http(status @ (401 | 403), _)) => {
            Post::status("AUTENTIKASI_GAGAL", Some(*status))
        }
        Some(ApiError::Http(status, _)) => Post::status("LAYANAN_GAGAL", Some(*status)),
        _ => Post::status("GAGAL_KONEKSI", None),
    }
}

pub(super) fn classify_post(result: Result<(u16, Value)>) -> Post {
    let (http, body) = match result {
        Ok(answer) => answer,
        Err(error) => {
            eprintln!("{error:#}");
            // Hanya galat yang memastikan POST tidak diproses yang boleh diulang.
            return match error.downcast_ref::<ApiError>() {
                Some(_) => failure(&error),
                None => Post::status("HASIL_TIDAK_PASTI", None),
            };
        }
    };
    let text = |pointer: &str| {
        body.pointer(pointer)
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned()
    };
    let status = match http {
        200..=299 => {
            let id = text("/id");
            if !id.is_empty() {
                return Post {
                    id: Some(id),
                    ..Post::status("TERKIRIM", Some(http))
                };
            }
            "HASIL_TIDAK_PASTI"
        }
        401 | 403 => "AUTENTIKASI_GAGAL",
        400 | 404 | 409 | 412 | 422 => "DITOLAK",
        // Server di belakang gerbang mungkin sudah memproses.
        502 | 504 => "HASIL_TIDAK_PASTI",
        _ => "LAYANAN_GAGAL",
    };
    let issue = match status {
        "DITOLAK" => unknown_code(&body)
            .map(|code| format!("{UNKNOWN_CODE}{code}"))
            .unwrap_or_else(|| text("/issue/0/code")),
        _ => text("/issue/0/code"),
    };
    Post {
        issue,
        ..Post::status(status, Some(http))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase", default)]
pub(super) struct Record {
    pub(super) attempt: String,
    pub(super) time: String,
    pub(super) key: String,
    pub(super) no_rawat: String,
    pub(super) label: String,
    pub(super) status: String,
    pub(super) http_status: Option<u16>,
    pub(super) fingerprint: String,
    pub(super) fhir_id: String,
    pub(super) issue: String,
}

impl Record {
    /// Menunggu keputusan operator. ID isian operator masih boleh dikoreksi sebelum tersimpan.
    pub(super) fn held(&self) -> bool {
        matches!(self.status.as_str(), "MULAI" | "HASIL_TIDAK_PASTI")
            || (self.status == "TERKIRIM_GAGAL_SIMPAN" && self.issue == MANUAL)
    }
}

/// Catatan terakhir tiap data; baris yang tidak utuh diabaikan.
fn latest(content: &[u8]) -> HashMap<String, Record> {
    content
        .split(|b| *b == b'\n')
        .filter_map(|line| serde_json::from_slice::<Record>(line).ok())
        .filter(|record| !record.key.is_empty())
        .map(|record| (record.key.clone(), record))
        .collect()
}

fn content(path: &Path) -> Result<Vec<u8>> {
    match fs::read(path) {
        Ok(content) => Ok(content),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).context("Riwayat kiriman tidak bisa dibaca"),
    }
}

/// Membaca riwayat tanpa mengubah berkasnya.
pub(super) fn read_history(path: &Path) -> Result<HashMap<String, Record>> {
    Ok(latest(&content(path)?))
}

/// Riwayat kiriman, satu baris JSON per catatan; catatan terakhir tiap data yang berlaku.
pub(super) struct Journal {
    file: File,
    last: HashMap<String, Record>,
}

impl Journal {
    pub(super) fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let content = content(path)?;
        let last = latest(&content);
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        // Baris yang terpotong saat program mati tidak boleh menyatu dengan catatan baru.
        if content.last().is_some_and(|b| *b != b'\n') {
            file.write_all(b"\n")?;
        }
        Ok(Self { file, last })
    }

    pub(super) fn last(&self, key: &str) -> Option<&Record> {
        self.last.get(key)
    }

    /// Menambah catatan; sudah tersimpan di disk saat fungsi ini kembali.
    pub(super) fn write(&mut self, record: &mut Record, status: &str) -> Result<()> {
        record.status = status.into();
        record.time = Utc::now().to_rfc3339();
        let mut line = serde_json::to_vec(record)?;
        line.push(b'\n');
        self.file.write_all(&line)?;
        self.file.sync_data()?;
        self.last.insert(record.key.clone(), record.clone());
        Ok(())
    }
}

/// Tabel Khanza tempat ID satu data disimpan.
pub(super) trait IdStore {
    /// ID yang sudah tersimpan, atau kosong.
    fn existing(&self) -> Result<String>;
    fn save(&self, id: &str) -> Result<()>;
}

pub(super) struct Item<'a> {
    pub(super) key: &'a str,
    pub(super) no_rawat: &'a str,
    pub(super) label: &'a str,
    pub(super) resource: &'a str,
    /// Isi yang menentukan payload; penolakan berlaku selama isinya sama.
    pub(super) content: &'a str,
}

/// Kiriman cadangan dengan kode induk WHO, dipakai hanya bila SATUSEHAT menolak
/// `code` sebagai kode yang tidak dikenal (perilaku sama dengan .NET).
pub(super) struct ParentCode {
    pub(super) code: String,
    pub(super) parent: String,
    pub(super) payload: Value,
}

pub(super) enum Prepared {
    Ready(Value),
    WithParent(Value, ParentCode),
    NikNotFound(&'static str),
    /// Menunggu data lain; tidak dicatat.
    Waiting,
}

#[derive(Debug, PartialEq)]
pub(super) enum Delivery {
    /// Diterima SATUSEHAT dan tersimpan di Khanza.
    Sent(String),
    /// Khanza sudah menyimpan ID untuk data ini.
    Existing(String),
    Waiting,
    Rejected,
    /// Sebelumnya ditolak dan datanya belum berubah.
    Skipped,
    /// Hasil kiriman sebelumnya tidak pasti.
    Held,
    Failed,
}

impl Delivery {
    pub(super) fn id(&self) -> Option<&str> {
        match self {
            Self::Sent(id) | Self::Existing(id) => Some(id),
            _ => None,
        }
    }
}

#[derive(Default)]
pub(super) struct Tally {
    sent: usize,
    pub(super) waiting: usize,
    rejected: usize,
    skipped: usize,
    held: usize,
    failed: usize,
}

pub(super) struct Sender {
    journal: Journal,
    streak: Streak,
    pub(super) tally: Tally,
}

impl Sender {
    pub(super) fn open(folder: &Path) -> Result<Self> {
        Ok(Self {
            journal: Journal::open(&folder.join(CLINICAL_HISTORY))?,
            streak: Streak::default(),
            tally: Tally::default(),
        })
    }

    /// Issue catatan terakhir untuk kunci ini (mis. "induk:R10.49>R10.4").
    pub(super) fn last_issue(&self, key: &str) -> Option<&str> {
        self.journal.last(key).map(|r| r.issue.as_str())
    }

    pub(super) fn summary(&self, what: &str) {
        let t = &self.tally;
        println!(
            "{what}: {} terkirim, {} menunggu, {} ditolak, {} gagal, {} ditahan karena tidak pasti, {} dilewati karena pernah ditolak.",
            t.sent, t.waiting, t.rejected, t.failed, t.held, t.skipped
        );
    }

    /// Mengirim satu data paling banyak sekali. Err berarti putaran harus berhenti.
    pub(super) fn deliver(
        &mut self,
        api: &mut Api,
        item: &Item,
        store: &dyn IdStore,
        prepare: impl FnOnce(&mut Api) -> Result<Prepared>,
    ) -> Result<Delivery> {
        // Cek ulang sesaat sebelum kirim: pengirim lain mungkin baru saja menyimpannya.
        let existing = store.existing()?;
        if !existing.is_empty() {
            return Ok(Delivery::Existing(existing));
        }
        let fingerprint = fingerprint(item.content);
        let mut record = Record {
            attempt: attempt_id(item.key),
            key: item.key.into(),
            no_rawat: item.no_rawat.into(),
            label: item.label.into(),
            fingerprint,
            ..Record::default()
        };
        if let Some(last) = self.journal.last(item.key) {
            // ID sudah diterima SATUSEHAT: cukup disimpan, jangan POST lagi.
            if last.status == "TERKIRIM_GAGAL_SIMPAN" && !last.fhir_id.is_empty() {
                let (id, http) = (last.fhir_id.clone(), last.http_status);
                record.issue = last.issue.clone();
                return self.keep(record, store, id, http);
            }
            if last.held() {
                eprintln!(
                    "{} {} ditahan: hasil kiriman sebelumnya tidak pasti. Cek di SATUSEHAT, lalu lihat: bridging-rust tahan daftar",
                    item.no_rawat, item.label
                );
                self.tally.held += 1;
                return Ok(Delivery::Held);
            }
            if rejected(&last.status) && last.fingerprint == record.fingerprint {
                self.tally.skipped += 1;
                return Ok(Delivery::Skipped);
            }
        }
        let prepared = prepare(api).and_then(|prepared| {
            if matches!(prepared, Prepared::Ready(_) | Prepared::WithParent(..)) {
                api.get_token()?;
            }
            Ok(prepared)
        });
        let post = match prepared {
            Ok(Prepared::Waiting) => {
                self.tally.waiting += 1;
                return Ok(Delivery::Waiting);
            }
            Ok(Prepared::NikNotFound(status)) => Post::status(status, None),
            // Diminta berhenti sebelum sempat POST: tidak dicatat, dicoba lagi nanti.
            Ok(Prepared::Ready(_) | Prepared::WithParent(..)) if crate::stopping() => {
                self.tally.waiting += 1;
                return Ok(Delivery::Waiting);
            }
            Ok(Prepared::Ready(payload)) => {
                // Dicatat tepat sebelum POST: bila program mati di sini, data ini ditahan.
                self.journal.write(&mut record, "MULAI")?;
                classify_post(api.request("POST", &format!("/{}", item.resource), Some(&payload)))
            }
            Ok(Prepared::WithParent(payload, parent)) => {
                self.journal.write(&mut record, "MULAI")?;
                let path = format!("/{}", item.resource);
                let first = classify_post(api.request("POST", &path, Some(&payload)));
                if first.status == "DITOLAK"
                    && first.issue == format!("{UNKNOWN_CODE}{}", parent.code)
                    && !crate::stopping()
                {
                    eprintln!(
                        "{} {}: kode {} tidak dikenal SATUSEHAT, dicoba dengan kode induk {}",
                        item.no_rawat, item.label, parent.code, parent.parent
                    );
                    let mut second =
                        classify_post(api.request("POST", &path, Some(&parent.payload)));
                    if second.id.is_some() {
                        second.issue = format!("{PARENT_ISSUE}{}>{}", parent.code, parent.parent);
                    } else if second.status == "DITOLAK" && second.issue == "value" {
                        second.issue = PARENT_REJECTED.into();
                    }
                    second
                } else {
                    first
                }
            }
            Err(error) => {
                eprintln!("{} {}: {error:#}", item.no_rawat, item.label);
                failure(&error)
            }
        };
        record.http_status = post.http;
        record.issue = post.issue;
        if let Some(id) = post.id {
            return self.keep(record, store, id, post.http);
        }
        self.journal.write(&mut record, post.status)?;
        let outcome = if rejected(post.status) {
            self.tally.rejected += 1;
            Delivery::Rejected
        } else if post.status == "HASIL_TIDAK_PASTI" {
            self.tally.held += 1;
            Delivery::Held
        } else {
            self.tally.failed += 1;
            Delivery::Failed
        };
        let http = post
            .http
            .map(|s| format!(" (HTTP {s})"))
            .unwrap_or_default();
        eprintln!("{} {}: {}{http}", item.no_rawat, item.label, post.status);
        self.streak.record(post.status, post.http)?;
        Ok(outcome)
    }

    /// Menyimpan ID yang sudah diterima SATUSEHAT ke Khanza.
    fn keep(
        &mut self,
        mut record: Record,
        store: &dyn IdStore,
        id: String,
        http: Option<u16>,
    ) -> Result<Delivery> {
        record.http_status = http;
        record.fhir_id = id.clone();
        if let Err(error) = store.save(&id) {
            let existing = store.existing().unwrap_or_default();
            if existing.is_empty() {
                self.journal.write(&mut record, "TERKIRIM_GAGAL_SIMPAN")?;
                return Err(error.context(format!(
                    "{} {} sudah diterima SATUSEHAT tetapi ID gagal dicatat ke Khanza; ID disimpan di riwayat",
                    record.no_rawat, record.label
                )));
            }
            if existing != id {
                eprintln!(
                    "{} {}: Khanza sudah menyimpan ID {existing}; SATUSEHAT juga menerima {id}.",
                    record.no_rawat, record.label
                );
                self.journal.write(&mut record, "DOBEL_DENGAN_KHANZA")?;
                self.streak.record("DOBEL_DENGAN_KHANZA", http)?;
                return Ok(Delivery::Existing(existing));
            }
        }
        self.journal.write(&mut record, "TERKIRIM")?;
        self.tally.sent += 1;
        self.streak.record("TERKIRIM", http)?;
        Ok(Delivery::Sent(id))
    }
}

/// Sidik isi data, berbentuk sama dengan versi .NET.
pub(super) fn fingerprint(content: &str) -> String {
    Sha256::digest(content.as_bytes())
        .iter()
        .take(8)
        .map(|b| format!("{b:02X}"))
        .collect()
}

/// Penanda unik satu percobaan, berbentuk GUID supaya terbaca versi .NET.
pub(super) fn attempt_id(key: &str) -> String {
    let seed = format!(
        "{key}|{}|{}",
        Utc::now().timestamp_nanos_opt().unwrap_or_default(),
        std::process::id()
    );
    let hex = Sha256::digest(seed.as_bytes())
        .iter()
        .take(16)
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

#[cfg(test)]
mod parent_code_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn unknown_code_is_named_in_issue_like_dotnet() {
        let body = json!({"resourceType":"OperationOutcome","issue":[{"code":"value","diagnostics":"Code not found: 'R10.49' in system icd-10"}]});
        let post = classify_post(Ok((400, body)));
        assert_eq!(post.status, "DITOLAK");
        assert_eq!(post.issue, "kode:R10.49");
    }

    #[test]
    fn details_text_is_also_read_and_garbage_is_ignored() {
        let body = json!({"issue":[{"code":"value","details":{"text":"Code not found: 'A09.0'"}}]});
        assert_eq!(unknown_code(&body).as_deref(), Some("A09.0"));
        let bad = json!({"issue":[{"code":"value","diagnostics":"Code not found: 'x y; DROP'"}]});
        assert_eq!(unknown_code(&bad), None);
        assert_eq!(classify_post(Ok((400, bad))).issue, "value");
    }

    #[test]
    fn other_rejections_keep_plain_issue_code() {
        let body = json!({"issue":[{"code":"structure","diagnostics":"missing field"}]});
        assert_eq!(classify_post(Ok((400, body))).issue, "structure");
    }
}
