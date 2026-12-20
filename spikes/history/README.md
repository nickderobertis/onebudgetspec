# Budget history spike

A throwaway harness that measured what the budget history library's numbers should be. It is
its own Cargo workspace, outside the repository's gate, and is not meant to land.

One command repeats every measurement, from the repository root:

```sh
cargo run --release --manifest-path spikes/history/Cargo.toml -- all
```

It needs `gh` signed in (read-only use, about 80 requests), `unzip`, `gzip`, `dd`, Linux and
1 GB of free disk. Each part also runs alone, in place of `all`, and writes `results/<part>.json`:

| Part | Measures | Takes |
| --- | --- | --- |
| `fetch [REPOSITORY]...` | listing and downloading saved results of three repositories: requests, bytes, seconds, reach, and a second read | 30 s, 18 to 38 requests a repository |
| `methods` | three ways to find a change, over generated histories and the ones `fetch` saved; the evidence level; a lower and higher value of each setting | 2 min |
| `scale` | file sizes at 100, 1,000 and 5,000 budgets; then 20 repositories, 10,000 budgets and 200 commits queried from fresh processes | 1 min |

`methods` and `scale` read what `fetch` left in `data/`, which is not committed. Generated
histories are seeded, so `methods` gives the same error rates every time over the same data.

- `src/analysis.rs`: the methods. `Method::Split` is the recommended one; `methods::ranked`
  adds the rule that a shift is a change only while its settled size passes.
- `src/real.rs`: the same over real history, with the commits each change is blamed on.
- `src/scale.rs`: the contract's `history-pack`, the same content as arrays, and a derived
  per-budget cache file.

In `results/methods.json`, a pair under `unchanged_called_changed` is the share of unchanged
budgets called changed at any moment of 200 commits, then the share still called changed at
the end. Sizes and shifts are in multiples of the budget's own noise.
