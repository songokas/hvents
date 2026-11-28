use std::fs::create_dir_all;

use indexmap::IndexMap;
use serde::{Serialize, de::DeserializeOwned};

pub trait KeyValueStore {
    fn insert<T: Serialize>(&mut self, key: &str, data: &T) -> Result<(), anyhow::Error>;
    fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T>;
    fn remove(&mut self, key: &str) -> bool;
    /// Returns all keys starting with `prefix`, in no guaranteed order
    fn list(&self, prefix: &str) -> Vec<String>;
}

pub fn init(uri: Option<&str>) -> Store {
    if let Some(u) = uri {
        create_dir_all(u).unwrap_or_else(|e| panic!("Unable to create directory {u} {e}"));
        return Store::Dir(filesystem::FileSystem {
            directory: u.to_string(),
        });
    }
    Store::Memory(IndexMap::new())
}

#[derive(Clone)]
pub enum Store {
    Dir(filesystem::FileSystem),
    Memory(IndexMap<String, String>),
}

impl Store {
    pub fn in_memory() -> Self {
        Self::Memory(Default::default())
    }
}

impl KeyValueStore for Store {
    fn insert<T: Serialize>(&mut self, key: &str, data: &T) -> Result<(), anyhow::Error> {
        match self {
            Store::Dir(f) => f.insert(key, data),
            Store::Memory(f) => {
                f.insert(
                    key.to_string(),
                    serde_json::to_string(data).expect("Unable to insert in memory"),
                );
                Ok(())
            }
        }
    }

    fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        match self {
            Store::Dir(f) => f.get(key),
            Store::Memory(f) => f.get(key).and_then(|s| serde_json::from_str(s).ok()),
        }
    }

    fn remove(&mut self, key: &str) -> bool {
        match self {
            Store::Dir(f) => f.remove(key),
            Store::Memory(f) => f.shift_remove(key).is_some(),
        }
    }

    fn list(&self, prefix: &str) -> Vec<String> {
        match self {
            Store::Dir(f) => f.list(prefix),
            Store::Memory(f) => f
                .keys()
                .filter(|k| k.starts_with(prefix))
                .cloned()
                .collect(),
        }
    }
}

mod filesystem {
    use std::{
        fs::{File, read_dir, remove_file},
        path::{Path, PathBuf},
    };

    use anyhow::Context;
    use serde::{Serialize, de::DeserializeOwned};

    use super::KeyValueStore;

    #[derive(Clone)]
    pub struct FileSystem {
        pub directory: String,
    }

    impl FileSystem {
        /// Escapes the key so it always maps to a single file inside the directory
        fn path(&self, key: &str) -> PathBuf {
            let file_name = key
                .replace('%', "%25")
                .replace('/', "%2F")
                .replace('\\', "%5C");
            Path::new(&self.directory).join(file_name)
        }
    }

    /// Reverses the escaping done in `FileSystem::path`; `%25` goes last so an
    /// escaped percent sign is never decoded twice
    fn unescape_key(file_name: &str) -> String {
        file_name
            .replace("%2F", "/")
            .replace("%5C", "\\")
            .replace("%25", "%")
    }

    impl KeyValueStore for FileSystem {
        fn insert<T: Serialize>(&mut self, key: &str, data: &T) -> Result<(), anyhow::Error> {
            let path = self.path(key);
            let file = File::options()
                .create(true)
                .truncate(true)
                .write(true)
                .open(&path)
                .with_context(|| format!("Can not write file {}", path.display()))?;
            serde_json::to_writer(file, data)?;
            Ok(())
        }

        fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
            let path = self.path(key);
            let file = File::options().read(true).open(&path).ok()?;
            serde_json::from_reader(file).ok()
        }

        fn remove(&mut self, key: &str) -> bool {
            remove_file(self.path(key)).is_ok()
        }

        fn list(&self, prefix: &str) -> Vec<String> {
            let Ok(entries) = read_dir(&self.directory) else {
                return Vec::new();
            };
            entries
                .filter_map(|e| e.ok()?.file_name().into_string().ok())
                .map(|name| unescape_key(&name))
                .filter(|key| key.starts_with(prefix))
                .collect()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_filesystem_key_with_slash() {
        let dir = std::env::temp_dir().join("hvents_test_filesystem_key_with_slash");
        let mut store = init(dir.to_str());
        let key = "run every a/b \\ 100%";
        store.insert(key, &"data").unwrap();
        assert_eq!(store.get::<String>(key).as_deref(), Some("data"));
        assert!(store.remove(key));
        assert_eq!(store.get::<String>(key), None);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn test_list_memory() {
        let mut store = Store::in_memory();
        store.insert("timers/a", &"1").unwrap();
        store.insert("timers/b", &"2").unwrap();
        store.insert("state", &"3").unwrap();

        let mut keys = store.list("timers/");
        keys.sort();
        assert_eq!(keys, vec!["timers/a", "timers/b"]);
    }

    #[test]
    fn test_list_filesystem_escaped_keys() {
        let dir = std::env::temp_dir().join("hvents_test_list_filesystem_escaped_keys");
        let _ = std::fs::remove_dir_all(&dir);
        let mut store = init(dir.to_str());
        let key = "timers/run a/b \\ 100%";
        store.insert(key, &"data").unwrap();
        store.insert("other", &"data").unwrap();

        assert_eq!(store.list("timers/"), vec![key.to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
