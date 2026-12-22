//! The Drop box: an ordered set of file references.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfItem {
    pub id: u64,
    pub path: PathBuf,
}

impl ShelfItem {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map_or_else(|| self.path.display().to_string(), |n| n.to_string_lossy().into_owned())
    }
}

#[derive(Debug, Default)]
pub struct Shelf {
    items: Vec<ShelfItem>,
    next_id: u64,
}

impl Shelf {
    pub fn items(&self) -> &[ShelfItem] {
        &self.items
    }

    pub fn get(&self, id: u64) -> Option<&ShelfItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// Appends `path`; false if it is already held.
    pub fn add(&mut self, path: &Path) -> bool {
        if self.items.iter().any(|i| i.path == path) {
            return false;
        }
        self.next_id += 1;
        self.items.push(ShelfItem { id: self.next_id, path: path.to_path_buf() });
        true
    }

    pub fn remove(&mut self, id: u64) {
        self.items.retain(|i| i.id != id);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    /// Drops items whose file no longer exists according to `exists`.
    pub fn prune(&mut self, exists: impl Fn(&Path) -> bool) {
        self.items.retain(|i| exists(&i.path));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn add_keeps_order_and_ignores_duplicates() {
        let mut s = Shelf::default();
        assert!(s.add(Path::new("/a/one.png")));
        assert!(s.add(Path::new("/b/two.pdf")));
        assert!(!s.add(Path::new("/a/one.png")));
        let names: Vec<_> = s.items().iter().map(ShelfItem::name).collect();
        assert_eq!(names, ["one.png", "two.pdf"]);
    }

    #[test]
    fn ids_are_not_reused_after_remove_or_clear() {
        let mut s = Shelf::default();
        s.add(Path::new("/a"));
        let first = s.items()[0].id;
        s.remove(first);
        assert!(s.items().is_empty());
        s.add(Path::new("/a"));
        assert_ne!(s.items()[0].id, first);
        let second = s.items()[0].id;
        s.clear();
        s.add(Path::new("/a"));
        assert_ne!(s.items()[0].id, second);
        assert!(s.get(second).is_none());
    }

    #[test]
    fn prune_removes_only_missing_files() {
        let mut s = Shelf::default();
        s.add(Path::new("/keep"));
        s.add(Path::new("/gone"));
        s.prune(|p| p == Path::new("/keep"));
        assert_eq!(s.items().len(), 1);
        assert_eq!(s.items()[0].path, Path::new("/keep"));
    }
}
