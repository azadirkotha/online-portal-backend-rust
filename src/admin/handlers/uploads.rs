use axum::{
    extract::{Multipart, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Extension, Json,
};
use rand::{distributions::Alphanumeric, Rng};
use serde_json::json;
use std::path::{Path, PathBuf};
use tokio::io::AsyncWriteExt;
use tower_sessions::Session;

use crate::admin::csrf;
use crate::admin::middleware::CurrentAdmin;
use crate::state::AppState;

const MAX_BYTES: usize = 5 * 1024 * 1024;

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({ "error": msg }))).into_response()
}

/// The file type is detected from the file's own bytes, never from the name the browser sends.
/// SVG is deliberately not allowed (it can carry scripts).
fn detect_extension(b: &[u8]) -> Option<&'static str> {
    if b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("jpg")
    } else if b.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        Some("png")
    } else if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") {
        Some("gif")
    } else if b.len() > 12 && &b[0..4] == b"RIFF" && &b[8..12] == b"WEBP" {
        Some("webp")
    } else {
        None
    }
}

fn random_name() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(28)
        .map(|c| (c as char).to_ascii_lowercase())
        .collect()
}

/// POST /media/upload  (multipart field `file`, header `X-CSRF-Token`) -> { "location": "/uploads/2026/10/xxxx.jpg" }
pub async fn upload_image(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    // Every signed-in dashboard user may upload (profile photos, logos, article photos); the route is
    // already behind the admin session guard, the CSRF token, the 5 MB limit and the file-type check.
    let _ = &admin;
    let token = headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf::verify(&session, token).await {
        return fail(StatusCode::FORBIDDEN, "Your session expired. Reload the page and try again.");
    }

    let mut data: Option<Vec<u8>> = None;
    loop {
        match multipart.next_field().await {
            Ok(Some(field)) => {
                if field.name() == Some("file") {
                    match field.bytes().await {
                        Ok(b) => {
                            data = Some(b.to_vec());
                            break;
                        }
                        Err(_) => return fail(StatusCode::BAD_REQUEST, "The upload could not be read (is it larger than 5 MB?)."),
                    }
                }
            }
            Ok(None) => break,
            Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid upload (is it larger than 5 MB?)."),
        }
    }

    let Some(bytes) = data else { return fail(StatusCode::BAD_REQUEST, "No file was sent.") };
    if bytes.is_empty() {
        return fail(StatusCode::BAD_REQUEST, "The file is empty.");
    }
    if bytes.len() > MAX_BYTES {
        return fail(StatusCode::PAYLOAD_TOO_LARGE, "Images can be at most 5 MB.");
    }
    let Some(ext) = detect_extension(&bytes) else {
        return fail(StatusCode::UNSUPPORTED_MEDIA_TYPE, "Only JPG, PNG, GIF and WebP images are allowed.");
    };

    let sub = chrono::Utc::now().format("%Y/%m").to_string();
    let dir = Path::new(&state.config.upload_dir).join(&sub);
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        eprintln!("upload: cannot create {dir:?}: {e}");
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "The server could not store the image.");
    }
    let name = format!("{}.{ext}", random_name());
    if let Err(e) = tokio::fs::write(dir.join(&name), &bytes).await {
        eprintln!("upload: cannot write file: {e}");
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "The server could not store the image.");
    }

    (StatusCode::OK, Json(json!({ "location": format!("/uploads/{sub}/{name}") }))).into_response()
}

// =====================================================================
//  Video uploads
// =====================================================================

type Fail = (StatusCode, &'static str);
const STORE_ERR: Fail = (StatusCode::INTERNAL_SERVER_ERROR, "The server could not store the video.");

/// MP4 (ISO base media, not QuickTime .mov) or WebM, detected from the bytes.
fn detect_video_extension(b: &[u8]) -> Option<&'static str> {
    if b.len() >= 12 && &b[4..8] == b"ftyp" && &b[8..12] != b"qt  " {
        Some("mp4")
    } else if b.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        Some("webm")
    } else {
        None
    }
}

/// A path we generated ourselves: /uploads/videos/YYYY/MM/<name>.mp4|webm
pub fn valid_video_path(p: &str) -> bool {
    p.starts_with("/uploads/videos/")
        && p.len() <= 500
        && !p.contains("..")
        && p.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
        && (p.ends_with(".mp4") || p.ends_with(".webm"))
}

/// Checks the file exists on disk and returns (size in bytes, mime type).
pub async fn probe(upload_dir: &str, web_path: &str) -> Option<(i64, &'static str)> {
    if !valid_video_path(web_path) {
        return None;
    }
    let path = Path::new(upload_dir).join(web_path.strip_prefix("/uploads/")?);
    let meta = tokio::fs::metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    let mime = if web_path.ends_with(".webm") { "video/webm" } else { "video/mp4" };
    Some((meta.len() as i64, mime))
}

/// Deletes a stored video file (ignores errors; only touches paths this module generated).
pub async fn remove_video(upload_dir: &str, web_path: &str) {
    if !valid_video_path(web_path) {
        return;
    }
    if let Some(rel) = web_path.strip_prefix("/uploads/") {
        let _ = tokio::fs::remove_file(Path::new(upload_dir).join(rel)).await;
    }
}

/// Streams the field to disk chunk by chunk (the whole video is never held in memory).
async fn stream_video(
    field: &mut axum::extract::multipart::Field<'_>,
    dir: &Path,
    max: u64,
    out: &mut Option<(tokio::fs::File, PathBuf, String)>,
) -> Result<(), Fail> {
    let mut head: Vec<u8> = Vec::new();
    let mut total: u64 = 0;

    while let Some(chunk) = field
        .chunk()
        .await
        .map_err(|_| (StatusCode::BAD_REQUEST, "The upload was interrupted or exceeded the size limit."))?
    {
        total += chunk.len() as u64;
        if total > max {
            return Err((StatusCode::PAYLOAD_TOO_LARGE, "The video is larger than the allowed size."));
        }
        if let Some((f, _, _)) = out.as_mut() {
            f.write_all(&chunk).await.map_err(|_| STORE_ERR)?;
            continue;
        }
        // collect the first bytes so the type can be checked before anything is written
        head.extend_from_slice(&chunk);
        if head.len() < 12 {
            continue;
        }
        let ext = detect_video_extension(&head)
            .ok_or((StatusCode::UNSUPPORTED_MEDIA_TYPE, "Only MP4 and WebM videos are allowed."))?;
        let name = format!("{}.{ext}", random_name());
        let path = dir.join(&name);
        let f = tokio::fs::File::create(&path).await.map_err(|_| STORE_ERR)?;
        *out = Some((f, path, name));
        if let Some((f, _, _)) = out.as_mut() {
            f.write_all(&head).await.map_err(|_| STORE_ERR)?;
        }
    }

    match out.as_mut() {
        Some((f, _, _)) => f.flush().await.map_err(|_| STORE_ERR),
        None => Err((StatusCode::BAD_REQUEST, "The file is empty or is not a video.")),
    }
}

/// POST /media/upload-video  (multipart field `file`, header `X-CSRF-Token`)
///   -> { "location": "/uploads/videos/2026/12/xxxx.mp4" }
pub async fn upload_video(
    State(state): State<AppState>,
    Extension(admin): Extension<CurrentAdmin>,
    session: Session,
    headers: HeaderMap,
    mut multipart: Multipart,
) -> Response {
    // Videos are large, so only people who write or review articles may upload them.
    if !(admin.has("article:write") || admin.has("article:review")) {
        return fail(StatusCode::FORBIDDEN, "You are not allowed to upload videos.");
    }
    let token = headers.get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !csrf::verify(&session, token).await {
        return fail(StatusCode::FORBIDDEN, "Your session expired. Reload the page and try again.");
    }

    let sub = chrono::Utc::now().format("%Y/%m").to_string();
    let dir = Path::new(&state.config.upload_dir).join("videos").join(&sub);
    if let Err(e) = tokio::fs::create_dir_all(&dir).await {
        eprintln!("upload: cannot create {dir:?}: {e}");
        return fail(StatusCode::INTERNAL_SERVER_ERROR, "The server could not store the video.");
    }

    loop {
        match multipart.next_field().await {
            Ok(Some(mut field)) if field.name() == Some("file") => {
                let mut out = None;
                return match stream_video(&mut field, &dir, state.config.max_video_bytes, &mut out).await {
                    Ok(()) => match out {
                        Some((_, _, name)) => (
                            StatusCode::OK,
                            Json(json!({ "location": format!("/uploads/videos/{sub}/{name}") })),
                        )
                            .into_response(),
                        None => fail(StatusCode::INTERNAL_SERVER_ERROR, "The server could not store the video."),
                    },
                    Err((status, msg)) => {
                        // never leave a half-written file behind
                        if let Some((f, path, _)) = out {
                            drop(f);
                            let _ = tokio::fs::remove_file(path).await;
                        }
                        fail(status, msg)
                    }
                };
            }
            Ok(Some(_)) => continue,
            Ok(None) => return fail(StatusCode::BAD_REQUEST, "No file was sent."),
            Err(_) => return fail(StatusCode::BAD_REQUEST, "Invalid upload."),
        }
    }
}