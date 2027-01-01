//! Starts programs, reads what they print, and makes sure that nothing of theirs is left running.

use std::io::{self, Read, Write};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug)]
pub enum Said {
    Out(Vec<u8>),
    Err(Vec<u8>),
    /// The end. No code when a signal ended it.
    Exit(Option<i32>),
}

pub struct Job {
    group: i32,
    /// True once the group's number may belong to something else.
    over: Arc<Mutex<bool>>,
    said: mpsc::Receiver<Said>,
    input: Option<std::sync::mpsc::Sender<Vec<u8>>>,
}

fn pump(mut from: impl Read + Send + 'static, to: mpsc::Sender<Said>, wrap: fn(Vec<u8>) -> Said, done: std::sync::mpsc::Sender<()>) {
    std::thread::spawn(move || {
        let mut buffer = [0u8; 16 * 1024];
        loop {
            match from.read(&mut buffer) {
                Ok(0) => break,
                // A full channel waits here, so a program that prints without end fills no memory.
                Ok(n) if to.blocking_send(wrap(buffer[..n].to_vec())).is_ok() => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                _ => break,
            }
        }
        let _ = done.send(());
    });
}

/// Waits for a child to end without forgetting it, so that its number stays its own.
fn wait_in_place(pid: i32) {
    loop {
        // SAFETY: `info` is a plain C struct that waitid fills in, and zeroes are a valid start for it.
        let result = unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT)
        };
        if result == 0 || io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return;
        }
    }
}

fn kill_group(group: i32) {
    if group > 1 {
        // SAFETY: kill takes two numbers. The group was made for this child and is still its own here.
        unsafe { libc::kill(-group, libc::SIGKILL) };
    }
}

impl Job {
    /// Starts a program in a process group of its own. `open_input` keeps its input open for more.
    pub fn start(mut command: Command, input: Vec<u8>, open_input: bool) -> io::Result<Self> {
        command.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).process_group(0);
        let mut child = command.spawn()?;
        let group = child.id() as i32;
        let over = Arc::new(Mutex::new(false));
        let (to, said) = mpsc::channel(64);
        let (done, finished) = std::sync::mpsc::channel();
        if let Some(out) = child.stdout.take() {
            pump(out, to.clone(), Said::Out, done.clone());
        }
        if let Some(err) = child.stderr.take() {
            pump(err, to.clone(), Said::Err, done);
        }
        let (more, queue) = std::sync::mpsc::channel::<Vec<u8>>();
        if let Some(mut stdin) = child.stdin.take() {
            std::thread::spawn(move || {
                if stdin.write_all(&input).and_then(|()| stdin.flush()).is_err() {
                    return;
                }
                while let Ok(bytes) = queue.recv() {
                    if stdin.write_all(&bytes).and_then(|()| stdin.flush()).is_err() {
                        return;
                    }
                }
            });
        }
        let mark = over.clone();
        std::thread::spawn(move || {
            wait_in_place(group);
            let code = {
                let mut over = mark.lock().unwrap_or_else(|e| e.into_inner());
                // Whatever it started in the background ends with it.
                kill_group(group);
                *over = true;
                child.wait().ok().and_then(|s| s.code())
            };
            // Something that left the group may still hold a pipe open. It isn't waited for.
            for _ in 0..2 {
                let _ = finished.recv_timeout(Duration::from_secs(2));
            }
            let _ = to.blocking_send(Said::Exit(code));
        });
        Ok(Self { group, over, said, input: open_input.then_some(more) })
    }

    pub async fn next(&mut self) -> Said {
        self.said.recv().await.unwrap_or(Said::Exit(None))
    }

    pub fn write(&self, bytes: Vec<u8>) -> bool {
        self.input.as_ref().is_some_and(|i| i.send(bytes).is_ok())
    }

    pub fn stop(&self) {
        let over = self.over.lock().unwrap_or_else(|e| e.into_inner());
        if !*over {
            kill_group(self.group);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Debug, Default)]
pub struct Ended {
    pub code: Option<i32>,
    pub out: String,
    pub err: String,
    pub timed_out: bool,
}

/// Keeps the start and the end when there is too much, because errors come last.
#[derive(Default)]
struct Kept {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    lost: usize,
}

const HEAD: usize = 64 * 1024;
const TAIL: usize = 256 * 1024;

impl Kept {
    fn add(&mut self, bytes: &[u8]) {
        let fits = bytes.len().min(HEAD - self.head.len());
        self.head.extend_from_slice(&bytes[..fits]);
        self.tail.extend(&bytes[fits..]);
        while self.tail.len() > TAIL {
            self.tail.pop_front();
            self.lost += 1;
        }
    }

    fn text(self) -> String {
        let mut all = self.head;
        if self.lost > 0 {
            all.extend(format!("\n[{} bytes left out]\n", self.lost).into_bytes());
        }
        all.extend(self.tail);
        plain(&String::from_utf8_lossy(&all))
    }
}

/// Runs a program to its end, or stops it when it takes too long.
pub async fn finish(command: Command, input: Vec<u8>, patience: Duration) -> io::Result<Ended> {
    let mut job = Job::start(command, input, false)?;
    let (mut out, mut err) = (Kept::default(), Kept::default());
    let late = tokio::time::sleep(patience);
    tokio::pin!(late);
    let mut timed_out = false;
    let code = loop {
        tokio::select! {
            _ = &mut late, if !timed_out => {
                timed_out = true;
                job.stop();
            }
            said = job.next() => match said {
                Said::Out(bytes) => out.add(&bytes),
                Said::Err(bytes) => err.add(&bytes),
                Said::Exit(code) => break code,
            }
        }
    };
    Ok(Ended { code, out: out.text(), err: err.text(), timed_out })
}

/// Takes colors and cursor moves out of a program's output.
pub fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => while chars.next().is_some_and(|c| !('@'..='~').contains(&c)) {},
                Some(']') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' || (c == '\u{1b}' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                _ => {}
            },
            '\r' if chars.peek() != Some(&'\n') => out.push('\n'),
            '\r' => {}
            c if c.is_control() && c != '\n' && c != '\t' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn sh(script: &str) -> Command {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", script]);
        c
    }

    #[tokio::test]
    async fn output_and_code_come_back() {
        let e = finish(sh("cat; echo oops >&2; exit 3"), b"hello".to_vec(), Duration::from_secs(10)).await.unwrap();
        assert_eq!((e.code, e.out.as_str(), e.err.as_str(), e.timed_out), (Some(3), "hello", "oops\n", false));
    }

    #[tokio::test]
    async fn a_slow_program_is_stopped_with_all_it_started() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("alive");
        let script = format!("(while true; do date > '{}'; sleep 0.05; done) & sleep 30", file.display());
        let start = Instant::now();
        let e = finish(sh(&script), Vec::new(), Duration::from_millis(400)).await.unwrap();
        assert!(e.timed_out && start.elapsed() < Duration::from_secs(6));
        assert!(file.exists());
        std::fs::remove_file(&file).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        assert!(!file.exists(), "the background loop is still running");
    }

    #[tokio::test]
    async fn endless_output_is_cut_in_the_middle() {
        let e = finish(sh("echo first; yes abcdefg | head -c 900000; echo last"), Vec::new(), Duration::from_secs(20)).await.unwrap();
        assert!(e.out.starts_with("first") && e.out.trim_end().ends_with("last") && e.out.contains("bytes left out"));
        assert!(e.out.len() < HEAD + TAIL + 100);
    }

    #[test]
    fn colors_are_taken_out() {
        assert_eq!(plain("\u{1b}[1;32mok\u{1b}[0m \u{1b}]0;title\u{7}done\r\n50%\r100%"), "ok done\n50%\n100%");
    }
}
