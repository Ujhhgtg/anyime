use crate::binary::{Reader, u32_at};

#[derive(Clone, Copy, Default)]
struct Node {
    last_child: u32,
    label_end: u32,
    degree: u8,
    label_len: u8,
}

pub struct Trie {
    nodes: Vec<Node>,
    labels: Vec<u8>,
    terminals: Vec<u8>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub struct Cursor {
    node: usize,
    edge_offset: usize,
}

impl Trie {
    pub fn parse(reader: &mut Reader<'_>) -> Option<Self> {
        let degrees = reader.aligned_block()?;
        let children = reader.aligned_block()?;
        let parents = reader.aligned_block()?;
        let terminals = reader.aligned_block()?;
        let bit_count = reader.u32()? as usize;
        let terminal_count = reader.u32()? as usize;
        let _rank = reader.aligned_block()?;
        let _one_samples = reader.aligned_block()?;
        let _zero_samples = reader.aligned_block()?;
        let labels = reader.aligned_block()?;
        let lengths = reader.aligned_block()?;
        let label_offsets = reader.aligned_block()?;
        let count = degrees.len();
        if count == 0
            || bit_count != count
            || terminals.len() < count.div_ceil(8)
            || parents.len() / 4 != count
            || lengths.len() != count
            || degrees[0] == 0
            || lengths[0] != 0
            || u32_at(label_offsets, 0)? != 0
        {
            return None;
        }
        let mut previous_child = 0;
        let mut previous_offset = 0;
        let mut terminal_total = 0;
        let mut nodes = Vec::with_capacity(count);
        for (index, (&degree, &label_len)) in degrees.iter().zip(lengths).enumerate() {
            let last_child = u32_at(children, index * 4)? as usize;
            let label_end = u32_at(label_offsets, index * 4)? as usize;
            if last_child != previous_child + usize::from(degree)
                || last_child >= count
                || last_child < index
                || label_end != previous_offset + usize::from(label_len)
                || label_end > labels.len()
                || (index > 0 && label_len == 0)
            {
                return None;
            }
            previous_child = last_child;
            previous_offset = label_end;
            terminal_total += usize::from((terminals[index / 8] >> (index % 8)) & 1);
            nodes.push(Node {
                last_child: last_child as u32,
                label_end: label_end as u32,
                degree,
                label_len,
            });
        }
        if previous_child != count - 1
            || previous_offset != labels.len()
            || terminal_total != terminal_count
        {
            return None;
        }
        Some(Self {
            nodes,
            labels: labels.to_vec(),
            terminals: terminals.to_vec(),
        })
    }

    pub fn root(&self) -> Cursor {
        Cursor {
            node: 0,
            edge_offset: 0,
        }
    }

    fn edge(&self, index: usize) -> &[u8] {
        let node = self.nodes[index];
        let end = node.label_end as usize;
        &self.labels[end - usize::from(node.label_len)..end]
    }

    fn children(&self, index: usize) -> std::ops::Range<usize> {
        let node = self.nodes[index];
        let end = node.last_child as usize + 1;
        (end - usize::from(node.degree))..end
    }

    pub fn advance(&self, mut cursor: Cursor, text: &[u8]) -> Option<Cursor> {
        for &byte in text {
            if let Some(&expected) = self.edge(cursor.node).get(cursor.edge_offset) {
                if expected != byte {
                    return None;
                }
                cursor.edge_offset += 1;
            } else {
                cursor.node = self
                    .children(cursor.node)
                    .find(|&i| self.edge(i)[0] == byte)?;
                cursor.edge_offset = 1;
            }
        }
        Some(cursor)
    }

    pub fn terminal(&self, cursor: Cursor) -> bool {
        cursor.edge_offset == self.edge(cursor.node).len()
            && self.terminals[cursor.node / 8] & (1 << (cursor.node % 8)) != 0
    }

    pub fn visit(&self, mut visitor: impl FnMut(usize, &[u8])) {
        let mut path = Vec::new();
        let mut stack = vec![(0, 0)];
        while let Some((node, prefix_len)) = stack.pop() {
            path.truncate(prefix_len);
            path.extend(self.edge(node));
            if self.terminal(Cursor {
                node,
                edge_offset: self.edge(node).len(),
            }) {
                visitor(node, &path);
            }
            stack.extend(self.children(node).rev().map(|child| (child, path.len())));
        }
    }
}
