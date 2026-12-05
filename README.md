# LPC agent

The LAN Party Controller agent for the players' Windows PCs at our LAN party.
It records short game clips and sends them to the party server, which shows them on the big screen.

## Download
Get `lpc-agent.exe` from the [latest release](https://github.com/zDox/lpc-agent/releases/latest).
It is one portable file: no installer, no admin rights.
Windows SmartScreen warns because the file is not code-signed: "More info" → "Run anyway".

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
