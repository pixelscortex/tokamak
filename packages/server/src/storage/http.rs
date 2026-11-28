use super::{Error, FileRecord, Progress, UploadLease, UploadState, now, random_id, unlink};
use crate::Server;
use axum::{
    body::Body,
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{io, path::Path, sync::Arc};
use tokio::{
    fs::{self, File, OpenOptions},
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};
use tokio_util::{io::ReaderStream, task::TaskTracker};

pub(crate) const UPLOAD: &str = "/storage/uploads/{token}";
pub(crate) const FILE: &str = "/storage/files/{id}";
const SNIFF_BYTES: usize = 8192;

pub(crate) async fn post(
    server: Arc<Server>,
    uploads: &TaskTracker,
    token: String,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let lease = match server.claim_upload(token).await {
        Ok(lease) => lease,
        Err(error) => return storage_error(error),
    };
    // Keep draining or settling the admitted body when Hyper drops the request
    // future. In particular, a lost response cannot interrupt publication.
    match uploads.spawn(upload(server, lease, headers, body)).await {
        Ok(response) => response,
        Err(error) => internal(error),
    }
}

async fn upload(
    server: Arc<Server>,
    lease: UploadLease,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let record = &lease.record;
    let part = server.storage_folder.part(&record.id);
    let length =
        header_str(&headers, header::CONTENT_LENGTH).and_then(|value| value.parse::<u64>().ok());
    let mut progress = Progress {
        received: 0,
        length: length.filter(|length| *length <= i64::MAX as u64),
        state: UploadState::Open,
    };
    let result = receive(
        &lease,
        &part,
        &headers,
        body,
        length,
        &mut progress.received,
    )
    .await;
    let file = match result {
        Ok(file) => file,
        Err(error) => {
            let response = match error {
                UploadError::TooLarge | UploadError::WrongType => {
                    progress.state = UploadState::Failed;
                    progress.received = 0;
                    discard(&part).await;
                    let status = match error {
                        UploadError::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
                        _ => StatusCode::UNSUPPORTED_MEDIA_TYPE,
                    };
                    status.into_response()
                }
                UploadError::Interrupted => StatusCode::BAD_REQUEST.into_response(),
                UploadError::AlreadyStarted => return StatusCode::CONFLICT.into_response(),
                UploadError::Removed => {
                    discard(&part).await;
                    return StatusCode::GONE.into_response();
                }
                UploadError::Io(error) => {
                    progress.state = UploadState::Failed;
                    // A failed write may have persisted only part of the chunk.
                    progress.received = fs::metadata(&part).await.map_or(0, |meta| meta.len());
                    internal(error)
                }
            };
            return settle(&server, &record.id, &part, progress, response).await;
        }
    };
    let blob = server.storage_folder.blob(&file.id);
    if let Err(error) = fs::rename(&part, &blob).await {
        progress.state = UploadState::Failed;
        return settle(&server, &record.id, &part, progress, internal(error)).await;
    }

    let id = file.id.clone();
    if let Err(error) = server.finish_upload(&record.id, file).await {
        discard(&blob).await;
        progress.state = UploadState::Failed;
        progress.received = 0;
        return settle(&server, &record.id, &part, progress, storage_error(error)).await;
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        json!({ "id": id }).to_string(),
    )
        .into_response()
}

enum UploadError {
    TooLarge,
    WrongType,
    Interrupted,
    AlreadyStarted,
    Removed,
    Io(io::Error),
}

impl From<io::Error> for UploadError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

async fn receive(
    lease: &UploadLease,
    part: &Path,
    headers: &HeaderMap,
    body: Body,
    length: Option<u64>,
    received: &mut u64,
) -> Result<FileRecord, UploadError> {
    let record = &lease.record;
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(part)
        .await
    {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            return Err(UploadError::AlreadyStarted);
        }
        result => result?,
    };
    if length.is_some_and(|length| length > record.rules.max_size) {
        return Err(UploadError::TooLarge);
    }
    let mut hash = Sha256::new();
    let mut prefix = Vec::with_capacity(SNIFF_BYTES);
    let mut chunks = body.into_data_stream();
    loop {
        // Opening the part is outside this select: cancelling an in-flight
        // filesystem open could create it after the cleanup already ran.
        let chunk = tokio::select! {
            biased;
            _ = lease.cancelled.cancelled() => return Err(UploadError::Removed),
            chunk = chunks.next() => chunk,
        };
        let Some(chunk) = chunk else {
            break;
        };
        let Ok(chunk) = chunk else {
            file.flush().await?;
            return Err(UploadError::Interrupted);
        };
        if chunk.len() as u64 > record.rules.max_size - *received {
            file.flush().await?;
            return Err(UploadError::TooLarge);
        }
        file.write_all(&chunk).await?;
        *received += chunk.len() as u64;
        hash.update(&chunk);
        let sniff = (SNIFF_BYTES - prefix.len()).min(chunk.len());
        prefix.extend_from_slice(&chunk[..sniff]);
    }
    file.flush().await?;
    if length.is_some_and(|length| length != *received) {
        return Err(UploadError::Interrupted);
    }

    let content_type = infer::get(&prefix).map_or_else(
        || {
            header_str(headers, header::CONTENT_TYPE)
                .and_then(|value| value.parse::<mime_guess::Mime>().ok())
                .map_or_else(
                    || "application/octet-stream".into(),
                    |mime| mime.to_string(),
                )
        },
        |sniffed| sniffed.mime_type().into(),
    );
    if !accepts(&record.rules.accept, &content_type) {
        return Err(UploadError::WrongType);
    }
    file.sync_all().await?;
    Ok(FileRecord {
        id: random_id()?,
        plugin: record.rules.plugin.clone(),
        field: record.rules.field.clone(),
        path: record.rules.path.clone(),
        name: record.rules.name.clone().or_else(|| {
            let value = headers.get("x-file-name")?;
            std::str::from_utf8(value.as_bytes())
                .ok()
                .map(str::to_owned)
        }),
        content_type,
        size: *received,
        sha256: format!("{:x}", hash.finalize()),
        created_at: now(),
    })
}

fn accepts(patterns: &[String], content_type: &str) -> bool {
    let essence = content_type.split(';').next().unwrap_or(content_type);
    patterns.is_empty()
        || patterns.iter().any(|pattern| {
            pattern == "*/*"
                || essence.eq_ignore_ascii_case(pattern)
                || pattern.strip_suffix("/*").is_some_and(|kind| {
                    essence
                        .split_once('/')
                        .is_some_and(|(actual, _)| actual.eq_ignore_ascii_case(kind))
                })
        })
}

async fn settle(
    server: &Server,
    id: &str,
    part: &Path,
    progress: Progress,
    response: Response,
) -> Response {
    match server.record_upload_progress(id, progress).await {
        Ok(()) => response,
        Err(Error::Gone) => {
            discard(part).await;
            StatusCode::GONE.into_response()
        }
        Err(error) => storage_error(error),
    }
}

async fn discard(path: &Path) {
    if let Err(error) = unlink(path).await {
        eprintln!("Could not discard storage file {}: {error}", path.display());
    }
}

pub(crate) async fn get(server: &Server, id: &str, method: Method, headers: HeaderMap) -> Response {
    let record = match server.storage_file(id).await {
        Ok(Some(record)) => record,
        Ok(None) => return StatusCode::NOT_FOUND.into_response(),
        Err(error) => return storage_error(error),
    };
    let mut file = match File::open(server.storage_folder.blob(id)).await {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return StatusCode::NOT_FOUND.into_response();
        }
        Err(error) => return internal(error),
    };
    let mut response = Response::builder()
        .header(header::CONTENT_TYPE, record.content_type)
        .header(
            header::CONTENT_DISPOSITION,
            disposition(record.name.as_deref()),
        )
        .header(header::ACCEPT_RANGES, "bytes")
        .header(header::ETAG, format!("\"{}\"", record.sha256))
        .header(
            header::CACHE_CONTROL,
            "private, max-age=31536000, immutable",
        )
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, "sandbox")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "Accept-Ranges, Content-Disposition, Content-Range, ETag",
        );
    let (start, len) = if headers.contains_key(header::RANGE) {
        let mut ranges = headers.get_all(header::RANGE).iter();
        let range = ranges
            .next()
            .and_then(|value| value.to_str().ok())
            .and_then(|value| byte_range(value, record.size));
        match range.filter(|_| ranges.next().is_none()) {
            Some((start, end)) => {
                response = response.status(StatusCode::PARTIAL_CONTENT).header(
                    header::CONTENT_RANGE,
                    format!("bytes {start}-{end}/{}", record.size),
                );
                (start, end - start + 1)
            }
            None => {
                return (
                    StatusCode::RANGE_NOT_SATISFIABLE,
                    [
                        (header::CONTENT_RANGE, format!("bytes */{}", record.size)),
                        (header::ACCEPT_RANGES, "bytes".into()),
                    ],
                )
                    .into_response();
            }
        }
    } else {
        (0, record.size)
    };
    let body = if method == Method::HEAD || len == 0 {
        Body::empty()
    } else {
        if start != 0
            && let Err(error) = file.seek(io::SeekFrom::Start(start)).await
        {
            return internal(error);
        }
        Body::from_stream(ReaderStream::new(file.take(len)))
    };
    response
        .header(header::CONTENT_LENGTH, len)
        .body(body)
        .unwrap_or_else(internal)
}

fn byte_range(value: &str, size: u64) -> Option<(u64, u64)> {
    let (unit, range) = value.split_once('=')?;
    if size == 0 || !unit.eq_ignore_ascii_case("bytes") || range.contains(',') {
        return None;
    }
    let (start, end) = range.trim().split_once('-')?;
    if start.is_empty() {
        let suffix = decimal(end)?;
        return (suffix != 0).then(|| (size.saturating_sub(suffix), size - 1));
    }
    let start = decimal(start)?;
    let end = if end.is_empty() {
        size - 1
    } else {
        decimal(end)?.min(size - 1)
    };
    (start <= end).then_some((start, end))
}

fn decimal(value: &str) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    value.bytes().try_fold(0_u64, |number, digit| {
        digit.is_ascii_digit().then(|| {
            number
                .saturating_mul(10)
                .saturating_add(u64::from(digit - b'0'))
        })
    })
}

fn disposition(name: Option<&str>) -> String {
    let Some(name) = name else {
        return "attachment".into();
    };
    // Do not let an uploaded name inject parameters, paths or response headers.
    let fallback: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let encoded = percent_encoding::utf8_percent_encode(name, percent_encoding::NON_ALPHANUMERIC);
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{encoded}")
}

fn header_str(headers: &HeaderMap, name: impl header::AsHeaderName) -> Option<&str> {
    headers.get(name)?.to_str().ok()
}

fn storage_error(error: Error) -> Response {
    match error {
        Error::PathTaken | Error::UploadStarted => StatusCode::CONFLICT.into_response(),
        Error::Gone => StatusCode::GONE.into_response(),
        Error::Service(crate::Error::Closed | crate::Error::Overloaded) => {
            StatusCode::SERVICE_UNAVAILABLE.into_response()
        }
        other => internal(other),
    }
}

fn internal(error: impl std::fmt::Display) -> Response {
    eprintln!("File storage: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
