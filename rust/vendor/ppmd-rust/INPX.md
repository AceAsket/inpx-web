# INPX patch for ppmd-rust 1.5.2

The workspace uses this local copy of the crates.io package through
`[patch.crates-io]`. The original .crate SHA-256 is
`cd4acc8d264ea385db64ccfdcdfd5909ee9eda0975666723d59f3bfec80b3611`.
The original licenses are included. Keep this crate private.

## What changed

- In `src/internal/memory.rs`, models of 16 MiB and above use a zero-initialized
  anonymous `memmap2::MmapMut` on Unix and Windows. This avoids touching every
  page on creation. Smaller models and other targets keep the upstream heap
  allocation. A failed mapping returns the existing allocation error.
- The model still has the exact size specified by the archive. Short reads can
  use much less resident memory. Large entries or solid blocks can still touch
  the entire model. Virtual address space and OS commit limits still apply.
  Keep decoder size limits and the large-decoder mutex in place.
- The package omits its text fixture. Encoder round-trip tests use the bundled
  CC0 license text instead. There is also a test of the mapped storage.
  No codec or archive format changes are needed.

## Verification

Run the following from the repository root.

```sh
cargo test --manifest-path rust/Cargo.toml --locked -p inpx-catalog --test ppmd_memory
cargo test --manifest-path rust/vendor/ppmd-rust/Cargo.toml --target-dir rust/target/ppmd
```

The catalog test exercises the archive reader with a 256 MiB PPMd model.
On Linux it also checks the change in peak RSS via `/proc/self/status`.
When upgrading the dependency, confirm the local patch is still selected by
`cargo tree --manifest-path rust/Cargo.toml -i ppmd-rust`. Remove the override
once the upstream implementation can pass the same regression test.
