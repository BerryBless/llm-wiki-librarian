use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

const STAGE_PREFIX: &str = ".wiki-update-";

pub fn random_hex() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| anyhow::anyhow!("임의 이름을 만들지 못했습니다({e})"))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

pub fn sha256_hex(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn file_sha256(path: &Path) -> Result<String> {
    let mut file =
        fs::File::open(path).with_context(|| format!("{}을 열지 못했습니다", path.display()))?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub struct Scratch(PathBuf);

impl Scratch {
    pub fn new(parent: &Path) -> Result<Scratch> {
        let path = parent.join(format!("{STAGE_PREFIX}{}", random_hex()?));
        fs::create_dir(&path).with_context(|| {
            format!(
                "임시 폴더 {}를 만들지 못했습니다. 쓰기 권한을 확인하십시오",
                path.display()
            )
        })?;
        Ok(Scratch(path))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    let parent = path.parent().context("저장할 파일의 폴더가 없습니다")?;
    fs::create_dir_all(parent)
        .with_context(|| format!("{}를 만들지 못했습니다", parent.display()))?;
    let stage = parent.join(format!("{STAGE_PREFIX}{}", random_hex()?));
    let written = (|| -> io::Result<()> {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&stage)?;
        file.write_all(data)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&stage, path)
    })();
    let _ = fs::remove_file(&stage);
    written.with_context(|| {
        format!(
            "{}를 저장하지 못했습니다. 쓰기 권한과 여유 공간을 확인하십시오",
            path.display()
        )
    })
}

fn linked(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    meta.file_type().is_symlink()
}

pub fn plain_path(path: &Path) -> Result<PathBuf> {
    let mut chain: Vec<&Path> = path
        .ancestors()
        .filter(|p| !p.as_os_str().is_empty())
        .collect();
    chain.reverse();
    for part in chain {
        let meta = match fs::symlink_metadata(part) {
            Ok(meta) => meta,
            Err(e) if e.kind() == io::ErrorKind::NotFound => break,
            Err(e) => {
                return Err(e)
                    .with_context(|| format!("{}의 종류를 읽지 못했습니다", part.display()));
            }
        };
        if linked(&meta) {
            bail!("위키 경로에 연결 지점이 있습니다. 일반 파일과 폴더로 바꾼 뒤 실행하십시오.");
        }
    }
    Ok(path.to_path_buf())
}
