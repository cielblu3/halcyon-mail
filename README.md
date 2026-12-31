# Halcyon Mail

A fast, good-looking mail client for Windows, made for iCloud, with Mail, Calendar and Contacts in one window. It is written in Rust with [Tauri 2](https://tauri.app). Gmail, Outlook, Microsoft 365, Yahoo, Fastmail and any other IMAP account work too.

**[Download the latest release](https://github.com/cielblu3/halcyon-mail/releases/latest)**: get the installer, or `Halcyon Mail.exe` if you want the portable app. It needs Windows 10 or 11.
The builds are not code-signed yet, so Windows SmartScreen may ask you to confirm. Click "More info", then "Run anyway".

![Halcyon Mail](docs/reading.png)

Halcyon Mail is an independent project. It is not made by, affiliated with, or endorsed by Apple. iCloud is a trademark of Apple Inc.

## Highlights

**Mail**
- Several accounts, with an All Inboxes view: iCloud, Gmail, Outlook / Microsoft 365 (Microsoft sign-in, for personal, work and school accounts), Yahoo, Fastmail or any IMAP/SMTP server.
- Accounts and folders open and close in the sidebar and stay that way. Give an account a name to show instead of its address.
- New mail arrives instantly (IMAP push) with Windows notifications, or is checked every 1 to 60 minutes, or only when you refresh. Click a notification to open that message.
- Conversations show your replies from Sent alongside the rest of the thread. You can pin, flag, mark VIPs, snooze, mute or move a message to Junk, and unsubscribe from newsletters in one click.
- A rich editor with signatures (one per address), templates and quick replies. You can schedule a send, undo a send, set follow-up reminders, and send while offline (it waits in the Outbox).
- Search everything, including mail saved on your PC when you're offline. Sort and filter your mail, and set up rules that sort it for you.
- Create, rename and delete folders. Drag messages onto a folder, or select many at once.
- Remote images are blocked and trackers removed until you allow them.

**Calendar and Contacts**
- Works with iCloud, Outlook / Microsoft 365, Yahoo, Fastmail, and any CalDAV or CardDAV server. Gmail accounts are mail only for now.
- Day, week and month views. Add, change and delete events, and show or hide each calendar.
- Meeting invitations in your mail get Accept, Maybe and Decline buttons, and your answer goes back to the organizer.
- Contacts with emails, phones, addresses, birthday and notes. Changes sync with your other devices.

**Made for Windows**
- Windows 11 Mica backdrop, native title bar with Snap Layouts, and light or dark mode with accent colors.
- Smooth motion throughout: the section switch, the folder highlight and the message list all animate. Animations follow Windows' reduce-motion setting.
- Press Ctrl+K and type a command. The taskbar shows an unread badge, and the jump list has quick links. The app can start with Windows and run in the tray.
- Fast with large mailboxes, and its offline cache means it starts instantly.
- Accessible: screen reader labels, full keyboard control (press ? for every shortcut), and high-contrast support.
- Print messages, save them as PDF or .eml, and preview attachments inside the app.

## Screenshots

| Dark mode | Calendar |
|---|---|
| ![Dark mode](docs/dark.png) | ![Calendar](docs/calendar.png) |
| **Contacts** | **Ctrl+K command palette** |
| ![Contacts](docs/contacts.png) | ![Command palette](docs/palette.png) |
| **Writing a message** | |
| ![Compose](docs/compose.png) | |

## User guide

**Getting started**
1. Download and run `Halcyon Mail.exe` (or the installer) from the latest release.
2. Create an app-specific password for your Apple ID (see below), then sign in with your iCloud address and that password.
3. Add more accounts any time in Settings (gear at the bottom left, or Ctrl+,) › Accounts › Add Account. For Outlook and Microsoft 365, Microsoft's sign-in page opens in your browser and no app password is needed.
4. For an account on your own server (Other), you can also enter its CalDAV and CardDAV addresses to get its calendars and contacts.

**Reading and organising**
- Click a message to read it. ↑/↓ (or J/K) move through the list; F6 jumps between mailboxes, messages and the reading pane.
- On a touchscreen or touchpad, swipe a message right to archive or left to delete.
- Press Ctrl+K and type what you want to do: "move to Receipts", "dark", "new message"…
- Right-click a message › Pin to Top keeps it above everything else in that mailbox.
- The bell next to Send: pick "If no reply in 3 days" and Halcyon Mail reminds you (Scheduled › Waiting for a reply) if nobody answers.
- Sending while offline puts the message in the Outbox; it goes out by itself once you're back online.
- Calendar: click Calendar at the top of the sidebar. Click a day or a time to add an event, click an event to change or delete it. Tick calendars in the sidebar to show or hide them.
- Contacts: click Contacts at the top of the sidebar. Search, click a contact to see it, use the pencil button to add one, and Edit or Delete on a contact to change it. Right-click a sender in a message › Add Sender to Contacts.
- An invitation in your mail shows a card with Accept, Maybe and Decline. Your answer adds the event to your calendar and, unless you untick "Let the organizer know", sends the organizer a reply.
- Accounts and folders with subfolders have an arrow that opens and closes them (or use ←/→ on the keyboard). Right-click an account › Rename Account to show a name instead of its address; leave it empty to go back.
- Folders: click + next to Mailboxes (or next to the account's name) to make a new folder. Right-click one of your folders to make a folder inside it, rename it or delete it (its messages go to Trash first).
- Right-click a message for everything else: snooze, mute the conversation, Move to Junk, Move to, VIP, rules, Print, Save as PDF or .eml.
- Newsletters show an Unsubscribe link above the message.
- Select several messages with Ctrl+click or Shift+click and act on them together, or drag them onto a mailbox.

**Writing**
- N writes a new message, R replies, Shift+R replies all, F forwards. Ctrl+Enter sends; Esc closes and keeps a draft.
- The arrow next to Send schedules the message for later. Undo Send gives you a few seconds to change your mind.
- Signatures (one per address) and templates live in Settings › Composing. Use the Templates button in the editor toolbar to insert or save one; your first templates also appear as quick replies under a message.

**Notifications and background**
- New mail arrives instantly and shows a Windows notification; click it to open the message. Settings › General › New mail lets you check every 1, 5, 15, 30 or 60 minutes instead, or only when you refresh.
- Settings › General: turn notifications off per account, set do-not-disturb hours, keep the app running in the tray and start with Windows.
- Mute a busy conversation from its right-click menu to stop notifications for new replies.

**Outlook calendars and contacts**
- If you added the account before version 0.30, choose Settings › Accounts › Sign In Again once, to allow access to calendars and contacts.
- IMAP must be on in Outlook › Settings › Mail › Forwarding and IMAP. For a work or school account, your IT admin may have to allow it.
- Outlook events can't be moved to another calendar from Halcyon Mail yet.

**Keyboard**
Press ? in the app for every shortcut.

## Before you start: app-specific password

iCloud won't accept your Apple ID password from third-party apps. Create an app-specific password:

1. Go to https://account.apple.com and sign in.
2. Open **Sign-In and Security**, then **App-Specific Passwords**.
3. Generate one (call it "Halcyon Mail") and copy it.

Two-factor authentication must be on for your Apple ID.

Gmail, Yahoo and Fastmail also need an app password from their own account settings. For Yahoo and Fastmail, make sure it allows calendars and contacts as well as mail.

## Privacy

- Passwords and sign-in tokens are kept in Windows Credential Manager, never in files.
- Halcyon Mail talks only to your mail, calendar and contacts providers (for Microsoft accounts, that includes Microsoft's sign-in page and Microsoft Graph). There are no analytics, no telemetry and no servers of its own.
- Remote images and tracking pixels are blocked until you allow them, once or always for a sender.

## Server settings used (iCloud)

| | Host | Port | Security |
|---|---|---|---|
| IMAP | imap.mail.me.com | 993 | TLS |
| SMTP | smtp.mail.me.com | 587 | STARTTLS |
| Calendar | caldav.icloud.com | 443 | HTTPS |
| Contacts | contacts.icloud.com | 443 | HTTPS |

## For developers

The project has three parts:
- `crates/mail-core`: all the mail, calendar and contacts logic (IMAP, SMTP, CalDAV, CardDAV, Microsoft Graph, iCalendar, vCard, Credential Manager). It's pure Rust with no UI.
- `src-tauri`: the desktop app. It exposes mail-core to the UI as Tauri commands, and handles notifications, the tray, scheduling and the offline cache.
- `ui`: the interface, in plain HTML, CSS and JS. There's no framework and no build step.

### Requirements (Windows)

- Rust 1.92 or newer (`rustup update stable`)
- Microsoft C++ Build Tools ("Desktop development with C++")
- WebView2 runtime (already included in Windows 10/11)

### Run it

```powershell
cargo run -p halcyon-mail             # debug build
cargo run -p halcyon-mail --release   # optimized, starts faster
```

Optional, for installers (`.msi` / `.exe`):

```powershell
cargo install tauri-cli --version "^2" --locked
cd src-tauri
cargo tauri build --bundles nsis
```

The app is `target\release\halcyon-mail.exe`; the installer is in `target\release\bundle\nsis`.

### Test the connection without the UI

```powershell
$env:ICLOUD_EMAIL="name@icloud.com"
$env:ICLOUD_APP_PASSWORD="xxxx-xxxx-xxxx-xxxx"
cargo run -p mail-core --example smoke
```

## Roadmap

Auto-update, code signing, and Gmail calendars and contacts.

## Releases

See [CHANGELOG.md](CHANGELOG.md) for what changed in each version.

Releases are built and published automatically by GitHub Actions (`.github/workflows/release.yml`):
bump `version` in `src-tauri/tauri.conf.json` (and `src-tauri/Cargo.toml`), push to `main`, and a
`vX.Y.Z` release with the installer and the portable .exe appears a few minutes later. It can also be
started by hand from the Actions tab ("Release" › "Run workflow").

## License

[MIT](LICENSE)
