//! Tes bertanda `ignore` memerlukan MariaDB uji; jalankan lewat `uji-database.ps1`.
use super::*;
use std::{sync::mpsc, thread, time::Duration};

/// Tes ini mengubah data, jadi hanya mau tersambung ke database uji lokal.
pub(crate) fn test_config() -> Config {
    let path = std::env::var_os("SIMRS_TEST_XML").expect("jalankan lewat uji-database.ps1");
    let config = Config::load(path.as_ref()).expect("XML database uji tidak terbaca");
    // 127.0.0.2 tetap loopback, tetapi client memperlakukannya seperti server jauh.
    assert_eq!(config.get("HOST").unwrap(), "127.0.0.2", "bukan server uji");
    assert_eq!(
        config.get("DATABASE").unwrap(),
        "sik_uji",
        "bukan database uji"
    );
    config
}

/// Menyiapkan data buatan. Setiap panggilan memakai sesi baru.
pub(crate) fn seed(config: &Config, sql: &str) {
    execute(
        config,
        &format!("SET FOREIGN_KEY_CHECKS=0; SET SESSION sql_mode=''; {sql}"),
    )
    .expect("gagal menyiapkan data uji");
}

#[test]
fn tls_is_optional_unless_required() {
    let args = |mode, ca: Option<&str>| tls_args(mode, ca.map(OsStr::new));
    for mode in [None, Some(""), Some("mati")] {
        assert_eq!(args(mode, None).unwrap(), ["--skip-ssl"]);
    }
    assert_eq!(
        args(Some("otomatis"), None).unwrap(),
        ["--skip-ssl-verify-server-cert"]
    );
    assert_eq!(
        args(Some("wajib"), Some("")).unwrap(),
        ["--ssl", "--ssl-verify-server-cert"]
    );
    let ca = concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml");
    let required = args(Some("wajib"), Some(ca)).unwrap();
    assert_eq!(required[2], OsString::from(format!("--ssl-ca={ca}")));
    assert!(args(Some("wajib"), Some("tidak-ada.pem")).is_err());
    // Salah ketik tidak boleh diam-diam mematikan kewajiban TLS.
    assert!(args(Some("Wajb"), None).is_err());
}

#[test]
fn errors_are_explained_without_account_details() {
    for (stderr, expected) in [
        (
            "ERROR 2026 (HY000): TLS/SSL error: SSL is required, but the server does not support it",
            "tidak mendukung TLS",
        ),
        (
            "ERROR 2026 (HY000): TLS/SSL error: Server certificate validation failed.",
            "sambungan TLS ditolak",
        ),
        (
            "WARNING: peringatan\nERROR 1045 (28000): Access denied for user 'sik'@'10.0.0.9'",
            "login database ditolak",
        ),
        (
            "ERROR 2002 (HY000): Can't connect to server on '10.0.0.9' (10061)",
            "tidak terjangkau",
        ),
        ("mariadb: unknown option '--x'", "tidak mengenal opsi"),
        ("", "tidak memberi keterangan"),
    ] {
        let message = explain(stderr.as_bytes());
        assert!(message.contains(expected), "{message}");
        assert!(
            !message.contains("sik") && !message.contains("10.0.0.9"),
            "{message}"
        );
    }
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn server_without_tls_works_unless_tls_is_required() {
    let config = test_config();
    assert_eq!(query(&config, "SELECT 1").unwrap().trim(), "1");
    let off = tls_args(Some("mati"), None).unwrap();
    assert_eq!(
        String::from_utf8(
            client_with(&config, "SELECT 1", false, &off)
                .unwrap()
                .stdout
        )
        .unwrap()
        .trim(),
        "1"
    );
    let required = tls_args(Some("wajib"), None).unwrap();
    let error = client_with(&config, "SELECT 1", false, &required).unwrap_err();
    assert!(
        error.to_string().contains("tidak mendukung TLS"),
        "{error:#}"
    );
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn refused_login_is_named_for_queries_and_locks() {
    let path = std::env::var("SIMRS_TEST_XML").unwrap();
    let xml = std::fs::read_to_string(path).unwrap();
    let start = xml.find("<entry key=\"PAS\">").unwrap();
    let end = start + xml[start..].find("</entry>").unwrap() + "</entry>".len();
    // Kata sandi dikosongkan.
    let folder = tempfile::tempdir().unwrap();
    let wrong = folder.path().join("database.xml");
    let changed = format!("{}<entry key=\"PAS\"/>{}", &xml[..start], &xml[end..]);
    std::fs::write(&wrong, changed).unwrap();
    test_config();
    let config = Config::load(&wrong).unwrap();
    let failed_query = query(&config, "SELECT 1").unwrap_err().to_string();
    let Err(failed_lock) = acquire_lock(&config, "uji_login") else {
        panic!("kunci tidak boleh didapat");
    };
    for message in [failed_query, failed_lock.to_string()] {
        assert!(message.contains("login database ditolak"), "{message}");
        assert!(!message.contains("'uji'"), "{message}");
    }
}

#[test]
#[ignore = "perlu MariaDB uji"]
fn named_lock_is_exclusive_and_released() {
    let (done, result) = mpsc::channel();
    // Dijalankan di thread terpisah supaya kemacetan terlihat sebagai kegagalan.
    thread::spawn(move || {
        let config = test_config();
        let first = acquire_lock(&config, "uji_kunci").unwrap();
        let second = acquire_lock(&config, "uji_kunci").unwrap();
        let exclusive = first.is_some() && second.is_none();
        drop(first);
        // Server melepas kunci sesudah menyadari koneksi pemegangnya putus.
        let released = (0..50).any(|_| {
            let free = acquire_lock(&config, "uji_kunci").unwrap().is_some();
            if !free {
                thread::sleep(Duration::from_millis(100));
            }
            free
        });
        done.send((exclusive, released)).unwrap();
    });
    let (exclusive, released) = result
        .recv_timeout(Duration::from_secs(30))
        .expect("acquire_lock macet");
    assert!(exclusive, "kunci kedua harus ditolak");
    assert!(released, "kunci harus lepas setelah pemegangnya dibuang");
}
