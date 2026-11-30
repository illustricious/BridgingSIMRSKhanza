use super::*;
use crate::{
    database::tests::test_config,
    fake_server::{answer, posts, serve},
};

#[test]
fn rate_limit_waits_grow_and_follow_retry_after() {
    assert_eq!(limit_wait(0, None, 0), Some(5));
    assert_eq!(limit_wait(5, None, 0), Some(60));
    assert_eq!(limit_wait(6, None, 0), None);
    assert_eq!(limit_wait(0, Some("30"), 0), Some(30));
    assert_eq!(limit_wait(2, Some("1"), 0), Some(20));
    assert_eq!(limit_wait(0, Some("900"), 0), Some(120));
    let date = "Sun, 29 Nov 2026 12:00:45 GMT";
    let now = chrono::DateTime::parse_from_rfc3339("2026-11-29T12:00:00Z")
        .unwrap()
        .timestamp();
    assert_eq!(limit_wait(0, Some(date), now), Some(45));
}

fn visit(no_rawat: &str) -> Visit {
    Visit {
        no_rawat: no_rawat.into(),
        tanggal: "2026-11-29".into(),
        jam: "08:00:00".into(),
        status_lanjut: "Ralan".into(),
        kd_poli: "P".into(),
        nama_pasien: "Pasien Uji".into(),
        nik_pasien: "3300000000000001".into(),
        nama_dokter: "Dokter Uji".into(),
        nik_dokter: "3300000000000002".into(),
        nama_poli: "Poli Uji".into(),
        id_lokasi: "loc".into(),
        id_encounter: String::new(),
        status_bayar: "Sudah Bayar".into(),
    }
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn rejected_encounter_does_not_stop_the_others() {
    let config = test_config();
    let (base, log) = serve(|method, path, body| match method {
        "POST" if body.contains("UJI/ENC/1") => answer(400, json!({})),
        "POST" => answer(201, json!({"id":"enc-2"})),
        _ if path.starts_with("/Encounter?") => answer(200, json!({})),
        _ => answer(200, json!({"entry":[{"resource":{"id":"ihs"}}]})),
    });
    let mut api = Api::for_test(&base);
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("riwayat-encounter.jsonl");
    for _ in 0..2 {
        let visits = vec![visit("UJI/ENC/1"), visit("UJI/ENC/2")];
        let previous = journal(&path).unwrap();
        send_encounters(&config, &mut api, visits, "100000", &path, &previous).unwrap();
    }
    assert_eq!(encounter_id(&config, "UJI/ENC/1").unwrap(), "");
    assert_eq!(encounter_id(&config, "UJI/ENC/2").unwrap(), "enc-2");
    // Putaran kedua tidak mengirim apa pun lagi.
    assert_eq!(posts(&log), 2);
    assert_eq!(journal(&path).unwrap()["UJI/ENC/1"].status, "DITOLAK");
}

#[test]
fn reads_net_encounter_history() {
    let history = journal(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/riwayat-encounter.jsonl"
    )))
    .unwrap();
    let rejected = &history["UJI/ENC/1"];
    assert_eq!(rejected.status, "DITOLAK");
    // Sidik data sama, jadi penolakan dari .NET tetap berlaku.
    assert_eq!(
        rejected.fingerprint,
        fingerprint(&visit("UJI/ENC/1"), "100000")
    );
}

#[test]
fn unreadable_encounter_history_is_an_error() {
    let folder = tempfile::tempdir().unwrap();
    assert!(
        journal(&folder.path().join("absent.jsonl"))
            .unwrap()
            .is_empty()
    );
    assert!(journal(folder.path()).is_err());
    let path = folder.path().join("invalid.jsonl");
    fs::write(&path, [0xff, b'\n']).unwrap();
    assert!(journal(&path).is_err());
}
