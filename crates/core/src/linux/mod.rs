pub mod bus;
pub mod desktop;
pub mod x11;
pub mod sys;
pub mod procs;
pub mod sensors;
pub mod resources;

use crate::util::Res;

thread_local! {
    static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
}
const BUFFER_SIZE: usize = 16 * 1024;

/// The kernel gives its files no size, so the standard library reads them in up to eight small steps. Here one
/// buffer per thread takes them whole: thousands of these files are read at every look.
/// `once`: the file is made whole at the first read (all of a process's own small files are), so no second one asks for its end.
fn read_with(path: &std::path::Path, once: bool) -> Option<String> {
    use std::io::Read;
    BUFFER.with_borrow_mut(|b| {
        let mut f = std::fs::File::open(path).ok()?;
        if b.is_empty() {
            b.resize(BUFFER_SIZE, 0);
        }
        let mut len = 0;
        loop {
            match f.read(b.get_mut(len..)?) {
                Ok(0) => break,
                Ok(n) => {
                    len += n;
                    if len == b.len() {
                        b.resize(2 * len, 0);
                    } else if once {
                        break;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(_) => return None,
            }
        }
        let text = String::from_utf8_lossy(b.get(..len)?).trim().to_owned();
        if b.len() > 4 * BUFFER_SIZE {
            *b = Vec::new(); // one large file must not keep its memory for ever
        }
        Some(text)
    })
}

pub(crate) fn read(path: impl AsRef<std::path::Path>) -> Option<String> {
    read_with(path.as_ref(), false)
}

/// `stat`, `status`, `statm`, `io`, `comm` or `cgroup` of a process.
pub fn read_proc(pid: u32, file: &str) -> Option<String> {
    read_with(std::path::Path::new(&format!("/proc/{pid}/{file}")), true)
}

pub(crate) fn run(exe: &str, args: &[&str]) -> Res<String> {
    crate::sensors::run_with_timeout(exe, args, std::time::Duration::from_secs(5))
}
