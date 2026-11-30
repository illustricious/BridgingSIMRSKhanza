use super::*;
use crate::{
    delivery::{Delivery, IdStore, Item, Prepared, Sender},
    fake_server::{Log, Reply, answer, posts, serve},
    satusehat::Api,
};
use anyhow::bail;
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    fs,
};

const KEY: &str = "satu_sehat_condition|2026/11/29/000001|A09|Ralan";

/// Tabel Khanza tiruan untuk satu data.
#[derive(Default)]
struct Table {
    saved: RefCell<String>,
    broken: Cell<bool>,
}

impl IdStore for Table {
    fn existing(&self) -> Result<String> {
        Ok(self.saved.borrow().clone())
    }
    fn save(&self, id: &str) -> Result<()> {
        if self.broken.get() {
            bail!("INSERT ditolak");
        }
        *self.saved.borrow_mut() = id.into();
        Ok(())
    }
}

/// Server yang memutus sambungan pada POST pertama, lalu menerima.
fn fhir() -> (Api, Log) {
    let mut first = true;
    let (base, log) = serve(move |_, _, _| {
        if std::mem::take(&mut first) {
            Reply::Lost
        } else {
            answer(201, json!({"id":"id-baru-1"}))
        }
    });
    (Api::for_test(&base), log)
}

/// Satu putaran berisi satu data.
fn round(folder: &Path, api: &mut Api, table: &Table) -> Result<Delivery> {
    let item = Item {
        key: KEY,
        no_rawat: "2026/11/29/000001",
        label: "Diagnosa",
        resource: "Condition",
        content: "a",
    };
    Sender::open(folder)?.deliver(api, &item, table, |_| Ok(Prepared::Ready(json!({}))))
}

#[test]
fn released_data_is_sent_again() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir();
    let table = Table::default();
    assert_eq!(
        round(folder.path(), &mut api, &table).unwrap(),
        Delivery::Held
    );
    let listed = list(folder.path()).unwrap();
    assert!(listed.contains("Data ditahan: 1"), "{listed}");
    assert!(listed.contains(&format!("tahan lepas '{KEY}'")), "{listed}");
    release(folder.path(), KEY).unwrap();
    assert!(list(folder.path()).unwrap().contains("Data ditahan: 0"));
    assert_eq!(
        round(folder.path(), &mut api, &table).unwrap(),
        Delivery::Sent("id-baru-1".into())
    );
    assert_eq!(posts(&log), 2);
}

#[test]
fn filled_id_is_saved_without_posting_and_can_be_corrected_until_saved() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir();
    let table = Table::default();
    round(folder.path(), &mut api, &table).unwrap();
    fill(folder.path(), KEY, "salah-1").unwrap();
    // Penyimpanan gagal: ID isian tetap terlihat dan masih bisa diganti.
    table.broken.set(true);
    assert!(round(folder.path(), &mut api, &table).is_err());
    let listed = list(folder.path()).unwrap();
    assert!(listed.contains("ID salah-1 menunggu disimpan"), "{listed}");
    fill(folder.path(), KEY, "benar-2").unwrap();
    table.broken.set(false);
    assert_eq!(
        round(folder.path(), &mut api, &table).unwrap(),
        Delivery::Sent("benar-2".into())
    );
    assert_eq!(*table.saved.borrow(), "benar-2");
    assert_eq!(posts(&log), 1);
    assert!(list(folder.path()).unwrap().contains("Data ditahan: 0"));
}

#[test]
fn only_held_data_can_be_changed() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join(CLINICAL_HISTORY);
    assert!(release(folder.path(), KEY).is_err());
    assert!(!path.exists(), "kunci salah tidak boleh membuat berkas");
    // TERKIRIM_GAGAL_SIMPAN dari SATUSEHAT disimpan sendiri oleh putaran berikutnya.
    let history = [
        ("a", "TERKIRIM"),
        ("b", "DITOLAK"),
        ("c", "TERKIRIM_GAGAL_SIMPAN"),
        ("d", "GAGAL_KONEKSI"),
        ("e", "MULAI"),
    ]
    .map(|(key, status)| {
        format!("{{\"Key\":\"{key}\",\"Status\":\"{status}\",\"FhirId\":\"x-1\"}}\n")
    })
    .concat();
    fs::write(&path, &history).unwrap();
    for key in ["a", "b", "c", "d", "tidak-ada"] {
        assert!(release(folder.path(), key).is_err(), "{key}");
        assert!(fill(folder.path(), key, "id-1").is_err(), "{key}");
    }
    let too_long = "1".repeat(41);
    for id in ["", "ID_SATUSEHAT", "abc", "id 1", "1'--", &too_long] {
        assert!(fill(folder.path(), "e", id).is_err(), "{id:?}");
    }
    assert_eq!(fs::read_to_string(&path).unwrap(), history);
    assert!(list(folder.path()).unwrap().contains("Data ditahan: 1"));
}

#[test]
fn held_radiology_study_can_be_released() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("riwayat-radiologi.jsonl");
    let row = |acsn: &str, status: &str| {
        json!({"Attempt":"1","Time":"2026-11-29T05:00:00Z","Acsn":acsn,"StudyId":"aa",
               "Status":status,"HttpStatus":null,"FhirId":""})
        .to_string()
    };
    // Baris terakhir terpotong, seperti sesudah program mati mendadak.
    let history = format!(
        "{}\n{}\n{{\"Acs",
        row("A1", "HASIL_TIDAK_PASTI"),
        row("A2", "DIUNGGAH_SATUSEHAT")
    );
    fs::write(&path, history).unwrap();
    let listed = list(folder.path()).unwrap();
    assert!(listed.contains("Data ditahan: 1"), "{listed}");
    assert!(listed.contains("tahan lepas 'radiologi|A1'"), "{listed}");
    assert!(release(folder.path(), "radiologi|A2").is_err());
    assert!(fill(folder.path(), "radiologi|A1", "id-1").is_err());
    release(folder.path(), "radiologi|A1").unwrap();
    assert!(list(folder.path()).unwrap().contains("Data ditahan: 0"));
}
