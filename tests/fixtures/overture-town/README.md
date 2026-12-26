# An invented town in the form of Overture Maps

Made by hand, no real data: the columns the `protomaps` schema reads, with a row for each of its
rules. `../overture-town.parquet` is the same in one file. To make them again, with
[DuckDB](https://duckdb.org) and its `spatial` extension, in this folder: `duckdb < make.sql`.
