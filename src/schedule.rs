//! Putaran tiap modul. Setiap modul berjalan di thread sendiri, sehingga putaran SATUSEHAT
//! yang lama tidak menunda task ID antrean maupun Aplicare.

macro_rules! eprintln { ($($arg:tt)*) => { crate::logger::write(true, module_path!(), format_args!($($arg)*)) }; }

use crate::antrean::Memory;
use anyhow::Result;
use chrono::{Duration as Span, NaiveDateTime, Utc};
use std::{
    sync::atomic::{AtomicBool, Ordering},
    thread,
    time::Duration,
};

/// Sapuan saat service mulai hanya mencakup hari ini; jadwal berikutnya
/// menentukan sendiri panjang sapuan, termasuk saat service dimulai ulang.
const STARTUP_DAYS: i64 = 1;
/// Jam sapuan SATUSEHAT dan jumlah hari (termasuk hari ini) yang disapu: 00:00 tujuh hari,
/// slot lain hanya hari ini. Data yang lebih lama ditangani sapuan semua riwayat (cursor).
const SATUSEHAT_TIMES: [(u32, i64); 6] = [(0, 7), (6, 1), (9, 1), (12, 1), (15, 1), (18, 1)];

/// Jadwal dan rentang tanggal selalu WIB, termasuk saat OS memakai UTC.
pub(crate) fn now() -> NaiveDateTime {
    Utc::now()
        .with_timezone(&chrono_tz::Asia::Jakarta)
        .naive_local()
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Round {
    due: NaiveDateTime,
    pub(crate) days: i64,
}

fn next_satusehat(after: NaiveDateTime) -> Round {
    SATUSEHAT_TIMES
        .iter()
        .map(|&(hour, days)| {
            let mut due = after
                .date()
                .and_hms_opt(hour, 0, 0)
                .expect("jam jadwal valid");
            if due <= after {
                due += Span::days(1);
            }
            Round { due, days }
        })
        .min_by_key(|round| (round.due, -round.days))
        .expect("jadwal tidak kosong")
}

/// Putaran sesudah `current` yang dimulai `started` dan selesai `finished`.
fn following(
    module: &str,
    ok: bool,
    failures: &mut i64,
    current: Round,
    started: NaiveDateTime,
    finished: NaiveDateTime,
) -> Round {
    if module != "satusehat" {
        let minutes = if ok && module == "aplicare" { 15 } else { 5 };
        return Round {
            due: finished + Span::minutes(minutes),
            days: 1,
        };
    }
    // Dihitung dari awal putaran: jadwal yang terlewat selama putaran panjang tetap dijalankan.
    let planned = next_satusehat(started);
    if ok {
        *failures = 0;
        return planned;
    }
    *failures += 1;
    let retry = finished + Span::minutes((*failures * 5).min(30));
    if retry < planned.due {
        Round {
            due: retry,
            ..current
        }
    } else {
        planned
    }
}

fn module_loop(
    module: &str,
    stop: &AtomicBool,
    run: &(impl Fn(&str, Round, &mut Memory) -> Result<()> + Sync),
) {
    let stopped = || stop.load(Ordering::Relaxed);
    // Ingatan antrean berlaku selama service hidup.
    let mut memory = Memory::default();
    let mut failures = 0;
    let mut round = Round {
        due: now(),
        days: STARTUP_DAYS,
    };
    while !stopped() {
        let started = now();
        let result = run(module, round, &mut memory);
        if stopped() {
            if let Err(error) = result {
                eprintln!("{module} dihentikan: {error:#}");
            }
            break;
        }
        let finished = now();
        round = following(
            module,
            result.is_ok(),
            &mut failures,
            round,
            started,
            finished,
        );
        let next = round.due.format("%d-%m %H:%M");
        match result {
            Ok(()) => crate::logger::write(
                false,
                module,
                format_args!("Selesai; putaran berikutnya {next}."),
            ),
            Err(error) => crate::logger::write(
                true,
                module,
                format_args!("Gagal: {error:#}; akan dicoba lagi {next}."),
            ),
        }
        while !stopped() && now() < round.due {
            thread::sleep(Duration::from_secs(1));
        }
    }
}

/// Menjalankan modul bersamaan sampai `stop`; kembali sesudah semua putaran selesai.
pub(crate) fn serve(
    modules: &[String],
    stop: &AtomicBool,
    run: impl Fn(&str, Round, &mut Memory) -> Result<()> + Sync,
) {
    thread::scope(|scope| {
        for module in modules {
            let run = &run;
            scope.spawn(move || module_loop(module, stop, run));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::NaiveDate;

    fn at(h: u32, m: u32) -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 8)
            .unwrap()
            .and_hms_opt(h, m, 0)
            .unwrap()
    }

    #[test]
    fn midnight_sweeps_seven_days_other_slots_only_today() {
        let r = next_satusehat(at(23, 10));
        assert_eq!((r.due, r.days), (at(0, 0) + Span::days(1), 7));
        for (now, hour) in [
            (at(0, 30), 6),
            (at(7, 0), 9),
            (at(12, 0), 15),
            (at(17, 59), 18),
        ] {
            let r = next_satusehat(now);
            assert_eq!((r.due, r.days), (at(hour, 0), 1));
        }
    }
}
