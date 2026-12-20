# libsqlite3-sys 0.40.0, patched for Clear

Identical to the crates.io release except that the bundled build compiles the
[SQLite3 Multiple Ciphers](https://github.com/utelle/SQLite3MultipleCiphers) amalgamation
(crate `sqlite3mc-src`, MIT) instead of plain SQLite, so the local mail store is encrypted
at rest (AES-256, SQLCipher v4 scheme) without OpenSSL on any platform. It also sets
SQLITE_TEMP_STORE=2 and SQLITE_SECURE_DELETE=1. Used through `[patch.crates-io]`.

To update: copy the new libsqlite3-sys release here, re-apply the three edits marked
"Clear" in build.rs and the `sqlite3mc-src` build-dependency in Cargo.toml, and pick the
sqlite3mc-src release that wraps the same SQLite minor version.
