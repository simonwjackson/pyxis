use super::*;

fn core(url: &str, label: &str) -> Known {
    Known {
        url: url.into(),
        label: label.into(),
        node_id: Some(format!("node-{label}")),
    }
}

#[test]
fn this_hosts_core_is_tried_first_then_the_rest_as_listed() {
    let unzen = core("https://pyxis.hummingbird-lake.ts.net", "unzen");
    let asama = core("http://127.0.0.1:4488", "asama");
    let third = core("https://third.example", "third");
    let order = trial_order(&[unzen.clone(), third.clone(), asama.clone()], LOCAL_CORE);
    assert_eq!(order, [asama, unzen.clone(), third.clone()]);

    // A device file from before the list: the default local core is tried first anyway.
    let order = trial_order(std::slice::from_ref(&unzen), LOCAL_CORE);
    assert_eq!(order[0].url, LOCAL_CORE);
    assert_eq!(order[1], unzen);
}

#[test]
fn any_number_of_cores_is_kept_in_order() {
    let many: Vec<Known> = (0..40)
        .map(|i| core(&format!("https://core{i}.example"), &format!("c{i}")))
        .collect();
    let order = trial_order(&many, LOCAL_CORE);
    assert_eq!(
        order.len(),
        41,
        "every listed core plus this host's default"
    );
    assert_eq!(&order[1..], &many[..]);
    let merged = merge(&[], many.clone());
    assert_eq!(merged, many);
}

#[test]
fn a_listing_replaces_what_it_names_and_keeps_cores_it_does_not() {
    let typed = Known::address("https://old.example");
    let mut moved = core("https://unzen-old.example", "unzen");
    let known = vec![typed.clone(), moved.clone()];
    moved.url = "https://pyxis.hummingbird-lake.ts.net".into();
    let asama = core("http://127.0.0.1:4488", "asama");
    let merged = merge(&known, vec![asama.clone(), moved.clone()]);
    // The listed URL of a known node wins; a core the listing lacks stays at the end.
    assert_eq!(merged, [asama, moved, typed]);
}

#[test]
fn addresses_become_origins_and_anything_else_is_refused() {
    assert_eq!(
        origin(" pyxis.example:4488 ").as_deref(),
        Some("http://pyxis.example:4488")
    );
    assert_eq!(
        origin("https://pyxis.example/").as_deref(),
        Some("https://pyxis.example")
    );
    for bad in ["ftp://x", "https://x/rpc", "https://u:p@x", "https://x/?a"] {
        assert_eq!(origin(bad), None, "{bad}");
    }
    assert!(is_loopback("http://127.0.0.1:4488"));
    assert!(is_loopback("http://[::1]:4488"));
    assert!(is_loopback("http://localhost:4488"));
    assert!(!is_loopback("https://pyxis.hummingbird-lake.ts.net"));
}

#[test]
fn a_switch_is_announced_once() {
    let cores = Cores::new("http://127.0.0.1:1", Vec::new());
    let mut changes = cores.subscribe();
    let known = vec![
        Known::address("http://127.0.0.1:1"),
        core("http://127.0.0.1:2", "b"),
    ];
    cores.set("http://127.0.0.1:2", known.clone());
    assert!(changes.has_changed().unwrap());
    assert_eq!(changes.borrow_and_update().url, "http://127.0.0.1:2");
    cores.set("http://127.0.0.1:2", known);
    assert!(!changes.has_changed().unwrap());
    assert_eq!(
        cores.url_of("node-b").as_deref(),
        Some("http://127.0.0.1:2")
    );
    assert_eq!(cores.name_of("node-b").as_deref(), Some("b"));
}
