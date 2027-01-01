use super::{atomic, bounded, hash, read, MIB};
use anyhow::{ensure, Result};
use serde::Serialize;
use std::{io::Cursor, path::Path, time::Duration};

const URL: &str = "https://cubism.live2d.com/sdk-web/bin/CubismSdkForWeb-5-r.5.zip";
const ZIP: &str = "67064a7fb1812cf502f5c4a03bfe12cc638c75a621bb4acf06bb28763df06ba0";
const CORE: &str = "8741f739779b5d5210872bd3d7d99f0f1e56e6c87409e7d26d6bb4b80aa1ef47";
const SCRIPT: &str = "sdk/5-r.5/live2dcubismcore.min.js";
const TEACHER_SCRIPT: &str = "sdk/5-r.5/Core/live2dcubismcore.min.js";
const MANIFEST: &str = "sdk/5-r.5/manifest.json";
const LIMIT: u64 = 512 * MIB;

trait Transport {
    async fn download(&self) -> Result<Vec<u8>>;
}

struct Http;
impl Transport for Http {
    async fn download(&self) -> Result<Vec<u8>> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() > 5
                    || attempt.url().origin() != attempt.previous()[0].origin()
                {
                    attempt.error("SDK の転送先が不正です")
                } else {
                    attempt.follow()
                }
            }))
            .build()?;
        let mut response = client.get(URL).send().await?.error_for_status()?;
        ensure!(
            response.status() == 200 && response.content_length().unwrap_or(0) <= LIMIT,
            "SDK の応答が不正です"
        );
        let mut data = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                data.len() + chunk.len() <= LIMIT as usize,
                "SDK が大きすぎます"
            );
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
}

#[derive(Serialize, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub(super) enum Status {
    Missing,
    Installed,
    Corrupt,
}

fn metadata(zip: &str, core: &str) -> serde_json::Value {
    serde_json::json!({"version":"5-r.5","url":URL,"zipSha256":zip,"coreSha256":core})
}

fn verified(root: &Path, zip: &str, core: &str) -> Result<Vec<u8>> {
    let saved: serde_json::Value = serde_json::from_slice(&read(root, MANIFEST, 4096)?)?;
    let bytes = read(root, SCRIPT, 8 * MIB)?;
    ensure!(
        saved == metadata(zip, core) && hash(&bytes) == core,
        "Core の検証に失敗しました"
    );
    Ok(bytes)
}

pub(super) fn script(root: &Path) -> Result<Vec<u8>> {
    verified(root, ZIP, CORE)
}

pub(super) fn status(root: &Path) -> Status {
    if !root.join(SCRIPT).exists() && !root.join(MANIFEST).exists() {
        Status::Missing
    } else if script(root).is_ok() {
        Status::Installed
    } else {
        Status::Corrupt
    }
}

pub(super) async fn install(root: &Path, consent: bool) -> Result<()> {
    setup(root, super::teacher().as_deref(), consent, &Http, ZIP, CORE).await
}

async fn setup(
    root: &Path,
    teacher: Option<&Path>,
    consent: bool,
    http: &impl Transport,
    zip: &str,
    core: &str,
) -> Result<()> {
    ensure!(consent, "Live2D の利用条件への同意が必要です");
    if verified(root, zip, core).is_ok() {
        return Ok(());
    }
    let inherited = teacher.and_then(|dir| {
        [SCRIPT, TEACHER_SCRIPT]
            .into_iter()
            .filter_map(|path| read(dir, path, 8 * MIB).ok())
            .find(|data| hash(data) == core)
    });
    let data = if let Some(data) = inherited {
        data
    } else {
        let bytes = http.download().await?;
        let expected = zip.to_owned();
        tokio::task::spawn_blocking(move || -> Result<_> {
            ensure!(
                hash(&bytes) == expected,
                "SDK ZIP の SHA-256 が一致しません"
            );
            let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
            let index = archive
                .file_names()
                .position(|name| {
                    let Ok(name) = name else { return false };
                    name == "Core/live2dcubismcore.min.js"
                        || name.ends_with("/Core/live2dcubismcore.min.js")
                })
                .ok_or_else(|| anyhow::anyhow!("Core が見つかりません"))?;
            let entry = archive.by_index(index)?;
            bounded(entry, 8 * MIB)
        })
        .await??
    };
    ensure!(hash(&data) == core, "Core の SHA-256 が一致しません");
    super::ensure_directory(root, "sdk/5-r.5")?;
    atomic(&root.join(SCRIPT), &data)?;
    atomic(
        &root.join(MANIFEST),
        &serde_json::to_vec(&metadata(zip, core))?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Mock(Vec<u8>);
    impl Transport for Mock {
        async fn download(&self) -> Result<Vec<u8>> {
            assert!(!self.0.is_empty());
            Ok(self.0.clone())
        }
    }
    #[tokio::test]
    async fn consent_hashes_and_offline_transfer() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let offline = Mock(vec![]);
        assert_eq!(status(root), Status::Missing);
        assert!(setup(root, None, false, &offline, ZIP, CORE).await.is_err());
        let http = Mock(crate::live2d::import::tests::archive(&[(
            "SDK/Core/live2dcubismcore.min.js",
            b"test",
        )]));
        let zip = hash(&http.0);
        let core = hash(b"test");
        assert!(setup(root, None, true, &http, ZIP, &core).await.is_err());
        assert!(setup(root, None, true, &http, &zip, CORE).await.is_err());
        setup(root, None, true, &http, &zip, &core).await?;
        assert_eq!(verified(root, &zip, &core)?, b"test");
        assert_eq!(status(root), Status::Corrupt);
        let dest = root.join("copy");
        setup(&dest, Some(root), true, &offline, &zip, &core).await?;
        assert_eq!(verified(&dest, &zip, &core)?, b"test");
        atomic(&root.join(SCRIPT), b"invalid")?;
        atomic(&root.join(TEACHER_SCRIPT), b"test")?;
        let nested = root.join("nested");
        setup(&nested, Some(root), true, &offline, &zip, &core).await?;
        assert_eq!(verified(&nested, &zip, &core)?, b"test");
        Ok(())
    }
}
