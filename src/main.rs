use bytes::Bytes;
use clap::Parser;
use fuse3::path::prelude::*;
use fuse3::path::reply::{DirectoryEntry, DirectoryEntryPlus, FileAttr};
use fuse3::raw::prelude::FileType;
use fuse3::{Errno, MountOptions, Result};
use futures_util::stream::{self, BoxStream};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::num::NonZeroU32;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::time::{Duration, UNIX_EPOCH};
use tracing::Level;

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Cli {
    /// Path of fuse fs
    path: String,

    /// Path of cached fs
    #[arg(default_value = "./cache")]
    cached_path: String,
}

#[derive(Debug)]
struct StrataFS {
    source_path: PathBuf,
}

const TTL: Duration = Duration::from_secs(1);

impl StrataFS {
    fn new(source_path: PathBuf) -> Self {
        Self { source_path }
    }

    /// Convert a FUSE path to the real path in the source directory
    fn real_path(&self, path: &OsStr) -> PathBuf {
        let path_str = path.to_str().unwrap_or("");
        if path_str == "/" {
            self.source_path.clone()
        } else {
            self.source_path.join(path_str.trim_start_matches('/'))
        }
    }

    /// Convert filesystem metadata to FUSE FileAttr
    fn metadata_to_attr(metadata: &fs::Metadata) -> FileAttr {
        let kind = if metadata.is_dir() {
            FileType::Directory
        } else if metadata.is_symlink() {
            FileType::Symlink
        } else {
            FileType::RegularFile
        };

        FileAttr {
            size: metadata.size(),
            blocks: metadata.blocks(),
            atime: UNIX_EPOCH + Duration::from_secs(metadata.atime() as u64),
            mtime: UNIX_EPOCH + Duration::from_secs(metadata.mtime() as u64),
            ctime: UNIX_EPOCH + Duration::from_secs(metadata.ctime() as u64),
            kind,
            perm: (metadata.mode() & 0o7777) as u16,
            nlink: metadata.nlink() as u32,
            uid: metadata.uid(),
            gid: metadata.gid(),
            rdev: metadata.rdev() as u32,
            blksize: metadata.blksize() as u32,
        }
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
        let parent_path = self.real_path(parent);
        let full_path = parent_path.join(name);

        let metadata = fs::metadata(&full_path).map_err(|_| Errno::from(libc::ENOENT))?;

        Ok(ReplyEntry {
            ttl: TTL,
            attr: Self::metadata_to_attr(&metadata),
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
        let real_path = self.real_path(path);

        let metadata = fs::metadata(&real_path).map_err(|_| Errno::from(libc::ENOENT))?;

        Ok(ReplyAttr {
            ttl: TTL,
            attr: Self::metadata_to_attr(&metadata),
        })
    }

    async fn open(&self, _req: Request, path: &OsStr, _flags: u32) -> Result<ReplyOpen> {
        let real_path = self.real_path(path);

        if real_path.exists() && real_path.is_file() {
            Ok(ReplyOpen { fh: 0, flags: 0 })
        } else {
            Err(Errno::from(libc::ENOENT))
        }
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
        let real_path = self.real_path(path);

        let content = fs::read(&real_path).map_err(|_| Errno::from(libc::EIO))?;

        let start = offset as usize;
        if start >= content.len() {
            Ok(ReplyData { data: Bytes::new() })
        } else {
            let end = (start + size as usize).min(content.len());
            Ok(ReplyData {
                data: Bytes::copy_from_slice(&content[start..end]),
            })
        }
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
        let real_path = self.real_path(path);

        if real_path.is_dir() {
            Ok(ReplyOpen { fh: 0, flags: 0 })
        } else {
            Err(Errno::from(libc::ENOENT))
        }
    }

    async fn readdir(
        &self,
        _req: Request,
        path: &OsStr,
        _fh: u64,
        offset: i64,
    ) -> Result<ReplyDirectory<Self::DirEntryStream<'_>>> {
        let real_path = self.real_path(path);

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

        let read_dir = fs::read_dir(&real_path).map_err(|_| Errno::from(libc::ENOENT))?;

        for (i, entry) in read_dir.enumerate() {
            let entry = entry.map_err(|_| Errno::from(libc::EIO))?;
            let metadata = entry.metadata().map_err(|_| Errno::from(libc::EIO))?;

            let kind = if metadata.is_dir() {
                FileType::Directory
            } else if metadata.is_symlink() {
                FileType::Symlink
            } else {
                FileType::RegularFile
            };

            entries.push(DirectoryEntry {
                kind,
                name: entry.file_name(),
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
        let real_path = self.real_path(parent);
        let parent_metadata = fs::metadata(&real_path).map_err(|_| Errno::from(libc::ENOENT))?;
        let parent_attr = Self::metadata_to_attr(&parent_metadata);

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

        let read_dir = fs::read_dir(&real_path).map_err(|_| Errno::from(libc::ENOENT))?;

        for (i, entry) in read_dir.enumerate() {
            let entry = entry.map_err(|_| Errno::from(libc::EIO))?;
            let metadata = entry.metadata().map_err(|_| Errno::from(libc::EIO))?;

            let kind = if metadata.is_dir() {
                FileType::Directory
            } else if metadata.is_symlink() {
                FileType::Symlink
            } else {
                FileType::RegularFile
            };

            entries.push(DirectoryEntryPlus {
                kind,
                name: entry.file_name(),
                offset: (i + 3) as i64,
                attr: Self::metadata_to_attr(&metadata),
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

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(Level::INFO)
        .finish();

    tracing::subscriber::set_global_default(subscriber).unwrap();

    let cli = Cli::parse();
    let uid = unsafe { libc::getuid() };
    let gid = unsafe { libc::getgid() };

    let mut mount_options = MountOptions::default();
    mount_options
        .uid(uid)
        .gid(gid)
        .read_only(true)
        .fs_name("stratafs");

    dbg!(&cli, uid, gid, &mount_options);

    let cached_path = std::path::Path::new(&cli.cached_path);
    if !cached_path.exists() {
        tracing::info!("creating cache directory: {}", cached_path.display());
        std::fs::create_dir_all(cached_path).unwrap_or_else(|e| {
            panic!(
                "failed to create cache directory {}: {}",
                cached_path.display(),
                e
            )
        });
    }

    let mut mount_handle = Session::new(mount_options)
        .mount_with_unprivileged(
            StrataFS::new(cached_path.to_path_buf()),
            &cli.path,
        )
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
