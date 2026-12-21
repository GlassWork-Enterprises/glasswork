/// A tiny ordered key-value store backed by a Vec.
#[derive(Default, Debug)]
pub struct Store {
    entries: Vec<(String, String)>,
}

impl Store {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.entries.push((key.to_string(), value.to_string()));
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.entries
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        let idx = self.entries.iter().position(|(k, _)| k == key)?;
        self.entries.swap_remove(idx);
        None
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|(k, _)| k.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_then_get() {
        let mut s = Store::new();
        s.set("a", "1");
        assert_eq!(s.get("a"), Some("1"));
    }

    #[test]
    fn set_overwrites() {
        let mut s = Store::new();
        s.set("a", "1");
        s.set("a", "2");
        assert_eq!(s.get("a"), Some("2"));
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn remove_returns_old_value() {
        let mut s = Store::new();
        s.set("a", "1");
        assert_eq!(s.remove("a"), Some("1".to_string()));
        assert_eq!(s.get("a"), None);
        assert!(s.is_empty());
    }

    #[test]
    fn keys_preserve_insertion_order() {
        let mut s = Store::new();
        s.set("b", "1");
        s.set("a", "2");
        s.set("c", "3");
        s.remove("a");
        assert_eq!(s.keys().collect::<Vec<_>>(), vec!["b", "c"]);
    }
}
