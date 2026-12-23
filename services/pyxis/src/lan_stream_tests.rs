use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::Mutex;

use super::*;

/// The `src` the kernel's routing table names for `ip`, from `ip route get`; `None` when
/// the tool is missing or the host has no route there.
fn kernel_route_src(ip: IpAddr) -> Option<IpAddr> {
    let output = std::process::Command::new("ip")
        .args(["-o", "route", "get", &ip.to_string()])
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut words = text.split_whitespace();
    words.find(|w| *w == "src")?;
    words.next()?.parse().ok()
}

#[test]
fn the_source_address_is_the_one_a_connection_to_the_speaker_uses() {
    // A real TCP connection to a "speaker" on this host: the kernel picks the same local
    // address for it as for the connected UDP socket.
    let speaker = TcpListener::bind("127.0.0.1:0").unwrap();
    let connection = TcpStream::connect(speaker.local_addr().unwrap()).unwrap();
    let used = connection.local_addr().unwrap().ip();
    assert_eq!(route_source("127.0.0.1".parse().unwrap()).unwrap(), used);
}

#[test]
fn the_source_address_matches_the_routing_table() {
    // TEST-NET-1 and a LAN-style address: whichever this host routes, the answer must be
    // the routing table's `src`. A host without a route (a build sandbox) checks nothing.
    let mut checked = 0;
    for target in ["192.0.2.1", "192.168.1.20", "10.0.0.1"] {
        let ip: IpAddr = target.parse().unwrap();
        let (Some(expected), Ok(found)) = (kernel_route_src(ip), route_source(ip)) else {
            continue;
        };
        assert_eq!(found, expected, "route to {target}");
        checked += 1;
    }
    eprintln!("checked {checked} routes against `ip route get`");
}

#[test]
fn every_stream_url_follows_the_current_route_to_its_speaker() {
    // DHCP moves the host from .114 to .244 while the core runs.
    let current: Arc<Mutex<IpAddr>> = Arc::new(Mutex::new("192.168.1.114".parse().unwrap()));
    let asked: Arc<Mutex<Vec<IpAddr>>> = Arc::default();
    let route: Route = {
        let (current, asked) = (current.clone(), asked.clone());
        Arc::new(move |speaker| {
            asked.lock().unwrap().push(speaker);
            Ok(*current.lock().unwrap())
        })
    };
    let lan = LanStream::auto(9000).with_route(route);
    assert_eq!(
        lan.base_for(Some("192.168.1.20")).unwrap().as_str(),
        "http://192.168.1.114:9000/"
    );
    *current.lock().unwrap() = "192.168.1.244".parse().unwrap();
    assert_eq!(
        lan.base_for(Some("192.168.1.20")).unwrap().as_str(),
        "http://192.168.1.244:9000/"
    );
    assert_eq!(
        *asked.lock().unwrap(),
        vec![
            "192.168.1.20".parse::<IpAddr>().unwrap(),
            "192.168.1.20".parse().unwrap()
        ]
    );
}

#[test]
fn auto_binds_every_ipv4_address_and_uses_the_real_route() {
    let lan = LanStream::auto(9000);
    assert_eq!(lan.bind_address().as_deref(), Some("0.0.0.0:9000"));
    assert_eq!(
        lan.base_for(Some("127.0.0.1")).unwrap().as_str(),
        "http://127.0.0.1:9000/"
    );
    assert_eq!(
        lan.base_for(Some("localhost")).unwrap().host_str(),
        Some("127.0.0.1")
    );
    // The listener is IPv4 only, so an IPv6 speaker gets no URL rather than a dead one.
    for speaker in [None, Some("::1"), Some("[::1]")] {
        assert!(
            matches!(lan.base_for(speaker), Err(LanBaseError::SpeakerAddress(_))),
            "{speaker:?}"
        );
    }
}

#[test]
fn the_port_setting_wins_and_the_fixed_url_still_works() {
    let both = LanStream::from_env(
        Some("http://192.168.1.114:9000".into()),
        Some("9000".into()),
    );
    assert_eq!(both.bind_address().as_deref(), Some("0.0.0.0:9000"));

    let fixed = LanStream::from_env(Some("http://192.168.1.114:9000".into()), None);
    assert_eq!(fixed.bind_address().as_deref(), Some("192.168.1.114:9000"));
    assert_eq!(
        fixed.base_for(Some("192.168.1.20")).unwrap().as_str(),
        "http://192.168.1.114:9000/"
    );

    for bad in ["0", "nine", "70000"] {
        let off = LanStream::from_env(None, Some(bad.into()));
        assert_eq!(off.bind_address(), None, "{bad}");
        assert!(matches!(
            off.base_for(Some("192.168.1.20")),
            Err(LanBaseError::NotConfigured)
        ));
    }
    let empty = LanStream::from_env(None, Some(" ".into()));
    assert_eq!(empty.bind_address(), None);
}
