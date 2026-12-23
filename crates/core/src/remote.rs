//! Remote sessions of this PC, both ways: SSH and Remote Desktop into it and from it to other
//! computers, and the remote-desktop apps that run a process only while someone is connected.
//! Read from the TCP owner tables and the process table: no admin, nothing sent anywhere.

use crate::procs::Proc;
use crate::resources::Tcp;
use crate::util::stem;
use std::net::IpAddr;

#[derive(Debug, Clone, PartialEq)]
pub struct Remote {
    /// "SSH into this PC", "Remote Desktop to another computer", ...
    pub what: String,
    pub pid: u32,
    pub created: u64,
    /// The program that holds the connection.
    pub program: String,
    /// The other side, or "" when it is not known.
    pub peer: String,
    /// Someone is connected: active whatever it does (a remote screen). Otherwise it is active while
    /// it, or what runs in it, uses the processor.
    pub always: bool,
    /// Processor seconds of the program and of everything it started, each by (pid, start time), to
    /// compare with the next look. One by one: a process that ended must not lower the sum.
    pub cpu: Vec<((u32, u64), f64)>,
}

/// Programs that connect to another computer, by file name: (name, what it is, always active).
/// ponytail: by name, so a client this list does not know is not seen.
const CLIENTS: &[(&str, &str, bool)] = &[
    ("ssh", "SSH", false),
    ("plink", "SSH", false),
    ("putty", "SSH", false),
    #[cfg(windows)] // the PuTTY relative; on Linux kitty is a terminal
    ("kitty", "SSH", false),
    ("mosh-client", "SSH", false),
    ("winscp", "SSH", false),
    ("mstsc", "Remote Desktop", true),
    ("msrdc", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("xfreerdp", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("xfreerdp3", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("sdl-freerdp3", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("wlfreerdp", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("remmina", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("krdc", "Remote Desktop", true),
    #[cfg(target_os = "linux")]
    ("sshfs", "SSH", false),
    #[cfg(target_os = "linux")]
    ("scp", "SSH", false),
    #[cfg(target_os = "linux")]
    ("sftp", "SSH", false),
];

/// Ports that, when this PC answers on them, mean a session into it: (port, what, always active).
const SERVERS: [(u16, &str, bool); 2] = [(22, "SSH", false), (3389, "Remote Desktop", true)];

/// Processes that exist only while someone is connected to this PC: (name, what, a word that
/// must be on the command line, or "").
const ONLY_WHILE_CONNECTED: &[(&str, &str, &str)] = &[
    ("teamviewer_desktop", "TeamViewer", ""),
    ("remoting_desktop", "Chrome Remote Desktop", ""),
    ("rustdesk", "RustDesk", "--cm"),
];

fn local(ip: &IpAddr) -> bool {
    ip.is_loopback() || ip.is_unspecified()
}

/// OpenSSH's server: on another port it is SSH all the same.
fn ssh_server(p: &Proc) -> bool {
    ["sshd", "sshd-session"].iter().any(|n| stem(&p.name).eq_ignore_ascii_case(n))
}

fn client(p: &Proc) -> Option<&'static (&'static str, &'static str, bool)> {
    CLIENTS.iter().find(|c| stem(&p.name).eq_ignore_ascii_case(c.0))
}

/// The ports SSH answers on here: another one than 22 can stand in its settings.
fn ssh_ports() -> &'static [u16] {
    #[cfg(target_os = "linux")]
    return crate::linux::desktop::ssh_ports();
    #[cfg(windows)]
    &[22]
}

/// Every remote session now. `cmdline` reads a process's command line (only asked for the few
/// programs that need it).
pub fn sessions(all: &[Proc], tcp: &[Tcp], cmdline: impl Fn(&Proc) -> Option<String>) -> Vec<Remote> {
    let mut out: Vec<Remote> = Vec::new();
    let mut add = |p: &Proc, what: String, peer: String, always: bool| {
        if !out.iter().any(|r| r.pid == p.pid) {
            // A remote screen counts whatever it does: its processor time is never asked.
            let cpu = if always { Vec::new() } else { tree_cpu(all, p) };
            out.push(Remote { what, pid: p.pid, created: p.created, program: p.name.clone(), peer, always, cpu });
        }
    };
    let by_pid: std::collections::HashMap<u32, &Proc> = all.iter().map(|p| (p.pid, p)).collect();
    for t in tcp.iter().filter(|t| t.established) {
        let Some((ip, port)) = t.remote.filter(|(ip, _)| !local(ip)) else { continue };
        let Some(p) = by_pid.get(&t.pid).copied() else { continue };
        if let Some((_, what, always)) = SERVERS.iter().find(|s| s.0 == t.local_port || (s.0 == 22 && (ssh_ports().contains(&t.local_port) || ssh_server(p)))) {
            add(p, format!("{what} into this PC"), ip.to_string(), *always);
        } else if let Some((_, what, always)) = client(p) {
            add(p, format!("{what} to another computer"), format!("{ip}:{port}"), *always);
        }
    }
    for p in all {
        let Some((_, what, word)) = ONLY_WHILE_CONNECTED.iter().find(|c| stem(&p.name).eq_ignore_ascii_case(c.0)) else { continue };
        if word.is_empty() || cmdline(p).is_some_and(|c| c.split_whitespace().any(|a| a == *word)) {
            add(p, format!("{what} into this PC"), String::new(), true);
        }
    }
    out
}

/// Processor seconds of a process and of everything it started (a shell in an SSH session, a build in it).
fn tree_cpu(all: &[Proc], root: &Proc) -> Vec<((u32, u64), f64)> {
    let t = crate::task::Target { pid: root.pid, created: root.created, name: root.name.clone() };
    let tree = crate::task::tree(all, &t);
    all.iter().filter(|p| tree.iter().any(|t| t.pid == p.pid && t.created == p.created)).map(|p| ((p.pid, p.created), p.cpu_time as f64 / 1e7)).collect()
}

/// The sessions on this PC now, from the live tables.
pub fn now(all: &[Proc]) -> Vec<Remote> {
    #[cfg(windows)]
    let tcp = crate::resources::tcp();
    #[cfg(target_os = "linux")]
    let tcp = {
        let likely: Vec<u32> = all.iter().filter(|p| ssh_server(p) || client(p).is_some()).map(|p| p.pid).collect();
        let ports: Vec<u16> = SERVERS.iter().map(|s| s.0).chain(ssh_ports().iter().copied()).collect();
        crate::linux::resources::tcp_outside(&likely, &ports)
    };
    sessions(all, &tcp, |p| crate::procs::details(p.pid, true, Some(p.created)).cmdline)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn proc(pid: u32, ppid: u32, name: &str, cpu: u64) -> Proc {
        Proc { pid, ppid, name: name.into(), created: u64::from(pid), cpu_time: cpu, ..Proc::default() }
    }
    fn tcp(pid: u32, local_port: u16, remote: &str, port: u16) -> Tcp {
        Tcp { pid, local_port, remote: Some((remote.parse().unwrap_or(IpAddr::from([0, 0, 0, 0])), port)), established: true }
    }

    #[test]
    fn ssh_and_remote_desktop_both_ways() {
        let all = [
            proc(10, 1, "sshd.exe", 0),
            proc(11, 10, "sshd-session.exe", 10_000_000),
            proc(12, 11, "bash.exe", 20_000_000),
            proc(20, 1, "ssh.exe", 0),
            proc(30, 1, "svchost.exe", 0),
            proc(40, 1, "mstsc.exe", 0),
            proc(50, 1, "chrome.exe", 0),
            proc(60, 10, "sshd-session.exe", 0),
        ];
        let conns = [
            Tcp { established: false, ..tcp(10, 22, "0.0.0.0", 0) }, // listening only
            tcp(11, 22, "192.168.1.5", 51000),
            tcp(20, 50123, "100.64.0.7", 2222),
            tcp(20, 50124, "127.0.0.1", 9000), // a forwarded port on this PC: not a second session
            tcp(30, 3389, "10.0.0.9", 50001),
            tcp(40, 50200, "10.0.0.20", 3389),
            tcp(50, 50300, "142.250.0.1", 22), // a browser is no SSH client
            tcp(60, 2200, "192.168.1.6", 50999), // the SSH server on another port
        ];
        let r = sessions(&all, &conns, |_| None);
        let got: Vec<(&str, u32, &str, bool)> = r.iter().map(|r| (r.what.as_str(), r.pid, r.peer.as_str(), r.always)).collect();
        assert_eq!(got, [
            ("SSH into this PC", 11, "192.168.1.5", false),
            ("SSH to another computer", 20, "100.64.0.7:2222", false),
            ("Remote Desktop into this PC", 30, "10.0.0.9", true),
            ("Remote Desktop to another computer", 40, "10.0.0.20:3389", true),
            ("SSH into this PC", 60, "192.168.1.6", false),
        ]);
        assert_eq!(r[0].cpu.iter().map(|c| c.1).sum::<f64>(), 3.0, "the session with the shell it runs");
    }

    #[test]
    fn remote_desktop_apps_count_only_while_someone_is_connected() {
        let all = [proc(1, 0, "TeamViewer.exe", 0), proc(2, 0, "TeamViewer_Desktop.exe", 0), proc(3, 0, "rustdesk.exe", 0), proc(4, 0, "rustdesk.exe", 0)];
        let r = sessions(&all, &[], |p| Some(if p.pid == 4 { "rustdesk.exe --cm".into() } else { "rustdesk.exe --tray".into() }));
        assert_eq!(r.iter().map(|r| (r.what.as_str(), r.pid)).collect::<Vec<_>>(), [("TeamViewer into this PC", 2), ("RustDesk into this PC", 4)]);
    }
}
