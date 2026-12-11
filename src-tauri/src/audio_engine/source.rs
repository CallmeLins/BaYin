use std::fs::File;
use std::path::PathBuf;
use symphonia::core::io::MediaSource;
use url::Url;

use super::http_source::HttpStreamSource;

pub(crate) enum AudioSource {
    File(PathBuf),
    OpenFile { file: File, extension: Option<String> },
    Http { url: Url, headers: Option<Vec<(String, String)>>, cache: Option<(String, String)> },
}

impl AudioSource {
    pub fn http(url: String, headers: Option<Vec<(String, String)>>, cache: Option<(String, String)>) -> Result<Self, String> {
        let url = Url::parse(&url).map_err(|_| "Invalid audio URL")?;
        if !matches!(url.scheme(), "http" | "https") || url.host().is_none() {
            return Err("Only HTTP(S) audio URLs are supported".into());
        }
        Ok(Self::Http { url, headers, cache })
    }

    pub fn from_connector(info: crate::source::StreamPlayInfo, cache: (String, String)) -> Result<Self, String> {
        if info.url.is_empty() { return Err("Music source did not provide a playable location".into()); }
        if info.url.starts_with("http://") || info.url.starts_with("https://") {
            Self::http(info.url, info.headers, Some(cache))
        } else if !info.url.contains("://") {
            Ok(Self::File(info.url.into()))
        } else {
            Err("Unsupported connector audio location".into())
        }
    }

    pub fn granted(_app: &tauri::AppHandle, uri: &str) -> Result<Self, String> {
        let url = Url::parse(uri).map_err(|_| "Invalid granted audio resource")?;
        #[cfg(target_os = "android")]
        if url.scheme() == "content" {
            use tauri_plugin_fs::{FilePath, FsExt, OpenOptions};
            let mut options = OpenOptions::new();
            options.read(true);
            let file = _app.fs().open(FilePath::Url(url), options)
                .map_err(|err| format!("Cannot open granted audio resource: {err}"))?;
            return Ok(Self::OpenFile { file, extension: None });
        }
        if url.scheme() == "file" {
            let path = url.to_file_path().map_err(|_| "Invalid local file URL")?;
            let extension = extension(&path);
            let file = File::open(path).map_err(|err| format!("Cannot open granted audio file: {err}"))?;
            return Ok(Self::OpenFile { file, extension });
        }
        Err("This platform cannot open the given document URI".into())
    }

    pub fn open(self) -> Result<(Box<dyn MediaSource>, Option<String>), String> {
        match self {
            Self::File(path) => {
                let extension = extension(&path);
                let file = File::open(path).map_err(|err| format!("Cannot open audio file: {err}"))?;
                Ok((Box::new(file), extension))
            }
            Self::OpenFile { file, extension } => Ok((Box::new(file), extension)),
            Self::Http { url, headers, cache } => {
                let extension = extension(std::path::Path::new(url.path()));
                let stream = HttpStreamSource::open_with_headers(url.as_str(), headers.as_deref(), cache.as_ref())?;
                Ok((Box::new(stream), extension))
            }
        }
    }
}

fn extension(path: &std::path::Path) -> Option<String> {
    path.extension()?.to_str().map(str::to_owned)
}
