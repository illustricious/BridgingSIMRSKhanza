//! Sambungan ke server BPJS (antrean dan Aplicare). Nama host BPJS menunjuk beberapa alamat
//! IP dan sebagian bisa memutus sambungan, jadi gangguan jaringan dicoba ulang lewat alamat
//! berikutnya. Sertifikat tetap diperiksa. Mengulang aman: Aplicare hanya memperbarui angka,
//! dan antrean yang sudah diterima dijawab BPJS sebagai data yang sudah ada.

use crate::config::Config;
use anyhow::{Context, Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::Sha256;
use std::{
    io,
    net::{SocketAddr, ToSocketAddrs},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ATTEMPTS: u32 = 4;
const PAUSE: Duration = Duration::from_millis(if cfg!(test) { 10 } else { 1000 });
/// Bertambah tiap gangguan; menentukan alamat yang dicoba lebih dulu.
static TURN: AtomicUsize = AtomicUsize::new(0);

pub(crate) struct Account {
    pub(crate) url: String,
    pub(crate) consumer: String,
    pub(crate) secret: String,
    pub(crate) user_key: String,
}

impl Account {
    /// `keys`: nama kunci URL, consumer ID, secret, dan user key.
    pub(crate) fn load(config: &Config, keys: &[&str]) -> Result<Self> {
        let [url_key, consumer_key, secret_key, user_key] = keys else {
            bail!("Daftar kunci akun BPJS tidak lengkap");
        };
        let url = config.get(url_key)?;
        let parsed: url::Url = url
            .parse()
            .map_err(|_| anyhow::anyhow!("{url_key} tidak valid"))?;
        ensure!(
            parsed.scheme() == "https"
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none(),
            "{url_key} harus HTTPS tanpa kredensial, query, atau fragmen"
        );
        Ok(Self {
            url: parsed.as_str().trim_end_matches('/').to_owned(),
            consumer: config.get(consumer_key)?,
            secret: config.get(secret_key)?,
            user_key: config.get(user_key)?,
        })
    }
}

/// Diurutkan supaya giliran tidak bergantung pada urutan jawaban DNS yang berubah-ubah.
fn rotated(mut addresses: Vec<SocketAddr>, turn: usize) -> Vec<SocketAddr> {
    addresses.sort();
    if !addresses.is_empty() {
        let first = turn % addresses.len();
        addresses.rotate_left(first);
    }
    addresses
}

fn resolve(netloc: &str) -> io::Result<Vec<SocketAddr>> {
    let addresses = netloc.to_socket_addrs()?.collect();
    Ok(rotated(addresses, TURN.load(Ordering::Relaxed)))
}

/// POST bertanda tangan. Mengembalikan status HTTP dan isi jawaban; Err bila jaringan gagal
/// pada semua percobaan.
pub(crate) fn post(
    account: &Account,
    path: &str,
    payload: &Value,
    timeout: Duration,
) -> Result<(u16, String)> {
    let url = format!("{}{path}", account.url);
    let mut attempt = 0;
    loop {
        attempt += 1;
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)?
            .as_secs()
            .to_string();
        let mut mac = Hmac::<Sha256>::new_from_slice(account.secret.as_bytes())
            .context("Kunci HMAC tidak valid")?;
        mac.update(format!("{}&{timestamp}", account.consumer).as_bytes());
        let signature = STANDARD.encode(mac.finalize().into_bytes());
        // Agent baru supaya percobaan ulang tidak memakai sambungan lama.
        let result = ureq::AgentBuilder::new()
            .redirects(0)
            .timeout_connect(Duration::from_secs(10))
            .timeout(timeout)
            .resolver(resolve)
            .build()
            .post(&url)
            .set("x-cons-id", &account.consumer)
            .set("x-timestamp", &timestamp)
            .set("x-signature", &signature)
            .set("user_key", &account.user_key)
            .send_json(payload);
        match result {
            Ok(response) | Err(ureq::Error::Status(_, response)) => {
                let status = response.status();
                return Ok((status, response.into_string().unwrap_or_default()));
            }
            Err(ureq::Error::Transport(error)) => {
                TURN.fetch_add(1, Ordering::Relaxed);
                if attempt >= ATTEMPTS || crate::stopping() {
                    bail!(
                        "Jaringan BPJS gagal setelah {attempt} percobaan ({})",
                        error.kind()
                    );
                }
                thread::sleep(PAUSE);
            }
        }
    }
}

#[cfg(test)]
mod tests;
