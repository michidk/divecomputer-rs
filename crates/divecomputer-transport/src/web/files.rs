//! Read-only file store rooted at one browser directory selection.
use super::js_error;
use divecomputer_core::{
    Error, Result,
    transport::storage::{DirectoryEntry, EntryKind, FileStore, is_component},
};
use js_sys::{Array, Reflect, Uint8Array};
use std::collections::BTreeMap;
use wasm_bindgen::JsCast;
use web_sys::File;

enum Node {
    Directory,
    File(File),
}
/// A bounded tree of browser Files from a directory upload control.
/// Paths come from `webkitRelativePath` and share one selected root directory.
/// Files remain in the browser until a protocol asks to read them.
/// This does not implement MTP or a USB mass-storage driver.
pub struct WebFileStore {
    nodes: BTreeMap<String, Node>,
}
impl WebFileStore {
    /// Validates and indexes Files without loading their contents.
    /// `max_entries` bounds files and implied subdirectories together.
    ///
    /// # Errors
    /// Rejects empty selections, unsafe paths, mixed roots, duplicate or conflicting
    /// paths and excessive entries. File paths are never used outside this tree.
    pub fn new(files: &Array, max_entries: usize) -> Result<Self> {
        if files.length() == 0
            || usize::try_from(files.length()).unwrap_or(usize::MAX) > max_entries
        {
            return Err(Error::Unsupported("browser file selection count"));
        }
        let mut nodes = BTreeMap::new();
        nodes.insert(String::new(), Node::Directory);
        let mut root = None;
        let mut names = BTreeMap::new();
        for value in files.iter() {
            let file = value.dyn_into::<File>().map_err(js_error)?;
            let relative = Reflect::get(&file, &"webkitRelativePath".into())
                .map_err(js_error)?
                .as_string()
                .ok_or(Error::Unsupported("file selection requires relative paths"))?;
            if relative.len() > 4096 {
                return Err(Error::Unsupported("browser file path length limit"));
            }
            let mut components = relative.split('/');
            let selected = components
                .next()
                .filter(|name| is_component(name))
                .ok_or(Error::Unsupported("unsafe selected directory"))?;
            if root.as_deref().is_some_and(|name| name != selected) {
                return Err(Error::Unsupported("file selection has mixed roots"));
            }
            root = Some(selected.to_owned());
            let parts: Vec<_> = components.collect();
            if parts.is_empty()
                || !parts.iter().all(|name| is_component(name))
                || parts.last().copied() != Some(file.name().as_str())
            {
                return Err(Error::Unsupported("unsafe browser file path"));
            }
            let mut path = String::new();
            for (index, part) in parts.iter().enumerate() {
                if !path.is_empty() {
                    path.push('/');
                }
                path.push_str(part);
                let folded = path.to_ascii_lowercase();
                if names.get(&folded).is_some_and(|original| original != &path) {
                    return Err(Error::Unsupported("ambiguous browser file path case"));
                }
                names.insert(folded, path.clone());
                let last = index == parts.len().saturating_sub(1);
                if let Some(node) = nodes.get(&path) {
                    if last || matches!(node, Node::File(_)) {
                        return Err(Error::Unsupported(
                            "duplicate or conflicting browser file path",
                        ));
                    }
                } else {
                    nodes.insert(
                        path.clone(),
                        if last {
                            Node::File(file.clone())
                        } else {
                            Node::Directory
                        },
                    );
                    if nodes.len() > max_entries {
                        return Err(Error::Unsupported("browser file tree entry limit"));
                    }
                }
            }
        }
        Ok(Self { nodes })
    }
    fn children(&self, path: &str) -> Result<Vec<DirectoryEntry>> {
        if !matches!(self.nodes.get(path), Some(Node::Directory)) {
            return Err(Error::Transport("selected directory does not exist".into()));
        }
        let prefix = if path.is_empty() {
            String::new()
        } else {
            format!("{path}/")
        };
        Ok(self
            .nodes
            .iter()
            .filter_map(|(name, node)| {
                let child = name.strip_prefix(&prefix)?;
                if child.is_empty() || child.contains('/') {
                    return None;
                }
                Some(DirectoryEntry::new(
                    child.into(),
                    match node {
                        Node::File(_) => EntryKind::File,
                        Node::Directory => EntryKind::Directory,
                    },
                ))
            })
            .collect())
    }
}
impl FileStore for WebFileStore {
    fn list(&mut self, path: &str) -> impl Future<Output = Result<Vec<DirectoryEntry>>> {
        core::future::ready(self.children(path))
    }
    #[allow(
        clippy::float_cmp,
        reason = "Blob sizes are exact integer byte counts below u32::MAX"
    )]
    async fn read(&mut self, path: &str, limit: usize) -> Result<Vec<u8>> {
        let Some(Node::File(file)) = self.nodes.get(path) else {
            return Err(Error::Transport("selected file does not exist".into()));
        };
        let limit = u32::try_from(limit)
            .map_err(|_| Error::Unsupported("browser file limit exceeds u32"))?;
        let size = file.size();
        if !size.is_finite() || size < 0.0 || size > f64::from(limit) {
            return Err(Error::Unsupported("selected file exceeds size limit"));
        }
        let data = Uint8Array::new(&file.array_buffer().await.map_err(js_error)?);
        if data.length() > limit || f64::from(data.length()) != size {
            return Err(Error::Protocol(
                "selected file length changed during read".into(),
            ));
        }
        Ok(data.to_vec())
    }
}
