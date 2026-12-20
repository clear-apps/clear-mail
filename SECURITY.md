# Security

## Reporting a problem

Please report security problems **privately**: use **Report a vulnerability** on the repository's Security tab (GitHub private vulnerability reporting), or write to clear-apps-support@googlegroups.com with "SECURITY" in the subject. Don't open a public issue for it.

We aim to answer within a week and to publish a fix as soon as one is ready, crediting you if you wish.

## What Clear Mail does to protect you

- Connections to mail servers use TLS with certificate checks; there is no "accept any certificate" option.
- Passwords and sign-in tokens live in the system's secure storage, never in Clear Mail's files.
- The local store (messages, contacts, calendars, search index) is encrypted with AES-256; the key is kept in the system's secure storage.
- Incoming HTML is sanitised; remote images and content are blocked until you allow them.
- Desktop updates are signed and verified before they are installed.
- Dependencies are checked with `cargo audit` and `pnpm audit`.
