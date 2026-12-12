use std::collections::VecDeque;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::UNIX_EPOCH;

const DEFAULT_LARGE_FILE_BYTES: u64 = 100 * 1024 * 1024;
const VIRTUAL_ROOTS: [&str; 4] = ["/dev", "/proc", "/run", "/sys"];

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub path: PathBuf,
    pub size: u64,
    pub device: u64,
    pub inode: u64,
    pub modified_unix: Option<u64>,
    pub hidden: bool,
    pub log: bool,
    pub cache: bool,
    pub large: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScanOptions {
    pub large_threshold: u64,
    pub threads: usize,
    pub excluded_roots: Vec<PathBuf>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        Self {
            large_threshold: DEFAULT_LARGE_FILE_BYTES,
            threads: 1,
            excluded_roots: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ScanResult {
    pub files: Vec<FileEntry>,
    pub scanned_files: u64,
    pub total_bytes: u64,
    pub errors: u64,
}

pub fn scan(root: &Path, options: ScanOptions) -> Result<ScanResult, String> {
    let requested_root = root;
    let root = fs::canonicalize(root)
        .map_err(|error| format!("cannot access {}: {error}", requested_root.display()))?;
    let metadata = fs::metadata(&root)
        .map_err(|error| format!("cannot access {}: {error}", requested_root.display()))?;
    if !metadata.is_dir() {
        return Err(format!(
            "scan root is not a directory: {}",
            requested_root.display()
        ));
    }

    let excluded_roots = normalize_exclusions(&root, &options.excluded_roots);
    if excluded_roots
        .iter()
        .any(|excluded| root.starts_with(excluded))
    {
        return Ok(Accumulator::default().finish());
    }

    let config = ScanConfig {
        large_threshold: options.large_threshold,
        scan_whole_system: root == Path::new("/"),
        excluded_roots: &excluded_roots,
    };
    let result = if options.threads <= 1 {
        scan_single(root, config)
    } else {
        scan_parallel(root, config, options.threads)?
    };

    Ok(result.finish())
}

#[derive(Clone, Copy)]
struct ScanConfig<'a> {
    large_threshold: u64,
    scan_whole_system: bool,
    excluded_roots: &'a [PathBuf],
}

#[derive(Debug)]
enum WorkItem {
    Directory(PathBuf),
    File(PathBuf),
}

#[derive(Default)]
struct Accumulator {
    files: Vec<FileEntry>,
    total_bytes: u64,
    errors: u64,
}

impl Accumulator {
    fn merge(&mut self, mut other: Self) {
        self.files.append(&mut other.files);
        self.total_bytes = self.total_bytes.saturating_add(other.total_bytes);
        self.errors = self.errors.saturating_add(other.errors);
    }

    fn finish(mut self) -> ScanResult {
        self.files.sort_unstable_by(|left, right| {
            right
                .size
                .cmp(&left.size)
                .then_with(|| left.path.cmp(&right.path))
        });
        ScanResult {
            scanned_files: self.files.len() as u64,
            files: self.files,
            total_bytes: self.total_bytes,
            errors: self.errors,
        }
    }
}

fn scan_single(root: PathBuf, config: ScanConfig<'_>) -> Accumulator {
    let mut queue = VecDeque::from([WorkItem::Directory(root)]);
    let mut result = Accumulator::default();

    while let Some(item) = queue.pop_front() {
        process_item(item, config, &mut result, |item| queue.push_back(item));
    }
    result
}

fn scan_parallel(
    root: PathBuf,
    config: ScanConfig<'_>,
    requested_threads: usize,
) -> Result<Accumulator, String> {
    const MAX_THREADS: usize = 64;
    let threads = requested_threads.clamp(2, MAX_THREADS);
    let queue = Arc::new(WorkQueue::new(WorkItem::Directory(root)));

    let partials = thread::scope(|scope| {
        let mut handles = Vec::with_capacity(threads);
        for _ in 0..threads {
            let queue = Arc::clone(&queue);
            handles.push(scope.spawn(move || {
                let mut result = Accumulator::default();
                while let Some(item) = queue.pop() {
                    let _completion = CompletionGuard(&queue);
                    process_item(item, config, &mut result, |item| queue.push(item));
                }
                result
            }));
        }

        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .map_err(|_| "a scan worker panicked".to_string())
            })
            .collect::<Result<Vec<_>, _>>()
    })?;

    let mut result = Accumulator::default();
    for partial in partials {
        result.merge(partial);
    }
    Ok(result)
}

fn process_item(
    item: WorkItem,
    config: ScanConfig<'_>,
    result: &mut Accumulator,
    mut enqueue: impl FnMut(WorkItem),
) {
    match item {
        WorkItem::Directory(path) => {
            let entries = match fs::read_dir(path) {
                Ok(entries) => entries,
                Err(_) => {
                    result.errors += 1;
                    return;
                }
            };
            for entry in entries {
                let entry = match entry {
                    Ok(entry) => entry,
                    Err(_) => {
                        result.errors += 1;
                        continue;
                    }
                };
                let path = entry.path();
                if should_skip(&path, config) {
                    continue;
                }
                let file_type = match entry.file_type() {
                    Ok(file_type) => file_type,
                    Err(_) => {
                        result.errors += 1;
                        continue;
                    }
                };
                if file_type.is_dir() {
                    enqueue(WorkItem::Directory(path));
                } else if file_type.is_file() {
                    enqueue(WorkItem::File(path));
                }
            }
        }
        WorkItem::File(path) => {
            let metadata = match fs::symlink_metadata(&path) {
                Ok(metadata) => metadata,
                Err(_) => {
                    result.errors += 1;
                    return;
                }
            };
            if !metadata.file_type().is_file() {
                return;
            }
            let size = metadata.len();
            let kinds = classify(&path, size, config.large_threshold);
            result.total_bytes = result.total_bytes.saturating_add(size);
            result.files.push(FileEntry {
                path,
                size,
                device: metadata.dev(),
                inode: metadata.ino(),
                modified_unix: metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| duration.as_secs()),
                hidden: kinds.hidden,
                log: kinds.log,
                cache: kinds.cache,
                large: kinds.large,
            });
        }
    }
}

fn should_skip(path: &Path, config: ScanConfig<'_>) -> bool {
    if is_trash_path(path)
        || config
            .excluded_roots
            .iter()
            .any(|excluded| path.starts_with(excluded))
    {
        return true;
    }

    config.scan_whole_system
        && VIRTUAL_ROOTS
            .iter()
            .any(|virtual_root| path.starts_with(virtual_root))
}

fn normalize_exclusions(root: &Path, exclusions: &[PathBuf]) -> Vec<PathBuf> {
    let mut normalized: Vec<PathBuf> = exclusions
        .iter()
        .map(|path| {
            let absolute = if path.is_absolute() {
                path.clone()
            } else {
                root.join(path)
            };
            fs::canonicalize(&absolute).unwrap_or(absolute)
        })
        .collect();
    normalized.sort_unstable();
    normalized.dedup();
    normalized
}

struct QueueState {
    items: VecDeque<WorkItem>,
    // Queued plus in-flight work; zero means every worker can stop.
    pending: usize,
}

struct WorkQueue {
    state: Mutex<QueueState>,
    available: Condvar,
}

struct CompletionGuard<'a>(&'a WorkQueue);

impl Drop for CompletionGuard<'_> {
    fn drop(&mut self) {
        self.0.complete();
    }
}

impl WorkQueue {
    fn new(first: WorkItem) -> Self {
        Self {
            state: Mutex::new(QueueState {
                items: VecDeque::from([first]),
                pending: 1,
            }),
            available: Condvar::new(),
        }
    }

    fn pop(&self) -> Option<WorkItem> {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        loop {
            if let Some(item) = state.items.pop_front() {
                return Some(item);
            }
            if state.pending == 0 {
                return None;
            }
            state = self
                .available
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
        }
    }

    fn push(&self, item: WorkItem) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.items.push_back(item);
        state.pending += 1;
        self.available.notify_one();
    }

    fn complete(&self) {
        let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state.pending -= 1;
        if state.pending == 0 {
            self.available.notify_all();
        }
    }
}

fn classify(path: &Path, size: u64, large_file_bytes: u64) -> FileKinds {
    let name = path.file_name().and_then(OsStr::to_str).unwrap_or_default();
    let extension = path
        .extension()
        .and_then(OsStr::to_str)
        .unwrap_or_default()
        .to_ascii_lowercase();
    let components: Vec<String> = path
        .components()
        .filter_map(component_text)
        .map(str::to_ascii_lowercase)
        .collect();

    FileKinds {
        hidden: path
            .components()
            .filter_map(component_text)
            .any(is_hidden_name),
        log: extension == "log"
            || matches!(name.to_ascii_lowercase().as_str(), "journal" | "syslog")
            || components
                .iter()
                .any(|part| matches!(part.as_str(), "log" | "logs")),
        cache: matches!(extension.as_str(), "cache" | "tmp" | "temp")
            || name.ends_with('~')
            || components
                .iter()
                .any(|part| matches!(part.as_str(), ".cache" | "cache" | "caches")),
        large: size >= large_file_bytes,
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct FileKinds {
    hidden: bool,
    log: bool,
    cache: bool,
    large: bool,
}

fn component_text(component: Component<'_>) -> Option<&str> {
    match component {
        Component::Normal(value) => value.to_str(),
        _ => None,
    }
}

fn is_hidden_name(name: &str) -> bool {
    name.starts_with('.') && name != "." && name != ".."
}

fn is_trash_path(path: &Path) -> bool {
    let parts: Vec<&str> = path.components().filter_map(component_text).collect();
    parts
        .windows(3)
        .any(|window| window[0] == ".local" && window[1] == "share" && window[2] == "Trash")
        || parts
            .iter()
            .any(|part| *part == ".Trash" || part.starts_with(".Trash-"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock must be after Unix epoch")
                .as_nanos();
            let path =
                std::env::temp_dir().join(format!("dsweep-test-{}-{unique}", std::process::id()));
            fs::create_dir_all(&path).expect("create test directory");
            Self(path)
        }

        fn write(&self, relative: &str, bytes: &[u8]) -> PathBuf {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().expect("file has parent")).expect("create parent");
            fs::write(&path, bytes).expect("write fixture");
            path
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn scans_classifies_and_sorts_files() {
        let dir = TestDir::new();
        let hidden = dir.write(".secret", b"12");
        let log = dir.write("var/log/app.log", b"1234");
        let cache = dir.write(".cache/thumb.tmp", b"123");
        let large = dir.write("video.bin", b"12345");

        let result = scan(
            &dir.0,
            ScanOptions {
                large_threshold: 5,
                ..ScanOptions::default()
            },
        )
        .expect("scan succeeds");

        assert_eq!(result.errors, 0);
        assert_eq!(result.scanned_files, 4);
        assert_eq!(result.total_bytes, 14);
        assert_eq!(result.files[0].path, large);
        assert!(result.files[0].large);
        assert!(find(&result, &hidden).hidden);
        assert!(find(&result, &log).log);
        assert!(find(&result, &cache).cache);
    }

    #[test]
    fn skips_freedesktop_trash_contents() {
        let dir = TestDir::new();
        let kept = dir.write("keep.log", b"ok");
        dir.write(".local/share/Trash/files/deleted.log", b"deleted");

        let result = scan(&dir.0, ScanOptions::default()).expect("scan succeeds");

        assert_eq!(result.files.len(), 1);
        assert_eq!(result.files[0].path, kept);
    }

    #[test]
    fn rejects_a_file_as_scan_root() {
        let dir = TestDir::new();
        let file = dir.write("plain.txt", b"data");

        let error = scan(&file, ScanOptions::default()).expect_err("file root must fail");

        assert!(error.contains("not a directory"));
    }

    #[test]
    fn single_and_multithreaded_scans_match() {
        let dir = TestDir::new();
        for index in 0..40 {
            dir.write(
                &format!("group-{}/file-{index}.log", index % 8),
                &[index as u8; 16],
            );
        }
        dir.write(".cache/session.tmp", b"cache");

        let single = scan(
            &dir.0,
            ScanOptions {
                large_threshold: 10,
                threads: 1,
                excluded_roots: Vec::new(),
            },
        )
        .expect("single-thread scan succeeds");
        let parallel = scan(
            &dir.0,
            ScanOptions {
                large_threshold: 10,
                threads: 4,
                excluded_roots: Vec::new(),
            },
        )
        .expect("parallel scan succeeds");

        assert_eq!(single, parallel);
    }

    #[test]
    fn excluded_roots_are_not_descended_into() {
        let dir = TestDir::new();
        let kept = dir.write("home/keep.bin", b"keep");
        let excluded = dir.0.join("mounted-hdd");
        dir.write("mounted-hdd/archive/large.bin", b"excluded");

        let result = scan(
            &dir.0,
            ScanOptions {
                excluded_roots: vec![excluded],
                threads: 3,
                ..ScanOptions::default()
            },
        )
        .expect("scan succeeds");

        assert_eq!(result.scanned_files, 1);
        assert_eq!(result.files[0].path, kept);
    }

    #[test]
    fn completion_guard_releases_waiters_after_a_worker_panic() {
        let queue = WorkQueue::new(WorkItem::Directory(PathBuf::from("/fixture")));

        let panic = catch_unwind(AssertUnwindSafe(|| {
            let _item = queue.pop().expect("queued work");
            let _completion = CompletionGuard(&queue);
            panic!("simulated worker panic");
        }));

        assert!(panic.is_err());
        assert!(queue.pop().is_none());
    }

    fn find<'a>(result: &'a ScanResult, path: &Path) -> &'a FileEntry {
        result
            .files
            .iter()
            .find(|entry| entry.path == path)
            .expect("fixture is present")
    }
}
