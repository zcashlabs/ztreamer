---
tags: [zcash, ztreamer, lightwalletd, zingod, zinder, benchmark]
created: 2026-12-04
---

# ztreamer v0.3.0 against lightwalletd, zingod and zinder

**ztreamer v0.3.0** (embedded Zakura 1.9.0), **lightwalletd v0.6.3**, **zingod v1.2.0** (from Zakura, and from its snapshot), **zinder v0.33.1** (`light-wallet` preset)

| Headline | Result | Detail |
| --- | --- | --- |
| Empty index to serving | **2.9 min** | ztreamer direct · trees ready at 5.0 min · lightwalletd 83.9 min · zingod direct 10.7 min · zinder 18.8 min |
| Restart to serving | **54.1 s** | ztreamer direct (embedded zakura) · lightwalletd 0.1 s · zingod direct 2.2 s · zinder 5.3 s |
| Wallet download | **22.1 s** | ztreamer direct · lightwalletd 63.0 s · zingod direct 22.2 s · zinder 22.5 s |
| 10,000-block range, p50 | **4.37 ms** | ztreamer direct · lightwalletd 102 ms · zingod direct 7.78 ms · zinder 4.45 ms |
| GetTreeState, p50 | **54 µs** | ztreamer direct · lightwalletd 212 ms · zingod direct 161 µs · zinder 186 µs |
| Disk footprint | **17.74 GiB** | ztreamer index · lightwalletd 29.07 GiB · zingod 66.64 GiB · zinder 30.05 GiB |

## Summary

From an empty index on the same Zakura 1.9.0 archive (height 3,632,437), ztreamer v0.3.0 serves the whole chain after 2.9 minutes (176.4 s) with embedded Zakura, and its note commitment trees reach the tip at 5.0 minutes (298.3 s). lightwalletd v0.6.3 needs 1.40 hours (5,036.7 s) from the same node. zingod v1.2.0 needs 10.7 minutes (639.7 s) directly, or 66.5 minutes (3,990.0 s) from its 44.9 GB snapshot at 11.4 MB/s on this network. zinder v0.33.1 (`light-wallet` preset) needs 18.8 minutes (1,125.7 s), including every-block tree-state densification during construction. Once synced, single-wallet compact-block download (3,212,238 blocks from Sapling to 3,631,437) takes 22.1 s on ztreamer, 63.0 s on lightwalletd, 22.2 s on zingod direct, and 22.5 s on zinder. ztreamer v0.3.0 has the lowest sequential block-range latency (4.37 ms for 10,000 blocks, 41 µs for 10 blocks), the lowest tail latency under high concurrency (3.09 s p99 at 64 clients, 4.93 s at 256 clients), the highest GetSubtreeRoots throughput (147,942 req/s at 64 workers, 23 µs sequential p50 — a 17× orchard speedup over v0.2.0), the highest cbb throughput (6,966 req/s at 200 wallets, zero errors), and the smallest disk footprint (17.74 GiB). zinder v0.33.1 reaches the highest concurrent 10,000-block throughput (1.31 M blocks/s at 64 clients, 1.24 M at 256 clients), uses the least memory among the full-index servers (2.12 GiB sync peak RSS with Zakura, 0.55 GiB under 64-client load), and serves 200 wallets in cbb with zero errors and the lowest p99 (44.4 ms). zingod v1.2.0 delivers the highest GetTreeState throughput under load (112,843–114,782 req/s at 64 workers) and the fastest wallet sessions in zcash-walletsync-bench (0.084 s transparent, 0.24 s 10k librustzcash, 1.30 s 50k vizor), while taking the most disk (66.64 GiB) and refusing connections above its default 128-per-IP limit on loopback. lightwalletd v0.6.3 restarts in 0.1 s with a small heap (0.50 GiB under load), but forwards GetTreeState to Zakura (211.5 ms p50, 36 req/s) and drops requests under high concurrency.

| Server | Empty index to serving | Trees ready | Wallet download | 10,000-block range p50 | 10-block range p50 | GetTreeState p50 | M blocks/s at 64 clients | Sync CPU s | Sync peak RSS | Disk | Restart to serving |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| ztreamer direct | 2.9 min | 5.0 min | 22.1 s | 4.37 ms | 41 µs | 54 µs | 0.97 | 3,102 | 9.12 GiB | 17.74 GiB | 54.1 s |
| lightwalletd | 83.9 min | – | 63.0 s | 102 ms | 251 µs | 212 ms | 0.24 | 10,507 | 0.93 GiB | 29.07 GiB | 0.1 s |
| zingod direct | 10.7 min | – | 22.2 s | 7.78 ms | 193 µs | 161 µs | 0.97 | 5,388 | 12.25 GiB | 66.64 GiB | 2.2 s |
| zingod snapshot | 66.5 min | – | 22.3 s | 7.64 ms | 186 µs | 48 µs | 0.97 | 176 | 2.04 GiB | 66.98 GiB | 1.2 s |
| zinder | 18.8 min | – | 22.5 s | 4.45 ms | 95 µs | 186 µs | 1.31 | 13,143 | 2.12 GiB | 30.05 GiB | 5.3 s |

> Sync CPU and peak RSS add the standalone zakurad for every server but ztreamer direct, which runs zakura in its own process, and sum the full process tree for zinder (supervisor + ingest + compat-lightwalletd). Trees ready is when the note commitment trees of ztreamer reach the tip; the other servers have no separate post-sync tree step — lightwalletd asks zakurad for each tree state; zingod builds its tree-state index during sync; zinder densifies every-block tree states during construction.

- **Sync from empty index**: ztreamer direct served at 176.4 s (20,591 blocks/s) with trees ready at 298.3 s. lightwalletd took 5,036.7 s (1.40 h). zingod direct took 639.7 s (10.7 min); zingod snapshot took 3,990.0 s (1.11 h: 44.9 GB downloaded and unpacked in 1h06m at ~11.4 MB/s, then the 87,775-block tail from 3,544,662 in 5 s). zinder took 1,125.7 s (18.8 min), including every-block tree-state densification.
- **Sync resource cost (server + node)**: ztreamer direct used 3,102 CPU s and 9.12 GiB peak RSS (embedded Zakura); lightwalletd and Zakura used 10,507 CPU s (2,330 for lightwalletd) and 0.93 GiB peak RSS; zingod direct and Zakura used 5,388 CPU s (4,472 for zingod) and 12.25 GiB peak RSS (zingod snapshot used 176 CPU s and 2.04 GiB peak RSS); zinder (supervisor + ingest + compat) and Zakura used 13,143 CPU s (12,145 for zinder) and 2.12 GiB peak RSS (0.96 GiB for zinder).
- **GetSubtreeRoots (v0.3.0 highlight)**: with the incremental subtree-roots cache in v0.3.0, sequential p50 dropped from 77 µs (Sapling) / 400 µs (Orchard) in v0.2.0 to **23 µs** for both pools, and 64-worker ghz throughput jumped 4.2× from 35,316 to **147,942 req/s** (vs 9,934 req/s on lightwalletd, 140,973 req/s on zingod direct, 110,676 req/s on zinder).
- **Wallet download** (3,212,238 compact blocks, Sapling to 3,631,437): 22.12 s on ztreamer direct, 62.97 s on lightwalletd, 22.17 s on zingod direct (22.33 s snapshot), 22.52 s on zinder.
- **Ranges**: median 10,000-block GetBlockRange takes 4.37 ms on ztreamer direct, 102.48 ms on lightwalletd, 7.78 ms on zingod direct, 4.45 ms on zinder. Median 10-block range takes 41 µs on ztreamer direct, 251 µs on lightwalletd, 193 µs on zingod direct, 95 µs on zinder.
- **GetTreeState**: sequential p50 takes 54 µs on ztreamer direct, 211.5 ms on lightwalletd (forwarded to Zakura), 161 µs on zingod direct (48 µs snapshot), 186 µs on zinder. At 64 ghz workers: 104,195 req/s on ztreamer, 36 req/s on lightwalletd, 112,843 req/s on zingod direct (114,782 snapshot), 20,389 req/s on zinder.
- **Concurrent GetBlockRange (10,000 blocks/request)**: at 64 clients, ztreamer direct serves 0.97 M blocks/s (3.09 s p99) and scales to 1.00 M blocks/s at 256 clients (4.93 s p99, 0 errors); lightwalletd serves 0.24 M at 64 clients (20.16 s p99) and 0.25 M at 256 clients (35.30 s p99); zingod direct serves 0.97 M at 64 clients (10.51 s p99) and refuses connections at 128 and 256 clients (default `max_connections_per_ip = 128`); zinder serves **1.31 M blocks/s** at 64 clients (6.71 s p99) and **1.24 M blocks/s** at 256 clients (12.38 s p99, 0 errors).
- **Wallet sessions** (zcash-walletsync-bench, median): first sync of 10,000 blocks (vizor) took 0.296 s on ztreamer, 0.713 s on lightwalletd, 0.291 s on zingod, 0.303 s on zinder. First sync of 50,000 blocks (vizor): 1.373 s on ztreamer, 1.871 s on lightwalletd, 1.302 s on zingod, 1.329 s on zinder. Transparent session: 0.316 s on ztreamer, 1.526 s on lightwalletd, 0.084 s on zingod, 0.164 s on zinder.
- **Wallets at once** (cbb, warm pass, 200 wallets, with GetTreeState): ztreamer **6,966 req/s** (76.5 ms p99, 0 errors); lightwalletd 195 req/s (1,252/12,000 errors); zingod 4,174 req/s (4,320/12,000 refused); zinder 6,535 req/s (**44.4 ms p99**, 0 errors). BlockRange only at 200 wallets: 6,556 req/s on ztreamer (0 errors), 1,147 req/s on lightwalletd (145 errors), 3,417 req/s on zingod (3,600 refused), 5,496 req/s on zinder (0 errors).
- **Disk, memory under load, and restart**: index sizes are **17.74 GiB** for ztreamer, 29.07 GiB for lightwalletd, 66.64 GiB for zingod direct (66.98 GiB snapshot), 30.05 GiB for zinder. Peak RSS under 64-client load (server anon + file): ztreamer 0.64 + 17.38 GiB; lightwalletd 0.49 + 0.02 GiB (+ 0.47 GiB Zakura); zingod 0.98 + 23.31 GiB (+ 0.18 GiB Zakura); zinder 0.44 + 0.10 GiB (+ 0.18 GiB Zakura). Restart to serving: 54.1 s on ztreamer direct (includes opening embedded Zakura), 0.1 s on lightwalletd, 2.2 s on zingod direct (1.2 s snapshot), 5.3 s on zinder.

## Setup

|  | Value |
| --- | --- |
| CPU | AMD Ryzen 9 9950X3D · 16 cores / 32 threads · 128 MiB L3 |
| Memory | 60.4 GiB RAM · 32.1 GiB swap |
| Disk | WD_BLACK SN850X 2 TB NVMe · ext4 · index, cache and Zakura state on the same disk |
| OS | Manjaro Linux · Linux 6.12.112-1-MANJARO · x86_64 |
| CPU governor | powersave |
| ztreamer | ztreamerd 0.3.0 · commit `16d6b8b1a7` · `maxperf` profile |
| zakura | zakurad 1.9.0+g78aecf4bb194 (standalone node), matching the embedded zakura 1.9.0 in ztreamerd 0.3.0 |
| lightwalletd | v0.6.3 · commit `becbf99592` · Go build, default flags |
| zingod | zingod 1.2.0 · commit `d79f4a31e1` · release build, `generate-config` defaults |
| zinder | zinder 0.33.1 · official release archive (x86_64-v3), `serve --preset light-wallet` defaults |
| Wallet benchmarks | <a href="https://github.com/zcashlabs/zcash-walletsync-bench">zcash-walletsync-bench</a> commit `c2970fe074` (standard `suite`, default profiles and repetitions, soak off) · cbb commit `6dffa2e9ad` (50, 100, 150 and 200 wallets, cold and warm pass) |
| Chain | Frozen Zakura 1.9.0 Mainnet archive state in format 32 at height 3,632,437 (debug_force_finished_sync = true, offline P2P so every server indexes and serves the exact same chain tip) |
| Serving interval | 419,200 to 3,631,437, fixed for every server |
| Clients | native Rust/Tonic serving suite of this repository · ghz · zcash-walletsync-bench · cbb · loopback, plaintext HTTP/2 |

Each server ran alone on the host, in this order: ztreamer direct, lightwalletd, zingod direct, zingod snapshot, zinder. Every run started from an empty index or data directory on the same Zakura 1.9.0 archive state. All servers served the exact same fixed interval with the same seeded request sequences.

- **ztreamer direct**: `ztreamerd v0.3.0 --zakura-config ... --max-tip-age 0`, empty index. Embedded Zakura 1.9.0 runs in-process on the frozen archive state; after block sync, ztreamer builds its note commitment trees.
- **lightwalletd**: v0.6.3 against standalone Zakura 1.9.0 over JSON-RPC, with `--no-tls-very-insecure` and default limits. Builds its compact-block cache from genesis.
- **zingod direct**: v1.2.0 with `generate-config` defaults and standalone Zakura 1.9.0 as its one trusted validator (`legacy_rpc`), empty data directory. Builds all six indexes from the node.
- **zingod snapshot**: as zingod direct, with `[snapshot] manifest = "https://snapshots.zingolabs.dev/zingod-snapshot-1.0.0/manifest.json"` (height 3,544,662). Installs the snapshot, then syncs the 87,775-block tail to 3,632,437 from Zakura.
- **zinder**: v0.33.1 official release binary (`zinder serve --preset light-wallet`) against standalone Zakura 1.9.0 (JSON-RPC + indexer gRPC), empty data directory, all serving and RocksDB defaults intact (with `compat.stale_tip_limit_ms = 0` so `/readyz` accepts the frozen archive tip). Builds canonical RocksDB store with every-block tree-state densification.

> One run per server, sequential on the same host (server and client share the machine over loopback; 1-minute load averages before runs ranged from 0.08 to 14.81 due to back-to-back execution and disk cleanup). Because outbound P2P ports (TCP 8233 and UDP 8234) were unreachable in this environment, every run used the same frozen Zakura 1.9.0 Mainnet archive state at height 3,632,437 (`debug_force_finished_sync = true`, offline P2P), so all servers indexed and served the exact same tip and fixed interval (419,200–3,631,437; 3,212,238 blocks) with zero tip drift. `ztreamer-snapshot` was omitted because the live published snapshot at `https://snapshot.ztreamer.sh/mainnet` (`sealed_through = 3,638,999`) is 6,562 blocks ahead of the frozen 3,632,437 archive and ztreamer's trustless importer requires the local node to attest every imported epoch. Each server's index directory was removed after its final run (`wallet` or `restart`) once `index-size.txt` was recorded, keeping ~400 GiB free on the system NVMe throughout. On the frozen offline archive (tip age ~2 days), `ztreamer`'s embedded Zakura mempool is inactive (so `GetMempoolTx` fails warmup) and `zingod v1.2.0` benches its validator for live-tip RPC forwarding (so `GetMempoolTx`, `GetTransaction`, and `GetTaddressTxids/Transactions` for the quiet address fail warmup, while indexed RPCs and `zcash-walletsync-bench` transparent/enhance steps continue to serve normally). Also, `zingod` kept `/status` `state="syncing"` due to tip age even after `chain.served` reached 3,632,437 and all six indexes finalized; the harness detected sync completion on `chain.served >= tip` with all indexes finalized. For `zinder`, `sample.py` aggregates the entire process tree rooted at the `zinder serve` supervisor (supervisor + `ingest` + `compat-lightwalletd` subprocesses) so total CPU, RSS, and I/O are reported honestly.

## Sync speed

Time from the start of the server process until its index reaches the node tip and its gRPC listener serves requests. For zingod, synced means `/status` reports the served tip within one block of the node. For zinder, synced means `/readyz` reports `status="ready"` within 10 blocks of the node.

![Sync speed](images/sync-speed.png)

| Server | Time to tip | Tip | Blocks / s | CPU s | Mean cores | Peak RSS | Disk read | Disk written |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| ztreamer direct | 2.9 min | 3,632,437 | 20,591 | 3,102 | 17.6 | 9.12 GiB | 524.57 GiB | 27.64 GiB |
| lightwalletd | 83.9 min | 3,632,437 | 721 | 10,507 | 2.1 | 0.93 GiB | 257.64 GiB | 29.07 GiB |
| zingod direct | 10.7 min | 3,631,437 | 5,677 | 5,388 | 8.4 | 12.25 GiB | 296.46 GiB | 141.04 GiB |
| zingod snapshot | 66.5 min | 3,631,437 | 910 | 176 | 0.0 | 2.04 GiB | 43.14 GiB | 109.36 GiB |
| zinder | 18.8 min | 3,632,437 | 3,227 | 13,143 | 11.7 | 2.12 GiB | 285.89 GiB | 67.75 GiB |

ztreamer direct is the only server that reads the Zakura state in process: it read 524.6 GiB from disk and reached serving at height 3,632,437 in 176.4 s (20,591 blocks/s), then finished building its note commitment trees at 298.3 s total. All other servers read blocks over JSON-RPC from the standalone Zakura 1.9.0 node: lightwalletd took 5,036.7 s (721 blocks/s), zingod direct took 639.7 s (5,677 blocks/s), and zinder took 1,125.7 s (3,227 blocks/s, including every-block tree-state densification during construction). zingod from its snapshot took 3,990.0 s (1.11 h), bound almost entirely by the 44.9 GB download at ~11.4 MB/s on this network (1h06m to download and unpack, then 5 s to sync the 87,775-block tail from Zakura).

![Sync rate by height](images/sync-rate.png)

| Server | Milestone | After | Height |
| --- | --- | --- | --- |
| ztreamer direct | historical pass complete | 2.9 min | 3,632,437 |
| ztreamer direct | gRPC listener open | 2.9 min | – |
| ztreamer direct | note commitment trees at the tip | 5.0 min | – |

## Snapshot against direct

zingod snapshot downloads and unpacks all six indexes up to height 3,544,662 from `https://snapshots.zingolabs.dev/zingod-snapshot-1.0.0/manifest.json` and then syncs the remaining 87,775-block tail from standalone Zakura. On this host and network (where the snapshot downloaded at ~11.4 MB/s), direct sync from the local Zakura archive was 6.2× faster (10.7 min vs 66.5 min), though the snapshot used 31× less CPU (176 s vs 5,388 s) and 6× less peak RSS (2.04 GiB vs 12.25 GiB). Once synced, direct and snapshot serve at the same speed. (`ztreamer-snapshot` was omitted in this offline-archive run because the live mainnet snapshot at `sealed_through = 3,638,999` is ahead of the frozen 3,632,437 Zakura state.)

| Server | Time to tip | First indexed height | CPU s (with node) | Server CPU s | Server peak RSS | Disk read | Disk written | Disk | Restart | 10,000-block p50 | Wallet download |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| zingod direct | 10.7 min | 12,056 | 5,388 | 4,472 | 11.59 GiB | 296.46 GiB | 141.04 GiB | 66.64 GiB | 2.2 s | 7.78 ms | 22.2 s |
| zingod snapshot | 66.5 min | 3,544,662 | 176 | 168 | 1.67 GiB | 43.14 GiB | 109.36 GiB | 66.98 GiB | 1.2 s | 7.64 ms | 22.3 s |

## Resource use

A sampler read `/proc` once a second for each process tree: CPU time, resident memory and disk bytes. For every server but ztreamer direct the totals include the standalone zakurad, which they need; in the direct run the node is inside ztreamerd.

![Resources while syncing](images/sync-resources.png)

![Index growth](images/index-growth.png)

![Disk footprint](images/disk-footprint.png)

![Resources while serving](images/serving-resources.png)

| Server | Workload | Duration | CPU s | Mean cores | Peak RSS |
| --- | --- | --- | --- | --- | --- |
| ztreamer direct | idle | 60.0 s | 0.1 | 0.00 | 19.67 GiB |
| ztreamer direct | ranges | 2.4 min | 30.7 | 0.22 | 19.67 GiB |
| ztreamer direct | concurrency 10k | 2.9 min | 667.4 | 3.88 | 19.69 GiB |
| ztreamer direct | concurrency 100 | 2.0 min | 623.1 | 5.12 | 19.69 GiB |
| ztreamer direct | wallet download | 22.2 s | 4.1 | 0.19 | 19.69 GiB |
| ztreamer direct | ghz | 11.6 min | 2,326.6 | 3.35 | 19.71 GiB |
| lightwalletd | idle | 60.0 s | 0.0 | 0.00 | 0.92 GiB |
| lightwalletd | ranges | 6.6 min | 510.6 | 1.28 | 0.93 GiB |
| lightwalletd | concurrency 10k | 4.4 min | 2,196.6 | 8.26 | 1.32 GiB |
| lightwalletd | concurrency 100 | 2.0 min | 1,480.4 | 12.18 | 1.37 GiB |
| lightwalletd | wallet download | 63.2 s | 83.3 | 1.32 | 0.95 GiB |
| lightwalletd | ghz | 11.4 min | 7,657.6 | 11.19 | 1.95 GiB |
| zingod direct | idle | 60.0 s | 0.5 | 0.01 | 5.61 GiB |
| zingod direct | ranges | 2.5 min | 50.3 | 0.34 | 25.58 GiB |
| zingod direct | concurrency 10k | 112.8 s | 472.5 | 4.19 | 25.76 GiB |
| zingod direct | concurrency 100 | 81.5 s | 371.6 | 4.56 | 25.62 GiB |
| zingod direct | wallet download | 23.2 s | 6.4 | 0.28 | 25.49 GiB |
| zingod direct | ghz | 11.7 min | 2,421.1 | 3.46 | 25.48 GiB |
| zingod snapshot | idle | 60.0 s | 1.1 | 0.02 | 2.06 GiB |
| zingod snapshot | ranges | 2.5 min | 51.3 | 0.34 | 24.72 GiB |
| zingod snapshot | concurrency 10k | 112.8 s | 467.6 | 4.14 | 25.14 GiB |
| zingod snapshot | concurrency 100 | 81.5 s | 375.4 | 4.61 | 24.94 GiB |
| zingod snapshot | wallet download | 23.2 s | 7.0 | 0.30 | 24.87 GiB |
| zingod snapshot | ghz | 11.7 min | 2,451.0 | 3.51 | 25.28 GiB |
| zinder | idle | 60.0 s | 1.5 | 0.03 | 1.10 GiB |
| zinder | ranges | 2.4 min | 94.1 | 0.66 | 1.19 GiB |
| zinder | concurrency 10k | 2.9 min | 948.6 | 5.39 | 1.32 GiB |
| zinder | concurrency 100 | 2.0 min | 809.5 | 6.65 | 1.34 GiB |
| zinder | wallet download | 23.2 s | 14.1 | 0.61 | 1.32 GiB |
| zinder | ghz | 11.6 min | 2,997.4 | 4.32 | 1.60 GiB |

**Serving efficiency**: compact blocks served per CPU second of the server and its node, in the workloads that serve blocks.

| Workload | ztreamer direct blocks / CPU s | lightwalletd blocks / CPU s | zingod direct blocks / CPU s | zingod snapshot blocks / CPU s | zinder blocks / CPU s |
| --- | --- | --- | --- | --- | --- |
| ranges | 686,504 | 41,344 | 419,348 | 411,661 | 224,360 |
| concurrency 10k | 147,771 | 14,755 | 117,724 | 118,456 | 130,303 |
| concurrency 100 | 152,782 | 16,904 | 144,100 | 141,893 | 120,688 |
| wallet download | 775,903 | 38,558 | 504,276 | 455,637 | 227,335 |

ztreamer serves compact blocks and tree states from memory-mapped LMDB files, and zingod similarly maps its indexes, so their RSS under load is mostly reclaimable file-backed page cache (17.38 GiB for ztreamer, 23.31 GiB for zingod). zinder runs RocksDB with an explicit 512 MiB block-cache budget and stays remarkably lean: 2.12 GiB total peak RSS during sync (0.96 GiB for Zinder's three processes + 1.16 GiB for Zakura) and just 0.55 GiB under 64-client load (+ 0.18 GiB Zakura). lightwalletd also keeps a small heap (0.50 GiB under load), but spends roughly 10× more CPU per block served than ztreamer in the 10,000-block concurrency suite (14.8k vs 147.8k blocks/CPU-s). On single-stream workloads, ztreamer achieves the highest CPU efficiency (776k blocks/CPU-s on wallet download, 687k on ranges, vs 504k / 419k on zingod, 227k / 224k on zinder, 39k / 41k on lightwalletd).

![Restart and memory](images/restart-memory.png)

| Server | Process | When | Anonymous | File-backed | RSS |
| --- | --- | --- | --- | --- | --- |
| ztreamer direct | server | idle | 0.52 GiB | 0.67 GiB | 1.20 GiB |
| ztreamer direct | server | load | 0.64 GiB | 17.38 GiB | 18.02 GiB |
| lightwalletd | server | idle | 0.10 GiB | 0.02 GiB | 0.12 GiB |
| lightwalletd | server | load | 0.49 GiB | 0.02 GiB | 0.50 GiB |
| lightwalletd | zakurad node | idle | 0.44 GiB | 0.04 GiB | 0.47 GiB |
| lightwalletd | zakurad node | load | 0.44 GiB | 0.04 GiB | 0.47 GiB |
| zingod direct | server | idle | 0.52 GiB | 0.43 GiB | 0.95 GiB |
| zingod direct | server | load | 0.98 GiB | 23.31 GiB | 24.29 GiB |
| zingod direct | zakurad node | idle | 0.14 GiB | 0.04 GiB | 0.17 GiB |
| zingod direct | zakurad node | load | 0.14 GiB | 0.04 GiB | 0.18 GiB |
| zingod snapshot | server | idle | 0.52 GiB | 0.45 GiB | 0.97 GiB |
| zingod snapshot | server | load | 0.99 GiB | 23.31 GiB | 24.30 GiB |
| zingod snapshot | zakurad node | idle | 0.14 GiB | 0.03 GiB | 0.18 GiB |
| zingod snapshot | zakurad node | load | 0.15 GiB | 0.03 GiB | 0.18 GiB |
| zinder | server | idle | 0.22 GiB | 0.10 GiB | 0.32 GiB |
| zinder | server | load | 0.44 GiB | 0.10 GiB | 0.55 GiB |
| zinder | zakurad node | idle | 0.14 GiB | 0.03 GiB | 0.17 GiB |
| zinder | zakurad node | load | 0.14 GiB | 0.03 GiB | 0.18 GiB |

| Server | Restart to serving | Wallet download after restart | M blocks / s at 64 clients after restart |
| --- | --- | --- | --- |
| ztreamer direct | 54.1 s | 22.1 s | 1.01 |
| lightwalletd | 0.1 s | 63.8 s | 0.24 |
| zingod direct | 2.2 s | 22.3 s | 0.97 |
| zingod snapshot | 1.2 s | 22.4 s | 0.97 |
| zinder | 5.3 s | 22.6 s | 1.30 |

Restart times measure from process launch on the completed index until serving the tip. ztreamer direct takes 54.1 s because it opens the embedded Zakura state inside the same process; standalone servers attach to the already-running Zakura node: lightwalletd restarts in 0.1 s, zingod in 1.2–2.2 s, and zinder in 5.3 s.

## Serving overview

![Serving overview](images/overview.png)

ztreamer v0.3.0 leads on single-stream range latency (4.37 ms for 10k blocks, 41 µs for 10 blocks), tail latency under high concurrency (3.09 s p99 at 64 clients, 4.93 s at 256 clients), and GetSubtreeRoots throughput (147,942 req/s at 64 workers). zinder v0.33.1 leads on peak concurrent 10,000-block throughput (1.31 M blocks/s at 64 clients and 1.24 M blocks/s at 256 clients with zero errors), while matching ztreamer closely on single-stream 10k range latency (4.45 ms) and wallet download (22.52 s). zingod v1.2.0 leads on GetTreeState throughput under load (112,843–114,782 req/s at 64 workers) and matches ztreamer on wallet download (22.17 s) and 64-client 10k throughput (0.97 M blocks/s), but refuses connections at 128 and 256 clients under its default per-IP limit. lightwalletd v0.6.3 is 3×–23× slower on block ranges and forwards GetTreeState to Zakura (211.5 ms p50).

## RPC latencies

500 sequential requests per case from one client, after one warmup. Completion time includes draining the stream and decoding. Address cases use a busy and a quiet transparent address over the whole interval; GetTransaction uses two fixed transactions.

![RPC latencies](images/rpc-latencies.png)

| Case | ztreamer direct p50 | lightwalletd p50 | zingod direct p50 | zingod snapshot p50 | zinder p50 |
| --- | --- | --- | --- | --- | --- |
| GetLightdInfo | 23 µs | 479 µs | 33 µs | 25 µs | 27 µs |
| GetLatestBlock | 29 µs | 272 µs | 32 µs | 24 µs | 27 µs |
| GetBlock | 36 µs | 87 µs | 315 µs | 284 µs | 665 µs |
| GetTreeState | 54 µs | 212 ms | 161 µs | 48 µs | 186 µs |
| GetLatestTreeState | 43 µs | 441 µs | 35 µs | 26 µs | 34 µs |
| GetSubtreeRoots/sapling | 23 µs | 279 µs | 27 µs | 35 µs | 40 µs |
| GetSubtreeRoots/orchard | 23 µs | 930 µs | 27 µs | 27 µs | 41 µs |
| GetMempoolTx | <em>warmup_failed</em> | 27 µs | <em>warmup_failed</em> | <em>warmup_failed</em> | 62 µs |
| GetTaddressTxids/busy | 63 µs | 127 µs | 174 µs | 175 µs | 96 µs |
| GetTaddressTransactions/busy | 62 µs | 122 µs | 162 µs | 181 µs | 101 µs |
| GetTaddressBalance/busy | 47 µs | 117 µs | 165 µs | 184 µs | 75 µs |
| GetAddressUtxos/busy | 52 µs | 125 µs | 34 µs | 34 µs | 73 µs |
| GetTaddressTxids/quiet | 106 µs | 388 µs | <em>warmup_failed</em> | <em>warmup_failed</em> | 162 µs |
| GetTaddressTransactions/quiet | 105 µs | 394 µs | <em>warmup_failed</em> | <em>warmup_failed</em> | 160 µs |
| GetTaddressBalance/quiet | 47 µs | 115 µs | 36 µs | 35 µs | 75 µs |
| GetAddressUtxos/quiet | 46 µs | 122 µs | 35 µs | 34 µs | 75 µs |
| GetTransaction/0 | 48 µs | 153 µs | <em>warmup_failed</em> | <em>warmup_failed</em> | 37 µs |
| GetTransaction/1 | 43 µs | 149 µs | <em>warmup_failed</em> | <em>warmup_failed</em> | 32 µs |

| Case | ztreamer direct p99 | lightwalletd p99 | zingod direct p99 | zingod snapshot p99 | zinder p99 |
| --- | --- | --- | --- | --- | --- |
| GetLightdInfo | 66 µs | 986 µs | 48 µs | 69 µs | 64 µs |
| GetLatestBlock | 65 µs | 473 µs | 91 µs | 46 µs | 64 µs |
| GetBlock | 241 µs | 727 µs | 1.51 ms | 884 µs | 2.86 ms |
| GetTreeState | 141 µs | 1.13 s | 2.97 ms | 106 µs | 1.34 ms |
| GetLatestTreeState | 75 µs | 807 µs | 86 µs | 50 µs | 67 µs |
| GetSubtreeRoots/sapling | 58 µs | 620 µs | 82 µs | 91 µs | 72 µs |
| GetSubtreeRoots/orchard | 28 µs | 1.60 ms | 59 µs | 84 µs | 78 µs |
| GetMempoolTx | – | 63 µs | – | – | 195 µs |
| GetTaddressTxids/busy | 193 µs | 311 µs | 288 µs | 336 µs | 281 µs |
| GetTaddressTransactions/busy | 125 µs | 235 µs | 233 µs | 252 µs | 228 µs |
| GetTaddressBalance/busy | 82 µs | 215 µs | 233 µs | 280 µs | 158 µs |
| GetAddressUtxos/busy | 114 µs | 266 µs | 78 µs | 63 µs | 218 µs |
| GetTaddressTxids/quiet | 173 µs | 652 µs | – | – | 368 µs |
| GetTaddressTransactions/quiet | 180 µs | 780 µs | – | – | 309 µs |
| GetTaddressBalance/quiet | 97 µs | 260 µs | 70 µs | 93 µs | 189 µs |
| GetAddressUtxos/quiet | 117 µs | 217 µs | 86 µs | 84 µs | 165 µs |
| GetTransaction/0 | 94 µs | 370 µs | – | – | 82 µs |
| GetTransaction/1 | 166 µs | 282 µs | – | – | 80 µs |

## Range sizes

GetBlockRange over 1,000 seeded random ranges per size (100 at 100,000 blocks), one client, sequential.

![Range sizes](images/ranges.png)

| Range | ztreamer direct p50 | lightwalletd p50 | zingod direct p50 | zingod snapshot p50 | zinder p50 |
| --- | --- | --- | --- | --- | --- |
| 10 blocks | 41 µs | 251 µs | 193 µs | 186 µs | 95 µs |
| 100 blocks | 105 µs | 1.12 ms | 553 µs | 542 µs | 176 µs |
| 1,000 blocks | 652 µs | 9.95 ms | 1.73 ms | 1.66 ms | 843 µs |
| 10,000 blocks | 4.37 ms | 102 ms | 7.78 ms | 7.64 ms | 4.45 ms |
| 100,000 blocks | 40.81 ms | 996 ms | 66.97 ms | 68.22 ms | 38.34 ms |

| Range | ztreamer direct p99 | lightwalletd p99 | zingod direct p99 | zingod snapshot p99 | zinder p99 |
| --- | --- | --- | --- | --- | --- |
| 10 blocks | 1.68 ms | 3.15 ms | 3.18 ms | 3.24 ms | 2.31 ms |
| 100 blocks | 14.31 ms | 22.41 ms | 19.55 ms | 19.20 ms | 15.44 ms |
| 1,000 blocks | 134 ms | 208 ms | 141 ms | 140 ms | 135 ms |
| 10,000 blocks | 1.21 s | 1.98 s | 1.23 s | 1.25 s | 1.21 s |
| 100,000 blocks | 9.90 s | 15.14 s | 9.91 s | 10.21 s | 9.90 s |

## Concurrent serving

Closed loop: each client keeps one GetBlockRange outstanding for 20 s per level, on its own connection. Two request sizes: 10,000 blocks (a wallet catching up) and 100 blocks (a wallet that is nearly synced). A level fails when any request fails; its throughput is then not counted.

![Concurrency](images/concurrency.png)

**10,000 blocks per request**: M blocks / s and p99 completion time

| Clients | ztreamer direct M blocks/s | ztreamer direct p99 | lightwalletd M blocks/s | lightwalletd p99 | zingod direct M blocks/s | zingod direct p99 | zingod snapshot M blocks/s | zingod snapshot p99 | zinder M blocks/s | zinder p99 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 0.090 | 1.26 s | 0.052 | 1.89 s | 0.088 | 1.33 s | 0.089 | 1.31 s | 0.088 | 1.30 s |
| 4 | 0.421 | 1.38 s | 0.127 | 2.47 s | 0.430 | 1.38 s | 0.435 | 1.33 s | 0.431 | 1.37 s |
| 16 | 1.000 | 2.67 s | 0.265 | 5.21 s | 1.084 | 2.35 s | 1.061 | 2.30 s | 1.081 | 2.36 s |
| 64 | 0.971 | 3.09 s | 0.240 | 20.16 s | 0.972 | 10.51 s | 0.970 | 10.50 s | 1.312 | 6.71 s |
| 128 | 0.983 | 3.65 s | 0.248 | 27.40 s | <em>warmup_failed</em> | – | <em>warmup_failed</em> | – | 1.262 | 11.46 s |
| 256 | 1.003 | 4.93 s | 0.253 | 35.30 s | <em>warmup_failed</em> | – | <em>warmup_failed</em> | – | 1.238 | 12.38 s |

**100 blocks per request**: M blocks / s and p99 completion time

| Clients | ztreamer direct M blocks/s | ztreamer direct p99 | lightwalletd M blocks/s | lightwalletd p99 | zingod direct M blocks/s | zingod direct p99 | zingod snapshot M blocks/s | zingod snapshot p99 | zinder M blocks/s | zinder p99 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 1 | 0.117 | 14.70 ms | 0.046 | 21.68 ms | 0.114 | 14.55 ms | 0.113 | 14.57 ms | 0.100 | 15.23 ms |
| 4 | 0.425 | 16.05 ms | 0.149 | 26.22 ms | 0.419 | 15.72 ms | 0.420 | 15.59 ms | 0.377 | 16.38 ms |
| 16 | 1.008 | 24.38 ms | 0.271 | 54.85 ms | 1.073 | 22.62 ms | 1.048 | 23.06 ms | 0.993 | 23.03 ms |
| 64 | 1.079 | 39.70 ms | 0.256 | 204 ms | 1.069 | 54.89 ms | 1.080 | 54.27 ms | 1.172 | 44.49 ms |
| 128 | 1.068 | 46.22 ms | <em>failed</em> (48 errors) | – | <em>warmup_failed</em> | – | <em>warmup_failed</em> | – | 1.127 | 124 ms |
| 256 | 1.056 | 58.97 ms | <em>failed</em> (307 errors) | – | <em>warmup_failed</em> | – | <em>warmup_failed</em> | – | 1.107 | 139 ms |

> ztreamer v0.3.0 and zinder v0.33.1 completed every concurrency level from 1 to 256 clients (both 10,000-block and 100-block requests) with zero errors. zingod's default `max_connections_per_ip` is 128, and every client connects from 127.0.0.1, so 128- and 256-client levels failed warmup; production deployments spread wallets across many client IPs. lightwalletd returned "too many requests being received at once; retry shortly" on the 100-block suite at 128 (48 errors) and 256 (307 errors) clients.

## Wallet download

One client downloads every compact block from Sapling activation to the end of the interval, 10,000 blocks per request. This is the network part of a new wallet's first sync; it excludes trial decryption, scanning and storage.

![Wallet download](images/wallet-download.png)

| Server | Time | Blocks | Protobuf bytes | Blocks / s |
| --- | --- | --- | --- | --- |
| ztreamer direct | 22.1 s | 3,212,238 | 16.71 GiB | 145,239 |
| lightwalletd | 63.0 s | 3,212,238 | 16.71 GiB | 51,015 |
| zingod direct | 22.2 s | 3,212,238 | 16.72 GiB | 144,913 |
| zingod snapshot | 22.3 s | 3,212,238 | 16.72 GiB | 143,878 |
| zinder | 22.5 s | 3,212,238 | 16.72 GiB | 142,642 |

## Throughput per RPC

ghz drives one RPC at a time with 1, 16, 64 and 256 concurrent workers, one connection each, for 15 s per level. Requests with heights cycle through 5,000 seeded random heights. The first request of each worker is not counted. Throughput counts successful requests only.

![Throughput per RPC](images/ghz-throughput.png)

![Latency per RPC](images/ghz-latency.png)

| RPC | Workers | ztreamer direct req/s | ztreamer direct p50 | ztreamer direct errors | lightwalletd req/s | lightwalletd p50 | lightwalletd errors | zingod direct req/s | zingod direct p50 | zingod direct errors | zingod snapshot req/s | zingod snapshot p50 | zingod snapshot errors | zinder req/s | zinder p50 | zinder errors |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| GetBlock | 1 | 9,599 | 36 µs | 0 | 5,337 | 75 µs | 0 | 6,035 | 69 µs | 0 | 6,017 | 69 µs | 0 | 4,631 | 110 µs | 0 |
| GetBlock | 16 | 68,694 | 81 µs | 0 | 42,166 | 148 µs | 0 | 45,179 | 152 µs | 0 | 44,871 | 154 µs | 0 | 40,383 | 193 µs | 0 |
| GetBlock | 64 | 92,527 | 336 µs | 0 | 54,454 | 670 µs | 8,417 | 61,132 | 606 µs | 0 | 60,694 | 609 µs | 0 | 52,245 | 797 µs | 0 |
| GetBlock | 256 | 90,465 | 1.81 ms | 0 | 51,891 | 2.54 ms | 49,052 | 38,112 | 1.32 ms | 1,554,333 | 38,103 | 1.31 ms | 1,552,160 | 50,690 | 3.22 ms | 0 |
| GetBlockNullifiers | 1 | 12,696 | 36 µs | 0 | 9,827 | 46 µs | 0 | 0 | – | 353,079 | 0 | – | 355,021 | 6,342 | 103 µs | 0 |
| GetBlockNullifiers | 16 | 85,126 | 79 µs | 0 | 62,465 | 107 µs | 0 | 0 | – | 1,900,039 | 0 | – | 1,927,928 | 59,469 | 153 µs | 0 |
| GetBlockNullifiers | 64 | 124,190 | 255 µs | 0 | 87,011 | 342 µs | 574 | 0 | – | 2,987,068 | 0 | – | 3,010,196 | 83,157 | 489 µs | 0 |
| GetBlockNullifiers | 256 | 119,821 | 1.46 ms | 0 | 87,044 | 1.33 ms | 34,617 | 0 | – | 3,747,725 | 0 | – | 3,702,735 | 80,215 | 2.27 ms | 0 |
| GetBlockRange | 1 | 187 | 658 µs | 0 | 174 | 1.25 ms | 0 | 188 | 677 µs | 0 | 187 | 683 µs | 0 | 185 | 732 µs | 0 |
| GetBlockRange | 16 | 1,745 | 1.09 ms | 0 | 1,231 | 2.80 ms | 0 | 1,759 | 1.10 ms | 0 | 1,766 | 1.10 ms | 0 | 1,742 | 1.14 ms | 0 |
| GetBlockRange | 64 | 1,863 | 24.38 ms | 0 | 1,262 | 16.55 ms | 0 | 1,826 | 7.91 ms | 0 | 1,822 | 8.30 ms | 0 | 1,837 | 8.01 ms | 0 |
| GetBlockRange | 256 | 1,816 | 133 ms | 0 | 1,274 | 25.94 ms | 0 | 1,587 | 5.49 ms | 642,509 | 1,601 | 5.94 ms | 631,171 | 1,904 | 56.12 ms | 0 |
| GetBlockRangeNullifiers | 1 | 47 | 4.10 ms | 0 | 33 | 11.05 ms | 0 | 47 | 3.54 ms | 0 | 46 | 3.70 ms | 0 | 47 | 3.69 ms | 0 |
| GetBlockRangeNullifiers | 16 | 498 | 7.08 ms | 0 | 236 | 32.56 ms | 0 | 463 | 6.95 ms | 0 | 463 | 6.94 ms | 0 | 497 | 6.51 ms | 0 |
| GetBlockRangeNullifiers | 64 | 544 | 86.76 ms | 0 | 236 | 141 ms | 0 | 486 | 32.67 ms | 0 | 496 | 32.04 ms | 0 | 542 | 28.46 ms | 0 |
| GetBlockRangeNullifiers | 256 | 521 | 457 ms | 0 | 230 | 673 ms | 0 | 451 | 37.17 ms | 451,651 | 455 | 34.97 ms | 486,391 | 535 | 272 ms | 0 |
| GetLatestBlock | 1 | 23,314 | 18 µs | 0 | 3,124 | 282 µs | 0 | 21,937 | 21 µs | 0 | 21,979 | 21 µs | 0 | 21,095 | 22 µs | 0 |
| GetLatestBlock | 16 | 120,637 | 52 µs | 0 | 17,572 | 849 µs | 0 | 113,565 | 61 µs | 0 | 113,385 | 61 µs | 0 | 110,853 | 62 µs | 0 |
| GetLatestBlock | 64 | 181,140 | 166 µs | 0 | 17,363 | 3.47 ms | 14 | 172,495 | 184 µs | 0 | 172,371 | 185 µs | 0 | 162,310 | 197 µs | 0 |
| GetLatestBlock | 256 | 186,112 | 545 µs | 0 | 16,870 | 7.89 ms | 256,486 | 83,672 | 380 µs | 2,295,775 | 83,069 | 384 µs | 2,318,489 | 169,214 | 665 µs | 0 |
| GetLatestTreeState | 1 | 13,095 | 49 µs | 0 | 1,808 | 505 µs | 0 | 20,352 | 24 µs | 0 | 20,409 | 24 µs | 0 | 14,232 | 41 µs | 0 |
| GetLatestTreeState | 16 | 88,668 | 98 µs | 0 | 13,615 | 1.06 ms | 0 | 104,813 | 71 µs | 0 | 103,648 | 72 µs | 0 | 89,712 | 92 µs | 0 |
| GetLatestTreeState | 64 | 114,189 | 376 µs | 0 | 16,025 | 3.76 ms | 0 | 155,942 | 210 µs | 0 | 155,941 | 212 µs | 0 | 134,904 | 268 µs | 0 |
| GetLatestTreeState | 256 | 117,461 | 1.68 ms | 0 | 10,764 | 9.98 ms | 209,104 | 76,339 | 445 µs | 2,204,493 | 74,848 | 471 µs | 2,199,199 | 136,775 | 988 µs | 0 |
| GetLightdInfo | 1 | 23,026 | 19 µs | 0 | 1,636 | 557 µs | 0 | 21,723 | 21 µs | 0 | 21,719 | 21 µs | 0 | 20,376 | 23 µs | 0 |
| GetLightdInfo | 16 | 119,713 | 54 µs | 0 | 9,446 | 1.62 ms | 0 | 112,183 | 63 µs | 0 | 110,870 | 64 µs | 0 | 108,477 | 65 µs | 0 |
| GetLightdInfo | 64 | 178,403 | 170 µs | 0 | 8,956 | 6.97 ms | 0 | 169,606 | 190 µs | 0 | 168,600 | 187 µs | 0 | 161,705 | 201 µs | 0 |
| GetLightdInfo | 256 | 179,846 | 579 µs | 0 | 5,598 | 15.70 ms | 286,779 | 83,456 | 382 µs | 2,301,641 | 81,430 | 392 µs | 2,295,219 | 170,373 | 663 µs | 1 |
| GetSubtreeRoots | 1 | 18,466 | 28 µs | 0 | 1,351 | 899 µs | 0 | 17,833 | 30 µs | 0 | 17,734 | 30 µs | 0 | 13,517 | 45 µs | 0 |
| GetSubtreeRoots | 16 | 101,812 | 72 µs | 0 | 9,032 | 1.56 ms | 0 | 95,416 | 84 µs | 0 | 95,844 | 84 µs | 0 | 78,216 | 118 µs | 0 |
| GetSubtreeRoots | 64 | 147,942 | 226 µs | 0 | 9,934 | 5.30 ms | 0 | 140,973 | 249 µs | 0 | 139,181 | 252 µs | 0 | 110,676 | 362 µs | 0 |
| GetSubtreeRoots | 256 | 143,037 | 818 µs | 0 | 9,940 | 10.53 ms | 2,793 | 67,646 | 683 µs | 2,201,267 | 66,724 | 696 µs | 2,196,185 | 107,043 | 1.73 ms | 0 |
| GetTaddressBalance | 1 | 14,339 | 40 µs | 0 | 5,808 | 138 µs | 0 | 5,344 | 157 µs | 0 | 4,819 | 177 µs | 0 | 10,397 | 65 µs | 0 |
| GetTaddressBalance | 16 | 95,795 | 86 µs | 0 | 42,061 | 286 µs | 0 | 29,891 | 486 µs | 0 | 26,393 | 557 µs | 0 | 59,330 | 190 µs | 0 |
| GetTaddressBalance | 64 | 141,718 | 249 µs | 0 | 62,860 | 795 µs | 1,750 | 30,044 | 2.07 ms | 0 | 26,376 | 2.36 ms | 0 | 61,635 | 924 µs | 0 |
| GetTaddressBalance | 256 | 138,811 | 1.28 ms | 0 | 65,578 | 1.68 ms | 9,350 | 21,151 | 5.39 ms | 3,497,487 | 18,612 | 6.28 ms | 3,608,209 | 59,279 | 3.95 ms | 0 |
| GetTransaction | 1 | 11,871 | 52 µs | 0 | 4,138 | 204 µs | 0 | 0 | – | 274,967 | 0 | – | 272,609 | 15,091 | 38 µs | 0 |
| GetTransaction | 16 | 87,916 | 101 µs | 0 | 33,924 | 377 µs | 0 | 0 | – | 1,435,750 | 0 | – | 1,429,591 | 95,576 | 84 µs | 0 |
| GetTransaction | 64 | 131,397 | 280 µs | 0 | 50,407 | 1.05 ms | 466 | 0 | – | 2,225,244 | 0 | – | 2,146,600 | 142,838 | 249 µs | 0 |
| GetTransaction | 256 | 130,541 | 1.36 ms | 0 | 51,788 | 2.34 ms | 15,853 | 0 | – | 3,389,856 | 0 | – | 3,367,881 | 142,894 | 977 µs | 0 |
| GetTreeState | 1 | 11,481 | 56 µs | 0 | 3 | 237 ms | 0 | 14,120 | 39 µs | 0 | 14,321 | 39 µs | 0 | 4,195 | 67 µs | 0 |
| GetTreeState | 16 | 82,172 | 104 µs | 0 | 30 | 361 ms | 0 | 78,191 | 112 µs | 0 | 78,349 | 112 µs | 0 | 29,145 | 76 µs | 0 |
| GetTreeState | 64 | 104,195 | 411 µs | 0 | 36 | 636 ms | 0 | 112,843 | 332 µs | 0 | 114,782 | 329 µs | 0 | 20,389 | 84 µs | 0 |
| GetTreeState | 256 | 107,612 | 1.82 ms | 0 | 26 | 2.46 s | 520,539 | 62,734 | 672 µs | 2,042,888 | 62,331 | 671 µs | 2,059,725 | 12,623 | 81 µs | 0 |

## Wallet sessions: zcash-walletsync-bench

<a href="https://github.com/zcashlabs/zcash-walletsync-bench">zcash-walletsync-bench</a> replays wallet sessions modeled on real Zcash wallets (the vizor, zingo and librustzcash profiles): app open, catch-up after an hour, a day and a week, first sync of 1,000 to 50,000 blocks, transaction enhancement, transparent queries and a mixed session. Zcash Labs, which also makes ztreamer, maintains it. It ran its standard suite against each server alone over loopback with default repetitions and soak disabled. Times are medians with the 95 % confidence interval of the median. Some sessions take the same time on every server (such as ~0.20 s for enhance and ~4.0 s for mixed) because the wallet profile sets their pacing.

![zcash-walletsync-bench](images/walletsync-bench.png)

| Step | ztreamer direct p50 [95 % CI] | lightwalletd p50 [95 % CI] | zingod direct p50 [95 % CI] | zinder p50 [95 % CI] |
| --- | --- | --- | --- | --- |
| app-open | 300 µs [300 µs, 450 µs] | 1.65 ms [1.35 ms, 1.80 ms] | 500 µs [400 µs, 500 µs] | 500 µs [500 µs, 600 µs] |
| catch-up/vizor/1h | 19.00 ms [19.00 ms, 19.50 ms] | 25.00 ms [24.50 ms, 25.50 ms] | 5.00 ms [5.00 ms, 6.00 ms] | 23.00 ms [22.00 ms, 23.00 ms] |
| catch-up/vizor/1d | 37.00 ms [35.50 ms, 37.50 ms] | 41.50 ms [40.50 ms, 47.00 ms] | 31.00 ms [21.00 ms, 32.00 ms] | 49.00 ms [41.00 ms, 49.50 ms] |
| catch-up/vizor/1w | 176 ms [169 ms, 207 ms] | 170 ms [164 ms, 187 ms] | 177 ms [168 ms, 187 ms] | 196 ms [186 ms, 201 ms] |
| first-sync/vizor/1000 | 87.00 ms [70.00 ms, 90.00 ms] | 500 ms [497 ms, 552 ms] | 90.00 ms [78.00 ms, 98.00 ms] | 101 ms [91.00 ms, 109 ms] |
| first-sync/vizor/10000 | 296 ms [282 ms, 299 ms] | 713 ms [708 ms, 726 ms] | 291 ms [279 ms, 384 ms] | 303 ms [278 ms, 349 ms] |
| first-sync/vizor/50000 | 1.37 s [1.37 s, 1.43 s] | 1.87 s [1.80 s, 1.88 s] | 1.30 s [1.28 s, 1.31 s] | 1.33 s [1.32 s, 1.37 s] |
| first-sync/zingo/10000 | 252 ms [249 ms, 282 ms] | 565 ms [551 ms, 573 ms] | 246 ms [224 ms, 254 ms] | 239 ms [224 ms, 253 ms] |
| first-sync/librustzcash/10000 | 234 ms [230 ms, 241 ms] | 673 ms [655 ms, 703 ms] | 240 ms [228 ms, 250 ms] | 248 ms [234 ms, 295 ms] |
| enhance/vizor | 202 ms [202 ms, 202 ms] | 202 ms [201 ms, 202 ms] | 202 ms [202 ms, 202 ms] | 202 ms [201 ms, 202 ms] |
| enhance/zingo | 202 ms [201 ms, 202 ms] | 201 ms [201 ms, 202 ms] | 202 ms [202 ms, 202 ms] | 202 ms [201 ms, 202 ms] |
| transparent/vizor | 316 ms [270 ms, 1.39 s] | 1.53 s [1.45 s, 1.89 s] | 84.00 ms [81.00 ms, 154 ms] | 164 ms [145 ms, 4.43 s] |
| mixed/vizor | 4.00 s [4.00 s, 4.00 s] | 4.00 s [4.00 s, 4.00 s] | 4.00 s [4.00 s, 4.00 s] | 4.00 s [4.00 s, 4.00 s] |

**Scale**: aggregate MB/s of parallel wallets (median).

| Wallets | ztreamer direct MB/s | lightwalletd MB/s | zingod direct MB/s | zinder MB/s |
| --- | --- | --- | --- | --- |
| 1 | 2.8 | 2.8 | 2.8 | 2.8 |
| 2 | 5.6 | 5.6 | 5.6 | 5.6 |
| 4 | 11.1 | 11.1 | 11.2 | 11.2 |
| 8 | 16.5 | 15.4 | 17.4 | 16.0 |

## Wallets at once: cbb

cbb starts N wallets at once, each on its own connection, and has each wallet fetch 50 GetBlockRange requests of 100 blocks from height 2,000,000. In tree mode each wallet also calls GetTreeState every 5 ranges; BlockRange-only mode skips that. Each level runs a cold pass then a warm pass. "ok req/s" counts successful requests only.

![cbb](images/cbb.png)

**GetBlockRange with GetTreeState every 5 ranges**

| Wallets | Pass | ztreamer direct ok req/s | ztreamer direct p50 | ztreamer direct p99 | ztreamer direct errors / requests | lightwalletd ok req/s | lightwalletd p50 | lightwalletd p99 | lightwalletd errors / requests | zingod direct ok req/s | zingod direct p50 | zingod direct p99 | zingod direct errors / requests | zinder ok req/s | zinder p50 | zinder p99 | zinder errors / requests |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 50 | cold | 7,564 | 6.35 ms | 16.48 ms | 0 / 3,000 | 148 | 9.91 ms | 3.45 s | 0 / 3,000 | 5,577 | 7.75 ms | 25.20 ms | 0 / 3,000 | 6,326 | 8.16 ms | 17.90 ms | 0 / 3,000 |
| 50 | warm | 7,846 | 6.38 ms | 15.29 ms | 0 / 3,000 | 95 | 8.88 ms | 4.60 s | 0 / 3,000 | 5,325 | 7.99 ms | 27.33 ms | 0 / 3,000 | 6,773 | 8.07 ms | 14.96 ms | 0 / 3,000 |
| 100 | cold | 7,203 | 14.82 ms | 29.47 ms | 0 / 6,000 | 97 | 9.24 ms | 7.42 s | 25 / 6,000 | 4,424 | 19.71 ms | 61.63 ms | 0 / 6,000 | 6,666 | 16.85 ms | 24.00 ms | 0 / 6,000 |
| 100 | warm | 7,470 | 14.55 ms | 24.35 ms | 0 / 6,000 | 93 | 9.19 ms | 7.65 s | 24 / 6,000 | 4,395 | 19.86 ms | 62.81 ms | 0 / 6,000 | 6,467 | 17.60 ms | 24.59 ms | 0 / 6,000 |
| 150 | cold | 6,838 | 23.68 ms | 49.82 ms | 0 / 9,000 | 145 | 11.32 ms | 6.93 s | 621 / 9,000 | 4,225 | 27.12 ms | 78.91 ms | 1,320 / 9,000 | 6,568 | 25.90 ms | 37.63 ms | 0 / 9,000 |
| 150 | warm | 7,026 | 22.77 ms | 51.55 ms | 0 / 9,000 | 140 | 11.37 ms | 7.03 s | 661 / 9,000 | 4,176 | 27.33 ms | 80.96 ms | 1,320 / 9,000 | 6,482 | 25.98 ms | 38.59 ms | 0 / 9,000 |
| 200 | cold | 7,245 | 30.43 ms | 57.28 ms | 0 / 12,000 | 207 | 45.57 ms | 5.99 s | 1,235 / 12,000 | 4,081 | 28.02 ms | 80.25 ms | 4,320 / 12,000 | 6,781 | 34.21 ms | 43.65 ms | 0 / 12,000 |
| 200 | warm | 6,966 | 30.62 ms | 76.54 ms | 0 / 12,000 | 195 | 45.15 ms | 6.29 s | 1,252 / 12,000 | 4,174 | 27.77 ms | 79.49 ms | 4,320 / 12,000 | 6,535 | 35.62 ms | 44.41 ms | 0 / 12,000 |

**GetBlockRange only**

| Wallets | Pass | ztreamer direct ok req/s | ztreamer direct p50 | ztreamer direct p99 | ztreamer direct errors / requests | lightwalletd ok req/s | lightwalletd p50 | lightwalletd p99 | lightwalletd errors / requests | zingod direct ok req/s | zingod direct p50 | zingod direct p99 | zingod direct errors / requests | zinder ok req/s | zinder p50 | zinder p99 | zinder errors / requests |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 50 | cold | 6,179 | 7.77 ms | 16.02 ms | 0 / 2,500 | 1,096 | 41.95 ms | 96.06 ms | 0 / 2,500 | 4,298 | 10.18 ms | 28.98 ms | 0 / 2,500 | 5,749 | 8.51 ms | 16.29 ms | 0 / 2,500 |
| 50 | warm | 6,147 | 7.78 ms | 17.74 ms | 0 / 2,500 | 1,093 | 42.37 ms | 96.83 ms | 0 / 2,500 | 4,487 | 9.59 ms | 30.03 ms | 0 / 2,500 | 5,477 | 8.97 ms | 14.73 ms | 0 / 2,500 |
| 100 | cold | 5,427 | 17.49 ms | 40.45 ms | 0 / 5,000 | 1,093 | 80.51 ms | 226 ms | 0 / 5,000 | 3,678 | 24.08 ms | 66.56 ms | 0 / 5,000 | 5,419 | 18.45 ms | 24.93 ms | 0 / 5,000 |
| 100 | warm | 6,046 | 15.90 ms | 34.72 ms | 0 / 5,000 | 1,089 | 81.28 ms | 222 ms | 0 / 5,000 | 3,626 | 24.62 ms | 67.14 ms | 0 / 5,000 | 5,479 | 18.25 ms | 24.88 ms | 0 / 5,000 |
| 150 | cold | 6,262 | 22.99 ms | 42.08 ms | 0 / 7,500 | 1,126 | 114 ms | 364 ms | 0 / 7,500 | 3,393 | 34.40 ms | 89.22 ms | 1,100 / 7,500 | 5,304 | 27.97 ms | 40.61 ms | 0 / 7,500 |
| 150 | warm | 6,642 | 22.21 ms | 32.99 ms | 0 / 7,500 | 1,127 | 112 ms | 365 ms | 0 / 7,500 | 3,481 | 33.70 ms | 83.71 ms | 1,100 / 7,500 | 5,430 | 27.14 ms | 39.74 ms | 0 / 7,500 |
| 200 | cold | 6,616 | 30.54 ms | 39.65 ms | 0 / 10,000 | 1,144 | 140 ms | 526 ms | 0 / 10,000 | 210 | 32.41 ms | 84.73 ms | 3,582 / 10,000 | 5,435 | 36.77 ms | 47.81 ms | 0 / 10,000 |
| 200 | warm | 6,556 | 30.98 ms | 40.35 ms | 0 / 10,000 | 1,147 | 143 ms | 528 ms | 145 / 10,000 | 3,417 | 33.98 ms | 90.30 ms | 3,600 / 10,000 | 5,496 | 36.73 ms | 44.19 ms | 0 / 10,000 |

## Failures and errors

- **ztreamer v0.3.0**: zero errors across all 44 ghz runs, all 16 cbb runs, and all concurrency levels up to 256 clients. In the latency suite, `GetMempoolTx` failed warmup with `mempool is not active: wait for Zakura to sync to the tip` because the frozen offline Zakura archive has an inactive mempool.
- **zinder v0.33.1**: zero errors across all 18 latency cases (including `GetMempoolTx`), all range sizes, all concurrency levels up to 256 clients, and all 16 cbb runs (50–200 wallets). Across all 44 ghz runs (~40M+ requests), a single request out of 2,554,026 in `GetLightdInfo` at 256 workers returned `Unavailable: server is receiving too many requests at once; retry with backoff`.
- **zingod v1.2.0, concurrency and ghz at 128–256 clients**: default `max_connections_per_ip = 128` refused loopback connections, failing warmup on 128- and 256-client concurrency levels (both 10k and 100 blocks) and rejecting connections in 256-worker ghz (e.g. 2,295,776 errors on `GetLatestBlock/256`). In cbb, 100 wallets succeeded with zero errors (improved over v1.1.0), while 150 and 200 wallets hit the per-IP work-stream limit: 1,320/9,000 and 4,320/12,000 errors in tree mode, and 1,100/7,500 and 3,600/10,000 errors in BlockRange-only mode.
- **zingod v1.2.0, unimplemented and frozen-tip RPCs**: `GetBlockNullifiers` returned `Unimplemented: /cash.z.wallet.sdk.rpc.CompactTxStreamer/GetBlockNullifiers: no such method` across all ghz levels. On the frozen ~2-day-old offline archive, zingod benched its validator for live-tip forwarding, causing warmup failures in the latency suite on `GetMempoolTx`, `GetTransaction/0`, `GetTransaction/1`, `GetTaddressTxids/quiet`, and `GetTaddressTransactions/quiet` (`no member to ask (benched, down or catching up)`); this is an artifact of the frozen offline archive rather than a live-node defect.
- **lightwalletd v0.6.3**: `concurrency-100` failed at 128 clients (48 errors) and 256 clients (307 errors) with `too many requests being received at once; retry shortly`. In cbb tree mode, `GetTreeState` triggered Zakura HTTP 429s (`Too many connections`) from 100 wallets upward: 24/6,000 (100), 661/9,000 (150), and 1,252/12,000 (200) errors; BlockRange-only had 145/10,000 errors at 200 wallets. In 256-worker ghz, `GetTreeState` failed 514,429 requests with HTTP 429, and `GetLatestBlock`, `GetLatestTreeState`, `GetLightdInfo`, `GetBlock`, and `GetBlockNullifiers` also logged server-side overload errors.
- **All servers, ghz**: at the 15 s deadline each ghz level records a handful of teardown errors (`use of closed network connection`) for workers mid-read when ghz closes its connections; these client artifacts are excluded from error counts.

## Raw data

Site page: `site/benchmarks.html` (archived November v0.2.0 page: `site/benchmarks-2026-11.html`; archived September v0.1.0 page: `site/benchmarks-2026-09.html`). Data: `site/benchmarks/2026-12-04/` (summary.csv, samples.csv, ghz.csv, wallet.csv, resources.csv, disk.csv, phases.csv, numbers.json, SVG and PNG plots, plus `v/<key>/` toggle variants). Harness: `benchmarks/2026-12-v0.3.0-blog/harness/` (`run-all.sh`, `run-main.sh`, `run-restart.sh`, `run-wallet.sh`, `serve.sh`, `sample.py`, `report.py`, `page.py`) and `meta.json`. Full run directories with every log and raw `zcash-walletsync-bench` (`lwb/`) and `cbb` outputs: `~/bench-2026-12/runs/`.
