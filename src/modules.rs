//! Sakelar modul yang dijalankan `jalan` tanpa `--modul`.

use anyhow::{Context, Result, bail, ensure};
use std::{fs, io::ErrorKind, path::Path};

pub(crate) const NAMES: [&str; 3] = ["satusehat", "antrean", "aplicare"];
const FILE: &str = "modul.txt";

pub(crate) fn enabled(folder: &Path) -> Result<Vec<String>> {
    let path = folder.join(FILE);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(NAMES.iter().map(|name| (*name).to_owned()).collect());
        }
        Err(e) => return Err(e).with_context(|| format!("Gagal membaca {}", path.display())),
    };
    let listed = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    // Isi yang tidak dikenal tidak ditebak.
    ensure!(
        listed.iter().all(|name| NAMES.contains(name)),
        "Isi {} tidak dikenal; atur ulang dengan perintah modul",
        path.display()
    );
    Ok(NAMES
        .iter()
        .filter(|name| listed.contains(name))
        .map(|name| (*name).to_owned())
        .collect())
}

fn describe(folder: &Path) -> Result<String> {
    let on = enabled(folder)?;
    let lines = NAMES
        .map(|name| {
            let state = if on.iter().any(|m| m == name) {
                "aktif"
            } else {
                "mati"
            };
            format!("{name:<10} {state}")
        })
        .join("\n");
    Ok(format!("Folder data: {}\n{lines}", folder.display()))
}

fn set(folder: &Path, name: &str, on: bool) -> Result<String> {
    ensure!(
        NAMES.contains(&name),
        "Modul harus satusehat, antrean, atau aplicare"
    );
    let current = enabled(folder)?;
    let text = NAMES
        .iter()
        .filter(|m| {
            if **m == name {
                on
            } else {
                current.iter().any(|c| c == *m)
            }
        })
        .map(|m| format!("{m}\n"))
        .collect::<String>();
    fs::create_dir_all(folder)?;
    let temporary = folder.join(format!("{FILE}.baru"));
    fs::write(&temporary, text)?;
    fs::rename(&temporary, folder.join(FILE))?;
    let mut message = format!(
        "{}\nBerlaku sesudah service dinyalakan ulang.",
        describe(folder)?
    );
    if on {
        let khanza = match name {
            "satusehat" => "SATUSEHAT",
            "antrean" => "Antrol Mobile JKN dan Mobile JKNERM",
            _ => "Aplicare",
        };
        message.push_str(&format!(
            "\nSatu modul hanya boleh punya satu pengirim: tutup service {khanza} Khanza lebih dulu."
        ));
    }
    Ok(message)
}

pub(crate) fn command(folder: &Path, args: &[&str]) -> Result<String> {
    match args {
        [] | ["daftar"] => describe(folder),
        ["nyalakan", name] => set(folder, name, true),
        ["matikan", name] => set(folder, name, false),
        _ => bail!("Pakai: modul | modul nyalakan NAMA | modul matikan NAMA"),
    }
}

#[cfg(test)]
mod tests;
