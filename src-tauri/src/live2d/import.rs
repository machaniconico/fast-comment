use super::{bounded, hash, manifest, read, reject_link, MIB};
use anyhow::{ensure, Context, Result};
use std::{
    borrow::Cow,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

pub(super) const SINGLE: u64 = 64 * MIB;
const TOTAL: u64 = 256 * MIB;
const PSD_HEADER_LEN: usize = 26;
const ZIP_UTF8_FLAG: u16 = 1 << 11;
const AMBIGUOUS_PSD: &str = "PSD が複数あります。個別に選択してください";

struct PsdCandidate {
    path: PathBuf,
    size: u64,
    auxiliary: bool,
}

#[derive(Default)]
struct Candidates {
    live: Option<PathBuf>,
    psds: Vec<PsdCandidate>,
}

impl Candidates {
    fn add(&mut self, path: PathBuf, size: u64) -> Result<()> {
        let name = path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        if name.ends_with(".model3.json") {
            ensure!(
                self.live.replace(path).is_none(),
                "モデルが複数あります。展開して個別に選択してください"
            );
        } else if name.ends_with(".psd") {
            self.psds.push(PsdCandidate {
                path,
                size,
                auxiliary: name.starts_with(['@', '＠']),
            });
        }
        Ok(())
    }

    fn select(mut self) -> Result<PathBuf> {
        if let Some(path) = self.live {
            return Ok(path);
        }
        match self.psds.len() {
            0 => anyhow::bail!("model3.json または .psd がありません"),
            1 => return Ok(self.psds.pop().unwrap().path),
            _ => {}
        }

        ensure!(
            self.psds
                .iter()
                .all(|candidate| (PSD_HEADER_LEN as u64..=SINGLE).contains(&candidate.size)),
            AMBIGUOUS_PSD
        );

        let mut main = None;
        let mut largest_auxiliary = 0;
        for candidate in self.psds {
            if candidate.auxiliary {
                largest_auxiliary = largest_auxiliary.max(candidate.size);
            } else {
                ensure!(main.replace(candidate).is_none(), AMBIGUOUS_PSD);
            }
        }
        let main = main.context(AMBIGUOUS_PSD)?;
        ensure!(
            largest_auxiliary
                .checked_mul(4)
                .is_some_and(|minimum| main.size >= minimum),
            AMBIGUOUS_PSD
        );
        Ok(main.path)
    }
}

fn folder(dir: &Path) -> Result<PathBuf> {
    let mut candidates = Candidates::default();
    let mut stack = vec![(dir.to_owned(), 0)];
    let mut count = 0;
    while let Some((dir, depth)) = stack.pop() {
        for entry in fs::read_dir(dir)? {
            count += 1;
            ensure!(count <= 1024, "フォルダ内の項目が多すぎます");
            let path = entry?.path();
            let name = path.file_name().unwrap().to_string_lossy();
            if name == "__MACOSX" || name.starts_with("._") {
                continue;
            }
            let meta = reject_link(&path)?;
            if meta.is_dir() {
                ensure!(depth < 16, "フォルダの階層が深すぎます");
                stack.push((path, depth + 1));
            } else if meta.is_file() {
                candidates.add(path, meta.len())?;
            }
        }
    }
    candidates.select()
}

fn parse_psd(name: &str, data: &[u8]) -> Result<manifest::Model> {
    ensure!(
        data.starts_with(b"8BPS") && data.len() >= 6,
        "PSD ヘッダが不正です"
    );
    let version = u16::from_be_bytes([data[4], data[5]]);
    ensure!(version != 2, "PSB は未対応です。PSD 形式で保存してください");
    ensure!(
        version == 1 && data.len() >= PSD_HEADER_LEN,
        "PSD バージョンまたはヘッダが不正です"
    );
    Ok(manifest::Model {
        id: uuid::Uuid::new_v4().to_string(),
        name: name[..name.len() - 4].into(),
        kind: manifest::ModelKind::Psd,
        psd: Some(name.into()),
        model3: String::new(),
        moc: String::new(),
        textures: vec![],
        files: [(name.into(), String::new())].into(),
    })
}

fn extract(source: &Path, dir: &Path) -> Result<PathBuf> {
    let mut zip = zip::ZipArchive::new(fs::File::open(source)?)?;
    let mut remaining = TOTAL;
    let mut candidates = Candidates::default();
    let mut count = 0;
    let mut seen = std::collections::HashSet::new();
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let raw_name = entry.name_raw();
        let name = if raw_name.is_ascii() || entry.flags().as_u16() & ZIP_UTF8_FLAG != 0 {
            Cow::Borrowed(
                std::str::from_utf8(raw_name).context("ZIP の UTF-8 ファイル名が不正です")?,
            )
        } else {
            // フラグなしの CP932 名は UTF-8 としても有効な場合があり、0x5C も文字の一部になりうる。
            encoding_rs::SHIFT_JIS
                .decode_without_bom_handling_and_without_replacement(raw_name)
                .or_else(|| std::str::from_utf8(raw_name).ok().map(Cow::Borrowed))
                .context("ZIP の CP932 / UTF-8 ファイル名が不正です")?
        };
        crate::template_import::check_entry_kind(&entry, &name).map_err(anyhow::Error::msg)?;
        if let Some(directory) = name.strip_suffix('/') {
            manifest::safe_path(directory)?;
            continue;
        }
        manifest::safe_path(&name)?;
        count += 1;
        ensure!(
            count <= 512 && seen.insert(name.to_lowercase()),
            "ファイル数超過または重複があります"
        );
        let limit = remaining.min(SINGLE);
        ensure!(
            entry.size() <= limit,
            "ZIP の展開サイズが上限を超えています"
        );
        if name.starts_with("__MACOSX/")
            || name
                .rsplit('/')
                .next()
                .is_some_and(|file| file.starts_with("._"))
            || manifest::asset(&name).is_err()
        {
            // 読み飛ばすファイルも申告された展開サイズを合計に含める。
            remaining -= entry.size();
            continue;
        }
        let path = dir.join(name.as_ref());
        let bytes = bounded(entry, limit)?;
        let size = bytes.len() as u64;
        remaining -= size;
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(&path)?.write_all(&bytes)?;
        candidates.add(path, size)?;
    }
    candidates.select()
}

pub(super) fn register(root: &Path, path: &Path) -> Result<String> {
    ensure!(path.is_absolute(), "絶対パスを指定してください");
    for parent in path.ancestors().skip(1) {
        reject_link(parent)?;
    }
    let meta = reject_link(path)?;
    ensure!(
        meta.is_dir() || (meta.is_file() && meta.len() <= TOTAL),
        "ファイル形式またはサイズが不正です"
    );
    let mut models = manifest::list(root)?;
    let base = root.join("models");
    super::ensure_directory(root, "models")?;
    let staging = tempfile::tempdir_in(&base)?;
    let unpacked;
    let source = if meta.is_dir() {
        folder(path)?
    } else if path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("zip"))
    {
        unpacked = tempfile::tempdir_in(&base)?;
        extract(path, unpacked.path())?
    } else {
        path.to_owned()
    };
    let dir = source.parent().context("モデルフォルダーがありません")?;
    let name = source
        .file_name()
        .and_then(|s| s.to_str())
        .context("モデル名が不正です")?;
    let lower = name.to_ascii_lowercase();
    ensure!(
        lower.ends_with(".model3.json") || lower.ends_with(".psd"),
        "フォルダ、ZIP、.model3.json または .psd を指定してください"
    );
    let document = read(dir, name, SINGLE)?;
    let mut model = if lower.ends_with(".psd") {
        parse_psd(name, &document)?
    } else {
        manifest::parse(name, &document)?
    };
    let mut remaining = TOTAL;
    for (rel, digest) in &mut model.files {
        let asset;
        let bytes = if rel == name {
            &document
        } else {
            asset = read(dir, rel, SINGLE.min(remaining))
                .with_context(|| format!("参照を読み込めません: {rel}"))?;
            &asset
        };
        remaining = remaining
            .checked_sub(bytes.len() as u64)
            .context("合計サイズを超えています")?;
        let path = staging.path().join(rel);
        fs::create_dir_all(path.parent().unwrap())?;
        fs::File::create_new(path)?.write_all(bytes)?;
        *digest = hash(bytes);
    }
    let id = model.id.clone();
    let dest = base.join(&id);
    fs::rename(staging.path(), &dest)?;
    models.push(model);
    if let Err(error) = manifest::save(root, &models) {
        let _ = fs::remove_dir_all(dest);
        return Err(error);
    }
    Ok(id)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Cursor;
    pub(crate) fn archive(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        for (name, data) in files {
            zip.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            zip.write_all(data).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }
    pub(crate) fn fixture(root: &Path) -> Result<String> {
        let path = root.join("model.zip");
        fs::write(
            &path,
            archive(&[
                (
                    "model/a.model3.json",
                    br#"{"Version":3,"FileReferences":{"Moc":"a.moc3","Textures":["tex/a.png"]}}"#,
                ),
                ("model/a.moc3", b"moc"),
                ("model/tex/a.png", b"png"),
            ]),
        )?;
        register(root, &path)
    }
    #[test]
    fn zip_and_direct_import() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let id = fixture(root)?;
        assert_eq!(manifest::list(root)?[0].files["tex/a.png"], hash(b"png"));
        register(root, &root.join("models").join(id).join("a.model3.json"))?;
        assert_eq!(manifest::list(root)?.len(), 2);
        Ok(())
    }
    #[test]
    fn skips_unrelated_files_and_macos_metadata() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let path = root.join("sample.zip");
        let extras = [
            "ReadMe.txt",
            "m/zundamon.cmo3",
            "m/.DS_Store",
            "m/preview.jpg",
            "__MACOSX/m/._a.model3.json",
            "__MACOSX/m/a.model3.json",
            "m/._a.model3.json",
        ];
        let mut files: Vec<(&str, &[u8])> = vec![
            (
                "m/a.model3.json",
                br#"{"Version":3,"FileReferences":{"Moc":"a.moc3","Textures":["tex/a.png"]}}"#,
            ),
            ("m/a.moc3", b"moc"),
            ("m/tex/a.png", b"png"),
        ];
        files.extend(extras.iter().map(|&name| (name, b"extra".as_slice())));
        fs::write(&path, archive(&files))?;
        let unpacked = tempfile::tempdir()?;
        extract(&path, unpacked.path())?;
        for name in extras {
            assert!(!unpacked.path().join(name).try_exists()?, "{name}");
        }
        register(root, &path)?;
        let models = manifest::list(root)?;
        assert_eq!(models.len(), 1);
        assert_eq!(
            models[0]
                .files
                .keys()
                .map(String::as_str)
                .collect::<Vec<_>>(),
            ["a.moc3", "a.model3.json", "tex/a.png"]
        );
        Ok(())
    }

    #[test]
    fn rejects_links_oversized_and_unsupported_assets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("bad.zip");
        let mut zip = zip::ZipWriter::new(Cursor::new(vec![]));
        zip.add_symlink("x.txt", "outside", zip::write::SimpleFileOptions::default())?;
        fs::write(&path, zip.finish()?.into_inner())?;
        assert!(register(temp.path(), &path)
            .unwrap_err()
            .to_string()
            .contains("シンボリック"));
        for (texture, expected) in [
            ("x.exe", "参照形式が不正です: x.exe"),
            ("missing.png", "参照を読み込めません: missing.png"),
        ] {
            let document = serde_json::json!({
                "Version": 3,
                "FileReferences": {"Moc": "a.moc3", "Textures": [texture]}
            })
            .to_string();
            fs::write(
                &path,
                archive(&[
                    ("a.model3.json", document.as_bytes()),
                    ("a.moc3", b"moc"),
                    ("x.exe", b"x"),
                ]),
            )?;
            let error = register(temp.path(), &path).unwrap_err();
            assert!(error.to_string().contains(expected), "{error}");
        }
        assert!(bounded(Cursor::new(b"12345"), 4).is_err());
        assert!(manifest::list(temp.path())?.is_empty());
        Ok(())
    }

    #[test]
    fn rejects_traversal() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("bad.zip");
        fs::write(&path, archive(&[("__MACOSX/../x.txt", b"x")]))?;
        assert!(register(temp.path(), &path)
            .unwrap_err()
            .to_string()
            .contains("相対パス"));
        assert!(manifest::parse(
            "a.model3.json",
            br#"{"Version":3,"FileReferences":{"Moc":"../x.moc3","Textures":["a.png"]}}"#
        )
        .is_err());
        Ok(())
    }

    pub(crate) const PSD: &[u8] = b"8BPS\0\x01\0\0\0\0\0\0\0\x03\0\0\0\x01\0\0\0\x01\0\x08\0\x03";

    fn sized_psd(size: usize) -> Vec<u8> {
        let mut bytes = PSD.to_vec();
        bytes.resize(size, 0);
        bytes
    }

    fn sources(root: &Path, files: &[(&str, &[u8])]) -> Result<[PathBuf; 2]> {
        let dir = root.join("source");
        fs::create_dir(&dir)?;
        for (name, data) in files {
            let path = dir.join(name);
            fs::create_dir_all(path.parent().unwrap())?;
            fs::write(path, data)?;
        }
        let zip = root.join("source.zip");
        fs::write(&zip, archive(files))?;
        Ok([dir, zip])
    }

    fn assert_registered_psd(root: &Path, source: &Path, name: &str, data: &[u8]) -> Result<()> {
        let count = manifest::list(root)?.len();
        let id = register(root, source)?;
        let mut models = manifest::list(root)?;
        assert_eq!(models.len(), count + 1);
        let model = models.pop().unwrap();
        assert_eq!(model.id, id);
        assert_eq!(model.kind, manifest::ModelKind::Psd);
        assert_eq!(model.psd.as_deref(), Some(name));
        assert_eq!(model.files.len(), 1);
        assert_eq!(model.files[name], hash(data));
        let dir = root.join("models").join(id);
        assert_eq!(fs::read_dir(&dir)?.count(), 1);
        assert_eq!(fs::read(dir.join(name))?, data);
        Ok(())
    }

    fn assert_rejected(root: &Path, source: &Path, expected: &str) -> Result<()> {
        let count = manifest::list(root)?.len();
        let error = register(root, source).unwrap_err();
        assert_eq!(error.to_string(), expected, "{}", source.display());
        assert_eq!(manifest::list(root)?.len(), count);
        Ok(())
    }

    #[test]
    fn selects_main_psd_at_exactly_four_times_in_either_order() -> Result<()> {
        let main = sized_psd(104);
        let mut files = [
            ("@pack/main.psd", main.as_slice()),
            ("@arm.psd", PSD),
            ("parts/＠edit.PSD", PSD),
        ];
        for _ in 0..2 {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            for source in sources(root, &files)? {
                assert_registered_psd(root, &source, "main.psd", &main)?;
            }
            let mut candidates = Candidates::default();
            for (name, data) in files {
                candidates.add(name.into(), data.len() as u64)?;
            }
            assert_eq!(candidates.select()?, Path::new("@pack/main.psd"));
            files.reverse();
        }
        Ok(())
    }

    #[test]
    fn selects_mochiko_psd_with_distribution_name_and_sizes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let name = "もち子さん_デフォルメ立ち絵.psd";
        let main = sized_psd(45_359_614);
        let auxiliary = sized_psd(1_985_899);
        for source in sources(root, &[(name, &main), ("＠差分.psd", &auxiliary)])? {
            assert_registered_psd(root, &source, name, &main)?;
        }
        Ok(())
    }

    #[test]
    fn rejects_ambiguous_psds_in_zip_and_folder() -> Result<()> {
        let near = sized_psd(27);
        let below = sized_psd(103);
        let large = sized_psd(104);
        let larger_auxiliary = sized_psd(27);
        let cases: &[&[(&str, &[u8])]] = &[
            &[("a.psd", PSD), ("b.PSD", PSD)],
            &[("main.psd", &near), ("@arm.psd", PSD)],
            &[("main.psd", &below), ("@arm.psd", PSD)],
            &[
                ("main.psd", &large),
                ("@arm.psd", PSD),
                ("＠edit.psd", &larger_auxiliary),
            ],
            &[("@main.psd", &large), ("＠edit.PSD", PSD)],
            &[
                ("main.psd", &large),
                ("other@edit.psd", PSD),
                ("@arm.psd", PSD),
            ],
        ];
        for files in cases {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            for source in sources(root, files)? {
                assert_rejected(root, &source, AMBIGUOUS_PSD)?;
            }
        }
        Ok(())
    }

    #[test]
    fn selects_a_single_auxiliary_psd_and_ignores_other_extensions() -> Result<()> {
        for name in ["@arm.psd", "＠edit.PSD"] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            for source in sources(root, &[(name, PSD), ("draft.psb", PSD), ("image.png", PSD)])? {
                assert_registered_psd(root, &source, name, PSD)?;
            }
        }
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for source in sources(root, &[("draft.psb", PSD), ("other.psd.json", PSD)])? {
            assert_rejected(root, &source, "model3.json または .psd がありません")?;
        }
        Ok(())
    }

    #[test]
    fn checks_every_psd_candidate_size() -> Result<()> {
        let main = sized_psd(104);
        for size in [0, PSD_HEADER_LEN - 1] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            for source in sources(root, &[("main.psd", &main), ("@arm.psd", &PSD[..size])])? {
                assert_rejected(root, &source, AMBIGUOUS_PSD)?;
            }
        }

        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let main = sized_psd(SINGLE as usize);
        let [dir, zip] = sources(root, &[("main.psd", &main), ("@arm.psd", PSD)])?;
        for source in [&dir, &zip] {
            assert_registered_psd(root, source, "main.psd", &main)?;
        }

        let oversized = sized_psd(SINGLE as usize + 1);
        fs::write(dir.join("@arm.psd"), &oversized)?;
        fs::write(
            &zip,
            archive(&[("main.psd", PSD), ("@arm.psd", &oversized)]),
        )?;
        assert_rejected(root, &dir, AMBIGUOUS_PSD)?;
        assert_rejected(root, &zip, "ZIP の展開サイズが上限を超えています")?;
        Ok(())
    }

    #[test]
    fn validates_only_the_selected_psd_header() -> Result<()> {
        let mut main = sized_psd(104);
        let mut auxiliary = [0; PSD_HEADER_LEN];
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        for source in sources(root, &[("main.psd", &main), ("@arm.psd", &auxiliary)])? {
            assert_registered_psd(root, &source, "main.psd", &main)?;
        }

        auxiliary.copy_from_slice(PSD);
        for (signature, version, expected) in [
            (b"XXXX", 1, "PSD ヘッダが不正です"),
            (b"8BPS", 2, "PSB は未対応です。PSD 形式で保存してください"),
            (b"8BPS", 3, "PSD バージョンまたはヘッダが不正です"),
        ] {
            let temp = tempfile::tempdir()?;
            let root = temp.path();
            main[..4].copy_from_slice(signature);
            main[5] = version;
            for source in sources(root, &[("main.psd", &main), ("@arm.psd", &auxiliary)])? {
                assert_rejected(root, &source, expected)?;
            }
        }
        Ok(())
    }

    #[test]
    fn counts_skipped_zip_entries_toward_total_limit() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let zip = root.join("source.zip");
        let padding = vec![0; SINGLE as usize];
        let main = sized_psd(104);
        let remainder = padding.len() - main.len() - PSD.len();
        let mut files = [
            ("ignored1.txt", padding.as_slice()),
            ("ignored2.txt", padding.as_slice()),
            ("__MACOSX/ignored.psd", padding.as_slice()),
            ("._ignored.psd", &padding[..remainder]),
            ("main.psd", main.as_slice()),
            ("@arm.psd", PSD),
        ];
        fs::write(&zip, archive(&files))?;
        assert_registered_psd(root, &zip, "main.psd", &main)?;
        files[3].1 = &padding[..remainder + 1];
        fs::write(&zip, archive(&files))?;
        assert_rejected(root, &zip, "ZIP の展開サイズが上限を超えています")?;
        Ok(())
    }

    #[test]
    fn imports_psd_with_unflagged_cp932_name() -> Result<()> {
        check_unflagged_psd("ABCD.psd", b"\x95\x5c\x8f\xee.psd", "表情.psd")
    }

    #[test]
    fn prefers_unflagged_cp932_even_when_valid_utf8() -> Result<()> {
        let raw = b"\xc2\x95\x5c.psd";
        assert!(std::str::from_utf8(raw).is_ok());
        check_unflagged_psd("ABC.psd", raw, "ﾂ表.psd")
    }

    #[test]
    fn falls_back_to_utf8_for_invalid_unflagged_cp932() -> Result<()> {
        check_unflagged_psd("ABC.psd", "あ.psd".as_bytes(), "あ.psd")
    }

    fn check_unflagged_psd(placeholder: &str, raw_name: &[u8], expected: &str) -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let path = root.join("cp932.zip");
        // Replace the ASCII name in both headers, keeping the UTF-8 flag unset.
        assert_eq!(placeholder.len(), raw_name.len());
        let mut bytes = archive(&[(placeholder, PSD)]);
        let offsets: Vec<_> = bytes
            .windows(placeholder.len())
            .enumerate()
            .filter_map(|(offset, name)| (name == placeholder.as_bytes()).then_some(offset))
            .collect();
        assert_eq!(offsets.len(), 2);
        for offset in offsets {
            bytes[offset..offset + raw_name.len()].copy_from_slice(raw_name);
        }
        let mut zip = zip::ZipArchive::new(Cursor::new(&bytes))?;
        let entry = zip.by_index_raw(0)?;
        assert_eq!(entry.flags().as_u16() & ZIP_UTF8_FLAG, 0);
        assert_eq!(entry.name_raw(), raw_name);
        fs::write(&path, &bytes)?;

        let id = register(root, &path)?;
        let model = manifest::list(root)?.pop().unwrap();
        assert_eq!(model.kind, manifest::ModelKind::Psd);
        assert_eq!(model.psd.as_deref(), Some(expected));
        assert_eq!(model.files[expected], hash(PSD));
        assert_eq!(fs::read(root.join("models").join(id).join(expected))?, PSD);
        Ok(())
    }

    #[test]
    fn psd_sources_and_precedence() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let dir = root.join("素材");
        fs::create_dir(&dir)?;
        let name = "春日部つむぎ立ち絵素材.psd";
        let path = dir.join(name);
        fs::write(&path, PSD)?;
        let zip = root.join("素材.zip");
        fs::write(&zip, archive(&[(&format!("素材/{name}"), PSD)]))?;
        for source in [&path, &dir, &zip] {
            let id = register(root, source)?;
            let model = manifest::list(root)?.pop().unwrap();
            assert_eq!(model.kind, manifest::ModelKind::Psd);
            assert_eq!(model.psd.as_deref(), Some(name));
            assert!(model.model3.is_empty() && model.moc.is_empty() && model.textures.is_empty());
            assert_eq!(model.files[name], hash(PSD));
            assert_eq!(fs::read(root.join("models").join(id).join(name))?, PSD);
        }
        fs::write(dir.join("b.PSD"), PSD)?;
        assert!(register(root, &dir).is_err());
        fs::write(&zip, archive(&[("a.psd", PSD), ("b.PSD", PSD)]))?;
        assert!(register(root, &zip).is_err());
        let live = br#"{"Version":3,"FileReferences":{"Moc":"a.moc3","Textures":["a.png"]}}"#;
        let mut files = vec![
            ("a.model3.json", live.as_slice()),
            ("a.moc3", b"moc"),
            ("a.png", b"png"),
            ("a.psd", b""),
            ("b.PSD", PSD),
        ];
        fs::write(&zip, archive(&files))?;
        for (name, data) in &files {
            fs::write(dir.join(name), data)?;
        }
        for source in [&dir, &zip] {
            register(root, source)?;
            let model = manifest::list(root)?.pop().unwrap();
            assert_eq!(model.kind, manifest::ModelKind::Live2d);
            assert_eq!(model.files.len(), 3);
        }
        files.push(("b.model3.json", live));
        fs::write(dir.join("b.model3.json"), live)?;
        fs::write(&zip, archive(&files))?;
        for source in [&dir, &zip] {
            assert_rejected(
                root,
                source,
                "モデルが複数あります。展開して個別に選択してください",
            )?;
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_model_descriptor_even_with_selectable_psds() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let main = sized_psd(104);
        for source in sources(
            root,
            &[
                ("a.model3.json", b"{}"),
                ("main.psd", &main),
                ("@arm.psd", PSD),
            ],
        )? {
            assert_rejected(root, &source, "model3.json の形式が不正です")?;
        }
        Ok(())
    }

    #[test]
    fn rejects_bad_psd() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("bad.psd");
        for bytes in [b"8BPS\0\x02", b"8BPS\0\x03", b"XXXX\0\x01", b"8BPS\0\x01"] {
            fs::write(&path, bytes)?;
            let error = register(temp.path(), &path).unwrap_err();
            if bytes[5] == 2 {
                assert!(error.to_string().contains("PSB"));
            }
        }
        fs::write(&path, PSD)?;
        fs::OpenOptions::new()
            .write(true)
            .open(&path)?
            .set_len(SINGLE + 1)?;
        assert!(register(temp.path(), &path).is_err());
        assert!(manifest::list(temp.path())?.is_empty());
        Ok(())
    }
}
