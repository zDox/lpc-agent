# LPC agent

The LAN Party Controller agent for the players' Windows PCs at our LAN party.
It records short game clips and sends them to the party server, which shows them on the big screen.

## Download
Get `lpc-agent.exe` from the [latest release](https://github.com/zDox/lpc-agent/releases/latest).
It is one portable file: no installer, no admin rights.
Windows SmartScreen warns because the file is not code-signed: "More info" → "Run anyway".

**Windows 11 with Smart App Control on** blocks it completely, without "Run anyway". Check first: Windows Security → App & browser control → Smart App Control settings.
"Off" is fine, otherwise switch it off for the party. With Windows up to date and optional diagnostic data on you can switch it on again later without reinstalling.

## Before the party
Start it at home and choose **Check my PC** in its tray menu (icon next to the clock).
It records 3 seconds (deleted at once) and writes a short report to your desktop; send it to the organiser.

## What it records
- Only the game window and only the game's sound, and only while a game is running at the party.
  Other windows are blacked out; your microphone is off unless you switch it on.
- Settings, your clips and "recording off" are on your page: tray menu → **Open my page**.

## Remove it
Tray menu → **Remove from this PC**: it finishes its uploads, then deletes itself, its settings, logs, clips and the autostart.
The autostart also ends by itself after the party.

## Updates
At the party the agent updates itself from the party server between games.
Every update is signed; the agent installs only versions signed with the organiser's key and goes back to the old one if a new version fails.

## Source and build
The agent's source is in this repo (MIT licence): `crates/lp-agent` (the agent), `crates/lp-api` and
`crates/lp-proto` (the messages it exchanges with the party server), `agent/ffmpeg` (the small ffmpeg
build it carries for screen capture and encoding). The party server itself is not public.

Build on Linux with Docker (no Windows needed):
1. `agent/ffmpeg/build-ffmpeg.sh` builds `~/.cache/lan-party/ffmpeg/ffmpeg.exe`.
2. `crates/lp-agent/build-windows.sh` cross-compiles `~/.cache/lan-party/agent/lpc-agent.exe` with ffmpeg inside.

Tests: `cargo test --workspace` (Linux; the Windows parts are checked with `build-windows.sh clippy`).
A self-built exe works; it only installs updates signed with the key in `crates/lp-agent/update-key.pub` (put your own public key there and sign with `release.sh`).
