use super::*;
use crate::delivery;

fn line(key: &str, status: &str, time: &str) -> String {
    format!("{{\"Key\":\"{key}\",\"Status\":\"{status}\",\"Time\":\"{time}\"}}\n")
}

fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

struct Folders {
    net: tempfile::TempDir,
    rust: tempfile::TempDir,
}

impl Folders {
    fn new() -> Self {
        Self {
            net: tempfile::tempdir().unwrap(),
            rust: tempfile::tempdir().unwrap(),
        }
    }
    fn migrate(&self) -> Result<String> {
        run(self.net.path(), self.rust.path())
    }
}

#[test]
fn copies_history_markers_and_settings() {
    let folders = Folders::new();
    let history = line(
        "a",
        "HASIL_TIDAK_PASTI",
        "2026-11-28T05:00:00.1234567+00:00",
    );
    for (name, content) in [
        ("riwayat-klinis.jsonl", history.as_str()),
        ("antrean-terkirim.txt", "add:1\nfarmasi:2\n"),
        ("alergi-satusehat.json", "{}"),
        ("pengaturan.dat", "rahasia"),
    ] {
        fs::write(folders.net.path().join(name), content).unwrap();
    }
    let report = folders.migrate().unwrap();
    assert!(
        report.contains("riwayat-klinis.jsonl: 1 catatan"),
        "{report}"
    );
    let target = |name: &str| folders.rust.path().join(name);
    assert_eq!(text(&target("riwayat-klinis.jsonl")), history);
    assert_eq!(text(&target("antrean-terkirim.txt")), "add:1\nfarmasi:2\n");
    assert_eq!(text(&target("alergi-satusehat.json")), "{}");
    // Pengaturan .NET tidak ikut.
    assert!(!target("pengaturan.dat").exists());
}

#[test]
fn merges_by_time_and_can_be_repeated() {
    let folders = Folders::new();
    let net = folders.net.path().join("riwayat-klinis.jsonl");
    let rust = folders.rust.path().join("riwayat-klinis.jsonl");
    // Rust mencoba "a" sebelum .NET mengirimnya; waktunya yang menentukan.
    let early = line("a", "GAGAL_KONEKSI", "2026-11-28T01:00:00+00:00");
    let later = line("a", "TERKIRIM", "2026-11-28T09:00:00.5+00:00");
    let own = line("b", "DITOLAK", "2026-11-28T03:00:00+00:00");
    fs::write(&net, &later).unwrap();
    fs::write(&rust, format!("{early}{own}{{\"Key\":\"potong")).unwrap();
    folders.migrate().unwrap();
    let merged = text(&rust);
    assert_eq!(merged, format!("{early}{own}{later}"));
    let latest = delivery::read_history(&rust).unwrap();
    assert_eq!(latest["a"].status, "TERKIRIM");
    folders.migrate().unwrap();
    assert_eq!(text(&rust), merged);
    // .NET sempat jalan lagi: catatan barunya ikut.
    let newest = line("c", "MULAI", "2026-11-29T01:00:00+00:00");
    fs::write(&net, format!("{later}{newest}")).unwrap();
    folders.migrate().unwrap();
    assert_eq!(text(&rust), format!("{merged}{newest}"));
    // Isi sebelum pemindahan pertama tetap tersimpan.
    let backup = folders
        .rust
        .path()
        .join("riwayat-klinis.jsonl.sebelum-pindah");
    assert!(text(&backup).starts_with(&early));
}

#[test]
fn existing_settings_are_kept_and_markers_are_combined() {
    let folders = Folders::new();
    for (folder, kamus, sent) in [
        (&folders.net, "lama", "add:1\n"),
        (&folders.rust, "baru", "add:2\nadd:1\n"),
    ] {
        fs::write(folder.path().join("kamus-mapping-radiologi.tsv"), kamus).unwrap();
        fs::write(folder.path().join(SENT), sent).unwrap();
    }
    folders.migrate().unwrap();
    let target = |name: &str| text(&folders.rust.path().join(name));
    assert_eq!(target("kamus-mapping-radiologi.tsv"), "baru");
    assert_eq!(target(SENT), "add:2\nadd:1\n");
}

#[test]
fn refuses_running_net_service_and_wrong_folders() {
    let folders = Folders::new();
    assert!(folders.migrate().is_err(), "folder tanpa riwayat");
    assert!(run(&folders.net.path().join("tidak-ada"), folders.rust.path()).is_err());
    assert!(run(folders.rust.path(), folders.rust.path()).is_err());
    fs::write(folders.net.path().join(SENT), "add:1\n").unwrap();
    let held = fs::File::create(folders.net.path().join(NET_LOCK)).unwrap();
    held.try_lock().unwrap();
    assert!(folders.migrate().is_err());
    assert!(!folders.rust.path().join(SENT).exists());
    drop(held);
    folders.migrate().unwrap();
}
