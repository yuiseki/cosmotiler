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
