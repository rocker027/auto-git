//! Search only data in the watched tree. Keep structured filters out of qmd.
use super::*;
use chrono::{DateTime, Local, NaiveDate};

/// SDLC schema v3 uses only JSON strings, null and a version number.
pub(crate) fn frontmatter(text: &str) -> Option<HashMap<String, String>> {
    let mut lines = text.lines();
    if lines.next()? != "---" {
        return None;
    }
    let mut fields = HashMap::new();
    let mut bytes = 0;
    for line in lines {
        bytes += line.len() + 1;
        if bytes > 16384 {
            return None;
        }
        if line == "---" {
            return Some(fields);
        }
        let (key, value) = line.split_once(':')?;
        if !key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
            return None;
        }
        let value = match value.trim() {
            "3" if key == "schema_version" => "3".to_owned(),
            "null" => String::new(),
            raw => serde_json::from_str::<String>(raw).ok()?,
        };
        if fields.insert(key.to_owned(), value).is_some() {
            return None;
        }
    }
    None
}

#[derive(Default)]
pub(crate) struct Query {
    pub words: Vec<String>,
    filters: Vec<(String, String)>,
}
impl Query {
    pub fn parse(text: &str) -> Self {
        let mut q = Self::default();
        for term in search_words(text) {
            match term.split_once(':') {
                Some((key @ ("project" | "type" | "status" | "after" | "is"), value))
                    if !value.is_empty() =>
                {
                    q.filters.push((key.into(), value.into()))
                }
                _ => q.words.push(term),
            }
        }
        q
    }
    pub fn structured(&self) -> bool {
        !self.filters.is_empty()
    }
    fn accepts(&self, n: &Note, pins: &HashSet<&PathBuf>) -> bool {
        if !self.structured() {
            return true;
        }
        let meta = frontmatter(&n.body).unwrap_or_default();
        let field = |k: &str| meta.get(k).map(|s| s.to_lowercase()).unwrap_or_default();
        self.filters.iter().all(|(k, v)| match k.as_str() {
            "is" => v == "pinned" && pins.contains(&n.path),
            "project" => {
                field("project_id") == *v || n.relative.split('/').any(|s| s.to_lowercase() == *v)
            }
            "type" => field("kind") == *v || note_title(&n.path).to_lowercase() == *v,
            "status" => field("status") == *v,
            "after" => NaiveDate::parse_from_str(v, "%Y-%m-%d").is_ok_and(|date| {
                NaiveDate::parse_from_str(&field("work_date"), "%Y-%m-%d")
                    .ok()
                    .or_else(|| n.modified.map(|t| DateTime::<Local>::from(t).date_naive()))
                    .is_some_and(|d| d > date)
            }),
            _ => false,
        })
    }
    pub fn rank(
        &self,
        library: &[FolderNotes],
        pinned: &[PathBuf],
    ) -> HashMap<PathBuf, Vec<usize>> {
        let pins = pinned.iter().collect();
        let exact = self.words.join(" ");
        library
            .iter()
            .map(|g| {
                let mut indices = Vec::new();
                for (i, n) in g.notes.iter().enumerate() {
                    if !self.accepts(n, &pins) {
                        continue;
                    }
                    let rank = if self.words.is_empty() {
                        0
                    } else {
                        let title = n.title.to_lowercase();
                        let path = n.relative.to_lowercase();
                        if title == exact {
                            0
                        } else if self.words.iter().all(|w| title.contains(w)) {
                            1
                        } else if self.words.iter().all(|w| path.contains(w)) {
                            2
                        } else if self
                            .words
                            .iter()
                            .all(|w| path.contains(w) || n.haystack.contains(w))
                        {
                            3
                        } else {
                            continue;
                        }
                    };
                    indices.push((rank, i));
                }
                indices.sort_unstable();
                (
                    g.folder.clone(),
                    indices.into_iter().map(|(_, i)| i).collect(),
                )
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn workbench_ranking_filters_and_pages() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path().join("UED");
        fs::create_dir_all(root.join("alpha")).unwrap();
        for name in ["alpha.md", "alphabet.md", "alpha/log.md", "body.md"] {
            fs::write(root.join(name),"---\nschema_version: 3\nkind: \"verification\"\nstatus: \"blocked\"\nwork_date: \"2026-12-12\"\n---\nalpha").unwrap();
        }
        let roots = vec![root.clone()];
        let first = scan_page(&roots, &[], 1024, 2, 4096);
        assert_eq!(first[0].notes.len(), 2);
        let lib = scan_page(&roots, &first, 1024, 4, 4096);
        let hits = Query::parse("alpha").rank(&lib, &[]);
        assert_eq!(
            hits[&root]
                .iter()
                .map(|i| &*lib[0].notes[*i].title)
                .collect::<Vec<_>>(),
            ["alpha", "alphabet", "log", "body"]
        );
        let query =
            Query::parse("project:UED type:verification status:blocked after:2026-12-11 is:pinned");
        assert_eq!(query.rank(&lib, &[root.join("body.md")])[&root].len(), 1);
        assert!(query.rank(&lib, &[])[&root].is_empty());
        assert!(Query::parse("after:2026-12-12").rank(&lib, &[])[&root].is_empty());
    }
    #[test]
    fn workbench_fair_index_budget() {
        let d = tempfile::tempdir().unwrap();
        let roots = ["a", "b"].map(|name| d.path().join(name));
        for r in &roots {
            fs::create_dir(r).unwrap();
            fs::write(r.join("A.md"), "text long").unwrap();
        }
        let lib = scan_page(&roots, &[], 32, 10, 8);
        assert!(lib.iter().all(|g| g.notes[0].body.as_ref() == "text"));
    }
}
