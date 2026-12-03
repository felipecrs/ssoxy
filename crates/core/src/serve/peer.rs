//! Whether a connection to `serve` comes from a program of this user. Every local user can connect
//! to 127.0.0.1, and `serve` has no per-run secret to keep the others out as `run` does (ADR 0014):
//! a secret in the URL would reach the browser's command line in the authorization request's
//! `resource`, which other users can read on Linux.

/// Whether the loopback connection from local port `peer` to `serve`'s port `ours` is a process of
/// this user's. False whenever that can't be told.
pub(super) fn same_user(peer: u16, ours: u16) -> bool {
    imp::same_user(peer, ours)
}

/// The client end is a row of the system's TCP table, which names its process.
#[cfg(windows)]
mod imp {
    use std::mem::{offset_of, size_of};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetExtendedTcpTable, MIB_TCPROW_OWNER_PID, MIB_TCPTABLE_OWNER_PID,
        TCP_TABLE_OWNER_PID_CONNECTIONS,
    };

    const AF_INET: u32 = 2;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

    pub fn same_user(peer: u16, ours: u16) -> bool {
        owning_pid(peer, ours).is_some_and(crate::browser::same_user)
    }

    fn owning_pid(peer: u16, ours: u16) -> Option<u32> {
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
                        port(r.dwLocalPort) == peer
                            && port(r.dwRemotePort) == ours
                            && r.dwRemoteAddr == loopback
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
    pub fn same_user(peer: u16, ours: u16) -> bool {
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
    pub fn same_user(peer: u16, ours: u16) -> bool {
        // SAFETY: takes nothing and cannot fail.
        let me = unsafe { libc::geteuid() }.to_string();
        let socket = format!("-iTCP@127.0.0.1:{peer}");
        let Ok(out) = std::process::Command::new("/usr/sbin/lsof")
            .args(["-nP", "-a", "-u", &me, &socket, "-Fn"])
            .output()
        else {
            return false;
        };
        let client = format!("n127.0.0.1:{peer}->127.0.0.1:{ours}");
        String::from_utf8_lossy(&out.stdout)
            .lines()
            .any(|l| l == client)
    }
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod imp {
    pub fn same_user(_: u16, _: u16) -> bool {
        false
    }
}

/// The uid on the line of a `/proc/net/tcp` or `tcp6` table for the client end, local port `peer`
/// on loopback to port `ours`.
#[cfg(any(test, target_os = "linux"))]
fn owner(table: &str, peer: u16, ours: u16) -> Option<u32> {
    // 127.0.0.1, and ::ffff:127.0.0.1 in tcp6, as the kernel prints them on little-endian.
    let loopback =
        |a: &str| a.starts_with("0100007F:") || a.starts_with("0000000000000000FFFF00000100007F:");
    let port = |a: &str| u16::from_str_radix(a.rsplit(':').next()?, 16).ok();
    table.lines().skip(1).find_map(|line| {
        let f: Vec<&str> = line.split_whitespace().collect();
        let (local, remote, uid) = (f.get(1)?, f.get(2)?, f.get(7)?);
        let client = loopback(local)
            && loopback(remote)
            && port(local) == Some(peer)
            && port(remote) == Some(ours);
        client.then(|| uid.parse().ok())?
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
        let peer = client.local_addr().unwrap().port();
        let _accepted = listener.accept().unwrap();
        assert!(same_user(peer, ours));
        // No such connection: nothing to vouch for it.
        assert!(!same_user(peer, ours.wrapping_add(1)));
    }

    /// Lines from WSL's tables: `nobody` (65534) connected from port 45494 to 48191, the server's
    /// own end, which belongs to 1000, and a socket on another address with the same ports.
    #[test]
    fn reads_the_client_end_s_uid_from_proc_net_tcp() {
        let tcp = "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0100007F:BC3F 0100007F:B1B6 01 00000000:00000000 00:00000000 00000000  1000        0 1 1 0 20 4 30 10 -1
   1: 0A000002:B1B6 0100007F:BC3F 01 00000000:00000000 00:00000000 00000000     0        0 3 1 0 20 4 30 10 -1
   2: 0100007F:B1B6 0100007F:BC3F 01 00000000:00000000 00:00000000 00000000 65534        0 2 1 0 20 4 30 10 -1";
        assert_eq!(owner(tcp, 45494, 48191), Some(65534));
        assert_eq!(owner(tcp, 48191, 45494), Some(1000));
        assert_eq!(owner(tcp, 45494, 1), None);
        let tcp6 = "  sl  local_address                         remote_address                        st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode
   0: 0000000000000000FFFF00000100007F:B1B6 0000000000000000FFFF00000100007F:BC3F 01 00000000:00000000 00:00000000 00000000  1000        0 4 1 0 20 4 30 10 -1";
        assert_eq!(owner(tcp6, 45494, 48191), Some(1000));
    }
}
