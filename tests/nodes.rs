use cosmotiler::nodes::NodeStore;

#[test]
fn locations_come_back_by_id() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // More than one index step, with gaps between IDs.
    let n = 10_000i64;
    w.append(&(0..n).map(|i| (i * 7 + 3, (i as i32) * 10, -(i as i32))).collect::<Vec<_>>()).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(s.len(), n as u64);
    for i in [0, 1, 255, 256, 257, 5000, n - 1] {
        assert_eq!(s.get(i * 7 + 3), Some([i as f64 * 10.0 * 1e-7, -(i as f64) * 1e-7]), "id {}", i * 7 + 3);
    }
    assert_eq!(s.get(4), None);
    assert_eq!(s.get(n * 7 + 3), None);
    assert_eq!(s.get(-1), None);
}

#[test]
fn ids_out_of_order_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    w.append(&[(5, 0, 0)]).unwrap();
    assert!(w.append(&[(4, 0, 0)]).is_err());
}

#[test]
fn the_file_goes_when_the_store_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    w.append(&[(1, 0, 0)]).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    drop(s);
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn dense_nodes_are_compact_and_handle_large_gaps_and_negative_ids() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // Negative IDs, dense consecutive run, and a >u32::MAX chunk gap.
    let mut input = vec![(-1000i64, -100, -200), (-65, -65, 65), (-64, -64, 64), (-1, -1, 1)];
    for i in 0..5000i64 {
        input.push((i, (i as i32) * 3, -(i as i32) * 5));
    }
    // Huge jump (> 64 * u32::MAX) to force a new page on delta overflow.
    let far = (1i64 << 40) + 123;
    input.push((far, 139_7000000, 35_6800000));
    input.push((far + 1, 139_8000000, 35_6900000));

    w.append(&input).unwrap();
    let s = w.finish().unwrap();
    assert_eq!(s.len(), input.len() as u64);

    // Verify file size is well below the old 16 bytes/node for dense data (expect ~8.5 B/node).
    let file_size = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().metadata().unwrap().len();
    assert!(
        file_size < (input.len() as u64) * 10,
        "expected <10 B/node for dense nodes, got {} bytes for {} nodes ({:.2} B/node)",
        file_size,
        input.len(),
        file_size as f64 / input.len() as f64
    );

    for &(id, lon, lat) in &input {
        assert_eq!(s.get_raw(id), Some([lon, lat]), "mismatch for id {id}");
    }
    for missing in [-1001, -999, -2, 5000, 10_000, far - 1, far + 2] {
        assert_eq!(s.get_raw(missing), None, "unexpected hit for id {missing}");
    }
}

#[test]
fn delta_zigzag_handles_extreme_i32_jumps_and_compresses_dense_coords() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // Extreme wrapping deltas inside one 64-ID chunk.
    let extreme = vec![(0i64, i32::MIN, i32::MAX), (1, i32::MAX, i32::MIN), (2, -1_800_000_000, 900_000_000), (3, 1_800_000_000, -900_000_000), (4, 0, 0), (63, 0, 0)];
    w.append(&extreme).unwrap();
    // Dense realistic urban coordinates (small ~10m steps = 1000 decimicro degrees) across 640 nodes.
    let mut dense = Vec::with_capacity(640);
    let (mut lon, mut lat) = (1_397_670_000i32, 356_810_000i32);
    for i in 0..640i64 {
        lon += if i % 2 == 0 { 120 } else { -85 };
        lat += if i % 3 == 0 { 95 } else { -60 };
        dense.push((1000 + i, lon, lat));
    }
    w.append(&dense).unwrap();
    let s = w.finish().unwrap();

    for &(id, lo, la) in extreme.iter().chain(dense.iter()) {
        assert_eq!(s.get_raw(id), Some([lo, la]), "mismatch at id {id}");
    }
    let file_size = std::fs::read_dir(dir.path()).unwrap().next().unwrap().unwrap().metadata().unwrap().len();
    assert!(file_size < (dense.len() as u64) * 5, "expected <5 B/node for dense delta-compressed nodes, got {file_size} bytes");

    // Test get_raw_into with ascending, repeated (closed ring), descending, and cross-chunk IDs.
    let query = vec![1000, 1001, 1005, 1005, 1002, 1063, 1064, 1070, 1000];
    let mut got = Vec::new();
    assert!(s.get_raw_into(&query, &mut got));
    let expected: Vec<[i32; 2]> = query.iter().map(|&id| s.get_raw(id).unwrap()).collect();
    assert_eq!(got, expected);
    // Missing ID must return false.
    assert!(!s.get_raw_into(&[1000, 999_999, 1001], &mut got));
}

#[test]
fn cursor_matches_single_lookups_across_pages_descending_closed_rings_and_threads() {
    use rayon::prelude::*;

    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();

    // Build >10,000 nodes spanning multiple 4 KB OS pages, mixing dense consecutive runs,
    // sparse gaps, and pre-encoded blocks (`encode_block` + `append_encoded`).
    let mut all_nodes: Vec<(i64, i32, i32)> = Vec::new();
    let (mut lon, mut lat) = (1_397_000_000i32, 356_800_000i32);
    for i in 0..8_000i64 {
        lon = lon.wrapping_add(((i * 37) % 500) as i32 - 250);
        lat = lat.wrapping_add(((i * 53) % 400) as i32 - 200);
        all_nodes.push((i, lon, lat));
    }
    // Sparse region with gaps inside and across 64-ID chunks.
    for i in 0..3_000i64 {
        let id = 100_000 + i * 19;
        lon = lon.wrapping_add(111);
        lat = lat.wrapping_sub(73);
        all_nodes.push((id, lon, lat));
    }

    for chunk in all_nodes.chunks(1_777) {
        let enc = NodeStore::encode_block(chunk).unwrap();
        w.append_encoded(enc).unwrap();
    }
    let s = w.finish().unwrap();
    assert_eq!(s.len(), all_nodes.len() as u64);

    // Build diverse way-like queries: closed rings, descending within-chunk, cross-page jumps,
    // repeated IDs, and missing-node queries (including closed ring with missing first node).
    let queries: Vec<(Vec<i64>, bool)> = vec![
        (vec![], true),
        (vec![0], true),
        (vec![0, 1, 2, 3, 0], true),                      // closed ring in 1 chunk
        (vec![63, 62, 61, 60, 10, 5, 0], true),           // descending in 1 chunk
        (vec![10, 64, 128, 63, 10], true),                // closed ring across chunks
        (vec![500, 501, 4_500, 4_501, 500], true),        // closed ring across pages
        (vec![100_000, 100_019, 100_038, 100_000], true), // sparse closed ring
        (vec![7_999, 100_000, 156_981, 0], true),         // page boundary extremes
        (vec![99_999, 100_000, 99_999], false),           // closed ring, missing first node
        (vec![10, 99_999, 10], false),                    // closed ring, missing interior node
        (vec![100_000, 100_001, 100_019], false),         // missing bit inside existing sparse chunk
    ];

    // Single cursor reused across all queries (verifies failed lookups don't corrupt cursor state).
    let mut cursor = s.cursor();
    let mut got = Vec::new();
    for (q, expect_ok) in &queries {
        let ok = cursor.get_raw_into(q, &mut got);
        assert_eq!(ok, *expect_ok, "unexpected status for query {q:?}");
        if ok {
            let expected: Vec<[i32; 2]> = q.iter().map(|&id| s.get_raw(id).unwrap()).collect();
            assert_eq!(got, expected, "mismatch for query {q:?}");
        }
    }

    // Concurrent multi-threaded cursor reads across all stored nodes.
    (0..16usize).into_par_iter().for_each(|worker| {
        let mut c = s.cursor();
        let mut buf = Vec::new();
        for step in 0..200usize {
            let base = (worker * 131 + step * 73) % (all_nodes.len() - 10);
            let mut ids: Vec<i64> = all_nodes[base..base + 8].iter().map(|&(id, _, _)| id).collect();
            if step % 3 == 0 {
                ids.reverse();
            }
            if step % 2 == 0 {
                ids.push(ids[0]);
            }
            assert!(c.get_raw_into(&ids, &mut buf));
            for (&id, &coord) in ids.iter().zip(&buf) {
                assert_eq!(Some(coord), s.get_raw(id));
            }
        }
    });
}

/// The pages to read ahead are those of the nodes asked for: in order, each once, and none for a
/// node before the first. Asking for them changes no answer.
#[test]
fn pages_read_ahead_are_those_of_the_nodes() {
    let dir = tempfile::tempdir().unwrap();
    let mut w = NodeStore::create(dir.path()).unwrap();
    // Dense and sparse stretches, so that pages hold different numbers of nodes.
    let nodes: Vec<(i64, i32, i32)> =
        (0..60_000i64).map(|i| (1000 + if i < 30_000 { i } else { 30_000 + (i - 30_000) * 97 }, (i * 7919 % 1_000_003) as i32, -(i as i32))).collect();
    w.append(&nodes).unwrap();
    let s = w.finish().unwrap();
    let all: Vec<i64> = nodes.iter().map(|n| n.0).collect();
    let mut pages = vec![];
    s.pages_of(&all, &mut pages);
    assert_eq!(pages.len(), s.file_bytes().div_ceil(4096));
    assert!(pages.iter().enumerate().all(|(i, &p)| i == p as usize));

    // Far apart, backwards and repeated: the union of what each needs.
    let asked: Vec<i64> = (0..5000).map(|i| nodes[(i * 48_271) % nodes.len()].0).chain([nodes[5].0, nodes[4].0, nodes[5].0]).collect();
    s.pages_of(&asked, &mut pages);
    let mut each = std::collections::BTreeSet::new();
    let mut one = vec![];
    for id in &asked {
        s.pages_of(&[*id], &mut one);
        assert_eq!(one.len(), 1);
        each.insert(one[0]);
    }
    assert_eq!(pages, each.into_iter().collect::<Vec<_>>());

    s.pages_of(&[i64::MIN, -5, 0, 999], &mut pages);
    assert!(pages.is_empty() || pages == [0]);
    s.pages_of(&[], &mut pages);
    assert!(pages.is_empty());

    let (mut before, mut after) = (vec![], vec![]);
    assert!(s.get_raw_into(&asked, &mut before));
    s.read_ahead(&asked, &mut pages);
    assert!(s.get_raw_into(&asked, &mut after));
    assert_eq!(before, after);
}

#[test]
fn reading_ahead_in_an_empty_store_does_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let s = NodeStore::create(dir.path()).unwrap().finish().unwrap();
    let mut pages = vec![7];
    s.read_ahead(&[1, 2, 3], &mut pages);
    assert!(pages.is_empty());
}
