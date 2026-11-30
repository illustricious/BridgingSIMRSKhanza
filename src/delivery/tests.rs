use super::*;
use crate::fake_server::{Log, Reply, answer, posts, serve};
use serde_json::json;
use std::{
    cell::{Cell, RefCell},
    net::TcpListener,
};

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

/// Server yang menjawab POST berurutan; jawaban terakhir dipakai seterusnya.
fn fhir(statuses: &'static [u16]) -> (Api, Log) {
    let mut call = 0;
    let (base, log) = serve(move |_, _, _| {
        let status = statuses[call.min(statuses.len() - 1)];
        call += 1;
        match status {
            0 => Reply::Lost,
            201 => answer(201, json!({"id":"id-1"})),
            _ => answer(status, json!({"issue":[{"code":"value"}]})),
        }
    });
    (Api::for_test(&base), log)
}

fn deliver(
    sender: &mut Sender,
    api: &mut Api,
    table: &Table,
    key: &str,
    content: &str,
) -> Result<Delivery> {
    let item = Item {
        key,
        no_rawat: "UJI/1",
        label: "Diagnosa",
        resource: "Condition",
        content,
    };
    sender.deliver(api, &item, table, |_| Ok(Prepared::Ready(json!({}))))
}

/// Satu putaran baru (riwayat dibaca ulang dari disk) berisi satu data.
fn round(folder: &Path, api: &mut Api, table: &Table, content: &str) -> Result<Delivery> {
    deliver(&mut Sender::open(folder)?, api, table, "k|1", content)
}

fn history(folder: &Path) -> Vec<Record> {
    fs::read_to_string(folder.join("riwayat-klinis.jsonl"))
        .unwrap()
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect()
}

fn statuses(folder: &Path) -> Vec<String> {
    history(folder).into_iter().map(|r| r.status).collect()
}

#[test]
fn success_is_saved_and_recorded() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[201]);
    let table = Table::default();
    let result = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(result, Delivery::Sent("id-1".into()));
    assert_eq!(*table.saved.borrow(), "id-1");
    assert_eq!(statuses(folder.path()), ["MULAI", "TERKIRIM"]);
    // ID yang sudah ada di Khanza tidak dikirim lagi.
    let result = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(result, Delivery::Existing("id-1".into()));
    assert_eq!(posts(&log), 1);
}

#[test]
fn rejected_data_is_not_repeated_until_it_changes() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[400, 201]);
    let table = Table::default();
    let first = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(first, Delivery::Rejected);
    let second = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(second, Delivery::Skipped);
    assert_eq!(posts(&log), 1);
    let changed = round(folder.path(), &mut api, &table, "b").unwrap();
    assert_eq!(changed, Delivery::Sent("id-1".into()));
}

#[test]
fn unknown_results_hold_the_data() {
    // Sambungan putus, gerbang galat, dan jawaban sukses tanpa ID.
    for outcome in [&[0][..], &[502], &[504], &[200]] {
        let folder = tempfile::tempdir().unwrap();
        let (mut api, log) = fhir(outcome);
        let table = Table::default();
        let first = round(folder.path(), &mut api, &table, "a").unwrap();
        assert_eq!(first, Delivery::Held, "{outcome:?}");
        // Tetap ditahan walau datanya berubah.
        let second = round(folder.path(), &mut api, &table, "b").unwrap();
        assert_eq!(second, Delivery::Held);
        assert_eq!(posts(&log), 1);
    }
}

#[test]
fn interrupted_send_is_held_and_cut_line_does_not_eat_records() {
    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("riwayat-klinis.jsonl");
    fs::write(
        &path,
        "{\"Key\":\"k|1\",\"Status\":\"MULAI\"}\n{\"Key\":\"k|",
    )
    .unwrap();
    let (mut api, log) = fhir(&[201]);
    let table = Table::default();
    let mut sender = Sender::open(folder.path()).unwrap();
    let held = deliver(&mut sender, &mut api, &table, "k|1", "a").unwrap();
    assert_eq!(held, Delivery::Held);
    deliver(&mut sender, &mut api, &table, "k|2", "a").unwrap();
    assert_eq!(posts(&log), 1);
    let reopened = Journal::open(&path).unwrap();
    assert_eq!(reopened.last("k|1").unwrap().status, "MULAI");
    assert_eq!(reopened.last("k|2").unwrap().status, "TERKIRIM");
}

#[test]
fn unsaved_id_is_saved_later_without_posting_again() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[201]);
    let table = Table::default();
    table.broken.set(true);
    // Putaran berhenti, dua kali berturut-turut.
    for _ in 0..2 {
        assert!(round(folder.path(), &mut api, &table, "a").is_err());
        let last = history(folder.path()).pop().unwrap();
        assert_eq!(last.status, "TERKIRIM_GAGAL_SIMPAN");
        assert_eq!(last.fhir_id, "id-1");
    }
    table.broken.set(false);
    let result = round(folder.path(), &mut api, &table, "berubah").unwrap();
    assert_eq!(result, Delivery::Sent("id-1".into()));
    assert_eq!(*table.saved.borrow(), "id-1");
    assert_eq!(posts(&log), 1);
}

#[test]
fn unreachable_server_is_retried_next_round() {
    let folder = tempfile::tempdir().unwrap();
    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        format!("http://{}", listener.local_addr().unwrap())
    };
    let table = Table::default();
    let result = round(folder.path(), &mut Api::for_test(&closed), &table, "a").unwrap();
    assert_eq!(result, Delivery::Failed);
    assert_eq!(statuses(folder.path()), ["MULAI", "GAGAL_KONEKSI"]);
    let (mut api, _) = fhir(&[201]);
    let result = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(result, Delivery::Sent("id-1".into()));
}

#[test]
fn failure_before_post_does_not_hold_the_data() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[201]);
    let table = Table::default();
    let item = Item {
        key: "k|1",
        no_rawat: "UJI/1",
        label: "Diagnosa",
        resource: "Condition",
        content: "a",
    };
    let result = Sender::open(folder.path())
        .unwrap()
        .deliver(&mut api, &item, &table, |_| {
            Err(ApiError::Http(500, "Pencarian gagal".into()).into())
        })
        .unwrap();
    assert_eq!(result, Delivery::Failed);
    assert_eq!(statuses(folder.path()), ["LAYANAN_GAGAL"]);
    assert_eq!(posts(&log), 0);
    let result = round(folder.path(), &mut api, &table, "a").unwrap();
    assert_eq!(result, Delivery::Sent("id-1".into()));
}

#[test]
fn rate_limit_is_waited_then_sent() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[429, 429, 201]);
    let result = round(folder.path(), &mut api, &Table::default(), "a").unwrap();
    assert_eq!(result, Delivery::Sent("id-1".into()));
    assert_eq!(posts(&log), 3);
}

#[test]
fn endless_rate_limit_stops_the_round_without_holding() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[429]);
    assert!(round(folder.path(), &mut api, &Table::default(), "a").is_err());
    // Satu kiriman dan enam penantian.
    assert_eq!(posts(&log), 7);
    assert_eq!(statuses(folder.path()), ["MULAI", "LAYANAN_GAGAL"]);
}

#[test]
fn server_errors_stop_only_after_five_in_a_row() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[500, 500, 500, 500, 400, 500, 500, 500, 500, 500]);
    let mut sender = Sender::open(folder.path()).unwrap();
    for n in 0..9 {
        let key = format!("k|{n}");
        deliver(&mut sender, &mut api, &Table::default(), &key, "a").unwrap();
    }
    assert!(deliver(&mut sender, &mut api, &Table::default(), "k|9", "a").is_err());
    assert_eq!(posts(&log), 10);
}

#[test]
fn refused_credentials_stop_immediately() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, _) = fhir(&[403]);
    assert!(round(folder.path(), &mut api, &Table::default(), "a").is_err());
    assert_eq!(statuses(folder.path()), ["MULAI", "AUTENTIKASI_GAGAL"]);
}

#[test]
fn stop_request_before_post_sends_and_records_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let (mut api, log) = fhir(&[201]);
    crate::TEST_STOP.set(true);
    let result = round(folder.path(), &mut api, &Table::default(), "a");
    crate::TEST_STOP.set(false);
    assert_eq!(result.unwrap(), Delivery::Waiting);
    assert_eq!(posts(&log), 0);
    assert!(statuses(folder.path()).is_empty());
}
