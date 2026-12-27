//! Client HTTP/1.1 minimal (timeout, taille bornée, chunked) pour la CLI locale.

use std::error::Error;
use std::time::Duration;

use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::fail;

/// Délai maximal d'une requête HTTP brute (connexion + écriture + lecture).
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// Taille maximale acceptée pour une réponse HTTP de la CLI.
const HTTP_MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub(super) fn parse_http_response(buffer: &[u8]) -> (u16, Value) {
    let header_end = buffer.windows(4).position(|window| window == b"\r\n\r\n");
    let (head, body) = match header_end {
        Some(position) => (&buffer[..position], &buffer[position + 4..]),
        None => (buffer, &[][..]),
    };
    let head_text = String::from_utf8_lossy(head);
    let mut lines = head_text.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or(0);
    let mut chunked = false;
    for line in lines {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("transfer-encoding")
            && value.to_ascii_lowercase().contains("chunked")
        {
            chunked = true;
        }
    }
    let body_bytes = if chunked {
        decode_chunked_body(body)
    } else {
        body.to_vec()
    };
    let json = serde_json::from_slice(&body_bytes).unwrap_or(Value::Null);
    (status, json)
}

fn decode_chunked_body(mut body: &[u8]) -> Vec<u8> {
    let mut decoded = Vec::new();
    while let Some(line_end) = body.windows(2).position(|window| window == b"\r\n") {
        let line = String::from_utf8_lossy(&body[..line_end]);
        let size_text = line.split(';').next().unwrap_or_default().trim();
        let Ok(size) = usize::from_str_radix(size_text, 16) else {
            break;
        };
        body = &body[line_end + 2..];
        if size == 0 {
            break;
        }
        if body.len() < size {
            decoded.extend_from_slice(body);
            break;
        }
        decoded.extend_from_slice(&body[..size]);
        body = &body[size..];
        if let Some(rest) = body.strip_prefix(b"\r\n") {
            body = rest;
        } else {
            break;
        }
    }
    decoded
}

async fn read_http_response(stream: &mut TcpStream) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let read = stream.read(&mut chunk).await?;
        if read == 0 {
            break;
        }
        if buffer.len() + read > HTTP_MAX_RESPONSE_BYTES {
            return Err(fail(format!(
                "réponse HTTP trop volumineuse (> {HTTP_MAX_RESPONSE_BYTES} octets)"
            )));
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    Ok(buffer)
}

async fn http_exchange(
    addr: &str,
    request: &str,
    context: &str,
) -> Result<Vec<u8>, Box<dyn Error>> {
    let exchange = async {
        let mut stream = TcpStream::connect(addr).await?;
        stream.write_all(request.as_bytes()).await?;
        stream.flush().await?;
        read_http_response(&mut stream).await
    };
    match tokio::time::timeout(HTTP_TIMEOUT, exchange).await {
        Ok(result) => result,
        Err(_) => Err(fail(format!("délai HTTP dépassé ({context})"))),
    }
}

pub(super) async fn http_post_json(
    addr: &str,
    path: &str,
    bearer: Option<&str>,
    body: Option<&Value>,
) -> Result<(u16, Value), Box<dyn Error>> {
    let body_text = body.map(Value::to_string).unwrap_or_default();
    let mut request = format!(
        "POST {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n",
        body_text.len()
    );
    if let Some(token) = bearer {
        request.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    request.push_str("\r\n");
    request.push_str(&body_text);
    let buffer = http_exchange(addr, &request, path).await?;
    Ok(parse_http_response(&buffer))
}

pub(super) async fn http_get_json(addr: &str, path: &str) -> Result<(u16, Value), Box<dyn Error>> {
    let request = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    let buffer = http_exchange(addr, &request, path).await?;
    Ok(parse_http_response(&buffer))
}
