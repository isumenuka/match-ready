//! Match Ready: gets the PC ready, starts VALORANT through the Riot Client, watches
//! from the outside, puts everything back, and shows how the game ran.
//!
//! It never opens, changes or reads the game, the Riot Client or Vanguard. See guard.rs.
//! If you want that, it also switches the laptop's performance mode on. See cooling.rs.

#![windows_subsystem = "windows"]

mod apps;
mod checks;
mod config;
mod cooling;
mod gamefile;
mod guard;
mod launch;
mod monitor;
mod procs;
mod report;
mod ui;
mod wifi;

use std::process::ExitCode;
use std::sync::atomic::AtomicBool;
use windows_sys::Win32::System::Console::{
    AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
};

const USAGE: &str = "\
match-ready                    open the window
match-ready --dry-run          say what would happen, change nothing
match-ready --report           numbers from VALORANT's own logs
match-ready --normal-graphics  undo what version 1.0 did to your graphics
match-ready --prepare-uninstall  the same for the uninstaller, which reads the exit code
match-ready --stand-in <exe>   full run with another program instead of VALORANT
    --close <name.exe>  --lower <name.exe>  --force  --reconnect-wifi
    --performance             also switch the laptop's performance mode on
    --window                  use the window, with its own choices (goes last)";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // This one runs as administrator, so it comes first and does nothing else.
    if let [flag, name] = &args[..] {
        if flag == cooling::HELPER {
            return cooling::help(name);
        }
    }
    let moved = config::move_old_folder();
    if args.is_empty() {
        return match moved.and_then(|()| ui::run(None)) {
            Ok(()) => ExitCode::SUCCESS,
            Err(why) => {
                ui::complain(&why);
                ExitCode::FAILURE
            }
        };
    }
    // A window program has no text output of its own. Borrow the one that started it.
    unsafe {
        if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
            AttachConsole(ATTACH_PARENT_PROCESS);
        }
    }
    if let Err(why) = moved {
        return finish(Err(why));
    }
    if args[0] == "--prepare-uninstall" {
        return prepare_uninstall();
    }
    finish(match args[0].as_str() {
        "--dry-run" => dry_run(),
        "--report" => report::print_all(),
        "--normal-graphics" => normal_graphics(),
        "--stand-in" => stand_in(&args[1..]),
        _ => Err(USAGE.into()),
    })
}

fn finish(result: Result<(), String>) -> ExitCode {
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            println!("{why}");
            ExitCode::FAILURE
        }
    }
}

fn dry_run() -> Result<(), String> {
    let config = config::load();
    println!("PC check");
    for line in checks::run(config.long_uptime_hours, &report::load_history()) {
        println!("  {} {}", if line.ok { "ok" } else { " !" }, line.text);
    }
    println!("\nOpen programs");
    let open = apps::list();
    for app in &open {
        let tick = if config.close.contains(&app.exe) {
            'x'
        } else {
            ' '
        };
        let place = if app.has_window {
            ""
        } else {
            " (in the background)"
        };
        println!(
            "  [{tick}] {:>5} MB  {}{place}  <{}>",
            app.ram_mb, app.title, app.exe
        );
    }
    let job = launch::plan(&config, &open, &open, checks::uptime_hours());
    println!("\n{}\n\nNothing was changed.", launch::describe(&job));
    Ok(())
}

fn normal_graphics() -> Result<(), String> {
    println!(
        "{}",
        match gamefile::undo()? {
            0 => "There was nothing to bring back.",
            _ => "Your old graphics are back and the file is unlocked.",
        }
    );
    let mut config = config::load();
    config.low_graphics = false;
    config::save(&config)
}

/// 0: ready to be removed. 2: VALORANT is open. 1: its file could not be changed back.
/// installer/match-ready.iss relies on these numbers.
fn prepare_uninstall() -> ExitCode {
    match gamefile::undo_for_good(config::load().low_graphics) {
        gamefile::Farewell::Clean => ExitCode::SUCCESS,
        gamefile::Farewell::GameIsOpen => ExitCode::from(2),
        gamefile::Farewell::Failed => ExitCode::from(1),
    }
}

fn stand_in(args: &[String]) -> Result<(), String> {
    let mut job = launch::Job {
        stand_in: Some(args.first().ok_or(USAGE)?.into()),
        ..Default::default()
    };
    let mut rest = args[1..].iter();
    while let Some(flag) = rest.next() {
        let mut name = || rest.next().map(|n| n.to_lowercase()).ok_or(USAGE);
        match flag.as_str() {
            "--close" => job.close.push(name()?),
            "--lower" => job.lower.push(name()?),
            "--force" => job.force = true,
            "--reconnect-wifi" => job.reconnect_wifi = true,
            "--performance" => job.performance = true,
            "--window" => return ui::run(Some(job)),
            _ => return Err(USAGE.into()),
        }
    }
    let done = launch::run(&job, &AtomicBool::new(false), &|event| match event {
        launch::Event::Status(text) => println!("{text}"),
        launch::Event::GameStarted => println!("[started]"),
    })?;
    println!("{}", done.message);
    if let Some(m) = done.measured {
        let game = launch::game_name(job.stand_in.as_deref());
        if let Err(why) = launch::save_session(&m, &game) {
            println!("Not in the report yet: {why}");
        }
        println!(
            "Lost or slow pings: router {}/{}, internet {}/{}\nCPU {} MHz, lowest {} MHz\n\
             Temperature {} °C, highest {} °C\nLeast free RAM {} MB\nBusiest: {}\n\
             Wi-Fi reconnected: {}\nPerformance mode: {}",
            m.router_bad,
            m.router_sent,
            m.internet_bad,
            m.internet_sent,
            m.cpu_mhz,
            m.cpu_mhz_low,
            m.temp,
            m.temp_high,
            m.free_mb_low,
            m.busiest,
            m.wifi_reconnected,
            m.performance
        );
    }
    Ok(())
}
