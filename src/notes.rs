//! Lists Markdown notes inside the watched folders and filters them for search.

pub(crate) mod search;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

pub const MAX_NOTES_PER_FOLDER: usize = 5000;
const MAX_INDEXED_BYTES: usize = 256 * 1024;
const SKIPPED_DIRS: &[&str] = &["node_modules", "target"];

#[derive(Debug, Clone)]
pub struct Note {
    pub path: PathBuf,
    pub title: String,
    /// Directory shown under the title. Same-named notes include their differing paths.
    pub folder_label: String,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    /// Lower-cased file text used for search.
    haystack: Arc<str>,
    pub(crate) body: Arc<str>,
    relative: String,
    pub index_warning: Option<String>,
    indexed_bytes: usize,
    fingerprint: Option<FileFingerprint>,
}

/// Include ctime and file identity: a replacement may preserve both length and mtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileFingerprint(u64, u64, u64, i64, i64, i64, i64);

#[cfg(unix)]
fn fingerprint(metadata: &fs::Metadata) -> Option<FileFingerprint> {
    use std::os::unix::fs::MetadataExt;
    Some(FileFingerprint(
        metadata.dev(),
        metadata.ino(),
        metadata.len(),
        metadata.mtime(),
        metadata.mtime_nsec(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    ))
}
#[cfg(not(unix))]
fn fingerprint(_: &fs::Metadata) -> Option<FileFingerprint> {
    None
}

impl Note {
    /// A newly created copy can have an older preserved modification time.
    pub fn updated_at(&self) -> Option<SystemTime> {
        self.created.max(self.modified)
    }
}

/// Latest notes across watched folders; overlapping roots do not duplicate a file.
pub fn recent_notes(library: &[FolderNotes]) -> Vec<&Note> {
    recent_unpinned(library, &[])
}

pub(crate) fn recent_unpinned<'a>(library: &'a [FolderNotes], pinned: &[PathBuf]) -> Vec<&'a Note> {
    let mut seen: HashSet<_> = pinned.iter().collect();
    let mut notes: Vec<_> = library
        .iter()
        .flat_map(|group| &group.notes)
        .filter(|note| seen.insert(&note.path))
        .collect();
    notes.sort_by(|a, b| {
        b.updated_at()
            .cmp(&a.updated_at())
            .then(a.path.cmp(&b.path))
    });
    notes.truncate(30);
    notes
}

#[derive(Debug, Clone)]
pub struct FolderNotes {
    pub folder: PathBuf,
    pub exists: bool,
    pub notes: Vec<Note>,
    pub scan_errors: Vec<String>,
}

pub fn scan(folders: &[PathBuf]) -> Vec<FolderNotes> {
    scan_reusing(folders, &[])
}

/// Reuse complete entries with an unchanged file identity and change timestamp.
pub fn scan_reusing(folders: &[PathBuf], previous: &[FolderNotes]) -> Vec<FolderNotes> {
    scan_reusing_with_limit(folders, previous, MAX_INDEXED_BYTES)
}

/// Expanded scans stay bounded to 16 MiB per note.
pub fn scan_reusing_with_limit(
    folders: &[PathBuf],
    previous: &[FolderNotes],
    limit: usize,
) -> Vec<FolderNotes> {
    scan_page(
        folders,
        previous,
        limit,
        MAX_NOTES_PER_FOLDER,
        128 * 1024 * 1024,
    )
}

pub(crate) fn scan_page(
    folders: &[PathBuf],
    previous: &[FolderNotes],
    limit: usize,
    page: usize,
    total: usize,
) -> Vec<FolderNotes> {
    let limit = limit.min(16 * 1024 * 1024);
    let previous: HashMap<&Path, &Note> = previous
        .iter()
        .flat_map(|group| &group.notes)
        .map(|note| (note.path.as_path(), note))
        .collect();
    let quota = total / folders.len().max(1);
    let mut library: Vec<_> = folders
        .iter()
        .map(|folder| {
            let mut budget = quota;
            let mut notes = Vec::new();
            let exists = folder.is_dir();
            let mut scan_errors = Vec::new();
            if exists {
                walk(
                    folder,
                    &mut notes,
                    &previous,
                    (limit, page),
                    &mut budget,
                    &mut scan_errors,
                );
            }
            for note in &mut notes {
                note.relative = note
                    .path
                    .strip_prefix(folder.parent().unwrap_or(folder))
                    .unwrap_or(&note.path)
                    .to_string_lossy()
                    .into_owned();
            }
            notes.sort_by(|a, b| b.modified.cmp(&a.modified).then(a.title.cmp(&b.title)));
            FolderNotes {
                folder: folder.clone(),
                exists,
                notes,
                scan_errors,
            }
        })
        .collect();
    label_note_folders(&mut library);
    library
}

/// For repeated names, remove the directory prefix common to all their locations.
/// Compute captions on the scan thread, including notes in different watched roots.
fn label_note_folders(library: &mut [FolderNotes]) {
    let mut prefixes: HashMap<String, (PathBuf, bool)> = HashMap::new();
    let mut first_path_by_stem = HashMap::new();
    let mut show_extensions = HashSet::new();
    for note in library.iter().flat_map(|group| &group.notes) {
        let first = first_path_by_stem
            .entry(note.path.with_extension(""))
            .or_insert(&note.path);
        if *first != &note.path {
            show_extensions.insert((*first).clone());
            show_extensions.insert(note.path.clone());
        }
        let parent = note.path.parent().unwrap_or(Path::new(""));
        let (prefix, differs) = prefixes
            .entry(note.title.clone())
            .or_insert_with(|| (parent.to_path_buf(), false));
        if parent != *prefix {
            *differs = true;
            while !parent.starts_with(&*prefix) {
                if !prefix.pop() {
                    break;
                }
            }
        }
    }
    for note in library.iter_mut().flat_map(|group| &mut group.notes) {
        let (prefix, differs) = &prefixes[&note.title];
        let parent = note.path.parent().unwrap_or(Path::new(""));
        note.folder_label = if *differs {
            match parent.strip_prefix(prefix) {
                Ok(relative) if relative.as_os_str().is_empty() => {
                    format!("{}（上層）", crate::labels::file_name(parent))
                }
                Ok(relative) => relative.display().to_string(),
                Err(_) => parent.display().to_string(),
            }
        } else {
            crate::labels::file_name(parent)
        };
        if show_extensions.contains(&note.path) {
            note.title = crate::labels::file_name(&note.path);
        }
    }
}

fn walk(
    dir: &Path,
    notes: &mut Vec<Note>,
    previous: &HashMap<&Path, &Note>,
    (limit, page): (usize, usize),
    budget: &mut usize,
    errors: &mut Vec<String>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) => {
            errors.push(format!("{}：{err}", dir.display()));
            return;
        }
    };
    // Stable order keeps successive pages nested even on unsorted filesystems.
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by_cached_key(|e| e.as_ref().ok().map(|e| e.file_name()));
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(err) => {
                errors.push(format!("{}：{err}", dir.display()));
                continue;
            }
        };
        if notes.len() >= page {
            return;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let kind = match entry.file_type() {
            Ok(kind) => kind,
            Err(err) => {
                errors.push(format!("{}：{err}", path.display()));
                continue;
            }
        };
        if kind.is_dir() {
            if !SKIPPED_DIRS.contains(&name.as_str()) {
                walk(&path, notes, previous, (limit, page), budget, errors);
            }
        } else if kind.is_file() && is_markdown(&path) {
            let old = previous.get(path.as_path()).copied();
            let allowed = limit.min(*budget);
            let unchanged = old.filter(|old| {
                old.index_warning.is_none()
                    && old.indexed_bytes <= allowed
                    && old.fingerprint.is_some()
                    && fs::metadata(&path).ok().as_ref().and_then(fingerprint) == old.fingerprint
            });
            let note = if let Some(old) = unchanged {
                // Labels depend on other files and have to be recomputed after each scan.
                Note {
                    title: note_title(&path),
                    folder_label: String::new(),
                    ..old.clone()
                }
            } else {
                read_note_with_limit(path, old.map(|n| &n.haystack), allowed)
            };
            *budget = budget.saturating_sub(note.indexed_bytes);
            notes.push(note);
        }
    }
}

pub(crate) fn is_markdown(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.eq_ignore_ascii_case("md") || ext.eq_ignore_ascii_case("markdown"))
        .unwrap_or(false)
}

#[cfg(test)]
fn read_note(path: PathBuf, previous: Option<&Arc<str>>) -> Note {
    read_note_with_limit(path, previous, MAX_INDEXED_BYTES)
}

fn read_note_with_limit(path: PathBuf, previous: Option<&Arc<str>>, limit: usize) -> Note {
    let source = crate::safe_files::regular(&path);
    let metadata = source.as_ref().ok().and_then(|file| file.metadata().ok());
    let modified = metadata.as_ref().and_then(|m| m.modified().ok());
    let created = metadata.as_ref().and_then(|m| m.created().ok());
    // Bound the read itself, not only the retained prefix of a potentially huge file.
    let mut text = Vec::new();
    let result = source.and_then(|file| Ok(file.take(limit as u64).read_to_end(&mut text)?));
    let index_warning = match result {
        Err(err) => {
            text.clear();
            Some(format!("無法索引內容：{err}"))
        }
        Ok(_) if metadata.as_ref().is_some_and(|m| m.len() > limit as u64) => {
            Some(format!("僅搜尋前 {} KiB，後續內容未索引", limit / 1024))
        }
        Ok(_) if std::str::from_utf8(&text).is_err() => {
            Some("內容含無效文字編碼，搜尋可能不完整".into())
        }
        _ => None,
    };
    let indexed_bytes = text.len();
    let title = note_title(&path);
    let body: Arc<str> = Arc::from(String::from_utf8_lossy(&text).as_ref());
    let haystack = body.to_lowercase();
    let haystack = match previous {
        Some(previous) if previous.as_ref() == haystack => Arc::clone(previous),
        _ => Arc::from(haystack),
    };
    Note {
        title,
        folder_label: String::new(),
        modified,
        created,
        relative: crate::labels::file_name(&path),
        path,
        body,
        haystack,
        index_warning,
        indexed_bytes,
        fingerprint: metadata.as_ref().and_then(fingerprint),
    }
}

/// Keep the hit near the leading edge, even when only a directory name matches.
pub fn snippet(note: &Note, words: &[String]) -> String {
    let first_hit = |text: &str| words.iter().filter_map(|word| text.find(word)).min();
    let (source, folded_hit) = if let Some(hit) = first_hit(&note.haystack) {
        (note.body.as_ref(), hit)
    } else if let Some(hit) = first_hit(&note.relative.to_lowercase()) {
        (note.relative.as_str(), hit)
    } else {
        (note.body.as_ref(), 0)
    };
    // Unicode lowercasing can change byte counts (İ). Map back to the original.
    let mut offset = 0;
    let hit = source
        .char_indices()
        .find_map(|(i, c)| {
            offset += c.to_lowercase().map(char::len_utf8).sum::<usize>();
            (offset > folded_hit).then_some(i)
        })
        .unwrap_or(0);
    let start = source[..hit]
        .char_indices()
        .rev()
        .nth(2)
        .map_or(0, |(pos, _)| pos);
    let excerpt: String = source[start..]
        .chars()
        .take(110)
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .collect();
    format!("{}{}", if start > 0 { "…" } else { "" }, excerpt)
}

/// File name without the Markdown extension.
pub fn note_title(path: &Path) -> String {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string());
    if is_markdown(path) {
        if let Some(stem) = path.file_stem() {
            return stem.to_string_lossy().into_owned();
        }
    }
    name
}

/// Lower-cased words of a search query.
pub fn search_words(query: &str) -> Vec<String> {
    query
        .to_lowercase()
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// Every word must appear in the path or the text.
pub fn matches(note: &Note, words: &[String]) -> bool {
    let path = note.relative.to_lowercase();
    words
        .iter()
        .all(|word| path.contains(word) || note.haystack.contains(word))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, UNIX_EPOCH};
    use tempfile::tempdir;

    #[test]
    fn workbench_search_ignores_parent_and_preserves_case() {
        let d = tempdir().unwrap();
        let root = d.path().join("OnlyAncestor/Hub");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("文.md"), "CamelCase 驗證").unwrap();
        let lib = scan(&[root]);
        let n = &lib[0].notes[0];
        assert!(!matches(n, &search_words("OnlyAncestor")));
        assert!(snippet(n, &search_words("camel")).contains("CamelCase"));
    }

    #[test]
    fn snippets_keep_the_hit_near_the_start_even_when_only_the_path_matches() {
        let dir = tempdir().unwrap();
        let note = dir.path().join("檢查結果.md");
        fs::write(&note, format!("{}驗收文件下一段", "文字與表格".repeat(20))).unwrap();
        let note = read_note(note, None);
        for needle in ["驗收文件", "檢查結果"] {
            let text = snippet(&note, &search_words(needle));
            assert!(
                text.chars().take(10).collect::<String>().contains(needle),
                "{text}"
            );
        }
    }

    #[test]
    fn expanded_scan_finds_text_after_the_default_prefix() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("large.md");
        fs::write(
            &path,
            format!("{}needle雞蛋", "a".repeat(MAX_INDEXED_BYTES)),
        )
        .unwrap();
        let roots = [dir.path().to_path_buf()];
        let partial = scan(&roots);
        assert!(!matches(&partial[0].notes[0], &search_words("needle雞蛋")));
        assert!(partial[0].notes[0].index_warning.is_some());
        let full = scan_reusing_with_limit(&roots, &partial, 16 * 1024 * 1024);
        assert!(matches(&full[0].notes[0], &search_words("needle雞蛋")));
        assert!(full[0].notes[0].index_warning.is_none());
        assert!(snippet(&full[0].notes[0], &search_words("needle")).contains("needle"));
        let partial_again = scan_reusing(&roots, &full);
        assert!(!matches(
            &partial_again[0].notes[0],
            &search_words("needle")
        ));
    }

    #[test]
    fn bad_encoding_is_disclosed_and_snippets_stay_bounded() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, [255, 254]).unwrap();
        let first = scan(&[dir.path().to_path_buf()]);
        assert!(first[0].notes[0].index_warning.is_some());
        fs::write(&path, format!("{}終點", "雞".repeat(2000))).unwrap();
        let second = scan(&[dir.path().to_path_buf()]);
        let snippet = snippet(&second[0].notes[0], &search_words("終點"));
        assert!(snippet.contains("終點"));
        assert!(snippet.chars().count() <= 111);
    }

    fn sample(path: &str, created: Option<u64>, modified: Option<u64>) -> Note {
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        Note {
            path: PathBuf::from(path),
            title: note_title(Path::new(path)),
            folder_label: String::new(),
            created: created.map(at),
            modified: modified.map(at),
            haystack: Arc::from(""),
            body: Arc::from(""),
            relative: path.into(),
            index_warning: None,
            indexed_bytes: 0,
            fingerprint: None,
        }
    }

    #[test]
    fn recent_notes_merge_roots_deduplicate_and_limit_to_thirty() {
        let mut library: Vec<_> = ["a", "b"]
            .into_iter()
            .enumerate()
            .map(|(root, name)| FolderNotes {
                folder: PathBuf::from(name),
                exists: true,
                scan_errors: Vec::new(),
                notes: (0..20)
                    .map(|i| sample(&format!("{name}/{i}.md"), None, Some((i * 2 + root) as u64)))
                    .collect(),
            })
            .collect();
        library.push(library[1].clone());
        let recent = recent_notes(&library);
        assert_eq!(recent.len(), 30);
        assert_eq!(recent.first().unwrap().path, Path::new("b/19.md"));
        assert_eq!(recent.last().unwrap().path, Path::new("a/5.md"));
        let unpinned = recent_unpinned(&library, &["b/19.md".into(), "a/19.md".into()]);
        assert_eq!(unpinned.len(), 30);
        assert_eq!(unpinned.first().unwrap().path, Path::new("b/18.md"));
        assert_eq!(unpinned.last().unwrap().path, Path::new("a/4.md"));
        assert_eq!(
            recent
                .iter()
                .map(|note| &note.path)
                .collect::<HashSet<_>>()
                .len(),
            30
        );
        assert!(recent
            .windows(2)
            .all(|pair| pair[0].updated_at() > pair[1].updated_at()));
    }

    #[test]
    fn recent_order_uses_newer_creation_or_modification_with_stable_ties() {
        let mut group = FolderNotes {
            folder: PathBuf::from("notes"),
            exists: true,
            scan_errors: Vec::new(),
            notes: vec![
                sample("unknown.md", None, None),
                sample("edited.md", Some(1), Some(50)),
                sample("copy.md", Some(60), Some(2)),
                sample("b.md", None, Some(30)),
                sample("a.md", Some(30), None),
            ],
        };
        let paths: Vec<_> = recent_notes(std::slice::from_ref(&group))
            .iter()
            .map(|note| note.path.to_string_lossy().into_owned())
            .collect();
        assert_eq!(
            paths,
            ["copy.md", "edited.md", "a.md", "b.md", "unknown.md"]
        );
        group.notes[1].modified = Some(UNIX_EPOCH + Duration::from_secs(70));
        assert_eq!(recent_notes(&[group])[0].path, Path::new("edited.md"));
        assert!(recent_notes(&[]).is_empty());
    }

    #[test]
    fn scan_refreshes_recent_order_after_a_file_changes() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("edited.md");
        fs::write(&path, "first note").unwrap();
        fs::write(dir.path().join("other.md"), "second note").unwrap();
        let later = SystemTime::now() + Duration::from_secs(60);
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(later))
            .unwrap();
        let library = scan(&[dir.path().to_path_buf()]);
        let recent = recent_notes(&library);
        assert_eq!(recent[0].path, path);
        assert_eq!(recent[0].modified, Some(later));
        assert_eq!(
            recent[0].created,
            fs::metadata(&path).unwrap().created().ok()
        );
    }

    #[test]
    fn scan_finds_markdown_and_skips_hidden_folders() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join("a.md"), "Hello").unwrap();
        fs::write(root.join("sub/b.markdown"), "World").unwrap();
        fs::write(root.join("c.txt"), "skip").unwrap();
        fs::write(root.join(".git/d.md"), "skip").unwrap();

        let found = scan(&[root.to_path_buf()]);
        assert_eq!(found.len(), 1);
        assert!(found[0].exists);
        let mut titles: Vec<_> = found[0].notes.iter().map(|n| n.title.clone()).collect();
        titles.sort();
        assert_eq!(titles, vec!["a", "b"]);
    }

    #[test]
    fn duplicate_titles_show_the_differing_folders_and_folder_words_find_the_right_note() {
        let temp = tempdir().unwrap();
        let root = temp.path();
        for project in ["first", "second"] {
            let dir = root.join(project).join("reviews");
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("plan.md"), "same words").unwrap();
        }
        let library = scan(&[root.to_owned()]);
        let notes = &library[0].notes;
        assert_eq!(notes.len(), 2);
        let matching: Vec<_> = notes
            .iter()
            .filter(|n| matches(n, &search_words("SECOND PLAN")))
            .collect();
        assert_eq!(matching.len(), 1);
        assert_eq!(matching[0].folder_label, "second/reviews");
        assert_eq!(matching[0].path, root.join("second/reviews/plan.md"));
    }

    #[test]
    fn same_stems_in_one_directory_show_their_extensions_even_with_overlapping_roots() {
        let dir = tempdir().unwrap();
        let shared = dir.path().join("shared");
        let separate = dir.path().join("separate");
        fs::create_dir(&shared).unwrap();
        fs::create_dir(&separate).unwrap();
        for name in ["plan.md", "plan.markdown", "readme.md"] {
            fs::write(shared.join(name), "").unwrap();
        }
        fs::write(separate.join("plan.md"), "").unwrap();
        let library = scan(&[dir.path().to_path_buf(), shared.clone()]);
        let recent = recent_notes(&library);
        let title_at = |path: PathBuf| {
            recent
                .iter()
                .find(|note| note.path == path)
                .unwrap()
                .title
                .as_str()
        };
        assert_eq!(title_at(shared.join("plan.md")), "plan.md");
        assert_eq!(title_at(shared.join("plan.markdown")), "plan.markdown");
        assert_eq!(title_at(shared.join("readme.md")), "readme");
        assert_eq!(title_at(separate.join("plan.md")), "plan");
    }

    #[test]
    fn scan_marks_missing_folder() {
        let found = scan(&[PathBuf::from("/definitely/not/here")]);
        assert!(!found[0].exists);
        assert!(found[0].notes.is_empty());
    }

    #[test]
    fn rescans_share_unchanged_text_but_detect_edits_with_identical_metadata() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("note.md");
        fs::write(&path, "Milk 雞蛋").unwrap();
        let roots = [dir.path().to_path_buf()];
        let first = scan(&roots);
        let cloned = first.clone();
        let second = scan_reusing(&roots, &cloned);
        assert!(Arc::ptr_eq(
            &first[0].notes[0].haystack,
            &second[0].notes[0].haystack
        ));
        let mtime = fs::metadata(&path).unwrap().modified().unwrap();
        fs::write(&path, "Rice 雞蛋").unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_times(fs::FileTimes::new().set_modified(mtime))
            .unwrap();
        let third = scan_reusing(&roots, &second);
        assert!(!Arc::ptr_eq(
            &second[0].notes[0].haystack,
            &third[0].notes[0].haystack
        ));
        assert!(matches(&third[0].notes[0], &search_words("rice 雞蛋")));
        assert!(!matches(&third[0].notes[0], &search_words("milk")));
        assert!(
            matches(&first[0].notes[0], &search_words("milk")),
            "visible snapshot is immutable"
        );
        fs::remove_file(&path).unwrap();
        assert!(scan_reusing(&roots, &third)[0].notes.is_empty());
        assert!(scan_reusing(&[], &third).is_empty());
    }

    #[test]
    fn indexing_keeps_the_same_prefix_limit_and_lossy_utf8_behavior() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("large.md");
        let mut bytes = vec![b'a'; MAX_INDEXED_BYTES - 1];
        bytes.extend_from_slice("雞outsideprefix".as_bytes());
        fs::write(&path, &bytes).unwrap();
        let note = read_note(path, None);
        assert!(note.haystack.ends_with('\u{fffd}'));
        assert!(!matches(&note, &search_words("outsideprefix")));
        assert!(matches(&note, &search_words("large")));
    }

    #[test]
    fn matches_needs_every_word_in_title_or_text() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("Shopping.md");
        fs::write(&path, "Milk and 雞蛋").unwrap();
        let note = read_note(path, None);
        assert!(matches(&note, &search_words("shopping")));
        assert!(matches(&note, &search_words("MILK 雞蛋")));
        assert!(matches(&note, &search_words("")));
        assert!(!matches(&note, &search_words("milk bread")));
    }
}
