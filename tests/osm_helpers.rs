use equaltiles_builder_rs::osm::{assemble, assemble_open, contains};

#[test]
fn assemble_joins_reversed_and_multiple_rings() {
    // Two disjoint triangles, one with a reversed segment.
    let w1 = vec![[0.0, 0.0], [1.0, 0.0]];
    let w2 = vec![[0.0, 1.0], [1.0, 0.0]]; // reversed
    let w3 = vec![[0.0, 1.0], [0.0, 0.0]];

    let t2 = vec![[10.0, 10.0], [11.0, 10.0], [10.0, 11.0], [10.0, 10.0]];

    let rings = assemble(vec![w1, w2, w3, t2]).unwrap();
    assert_eq!(rings.len(), 2);
    for r in &rings {
        assert_eq!(r.first(), r.last());
        assert!(r.len() >= 4);
    }
}

#[test]
fn assemble_open_separates_closed_and_open_chains() {
    let closed = vec![[0.0, 0.0], [2.0, 0.0], [2.0, 2.0], [0.0, 0.0]];
    let open_a = vec![[5.0, 0.0], [6.0, 0.0]];
    let open_b = vec![[6.0, 0.0], [7.0, 1.0]];
    let (c, o) = assemble_open(vec![closed, open_a, open_b]);
    assert_eq!(c.len(), 1);
    assert_eq!(o.len(), 1);
    assert_eq!(o[0], vec![[5.0, 0.0], [6.0, 0.0], [7.0, 1.0]]);
}

#[test]
fn contains_handles_concave_polygon() {
    // C-shaped concave polygon.
    let ring = vec![
        [0.0, 0.0],
        [4.0, 0.0],
        [4.0, 1.0],
        [1.0, 1.0],
        [1.0, 3.0],
        [4.0, 3.0],
        [4.0, 4.0],
        [0.0, 4.0],
        [0.0, 0.0],
    ];
    assert!(contains(&ring, [0.5, 2.0]));
    assert!(contains(&ring, [3.0, 0.5]));
    assert!(!contains(&ring, [2.5, 2.0])); // in the notch
    assert!(!contains(&ring, [5.0, 2.0])); // outside
}

// An extract's bounds (in its header, as `osmium extract --set-bounds` and Geofabrik write them)
// are the box that land is made in: coastlines beyond them are cut away instead of being closed
// across the land.

#[test]
fn header_bounds_are_read() {
    let b = equaltiles_builder_rs::osm::header_bounds(std::path::Path::new("tests/fixtures/bounds-only.osm.pbf")).unwrap().unwrap();
    assert!((b.x0 - -140.0).abs() < 1e-7 && (b.y0 - -10.0).abs() < 1e-7, "{b:?}");
    assert!((b.x1 - -139.99).abs() < 1e-7 && (b.y1 - -9.99).abs() < 1e-7, "{b:?}");
}

#[test]
fn no_header_bounds_is_none() {
    assert!(equaltiles_builder_rs::osm::header_bounds(std::path::Path::new("tests/fixtures/no-bounds.osm.pbf")).unwrap().is_none());
}

#[test]
fn find_first_relation_offset_handles_header_only_pbf() {
    assert!(equaltiles_builder_rs::osm::find_first_relation_offset(std::path::Path::new("tests/fixtures/bounds-only.osm.pbf")).unwrap().is_none());
}
