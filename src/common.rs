use serde::{Deserialize, Serialize};

/// File metadata returned by the server
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileStat {
    pub size: u64,
    pub blocks: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub kind: FileKind,
    pub perm: u16,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    pub rdev: u32,
    pub blksize: u32,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    File,
    Directory,
    Symlink,
}

/// Directory entry returned by readdir
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub kind: FileKind,
    pub stat: Option<FileStat>,
}

/// Response for readdir
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReadDirResponse {
    pub entries: Vec<DirEntry>,
}

/// Response for stat
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StatResponse {
    pub stat: FileStat,
}

/// Query params for read
#[derive(Debug, Deserialize)]
pub struct ReadQuery {
    pub path: String,
    pub offset: u64,
    pub size: u32,
}

/// Query params for stat/readdir
#[derive(Debug, Deserialize)]
pub struct PathQuery {
    pub path: String,
}
