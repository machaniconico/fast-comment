use super::{hash, import::SINGLE, manifest, read, reject_link, sdk};
use anyhow::{ensure, Context, Result};
use std::path::Path;
use tauri::http::{Method, Request, Response};

fn asset(root: &Path, path: &str) -> Result<(&'static str, Vec<u8>)> {
    if path == "sdk/core/live2dcubismcore.min.js" {
        return Ok(("application/javascript", sdk::script(root)?));
    }
    let (id, rel) = path
        .strip_prefix("models/")
        .and_then(|p| p.split_once('/'))
        .context("path")?;
    ensure!(manifest::valid_id(id), "id");
    manifest::asset(rel)?;
    let model = manifest::list(root)?
        .into_iter()
        .find(|m| m.id == id)
        .context("model")?;
    let data = read_asset(root, &model, rel, SINGLE)?;
    let mime = match rel
        .rsplit('.')
        .next()
        .unwrap()
        .to_ascii_lowercase()
        .as_str()
    {
        "json" => "application/json",
        "png" => "image/png",
        _ => "application/octet-stream",
    };
    Ok((mime, data))
}

pub(super) fn read_asset(
    root: &Path,
    model: &manifest::Model,
    rel: &str,
    limit: u64,
) -> Result<Vec<u8>> {
    let digest = model.files.get(rel).context("asset")?;
    let models = root.join("models");
    reject_link(&models)?;
    let data = read(&models.join(&model.id), rel, limit)?;
    ensure!(hash(&data) == *digest, "hash");
    Ok(data)
}

pub(crate) fn serve(
    root: Option<&Path>,
    request: Request<Vec<u8>>,
    dev: Option<&str>,
) -> Response<Vec<u8>> {
    let mut builder = Response::builder()
        .header("vary", "Origin")
        .header("x-content-type-options", "nosniff")
        .header("cache-control", "no-store");
    let origin = request
        .headers()
        .get("origin")
        .and_then(|o| o.to_str().ok());
    let Some(origin) = origin.filter(|o| {
        matches!(*o, "tauri://localhost" | "http://tauri.localhost") || Some(*o) == dev
    }) else {
        return builder.status(403).body(vec![]).unwrap();
    };
    builder = builder.header("access-control-allow-origin", origin);
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return builder
            .status(405)
            .header("allow", "GET, HEAD")
            .body(vec![])
            .unwrap();
    }
    let uri = request.uri().to_string();
    let path = uri
        .strip_prefix("live2d://localhost/")
        .or_else(|| uri.strip_prefix("http://live2d.localhost/"))
        .and_then(|s| percent_encoding::percent_decode_str(s).decode_utf8().ok());
    if let (Some(root), Some(path)) = (root, path) {
        if let Ok((mime, data)) = asset(root, &path) {
            return builder
                .header("content-type", mime)
                .header("content-length", data.len())
                .body(if request.method() == Method::HEAD {
                    vec![]
                } else {
                    data
                })
                .unwrap();
        }
    }
    builder.status(404).body(vec![]).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origin_method_and_assets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let id = super::super::import::tests::fixture(temp.path())?;
        let send = |method: &str, origin: &str, path: &str| {
            serve(
                Some(temp.path()),
                Request::builder()
                    .uri(path)
                    .method(method)
                    .header("origin", origin)
                    .body(vec![])
                    .unwrap(),
                Some("http://localhost:5173"),
            )
        };
        let url = format!("live2d://localhost/models/{id}/tex/a.png");
        let origin = "http://tauri.localhost";
        assert_eq!(send("GET", "https://bad.example", &url).status(), 403);
        assert_eq!(send("POST", origin, &url).status(), 405);
        for suffix in ["?x", "%00", "%5C", "%23", "/../a.png", "x"] {
            assert_eq!(send("GET", origin, &format!("{url}{suffix}")).status(), 404);
        }
        let response = send("GET", origin, &url);
        assert_eq!(response.status(), 200);
        assert_eq!(response.body(), b"png");
        assert_eq!(response.headers()["x-content-type-options"], "nosniff");
        let head = send(
            "HEAD",
            "tauri://localhost",
            &url.replace("live2d://localhost", "http://live2d.localhost"),
        );
        assert_eq!(head.status(), 200);
        assert!(head.body().is_empty());
        Ok(())
    }

    #[test]
    fn japanese_psd_url_and_integrity() -> Result<()> {
        use super::super::import::{register, tests::PSD};
        let temp = tempfile::tempdir()?;
        let root = temp.path();
        let name = "春日部つむぎ立ち絵素材.psd";
        let path = root.join(name);
        std::fs::write(&path, PSD)?;
        let id = register(root, &path)?;
        let encoded = percent_encoding::utf8_percent_encode(name, percent_encoding::CONTROLS);
        let send = |base: &str| {
            serve(
                Some(root),
                Request::builder()
                    .uri(format!("{base}/models/{id}/{encoded}"))
                    .header("origin", "http://tauri.localhost")
                    .body(vec![])
                    .unwrap(),
                None,
            )
        };
        for base in ["live2d://localhost", "http://live2d.localhost"] {
            let response = send(base);
            assert_eq!(response.status(), 200);
            assert_eq!(
                response.headers()["content-type"],
                "application/octet-stream"
            );
            assert_eq!(response.body().as_slice(), PSD);
        }
        std::fs::write(root.join("models").join(&id).join(name), b"modified")?;
        assert_eq!(send("live2d://localhost").status(), 404);
        Ok(())
    }
}
