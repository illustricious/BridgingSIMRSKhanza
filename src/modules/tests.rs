use super::*;

#[test]
fn all_modules_run_by_default_and_choices_are_preserved() {
    let folder = tempfile::tempdir().unwrap();
    assert_eq!(
        enabled(folder.path()).unwrap(),
        ["satusehat", "antrean", "aplicare"]
    );
    let message = command(folder.path(), &["nyalakan", "antrean"]).unwrap();
    assert!(message.contains("Mobile JKNERM"), "{message}");
    assert_eq!(
        enabled(folder.path()).unwrap(),
        ["satusehat", "antrean", "aplicare"]
    );
    command(folder.path(), &["matikan", "satusehat"]).unwrap();
    command(folder.path(), &["nyalakan", "aplicare"]).unwrap();
    assert_eq!(enabled(folder.path()).unwrap(), ["antrean", "aplicare"]);
    command(folder.path(), &["matikan", "antrean"]).unwrap();
    command(folder.path(), &["matikan", "aplicare"]).unwrap();
    // Semua dimatikan tidak kembali ke bawaan.
    assert!(enabled(folder.path()).unwrap().is_empty());
}

#[test]
fn unknown_names_are_refused() {
    let folder = tempfile::tempdir().unwrap();
    assert!(command(folder.path(), &["nyalakan", "semua"]).is_err());
    assert!(command(folder.path(), &["hapus", "antrean"]).is_err());
    fs::write(folder.path().join(FILE), "antrian\n").unwrap();
    assert!(enabled(folder.path()).is_err());
}
