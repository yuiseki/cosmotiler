// Motorway junctions in OpenMapTiles' `transportation_name`: a node tagged
// highway=motorway_junction is a point from zoom 10, of the class of the highest road through it
// (motorway, trunk, primary, secondary, tertiary or unclassified, links apart), as Planetiler's
// profile makes it. The node is read before the ways, so it waits for them.
//
// tests/fixtures/junction-town.osm: "Exit North" (ref 12, layer 1) on a motorway and a
// motorway_link; "On The Link" on the link only; "Crossing" on an unclassified road and a tertiary
// one; "Residential" on a residential street; "Nowhere" on no way; and one with no name on a
// primary road.

use std::path::Path;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::openmaptiles::OpenMapTiles;
use cosmotiler::osm;
use cosmotiler::props::Val;
use cosmotiler::schema::Schema;
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, TileGeom};

/// The points of `transportation_name` at zoom `z` of a run up to zoom 14: name, and the
/// attributes asked for as text ("-" where there is none), sorted.
fn junctions(z: u8, keys: &[&str]) -> Vec<Vec<String>> {
    let schema: &dyn Schema = &OpenMapTiles::new();
    let dir = tempfile::tempdir().unwrap();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = osm::read_schema(schema, &WebMercator, Path::new("tests/fixtures/junction-town.osm.pbf"), dir.path(), z, 14, &mut spill).unwrap();
    let layer = schema.layers().iter().position(|l| *l == "transportation_name").unwrap() as u8;
    let mut out = vec![];
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for (_, fs) in tiles.iter().filter(|(key, _)| key.0 == z) {
            for f in fs.iter().filter(|f| f.layer == layer && matches!(f.geom, TileGeom::Point(_))) {
                let p = &tp[f.props as usize];
                out.push(
                    std::iter::once("name")
                        .chain(keys.iter().copied())
                        .map(|k| match p.get(k) {
                            Some(Val::Str(s)) => s.to_string(),
                            Some(Val::Int(i)) => i.to_string(),
                            None => "-".to_string(),
                            other => panic!("{k}: {other:?}"),
                        })
                        .collect(),
                );
            }
        }
    }
    out.sort();
    out.dedup();
    out
}

#[test]
fn a_junction_has_the_class_of_the_highest_road_through_it() {
    assert_eq!(
        junctions(14, &["class", "subclass"]),
        vec![vec!["-", "primary", "junction"], vec!["Crossing", "tertiary", "junction"], vec!["Exit North", "motorway", "junction"]],
        "links, residential streets and no way at all make no junction"
    );
}

#[test]
fn a_junction_has_its_ref_its_length_and_its_layer() {
    assert_eq!(
        junctions(14, &["ref", "ref_length", "layer"]),
        vec![vec!["-", "-", "-", "-"], vec!["Crossing", "-", "-", "-"], vec!["Exit North", "12", "2", "1"]]
    );
}

#[test]
fn junctions_start_at_zoom_10() {
    assert_eq!(junctions(10, &[]).len(), 3);
    assert_eq!(junctions(9, &[]).len(), 0);
}

#[test]
fn a_junction_without_a_name_is_one_all_the_same() {
    assert_eq!(junctions(12, &["class"])[0], vec!["-", "primary"]);
}
