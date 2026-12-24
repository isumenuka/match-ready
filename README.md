# Match Ready

A small, free Windows app for VALORANT players. You open it first. It gets your PC ready, starts the game through the Riot Client, and puts everything back when you stop playing.

**[Download MatchReady-Setup.exe](https://github.com/isumenuka/match-ready/releases/latest/download/MatchReady-Setup.exe)** (Windows 10 or 11, 64-bit)

> Match Ready isn't endorsed by Riot Games and doesn't reflect the views or opinions of Riot Games or anyone officially involved in producing or managing Riot Games properties. Riot Games, and all associated properties are trademarks or registered trademarks of Riot Games, Inc.

## What it does

When you press **Boost & Play**, it:

1. closes the programs you ticked, and only those
2. gives your other open programs a lower priority, so the game goes first when the processor is busy
3. pauses the background Wi-Fi scans that can cause lag, and reconnects Wi-Fi first if the PC has been on for more than 12 hours
4. switches your laptop's performance mode on, if you want that and your laptop has it ([more below](#performance-mode))
5. starts VALORANT the same way as Riot's own shortcut

When the game closes, everything goes back to how it was. Only the programs you closed stay closed. You then see a short report: average FPS, slow frames, packet loss, processor speed and temperature, what limits your FPS, and whether lag came from your own network or from the internet line behind it.

It also checks the PC before you play: charger, free memory, Wi-Fi band, ping, and how long Windows has been running.

## Will I get more FPS?

Maybe a little. Don't expect a big jump. The report tells you what limits your FPS:

- **The processor.** This is common in VALORANT. A cooler or faster processor and faster RAM help. Low graphics settings hardly do.
- **The graphics card.** Then lower graphics settings in the game help most.
- **An FPS limit or VSync.** Then your PC has time left, and you can raise the limit in the game.

On the laptop this app was made on, the processor is the limit. Closing programs and low graphics made no difference there. Closing programs still frees memory, which helps if your PC runs out of it.

Did you change something, such as a game setting, the Wi-Fi or a part? Press **I changed something**. From then on, the report compares your new games with the ones before. Play three games before you judge, because one can be lucky.

## Performance mode

Many Dell and Alienware gaming laptops have a performance mode, also called G-Mode or Game Shift. The processor gets more power and the fans get loud. Often a key switches it, but that key needs Dell's own program. Match Ready can switch it on when you start the game and off when you close it.

The checkbox appears only on these laptops, and it is **off** until you tick it:

- **Dell:** G3, G5, G15 and G16
- **Alienware:** m16 R1 (not the AMD version), m18, x16, 16 Area-51, 16 Aurora, 16X Aurora and 18 Area-51

The list comes from the Linux driver for these laptops. The app itself was tested on only one of them so far, a Dell G5 15 SE. If something goes wrong on yours, please [open an issue](https://github.com/isumenuka/match-ready/issues).

Good to know:

- In a 90-second test on that laptop, the processor stayed about 6% faster (3.76 instead of 3.54 GHz). It also got hotter: 100 °C instead of 92 °C. Dell built this mode, and the laptop slows down by itself before it gets too hot.
- Only an administrator may switch it, so **Windows asks you before every game**. It shows "Unknown publisher", because the app is not signed. If you choose No, the game starts without performance mode.
- After your Yes, a small helper switches the mode on, waits, and brings the old mode back. It does nothing else and takes no orders. It also brings the old mode back if the app crashes.
- The PC may stand still for about a second when the mode switches. Normally that is before the game starts and after it closes.
- It works only with the charger plugged in.

## Can I get banned for using it?

Nobody can promise that you won't, and neither does this app. This is what it does to keep the risk low:

- It never opens, changes or reads the memory of VALORANT, the Riot Client or Vanguard. It does not change their priority either.
- It has no overlay, no macros, no drivers and no code injection.
- It asks for administrator rights only for performance mode, and only if you switched that on. The helper talks to the laptop's firmware and never to a game.
- It reads the game's own log file only after the game has closed.

Riot has not reviewed or approved this app.

### "Low graphics" is gone

Version 1.0 had an option that set VALORANT's graphics to low and locked its settings file. It was the riskiest part of the app, and it did not make the game faster, so it was removed. If you used it, open the new version while VALORANT is closed. Your old graphics come back and the file is unlocked. After that, the app changes no VALORANT file at all. You can still choose low graphics in VALORANT's own video settings.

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

This deletes the program, its shortcuts, your settings and the game history. If "Low graphics" from version 1.0 is still active, your old graphics come back first.

## Privacy

Nothing about you is uploaded, and there is no account. While you play, the app sends one small ping per second to your router and to `1.1.1.1` (Cloudflare) to measure lag. Your settings and history stay on your PC in `%LOCALAPPDATA%\MatchReady`. The history holds performance numbers and the names of the busiest programs, never your player name or account id.

## Problems or ideas

[Open an issue](https://github.com/isumenuka/match-ready/issues). Please don't post your player name, account id or full game logs.

## Build it yourself

You need [Rust](https://rustup.rs) with the `stable-x86_64-pc-windows-gnu` toolchain, and [Inno Setup 6](https://jrsoftware.org/isinfo.php) for the installer.

```powershell
cargo test
cargo build --release
iscc /DVersion=1.1.0 installer\match-ready.iss
```

`src/guard.rs` holds the safety rules. `src/cooling.rs` is the only code that asks for administrator rights. `src/gamefile.rs` is the only code that can change a VALORANT file, and it only undoes what version 1.0 did.

## Licence

[MIT](LICENSE). Match Ready is free and will stay free. Code from other projects is listed in [THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt).
