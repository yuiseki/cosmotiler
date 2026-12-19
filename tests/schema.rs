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
    assert_eq!(mw.props.str("kind"), Some("highway"));
    assert_eq!(mw.props.str("kind_detail"), Some("motorway"));
    assert_eq!(mw.props.str("name"), Some("Tomei"));
    assert_eq!(mw.props.str("ref"), Some("E1"));
    assert_eq!(mw.props.int("layer"), Some(2));
    assert_eq!(mw.props.bool("is_bridge"), Some(true));
    assert_eq!(mw.props.bool("is_tunnel"), None);

    // layer=0 is omitted; bridge=no is false.
    let res = schema::line(&[("highway", "residential"), ("layer", "0"), ("bridge", "no"), ("tunnel", "yes")][..]).unwrap();
    assert_eq!(res.layer, ROADS);
    assert_eq!(res.min, 10);
    assert_eq!(res.props.str("kind"), Some("minor_road"));
    assert_eq!(res.props.int("layer"), None);
    assert_eq!(res.props.bool("is_bridge"), None);
    assert_eq!(res.props.bool("is_tunnel"), Some(true));

    let rail = schema::line(&[("railway", "subway")][..]).unwrap();
    assert_eq!(rail.layer, ROADS);
    assert_eq!(rail.min, 9);
    assert_eq!(rail.props.str("kind"), Some("rail"));
    assert_eq!(rail.props.str("kind_detail"), Some("subway"));

    let river = schema::line(&[("waterway", "river"), ("name", "Sumida")][..]).unwrap();
    assert_eq!(river.layer, WATER);
    assert_eq!(river.min, 7);
    assert_eq!(river.props.str("kind"), Some("river"));

    assert!(schema::line(&[("highway", "proposed")][..]).is_none());
    assert!(schema::line(&[("building", "yes")][..]).is_none());
}

#[test]
fn area_classifies_water_and_landuse() {
    let lake = schema::area(&[("natural", "water"), ("water", "lake"), ("name", "Biwa")][..]).unwrap();
    assert_eq!(lake.layer, WATER);
    assert_eq!(lake.min, 4);
    assert_eq!(lake.props.str("kind"), Some("water"));
    assert_eq!(lake.props.str("kind_detail"), Some("lake"));

    let bay = schema::area(&[("natural", "bay")][..]).unwrap();
    assert_eq!(bay.layer, WATER);
    assert_eq!(bay.props.str("kind_detail"), Some("bay"));

    let wood = schema::area(&[("natural", "wood")][..]).unwrap();
    assert_eq!(wood.layer, LANDUSE);
    assert_eq!(wood.props.str("kind"), Some("wood"));
    assert_eq!(wood.min, 6);
    assert_eq!(wood.max, 10);

    let forest = schema::area(&[("landuse", "forest")][..]).unwrap();
    assert_eq!(forest.layer, LANDUSE);
    assert_eq!(forest.props.str("kind"), Some("forest"));

    assert!(schema::area(&[("natural", "peak")][..]).is_none());
}

#[test]
fn place_requires_name_and_respects_min_order() {
    assert!(schema::place(&[("place", "city")][..]).is_none());

    let city = schema::place(&[("place", "city"), ("name", "Tokyo")][..]).unwrap();
    assert_eq!(city.layer, PLACES);
    assert_eq!(city.min, 5);
    assert_eq!(city.props.str("kind"), Some("locality"));
    assert_eq!(city.props.str("kind_detail"), Some("city"));
    assert_eq!(city.props.str("name"), Some("Tokyo"));
    assert_eq!(city.props.min_of("name"), Some(0));

    let earth = schema::earth();
    assert_eq!(earth.layer, EARTH);
    assert_eq!(earth.min, 4);
    assert_eq!(earth.max, 9);
}

#[test]
fn props_at_strips_name_and_ref_below_name_min() {
    let mw = schema::line(&[("highway", "motorway"), ("name", "Tomei"), ("ref", "E1")][..]).unwrap();
    let low = mw.props.at(8);
    assert_eq!(low.str("name"), None);
    assert_eq!(low.str("ref"), None);

    let high = mw.props.at(9);
    assert_eq!(high.str("name"), Some("Tomei"));
    assert_eq!(high.str("ref"), Some("E1"));
    assert_eq!(high.min_of("name"), Some(0));
}

#[test]
fn props_interner_deduplicates_roundtrips_and_grows() {
    use equaltiles_builder_rs::schema::{Props, PropsInterner};

    let mut interner = PropsInterner::default();
    let p1 = Props::new()
        .with("kind", "highway")
        .with("kind_detail", "motorway")
        .with_from("name", "Tomei", 9)
        .with_from("ref", "E1", 9)
        .with("layer", 2i64)
        .with("is_bridge", true);
    // An empty name must stay distinct from none.
    let p2 = Props::new().with("kind", "highway").with("kind_detail", "motorway").with_from("name", "", 9).with("is_tunnel", true);
    let p3 = Props::new().with("kind", "highway").with("kind_detail", "motorway").with("is_tunnel", true);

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
        let mut p = Props::new().with("kind", "minor_road").with_from("name", format!("Street {i}"), 11);
        if i % 3 == 0 {
            p.set("ref", format!("R{i}"), 11);
        }
        if i % 5 == 0 {
            p.set("layer", -1i64, 0);
        }
        if i % 7 == 0 {
            p.set("is_bridge", true, 0);
        }
        if i % 11 == 0 {
            p.set("is_tunnel", true, 0);
        }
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
