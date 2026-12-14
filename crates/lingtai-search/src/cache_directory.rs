//! 缓存目录：给「可由底账重建的派生索引」用的 tantivy `Directory`——
//! 读、删、锁、监听原样交给 `MmapDirectory`，唯独不做磁盘同步。

use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::Result;
use tantivy::directory::error::{DeleteError, LockError, OpenReadError, OpenWriteError};
use tantivy::directory::{
    AntiCallToken, Directory, DirectoryLock, FileHandle, MmapDirectory, TerminatingWrite,
    WatchCallback, WatchHandle, WritePtr,
};
use tantivy::schema::Schema;
use tantivy::{Index, IndexSettings};

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// 段文件的写入端：收尾只把用户态缓冲交给内核，不刷盘。
struct CacheWrite(std::fs::File);

impl Write for CacheWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.0.flush()
    }
}

impl TerminatingWrite for CacheWrite {
    fn terminate_ref(&mut self, _: AntiCallToken) -> std::io::Result<()> {
        self.0.flush()
    }
}

/// 可重建索引的目录：行为与 [`MmapDirectory`] 相同，只是不做磁盘同步。
/// 断电后目录可能不完整——持有方须在启动时按底账重建（architecture §2.4）。
#[derive(Debug, Clone)]
pub struct CacheDirectory {
    inner: MmapDirectory,
    root: PathBuf,
}

impl CacheDirectory {
    /// 打开（目录须已存在）。
    pub fn open(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            inner: MmapDirectory::open(path).map_err(std::io::Error::other)?,
            root: path.to_path_buf(),
        })
    }

    /// 目录里有索引就打开，没有就按 `schema` 新建（目录须已存在）。
    pub fn open_or_create(path: &Path, schema: Schema) -> Result<Index> {
        let dir = Self::open(path)?;
        let index = if Index::exists(&dir)? {
            Index::open(dir)?
        } else {
            Index::create(dir, schema, IndexSettings::default())?
        };
        Ok(index)
    }
}

impl Directory for CacheDirectory {
    fn get_file_handle(&self, path: &Path) -> Result<Arc<dyn FileHandle>, OpenReadError> {
        self.inner.get_file_handle(path)
    }

    fn delete(&self, path: &Path) -> Result<(), DeleteError> {
        self.inner.delete(path)
    }

    fn exists(&self, path: &Path) -> Result<bool, OpenReadError> {
        self.inner.exists(path)
    }

    fn open_write(&self, path: &Path) -> Result<WritePtr, OpenWriteError> {
        let file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(self.root.join(path))
            .map_err(|e| {
                if e.kind() == io::ErrorKind::AlreadyExists {
                    OpenWriteError::FileAlreadyExists(path.to_path_buf())
                } else {
                    OpenWriteError::wrap_io_error(e, path.to_path_buf())
                }
            })?;
        Ok(io::BufWriter::new(Box::new(CacheWrite(file))))
    }

    fn atomic_read(&self, path: &Path) -> Result<Vec<u8>, OpenReadError> {
        self.inner.atomic_read(path)
    }

    fn atomic_write(&self, path: &Path, data: &[u8]) -> std::io::Result<()> {
        let full = self.root.join(path);
        let invalid = || io::Error::new(io::ErrorKind::InvalidInput, "path without a parent");
        let parent = full.parent().ok_or_else(invalid)?;
        let name = full
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(invalid)?;
        let tmp = parent.join(format!(
            ".{name}.{}-{counter}.tmp",
            std::process::id(),
            counter = TMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let written = (|| {
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&tmp)?
                .write_all(data)?;
            std::fs::rename(&tmp, &full)
        })();
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written
    }

    /// 派生索引的目录项不必持久：启动时整目录按底账重建。
    fn sync_directory(&self) -> std::io::Result<()> {
        Ok(())
    }

    fn acquire_lock(&self, lock: &tantivy::directory::Lock) -> Result<DirectoryLock, LockError> {
        self.inner.acquire_lock(lock)
    }

    fn watch(&self, watch_callback: WatchCallback) -> tantivy::Result<WatchHandle> {
        self.inner.watch(watch_callback)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tantivy::directory::INDEX_WRITER_LOCK;
    use tantivy::doc;
    use tantivy::schema::TEXT;

    fn put(dir: &CacheDirectory, name: &str, data: &[u8]) {
        let mut w = dir.open_write(Path::new(name)).unwrap();
        w.write_all(data).unwrap();
        w.terminate().unwrap();
    }

    fn names(root: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(root)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    fn text_schema() -> Schema {
        let mut b = Schema::builder();
        b.add_text_field("body", TEXT);
        b.build()
    }

    #[test]
    fn written_file_reads_back_byte_for_byte() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = CacheDirectory::open(tmp.path()).unwrap();
        put(
            &dir,
            "seg.term",
            b"\x00\x01tantivy bytes \xe4\xb8\xad\xe6\x96\x87",
        );
        assert_eq!(
            dir.open_read(Path::new("seg.term"))
                .unwrap()
                .read_bytes()
                .unwrap()
                .to_vec(),
            b"\x00\x01tantivy bytes \xe4\xb8\xad\xe6\x96\x87".to_vec()
        );
        assert_eq!(names(tmp.path()), ["seg.term"]);
    }

    #[test]
    fn open_write_refuses_to_overwrite_an_existing_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = CacheDirectory::open(tmp.path()).unwrap();
        put(&dir, "seg.store", b"first");
        assert!(matches!(
            dir.open_write(Path::new("seg.store")),
            Err(OpenWriteError::FileAlreadyExists(_))
        ));
        assert_eq!(
            dir.open_read(Path::new("seg.store"))
                .unwrap()
                .read_bytes()
                .unwrap()
                .to_vec(),
            b"first".to_vec()
        );
    }

    #[test]
    fn atomic_write_replaces_content_and_leaves_no_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = CacheDirectory::open(tmp.path()).unwrap();
        dir.atomic_write(Path::new("meta.json"), b"one").unwrap();
        assert_eq!(dir.atomic_read(Path::new("meta.json")).unwrap(), b"one");
        dir.atomic_write(Path::new("meta.json"), b"two").unwrap();
        assert_eq!(dir.atomic_read(Path::new("meta.json")).unwrap(), b"two");
        assert_eq!(names(tmp.path()), ["meta.json"]);
    }

    #[test]
    fn atomic_write_failure_removes_its_temp_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = CacheDirectory::open(tmp.path()).unwrap();
        // 目标名被一个非空目录占着：改名过去必然失败
        std::fs::create_dir(tmp.path().join("meta.json")).unwrap();
        std::fs::write(tmp.path().join("meta.json/keep"), b"x").unwrap();
        assert!(dir.atomic_write(Path::new("meta.json"), b"data").is_err());
        assert_eq!(names(tmp.path()), ["meta.json"]);
    }

    #[test]
    fn delete_removes_the_file_and_exists_follows() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = CacheDirectory::open(tmp.path()).unwrap();
        assert!(!dir.exists(Path::new("seg.idx")).unwrap());
        put(&dir, "seg.idx", b"x");
        assert!(dir.exists(Path::new("seg.idx")).unwrap());
        dir.delete(Path::new("seg.idx")).unwrap();
        assert!(!dir.exists(Path::new("seg.idx")).unwrap());
        assert!(matches!(
            dir.delete(Path::new("seg.idx")),
            Err(DeleteError::FileDoesNotExist(_))
        ));
    }

    #[test]
    fn writer_lock_is_held_across_two_handles_on_the_same_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let d1 = CacheDirectory::open(tmp.path()).unwrap();
        let d2 = CacheDirectory::open(tmp.path()).unwrap();
        let held = d1.acquire_lock(&INDEX_WRITER_LOCK).unwrap();
        assert!(matches!(
            d2.acquire_lock(&INDEX_WRITER_LOCK),
            Err(LockError::LockBusy)
        ));
        drop(held);
        assert!(d2.acquire_lock(&INDEX_WRITER_LOCK).is_ok());
    }

    #[test]
    fn open_or_create_reopens_the_same_index_and_rebuild_leaves_no_orphan() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("index");
        std::fs::create_dir_all(&root).unwrap();
        let schema = text_schema();

        let index = CacheDirectory::open_or_create(&root, schema.clone()).unwrap();
        assert!(Index::exists(&CacheDirectory::open(&root).unwrap()).unwrap());
        let body = index.schema().get_field("body").unwrap();
        let mut w = index.writer(50_000_000).unwrap();
        for i in 0..3 {
            w.add_document(doc!(body => format!("doc {i}"))).unwrap();
        }
        w.commit().unwrap();
        drop(w);
        drop(index);

        let reopened = CacheDirectory::open_or_create(&root, schema).unwrap();
        let reader = reopened.reader().unwrap();
        reader.reload().unwrap();
        assert_eq!(reader.searcher().num_docs(), 3);

        // 「清空再重建」这条启动路径在本目录上成立：旧段整体让位，不留孤儿
        let body = reopened.schema().get_field("body").unwrap();
        let mut w = reopened.writer(50_000_000).unwrap();
        w.delete_all_documents().unwrap();
        w.commit().unwrap();
        w.add_document(doc!(body => "fresh")).unwrap();
        w.commit().unwrap();
        reader.reload().unwrap();
        assert_eq!(reader.searcher().num_docs(), 1);
        drop(w);
        drop(reopened);
        let terms = names(&root)
            .into_iter()
            .filter(|n| n.ends_with(".term"))
            .count();
        assert_eq!(terms, 1, "重建后只应剩新段一个: {:?}", names(&root));
    }
}
