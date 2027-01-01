use super::{read, reject_link, MIB};
use crate::config::MascotId;
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const STEAM: &str = "steamapps/common/VTube Studio/VTube Studio_Data/StreamingAssets/Live2DModels";
const ZUNDAMON: &str = "zundamon/zundamon.model3.json";
const LIMIT: usize = 32;

fn matches_character(name: &str, id: MascotId) -> bool {
    let aliases: &[&str] = match id {
        MascotId::Zundamon => &["zundamon", "ずんだもん"],
        MascotId::Metan => &["metan", "shikoku", "めたん"],
        MascotId::Tsumugi => &["tsumugi", "kasukabe", "つむぎ"],
        MascotId::Yukari => &["yukari", "ゆかり"],
        MascotId::No7 => &["no7", "no.7", "no 7", "ナンバーセブン"],
        MascotId::Zunko => &["zunko", "ずん子"],
        MascotId::Mochiko => &["mochiko", "もち子"],
        MascotId::Hau => &["hau", "雨晴はう"],
    };
    aliases.iter().any(|&alias| {
        if !matches!(alias, "hau" | "no7" | "no.7" | "no 7") {
            return name.contains(alias);
        }
        name.match_indices(alias).any(|(i, _)| {
            !name[..i].ends_with(|c: char| c.is_ascii_alphanumeric())
                && !name[i + alias.len()..].starts_with(|c: char| c.is_ascii_alphanumeric())
        })
    })
}

fn recognized(name: &str) -> bool {
    MascotId::ALL
        .into_iter()
        .any(|id| matches_character(name, id))
}

#[derive(Serialize)]
pub(crate) struct Candidate {
    source: &'static str,
    path: PathBuf,
    #[serde(skip)]
    hint: String,
}

type Candidates = HashMap<PathBuf, Candidate>;

pub(crate) fn discover(downloads: Option<&Path>) -> Vec<Candidate> {
    let mut found = Candidates::new();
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
    prioritize(found).into_iter().map(|(_, c)| c).collect()
}

// Reserve one match per character before filling from the ordered sources.
fn prioritize(found: Candidates) -> Vec<(PathBuf, Candidate)> {
    let mut found: Vec<_> = found.into_iter().collect();
    found.sort_by(|(_, a), (_, b)| {
        let rank = |c: &Candidate| match c.source {
            "fast-comment/models" => 0,
            "VTube Studio" => 1,
            _ => 2,
        };
        rank(a).cmp(&rank(b)).then_with(|| a.path.cmp(&b.path))
    });
    if found.len() > LIMIT {
        let mut keep = vec![false; found.len()];
        let mut remaining = LIMIT;
        for id in MascotId::ALL {
            if let Some(i) = found
                .iter()
                .position(|(_, c)| matches_character(&c.hint, id))
            {
                if !keep[i] {
                    keep[i] = true;
                    remaining -= 1;
                }
            }
        }
        for slot in keep.iter_mut().filter(|slot| !**slot).take(remaining) {
            *slot = true;
        }
        let mut mask = keep.into_iter();
        found.retain(|_| mask.next().unwrap());
    }
    found
}

fn detect_app_models(found: &mut Candidates, root: &Path) {
    const SOURCE: &str = "fast-comment/models";

    if root.ancestors().any(|p| reject_link(p).is_err()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    let mut folders = 0;
    for entry in entries.take(256).flatten() {
        let path = entry.path();
        let filename = entry.file_name();
        let name = filename.to_string_lossy().to_ascii_lowercase();
        if name.ends_with(".psd") || name.ends_with(".model3.json") || name.ends_with(".zip") {
            add(found, SOURCE, root, Path::new(&filename));
        }
        if folders >= 16 || !reject_link(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        folders += 1;
        let Ok(files) = std::fs::read_dir(&path) else {
            continue;
        };
        for file in files.take(64).flatten() {
            let filename = file.file_name();
            let name = filename.to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".psd") || name.ends_with(".model3.json") || name.ends_with(".zip") {
                add(
                    found,
                    SOURCE,
                    root,
                    &Path::new(&entry.file_name()).join(filename),
                );
            }
        }
    }
}

// Only inspect likely standing-image folders one level below Downloads.
fn detect_downloads(found: &mut Candidates, root: &Path) {
    if root.ancestors().any(|p| reject_link(p).is_err()) {
        return;
    }
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    scan_downloads(found, root, entries);
}

fn scan_downloads(
    found: &mut Candidates,
    root: &Path,
    entries: impl Iterator<Item = std::io::Result<std::fs::DirEntry>>,
) {
    let mut folders = 0;
    for entry in entries.take(4096).flatten() {
        let name = entry.file_name().to_string_lossy().to_ascii_lowercase();
        if !name.contains("立ち絵") && !recognized(&name) {
            continue;
        }
        let path = entry.path();
        let Ok(meta) = reject_link(&path) else {
            continue;
        };
        if meta.is_dir() && folders < 32 {
            folders += 1;
            let Ok(files) = std::fs::read_dir(&path) else {
                continue;
            };
            for file in files.take(64).flatten() {
                if file
                    .path()
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("psd") || e.eq_ignore_ascii_case("zip"))
                {
                    add(
                        found,
                        "Downloads",
                        root,
                        &Path::new(&entry.file_name()).join(file.file_name()),
                    );
                }
            }
        } else if meta.is_file() && (name.ends_with(".psd") || name.ends_with(".zip")) {
            add(found, "Downloads", root, Path::new(&entry.file_name()));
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

fn add(found: &mut Candidates, source: &'static str, root: &Path, relative: &Path) {
    let Some(parent) = relative.parent().and_then(|dir| checked_dir(root, dir)) else {
        return;
    };
    let Some(name) = relative.file_name() else {
        return;
    };
    let path = parent.join(name);
    if path.to_str().is_some() && reject_link(&path).is_ok_and(|meta| meta.is_file()) {
        // On Windows, canonicalization returns the filesystem's spelling for case aliases.
        let key = path.canonicalize().unwrap_or_else(|_| path.clone());
        found.entry(key).or_insert_with(|| Candidate {
            source,
            path,
            hint: relative.to_string_lossy().to_ascii_lowercase(),
        });
    }
}

fn detect_studio(found: &mut Candidates, library: &Path) {
    if library.ancestors().any(|path| reject_link(path).is_err()) {
        return;
    }
    let Some(root) = checked_dir(library, Path::new(STEAM)) else {
        return;
    };
    add(found, "VTube Studio", &root, Path::new(ZUNDAMON));
    let Ok(dirs) = std::fs::read_dir(&root) else {
        return;
    };
    for dir in dirs.take(256).flatten() {
        let folder = dir.path();
        if !reject_link(&folder).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&folder) else {
            continue;
        };
        for file in files.take(64).flatten() {
            let filename = file.file_name();
            let name = filename.to_string_lossy().to_ascii_lowercase();
            if name.ends_with(".model3.json") && recognized(&name) {
                add(
                    found,
                    "VTube Studio",
                    &root,
                    &Path::new(&dir.file_name()).join(filename),
                );
            }
        }
    }
}

fn detect_steam(found: &mut Candidates, steam: impl IntoIterator<Item = PathBuf>) {
    let paths = regex::Regex::new(r#""path"\s*"([^"]+)""#).unwrap();
    let mut libraries = std::collections::HashSet::new();
    let mut scan = |library: &Path| {
        if libraries.insert(library.to_owned()) {
            detect_studio(found, library);
            // Keep memory bounded even for many Steam libraries.
            if found.len() > LIMIT {
                *found = prioritize(std::mem::take(found)).into_iter().collect();
            }
        }
    };
    for dir in steam {
        scan(&dir);
        if let Ok(data) = read(&dir, "steamapps/libraryfolders.vdf", MIB) {
            for pair in paths
                .captures_iter(&String::from_utf8_lossy(&data))
                .take(64)
            {
                let path = PathBuf::from(pair[1].replace("\\\\", "\\"));
                if path.is_absolute() && (cfg!(unix) || !pair[1].starts_with(['\\', '/'])) {
                    scan(&path);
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
        let mut found = Candidates::new();
        detect_steam(&mut found, [root.to_owned()]);
        assert_eq!(found.len(), 1);
        assert_eq!(found.values().next().unwrap().path, model);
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
        let mut found = Candidates::new();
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
            let mut found = Candidates::new();
            detect_steam(&mut found, [temp.path().to_owned()]);
            found
        };
        assert_eq!(scan().len(), 5);
        for i in 0..10 {
            fs::write(dir.join(format!("metan{i}.model3.json")), "")?;
        }
        assert_eq!(scan().len(), 15);
        Ok(())
    }

    #[test]
    fn detects_studio_model_once_through_path_aliases() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path().join(STEAM);
        let relative = Path::new("Zundamon/Zundamon.model3.json");
        let model = root.join(relative);
        fs::create_dir_all(model.parent().unwrap())?;
        fs::write(&model, "")?;

        let mut found = Candidates::new();
        detect_studio(&mut found, temp.path());
        assert_eq!(found.len(), 1);

        // Exercise an alias on case-sensitive filesystems too.
        let alias = root.join("Zundamon/..");
        add(&mut found, "VTube Studio", &alias, relative);
        assert_eq!(found.len(), 1);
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
            "pack/archive.zip",
            "pack/variant.PsD",
            "pack/variant.Model3.Json",
        ];
        for name in expected.into_iter().chain([
            "notes.txt",
            "portrait.psd.bak",
            "pack/nested/hidden.psd",
            "pack/nested/hidden.model3.json",
        ]) {
            fs::write(root.join(name), "")?;
        }

        let mut found = Candidates::new();
        detect_app_models(&mut found, &root);
        assert_eq!(found.len(), expected.len());
        for name in expected {
            assert!(found
                .values()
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

        let mut found = Candidates::new();
        detect_app_models(&mut found, &root);
        serde_json::to_string(&found.values().collect::<Vec<_>>())?;
        assert_eq!(found.len(), 1);
        assert_eq!(found.values().next().unwrap().path, valid);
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

        let mut found = Candidates::new();
        detect_app_models(&mut found, &temp.path().join("linked-models"));
        detect_app_models(&mut found, &temp.path().join("linked-install/models"));
        assert!(found.is_empty());
        detect_app_models(&mut found, &root);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found.values().next().unwrap().path,
            root.join("portrait.psd")
        );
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
        let mut found = Candidates::new();
        detect_downloads(&mut found, temp.path());
        assert_eq!(found.len(), 1);
        assert_eq!(found.values().next().unwrap().path, dir.join("a.PSD"));
        Ok(())
    }

    #[test]
    fn downloads_scan_folders_with_asset_extensions() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for folder in ["HAU.zip", "METAN.PSD"] {
            let folder = root.join(folder);
            fs::create_dir(&folder)?;
            fs::write(folder.join("model.psd"), "")?;
        }

        let mut found = Candidates::new();
        detect_downloads(&mut found, root);
        assert_eq!(found.len(), 2);
        for relative in ["HAU.zip/model.psd", "METAN.PSD/model.psd"] {
            assert!(found.values().any(|c| c.path == root.join(relative)));
        }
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

        let mut found = Candidates::new();
        scan_downloads(&mut found, root, entries.into_iter().map(Ok));
        assert_eq!(found.len(), 1);
        assert_eq!(found.values().next().unwrap().path, model);
        Ok(())
    }

    #[test]
    fn downloads_keep_each_character_and_skip_false_matches() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for name in [
            "ずんだもん",
            "METAN",
            "つむぎ",
            "ゆかり",
            "No.7",
            "ずん子",
            "MOCHIKO",
            "HAU",
        ] {
            fs::write(root.join(format!("{name}.Zip")), "")?;
            let folder = root.join(name);
            fs::create_dir_all(folder.join("nested"))?;
            fs::write(folder.join("model.PSD"), "")?;
            fs::write(folder.join("nested/model.zip"), "")?;
        }
        for bad in [
            "exhaust.psd",
            "piano7.zip",
            "no.77.zip",
            "hau1.zip",
            "もち子.psd.bak",
        ] {
            fs::write(root.join(bad), "")?;
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(root.join("HAU.Zip"), root.join("hau-link.zip"))?;
        let mut found = Candidates::new();
        detect_downloads(&mut found, root);
        assert_eq!(found.len(), 16);
        for id in MascotId::ALL {
            assert_eq!(
                found
                    .values()
                    .filter(|c| matches_character(&c.hint, id))
                    .count(),
                2
            );
        }
        for name in [
            "no7",
            "no 7",
            "ナンバーセブン",
            "zunko",
            "もち子",
            "雨晴はう",
        ] {
            assert!(recognized(&format!("v2_{name}.zip")));
        }
        let models = root.join("models");
        fs::create_dir(&models)?;
        for i in 0..40 {
            fs::write(models.join(format!("{i:02}.zip")), "")?;
        }
        detect_app_models(&mut found, &models);
        detect_downloads(&mut found, root);
        let result = prioritize(found);
        assert_eq!(result.len(), 32);
        assert_eq!(result[23].1.path, models.join("23.zip"));
        for id in MascotId::ALL {
            assert!(result.iter().any(|(_, c)| matches_character(&c.hint, id)));
        }
        Ok(())
    }

    #[test]
    fn downloads_folder_budget_does_not_hide_direct_files() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        for i in 0..34 {
            let folder = temp.path().join(format!("立ち絵{i}"));
            fs::create_dir(&folder)?;
            fs::write(folder.join("model.ZIP"), "")?;
        }
        let last = temp.path().join("HAU.PSD");
        fs::write(&last, "")?;
        let mut entries = fs::read_dir(temp.path())?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(|e| e.path() == last);
        let mut found = Candidates::new();
        scan_downloads(&mut found, temp.path(), entries.into_iter().map(Ok));
        assert_eq!(found.len(), 33);
        assert!(prioritize(found).iter().any(|(_, c)| c.path == last));
        Ok(())
    }
}
