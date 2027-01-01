pub(crate) mod commands;
mod import;
pub(crate) mod known_models;
mod manifest;
pub(crate) mod protocol;
mod rig;
mod sdk;

use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Path, PathBuf},
};
use tauri::Manager;

const MIB: u64 = 1024 * 1024;

pub(crate) fn root(app: &tauri::AppHandle) -> Result<PathBuf> {
    Ok(app.path().app_data_dir()?.join("live2d"))
}

fn teacher() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("dev.sensei.app/live2d"))
}

fn hash(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn atomic(path: &Path, data: &[u8]) -> Result<()> {
    let dir = path.parent().unwrap();
    fs::create_dir_all(dir)?;
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    Ok(())
}

fn bounded(reader: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes)?;
    ensure!(
        bytes.len() as u64 <= limit,
        "ファイルサイズの上限を超えています"
    );
    Ok(bytes)
}

fn reject_link(path: &Path) -> Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(!meta.is_symlink(), "シンボリックリンクは使用できません");
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        ensure!(
            meta.file_attributes() & 0x400 == 0,
            "再解析ポイントは使用できません"
        );
    }
    Ok(meta)
}

fn ensure_directory(root: &Path, relative: &str) -> Result<()> {
    fs::create_dir_all(root)?;
    reject_link(root)?;
    let mut current = root.to_owned();
    for part in relative.split('/') {
        current.push(part);
        if !current.try_exists()? {
            fs::create_dir(&current)?;
        }
        ensure!(reject_link(&current)?.is_dir(), "保存先が不正です");
    }
    Ok(())
}

fn read(root: &Path, rel: &str, limit: u64) -> Result<Vec<u8>> {
    manifest::safe_path(rel)?;
    reject_link(root)?;
    let mut path = root.to_owned();
    for part in rel.split('/') {
        path.push(part);
        reject_link(&path)?;
    }
    let path = path.canonicalize()?;
    ensure!(
        path.starts_with(root.canonicalize()?) && path.is_file(),
        "不正なファイルです"
    );
    bounded(fs::File::open(path)?, limit)
}
