---
name: procedural-galaxy
description: Use when implementing or modifying the procedural galaxy generator — seed-based star placement, spiral-arm density fields, bulge/halo/dust, spectral class & brightness distributions, planet roster generation, and the promotion/demotion of stars between procedural scenery and active persisted systems. Read BEFORE writing galaxy generation code on client or server.
---

# Procedural Galaxy Generation

The catalog is a pure function of `gameSeed` + position. Billions of potential stars cost nothing on disk; only active systems are persisted. Server, client, and engine all derive the same star from the same seed+coords.

## Generation rules
- **Hash-based determinism:** a star's existence and attributes derive from `hash(cellCoords, seed)`. Same inputs → same star, forever.
- **Galaxy shape via density field:** placement probability follows a log-spiral arm function + central bulge + sparse halo (mirror the PoC `spiralDensity`). This makes the aggregate *look* like a real galaxy at every zoom.
- **Spectral class & brightness:** weighted toward cool dwarfs (realistic IMF-ish); rare luminous giants. Class → approximate blackbody colour (shared with renderer palette).
- **Planet rosters:** only "system" stars (brighter/selected) carry planets; generate biome, orbit, size, rings, moons deterministically from the star's seed.

## Galaxy shapes (size classes)
- Size is a parameter, not a constant: `GalaxyShape` = the small galaxy magnified by `2^k` — `small` k=0 (r 1 000, ~683 stars), `medium` k=4 (~1.75e5), `large` k=7 (~1.12e7), `colossal` k=11 (r 2 048 000, ~2.87e9). Rust `stellar_galaxy::shape`, TS `GALAXY_SHAPES` in `catalog-generator.ts`.
- The cell grid (`CELL_SIZE`, `MAX_CANDIDATES_PER_CELL`) never changes; the density field is evaluated at `(x·2^-k, y·2^-k)` (exact). **`small` must stay bit-identical**: goldens, `tests/java_reference.rs`, TS vectors and the match bootstrap depend on it. Use the `_in(seed, shape, …)` entry points (`cell_stars_in`, `tile_stars_in`, `generate_in`); the shape-less ones are `small`.
- Expected stars = `683.2·4^k` (`expected_star_count`), verified by Monte-Carlo in `tests/galaxy_scale.rs`. Never "count the galaxy" for anything but `small`.
- Anything that needs a region of a big galaxy (match bootstrap, pre-bake) picks a **bounded neighbourhood** around a seed-hashed anchor (`bootstrap::region_anchor`) — never a scan.
- After any generator change: `node backend/crates/galaxy/tests/fixtures/gen_ts_vectors.mjs` (regenerates the TS vectors for all shapes, cells, tiles and aggregates) then `cargo test -p stellar-galaxy`.

## Promotion / demotion (the scale trick)
- Scenery star = pure procedural, not in DB.
- **Promote** on colonisation: insert an `active_system` (+planets/buildings) into PostgreSQL; the simulation now tracks it.
- **Demote** on abandonment: delete the active rows; the star reverts to procedural scenery.
- The DB stores only divergence from the procedural baseline → simulation stays cheap regardless of galaxy size.

## Consistency requirements
- The client's scenery generation MUST match the server's exactly (same hash, same constants) so client-rendered scenery and server truth agree without shipping data.
- Generation constants live in shared config; never fork them between client and server.

## References
- `docs/architecture/02-galaxy-scale.md`, `docs/specs/procedural-catalog-algorithm.md` (§9 shapes), `docs/specs/data-model.md`
- `poc/galaxy-navigator.html` (spiralDensity reference)
- Cross-skill: `lod-tiling`, `galaxy-rendering`.
