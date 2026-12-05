//! Whether a connection to `serve`, or to ssoxy-webtools' sign-in page, comes from a program of
//! this user. Every local user can connect to 127.0.0.1, and `serve` has no per-run secret to keep
//! the others out as `run` does (ADR 0014): a secret in the URL would reach the browser's command
//! line in the authorization request's `resource`, which other users can read on Linux.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};

/// Whether the connection from `peer` to `serve`'s port `ours` on 127.0.0.1 is a process of this
/// user's. False whenever that can't be told.
pub fn same_user(peer: SocketAddr, ours: u16) -> bool {
    match peer {
        // Only 127.0.0.1, where `serve` listens. A socket on another loopback address, such as
        // another user's on 127.0.0.2, can share a port with one of this user's connections, so the
        // owner is looked up by the whole address.
        SocketAddr::V4(p) if *p.ip() == Ipv4Addr::LOCALHOST => imp::same_user(p, ours),
        _ => false,
    }
}

/// The client end is a row of the system's TCP table, which names its process.
#[cfg(windows)]
mod imp {
    use super::SocketAddrV4;
    use std::mem::{offset_of, size_of};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
    };

    const AF_INET: u32 = 2;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    pub fn same_user(peer: SocketAddrV4, ours: u16) -> bool {
        owning_pid(peer, ours).is_some_and(crate::browser::same_user)
    }

    fn owning_pid(peer: SocketAddrV4, ours: u16) -> Option<u32> {
        // Ports are in network order in the low 16 bits, addresses in network order.
        let port = |p: u32| u16::from_be(p as u16);
        let loopback = u32::from_ne_bytes([127, 0, 0, 1]);
        let class = TCP_TABLE_OWNER_PID_CONNECTIONS;
        // The table can grow between the call that sizes it and the one that fills it.
        for _ in 0..3 {
            let mut size = 0;
            // SAFETY: the first call only writes the size. The buffer is u32-aligned, as the
            // table is, and rows are read within both the count Windows wrote and the buffer.
            unsafe {
                let _ = GetExtendedTcpTable(None, &mut size, false, AF_INET, class, 0);
                let mut buf = vec![0u32; (size as usize).div_ceil(4)];
                let filled = GetExtendedTcpTable(
                    Some(buf.as_mut_ptr().cast()),
                    &mut size,
                    false,
                    AF_INET,
                    class,
                    0,
                );
                match filled {
                    0 => {}
                    ERROR_INSUFFICIENT_BUFFER => continue,
                    _ => return None,
                }
                let start = offset_of!(MIB_TCPTABLE_OWNER_PID, table);
                let room = (buf.len() * 4).checked_sub(start)? / size_of::<MIB_TCPROW_OWNER_PID>();
                let count = (*buf.first()? as usize).min(room);
                let first = buf.as_ptr().cast::<u8>().add(start).cast();
                let rows: &[MIB_TCPROW_OWNER_PID] = std::slice::from_raw_parts(first, count);
                return rows
                    .iter()
                    .find(|r| {
                        r.dwLocalAddr == u32::from_ne_bytes(peer.ip().octets())
                            && port(r.dwLocalPort) == peer.port()
                            && r.dwRemoteAddr == loopback
                            && port(r.dwRemotePort) == ours
                    })
                    .map(|r| r.dwOwningPid);
            }
        }
        None
    }
}

/// The client end is a line of `/proc/net/tcp` (or `tcp6`, for an IPv4-mapped socket), which
/// names its owner's uid.
#[cfg(target_os = "linux")]
mod imp {
    pub fn same_user(peer: super::SocketAddrV4, ours: u16) -> bool {
        // SAFETY: takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() };
        ["/proc/net/tcp", "/proc/net/tcp6"]
            .iter()
            .filter_map(|f| std::fs::read_to_string(f).ok())
            .any(|table| super::owner(&table, peer, ours) == Some(me))
    }
}

/// macOS has no `/proc`, and its TCP table (`net.inet.tcp.pcblist_n`) is kernel structs to parse
/// by hand, so `lsof` lists this user's sockets instead.
#[cfg(target_os = "macos")]
mod imp {
    // shortcut: one lsof run per connection, fine for the few a host keeps open; read
    // net.inet.tcp.pcblist_n if that ever shows up in a profile.
    pub fn same_user(peer: super::SocketAddrV4, ours: u16) -> bool {
        // SAFETY: takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() }.to_string();
        let socket = format!("-iTCP@{peer}");
        let Ok(out) = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-u", &me, &socket, "-Fn"])
            .output()
        else {
            return false;
        };
        let client = format!("n{peer}->127.0.0.1:{ours}");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l == client)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    pub fn same_user(_: super::SocketAddrV4, _: u16) -> bool {
        false
    }
}

/// The uid on the line of a `/proc/net/tcp` or `tcp6` table for the client end, `peer` to port
/// `ours` on 127.0.0.1.
#[cfg(any(test, target_os = "linux"))]
fn owner(table: &str, peer: SocketAddrV4, ours: u16) -> Option<u32> {
    // The kernel prints each 32-bit word of an address as the hex of its in-memory value, and
    // an IPv4 address in tcp6 as ::ffff:a.b.c.d.
    let hex = |a: SocketAddrV4| {
        let ip = u32::from_ne_bytes(a.ip().octets());
        let mapped = u32::from_ne_bytes([0, 0, 0xff, 0xff]);
        let port = a.port();
        [
            format!("{ip:08X}:{port:04X}"),
            format!("0000000000000000{mapped:08X}{ip:08X}:{port:04X}"),
        ]
    };
    let (client, server) = (hex(peer), hex(SocketAddrV4::new(Ipv4Addr::LOCALHOST, ours)));
    table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (local, remote, uid) = (f.get(1)?, f.get(2)?, f.get(7)?);
        let ours = (0..2).any(|i| *local == client[i] && *remote == server[i]);
        ours.then(|| uid.parse().ok())?
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_connection_from_this_process_is_this_user_s() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let ours = listener.local_addr().unwrap().port();
        let client = std::net::TcpStream::connect(("127.0.0.1", ours)).unwrap();
        let peer = client.local_addr().unwrap();
        let _accepted = listener.accept().unwrap();
        assert!(same_user(peer, ours));
        // No such connection: nothing to vouch for it.
        assert!(!same_user(peer, ours.wrapping_add(1)));
    }

    /// Even this user's own socket, when it is not on 127.0.0.1: another user's on 127.0.0.2 could
    /// share its port with one of this user's connections. macOS has only 127.0.0.1 by default.
    #[cfg(not(target_os = "macos"))]
    #[tokio::test]
    async fn a_connection_from_another_loopback_address_is_refused() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ours = listener.local_addr().unwrap().port();
        let socket = tokio::net::TcpSocket::new_v4().unwrap();
        socket.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        let client = socket
            .connect(SocketAddr::from((Ipv4Addr::LOCALHOST, ours)))
            .await
            .unwrap();
        let (_accepted, from) = listener.accept().await.unwrap();
        assert_eq!(from, client.local_addr().unwrap());
        assert_eq!(from.ip(), std::net::IpAddr::from([127, 0, 0, 2]));
        assert!(
            !tokio::task::spawn_blocking(move || same_user(from, ours))
                .await
                .unwrap()
        );
    }

    /// Lines from WSL's tables, server port 48191: this user's (1000) host connected from
    /// 127.0.0.1:45494, `nobody` (65534) from 127.0.0.2 on the same port, and the server's own end.
    #[test]
    fn reads_the_client_end_s_uid_from_proc_net_tcp() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0200007F:B1B6 0100007F:BC3F 01 00000000:00000000 00:00000000 00000000 65534        0 3 1 0 20 4 30 10 -1
   1: 0100007F:BC3F 0100007F:B1B6 01 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 20 4 30 10 -1
   2: 0100007F:B1B6 0100007F:BC3F 01 00000000:00000000 00:00000000 00000000  1000        0 2 1 0 20 4 30 10 -1";
        let at = |ip: [u8; 4], port| SocketAddrV4::new(ip.into(), port);
        assert_eq!(owner(tcp, at([127, 0, 0, 1], 45494), 48191), Some(1000));
        assert_eq!(owner(tcp, at([127, 0, 0, 2], 45494), 48191), Some(65534));
        assert_eq!(owner(tcp, at([127, 0, 0, 1], 48191), 45494), Some(1000));
        assert_eq!(owner(tcp, at([127, 0, 0, 1], 45494), 1), None);
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0000000000000000FFFF00000200007F:B1B6 0000000000000000FFFF00000100007F:BC3F 01 00000000:00000000 00:00000000 00000000 65534        0 5 1 0 20 4 30 10 -1
   1: 0000000000000000FFFF00000100007F:B1B6 0000000000000000FFFF00000100007F:BC3F 01 00000000:00000000 00:00000000 00000000  1000        0 4 1 0 20 4 30 10 -1";
        assert_eq!(owner(tcp6, at([127, 0, 0, 1], 45494), 48191), Some(1000));
        assert_eq!(owner(tcp6, at([127, 0, 0, 2], 45494), 48191), Some(65534));
    }
}
