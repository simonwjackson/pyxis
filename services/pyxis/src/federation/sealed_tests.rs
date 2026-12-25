//! Sealing to member node keys, with real node keys on disk.

use super::*;

fn node() -> (tempfile::TempDir, NodeKey) {
    let dir = tempfile::tempdir().unwrap();
    let key = NodeKey::load_or_create(dir.path()).unwrap();
    (dir, key)
}

const SECRET: &[u8] = b"{\"password\":\"correct horse battery staple\"}";

#[test]
fn every_named_member_opens_the_value_and_nobody_else() {
    let ((_a, a), (_b, b), (_c, c)) = (node(), node(), node());
    let sealed = seal(&a, b"ctx", SECRET, &[b.id(), a.id()]);
    assert_eq!(open(&a, b"ctx", &sealed).unwrap(), SECRET);
    assert_eq!(open(&b, b"ctx", &sealed).unwrap(), SECRET);
    assert_eq!(open(&c, b"ctx", &sealed), Err(SealError::NotForMe));
    assert!(well_formed(&sealed));
    let text = serde_json::to_string(&sealed).unwrap();
    assert!(!text.contains("correct horse"), "{text}");
}

#[test]
fn the_same_value_to_the_same_members_seals_to_the_same_bytes() {
    let ((_a, a), (_b, b)) = (node(), node());
    let once = seal(&a, b"ctx", SECRET, &[a.id(), b.id()]);
    assert_eq!(once, seal(&a, b"ctx", SECRET, &[b.id(), a.id(), b.id()]));
    let other = seal(&a, b"ctx", b"{\"password\":\"other\"}", &[a.id(), b.id()]);
    assert_ne!(once.ciphertext, other.ciphertext);
    assert_ne!(
        once.to[0].ephemeral, other.to[0].ephemeral,
        "one-off keys differ"
    );
    let fewer = seal(&a, b"ctx", SECRET, &[a.id()]);
    assert_eq!(fewer.to.len(), 1);
}

#[test]
fn a_changed_context_or_byte_does_not_open() {
    let ((_a, a), (_b, b)) = (node(), node());
    let sealed = seal(&a, b"plugin/x", SECRET, &[b.id()]);
    assert_eq!(open(&b, b"plugin/y", &sealed), Err(SealError::Broken));
    let mut bytes = BASE64.decode(&sealed.ciphertext).unwrap();
    bytes[0] ^= 1;
    let tampered = Sealed {
        ciphertext: BASE64.encode(bytes),
        ..sealed.clone()
    };
    assert_eq!(open(&b, b"plugin/x", &tampered), Err(SealError::Broken));
    // A wrap moved to another recipient's name does not open there either.
    let (_c, c) = node();
    let mut moved = sealed.clone();
    moved.to[0].node = c.id().to_string();
    assert_eq!(open(&c, b"plugin/x", &moved), Err(SealError::Broken));
}

#[test]
fn a_peer_value_out_of_shape_is_refused() {
    let ((_a, a), (_b, b)) = (node(), node());
    let sealed = seal(&a, b"ctx", SECRET, &[a.id(), b.id()]);
    let mut unordered = sealed.clone();
    unordered.to.reverse();
    assert!(!well_formed(&unordered));
    let mut short = sealed.clone();
    short.to[0].key = BASE64.encode([0u8; 16]);
    assert!(!well_formed(&short));
    let mut stranger = sealed.clone();
    stranger.to[0].node = "not-a-node".into();
    assert!(!well_formed(&stranger));
    let empty = Sealed {
        ciphertext: String::new(),
        to: Vec::new(),
    };
    assert!(!well_formed(&empty));
}
