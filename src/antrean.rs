macro_rules! println { ($($arg:tt)*) => { crate::logger::write(false, module_path!(), format_args!($($arg)*)) }; }
macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::{
    bpjs,
    config::{Config, JKN},
    database,
};
use anyhow::{Result, bail, ensure};
use chrono::{Duration, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Utc};
use chrono_tz::Tz;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::Path,
    time::{Duration as StdDuration, Instant},
};

const NOTE: &str = "Peserta harap 30 menit lebih awal guna pencatatan administrasi.";
const PHARMACY_NOTE: &str = "Resep dibuat secara elektronik di poli";
const PENDING_DAYS: i64 = 6;
/// Kiriman yang ditolak BPJS baru diulang sesudah selama ini, atau bila isinya berubah.
const REJECTED_WAIT: StdDuration = StdDuration::from_secs(60 * 60);

/// Ingatan selama service hidup, supaya yang ditolak tidak diulang tiap putaran.
#[derive(Default)]
pub(crate) struct Memory {
    rejected: HashMap<String, (String, Instant)>,
}

impl Memory {
    fn held(&self, key: &str, body: &str, now: Instant) -> bool {
        self.rejected
            .get(key)
            .is_some_and(|(sent, at)| sent == body && now.duration_since(*at) < REJECTED_WAIT)
    }

    fn reject(&mut self, key: String, body: String, now: Instant) {
        self.rejected.insert(key, (body, now));
    }
}

#[derive(Clone)]
struct Booking {
    code: String,
    visit: String,
    date: NaiveDate,
    added: bool,
    cancelled: bool,
    checked: Option<NaiveDateTime>,
    card: String,
    nik: String,
    phone: String,
    poli_code: String,
    poli: String,
    new_patient: String,
    no_rm: String,
    doctor_code: String,
    doctor: String,
    hours: String,
    kind: String,
    reference: String,
    number: String,
    number_value: String,
    estimate: String,
    jkn_left: String,
    jkn_quota: String,
    other_left: String,
    other_quota: String,
}
#[derive(Clone)]
struct Walkin {
    visit: String,
    date: NaiveDate,
    registered: Option<NaiveDateTime>,
    cancelled: bool,
    bpjs: bool,
    number: String,
    no_rm: String,
    new_patient: String,
    poli_code: String,
    poli: String,
    doctor_code: String,
    doctor: String,
    start: Option<NaiveTime>,
    end: Option<NaiveTime>,
    quota: i64,
}
#[derive(Clone)]
struct Cancel {
    code: String,
    visit: String,
    reference: String,
    reason: String,
    time: Option<NaiveDateTime>,
    sent: bool,
}
#[derive(Clone, Default)]
struct Events {
    file_sent: Option<NaiveDateTime>,
    file_received: Option<NaiveDateTime>,
    exams: Vec<(NaiveDateTime, bool)>,
    prescriptions: Vec<Prescription>,
    counter: Option<(NaiveDateTime, NaiveDateTime)>,
}
#[derive(Clone)]
struct Prescription {
    number: String,
    written: Option<NaiveDateTime>,
    handed: Option<NaiveDateTime>,
    compound: bool,
}
struct Data {
    bookings: Vec<Booking>,
    walkins: Vec<Walkin>,
    cancels: Vec<Cancel>,
    events: HashMap<String, Events>,
    tasks: HashMap<String, BTreeMap<i32, NaiveDateTime>>,
}

fn rows(config: &Config, sql: &str) -> Result<Vec<Vec<String>>> {
    let output = database::query(config, sql)?;
    Ok(output
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect::<Vec<_>>())
}
fn date(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(&s[..s.len().min(10)], "%Y-%m-%d").unwrap_or(NaiveDate::MIN)
}
fn moment(s: &str) -> Option<NaiveDateTime> {
    let value = &s[..s.len().min(19)];
    NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S").ok()
}
fn clock(s: &str) -> Option<NaiveTime> {
    NaiveTime::parse_from_str(s, "%H:%M:%S")
        .or_else(|_| NaiveTime::parse_from_str(s, "%H:%M"))
        .ok()
}
fn hx(s: &str) -> Result<String> {
    // HEX() atas kolom NULL tercetak "NULL", yang bukan hex.
    if s == "NULL" {
        return Ok(String::new());
    }
    database::from_hex(s)
}
fn cols(row: &[String], n: usize) -> Result<&[String]> {
    ensure!(row.len() == n, "Kolom hasil query antrean tidak sesuai");
    Ok(row)
}
fn parse_data(config: &Config, from: NaiveDate, to: NaiveDate) -> Result<Data> {
    let begin = to - Duration::days(PENDING_DAYS);
    let since = database::text(&begin.to_string());
    let first = database::text(&from.to_string());
    let last = database::text(&to.to_string());
    let cancels = rows(config, &format!(r#"
        SELECT HEX(b.nobooking),HEX(b.no_rawat_batal),HEX(b.nomorreferensi),HEX(b.keterangan),CAST(b.tanggalbatal AS CHAR),b.statuskirim
          FROM referensi_mobilejkn_bpjs_batal b
         WHERE b.tanggalbatal >= {since} AND b.tanggalbatal < DATE_ADD({last}, INTERVAL 1 DAY)
           AND (b.statuskirim='Belum' OR (EXISTS(SELECT 1 FROM reg_periksa r WHERE r.no_rawat=b.no_rawat_batal)
             AND NOT EXISTS(SELECT 1 FROM referensi_mobilejkn_bpjs_taskid t WHERE t.no_rawat=b.no_rawat_batal AND t.taskid='99')))
    "#))?.into_iter().map(|r| -> Result<Cancel> {
        let r=cols(&r,6)?; Ok(Cancel { code:hx(&r[0])?, visit:hx(&r[1])?, reference:hx(&r[2])?, reason:hx(&r[3])?, time:moment(&r[4]), sent:r[5]=="Sudah" })
    }).collect::<Result<Vec<_>>>()?;
    let bookings = rows(config, &format!(r#"
        SELECT HEX(b.nobooking),HEX(b.no_rawat),CAST(b.tanggalperiksa AS CHAR),b.statuskirim,r.stts,CAST(b.validasi AS CHAR),
               HEX(b.nomorkartu),HEX(b.nik),HEX(b.nohp),HEX(b.kodepoli),HEX(p.nm_poli),HEX(b.pasienbaru),HEX(r.no_rkm_medis),
               HEX(b.kodedokter),HEX(d.nm_dokter),HEX(b.jampraktek),HEX(b.jeniskunjungan),HEX(b.nomorreferensi),HEX(b.nomorantrean),
               b.angkaantrean,b.estimasidilayani,b.sisakuotajkn,b.kuotajkn,b.sisakuotanonjkn,b.kuotanonjkn,b.status
          FROM referensi_mobilejkn_bpjs b JOIN reg_periksa r ON r.no_rawat=b.no_rawat
          JOIN poliklinik p ON p.kd_poli=r.kd_poli JOIN dokter d ON d.kd_dokter=r.kd_dokter
         WHERE (b.statuskirim='Belum' AND b.tanggalperiksa BETWEEN {since} AND {last})
            OR (b.statuskirim='Sudah' AND b.tanggalperiksa BETWEEN {first} AND {last})
         ORDER BY b.tanggalperiksa
    "#))?.into_iter().map(|r| -> Result<Booking> {
        let r=cols(&r,26)?;
        Ok(Booking { code:hx(&r[0])?, visit:hx(&r[1])?, date:date(&r[2]), added:r[3]=="Sudah", cancelled:r[4]=="Batal"||r[25]=="Batal", checked:moment(&r[5]),
            card:hx(&r[6])?, nik:hx(&r[7])?, phone:hx(&r[8])?, poli_code:hx(&r[9])?, poli:hx(&r[10])?, new_patient:hx(&r[11])?, no_rm:hx(&r[12])?,
            doctor_code:hx(&r[13])?, doctor:hx(&r[14])?, hours:hx(&r[15])?, kind:hx(&r[16])?, reference:hx(&r[17])?, number:hx(&r[18])?,
            number_value:r[19].clone(),estimate:r[20].clone(),jkn_left:r[21].clone(),jkn_quota:r[22].clone(),other_left:r[23].clone(),other_quota:r[24].clone() })
    }).collect::<Result<Vec<_>>>()?;
    let payer = rows(config, "SELECT HEX(kd_pj) FROM password_asuransi LIMIT 1")?
        .first()
        .map(|r| hx(&r[0]))
        .transpose()?
        .unwrap_or_default();
    ensure!(
        !payer.is_empty(),
        "Kode penjamin BPJS (password_asuransi.kd_pj) tidak ditemukan"
    );
    let walkins = rows(config, &format!(r#"
        SELECT HEX(r.no_rawat),CAST(r.tgl_registrasi AS CHAR),CAST(r.jam_reg AS CHAR),r.stts,HEX(r.kd_pj),HEX(r.no_reg),HEX(r.no_rkm_medis),HEX(r.stts_daftar),
               HEX(IFNULL(mp.kd_poli_bpjs,'')),HEX(p.nm_poli),HEX(IFNULL(md.kd_dokter_bpjs,'')),HEX(d.nm_dokter),CAST(j.jam_mulai AS CHAR),CAST(j.jam_selesai AS CHAR),IFNULL(j.kuota,0)
          FROM reg_periksa r JOIN dokter d ON d.kd_dokter=r.kd_dokter JOIN poliklinik p ON p.kd_poli=r.kd_poli
          LEFT JOIN maping_poli_bpjs mp ON mp.kd_poli_rs=r.kd_poli LEFT JOIN maping_dokter_dpjpvclaim md ON md.kd_dokter=r.kd_dokter
          LEFT JOIN jadwal j ON j.kd_dokter=r.kd_dokter AND j.kd_poli=r.kd_poli AND j.hari_kerja=ELT(DAYOFWEEK(r.tgl_registrasi),'AKHAD','SENIN','SELASA','RABU','KAMIS','JUMAT','SABTU')
         WHERE r.tgl_registrasi BETWEEN {first} AND {last}
           AND NOT EXISTS(SELECT 1 FROM referensi_mobilejkn_bpjs b WHERE b.no_rawat=r.no_rawat)
         ORDER BY r.tgl_registrasi,r.jam_reg,j.jam_mulai
    "#))?.into_iter().map(|r| -> Result<Walkin> {
        let r=cols(&r,15)?;
        let day=date(&r[1]); let registered=moment(&format!("{} {}",r[1],r[2]));
        Ok(Walkin { visit:hx(&r[0])?,date:day,registered,cancelled:r[3]=="Batal",bpjs:hx(&r[4])?==payer,number:hx(&r[5])?,no_rm:hx(&r[6])?,new_patient:hx(&r[7])?,poli_code:hx(&r[8])?,poli:hx(&r[9])?,doctor_code:hx(&r[10])?,doctor:hx(&r[11])?,start:clock(&r[12]),end:clock(&r[13]),quota:r[14].parse().unwrap_or(0) })
    }).collect::<Result<Vec<_>>>()?;
    let walkins = {
        let mut seen = HashSet::new();
        walkins
            .into_iter()
            .filter(|v| seen.insert(v.visit.clone()))
            .collect::<Vec<_>>()
    };
    let mut visits: Vec<String> = bookings
        .iter()
        .map(|b| b.visit.clone())
        .chain(walkins.iter().map(|w| w.visit.clone()))
        .chain(cancels.iter().map(|c| c.visit.clone()))
        .filter(|v| !v.is_empty())
        .collect();
    visits.sort();
    visits.dedup();
    let mut events = HashMap::new();
    let mut tasks = HashMap::new();
    let installed = !visits.is_empty() && !rows(config,"SELECT 1 FROM information_schema.tables WHERE table_schema=DATABASE() AND table_name='simrs_bridging_antrean_loket'")?.is_empty();
    for chunk in visits.chunks(250) {
        let list = chunk
            .iter()
            .map(|v| database::text(v))
            .collect::<Vec<_>>()
            .join(",");
        let mut counters = HashMap::new();
        if installed {
            for r in rows(
                config,
                &format!(
                    "SELECT HEX(no_rawat),CAST(mulai_tunggu AS CHAR),CAST(mulai_layan AS CHAR) FROM simrs_bridging_antrean_loket WHERE no_rawat IN ({list})"
                ),
            )? {
                let r = cols(&r, 3)?;
                counters.insert(hx(&r[0])?, (moment(&r[1]), moment(&r[2])));
            }
        }
        let mut files = HashMap::new();
        for r in rows(
            config,
            &format!(
                "SELECT HEX(no_rawat),CAST(dikirim AS CHAR),CAST(diterima AS CHAR) FROM mutasi_berkas WHERE no_rawat IN ({list})"
            ),
        )? {
            let r = cols(&r, 3)?;
            files
                .entry(hx(&r[0])?)
                .or_insert((moment(&r[1]), moment(&r[2])));
        }
        let mut exams: HashMap<String, Vec<(NaiveDateTime, bool)>> = HashMap::new();
        for r in rows(
            config,
            &format!(
                "SELECT HEX(x.no_rawat),CAST(x.tgl_perawatan AS CHAR),CAST(x.jam_rawat AS CHAR),x.nip=r.kd_dokter FROM pemeriksaan_ralan x JOIN reg_periksa r ON r.no_rawat=x.no_rawat WHERE x.no_rawat IN ({list})"
            ),
        )? {
            let r = cols(&r, 4)?;
            if let Some(t) = moment(&format!("{} {}", r[1], r[2])) {
                exams
                    .entry(hx(&r[0])?)
                    .or_default()
                    .push((t, r[3] == "1" || r[3] == "True"));
            }
        }
        let mut prescriptions: HashMap<String, Vec<Prescription>> = HashMap::new();
        for r in rows(
            config,
            &format!(
                "SELECT HEX(o.no_rawat),HEX(o.no_resep),CAST(o.tgl_perawatan AS CHAR),CAST(o.jam AS CHAR),CAST(o.tgl_penyerahan AS CHAR),CAST(o.jam_penyerahan AS CHAR),EXISTS(SELECT 1 FROM resep_dokter_racikan k WHERE k.no_resep=o.no_resep) FROM resep_obat o WHERE o.status='ralan' AND o.no_rawat IN ({list})"
            ),
        )? {
            let r = cols(&r, 7)?;
            prescriptions
                .entry(hx(&r[0])?)
                .or_default()
                .push(Prescription {
                    number: hx(&r[1])?,
                    written: moment(&format!("{} {}", r[2], r[3])),
                    handed: moment(&format!("{} {}", r[4], r[5])),
                    compound: r[6] == "1" || r[6] == "True",
                });
        }
        for v in chunk {
            let (file_sent, file_received) = files.get(v).cloned().unwrap_or_default();
            let (queued, served) = counters.get(v).cloned().unwrap_or_default();
            let counter = queued.zip(served);
            events.insert(
                v.clone(),
                Events {
                    file_sent,
                    file_received,
                    exams: exams.remove(v).unwrap_or_default(),
                    prescriptions: prescriptions.remove(v).unwrap_or_default(),
                    counter,
                },
            );
        }
        for r in rows(
            config,
            &format!(
                "SELECT HEX(no_rawat),taskid,CAST(waktu AS CHAR) FROM referensi_mobilejkn_bpjs_taskid WHERE no_rawat IN ({list})"
            ),
        )? {
            let r = cols(&r, 3)?;
            if let (Ok(v), Some(t)) = (hx(&r[0]), moment(&r[2]))
                && let Ok(id) = r[1].parse()
            {
                tasks.entry(v).or_insert_with(BTreeMap::new).insert(id, t);
            }
        }
    }
    Ok(Data {
        bookings,
        walkins,
        cancels,
        events,
        tasks,
    })
}

fn local_ms(at: NaiveDateTime, zone: Tz) -> i64 {
    zone.from_local_datetime(&at)
        .single()
        .map(|local| local.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&at))
        .timestamp_millis()
}
/// Kode dan pesan pada `metadata` jawaban BPJS.
fn metadata(body: &str) -> (String, String) {
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let code = parsed
        .pointer("/metadata/code")
        .map(|v| v.to_string().trim_matches('"').to_owned())
        .unwrap_or_default();
    let message = parsed
        .pointer("/metadata/message")
        .and_then(Value::as_str)
        .unwrap_or("")
        .replace(['\n', '\r'], " ")
        .chars()
        .take(200)
        .collect();
    (code, message)
}

/// Satu putaran kirim: hitungan hasil dan aturan kapan harus berhenti.
struct Sender<'a> {
    account: &'a bpjs::Account,
    memory: &'a mut Memory,
    simulate: bool,
    completed: BTreeMap<String, usize>,
    failed: usize,
}

impl Sender<'_> {
    /// True bila diterima (atau disimulasikan). False bila tidak terkirim tetapi putaran
    /// boleh lanjut. Err menghentikan putaran: jaringan, login, atau server BPJS bermasalah.
    #[allow(clippy::too_many_arguments)]
    fn post(
        &mut self,
        action: &str,
        code: &str,
        path: &str,
        payload: &Value,
        kind: &str,
        codes: &[&str],
        preview: String,
    ) -> Result<bool> {
        if self.simulate {
            println!("SIMULASI {preview}");
            *self.completed.entry(kind.into()).or_default() += 1;
            return Ok(true);
        }
        if crate::stopping() {
            return Ok(false);
        }
        let key = format!("{action}:{code}");
        let body = payload.to_string();
        if self.memory.held(&key, &body, Instant::now()) {
            return Ok(false);
        }
        let (status, text) =
            match bpjs::post(self.account, path, payload, StdDuration::from_secs(30)) {
                Ok(response) => response,
                // Hasil tidak diketahui: tidak ditandai terkirim, dicoba lagi di putaran berikutnya.
                Err(error) => {
                    self.failed += 1;
                    return Err(error.context(format!("{code} {kind}")));
                }
            };
        let (answer, message) = metadata(&text);
        let response = (status, answer, message);
        if accepted(&response, codes, path == "/antrean/add") {
            *self.completed.entry(kind.into()).or_default() += 1;
            return Ok(true);
        }
        self.failed += 1;
        let (status, answer, message) = response;
        eprintln!("{code} {kind}: HTTP {status}, kode {answer}, {message}");
        if matches!(status, 401 | 403 | 429 | 500..) || answer == "401" || answer.is_empty() {
            bail!("Putaran antrean dihentikan (HTTP {status}, kode {answer})");
        }
        self.memory.reject(key, body, Instant::now());
        Ok(false)
    }
}

fn accepted(response: &(u16, String, String), codes: &[&str], add: bool) -> bool {
    (200..300).contains(&response.0)
        && (codes.contains(&response.1.as_str()) || (add && response.2 == "Ok"))
        || response.0 == 409 && response.1 == "208" && codes.contains(&"208")
}
fn add_sent(path: &Path, key: &str, set: &mut HashSet<String>) -> Result<()> {
    if set.insert(key.to_owned()) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let mut f = OpenOptions::new().create(true).append(true).open(path)?;
        writeln!(f, "{key}")?;
    }
    Ok(())
}
fn load_sent(path: &Path) -> Result<HashSet<String>> {
    let mut set = HashSet::new();
    match std::fs::File::open(path) {
        Ok(file) => {
            for line in BufReader::new(file).lines() {
                set.insert(line?);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(set)
}
fn save_task(config: &Config, visit: &str, task: i32, at: NaiveDateTime) -> Result<()> {
    let visit = database::text(visit);
    let time = database::text(&at.format("%Y-%m-%d %H:%M:%S").to_string());
    database::execute(
        config,
        &format!(
            "INSERT INTO referensi_mobilejkn_bpjs_taskid(no_rawat,taskid,waktu) VALUES({visit},'{task}',{time})"
        ),
    )
}

pub(crate) fn run(
    config: &Config,
    from: NaiveDate,
    to: NaiveDate,
    simulate: bool,
    folder: &Path,
    memory: &mut Memory,
) -> Result<()> {
    let account = bpjs::Account::load(config, JKN)?;
    let _db_lock = if simulate {
        None
    } else {
        let lock = database::acquire_lock(config, "simrs_gramedika_antrean")?;
        if lock.is_none() {
            println!("Antrean sedang dikerjakan service lain; putaran dilewati.");
            return Ok(());
        }
        lock
    };
    let data = parse_data(config, from, to)?;
    send(config, &account, &data, simulate, folder, memory)
}

fn send(
    config: &Config,
    account: &bpjs::Account,
    data: &Data,
    simulate: bool,
    folder: &Path,
    memory: &mut Memory,
) -> Result<()> {
    let mut sender = Sender {
        account,
        memory,
        simulate,
        completed: BTreeMap::new(),
        failed: 0,
    };
    let result = send_all(&mut sender, config, data, folder);
    // Yang sudah terkirim dilaporkan juga bila putaran terhenti.
    if sender.completed.is_empty() && sender.failed == 0 {
        println!("Tidak ada antrean/task yang perlu dikirim.");
    }
    for (kind, n) in &sender.completed {
        println!(
            "{}: {} {}",
            if simulate { "SIMULASI" } else { "Terkirim" },
            n,
            kind
        );
    }
    result?;
    ensure!(
        sender.failed == 0,
        "{} pengiriman antrean/task gagal",
        sender.failed
    );
    Ok(())
}

fn send_all(sender: &mut Sender, config: &Config, data: &Data, folder: &Path) -> Result<()> {
    let zone: Tz = "Asia/Jakarta".parse().unwrap();
    let sent_path = folder.join("antrean-terkirim.txt");
    let mut sent = load_sent(&sent_path)?;
    let now = Utc::now();
    let cancellations: HashSet<String> = data
        .cancels
        .iter()
        .filter(|c| !c.sent)
        .map(|c| c.code.clone())
        .collect();
    let mut added = HashSet::new();
    for b in data
        .bookings
        .iter()
        .filter(|b| !b.added && (!b.cancelled || cancellations.contains(&b.code)))
    {
        let (
            Some(doctor),
            Some(new_patient),
            Some(kind),
            Some(number),
            Some(estimate),
            Some(jkn_left),
            Some(jkn_quota),
            Some(other_left),
            Some(other_quota),
        ) = (
            b.doctor_code.parse::<i64>().ok(),
            b.new_patient.parse::<i32>().ok(),
            b.kind.chars().next().and_then(|c| c.to_digit(10)),
            b.number_value.parse::<i32>().ok(),
            b.estimate.parse::<i64>().ok(),
            b.jkn_left.parse::<i32>().ok(),
            b.jkn_quota.parse::<i32>().ok(),
            b.other_left.parse::<i32>().ok(),
            b.other_quota.parse::<i32>().ok(),
        )
        else {
            eprintln!("{}: pesanan Mobile JKN tidak lengkap", b.code);
            continue;
        };
        let payload = json!({"kodebooking":b.code,"jenispasien":"JKN","nomorkartu":b.card,"nik":b.nik,"nohp":b.phone,"kodepoli":b.poli_code,"namapoli":b.poli,"pasienbaru":new_patient,"norm":b.no_rm,"tanggalperiksa":b.date.to_string(),"kodedokter":doctor,"namadokter":b.doctor,"jampraktek":b.hours,"jeniskunjungan":kind,"nomorreferensi":b.reference,"nomorantrean":b.number,"angkaantrean":number,"estimasidilayani":estimate,"sisakuotajkn":jkn_left,"kuotajkn":jkn_quota,"sisakuotanonjkn":other_left,"kuotanonjkn":other_quota,"keterangan":NOTE});
        if sender.post(
            "add",
            &b.code,
            "/antrean/add",
            &payload,
            "Tambah antrean Mobile JKN",
            &["200", "208"],
            format!("{} add Mobile JKN", b.code),
        )? {
            if !sender.simulate {
                let code = database::text(&b.code);
                database::execute(
                    config,
                    &format!(
                        "UPDATE referensi_mobilejkn_bpjs SET statuskirim='Sudah' WHERE nobooking={code}"
                    ),
                )?;
            }
            added.insert(b.code.clone());
        }
    }
    for c in &data.cancels {
        if !c.sent {
            let payload = json!({"kodebooking":c.code,"keterangan":c.reason});
            if !sender.post(
                "batal",
                &c.code,
                "/antrean/batal",
                &payload,
                "Batal antrean",
                &["200"],
                format!("{} batal antrean", c.code),
            )? {
                continue;
            }
            if !sender.simulate {
                let code = database::text(&c.code);
                let reference = database::text(&c.reference);
                database::execute(
                    config,
                    &format!(
                        "UPDATE referensi_mobilejkn_bpjs_batal SET statuskirim='Sudah' WHERE nobooking={code} AND nomorreferensi={reference}"
                    ),
                )?;
            }
        }
        if c.visit.is_empty()
            || data
                .tasks
                .get(&c.visit)
                .is_some_and(|t| t.contains_key(&99))
        {
            continue;
        }
        if let Some(at) = c
            .time
            .filter(|t| *t <= now.with_timezone(&zone).naive_local())
        {
            send_task(sender, config, &c.code, &c.visit, 99, at, zone)?;
        } else {
            eprintln!("{} task 99 dilewati: tanggal batal tidak valid", c.code);
        }
    }
    for b in data
        .bookings
        .iter()
        .filter(|b| (b.added || added.contains(&b.code)) && !b.cancelled)
    {
        let event = data.events.get(&b.visit).cloned().unwrap_or_default();
        send_tasks(
            sender,
            config,
            &b.code,
            &b.visit,
            b.date,
            b.checked,
            &event,
            data.tasks.get(&b.visit),
            zone,
            &sent_path,
            &mut sent,
        )?;
    }
    for v in data.walkins.iter().filter(|v| !v.cancelled) {
        if v.poli_code.is_empty()
            || v.doctor_code.is_empty()
            || v.start.is_none()
            || v.end.is_none()
        {
            continue;
        }
        let tasks = data.tasks.get(&v.visit);
        let key = format!("add:{}", v.visit);
        if !v.bpjs && !sent.contains(&key) && !tasks.is_some_and(|t| t.keys().any(|k| *k >= 3)) {
            let (Ok(number), Ok(doctor)) = (v.number.parse::<i32>(), v.doctor_code.parse::<i64>())
            else {
                continue;
            };
            let estimate =
                v.date.and_time(v.start.unwrap()) + Duration::minutes(i64::from(number) * 5);
            let quota = v.quota;
            let remaining = quota - i64::from(number);
            let payload = json!({"kodebooking":v.visit,"jenispasien":"NON JKN","nomorkartu":"-","nik":"-","nohp":"-","kodepoli":v.poli_code,"namapoli":v.poli,"pasienbaru":if v.new_patient=="Baru"{1}else{0},"norm":v.no_rm,"tanggalperiksa":v.date.to_string(),"kodedokter":doctor,"namadokter":v.doctor,"jampraktek":format!("{}-{}",v.start.unwrap().format("%H:%M"),v.end.unwrap().format("%H:%M")),"jeniskunjungan":3,"nomorreferensi":"-","nomorantrean":v.number,"angkaantrean":number,"estimasidilayani":local_ms(estimate,zone),"sisakuotajkn":remaining,"kuotajkn":quota,"sisakuotanonjkn":remaining,"kuotanonjkn":quota,"keterangan":NOTE});
            if !sender.post(
                "add",
                &v.visit,
                "/antrean/add",
                &payload,
                "Tambah antrean onsite",
                &["200", "208"],
                format!("{} add onsite", v.visit),
            )? {
                continue;
            }
            if !sender.simulate {
                add_sent(&sent_path, &key, &mut sent)?;
            }
        }
        let event = data.events.get(&v.visit).cloned().unwrap_or_default();
        send_tasks(
            sender,
            config,
            &v.visit,
            &v.visit,
            v.date,
            v.registered,
            &event,
            tasks,
            zone,
            &sent_path,
            &mut sent,
        )?;
    }
    Ok(())
}

/// Mengirim satu task dan mencatatnya di Khanza hanya bila BPJS menerima.
fn send_task(
    sender: &mut Sender,
    config: &Config,
    code: &str,
    visit: &str,
    task: i32,
    at: NaiveDateTime,
    zone: Tz,
) -> Result<bool> {
    let payload =
        json!({"kodebooking":code,"taskid":task.to_string(),"waktu":local_ms(at,zone).to_string()});
    let sent = sender.post(
        &format!("task{task}"),
        code,
        "/antrean/updatewaktu",
        &payload,
        &format!("Task {task}"),
        &["200", "208"],
        format!("{visit} task {task} {at}"),
    )?;
    if sent && !sender.simulate {
        save_task(config, visit, task, at)?;
    }
    Ok(sent)
}

#[allow(clippy::too_many_arguments)]
fn send_tasks(
    sender: &mut Sender,
    config: &Config,
    code: &str,
    visit: &str,
    date: NaiveDate,
    arrived: Option<NaiveDateTime>,
    events: &Events,
    recorded: Option<&BTreeMap<i32, NaiveDateTime>>,
    zone: Tz,
    sent_path: &Path,
    sent: &mut HashSet<String>,
) -> Result<()> {
    let mut previous = recorded
        .and_then(|m| m.get(&2).or_else(|| m.get(&1)))
        .copied();
    if let Some((queued, served)) = events.counter
        && !recorded.is_some_and(|m| m.keys().any(|k| (3..=7).contains(k)))
    {
        let first_poli = events.file_sent.or(arrived);
        if queued.date() == date
            && served.date() == date
            && queued < served
            && served <= Utc::now().with_timezone(&zone).naive_local()
            && first_poli.is_none_or(|p| served < p)
        {
            for (task, at) in [(1, queued), (2, served)] {
                if recorded.is_some_and(|x| x.contains_key(&task)) {
                    continue;
                }
                if !send_task(sender, config, code, visit, task, at, zone)? {
                    break;
                }
                previous = Some(previous.map_or(at, |p| p.max(at)));
            }
        }
    }
    for task in 3..=7 {
        if let Some(at) = recorded.and_then(|m| m.get(&task)).copied() {
            previous = Some(at);
            continue;
        }
        let at = match task {
            3 => events.file_sent.or(arrived),
            4 => events.file_received,
            5 => {
                let after: Vec<_> = events
                    .exams
                    .iter()
                    .filter(|(t, _)| previous.is_none_or(|p| *t > p))
                    .collect();
                after
                    .iter()
                    .find(|(_, doctor)| *doctor)
                    .map(|(t, _)| *t)
                    .or_else(|| after.last().map(|(t, _)| *t))
                    .or_else(|| events.exams.iter().map(|(t, _)| *t).max())
            }
            6 => events.prescriptions.iter().filter_map(|p| p.written).min(),
            _ => {
                if !events.prescriptions.is_empty()
                    && events.prescriptions.iter().all(|p| p.handed.is_some())
                {
                    events.prescriptions.iter().filter_map(|p| p.handed).max()
                } else {
                    None
                }
            }
        };
        let Some(at) = at else {
            break;
        };
        if at.date() != date
            || at > Utc::now().with_timezone(&zone).naive_local()
            || previous.is_some_and(|p| at <= p)
            || recorded.is_some_and(|m| m.iter().any(|(k, v)| *k > task && *k <= 7 && at >= *v))
        {
            eprintln!(
                "{} task {} dilewati: waktu tidak berurutan/di luar tanggal",
                visit, task
            );
            break;
        }
        if task == 6
            && !sent.contains(&format!("farmasi:{code}"))
            && let Some(p) = events
                .prescriptions
                .iter()
                .filter(|p| p.written.is_some())
                .min_by_key(|p| p.written)
            && p.number.len() >= 4
            && let Ok(number) = p.number[p.number.len() - 4..].parse::<i32>()
        {
            let payload = json!({"kodebooking":code,"jenisresep":if p.compound{"Racikan"}else{"Non Racikan"},"nomorantrean":number,"keterangan":PHARMACY_NOTE});
            // Antrean farmasi yang ditolak tidak menahan task 6.
            if sender.post(
                "farmasi",
                code,
                "/antrean/farmasi/add",
                &payload,
                "Antrean farmasi",
                &["200", "208"],
                format!("{code} antrean farmasi"),
            )? && !sender.simulate
            {
                add_sent(sent_path, &format!("farmasi:{code}"), sent)?;
            }
        }
        if !send_task(sender, config, code, visit, task, at, zone)? {
            break;
        }
        previous = Some(at);
    }
    Ok(())
}

#[cfg(test)]
mod tests;
