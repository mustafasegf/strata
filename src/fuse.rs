use bytes::Bytes;
use fuse3::path::prelude::*;
use fuse3::path::reply::{DirectoryEntry, DirectoryEntryPlus, FileAttr};
use fuse3::raw::prelude::FileType;
use fuse3::{Errno, MountOptions, Result};
use futures_util::stream::{self, BoxStream};
use reqwest::Client;
use std::ffi::{OsStr, OsString};
use std::num::NonZeroU32;
use std::time::{Duration, UNIX_EPOCH};

use crate::common::*;

const TTL: Duration = Duration::from_secs(1);

struct StrataFS {
    client: Client,
    server_url: String,
}

impl StrataFS {
    fn new(server_url: String) -> Self {
        let client = Client::builder()
            .pool_max_idle_per_host(10)
            .build()
            .expect("Failed to create HTTP client");

        Self { client, server_url }
    }

    fn stat_to_attr(stat: &FileStat) -> FileAttr {
        let kind = match stat.kind {
            FileKind::Directory => FileType::Directory,
            FileKind::Symlink => FileType::Symlink,
            FileKind::File => FileType::RegularFile,
        };

        FileAttr {
            size: stat.size,
            blocks: stat.blocks,
            atime: UNIX_EPOCH + Duration::from_secs(stat.atime),
            mtime: UNIX_EPOCH + Duration::from_secs(stat.mtime),
            ctime: UNIX_EPOCH + Duration::from_secs(stat.ctime),
            kind,
            perm: stat.perm,
            nlink: stat.nlink,
            uid: stat.uid,
            gid: stat.gid,
            rdev: stat.rdev,
            blksize: stat.blksize,
        }
    }

    async fn fetch_stat(&self, path: &str) -> std::result::Result<FileStat, Errno> {
        let url = format!(
            "{}/stat?path={}",
            self.server_url,
            urlencoding::encode(path)
        );

        let resp = self.client.get(&url).send().await.map_err(|e| {
            tracing::error!("HTTP error fetching stat for {}: {}", path, e);
            Errno::from(libc::EIO)
        })?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Errno::from(libc::ENOENT));
        }

        if !resp.status().is_success() {
            tracing::error!("Server error for stat {}: {}", path, resp.status());
            return Err(Errno::from(libc::EIO));
        }

        let stat_resp: StatResponse = resp.json().await.map_err(|e| {
            tracing::error!("JSON parse error for stat {}: {}", path, e);
            Errno::from(libc::EIO)
        })?;

        Ok(stat_resp.stat)
    }

    async fn fetch_readdir(&self, path: &str) -> std::result::Result<Vec<DirEntry>, Errno> {
        let url = format!(
            "{}/readdir?path={}",
            self.server_url,
            urlencoding::encode(path)
        );

        let resp = self.client.get(&url).send().await.map_err(|e| {
            tracing::error!("HTTP error fetching readdir for {}: {}", path, e);
            Errno::from(libc::EIO)
        })?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Errno::from(libc::ENOENT));
        }

        if !resp.status().is_success() {
            return Err(Errno::from(libc::EIO));
        }

        let readdir_resp: ReadDirResponse =
            resp.json().await.map_err(|_| Errno::from(libc::EIO))?;

        Ok(readdir_resp.entries)
    }

    async fn fetch_read(
        &self,
        path: &str,
        offset: u64,
        size: u32,
    ) -> std::result::Result<Bytes, Errno> {
        let url = format!(
            "{}/read?path={}&offset={}&size={}",
            self.server_url,
            urlencoding::encode(path),
            offset,
            size
        );

        let resp = self.client.get(&url).send().await.map_err(|e| {
            tracing::error!("HTTP error fetching read for {}: {}", path, e);
            Errno::from(libc::EIO)
        })?;

        if resp.status() == reqwest::StatusCode::NOT_FOUND {
            return Err(Errno::from(libc::ENOENT));
        }

        if !resp.status().is_success() {
            return Err(Errno::from(libc::EIO));
        }

        let bytes = resp.bytes().await.map_err(|_| Errno::from(libc::EIO))?;

        Ok(bytes)
    }
}

impl PathFilesystem for StrataFS {
    type DirEntryStream<'a> = BoxStream<'a, Result<DirectoryEntry>>;
    type DirEntryPlusStream<'a> = BoxStream<'a, Result<DirectoryEntryPlus>>;

    async fn init(&self, _req: Request) -> Result<ReplyInit> {
        Ok(ReplyInit {
            max_write: NonZeroU32::new(16 * 1024).unwrap(),
        })
    }

    async fn destroy(&self, _req: Request) {}

    async fn lookup(&self, _req: Request, parent: &OsStr, name: &OsStr) -> Result<ReplyEntry> {
        let parent_str = parent.to_string_lossy();
        let name_str = name.to_string_lossy();

        let full_path = if parent_str == "/" {
            format!("/{}", name_str)
        } else {
            format!("{}/{}", parent_str, name_str)
        };

        let stat = self.fetch_stat(&full_path).await?;

        Ok(ReplyEntry {
            ttl: TTL,
            attr: Self::stat_to_attr(&stat),
        })
    }

    async fn getattr(
        &self,
        _req: Request,
        path: Option<&OsStr>,
        _fh: Option<u64>,
        _flags: u32,
    ) -> Result<ReplyAttr> {
        let path = path.ok_or(Errno::from(libc::ENOENT))?;
        let path_str = path.to_string_lossy();

        let stat = self.fetch_stat(&path_str).await?;

        Ok(ReplyAttr {
            ttl: TTL,
            attr: Self::stat_to_attr(&stat),
        })
    }

    async fn open(&self, _req: Request, path: &OsStr, _flags: u32) -> Result<ReplyOpen> {
        let path_str = path.to_string_lossy();

        let stat = self.fetch_stat(&path_str).await?;

        if stat.kind != FileKind::File {
            return Err(Errno::from(libc::EISDIR));
        }

        Ok(ReplyOpen { fh: 0, flags: 0 })
    }

    async fn read(
        &self,
        _req: Request,
        path: Option<&OsStr>,
        _fh: u64,
        offset: u64,
        size: u32,
    ) -> Result<ReplyData> {
        let path = path.ok_or(Errno::from(libc::ENOENT))?;
        let path_str = path.to_string_lossy();

        let data = self.fetch_read(&path_str, offset, size).await?;

        Ok(ReplyData { data })
    }

    async fn release(
        &self,
        _req: Request,
        _path: Option<&OsStr>,
        _fh: u64,
        _flags: u32,
        _lock_owner: u64,
        _flush: bool,
    ) -> Result<()> {
        Ok(())
    }

    async fn opendir(&self, _req: Request, path: &OsStr, _flags: u32) -> Result<ReplyOpen> {
        let path_str = path.to_string_lossy();

        let stat = self.fetch_stat(&path_str).await?;

        if stat.kind != FileKind::Directory {
            return Err(Errno::from(libc::ENOTDIR));
        }

        Ok(ReplyOpen { fh: 0, flags: 0 })
    }

    async fn readdir(
        &self,
        _req: Request,
        path: &OsStr,
        _fh: u64,
        offset: i64,
    ) -> Result<ReplyDirectory<Self::DirEntryStream<'_>>> {
        let path_str = path.to_string_lossy();

        let dir_entries = self.fetch_readdir(&path_str).await?;

        let mut entries = vec![
            DirectoryEntry {
                kind: FileType::Directory,
                name: OsString::from("."),
                offset: 1,
            },
            DirectoryEntry {
                kind: FileType::Directory,
                name: OsString::from(".."),
                offset: 2,
            },
        ];

        for (i, entry) in dir_entries.into_iter().enumerate() {
            let kind = match entry.kind {
                FileKind::Directory => FileType::Directory,
                FileKind::Symlink => FileType::Symlink,
                FileKind::File => FileType::RegularFile,
            };

            entries.push(DirectoryEntry {
                kind,
                name: OsString::from(entry.name),
                offset: (i + 3) as i64,
            });
        }

        let entries: Vec<_> = entries
            .into_iter()
            .skip(offset as usize)
            .map(Ok)
            .collect();

        Ok(ReplyDirectory {
            entries: Box::pin(stream::iter(entries)),
        })
    }

    async fn readdirplus(
        &self,
        _req: Request,
        parent: &OsStr,
        _fh: u64,
        offset: u64,
        _lock_owner: u64,
    ) -> Result<ReplyDirectoryPlus<Self::DirEntryPlusStream<'_>>> {
        let path_str = parent.to_string_lossy();

        let parent_stat = self.fetch_stat(&path_str).await?;
        let parent_attr = Self::stat_to_attr(&parent_stat);

        let dir_entries = self.fetch_readdir(&path_str).await?;

        let mut entries = vec![
            DirectoryEntryPlus {
                kind: FileType::Directory,
                name: OsString::from("."),
                offset: 1,
                attr: parent_attr.clone(),
                entry_ttl: TTL,
                attr_ttl: TTL,
            },
            DirectoryEntryPlus {
                kind: FileType::Directory,
                name: OsString::from(".."),
                offset: 2,
                attr: parent_attr,
                entry_ttl: TTL,
                attr_ttl: TTL,
            },
        ];

        for (i, entry) in dir_entries.into_iter().enumerate() {
            let kind = match entry.kind {
                FileKind::Directory => FileType::Directory,
                FileKind::Symlink => FileType::Symlink,
                FileKind::File => FileType::RegularFile,
            };

            let attr = if let Some(stat) = entry.stat {
                Self::stat_to_attr(&stat)
            } else {
                FileAttr {
                    size: 0,
                    blocks: 0,
                    atime: UNIX_EPOCH,
                    mtime: UNIX_EPOCH,
                    ctime: UNIX_EPOCH,
                    kind,
                    perm: 0o644,
                    nlink: 1,
                    uid: 0,
                    gid: 0,
                    rdev: 0,
                    blksize: 512,
                }
            };

            entries.push(DirectoryEntryPlus {
                kind,
                name: OsString::from(entry.name),
                offset: (i + 3) as i64,
                attr,
                entry_ttl: TTL,
                attr_ttl: TTL,
            });
        }

        let entries: Vec<_> = entries
            .into_iter()
            .skip(offset as usize)
            .map(Ok)
            .collect();

        Ok(ReplyDirectoryPlus {
            entries: Box::pin(stream::iter(entries)),
        })
    }

    async fn releasedir(&self, _req: Request, _path: &OsStr, _fh: u64, _flags: u32) -> Result<()> {
        Ok(())
    }
}

pub async fn run_fuse(mount_path: &str, server_url: &str) {
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };

    let mut mount_options = MountOptions::default();
    mount_options
        .uid(uid)
        .gid(gid)
        .read_only(true)
        .fs_name("stratafs");

    let mut mount_handle = Session::new(mount_options)
        .mount_with_unprivileged(StrataFS::new(server_url.to_string()), mount_path)
        .await
        .unwrap();

    tokio::select! {
        res = &mut mount_handle => {
            if let Err(e) = res {
                tracing::error!("filesystem error: {}", e);
            }
        }
        _ = tokio::signal::ctrl_c() => {
            tracing::info!("received ctrl-c, unmounting...");
            mount_handle.unmount().await.unwrap();
        }
    }
}
