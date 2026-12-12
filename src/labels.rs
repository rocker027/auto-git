//! Short display names for folders and search hits.

use crate::qmd_ops::SearchHit;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub fn folder_label(path: &Path, folders: &[PathBuf]) -> String {
    let name = file_name(path);
    let shared = folders
        .iter()
        .filter(|other| other.file_name() == path.file_name())
        .count()
        > 1;
    match path.parent().and_then(Path::file_name) {
        Some(parent) if shared => format!("{}/{}", parent.to_string_lossy(), name),
        _ => name,
    }
}

pub fn hit_label(hit: &SearchHit, hits: &[SearchHit]) -> String {
    search_heading(hit, &title_counts(hits.iter()))
}

fn title_counts<'a>(hits: impl Iterator<Item = &'a SearchHit>) -> HashMap<String, usize> {
    let mut counts = HashMap::new();
    for title in hits.filter_map(|hit| hit.title.as_deref()) {
        *counts.entry(single_line(title)).or_default() += 1;
    }
    counts
}

fn search_heading(hit: &SearchHit, counts: &HashMap<String, usize>) -> String {
    let title = hit.title.as_deref().map(single_line).unwrap_or_default();
    match counts.get(&title) {
        _ if title.is_empty() => file_name(&hit.file),
        Some(&n) if n > 1 => format!("{title} · {}", file_name(&hit.file)),
        _ => title,
    }
}

/// Only extend the folder caption while another visible row would look the same.
pub fn hit_rows(hits: &[&SearchHit]) -> Vec<(String, String)> {
    let counts = title_counts(hits.iter().copied());
    let headings: Vec<_> = hits
        .iter()
        .map(|hit| search_heading(hit, &counts))
        .collect();
    let mut folders: HashMap<&str, Vec<&Path>> = HashMap::new();
    for (hit, heading) in hits.iter().zip(&headings) {
        if let Some(parent) = hit.file.parent() {
            folders.entry(heading).or_default().push(parent);
        }
    }
    hits.iter()
        .zip(&headings)
        .map(|(hit, heading)| {
            let caption = hit
                .file
                .parent()
                .map(|parent| {
                    let mut caption = parent;
                    for prefix in parent.ancestors().skip(1) {
                        let suffix = parent.strip_prefix(prefix).expect("ancestor of the parent");
                        caption = suffix;
                        if !folders[heading.as_str()]
                            .iter()
                            .any(|other| *other != parent && other.ends_with(suffix))
                        {
                            break;
                        }
                    }
                    caption.display().to_string()
                })
                .unwrap_or_default();
            (heading.clone(), caption)
        })
        .collect()
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_label_uses_the_name_until_names_collide() {
        let notes = PathBuf::from("/Users/a/Notes");
        let work = PathBuf::from("/Users/a/Work");
        assert_eq!(folder_label(&notes, &[notes.clone(), work]), "Notes");
        let other = PathBuf::from("/Users/b/Notes");
        assert_eq!(folder_label(&notes, &[notes.clone(), other]), "a/Notes");
    }

    #[test]
    fn hit_label_hides_the_path_until_titles_collide() {
        let daily = sample_hit("/notes/daily.md", Some("日記"));
        let other = sample_hit("/notes/other.md", Some("待辦"));
        assert_eq!(hit_label(&daily, &[daily.clone(), other]), "日記");
        let same = sample_hit("/work/daily.md", Some("日記"));
        assert_eq!(hit_label(&daily, &[daily.clone(), same]), "日記 · daily.md");
        let untitled = sample_hit("/notes/loose.md", None);
        assert_eq!(
            hit_label(&untitled, std::slice::from_ref(&untitled)),
            "loose.md"
        );
        let wrapped = sample_hit("/notes/intent.md", Some("Intent — 第 2 批\n；下一行不換行"));
        assert_eq!(
            hit_label(&wrapped, std::slice::from_ref(&wrapped)),
            "Intent — 第 2 批 ；下一行不換行"
        );
    }

    #[test]
    fn matching_search_rows_show_only_the_folder_suffix_needed_to_distinguish_them() {
        let a = sample_hit("/work/project-a/reviews/plan.md", Some("計畫"));
        let b = sample_hit("/work/project-b/reviews/plan.md", Some("計畫"));
        let own = sample_hit("/work/project-c/own/plan.md", Some("計畫"));
        let unique = sample_hit("/work/project-d/reviews/other.md", Some("其他"));
        let rows = hit_rows(&[&a, &b, &own, &unique]);
        assert_eq!(
            rows,
            [
                ("計畫 · plan.md".to_owned(), "project-a/reviews".to_owned()),
                ("計畫 · plan.md".to_owned(), "project-b/reviews".to_owned()),
                ("計畫 · plan.md".to_owned(), "own".to_owned()),
                ("其他".to_owned(), "reviews".to_owned()),
            ]
        );
        assert_eq!(hit_rows(&[&a])[0], ("計畫".into(), "reviews".into()));
    }

    fn sample_hit(file: &str, title: Option<&str>) -> SearchHit {
        SearchHit {
            file: PathBuf::from(file),
            title: title.map(str::to_string),
            snippet: None,
            score: None,
        }
    }
}
