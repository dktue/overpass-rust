# overpass-rust

overpass-rust is a reimplementation of the [Overpass API](https://wiki.openstreetmap.org/wiki/Overpass_API)
in Rust. It answers queries on current OpenStreetMap data and gives the same answers as Overpass API
0.7.62, so Overpass Turbo, QGIS, OSMnx, overpy and other clients work with it without changes.

overpass-rust supports Overpass QL, including areas and evaluators. Import a full-history file with
`overpass import --history` to run `[date:]`, `[diff:]` and `[adiff:]`. XML input supports the date
and diff settings. Use Overpass QL for timeline, retro, compare and changed. The `out:popup`,
`out:custom` and `local` features are unavailable.

This is a fork of [cdutsov/overpass-rust](https://github.com/cdutsov/overpass-rust). It imports
much faster and answers queries faster, with the same answers.

## Speed

All numbers in this section were measured on one server: AMD EPYC 9454P (48 cores, 96 threads),
503 GB of RAM, two NVMe disks in RAID1. Upstream is `988250a`.

| | upstream | this fork |
|---|---|---|
| Germany: import and areas | 14 min 52 s | **22 s** (in memory), 45 s (`--memory 1024`) |
| Planet: import and areas | not measured | **about 6 min 15 s** |
| Germany: peak temporary disk, `--memory 1024` | 18.5 GB | 13.6 GB |
| Germany: peak memory, `--memory 1024` | 10.6 GB | 6.4 GB |
| Germany: database | 10.0 GB | 10.9 GB |
| Query mix, average response time | 13.7 ms | **8.5 ms** |
| Query mix, throughput with 96 clients | 1,949 queries/s | **3,686 queries/s** |
| Benchmark queries, sum | 1.86 s | 1.09 s |

The query mix is typical public queries (Overpass Turbo and wiki examples, OSMnx, QuickOSM,
JOSM) on the Germany extract of Geofabrik. The planet import took 422 GB of memory and 205 GB of
disk at its peak; the database is 204 GB. The database of this fork is about 9 % larger than
upstream's, because smaller chunks make queries faster.

### Compared with Overpass API

This fork was not compared with Overpass API itself. Upstream compared overpass-rust 0.3.3 and
0.3.4 with Overpass API 0.7.62.11 on full-planet data, with the same real queries on both: the
median response time was 5 ms against 650 ms, and 99.7 % against 76.6 % of the answers took
under one second. The planet database took 196 GiB against 428 GiB. The method, figures and
tests on smaller data are in the
[upstream README](https://github.com/cdutsov/overpass-rust#speed-on-the-planet).

## Why it is fast

Overpass API starts a new process for each request, and that process registers with the dispatcher
(the background process of Overpass API that coordinates queries and database updates) before it
reads any data. overpass-rust answers every query inside one process, `overpass serve`. The
database is an LMDB file (LMDB is an embedded key-value database), which the process reads through
a memory map. Each query sees the data as it was when the query started, while a single writer
applies the diffs, so overpass-rust does not need a dispatcher.

**Storage.** Elements are packed into chunks of 4 KiB and compressed with LZ4 when it saves space.
Coordinates are stored in columns, and tags share a dictionary within each chunk. Metadata
(version, timestamp, changeset, user) is stored in separate chunks, one for each element chunk;
`newer`, `user` and `uid` on small regions read it before the elements. Index
entries use delta encoding, which stores differences between successive values. Every way and
relation stores its bounding box.

**Queries.** A **cell** is one square of the map grid. The tag index lists matching elements by
cell.

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/figures/query-layout-dark.png">
  <img src="docs/figures/query-layout.png" width="792" alt="Three steps for a drinking-fountain query. The tag index groups possible matches by grid square. The search box rules out cells outside it. In one kept cell, a fountain outside the dashed boundary is skipped and a fountain inside it is kept.">
</picture>

The search box in this Zürich example cuts across map cells. A green cell can still contain
nodes outside the exact box, so overpass-rust checks their coordinates before returning them.
The cells and candidates are schematic. Basemap © [OpenStreetMap contributors](https://www.openstreetmap.org/copyright).

For each statement, a planner picks where to start (ids, an input set, the tag index or the cells
of a region, whichever is cheapest) and begins with the most selective filter. A tag filter is
decided once for each tag of a chunk's dictionary, and tags are checked before the rest of an
element is decoded. For `(bbox)`, `around`, `poly` and areas, a bounding box wholly inside or
outside the region settles the check before the node coordinates are loaded; `out center` and
`out bb` come from the stored box. For an area, overpass-rust reads only the cells the area covers.
Within one query, decoding, geometry tests, output and scans of the tag index run on up to 8
threads (`--threads`). Answers go to the HTTP body without a copy.

**Import.** On Linux, a PBF file sorted by type and id (the planet and the usual extracts are) is
imported in memory when `--memory` (in MiB) holds about twice the file plus a few GB. All threads
decode the file; node positions go to a compact store of about 7 bytes per node; records are
grouped by cell in memory, packed into chunks in parallel and written to the database in key order.
The areas are built from the data in memory on threads that would otherwise wait for the disk.
With less memory, the import sorts through temporary files compressed with zstd, also in parallel.
On the planet, the import is limited by how fast the disks write.

## Compatibility

overpass-rust follows the specifications in `docs/spec/`, which were extracted from the Overpass API
source code. Where details of that implementation show in the output, such as number formatting,
quirks of `strtod` (the C function that reads numbers), iteration order or area geometry,
overpass-rust reproduces them.

Upstream tested 1,103 queries over 13 datasets against Overpass API: 899 give byte-identical
output, 142 return nothing in both programs (80 of them because both reject the query with the same
error), 12 depend on timing, and 50 differ on purpose, for example where Overpass API keeps outdated
geometry for ways and relations after one of their nodes changes. This fork gives the same answers
as upstream on its API test suite and on the Germany and planet query sets.

## Build and run

```sh
cargo build --release
B=target/release/overpass

$B --db data/db import region.osm.pbf          # also .osm/.osc, .gz/.bz2; builds the areas too
$B --db data/db replicate                      # apply replication diffs, keep running
$B --db data/db make-areas                     # rebuild the areas after diffs
$B --db data/db query -q '[out:json];node[amenity=cafe](50.7,7.1,50.8,7.2);out;'
$B --db data/db serve --listen 0.0.0.0:8080    # /api/interpreter, /api/status, /api/timestamp
```

For a server that stays up to date, run `serve` and `replicate` at the same time, and `make-areas`
from time to time to rebuild the areas. `overpass <command> --help` lists the options of each
command.

An import into an empty database builds the areas as well; `import --areas no` skips them. Give
the import as much memory as you can spare with `--memory` (in MiB): the planet with
`--memory 400000` was ready, areas included, in about 6 minutes on the server above.

Answers for slow clients wait in memory up to `serve --spool-mem` bytes over all queries (default
1 GiB; each query keeps its first 1 MiB in memory anyway) and go to a spool file beyond that, up to
`--spool-max` bytes.

Databases use storage format 2. A database written by upstream or an older version is refused with
a hint; convert it once with `overpass --db data/db migrate` (in place, or `--out DIR` for a copy).
This also converts history (attic) data.

## Contributing

The goal of this fork is the fastest Overpass there is, with the least memory and disk. Pull
requests that get closer to it are welcome: faster imports, updates or queries, less memory, a
smaller database, or new benchmarks and test cases.

- **The answers must not change.** A change may make overpass-rust faster or smaller, but every
  query must give the same output as before. `cargo test` must pass.
- **Show the numbers.** Measure before and after on the same machine, and name the data (for
  example a Geofabrik extract or the planet), the hardware and the command. Gains that show only on
  small data are welcome too, if they do not slow down large data.
- **Discuss big changes first.** For a change of the storage format or of the overall design, open
  an issue first. A new storage format needs a way to convert existing databases
  (`overpass migrate`).
- **Linux comes first.** Fast paths may be Linux-only, but the program must still build elsewhere.

By contributing, you agree that your contribution is licensed under the AGPL, version 3 or later,
like the rest of the program.

## Licence

overpass-rust is licensed under the GNU Affero General Public License, version 3 or later
(`LICENSE`). It is based on [Overpass API](https://github.com/drolbr/Overpass-API) by Roland
Olbricht et al. `NOTICE` lists the parts translated from the Overpass API source code. If you
run a modified version for others over a network, the licence requires you to offer them its source.
