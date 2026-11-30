use anyhow::{Result, anyhow};
use std::ffi::OsStr;
use std::io::{ErrorKind, Read};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(120);
const REASON_LIMIT: usize = 200;

#[derive(Clone, Copy, PartialEq)]
pub enum Output {
    Capture,
    Discard,
}

fn failure(remedy: &str, cause: impl AsRef<str>) -> anyhow::Error {
    anyhow!("{remedy} 원인: {}", cause.as_ref())
}

fn collect(stream: Option<impl Read + Send + 'static>) -> mpsc::Receiver<Vec<u8>> {
    let (sender, receiver) = mpsc::channel();
    if let Some(mut stream) = stream {
        thread::spawn(move || {
            let mut data = Vec::new();
            let _ = stream.read_to_end(&mut data);
            let _ = sender.send(data);
        });
    } else {
        let _ = sender.send(Vec::new());
    }
    receiver
}

pub fn run<S: AsRef<OsStr>>(
    program: impl AsRef<OsStr>,
    args: &[S],
    timeout: Duration,
    output: Output,
    remedy: &str,
) -> Result<String> {
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(match output {
            Output::Capture => Stdio::piped(),
            Output::Discard => Stdio::null(),
        })
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // A windowless console keeps console children and their own children (ssh) from opening a window.
        command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
    }
    let mut child = command.spawn().map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            failure(remedy, "실행 파일 없음")
        } else {
            failure(remedy, format!("실행하지 못함({e})"))
        }
    })?;
    let stdout = collect(child.stdout.take());
    let stderr = collect(child.stderr.take());
    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(failure(
                remedy,
                format!("시간 초과({}초)", timeout.as_secs()),
            ));
        }
        thread::sleep(Duration::from_millis(20));
    };
    let remaining = || deadline.saturating_duration_since(Instant::now());
    let unfinished = || failure(remedy, "출력이 제한 시간 안에 닫히지 않음");
    let errors = stderr.recv_timeout(remaining()).map_err(|_| unfinished())?;
    if !status.success() {
        let code = status
            .code()
            .map_or_else(|| "신호로 종료".to_owned(), |c| format!("종료 코드 {c}"));
        let text = String::from_utf8_lossy(&errors);
        let first = text.lines().map(str::trim).find(|l| !l.is_empty());
        return Err(failure(
            remedy,
            match first {
                Some(line) => format!(
                    "{code}, {}",
                    line.chars().take(REASON_LIMIT).collect::<String>()
                ),
                None => code,
            },
        ));
    }
    let data = stdout.recv_timeout(remaining()).map_err(|_| unfinished())?;
    String::from_utf8(data)
        .map(|s| s.trim().to_owned())
        .map_err(|_| failure(remedy, "출력이 UTF-8이 아님"))
}
