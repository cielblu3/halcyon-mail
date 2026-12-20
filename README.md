# Halcyon Mail

A fast, lightweight mail client for Windows, made for iCloud Mail (Gmail, Outlook.com, Yahoo, Fastmail and other IMAP accounts work too), written in Rust with [Tauri 2](https://tauri.app).

**Download:** get `Halcyon Mail.exe` (portable) or the installer from the [latest release](https://github.com/cielblu3/halcyon-mail/releases/latest).
The builds are not code-signed yet, so Windows SmartScreen may ask you to confirm ("More info" › "Run anyway").

![Reading a message](docs/reading.png)

Halcyon Mail is an independent project. It is not made by, affiliated with, or endorsed by Apple. iCloud is a trademark of Apple Inc.

- `crates/mail-core`: all the mail logic (IMAP, SMTP, Credential Manager). Pure Rust, no UI.
- `src-tauri`: the desktop app. Exposes mail-core to the UI as Tauri commands.
- `ui`: the interface (plain HTML/CSS/JS, no framework, no build step).

## User guide

**Getting started**
1. Download and run `Halcyon Mail.exe` (or the installer) from the latest release.
2. Create an app-specific password for your Apple ID (see below), then sign in with your iCloud address and that password.
3. Add more accounts any time in Settings (gear at the bottom left, or Ctrl+,) › Accounts › Add Account.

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
- Folders: click + next to Mailboxes to make a new folder. Right-click one of your folders to make a folder inside it, rename it or delete it (its messages go to Trash first).
- Right-click a message for everything else: snooze, mute the conversation, Move to Junk, Move to, VIP, rules, Print, Save as PDF or .eml.
- Newsletters show an Unsubscribe link above the message.
- Select several messages with Ctrl+click or Shift+click and act on them together, or drag them onto a mailbox.

**Writing**
- N writes a new message, R replies, Shift+R replies all, F forwards. Ctrl+Enter sends; Esc closes and keeps a draft.
- The arrow next to Send schedules the message for later. Undo Send gives you a few seconds to change your mind.
- Signatures (one per address) and templates live in Settings › Composing. Use the Templates button in the editor toolbar to insert or save one; your first templates also appear as quick replies under a message.

**Notifications and background**
- New mail arrives instantly and shows a Windows notification; click it to open the message.
- Settings › General: turn notifications off per account, set do-not-disturb hours, keep the app running in the tray, start with Windows, and use less memory in the background.
- Mute a busy conversation from its right-click menu to stop notifications for new replies.

**Keyboard**
Press ? in the app for every shortcut.

## Before you start: app-specific password

iCloud won't accept your Apple ID password from third-party apps. Create an app-specific password:

1. Go to https://account.apple.com and sign in.
2. Open **Sign-In and Security**, then **App-Specific Passwords**.
3. Generate one (call it "Halcyon Mail") and copy it.

Two-factor authentication must be on for your Apple ID.

## Requirements (Windows)

- Rust 1.92 or newer (`rustup update stable`)
- Microsoft C++ Build Tools ("Desktop development with C++")
- WebView2 runtime (already included in Windows 10/11)

## Run it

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

## Test the connection without the UI

```powershell
$env:ICLOUD_EMAIL="name@icloud.com"
$env:ICLOUD_APP_PASSWORD="xxxx-xxxx-xxxx-xxxx"
cargo run -p mail-core --example smoke
```

## What works (MVP)

- Sign in once; the password is kept in Windows Credential Manager
- All mailboxes, with iCloud's Sent / Trash / Junk / Archive recognised
- Inbox list, newest first, loads more as you scroll; checks for new mail every minute
- Reading HTML mail with its original styling and embedded pictures. Scripts are always removed;
  remote images (which can track you) are off until you click "Load images" or turn them on in Settings
- Reply, Reply All, Forward, New message with a formatting toolbar (fonts, sizes, bold/italic/underline/strike,
  colours, highlight, lists, indent, alignment, quote, links, divider, clear formatting, undo/redo).
  Sent as HTML with a plain-text copy, with proper threading headers. Sent mail is saved to iCloud's Sent mailbox
- Drafts: saved to iCloud's Drafts mailbox (Ctrl+S, auto-save every 20 seconds, and on Close); open a draft and click Edit Draft
- Undo Send: choose a delay (off, 5 to 60 seconds) in Settings › Composing
- Resizable panels: drag the lines between the sidebar, list and reading pane (double-click to reset); sizes are remembered
- Privacy: remote images are blocked until you allow them (once, or always for a sender), and tracking pixels are quietly removed
- Keyboard: press ? for the full list of shortcuts
- Attachments: preview pictures, PDFs and text files inside the app, open them, save one or Save All to Downloads;
  attach files with the paperclip or by dragging them onto the message (forwarding keeps the attachments)
- From: pick which address to send from, including Hide My Email addresses and aliases (add them in Settings › Account)
- VIPs: right-click a message › Add Sender to VIPs. VIP mail gets a star and its own VIPs mailbox;
  you can choose to be notified only about VIP mail (Settings › VIPs & Rules)
- Snooze (right-click, or Z): hides a message in a "Snoozed" mailbox and brings it back to the Inbox, unread, at the time you pick
- Send Later: the arrow next to Send. Scheduled messages are listed under Scheduled, where you can send now, edit or cancel them.
  The app has to be running (it can sit in the tray) at the scheduled time
- Rules (Settings › VIPs & Rules): if From/To/Subject contains some text, move the message, mark it read, or flag it.
  They run on new Inbox mail, also in the background, and "Run on Inbox Now" applies them to existing mail
- Offline: the folder list, the newest messages of each mailbox and the messages you've read (up to 400 per mailbox) are
  kept on this PC, so the app starts instantly and you can read mail without a connection (Settings › Viewing to turn off or clear)
- Address suggestions while typing To/Cc/Bcc, from iCloud Contacts and people you've emailed (↑/↓ and Enter or Tab to pick)
- Signatures: one per account and alias (Settings › Composing); it switches when you change the From address
- Print (Ctrl+P), Save as PDF and Save as .eml: the ••• button above a message, or right-click it
- Accessibility: screen reader labels throughout, F6 / Shift+F6 to move between panes, arrow keys in the mailbox list and menus,
  Shift+F10 for a message's menu, focus kept inside dialogs, reduced motion and high-contrast support
- Low memory in the background: a minute after the window goes to the tray its web view is closed (mail checks,
  notifications and scheduled sends keep running); it opens again from the tray icon or a notification
- Junk: Move to Junk / Not Junk (Shift+J or the warning button), and Unsubscribe for mailing lists (one click where supported)
- Mute a conversation, notifications per account, and do-not-disturb hours
- Templates and quick replies; swipe actions in the message list
- Create, rename and delete your own folders, shown as a tree
- Pin mail to the top, Ctrl+K command palette, follow-up reminders and an Outbox for mail sent offline
- Instant search in saved mail (works offline), accent colors, list density, taskbar unread badge and jump list
- Calendar (iCloud): day, week and month views; add, change and delete events; meeting invitations with Accept / Maybe / Decline
- Windows 11 Mica translucent window and an animated Mail / Calendar / Contacts switch and smooth motion throughout (sliding folder highlight, messages ripple in, dialogs open and close)
- Contacts (iCloud): browse, search, add, change and delete contacts with emails, phones, addresses, birthday and notes
- Welcome guide, What's New and an About page (Settings › About)
- Stays quick with very large mailboxes: the list draws in chunks and selection updates only what changed
- Several accounts: iCloud, Gmail, Outlook.com (Microsoft sign-in), Yahoo, Fastmail or any IMAP/SMTP server (Settings › Accounts › Add Account), each in its
  own sidebar section, plus All Inboxes with everyone's mail together. Replies go out from the account the mail came to
- Search (Ctrl+F): instant results from loaded mail, then a full search of the mailbox on iCloud (sender, recipients, subject, body)
- Sort: newest/oldest, sender, subject, unread first, flagged first (the lines button next to Search)
- Conversations: replies are grouped into one row, and the reading pane shows the whole conversation, including your replies from Sent (turn off in the sort menu)
- Notifications play the Windows mail sound (can be turned off) and clicking one opens that email
- Select several messages (Ctrl+click, Shift+click, Shift+↑/↓, Ctrl+A) to mark read/unread, flag, move or delete them together
- Right-click a message for Reply, Forward, Mark as Read/Unread, Flag, Move to, Delete
- Drag messages onto a mailbox in the sidebar to move them
- Empty Trash (button at the top of Trash, or right-click Trash), with a confirmation
- Delete moves to Trash; deleting inside Trash removes for good
- Fast reading: messages open instantly from a local cache; the top of the list and the messages next to the one
  you're reading are fetched in the background over a second connection, so the list never waits on it
- Native Windows title bar (minimize, maximize with Snap Layouts, close), coloured to match light or dark mode
- Settings (gear at the bottom left, or Ctrl+,): appearance (Windows/light/dark), how often to check
  for mail, new-mail notifications, ask before deleting, your name, send-from alias, signature,
  quoting in replies, when to mark messages read, remote images, and text size
- Keyboard: ↑/↓ or J/K move, R reply, Shift+R reply all, F forward, N new, U read/unread, Ctrl+, settings, Del delete, F5 refresh, Ctrl+Enter send, Esc close

## Server settings used

| | Host | Port | Security |
|---|---|---|---|
| IMAP | imap.mail.me.com | 993 | TLS |
| SMTP | smtp.mail.me.com | 587 | STARTTLS |

## Next ideas

Auto-update and code signing.

## Screenshots

| Conversations | Dark mode | Compose |
|---|---|---|
| ![](docs/conversation.png) | ![](docs/dark.png) | ![](docs/compose.png) |

## Releases

Releases are built and published automatically by GitHub Actions (`.github/workflows/release.yml`):
bump `version` in `src-tauri/tauri.conf.json` (and `src-tauri/Cargo.toml`), push to `main`, and a
`vX.Y.Z` release with the installer and the portable .exe appears a few minutes later. It can also be
started by hand from the Actions tab ("Release" › "Run workflow").

## License

[MIT](LICENSE)
