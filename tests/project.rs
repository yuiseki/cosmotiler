use equaltiles_builder_rs::project::*;

#[test]
fn short_segment_stays_two_points() {
    let p = project_line(&[[7.42, 43.73], [7.43, 43.74]], TOL);
    assert_eq!(p.len(), 1);
    assert_eq!(p[0].1.len(), 2);
}

#[test]
fn long_segment_that_bends_gets_points() {
    // A diagonal edge in lon/lat is curved in face coordinates. (A parallel in the polar cap
    // would not do: it is straight there.)
    let p = project_line(&[[5.0, 45.0], [85.0, 75.0]], TOL);
    assert_eq!(p.len(), 1);
    assert!(p[0].1.len() > 50, "{}", p[0].1.len());
}

#[test]
fn line_across_faces_is_split_on_the_edge() {
    let p = project_line(&[[80.0, 60.0], [100.0, 60.0]], TOL);
    assert_eq!(p.iter().map(|x| x.0).collect::<Vec<_>>(), vec![0, 1]);
    let end = *p[0].1.last().unwrap();
    let start = p[1].1[0];
    let on_edge = |q: [f64; 2]| q.iter().any(|v| *v == 0.0 || *v == 1.0);
    assert!(on_edge(end) && on_edge(start), "{end:?} {start:?}");
}

#[test]
fn across_the_antimeridian_goes_the_short_way() {
    let p = project_line(&[[179.9, 10.0], [-179.9, 10.0]], TOL);
    let n: usize = p.iter().map(|x| x.1.len()).sum();
    assert!(n <= 4, "{p:?}");
}

#[test]
fn ring_in_one_face() {
    let r = project_ring(&[[7.0, 43.0], [8.0, 43.0], [8.0, 44.0], [7.0, 43.0]], TOL).unwrap();
    assert_eq!(r.0, 0);
    assert_eq!(r.1.first(), r.1.last());
}
