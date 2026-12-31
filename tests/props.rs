use cosmotiler::props::{self, Props, PropsInterner, Val};

fn sample() -> Props {
    Props::new()
        .with("kind", "primary")
        .with_from("name", "表参道", 12)
        .with("admin_level", 4i64)
        .with("population", -3i64)
        .with("tunnel", false)
        .with("bridge", true)
        .with("way_area", 1.236418893560872e10)
}

#[test]
fn props_come_back_from_their_bytes() {
    let p = sample();
    let mut b = vec![];
    props::encode(&p, &mut b);
    assert_eq!(props::decode(&b), p);
    assert_eq!(
        props::decode(&{
            let mut b = vec![];
            props::encode(&Props::new(), &mut b);
            b
        }),
        Props::new()
    );
}

#[test]
fn an_attribute_is_written_from_its_zoom() {
    let p = sample();
    assert_eq!(p.at(11).str("name"), None);
    assert_eq!(p.at(12).str("name"), Some("表参道"));
    assert_eq!(p.at(12).min_of("name"), Some(0));
    assert_eq!(p.at(0).str("kind"), Some("primary"));
    assert_eq!(p.last_change(), 12);
    assert_eq!(p.get("way_area"), Some(&Val::Float(1.236418893560872e10)));
}

#[test]
fn the_interner_numbers_distinct_props_in_the_order_seen() {
    let mut i = PropsInterner::default();
    let a = sample();
    let b = Props::new().with("kind", "water");
    let ids: Vec<u32> = (0..3000).map(|n| if n % 2 == 0 { i.intern(&a) } else { i.intern(&b.clone().with("population", n as i64 / 2)) }).collect();
    assert_eq!(ids[0], 0);
    assert_eq!(ids[2], 0);
    assert_eq!(ids[1], 1);
    assert_eq!(i.len(), 1 + 1500);
    let t = i.into_table();
    assert_eq!(t.get(0), a);
    assert_eq!(t.get(1).int("population"), Some(0));
    assert_eq!(t.get(1500).int("population"), Some(1499));
}

#[test]
#[should_panic(expected = "not in props::KEYS")]
fn an_unknown_key_is_refused() {
    let _ = Props::new().with("no_such_key", "x");
}
