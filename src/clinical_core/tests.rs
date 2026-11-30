use super::*;
use crate::{
    database::tests::{seed, test_config},
    delivery::Delivery,
    fake_server::{answer, posts, serve},
};

#[test]
fn every_vital_has_its_own_table() {
    let tables = VITALS
        .iter()
        .map(|v| vital_table(v.suffix))
        .collect::<HashSet<_>>();
    assert_eq!(tables.len(), VITALS.len());
    let consciousness = VITALS.iter().find(|v| v.column == "kesadaran").unwrap();
    assert_eq!(
        vital_table(consciousness.suffix),
        "satu_sehat_observationttvkesadaran"
    );
}

#[test]
fn non_positive_values_are_not_quantities() {
    assert_eq!(positive("36,5"), Some(36.5));
    for invalid in ["0", "-1", "NaN", "inf", "abc", ""] {
        assert_eq!(positive(invalid), None, "{invalid}");
    }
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
        id_encounter: "enc".into(),
        status_bayar: "Sudah Bayar".into(),
    }
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn reads_clinical_data_and_saves_ids() {
    let config = test_config();
    let no = "UJI/CORE/1";
    seed(
        &config,
        &format!(
            "INSERT INTO reg_periksa (no_rawat,tgl_registrasi,jam_reg,kd_dokter,no_rkm_medis,kd_poli,stts,status_lanjut) \
             VALUES ('{no}','2026-11-29','08:00:00','D-CORE','CORE01','P','Sudah','Ralan'); \
             INSERT IGNORE INTO pegawai (nik,nama,no_ktp) VALUES ('D-CORE','Dokter Uji','3300000000000002'); \
             INSERT IGNORE INTO penyakit (kd_penyakit,nm_penyakit) VALUES ('Z99.8','Diagnosa Uji'),('Z99.9','Diagnosa Dua'); \
             INSERT INTO diagnosa_pasien (no_rawat,kd_penyakit,status,prioritas) VALUES ('{no}','Z99.8','Ralan',1),('{no}','Z99.9','Ralan',12); \
             INSERT IGNORE INTO icd9 (kode,deskripsi_panjang) VALUES ('99.99','Tindakan Uji'); \
             INSERT INTO prosedur_pasien (no_rawat,kode,status,prioritas) VALUES ('{no}','99.99','Ralan',1); \
             INSERT INTO pemeriksaan_ralan (no_rawat,tgl_perawatan,jam_rawat,nip,keluhan,pemeriksaan,penilaian,rtl,kesadaran,gcs,suhu_tubuh) \
             VALUES ('{no}','2026-11-29','08:30:00','D-CORE','batuk\\n\\t\"kering\"','baik','ISPA','kontrol','Compos Mentis','15','36,5'); \
             INSERT INTO pemeriksaan_ranap (no_rawat,tgl_perawatan,jam_rawat,nip,keluhan,pemeriksaan,penilaian) \
             VALUES ('{no}','2026-11-29','09:00:00','D-CORE','sesak','ronki','Pneumonia')"
        ),
    );
    let visits = [visit(no)];
    let items = read(&config, &visits).expect("data klinis harus terbaca");
    let count = |group: &str| items.iter().filter(|i| i.group == group).count();
    assert_eq!(count("Diagnosa"), 2);
    assert_eq!(count("Tindakan"), 1);
    assert_eq!(count("CarePlan"), 1);
    assert_eq!(count("Kesan klinis"), 2);
    // Suhu, GCS, dan kesadaran ralan; kesadaran ranap terisi nilai bawaan tabel.
    assert_eq!(count("Tanda vital"), 4);
    let mut priorities = items
        .iter()
        .filter(|i| i.group == "Diagnosa")
        .map(|i| i.priority)
        .collect::<Vec<_>>();
    priorities.sort();
    assert_eq!(priorities, [1, 12]);
    let impression = items
        .iter()
        .find(|i| i.group == "Kesan klinis" && i.status == "Ralan")
        .unwrap();
    assert_eq!(impression.complaint, "batuk\n\t\"kering\"");
    assert_eq!(impression.examination, "baik");

    // Kesadaran disimpan lebih dulu; GCS pada jam yang sama tidak boleh ikut dianggap terkirim.
    let consciousness = items
        .iter()
        .find(|i| i.code == "kesadaran" && i.status == "Ralan")
        .unwrap();
    assert_eq!(consciousness.table, "satu_sehat_observationttvkesadaran");
    save(&config, consciousness, "id-kesadaran").unwrap();
    let after = read(&config, &visits).unwrap();
    let id_of = |code: &str| {
        let found = after.iter().find(|i| i.code == code && i.status == "Ralan");
        &found.unwrap().id
    };
    assert_eq!(id_of("kesadaran"), "id-kesadaran");
    assert_eq!(id_of("gcs"), "");

    for (n, item) in after.iter().filter(|i| i.id.is_empty()).enumerate() {
        save(&config, item, &format!("id-{n}"))
            .unwrap_or_else(|e| panic!("simpan {} gagal: {e:#}", item.table));
    }
    let saved = read(&config, &visits).unwrap();
    assert_eq!(saved.len(), items.len());
    assert!(saved.iter().all(|i| !i.id.is_empty()));
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn rejected_resource_does_not_stop_or_repeat_the_round() {
    let config = test_config();
    let no = "UJI/CORE/2";
    seed(
        &config,
        &format!(
            "INSERT INTO reg_periksa (no_rawat,tgl_registrasi,jam_reg,no_rkm_medis,status_lanjut) \
             VALUES ('{no}','2026-11-29','08:00:00','CORE02','Ralan'); \
             INSERT IGNORE INTO penyakit (kd_penyakit,nm_penyakit) VALUES ('Z99.8','Diagnosa Uji'),('Z99.9','Diagnosa Dua'); \
             INSERT INTO diagnosa_pasien (no_rawat,kd_penyakit,status,prioritas) VALUES ('{no}','Z99.8','Ralan',1),('{no}','Z99.9','Ralan',2)"
        ),
    );
    let (base, log) = serve(|method, _, body| match method {
        "POST" if body.contains("Z99.8") => answer(400, json!({})),
        "POST" => answer(201, json!({"id":"cond-2"})),
        _ => answer(200, json!({"entry":[{"resource":{"id":"ihs"}}]})),
    });
    let mut api = Api::for_test(&base);
    let folder = tempfile::tempdir().unwrap();
    let visits = [visit(no)];
    for _ in 0..2 {
        run(&config, &mut api, &visits, "100000", folder.path()).unwrap();
    }
    let ids = read(&config, &visits)
        .unwrap()
        .into_iter()
        .map(|i| (i.code, i.id))
        .collect::<HashMap<_, _>>();
    assert_eq!(ids["Z99.8"], "");
    assert_eq!(ids["Z99.9"], "cond-2");
    assert_eq!(posts(&log), 2);
}

/// Tabel Khanza yang belum menyimpan apa pun.
struct Empty;

impl IdStore for Empty {
    fn existing(&self) -> Result<String> {
        Ok(String::new())
    }
    fn save(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

#[test]
fn net_history_keeps_rejections_and_holds() {
    let net = Path::new(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/src/migrate/contoh-net/riwayat-klinis.jsonl"
    ));
    let folder = tempfile::tempdir().unwrap();
    std::fs::copy(net, folder.path().join("riwayat-klinis.jsonl")).unwrap();
    let item = |group, table, code: &str, value: &str, date: &str, time: &str, nik: &str| Item {
        group,
        label: group,
        resource: "Condition",
        table,
        id_col: "id",
        no: "UJI/ENC/1".into(),
        status: "Ralan".into(),
        code: code.into(),
        date: date.into(),
        time: time.into(),
        value: value.into(),
        staff_nik: nik.into(),
        staff_name: String::new(),
        complaint: String::new(),
        examination: String::new(),
        id: String::new(),
        priority: 1,
    };
    let diagnosis = item(
        "Diagnosa",
        "satu_sehat_condition",
        "A09",
        "Diare",
        "",
        "",
        "",
    );
    let awareness = item(
        "Tanda vital",
        "satu_sehat_observationttvkesadaran",
        "kesadaran",
        "Compos Mentis",
        "2026-11-29",
        "08:30:00",
        "3300000000000002",
    );
    let patient = visit("UJI/ENC/1");
    // Sidik data kedua jenis sama dengan hitungan .NET.
    let history = delivery::read_history(net).unwrap();
    for data in [&diagnosis, &awareness] {
        let content = fingerprint_content(data, &patient, "100000");
        assert_eq!(
            history[&journal_key(data)].fingerprint,
            delivery::fingerprint(&content)
        );
    }
    let mut sender = Sender::open(folder.path()).unwrap();
    let mut api = Api::for_test("http://127.0.0.1:9");
    for (data, expected) in [
        (&diagnosis, Delivery::Skipped),
        (&awareness, Delivery::Held),
    ] {
        let content = fingerprint_content(data, &patient, "100000");
        let key = journal_key(data);
        let entry = delivery::Item {
            key: &key,
            no_rawat: &data.no,
            label: data.label,
            resource: data.resource,
            content: &content,
        };
        let result = sender
            .deliver(&mut api, &entry, &Empty, |_| {
                panic!("tidak boleh sampai disiapkan")
            })
            .unwrap();
        assert_eq!(result, expected, "{key}");
    }
}
