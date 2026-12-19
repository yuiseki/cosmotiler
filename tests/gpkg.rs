//! The GeoPackage reader against tests/fixtures/gpkg/tiny.gpkg (made by make.py there with
//! Python's sqlite3: small pages, overflowing payloads, a rowid column, a column added later,
//! geometries of every type in both byte orders).

use cosmotiler::geom::{Geom, signed_area};
use cosmotiler::gpkg::{Db, Value, geometry, records};

fn tiny() -> Vec<u8> {
    std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/gpkg/tiny.gpkg")).unwrap()
}

#[test]
fn lists_the_feature_tables_and_their_geometry_columns() {
    let b = tiny();
    let db = Db::new(&b).unwrap();
    let mut t = db.feature_tables().unwrap();
    t.sort();
    assert_eq!(t, vec![("many".to_string(), "shape".to_string()), ("things".to_string(), "geom".to_string())]);
}

#[test]
fn reads_rows_with_the_rowid_column_and_columns_added_later() {
    let b = tiny();
    let db = Db::new(&b).unwrap();
    let t = db.table("things").unwrap();
    assert_eq!(t.columns, ["fid", "geom", "NAME", "min_zoom", "scalerank", "added"]);
    assert_eq!(t.rows.len(), 7);
    let r = &t.rows[0];
    assert_eq!(r[0], Value::Int(1));
    assert!(matches!(&r[1], Value::Blob(b) if b.starts_with(b"GP")));
    assert_eq!(r[2], Value::Text("Square".into()));
    assert_eq!(r[3], Value::Real(1.7));
    assert_eq!(r[4], Value::Int(3));
    assert_eq!(r[5], Value::Null);
    assert_eq!(t.rows[1][4], Value::Int(-2));
    assert_eq!(t.rows[5][1], Value::Null);
    // A text longer than a page, on overflow pages.
    let long = &t.rows[6];
    assert_eq!(long[0], Value::Int(7));
    assert!(matches!(&long[2], Value::Text(s) if s.len() == 3005 && s.starts_with("Long xx") && s.ends_with("xxx")));
    assert_eq!(long[5], Value::Text("later".into()));
}

#[test]
fn walks_interior_pages_in_rowid_order() {
    let b = tiny();
    let db = Db::new(&b).unwrap();
    let t = db.table("many").unwrap();
    assert_eq!(t.rows.len(), 800);
    for (i, r) in t.rows.iter().enumerate() {
        let i = i as i64 + 1;
        assert_eq!(r[0], Value::Int(i * 3));
        assert_eq!(r[2], Value::Int(i));
        assert_eq!(r[3], Value::Int(i * 1_000_000_007));
        assert_eq!(r[4], Value::Text(format!("row {i}")));
    }
}

#[test]
fn reads_geometries_of_every_type_in_both_byte_orders() {
    let b = tiny();
    let db = Db::new(&b).unwrap();
    let t = db.table("things").unwrap();
    let g = |i: usize| match &t.rows[i][1] {
        Value::Blob(b) => geometry(b).unwrap(),
        _ => vec![],
    };
    // A clockwise exterior with a hole: made counter-clockwise, the hole clockwise.
    match g(0).as_slice() {
        [Geom::Area(ps)] => {
            assert_eq!(ps.len(), 1);
            assert!(signed_area(&ps[0].0) > 0.0);
            assert_eq!(ps[0].1.len(), 1);
            assert!(signed_area(&ps[0].1[0]) < 0.0);
        }
        other => panic!("{other:?}"),
    }
    // A big-endian multilinestring: its parts.
    match g(1).as_slice() {
        [Geom::Line(a), Geom::Line(b)] => {
            assert_eq!(a, &vec![[0.0, 0.0], [1.0, 1.0]]);
            assert_eq!(b.len(), 3);
        }
        other => panic!("{other:?}"),
    }
    // A point with Z.
    assert!(matches!(g(2).as_slice(), [Geom::Point(p)] if *p == [5.5, -3.25]));
    // A multipolygon: one area.
    assert!(matches!(g(3).as_slice(), [Geom::Area(ps)] if ps.len() == 2));
    // A collection: its members.
    assert!(matches!(g(4).as_slice(), [Geom::Point(_), Geom::Line(_)]));
}

#[test]
fn makes_records_with_lowercased_attribute_names() {
    let b = tiny();
    let db = Db::new(&b).unwrap();
    let rs = records(&db, "things").unwrap();
    // The row without a geometry is left out.
    assert_eq!(rs.len(), 6);
    let get = |i: usize, k: &str| rs[i].attrs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
    assert_eq!(get(0, "name").as_deref(), Some("Square"));
    assert_eq!(get(0, "min_zoom").as_deref(), Some("1.7"));
    assert_eq!(get(0, "scalerank").as_deref(), Some("3"));
    assert_eq!(get(0, "fid").as_deref(), Some("1"));
    assert_eq!(get(0, "added"), None);
    assert_eq!(get(0, "geom"), None);
    assert_eq!(get(1, "scalerank").as_deref(), Some("-2"));
    assert_eq!(get(5, "added").as_deref(), Some("later"));
}
