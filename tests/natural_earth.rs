// Natural Earth's zip files are read without other libraries: a zip made here, with a shapefile
// of a polygon with a hole, a line of two parts and a point, reads back as written.

use cosmotiler::geom::Geom;
use cosmotiler::natural_earth::{read_zip, unzip};

fn shp(records: &[Vec<u8>]) -> Vec<u8> {
    let mut b = vec![0u8; 100];
    b[0..4].copy_from_slice(&9994i32.to_be_bytes());
    for (i, c) in records.iter().enumerate() {
        b.extend(((i + 1) as i32).to_be_bytes());
        b.extend(((c.len() / 2) as i32).to_be_bytes());
        b.extend(c);
    }
    b
}

fn parts(ty: i32, parts: &[Vec<[f64; 2]>]) -> Vec<u8> {
    let mut c = ty.to_le_bytes().to_vec();
    c.extend([0u8; 32]);
    c.extend((parts.len() as i32).to_le_bytes());
    c.extend((parts.iter().map(Vec::len).sum::<usize>() as i32).to_le_bytes());
    let mut start = 0;
    for p in parts {
        c.extend((start as i32).to_le_bytes());
        start += p.len();
    }
    for p in parts.iter().flatten() {
        c.extend(p[0].to_le_bytes());
        c.extend(p[1].to_le_bytes());
    }
    c
}

fn dbf(fields: &[(&str, u8, u8)], rows: &[Vec<&str>]) -> Vec<u8> {
    let header = 32 + 32 * fields.len() + 1;
    let len = 1 + fields.iter().map(|f| f.2 as usize).sum::<usize>();
    let mut b = vec![0u8; 32];
    b[0] = 3;
    b[4..8].copy_from_slice(&(rows.len() as u32).to_le_bytes());
    b[8..10].copy_from_slice(&(header as u16).to_le_bytes());
    b[10..12].copy_from_slice(&(len as u16).to_le_bytes());
    for (name, ty, w) in fields {
        let mut f = [0u8; 32];
        f[..name.len()].copy_from_slice(name.as_bytes());
        f[11] = *ty;
        f[16] = *w;
        b.extend(f);
    }
    b.push(0x0d);
    for r in rows {
        b.push(b' ');
        for ((_, _, w), v) in fields.iter().zip(r) {
            let mut cell = vec![b' '; *w as usize];
            cell[..v.len()].copy_from_slice(v.as_bytes());
            b.extend(cell);
        }
    }
    b
}

/// A zip of the files, the first stored and the others deflated.
fn zip(files: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut b = vec![];
    let mut central = vec![];
    for (i, (name, data)) in files.iter().enumerate() {
        let (method, body) = if i == 0 {
            (0u16, data.clone())
        } else {
            let mut c = libdeflater::Compressor::new(libdeflater::CompressionLvl::default());
            let mut out = vec![0u8; c.deflate_compress_bound(data.len())];
            let n = c.deflate_compress(data, &mut out).unwrap();
            out.truncate(n);
            (8, out)
        };
        let local = b.len() as u32;
        b.extend([0x50, 0x4b, 0x03, 0x04]);
        b.extend([20, 0, 0, 0]);
        b.extend(method.to_le_bytes());
        b.extend([0u8; 8]);
        b.extend((body.len() as u32).to_le_bytes());
        b.extend((data.len() as u32).to_le_bytes());
        b.extend((name.len() as u16).to_le_bytes());
        b.extend([0, 0]);
        b.extend(name.as_bytes());
        b.extend(&body);
        central.extend([0x50, 0x4b, 0x01, 0x02, 20, 0, 20, 0, 0, 0]);
        central.extend(method.to_le_bytes());
        central.extend([0u8; 8]);
        central.extend((body.len() as u32).to_le_bytes());
        central.extend((data.len() as u32).to_le_bytes());
        central.extend((name.len() as u16).to_le_bytes());
        central.extend([0u8; 12]);
        central.extend(local.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let at = b.len() as u32;
    b.extend(&central);
    b.extend([0x50, 0x4b, 0x05, 0x06, 0, 0, 0, 0]);
    b.extend((files.len() as u16).to_le_bytes());
    b.extend((files.len() as u16).to_le_bytes());
    b.extend((central.len() as u32).to_le_bytes());
    b.extend(at.to_le_bytes());
    b.extend([0, 0]);
    b
}

#[test]
fn reads_a_natural_earth_zip() {
    // Exterior clockwise, hole counter-clockwise, as shapefiles write them.
    let outer = vec![[0.0, 0.0], [0.0, 10.0], [10.0, 10.0], [10.0, 0.0], [0.0, 0.0]];
    let hole = vec![[2.0, 2.0], [4.0, 2.0], [4.0, 4.0], [2.0, 4.0], [2.0, 2.0]];
    let lake = vec![[20.0, 0.0], [20.0, 1.0], [21.0, 1.0], [21.0, 0.0], [20.0, 0.0]];
    let mut point = 1i32.to_le_bytes().to_vec();
    point.extend(5.0f64.to_le_bytes());
    point.extend(6.0f64.to_le_bytes());
    let shp = shp(&[parts(5, &[outer, hole, lake]), parts(3, &[vec![[0.0, 0.0], [1.0, 1.0]], vec![[2.0, 2.0], [3.0, 3.0], [4.0, 2.0]]]), point, 0i32.to_le_bytes().to_vec()]);
    let dbf = dbf(&[("NAME", b'C', 12), ("scalerank", b'N', 4)], &[vec!["Lac Léman", "2"], vec!["River\0\0", ""], vec!["Town", "10"], vec!["", ""]]);
    let z = zip(&[("ne_test.README.html", b"readme".to_vec()), ("ne_test.shp", shp), ("ne_test.dbf", dbf)]);
    assert_eq!(unzip(&z).unwrap()[0].1, b"readme");

    let rs = read_zip(&z).unwrap();
    assert_eq!(rs.len(), 4);
    assert_eq!(rs[0].attrs, vec![("name".to_string(), "Lac Léman".to_string()), ("scalerank".to_string(), "2".to_string())]);
    // An empty value is no attribute; NUL bytes pad like spaces.
    assert_eq!(rs[1].attrs, vec![("name".to_string(), "River".to_string())]);
    let Geom::Area(ps) = &rs[0].geom[0] else { panic!("{:?}", rs[0].geom) };
    assert_eq!(ps.len(), 2);
    assert_eq!(ps[0].1.len(), 1, "the hole is in the polygon around it");
    assert!(ps[1].1.is_empty());
    assert!(cosmotiler::geom::signed_area(&ps[0].0) > 0.0, "exteriors counter-clockwise");
    assert!(cosmotiler::geom::signed_area(&ps[0].1[0]) < 0.0, "holes clockwise");
    assert_eq!(rs[1].geom.len(), 2, "a line of two parts is two lines");
    assert!(matches!(rs[2].geom[..], [Geom::Point([5.0, 6.0])]));
    assert!(rs[3].geom.is_empty());
}

/// A square around (x, y) of half-width d, counter-clockwise.
fn square(x: f64, y: f64, d: f64) -> cosmotiler::geom::Polygon {
    (vec![[x - d, y - d], [x + d, y - d], [x + d, y + d], [x - d, y + d], [x - d, y - d]], vec![])
}

#[test]
fn openmaptiles_draws_and_joins_natural_earth_as_planetiler_does() {
    use cosmotiler::openmaptiles::{OpenMapTiles, layer};
    use cosmotiler::props::Val;
    use cosmotiler::schema::{Schema, Shape};
    let s = OpenMapTiles::new();
    let area = |x, y, d| vec![Geom::Area(vec![square(x, y, d)])];

    // Drawn: the 50m ocean from zoom 2 to 4, urban areas of scale rank 2 from zoom 4.
    let ocean = s.natural_earth("ne_50m_ocean", &[("featurecla", "Ocean")], &area(0.0, 0.0, 10.0));
    assert_eq!((ocean[0].0.layer, ocean[0].0.min, ocean[0].0.max), (layer("water"), 2, 4));
    assert_eq!(s.natural_earth("ne_50m_urban_areas", &[("scalerank", "2")], &area(0.0, 0.0, 1.0))[0].0.min, 4);
    assert!(s.natural_earth("ne_50m_rivers_lake_centerlines", &[("featurecla", "Lake Centerline")], &[Geom::Line(vec![[0.0, 0.0], [1.0, 1.0]])]).is_empty());
    // Joined only: countries, states, places and seas draw nothing themselves. All is read before
    // the first object is asked for, when the index is fixed.
    assert!(s.natural_earth("ne_10m_admin_0_countries", &[("name", "Testland"), ("scalerank", "1"), ("labelrank", "4"), ("iso_a2", "US")], &area(10.0, 10.0, 5.0)).is_empty());
    s.natural_earth("ne_10m_admin_1_states_provinces", &[("name", "North"), ("scalerank", "2"), ("labelrank", "3"), ("datarank", "3")], &area(10.0, 12.0, 2.0));
    s.natural_earth("ne_10m_populated_places", &[("name", "Zurich"), ("scalerank", "3")], &[Geom::Point([10.0, 10.0])]);
    s.natural_earth("ne_10m_admin_0_countries", &[("name", "Britain"), ("scalerank", "1"), ("labelrank", "2"), ("iso_a2", "GB")], &area(-2.0, 53.0, 3.0));
    s.natural_earth("ne_10m_geography_marine_polys", &[("name", "Gulf  of Test"), ("scalerank", "4")], &area(30.0, 0.0, 2.0));

    let place = |t: &[(&str, &str)], at: [f64; 2]| s.node_at(t, at).into_iter().filter(|(c, _)| c.layer == layer("place")).map(|(c, _)| (c.props, c.min)).collect::<Vec<_>>();
    // A country gets the rank of Natural Earth's country it is in: ceil((1 + 4) / 2) = 3.
    let c = place(&[("place", "country"), ("name", "Testland"), ("ISO3166-1", "TL")], [10.0, 10.0]);
    assert_eq!((c[0].0.get("rank"), c[0].1), (Some(&Val::Int(3)), 2));
    // Outside every country: rank 6.
    assert_eq!(place(&[("place", "country"), ("name", "Nowhere"), ("ISO3166-1", "NW")], [100.0, 0.0])[0].0.get("rank"), Some(&Val::Int(6)));
    // A state only where Natural Earth has one: ceil((2 + 3 + 3) / 3) = 3, from zoom 2.
    let st = place(&[("place", "state"), ("name", "North")], [10.0, 12.0]);
    assert_eq!((st[0].0.get("rank"), st[0].1), (Some(&Val::Int(3)), 2));
    assert!(place(&[("place", "state"), ("name", "South")], [10.0, 7.0]).is_empty());
    // A city whose name without accents is Natural Earth's, within 50 km: scale rank 3 gives
    // rank 4, from zoom 3.
    let city = place(&[("place", "city"), ("name", "Zürich")], [10.1, 10.0]);
    assert_eq!((city[0].0.get("rank"), city[0].1), (Some(&Val::Int(4)), 3));
    // Too far, or a hamlet: no rank.
    assert!(place(&[("place", "city"), ("name", "Zürich")], [11.0, 10.0])[0].0.get("rank").is_none());
    assert!(place(&[("place", "hamlet"), ("name", "Zürich")], [10.0, 10.0])[0].0.get("rank").is_none());

    // A sea name matched by name, the start of a name, and nearby: zoom from the scale rank.
    let sea = |name: &str, at| s.node_at(&[("place", "sea"), ("name", name)], at).into_iter().find(|(c, _)| c.layer == layer("water_name")).unwrap().0.min;
    assert_eq!(sea("Gulf of Test", [30.0, 0.0]), 4);
    assert_eq!(sea("Gulf", [30.0, 0.0]), 4);
    assert_eq!(sea("Gulf of Test", [40.0, 0.0]), 8);

    // Peaks in the United States (here Testland, iso_a2 US) are in feet.
    let peak = |at| s.node_at(&[("natural", "peak"), ("ele", "100")], at).into_iter().find(|(c, _)| c.layer == layer("mountain_peak")).unwrap().0.props;
    assert_eq!(peak([10.0, 10.0]).get("customary_ft"), Some(&Val::Int(1)));
    assert!(peak([0.0, 50.0]).get("customary_ft").is_none());

    // In Great Britain a road's ref names its network: M25 on a motorway is gb-motorway.
    let s2 = s;
    let road = |r: &str, at| {
        let made = s2.way_in(&[("highway", "motorway"), ("ref", r)], Shape { at: Some(at), ..Shape::line() }, &[]);
        made.into_iter().find(|(c, _)| c.layer == layer("transportation")).unwrap().0.props
    };
    assert_eq!(road("M25", [-2.0, 53.0]).str("network"), Some("gb-motorway"));
    assert!(road("M25", [20.0, 53.0]).get("network").is_none());
}
