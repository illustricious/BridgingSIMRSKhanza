use aes::{
    Aes128,
    cipher::{BlockCipherDecrypt, KeyInit},
};
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use quick_xml::{Reader, XmlVersion, events::Event};
use std::{collections::HashMap, fs, path::Path};

pub const DB: &[&str] = &["HOST", "PORT", "DATABASE", "USER", "PAS"];
pub const AP: &[&str] = &[
    "URLAPIAPLICARE",
    "CONSIDAPIAPLICARE",
    "SECRETKEYAPIAPLICARE",
    "USERKEYAPIAPLICARE",
];
pub const JKN: &[&str] = &[
    "URLAPIMOBILEJKN",
    "CONSIDAPIMOBILEJKN",
    "SECRETKEYAPIMOBILEJKN",
    "USERKEYAPIMOBILEJKN",
];
pub const SATU: &[&str] = &[
    "URLFHIRSATUSEHAT",
    "URLAUTHSATUSEHAT",
    "CLIENTIDSATUSEHAT",
    "SECRETKEYSATUSEHAT",
    "IDSATUSEHAT",
];
pub const ORTHANC: &[&str] = &["URLORTHANC", "PORTORTHANC", "USERORTHANC", "PASSORTHANC"];

pub struct Config(HashMap<String, String>);

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        let xml = fs::read_to_string(path).context("Gagal membaca database.xml sebagai UTF-8")?;
        parse(xml.trim_start_matches('\u{feff}')).map(Self)
    }

    pub fn get(&self, key: &str) -> Result<String> {
        let text = self
            .0
            .get(key)
            .with_context(|| format!("{key} tidak ditemukan"))?
            .trim();
        // Java Properties menyimpan URL dalam bentuk teks dan kredensial dalam Base64 AES.
        let value = if text.is_empty() || key.starts_with("URL") {
            text.to_owned()
        } else {
            decrypt(text).with_context(|| format!("{key} gagal didekripsi"))?
        };
        ensure!(key == "PAS" || !value.trim().is_empty(), "{key} kosong");
        Ok(if matches!(key, "PAS" | "PASSORTHANC") {
            value
        } else {
            value.trim().to_owned()
        })
    }

    /// Nilai opsional yang mungkin belum disediakan versi Khanza/konfigurasi ini.
    pub fn optional(&self, key: &str) -> Result<String> {
        match self.0.get(key).map(|value| value.trim()) {
            None | Some("") => Ok(String::new()),
            Some(_) => self.get(key),
        }
    }
}

fn parse(xml: &str) -> Result<HashMap<String, String>> {
    let mut reader = Reader::from_str(xml);
    let mut entries = HashMap::new();
    let mut entry: Option<(String, String)> = None;
    let mut depth = 0;
    let mut root_seen = false;
    loop {
        match reader.read_event()? {
            Event::Start(tag) => {
                match depth {
                    0 => {
                        ensure!(
                            !root_seen && tag.name().as_ref() == b"properties",
                            "Root XML harus properties"
                        );
                        root_seen = true;
                    }
                    1 if tag.name().as_ref() == b"entry" => {
                        let key = tag
                            .try_get_attribute("key")?
                            .context("entry tanpa atribut key")?;
                        entry = Some((
                            key.normalized_value(XmlVersion::Implicit1_0)?.into_owned(),
                            String::new(),
                        ));
                    }
                    _ if entry.is_some() => bail!("entry XML berisi elemen bersarang"),
                    _ => {}
                }
                depth += 1;
            }
            Event::Empty(tag) if depth == 1 && tag.name().as_ref() == b"entry" => {
                let key = tag
                    .try_get_attribute("key")?
                    .context("entry tanpa atribut key")?;
                entries.insert(
                    key.normalized_value(XmlVersion::Implicit1_0)?.into_owned(),
                    String::new(),
                );
            }
            Event::End(_) => {
                depth -= 1;
                if depth == 1
                    && let Some((key, value)) = entry.take()
                {
                    entries.insert(key, value);
                }
            }
            Event::Text(text) => {
                if let Some((_, value)) = &mut entry {
                    value.push_str(&text.decode()?);
                }
            }
            Event::CData(text) => {
                if let Some((_, value)) = &mut entry {
                    value.push_str(&text.decode()?);
                }
            }
            Event::GeneralRef(reference) => {
                if let Some((_, value)) = &mut entry {
                    if let Some(character) = reference.resolve_char_ref()? {
                        value.push(character);
                    } else {
                        let name = reference.decode()?;
                        value.push_str(
                            quick_xml::escape::resolve_xml_entity(&name)
                                .context("Entitas XML tidak dikenal")?,
                        );
                    }
                }
            }
            Event::Eof => break,
            // DOCTYPE Java Properties tidak memerlukan pembacaan DTD atau akses jaringan.
            _ => {}
        }
    }
    ensure!(
        depth == 0 && !entries.is_empty(),
        "database.xml tidak lengkap atau kosong"
    );
    Ok(entries)
}

fn decrypt(value: &str) -> Result<String> {
    let compact: String = value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    let mut bytes = STANDARD.decode(compact)?;
    ensure!(
        !bytes.is_empty() && bytes.len().is_multiple_of(16),
        "Panjang blok AES tidak valid"
    );
    let cipher = Aes128::new(b"Bar12345Bar12345".into());
    let mut previous = *b"sayangsamakhanza";
    for ciphertext in bytes.as_chunks_mut::<16>().0 {
        let saved = *ciphertext;
        let mut block = saved.into();
        cipher.decrypt_block(&mut block);
        for (output, (plain, chain)) in ciphertext.iter_mut().zip(block.iter().zip(previous)) {
            *output = plain ^ chain;
        }
        previous = saved;
    }
    let padding = usize::from(*bytes.last().context("Blok AES kosong")?);
    ensure!(
        (1..=16).contains(&padding) && bytes.ends_with(&vec![padding as u8; padding]),
        "Padding AES salah"
    );
    bytes.truncate(bytes.len() - padding);
    Ok(String::from_utf8(bytes)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_properties_preserve_password_and_unescape_url() -> Result<()> {
        let config = Config(parse(
            r#"
            <!DOCTYPE properties SYSTEM "http://java.sun.com/dtd/properties.dtd">
            <properties>
                <entry key="PAS">g5bY4+tBF7Yo++QvwwsmVQjM5E/I10/ijYyqOMt6Eaw=</entry>
                <entry key="URLAPIAPLICARE">https://example.invalid/&amp;&#x61;</entry>
            </properties>
        "#,
        )?);
        assert_eq!(config.get("PAS")?, "  kata sandi lintas blok  ");
        assert_eq!(config.get("URLAPIAPLICARE")?, "https://example.invalid/&a");
        Ok(())
    }

    #[test]
    fn accepts_explicit_empty_password_and_rejects_invalid_ciphertext() -> Result<()> {
        let config = Config(parse(
            r#"<properties><entry key="PAS"/><entry key="HOST">invalid</entry></properties>"#,
        )?);
        assert_eq!(config.get("PAS")?, "");
        assert!(config.get("HOST").is_err());
        assert!(config.get("PORT").is_err());
        assert!(parse("<properties><entry key=\"HOST\">truncated").is_err());
        Ok(())
    }
}
