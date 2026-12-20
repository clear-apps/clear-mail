# Notices

Clear Mail is licensed under the Mozilla Public License 2.0 (see LICENSE). It is built on open-source components that keep their own licences, all permissive (MIT, Apache-2.0, BSD, ISC, MPL-2.0, Zlib, Unicode, OFL-1.1). The full list for any build can be produced with `cargo tree` / `cargo about` and `pnpm licenses list`.

Notable components:

| Component | Licence | Use |
|---|---|---|
| Tauri | MIT / Apache-2.0 | Application shell |
| React | MIT | Interface |
| SQLite3 Multiple Ciphers (third_party/libsqlite3-sys) | MIT; SQLite is public domain | Encrypted local store |
| rustls, webpki-roots | Apache-2.0 / MIT / ISC; MPL-2.0 | TLS |
| async-imap, lettre, mail-parser | MIT / Apache-2.0 | Mail protocols |
| rPGP (`pgp`), RustCrypto (`cms`, `x509-cert`, `rsa`, `p256`, `p384`, …) | MIT / Apache-2.0 | OpenPGP and S/MIME |
| outlook-pst, compressed-rtf (published by Microsoft) | MIT | Reading Outlook data files |
| Inter font | OFL-1.1 | Interface font |
| Phosphor Icons | MIT | Icons |

`packages/mail/tests/data/Empty.pst` is an empty Outlook data file (no user content, only the fixed structures of the published MS-PST format). Clear Mail uses it as the starting point for .pst exports.

Microsoft, Outlook, Microsoft 365, Exchange and Windows are trademarks of the Microsoft group of companies; Google, Gmail and Android are trademarks of Google LLC; Apple, macOS, iPhone and iPad are trademarks of Apple Inc. Clear Mail is not affiliated with or endorsed by them; the names describe compatibility only.
