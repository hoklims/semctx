use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Clone)]
pub struct Captured {
    files: Arc<BTreeMap<String, String>>,
}

impl Captured {
    pub fn new(files: impl Into<Arc<BTreeMap<String, String>>>) -> Self {
        Self {
            files: files.into(),
        }
    }
    pub fn read(&self, path: &str) -> Option<&str> {
        self.files.get(path).map(String::as_str)
    }
}

#[cfg(test)]
#[path = "../tests/unit/captured.rs"]
mod tests;
