# Strata

A distributed, read-only FUSE filesystem with HTTP/2 transport and multi-tier caching.

## Overview

Strata allows containers to access remote data through a local FUSE mount. The filesystem intercepts read operations and forwards them to an embedded HTTP server, which serves data from a local SSD cache or a backing store (e.g., EFS).

```
┌─────────────────────────────────────────────────────────────────────┐
│                           strata                                     │
│                                                                      │
│  ┌─────────────┐    ┌─────────────────────────────────────────┐     │
│  │  Container  │    │              FUSE Layer                  │     │
│  │             │───▶│  - Intercepts file ops                  │     │
│  │  /mnt/data  │    │  - Forwards to HTTP server              │     │
│  └─────────────┘    └──────────────────┬──────────────────────┘     │
│                                         │ HTTP (localhost)           │
│                                         ▼                            │
│  ┌─────────────────────────────────────────────────────────────┐    │
│  │                    Embedded HTTP Server                      │    │
│  │  GET /stat?path=...                                          │    │
│  │  GET /readdir?path=...                                       │    │
│  │  GET /read?path=...&offset=...&size=...                      │    │
│  └──────────────────────────┬──────────────────────────────────┘    │
│                              │                                       │
│  ┌───────────────────────────▼───────────────────────────────────┐  │
│  │                    Cache Layer                                 │  │
│  │  ┌─────────────┐    ┌──────────────────────────────────────┐  │  │
│  │  │   SQLite    │    │         In-Memory Cache              │  │  │
│  │  │  (metadata) │    │  - LRU eviction                      │  │  │
│  │  │  - 60s TTL  │    │  - 64KB block size                   │  │  │
│  │  └─────────────┘    └──────────────────────────────────────┘  │  │
│  └───────────────────────────┬───────────────────────────────────┘  │
│                              │ cache miss                            │
│                              ▼                                       │
│  ┌───────────────────────────────────────────────────────────────┐  │
│  │                      EFS (backing store)                       │  │
│  └───────────────────────────────────────────────────────────────┘  │
└─────────────────────────────────────────────────────────────────────┘
```

## Features

- **Single binary**: FUSE client and HTTP server run together
- **Read-only**: Simplified implementation, safe for caching
- **Multi-tier caching**: In-memory block cache + SQLite metadata cache
- **Streaming**: Large files are streamed without buffering entirely in memory
- **Unprivileged FUSE**: No root required for mounting
- **Graceful shutdown**: Ctrl+C cleanly unmounts the filesystem

## Building

```bash
cargo build --release
```

## Usage

```bash
strata [OPTIONS] <MOUNT_PATH>

Arguments:
  <MOUNT_PATH>  Path to mount the FUSE filesystem

Options:
  -e, --efs-path <EFS_PATH>      Path to the backing store [default: ./efs]
  -c, --cache-path <CACHE_PATH>  Path to cache directory [default: ./cache]
      --cache-size <CACHE_SIZE>  Maximum cache size in bytes [default: 10737418240]
  -l, --listen <LISTEN>          HTTP server listen address [default: 127.0.0.1:8080]
  -h, --help                     Print help
  -V, --version                  Print version
```

### Quick Start

```bash
# Create directories
mkdir -p ./efs ./cache ./mnt

# Add some test data
echo "Hello, World!" > ./efs/hello.txt
mkdir -p ./efs/subdir
echo "Nested file" > ./efs/subdir/nested.txt

# Run strata
cargo run --release -- ./mnt --efs-path ./efs --cache-path ./cache

# In another terminal, access the filesystem
cat ./mnt/hello.txt
ls -la ./mnt
cat ./mnt/subdir/nested.txt

# Press Ctrl+C to unmount
```

### Production Example

```bash
strata /mnt/strata \
  --efs-path /mnt/efs/data \
  --cache-path /mnt/nvme/cache \
  --cache-size 53687091200 \
  --listen 127.0.0.1:8080
```

## Configuration

### Cache tuning

| Parameter | Default | Description |
|-----------|---------|-------------|
| `--cache-size` | 10GB | Maximum in-memory cache size |
| Block size | 64KB | Size of cached blocks (compile-time) |
| Metadata TTL | 60s | How long metadata is cached (compile-time) |
| Streaming threshold | 1MB | Files larger than this are streamed |

### Performance considerations

- Use NVMe SSDs for the cache directory (SQLite metadata)
- Tune `--cache-size` based on your working set
- The backing store should be mounted with appropriate options for your workload

## Project Structure

```
src/
├── main.rs     # CLI and orchestration
├── fuse.rs     # FUSE filesystem implementation
├── server.rs   # HTTP server and cache logic
├── cache.rs    # In-memory LRU block cache
└── common.rs   # Shared types (FileStat, DirEntry, etc.)
```

## How It Works

1. **Container reads a file** from the FUSE mount point
2. **FUSE layer** intercepts the read and makes an HTTP request to the embedded server
3. **HTTP server** checks the in-memory cache for the requested block
4. **On cache miss**, reads from the backing store (EFS) and caches the result
5. **Data is returned** through the FUSE layer to the container

The architecture separates concerns cleanly:
- FUSE handles kernel communication
- HTTP provides a clean API boundary
- Cache layer manages eviction and block storage
- SQLite persists metadata across restarts

## License

MIT
