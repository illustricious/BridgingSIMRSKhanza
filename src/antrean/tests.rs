use super::*;
use crate::{
    database::tests::{seed, test_config},
    fake_server::{Reply, answer, posts, serve},
};

#[test]
#[ignore = "perlu MariaDB uji"]
fn reads_queue_data_with_empty_columns() {
    let config = test_config();
    // Kolom yang boleh NULL di skema Khanza sengaja dikosongkan.
    seed(
        &config,
        "START TRANSACTION; DELETE FROM password_asuransi; INSERT INTO password_asuransi (kd_pj) VALUES ('BPJ'); COMMIT; \
         INSERT IGNORE INTO poliklinik (kd_poli,nm_poli) VALUES ('Q-POLI','Poli Antrean'); \
         INSERT IGNORE INTO dokter (kd_dokter,nm_dokter) VALUES ('Q-DOK','Dokter Antrean'); \
         INSERT INTO reg_periksa (no_reg,no_rawat,tgl_registrasi,jam_reg,kd_dokter,no_rkm_medis,kd_poli,stts,stts_daftar,kd_pj) \
         VALUES ('001','UJI/ANTRE/1','2026-11-29','08:00:00','Q-DOK','Q1','Q-POLI','Sudah','Baru','BPJ'), \
                (NULL,'UJI/ANTRE/2','2026-11-29','08:05:00','Q-DOK',NULL,'Q-POLI','Belum',NULL,NULL); \
         INSERT INTO referensi_mobilejkn_bpjs (nobooking,no_rawat,nomorkartu,nik,nohp,kodepoli,pasienbaru,norm,tanggalperiksa,kodedokter,jampraktek,jeniskunjungan,nomorreferensi,nomorantrean,angkaantrean,estimasidilayani,sisakuotajkn,kuotajkn,sisakuotanonjkn,kuotanonjkn,status,validasi,statuskirim) \
         VALUES ('QBOOK1','UJI/ANTRE/1',NULL,NULL,NULL,NULL,'1','Q1','2026-11-29',NULL,NULL,'3 (Kontrol)','REF','A-1','1','0',1,2,1,2,'Belum','2026-11-29 07:50:00','Belum'); \
         INSERT INTO referensi_mobilejkn_bpjs_batal (no_rkm_medis,no_rawat_batal,nomorreferensi,tanggalbatal,keterangan,statuskirim,nobooking) \
         VALUES ('Q1',NULL,'REF','2026-11-29 09:00:00',NULL,'Belum','QBOOK1')",
    );
    let day = NaiveDate::from_ymd_opt(2026, 11, 29).unwrap();
    let data = parse_data(&config, day, day).expect("data antrean harus terbaca");
    let booking = data.bookings.iter().find(|b| b.code == "QBOOK1").unwrap();
    assert_eq!(booking.card, "");
    assert_eq!(booking.new_patient, "1");
    assert_eq!(booking.kind, "3 (Kontrol)");
    let walkin = data
        .walkins
        .iter()
        .find(|w| w.visit == "UJI/ANTRE/2")
        .unwrap();
    assert_eq!(walkin.number, "");
    assert!(!walkin.bpjs);
    let cancel = data.cancels.iter().find(|c| c.code == "QBOOK1").unwrap();
    assert_eq!(cancel.visit, "");
}

#[test]
fn reads_net_sent_markers() {
    let sent = load_sent(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/antrean-terkirim.txt"
    )))
    .unwrap();
    assert!(sent.contains("add:UJI/ENC/1") && sent.contains("farmasi:QBOOK1"));
}

#[test]
fn rejected_requests_wait_an_hour_or_new_content() {
    let mut memory = Memory::default();
    let now = Instant::now();
    memory.reject("add:1".into(), "isi".into(), now);
    assert!(memory.held("add:1", "isi", now));
    assert!(!memory.held("add:1", "isi baru", now));
    assert!(!memory.held("add:2", "isi", now));
    assert!(!memory.held("add:1", "isi", now + REJECTED_WAIT));
}

fn booking(code: &str, added: bool) -> Booking {
    let text = |value: &str| value.to_owned();
    Booking {
        code: text(code),
        visit: format!("UJI/BPJS/{code}"),
        date: NaiveDate::from_ymd_opt(2026, 10, 1).unwrap(),
        added,
        cancelled: false,
        checked: None,
        card: text("1"),
        nik: text("1"),
        phone: text("0"),
        poli_code: text("INT"),
        poli: text("Poli"),
        new_patient: text("0"),
        no_rm: text("1"),
        doctor_code: text("1"),
        doctor: text("Dokter"),
        hours: text("08:00-12:00"),
        kind: text("3 (Kontrol)"),
        reference: text("R"),
        number: text("A-1"),
        number_value: text("1"),
        estimate: text("0"),
        jkn_left: text("1"),
        jkn_quota: text("2"),
        other_left: text("1"),
        other_quota: text("2"),
    }
}

fn queue(bookings: Vec<Booking>) -> Data {
    Data {
        bookings,
        walkins: Vec::new(),
        cancels: Vec::new(),
        events: HashMap::new(),
        tasks: HashMap::new(),
    }
}

/// Satu putaran terhadap server BPJS tiruan; database hanya dipakai bila ada yang diterima.
fn round(config: &Config, url: &str, data: &Data, memory: &mut Memory) -> Result<()> {
    let account = bpjs::Account {
        url: url.into(),
        consumer: "uji".into(),
        secret: "rahasia".into(),
        user_key: "kunci".into(),
    };
    let folder = tempfile::tempdir().unwrap();
    send(config, &account, data, false, folder.path(), memory)
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn refused_request_is_not_repeated_every_round() {
    let config = test_config();
    let (url, log) = serve(|_, _, _| {
        answer(
            200,
            json!({"metadata":{"code":201,"message":"Rujukan tidak valid"}}),
        )
    });
    let mut memory = Memory::default();
    let mut data = queue(vec![booking("R1", false), booking("R2", false)]);
    // Penolakan satu pesanan tidak menghentikan yang lain.
    assert!(round(&config, &url, &data, &mut memory).is_err());
    assert_eq!(posts(&log), 2);
    round(&config, &url, &data, &mut memory).unwrap();
    assert_eq!(posts(&log), 2);
    data.bookings[0].phone = "081".into();
    assert!(round(&config, &url, &data, &mut memory).is_err());
    assert_eq!(posts(&log), 3);
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn login_and_network_failures_stop_the_round() {
    let config = test_config();
    let data = queue(vec![booking("S1", false), booking("S2", false)]);
    let (url, log) = serve(|_, _, _| answer(401, json!({"metadata":{"code":401}})));
    assert!(round(&config, &url, &data, &mut Memory::default()).is_err());
    assert_eq!(posts(&log), 1);
    let (url, log) = serve(|_, _, _| Reply::Lost);
    assert!(round(&config, &url, &data, &mut Memory::default()).is_err());
    // Empat percobaan untuk pesanan pertama saja.
    assert_eq!(posts(&log), 4);
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn stop_request_sends_nothing() {
    let config = test_config();
    let (url, log) = serve(|_, _, _| answer(200, json!({"metadata":{"code":200}})));
    let data = queue(vec![booking("T1", false)]);
    crate::TEST_STOP.set(true);
    let result = round(&config, &url, &data, &mut Memory::default());
    crate::TEST_STOP.set(false);
    result.unwrap();
    assert_eq!(posts(&log), 0);
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn refused_pharmacy_queue_does_not_block_tasks() {
    let config = test_config();
    let (url, log) = serve(|_, path, _| {
        let code = if path.contains("farmasi") { 201 } else { 200 };
        answer(200, json!({"metadata":{"code":code,"message":"x"}}))
    });
    let mut data = queue(vec![booking("F1", true)]);
    let at = |time: &str| moment(&format!("2026-10-01 {time}:00"));
    data.events.insert(
        "UJI/BPJS/F1".into(),
        Events {
            file_sent: at("08:00"),
            file_received: at("08:10"),
            exams: vec![(at("08:20").unwrap(), true)],
            prescriptions: vec![Prescription {
                number: "202610010007".into(),
                written: at("08:30"),
                handed: at("08:50"),
                compound: false,
            }],
            counter: None,
        },
    );
    assert!(round(&config, &url, &data, &mut Memory::default()).is_err());
    // Task 3 sampai 7 dan antrean farmasi.
    assert_eq!(posts(&log), 6);
    let recorded = database::query(
        &config,
        "SELECT GROUP_CONCAT(taskid ORDER BY taskid+0) FROM referensi_mobilejkn_bpjs_taskid WHERE no_rawat='UJI/BPJS/F1'",
    )
    .unwrap();
    assert_eq!(recorded.trim(), "3,4,5,6,7");
}
