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

#[test]
fn search_after_creating_service_request_does_not_reuse_a_missing_result() {
    let mut created = false;
    let (base, log) = serve(move |method, path, _| match (method, path) {
        ("GET", p) if p.starts_with("/ServiceRequest?") => {
            if created {
                answer(200, json!({"entry":[{"resource":{"id":"sr-1"}}]}))
            } else {
                answer(200, json!({"entry":[]}))
            }
        }
        ("POST", "/ServiceRequest") => {
            created = true;
            answer(201, json!({"id":"sr-1"}))
        }
        _ => answer(500, json!({})),
    });
    let mut api = Api::for_test(&base);
    assert_eq!(
        api.lookup_acsn("ServiceRequest", "org", "123").unwrap(),
        None
    );
    assert_eq!(
        api.request("POST", "/ServiceRequest", Some(&json!({})))
            .unwrap()
            .0,
        201
    );
    assert_eq!(
        api.lookup_acsn("ServiceRequest", "org", "123")
            .unwrap()
            .as_deref(),
        Some("sr-1")
    );
    assert_eq!(
        log.lock()
            .unwrap()
            .iter()
            .filter(|r| r.starts_with("GET /ServiceRequest?"))
            .count(),
        2
    );
}

#[test]
fn ambiguous_identifier_is_an_error_not_an_absent_resource() {
    let (base, _) = serve(|_, _, _| {
        answer(
            200,
            json!({"entry":[
                {"resource":{"id":"one"}}, {"resource":{"id":"two"}}
            ]}),
        )
    });
    let mut api = Api::for_test(&base);
    assert!(api.lookup_acsn("ServiceRequest", "org", "123").is_err());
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
        "/src/test-fixtures/riwayat-encounter.jsonl"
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
