<p align="center"><img src="apps/desktop/src-tauri/icons/128x128.png" width="96" alt=""></p>

<h1 align="center">Clear Mail</h1>

<p align="center">A free, open-source mail, calendar, contacts and tasks app for Windows, macOS, Linux, Android and iPhone.<br>
No account with us, no server of ours, no ads, no tracking.</p>

---

## What it does

- **Mail** with any provider: IMAP, POP3, SMTP and JMAP, plus Gmail and Outlook.com / Microsoft 365 sign-in (OAuth), and company Exchange servers (2013 and later) through Exchange Web Services with the Windows login, even when IMAP is switched off. Settings are detected from the address alone, including cPanel hosting.
- **Calendar** (CalDAV, Google Calendar, Microsoft 365): invitations, replies, free/busy, recurring events, meeting polls by email.
- **Contacts** (CardDAV, Google, Microsoft 365) with a company directory (LDAP).
- **Tasks** synced with CalDAV (VTODO) and Microsoft To Do.
- **Rules and out-of-office** kept in sync with the server: Sieve (any standards-based server), Gmail filters and Outlook rules.
- **Security:** automatic end-to-end encryption (OpenPGP with Autocrypt, and S/MIME), certificate revocation checks, and an encrypted local store (AES-256).
- **Import and export:** .pst, .ost, .olm, .mbox, .eml, .msg/.oft, .ics, .vcf, plus searchable long-term archives.
- **Offline:** everything is kept on your computer and searchable without a connection.

Your mail stays between your device and your own mail provider. Clear Mail has no servers and collects no data; see [PRIVACY.md](PRIVACY.md).

## Security

- **Encrypted on your device:** the local database (messages, contacts, calendars, search index) uses AES-256 (SQLCipher 4 format, through SQLite3 Multiple Ciphers); each stored message file uses AES-256-GCM. The key is random, created on the device and kept in the system's secure storage.
- **Passwords never in files:** passwords and tokens live in Windows Credential Manager, the macOS / iOS Keychain, the Android Keystore or the Linux Secret Service.
- **OAuth 2.0 with PKCE** for Google and Microsoft: you sign in on their own page; Clear Mail never sees that password.
- **TLS with full certificate checks** (rustls); STARTTLS is required, never skipped; no "accept any certificate" switch. Unencrypted connections only if you choose them for a server without encryption.
- **Safe reading:** HTML is sanitised and shown in a sandboxed frame without scripts; remote images and tracking pixels are blocked until you allow them; links open in your browser.
- **End-to-end encryption, automatic:** S/MIME and OpenPGP (signing, encryption, revocation checks), interoperable with Outlook, Apple Mail, Thunderbird and GnuPG. Each account gets an OpenPGP key by itself, keys travel with ordinary mail (Autocrypt), and messages are encrypted on their own whenever every recipient has a key. Mail to people without a key can be read by the mail providers, as with any mail app.
- **Signed desktop updates**, verified before installing.
- **Open code**, dependencies checked with `cargo audit` and `pnpm audit`. Report problems privately: see [SECURITY.md](SECURITY.md).

## Download

Get the latest version from **[Releases](../../releases/latest)**.

| System | File | Notes |
|---|---|---|
| Windows 10/11 | `Clear.Mail_<version>_x64-setup.exe` | Installs for the current user; updates itself. |
| macOS (Apple Silicon / Intel) | `Clear.Mail_<version>_aarch64.dmg` / `_x64.dmg` | Not notarised by Apple: the first time, right-click the app › **Open**, or run `xattr -dr com.apple.quarantine "/Applications/Clear Mail.app"`. |
| Linux | `.deb` (Debian, Ubuntu, Mint), `.rpm` (Fedora, openSUSE), `.AppImage` (any) | |
| Android 7+ | `Clear.Mail_<version>.apk` | Allow installing from your browser or file manager when Android asks. |
| iPhone / iPad | `Clear.Mail_<version>_unsigned.ipa` | Not on the App Store. Install with [AltStore](https://altstore.io) or [SideStore](https://sidestore.io), which sign it with your own free Apple ID. |

## Signing in with Google or Microsoft

- **Gmail:** until Google finishes reviewing the app, Google shows *"Google hasn't verified this app"*. Choose **Advanced › Go to Clear Mail** to continue. As an alternative, use IMAP with a Gmail [app password](https://myaccount.google.com/apppasswords).
- **Outlook.com, Hotmail, Live:** sign in and accept once.
- **Microsoft 365 at work or school:** your organisation may need to approve Clear Mail once. Ask your administrator to open
  `https://login.microsoftonline.com/organizations/adminconsent?client_id=cfbebd05-6b54-43a0-961b-52999bc94334`
  and accept. An organisation can also use its own app registration: when adding the account, choose **Connector settings** and paste its Application (client) ID and tenant ID.

## Building from source

You need [Node.js 22](https://nodejs.org), [pnpm](https://pnpm.io), [Rust](https://rustup.rs) and the [Tauri prerequisites](https://tauri.app/start/prerequisites/) for your system.

```sh
pnpm install
pnpm dev            # run the app
pnpm build          # installers in apps/desktop/src-tauri/target/release/bundle
cargo test --manifest-path packages/mail/Cargo.toml   # mail engine tests
```

Phones: `pnpm --filter @clear/desktop tauri android build` (Android SDK + NDK) or `tauri ios build` (macOS with Xcode).

Google and Microsoft sign-in need app registrations of your own when you build the app yourself. Set `CLEAR_GOOGLE_CLIENT_ID`, `CLEAR_GOOGLE_CLIENT_SECRET` and `CLEAR_MICROSOFT_CLIENT_ID` before building, or enter them in the app under **Add account › Connector settings**.

## Project layout

```
apps/desktop          the app: React/TypeScript interface (src) and Tauri shell (src-tauri)
packages/mail         the mail engine in Rust: protocols, sync, store, rules, import/export, security
packages/ui           shared interface components and themes
third_party           SQLite with encryption (SQLite3 Multiple Ciphers)
```

## Contributing

Bug reports and pull requests are welcome. Please read [CONTRIBUTING.md](CONTRIBUTING.md). Report security problems privately as described in [SECURITY.md](SECURITY.md).

## Licence

Clear Mail is free software under the [Mozilla Public License 2.0](LICENSE). Third-party components keep their own licences; see [NOTICE.md](NOTICE.md).

Microsoft, Outlook, Microsoft 365, Exchange and Windows are trademarks of the Microsoft group of companies. Google, Gmail and Android are trademarks of Google LLC. Apple, macOS, iPhone and iPad are trademarks of Apple Inc. Clear Mail is an independent project and is not affiliated with, endorsed by or sponsored by any of them. These names are used only to describe compatibility.
