//! Public IP + country as seen by the internet, fetched through the tunnel.
//! It shows that the traffic really leaves through the phone's VPN.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

pub fn lookup() -> Option<(String, String)> {
    let addr = ("ip-api.com", 80).to_socket_addrs().ok()?.next()?;
    let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(8)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(8))).ok()?;
    s.write_all(b"GET /line/?fields=query,country HTTP/1.1\r\nHost: ip-api.com\r\nConnection: close\r\n\r\n")
        .ok()?;
    let mut buf = String::new();
    s.read_to_string(&mut buf).ok()?;
    let body = buf.split("\r\n\r\n").nth(1)?;
    let mut lines = body.lines().map(str::trim).filter(|l| !l.is_empty());
    let country = lines.next()?.to_string();
    let ip = lines.next()?.to_string();
    Some((ip, country))
}
