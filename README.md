# Match Ready

A small, free Windows app for VALORANT players. You open it first. It gets your PC ready, starts the game through the Riot Client, and puts everything back when you stop playing.

**[Download MatchReady-Setup.exe](https://github.com/isumenuka/match-ready/releases/latest/download/MatchReady-Setup.exe)** (Windows 10 or 11, 64-bit)

> Match Ready isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. Riot Games, and all associated properties are trademarks or registered trademarks of Riot Games, Inc.

## What it does

When you press **Boost & Play**, it:

1. closes the programs you ticked, and only those
2. gives your other open programs a lower priority, so the game goes first when the processor is busy
3. pauses the background Wi-Fi scans that can cause lag, and reconnects Wi-Fi first if the PC has been on for more than 12 hours
4. starts VALORANT the same way as Riot's own shortcut

When the game closes, it restores the priorities and Wi-Fi scans. It does not reopen the programs you closed. You then see a short report: average FPS, slow frames, packet loss, and whether lag came from your own network or from the internet line behind it.

It also checks the PC before you play: charger, free memory, Wi-Fi band, ping, and how long Windows has been running.

## Will I get more FPS?

Maybe. It depends on what else is running on your PC. If little is running, you may see no difference. The report compares your games with and without the app, so you can judge for yourself. Look at three or more sessions, because one can be lucky.

## Can I get banned for using it?

Nobody can promise that you won't, and neither does this app. This is what it does to keep the risk low:

- It never opens, changes or reads the memory of VALORANT, the Riot Client or Vanguard. It does not change their priority either.
- It has no overlay, no macros, no drivers and no code injection, and it never asks for administrator rights.
- It reads the game's own log file only after the game has closed.

Riot has not reviewed or approved this app.

### The "Low graphics" option

This option is **off** unless you switch it on, and it is the riskiest part of the app. It sets six quality lines in VALORANT's settings file to low and locks the file, only while the game is closed. Riot has no rule that clearly allows this, and its terms forbid changing its services. The gain may also be small. The safe way is to choose low graphics in VALORANT's own video settings.

While the file is locked, VALORANT cannot save changes to resolution, fullscreen or VSync. Untick the box to unlock the file and get your old graphics back.

## Install

1. Download [MatchReady-Setup.exe](https://github.com/isumenuka/match-ready/releases/latest/download/MatchReady-Setup.exe) and open it.
2. Windows may say **"Windows protected your PC"**. The installer is not signed, because signing certificates cost money. If you trust it, click **More info**, then **Run anyway**.
3. Follow the steps, then open **Match Ready** from the Start menu.

On some Windows 11 PCs, **Smart App Control** blocks unsigned apps completely. Match Ready will not run there. Please don't switch off this protection just for this app.

To update, download the newest installer and run it. Your settings are kept.

<details>
<summary>Check that the download is genuine</summary>

Every release is built by GitHub from the code you see here. The release page has a SHA-256 checksum. Compare it with the output of this PowerShell command:

```powershell
Get-FileHash .\MatchReady-Setup.exe
```

With the [GitHub CLI](https://cli.github.com) you can also check where the file was built:

```powershell
gh attestation verify .\MatchReady-Setup.exe --repo isumenuka/match-ready
```

</details>

## Uninstall

1. Close VALORANT and Match Ready.
2. Open Windows **Settings > Apps**, find **Match Ready** and choose **Uninstall**.

If you used "Low graphics", your old graphics come back and the settings file is unlocked first. Then the program, its shortcuts, your settings and the game history are deleted.

## Privacy

Nothing about you is uploaded, and there is no account. While you play, the app sends one small ping per second to your router and to `1.1.1.1` (Cloudflare) to measure lag. Your settings and history stay on your PC in `%LOCALAPPDATA%\MatchReady`. The history holds performance numbers and the names of the busiest programs, never your player name or account id.

## Problems or ideas

[Open an issue](https://github.com/isumenuka/match-ready/issues). Please don't post your player name, account id or full game logs.

## Build it yourself

You need [Rust](https://rustup.rs) with the `stable-x86_64-pc-windows-gnu` toolchain, and [Inno Setup 6](https://jrsoftware.org/isinfo.php) for the installer.

```powershell
cargo test
cargo build --release
iscc /DVersion=1.0.0 installer\match-ready.iss
```

`src/guard.rs` holds the safety rules, and `src/gamefile.rs` is the only code that can change a VALORANT file.

## Licence

[MIT](LICENSE). Match Ready is free and will stay free. Code from other projects is listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
