use super::{read, reject_link, MIB};
use serde::Serialize;
use std::path::{Path, PathBuf};

const STEAM: &str = "steamapps/common/VTube Studio/VTube Studio_Data/StreamingAssets/Live2DModels";
const ZUNDAMON: &str = "zundamon/zundamon.model3.json";
const MODEL_NAMES: [&str; 7] = ["yukari", "ゆかり", "zundamon", "metan", "shikoku", "tsumugi", "kasukabe"];
const LIMIT: usize = 8;

#[derive(Serialize)]
pub(crate) struct Candidate {
    source: &'static str,
    path: PathBuf,
}

pub(crate) fn discover(downloads: Option<&Path>) -> Vec<Candidate> {
    let mut found = Vec::new();
    if let Some(root) = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.join("models")))
    {
        detect_app_models(&mut found, &root);
    }
    let steam = ["ProgramFiles(x86)", "ProgramFiles"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(|dir| PathBuf::from(dir).join("Steam"));
    detect_steam(&mut found, steam);
    if let Some(dir) = downloads {
        detect_downloads(&mut found, dir);
    }
    found
}

fn detect_app_models(found: &mut Vec<Candidate>, root: &Path) {
    const SOURCE: &str = "fast-comment/models";

    if found.len() >= LIMIT || root.ancestors().any(|p| reject_link(p).is_err()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut folders = 0;
    for entry in entries.take(256).flatten() {
        if found.len() >= LIMIT {
            return;
        }
        let path = entry.path();
        let filename = entry.file_name();
        let name = filename.to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".psd") || name.ends_with(".model3.json") || name.ends_with(".zip") {
            add(found, SOURCE, root, Path::new(&filename));
        }
        if found.len() >= LIMIT || folders >= 16 || !reject_link(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        folders += 1;
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        for file in files.take(64).flatten() {
            if found.len() >= LIMIT {
                return;
            }
            let filename = file.file_name();
            let name = filename.to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".psd") || name.ends_with(".model3.json") {
                add(found, SOURCE, &path, Path::new(&filename));
            }
        }
    }
}

// Only inspect likely standing-image folders one level below Downloads.
fn detect_downloads(found: &mut Vec<Candidate>, root: &Path) {
    if found.len() >= LIMIT || root.ancestors().any(|p| reject_link(p).is_err()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    scan_downloads(found, root, entries);
}

fn scan_downloads(
    found: &mut Vec<Candidate>,
    root: &Path,
    entries: impl Iterator<Item = std::io::Result<std::fs::DirEntry>>,
) {
    let mut folders = 0;
    for entry in entries.take(4096).flatten() {
        if found.len() >= LIMIT || folders >= 8 {
            break;
        }
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !["立ち絵", "つむぎ", "ずんだもん", "めたん"]
            .iter()
            .chain(MODEL_NAMES.iter())
            .any(|key| name.contains(key))
        {
            continue;
        }
        let path = entry.path();
        if name.ends_with(".psd") {
            add(found, "Downloads", root, Path::new(&entry.file_name()));
        } else if reject_link(&path).is_ok_and(|m| m.is_dir()) {
            folders += 1;
            let Ok(files) = std::fs::read_dir(&path) else {
                continue;
            };
            for file in files.take(64).flatten() {
                if found.len() >= LIMIT {
                    return;
                }
                if file
                    .path()
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("psd"))
                {
                    add(found, "Downloads", &path, Path::new(&file.file_name()));
                }
            }
        }
    }
}

fn checked_dir(root: &Path, relative: &Path) -> Option<PathBuf> {
    let mut path = root.to_owned();
    for part in relative {
        path.push(part);
        if !reject_link(&path).ok()?.is_dir() {
            return None;
        }
    }
    Some(path)
}

fn add(found: &mut Vec<Candidate>, source: &'static str, root: &Path, relative: &Path) {
    let Some(parent) = relative.parent().and_then(|dir| checked_dir(root, dir)) else {
        return;
    };
    let Some(name) = relative.file_name() else {
        return;
    };
    let path = parent.join(name);
    if found.len() < LIMIT
        && path.to_str().is_some()
        && !found.iter().any(|c| c.path == path)
        && reject_link(&path).is_ok_and(|meta| meta.is_file())
    {
        found.push(Candidate { source, path });
    }
}

fn detect_studio(found: &mut Vec<Candidate>, library: &Path) {
    if found.len() >= LIMIT || library.ancestors().any(|path| reject_link(path).is_err()) {
        return;
    }
    let Some(root) = checked_dir(library, Path::new(STEAM)) else {
        return;
    };
    add(found, "VTube Studio", &root, Path::new(ZUNDAMON));
    let Ok(dirs) = std::fs::read_dir(&root) else {
        return;
    };
    for dir in dirs.flatten() {
        if found.len() >= LIMIT {
            break;
        }
        let folder = dir.path();
        if !reject_link(&folder).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&folder) else {
            continue;
        };
        for file in files.flatten() {
            let filename = file.file_name();
            let name = filename.to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".model3.json") && MODEL_NAMES.iter().any(|key| name.contains(key)) {
                add(found, "VTube Studio", &folder, Path::new(&filename));
                if found.len() >= LIMIT {
                    return;
                }
            }
        }
    }
}

fn detect_steam(found: &mut Vec<Candidate>, steam: impl IntoIterator<Item = PathBuf>) {
    let paths = regex::Regex::new(r#""path"\s*"([^"]+)""#).unwrap();
    for dir in steam {
        detect_studio(found, &dir);
        if let Ok(data) = read(&dir, "steamapps/libraryfolders.vdf", MIB) {
            for pair in paths
                .captures_iter(&String::from_utf8_lossy(&data))
                .take(64)
            {
                let path = PathBuf::from(pair[1].replace("\\\\", "\\"));
                if path.is_absolute() && (cfg!(unix) || !pair[1].starts_with(['\\', '/'])) {
                    detect_studio(found, &path);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    #[test]
    fn detects_steam_library() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let lib = root.join("library");
        let model = lib.join(STEAM).join(ZUNDAMON);
        fs::create_dir_all(model.parent().unwrap())?;
        fs::write(&model, "")?;
        fs::create_dir(root.join("steamapps"))?;
        let vdf = root.join("steamapps/libraryfolders.vdf");
        fs::write(
            &vdf,
            format!(
                r#""libraryfolders" {{ "0" {{ "path" {} }} }}"#,
                serde_json::to_string(&lib)?
            ),
        )?;
        let mut found = vec![];
        detect_steam(&mut found, [root.to_owned()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, model);
        fs::write(vdf, vec![0; MIB as usize + 1])?;
        found.clear();
        detect_steam(&mut found, [root.to_owned()]);
        assert!(found.is_empty());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_vdf_library_with_symlinked_ancestor() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let parent = root.join("parent");
        let model = parent.join("library").join(STEAM).join(ZUNDAMON);
        fs::create_dir_all(model.parent().unwrap())?;
        fs::write(model, "")?;
        let link = root.join("link");
        std::os::unix::fs::symlink(parent, &link)?;
        fs::create_dir(root.join("steamapps"))?;
        fs::write(
            root.join("steamapps/libraryfolders.vdf"),
            format!(
                r#""path" {}"#,
                serde_json::to_string(&link.join("library"))?
            ),
        )?;
        let mut found = vec![];
        detect_steam(&mut found, [root.to_owned()]);
        assert!(found.is_empty());
        Ok(())
    }

    #[test]
    fn detects_only_matching_studio_files_one_folder_deep() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(STEAM);
        let dir = root.join("models");
        fs::create_dir_all(dir.join("nested"))?;
        for name in ["ZuNdaMon", "METAN", "Shikoku", "Tsumugi", "KASUKABE"] {
            fs::write(dir.join(format!("v2_{name}.MODEL3.JSON")), "")?;
        }
        fs::write(root.join("metan.model3.json"), "")?;
        fs::write(dir.join("nested/tsumugi.model3.json"), "")?;
        fs::write(dir.join("other.model3.json"), "")?;
        fs::write(dir.join("metan.model3.json.bak"), "")?;
        fs::create_dir(dir.join("metan.model3.json"))?;
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(
                dir.join("other.model3.json"),
                dir.join("link_metan.model3.json"),
            )?;
            std::os::unix::fs::symlink(&dir, root.join("link"))?;
        }
        let scan = || {
            let mut found = vec![];
            detect_steam(&mut found, [temp.path().to_owned()]);
            found
        };
        assert_eq!(scan().len(), 5);
        for i in 0..10 {
            fs::write(dir.join(format!("metan{i}.model3.json")), "")?;
        }
        assert_eq!(scan().len(), 8);
        Ok(())
    }

    #[test]
    fn detects_app_models_one_folder_deep() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join("models");
        fs::create_dir_all(root.join("pack/nested"))?;
        let expected = [
            "portrait.PSD",
            "archive.ZIP",
            "avatar.MODEL3.JSON",
            "pack/variant.PsD",
            "pack/variant.Model3.Json",
        ];
        for name in expected.into_iter().chain([
            "notes.txt",
            "portrait.psd.bak",
            "pack/archive.zip",
            "pack/nested/hidden.psd",
            "pack/nested/hidden.model3.json",
        ]) {
            fs::write(root.join(name), "")?;
        }

        let mut found = vec![];
        detect_app_models(&mut found, &root);
        assert_eq!(found.len(), expected.len());
        for name in expected {
            assert!(found
                .iter()
                .any(|c| c.source == "fast-comment/models" && c.path == root.join(name)));
        }
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn skips_non_utf8_app_model_paths() -> anyhow::Result<()> {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;

        let temp = tempfile::tempdir()?;
        let root = temp.path().join("models");
        let invalid_folder = root.join(OsStr::from_bytes(b"pack-\xff"));
        fs::create_dir_all(&invalid_folder)?;
        fs::write(invalid_folder.join("avatar.model3.json"), "")?;
        fs::write(root.join(OsStr::from_bytes(b"portrait-\xff.psd")), "")?;
        let valid = root.join("portrait.psd");
        fs::write(&valid, "")?;

        let mut found = vec![];
        detect_app_models(&mut found, &root);
        serde_json::to_string(&found)?;
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, valid);
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn rejects_app_model_symlinks() -> anyhow::Result<()> {
        use std::os::unix::fs::symlink;

        let temp = tempfile::tempdir()?;
        let install = temp.path().join("install");
        let root = install.join("models");
        let outside = temp.path().join("outside");
        fs::create_dir_all(root.join("pack"))?;
        fs::create_dir(&outside)?;
        let model = outside.join("other.psd");
        fs::write(&model, "")?;
        symlink(&model, root.join("direct.psd"))?;
        symlink(&model, root.join("pack/nested.psd"))?;
        symlink(&outside, root.join("linked-folder"))?;
        symlink(&root, temp.path().join("linked-models"))?;
        symlink(&install, temp.path().join("linked-install"))?;
        fs::write(root.join("portrait.psd"), "")?;

        let mut found = vec![];
        detect_app_models(&mut found, &temp.path().join("linked-models"));
        detect_app_models(&mut found, &temp.path().join("linked-install/models"));
        assert!(found.is_empty());
        detect_app_models(&mut found, &root);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, root.join("portrait.psd"));
        Ok(())
    }

    #[test]
    fn downloads_scan_stays_shallow() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let dir = temp.path().join("春日部つむぎ立ち絵素材");
        fs::create_dir_all(dir.join("nested"))?;
        fs::write(dir.join("nested/a.psd"), "")?;
        fs::write(dir.join("a.PSD"), "")?;
        fs::write(temp.path().join("unrelated.psd"), "")?;
        let mut found = vec![];
        detect_downloads(&mut found, temp.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, dir.join("a.PSD"));
        Ok(())
    }

    #[test]
    fn detects_download_after_more_than_256_unrelated_entries() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for i in 0..600 {
            fs::write(root.join(format!("file-{i}.txt")), "")?;
        }
        let model = root.join("つむぎ立ち絵.PSD");
        fs::write(&model, "")?;
        let mut entries = fs::read_dir(root)?.collect::<std::io::Result<Vec<_>>>()?;
        // read_dir has no ordering guarantee. Put the model after the unrelated entries.
        entries.sort_unstable_by_key(|entry| entry.path() == model);

        let mut found = vec![];
        scan_downloads(&mut found, root, entries.into_iter().map(Ok));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].path, model);
        Ok(())
    }
}
