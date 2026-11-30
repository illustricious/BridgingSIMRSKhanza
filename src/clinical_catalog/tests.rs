//! Harapan di sini disamakan dengan tes katalog versi .NET.
use super::*;
use crate::{
    database::tests::{seed, test_config},
    fake_server::{Reply, answer, posts, serve},
};

fn spec(specs: &[Spec], label: &str) -> usize {
    specs.iter().position(|s| s.label == label).unwrap()
}

fn allergies() -> Vec<HashMap<String, String>> {
    vec![
        [
            ("keyword", "udang"),
            ("@alergi_category", "food"),
            ("@alergi_coding_system", "http://snomed.info/sct"),
            ("@alergi_coding_code", "300913006"),
            ("@alergi_coding_display", "Shellfish allergy"),
            ("@alergi_text", "Alergi udang"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect(),
    ]
}

/// Nama kolom yang dipakai penanda pada template.
fn placeholders(node: &Value, out: &mut Vec<String>) {
    match node {
        Value::Object(map) => map.values().for_each(|v| placeholders(v, out)),
        Value::Array(list) => list.iter().for_each(|v| placeholders(v, out)),
        Value::String(text) => {
            for part in text.split("{{").skip(1) {
                let marker = part.split("}}").next().unwrap();
                if let Some(names) = marker.strip_prefix("waktu:") {
                    out.extend(names.split(':').map(str::to_owned));
                } else {
                    let name = marker.strip_prefix("teks:").unwrap_or(marker);
                    out.push(name.trim_start_matches('#').to_owned());
                }
            }
        }
        _ => {}
    }
}

/// Baris contoh berisi semua kolom yang dipakai definisi, kuncinya huruf kecil seperti dari database.
fn row(spec: &Spec, overrides: &[(&str, &str)]) -> HashMap<String, String> {
    let mut names = Vec::new();
    placeholders(&spec.template, &mut names);
    names.extend(spec.required.clone());
    names.extend(
        spec.keys
            .iter()
            .map(|k| k[1].clone())
            .filter(|k| !k.starts_with('\'')),
    );
    names.extend([spec.wait_column.clone(), spec.wait_unless_empty.clone()]);
    let mut row = HashMap::new();
    for name in names {
        let name = name.to_ascii_lowercase();
        // Nilai berawalan "@" dihitung program, bukan kolom database.
        let computed_value = name.starts_with('@');
        if computed_value
            || name.is_empty()
            || ["org", "patient", "practitioner"].contains(&name.as_str())
        {
            continue;
        }
        let value = match name.as_str() {
            "tanggal" => "2026-11-26 10:00:00".to_owned(),
            n if n.starts_with("tgl_") => "2026-11-26".to_owned(),
            n if n == "jam" || n.starts_with("jam_") => "10:00:00".to_owned(),
            "jml" => "10".to_owned(),
            "nilai" => "13,5".to_owned(),
            "aturan" | "aturan_pakai" => "3x1".to_owned(),
            n => format!("{n}-1"),
        };
        row.insert(name, value);
    }
    row.insert("alergi".into(), "Udang".into());
    row.insert("status".into(), "1".into());
    row.insert(spec.existing.to_ascii_lowercase(), String::new());
    for (key, value) in overrides {
        row.insert((*key).to_owned(), (*value).to_owned());
    }
    row
}

/// None bila baris itu bukan data atau harus menunggu.
fn payload(spec: &Spec, overrides: &[(&str, &str)]) -> Option<Value> {
    let mut data = row(spec, overrides);
    (computed(spec, &mut data, &allergies()) && can_send(spec, &data))
        .then(|| template_value(&spec.template, "", &data, "ORG1", "P-1", "N-1"))
        .flatten()
}

#[test]
fn every_resource_builds_a_complete_payload() {
    for spec in load_specs().unwrap() {
        let body =
            payload(&spec, &[]).unwrap_or_else(|| panic!("{} harus siap dikirim", spec.name));
        let json = body.to_string();
        for broken in ["{{", "\"\"", "[]", "{}"] {
            assert!(
                !json.contains(broken),
                "{} memuat {broken}: {json}",
                spec.name
            );
        }
        assert!(body["resourceType"].is_string());
        if spec.template.to_string().contains("{{patient}}") {
            assert!(json.contains("Patient/P-1"), "{}", spec.name);
        }
        // Setiap penanda waktu menghasilkan nilai.
        let mut markers = Vec::new();
        placeholders(&spec.template, &mut markers);
        if spec.template.to_string().contains("{{waktu:") {
            assert!(
                json.contains("2026-11-26T"),
                "{}: waktu hilang {json}",
                spec.name
            );
        }
    }
}

#[test]
fn signa_reads_only_clear_rules() {
    for (text, frequency, dose) in [
        ("3x1", "3", "1"),
        ("3 x 1 sesudah makan", "3", "1"),
        ("2x1, pagi dan sore", "2", "1"),
        ("1x1/2", "1", "0.5"),
        ("3 X 1 1/2 sendok", "3", "1.5"),
        ("2×0,5", "2", "0.5"),
        ("tiap 8 jam: 3x1", "3", "1"),
        ("sesuai anjuran", "", ""),
        ("3x500mg", "", ""),
        ("3 x 500 mg", "", ""),
        ("3 x sehari", "", ""),
        ("1x1-2", "", ""),
        ("1-0-1", "", ""),
        ("", "", ""),
        ("40x1", "", ""),
        ("100x1", "", ""),
        ("2x5 ml", "", ""),
        ("3x0", "", ""),
    ] {
        assert_eq!(signa(text), (frequency.into(), dose.into()), "{text:?}");
    }
}

#[test]
fn prescription_numbers_are_integers_and_unclear_rules_stay_text() {
    let specs = load_specs().unwrap();
    let prescription = &specs[spec(&specs, "Resep obat")];
    let body = payload(prescription, &[]).unwrap();
    let dosage = &body["dosageInstruction"][0];
    assert_eq!(dosage["timing"]["repeat"]["frequency"].to_string(), "3");
    assert_eq!(
        dosage["doseAndRate"][0]["doseQuantity"]["value"].to_string(),
        "1"
    );
    assert_eq!(
        body["dispenseRequest"]["quantity"]["value"].to_string(),
        "10"
    );
    let body = payload(prescription, &[("aturan_pakai", "bila nyeri")]).unwrap();
    let dosage = &body["dosageInstruction"][0];
    assert!(dosage.get("timing").is_none() && dosage.get("doseAndRate").is_none());
    assert_eq!(dosage["patientInstruction"], "bila nyeri");
}

#[test]
fn denied_or_unmapped_allergies_are_not_sent() {
    let specs = load_specs().unwrap();
    let allergy = &specs[spec(&specs, "Alergi")];
    for none in [
        "-",
        ".",
        "Tidak ada",
        "tidak ada alergi udang",
        "Disangkal",
        "alergi udang disangkal",
        "TDK ADA",
        "tak ada",
        "No",
        "riwayat alergi tidak  ada",
    ] {
        assert!(payload(allergy, &[("alergi", none)]).is_none(), "{none:?}");
    }
    assert!(!no_allergy("Novalgin"));
    assert!(payload(allergy, &[("alergi", "Amoxicillin")]).is_none());
    let mut without_file = row(allergy, &[]);
    assert!(computed(allergy, &mut without_file, &[]));
    assert!(!can_send(allergy, &without_file));
    let body = payload(allergy, &[]).unwrap();
    assert_eq!(body["code"]["coding"][0]["code"], "300913006");
}

#[test]
fn radiology_report_waits_for_its_specimen() {
    let specs = load_specs().unwrap();
    let reading = &specs[spec(&specs, "Bacaan radiologi")];
    let unsampled = payload(reading, &[("id_specimen", ""), ("sampel_code", "")]).unwrap();
    assert!(unsampled.get("specimen").is_none());
    assert!(payload(reading, &[("id_specimen", ""), ("sampel_code", "123")]).is_none());
    let text = payload(reading, &[("hasil", "Baris 1\r\nBaris 2")]).unwrap();
    assert_eq!(text["valueString"], "Baris 1<br>Baris 2");
}

#[test]
fn immunization_dose_number_needs_exactly_one_number() {
    for (rule, expected) in [("dosis 2", "2"), ("3x1", ""), ("booster", ""), ("0", "")] {
        let specs = load_specs().unwrap();
        let mut data = HashMap::from([("aturan".to_owned(), rule.to_owned())]);
        computed(&specs[spec(&specs, "Resep obat")], &mut data, &[]);
        assert_eq!(data["@dosis_ke"], expected, "{rule}");
    }
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn every_resource_query_and_id_table_work() {
    let config = test_config();
    let specs = load_specs().unwrap();
    let visits = [visit("UJI/KATALOG/0")];
    for (index, spec) in specs.iter().enumerate() {
        assert!(table_exists(&config, spec).unwrap(), "{}", spec.table);
        fetch_items(&config, &specs, index, &visits)
            .unwrap_or_else(|e| panic!("{}: {e:#}", spec.name));
        // Nilai kunci dibedakan per definisi karena beberapa definisi berbagi tabel.
        let keys = spec
            .keys
            .iter()
            .map(|pair| {
                let column = pair[1].to_ascii_lowercase();
                let value = match column.as_str() {
                    "no_rawat" => format!("UJI/KATALOG/{index}"),
                    "status" => "Ralan".into(),
                    "tanggal" => format!("2026-11-29 10:{index:02}:00"),
                    c if c.starts_with("tgl") => "2026-11-29".into(),
                    c if c.starts_with("jam") => format!("10:{index:02}:00"),
                    _ => (index + 1).to_string(),
                };
                (column, value)
            })
            .collect::<HashMap<_, _>>();
        seed(&config, "SELECT 1");
        save_id(&config, spec, &keys, "id-uji")
            .unwrap_or_else(|e| panic!("simpan {}: {e:#}", spec.name));
        assert_eq!(
            lookup_existing(&config, spec, &keys).unwrap(),
            "id-uji",
            "{}",
            spec.name
        );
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
fn database_row_becomes_payload() {
    let config = test_config();
    let no = "UJI/DIET/1";
    // Teks panjang berhuruf non-ASCII harus terbaca utuh.
    let instruction = "é".repeat(80);
    seed(
        &config,
        &format!(
            "INSERT INTO pasien (no_rkm_medis,nm_pasien,no_ktp) VALUES ('DIET01','{instruction}','3300000000000001'); \
             INSERT IGNORE INTO pegawai (nik,nama,no_ktp) VALUES ('D-DIET','Ahli Gizi','3300000000000002'); \
             INSERT INTO reg_periksa (no_rawat,tgl_registrasi,jam_reg,no_rkm_medis) VALUES ('{no}','2026-11-29','08:00:00','DIET01'); \
             INSERT INTO catatan_adime_gizi (no_rawat,tanggal,instruksi,nip) VALUES ('{no}','2026-11-29 10:15:00','{instruction}','D-DIET')"
        ),
    );
    let specs = load_specs().unwrap();
    let index = spec(&specs, "Diet dan gizi");
    let items = fetch_items(&config, &specs, index, &[visit(no)]).unwrap();
    assert_eq!(items.len(), 1);
    let mut data = items[0].data.clone();
    assert!(computed(&specs[index], &mut data, &[]) && can_send(&specs[index], &data));
    let body = template_value(&specs[index].template, "", &data, "ORG1", "P-1", "N-1").unwrap();
    // 10:15 WIB.
    assert_eq!(body["date"], "2026-11-29T03:15:00+00:00");
    save_id(&config, &specs[index], &data, "id-diet").unwrap();
    assert!(
        fetch_items(&config, &specs, index, &[visit(no)])
            .unwrap()
            .is_empty()
    );
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn lost_catalog_send_is_not_repeated() {
    let config = test_config();
    let no = "UJI/DIET/2";
    seed(
        &config,
        &format!(
            "INSERT INTO pasien (no_rkm_medis,nm_pasien,no_ktp) VALUES ('DIET02','Pasien Uji','3300000000000001'); \
             INSERT IGNORE INTO pegawai (nik,nama,no_ktp) VALUES ('D-DIET','Ahli Gizi','3300000000000002'); \
             INSERT INTO reg_periksa (no_rawat,tgl_registrasi,jam_reg,no_rkm_medis) VALUES ('{no}','2026-11-29','08:00:00','DIET02'); \
             INSERT INTO satu_sehat_encounter (no_rawat,id_encounter) VALUES ('{no}','enc'); \
             INSERT INTO catatan_adime_gizi (no_rawat,tanggal,instruksi,nip) VALUES ('{no}','2026-11-29 10:15:00','diet lunak','D-DIET')"
        ),
    );
    let (base, log) = serve(|method, _, _| match method {
        "POST" => Reply::Lost,
        _ => answer(
            200,
            serde_json::json!({"entry":[{"resource":{"id":"ihs"}}]}),
        ),
    });
    let mut api = Api::for_test(&base);
    let folder = tempfile::tempdir().unwrap();
    let visits = [Visit {
        id_encounter: "enc".into(),
        ..visit(no)
    }];
    for _ in 0..2 {
        run_stage(&config, &mut api, &visits, "100000", folder.path(), 1).unwrap();
    }
    assert_eq!(posts(&log), 1);
    let history = fs::read_to_string(folder.path().join("riwayat-klinis.jsonl")).unwrap();
    assert!(history.contains("HASIL_TIDAK_PASTI"), "{history}");
}
