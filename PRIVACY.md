# Privacy

**Clear Mail collects nothing.** It has no servers, no accounts with us, no analytics, no crash reporting and no advertising.

## Where your data goes

- **Your mail provider only.** Clear Mail connects straight from your device to the servers of the accounts you add (for example Gmail, Outlook.com, your company's server or your hosting provider) over encrypted connections, to download and send your mail, calendar, contacts and tasks.
- **Your device.** Messages, calendars, contacts, settings and the search index are kept on your device in an encrypted store (AES-256). Passwords and sign-in tokens are kept in the system's secure storage: Windows Credential Manager, macOS / iOS Keychain, Android Keystore or the Linux Secret Service.
- **Nobody else.** Clear Mail does not send your data to the Clear Mail project or to anyone else.

## When Clear Mail contacts other servers

Clear Mail contacts other servers only for the following, and only as described:

| What | Server | When |
|---|---|---|
| Finding your account settings | Your own mail domain (autoconfig files, DNS records; on iPhone and iPad the DNS lookup goes through Quad9, because iOS gives apps no access to the system's DNS settings) | When you add an account |
| Google or Microsoft sign-in | accounts.google.com / login.microsoftonline.com | When you choose to sign in with them |
| Certificate revocation checks (S/MIME) | The certificate authority named in the certificate | When you open a signed or encrypted message; can be turned off |
| Checking for updates (desktop) | github.com (this project's release page) or an address your administrator sets | Once a day; can be turned off |
| Video meeting links | The service you put in the invitation (for example Jitsi Meet) | Only when you add or open such a link |
| Writing assistant | The AI service whose key you enter yourself | Only if you turn it on and enter your own key |

## Google user data

When you sign in with Google, Clear Mail asks for access to Gmail (read, compose, send and delete mail; mail filters), Google Calendar and Google Contacts. This access is used only to show and manage your own mail, calendar, contacts and filters inside the app on your device. The data is not transferred to anyone, not used for advertising, not sold and not used to train AI models. Clear Mail's use of information received from Google APIs follows the [Google API Services User Data Policy](https://developers.google.com/terms/api-services-user-data-policy), including the Limited Use requirements.

You can revoke access at any time at [myaccount.google.com/permissions](https://myaccount.google.com/permissions) (Google) or [account.live.com/consent/Manage](https://account.live.com/consent/Manage) (Microsoft), and remove an account from Clear Mail in **Settings › Accounts**, which deletes its local data.

## Contact

Questions about privacy: clear-apps-support@googlegroups.com
