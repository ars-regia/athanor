//! A reader of GVDB, the hash-table file format of dconf's databases and of GLib's compiled
//! schemas (`gschemas.compiled`), after GLib's `gvdb-reader.c`. Read-only, over bytes held in
//! memory, little-endian files only. Every offset in the file is untrusted: each is checked
//! against the data before it is read, and a table that does not check out reads as empty.

/// The file's first eight bytes, "GVariant" in the byte order this reader takes.
const SIGNATURE: &[u8; 8] = b"GVariant";
/// The size of a hash table's header.
const TABLE_HEADER: usize = 8;
/// The size of one item of a hash table.
const ITEM: usize = 24;
/// The parent of an item at the root of its table.
const NO_PARENT: u32 = u32::MAX;

/// One hash table of a GVDB file: the root, or a table nested in it.
#[derive(Clone, Copy)]
pub struct Table<'a> {
    data: &'a [u8],
    /// The bucket array: where each bucket's items start in `items`.
    buckets: &'a [u8],
    items: &'a [u8],
}

/// A little-endian `u32` at `at` in `data`.
fn u32_at(data: &[u8], at: usize) -> Option<u32> {
    let bytes = data.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes(bytes.try_into().ok()?))
}

/// A little-endian `u16` at `at` in `data`.
fn u16_at(data: &[u8], at: usize) -> Option<u16> {
    let bytes = data.get(at..at.checked_add(2)?)?;
    Some(u16::from_le_bytes(bytes.try_into().ok()?))
}

/// GVDB's hash of a key: djb2 over the bytes taken as C's signed `char`.
fn hash(key: &[u8]) -> u32 {
    key.iter().fold(5381u32, |hash, &byte| {
        // The sign extension of a byte above 0x7f is the format's, from `signed char`.
        hash.wrapping_mul(33).wrapping_add(byte as i8 as i32 as u32)
    })
}

impl<'a> Table<'a> {
    /// The root table of `data`, a whole GVDB file; `None` when it is not one.
    pub fn root(data: &'a [u8]) -> Option<Table<'a>> {
        if data.get(..SIGNATURE.len())? != SIGNATURE || u32_at(data, 8)? != 0 {
            return None;
        }
        // The root pointer sits where an item keeps its value's, at 16.
        Table::at(data, dereference_item(data, data, 4)?)
    }

    /// The table whose bytes are `table`, a slice of `data`.
    fn at(data: &'a [u8], table: &'a [u8]) -> Option<Table<'a>> {
        // The top five bits of the first word are the bloom filter's shift, which a lookup
        // that skips the filter does not need.
        let bloom_words = usize::try_from(u32_at(table, 0)? & ((1 << 27) - 1)).ok()?;
        let buckets = usize::try_from(u32_at(table, 4)?).ok()?;
        let bloom_end = TABLE_HEADER.checked_add(bloom_words.checked_mul(4)?)?;
        let buckets_end = bloom_end.checked_add(buckets.checked_mul(4)?)?;
        let items = table.get(buckets_end..)?;
        let whole = items.len().checked_sub(items.len().checked_rem(ITEM)?)?;
        Some(Table {
            data,
            buckets: table.get(bloom_end..buckets_end)?,
            items: items.get(..whole)?,
        })
    }

    fn item_count(&self) -> u32 {
        u32::try_from(self.items.len().checked_div(ITEM).unwrap_or(0)).unwrap_or(u32::MAX)
    }

    fn item(&self, index: u32) -> Option<&'a [u8]> {
        let start = usize::try_from(index).ok()?.checked_mul(ITEM)?;
        self.items.get(start..start.checked_add(ITEM)?)
    }

    /// Whether the item `index` is named `key`: its own part ends the key, and its parents,
    /// each a shorter part, name the rest. Each step is a non-empty part, so the walk ends.
    fn named(&self, mut index: u32, mut key: &[u8]) -> bool {
        loop {
            let Some(item) = self.item(index) else {
                return false;
            };
            let part = (|| {
                let start = usize::try_from(u32_at(item, 8)?).ok()?;
                let size = usize::from(u16_at(item, 12)?);
                self.data.get(start..start.checked_add(size)?)
            })();
            let Some(part) = part else {
                return false;
            };
            let Some(rest) = key.strip_suffix(part) else {
                return false;
            };
            let parent = u32_at(item, 4).unwrap_or(NO_PARENT);
            if rest.is_empty() && parent == NO_PARENT {
                return true;
            }
            if part.is_empty() || parent >= self.item_count() {
                return false;
            }
            (index, key) = (parent, rest);
        }
    }

    /// The item named `key` with the type `kind` (`v` a value, `H` a table, `L` a list).
    fn lookup(&self, key: &str, kind: u8) -> Option<&'a [u8]> {
        let count = self.item_count();
        let buckets = u32::try_from(self.buckets.len().checked_div(4)?).ok()?;
        if count == 0 || buckets == 0 {
            return None;
        }
        let hash = hash(key.as_bytes());
        let bucket = hash.checked_rem(buckets)?;
        let at = |bucket: u32| u32_at(self.buckets, usize::try_from(bucket).ok()?.checked_mul(4)?);
        let first = at(bucket)?;
        let last = match bucket.checked_add(1).filter(|next| *next < buckets) {
            Some(next) => at(next)?.min(count),
            None => count,
        };
        (first..last).find_map(|index| {
            let item = self.item(index)?;
            (u32_at(item, 0)? == hash
                && item.get(14) == Some(&kind)
                && self.named(index, key.as_bytes()))
            .then_some(item)
        })
    }

    /// The serialized GVariant (of type `v`) stored under `key`.
    pub fn value(&self, key: &str) -> Option<&'a [u8]> {
        dereference_item(self.data, self.lookup(key, b'v')?, 8)
    }

    /// The table nested under `key`.
    pub fn table(&self, key: &str) -> Option<Table<'a>> {
        let item = self.lookup(key, b'H')?;
        Table::at(self.data, dereference_item(self.data, item, 4)?)
    }
}

/// The bytes the pointer at 16 in `holder` (an item, or the file's header) names in `data`, when
/// the start is aligned to `alignment` (a power of two) and both ends lie in the data.
fn dereference_item<'a>(data: &'a [u8], item: &[u8], alignment: usize) -> Option<&'a [u8]> {
    let start = usize::try_from(u32_at(item, 16)?).ok()?;
    let end = usize::try_from(u32_at(item, 20)?).ok()?;
    if start & alignment.checked_sub(1)? != 0 {
        return None;
    }
    data.get(start..end)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_hash_is_djb2_over_signed_bytes() {
        assert_eq!(hash(b""), 5381);
        assert_eq!(hash(b"a"), 5381 * 33 + 97);
        assert_eq!(hash(&[0xff]), (5381u32 * 33).wrapping_sub(1));
    }

    #[test]
    fn anything_but_a_gvdb_file_is_refused() {
        for data in [
            &b""[..],
            b"GVariant",
            b"GVariant\x01\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0",
            &[0u8; 64][..],
        ] {
            assert!(Table::root(data).is_none(), "{data:?}");
        }
    }
}
