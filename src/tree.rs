//! 側欄清單：把資料夾與主機攤平成一列一列。

use std::collections::HashSet;

use crate::{model::Host, store::Store};

#[derive(Clone, Debug, PartialEq)]
pub enum Row {
    Folder { path: String, depth: usize, open: bool },
    Host { host: Box<Host>, depth: usize },
}

/// 搜尋時只留下符合的主機，並展開它們所在的資料夾。
pub fn rows(store: &Store, query: &str, collapsed: &HashSet<String>) -> Vec<Row> {
    let searching = !query.trim().is_empty();
    let mut hosts: Vec<&Host> =
        if searching { store.search(query) } else { store.data.hosts.iter().collect() };
    hosts.sort_by_key(|h| h.name.to_lowercase());
    let folders: Vec<String> = store
        .folders()
        .into_iter()
        .filter(|f| {
            !searching
                || hosts.iter().any(|h| {
                    h.folder.strip_prefix(f.as_str()).is_some_and(|r| r.is_empty() || r.starts_with('/'))
                })
        })
        .collect();
    let mut out = Vec::new();
    level("", 0, &folders, &hosts, |path| searching || !collapsed.contains(path), &mut out);
    out
}

fn level(
    parent: &str,
    depth: usize,
    folders: &[String],
    hosts: &[&Host],
    is_open: impl Fn(&str) -> bool + Copy,
    out: &mut Vec<Row>,
) {
    for path in folders.iter().filter(|f| f.rsplit_once('/').map_or("", |(p, _)| p) == parent) {
        let open = is_open(path);
        out.push(Row::Folder { path: path.clone(), depth, open });
        if open {
            level(path, depth + 1, folders, hosts, is_open, out);
        }
    }
    for host in hosts.iter().filter(|h| h.folder == parent) {
        out.push(Row::Host { host: Box::new((*host).clone()), depth });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{model::HostKind, store::tests::TempDir};

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter()
            .map(|r| match r {
                Row::Folder { path, depth, .. } => format!("{depth}/{path}/"),
                Row::Host { host, depth } => format!("{depth}/{}", host.name),
            })
            .collect()
    }

    #[test]
    fn folders_first_and_search_expands_matches() {
        let dir = TempDir::new();
        let mut store = Store::load(&dir.0);
        for (name, folder) in [("root", ""), ("web", "公司/前端"), ("db", "公司")] {
            let host = Host {
                name: name.into(),
                kind: HostKind::Local,
                folder: folder.into(),
                ..Default::default()
            };
            store.save_host(None, host).unwrap();
        }
        store.create_folder("空的").unwrap();
        let closed = HashSet::from(["公司".to_owned()]);
        assert_eq!(
            names(&rows(&store, "", &HashSet::new())),
            ["0/公司/", "1/公司/前端/", "2/web", "1/db", "0/空的/", "0/root"]
        );
        assert_eq!(names(&rows(&store, "", &closed)), ["0/公司/", "0/空的/", "0/root"]);
        assert_eq!(names(&rows(&store, "WEB", &closed)), ["0/公司/", "1/公司/前端/", "2/web"]);
    }
}
