use bytes::{Bytes, BytesMut};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy)]
pub struct RxStats {
    pub available_from: u64,
    pub total: u64,
    pub buffered: usize,
}

#[derive(Debug, Clone)]
pub struct ReadSlice {
    pub data: Bytes,
    pub cursor: u64,
    pub available_cursor: u64,
    pub available_from: u64,
    pub gap: bool,
    pub truncated: bool,
}

#[derive(Debug)]
pub struct RxStore {
    capacity: usize,
    chunks: VecDeque<Bytes>,
    buffered: usize,
    available_from: u64,
    total: u64,
}

impl RxStore {
    pub fn new(capacity: usize) -> Self {
        assert!(capacity > 0, "RX capacity must be positive");
        Self {
            capacity,
            chunks: VecDeque::new(),
            buffered: 0,
            available_from: 0,
            total: 0,
        }
    }

    pub fn append(&mut self, data: Bytes) {
        if data.is_empty() {
            return;
        }
        self.total += data.len() as u64;
        self.buffered += data.len();
        self.chunks.push_back(data);
        while self.buffered > self.capacity {
            let excess = self.buffered - self.capacity;
            let front = self.chunks.pop_front().expect("buffered implies a chunk");
            if front.len() <= excess {
                self.buffered -= front.len();
                self.available_from += front.len() as u64;
            } else {
                let remaining = front.slice(excess..);
                self.buffered -= excess;
                self.available_from += excess as u64;
                self.chunks.push_front(remaining);
            }
        }
    }

    pub fn stats(&self) -> RxStats {
        RxStats {
            available_from: self.available_from,
            total: self.total,
            buffered: self.buffered,
        }
    }

    pub fn read(&self, cursor: u64, max_bytes: usize) -> ReadSlice {
        let effective = cursor.max(self.available_from).min(self.total);
        let gap = cursor < self.available_from;
        let mut skip = (effective - self.available_from) as usize;
        let limit = max_bytes.min(self.buffered);
        let mut output = BytesMut::with_capacity(limit);

        for chunk in &self.chunks {
            if skip >= chunk.len() {
                skip -= chunk.len();
                continue;
            }
            let part = &chunk[skip..];
            let remaining = limit.saturating_sub(output.len());
            if remaining == 0 {
                break;
            }
            let take = part.len().min(remaining);
            output.extend_from_slice(&part[..take]);
            skip = 0;
            if output.len() >= limit {
                break;
            }
        }

        let data = output.freeze();
        let next_cursor = effective + data.len() as u64;
        ReadSlice {
            data,
            cursor: next_cursor,
            available_cursor: self.total,
            available_from: self.available_from,
            gap,
            truncated: next_cursor < self.total,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RxStore;
    use bytes::Bytes;

    #[test]
    fn keeps_cursor_and_drops_oldest_bytes() {
        let mut store = RxStore::new(5);
        store.append(Bytes::from_static(b"abc"));
        store.append(Bytes::from_static(b"def"));
        let slice = store.read(0, 64);
        assert_eq!(&slice.data[..], b"bcdef");
        assert_eq!(slice.available_from, 1);
        assert!(slice.gap);
    }

    #[test]
    fn max_bytes_does_not_skip_unreturned_data() {
        let mut store = RxStore::new(32);
        store.append(Bytes::from_static(b"abcdef"));
        let first = store.read(0, 2);
        assert_eq!(&first.data[..], b"ab");
        assert_eq!(first.cursor, 2);
        let second = store.read(first.cursor, 32);
        assert_eq!(&second.data[..], b"cdef");
    }
}
