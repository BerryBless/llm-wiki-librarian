use crate::child::Output;
use crate::fsx::Scratch;
use crate::state::Event;
use anyhow::Result;
use std::fmt;
use std::path::{Path, PathBuf};

#[cfg(unix)]
pub use crate::linux::Host;
#[cfg(windows)]
pub use crate::windows::Host;

pub const UNIT: &str = "wiki-librarian.service";

#[derive(Clone, Copy, PartialEq)]
pub enum ServiceState {
    Missing,
    #[cfg_attr(windows, expect(dead_code))]
    Stopped,
    Started,
}

impl fmt::Display for ServiceState {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Missing => "missing",
            Self::Stopped => "stopped",
            Self::Started => "started",
        })
    }
}

pub enum BackupOutcome {
    Ready,
    #[cfg_attr(unix, expect(dead_code))]
    Busy,
}

pub trait Platform {
    const ASSET: &str;
    const NAME: &str;
    const OLD: &str;
    const LINE_END: &str;

    fn config_base() -> Result<PathBuf>;
    fn state_dir() -> Result<PathBuf>;
    fn create_state_dir(dir: &Path) -> Result<()>;
    fn prepare_process();
    fn free_backup(backup: &Path) -> Result<BackupOutcome>;
    fn keep_backup(wiki: &Path, backup: &Path, scratch: &Scratch) -> Result<()>;
    fn install(staged: &Path, wiki: &Path, backup: &Path) -> Result<()>;
    fn restore(backup: &Path, wiki: &Path) -> Result<()>;
    fn service_state(unit: &str) -> Result<ServiceState>;
    fn manager(args: &[&str], output: Output) -> Result<String>;
    fn probe(checks: &mut Event, service: ServiceState, wiki_dir: Option<&Path>) -> Result<()>;
    fn syncthing_config() -> Result<PathBuf>;
    fn host_name() -> Result<String>;
}
