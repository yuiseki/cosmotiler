use equaltiles_builder_rs::schema::{self, EARTH, LANDUSE, PLACES, ROADS, WATER};

#[test]
fn line_classifies_roads_rail_and_waterways() {
    let mw = schema::line(&[
        ("highway", "motorway"),
        ("name", "Tomei"),
        ("ref", "E1"),
        ("layer", "2"),
        ("bridge", "yes"),
        ("tunnel", "no"),
    ][..])
    .unwrap();
    assert_eq!(mw.layer, ROADS);
    assert_eq!(mw.min, 4);
    assert_eq!(mw.max, u8::MAX, "roads go on to the run's highest zoom");
    assert_eq!(mw.props.kind, "highway");
    assert_eq!(mw.props.kind_detail.as_deref(), Some("motorway"));
    assert_eq!(mw.props.name.as_deref(), Some("Tomei"));
    assert_eq!(mw.props.r#ref.as_deref(), Some("E1"));
    assert_eq!(mw.props.layer, Some(2));
    assert!(mw.props.is_bridge);
    assert!(!mw.props.is_tunnel);

    // layer=0 is omitted; bridge=no is false.
    let res = schema::line(&[("highway", "residential"), ("layer", "0"), ("bridge", "no"), ("tunnel", "yes")][..]).unwrap();
    assert_eq!(res.layer, ROADS);
    assert_eq!(res.min, 10);
    assert_eq!(res.props.kind, "minor_road");
    assert_eq!(res.props.layer, None);
    assert!(!res.props.is_bridge);
    assert!(res.props.is_tunnel);

    let rail = schema::line(&[("railway", "subway")][..]).unwrap();
    assert_eq!(rail.layer, ROADS);
    assert_eq!(rail.min, 9);
    assert_eq!(rail.props.kind, "rail");
    assert_eq!(rail.props.kind_detail.as_deref(), Some("subway"));

    let river = schema::line(&[("waterway", "river"), ("name", "Sumida")][..]).unwrap();
    assert_eq!(river.layer, WATER);
    assert_eq!(river.min, 7);
    assert_eq!(river.props.kind, "river");

    assert!(schema::line(&[("highway", "proposed")][..]).is_none());
    assert!(schema::line(&[("building", "yes")][..]).is_none());
}

#[test]
fn area_classifies_water_and_landuse() {
    let lake = schema::area(&[("natural", "water"), ("water", "lake"), ("name", "Biwa")][..]).unwrap();
    assert_eq!(lake.layer, WATER);
    assert_eq!(lake.min, 4);
    assert_eq!(lake.props.kind, "water");
    assert_eq!(lake.props.kind_detail.as_deref(), Some("lake"));

    let bay = schema::area(&[("natural", "bay")][..]).unwrap();
    assert_eq!(bay.layer, WATER);
    assert_eq!(bay.props.kind_detail.as_deref(), Some("bay"));

    let wood = schema::area(&[("natural", "wood")][..]).unwrap();
    assert_eq!(wood.layer, LANDUSE);
    assert_eq!(wood.props.kind, "wood");
    assert_eq!(wood.min, 6);
    assert_eq!(wood.max, 10);

    let forest = schema::area(&[("landuse", "forest")][..]).unwrap();
    assert_eq!(forest.layer, LANDUSE);
    assert_eq!(forest.props.kind, "forest");

    assert!(schema::area(&[("natural", "peak")][..]).is_none());
}

#[test]
fn place_requires_name_and_respects_min_order() {
    assert!(schema::place(&[("place", "city")][..]).is_none());

    let city = schema::place(&[("place", "city"), ("name", "Tokyo")][..]).unwrap();
    assert_eq!(city.layer, PLACES);
    assert_eq!(city.min, 5);
    assert_eq!(city.props.kind, "locality");
    assert_eq!(city.props.kind_detail.as_deref(), Some("city"));
    assert_eq!(city.props.name.as_deref(), Some("Tokyo"));
    assert_eq!(city.props.name_min, 0);

    let earth = schema::earth();
    assert_eq!(earth.layer, EARTH);
    assert_eq!(earth.min, 4);
    assert_eq!(earth.max, 9);
}

#[test]
fn props_at_strips_name_and_ref_below_name_min() {
    let mw = schema::line(&[("highway", "motorway"), ("name", "Tomei"), ("ref", "E1")][..]).unwrap();
    let low = mw.props.at(8);
    assert_eq!(low.name, None);
    assert_eq!(low.r#ref, None);
    assert_eq!(low.name_min, 0);

    let high = mw.props.at(9);
    assert_eq!(high.name.as_deref(), Some("Tomei"));
    assert_eq!(high.r#ref.as_deref(), Some("E1"));
    assert_eq!(high.name_min, 0);
}

#[test]
fn props_interner_deduplicates_roundtrips_and_grows() {
    use equaltiles_builder_rs::schema::{Props, PropsInterner};

    let mut interner = PropsInterner::default();
    let p1 = Props {
        kind: "highway".into(),
        kind_detail: Some("motorway".into()),
        name: Some("Tomei".into()),
        name_min: 9,
        r#ref: Some("E1".into()),
        layer: Some(2),
        is_bridge: true,
        is_tunnel: false,
    };
    let p2 = Props {
        kind: "highway".into(),
        kind_detail: Some("motorway".into()),
        name: Some(String::new()), // empty string must stay distinct from None
        name_min: 9,
        r#ref: None,
        layer: None,
        is_bridge: false,
        is_tunnel: true,
    };
    let p3 = Props {
        kind: "highway".into(),
        kind_detail: Some("motorway".into()),
        name: None,
        name_min: 9,
        r#ref: None,
        layer: None,
        is_bridge: false,
        is_tunnel: true,
    };

    let id1 = interner.intern(&p1);
    let id1_dup = interner.intern(&p1);
    let id2 = interner.intern(&p2);
    let id3 = interner.intern(&p3);
    assert_eq!(id1, id1_dup);
    assert_ne!(id1, id2);
    assert_ne!(id2, id3);

    // Insert enough distinct entries to trigger multiple hash table resizes.
    let mut ids = Vec::new();
    for i in 0..2000u32 {
        let p = Props {
            kind: "minor_road".into(),
            kind_detail: None,
            name: Some(format!("Street {i}")),
            name_min: 11,
            r#ref: if i % 3 == 0 { Some(format!("R{i}")) } else { None },
            layer: if i % 5 == 0 { Some(-1) } else { None },
            is_bridge: i % 7 == 0,
            is_tunnel: i % 11 == 0,
        };
        let id = interner.intern(&p);
        assert_eq!(interner.intern(&p), id);
        ids.push((id, p));
    }

    let table = interner.into_table();
    assert_eq!(table.len(), 2003);
    assert_eq!(table.get(id1), p1);
    assert_eq!(table.get(id2), p2);
    assert_eq!(table.get(id3), p3);
    assert_eq!(table.at(id1, 8), p1.at(8));
    assert_eq!(table.at(id1, 9), p1.at(9));
    for (id, p) in ids {
        assert_eq!(table.get(id), p);
    }
}
