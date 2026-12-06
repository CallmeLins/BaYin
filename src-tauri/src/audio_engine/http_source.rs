use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use symphonia::core::io::MediaSource;
use log::error;
use crate::source::cache::StreamRevision;

const PRE_BUFFER: usize = 128 * 1024; // 128 KB pre-buffer before playback starts
const READ_CHUNK: usize = 64 * 1024; // 64 KB per network read
const MAX_MEMORY_WINDOW: usize = 8 * 1024 * 1024; // 8 MB sliding window
const WINDOW_TRIM_TARGET: usize = 4 * 1024 * 1024; // Trim to 4 MB when over limit

/// Safely lock a mutex, panicking on poisoned lock with a descriptive message
fn safe_lock<'a, T>(mutex: &'a Mutex<T>, name: &str) -> MutexGuard<'a, T> {
    mutex.lock().unwrap_or_else(|e| {
        error!("Mutex '{}' was poisoned: {}", name, e);
        e.into_inner()
    })
}

/// Safely wait on a condvar, returning the guard or panicking on failure
fn safe_wait<'a, T>(cvar: &Condvar, guard: MutexGuard<'a, T>, name: &str) -> MutexGuard<'a, T> {
    cvar.wait(guard).unwrap_or_else(|e| {
        error!("Condvar wait for '{}' was poisoned: {}", name, e);
        e.into_inner()
    })
}

/// 从 `Content-Range: bytes 100-999/1000` 里取文件总长。
/// `bytes */1000` 同样适用；`*` 或头缺失时返回 `None`。
fn content_range_total(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get("content-range")?.to_str().ok()?;
    let total = value.rsplit('/').next()?.trim();
    if total == "*" {
        return None;
    }
    total.parse().ok()
}

fn resource_id(url: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(url.as_bytes()))
}

fn response_revision(response: &reqwest::blocking::Response) -> Option<StreamRevision> {
    let etag = response.headers().get(reqwest::header::ETAG)?.to_str().ok()?;
    let opaque = etag.strip_prefix('"')?.strip_suffix('"')?;
    if opaque.contains('"') {
        return None;
    }
    Some(StreamRevision {
        etag: etag.to_owned(),
        resource: resource_id(response.url().as_str()),
    })
}

fn range_start(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    let value = headers.get(reqwest::header::CONTENT_RANGE)?.to_str().ok()?;
    let (span, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let (start, end) = span.split_once('-')?;
    let start = start.parse::<u64>().ok()?;
    let end = end.parse::<u64>().ok()?;
    (start <= end && (total == "*" || end < total.parse::<u64>().ok()?)).then_some(start)
}

/// Shared state between the download thread and the reader.
struct StreamBuffer {
    /// Sliding in-memory window of data.
    data: Vec<u8>,
    /// Byte offset in the remote file that data[0] corresponds to.
    data_start: u64,
    /// Start offset of this cache segment in the remote file.
    segment_start: u64,
    /// Total bytes downloaded and written to cache (end offset).
    downloaded_end: u64,
    /// Temp cache file for reading (audio thread).
    cache_file: Option<std::fs::File>,
    /// Path to the temp cache file for cleanup.
    cache_path: Option<String>,
    /// True when the download thread has finished (EOF or error).
    done: bool,
    /// If the download thread hit an error.
    error: Option<String>,
    /// Set to true to signal the download thread to stop.
    abort: bool,
}

impl Drop for StreamBuffer {
    fn drop(&mut self) {
        // Close the file handle first, then delete
        self.cache_file.take();
        if let Some(ref path) = self.cache_path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

impl StreamBuffer {
    fn fill_window_from_cache(&mut self, offset: u64) -> io::Result<()> {
        let file_offset = offset
            .checked_sub(self.segment_start)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset before segment start"))?;
        let available = self.downloaded_end.saturating_sub(offset);
        let read_len = available.min(MAX_MEMORY_WINDOW as u64) as usize;

        let cache = self
            .cache_file
            .as_mut()
            .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "no cache file"))?;

        cache.seek(SeekFrom::Start(file_offset))?;

        let mut buf = vec![0u8; read_len];
        let mut total = 0usize;
        while total < read_len {
            match cache.read(&mut buf[total..]) {
                Ok(0) => break,
                Ok(n) => total += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        buf.truncate(total);

        self.data = buf;
        self.data_start = offset;
        Ok(())
    }
}

/// HTTP streaming source for symphonia.
///
/// A background thread downloads data continuously and writes to a disk cache.
/// The audio thread reads from a sliding in-memory window, falling back to the
/// disk cache on seek.
pub struct HttpStreamSource {
    url: String,
    client: reqwest::blocking::Client,
    /// Shared buffer written by download thread, read by audio thread.
    buf: Arc<(Mutex<StreamBuffer>, Condvar)>,
    /// Current read position within the logical stream.
    position: u64,
    /// Total content length, 0 if unknown.
    content_length: u64,
    /// Handle to the background download thread.
    _download_thread: Option<thread::JoinHandle<()>>,
    /// 可选 Range 稀疏缓存身份 (server_id, song_id)。有值时下载字节写透到进程级缓存。
    cache_key: Option<(String, String)>,
    revision: Option<StreamRevision>,
}

/// Create a temp cache file and return (write_handle, read_handle, path).
fn create_temp_cache_file() -> Result<(std::fs::File, std::fs::File, String), String> {
    let dir = std::env::temp_dir();
    let name = format!(
        "bayin-stream-{:x}.cache",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    );
    let path = dir.join(&name);
    let path_str = path.to_string_lossy().to_string();
    let write_file = std::fs::File::create(&path)
        .map_err(|e| format!("Failed to create cache file: {}", e))?;
    let read_file = std::fs::OpenOptions::new()
        .read(true)
        .open(&path)
        .map_err(|e| format!("Failed to open cache file for reading: {}", e))?;
    Ok((write_file, read_file, path_str))
}

impl HttpStreamSource {
    /// 打开 HTTP 流（无认证头，保持原行为）
    #[allow(dead_code)]
    pub fn open(url: &str) -> Result<Self, String> {
        Self::open_with_headers(url, None, None)
    }

    /// 打开 HTTP 流，可附带额外请求头（如 WebDAV Basic Auth）。
    ///
    /// `cache`：可选的 `(server_id, song_id)`，用于把播放下载的字节写透到
    /// 进程级 Range 稀疏缓存（A5）；None 时维持原临时缓存行为，不落持久缓存。
    pub fn open_with_headers(
        url: &str,
        headers: Option<&[(String, String)]>,
        cache: Option<&(String, String)>,
    ) -> Result<Self, String> {
        let mut builder = crate::utils::http::blocking_client_builder_for(url);
        if let Some(h) = headers {
            if !h.is_empty() {
                let mut map = reqwest::header::HeaderMap::new();
                for (k, v) in h {
                    if let (Ok(kv), Ok(hv)) = (
                        reqwest::header::HeaderName::from_bytes(k.as_bytes()),
                        reqwest::header::HeaderValue::from_str(v),
                    ) {
                        map.insert(kv, hv);
                    }
                }
                builder = builder.default_headers(map);
            }
        }
        let client = builder.build().map_err(|e| format!("Failed to create HTTP client: {}", e))?;

        // 先看磁盘上有没有「从 0 起连续」的缓存前缀（A5 读取侧）。
        // 有就直接拿它当本地数据源，只为剩余部分发一次 Range，而不是整首重下。
        if let Some((sid, uid)) = cache {
            if let Some((file, prefix, revision)) = crate::source::cache::range_cache_prefix_file(sid, uid) {
                // 前缀连预缓冲都盖不住就没必要费这次探测。
                if prefix >= PRE_BUFFER as u64 {
                    if let Some(result) = Self::open_from_cached_prefix(url, &client, file, prefix, cache, revision) {
                        return result;
                    }
                }
            }
        }

        let resp = client
            .get(url)
            .send()
            .map_err(|e| format!("HTTP request failed: {}", e))?;

        let status = resp.status().as_u16();
        if status != 200 && !(status == 206 && range_start(resp.headers()) == Some(0)) {
            log::warn!(
                "[HttpStream] 打开 {} 失败，状态码 {}",
                url.chars().take(120).collect::<String>(),
                status
            );
            return Err(format!("HTTP request failed with status {}", status));
        }

        let revision = response_revision(&resp);
        let content_length = content_range_total(resp.headers()).unwrap_or_else(|| resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0));

        let (write_handle, read_handle, cache_path) = create_temp_cache_file()?;

        let shared = Arc::new((
            Mutex::new(StreamBuffer {
                data: Vec::with_capacity(512 * 1024),
                data_start: 0,
                segment_start: 0,
                downloaded_end: 0,
                cache_file: Some(read_handle),
                cache_path: Some(cache_path),
                done: false,
                error: None,
                abort: false,
            }),
            Condvar::new(),
        ));

        // Spawn background download thread
        let handle =
            Self::spawn_download(shared.clone(), resp, Some(write_handle), cache.cloned(), 0);

        // Wait until we have enough data for probing, or download finishes
        {
            let (lock, cvar) = &*shared;
            let mut buf = safe_lock(&lock, "stream_buffer");
            while buf.data.len() < PRE_BUFFER && !buf.done && buf.error.is_none() {
                buf = safe_wait(&cvar, buf, "stream_buffer");
            }
            if let Some(ref e) = buf.error {
                return Err(format!("Download error during pre-buffer: {}", e));
            }
        }

        Ok(Self {
            url: url.to_string(),
            client,
            buf: shared,
            position: 0,
            content_length,
            _download_thread: Some(handle),
            cache_key: cache.cloned(),
            revision,
        })
    }

    /// Spawn a thread that reads from `resp`, writes to cache file, and appends to the shared buffer.
    ///
    /// `start_offset`: 该 response 数据流对应的**绝对文件偏移**（初始播放=0；
    /// 断点续传/seek 重开时为该段起始偏移），用于把收到的字节写透到持久缓存。
    /// `cache_key`: 可选 `(server_id, song_id)`，None 时不写透。
    fn spawn_download(
        shared: Arc<(Mutex<StreamBuffer>, Condvar)>,
        mut resp: reqwest::blocking::Response,
        mut cache: Option<std::fs::File>,
        cache_key: Option<(String, String)>,
        start_offset: u64,
    ) -> thread::JoinHandle<()> {
        let cache_identity = cache_key.zip(response_revision(&resp));
        thread::Builder::new()
            .name("http-stream-dl".into())
            .spawn(move || {
                let mut tmp = vec![0u8; READ_CHUNK];
                // 当前下载写入的绝对偏移（写透持久缓存用）。
                let mut abs_offset = start_offset;
                loop {
                    // Check abort
                    {
                        let buf = safe_lock(&shared.0, "shared_buffer");
                        if buf.abort {
                            return;
                        }
                    }

                    match resp.read(&mut tmp) {
                        Ok(0) => {
                            let mut buf = safe_lock(&shared.0, "shared_buffer");
                            buf.done = true;
                            shared.1.notify_all();
                            return;
                        }
                        Ok(n) => {
                            // Write to cache file first (outside mutex for perf)
                            if let Some(ref mut f) = cache {
                                if let Err(e) = f.write_all(&tmp[..n]) {
                                    let mut buf = safe_lock(&shared.0, "shared_buffer");
                                    buf.error = Some(format!("Cache write error: {}", e));
                                    buf.done = true;
                                    shared.1.notify_all();
                                    return;
                                }
                            }

                            // 写透到进程级 Range 稀疏缓存（A5，尽力而为、失败静默）。
                            if let Some(((ref sid, ref uid), ref revision)) = cache_identity {
                                crate::source::cache::range_cache_write(
                                    sid,
                                    uid,
                                    abs_offset,
                                    &tmp[..n],
                                    revision,
                                );
                            }
                            abs_offset += n as u64;

                            let mut buf = safe_lock(&shared.0, "shared_buffer");
                            if buf.abort {
                                return;
                            }
                            if buf.data_start + buf.data.len() as u64 != buf.downloaded_end {
                                buf.data_start = buf.downloaded_end;
                                buf.data.clear();
                            }
                            buf.data.extend_from_slice(&tmp[..n]);
                            buf.downloaded_end += n as u64;

                            // Trim window if too large (discard already-read front)
                            if buf.data.len() > MAX_MEMORY_WINDOW {
                                let trim = buf.data.len() - WINDOW_TRIM_TARGET;
                                buf.data.drain(..trim);
                                buf.data_start += trim as u64;
                            }

                            shared.1.notify_all();
                        }
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            let mut buf = safe_lock(&shared.0, "shared_buffer");
                            buf.error = Some(e.to_string());
                            buf.done = true;
                            shared.1.notify_all();
                            return;
                        }
                    }
                }
            })
            .expect("Failed to spawn download thread")
    }

    /// 用磁盘缓存的连续前缀替代「从 0 全量下载」。
    ///
    /// 三种结局：
    /// - `None`：缓存前缀帮不上忙（服务器忽略 Range、或探测请求失败），调用方退回原路径；
    /// - `Some(Ok)`：已建立可播放的源——整首都在本地时连下载线程都不启动；
    /// - `Some(Err)`：确定性的失败（临时文件创建失败等）。
    ///
    fn open_from_cached_prefix(
        url: &str,
        client: &reqwest::blocking::Client,
        cached: std::fs::File,
        prefix: u64,
        cache_key: Option<&(String, String)>,
        revision: StreamRevision,
    ) -> Option<Result<Self, String>> {
        let resp = match client
            .get(url)
            .header("Range", format!("bytes={}-", prefix))
            .header(reqwest::header::IF_RANGE, &revision.etag)
            .send()
        {
            Ok(r) => r,
            // 探测失败不该让播放失败——退回原来的完整 GET。
            Err(_) => return None,
        };

        if response_revision(&resp).as_ref() != Some(&revision) {
            return None;
        }
        let status = resp.status().as_u16();
        let total = content_range_total(resp.headers());
        let remaining = resp
            .headers()
            .get("content-length")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0);

        if status == 416 && resp.headers().get(reqwest::header::CONTENT_RANGE)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("bytes */"))
            .and_then(|value| value.parse::<u64>().ok()) == Some(prefix)
        {
            let shared = Arc::new((
                Mutex::new(StreamBuffer {
                    data: Vec::with_capacity(512 * 1024),
                    data_start: 0,
                    segment_start: 0,
                    downloaded_end: prefix,
                    cache_file: Some(cached),
                    // 关键：这个句柄指向持久缓存。若沿用临时文件语义，
                    // StreamBuffer::Drop 会把用户攒下的缓存删掉。
                    cache_path: None,
                    done: true,
                    error: None,
                    abort: false,
                }),
                Condvar::new(),
            ));
            return Some(Ok(Self {
                url: url.to_string(),
                client: client.clone(),
                buf: shared,
                position: 0,
                content_length: prefix,
                _download_thread: None,
                cache_key: cache_key.cloned(),
                revision: Some(revision),
            }));
        }

        if status != 206 || range_start(resp.headers()) != Some(prefix) {
            return None;
        }

        // 还剩一段：把前缀拷进临时文件，从 prefix 接着下。
        let (mut write_handle, read_handle, cache_path) = match create_temp_cache_file() {
            Ok(v) => v,
            Err(e) => return Some(Err(e)),
        };
        {
            use std::io::{copy, Seek, SeekFrom};
            let mut src = cached;
            let copied = src.seek(SeekFrom::Start(0))
                .and_then(|_| copy(&mut src.take(prefix), &mut write_handle));
            if !matches!(copied, Ok(bytes) if bytes == prefix) {
                drop(write_handle);
                drop(read_handle);
                let _ = std::fs::remove_file(&cache_path);
                return None;
            }
        }

        let shared = Arc::new((
            Mutex::new(StreamBuffer {
                data: Vec::with_capacity(512 * 1024),
                data_start: prefix,
                segment_start: 0,
                downloaded_end: prefix,
                cache_file: Some(read_handle),
                cache_path: Some(cache_path),
                done: false,
                error: None,
                abort: false,
            }),
            Condvar::new(),
        ));

        let handle = Self::spawn_download(
            shared.clone(),
            resp,
            Some(write_handle),
            cache_key.cloned(),
            prefix,
        );

        {
            let (lock, cvar) = &*shared;
            let mut buf = safe_lock(&lock, "stream_buffer");
            while buf.data.len() < PRE_BUFFER && !buf.done && buf.error.is_none() {
                buf = safe_wait(&cvar, buf, "stream_buffer");
            }
            if let Some(ref e) = buf.error {
                return Some(Err(format!("Download error during pre-buffer: {}", e)));
            }
        }

        Some(Ok(Self {
            url: url.to_string(),
            client: client.clone(),
            buf: shared,
            position: 0,
            content_length: total.unwrap_or(prefix.saturating_add(remaining)),
            _download_thread: Some(handle),
            cache_key: cache_key.cloned(),
            revision: Some(revision),
        }))
    }

    /// Abort current download, handle seek by either reusing cache or making a new Range request.
    fn reopen_from(&mut self, offset: u64) -> io::Result<()> {
        let result = self.replace_download(offset);
        if let Err(err) = &result {
            let (lock, cvar) = &*self.buf;
            let mut buf = safe_lock(lock, "stream_buffer");
            buf.error = Some(err.to_string());
            buf.done = true;
            cvar.notify_all();
        }
        result
    }

    fn replace_download(&mut self, offset: u64) -> io::Result<()> {
        let (can_use_cache, old_segment_start, old_downloaded_end, old_done, old_cache_path): (bool, u64, u64, bool, Option<String>) = {
            let mut buf = safe_lock(&self.buf.0, "stream_buffer");
            buf.abort = true;
            (
                buf.error.is_none() && buf.cache_path.is_some() && offset >= buf.segment_start && offset < buf.downloaded_end,
                buf.segment_start,
                buf.downloaded_end,
                buf.done,
                buf.cache_path.clone(),
            )
        };

        if let Some(handle) = self._download_thread.take() {
            let _ = handle.join();
        }

        if can_use_cache {
            let path = old_cache_path
                .ok_or_else(|| io::Error::new(io::ErrorKind::Other, "missing cache path"))?;

            // Open cache file: one handle for reading, one for appending new data
            let read_file = std::fs::OpenOptions::new()
                .read(true)
                .open(&path)
                .map_err(|e| io::Error::new(io::ErrorKind::Other, format!("Failed to open cache for read: {}", e)))?;

            let shared = Arc::new((
                Mutex::new(StreamBuffer {
                    data: Vec::with_capacity(512 * 1024),
                    data_start: offset,
                    segment_start: old_segment_start,
                    downloaded_end: old_downloaded_end,
                    cache_file: Some(read_file),
                    cache_path: None,
                    done: old_done,
                    error: None,
                    abort: false,
                }),
                Condvar::new(),
            ));

            // Fill in-memory window from cache
            {
                let mut buf = safe_lock(&shared.0, "shared_buffer");
                buf.fill_window_from_cache(offset)?;
            }

            // Resume download from where we left off (if we haven't finished)
            let handle = if !old_done && (self.content_length == 0 || old_downloaded_end < self.content_length) {
                let resp = self.request_range(old_downloaded_end)?;

                let status = resp.status().as_u16();
                if status != 206 || range_start(resp.headers()) != Some(old_downloaded_end) {
                    return Err(io::Error::other("Invalid response to audio resume request"));
                } else {
                    let append_file = std::fs::OpenOptions::new()
                        .write(true)
                        .append(true)
                        .open(&path)
                        .map_err(|err| io::Error::other(format!("Failed to open cache for append: {err}")))?;
                    append_file.set_len(old_downloaded_end - old_segment_start)?;
                    Some(Self::spawn_download(
                        shared.clone(),
                        resp,
                        Some(append_file),
                        self.cache_key.clone(),
                        old_downloaded_end,
                    ))
                }
            } else {
                safe_lock(&shared.0, "stream_buffer").done = true;
                None
            };

            safe_lock(&self.buf.0, "stream_buffer").cache_path.take();
            safe_lock(&shared.0, "stream_buffer").cache_path = Some(path);
            self.buf = shared;
            self._download_thread = handle;
            return Ok(());
        }

        // Can't reuse cache — make fresh Range request
        let resp = self.request_range(offset)?;

        let status = resp.status().as_u16();
        if status != 200 && !(status == 206 && range_start(resp.headers()) == Some(offset)) {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                format!("Range request returned status {}", status),
            ));
        }

        let actual_start = if status == 200 { 0 } else { offset };

        let (write_handle, read_handle, cache_path) = create_temp_cache_file()
            .map_err(|e| io::Error::new(io::ErrorKind::Other, e))?;

        let shared = Arc::new((
            Mutex::new(StreamBuffer {
                data: Vec::with_capacity(512 * 1024),
                data_start: actual_start,
                segment_start: actual_start,
                downloaded_end: actual_start,
                cache_file: Some(read_handle),
                cache_path: Some(cache_path),
                done: false,
                error: None,
                abort: false,
            }),
            Condvar::new(),
        ));

        let handle = Self::spawn_download(
            shared.clone(),
            resp,
            Some(write_handle),
            self.cache_key.clone(),
            actual_start,
        );

        // Wait for pre-buffer
        {
            let (lock, cvar) = &*shared;
            let mut buf = safe_lock(&lock, "stream_buffer");
            while buf.data.len() < PRE_BUFFER && !buf.done && buf.error.is_none() {
                buf = safe_wait(&cvar, buf, "stream_buffer");
            }
            if let Some(ref e) = buf.error {
                return Err(io::Error::new(io::ErrorKind::Other, e.clone() as String));
            }
        }

        self.buf = shared;
        self._download_thread = Some(handle);
        Ok(())
    }

    fn request_range(&self, offset: u64) -> io::Result<reqwest::blocking::Response> {
        let mut request = self.client.get(&self.url).header("Range", format!("bytes={offset}-"));
        if let Some(revision) = &self.revision {
            request = request.header(reqwest::header::IF_MATCH, &revision.etag);
        }
        let response = request.send().map_err(io::Error::other)?;
        if let Some(revision) = &self.revision {
            if response_revision(&response).as_ref() != Some(revision) {
                return Err(io::Error::other("Audio changed during playback"));
            }
        }
        Ok(response)
    }

    /// Reposition the in-memory window from the disk cache (no HTTP request).
    fn reposition_window_from_cache(&mut self, offset: u64) -> io::Result<()> {
        let mut buf = safe_lock(&self.buf.0, "stream_buffer");
        if offset < buf.segment_start || offset >= buf.downloaded_end {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "offset outside cached range",
            ));
        }
        buf.fill_window_from_cache(offset)
    }
}

impl Read for HttpStreamSource {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() || (self.content_length > 0 && self.position >= self.content_length) {
            return Ok(0);
        }

        loop {
            let shared = self.buf.clone();
            let (lock, cvar) = &*shared;
            let mut stream_buf = safe_lock(&lock, "stream_buffer");

            if stream_buf.abort {
                if let Some(ref error) = stream_buf.error {
                    return Err(io::Error::other(error.clone()));
                }
            }

            // Position before our segment — need reopen
            if self.position < stream_buf.segment_start {
                drop(stream_buf);
                self.reopen_from(self.position)?;
                continue;
            }

            // Position before window — try to fill from cache
            if self.position < stream_buf.data_start {
                if self.position >= stream_buf.downloaded_end {
                    return Ok(0);
                }
                drop(stream_buf);
                self.reposition_window_from_cache(self.position)?;
                continue;
            }

            let buf_end = stream_buf.data_start + stream_buf.data.len() as u64;

            // Position beyond window end
            if self.position >= buf_end {
                if self.position >= stream_buf.downloaded_end {
                    // Need to wait for download
                    while self.position >= stream_buf.data_start + stream_buf.data.len() as u64
                        && !stream_buf.done
                        && stream_buf.error.is_none()
                    {
                        stream_buf = safe_wait(&cvar, stream_buf, "stream_buffer");
                    }
                    if let Some(ref e) = stream_buf.error {
                        return Err(io::Error::new(io::ErrorKind::Other, e.clone() as String));
                    }
                    if self.position >= stream_buf.data_start + stream_buf.data.len() as u64 {
                        return Ok(0);
                    }
                } else {
                    // In downloaded range but beyond window — shift from cache
                    drop(stream_buf);
                    self.reposition_window_from_cache(self.position)?;
                    continue;
                }
            }

            // Read from buffer
            let buf_offset = (self.position - stream_buf.data_start) as usize;
            let available = stream_buf.data.len() - buf_offset;
            let to_copy = buf.len().min(available);
            buf[..to_copy].copy_from_slice(&stream_buf.data[buf_offset..buf_offset + to_copy]);
            self.position += to_copy as u64;
            return Ok(to_copy);
        }
    }
}

impl Seek for HttpStreamSource {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        let new_pos = match pos {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::End(offset) => {
                if self.content_length > 0 {
                    self.content_length as i64 + offset
                } else {
                    // Unknown length, wait for download to finish
                    let (lock, cvar) = &*self.buf;
                    let mut buf = safe_lock(&lock, "stream_buffer");
                    while !buf.done && buf.error.is_none() {
                        buf = safe_wait(&cvar, buf, "stream_buffer");
                    }
                    if let Some(ref error) = buf.error {
                        return Err(io::Error::other(error.clone()));
                    }
                    (buf.downloaded_end) as i64 + offset
                }
            }
            SeekFrom::Current(offset) => self.position as i64 + offset,
        };

        if new_pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "Seek to negative position",
            ));
        }

        let new_pos = new_pos as u64;

        let (segment_start, downloaded_end, is_done, failed_seek, buf_start, buf_end) = {
            let buf = safe_lock(&self.buf.0, "stream_buffer");
            (
                buf.segment_start,
                buf.downloaded_end,
                buf.done,
                buf.abort && buf.error.is_some(),
                buf.data_start,
                buf.data_start + buf.data.len() as u64,
            )
        };

        if failed_seek && (self.content_length == 0 || new_pos < self.content_length) {
            self.reopen_from(new_pos)?;
        } else if new_pos >= buf_start && new_pos < buf_end {
            // Within current window — no I/O needed
        } else if new_pos >= segment_start && new_pos < downloaded_end {
            // Within downloaded range — shift window from cache
            self.reposition_window_from_cache(new_pos)?;
        } else if new_pos >= downloaded_end && !is_done && new_pos > self.position {
            // Far forward seek — reopen with Range if gap is large
            let gap = new_pos.saturating_sub(downloaded_end);
            if gap > PRE_BUFFER as u64 {
                self.reopen_from(new_pos)?;
            }
        } else if new_pos < segment_start {
            // Seeking before our cache segment — need fresh download
            self.reopen_from(new_pos)?;
        }

        self.position = new_pos;
        Ok(self.position)
    }
}

impl Drop for HttpStreamSource {
    fn drop(&mut self) {
        let mut buf = safe_lock(&self.buf.0, "stream_buffer");
        buf.abort = true;
        // cache file cleanup is handled by StreamBuffer::Drop when Arc refcount reaches 0
    }
}

impl MediaSource for HttpStreamSource {
    fn is_seekable(&self) -> bool {
        true
    }

    fn byte_len(&self) -> Option<u64> {
        if self.content_length > 0 {
            Some(self.content_length)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::{HeaderMap, HeaderValue};

    fn headers_with(range: &'static str) -> HeaderMap {
        let mut map = HeaderMap::new();
        map.insert("content-range", HeaderValue::from_static(range));
        map
    }

    #[test]
    fn parses_total_from_content_range() {
        assert_eq!(content_range_total(&headers_with("bytes 100-999/1000")), Some(1000));
    }

    /// 416 响应没有数据段，总长以 `bytes */N` 的形式给出。
    #[test]
    fn parses_total_from_unsatisfied_range() {
        assert_eq!(content_range_total(&headers_with("bytes */1000")), Some(1000));
    }

    #[test]
    fn unknown_total_is_none() {
        assert_eq!(content_range_total(&headers_with("bytes 0-99/*")), None);
        assert_eq!(content_range_total(&HeaderMap::new()), None);
    }

    /// 无法解析的头部不该把播放带崩，只是拿不到总长。
    #[test]
    fn malformed_total_is_none() {
        assert_eq!(content_range_total(&headers_with("garbage")), None);
    }

    #[test]
    fn failed_range_seek_leaves_no_orphaned_reader() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/track", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            use std::io::BufRead;
            let (mut socket, _) = listener.accept().unwrap();
            let request: Vec<_> = io::BufReader::new(&mut socket).lines()
                .map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
            assert!(request.iter().any(|line| line.to_ascii_lowercase().starts_with("range: bytes=")));
            socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let mut source = HttpStreamSource {
            url,
            client: reqwest::blocking::Client::builder().timeout(std::time::Duration::from_secs(2)).build().unwrap(),
            buf: Arc::new((Mutex::new(StreamBuffer {
                data: Vec::new(), data_start: 0, segment_start: 0, downloaded_end: 0,
                cache_path: None, cache_file: None, done: false, error: None, abort: false,
            }), Condvar::new())),
            position: 0, content_length: 0, _download_thread: None, cache_key: None, revision: None,
        };
        assert!(source.seek(SeekFrom::Start(2 * PRE_BUFFER as u64)).is_err());
        assert!(safe_lock(&source.buf.0, "stream_buffer").done);
        let (sender, receiver) = std::sync::mpsc::channel();
        thread::spawn(move || {
            let read = source.read(&mut [0]).is_err();
            let seek = source.seek(SeekFrom::End(0)).is_err();
            sender.send((read, seek)).unwrap();
        });
        assert_eq!(receiver.recv_timeout(std::time::Duration::from_secs(2)).unwrap(), (true, true));
        server.join().unwrap();
    }

    #[test]
    fn resumes_only_matching_ranges_and_reads_the_prefix_first() {
        for (status, tag, span, expected) in [
            ("206 Partial Content", "old", "bytes 6-9/10", Some(b"prefixtail".as_slice())),
            ("206 Partial Content", "new", "bytes 6-9/10", None),
            ("206 Partial Content", "old", "bytes 5-8/10", None),
            ("416 Range Not Satisfiable", "old", "bytes */5", None),
            ("416 Range Not Satisfiable", "old", "bytes */6", Some(b"prefix".as_slice())),
        ] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/track", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                use std::io::BufRead;
                let (mut socket, _) = listener.accept().unwrap();
                let request: Vec<_> = io::BufReader::new(&mut socket).lines()
                    .map(Result::unwrap).take_while(|line| !line.is_empty()).collect();
                assert!(request.iter().any(|line| line.eq_ignore_ascii_case("range: bytes=6-")));
                assert!(request.iter().any(|line| line.eq_ignore_ascii_case("if-range: \"old\"")));
                let body = if status.starts_with("206") { "tail" } else { "" };
                write!(socket, "HTTP/1.1 {status}\r\nETag: \"{tag}\"\r\nContent-Range: {span}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            });
            let (mut writer, reader, path) = create_temp_cache_file().unwrap();
            writer.write_all(b"prefix").unwrap();
            drop(writer);
            let revision = StreamRevision { etag: "\"old\"".into(), resource: resource_id(&url) };
            let result = HttpStreamSource::open_from_cached_prefix(
                &url, &reqwest::blocking::Client::new(), reader, 6, None, revision,
            );
            match expected {
                Some(expected) => {
                    let mut bytes = Vec::new();
                    result.unwrap().unwrap().read_to_end(&mut bytes).unwrap();
                    assert_eq!(bytes, expected);
                }
                None => assert!(result.is_none()),
            }
            server.join().unwrap();
            std::fs::remove_file(path).unwrap();
        }
    }
}
