//! Immutable byte trie. Siblings occupy one sorted slice, and every list is a
//! range of row IDs in the shared posting array.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub len: u32,
}

#[derive(Default, Debug)]
struct Node {
    rows: Span,
    first: u32,
    children: u16,
    byte: u8,
}

#[derive(Debug)]
pub struct Trie(Vec<Node>);

impl Trie {
    pub fn new(keys: &[(&str, Span)]) -> Option<Self> {
        let mut trie = Self(vec![Node::default()]);
        trie.fill(0, 0, keys)?;
        trie.0.shrink_to_fit();
        Some(trie)
    }

    fn fill(&mut self, node: usize, depth: usize, mut keys: &[(&str, Span)]) -> Option<()> {
        if let Some((key, rows)) = keys.first() {
            if key.len() == depth {
                self.0[node].rows = *rows;
                keys = &keys[1..];
            }
        }
        let first = self.0.len();
        self.0[node].first = first.try_into().ok()?;
        let groups = || keys.chunk_by(|a, b| a.0.as_bytes()[depth] == b.0.as_bytes()[depth]);
        self.0.extend(groups().map(|group| Node {
            byte: group[0].0.as_bytes()[depth],
            ..Default::default()
        }));
        self.0[node].children = (self.0.len() - first).try_into().ok()?;
        for (index, group) in groups().enumerate() {
            self.fill(first + index, depth + 1, group)?;
        }
        Some(())
    }

    #[inline]
    pub fn get(&self, key: &str) -> Option<Span> {
        let mut node = &self.0[0];
        for byte in key.bytes() {
            let start = node.first as usize;
            let children = &self.0[start..start + node.children as usize];
            node = &children[children.binary_search_by_key(&byte, |n| n.byte).ok()?];
        }
        (node.rows.len != 0).then_some(node.rows)
    }
}
