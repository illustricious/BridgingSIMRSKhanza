//! Sapuan lintas tanggal dengan cursor persisten (berurut no_rawat, halaman 250).
//!
//! Berkas cursor: baris 1 = no_rawat terakhir yang tuntas, baris 2 = jumlah percobaan
//! gagal berturut-turut pada halaman berikutnya. Berkas lama yang hanya berisi cursor
//! tetap terbaca.
use anyhow::{Context, Result};
use std::{fs, path::Path};

pub(crate) const PAGE: usize = 250;
/// Halaman yang gagal sebanyak ini berturut-turut dilewati supaya satu data rusak tidak
/// menghentikan sapuan selamanya. Isinya dicoba lagi pada siklus berikutnya.
const MAX_PAGE_FAILURES: u32 = 3;

/// Hasil memproses satu halaman.
pub(crate) enum Page {
    /// Semua tahap selesai; cursor maju.
    Done,
    /// Ada tahap yang gagal. Cursor tidak maju (kecuali sudah berulang gagal) dan putaran berhenti.
    Failed,
}

fn read_state(path: &Path) -> Result<(String, u32)> {
    let text = match fs::read_to_string(path) {
        Ok(value) => value,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e).context("Cursor sapuan tidak bisa dibaca"),
    };
    let mut lines = text.lines();
    let cursor = lines.next().unwrap_or("").to_owned();
    let failures = lines
        .next()
        .and_then(|n| n.trim().parse().ok())
        .unwrap_or(0);
    Ok((cursor, failures))
}

fn write_state(folder: &Path, file: &str, cursor: &str, failures: u32) -> Result<()> {
    let temp = folder.join(format!("{file}.baru"));
    let text = if failures == 0 {
        cursor.to_owned()
    } else {
        format!("{cursor}\n{failures}")
    };
    fs::write(&temp, text)?;
    fs::rename(temp, folder.join(file))?;
    Ok(())
}

/// `fetch(cursor)` mengembalikan paling banyak [`PAGE`] baris berurut setelah cursor, beserta
/// kunci (no_rawat) baris terakhir. `send` memproses halaman itu. Err dari `fetch`/`send`
/// menghentikan putaran tanpa memajukan dan tanpa menghitung (mis. login gagal, dihentikan).
pub(crate) fn sweep<T>(
    folder: &Path,
    file: &str,
    pages: usize,
    mut fetch: impl FnMut(&str) -> Result<Vec<T>>,
    key: impl Fn(&T) -> &str,
    mut send: impl FnMut(&[T]) -> Result<Page>,
) -> Result<()> {
    fs::create_dir_all(folder)?;
    let (mut cursor, mut failures) = read_state(&folder.join(file))?;
    for _ in 0..pages.max(1) {
        if crate::stopping() {
            break;
        }
        let rows = fetch(&cursor)?;
        let outcome = send(&rows)?;
        if crate::stopping() {
            break;
        }
        let next = if rows.len() < PAGE {
            String::new()
        } else {
            key(rows.last().context("Halaman kosong")?).to_owned()
        };
        match outcome {
            Page::Done => {
                failures = 0;
                cursor = next;
                write_state(folder, file, &cursor, 0)?;
            }
            Page::Failed => {
                failures += 1;
                if failures >= MAX_PAGE_FAILURES {
                    crate::logger::write(
                        true,
                        "sapuan",
                        format_args!(
                            "Halaman sesudah \"{cursor}\" gagal {failures} kali; dilewati sampai siklus berikutnya."
                        ),
                    );
                    write_state(folder, file, &next, 0)?;
                } else {
                    write_state(folder, file, &cursor, failures)?;
                }
                break;
            }
        }
        if cursor.is_empty() {
            break;
        }
    }
    Ok(())
}

/// Jumlah halaman per putaran dari variabel lingkungan, dibatasi 1..=40.
pub(crate) fn pages_from_env(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .map(|n| n.clamp(1, 40))
        .unwrap_or(default)
}

/// Sakelar "0"/"1" dari variabel lingkungan; selain "0" dianggap nyala.
pub(crate) fn enabled(name: &str) -> bool {
    std::env::var(name).map(|v| v.trim() != "0").unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page(last: &str, n: usize) -> Vec<String> {
        vec![last.to_owned(); n]
    }

    #[test]
    fn failed_send_does_not_advance_then_skips_after_three_failures() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("c.txt");
        fs::write(&path, "before").unwrap();
        for round in 1..=3 {
            sweep(
                temp.path(),
                "c.txt",
                4,
                |c| {
                    assert_eq!(c, "before");
                    Ok(page("after", PAGE))
                },
                |s| s.as_str(),
                |_| Ok(Page::Failed),
            )
            .unwrap();
            let state = fs::read_to_string(&path).unwrap();
            if round < 3 {
                assert_eq!(state, format!("before\n{round}"));
            } else {
                assert_eq!(state, "after");
            }
        }
    }

    #[test]
    fn hard_error_neither_advances_nor_counts() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("c.txt");
        fs::write(&path, "before").unwrap();
        let result = sweep(
            temp.path(),
            "c.txt",
            4,
            |_| Ok(page("after", PAGE)),
            |s| s.as_str(),
            |_| anyhow::bail!("login gagal"),
        );
        assert!(result.is_err());
        assert_eq!(fs::read_to_string(path).unwrap(), "before");
    }

    #[test]
    fn bounded_batch_resumes_and_wraps_to_start() {
        let temp = tempfile::tempdir().unwrap();
        let mut fetched = 0;
        sweep(
            temp.path(),
            "c.txt",
            4,
            |cursor| {
                let expected = if fetched == 0 {
                    String::new()
                } else {
                    format!("p{fetched}")
                };
                assert_eq!(cursor, expected);
                fetched += 1;
                Ok(page(&format!("p{fetched}"), PAGE))
            },
            |s| s.as_str(),
            |_| Ok(Page::Done),
        )
        .unwrap();
        assert_eq!(fetched, 4);
        assert_eq!(fs::read_to_string(temp.path().join("c.txt")).unwrap(), "p4");
        sweep(
            temp.path(),
            "c.txt",
            4,
            |cursor| {
                assert_eq!(cursor, "p4");
                Ok(page("p5", 10))
            },
            |s| s.as_str(),
            |_| Ok(Page::Done),
        )
        .unwrap();
        assert_eq!(fs::read_to_string(temp.path().join("c.txt")).unwrap(), "");
    }
}
