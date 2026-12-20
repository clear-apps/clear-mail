# Contributing to Clear Mail

Thank you for helping. A few rules keep the project healthy:

- **No server of ours.** Every feature must work with the user's own mail provider, or locally. Optional online services are off by default and need the user's own key or account.
- **Standards first.** IMAP, SMTP, JMAP, CalDAV, CardDAV, Sieve, iCalendar, vCard, S/MIME and OpenPGP come before vendor APIs. Google and Microsoft connectors are optional extras.
- **Original look.** Don't copy another product's visual design, icons or branding. Compatible keyboard shortcuts and file formats are welcome.
- **Licences.** New dependencies must be MIT, Apache-2.0, BSD, ISC, MPL-2.0 or similar. Ask first about anything copyleft.
- **English UI.** Every user-facing string goes through `apps/desktop/src/i18n/en.json`; translations are welcome as new files.
- **Tests.** Engine changes come with tests (`cargo test --manifest-path packages/mail/Cargo.toml`); run `pnpm typecheck` for interface changes.

By submitting a contribution you agree that it is licensed under the Mozilla Public License 2.0, like the rest of the project.
