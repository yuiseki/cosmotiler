# Vector storage and HPXD properties

Run the seeded suite from the repository root. The ordinary test suite includes it.

```sh
cargo test --release --locked --test storage_laws --test geojson_passthrough
LAWS_SEED=42 PROPTEST_CASES=4096 cargo test --release --locked --test storage_laws
```

The defaults use seed 1 and different budgets per property to limit disk I/O.
`PROPTEST_CASES` overrides the count **per property**. Keep the seed, count and
minimized input from a failure. The tests do not write a regression file.

- Spill comparisons group by tile while preserving the order and multiplicity of its features. The same inputs run in memory, on disk and under a small byte budget.
- The expected orders come from stepping through the requested interval. The low-level tests deliberately supply earlier pieces. The CLI check reads actual PMTiles entries for a single point.
- Full spans are compared with explicitly drawn buffered squares. Overlapping spans, partially selected tiles, mixed point and square records and folded copies all have to reconstruct the same tiles.
- HPXD predictions are checked with integer bilinear weights, including missing neighbours. Both versions have to respect the height mask and tolerance, and reproduce the same bytes when encoding reconstructed heights with the same predictor. The separate `hpxd` tests compare against reference payloads.

## Repeating the focused mutation run

With cargo-mutants 25.3.1, use a disposable clean worktree for `--in-place`.
Do not run other builds there during mutation. The line selection below is tied to the
implementation in this revision. Check `cargo mutants --list` when the source moves.

```sh
CARGO_PROFILE_DEV_DEBUG=0 PROPTEST_CASES=64 cargo mutants --in-place \
  -f src/vector/spill.rs -f src/vector/tiler.rs -f src/raster/hpxd.rs \
  -F '(spill.rs:(179|182|202|214|222|294|379)|tiler.rs:(264|270|272|279)|hpxd.rs:(55|58|61|73|81|99|109|127|130|136|137)):[0-9]+:' \
  -C --test=storage_laws -t 30 -o target
```

Only the selected lines and the new integration test binary are scored.
Inspect `target/mutants.out/missed.txt` and distinguish changes in observable
behaviour from equivalent conditions. Use `--iterate` to skip previously caught
mutations when rerunning after adding tests.

The initial run on `01d9984` generated 85 mutations. After adding boundary
tests, rerunning the 11 survivors caught nine more. The three unbuildable
mutations tried to use a missing `Default` implementation.

| Selected code | Initially caught | Additional catches | Still live | Unbuildable |
| --- | ---: | ---: | ---: | ---: |
| Spill and order selection | 27 | 3 | 1 | 1 |
| Buffered squares and unfolding | 9 | 0 | 0 | 2 |
| HPXD | 35 | 6 | 1 | 0 |

The two remaining comparison changes are equivalent on the supported domain.

- For a step of one every difference is divisible by the step. Testing the
  modulus even at step one leaves exactly the same orders.
- In HPXD, gaps 1–4 give bilinear weights that are multiples of 1/1024.
  The sum of the weights at valid neighbours cannot equal 1e-9, so switching
  from a strict to an inclusive comparison at that threshold has no effect.
