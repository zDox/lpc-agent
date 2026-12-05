//! Child-process helpers shared by capture and remux.

use std::process::Command;

/// Like [`command`], but below normal priority: clip work must not take time from the game.
pub fn background(program: &std::path::Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000 | 0x0000_4000); // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
    }
    c
}

/// A program that runs on its own (the agent itself after an update, the browser). All three
/// standard handles are null: after the pairing console is freed, the inherited ones are stale
/// and Windows refuses to start the child ("The handle is invalid", os error 6).
pub fn detached(program: impl AsRef<std::ffi::OsStr>) -> Command {
    use std::process::Stdio;
    let mut c = Command::new(program);
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    c
}

/// A `Command` that does not flash a console window on Windows.
pub fn command(program: &std::path::Path) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    c
}

/// Windows ends the child with the agent, also after a crash or a kill from the task manager.
pub fn tie(child: &std::process::Child) {
    #[cfg(windows)]
    crate::win::tie_to_agent(child);
    #[cfg(not(windows))]
    let _ = child;
}
