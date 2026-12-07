//! Local private Wi-Fi/LAN discovery for direct phone connections without Tailscale or USB.
use serde::Serialize;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};

pub const PORT: u16 = 43828;

#[derive(Clone, Default, Serialize)]
pub struct Status {
    pub available: bool,
    pub ip: Option<String>,
    pub message: String,
}

pub fn is_private_lan(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

pub fn local_ipv4() -> Option<Ipv4Addr> {
    for probe in [
        "1.1.1.1:80",
        "10.255.255.255:9",
        "192.168.255.255:9",
        "172.31.255.255:9",
    ] {
        let Ok(socket) = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)) else {
            continue;
        };
        if socket.connect(probe).is_err() {
            continue;
        }
        if let Ok(addr) = socket.local_addr() {
            if let IpAddr::V4(ip) = addr.ip() {
                if is_private_lan(ip) {
                    return Some(ip);
                }
            }
        }
    }
    None
}

pub fn origin(ip: Ipv4Addr) -> String {
    format!("http://{ip}:{PORT}")
}

pub fn status() -> Status {
    match local_ipv4() {
        Some(ip) => Status {
            available: true,
            ip: Some(ip.to_string()),
            message: format!("Ready on local network ({ip})."),
        },
        None => Status {
            available: false,
            ip: None,
            message: "Connect this computer to a private Wi-Fi or Ethernet network, then refresh."
                .into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn private_lan_accepts_only_rfc1918_ipv4() {
        assert!(is_private_lan(Ipv4Addr::new(10, 0, 0, 160)));
        assert!(is_private_lan(Ipv4Addr::new(172, 16, 0, 5)));
        assert!(is_private_lan(Ipv4Addr::new(172, 31, 255, 254)));
        assert!(is_private_lan(Ipv4Addr::new(192, 168, 1, 25)));
        assert!(!is_private_lan(Ipv4Addr::new(127, 0, 0, 1)));
        assert!(!is_private_lan(Ipv4Addr::new(100, 105, 100, 54)));
        assert!(!is_private_lan(Ipv4Addr::new(169, 254, 1, 1)));
        assert!(!is_private_lan(Ipv4Addr::new(172, 15, 0, 1)));
        assert!(!is_private_lan(Ipv4Addr::new(172, 32, 0, 1)));
        assert!(!is_private_lan(Ipv4Addr::new(8, 8, 8, 8)));
    }
}
