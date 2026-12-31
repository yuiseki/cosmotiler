//! Counts what a GeoPackage holds, as the reader sees it: `gpkg_stats FILE.gpkg [TABLE ...]`.
use cosmotiler::geom::Geom;
use cosmotiler::gpkg::{Db, records};

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let file = std::fs::File::open(&args[1])?;
    let map = unsafe { memmap2::Mmap::map(&file)? };
    let db = Db::new(&map)?;
    let mut tables = db.feature_tables()?;
    tables.sort();
    for (t, _) in tables {
        if args.len() > 2 && !args[2..].contains(&t) {
            continue;
        }
        let rs = records(&db, &t)?;
        let (mut pts, mut lines, mut areas, mut polys, mut verts) = (0, 0, 0, 0, 0usize);
        for r in &rs {
            for g in &r.geom {
                match g {
                    Geom::Point(_) => {
                        pts += 1;
                        verts += 1
                    }
                    Geom::Line(l) => {
                        lines += 1;
                        verts += l.len()
                    }
                    Geom::Lines(ls) => {
                        lines += ls.len();
                        verts += ls.iter().map(Vec::len).sum::<usize>()
                    }
                    Geom::Area(ps) => {
                        areas += 1;
                        polys += ps.len();
                        verts += ps.iter().map(|(o, h)| o.len() + h.iter().map(|r| r.len()).sum::<usize>()).sum::<usize>()
                    }
                }
            }
        }
        let keys: Vec<&str> = rs.first().map(|r| r.attrs.iter().map(|(k, _)| k.as_str()).collect()).unwrap_or_default();
        println!("{t}\trecords {}\tpoints {pts}\tlines {lines}\tareas {areas} ({polys} polygons)\tvertices {verts}\tkeys {}", rs.len(), keys.join(","));
    }
    Ok(())
}
