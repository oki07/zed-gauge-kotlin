//! Steps implemented in the project's libraries: the `@Step` methods of the
//! JARs and class folders on its classpath ([`crate::classpath`]).
//!
//! The `lsp` helper reads them away from its other work ([`Watcher`]), so
//! the project's own steps are known before the build tool has answered,
//! and keeps what it read in a file of the user's cache folder, one per
//! project, which the runner reads ([`Steps`]). When a helper starts again
//! on the project it takes that file and asks the build tool nothing while
//! nothing the classpath depends on has changed: the build files, and each
//! JAR with the JARs beside it, where a new build of a library and a
//! library's sources JAR appear. A changed JAR is read again; a changed
//! build file or a JAR that appears beside one asks the build tool again. A
//! failed answer never replaces the last good one.
//!
//! A class folder inside the project is not read: its classes are the
//! project's own, and the runner reads their Kotlin sources.
//!
//! The runner names where a library step is as Java names a file inside a
//! JAR, `<jar>!/<entry>`: the source in the library's sources JAR when one
//! is beside the JAR, else the class. Zed cannot open a file inside a JAR,
//! so the helper opens the source as a file of its own, or tells which
//! class and JAR the step is in ([`open`]).

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::classfile;
use crate::classpath::{self, Tool};
use crate::kotlin::{self, Position, Range};
use crate::log::Log;
use crate::router::{path_of, uri_of};

/// How often the helper looks whether anything the classpath depends on
/// has changed.
const POLL: Duration = Duration::from_secs(2);

/// The folder of the helper's files in the user's cache folder.
const CACHE_NAME: &str = "gauge-kotlin-helper";

/// What separates a JAR or a class folder from a file inside it.
const INSIDE: &str = "!/";

/// The protocol's error for a request that was understood and failed.
const REQUEST_FAILED: i64 = -32803;

/// One text of a library's `@Step` method.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Step {
    pub text: String,
    /// The text with each parameter as `{}`, as Gauge asks for a step.
    pub value: String,
    /// Every text of the annotation.
    pub aliases: Vec<String>,
    /// The class's name with dots.
    pub class: String,
    /// The name of the file the class was compiled from, such as
    /// `Steps.kt`.
    pub source_file: Option<String>,
    /// The JAR or class folder the class is in.
    pub container: PathBuf,
    /// Where the method is: `<jar>!/<entry>`, its source in a sources JAR
    /// or its class.
    pub location: String,
    pub range: Range,
}

/// The user's cache folder for the helper: under `XDG_CACHE_HOME` when it is
/// set, else the system's (`~/Library/Caches` on macOS, `~/.cache`
/// elsewhere).
pub fn cache_folder() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CACHE_HOME").map(PathBuf::from) {
        Some(base) if base.is_absolute() => base,
        _ => {
            let home = PathBuf::from(std::env::var_os("HOME")?);
            if cfg!(target_os = "macos") {
                home.join("Library").join("Caches")
            } else {
                home.join(".cache")
            }
        }
    };
    Some(base.join(CACHE_NAME))
}

/// The file that holds the library steps of the project in `project`.
pub fn cache_file(project: &Path) -> Option<PathBuf> {
    Some(
        cache_folder()?
            .join("classpaths")
            .join(format!("{}.json", project_key(project))),
    )
}

/// A name for the project in `project` in the cache folder: its folder's
/// name and a key of its whole path, the same from one helper to the next.
pub fn project_key(project: &Path) -> String {
    let project = fs::canonicalize(project).unwrap_or_else(|_| project.to_path_buf());
    let name = project
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let key = fnv(project.as_os_str().as_encoded_bytes());
    format!("{name}-{key:016x}")
}

/// FNV-1a: a name for a path that stays the same from one helper to the
/// next.
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |hash, &byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// The library steps as the runner answers with them: those of the file the
/// `lsp` helper keeps, read again whenever it changed.
pub struct Steps {
    file: Option<PathBuf>,
    read: Option<(SystemTime, u64)>,
    steps: Vec<Step>,
}

impl Steps {
    pub fn of(project: &Path) -> Steps {
        Steps {
            file: cache_file(project),
            read: None,
            steps: Vec::new(),
        }
    }

    /// The file it reads.
    pub fn file(&self) -> Option<&Path> {
        self.file.as_deref()
    }

    /// The steps, and whether they were read again just now.
    pub fn current(&mut self) -> (&[Step], bool) {
        let stamp = self
            .file
            .as_ref()
            .and_then(|file| fs::metadata(file).ok())
            .map(|file| (file.modified().unwrap_or(UNIX_EPOCH), file.len()));
        let changed = stamp != self.read;
        if changed {
            self.read = stamp;
            self.steps = self
                .file
                .as_ref()
                .and_then(|file| Cache::load(file))
                .map(|cache| cache.steps())
                .unwrap_or_default();
        }
        (&self.steps, changed)
    }
}

/// What the `lsp` helper read of a project's classpath.
struct Cache {
    tool: Tool,
    /// The build files, each with its stamp, when the build tool was asked.
    build: BTreeMap<String, Value>,
    classpath: Vec<PathBuf>,
    entries: Vec<Entry>,
}

/// One entry of the classpath that is read: a JAR, or a class folder
/// outside the project.
#[derive(Clone)]
struct Entry {
    path: PathBuf,
    stamp: Value,
    methods: Vec<Value>,
    error: Option<String>,
}

impl Cache {
    fn load(file: &Path) -> Option<Cache> {
        let cache: Value = serde_json::from_slice(&fs::read(file).ok()?).ok()?;
        let tool = match cache["tool"].as_str()? {
            "maven" => Tool::Maven,
            "gradle" => Tool::Gradle,
            _ => return None,
        };
        let build = cache["build"]
            .as_object()?
            .iter()
            .map(|(path, stamp)| (path.clone(), stamp.clone()))
            .collect();
        let classpath = cache["classpath"]
            .as_array()?
            .iter()
            .filter_map(|entry| entry.as_str().map(PathBuf::from))
            .collect();
        let entries = cache["entries"]
            .as_array()?
            .iter()
            .filter_map(|entry| {
                Some(Entry {
                    path: PathBuf::from(entry["path"].as_str()?),
                    stamp: entry["stamp"].clone(),
                    methods: entry["methods"].as_array().cloned().unwrap_or_default(),
                    error: entry["error"].as_str().map(str::to_string),
                })
            })
            .collect();
        Some(Cache {
            tool,
            build,
            classpath,
            entries,
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "tool": match self.tool { Tool::Maven => "maven", Tool::Gradle => "gradle" },
            "build": self.build,
            "classpath": self.classpath,
            "entries": self.entries.iter().map(|entry| json!({
                "path": entry.path,
                "stamp": entry.stamp,
                "methods": entry.methods,
                "error": entry.error,
            })).collect::<Vec<_>>(),
        })
    }

    /// Writes it whole or not at all: the runner may read it meanwhile.
    fn save(&self, file: &Path) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let written = file.with_extension(format!("json.{}", std::process::id()));
        fs::write(&written, self.to_json().to_string())?;
        fs::rename(&written, file)
    }

    fn steps(&self) -> Vec<Step> {
        self.entries
            .iter()
            .flat_map(|entry| entry.methods.iter().map(move |method| (entry, method)))
            .flat_map(|(entry, method)| steps_of_method(&entry.path, method))
            .collect()
    }
}

fn steps_of_method(container: &Path, method: &Value) -> Vec<Step> {
    let aliases: Vec<String> = method["texts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|text| text.as_str().map(str::to_string))
        .collect();
    let number = |i: usize| {
        method["range"][i]
            .as_u64()
            .and_then(|n| usize::try_from(n).ok())
            .unwrap_or(0)
    };
    let range = Range {
        start: Position {
            line: number(0),
            character: number(1),
        },
        end: Position {
            line: number(2),
            character: number(3),
        },
    };
    aliases
        .iter()
        .map(|text| Step {
            text: text.clone(),
            value: kotlin::step_value(text),
            aliases: aliases.clone(),
            class: method["class"].as_str().unwrap_or_default().to_string(),
            source_file: method["source"].as_str().map(str::to_string),
            container: container.to_path_buf(),
            location: method["location"].as_str().unwrap_or_default().to_string(),
            range,
        })
        .collect()
}

/// What the watcher tells the `lsp` helper.
pub enum Told {
    /// The library steps in this file changed.
    Changed(PathBuf),
    /// The classpath could not be read: what the user is told.
    Failed(String),
}

/// Reads the library steps of a project and reads them again when they may
/// have changed, for as long as it is kept; then stops the build tool if it
/// is still asked.
pub struct Watcher {
    running: classpath::Running,
}

impl Watcher {
    pub fn start(project: PathBuf, log: Log, tell: impl Fn(Told) + Send + 'static) -> Watcher {
        let running = classpath::Running::default();
        thread::spawn({
            let running = Arc::clone(&running);
            move || watch(&project, &log, &tell, &running)
        });
        Watcher { running }
    }
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(group) = *self.running.lock().unwrap_or_else(PoisonError::into_inner) {
            // SAFETY: kill(2) takes plain integers and touches no memory.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
    }
}

/// What the classpath was read from: the build files and the stamps of the
/// entries it gave.
#[derive(PartialEq)]
struct Inputs {
    build: BTreeMap<String, Value>,
    entries: Vec<Value>,
}

fn watch(project: &Path, log: &Log, tell: &dyn Fn(Told), running: &classpath::Running) {
    let Some(file) = cache_file(project) else {
        log.line("library steps: HOME is not set, so there is no cache folder; they are not read");
        return;
    };
    let mut cache = Cache::load(&file);
    // Whether what was kept is still to be checked against what it was
    // read from.
    let mut kept = cache.is_some();
    // What a failed attempt was made from: it is not made again until one
    // of them changes.
    let mut failed: Option<Inputs> = None;
    let mut told_no_tool = false;
    loop {
        let Some(tool) = classpath::tool(project) else {
            if !told_no_tool {
                log.line("library steps: the project has no pom.xml or build.gradle; no classpath is read");
                told_no_tool = true;
            }
            thread::sleep(POLL);
            continue;
        };
        told_no_tool = false;
        let build = build_stamps(
            project,
            tool,
            cache.as_ref().map_or(&[], |cache| &cache.classpath),
        );
        let entries = cache.as_ref().map_or_else(Vec::new, |cache| {
            cache
                .entries
                .iter()
                .map(|entry| stamp(&entry.path))
                .collect()
        });
        let inputs = Inputs { build, entries };
        let why = match (&cache, &failed) {
            (Some(cache), _) => why_again(cache, tool, &inputs),
            (None, Some(failed)) => {
                (failed.build != inputs.build).then(|| changed_files(&failed.build, &inputs.build))
            }
            (None, None) => Some("nothing is kept of it yet".to_string()),
        };
        let changed = cache.as_ref().map_or_else(Vec::new, |cache| {
            cache
                .entries
                .iter()
                .zip(&inputs.entries)
                .filter(|(entry, now)| entry.stamp != **now)
                .map(|(entry, _)| entry.path.clone())
                .collect()
        });
        if std::mem::take(&mut kept)
            && let Some(cache) = &cache
            && why.is_none()
            && changed.is_empty()
        {
            log.line(&format!(
                "classpath: kept in {} with {} step texts of the project's libraries; nothing \
                 it was read from has changed, so the build tool is not asked again",
                file.display(),
                cache.steps().len()
            ));
        }
        if failed.as_ref() == Some(&inputs) {
            // The build tool failed on these, and is not asked again
            // before one of them changes.
        } else if let Some(why) = why {
            if cache.is_some() || failed.is_some() {
                log.line(&format!("classpath: asked again: {why}"));
            } else {
                log.line(&format!(
                    "classpath: asked, away from Gauge's answers: {why}"
                ));
            }
            match ask(project, tool, cache.as_ref(), log, running) {
                Ok(read) => {
                    failed = None;
                    cache = Some(store(&file, cache.as_ref(), read, log, tell));
                }
                Err(failure) => {
                    let message = failure.message(project);
                    log.line(&format!("classpath: {message}"));
                    tell(Told::Failed(message));
                    failed = Some(inputs);
                }
            }
        } else if let Some(old) = cache.as_ref().filter(|_| !changed.is_empty()) {
            let mut read = Cache {
                tool,
                build: old.build.clone(),
                classpath: old.classpath.clone(),
                entries: old.entries.clone(),
            };
            let started = Instant::now();
            for entry in &mut read.entries {
                if changed.contains(&entry.path) {
                    *entry = read_entry(&entry.path, log);
                }
            }
            log.line(&format!(
                "library steps: read again {} in {} ms",
                list(&changed),
                started.elapsed().as_millis()
            ));
            cache = Some(store(&file, cache.as_ref(), read, log, tell));
        }
        thread::sleep(POLL);
    }
}

/// Why the build tool is asked again, if it is.
fn why_again(cache: &Cache, tool: Tool, inputs: &Inputs) -> Option<String> {
    if cache.tool != tool {
        return Some("the project's build tool changed".into());
    }
    if cache.build != inputs.build {
        return Some(changed_files(&cache.build, &inputs.build));
    }
    let appeared: Vec<PathBuf> = cache
        .entries
        .iter()
        .zip(&inputs.entries)
        .filter(|(entry, now)| {
            entry.stamp.get("beside") != now.get("beside") || entry.stamp.is_null() != now.is_null()
        })
        .map(|(entry, _)| entry.path.clone())
        .collect();
    (!appeared.is_empty()).then(|| format!("JARs changed beside {}", list(&appeared)))
}

/// Which build files changed between two of their stamps.
fn changed_files(before: &BTreeMap<String, Value>, now: &BTreeMap<String, Value>) -> String {
    let changed: std::collections::BTreeSet<PathBuf> = before
        .keys()
        .chain(now.keys())
        .filter(|path| before.get(*path) != now.get(*path))
        .map(PathBuf::from)
        .collect();
    format!("{} changed", list(&changed.into_iter().collect::<Vec<_>>()))
}

fn list(paths: &[PathBuf]) -> String {
    paths
        .iter()
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Asks the build tool for the classpath and reads its entries, taking
/// those that have not changed from `cache`.
fn ask(
    project: &Path,
    tool: Tool,
    cache: Option<&Cache>,
    log: &Log,
    running: &classpath::Running,
) -> Result<Cache, classpath::Failure> {
    let started = Instant::now();
    let (command, classpath) = classpath::read(tool, project, running)?;
    let build = build_stamps(project, tool, &classpath);
    log.line(&format!(
        "classpath: `{command}` gave {} entries in {} ms",
        classpath.len(),
        started.elapsed().as_millis()
    ));
    let started = Instant::now();
    let mut entries = Vec::new();
    let mut read = 0;
    for path in &classpath {
        // The project's own classes, and its folders that a build has not
        // made yet.
        if !path.is_file() && inside(project, path) {
            continue;
        }
        let now = stamp(path);
        let kept = cache
            .and_then(|cache| cache.entries.iter().find(|entry| &entry.path == path))
            .filter(|entry| entry.stamp == now);
        match kept {
            Some(entry) => entries.push(entry.clone()),
            None => {
                read += 1;
                entries.push(read_entry(path, log));
            }
        }
    }
    let cache = Cache {
        tool,
        build,
        classpath,
        entries,
    };
    log.line(&format!(
        "library steps: {} texts in {} of {} JARs and class folders; {read} read in {} ms",
        cache.steps().len(),
        cache
            .entries
            .iter()
            .filter(|entry| !entry.methods.is_empty())
            .count(),
        cache.entries.len(),
        started.elapsed().as_millis()
    ));
    Ok(cache)
}

/// Keeps what was read, and tells when the steps changed. What cannot be
/// written is still what the next poll compares with, so that the build
/// tool is not asked again for it; the runner then does not get it.
fn store(file: &Path, old: Option<&Cache>, read: Cache, log: &Log, tell: &dyn Fn(Told)) -> Cache {
    let before = old.map(Cache::steps).unwrap_or_default();
    let after = read.steps();
    match read.save(file) {
        Err(error) => log.line(&format!(
            "library steps: cannot keep them in {}, so Gauge does not get them: {error}",
            file.display()
        )),
        Ok(()) if before != after => tell(Told::Changed(file.to_path_buf())),
        Ok(()) => {}
    }
    read
}

fn inside(project: &Path, path: &Path) -> bool {
    resolved(path).starts_with(resolved(project))
}

/// `path` with no link in it, as far as it exists.
fn resolved(path: &Path) -> PathBuf {
    let mut rest = Vec::new();
    let mut existing = path;
    loop {
        if let Ok(resolved) = fs::canonicalize(existing) {
            return rest
                .iter()
                .rev()
                .fold(resolved, |path, name| path.join(name));
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return path.to_path_buf(),
        }
    }
}

/// The build files of the project in `project`, whether or not they exist
/// so that one made later is seen, and of the modules whose classes are on
/// `classpath`, each with its stamp.
fn build_stamps(project: &Path, tool: Tool, classpath: &[PathBuf]) -> BTreeMap<String, Value> {
    let mut files: Vec<PathBuf> = classpath::build_files(tool)
        .iter()
        .map(|file| project.join(file))
        .collect();
    let resolved_project = resolved(project);
    for entry in classpath {
        let Ok(inside) = resolved(entry)
            .strip_prefix(&resolved_project)
            .map(Path::to_path_buf)
        else {
            continue;
        };
        for module in inside.ancestors().skip(1) {
            for file in classpath::module_build_files(tool) {
                let file = project.join(module).join(file);
                if file.is_file() && !files.contains(&file) {
                    files.push(file);
                }
            }
        }
    }
    files
        .into_iter()
        .map(|file| (file.display().to_string(), file_stamp(&file)))
        .collect()
}

fn nanos(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH).map_or(0, |since| {
        u64::try_from(since.as_nanos()).unwrap_or(u64::MAX)
    })
}

fn file_stamp(path: &Path) -> Value {
    match fs::metadata(path) {
        Ok(file) => json!([nanos(file.modified().unwrap_or(UNIX_EPOCH)), file.len()]),
        Err(_) => Value::Null,
    }
}

/// What tells whether an entry of the classpath changed: for a JAR, its
/// time and size, and the JARs in its folder and in the folders beside it
/// (where Maven and Gradle keep a library's other builds and its sources
/// JAR); for a class folder, the time of its newest class and how many it
/// holds; null when there is none.
fn stamp(path: &Path) -> Value {
    let Ok(metadata) = fs::metadata(path) else {
        return Value::Null;
    };
    if metadata.is_dir() {
        let mut newest = 0;
        let mut count = 0;
        for class in class_files(path) {
            count += 1;
            if let Ok(file) = fs::metadata(&class) {
                newest = newest.max(nanos(file.modified().unwrap_or(UNIX_EPOCH)));
            }
        }
        return json!({"newest": newest, "classes": count});
    }
    json!({
        "file": [nanos(metadata.modified().unwrap_or(UNIX_EPOCH)), metadata.len()],
        "beside": beside(path),
    })
}

/// The JARs in the folder of `jar` and in the folders beside it, by their
/// path from the folder above.
fn beside(jar: &Path) -> Vec<String> {
    let Some(folder) = jar.parent() else {
        return Vec::new();
    };
    let above = folder.parent().unwrap_or(folder);
    let mut folders = vec![folder.to_path_buf()];
    if let Ok(entries) = fs::read_dir(above) {
        folders.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path())
                .filter(|path| path != folder),
        );
    }
    let mut jars: Vec<String> = folders
        .iter()
        .filter_map(|folder| fs::read_dir(folder).ok())
        .flat_map(|entries| entries.flatten())
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|extension| extension == "jar"))
        .filter_map(|path| {
            path.strip_prefix(above)
                .ok()
                .map(|path| path.display().to_string())
        })
        .collect();
    jars.sort();
    jars
}

/// The sources JAR of `jar`: `<name>-sources.jar`, in its folder or in a
/// folder beside it.
fn sources_of(jar: &Path) -> Option<PathBuf> {
    let name = format!("{}-sources.jar", jar.file_stem()?.to_string_lossy());
    let folder = jar.parent()?;
    let here = folder.join(&name);
    if here.is_file() {
        return Some(here);
    }
    let above = folder.parent()?;
    fs::read_dir(above)
        .ok()?
        .flatten()
        .map(|entry| entry.path().join(&name))
        .find(|path| path.is_file())
}

fn class_files(folder: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = fs::read_dir(&folder) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match entry.file_type() {
                Ok(kind) if kind.is_dir() => folders.push(path),
                Ok(kind) if kind.is_file() && path.extension().is_some_and(|e| e == "class") => {
                    found.push(path);
                }
                _ => {}
            }
        }
    }
    found.sort();
    found
}

/// Reads the `@Step` methods of one entry of the classpath. An entry that
/// cannot be read is named in the log, and the others are read all the same.
fn read_entry(path: &Path, log: &Log) -> Entry {
    let stamp = stamp(path);
    let read = if stamp.is_null() {
        Ok(Vec::new())
    } else if path.is_dir() {
        read_folder(path)
    } else {
        read_jar(path)
    };
    let (methods, error) = match read {
        Ok(methods) => (methods, None),
        Err(error) => {
            log.line(&format!(
                "library steps: cannot read {}: {error}",
                path.display()
            ));
            (Vec::new(), Some(error))
        }
    };
    Entry {
        path: path.to_path_buf(),
        stamp,
        methods,
        error,
    }
}

fn read_folder(folder: &Path) -> Result<Vec<Value>, String> {
    let mut methods = Vec::new();
    for file in class_files(folder) {
        let bytes = fs::read(&file).map_err(|error| format!("{}: {error}", file.display()))?;
        if !classfile::may_have_steps(&bytes) {
            continue;
        }
        let class =
            classfile::read(&bytes).map_err(|error| format!("{}: {error}", file.display()))?;
        let entry = file.strip_prefix(folder).map_or_else(
            |_| file.display().to_string(),
            |entry| entry.display().to_string(),
        );
        for step in &class.steps {
            methods.push(method(
                &class,
                step,
                &format!("{}{INSIDE}{entry}", folder.display()),
                class_range(step),
            ));
        }
    }
    Ok(methods)
}

fn read_jar(jar: &Path) -> Result<Vec<Value>, String> {
    let file = fs::File::open(jar).map_err(|error| error.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|error| error.to_string())?;
    let mut classes = Vec::new();
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|error| error.to_string())?;
        let name = entry
            .name()
            .map_err(|error| error.to_string())?
            .into_owned();
        if !entry.is_file() || !name.ends_with(".class") {
            continue;
        }
        let mut bytes = Vec::with_capacity(usize::try_from(entry.size()).unwrap_or(0));
        entry
            .read_to_end(&mut bytes)
            .map_err(|error| format!("{name}: {error}"))?;
        if classfile::may_have_steps(&bytes) {
            let class = classfile::read(&bytes).map_err(|error| format!("{name}: {error}"))?;
            if !class.steps.is_empty() {
                classes.push((name, class));
            }
        }
    }
    let mut sources = sources_of(jar).and_then(|sources| {
        let archive = zip::ZipArchive::new(fs::File::open(&sources).ok()?).ok()?;
        Some((sources, archive))
    });
    let mut methods = Vec::new();
    for (name, class) in &classes {
        let source = sources
            .as_mut()
            .and_then(|(sources, archive)| source_of(sources, archive, name, class));
        for step in &class.steps {
            let in_source = source.as_ref().and_then(|(location, text)| {
                Some((location.clone(), source_range(location, text, step)?))
            });
            let (location, range) = in_source.unwrap_or_else(|| {
                (
                    format!("{}{INSIDE}{name}", jar.display()),
                    class_range(step),
                )
            });
            methods.push(method(class, step, &location, range));
        }
    }
    Ok(methods)
}

/// The source of the class at `entry` in a sources JAR: its location and
/// text. It is where the class's package and source file name put it.
fn source_of(
    sources: &Path,
    archive: &mut zip::ZipArchive<fs::File>,
    entry: &str,
    class: &classfile::Class,
) -> Option<(String, String)> {
    let package = entry.rsplit_once('/').map_or("", |(package, _)| package);
    let file = class.source_file.as_deref()?;
    let path = if package.is_empty() {
        file.to_string()
    } else {
        format!("{package}/{file}")
    };
    let mut text = String::new();
    archive
        .by_name(&path)
        .ok()?
        .read_to_string(&mut text)
        .ok()?;
    Some((format!("{}{INSIDE}{path}", sources.display()), text))
}

/// Where a step's method is in its source, when the source has it: a
/// sources JAR older than its JAR may not. In Kotlin, the whole function,
/// as for the project's own steps, when the step's text is read in it, else
/// the line the function is declared on; else the method's first line.
fn source_range(location: &str, text: &str, step: &classfile::StepMethod) -> Option<Range> {
    let call = format!("{}(", step.name);
    if !text.contains(&call) {
        return None;
    }
    if location.ends_with(".kt") {
        let value = step.texts.first().map(|text| kotlin::step_value(text));
        let found = kotlin::steps_of(Path::new(location), text)
            .into_iter()
            .find(|entry| Some(&entry.value) == value.as_ref());
        if let Some(entry) = found {
            return Some(entry.function);
        }
        let declared = text
            .lines()
            .position(|line| line.contains("fun ") && line.contains(&call));
        if let Some(line) = declared {
            let at = Position { line, character: 0 };
            return Some(Range { start: at, end: at });
        }
    }
    Some(class_range(step))
}

fn class_range(step: &classfile::StepMethod) -> Range {
    let line = step
        .line
        .and_then(|line| usize::try_from(line).ok())
        .map_or(0, |line| line.saturating_sub(1));
    let at = Position { line, character: 0 };
    Range { start: at, end: at }
}

fn method(
    class: &classfile::Class,
    step: &classfile::StepMethod,
    location: &str,
    range: Range,
) -> Value {
    json!({
        "class": class.name,
        "source": class.source_file,
        "method": step.name,
        "texts": step.texts,
        "location": location,
        "range": [range.start.line, range.start.character, range.end.line, range.end.character],
    })
}

/// The helper's answer to Zed's request for a definition, when the daemon
/// answered `answer` with a place inside a JAR or a class folder: the
/// source opened as a file of its own, or a message that says where the
/// step is. With the message, the definition is an error with the same
/// text, not an empty answer: Zed looks for a step's references when its
/// definition is empty, and would open their list. `None` for any other
/// answer.
pub fn open(answer: &Value) -> Option<(Value, Option<Value>)> {
    open_in(answer, cache_folder().as_deref())
}

/// [`open`], writing sources under the cache folder `cache`.
fn open_in(answer: &Value, cache: Option<&Path>) -> Option<(Value, Option<Value>)> {
    let uri = answer["result"]["uri"].as_str()?;
    let path = path_of(uri)?;
    let path = path.to_str()?;
    let (container, entry) = path.rsplit_once(INSIDE)?;
    let container = Path::new(container);
    if !container.exists() {
        return None;
    }
    let mut answer = answer.clone();
    if let Some(class) = entry.strip_suffix(".class") {
        let class = class.replace('/', ".");
        let message = if container.is_dir() {
            format!(
                "No source to open: this step is implemented in the class {class} of the \
                 folder {}.",
                container.display()
            )
        } else {
            format!(
                "No source to open: this step is implemented in the class {class} of {}, \
                 whose source is not in a sources JAR beside it.",
                container.display()
            )
        };
        return Some(not_opened(&answer, message));
    }
    match extract(container, entry, cache) {
        Ok(file) => {
            answer["result"]["uri"] = json!(uri_of(&file));
            Some((answer, None))
        }
        Err(error) => {
            let message = format!(
                "The source of this step, {entry} in {}, cannot be opened: {error}",
                container.display()
            );
            Some(not_opened(&answer, message))
        }
    }
}

/// The daemon's `answer` as an error that says `message`, and the message
/// shown to the user.
fn not_opened(answer: &Value, message: String) -> (Value, Option<Value>) {
    let error = json!({"jsonrpc": "2.0", "id": answer["id"],
                       "error": {"code": REQUEST_FAILED, "message": message}});
    let told = json!({"jsonrpc": "2.0", "method": "window/showMessage",
                      "params": {"type": 3, "message": message}});
    (error, Some(told))
}

/// Writes `entry` of the JAR `container` as a file in the cache folder, read
/// only, unless it is there: a build of the JAR has its own folder.
fn extract(container: &Path, entry: &str, cache: Option<&Path>) -> io::Result<PathBuf> {
    let missing = || io::Error::new(io::ErrorKind::NotFound, "there is no cache folder");
    let metadata = fs::metadata(container)?;
    let stem = container
        .file_stem()
        .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned());
    let key = fnv(format!("{}:{}", container.display(), nanos(metadata.modified()?)).as_bytes());
    let file = cache
        .ok_or_else(missing)?
        .join("sources")
        .join(format!("{stem}-{key:08x}"))
        .join(entry);
    if file.is_file() {
        return Ok(file);
    }
    let mut archive = zip::ZipArchive::new(fs::File::open(container)?).map_err(io::Error::other)?;
    let mut text = Vec::new();
    archive
        .by_name(entry)
        .map_err(io::Error::other)?
        .read_to_end(&mut text)?;
    if let Some(folder) = file.parent() {
        fs::create_dir_all(folder)?;
    }
    let written = file.with_extension(format!("part{}", std::process::id()));
    fs::write(&written, text)?;
    fs::set_permissions(&written, fs::Permissions::from_mode(0o444))?;
    fs::rename(&written, &file)?;
    Ok(file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jars;

    const SOURCE: &str = "package com.example\n\nimport com.thoughtworks.gauge.Step\n\n\
                          class LibSteps {\n    @Step(\"Greet <name>\", \"Hello <name>\")\n    \
                          fun greet(name: String) {\n        println(name)\n    }\n}\n";

    /// A library's JAR in a Maven repository's layout, with one class of
    /// steps compiled from SOURCE.
    fn library(dir: &Path) -> PathBuf {
        let jar = dir.join("repo/com/example/lib/1.0/lib-1.0.jar");
        let class = jars::class(
            "com/example/LibSteps",
            "LibSteps.kt",
            &[
                ("<init>", &[], 5),
                ("greet", &["Greet <name>", "Hello <name>"], 8),
            ],
        );
        let plain = jars::class("com/example/Plain", "Plain.kt", &[("run", &[], 1)]);
        jars::jar(
            &jar,
            &[
                ("META-INF/MANIFEST.MF", b"Manifest-Version: 1.0\n"),
                ("com/example/LibSteps.class", &class),
                ("com/example/Plain.class", &plain),
            ],
        );
        jar
    }

    fn texts_and_places(methods: &[Value]) -> Vec<(Value, String, Value)> {
        methods
            .iter()
            .map(|method| {
                (
                    method["texts"].clone(),
                    method["location"].as_str().unwrap().to_string(),
                    method["range"].clone(),
                )
            })
            .collect()
    }

    #[test]
    fn without_a_sources_jar_a_step_is_placed_at_its_class_inside_the_jar() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        let methods = read_jar(&jar).unwrap();
        assert_eq!(
            texts_and_places(&methods),
            [(
                json!(["Greet <name>", "Hello <name>"]),
                format!("{}!/com/example/LibSteps.class", jar.display()),
                json!([7, 0, 7, 0])
            )]
        );
        assert_eq!(methods[0]["class"], "com.example.LibSteps");
    }

    #[test]
    fn with_a_sources_jar_beside_it_a_step_is_placed_at_its_function_in_the_source() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        let sources = jar.with_file_name("lib-1.0-sources.jar");
        jars::jar(&sources, &[("com/example/LibSteps.kt", SOURCE.as_bytes())]);
        assert_eq!(
            texts_and_places(&read_jar(&jar).unwrap()),
            [(
                json!(["Greet <name>", "Hello <name>"]),
                format!("{}!/com/example/LibSteps.kt", sources.display()),
                json!([5, 4, 8, 5])
            )]
        );
    }

    #[test]
    fn a_sources_jar_without_the_step_s_function_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        // Older than the JAR: the function is not in it yet.
        let older = "package com.example\n\nclass LibSteps {\n}\n";
        jars::jar(
            &jar.with_file_name("lib-1.0-sources.jar"),
            &[("com/example/LibSteps.kt", older.as_bytes())],
        );
        assert_eq!(
            texts_and_places(&read_jar(&jar).unwrap())[0].1,
            format!("{}!/com/example/LibSteps.class", jar.display())
        );
    }

    #[test]
    fn a_sources_jar_is_found_in_a_folder_beside_the_jar_s_as_gradle_keeps_it() {
        let dir = tempfile::tempdir().unwrap();
        let version = dir.path().join("files-2.1/com.example/lib/1.0");
        let jar = version.join("1a2b/lib-1.0.jar");
        jars::jar(&jar, &[]);
        let sources = version.join("3c4d/lib-1.0-sources.jar");
        jars::jar(&sources, &[]);
        assert_eq!(sources_of(&jar), Some(sources));
        assert_eq!(sources_of(&version.join("1a2b/other.jar")), None);
    }

    #[test]
    fn a_jar_built_again_or_a_jar_beside_it_changes_its_stamp() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        let first = stamp(&jar);
        assert_eq!(first["beside"], json!(["1.0/lib-1.0.jar"]));
        jars::jar(&jar.with_file_name("lib-1.0-sources.jar"), &[]);
        let second = stamp(&jar);
        assert_eq!(
            second["beside"],
            json!(["1.0/lib-1.0-sources.jar", "1.0/lib-1.0.jar"])
        );
        jars::jar(&jar, &[("a", b"longer than before")]);
        assert_ne!(stamp(&jar)["file"], second["file"]);
        assert_eq!(stamp(&dir.path().join("missing.jar")), Value::Null);
    }

    #[test]
    fn a_class_folder_s_steps_are_placed_at_their_class_in_it() {
        let dir = tempfile::tempdir().unwrap();
        let classes = dir.path().join("classes");
        fs::create_dir_all(classes.join("com/example")).unwrap();
        let class = jars::class(
            "com/example/Steps",
            "Steps.java",
            &[("once", &["Once"], 12)],
        );
        fs::write(classes.join("com/example/Steps.class"), class).unwrap();
        assert_eq!(
            texts_and_places(&read_folder(&classes).unwrap()),
            [(
                json!(["Once"]),
                format!("{}!/com/example/Steps.class", classes.display()),
                json!([11, 0, 11, 0])
            )]
        );
        assert_eq!(stamp(&classes)["classes"], 1);
    }

    #[test]
    fn the_build_files_are_the_project_s_and_those_of_its_modules_on_the_classpath() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        for module in ["", "shared", "unused"] {
            fs::create_dir_all(project.join(module).join("target/classes")).unwrap();
            fs::write(project.join(module).join("pom.xml"), "<project/>").unwrap();
        }
        let classpath = [
            project.join("shared/target/classes"),
            project.join("target/test-classes"),
            dir.path().join("elsewhere/target/classes"),
        ];
        let stamps = build_stamps(&project, Tool::Maven, &classpath);
        let files: Vec<&String> = stamps.keys().collect();
        let named = |path: &str| project.join(path).display().to_string();
        assert_eq!(files, [&named("pom.xml"), &named("shared/pom.xml")]);
        let gradle = build_stamps(&project, Tool::Gradle, &[]);
        assert_eq!(gradle[&named("build.gradle.kts")], Value::Null);
        assert!(gradle.contains_key(&named("gradle/libs.versions.toml")));
    }

    #[test]
    fn what_is_kept_is_read_again_by_the_runner_when_it_changes() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        let file = dir.path().join("kept.json");
        let mut steps = Steps {
            file: Some(file.clone()),
            read: None,
            steps: Vec::new(),
        };
        assert_eq!(steps.current().0.len(), 0);
        let mut cache = Cache {
            tool: Tool::Maven,
            build: BTreeMap::new(),
            classpath: vec![jar.clone()],
            entries: vec![Entry {
                path: jar.clone(),
                stamp: stamp(&jar),
                methods: read_jar(&jar).unwrap(),
                error: None,
            }],
        };
        cache.save(&file).unwrap();
        let (read, again) = steps.current();
        assert!(again);
        let read: Vec<_> = read
            .iter()
            .map(|step| (step.text.as_str(), step.value.as_str(), step.aliases.len()))
            .collect();
        assert_eq!(
            read,
            [
                ("Greet <name>", "Greet {}", 2),
                ("Hello <name>", "Hello {}", 2)
            ]
        );
        assert!(!steps.current().1);
        cache.entries.clear();
        cache.save(&file).unwrap();
        assert_eq!(steps.current().0.len(), 0);
    }

    #[test]
    fn a_place_inside_a_jar_is_opened_as_a_file_of_its_own_or_told() {
        let dir = tempfile::tempdir().unwrap();
        let jar = library(dir.path());
        let sources = jar.with_file_name("lib-1.0-sources.jar");
        jars::jar(&sources, &[("com/example/LibSteps.kt", SOURCE.as_bytes())]);
        let cache = dir.path().join("cache");
        let answer = |path: String| {
            json!({"jsonrpc": "2.0", "id": 3, "result": {"uri": uri_of(Path::new(&path)),
                   "range": {"start": {"line": 5, "character": 4}, "end": {"line": 8, "character": 5}}}})
        };

        let source = answer(format!("{}!/com/example/LibSteps.kt", sources.display()));
        let (opened, told) = open_in(&source, Some(&cache)).unwrap();
        assert_eq!(told, None);
        let file = path_of(opened["result"]["uri"].as_str().unwrap()).unwrap();
        assert!(
            file.starts_with(cache.join("sources")),
            "{}",
            file.display()
        );
        assert!(file.ends_with("com/example/LibSteps.kt"));
        assert_eq!(fs::read_to_string(&file).unwrap(), SOURCE);
        assert!(fs::metadata(&file).unwrap().permissions().readonly());
        assert_eq!(opened["result"]["range"], source["result"]["range"]);
        assert_eq!(open_in(&source, Some(&cache)).unwrap().0, opened);

        let class = answer(format!("{}!/com/example/LibSteps.class", jar.display()));
        let (opened, told) = open_in(&class, Some(&cache)).unwrap();
        let message = format!(
            "No source to open: this step is implemented in the class com.example.LibSteps \
             of {}, whose source is not in a sources JAR beside it.",
            jar.display()
        );
        assert_eq!(
            opened,
            json!({"jsonrpc": "2.0", "id": 3,
                   "error": {"code": REQUEST_FAILED, "message": message}})
        );
        let told = told.unwrap();
        assert_eq!(told["method"], "window/showMessage");
        assert_eq!(told["params"]["type"], 3);
        assert_eq!(told["params"]["message"], message);

        let own = answer(dir.path().join("Steps.kt").display().to_string());
        assert!(open_in(&own, Some(&cache)).is_none());
        assert!(open_in(&json!({"id": 3, "result": null}), Some(&cache)).is_none());
    }
}
