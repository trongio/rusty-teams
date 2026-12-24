<div align="center">

<img src="crates/app/assets/icon/teams-fast-256.png" alt="Rusty Teams logo" width="112">

# Rusty Teams, no browser

**A native Microsoft Teams client for Linux and personal Microsoft accounts. No hidden browser, no Electron, no web view.**

[![Rust](https://img.shields.io/badge/Rust-2024-dea584?logo=rust&logoColor=white)](https://www.rust-lang.org/)
[![GPUI](https://img.shields.io/badge/UI-GPUI-c4642d)](https://www.gpui.rs/)
[![Platform](https://img.shields.io/badge/platform-Linux-3b3b3b)](#what-is-different)
[![License: MIT](https://img.shields.io/badge/license-MIT-2ea043)](LICENSE)
[![Discord](https://img.shields.io/badge/chat-Discord-5865f2?logo=discord&logoColor=white)](https://discord.gg/SPQQp3DCH)

[What is different](#what-is-different) · [Memory](#memory) · [Install](#install) · [Features](#features) · [How it works](#how-it-works) · [Teams without a browser](#teams-without-a-browser-for-developers) · [Roadmap](ROADMAP.md) · [Discord](https://discord.gg/SPQQp3DCH)

<a href="https://youtu.be/TbThfI_MqEI"><img src="site/assets/img/promo-youtube.jpg" alt="Rusty Teams product tour on YouTube" width="800"></a>

</div>

> [!NOTE]
> Unofficial: not affiliated with Microsoft, and not made or supported by the original Rusty Teams project. It uses the same web APIs as the Teams web app, which can change at any time.

## What is different

This is a fork of [danieldaeschle/rusty-teams](https://github.com/danieldaeschle/rusty-teams). The original signs in through a browser and, for a personal account on Linux, keeps that browser running hidden for as long as the app is open. This fork talks to Teams itself.

| | Original | This fork |
|---|---|---|
| Personal accounts (Teams Free) | Yes, through a hidden browser | Yes, directly |
| Work and school accounts | Yes | **No** |
| Platforms | Windows, Linux, macOS | Linux only |
| Sign-in | In a browser window the app controls | A code you enter on Microsoft's page, in any browser |
| Running in the background | The app and a browser | The app |
| Sign-in is stored in | A browser profile | The system keyring |

Use the [original project](https://github.com/danieldaeschle/rusty-teams) if you have a work or school account, or use Windows or macOS. Almost all of the app is its work.

## Memory

A personal account on one Ubuntu 24.04 computer, December 2026:

| | With the hidden browser | This fork |
|---|---|---|
| Hidden browser, Teams web app loaded | 815 MB | **0 MB, there is none** |
| App and browser together, soon after start | about 470 MB, with a lighter page in the browser ¹ | **160 to 210 MB** |
| Browser profile on disk | about 650 MB | **none** |

¹ Measured with an earlier build of this fork that replaced the web app with a nearly empty page. The original does not have that yet; it is proposed in [#742](https://github.com/danieldaeschle/rusty-teams/pull/742).

- **The saving is the browser.** The app itself also needs more memory the longer you use it: version 0.11.100 was at about 600 MB after two hours of use. We have not compared that with the original after the same use.
- These are single measurements with earlier versions (0.10.x), not a benchmark. Your numbers depend on your chats, pictures and graphics driver.
- To measure the app yourself: `grep ^Pss: /proc/$(pgrep -xo teams)/smaps_rollup`. For the original, add its browser processes.

## Install

1. Download the `.deb` from [Releases](https://github.com/trongio/rusty-teams-no-browser/releases) (Ubuntu 24.04 or newer, x86_64).
2. Install it: `sudo apt install ./rusty-teams-*.deb`
3. Start **Rusty Teams**, enter the email of your personal Microsoft account, and enter the code the app shows at [microsoft.com/link](https://microsoft.com/link).

The app starts from a local cache, then syncs live over the Teams realtime socket. It never sees your password.

The package and the app are still called `rusty-teams`, so it replaces an installed `rusty-teams` package of the original.

## Features

This list comes from the original project. Some of it depends on a work or school account, such as teams and channels, guest organizations and the Outlook calendar.

**Chats and channels**

- Pin order, chat folders, hidden teams, Muted and Meeting chats sections
- Channel posts as in Teams: one card per post, latest replies, inline reply, posts with a subject
- Channel tabs, Shared tab, per-channel notifications
- Read receipts, typing indicator, presence, own status and status message
- Activity feed for messages, @mentions and reactions
- Offline full-text search, `Ctrl+K` switcher

**Messages and composer**

- Send, edit, delete, react, quote-reply, forward, save, pin, @mentions
- Images, files, link previews, GIFs, stickers, Adaptive Cards
- Rich text with Markdown shortcuts, emoji picker, `:thumbsup:`-style shortcodes
- Scheduled send (`Ctrl+Shift+Enter`), drafts survive a restart
- Teams keyboard shortcuts, `Ctrl+.` lists them all

**Calls and meetings**

- 1:1 and group calls, incoming call toast, missed calls in Activity
- Join meetings from their chat: lobby, roster, speaking indicator
- Video, screen sharing, background blur, live captions
- Organizer controls: admit, mute, pin, spotlight, remove
- Mini window while you read other chats

**Calendar**

- Outlook calendar, optionally merged with Google Calendar accounts

**Agents (MCP)**

- Local MCP server, off by default (Settings > MCP)
- Choose which chats and channels agents can read. With write access, they can also send messages, edit or delete your messages, and add or remove your reactions.
- You review each change by default. You can [skip review temporarily in one chat](docs/agent-actions.md#message-permissions).
- One-click setup for Claude Code, Codex CLI, Copilot CLI, VS Code and Cursor
- Hand a message to a coding-agent CLI from the message toolbar

**App**

- Tells you about new releases of this fork
- Single instance, tray icon

After each call, a pseudonymized call report is saved to the app data folder `call-reports` (newest 30). Settings > Devices turns it off.

## Details

<details>
<summary><b>Sign-in</b></summary>

- The app shows a code. **Copy code and open page** copies it and opens Microsoft's page in your browser.
- The code is valid for 15 minutes. After that, **Sign in** gets a new one.
- The browser is needed for this step only.

</details>

<details>
<summary><b>Linux details</b></summary>

- **Tray:** any StatusNotifierItem host: KDE Plasma natively, GNOME with the AppIndicator extension, a Quickshell bar on Hyprland.
- **Window id:** `rusty-teams`, for window manager rules.
- **Screen sharing on Wayland:** uses the desktop ScreenCast portal (KDE, GNOME, Hyprland).
- **Runtime:** calls need glib.

</details>

<details>
<summary><b>Google Calendar</b></summary>

1. Settings > Calendar accounts > Connect Google.
2. Finish sign-in in the browser. If Google says the app is not verified, choose Advanced, then continue.
3. Pick the home calendar and optional extra calendars to write new meetings to.

The releases of this fork have no built-in Google OAuth client, so paste the client ID and secret of your own on the same page first. Local builds without a built-in client read `TEAMS_GOOGLE_CLIENT_ID` and `TEAMS_GOOGLE_CLIENT_SECRET`.

</details>

## How it works

Rusty Teams signs you in with a code on Microsoft's page and keeps the sign-in in your system keyring. No browser runs in the background: the app sends every request and holds the live connection itself.

```
+--------------------------- Rusty Teams (Rust) ---------------------------+
|  app        window: sidebar, conversation, composer, calls               |
|  app-state  session that window reads and writes                         |
|  core       sync engine and the draft model                              |
|  store      SQLite cache and search                                      |
|  calling    signaling and libwebrtc                                      |
|  graph      Microsoft Graph                                              |
|  chatsvc    realtime, pins, folders, receipts                            |
|  session    sign-in and requests                                         |
|  mcp        local MCP server                                             |
+------------------------------------|-------------------------------------+
                                     | HTTPS and WebSocket
               Graph  |  chat service (ic3)  |  presence  |  Trouter socket
```

<details>
<summary><b>Sign-in and tokens</b></summary>

1. A personal account signs in with a device code on Microsoft's page, so the app never sees the password.
2. The refresh token is kept in the OS keyring only, access tokens in memory only; neither is logged. Without a keyring the sign-in lasts until the app closes.
3. Rust sends all requests and opens the Trouter socket itself (`crates/session/src/personal_client.rs`).
4. Refused sign-in requests wait longer each time and follow `Retry-After`.

Google Calendar refresh tokens use the OS keyring, keyed by account id; access tokens stay in memory. Existing plaintext Google tokens are removed from calendar metadata only after their keyring write succeeds. If the keyring is unavailable, the existing tokens remain in the private database and migration retries after restart. Inactive organizations keep their legacy plaintext tokens until that organization's calendar accounts are loaded. Connecting a Google account requires an available keyring.

</details>

<details>
<summary><b>Data flow</b></summary>

| Step | What happens |
|---|---|
| Start | The UI renders from the SQLite cache right away |
| Sync | `core` fetches chats and channels from Graph with delta queries, pins and folders from the chat service |
| Live | `chatsvc` keeps the Trouter socket open. An event only says "something changed", the content is then fetched fresh |
| Write | Sends, edits and reactions go out through Graph or the chat service, then the cache updates |
| Search | Local FTS5 index over cached messages |

The SQLite cache migrates forward only. A newer build can raise its schema version (for example schema 44 adds section icons) and an older build then refuses that database with a schema-too-new error. To go back to an older build, keep using the newer build for that data folder, or restore a copy of `cache.sqlite3` (with its `-wal` and `-shm` files, if present) taken before the newer build started; deleting the database also starts signed out and loses local-only cached state.

</details>

<details>
<summary><b>Crates</b></summary>

| Crate | Job |
|---|---|
| `app` | Binary `teams`: main window, sign-in, loaded orgs, quitting |
| `app-agents-state` | Agent runs, MCP server state, proposals, activity center |
| `app-state` | Session the window reads and writes: chats, rows, call actions |
| `app-call-model` | Call window state: tiles, roster, stage, captions |
| `app-conversation` | The open chat or channel: messages, posts, reactions, proposals |
| `app-composer` | Message composer, toolbars, attachments |
| `app-call` | Call and meeting windows, pre-join, calls page |
| `app-calendar` | Calendar views, event dialog, meeting proposals |
| `app-calendar-state` | Calendar grid, preferences, accounts, changes to events |
| `app-sidebar` | Rail, chat and channel list, activity panel, status menu |
| `app-notify` | Notification center, toasts and call cards |
| `app-settings` | Settings dialog |
| `app-agents` | Agents panel, start dialog and settings |
| `app-people` | Profile card, switcher, new chat, chat and channel menus |
| `app-viewers` | Image, video and text viewer, Mermaid diagrams |
| `app-cards` | Adaptive cards and task dialogs |
| `app-widgets` | Shared views that read the app state: avatar, title bar, shortcuts |
| `app-ui-kit` | Theme, emoji, message text, layout, plain widgets |
| `app-desktop` | Tray, badge, toasts, sounds, one running instance |
| `app-demo` | Sample content of the demo |
| `app-base` | Languages, formatting, diagnostics, downloads, updater |
| `agents` | Local coding-agent CLIs: profiles, actions, running a prompt |
| `core` | Sync engine, draft model, people ranking, cards |
| `store` | SQLite cache, migrations, search, image file cache |
| `calling` | Native calls: Teams signaling, SDP translation, libwebrtc audio and video |
| `mcp` | Local MCP server |
| `graph` | Typed Microsoft Graph client with batching and paging |
| `chatsvc` | Teams chat service: Trouter realtime, pins, folders, receipts |
| `session` | Sign-in, `Transport` trait, requests, CDP session for `--endpoint` |
| `cli` | `teams-probe`, a read-only end-to-end check |

</details>

## Teams without a browser, for developers

If you build a Teams client, bot or bridge for personal accounts, this is the part that took the longest to find out. It is not documented by Microsoft and can change at any time.

1. **Device code:** ask `login.microsoftonline.com/<consumer tenant>/oauth2/v2.0/devicecode` for a code with the client id of the personal Teams desktop client. The web client's id does not allow device codes.
2. **Access tokens:** the refresh token gives one access token per service: Teams sign-in, the Teams middle tier, and Graph for files. Microsoft can return a new refresh token each time, so save it.
3. **SkypeToken:** post the Teams token to `teams.live.com/api/auth/v2.0/authz/consumer`. The answer has the SkypeToken for chats and calls, and the address of the picture service.
4. **Pictures:** `teams.live.com/api/mt/beta/imageauth/cookie` sets the cookie for them. Without an `Origin` header it answers 403.
5. **Live updates:** open the Trouter WebSocket with the SkypeToken.
6. **Refusals:** share one failed answer between all callers, wait longer each time and follow `Retry-After`.

The code, with exact scopes, headers and tests: [`crates/session/src/personal_client.rs`](crates/session/src/personal_client.rs). Live updates are in [`crates/chatsvc`](crates/chatsvc). Both are MIT licensed.

A work or school account needs a different sign-in, which this fork does not have.

## Build from source

```bash
cargo run --release -p app
```

`cargo run -p app -- --demo` starts with demo data and no account.

<details>
<summary><b>Build dependencies and scripts</b></summary>

Linux needs clang 21+ (from [apt.llvm.org](https://apt.llvm.org) if your distro ships an older one), mold and these libraries:

```bash
sudo apt install clang mold sccache pkg-config libclang-dev libglib2.0-dev libfontconfig-dev \
  libasound2-dev libpulse-dev libva-dev libxkbcommon-dev libxkbcommon-x11-dev libx11-dev \
  libxcb1-dev libxext-dev libxfixes-dev libxdamage-dev libxrandr-dev libxcomposite-dev \
  libwayland-dev libpipewire-0.3-dev
```

| Task | Command |
|---|---|
| Tests | `cargo test` |
| Linux packages in `dist/release` (deb and rpm need [nfpm](https://nfpm.goreleaser.com)) | `packaging/linux/package.sh` |
| Against Chrome on a debug port | `cargo run -p app -- --endpoint http://127.0.0.1:9222` |

</details>

## Contributing

Please send changes that are not about the browser-free sign-in to the [original project](https://github.com/danieldaeschle/rusty-teams), so everyone gets them. [AGENTS.md](AGENTS.md) maps each area to its files.

## License

[MIT](LICENSE), like the original project by Daniel Däschle and its contributors.
