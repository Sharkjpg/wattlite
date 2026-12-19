//! Just enough HTTP/1.0 and JSON for two tiny GET requests (Home Assistant on
//! the LAN and the one-time location lookup). Plain http only: no TLS stack.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub fn get(url: &str, headers: &[(&str, &str)], timeout: Duration) -> Result<String, String> {
    let rest = url.strip_prefix("http://").ok_or_else(|| {
        if url.starts_with("https://") { "https is not supported; use the plain http:// address on your LAN".to_string() } else { format!("bad url: {url}") }
    })?;
    let (hostport, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let (host, port) = match hostport.rsplit_once(':') {
        Some((h, p)) if !h.contains(']') || h.ends_with(']') => (h, p.parse::<u16>().map_err(|_| "bad port".to_string())?),
        _ => (hostport, 80),
    };
    let addr = (host.trim_matches(|c| c == '[' || c == ']'), port)
        .to_socket_addrs()
        .map_err(|e| format!("{host}: {e}"))?
        .next()
        .ok_or_else(|| format!("{host}: no address"))?;
    let mut s = TcpStream::connect_timeout(&addr, timeout).map_err(|e| format!("{host}:{port}: {e}"))?;
    s.set_read_timeout(Some(timeout)).ok();
    s.set_write_timeout(Some(timeout)).ok();
    let mut req = format!("GET {path} HTTP/1.0\r\nHost: {hostport}\r\nUser-Agent: wattlite\r\nAccept: application/json\r\nConnection: close\r\n");
    for (k, v) in headers {
        req.push_str(k);
        req.push_str(": ");
        req.push_str(v);
        req.push_str("\r\n");
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity(2048);
    s.take(256 * 1024).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n").ok_or("malformed response")?;
    let status = head.split_whitespace().nth(1).unwrap_or("");
    if status != "200" {
        return Err(format!("HTTP {status}"));
    }
    if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        return Ok(dechunk(body));
    }
    Ok(body.to_string())
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    while let Some((size, tail)) = rest.split_once("\r\n") {
        let n = usize::from_str_radix(size.trim(), 16).unwrap_or(0);
        if n == 0 || tail.len() < n {
            break;
        }
        out.push_str(&tail[..n]);
        rest = tail[n..].trim_start_matches("\r\n");
    }
    out
}

/// Value of a top-level-ish `"key": ...` in a flat JSON object, unquoted.
pub fn json_field(json: &str, key: &str) -> Option<String> {
    let pat = format!("\"{key}\"");
    let mut from = 0;
    while let Some(i) = json[from..].find(&pat) {
        let after = &json[from + i + pat.len()..];
        let after = after.trim_start();
        if let Some(v) = after.strip_prefix(':') {
            let v = v.trim_start();
            if let Some(q) = v.strip_prefix('"') {
                let mut out = String::new();
                let mut esc = false;
                for c in q.chars() {
                    if esc {
                        out.push(c);
                        esc = false;
                    } else if c == '\\' {
                        esc = true;
                    } else if c == '"' {
                        return Some(out);
                    } else {
                        out.push(c);
                    }
                }
                return None;
            }
            let end = v.find([',', '}', ']']).unwrap_or(v.len());
            return Some(v[..end].trim().to_string());
        }
        from += i + pat.len();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields() {
        let j = r#"{"entity_id":"sensor.pc","state":"183.4","attributes":{"unit_of_measurement":"W","friendly_name":"PC \"plug\""}}"#;
        assert_eq!(json_field(j, "state").as_deref(), Some("183.4"));
        assert_eq!(json_field(j, "unit_of_measurement").as_deref(), Some("W"));
        assert_eq!(json_field(j, "friendly_name").as_deref(), Some("PC \"plug\""));
        assert_eq!(json_field(r#"{"lat": 26.5, "x":1}"#, "lat").as_deref(), Some("26.5"));
        assert_eq!(json_field(j, "missing"), None);
    }

    #[test]
    fn chunked() {
        assert_eq!(dechunk("4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"), "Wikipedia");
    }

    #[test]
    fn https_refused() {
        assert!(get("https://x.example/", &[], Duration::from_millis(10)).unwrap_err().contains("https"));
    }
}
