use equaltiles_builder_rs::tiler::join_lines;

#[test]
fn lines_that_meet_end_to_start_are_joined() {
    let ls = vec![vec![[5, 0], [9, 0]], vec![[0, 0], [5, 0]], vec![[20, 20], [30, 30]]];
    let mut j = join_lines(ls);
    j.sort();
    assert_eq!(j, vec![vec![[0, 0], [5, 0], [9, 0]], vec![[20, 20], [30, 30]]]);
}

#[test]
fn a_loop_stays_one_line() {
    let ls = vec![vec![[0, 0], [5, 0]], vec![[5, 0], [5, 5]], vec![[5, 5], [0, 0]]];
    let j = join_lines(ls);
    assert_eq!(j.len(), 1);
    assert_eq!(j[0].len(), 4);
}
