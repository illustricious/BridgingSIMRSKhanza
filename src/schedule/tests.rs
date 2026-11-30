use super::*;
use anyhow::bail;
use std::sync::{Mutex, mpsc};

fn at(text: &str) -> NaiveDateTime {
    NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M").unwrap()
}

fn round(due: &str, days: i64) -> Round {
    Round { due: at(due), days }
}

#[test]
fn scheduled_sweeps_have_expected_dates() {
    assert_eq!(STARTUP_DAYS, 1);
    assert_eq!(
        next_satusehat(at("2026-11-29 11:59")),
        round("2026-11-29 12:00", 2)
    );
    assert_eq!(
        next_satusehat(at("2026-11-29 21:00")),
        round("2026-11-30 00:00", 7)
    );
}

#[test]
fn all_six_slots_and_midnight_rollover() {
    for (before, due, days) in [
        ("2026-11-29 00:00", "2026-11-29 06:00", 2),
        ("2026-11-29 06:00", "2026-11-29 09:00", 2),
        ("2026-11-29 09:00", "2026-11-29 12:00", 2),
        ("2026-11-29 12:00", "2026-11-29 15:00", 2),
        ("2026-11-29 15:00", "2026-11-29 18:00", 2),
        ("2026-11-29 18:00", "2026-11-30 00:00", 7),
        ("2026-11-29 01:00", "2026-11-29 06:00", 2),
    ] {
        assert_eq!(next_satusehat(at(before)), round(due, days));
    }
}

#[test]
fn long_round_does_not_skip_a_scheduled_sweep() {
    let mut failures = 0;
    let started = at("2026-11-29 11:59");
    let finished = at("2026-11-29 12:20");
    let current = round("2026-11-29 11:59", 1);
    let next = following("satusehat", true, &mut failures, current, started, finished);
    // Sudah lewat, jadi langsung dijalankan.
    assert_eq!(next, round("2026-11-29 12:00", 2));
}

#[test]
fn failed_rounds_are_retried_with_growing_delay() {
    let mut failures = 0;
    let current = round("2026-11-29 14:00", 7);
    let started = at("2026-11-29 14:00");
    for minutes in [5, 10, 15, 20, 25, 30, 30] {
        let next = following("satusehat", false, &mut failures, current, started, started);
        assert_eq!(next.due, started + Span::minutes(minutes));
        assert_eq!(
            next.days, 7,
            "sapuan yang gagal diulang dengan rentang sama"
        );
    }
    // Jadwal yang lebih dekat didahulukan.
    let late = at("2026-11-29 14:55");
    let next = following("satusehat", false, &mut failures, current, late, late);
    assert_eq!(next, round("2026-11-29 15:00", 2));
    for (module, ok, minutes) in [
        ("antrean", true, 5),
        ("antrean", false, 5),
        ("aplicare", true, 15),
        ("aplicare", false, 5),
    ] {
        let next = following(module, ok, &mut failures, current, started, started);
        assert_eq!(next.due, started + Span::minutes(minutes), "{module} {ok}");
    }
}

#[test]
fn slow_module_does_not_block_the_others() {
    let stop = AtomicBool::new(false);
    let (ran, waiting) = mpsc::channel();
    let waiting = Mutex::new(waiting);
    let observed = AtomicBool::new(false);
    let modules = ["satusehat".to_owned(), "antrean".to_owned()];
    serve(&modules, &stop, |module, _, _| {
        if module == "antrean" {
            ran.send(()).unwrap();
        } else {
            // SATUSEHAT masih berjalan ketika antrean harus sudah sempat bekerja.
            let seen = waiting
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(10))
                .is_ok();
            observed.store(seen, Ordering::Relaxed);
            stop.store(true, Ordering::Relaxed);
            if !seen {
                bail!("antrean tidak jalan");
            }
        }
        Ok(())
    });
    assert!(observed.load(Ordering::Relaxed));
}
