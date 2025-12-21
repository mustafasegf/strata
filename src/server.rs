use axum::{
    body::Body,
    extract::{Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use rusqlite::Connection;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tokio::fs;
use tokio::io::AsyncReadExt;
use tokio_util::io::ReaderStream;
use tower_http::trace::TraceLayer;

use crate::cache::CacheLayer;
use crate::common::*;

pub struct ServerState {
    efs_path: PathBuf,
    cache: CacheLayer,
    metadata_db: Mutex<Connection>,
}

impl ServerState {
    pub fn new(efs_path: PathBuf, cache_path: PathBuf, cache_size: u64) -> Self {
        let metadata_db = init_metadata_db(&cache_path);
        let cache = CacheLayer::new(cache_path, cache_size);

        Self {
            efs_path,
            cache,
            metadata_db: Mutex::new(metadata_db),
        }
    }

    fn real_path(&self, path: &str) -> PathBuf {
        let clean_path = path.trim_start_matches('/');
        if clean_path.is_empty() {
            self.efs_path.clone()
        } else {
            self.efs_path.join(clean_path)
        }
    }
}

fn metadata_to_stat(metadata: &std::fs::Metadata) -> FileStat {
    let kind = if metadata.is_dir() {
        FileKind::Directory
    } else if metadata.is_symlink() {
        FileKind::Symlink
    } else {
        FileKind::File
    };

    FileStat {
        size: metadata.size(),
        blocks: metadata.blocks(),
        atime: metadata.atime() as u64,
        mtime: metadata.mtime() as u64,
        ctime: metadata.ctime() as u64,
        kind,
        perm: (metadata.mode() & 0o7777) as u16,
        nlink: metadata.nlink() as u32,
        uid: metadata.uid(),
        gid: metadata.gid(),
        rdev: metadata.rdev() as u32,
        blksize: metadata.blksize() as u32,
    }
}

async fn handle_stat(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<PathQuery>,
) -> Result<Json<StatResponse>, StatusCode> {
    let real_path = state.real_path(&query.path);

    // Try metadata cache first
    if let Some(stat) = get_cached_metadata(&state.metadata_db, &query.path) {
        return Ok(Json(StatResponse { stat }));
    }

    let metadata = fs::metadata(&real_path)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let stat = metadata_to_stat(&metadata);

    // Cache metadata
    cache_metadata(&state.metadata_db, &query.path, &stat);

    Ok(Json(StatResponse { stat }))
}

async fn handle_readdir(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<PathQuery>,
) -> Result<Json<ReadDirResponse>, StatusCode> {
    let real_path = state.real_path(&query.path);

    let mut read_dir = fs::read_dir(&real_path)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let mut entries = Vec::new();

    while let Some(entry) = read_dir
        .next_entry()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
    {
        let name = entry.file_name().to_string_lossy().to_string();
        let metadata = entry.metadata().await.ok();

        let (kind, stat) = if let Some(m) = metadata {
            let stat = metadata_to_stat(&m);
            (stat.kind, Some(stat))
        } else {
            (FileKind::File, None)
        };

        entries.push(DirEntry { name, kind, stat });
    }

    Ok(Json(ReadDirResponse { entries }))
}

async fn handle_read(
    State(state): State<Arc<ServerState>>,
    Query(query): Query<ReadQuery>,
) -> Result<Response, StatusCode> {
    let real_path = state.real_path(&query.path);

    // Try cache first
    if let Some(data) = state.cache.get(&query.path, query.offset, query.size).await {
        return Ok(Body::from(data).into_response());
    }

    // Read from EFS
    let file = fs::File::open(&real_path)
        .await
        .map_err(|_| StatusCode::NOT_FOUND)?;

    let metadata = file
        .metadata()
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let file_size = metadata.len();

    if query.offset >= file_size {
        return Ok(Body::empty().into_response());
    }

    let read_size = std::cmp::min(query.size as u64, file_size - query.offset) as usize;

    // For small reads, read directly and cache
    if read_size <= 1024 * 1024 {
        use tokio::io::AsyncSeekExt;
        let mut file = file;
        file.seek(std::io::SeekFrom::Start(query.offset))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let mut buffer = vec![0u8; read_size];
        file.read_exact(&mut buffer)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        // Cache the data
        state.cache.put(&query.path, query.offset, &buffer).await;

        Ok(Body::from(buffer).into_response())
    } else {
        // Stream large reads
        use tokio::io::AsyncSeekExt;
        let mut file = file;
        file.seek(std::io::SeekFrom::Start(query.offset))
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;

        let stream = ReaderStream::new(AsyncReadExt::take(file, read_size as u64));
        Ok(Body::from_stream(stream).into_response())
    }
}

fn get_cached_metadata(db: &Mutex<Connection>, path: &str) -> Option<FileStat> {
    let conn = db.lock().ok()?;
    let mut stmt = conn
        .prepare_cached(
            "SELECT size, blocks, atime, mtime, ctime, kind, perm, nlink, uid, gid, rdev, blksize, cached_at
             FROM metadata WHERE path = ?",
        )
        .ok()?;

    stmt.query_row([path], |row| {
        let cached_at: i64 = row.get(12)?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        // TTL: 60 seconds
        if now - cached_at > 60 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }

        let kind_str: String = row.get(5)?;
        let kind = match kind_str.as_str() {
            "directory" => FileKind::Directory,
            "symlink" => FileKind::Symlink,
            _ => FileKind::File,
        };

        Ok(FileStat {
            size: row.get(0)?,
            blocks: row.get(1)?,
            atime: row.get(2)?,
            mtime: row.get(3)?,
            ctime: row.get(4)?,
            kind,
            perm: row.get(6)?,
            nlink: row.get(7)?,
            uid: row.get(8)?,
            gid: row.get(9)?,
            rdev: row.get(10)?,
            blksize: row.get(11)?,
        })
    })
    .ok()
}

fn cache_metadata(db: &Mutex<Connection>, path: &str, stat: &FileStat) {
    if let Ok(conn) = db.lock() {
        let kind_str = match stat.kind {
            FileKind::Directory => "directory",
            FileKind::Symlink => "symlink",
            FileKind::File => "file",
        };

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        let _ = conn.execute(
            "INSERT OR REPLACE INTO metadata (path, size, blocks, atime, mtime, ctime, kind, perm, nlink, uid, gid, rdev, blksize, cached_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            rusqlite::params![
                path,
                stat.size,
                stat.blocks,
                stat.atime,
                stat.mtime,
                stat.ctime,
                kind_str,
                stat.perm,
                stat.nlink,
                stat.uid,
                stat.gid,
                stat.rdev,
                stat.blksize,
                now,
            ],
        );
    }
}

fn init_metadata_db(cache_path: &PathBuf) -> Connection {
    let db_path = cache_path.join("metadata.db");
    let conn = Connection::open(db_path).expect("Failed to open metadata database");

    conn.execute(
        "CREATE TABLE IF NOT EXISTS metadata (
            path TEXT PRIMARY KEY,
            size INTEGER NOT NULL,
            blocks INTEGER NOT NULL,
            atime INTEGER NOT NULL,
            mtime INTEGER NOT NULL,
            ctime INTEGER NOT NULL,
            kind TEXT NOT NULL,
            perm INTEGER NOT NULL,
            nlink INTEGER NOT NULL,
            uid INTEGER NOT NULL,
            gid INTEGER NOT NULL,
            rdev INTEGER NOT NULL,
            blksize INTEGER NOT NULL,
            cached_at INTEGER NOT NULL
        )",
        [],
    )
    .expect("Failed to create metadata table");

    conn.execute(
        "CREATE INDEX IF NOT EXISTS idx_metadata_cached_at ON metadata(cached_at)",
        [],
    )
    .ok();

    conn
}

pub async fn run_server(state: Arc<ServerState>, listen: &str) {
    let app = Router::new()
        .route("/stat", get(handle_stat))
        .route("/readdir", get(handle_readdir))
        .route("/read", get(handle_read))
        .layer(TraceLayer::new_for_http())
        .with_state(state);

    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .expect("Failed to bind");

    tracing::info!("HTTP server listening on {}", listen);

    axum::serve(listener, app).await.expect("Server failed");
}
