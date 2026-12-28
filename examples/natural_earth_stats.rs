//! Read Natural Earth zip files and print each one's records, geometries and attribute names:
//!
//! cargo run --release --example natural_earth_stats -- dir/ne_10m_lakes.zip [...]

use anyhow::Result;
use cosmotiler::geom::Geom;

fn main() -> Result<()> {
    for path in std::env::args().skip(1) {
        let rs = cosmotiler::natural_earth::read_zip(&std::fs::read(&path)?)?;
        let (mut pts, mut lines, mut areas, mut empty) = (0, 0, 0, 0);
        for r in &rs {
            if r.geom.is_empty() {
                empty += 1;
            }
            for g in &r.geom {
                match g {
                    Geom::Point(_) => pts += 1,
                    Geom::Line(_) => lines += 1,
                    Geom::Lines(ls) => lines += ls.len(),
                    Geom::Area(_) => areas += 1,
                }
            }
        }
        let keys: Vec<&str> = rs.first().map(|r| r.attrs.iter().map(|(k, _)| k.as_str()).take(8).collect()).unwrap_or_default();
        println!("{path}: {} records, {pts} points, {lines} lines, {areas} areas, {empty} empty; {keys:?}", rs.len());
    }
    Ok(())
}
