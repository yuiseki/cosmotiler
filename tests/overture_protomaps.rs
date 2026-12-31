// Overture Maps drawn in the Protomaps basemap schema, as its profile's `processOverture` does:
// an invented town (tests/fixtures/overture-town), with cases of the profile's own tests.

use std::path::Path;
use std::process::Command;

use cosmotiler::core::projection::WebMercator;
use cosmotiler::overture;
use cosmotiler::protomaps::Protomaps;
use cosmotiler::schema::{Props, Schema, TileProps};
use cosmotiler::spill::Spill;
use cosmotiler::tiler::{self, TileGeom};

const TOWN: &str = "tests/fixtures/overture-town";

struct Drawn {
    layer: &'static str,
    zoom: u8,
    props: Props,
    /// The length of lines, in pixels.
    length: f64,
}

fn draw() -> Vec<Drawn> {
    draw_from(TOWN)
}

fn draw_from(input: &str) -> Vec<Drawn> {
    let dir = tempfile::tempdir().unwrap();
    let s = Protomaps::new();
    let mut spill = Spill::create(dir.path()).unwrap();
    let (props, _) = overture::read(&s, &WebMercator, Path::new(input), 0, 15, vec![], None, &mut spill).unwrap();
    let mut out = vec![];
    for b in spill.finish().unwrap().iter() {
        let tiler::Tiled { tiles, props: tp } = tiler::group(b.read().unwrap(), &props);
        for (key, fs) in tiles {
            let mut tp = TileProps::new(&tp);
            for f in s.tile(key.0, 15, fs, &mut tp) {
                let length = match &f.geom {
                    TileGeom::Lines(ls) => ls.iter().flat_map(|l| l.windows(2)).map(|w| f64::from(w[0][0] - w[1][0]).hypot(f64::from(w[0][1] - w[1][1])) / 16.0).sum(),
                    _ => 0.0,
                };
                out.push(Drawn { layer: s.layers()[f.layer as usize], zoom: key.0, props: tp.get(f.props).clone(), length });
            }
        }
    }
    out
}

/// The features of a layer with this value, at zoom 15.
fn at_15<'a>(d: &'a [Drawn], layer: &str, key: &str, val: &str) -> Vec<&'a Drawn> {
    d.iter().filter(|f| f.layer == layer && f.zoom == 15 && f.props.str(key) == Some(val)).collect()
}

fn zooms(d: &[Drawn], layer: &str, key: &str, val: &str) -> (u8, u8) {
    let z: Vec<u8> = d.iter().filter(|f| f.layer == layer && f.props.str(key) == Some(val)).map(|f| f.zoom).collect();
    (*z.iter().min().unwrap_or_else(|| panic!("no {layer} of {key} {val}")), *z.iter().max().unwrap())
}

#[test]
fn roads_by_class() {
    let d = draw();
    for (name, kind, detail, min_zoom, oneway) in [
        ("Nimitz Freeway", "highway", "motorway", 4, Some("yes")),
        ("Derby Street", "minor_road", "service", 14, None),
        ("Forward Street", "minor_road", "residential", 13, None),
        ("Line 1", "rail", "tram", 15, None),
        ("Main Line", "rail", "standard_gauge", 12, None),
    ] {
        let fs = at_15(&d, "roads", "name", name);
        assert!(!fs.is_empty(), "{name}");
        for f in fs {
            let p = &f.props;
            assert_eq!((p.str("kind"), p.str("kind_detail"), p.int("min_zoom"), p.str("oneway")), (Some(kind), Some(detail), Some(min_zoom), oneway), "{name}");
        }
        let first = d.iter().filter(|f| f.layer == "roads" && f.props.str("kind") == Some(kind) && f.props.str("kind_detail") == Some(detail)).map(|f| f.zoom).min();
        assert_eq!(first, Some(min_zoom as u8 - 1), "{name}");
    }
    let link = &at_15(&d, "roads", "kind_detail", "link")[0].props;
    assert_eq!((link.str("kind"), link.int("min_zoom"), link.get("is_link").is_some()), (Some("major_road"), Some(7), true));
    let walk = &at_15(&d, "roads", "kind_detail", "sidewalk")[0].props;
    assert_eq!((walk.str("kind"), walk.int("min_zoom")), (Some("path"), Some(15)));
    // The profile writes its own word for "undefined" as the detail of a ferry: not here.
    let ferry = &at_15(&d, "roads", "name", "Harbour Ferry")[0].props;
    assert_eq!((ferry.str("kind"), ferry.int("min_zoom"), ferry.get("kind_detail").is_none()), (Some("ferry"), Some(12), true));
    assert!(at_15(&d, "roads", "name", "No Class").is_empty());
    for (detail, min) in [("runway", 9), ("taxiway", 10)] {
        assert_eq!(zooms(&d, "roads", "kind_detail", detail), (min, 15));
        assert_eq!(at_15(&d, "roads", "kind_detail", detail)[0].props.str("kind"), Some("aeroway"));
    }
    assert!(!d.iter().any(|f| f.layer == "roads" && f.length == 0.0));
}

#[test]
fn a_road_is_split_where_its_properties_change() {
    let d = draw();
    let mut by = std::collections::BTreeMap::new();
    for f in at_15(&d, "roads", "name", "Split Street") {
        let p = &f.props;
        *by.entry((p.get("is_bridge").is_some(), p.int("level"), p.str("oneway").is_some())).or_insert(0.0) += f.length;
    }
    let whole: f64 = at_15(&d, "roads", "name", "Forward Street").iter().map(|f| f.length).sum();
    let share = |k| (by[&k] / whole * 100.0_f64).round();
    // Of its length: a quarter as it is, a quarter a bridge one level up, half one way.
    assert_eq!(by.len(), 3, "{by:?}");
    for (k, want) in [((false, None, false), 25.0), ((true, Some(1), false), 25.0), ((false, None, true), 50.0)] {
        assert!((share(k) - want).abs() <= 1.0, "{by:?} of {whole}");
    }
}

/// Names and levels part a road into pieces, too short to be kept at low zooms: they come later,
/// as with OpenStreetMap.
#[test]
fn roads_are_whole_at_low_zooms() {
    let d = draw();
    let roads = |zoom: u8, kind: &str| -> Vec<&Drawn> { d.iter().filter(|f| f.layer == "roads" && f.zoom == zoom && f.props.str("kind") == Some(kind)).collect() };
    for zoom in 3..=10 {
        assert!(roads(zoom, "highway").iter().all(|f| f.props.get("name").is_none()), "zoom {zoom}");
    }
    assert!(roads(11, "highway").iter().all(|f| f.props.str("name") == Some("Nimitz Freeway")));
    // The street of three parts, from 7 to 8 degrees east, is one line in each of its three tiles
    // (their edges are at 7.03 and 7.73).
    let split: Vec<_> = roads(9, "major_road").into_iter().filter(|f| f.props.str("kind_detail") == Some("primary")).collect();
    assert!(!split.is_empty() && split.iter().all(|f| f.props.get("level").is_none() && f.props.get("name").is_none()), "{:?}", split.iter().map(|f| &f.props).collect::<Vec<_>>());
    assert_eq!(split.len(), 3);
    let named = |name: &str| zooms(&d, "roads", "name", name).0;
    assert_eq!((named("Split Street"), named("Forward Street"), named("Main Line"), named("Harbour Ferry")), (12, 14, 12, 12));
}

#[test]
fn pois_by_category_and_confidence() {
    let d = draw();
    let kinds: Vec<(&str, &str, i64)> = {
        let mut v: Vec<_> = d
            .iter()
            .filter(|f| f.layer == "pois" && f.zoom == 15)
            .map(|f| (f.props.str("name").unwrap(), f.props.str("kind").unwrap(), f.props.int("min_zoom").unwrap()))
            .collect();
        v.sort();
        v
    };
    assert_eq!(
        kinds,
        [
            ("Clinic", "hospital", 13),
            ("General", "hospital", 13),
            ("Heliport", "aerodrome", 14),
            ("Hostel", "hostel", 17),
            ("Market", "supermarket", 15),
            ("Resort", "accommodation", 16),
        ]
    );
    // No grid of labels: both hospitals at 12, the surer first.
    let at_12: Vec<_> = d.iter().filter(|f| f.layer == "pois" && f.zoom == 12).map(|f| f.props.str("name").unwrap()).collect();
    assert_eq!(at_12, ["General", "Clinic"]);
}

#[test]
fn places_by_subtype_and_class() {
    let d = draw();
    for (name, kind, detail, min, rank) in [
        ("Big City", "locality", "city", 7, 11),
        ("Little Town", "locality", "town", 9, 1),
        ("Quarter", "macrohood", "", 10, 1),
        ("Block", "neighbourhood", "neighbourhood", 12, 1),
    ] {
        let p = &at_15(&d, "places", "name", name)[0].props;
        assert_eq!((p.str("kind"), p.str("kind_detail"), p.int("min_zoom"), p.int("population_rank")), (Some(kind), Some(detail), Some(min + 1), Some(rank)), "{name}");
        assert_eq!(zooms(&d, "places", "name", name).0, min as u8, "{name}");
    }
}

/// What the profile leaves out of Overture Maps, by its rules for OpenStreetMap.
#[test]
fn countries_regions_and_villages_are_places_too() {
    let d = draw();
    let p = |name: &str| d.iter().find(|f| f.layer == "places" && f.props.str("name") == Some(name)).map(|f| &f.props);
    let japan = p("日本").unwrap();
    assert_eq!((japan.str("kind"), japan.str("kind_detail"), japan.str("script")), (Some("country"), Some("country"), Some("Han")));
    // By its Wikidata item, as with OpenStreetMap.
    assert_eq!(zooms(&d, "places", "name", "日本").0 as i64 + 1, japan.int("min_zoom").unwrap());
    assert!(zooms(&d, "places", "name", "日本").0 < 5);
    assert_eq!((japan.str("name:en"), japan.str("name:ja"), japan.str("name:zh-Hans"), japan.str("name:zh-Hant")), (Some("Japan"), Some("日本"), Some("日本国"), Some("日本国")));
    for (name, kind, detail, zoom) in [
        ("Dependency", "country", Some("dependency"), (5, 8)),
        ("Some State", "region", Some("region"), (8, 11)),
        ("Village", "locality", Some("village"), (10, 15)),
        ("Hamlet", "locality", Some("hamlet"), (12, 15)),
        ("Nowhere", "locality", Some("locality"), (12, 15)),
    ] {
        let q = p(name).unwrap_or_else(|| panic!("{name}"));
        assert_eq!((q.str("kind"), q.str("kind_detail"), zooms(&d, "places", "name", name)), (Some(kind), detail, zoom), "{name}");
    }
    assert!(p("Some Prefecture").is_none() && p("County").is_none());
}

#[test]
fn boundaries_on_land_by_their_division() {
    let d = draw();
    let mut at_15: Vec<_> = d
        .iter()
        .filter(|f| f.layer == "boundaries" && f.zoom == 15)
        .map(|f| (f.props.str("kind").unwrap(), f.props.int("kind_detail"), f.props.get("disputed").is_some(), f.props.int("sort_rank")))
        .collect();
    at_15.sort();
    at_15.dedup();
    assert_eq!(
        at_15,
        [("country", Some(2), false, Some(289)), ("country", Some(2), true, Some(288)), ("county", Some(6), false, Some(289)), ("region", Some(4), false, Some(289))]
    );
    // Below 6, Natural Earth's.
    for (kind, min) in [("country", 6), ("region", 6), ("county", 8)] {
        assert_eq!(zooms(&d, "boundaries", "kind", kind), (min, 15), "{kind}");
    }
    // One of country and one disputed: the maritime one is not drawn.
    assert_eq!(d.iter().filter(|f| f.layer == "boundaries" && f.zoom == 6 && f.props.str("kind") == Some("country")).count(), 2);
}

#[test]
fn buildings_have_heights_and_parts_are_told_apart() {
    let d = draw();
    let mut at_15: Vec<_> = d
        .iter()
        .filter(|f| f.layer == "buildings" && f.zoom == 15)
        .map(|f| (f.props.str("kind").unwrap(), f.props.float("height"), f.props.float("min_height"), f.props.int("layer")))
        .collect();
    at_15.sort_by(|a, b| a.partial_cmp(b).unwrap());
    at_15.dedup();
    // To a tenth of a metre; from the floors where the height is not known.
    assert_eq!(
        at_15,
        [("building", None, None, None), ("building", Some(12.3), None, None), ("building", Some(14.0), None, Some(-1)), ("building_part", Some(40.0), Some(12.0), None)]
    );
    assert_eq!(zooms(&d, "buildings", "kind", "building_part").0, 14);
    // Rounded below 15, as with OpenStreetMap.
    assert!(d.iter().any(|f| f.layer == "buildings" && f.zoom == 14 && f.props.float("height") == Some(10.0)));
}

#[test]
fn areas_of_the_base_theme() {
    let d = draw();
    assert_eq!(zooms(&d, "earth", "kind", "earth"), (6, 15));
    assert_eq!(zooms(&d, "landuse", "kind", "wood").1, 15);
    assert!(!at_15(&d, "landuse", "kind", "scrub").is_empty() && !at_15(&d, "landuse", "kind", "park").is_empty());
    assert_eq!(d.iter().filter(|f| f.layer == "landuse" && f.zoom == 15).map(|f| f.props.str("kind").unwrap()).collect::<std::collections::BTreeSet<_>>().len(), 3);
    assert_eq!((zooms(&d, "landcover", "kind", "forest").1, zooms(&d, "landcover", "kind", "farmland").1), (7, 7));
    let water = &at_15(&d, "water", "kind", "lake")[0].props;
    assert_eq!((water.str("name"), water.int("sort_rank")), (Some("Blue Lake"), Some(200)));
    assert!(at_15(&d, "water", "kind", "river").is_empty());
    assert_eq!(zooms(&d, "buildings", "kind", "building").1, 15);
}

/// The town as Protomaps' `download-overture.sh` has it: one file, the types a column.
#[test]
fn one_file_of_every_type_gives_the_same_features() {
    // The rows are in another order.
    let all = |from: &str| {
        let mut v: Vec<String> = draw_from(from).iter().map(|f| format!("{} {} {:?} {:.0}", f.layer, f.zoom, f.props, f.length)).collect();
        v.sort();
        v
    };
    assert_eq!(all(TOWN), all("tests/fixtures/overture-town.parquet"));
}

#[test]
fn the_command_writes_it_within_bounds() {
    let dir = tempfile::tempdir().unwrap();
    let run = |out: &str, extra: &[&str]| {
        let out = dir.path().join(out);
        let o = Command::new(env!("CARGO_BIN_EXE_cosmotiler"))
            .args(["vector", TOWN])
            .arg(&out)
            .arg("--cache")
            .arg(dir.path().join("cache"))
            .args(["--schema", "protomaps", "--min-zoom", "0", "--max-zoom", "15"])
            .args(extra)
            .output()
            .unwrap();
        (o.status.success(), String::from_utf8_lossy(&o.stderr).into_owned(), std::fs::metadata(&out).map_or(0, |m| m.len()))
    };
    // Sources are asked for as with OpenStreetMap; land cover is Overture's own.
    let (ok, err, _) = run("a.pmtiles", &["--qrank", "none"]);
    assert!(!ok && err.contains("--natural-earth"), "{err}");
    let none = ["--natural-earth", "none", "--qrank", "none"];
    let (ok, err, all) = run("b.pmtiles", &none);
    assert!(ok, "{err}");
    let (ok, err, some) = run("c.pmtiles", &[&none[..], &["--bounds", "7.41,43.725,7.42,43.735"]].concat());
    assert!(ok, "{err}");
    assert!(some < all, "{some} {all}");
    let (ok, err, _) = run("d.pmtiles", &[&none[..], &["--bounds", "7.42,43.7,7.41,43.8"]].concat());
    assert!(!ok && err.contains("--bounds"), "{err}");
}
