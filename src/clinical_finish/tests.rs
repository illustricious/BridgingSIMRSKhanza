use super::*;

#[test]
fn reads_net_finish_history() {
    let history = journal(Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/riwayat-selesai.jsonl"
    )))
    .unwrap();
    let done = &history["UJI/ENC/1"];
    assert_eq!(done.status, "SELESAI");
    let candidate = Candidate {
        no_rawat: "UJI/ENC/1".into(),
        encounter: "enc".into(),
        status_lanjut: "Ralan".into(),
        end: "2026-11-29 12:00:00".into(),
        diagnoses: vec![Diagnosis {
            id: "cond-1".into(),
            display: "Diare".into(),
            rank: 1,
        }],
    };
    let visit = Visit {
        no_rawat: "UJI/ENC/1".into(),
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
        id_encounter: "enc".into(),
        status_bayar: "Sudah Bayar".into(),
    };
    assert_eq!(done.fingerprint, fingerprint(&candidate, &visit));
}
