# lightwalletd Protocol Provenance

The vendored `compact_formats.proto` and `service.proto` files in this
directory are pinned to the upstream content below, with trailing whitespace
normalized for the repository hygiene gate:

- Repository: `https://github.com/zcash/lightwallet-protocol`
- Commit: `2535f5016a56742b3b3ac6e256ae6266bcb74f84` (tag `v0.7.0-pq.0`)
- Source paths:
  - `walletrpc/compact_formats.proto`
  - `walletrpc/service.proto`
- Verified on: 2026-12-07

Local deviations:

- `compact_formats.proto`: `CompactOrchardAction` has one ztreamer field,
  `ephemeralKeyShifted = 5`. Only builds with the `epk-shift` feature fill it, and other
  builds leave it empty, so their encoded bytes match upstream.
- `service.proto`: matches upstream `v0.7.0-pq.0` verbatim (including
  `LightdInfo.pqTransparentSupport = 19`, `PqOutputData`, and `GetAddressUtxosReply.pq = 7`,
  which were upstreamed in `v0.7.0-pq.0`).

The diffs below report the `compact_formats.proto` local addition. Remove it from the diff
output before you compare the remainder with upstream.

Use the adjacent `COMMIT` file as the machine-readable source of this pin when
deciding whether a future upstream protocol change is an intentional Zinder
compatibility update or unreviewed drift.

Verification:

```bash
diff -u \
  <(perl -pe 's/[ \t]+$//' crates/protocol/proto/lightwalletd/compact_formats.proto) \
  <(curl -fsSL https://raw.githubusercontent.com/zcash/lightwallet-protocol/2535f5016a56742b3b3ac6e256ae6266bcb74f84/walletrpc/compact_formats.proto | perl -pe 's/[ \t]+$//')

diff -u \
  <(perl -pe 's/[ \t]+$//' crates/protocol/proto/lightwalletd/service.proto) \
  <(curl -fsSL https://raw.githubusercontent.com/zcash/lightwallet-protocol/2535f5016a56742b3b3ac6e256ae6266bcb74f84/walletrpc/service.proto | perl -pe 's/[ \t]+$//')
```
