//! Orthanc dan FHIR tiruan pada satu server HTTP lokal.
use super::*;
use std::{
    io::{BufRead, BufReader},
    net::TcpListener,
    sync::{Arc, Mutex},
};

#[derive(Clone, Copy)]
struct Scene {
    sop_uid: &'static str,
    service_request: bool,
}

const HEALTHY: Scene = Scene {
    sop_uid: "1.2.3.4.5",
    service_request: true,
};

fn answer(scene: Scene, method: &str, path: &str) -> (u16, String) {
    let ok = |body: Value| (200, body.to_string());
    match (method, path) {
        ("GET", "/studies/aa" | "/studies/dd") => {
            ok(json!({"MainDicomTags":{"StudyInstanceUID":"1.2.3","StudyDate":"20261129"}}))
        }
        ("GET", "/studies/aa/series" | "/studies/dd/series") => ok(json!([
            {"ID":"bb","MainDicomTags":{"SeriesInstanceUID":"1.2.3.4","Modality":"CR"}}
        ])),
        ("GET", "/series/bb/instances") => ok(json!([
            {"ID":"cc","MainDicomTags":{"SOPInstanceUID":scene.sop_uid,"InstanceNumber":"7"}}
        ])),
        ("GET", "/instances/cc/metadata/SopClassUid") => (200, "1.2.840.10008.5.1.4.1.1.1".into()),
        ("GET", "/instances/cc/content/0008-0008") => (404, "{\"Message\":\"tidak ada\"}".into()),
        ("GET", "/instances/cc/file") => (200, "DICM".into()),
        ("POST", "/studies/aa/modify") => ok(json!({"ID":"dd"})),
        ("GET", p) if p.starts_with("/ServiceRequest?") && scene.service_request => {
            ok(json!({"entry":[{"resource":{"id":"sr1"}}]}))
        }
        ("GET", p) if p.starts_with("/ServiceRequest?") => ok(json!({})),
        ("GET", "/ServiceRequest/sr1") => {
            ok(json!({"id":"sr1","subject":{"reference":"Patient/P1"}}))
        }
        ("GET", p) if p.starts_with("/ImagingStudy?") => ok(json!({})),
        ("POST", "/ImagingStudy") => (201, json!({"id":"is1"}).to_string()),
        _ => (500, "{}".into()),
    }
}

/// Mengembalikan alamat server dan catatan permintaan "METHOD /path".
fn server(scene: Scene) -> (String, Arc<Mutex<Vec<String>>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; length]).unwrap();
            let mut parts = first.split(' ');
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            seen.lock().unwrap().push(format!("{method} {path}"));
            let (status, body) = answer(scene, method, path);
            write!(
                stream,
                "HTTP/1.1 {status} Uji\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        }
    });
    (base, log)
}

fn orthanc(base: &str) -> Orthanc {
    Orthanc {
        base: base.into(),
        modality: "DICOMROUTER".into(),
        authorization: None,
        agent: ureq::agent(),
    }
}

fn order() -> Order {
    Order {
        noorder: "PR202611290001".into(),
        kd_jenis: "J1".into(),
        pemeriksaan: "Thorax".into(),
        no_rawat: "UJI/1".into(),
        no_rm: "RM1".into(),
        nama_pasien: "Pasien".into(),
        tanggal: "2026-11-29".into(),
        has_service_request: true,
        jam: "10:00:00".into(),
        encounter: "enc".into(),
        nik_pasien: String::new(),
        nik_dokter: String::new(),
        nama_dokter: String::new(),
        map_code: String::new(),
        map_system: String::new(),
        map_display: String::new(),
        diagnosis: String::new(),
    }
}

/// Hasil send_direct beserta daftar permintaan yang diterima server tiruan.
fn send(scene: Scene, accession: &str) -> (Result<(String, Option<u16>)>, Vec<String>) {
    let (base, log) = server(scene);
    let study = Study {
        id: "aa".into(),
        patient: "RM1".into(),
        accession: accession.into(),
        date: "20261129".into(),
        stable: true,
    };
    let folder = tempfile::tempdir().unwrap();
    let result = send_direct(
        &mut Api::for_test(&base),
        &orthanc(&base),
        &study,
        &order(),
        "100000",
        "https://example.invalid/dicom",
        &folder.path().join("riwayat.jsonl"),
    );
    let requests = log.lock().unwrap().clone();
    (result, requests)
}

fn position(requests: &[String], start: &str) -> Option<usize> {
    requests.iter().position(|r| r.starts_with(start))
}

#[test]
fn study_info_reads_instance_tags() {
    let (base, _) = server(HEALTHY);
    let info = orthanc(&base).study_info("aa").unwrap();
    let instance = &info.series[0].instances[0];
    assert_eq!(instance.sop_uid, "1.2.3.4.5");
    assert_eq!(instance.number, Some(7));
    assert_eq!(instance.image_type, "", "jawaban galat bukan ImageType");
    let service = json!({"id":"sr1","subject":{"reference":"Patient/P1"}});
    imaging_payload(&info, &service, "100000", "ACSN1", None).unwrap();
}

#[test]
fn invalid_study_leaves_pacs_untouched_and_is_retryable() {
    let (result, requests) = send(
        Scene {
            sop_uid: "",
            ..HEALTHY
        },
        "",
    );
    assert_eq!(result.unwrap().0, "GAGAL_PERSIAPAN");
    assert!(position(&requests, "POST ").is_none(), "{requests:?}");
}

#[test]
fn missing_service_request_does_not_rename_study() {
    let scene = Scene {
        service_request: false,
        ..HEALTHY
    };
    let (result, requests) = send(scene, "");
    assert_eq!(result.unwrap().0, "GAGAL_PERSIAPAN");
    assert!(position(&requests, "POST ").is_none(), "{requests:?}");
    let (result, _) = send(scene, &order().acsn());
    assert_eq!(result.unwrap().0, "SERVICEREQUEST_TIDAK_ADA");
}

#[test]
fn renames_only_after_checks_and_failure_after_writing_is_uncertain() {
    // Unggahan ke host lain ditolak, sesudah ImagingStudy ditulis.
    let (result, requests) = send(HEALTHY, "");
    assert!(result.is_err());
    let checked = position(&requests, "GET /instances/cc/metadata").unwrap();
    let renamed = position(&requests, "POST /studies/aa/modify").unwrap();
    let written = position(&requests, "POST /ImagingStudy").unwrap();
    assert!(checked < renamed && renamed < written, "{requests:?}");
    assert!(position(&requests, "GET /studies/dd/series").unwrap() > renamed);
}

#[test]
fn reads_net_radiology_histories() {
    let images = load_image_states(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/riwayat-radiologi.jsonl"
    )))
    .unwrap();
    assert_eq!(images["202611290001J1"].status, "HASIL_TIDAK_PASTI");
    let requests = load_service_states(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/riwayat-servicerequest.jsonl"
    )))
    .unwrap();
    let rejected = &requests["202611290001J1"];
    let net_order = Order {
        encounter: "enc".into(),
        nik_pasien: "3300000000000001".into(),
        nik_dokter: "3300000000000002".into(),
        map_code: "36643-5".into(),
        map_system: "http://loinc.org".into(),
        ..order()
    };
    assert_eq!(rejected.fingerprint, fingerprint(&net_order, "100000"));
}

#[test]
fn stop_request_leaves_the_study_retryable() {
    crate::TEST_STOP.set(true);
    let (result, requests) = send(HEALTHY, &order().acsn());
    crate::TEST_STOP.set(false);
    assert_eq!(result.unwrap().0, "DIHENTIKAN");
    assert!(position(&requests, "GET /instances/cc/file").is_none());
    assert!(!image_held("DIHENTIKAN"));
}

#[test]
fn edited_mapping_dictionary_is_used() {
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(mapping_dictionary(folder.path()).unwrap(), MAPPING);
    let edited = "A\t1-8\tB\n";
    fs::write(folder.path().join("kamus-mapping-radiologi.tsv"), edited).unwrap();
    assert_eq!(mapping_dictionary(folder.path()).unwrap(), edited);
}
