These are explicitly synthetic scalar artifacts, not downloaded production budget values.
The history spike found zero usable scalar archive bytes. Its sanitized observations guide
these cases: absent artifacts, cancelled/incomplete measurements, retries, and completed
usable results despite workflow failure. No host job timestamp becomes a measurement.

`budget-run.json` supplies one ordinary result. The comparison and installed-consumer
journeys expand it to 100 catalog budgets across 20 unique base commits. Run ids, URLs,
scalar values, CPU counts and timestamps in these fixtures are synthetic. Repository/ref
mismatches, missing rows and attempts are changed explicitly by each journey.

`measured-values.json` lists links and `measured_at` texts, each marked as the binary
accepts or refuses it. `tests/measured.rs` holds `Link::new`, the `Link` schema and
`read_figures` to it, and each SDK's reporter tests hold their checks to it.

`layout-3-cache` is every value 0.3.5's `history::held` left in a cache, each under its key
as a path, over the generated history `tests/sources.rs`'s layout-before test builds, kept
byte for byte: its derived file is of layout 3, the layout before this one, and the tests
that read it hold what this release reads as that layout to what that release wrote.
