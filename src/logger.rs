//! Tampilan log operator; systemd dapat mengaktifkan warna untuk journalctl -o cat.
use std::io::{self, IsTerminal, Write};

pub(crate) fn write(error: bool, source: &str, message: std::fmt::Arguments<'_>) {
    let module = match source.rsplit("::").next().unwrap_or("") {
        "antrean" => "ANTREAN",
        "aplicare" => "APLICARE",
        "satusehat" | "delivery" | "clinical_core" | "clinical_catalog" | "clinical_finish"
        | "radiology" => "SATUSEHAT",
        _ => "SISTEM",
    };
    let message = message.to_string();
    let lower = message.to_lowercase();
    let status = if error
        && (lower.contains("dilewati")
            || lower.contains("ditahan")
            || lower.contains("menunggu")
            || lower.contains("membatasi"))
    {
        "LEWATI"
    } else if error {
        "GAGAL"
    } else if (lower.contains("terkirim") && !lower.contains("menunggu"))
        || lower.contains("memperbarui")
    {
        "OK"
    } else {
        "INFO"
    };
    let mut stream: Box<dyn Write> = if error {
        Box::new(io::stderr().lock())
    } else {
        Box::new(io::stdout().lock())
    };
    let colored = (std::env::var_os("SIMRS_LOG_COLOR").is_some_and(|v| v == "1")
        || if error {
            io::stderr().is_terminal()
        } else {
            io::stdout().is_terminal()
        })
        && std::env::var_os("NO_COLOR").is_none();
    let module_color = match module {
        "ANTREAN" => "34",
        "APLICARE" => "35",
        "SATUSEHAT" => "36",
        _ => "90",
    };
    let status_color = match status {
        "OK" => "32",
        "GAGAL" => "31",
        "LEWATI" => "33",
        _ => "90",
    };
    let now = crate::schedule::now();
    let time = now.format("%H:%M:%S");
    if colored {
        let _ = writeln!(
            stream,
            "{time}  \x1b[{module_color}m{module:<10}\x1b[0m \x1b[{status_color}m{status:<7}\x1b[0m {message}"
        );
    } else {
        let _ = writeln!(stream, "{time}  {module:<10} {status:<7} {message}");
    }
}
