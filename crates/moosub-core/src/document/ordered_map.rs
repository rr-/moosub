//! A small insertion-ordered string map, for what Python keeps in a
//! `dict` whose order reaches the file (script info, extra sections).
//! Lookup is linear: these hold a couple of dozen entries at most, and a
//! `Vec` of pairs is smaller and simpler than pulling in `indexmap`.

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrderedMap<V> {
    entries: Vec<(String, V)>,
}

impl<V> Default for OrderedMap<V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
        }
    }
}

impl<V> OrderedMap<V> {
    pub fn get(&self, key: &str) -> Option<&V> {
        self.entries
            .iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    /// Replaces in place if `key` exists (keeping its position), else
    /// appends, like a Python dict. Returns the old value.
    pub fn insert(&mut self, key: &str, value: V) -> Option<V> {
        if let Some((_, slot)) = self.entries.iter_mut().find(|(name, _)| name == key) {
            Some(std::mem::replace(slot, value))
        } else {
            self.entries.push((key.to_owned(), value));
            None
        }
    }

    pub fn get_mut(&mut self, key: &str) -> Option<&mut V> {
        self.entries
            .iter_mut()
            .find_map(|(name, value)| (name == key).then_some(value))
    }

    /// The value of `key`, appended with `make()` if it is missing (like
    /// `dict.setdefault`).
    pub fn get_or_insert_with(&mut self, key: &str, make: impl FnOnce() -> V) -> &mut V {
        let at = if let Some(at) = self.entries.iter().position(|(name, _)| name == key) {
            at
        } else {
            self.entries.push((key.to_owned(), make()));
            self.entries.len() - 1
        };
        &mut self.entries[at].1
    }

    pub fn values_mut(&mut self) -> impl Iterator<Item = &mut V> {
        self.entries.iter_mut().map(|(_, value)| value)
    }

    /// Keeps the entries `keep` says yes to, in order.
    pub fn retain(&mut self, mut keep: impl FnMut(&str, &V) -> bool) {
        self.entries.retain(|(key, value)| keep(key, value));
    }

    pub fn remove(&mut self, key: &str) -> Option<V> {
        let at = self.entries.iter().position(|(name, _)| name == key)?;
        Some(self.entries.remove(at).1)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &V)> {
        self.entries
            .iter()
            .map(|(key, value)| (key.as_str(), value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_insertion_order_and_replaces_in_place() {
        let mut map = OrderedMap::default();
        assert_eq!(map.insert("b", 1), None);
        map.insert("a", 2);
        assert_eq!(map.insert("b", 3), Some(1));
        assert_eq!(map.iter().collect::<Vec<_>>(), [("b", &3), ("a", &2)]);
        assert_eq!(map.get("a"), Some(&2));
        assert_eq!(map.remove("b"), Some(3));
        assert_eq!(map.remove("b"), None);
        assert_eq!(map.len(), 1);
    }
}
