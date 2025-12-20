use bytes::Bytes;
use clap::Parser;
use fuse3::path::prelude::*;
use fuse3::path::reply::{DirectoryEntry, DirectoryEntryPlus, FileAttr};
use fuse3::raw::prelude::FileType;
use fuse3::{Errno, MountOptions, Result};
use futures_util::stream::{self, BoxStream};
use std::ffi::{OsStr, OsString};
use std::num::NonZeroU32;
use std::time::{Duration, SystemTime};
use tracing::Level;

#[derive(Parser, Debug)]
#[command(version, about, long_about = None)]
struct Cli {
    /// Path of fuse fs
    path: String,
}

#[derive(Default, Debug)]
struct StrataFS;

const TTL: Duration = Duration::from_secs(1);
const HELLO_NAME: &str = "hello.txt";
const HELLO_CONTENT: &str = "Hello, World!\n";

fn root_attr(uid: u32, gid: u32) -> FileAttr {
    FileAttr {
        size: 0,
        blocks: 0,
        atime: SystemTime::UNIX_EPOCH,
        mtime: SystemTime::UNIX_EPOCH,
        ctime: SystemTime::UNIX_EPOCH,
        kind: FileType::Directory,
        perm: 0o755,
        nlink: 2,
        uid,
        gid,
        rdev: 0,
        blksize: 512,
    }
}

fn hello_attr(uid: u32, gid: u32) -> FileAttr {
    FileAttr {
        size: HELLO_CONTENT.len() as u64,
        blocks: 1,
        atime: SystemTime::UNIX_EPOCH,
        mtime: SystemTime::UNIX_EPOCH,
        ctime: SystemTime::UNIX_EPOCH,
        kind: FileType::RegularFile,
        perm: 0o644,
        nlink: 1,
        uid,
        gid,
        rdev: 0,
        blksize: 512,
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

    async fn lookup(&self, req: Request, parent: &OsStr, name: &OsStr) -> Result<ReplyEntry> {
        if parent == "/" && name == HELLO_NAME {
            Ok(ReplyEntry {
                ttl: TTL,
                attr: hello_attr(req.uid, req.gid),
            })
        } else {
            Err(Errno::from(libc::ENOENT))
        }
    }

    async fn getattr(
        &self,
        req: Request,
        path: Option<&OsStr>,
        _fh: Option<u64>,
        _flags: u32,
    ) -> Result<ReplyAttr> {
        match path.map(|p| p.to_str()) {
            Some(Some("/")) => Ok(ReplyAttr {
                ttl: TTL,
                attr: root_attr(req.uid, req.gid),
            }),
            Some(Some(p)) if p == format!("/{}", HELLO_NAME) => Ok(ReplyAttr {
                ttl: TTL,
                attr: hello_attr(req.uid, req.gid),
            }),
            _ => Err(Errno::from(libc::ENOENT)),
        }
    }

    async fn open(&self, _req: Request, path: &OsStr, _flags: u32) -> Result<ReplyOpen> {
        if path.to_str() == Some(&format!("/{}", HELLO_NAME)) {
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
        match path.and_then(|p| p.to_str()) {
            Some(p) if p == format!("/{}", HELLO_NAME) => {
                let content = HELLO_CONTENT.as_bytes();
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
            _ => Err(Errno::from(libc::ENOENT)),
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
        if path == "/" {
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
        if path != "/" {
            return Err(Errno::from(libc::ENOENT));
        }

        let entries = vec![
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
            DirectoryEntry {
                kind: FileType::RegularFile,
                name: OsString::from(HELLO_NAME),
                offset: 3,
            },
        ];

        let entries: Vec<_> = entries.into_iter().skip(offset as usize).map(Ok).collect();

        Ok(ReplyDirectory {
            entries: Box::pin(stream::iter(entries)),
        })
    }

    async fn readdirplus(
        &self,
        req: Request,
        parent: &OsStr,
        _fh: u64,
        offset: u64,
        _lock_owner: u64,
    ) -> Result<ReplyDirectoryPlus<Self::DirEntryPlusStream<'_>>> {
        if parent != "/" {
            return Err(Errno::from(libc::ENOENT));
        }

        let entries = vec![
            DirectoryEntryPlus {
                kind: FileType::Directory,
                name: OsString::from("."),
                offset: 1,
                attr: root_attr(req.uid, req.gid),
                entry_ttl: TTL,
                attr_ttl: TTL,
            },
            DirectoryEntryPlus {
                kind: FileType::Directory,
                name: OsString::from(".."),
                offset: 2,
                attr: root_attr(req.uid, req.gid),
                entry_ttl: TTL,
                attr_ttl: TTL,
            },
            DirectoryEntryPlus {
                kind: FileType::RegularFile,
                name: OsString::from(HELLO_NAME),
                offset: 3,
                attr: hello_attr(req.uid, req.gid),
                entry_ttl: TTL,
                attr_ttl: TTL,
            },
        ];

        let entries: Vec<_> = entries.into_iter().skip(offset as usize).map(Ok).collect();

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

    let mount_handle = Session::new(mount_options)
        .mount_with_unprivileged(StrataFS {}, &cli.path)
        .await
        .unwrap();

    let mut mount_handle = mount_handle;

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

