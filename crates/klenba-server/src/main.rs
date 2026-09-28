fn main() {
    println!("klenba-server {}", env!("CARGO_PKG_VERSION"));
}

#[cfg(test)]
mod tests {
    use klenba_core::types::{ChunkRef, Entry, KeyBundle, Revision};
    use klenba_core::{ChunkId, EntryId, NameTag, NamespaceId};

    #[test]
    fn shared_types_are_available() {
        let entry = Entry {
            namespace_id: NamespaceId::random(),
            entry_id: EntryId::random(),
            parent_id: EntryId::ROOT,
            name_tag: NameTag::from_bytes([0; 32]),
            current: Revision {
                rev: 1,
                encrypted_metadata: Vec::new(),
                chunks: vec![ChunkRef {
                    id: ChunkId::from_bytes([1; 32]),
                    encrypted_len: 58,
                }],
            },
            deleted: false,
        };
        assert_eq!(entry.current.chunks.len(), 1);
        assert!(KeyBundle::decode(&[]).is_err());
    }
}
