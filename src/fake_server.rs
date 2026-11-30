//! Server HTTP tiruan untuk tes.
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::{Arc, Mutex},
};

pub(crate) enum Reply {
    Answer(u16, String),
    /// Permintaan diterima lalu sambungan diputus tanpa jawaban.
    Lost,
}

pub(crate) fn answer(status: u16, body: serde_json::Value) -> Reply {
    Reply::Answer(status, body.to_string())
}

pub(crate) type Log = Arc<Mutex<Vec<String>>>;

/// Jumlah permintaan POST yang sampai ke server.
pub(crate) fn posts(log: &Log) -> usize {
    let requests = log.lock().unwrap();
    requests.iter().filter(|r| r.starts_with("POST ")).count()
}

/// Mengembalikan alamat server dan catatan permintaan "METHOD /path".
pub(crate) fn serve(
    mut handler: impl FnMut(&str, &str, &str) -> Reply + Send + 'static,
) -> (String, Log) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let log = Log::default();
    let seen = log.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            let mut length = 0;
            loop {
                let mut header = String::new();
                reader.read_line(&mut header).unwrap();
                if header.trim().is_empty() {
                    break;
                }
                if let Some((name, value)) = header.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            let mut parts = first.split(' ');
            let method = parts.next().unwrap_or("");
            let path = parts.next().unwrap_or("");
            seen.lock().unwrap().push(format!("{method} {path}"));
            if let Reply::Answer(status, text) =
                handler(method, path, &String::from_utf8_lossy(&body))
            {
                write!(
                    stream,
                    "HTTP/1.1 {status} Uji\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
                    text.len()
                )
                .unwrap();
            }
        }
    });
    (base, log)
}
